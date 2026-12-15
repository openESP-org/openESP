//! AI objects created by clients. The hub owns their state;
//! the app loads the model for a pending create and completes
//! it, so an object only exists once it can be rendered. A
//! create the app cannot load is answered CREATE_OBJECT_FAILED
//! with no assigned object id, never a state-only object.
//!
//! Parked aircraft sit at the airport reference point and
//! enroute creation fails: there is no ATC, taxi or flight
//! plan model behind them. A parked object stays put until
//! its owner releases it and drives it with data definitions,
//! which is how traffic injectors drive NonATC objects.
use super::*;
use std::collections::HashMap;

pub(super) const RECV_ASSIGNED_OBJECT_ID: u32 = 12;
pub(super) const RECV_EVENT_OBJECT_ID: u32 = 5;
pub(super) const EXCEPTION_CREATE_OBJECT_FAILED: u32 = 22;
const MAX_AI_OBJECTS: usize = 512;
const EARTH_RADIUS_M: f64 = 6_371_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiKind {
    NonAtc,
    Parked,
    Enroute,
    Simulated,
}

/// Where an AI object is. Altitude is meters above sea level.
/// Pitch is positive nose down and bank positive left, as the
/// PLANE PITCH/BANK DEGREES variables read; heading is true
/// degrees clockwise from north.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AiPosition {
    pub latitude_deg: f64,
    pub longitude_deg: f64,
    pub altitude_m: f64,
    pub pitch_deg: f64,
    pub bank_deg: f64,
    pub heading_deg: f64,
    pub on_ground: bool,
    pub airspeed_knots: f64,
}

/// A create call waiting for the app to load its model. The
/// app completes it with [`Hub::complete_ai_create`].
#[derive(Clone, Debug, PartialEq)]
pub struct AiCreate {
    pub token: u64,
    pub kind: AiKind,
    pub title: String,
    pub tail_number: String,
    pub airport: Option<String>,
    pub position: AiPosition,
    pub request_id: u32,
}

/// A live AI object, for the app to render.
#[derive(Clone, Debug, PartialEq)]
pub struct AiObject {
    pub id: u32,
    pub title: String,
    pub tail_number: String,
    pub kind: AiKind,
    pub position: AiPosition,
    /// The owner controls it with data definitions. NonATC and
    /// simulated objects start released; parked objects are
    /// released with AIReleaseControl.
    pub released: bool,
}

pub(super) struct ObjectState {
    pub(super) object: AiObject,
    pub(super) owner: u64,
    pub(super) helicopter: bool,
    strings: HashMap<String, String>,
    numbers: HashMap<String, (f64, Option<String>)>,
    /// East, up, north in meters per second, from position
    /// updates or velocity datums the owner sets.
    velocity: [f64; 3],
    last_position_set: Option<f64>,
}

pub(super) struct PendingCreate {
    client: u64,
    send_id: u32,
    create: AiCreate,
}

fn body_f64(body: &[u8], offset: usize) -> Option<f64> {
    Some(f64::from_le_bytes(
        body.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

fn valid_position(position: &AiPosition) -> bool {
    position.latitude_deg.is_finite()
        && (-90.0..=90.0).contains(&position.latitude_deg)
        && position.longitude_deg.is_finite()
        && (-180.0..=180.0).contains(&position.longitude_deg)
        && position.altitude_m.is_finite()
        && position.pitch_deg.is_finite()
        && position.bank_deg.is_finite()
        && position.heading_deg.is_finite()
        && position.airspeed_knots.is_finite()
        && (0.0..=2000.0).contains(&position.airspeed_knots)
}

fn init_position(body: &[u8], offset: usize) -> Option<AiPosition> {
    // SIMCONNECT_DATA_INITPOSITION: latitude, longitude,
    // altitude in feet, pitch, bank, heading in degrees,
    // on-ground flag, airspeed in knots.
    let position = AiPosition {
        latitude_deg: body_f64(body, offset)?,
        longitude_deg: body_f64(body, offset + 8)?,
        altitude_m: body_f64(body, offset + 16)? * 0.3048,
        pitch_deg: body_f64(body, offset + 24)?,
        bank_deg: body_f64(body, offset + 32)?,
        heading_deg: body_f64(body, offset + 40)?.rem_euclid(360.0),
        on_ground: body_u32(body, offset + 48)? != 0,
        airspeed_knots: f64::from(body_u32(body, offset + 52)?),
    };
    valid_position(&position).then_some(position)
}

impl Hub {
    /// Pending creates for the app to load, oldest first.
    pub fn take_ai_creates(&mut self) -> Vec<AiCreate> {
        std::mem::take(&mut self.ai_queue)
    }

    /// Finish a pending create. `loaded` is whether the model
    /// loaded and was added to the renderer, with whether the
    /// container is a helicopter; `None` answers the client
    /// CREATE_OBJECT_FAILED and assigns no id. Returns the
    /// assigned object id on success.
    pub fn complete_ai_create(&mut self, token: u64, loaded: Option<bool>) -> Option<u32> {
        let pending = self.ai_pending.remove(&token)?;
        let Some(helicopter) = loaded else {
            self.exception(
                pending.client,
                EXCEPTION_CREATE_OBJECT_FAILED,
                pending.send_id,
                0,
            );
            return None;
        };
        let id = self.next_object_id;
        self.next_object_id = self.next_object_id.wrapping_add(1).max(1);
        let create = pending.create;
        let object = AiObject {
            id,
            title: create.title,
            tail_number: create.tail_number,
            kind: create.kind,
            position: create.position,
            released: create.kind != AiKind::Parked,
        };
        self.ai_objects.push(ObjectState {
            object,
            owner: pending.client,
            helicopter,
            strings: HashMap::new(),
            numbers: HashMap::new(),
            velocity: [0.0; 3],
            last_position_set: None,
        });
        let mut packet = recv_header(RECV_ASSIGNED_OBJECT_ID);
        packet.extend(create.request_id.to_le_bytes());
        packet.extend(id.to_le_bytes());
        self.send(pending.client, finish(packet));
        self.object_event("objectadded", id, Some(pending.client));
        Some(id)
    }

    /// Live AI objects, in creation order.
    pub fn ai_objects(&self) -> Vec<AiObject> {
        self.ai_objects
            .iter()
            .map(|state| state.object.clone())
            .collect()
    }

    pub(super) fn ai_state(&self, id: u32) -> Option<&ObjectState> {
        self.ai_objects.iter().find(|state| state.object.id == id)
    }

    fn object_event(&self, name: &str, object_id: u32, include: Option<u64>) {
        for (client, session) in &self.sessions {
            if !session.opened && Some(*client) != include {
                continue;
            }
            for (event_id, subscribed) in &session.subscriptions {
                if subscribed.eq_ignore_ascii_case(name)
                    && session
                        .system_event_state
                        .get(event_id)
                        .copied()
                        .unwrap_or(true)
                {
                    let mut packet = recv_header(RECV_EVENT_OBJECT_ID);
                    packet.extend(0u32.to_le_bytes());
                    packet.extend(event_id.to_le_bytes());
                    packet.extend(0u32.to_le_bytes());
                    packet.extend(object_id.to_le_bytes());
                    self.send(*client, finish(packet));
                }
            }
        }
    }

    fn remove_ai_object(&mut self, id: u32) {
        self.ai_objects.retain(|state| state.object.id != id);
        for session in self.sessions.values_mut() {
            session.requests.retain(|_, request| request.object != id);
        }
        self.object_event("objectremoved", id, None);
    }

    /// Drop a client's AI objects and pending creates, on close
    /// or disconnect.
    pub(super) fn clear_ai(&mut self, client: u64) {
        self.ai_pending
            .retain(|_, pending| pending.client != client);
        self.ai_queue.retain(|create| {
            self.ai_pending
                .values()
                .any(|pending| pending.create.token == create.token)
        });
        let owned: Vec<u32> = self
            .ai_objects
            .iter()
            .filter(|state| state.owner == client)
            .map(|state| state.object.id)
            .collect();
        for id in owned {
            self.remove_ai_object(id);
        }
    }

    pub(super) fn handle_ai_call(
        &mut self,
        client: u64,
        kind: u32,
        send_id: u32,
        body: &[u8],
        frame: Frame<'_>,
    ) {
        match kind {
            calls::AI_CREATE_NON_ATC | calls::AI_CREATE_SIMULATED => {
                let simulated = kind == calls::AI_CREATE_SIMULATED;
                let parsed = (|| {
                    let title = body_string(body, 0)?;
                    let (tail_number, position_at, request_at) = if simulated {
                        (String::new(), 256, 312)
                    } else {
                        (body_string(body, 256)?, 512, 568)
                    };
                    Some((
                        title,
                        tail_number,
                        init_position(body, position_at)?,
                        body_u32(body, request_at)?,
                    ))
                })();
                match parsed {
                    Some((title, tail_number, position, request_id)) => self.queue_create(
                        client,
                        send_id,
                        if simulated {
                            AiKind::Simulated
                        } else {
                            AiKind::NonAtc
                        },
                        title,
                        tail_number,
                        None,
                        position,
                        request_id,
                    ),
                    None => self.exception(client, EXCEPTION_CREATE_OBJECT_FAILED, send_id, 0),
                }
            }
            calls::AI_CREATE_PARKED => {
                let parsed = (|| {
                    Some((
                        body_string(body, 0)?,
                        body_string(body, 256)?,
                        body_string(body, 512)?,
                        body_u32(body, 768)?,
                    ))
                })();
                let Some((title, tail_number, airport, request_id)) = parsed else {
                    return self.exception(client, EXCEPTION_CREATE_OBJECT_FAILED, send_id, 0);
                };
                let facility = frame.facilities.iter().find(|facility| {
                    facility.kind == FacilityKind::Airport
                        && facility.ident.eq_ignore_ascii_case(airport.trim())
                });
                let Some(facility) = facility else {
                    return self.exception(client, EXCEPTION_CREATE_OBJECT_FAILED, send_id, 0);
                };
                let position = AiPosition {
                    latitude_deg: facility.latitude,
                    longitude_deg: facility.longitude,
                    altitude_m: facility.altitude_m,
                    pitch_deg: 0.0,
                    bank_deg: 0.0,
                    heading_deg: 0.0,
                    on_ground: true,
                    airspeed_knots: 0.0,
                };
                if !valid_position(&position) {
                    return self.exception(client, EXCEPTION_CREATE_OBJECT_FAILED, send_id, 0);
                }
                self.queue_create(
                    client,
                    send_id,
                    AiKind::Parked,
                    title,
                    tail_number,
                    Some(airport),
                    position,
                    request_id,
                );
            }
            calls::AI_CREATE_ENROUTE => {
                // No flight plan or ATC model to place or fly it.
                self.exception(client, EXCEPTION_CREATE_OBJECT_FAILED, send_id, 0)
            }
            calls::AI_RELEASE_CONTROL | calls::AI_REMOVE_OBJECT | calls::AI_SET_FLIGHT_PLAN => {
                let object = body_u32(body, 0).unwrap_or(u32::MAX);
                if object == OBJECT_USER {
                    return self.exception(client, EXCEPTION_ILLEGAL_OPERATION, send_id, 0);
                }
                let owned = self
                    .ai_state(object)
                    .is_some_and(|state| state.owner == client);
                if !owned {
                    return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
                }
                match kind {
                    calls::AI_RELEASE_CONTROL => {
                        if let Some(state) = self
                            .ai_objects
                            .iter_mut()
                            .find(|state| state.object.id == object)
                        {
                            state.object.released = true;
                        }
                    }
                    calls::AI_REMOVE_OBJECT => self.remove_ai_object(object),
                    _ => self.exception(client, EXCEPTION_ILLEGAL_OPERATION, send_id, 0),
                }
            }
            _ => self.exception(client, EXCEPTION_ERROR, send_id, kind),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn queue_create(
        &mut self,
        client: u64,
        send_id: u32,
        kind: AiKind,
        title: String,
        tail_number: String,
        airport: Option<String>,
        position: AiPosition,
        request_id: u32,
    ) {
        if title.trim().is_empty()
            || self.ai_objects.len() + self.ai_pending.len() >= MAX_AI_OBJECTS
        {
            self.exception(client, EXCEPTION_CREATE_OBJECT_FAILED, send_id, 0);
            return;
        }
        let token = self.next_ai_token;
        self.next_ai_token += 1;
        let create = AiCreate {
            token,
            kind,
            title: title.trim().to_owned(),
            tail_number: tail_number.trim().to_owned(),
            airport,
            position,
            request_id,
        };
        self.ai_queue.push(create.clone());
        self.ai_pending.insert(
            token,
            PendingCreate {
                client,
                send_id,
                create,
            },
        );
    }
}

/// Convert between the units AI datums use. The canonical unit
/// is the one the stored value is in.
fn convert(value: f64, unit: Option<&str>, canonical: &str) -> Option<f64> {
    let unit = unit.map(str::trim).filter(|unit| !unit.is_empty());
    let Some(unit) = unit else { return Some(value) };
    if unit.eq_ignore_ascii_case(canonical) {
        return Some(value);
    }
    let factor = match (canonical, unit.to_ascii_lowercase().as_str()) {
        ("degrees", "radians") => 180.0 / std::f64::consts::PI,
        ("radians", "degrees") => std::f64::consts::PI / 180.0,
        ("meters", "feet") => 0.3048,
        ("feet", "meters") => 1.0 / 0.3048,
        ("knots", "meters per second") => 1.943_844_5,
        ("meters per second", "knots") => 0.514_444_4,
        ("knots", "kilometers per hour") => 0.539_956_8,
        ("knots", "miles per hour") => 0.868_976_2,
        ("meters per second", "feet per second") => 0.3048,
        ("meters per second", "feet per minute") => 0.3048 / 60.0,
        ("feet per minute", "meters per second") => 60.0 / 0.3048,
        ("percent", "percent over 100") => 100.0,
        ("percent over 100", "percent") => 0.01,
        (_, "bool" | "number" | "enum") => 1.0,
        _ => return None,
    };
    Some(value * factor)
}

fn from_canonical(value: f64, unit: Option<&str>, canonical: &str) -> f64 {
    convert(value, Some(canonical), unit.unwrap_or(canonical)).unwrap_or(value)
}

fn base_name(name: &str) -> String {
    let (_, name) = datum_category(name);
    let upper = name.to_ascii_uppercase();
    upper
        .rsplit_once(':')
        .filter(|(_, index)| index.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(upper.clone(), |(base, _)| base.to_owned())
}

impl ObjectState {
    pub(super) fn read(&self, datum: &Datum, frame: Frame<'_>) -> Option<f64> {
        let position = &self.object.position;
        let unit = datum.unit.as_deref();
        let (value, canonical) = match base_name(&datum.name).as_str() {
            "PLANE LATITUDE" | "GPS POSITION LAT" => (position.latitude_deg, "degrees"),
            "PLANE LONGITUDE" | "GPS POSITION LON" => (position.longitude_deg, "degrees"),
            "PLANE ALTITUDE" | "GPS POSITION ALT" | "INDICATED ALTITUDE" => {
                (position.altitude_m, "meters")
            }
            "PLANE PITCH DEGREES" | "ATTITUDE INDICATOR PITCH DEGREES" => {
                (position.pitch_deg, "degrees")
            }
            "PLANE BANK DEGREES" | "ATTITUDE INDICATOR BANK DEGREES" => {
                (position.bank_deg, "degrees")
            }
            "PLANE HEADING DEGREES TRUE"
            | "PLANE HEADING DEGREES MAGNETIC"
            | "PLANE HEADING DEGREES GYRO"
            | "HEADING INDICATOR"
            | "MAGNETIC COMPASS"
            | "GPS GROUND TRUE HEADING" => (position.heading_deg, "degrees"),
            "AIRSPEED INDICATED" | "AIRSPEED TRUE" | "AIRSPEED SELECT INDICATED OR TRUE" => {
                (position.airspeed_knots, "knots")
            }
            "GROUND VELOCITY" | "GPS GROUND SPEED" => (
                self.velocity[0].hypot(self.velocity[2]),
                "meters per second",
            ),
            "TOTAL VELOCITY" => (
                (self.velocity[0].powi(2) + self.velocity[1].powi(2) + self.velocity[2].powi(2))
                    .sqrt(),
                "meters per second",
            ),
            "VERTICAL SPEED" => (self.velocity[1], "meters per second"),
            "VELOCITY WORLD X" => (self.velocity[0], "meters per second"),
            "VELOCITY WORLD Y" => (self.velocity[1], "meters per second"),
            "VELOCITY WORLD Z" => (self.velocity[2], "meters per second"),
            "VELOCITY BODY X" | "VELOCITY BODY Y" | "VELOCITY BODY Z" => {
                let heading = position.heading_deg.to_radians();
                let (east, up, north) = (self.velocity[0], self.velocity[1], self.velocity[2]);
                let value = match base_name(&datum.name).as_str() {
                    // Right and forward in the horizontal plane;
                    // pitch and bank are not folded in.
                    "VELOCITY BODY X" => east * heading.cos() - north * heading.sin(),
                    "VELOCITY BODY Y" => up,
                    _ => east * heading.sin() + north * heading.cos(),
                };
                (value, "meters per second")
            }
            "SIM ON GROUND" => (f64::from(position.on_ground), "bool"),
            "PLANE ALT ABOVE GROUND" if position.on_ground => (0.0, "meters"),
            "SIMULATION TIME" => (frame.simulation_seconds, "seconds"),
            "SIMULATION RATE" => (f64::from(frame.sim_speed), "number"),
            "IS SLEW ACTIVE" => (0.0, "bool"),
            "TITLE" | "STRUCT LATLONALT" | "STRUCT LATLONALT PBH" => (0.0, "number"),
            name => {
                // Systems datums an AI object has no model for
                // read back what the owner set, else zero.
                return Some(match self.numbers.get(name) {
                    Some((value, stored)) => {
                        convert(*value, stored.as_deref(), unit.unwrap_or("number"))
                            .unwrap_or(*value)
                    }
                    None => 0.0,
                });
            }
        };
        Some(from_canonical(value, unit, canonical))
    }

    pub(super) fn encode(&self, datum: &Datum, frame: Frame<'_>) -> Vec<u8> {
        if datum.data_type == 15 {
            let position = &self.object.position;
            let mut bytes = Vec::with_capacity(24);
            for value in [
                position.latitude_deg,
                position.longitude_deg,
                position.altitude_m,
            ] {
                bytes.extend(value.to_le_bytes());
            }
            return bytes;
        }
        if datum.data_type == 16 {
            let heading = self.object.position.heading_deg.to_radians();
            let (east, up, north) = (self.velocity[0], self.velocity[1], self.velocity[2]);
            let mut bytes = Vec::with_capacity(24);
            for value in [
                east * heading.cos() - north * heading.sin(),
                up,
                east * heading.sin() + north * heading.cos(),
            ] {
                bytes.extend(value.to_le_bytes());
            }
            return bytes;
        }
        if is_string_type(datum.data_type) {
            let name = base_name(&datum.name);
            let text = match name.as_str() {
                "TITLE" => self.object.title.clone(),
                "ATC ID" => self
                    .strings
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| self.object.tail_number.clone()),
                _ => self.strings.get(&name).cloned().unwrap_or_default(),
            };
            return fixed_string(&text, data_size(datum.data_type));
        }
        let value = self.read(datum, frame).unwrap_or(0.0);
        match datum.data_type {
            1 => (value as i32).to_le_bytes().to_vec(),
            2 => (value as i64).to_le_bytes().to_vec(),
            3 => (value as f32).to_le_bytes().to_vec(),
            _ => value.to_le_bytes().to_vec(),
        }
    }

    /// Apply one set datum. Position and attitude are checked
    /// by the caller against the whole definition before any
    /// of it is applied.
    pub(super) fn set(&mut self, datum: &Datum, value: f64) {
        let position = &mut self.object.position;
        let unit = datum.unit.as_deref();
        match base_name(&datum.name).as_str() {
            "PLANE LATITUDE" | "GPS POSITION LAT" => {
                position.latitude_deg = convert(value, unit, "degrees").unwrap_or(value)
            }
            "PLANE LONGITUDE" | "GPS POSITION LON" => {
                position.longitude_deg = convert(value, unit, "degrees")
                    .unwrap_or(value)
                    .rem_euclid(360.0);
                if position.longitude_deg > 180.0 {
                    position.longitude_deg -= 360.0;
                }
            }
            "PLANE ALTITUDE" | "GPS POSITION ALT" | "INDICATED ALTITUDE" => {
                position.altitude_m = convert(value, unit, "meters").unwrap_or(value)
            }
            "PLANE PITCH DEGREES" | "ATTITUDE INDICATOR PITCH DEGREES" => {
                position.pitch_deg = convert(value, unit, "degrees").unwrap_or(value)
            }
            "PLANE BANK DEGREES" | "ATTITUDE INDICATOR BANK DEGREES" => {
                position.bank_deg = convert(value, unit, "degrees").unwrap_or(value)
            }
            "PLANE HEADING DEGREES TRUE"
            | "PLANE HEADING DEGREES MAGNETIC"
            | "PLANE HEADING DEGREES GYRO"
            | "HEADING INDICATOR"
            | "MAGNETIC COMPASS" => {
                position.heading_deg = convert(value, unit, "degrees")
                    .unwrap_or(value)
                    .rem_euclid(360.0)
            }
            "AIRSPEED INDICATED" | "AIRSPEED TRUE" | "AIRSPEED SELECT INDICATED OR TRUE" => {
                position.airspeed_knots = convert(value, unit, "knots").unwrap_or(value)
            }
            "SIM ON GROUND" => position.on_ground = value != 0.0,
            "VELOCITY WORLD X" => {
                self.velocity[0] = convert(value, unit, "meters per second").unwrap_or(value)
            }
            "VELOCITY WORLD Y" | "VERTICAL SPEED" => {
                self.velocity[1] = convert(value, unit, "meters per second").unwrap_or(value)
            }
            "VELOCITY WORLD Z" => {
                self.velocity[2] = convert(value, unit, "meters per second").unwrap_or(value)
            }
            name => {
                self.numbers
                    .insert(name.to_owned(), (value, datum.unit.clone()));
            }
        }
    }

    pub(super) fn set_string(&mut self, datum: &Datum, text: String) {
        self.strings.insert(base_name(&datum.name), text);
    }

    /// Derive velocity from a position change over sim time,
    /// so ground speed and vertical speed follow an owner
    /// driving the object by position alone.
    pub(super) fn moved(&mut self, before: AiPosition, seconds: f64) {
        let after = self.object.position;
        if let Some(last) = self.last_position_set {
            let dt = seconds - last;
            if dt > 0.01 && dt < 10.0 {
                let north =
                    (after.latitude_deg - before.latitude_deg).to_radians() * EARTH_RADIUS_M;
                let east = (after.longitude_deg - before.longitude_deg).to_radians()
                    * EARTH_RADIUS_M
                    * before.latitude_deg.to_radians().cos();
                let velocity = [
                    east / dt,
                    (after.altitude_m - before.altitude_m) / dt,
                    north / dt,
                ];
                if velocity.iter().all(|value| value.abs() < 400.0) {
                    self.velocity = velocity;
                }
            }
        }
        self.last_position_set = Some(seconds);
    }
}
