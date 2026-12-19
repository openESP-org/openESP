//! SimConnect-compatible server over TCP and, on Windows, a named
//! pipe, speaking the FSX SP2 wire protocol (version 4) that
//! Prepar3D inherited and the MSFS KittyHawk (5) and SunRise (6)
//! extensions: 16-byte
//! send headers with the type ORed with 0xf0000000, 12-byte receive
//! headers, 256-byte padded strings, arguments in API declaration
//! order. This is a tested core subset, not the whole API. Supported
//! calls are listed in [`SUPPORTED`]; anything else gets a
//! SIMCONNECT_EXCEPTION error reply naming the send id, never silence
//! or a faked success. FSUIPC offsets are not implemented.
//!
//! The hub owns no simulator state. The app polls it once per frame
//! with its variables, and client reader threads only move packets.

mod ai;
mod calls;
mod client_data;
mod config;
mod facilities;
mod launch;
mod msfs;
mod pipe;
mod weather;

pub use config::{
    CUSTOM_PIPE, CommConfig, CommProtocol, DEFAULT_PIPE, REGISTRY_KEY, REGISTRY_PORT_VALUE,
    RegistryPort, default_msfs, parse_simconnect_xml,
};
pub use launch::{
    ExitPolicy, ExternalApp, Launcher, split_command_line, validate as validate_external_app,
};

pub use ai::{AiCreate, AiKind, AiObject, AiPosition};
pub use calls::{CameraOffset, MenuItem, Overlay, OverlayText};
use esp_script::{Host, Reference, Value};
use esp_sim::variables::Variables;
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc::{self, Receiver, Sender},
};

pub const SUPPORTED: &[&str] = &[
    "SimConnect_Open",
    "SimConnect_MapClientEventToSimEvent (empty name is a client-only custom event)",
    "SimConnect_TransmitClientEvent (user object; delivered to clients that mapped the name)",
    "SimConnect_SetSystemEventState",
    "SimConnect_AddClientEventToNotificationGroup (stored; priority masking not applied)",
    "SimConnect_RemoveClientEvent",
    "SimConnect_SetNotificationGroupPriority (stored; masking not applied)",
    "SimConnect_ClearNotificationGroup",
    "SimConnect_RequestNotificationGroup (no dialog mode; nothing to deliver)",
    "SimConnect_CameraSetRelative6DOF (offset applied by the app; bank rolls the view)",
    "SimConnect_AddToDataDefinition",
    "SimConnect_ClearDataDefinition",
    "SimConnect_RequestDataOnSimObject (user and AI objects, all periods, changed and tagged flags)",
    "SimConnect_RequestDataOnSimObjectType (user and AI aircraft; radius filters AI objects)",
    "SimConnect_SetDataOnSimObject (user and released AI objects; numeric and fixed string datums, L: variables)",
    "SimConnect_AICreateNonATCAircraft / AICreateParkedATCAircraft / AICreateSimulatedObject (model loaded by title; assigned object id, CREATE_OBJECT_FAILED when the title or model cannot load)",
    "SimConnect_AIReleaseControl / AIRemoveObject (owner only)",
    "SimConnect_AICreateEnrouteATCAircraft and AISetAircraftFlightPlan return exceptions (no flight plan or ATC model)",
    "SimConnect_SubscribeToSystemEvent",
    "SimConnect_UnsubscribeFromSystemEvent",
    "SimConnect_MapClientDataNameToID",
    "SimConnect_CreateClientData",
    "SimConnect_AddToClientDataDefinition",
    "SimConnect_ClearClientDataDefinition",
    "SimConnect_RequestClientData (including on-set period)",
    "SimConnect_SetClientData",
    "SimConnect_RequestFacilitiesList (airports and navaids near the aircraft)",
    "SimConnect_SubscribeToFacilities",
    "SimConnect_UnsubscribeToFacilities",
    "SimConnect_WeatherRequestInterpolatedObservation (ambient conditions as METAR)",
    "SimConnect_WeatherRequestObservationAtStation",
    "SimConnect_WeatherRequestObservationAtNearestStation",
    "SimConnect_WeatherCreateStation",
    "SimConnect_WeatherRemoveStation",
    "SimConnect_WeatherSetObservation (wind, visibility, temperature, pressure)",
    "SimConnect_WeatherRequestCloudState (uniform cover grid)",
    "SimConnect_RequestSystemState (AircraftLoaded, Sim, DialogMode, FlightLoaded, FlightPlan)",
    "SimConnect_MenuAddItem / MenuDeleteItem / MenuAddSubItem / MenuDeleteSubItem (drawn in the sim menu bar)",
    "SimConnect_Text (print, scroll and menu text drawn over the scene; digit keys pick menu choices)",
    "SimConnect_TransmitClientEvent_EX1 (five data words; EVENT_EX1 to protocol 5/6 clients)",
    "SimConnect_RequestFacilitiesList_EX1 / SubscribeToFacilities_EX1 / UnsubscribeToFacilities_EX1",
    "SimConnect_AddToFacilityDefinition / RequestFacilityData / RequestFacilityData_EX1 (flat field subset)",
    "SimConnect_EnumerateInputEvents / GetInputEvent / SetInputEvent / SubscribeInputEvent / UnsubscribeInputEvent / EnumerateInputEventParams (B:, H: and L: variables)",
];

const PROTOCOL: u32 = 6;
const SEND_MASK: u32 = 0xf000_0000;
const MAX_PACKET: usize = 1 << 20;
const OBJECT_USER: u32 = 0;

// Send packet types.
const OPEN: u32 = 0x01;
const CLOSE: u32 = 0x02;
const MAP_CLIENT_EVENT: u32 = 0x04;
const TRANSMIT_CLIENT_EVENT: u32 = 0x05;
const SET_SYSTEM_EVENT_STATE: u32 = 0x06;
const ADD_TO_NOTIFICATION_GROUP: u32 = 0x07;
const REMOVE_CLIENT_EVENT: u32 = 0x08;
const SET_NOTIFICATION_GROUP_PRIORITY: u32 = 0x09;
const CLEAR_NOTIFICATION_GROUP: u32 = 0x0a;
const REQUEST_NOTIFICATION_GROUP: u32 = 0x0b;
const ADD_TO_DATA_DEFINITION: u32 = 0x0c;
const CLEAR_DATA_DEFINITION: u32 = 0x0d;
const REQUEST_DATA: u32 = 0x0e;
const REQUEST_DATA_BY_TYPE: u32 = 0x0f;
const SET_DATA: u32 = 0x10;
const SUBSCRIBE_SYSTEM_EVENT: u32 = 0x17;
const UNSUBSCRIBE_SYSTEM_EVENT: u32 = 0x18;
const REQUEST_SYSTEM_STATE: u32 = 0x35;

// Receive packet ids.
const RECV_EXCEPTION: u32 = 1;
const RECV_OPEN: u32 = 2;
const RECV_EVENT: u32 = 4;
const RECV_EVENT_FRAME: u32 = 7;
const RECV_SIMOBJECT_DATA: u32 = 8;
const RECV_SIMOBJECT_DATA_BYTYPE: u32 = 9;
const RECV_SYSTEM_STATE: u32 = 15;
const RECV_EVENT_FILENAME: u32 = 6;

// SIMCONNECT_EXCEPTION values used here.
const EXCEPTION_ERROR: u32 = 1;
const EXCEPTION_ILLEGAL_OPERATION: u32 = 25;
const EXCEPTION_UNRECOGNIZED_ID: u32 = 3;
const EXCEPTION_UNOPENED: u32 = 4;
const EXCEPTION_VERSION_MISMATCH: u32 = 5;
const EXCEPTION_NAME_UNRECOGNIZED: u32 = 7;
const EXCEPTION_EVENT_ID_DUPLICATE: u32 = 9;
const EXCEPTION_INVALID_DATA_TYPE: u32 = 18;
const EXCEPTION_DEFINITION_ERROR: u32 = 28;
const EXCEPTION_INVALID_ENUM: u32 = 27;
const EXCEPTION_INVALID_DATA_SIZE: u32 = 19;
const EXCEPTION_DUPLICATE_ID: u32 = 29;
const EXCEPTION_DATUM_ID: u32 = 30;
const EXCEPTION_OUT_OF_BOUNDS: u32 = 31;
const EXCEPTION_ALREADY_CREATED: u32 = 32;
const EXCEPTION_WEATHER_INVALID_METAR: u32 = 14;
const EXCEPTION_WEATHER_UNABLE_TO_GET_OBSERVATION: u32 = 15;
const EXCEPTION_WEATHER_UNABLE_TO_CREATE_STATION: u32 = 16;
const EXCEPTION_WEATHER_UNABLE_TO_REMOVE_STATION: u32 = 17;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FacilityKind {
    #[default]
    Airport,
    Waypoint,
    Ndb,
    Vor,
}

/// A facility the world knows about, for facilities lists. The
/// navaid fields stay zero for airports; waypoint altitude is
/// zero because the BGL waypoint record carries none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facility {
    pub kind: FacilityKind,
    pub ident: String,
    pub region: String,
    pub latitude: f64,
    pub longitude: f64,
    pub altitude_m: f64,
    pub mag_var_deg: f32,
    pub frequency_hz: u32,
    /// SIMCONNECT_RECV_ID_VOR_LIST flags: 1 nav signal,
    /// 2 localizer, 4 glide slope, 8 DME.
    pub vor_flags: u32,
    pub localizer_deg: f32,
    pub glide_latitude: f64,
    pub glide_longitude: f64,
    pub glide_altitude_m: f64,
    pub glide_slope_deg: f32,
}

impl Facility {
    pub fn airport(
        ident: String,
        region: String,
        latitude: f64,
        longitude: f64,
        altitude_m: f64,
    ) -> Self {
        Self {
            ident,
            region,
            latitude,
            longitude,
            altitude_m,
            ..Self::default()
        }
    }
}

/// A weather station observation, for weather requests.
#[derive(Clone, Debug, Default)]
pub struct WeatherStation {
    pub ident: String,
    pub latitude: f64,
    pub longitude: f64,
    pub wind_direction: Option<f64>,
    pub wind_knots: Option<f64>,
    pub gust_knots: Option<f64>,
    pub visibility_m: Option<f64>,
    pub temperature_c: Option<f64>,
    pub dewpoint_c: Option<f64>,
    pub pressure_hpa: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Frame<'a> {
    pub simulation_seconds: f64,
    pub frame_rate: f32,
    pub sim_speed: f32,
    pub paused: bool,
    pub aircraft_title: &'a str,
    pub facilities: &'a [Facility],
    pub weather_stations: &'a [WeatherStation],
}

#[derive(Clone)]
struct Datum {
    name: String,
    unit: Option<String>,
    data_type: u32,
    epsilon: f32,
    datum_id: u32,
}

struct Request {
    define_id: u32,
    object: u32,
    period: u32,
    flags: u32,
    origin: u32,
    interval: u32,
    limit: u32,
    sent: u32,
    skipped: u32,
    last_second: i64,
    last_values: Vec<Option<f64>>,
}

#[derive(Default)]
struct Session {
    opened: bool,
    name: String,
    protocol: u32,
    input_subscriptions: HashMap<u64, Option<Value>>,
    facility_definitions: HashMap<u32, Vec<String>>,
    facility_subscriptions_ex1: HashMap<u32, (u32, u32)>,
    definitions: HashMap<u32, Vec<Datum>>,
    requests: HashMap<u32, Request>,
    events: HashMap<u32, String>,
    subscriptions: HashMap<u32, String>,
    system_event_state: HashMap<u32, bool>,
    aircraft_loaded_sent: bool,
    notification_groups: HashMap<u32, Vec<(u32, bool)>>,
    group_priorities: HashMap<u32, u32>,
    last_second_event: i64,
    last_4sec_event: i64,
    last_6hz_event: i64,
    loaded_title: String,
    client_data_names: HashMap<u32, String>,
    client_definitions: HashMap<u32, Vec<client_data::ClientDatum>>,
    client_requests: HashMap<u32, client_data::ClientRequest>,
    facility_subscriptions: HashMap<u32, u32>,
    // Snapshot last sent to this session, so subscribing in the
    // same poll as a facilities change does not send it twice.
    facility_sent: Vec<Facility>,
}

enum Message {
    Connected(u64, Sender<Vec<u8>>),
    Packet(u64, Vec<u8>),
    Closed(u64),
}

pub struct Hub {
    diagnostic: bool,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    writers: HashMap<u64, Sender<Vec<u8>>>,
    sessions: HashMap<u64, Session>,
    last_paused: bool,
    last_title: String,
    client_areas: HashMap<String, client_data::Area>,
    last_facilities: Vec<Facility>,
    created_stations: HashMap<String, weather::CreatedStation>,
    camera: Option<(u64, CameraOffset)>,
    menu_items: Vec<(u64, MenuItem)>,
    text: Option<calls::TextState>,
    ai_objects: Vec<ai::ObjectState>,
    ai_pending: HashMap<u64, ai::PendingCreate>,
    ai_queue: Vec<AiCreate>,
    next_ai_token: u64,
    next_object_id: u32,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            diagnostic: std::env::var_os("OPENESP_SIMCONNECT_LOG").is_some(),
            sender,
            receiver,
            writers: HashMap::new(),
            sessions: HashMap::new(),
            last_paused: false,
            last_title: String::new(),
            client_areas: HashMap::new(),
            last_facilities: Vec::new(),
            created_stations: HashMap::new(),
            camera: None,
            menu_items: Vec::new(),
            text: None,
            ai_objects: Vec::new(),
            ai_pending: HashMap::new(),
            ai_queue: Vec::new(),
            next_ai_token: 1,
            next_object_id: 1,
        }
    }

    /// Start accepting SimConnect clients on an already-bound
    /// listener. Binding is the caller's choice; the app binds
    /// loopback only unless told otherwise.
    pub fn add_listener(&self, listener: TcpListener) {
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let _ = stream.set_nodelay(true);
                let Ok(write_half) = stream.try_clone() else {
                    continue;
                };
                if !accept_client(&sender, Box::new(stream), Box::new(write_half)) {
                    return;
                }
            }
        });
    }

    pub fn spawn(listener: TcpListener) -> Self {
        let hub = Self::new();
        hub.add_listener(listener);
        hub
    }

    pub fn client_count(&self) -> usize {
        self.sessions
            .values()
            .filter(|session| session.opened)
            .count()
    }

    /// Log every packet id, name and exception to stderr.
    /// Also enabled by OPENESP_SIMCONNECT_LOG in the environment.
    pub fn set_diagnostic(&mut self, enabled: bool) {
        self.diagnostic = enabled;
    }

    fn send(&self, client: u64, mut packet: Vec<u8>) {
        // Reply in the protocol the client opened with.
        if packet.len() >= 12
            && let Some(session) = self.sessions.get(&client)
            && session.protocol != 0
        {
            packet[4..8].copy_from_slice(&session.protocol.to_le_bytes());
        }
        if let Some(writer) = self.writers.get(&client) {
            let _ = writer.send(packet);
        }
    }

    fn exception(&self, client: u64, exception: u32, send_id: u32, index: u32) {
        if self.diagnostic {
            eprintln!(
                "simconnect: exception {exception} for send {send_id} index {index} to client {client}"
            );
        }
        let mut packet = recv_header(RECV_EXCEPTION);
        packet.extend(exception.to_le_bytes());
        packet.extend(send_id.to_le_bytes());
        packet.extend(index.to_le_bytes());
        self.send(client, finish(packet));
    }

    /// Apply queued client packets and send due periodic data and
    /// system events. Call once per rendered frame.
    pub fn poll(&mut self, variables: &mut Variables, frame: Frame<'_>) {
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                Message::Connected(id, writer) => {
                    self.writers.insert(id, writer);
                    self.sessions.insert(id, Session::default());
                }
                Message::Closed(id) => {
                    self.clear_ai(id);
                    self.writers.remove(&id);
                    self.sessions.remove(&id);
                    if self.camera.is_some_and(|(owner, _)| owner == id) {
                        self.camera = None;
                    }
                    self.clear_overlay(id);
                }
                Message::Packet(id, packet) => self.handle(id, &packet, variables, frame),
            }
        }
        let title_changed =
            frame.aircraft_title != self.last_title && !frame.aircraft_title.is_empty();
        let pause_changed = frame.paused != self.last_paused;
        self.last_title = frame.aircraft_title.to_owned();
        self.last_paused = frame.paused;
        self.facilities_changed(frame);
        self.input_event_changes(variables);
        self.expire_text(frame.simulation_seconds);
        let clients: Vec<u64> = self.sessions.keys().copied().collect();
        for client in clients {
            self.periodic(client, variables, frame);
            self.periodic_client_data(client, frame);
            let subscriptions: Vec<(u32, String, bool)> = self
                .sessions
                .get(&client)
                .map(|session| {
                    session
                        .subscriptions
                        .iter()
                        .map(|(id, name)| {
                            (
                                *id,
                                name.clone(),
                                session.system_event_state.get(id).copied().unwrap_or(true),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            for (event_id, name, enabled) in subscriptions {
                if !enabled {
                    continue;
                }
                match name.to_ascii_lowercase().as_str() {
                    "frame" => {
                        let mut packet = recv_header(RECV_EVENT_FRAME);
                        packet.extend(0u32.to_le_bytes());
                        packet.extend(event_id.to_le_bytes());
                        packet.extend(0u32.to_le_bytes());
                        packet.extend(frame.frame_rate.to_le_bytes());
                        packet.extend(frame.sim_speed.to_le_bytes());
                        self.send(client, finish(packet));
                    }
                    "1sec" => {
                        let second = frame.simulation_seconds.floor() as i64;
                        if second != self.sessions[&client].last_second_event {
                            self.sessions
                                .get_mut(&client)
                                .expect("session")
                                .last_second_event = second;
                            self.event(client, event_id, 0);
                        }
                    }
                    "4sec" => {
                        let tick = (frame.simulation_seconds / 4.0).floor() as i64;
                        if tick != self.sessions[&client].last_4sec_event {
                            self.sessions
                                .get_mut(&client)
                                .expect("session")
                                .last_4sec_event = tick;
                            self.event(client, event_id, 0);
                        }
                    }
                    "6hz" => {
                        let tick = (frame.simulation_seconds * 6.0).floor() as i64;
                        if tick != self.sessions[&client].last_6hz_event {
                            self.sessions
                                .get_mut(&client)
                                .expect("session")
                                .last_6hz_event = tick;
                            self.event(client, event_id, 0);
                        }
                    }
                    "sim" if pause_changed => {
                        self.event(client, event_id, u32::from(!frame.paused));
                    }
                    "pause" if pause_changed => {
                        self.event(client, event_id, u32::from(frame.paused));
                    }
                    "aircraftloaded"
                        if title_changed
                            && self.sessions[&client].loaded_title != frame.aircraft_title =>
                    {
                        self.sessions
                            .get_mut(&client)
                            .expect("session")
                            .loaded_title = frame.aircraft_title.to_owned();
                        let mut packet = recv_header(RECV_EVENT_FILENAME);
                        packet.extend(0u32.to_le_bytes());
                        packet.extend(event_id.to_le_bytes());
                        packet.extend(0u32.to_le_bytes());
                        packet.extend(fixed_string(frame.aircraft_title, 260));
                        packet.extend(0u32.to_le_bytes());
                        self.send(client, finish(packet));
                    }
                    _ => {}
                }
            }
        }
    }

    fn event(&self, client: u64, event_id: u32, data: u32) {
        let mut packet = recv_header(RECV_EVENT);
        packet.extend(0u32.to_le_bytes());
        packet.extend(event_id.to_le_bytes());
        packet.extend(data.to_le_bytes());
        self.send(client, finish(packet));
    }

    /// Notify every client that mapped this sim event name (or, for a
    /// client-only custom event, the same event id), including the
    /// sender, as the real server does.
    fn deliver_event(&self, name: &str, event_id: u32, data: u32) {
        for (client, session) in &self.sessions {
            if !session.opened {
                continue;
            }
            for (mapped_id, mapped_name) in &session.events {
                let matches = if name.is_empty() {
                    mapped_name.is_empty() && *mapped_id == event_id
                } else {
                    mapped_name.eq_ignore_ascii_case(name)
                };
                if matches {
                    self.event(*client, *mapped_id, data);
                }
            }
        }
    }

    fn handle(&mut self, client: u64, packet: &[u8], variables: &mut Variables, frame: Frame<'_>) {
        if packet.len() < 16 {
            return;
        }
        let protocol = u32_at(packet, 4);
        let kind = u32_at(packet, 8) & !SEND_MASK;
        let send_id = u32_at(packet, 12);
        let body = &packet[16..];
        if self.diagnostic {
            eprintln!(
                "simconnect: packet {} ({kind:#04x}) send {send_id} protocol {protocol} {} bytes from client {client}",
                packet_name(kind),
                packet.len()
            );
        }
        if kind != OPEN && !self.sessions.get(&client).is_some_and(|s| s.opened) {
            self.exception(client, EXCEPTION_UNOPENED, send_id, 0);
            return;
        }
        match kind {
            OPEN => self.open(client, protocol, send_id, body, frame),
            CLOSE => {
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.opened = false;
                }
                if self.camera.is_some_and(|(owner, _)| owner == client) {
                    self.camera = None;
                }
                self.clear_overlay(client);
                self.clear_ai(client);
            }
            REQUEST_NOTIFICATION_GROUP => {
                // Events are requested for dialog mode, which never
                // happens here (DialogMode state reads 0), so there
                // is nothing to store or deliver.
                if body_u32(body, 0).is_none() {
                    self.exception(client, EXCEPTION_ERROR, send_id, 0);
                }
            }
            MAP_CLIENT_EVENT => {
                let (Some(event_id), Some(name)) = (body_u32(body, 0), body_string(body, 4)) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let session = self.sessions.get_mut(&client).expect("session");
                if session.events.contains_key(&event_id) && session.events[&event_id] != name {
                    return self.exception(client, EXCEPTION_EVENT_ID_DUPLICATE, send_id, 0);
                }
                session.events.insert(event_id, name);
            }
            TRANSMIT_CLIENT_EVENT => {
                let (Some(object), Some(event_id), Some(data)) =
                    (body_u32(body, 0), body_u32(body, 4), body_u32(body, 8))
                else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if object != OBJECT_USER {
                    let exception = if self.ai_state(object).is_some() {
                        EXCEPTION_ILLEGAL_OPERATION
                    } else {
                        EXCEPTION_UNRECOGNIZED_ID
                    };
                    return self.exception(client, exception, send_id, 0);
                }
                let name = self
                    .sessions
                    .get(&client)
                    .and_then(|session| session.events.get(&event_id).cloned());
                match name {
                    Some(name) => {
                        // An empty name is a client-only custom event: no
                        // simulator dispatch, delivery only.
                        if !name.is_empty()
                            && variables
                                .dispatch_event(&name, Value::Number(f64::from(data as i32)))
                                .is_err()
                        {
                            self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0);
                            return;
                        }
                        self.deliver_event(&name, event_id, data);
                    }
                    None => self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0),
                }
            }
            SET_SYSTEM_EVENT_STATE => {
                let (Some(event_id), Some(state)) = (body_u32(body, 0), body_u32(body, 4)) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.system_event_state.insert(event_id, state != 0);
                }
            }
            ADD_TO_NOTIFICATION_GROUP => {
                let fields: Option<Vec<u32>> =
                    (0..3).map(|index| body_u32(body, index * 4)).collect();
                let Some(fields) = fields else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    let group = session.notification_groups.entry(fields[0]).or_default();
                    if !group.iter().any(|(event, _)| *event == fields[1]) {
                        group.push((fields[1], fields[2] != 0));
                    }
                }
            }
            REMOVE_CLIENT_EVENT => {
                let (Some(group_id), Some(event_id)) = (body_u32(body, 0), body_u32(body, 4))
                else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client)
                    && let Some(group) = session.notification_groups.get_mut(&group_id)
                {
                    group.retain(|(event, _)| *event != event_id);
                }
            }
            SET_NOTIFICATION_GROUP_PRIORITY => {
                let (Some(group_id), Some(priority)) = (body_u32(body, 0), body_u32(body, 4))
                else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.group_priorities.insert(group_id, priority);
                }
            }
            CLEAR_NOTIFICATION_GROUP => {
                let Some(group_id) = body_u32(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.notification_groups.remove(&group_id);
                    session.group_priorities.remove(&group_id);
                }
            }
            ADD_TO_DATA_DEFINITION => {
                let parsed = (|| {
                    Some((
                        body_u32(body, 0)?,
                        body_string(body, 4)?,
                        body_string(body, 4 + 256)?,
                        body_u32(body, 4 + 512)?,
                        f32::from_le_bytes(body.get(4 + 516..4 + 520)?.try_into().ok()?),
                        body_u32(body, 4 + 520)?,
                    ))
                })();
                let Some((define_id, name, unit, data_type, epsilon, datum_id)) = parsed else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if !matches!(data_type, 1..=10 | 15 | 16) {
                    return self.exception(client, EXCEPTION_INVALID_DATA_TYPE, send_id, 0);
                }
                // Validate the datum now, as the real server does, so
                // a bad name fails at definition time. Names the
                // simulator publishes conditionally (engines, gear and
                // so on) are accepted before their first publish and
                // read as zero until then, as on the real server.
                let known = if is_string_type(data_type) {
                    known_string_datum(&name)
                } else {
                    read_datum(variables, &name, unit_option(&unit), frame).is_some()
                        || known_datum(&name)
                };
                if !known {
                    return self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0);
                }
                let session = self.sessions.get_mut(&client).expect("session");
                let definition = session.definitions.entry(define_id).or_default();
                if definition.len() >= 1000 {
                    return self.exception(client, EXCEPTION_DEFINITION_ERROR, send_id, 0);
                }
                definition.push(Datum {
                    name,
                    unit: unit_option(&unit).map(str::to_owned),
                    data_type,
                    epsilon,
                    datum_id,
                });
            }
            CLEAR_DATA_DEFINITION => {
                let Some(define_id) = body_u32(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.definitions.remove(&define_id);
                    session
                        .requests
                        .retain(|_, request| request.define_id != define_id);
                }
            }
            REQUEST_DATA => {
                let fields: Option<Vec<u32>> =
                    (0..8).map(|index| body_u32(body, index * 4)).collect();
                let Some(fields) = fields else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let (request_id, define_id, object, period, flags, origin, interval, limit) = (
                    fields[0], fields[1], fields[2], fields[3], fields[4], fields[5], fields[6],
                    fields[7],
                );
                if object != OBJECT_USER && self.ai_state(object).is_none() {
                    return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
                }
                if period > 4 {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                }
                let known = self
                    .sessions
                    .get(&client)
                    .is_some_and(|session| session.definitions.contains_key(&define_id));
                if !known {
                    return self.exception(client, EXCEPTION_DEFINITION_ERROR, send_id, 0);
                }
                if period == 0 {
                    if let Some(session) = self.sessions.get_mut(&client) {
                        session.requests.remove(&request_id);
                    }
                    return;
                }
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.requests.insert(
                        request_id,
                        Request {
                            define_id,
                            object,
                            period,
                            flags,
                            origin,
                            interval,
                            limit,
                            sent: 0,
                            skipped: 0,
                            last_second: i64::MIN,
                            last_values: Vec::new(),
                        },
                    );
                }
                if period == 1 {
                    self.send_data(client, request_id, variables, frame, true);
                    if let Some(session) = self.sessions.get_mut(&client) {
                        session.requests.remove(&request_id);
                    }
                }
            }
            REQUEST_DATA_BY_TYPE => {
                let fields: Option<Vec<u32>> =
                    (0..4).map(|index| body_u32(body, index * 4)).collect();
                let Some(fields) = fields else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let (request_id, define_id, radius, object_type) =
                    (fields[0], fields[1], fields[2], fields[3]);
                let known = self
                    .sessions
                    .get(&client)
                    .is_some_and(|session| session.definitions.contains_key(&define_id));
                if !known {
                    return self.exception(client, EXCEPTION_DEFINITION_ERROR, send_id, 0);
                }
                if object_type <= 5 {
                    self.send_by_type(
                        client,
                        request_id,
                        define_id,
                        radius,
                        object_type,
                        variables,
                        frame,
                    );
                } else {
                    self.exception(client, EXCEPTION_INVALID_ENUM, send_id, 0);
                }
            }
            SET_DATA => self.set_data(client, send_id, body, variables, frame),
            SUBSCRIBE_SYSTEM_EVENT => {
                let (Some(event_id), Some(name)) = (body_u32(body, 0), body_string(body, 4)) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                // Events that cannot happen here (crash, flight
                // load) are accepted and simply never fire, as on
                // a quiet real server. ObjectAdded and
                // ObjectRemoved fire for AI objects.
                if !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "frame"
                        | "sim"
                        | "pause"
                        | "simstart"
                        | "simstop"
                        | "aircraftloaded"
                        | "1sec"
                        | "4sec"
                        | "6hz"
                        | "flightloaded"
                        | "flightsaved"
                        | "flightplanactivated"
                        | "objectadded"
                        | "objectremoved"
                        | "crash"
                        | "crashreset"
                        | "sound"
                        | "view"
                ) {
                    return self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0);
                }
                let session = self.sessions.get_mut(&client).expect("session");
                session.subscriptions.insert(event_id, name.clone());
                if name.eq_ignore_ascii_case("simstart") && !session.aircraft_loaded_sent {
                    session.aircraft_loaded_sent = true;
                    self.event(client, event_id, 0);
                }
                if name.eq_ignore_ascii_case("aircraftloaded") && !frame.aircraft_title.is_empty() {
                    if let Some(session) = self.sessions.get_mut(&client) {
                        session.loaded_title = frame.aircraft_title.to_owned();
                    }
                    let mut packet = recv_header(RECV_EVENT_FILENAME);
                    packet.extend(0u32.to_le_bytes());
                    packet.extend(event_id.to_le_bytes());
                    packet.extend(0u32.to_le_bytes());
                    packet.extend(fixed_string(frame.aircraft_title, 260));
                    packet.extend(0u32.to_le_bytes());
                    self.send(client, finish(packet));
                }
            }
            UNSUBSCRIBE_SYSTEM_EVENT => {
                let Some(event_id) = body_u32(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.subscriptions.remove(&event_id);
                }
            }
            REQUEST_SYSTEM_STATE => {
                let (Some(request_id), Some(state)) = (body_u32(body, 0), body_string(body, 4))
                else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let (integer, float, text): (u32, f32, String) = match state
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "aircraftloaded" => (0, 0.0, frame.aircraft_title.to_owned()),
                    "sim" => (u32::from(!frame.paused), 0.0, String::new()),
                    "dialogmode" => (0, 0.0, String::new()),
                    "flightloaded" | "flightplan" => (0, 0.0, String::new()),
                    _ => return self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0),
                };
                let mut packet = recv_header(RECV_SYSTEM_STATE);
                packet.extend(request_id.to_le_bytes());
                packet.extend(integer.to_le_bytes());
                packet.extend(float.to_le_bytes());
                packet.extend(fixed_string(&text, 260));
                self.send(client, finish(packet));
            }
            kind if (client_data::MAP_CLIENT_DATA_NAME..=client_data::SET_CLIENT_DATA)
                .contains(&kind) =>
            {
                self.handle_client_data(client, kind, send_id, body, frame)
            }
            kind if (facilities::REQUEST_FACILITIES_LIST
                ..=facilities::UNSUBSCRIBE_TO_FACILITIES)
                .contains(&kind) =>
            {
                self.handle_facilities(client, kind, send_id, body, frame)
            }
            kind if (weather::REQUEST_INTERPOLATED..=weather::REQUEST_CLOUD_STATE)
                .contains(&kind) =>
            {
                self.handle_weather(client, kind, send_id, body, variables, frame)
            }
            kind if msfs::is_msfs_call(kind) => {
                self.handle_msfs(client, kind, send_id, body, variables, frame)
            }
            kind if Self::is_named_call(kind) => {
                self.handle_named_call(client, kind, send_id, body, frame)
            }
            _ => self.exception(client, EXCEPTION_ERROR, send_id, kind),
        }
    }

    fn open(&mut self, client: u64, protocol: u32, send_id: u32, body: &[u8], frame: Frame<'_>) {
        // Open body: name[256], reserved u32, reserved u8, alias,
        // then client version and build. Accept FSX RTM through
        // MSFS 2024 SunRise; external study-level apps built for
        // MSFS request protocol 5 or 6 and failed here before.
        if !(2..=PROTOCOL).contains(&protocol) || body.len() < 256 + 4 + 4 + 16 {
            self.exception(client, EXCEPTION_VERSION_MISMATCH, send_id, 0);
            return;
        }
        let name = body_string(body, 0).unwrap_or_default();
        if let Some(session) = self.sessions.get_mut(&client) {
            session.opened = true;
            session.name = name.clone();
            session.protocol = protocol;
        }
        eprintln!("simconnect: client {name:?} connected, protocol {protocol}");
        let mut packet = recv_header(RECV_OPEN);
        packet.extend(fixed_string("openESP", 256));
        // Application version and build, then SimConnect version
        // and build matching the protocol the client asked for,
        // then two reserved words. Version tuples follow the
        // open node-simconnect client table.
        let simconnect_version: [u32; 4] = match protocol {
            2 => [10, 0, 60905, 0],
            3 => [10, 0, 61355, 0],
            5 => [11, 0, 62651, 3],
            6 => [12, 2, 282174, 999],
            _ => [10, 0, 61259, 0],
        };
        for value in [0u32, 1, 0, 0] {
            packet.extend(value.to_le_bytes());
        }
        for value in simconnect_version {
            packet.extend(value.to_le_bytes());
        }
        for value in [0u32, 0] {
            packet.extend(value.to_le_bytes());
        }
        self.send(client, finish(packet));
        let _ = frame;
    }

    fn set_data(
        &mut self,
        client: u64,
        send_id: u32,
        body: &[u8],
        variables: &mut Variables,
        frame: Frame<'_>,
    ) {
        // DefineID, ObjectID, Flags, Reserved, cbUnitSize, data.
        let fields: Option<Vec<u32>> = (0..5).map(|index| body_u32(body, index * 4)).collect();
        let Some(fields) = fields else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let (define_id, object) = (fields[0], fields[1]);
        if object != OBJECT_USER {
            return self.set_ai_data(client, send_id, define_id, object, body, frame);
        }
        let definition: Vec<(String, Option<String>, u32)> = self
            .sessions
            .get(&client)
            .and_then(|session| session.definitions.get(&define_id))
            .map(|definition| {
                definition
                    .iter()
                    .map(|datum| (datum.name.clone(), datum.unit.clone(), datum.data_type))
                    .collect()
            })
            .unwrap_or_default();
        if definition.is_empty() {
            return self.exception(client, EXCEPTION_DEFINITION_ERROR, send_id, 0);
        }
        let mut offset = 20usize;
        for (name, unit, data_type) in definition {
            let size = data_size(data_type);
            let Some(bytes) = body.get(offset..offset + size) else {
                return self.exception(client, EXCEPTION_ERROR, send_id, 0);
            };
            offset += size;
            if matches!(data_type, 15 | 16) {
                return self.exception(client, EXCEPTION_INVALID_DATA_TYPE, send_id, 0);
            }
            if is_string_type(data_type) {
                let text = c_string(bytes);
                let (category, name) = datum_category(&name);
                variables.set(category, name, unit.as_deref(), Value::Text(text));
            } else {
                let value = match data_type {
                    1 => f64::from(i32::from_le_bytes(bytes.try_into().expect("4 bytes"))),
                    2 => i64::from_le_bytes(bytes.try_into().expect("8 bytes")) as f64,
                    3 => f64::from(f32::from_le_bytes(bytes.try_into().expect("4 bytes"))),
                    _ => f64::from_le_bytes(bytes.try_into().expect("8 bytes")),
                };
                if !value.is_finite() {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                }
                let (category, name) = datum_category(&name);
                match (category, unit.as_deref()) {
                    ('A', Some(unit)) => variables.set_number(name, unit, value),
                    _ => variables.set(category, name, unit.as_deref(), Value::Number(value)),
                }
            }
        }
    }

    fn set_ai_data(
        &mut self,
        client: u64,
        send_id: u32,
        define_id: u32,
        object: u32,
        body: &[u8],
        frame: Frame<'_>,
    ) {
        let Some(state) = self.ai_state(object) else {
            return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
        };
        if state.owner != client || !state.object.released {
            return self.exception(client, EXCEPTION_ILLEGAL_OPERATION, send_id, 0);
        }
        let definition: Vec<Datum> = self
            .sessions
            .get(&client)
            .and_then(|session| session.definitions.get(&define_id))
            .cloned()
            .unwrap_or_default();
        if definition.is_empty() {
            return self.exception(client, EXCEPTION_DEFINITION_ERROR, send_id, 0);
        }
        // Parse and check the whole definition before applying
        // any of it, so a bad datum cannot half-move an object.
        enum SetValue {
            Number(f64),
            Text(String),
        }
        let mut values = Vec::with_capacity(definition.len());
        let mut offset = 20usize;
        for datum in &definition {
            let size = data_size(datum.data_type);
            let Some(bytes) = body.get(offset..offset + size) else {
                return self.exception(client, EXCEPTION_ERROR, send_id, 0);
            };
            offset += size;
            if matches!(datum.data_type, 15 | 16) {
                return self.exception(client, EXCEPTION_INVALID_DATA_TYPE, send_id, 0);
            }
            if is_string_type(datum.data_type) {
                if datum_category(&datum.name).1.eq_ignore_ascii_case("TITLE") {
                    return self.exception(client, EXCEPTION_ILLEGAL_OPERATION, send_id, 0);
                }
                values.push(SetValue::Text(c_string(bytes)));
            } else {
                let value = match datum.data_type {
                    1 => f64::from(i32::from_le_bytes(bytes.try_into().expect("4 bytes"))),
                    2 => i64::from_le_bytes(bytes.try_into().expect("8 bytes")) as f64,
                    3 => f64::from(f32::from_le_bytes(bytes.try_into().expect("4 bytes"))),
                    _ => f64::from_le_bytes(bytes.try_into().expect("8 bytes")),
                };
                if !value.is_finite() {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                }
                values.push(SetValue::Number(value));
            }
        }
        let before = self.ai_state(object).expect("checked").object.position;
        let mut trial = before;
        for (datum, value) in definition.iter().zip(&values) {
            if let SetValue::Number(value) = value {
                let name = datum_category(&datum.name).1.to_ascii_uppercase();
                match name.as_str() {
                    "PLANE LATITUDE" | "GPS POSITION LAT" => trial.latitude_deg = *value,
                    "PLANE LONGITUDE" | "GPS POSITION LON" => trial.longitude_deg = *value,
                    _ => {}
                }
            }
        }
        if !(-90.0..=90.0).contains(&trial.latitude_deg)
            || !(-540.0..=540.0).contains(&trial.longitude_deg)
        {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        let Some(state) = self
            .ai_objects
            .iter_mut()
            .find(|state| state.object.id == object)
        else {
            return;
        };
        for (datum, value) in definition.iter().zip(values) {
            match value {
                SetValue::Number(value) => state.set(datum, value),
                SetValue::Text(text) => state.set_string(datum, text),
            }
        }
        state.moved(before, frame.simulation_seconds);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_by_type(
        &mut self,
        client: u64,
        request_id: u32,
        define_id: u32,
        radius: u32,
        object_type: u32,
        variables: &mut Variables,
        frame: Frame<'_>,
    ) {
        let Some(definition) = self
            .sessions
            .get(&client)
            .and_then(|session| session.definitions.get(&define_id))
            .cloned()
        else {
            return;
        };
        // SIMCONNECT_SIMOBJECT_TYPE: user, all, aircraft,
        // helicopter, boat, ground. Simulated objects carry no
        // category here, so they appear under all only; boat
        // and ground return no packets.
        let user_position = (
            read_datum(variables, "PLANE LATITUDE", Some("degrees"), frame),
            read_datum(variables, "PLANE LONGITUDE", Some("degrees"), frame),
        );
        let mut targets: Vec<u32> = Vec::new();
        if matches!(object_type, 0..=2) {
            targets.push(OBJECT_USER);
        }
        for state in &self.ai_objects {
            let included = match object_type {
                1 => true,
                2 => state.object.kind != AiKind::Simulated && !state.helicopter,
                3 => state.helicopter,
                _ => false,
            };
            if !included {
                continue;
            }
            if radius > 0
                && let (Some(latitude), Some(longitude)) = user_position
            {
                let position = state.object.position;
                let north = (position.latitude_deg - latitude).to_radians() * 6_371_000.0;
                let east = (position.longitude_deg - longitude).to_radians()
                    * 6_371_000.0
                    * latitude.to_radians().cos();
                if north.hypot(east) > f64::from(radius) {
                    continue;
                }
            }
            targets.push(state.object.id);
        }
        let out_of = targets.len() as u32;
        for (index, object) in targets.into_iter().enumerate() {
            let mut payload = Vec::new();
            for datum in &definition {
                if object == OBJECT_USER {
                    let value = read_datum(variables, &datum.name, datum.unit.as_deref(), frame);
                    payload.extend(encode_datum(datum, value, frame, variables));
                } else if let Some(state) = self.ai_state(object) {
                    payload.extend(state.encode(datum, frame));
                }
            }
            let mut packet = recv_header(RECV_SIMOBJECT_DATA_BYTYPE);
            for value in [
                request_id,
                object,
                define_id,
                0,
                index as u32 + 1,
                out_of,
                definition.len() as u32,
            ] {
                packet.extend(value.to_le_bytes());
            }
            packet.extend(payload);
            self.send(client, finish(packet));
        }
    }

    fn periodic(&mut self, client: u64, variables: &mut Variables, frame: Frame<'_>) {
        let due: Vec<u32> = self
            .sessions
            .get(&client)
            .map(|session| {
                session
                    .requests
                    .iter()
                    .filter(|(_, request)| match request.period {
                        2 | 3 => true,
                        4 => frame.simulation_seconds.floor() as i64 != request.last_second,
                        _ => false,
                    })
                    .map(|(id, _)| *id)
                    .collect()
            })
            .unwrap_or_default();
        for request_id in due {
            self.send_data(client, request_id, variables, frame, false);
        }
        if let Some(session) = self.sessions.get_mut(&client) {
            session
                .requests
                .retain(|_, request| request.limit == 0 || request.sent < request.limit);
        }
    }

    fn send_data(
        &mut self,
        client: u64,
        request_id: u32,
        variables: &mut Variables,
        frame: Frame<'_>,
        immediate: bool,
    ) {
        let Some(session) = self.sessions.get_mut(&client) else {
            return;
        };
        let Some(request) = session.requests.get_mut(&request_id) else {
            return;
        };
        if !immediate {
            if request.skipped < request.origin {
                request.skipped += 1;
                return;
            }
            if request.interval > 0 && request.sent > 0 {
                request.skipped += 1;
                if request.skipped <= request.interval {
                    return;
                }
                request.skipped = 0;
            }
        }
        let define_id = request.define_id;
        let object = request.object;
        let flags = request.flags;
        let sent = request.sent;
        let last_values = request.last_values.clone();
        let Some(definition) = session.definitions.get(&define_id).cloned() else {
            return;
        };
        let changed_only = flags & 1 != 0;
        let tagged = flags & 2 != 0;
        let mut payload = Vec::new();
        let mut count = 0u32;
        let mut values = Vec::with_capacity(definition.len());
        for (index, datum) in definition.iter().enumerate() {
            let value = if object == OBJECT_USER {
                read_datum(variables, &datum.name, datum.unit.as_deref(), frame)
            } else {
                self.ai_state(object)
                    .and_then(|state| state.read(datum, frame))
            };
            values.push(value);
            let changed = match (value, last_values.get(index).copied().flatten()) {
                (Some(now), Some(before)) => (now - before).abs() > f64::from(datum.epsilon.abs()),
                _ => true,
            };
            if changed_only && !changed && sent > 0 {
                continue;
            }
            if tagged {
                payload.extend(datum.datum_id.to_le_bytes());
            }
            if object == OBJECT_USER {
                payload.extend(encode_datum(datum, value, frame, variables));
            } else if let Some(state) = self.ai_state(object) {
                payload.extend(state.encode(datum, frame));
            }
            count += 1;
        }
        if let Some(request) = self
            .sessions
            .get_mut(&client)
            .and_then(|session| session.requests.get_mut(&request_id))
        {
            request.last_values = values;
            request.last_second = frame.simulation_seconds.floor() as i64;
            if count > 0 {
                request.sent += 1;
            }
        }
        if count == 0 {
            return;
        }
        let mut packet = recv_header(RECV_SIMOBJECT_DATA);
        for value in [request_id, object, define_id, flags, 1, 1, count] {
            packet.extend(value.to_le_bytes());
        }
        packet.extend(payload);
        self.send(client, finish(packet));
    }
}

fn accept_client(
    sender: &Sender<Message>,
    reader: Box<dyn Read + Send>,
    mut writer: Box<dyn Write + Send>,
) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (writer_sender, writer_receiver) = mpsc::channel::<Vec<u8>>();
    if sender.send(Message::Connected(id, writer_sender)).is_err() {
        return false;
    }
    std::thread::spawn(move || {
        while let Ok(packet) = writer_receiver.recv() {
            if writer.write_all(&packet).is_err() {
                break;
            }
        }
    });
    let sender = sender.clone();
    std::thread::spawn(move || read_client(id, reader, sender));
    true
}

fn read_client(id: u64, mut stream: Box<dyn Read + Send>, sender: Sender<Message>) {
    loop {
        let mut header = [0u8; 4];
        if stream.read_exact(&mut header).is_err() {
            break;
        }
        let size = u32::from_le_bytes(header) as usize;
        if !(16..=MAX_PACKET).contains(&size) {
            break;
        }
        let mut packet = vec![0u8; size];
        packet[..4].copy_from_slice(&header);
        if stream.read_exact(&mut packet[4..]).is_err() {
            break;
        }
        if sender.send(Message::Packet(id, packet)).is_err() {
            return;
        }
    }
    let _ = sender.send(Message::Closed(id));
}

fn body_u64(body: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        body.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

/// Packet kind names for diagnostic logging.
fn packet_name(kind: u32) -> &'static str {
    match kind {
        OPEN => "Open",
        CLOSE => "Close",
        MAP_CLIENT_EVENT => "MapClientEventToSimEvent",
        TRANSMIT_CLIENT_EVENT => "TransmitClientEvent",
        SET_SYSTEM_EVENT_STATE => "SetSystemEventState",
        ADD_TO_NOTIFICATION_GROUP => "AddClientEventToNotificationGroup",
        REMOVE_CLIENT_EVENT => "RemoveClientEvent",
        SET_NOTIFICATION_GROUP_PRIORITY => "SetNotificationGroupPriority",
        CLEAR_NOTIFICATION_GROUP => "ClearNotificationGroup",
        REQUEST_NOTIFICATION_GROUP => "RequestNotificationGroup",
        ADD_TO_DATA_DEFINITION => "AddToDataDefinition",
        CLEAR_DATA_DEFINITION => "ClearDataDefinition",
        REQUEST_DATA => "RequestDataOnSimObject",
        REQUEST_DATA_BY_TYPE => "RequestDataOnSimObjectType",
        SET_DATA => "SetDataOnSimObject",
        SUBSCRIBE_SYSTEM_EVENT => "SubscribeToSystemEvent",
        UNSUBSCRIBE_SYSTEM_EVENT => "UnsubscribeFromSystemEvent",
        REQUEST_SYSTEM_STATE => "RequestSystemState",
        msfs::TRANSMIT_CLIENT_EVENT_EX1 => "TransmitClientEvent_EX1",
        msfs::ADD_TO_FACILITY_DEFINITION => "AddToFacilityDefinition",
        msfs::REQUEST_FACILITY_DATA => "RequestFacilityData",
        msfs::SUBSCRIBE_TO_FACILITIES_EX1 => "SubscribeToFacilities_EX1",
        msfs::UNSUBSCRIBE_TO_FACILITIES_EX1 => "UnsubscribeToFacilities_EX1",
        msfs::REQUEST_FACILITIES_LIST_EX1 => "RequestFacilitiesList_EX1",
        msfs::REQUEST_FACILITY_DATA_EX1 => "RequestFacilityData_EX1",
        msfs::ENUMERATE_INPUT_EVENTS => "EnumerateInputEvents",
        msfs::GET_INPUT_EVENT => "GetInputEvent",
        msfs::SET_INPUT_EVENT => "SetInputEvent",
        msfs::SUBSCRIBE_INPUT_EVENT => "SubscribeInputEvent",
        msfs::UNSUBSCRIBE_INPUT_EVENT => "UnsubscribeInputEvent",
        msfs::ENUMERATE_INPUT_EVENT_PARAMS => "EnumerateInputEventParams",
        _ => "other",
    }
}

fn recv_header(id: u32) -> Vec<u8> {
    let mut packet = Vec::with_capacity(64);
    packet.extend(0u32.to_le_bytes());
    packet.extend(PROTOCOL.to_le_bytes());
    packet.extend(id.to_le_bytes());
    packet
}

fn finish(mut packet: Vec<u8>) -> Vec<u8> {
    let size = packet.len() as u32;
    packet[..4].copy_from_slice(&size.to_le_bytes());
    packet
}

fn fixed_string(text: &str, size: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; size];
    let text = text.as_bytes();
    let count = text.len().min(size - 1);
    bytes[..count].copy_from_slice(&text[..count]);
    bytes
}

fn c_string(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    bytes[..end].iter().map(|byte| *byte as char).collect()
}

fn u32_at(packet: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(packet[offset..offset + 4].try_into().expect("4 bytes"))
}

fn body_u32(body: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        body.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn body_string(body: &[u8], offset: usize) -> Option<String> {
    Some(c_string(body.get(offset..offset + 256)?))
}

fn unit_option(unit: &str) -> Option<&str> {
    let unit = unit.trim();
    (!unit.is_empty() && !unit.eq_ignore_ascii_case("null")).then_some(unit)
}

fn is_string_type(data_type: u32) -> bool {
    (5..=10).contains(&data_type)
}

fn data_size(data_type: u32) -> usize {
    match data_type {
        1 | 3 => 4,
        2 | 4 => 8,
        5 => 8,
        6 => 32,
        7 => 64,
        8 => 128,
        9 => 256,
        10 => 260,
        15 | 16 => 24,
        _ => 8,
    }
}

/// Split an optional single-letter category prefix. Indexed names
/// such as NAV ACTIVE FREQUENCY:1 keep their colon.
fn datum_category(name: &str) -> (char, &str) {
    let name = name.trim();
    if let Some((prefix, rest)) = name.split_once(':')
        && prefix.len() == 1
        && prefix.bytes().all(|byte| byte.is_ascii_alphabetic())
        && !rest.is_empty()
        && !rest.bytes().all(|byte| byte.is_ascii_digit())
    {
        return (
            prefix
                .bytes()
                .next()
                .expect("one byte")
                .to_ascii_uppercase() as char,
            rest.trim(),
        );
    }
    ('A', name)
}

fn read_datum(
    variables: &mut Variables,
    name: &str,
    unit: Option<&str>,
    frame: Frame<'_>,
) -> Option<f64> {
    let (category, name) = datum_category(name);
    if name.eq_ignore_ascii_case("TITLE") || name.eq_ignore_ascii_case("STRUCT LATLONALT") {
        return Some(0.0);
    }
    if category == 'A' && name.eq_ignore_ascii_case("SIMULATION RATE") {
        return Some(f64::from(frame.sim_speed));
    }
    if category == 'A' && name.eq_ignore_ascii_case("IS SLEW ACTIVE") {
        return Some(0.0);
    }
    let read = |variables: &mut Variables, category: char| {
        variables
            .read(&Reference::new(category, name, unit))
            .ok()
            .and_then(|value| value.number().ok())
            .filter(|value| value.is_finite())
    };
    read(variables, category)
        .or_else(|| {
            // E variables read as zero when unset, so only fall
            // back for names the simulator actually published.
            (category == 'A'
                && variables
                    .entries('E')
                    .iter()
                    .any(|(entry, _)| entry.eq_ignore_ascii_case(name)))
            .then(|| read(variables, 'E'))
            .flatten()
        })
        .or_else(|| {
            name.eq_ignore_ascii_case("SIMULATION TIME")
                .then_some(frame.simulation_seconds)
        })
}

/// String variables the simulator publishes. Others are rejected
/// at definition time rather than read as a fake empty string.
fn known_string_datum(name: &str) -> bool {
    let (category, name) = datum_category(name);
    matches!(category, 'L' | 'B' | 'H')
        || matches!(
            name.to_ascii_uppercase().as_str(),
            "TITLE" | "ATC ID" | "ATC AIRLINE" | "ATC FLIGHT NUMBER" | "ATC TYPE" | "ATC MODEL"
        )
}

/// Names the simulator publishes, some only for some aircraft or
/// flight phases. Definitions for these are accepted before the
/// first publish; anything else is rejected at definition time.
fn known_datum(name: &str) -> bool {
    let (category, name) = datum_category(name);
    if matches!(category, 'L' | 'B' | 'H') {
        return true;
    }
    let upper = name.to_ascii_uppercase();
    let base = upper
        .rsplit_once(':')
        .filter(|(_, index)| index.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(upper.as_str(), |(base, _)| base);
    KNOWN_SIMVARS.contains(&base)
}

const KNOWN_SIMVARS: &[&str] = &[
    "ADF ACTIVE FREQUENCY",
    "ADF STANDBY FREQUENCY",
    "AILERON LEFT DEFLECTION PCT",
    "AILERON RIGHT DEFLECTION PCT",
    "AILERON TRIM",
    "AILERON TRIM PCT",
    "AIRSPEED BARBER POLE",
    "AIRSPEED INDICATED",
    "AIRSPEED MACH",
    "AIRSPEED SELECT INDICATED OR TRUE",
    "AIRSPEED TRUE",
    "AIRSPEED TRUE CALIBRATE",
    "AMBIENT DEW POINT",
    "AMBIENT PRECIP RATE",
    "AMBIENT PRECIP STATE",
    "AMBIENT PRESSURE",
    "AMBIENT TEMPERATURE",
    "AMBIENT VISIBILITY",
    "AMBIENT WIND DIRECTION",
    "AMBIENT WIND VELOCITY",
    "AMBIENT WIND X",
    "AMBIENT WIND Y",
    "AMBIENT WIND Z",
    "ATTITUDE INDICATOR BANK DEGREES",
    "ATTITUDE INDICATOR PITCH DEGREES",
    "AUTO SPOILERS AVAILABLE",
    "AUTOPILOT ALTITUDE LOCK",
    "AUTOPILOT ALTITUDE LOCK VAR",
    "AUTOPILOT FLIGHT DIRECTOR ACTIVE",
    "AUTOPILOT HEADING LOCK",
    "AUTOPILOT HEADING LOCK DIR",
    "AUTOPILOT MASTER",
    "AUTOPILOT MAX BANK",
    "AUTOPILOT VERTICAL HOLD",
    "AUTOPILOT VERTICAL HOLD VAR",
    "AUTOPILOT WING LEVELER",
    "AVIONICS MASTER SWITCH",
    "BARBER POLE MACH",
    "BRAKE PARKING POSITION",
    "CIRCUIT AUTOPILOT ON",
    "CIRCUIT GENERAL PANEL ON",
    "CIRCUIT HYDRAULIC PUMP ON",
    "CIRCUIT NAV LIGHTS ON",
    "COM ACTIVE FREQUENCY",
    "COM RECEIVE",
    "COM STANDBY FREQUENCY",
    "COM TRANSMIT",
    "ELECTRICAL BATTERY BUS CONTACT SWITCH",
    "ELECTRICAL BATTERY ESTIMATED CAPACITY PCT",
    "ELECTRICAL BATTERY LOAD",
    "ELECTRICAL GENALT BUS CONTACT SWITCH",
    "ELECTRICAL GENALT BUS VOLTAGE",
    "ELECTRICAL GENALT SWITCH",
    "ELECTRICAL TOTAL LOAD AMPS",
    "ELEVATOR DEFLECTION PCT",
    "ELEVATOR TRIM PCT",
    "ELEVATOR TRIM POSITION",
    "EMPTY WEIGHT",
    "FLAPS HANDLE INDEX",
    "FLAPS HANDLE PERCENT",
    "FUEL TANK SELECTOR",
    "FUEL TOTAL CAPACITY",
    "FUEL TOTAL QUANTITY",
    "FUEL TOTAL QUANTITY WEIGHT",
    "FUEL WEIGHT PER GALLON",
    "G FORCE",
    "GEAR ANIMATION POSITION",
    "GEAR HANDLE POSITION",
    "GEAR POSITION",
    "GEAR STEER ANGLE",
    "GEAR TOTAL PCT EXTENDED",
    "GENERAL ENG COMBUSTION",
    "GENERAL ENG FUEL PUMP ON",
    "GENERAL ENG FUEL PUMP SWITCH",
    "GENERAL ENG FUEL VALVE",
    "GENERAL ENG GENERATOR SWITCH",
    "GENERAL ENG MASTER ALTERNATOR",
    "GENERAL ENG MIXTURE LEVER POSITION",
    "GENERAL ENG PCT MAX RPM",
    "GENERAL ENG PROPELLER LEVER POSITION",
    "GENERAL ENG RPM",
    "GENERAL ENG STARTER ACTIVE",
    "GENERAL ENG THROTTLE LEVER POSITION",
    "GPS CDI NEEDLE",
    "GPS CDI SCALING",
    "GPS DIRECT LEG TARGET LAT",
    "GPS DIRECT LEG TARGET LON",
    "GPS DIRECT LEG VALID",
    "GPS DRIVES NAV1",
    "GPS GROUND MAGNETIC TRACK",
    "GPS GROUND SPEED",
    "GPS GROUND TRUE HEADING",
    "GPS GROUND TRUE TRACK",
    "GPS IS ACTIVE WAY POINT",
    "GPS IS DIRECTTO FLIGHTPLAN",
    "GPS MAGVAR",
    "GPS POSITION ALT",
    "GPS POSITION LAT",
    "GPS POSITION LON",
    "GPS WP BEARING",
    "GPS WP CROSS TRK",
    "GPS WP DESIRED TRACK",
    "GPS WP DISTANCE",
    "GPS WP ETE",
    "GPS WP NEXT LAT",
    "GPS WP NEXT LON",
    "GPS WP PREV LAT",
    "GPS WP PREV LON",
    "GPS WP PREV VALID",
    "GPS WP TRACK ANGLE ERROR",
    "GPS WP TRUE BEARING",
    "GROUND ALTITUDE",
    "GROUND VELOCITY",
    "GYRO DRIFT ERROR",
    "HEADING INDICATOR",
    "HSI BEARING",
    "HSI BEARING VALID",
    "HSI CDI NEEDLE",
    "HSI CDI NEEDLE VALID",
    "HSI DISTANCE",
    "HSI GPS SOURCE ACTIVE",
    "HSI GSI NEEDLE",
    "HSI GSI NEEDLE VALID",
    "HSI HAS LOCALIZER",
    "HSI SPEED",
    "HSI TF FLAGS",
    "HYDRAULIC FAILURE",
    "HYDRAULIC PRESSURE",
    "HYDRAULIC SWITCH",
    "ILS GLIDESLOPE ANGLE",
    "ILS LOCALIZER COURSE",
    "INCIDENCE ALPHA",
    "INCIDENCE BETA",
    "INDICATED ALTITUDE",
    "IS GEAR RETRACTABLE",
    "IS SLEW ACTIVE",
    "KOHLSMAN SETTING",
    "KOHLSMAN SETTING HG",
    "KOHLSMAN SETTING MB",
    "LIGHT BEACON",
    "LIGHT CABIN",
    "LIGHT LANDING",
    "LIGHT LOGO",
    "LIGHT NAV",
    "LIGHT PANEL",
    "LIGHT RECOGNITION",
    "LIGHT STROBE",
    "LIGHT TAXI",
    "LIGHT WING",
    "MACH MAX OPERATE",
    "MAGNETIC COMPASS",
    "MAGVAR",
    "MASTER IGNITION SWITCH",
    "NAV ACTIVE FREQUENCY",
    "NAV CDI",
    "NAV OBS",
    "NAV STANDBY FREQUENCY",
    "OVERSPEED WARNING",
    "PARTIAL PANEL ADF",
    "PARTIAL PANEL AIRSPEED",
    "PARTIAL PANEL ALTIMETER",
    "PARTIAL PANEL ATTITUDE",
    "PARTIAL PANEL AVIONICS",
    "PARTIAL PANEL COMM",
    "PARTIAL PANEL COMPASS",
    "PARTIAL PANEL ELECTRICAL",
    "PARTIAL PANEL ENGINE",
    "PARTIAL PANEL FUEL INDICATOR",
    "PARTIAL PANEL HEADING",
    "PARTIAL PANEL NAV",
    "PARTIAL PANEL PITOT",
    "PARTIAL PANEL TRANSPONDER",
    "PARTIAL PANEL TURN COORDINATOR",
    "PARTIAL PANEL VACUUM",
    "PARTIAL PANEL VERTICAL VELOCITY",
    "PITOT BLOCKED",
    "PITOT HEAT",
    "PITOT ICE PCT",
    "PLANE ALT ABOVE GROUND",
    "PLANE ALTITUDE",
    "PLANE BANK DEGREES",
    "PLANE HEADING DEGREES GYRO",
    "PLANE HEADING DEGREES MAGNETIC",
    "PLANE HEADING DEGREES TRUE",
    "PLANE LATITUDE",
    "PLANE LONGITUDE",
    "PLANE PITCH DEGREES",
    "PROP MAX RPM PERCENT",
    "RECIP ENG LEFT MAGNETO",
    "RECIP ENG MAGNETO",
    "RECIP ENG RIGHT MAGNETO",
    "ROTATION VELOCITY BODY X",
    "ROTATION VELOCITY BODY Y",
    "ROTATION VELOCITY BODY Z",
    "RUDDER DEFLECTION PCT",
    "RUDDER PEDAL POSITION",
    "RUDDER TRIM PCT",
    "SEA LEVEL PRESSURE",
    "SEA LEVEL TEMPERATURE",
    "SIM ON GROUND",
    "SIMULATION RATE",
    "SIMULATION TIME",
    "SPOILERS ARMED",
    "SPOILERS HANDLE POSITION",
    "STALL ALPHA",
    "STATIC PORT BLOCKED",
    "STRUCT LATLONALT",
    "STRUCTURAL ICE PCT",
    "THROTTLE LOWER LIMIT",
    "TITLE",
    "TOTAL AIR TEMPERATURE",
    "TOTAL VELOCITY",
    "TOTAL WEIGHT",
    "TRAILING EDGE FLAPS LEFT PERCENT",
    "TRAILING EDGE FLAPS RIGHT PERCENT",
    "TRANSPONDER CODE",
    "TRANSPONDER IDENT",
    "TRUE AIRSPEED SELECTED",
    "TURB ENG IGNITION ON",
    "TURB ENG IGNITION SWITCH",
    "TURB ENG JET THRUST",
    "TURB ENG N1",
    "TURB ENG N2",
    "TURN COORDINATOR BALL",
    "TURN COORDINATOR BALL INV",
    "TURN COORDINATOR RATE",
    "TURN INDICATOR RATE",
    "VELOCITY BODY X",
    "VELOCITY BODY Y",
    "VELOCITY BODY Z",
    "VELOCITY WORLD X",
    "VELOCITY WORLD Y",
    "VELOCITY WORLD Z",
    "VERTICAL SPEED",
    "VOR STATION ACTIVE",
    "VOR STATION COUNT",
    "VOR STATION ELEVATION",
    "VOR STATION FREQUENCY",
    "VOR STATION LATITUDE",
    "VOR STATION LOCALIZER",
    "VOR STATION LONGITUDE",
    "VOR STATION RANGE",
    "WHEEL ROTATION ANGLE",
    "WHEEL RPM",
    "WORLD ORIGIN ALTITUDE",
    "WORLD ORIGIN LATITUDE",
    "WORLD ORIGIN LONGITUDE",
    "YOKE X POSITION",
    "YOKE Y POSITION",
    "ZULU TIME",
];

fn encode_datum(
    datum: &Datum,
    value: Option<f64>,
    frame: Frame<'_>,
    variables: &mut Variables,
) -> Vec<u8> {
    if datum.data_type == 15 {
        // SIMCONNECT_DATA_LATLONALT: latitude, longitude, altitude.
        let mut bytes = Vec::with_capacity(24);
        for name in ["PLANE LATITUDE", "PLANE LONGITUDE"] {
            let value = read_datum(variables, name, Some("degrees"), frame).unwrap_or(0.0);
            bytes.extend(value.to_le_bytes());
        }
        let altitude =
            read_datum(variables, "PLANE ALTITUDE", Some("meters"), frame).unwrap_or(0.0);
        bytes.extend(altitude.to_le_bytes());
        return bytes;
    }
    if datum.data_type == 16 {
        // SIMCONNECT_DATA_XYZ from the velocity body axes.
        let mut bytes = Vec::with_capacity(24);
        for name in ["VELOCITY BODY X", "VELOCITY BODY Y", "VELOCITY BODY Z"] {
            let value =
                read_datum(variables, name, Some("meters per second"), frame).unwrap_or(0.0);
            bytes.extend(value.to_le_bytes());
        }
        return bytes;
    }
    if is_string_type(datum.data_type) {
        let (category, name) = datum_category(&datum.name);
        let text = if name.eq_ignore_ascii_case("TITLE") {
            frame.aircraft_title.to_owned()
        } else if let Ok(Value::Text(text)) = variables.read(&Reference::new(category, name, None))
        {
            text
        } else {
            value.map(|value| value.to_string()).unwrap_or_default()
        };
        return fixed_string(&text, data_size(datum.data_type));
    }
    let value = value.unwrap_or(0.0);
    match datum.data_type {
        1 => (value as i32).to_le_bytes().to_vec(),
        2 => (value as i64).to_le_bytes().to_vec(),
        3 => (value as f32).to_le_bytes().to_vec(),
        _ => value.to_le_bytes().to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;

    fn packet(kind: u32, send_id: u32, body: &[u8]) -> Vec<u8> {
        let mut packet = Vec::new();
        packet.extend(((16 + body.len()) as u32).to_le_bytes());
        packet.extend(PROTOCOL.to_le_bytes());
        packet.extend((SEND_MASK | kind).to_le_bytes());
        packet.extend(send_id.to_le_bytes());
        packet.extend(body);
        packet
    }

    fn open_packet(name: &str) -> Vec<u8> {
        let mut body = fixed_string(name, 256);
        body.extend(0u32.to_le_bytes());
        body.push(0);
        body.extend(b"XSF");
        for value in [10u32, 0, 61637, 0] {
            body.extend(value.to_le_bytes());
        }
        packet(OPEN, 0, &body)
    }

    fn read_packet(stream: &mut TcpStream) -> Vec<u8> {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).unwrap();
        let size = u32::from_le_bytes(header) as usize;
        let mut packet = vec![0u8; size];
        packet[..4].copy_from_slice(&header);
        stream.read_exact(&mut packet[4..]).unwrap();
        packet
    }

    fn variables() -> Variables {
        let mut variables = Variables::default();
        variables.set_number("AIRSPEED INDICATED", "knots", 250.0);
        variables.set_number("PLANE ALTITUDE", "feet", 10000.0);
        variables
    }

    fn frame() -> Frame<'static> {
        Frame {
            simulation_seconds: 12.5,
            frame_rate: 60.0,
            sim_speed: 1.0,
            paused: false,
            aircraft_title: "Test Plane",
            facilities: &[],
            weather_stations: &[],
        }
    }

    fn define_packet(define_id: u32, name: &str, unit: &str, data_type: u32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend(define_id.to_le_bytes());
        body.extend(fixed_string(name, 256));
        body.extend(fixed_string(unit, 256));
        body.extend(data_type.to_le_bytes());
        body.extend(0f32.to_le_bytes());
        body.extend(0u32.to_le_bytes());
        packet(ADD_TO_DATA_DEFINITION, 1, &body)
    }

    fn pump(hub: &mut Hub, variables: &mut Variables) {
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            hub.poll(variables, frame());
        }
    }

    fn connect() -> (Hub, TcpStream, Variables) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut hub = Hub::spawn(listener);
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut variables = variables();
        client.write_all(&open_packet("Synthetic")).unwrap();
        pump(&mut hub, &mut variables);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 8), RECV_OPEN);
        (hub, client, variables)
    }

    fn pump_frame(hub: &mut Hub, variables: &mut Variables, frame: Frame<'_>) {
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            hub.poll(variables, frame);
        }
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    #[test]
    fn synthetic_client_opens_defines_and_requests_data() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut hub = Hub::spawn(listener);
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut variables = variables();
        client.write_all(&open_packet("Synthetic")).unwrap();
        hub.poll(&mut variables, frame());
        // The accept thread may lag the first poll.
        for _ in 0..100 {
            if hub.client_count() == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            hub.poll(&mut variables, frame());
        }
        assert_eq!(hub.client_count(), 1);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 8), RECV_OPEN);
        assert_eq!(reply.len(), 308);
        assert_eq!(c_string(&reply[12..12 + 256]), "openESP");

        // Define airspeed as float64 and altitude as int32, request once.
        let mut define = Vec::new();
        define.extend(7u32.to_le_bytes());
        define.extend(fixed_string("AIRSPEED INDICATED", 256));
        define.extend(fixed_string("knots", 256));
        define.extend(4u32.to_le_bytes());
        define.extend(0f32.to_le_bytes());
        define.extend(1u32.to_le_bytes());
        client
            .write_all(&packet(ADD_TO_DATA_DEFINITION, 1, &define))
            .unwrap();
        let mut define = Vec::new();
        define.extend(7u32.to_le_bytes());
        define.extend(fixed_string("PLANE ALTITUDE", 256));
        define.extend(fixed_string("feet", 256));
        define.extend(1u32.to_le_bytes());
        define.extend(0f32.to_le_bytes());
        define.extend(2u32.to_le_bytes());
        client
            .write_all(&packet(ADD_TO_DATA_DEFINITION, 2, &define))
            .unwrap();
        // Unknown datum: exception, definition unchanged.
        let mut define = Vec::new();
        define.extend(7u32.to_le_bytes());
        define.extend(fixed_string("NO SUCH VARIABLE", 256));
        define.extend(fixed_string("knots", 256));
        define.extend(4u32.to_le_bytes());
        define.extend(0f32.to_le_bytes());
        define.extend(3u32.to_le_bytes());
        client
            .write_all(&packet(ADD_TO_DATA_DEFINITION, 3, &define))
            .unwrap();
        let mut request = Vec::new();
        for value in [9u32, 7, 0, 1, 0, 0, 0, 0] {
            request.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(REQUEST_DATA, 4, &request))
            .unwrap();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            hub.poll(&mut variables, frame());
        }
        let exception = read_packet(&mut client);
        assert_eq!(u32_at(&exception, 8), RECV_EXCEPTION);
        assert_eq!(u32_at(&exception, 12), EXCEPTION_NAME_UNRECOGNIZED);
        assert_eq!(u32_at(&exception, 16), 3);
        let data = read_packet(&mut client);
        assert_eq!(u32_at(&data, 8), RECV_SIMOBJECT_DATA);
        assert_eq!(u32_at(&data, 12), 9);
        assert_eq!(u32_at(&data, 20), 7);
        assert_eq!(u32_at(&data, 36), 2);
        let airspeed = f64::from_le_bytes(data[40..48].try_into().unwrap());
        let altitude = i32::from_le_bytes(data[48..52].try_into().unwrap());
        assert_eq!(airspeed, 250.0);
        assert_eq!(altitude, 10000);
    }

    #[test]
    fn events_and_system_state_round_trip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut hub = Hub::spawn(listener);
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut variables = variables();
        variables.set_number("LIGHT LANDING", "bool", 0.0);
        client.write_all(&open_packet("Events")).unwrap();
        let mut map = Vec::new();
        map.extend(5u32.to_le_bytes());
        map.extend(fixed_string("LANDING_LIGHTS_TOGGLE", 256));
        client
            .write_all(&packet(MAP_CLIENT_EVENT, 1, &map))
            .unwrap();
        let mut transmit = Vec::new();
        for value in [0u32, 5, 0, 0, 0] {
            transmit.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(TRANSMIT_CLIENT_EVENT, 2, &transmit))
            .unwrap();
        let mut state = Vec::new();
        state.extend(3u32.to_le_bytes());
        state.extend(fixed_string("AircraftLoaded", 256));
        client
            .write_all(&packet(REQUEST_SYSTEM_STATE, 3, &state))
            .unwrap();
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            hub.poll(&mut variables, frame());
            if hub.client_count() == 1 {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        hub.poll(&mut variables, frame());
        let open = read_packet(&mut client);
        assert_eq!(u32_at(&open, 8), RECV_OPEN);
        let delivered = read_packet(&mut client);
        assert_eq!(u32_at(&delivered, 8), RECV_EVENT);
        assert_eq!(u32_at(&delivered, 16), 5);
        let state = read_packet(&mut client);
        assert_eq!(u32_at(&state, 8), RECV_SYSTEM_STATE);
        assert_eq!(state.len(), 284);
        assert_eq!(c_string(&state[24..24 + 260]), "Test Plane");
        let landing = variables
            .read(&Reference::new('A', "LIGHT LANDING", Some("bool")))
            .unwrap()
            .number()
            .unwrap();
        assert_eq!(landing, 1.0);
    }

    #[test]
    fn known_local_and_struct_datums_and_by_type() {
        let (mut hub, mut client, mut variables) = connect();
        // PLANE LATITUDE is not published yet: definition accepted,
        // value zero until the simulator publishes it.
        client
            .write_all(&define_packet(1, "PLANE LATITUDE", "degrees", 4))
            .unwrap();
        client
            .write_all(&define_packet(1, "L:MY SWITCH", "number", 4))
            .unwrap();
        client
            .write_all(&define_packet(2, "STRUCT LATLONALT", "", 15))
            .unwrap();
        // Set the L var through SetDataOnSimObject.
        let mut set = Vec::new();
        for value in [1u32, 0, 0, 0, 0] {
            set.extend(value.to_le_bytes());
        }
        set.extend(0f64.to_le_bytes());
        set.extend(7f64.to_le_bytes());
        client.write_all(&packet(SET_DATA, 2, &set)).unwrap();
        pump(&mut hub, &mut variables);
        variables.set_number("PLANE LATITUDE", "degrees", 41.0);
        variables.set_number("PLANE LONGITUDE", "degrees", 29.0);
        let mut by_type = Vec::new();
        for value in [5u32, 2, 1000, 2] {
            by_type.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(REQUEST_DATA_BY_TYPE, 3, &by_type))
            .unwrap();
        let mut request = Vec::new();
        for value in [6u32, 1, 0, 1, 0, 0, 0, 0] {
            request.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(REQUEST_DATA, 4, &request))
            .unwrap();
        pump(&mut hub, &mut variables);
        let by_type = read_packet(&mut client);
        assert_eq!(u32_at(&by_type, 8), RECV_SIMOBJECT_DATA_BYTYPE);
        assert_eq!(
            f64::from_le_bytes(by_type[40..48].try_into().unwrap()),
            41.0
        );
        assert_eq!(
            f64::from_le_bytes(by_type[48..56].try_into().unwrap()),
            29.0
        );
        assert_eq!(
            f64::from_le_bytes(by_type[56..64].try_into().unwrap()),
            10000.0 * 0.3048
        );
        let data = read_packet(&mut client);
        assert_eq!(u32_at(&data, 8), RECV_SIMOBJECT_DATA);
        assert_eq!(f64::from_le_bytes(data[40..48].try_into().unwrap()), 41.0);
        assert_eq!(f64::from_le_bytes(data[48..56].try_into().unwrap()), 7.0);
    }

    #[test]
    fn system_events_notification_groups_and_delivery() {
        let (mut hub, mut client, mut variables) = connect();
        variables.set_number("LIGHT LANDING", "bool", 0.0);
        let mut subscribe = Vec::new();
        subscribe.extend(11u32.to_le_bytes());
        subscribe.extend(fixed_string("AircraftLoaded", 256));
        client
            .write_all(&packet(SUBSCRIBE_SYSTEM_EVENT, 1, &subscribe))
            .unwrap();
        let mut subscribe = Vec::new();
        subscribe.extend(12u32.to_le_bytes());
        subscribe.extend(fixed_string("1sec", 256));
        client
            .write_all(&packet(SUBSCRIBE_SYSTEM_EVENT, 2, &subscribe))
            .unwrap();
        let mut group = Vec::new();
        for value in [3u32, 5, 1] {
            group.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(ADD_TO_NOTIFICATION_GROUP, 3, &group))
            .unwrap();
        let mut map = Vec::new();
        map.extend(5u32.to_le_bytes());
        map.extend(fixed_string("LANDING_LIGHTS_TOGGLE", 256));
        client
            .write_all(&packet(MAP_CLIENT_EVENT, 4, &map))
            .unwrap();
        let mut transmit = Vec::new();
        for value in [0u32, 5, 0, 0, 0] {
            transmit.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(TRANSMIT_CLIENT_EVENT, 5, &transmit))
            .unwrap();
        pump(&mut hub, &mut variables);
        let loaded = read_packet(&mut client);
        assert_eq!(u32_at(&loaded, 8), RECV_EVENT_FILENAME);
        assert_eq!(u32_at(&loaded, 16), 11);
        assert_eq!(c_string(&loaded[24..24 + 260]), "Test Plane");
        let delivered = read_packet(&mut client);
        assert_eq!(u32_at(&delivered, 8), RECV_EVENT);
        assert_eq!(u32_at(&delivered, 16), 5);
        let second = read_packet(&mut client);
        assert_eq!(u32_at(&second, 8), RECV_EVENT);
        assert_eq!(u32_at(&second, 16), 12);
    }

    #[test]
    fn client_data_area_shared_and_on_set() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut hub = Hub::spawn(listener);
        let mut variables = variables();
        let mut writer = TcpStream::connect(address).unwrap();
        let mut reader = TcpStream::connect(address).unwrap();
        for client in [&mut writer, &mut reader] {
            client
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            client.write_all(&open_packet("Synthetic")).unwrap();
        }
        pump(&mut hub, &mut variables);
        for client in [&mut writer, &mut reader] {
            assert_eq!(u32_at(&read_packet(client), 8), RECV_OPEN);
        }
        for client in [&mut writer, &mut reader] {
            let mut body = fixed_string("SDK.Area", 256);
            body.extend(7u32.to_le_bytes());
            client
                .write_all(&packet(client_data::MAP_CLIENT_DATA_NAME, 1, &body))
                .unwrap();
            let mut definition = words(&[3, 0, 8]);
            definition.extend(0f32.to_le_bytes());
            definition.extend(1u32.to_le_bytes());
            client
                .write_all(&packet(
                    client_data::ADD_TO_CLIENT_DATA_DEFINITION,
                    2,
                    &definition,
                ))
                .unwrap();
        }
        writer
            .write_all(&packet(
                client_data::CREATE_CLIENT_DATA,
                3,
                &words(&[7, 8, 1]),
            ))
            .unwrap();
        reader
            .write_all(&packet(
                client_data::REQUEST_CLIENT_DATA,
                4,
                &words(&[7, 9, 3, 5, 0, 0, 0, 0]),
            ))
            .unwrap();
        pump(&mut hub, &mut variables);
        let mut set = words(&[7, 3, 0, 0, 8]);
        set.extend(42.5f64.to_le_bytes());
        writer
            .write_all(&packet(client_data::SET_CLIENT_DATA, 5, &set))
            .unwrap();
        pump(&mut hub, &mut variables);
        let reply = read_packet(&mut reader);
        assert_eq!(u32_at(&reply, 8), 16);
        assert_eq!(u32_at(&reply, 12), 9);
        let value = f64::from_le_bytes(reply[40..48].try_into().unwrap());
        assert_eq!(value, 42.5);
        // Read-only area rejects the reader as writer.
        reader
            .write_all(&packet(client_data::SET_CLIENT_DATA, 6, &set))
            .unwrap();
        pump(&mut hub, &mut variables);
        let reply = read_packet(&mut reader);
        assert_eq!(u32_at(&reply, 8), RECV_EXCEPTION);
        // Duplicate mapping of a different name to the same id.
        let mut body = fixed_string("Other.Area", 256);
        body.extend(7u32.to_le_bytes());
        reader
            .write_all(&packet(client_data::MAP_CLIENT_DATA_NAME, 7, &body))
            .unwrap();
        pump(&mut hub, &mut variables);
        let reply = read_packet(&mut reader);
        assert_eq!(u32_at(&reply, 8), RECV_EXCEPTION);
        assert_eq!(u32_at(&reply, 12), EXCEPTION_DUPLICATE_ID);
    }

    #[test]
    fn facilities_and_weather_requests() {
        let (mut hub, mut client, mut variables) = connect();
        let facilities = [
            Facility::airport("LTFM".into(), "LT".into(), 41.275, 28.751, 99.0),
            Facility {
                kind: FacilityKind::Vor,
                ident: "ILTF".into(),
                region: "LT".into(),
                latitude: 41.25,
                longitude: 28.75,
                altitude_m: 100.0,
                mag_var_deg: 5.5,
                frequency_hz: 110_300_000,
                vor_flags: 0b1110,
                localizer_deg: 344.0,
                glide_latitude: 41.26,
                glide_longitude: 28.76,
                glide_altitude_m: 90.0,
                glide_slope_deg: 3.0,
            },
            Facility {
                kind: FacilityKind::Ndb,
                ident: "BK".into(),
                region: "LT".into(),
                latitude: 41.0,
                longitude: 29.0,
                altitude_m: 50.0,
                mag_var_deg: -4.0,
                frequency_hz: 362_000,
                ..Facility::default()
            },
            Facility {
                kind: FacilityKind::Waypoint,
                ident: "MARNR".into(),
                region: "LT".into(),
                latitude: 41.5,
                longitude: 29.5,
                mag_var_deg: 4.25,
                ..Facility::default()
            },
        ];
        let stations = [WeatherStation {
            ident: "LTFM".to_owned(),
            latitude: 41.275,
            longitude: 28.751,
            wind_direction: Some(360.0),
            wind_knots: Some(12.0),
            gust_knots: Some(20.0),
            visibility_m: Some(8000.0),
            temperature_c: Some(18.0),
            dewpoint_c: Some(9.0),
            pressure_hpa: Some(1015.0),
        }];
        let frame = Frame {
            facilities: &facilities,
            weather_stations: &stations,
            ..frame()
        };
        client
            .write_all(&packet(
                facilities::REQUEST_FACILITIES_LIST,
                1,
                &words(&[0, 11]),
            ))
            .unwrap();
        for (send_id, list_type, request_id) in [(2, 3, 12), (20, 2, 21), (22, 1, 23)] {
            client
                .write_all(&packet(
                    facilities::REQUEST_FACILITIES_LIST,
                    send_id,
                    &words(&[list_type, request_id]),
                ))
                .unwrap();
        }
        // Subscribe to VORs; the same list is sent again at once.
        client
            .write_all(&packet(
                facilities::SUBSCRIBE_TO_FACILITIES,
                24,
                &words(&[3, 25]),
            ))
            .unwrap();
        let mut at_station = words(&[13]);
        at_station.extend(fixed_string("LTFM", 256));
        client
            .write_all(&packet(weather::REQUEST_AT_STATION, 3, &at_station))
            .unwrap();
        let mut missing = words(&[14]);
        missing.extend(fixed_string("XXXX", 256));
        client
            .write_all(&packet(weather::REQUEST_AT_STATION, 4, &missing))
            .unwrap();
        pump_frame(&mut hub, &mut variables, frame);
        let airports = read_packet(&mut client);
        assert_eq!(u32_at(&airports, 8), 18);
        assert_eq!(u32_at(&airports, 12), 11);
        assert_eq!(u32_at(&airports, 16), 1);
        assert_eq!(c_string(&airports[28..34]), "LTFM");
        let latitude = f64::from_le_bytes(airports[37..45].try_into().unwrap());
        assert_eq!(latitude, 41.275);
        // VOR entry: airport fields, mag var, frequency, flags,
        // localizer, glide position and angle, packed.
        let vors = read_packet(&mut client);
        assert_eq!(u32_at(&vors, 8), 19);
        assert_eq!(u32_at(&vors, 12), 12);
        assert_eq!(u32_at(&vors, 16), 1);
        assert_eq!(vors.len(), 28 + 77);
        assert_eq!(c_string(&vors[28..34]), "ILTF");
        assert_eq!(c_string(&vors[34..37]), "LT");
        assert_eq!(f32::from_le_bytes(vors[61..65].try_into().unwrap()), 5.5);
        assert_eq!(u32_at(&vors, 65), 110_300_000);
        assert_eq!(u32_at(&vors, 69), 0b1110);
        assert_eq!(f32::from_le_bytes(vors[73..77].try_into().unwrap()), 344.0);
        assert_eq!(f64::from_le_bytes(vors[77..85].try_into().unwrap()), 41.26);
        assert_eq!(f32::from_le_bytes(vors[101..105].try_into().unwrap()), 3.0);
        let ndbs = read_packet(&mut client);
        assert_eq!(u32_at(&ndbs, 8), 20);
        assert_eq!(u32_at(&ndbs, 16), 1);
        assert_eq!(ndbs.len(), 28 + 41);
        assert_eq!(c_string(&ndbs[28..34]), "BK");
        assert_eq!(u32_at(&ndbs, 65), 362_000);
        let waypoints = read_packet(&mut client);
        assert_eq!(u32_at(&waypoints, 8), 21);
        assert_eq!(u32_at(&waypoints, 16), 1);
        assert_eq!(waypoints.len(), 28 + 37);
        assert_eq!(c_string(&waypoints[28..34]), "MARNR");
        assert_eq!(
            f32::from_le_bytes(waypoints[61..65].try_into().unwrap()),
            4.25
        );
        let subscribed = read_packet(&mut client);
        assert_eq!(u32_at(&subscribed, 8), 19);
        assert_eq!(u32_at(&subscribed, 12), 25);
        assert_eq!(u32_at(&subscribed, 16), 1);
        let observation = read_packet(&mut client);
        assert_eq!(u32_at(&observation, 8), 10);
        assert_eq!(u32_at(&observation, 12), 13);
        let metar = c_string(&observation[16..]);
        assert!(metar.contains("LTFM"), "{metar}");
        assert!(metar.contains("36012G20KT"), "{metar}");
        assert!(metar.contains("Q1015"), "{metar}");
        let exception = read_packet(&mut client);
        assert_eq!(u32_at(&exception, 8), RECV_EXCEPTION);
        assert_eq!(
            u32_at(&exception, 12),
            EXCEPTION_WEATHER_UNABLE_TO_GET_OBSERVATION
        );
        // SetObservation applies wind and pressure to the sim.
        let mut set = words(&[0]);
        set.extend(b"LTFM 27008KT 6000 20/10 Q1002\0");
        client
            .write_all(&packet(weather::SET_OBSERVATION, 5, &set))
            .unwrap();
        pump_frame(&mut hub, &mut variables, frame);
        assert_eq!(
            read_datum(
                &mut variables,
                "AMBIENT WIND VELOCITY",
                Some("knots"),
                frame
            ),
            Some(8.0)
        );
        assert_eq!(
            read_datum(
                &mut variables,
                "SEA LEVEL PRESSURE",
                Some("millibars"),
                frame
            ),
            Some(1002.0)
        );
        // Cloud state is a 64x64 grid.
        let mut cloud = words(&[15]);
        for value in [41.0f64, 28.0, 0.0, 42.0, 29.0, 3000.0] {
            cloud.extend(value.to_le_bytes());
        }
        cloud.extend(words(&[0]));
        client
            .write_all(&packet(weather::REQUEST_CLOUD_STATE, 6, &cloud))
            .unwrap();
        pump_frame(&mut hub, &mut variables, frame);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 8), 11);
        assert_eq!(reply.len(), 16 + 64 * 64);
    }

    #[test]
    fn ai_input_and_flight_calls_fail_honestly() {
        let (mut hub, mut client, mut variables) = connect();
        // Well-formed bodies per the SDK signatures; every call
        // must answer with an exception, never silence or success.
        let cases: &[(u32, usize, u32)] = &[
            (calls::AI_CREATE_PARKED, 772, 22),
            (calls::AI_CREATE_ENROUTE, 788, 22),
            (calls::AI_CREATE_NON_ATC, 572, 22),
            (calls::AI_CREATE_SIMULATED, 316, 22),
            (calls::AI_RELEASE_CONTROL, 8, 3),
            (calls::AI_REMOVE_OBJECT, 8, 3),
            (calls::AI_SET_FLIGHT_PLAN, 264, 3),
            (calls::EXECUTE_MISSION_ACTION, 16, EXCEPTION_ERROR),
            (calls::COMPLETE_MISSION_ACTION, 16, EXCEPTION_ERROR),
            (calls::FLIGHT_LOAD, 256, EXCEPTION_ERROR),
            (calls::FLIGHT_SAVE, 516, EXCEPTION_ERROR),
            (calls::FLIGHT_PLAN_LOAD, 256, 23),
            (calls::SET_SYSTEM_STATE, 520, EXCEPTION_ERROR),
            (calls::MAP_INPUT_EVENT, 280, EXCEPTION_ERROR),
            (calls::SET_INPUT_GROUP_PRIORITY, 8, EXCEPTION_ERROR),
            (calls::REMOVE_INPUT_EVENT, 260, EXCEPTION_ERROR),
            (calls::CLEAR_INPUT_GROUP, 8, EXCEPTION_ERROR),
            (calls::SET_INPUT_GROUP_STATE, 8, EXCEPTION_ERROR),
            (calls::REQUEST_RESERVED_KEY, 260, EXCEPTION_ERROR),
        ];
        for (index, (kind, size, _)) in cases.iter().enumerate() {
            let mut body = vec![0u8; *size];
            // Object ids in the AI control calls name no real object.
            if matches!(
                *kind,
                calls::AI_RELEASE_CONTROL | calls::AI_REMOVE_OBJECT | calls::AI_SET_FLIGHT_PLAN
            ) {
                body[..4].copy_from_slice(&7u32.to_le_bytes());
            }
            client
                .write_all(&packet(*kind, index as u32 + 1, &body))
                .unwrap();
        }
        // Removing the user aircraft is an illegal operation, and a
        // truncated create is a plain error.
        client
            .write_all(&packet(calls::AI_REMOVE_OBJECT, 100, &words(&[0, 1])))
            .unwrap();
        client
            .write_all(&packet(calls::AI_CREATE_NON_ATC, 101, &[0u8; 10]))
            .unwrap();
        pump(&mut hub, &mut variables);
        for (index, (_, _, exception)) in cases.iter().enumerate() {
            let reply = read_packet(&mut client);
            assert_eq!(u32_at(&reply, 8), RECV_EXCEPTION);
            assert_eq!(u32_at(&reply, 12), *exception, "case {index}");
            assert_eq!(u32_at(&reply, 16), index as u32 + 1);
        }
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 12), 25);
        assert_eq!(u32_at(&reply, 16), 100);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 12), EXCEPTION_ERROR);
        assert_eq!(u32_at(&reply, 16), 101);
    }

    #[test]
    fn menu_and_text_overlay_round_trip() {
        let (mut hub, mut client, mut variables) = connect();
        // Menu item with a sub-item.
        let mut add = fixed_string("Add-ons", 256);
        add.extend(words(&[50, 7]));
        client
            .write_all(&packet(calls::MENU_ADD_ITEM, 1, &add))
            .unwrap();
        let mut sub = words(&[50]);
        sub.extend(fixed_string("Say hello", 256));
        sub.extend(words(&[51, 9]));
        client
            .write_all(&packet(calls::MENU_ADD_SUB_ITEM, 2, &sub))
            .unwrap();
        // Sub-item under a missing parent, and deleting a missing
        // item, are unrecognized-id exceptions.
        let mut orphan = words(&[99]);
        orphan.extend(fixed_string("Orphan", 256));
        orphan.extend(words(&[52, 0]));
        client
            .write_all(&packet(calls::MENU_ADD_SUB_ITEM, 3, &orphan))
            .unwrap();
        client
            .write_all(&packet(calls::MENU_DELETE_ITEM, 4, &words(&[99])))
            .unwrap();
        pump(&mut hub, &mut variables);
        for send_id in [3, 4] {
            let reply = read_packet(&mut client);
            assert_eq!(u32_at(&reply, 8), RECV_EXCEPTION);
            assert_eq!(u32_at(&reply, 12), EXCEPTION_UNRECOGNIZED_ID);
            assert_eq!(u32_at(&reply, 16), send_id);
        }
        let overlay = hub.overlay();
        assert_eq!(overlay.menu_items.len(), 1);
        assert_eq!(overlay.menu_items[0].label, "Add-ons");
        assert_eq!(overlay.menu_items[0].sub_items[0].label, "Say hello");
        assert!(overlay.text.is_none());
        // Picking the sub-item delivers its event and data.
        assert!(hub.select_menu_item(51));
        assert!(!hub.select_menu_item(99));
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 8), RECV_EVENT);
        assert_eq!(u32_at(&reply, 16), 51);
        assert_eq!(u32_at(&reply, 20), 9);
        // Print text shows with a displayed event, then times out.
        let mut text = words(&[0x101]);
        text.extend(5.0f32.to_le_bytes());
        text.extend(words(&[60, 6]));
        text.extend(b"Hello\0");
        client.write_all(&packet(calls::TEXT, 5, &text)).unwrap();
        let shown_at = Frame {
            simulation_seconds: 100.0,
            ..frame()
        };
        pump_frame(&mut hub, &mut variables, shown_at);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 8), RECV_EVENT);
        assert_eq!(u32_at(&reply, 16), 60);
        assert_eq!(u32_at(&reply, 20), 0x0001_0000);
        let shown = hub.overlay().text.expect("text shown");
        assert_eq!(shown.text, "Hello");
        assert_eq!(shown.color, [255, 255, 255]);
        assert!(!shown.menu);
        let later = Frame {
            simulation_seconds: 106.0,
            ..frame()
        };
        pump_frame(&mut hub, &mut variables, later);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 20), 0x0001_0004);
        assert!(hub.overlay().text.is_none());
        // Menu text: digit choice delivers MENU_SELECT_2 and
        // takes the text down.
        let mut menu_text = words(&[0x200]);
        menu_text.extend(0.0f32.to_le_bytes());
        menu_text.extend(words(&[61, 14]));
        menu_text.extend(b"Pick\n1. A\n2. B\0");
        client
            .write_all(&packet(calls::TEXT, 6, &menu_text))
            .unwrap();
        pump(&mut hub, &mut variables);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 20), 0x0001_0000);
        assert!(hub.overlay().text.expect("menu text").menu);
        assert!(hub.select_text_menu(2));
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 16), 61);
        assert_eq!(u32_at(&reply, 20), 1);
        assert!(hub.overlay().text.is_none());
        // An unknown text type is an invalid-enum exception.
        let mut bad = words(&[0x300]);
        bad.extend(0.0f32.to_le_bytes());
        bad.extend(words(&[62, 2]));
        bad.extend(b"X\0");
        client.write_all(&packet(calls::TEXT, 7, &bad)).unwrap();
        pump(&mut hub, &mut variables);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 8), RECV_EXCEPTION);
        assert_eq!(u32_at(&reply, 12), EXCEPTION_INVALID_ENUM);
        // Deleting the sub-item and the item empties the bar, and
        // closing clears what a client left behind.
        client
            .write_all(&packet(calls::MENU_DELETE_SUB_ITEM, 8, &words(&[50, 51])))
            .unwrap();
        pump(&mut hub, &mut variables);
        assert!(hub.overlay().menu_items[0].sub_items.is_empty());
        client.write_all(&packet(CLOSE, 9, &[])).unwrap();
        pump(&mut hub, &mut variables);
        assert!(hub.overlay().menu_items.is_empty());
    }

    #[test]
    fn camera_offset_is_stored_clamped_and_cleared_on_close() {
        let (mut hub, mut client, mut variables) = connect();
        assert_eq!(hub.camera_offset(), None);
        let mut body = Vec::new();
        for value in [0.1f32, -0.05, 0.2, 10.0, 5.0, -20.0] {
            body.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(calls::CAMERA_SET_RELATIVE_6DOF, 1, &body))
            .unwrap();
        pump(&mut hub, &mut variables);
        let offset = hub.camera_offset().expect("camera offset");
        assert_eq!(offset.delta_m, [0.1, -0.05, 0.2]);
        assert_eq!(offset.pitch_deg, 10.0);
        assert_eq!(offset.bank_deg, 5.0);
        assert_eq!(offset.heading_deg, -20.0);
        // Ignore-field keeps the pitch, out-of-range values clamp.
        let mut body = Vec::new();
        for value in [99.0f32, 0.0, 0.0, f32::MAX, 0.0, 270.0] {
            body.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(calls::CAMERA_SET_RELATIVE_6DOF, 2, &body))
            .unwrap();
        pump(&mut hub, &mut variables);
        let offset = hub.camera_offset().expect("camera offset");
        assert_eq!(offset.delta_m[0], 5.0);
        assert_eq!(offset.pitch_deg, 10.0);
        assert_eq!(offset.heading_deg, 180.0);
        // A non-finite field is an exception and changes nothing.
        let mut body = Vec::new();
        for value in [f32::NAN, 0.0, 0.0, 0.0, 0.0, 0.0] {
            body.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(calls::CAMERA_SET_RELATIVE_6DOF, 3, &body))
            .unwrap();
        pump(&mut hub, &mut variables);
        let reply = read_packet(&mut client);
        assert_eq!(u32_at(&reply, 8), RECV_EXCEPTION);
        assert_eq!(hub.camera_offset().expect("offset").pitch_deg, 10.0);
        client.write_all(&packet(CLOSE, 4, &[])).unwrap();
        pump(&mut hub, &mut variables);
        assert_eq!(hub.camera_offset(), None);
        assert_eq!(hub.client_count(), 0);
    }

    #[test]
    fn radio_variables_and_events_round_trip() {
        let (mut hub, mut client, mut variables) = connect();
        // COM and transponder state is seeded by the simulator;
        // LIGHT STROBE is known before its first publish.
        client
            .write_all(&define_packet(1, "COM ACTIVE FREQUENCY:1", "megahertz", 4))
            .unwrap();
        client
            .write_all(&define_packet(1, "TRANSPONDER CODE:1", "number", 4))
            .unwrap();
        client
            .write_all(&define_packet(1, "LIGHT STROBE", "bool", 4))
            .unwrap();
        let mut map = Vec::new();
        map.extend(5u32.to_le_bytes());
        map.extend(fixed_string("XPNDR_SET", 256));
        client
            .write_all(&packet(MAP_CLIENT_EVENT, 1, &map))
            .unwrap();
        let mut transmit = Vec::new();
        for value in [0u32, 5, 0x2000, 0, 0] {
            transmit.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(TRANSMIT_CLIENT_EVENT, 2, &transmit))
            .unwrap();
        let mut request = Vec::new();
        for value in [9u32, 1, 0, 1, 0, 0, 0, 0] {
            request.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(REQUEST_DATA, 3, &request))
            .unwrap();
        pump(&mut hub, &mut variables);
        let delivered = read_packet(&mut client);
        assert_eq!(u32_at(&delivered, 8), RECV_EVENT);
        let data = read_packet(&mut client);
        assert_eq!(u32_at(&data, 8), RECV_SIMOBJECT_DATA);
        assert_eq!(f64::from_le_bytes(data[40..48].try_into().unwrap()), 118.0);
        assert_eq!(f64::from_le_bytes(data[48..56].try_into().unwrap()), 2000.0);
        assert_eq!(f64::from_le_bytes(data[56..64].try_into().unwrap()), 0.0);
    }

    #[test]
    fn atc_string_datum_round_trip_and_unknown_string_rejected() {
        let (mut hub, mut client, mut variables) = connect();
        client
            .write_all(&define_packet(1, "ATC ID", "", 6))
            .unwrap();
        client
            .write_all(&define_packet(1, "NO SUCH STRING", "", 6))
            .unwrap();
        let mut set = Vec::new();
        for value in [1u32, 0, 0, 0, 0] {
            set.extend(value.to_le_bytes());
        }
        set.extend(fixed_string("TC-JAA", 32));
        client.write_all(&packet(SET_DATA, 2, &set)).unwrap();
        let mut request = Vec::new();
        for value in [9u32, 1, 0, 1, 0, 0, 0, 0] {
            request.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(REQUEST_DATA, 3, &request))
            .unwrap();
        pump(&mut hub, &mut variables);
        let exception = read_packet(&mut client);
        assert_eq!(u32_at(&exception, 8), RECV_EXCEPTION);
        assert_eq!(u32_at(&exception, 12), EXCEPTION_NAME_UNRECOGNIZED);
        let data = read_packet(&mut client);
        assert_eq!(u32_at(&data, 8), RECV_SIMOBJECT_DATA);
        assert_eq!(c_string(&data[40..72]), "TC-JAA");
    }

    #[test]
    fn synthetic_study_app_protocol6_end_to_end() {
        // A stand-in for an external study-level app: protocol 6
        // open, AircraftLoaded, L: and A: data, client data,
        // EX1 transmit, input events, facilities EX1.
        let (mut hub, mut client, mut variables) = connect();
        hub.set_diagnostic(true);
        variables.set('B', "BATTERY_1", None, Value::Number(0.0));
        variables.set('L', "STUDY_READY", None, Value::Number(1.0));

        // Subscribe AircraftLoaded; frame title is already set.
        let mut body = Vec::new();
        body.extend(50u32.to_le_bytes());
        body.extend(fixed_string("AircraftLoaded", 256));
        client
            .write_all(&packet(SUBSCRIBE_SYSTEM_EVENT, 1, &body))
            .unwrap();
        pump(&mut hub, &mut variables);
        let loaded = read_packet(&mut client);
        assert_eq!(u32_at(&loaded, 4), 6, "reply protocol matches client");
        assert_eq!(u32_at(&loaded, 8), RECV_EVENT_FILENAME);
        assert_eq!(c_string(&loaded[24..24 + 260]), "Test Plane");

        // Define L: plus A: and request once.
        client
            .write_all(&define_packet(1, "L:STUDY_READY", "number", 4))
            .unwrap();
        client
            .write_all(&define_packet(1, "AIRSPEED INDICATED", "knots", 4))
            .unwrap();
        client
            .write_all(&packet(REQUEST_DATA, 2, &words(&[9, 1, 0, 1, 0, 0, 0, 0])))
            .unwrap();
        pump(&mut hub, &mut variables);
        let data = read_packet(&mut client);
        assert_eq!(u32_at(&data, 8), RECV_SIMOBJECT_DATA);
        assert_eq!(f64::from_le_bytes(data[40..48].try_into().unwrap()), 1.0);
        assert_eq!(f64::from_le_bytes(data[48..56].try_into().unwrap()), 250.0);

        // Client data area round trip.
        let mut body = fixed_string("STUDY.BRIDGE", 256);
        body.extend(3u32.to_le_bytes());
        client
            .write_all(&packet(client_data::MAP_CLIENT_DATA_NAME, 3, &body))
            .unwrap();
        client
            .write_all(&packet(
                client_data::CREATE_CLIENT_DATA,
                4,
                &words(&[3, 16, 0]),
            ))
            .unwrap();
        client
            .write_all(&packet(
                client_data::ADD_TO_CLIENT_DATA_DEFINITION,
                5,
                &words(&[4, 0, 8, 0, 0]),
            ))
            .unwrap();
        let mut set = words(&[3, 4, 0, 0, 8]);
        set.extend(42f64.to_le_bytes());
        client
            .write_all(&packet(client_data::SET_CLIENT_DATA, 6, &set))
            .unwrap();
        client
            .write_all(&packet(
                client_data::REQUEST_CLIENT_DATA,
                7,
                &words(&[3, 10, 4, 1, 0, 0, 0, 0]),
            ))
            .unwrap();
        pump(&mut hub, &mut variables);
        let area = read_packet(&mut client);
        assert_eq!(u32_at(&area, 8), 16, "RECV_CLIENT_DATA");
        assert_eq!(f64::from_le_bytes(area[40..48].try_into().unwrap()), 42.0);

        // Map an event and transmit EX1 with five words.
        let mut body = Vec::new();
        body.extend(60u32.to_le_bytes());
        body.extend(fixed_string("PARKING_BRAKES", 256));
        client
            .write_all(&packet(MAP_CLIENT_EVENT, 8, &body))
            .unwrap();
        client
            .write_all(&packet(
                msfs::TRANSMIT_CLIENT_EVENT_EX1,
                9,
                &words(&[0, 60, 1, 16, 1, 2, 3, 4, 5]),
            ))
            .unwrap();
        pump(&mut hub, &mut variables);
        let event = read_packet(&mut client);
        assert_eq!(u32_at(&event, 8), 27, "RECV_EVENT_EX1");
        assert_eq!(u32_at(&event, 16), 60);
        for (index, word) in [1u32, 2, 3, 4, 5].iter().enumerate() {
            assert_eq!(u32_at(&event, 20 + index * 4), *word);
        }

        // Enumerate input events, set B:BATTERY_1 by hash, read back.
        client
            .write_all(&packet(msfs::ENUMERATE_INPUT_EVENTS, 10, &words(&[70])))
            .unwrap();
        pump(&mut hub, &mut variables);
        let list = read_packet(&mut client);
        assert_eq!(u32_at(&list, 8), 34, "RECV_ENUMERATE_INPUT_EVENTS");
        let count = u32_at(&list, 16) as usize;
        assert!(count >= 2);
        let mut battery_hash = None;
        for index in 0..count {
            let offset = 28 + index * 76;
            if c_string(&list[offset..offset + 64]) == "B:BATTERY_1" {
                battery_hash = Some(u64::from_le_bytes(
                    list[offset + 64..offset + 72].try_into().unwrap(),
                ));
            }
        }
        let hash = battery_hash.expect("B:BATTERY_1 enumerated");
        let mut body = Vec::new();
        body.extend(hash.to_le_bytes());
        body.extend(8u32.to_le_bytes());
        body.extend(1f64.to_le_bytes());
        client
            .write_all(&packet(msfs::SET_INPUT_EVENT, 11, &body))
            .unwrap();
        let mut body = Vec::new();
        body.extend(71u32.to_le_bytes());
        body.extend(hash.to_le_bytes());
        client
            .write_all(&packet(msfs::GET_INPUT_EVENT, 12, &body))
            .unwrap();
        pump(&mut hub, &mut variables);
        let value = read_packet(&mut client);
        assert_eq!(u32_at(&value, 8), 35, "RECV_GET_INPUT_EVENT");
        assert_eq!(f64::from_le_bytes(value[20..28].try_into().unwrap()), 1.0);
        assert_eq!(
            variables
                .read(&Reference::new('B', "BATTERY_1", None))
                .unwrap()
                .number()
                .unwrap(),
            1.0
        );

        // Facilities EX1 list.
        client
            .write_all(&packet(
                msfs::REQUEST_FACILITIES_LIST_EX1,
                13,
                &words(&[0, 80]),
            ))
            .unwrap();
        pump(&mut hub, &mut variables);
        let airports = read_packet(&mut client);
        assert_eq!(u32_at(&airports, 8), 18, "RECV_AIRPORT_LIST");
        assert_eq!(u32_at(&airports, 12), 80);
    }

    #[test]
    #[ignore = "prints a loopback throughput measurement"]
    fn measure_periodic_request_throughput() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut hub = Hub::spawn(listener);
        let mut client = TcpStream::connect(address).unwrap();
        let mut variables = variables();
        client.write_all(&open_packet("Bench")).unwrap();
        let mut define = Vec::new();
        define.extend(1u32.to_le_bytes());
        define.extend(fixed_string("AIRSPEED INDICATED", 256));
        define.extend(fixed_string("knots", 256));
        define.extend(4u32.to_le_bytes());
        define.extend(0f32.to_le_bytes());
        define.extend(0u32.to_le_bytes());
        client
            .write_all(&packet(ADD_TO_DATA_DEFINITION, 1, &define))
            .unwrap();
        let mut request = Vec::new();
        for value in [1u32, 1, 0, 3, 0, 0, 0, 0] {
            request.extend(value.to_le_bytes());
        }
        client
            .write_all(&packet(REQUEST_DATA, 2, &request))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let start = std::time::Instant::now();
        let frames = 10_000;
        for _ in 0..frames {
            hub.poll(&mut variables, frame());
        }
        let elapsed = start.elapsed();
        println!(
            "simconnect periodic poll: {frames} frames in {elapsed:?} ({:.0} frames/s, one client, one float64 datum)",
            frames as f64 / elapsed.as_secs_f64()
        );
    }
}
