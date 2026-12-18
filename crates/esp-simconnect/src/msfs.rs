//! MSFS (KittyHawk protocol 5, SunRise protocol 6) calls added
//! after FSX SP2: TransmitClientEvent_EX1, the facilities EX1
//! family, facility data definitions and hash-addressed input
//! events. Packet ids and receive ids follow the open
//! node-simconnect client, which speaks the wire protocol
//! directly, cross-checked against the MSFS SDK reference:
//! TransmitClientEvent_EX1 0x44, AddToFacilityDefinition 0x45,
//! RequestFacilityData 0x46, SubscribeToFacilities_EX1 0x47,
//! UnsubscribeToFacilities_EX1 0x48, RequestFacilitiesList_EX1
//! 0x49, RequestFacilityData_EX1 0x4a, EnumerateInputEvents
//! 0x4f, GetInputEvent 0x50, SetInputEvent 0x51,
//! SubscribeInputEvent 0x52, UnsubscribeInputEvent 0x53,
//! EnumerateInputEventParams 0x54. Receive ids: EVENT_EX1 27,
//! FACILITY_DATA 28, FACILITY_DATA_END 29,
//! ENUMERATE_INPUT_EVENTS 34, GET_INPUT_EVENT 35,
//! SUBSCRIBE_INPUT_EVENT 36, ENUMERATE_INPUT_EVENT_PARAMS 37.
//! There is no RequestDataOnSimObject_EX1 in the SDK; the EX1
//! data family is the facilities one above.
//!
//! Input events enumerate the aircraft's B:, H: and L: variables
//! from the variable registry. The hash is FNV-1a 64 over the
//! qualified name, stable for the session; clients use the hash
//! enumeration hands them, as the SDK requires. Setting an input
//! event writes the variable, so gauges and behavior XML reading
//! it see the change.

use super::*;

pub(super) const TRANSMIT_CLIENT_EVENT_EX1: u32 = 0x44;
pub(super) const ADD_TO_FACILITY_DEFINITION: u32 = 0x45;
pub(super) const REQUEST_FACILITY_DATA: u32 = 0x46;
pub(super) const SUBSCRIBE_TO_FACILITIES_EX1: u32 = 0x47;
pub(super) const UNSUBSCRIBE_TO_FACILITIES_EX1: u32 = 0x48;
pub(super) const REQUEST_FACILITIES_LIST_EX1: u32 = 0x49;
pub(super) const REQUEST_FACILITY_DATA_EX1: u32 = 0x4a;
pub(super) const ENUMERATE_INPUT_EVENTS: u32 = 0x4f;
pub(super) const GET_INPUT_EVENT: u32 = 0x50;
pub(super) const SET_INPUT_EVENT: u32 = 0x51;
pub(super) const SUBSCRIBE_INPUT_EVENT: u32 = 0x52;
pub(super) const UNSUBSCRIBE_INPUT_EVENT: u32 = 0x53;
pub(super) const ENUMERATE_INPUT_EVENT_PARAMS: u32 = 0x54;

const RECV_EVENT_EX1: u32 = 27;
const RECV_FACILITY_DATA: u32 = 28;
const RECV_FACILITY_DATA_END: u32 = 29;
const RECV_ENUMERATE_INPUT_EVENTS: u32 = 34;
const RECV_GET_INPUT_EVENT: u32 = 35;
const RECV_SUBSCRIBE_INPUT_EVENT: u32 = 36;
const RECV_ENUMERATE_INPUT_EVENT_PARAMS: u32 = 37;

const EXCEPTION_GET_INPUT_EVENT_FAILED: u32 = 41;
const EXCEPTION_SET_INPUT_EVENT_FAILED: u32 = 42;

pub(super) fn is_msfs_call(kind: u32) -> bool {
    matches!(
        kind,
        TRANSMIT_CLIENT_EVENT_EX1
            | ADD_TO_FACILITY_DEFINITION
            | REQUEST_FACILITY_DATA
            | SUBSCRIBE_TO_FACILITIES_EX1
            | UNSUBSCRIBE_TO_FACILITIES_EX1
            | REQUEST_FACILITIES_LIST_EX1
            | REQUEST_FACILITY_DATA_EX1
            | ENUMERATE_INPUT_EVENTS
            | GET_INPUT_EVENT
            | SET_INPUT_EVENT
            | SUBSCRIBE_INPUT_EVENT
            | UNSUBSCRIBE_INPUT_EVENT
            | ENUMERATE_INPUT_EVENT_PARAMS
    )
}

pub(super) fn input_event_hash(qualified_name: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in qualified_name.to_ascii_uppercase().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Every input event the loaded aircraft publishes: B:, H: and
/// L: variables, qualified name, hash and current value.
fn input_events(variables: &Variables) -> Vec<(String, u64, Value)> {
    let mut events = Vec::new();
    for category in ['B', 'H', 'L'] {
        for (name, value) in variables.entries(category) {
            let qualified = format!("{category}:{name}");
            let hash = input_event_hash(&qualified);
            events.push((qualified, hash, value));
        }
    }
    events
}

fn find_input_event(variables: &Variables, hash: u64) -> Option<(String, Value)> {
    input_events(variables)
        .into_iter()
        .find(|(_, candidate, _)| *candidate == hash)
        .map(|(name, _, value)| (name, value))
}

fn encode_input_value(packet: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Text(text) => {
            packet.extend(1u32.to_le_bytes());
            packet.extend(fixed_string(text, 256));
        }
        Value::Number(number) => {
            packet.extend(0u32.to_le_bytes());
            packet.extend(number.to_le_bytes());
        }
    }
}

impl Hub {
    pub(super) fn handle_msfs(
        &mut self,
        client: u64,
        kind: u32,
        send_id: u32,
        body: &[u8],
        variables: &mut Variables,
        frame: Frame<'_>,
    ) {
        match kind {
            TRANSMIT_CLIENT_EVENT_EX1 => self.transmit_ex1(client, send_id, body, variables),
            ADD_TO_FACILITY_DEFINITION => {
                let (Some(define_id), Some(field)) = (body_u32(body, 0), body_string(body, 4))
                else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session
                        .facility_definitions
                        .entry(define_id)
                        .or_default()
                        .push(field);
                }
            }
            REQUEST_FACILITY_DATA | REQUEST_FACILITY_DATA_EX1 => {
                self.request_facility_data(client, send_id, body, frame)
            }
            REQUEST_FACILITIES_LIST_EX1 => {
                let (Some(list_type), Some(request_id)) = (body_u32(body, 0), body_u32(body, 4))
                else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if facilities::recv_id(list_type).is_none() {
                    return self.exception(client, EXCEPTION_INVALID_ENUM, send_id, 0);
                }
                self.send_facilities(client, list_type, request_id, frame.facilities);
            }
            SUBSCRIBE_TO_FACILITIES_EX1 => {
                let fields: Option<Vec<u32>> =
                    (0..3).map(|index| body_u32(body, index * 4)).collect();
                let Some(fields) = fields else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let (list_type, in_range, out_range) = (fields[0], fields[1], fields[2]);
                if facilities::recv_id(list_type).is_none() {
                    return self.exception(client, EXCEPTION_INVALID_ENUM, send_id, 0);
                }
                if let Some(session) = self.sessions.get_mut(&client) {
                    session
                        .facility_subscriptions_ex1
                        .insert(list_type, (in_range, out_range));
                }
                self.send_facilities(client, list_type, in_range, frame.facilities);
            }
            UNSUBSCRIBE_TO_FACILITIES_EX1 => {
                let Some(list_type) = body_u32(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                // Two flag bytes follow: unsubscribe in-range and
                // out-of-range independently. Either set drops the
                // subscription here, as lists are resent whole.
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.facility_subscriptions_ex1.remove(&list_type);
                }
            }
            ENUMERATE_INPUT_EVENTS => {
                let Some(request_id) = body_u32(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let events = input_events(variables);
                let chunks: Vec<&[(String, u64, Value)]> = if events.is_empty() {
                    vec![&[]]
                } else {
                    events.chunks(100).collect()
                };
                let out_of = chunks.len() as u32;
                for (index, chunk) in chunks.into_iter().enumerate() {
                    let mut packet = recv_header(RECV_ENUMERATE_INPUT_EVENTS);
                    for value in [request_id, chunk.len() as u32, index as u32, out_of] {
                        packet.extend(value.to_le_bytes());
                    }
                    for (name, hash, value) in chunk {
                        // SIMCONNECT_INPUT_EVENT_DESCRIPTOR:
                        // char[64] name, UINT64 hash, type.
                        packet.extend(fixed_string(name, 64));
                        packet.extend(hash.to_le_bytes());
                        let kind = match value {
                            Value::Text(_) => 1u32,
                            Value::Number(_) => 0u32,
                        };
                        packet.extend(kind.to_le_bytes());
                    }
                    self.send(client, finish(packet));
                }
            }
            GET_INPUT_EVENT => {
                let (Some(request_id), Some(hash)) = (body_u32(body, 0), body_u64(body, 4)) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                match find_input_event(variables, hash) {
                    Some((_, value)) => {
                        let mut packet = recv_header(RECV_GET_INPUT_EVENT);
                        packet.extend(request_id.to_le_bytes());
                        encode_input_value(&mut packet, &value);
                        self.send(client, finish(packet));
                    }
                    None => self.exception(client, EXCEPTION_GET_INPUT_EVENT_FAILED, send_id, 0),
                }
            }
            SET_INPUT_EVENT => {
                let Some(hash) = body_u64(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                // UINT64 hash, UINT32 byte count, then a float64
                // or a NUL-terminated string.
                let Some(size) = body_u32(body, 8) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let Some(bytes) = body.get(12..12 + size as usize) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let value = if size == 8 {
                    match bytes.try_into().ok().map(f64::from_le_bytes) {
                        Some(number) if number.is_finite() => Value::Number(number),
                        _ => {
                            return self.exception(
                                client,
                                EXCEPTION_SET_INPUT_EVENT_FAILED,
                                send_id,
                                0,
                            );
                        }
                    }
                } else {
                    Value::Text(c_string(bytes))
                };
                match find_input_event(variables, hash) {
                    Some((qualified, _)) => {
                        let (category, name) = datum_category(&qualified);
                        variables.set(category, name, None, value);
                    }
                    None => self.exception(client, EXCEPTION_SET_INPUT_EVENT_FAILED, send_id, 0),
                }
            }
            SUBSCRIBE_INPUT_EVENT => {
                let Some(hash) = body_u64(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                match find_input_event(variables, hash) {
                    Some((_, value)) => {
                        if let Some(session) = self.sessions.get_mut(&client) {
                            session
                                .input_subscriptions
                                .insert(hash, Some(value.clone()));
                        }
                        let mut packet = recv_header(RECV_SUBSCRIBE_INPUT_EVENT);
                        packet.extend(hash.to_le_bytes());
                        encode_input_value(&mut packet, &value);
                        self.send(client, finish(packet));
                    }
                    None => self.exception(client, EXCEPTION_GET_INPUT_EVENT_FAILED, send_id, 0),
                }
            }
            UNSUBSCRIBE_INPUT_EVENT => {
                let Some(hash) = body_u64(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.input_subscriptions.remove(&hash);
                }
            }
            ENUMERATE_INPUT_EVENT_PARAMS => {
                let Some(hash) = body_u64(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                match find_input_event(variables, hash) {
                    Some((_, value)) => {
                        let mut packet = recv_header(RECV_ENUMERATE_INPUT_EVENT_PARAMS);
                        packet.extend(hash.to_le_bytes());
                        let text = match value {
                            Value::Number(number) => number.to_string(),
                            Value::Text(text) => text,
                        };
                        packet.extend(fixed_string(&text, 260));
                        self.send(client, finish(packet));
                    }
                    None => self.exception(client, EXCEPTION_GET_INPUT_EVENT_FAILED, send_id, 0),
                }
            }
            _ => self.exception(client, EXCEPTION_ERROR, send_id, kind),
        }
    }

    fn transmit_ex1(&mut self, client: u64, send_id: u32, body: &[u8], variables: &mut Variables) {
        // ObjectID, EventID, GroupID, Flags, Data0..Data4.
        let fields: Option<Vec<u32>> = (0..9).map(|index| body_u32(body, index * 4)).collect();
        let Some(fields) = fields else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let (object, event_id, group) = (fields[0], fields[1], fields[2]);
        let data: [u32; 5] = fields[4..9].try_into().expect("five data words");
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
        let Some(name) = name else {
            return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
        };
        if !name.is_empty()
            && variables
                .dispatch_event(&name, Value::Number(f64::from(data[0] as i32)))
                .is_err()
        {
            return self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0);
        }
        // Deliver EX1 to protocol 5 and 6 clients that mapped the
        // name, the legacy single-word event to older clients.
        let targets: Vec<(u64, u32, u32)> = self
            .sessions
            .iter()
            .filter(|(_, session)| session.opened)
            .flat_map(|(target, session)| {
                session
                    .events
                    .iter()
                    .filter(|(mapped_id, mapped_name)| {
                        if name.is_empty() {
                            mapped_name.is_empty() && **mapped_id == event_id
                        } else {
                            mapped_name.eq_ignore_ascii_case(&name)
                        }
                    })
                    .map(|(mapped_id, _)| (*target, *mapped_id, session.protocol))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (target, mapped_id, protocol) in targets {
            if protocol >= 5 {
                let mut packet = recv_header(RECV_EVENT_EX1);
                packet.extend(group.to_le_bytes());
                packet.extend(mapped_id.to_le_bytes());
                for word in data {
                    packet.extend(word.to_le_bytes());
                }
                self.send(target, finish(packet));
            } else {
                self.event(target, mapped_id, data[0]);
            }
        }
    }

    fn request_facility_data(&mut self, client: u64, send_id: u32, body: &[u8], frame: Frame<'_>) {
        // DefineID, RequestID, char[16] ICAO, char[4] region,
        // and for EX1 a one-byte type filter.
        let (Some(define_id), Some(request_id)) = (body_u32(body, 0), body_u32(body, 4)) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let Some(icao_bytes) = body.get(8..24) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let icao = c_string(icao_bytes);
        let region = body.get(24..28).map(c_string).unwrap_or_default();
        let fields = self
            .sessions
            .get(&client)
            .and_then(|session| session.facility_definitions.get(&define_id).cloned())
            .unwrap_or_default();
        if fields.is_empty() {
            return self.exception(client, EXCEPTION_DEFINITION_ERROR, send_id, 0);
        }
        let facility = frame.facilities.iter().find(|facility| {
            facility.ident.eq_ignore_ascii_case(&icao)
                && (region.is_empty() || facility.region.eq_ignore_ascii_case(&region))
        });
        let Some(facility) = facility else {
            return self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0);
        };
        // One FACILITY_DATA packet with the defined fields in
        // definition order, then FACILITY_DATA_END. Field types
        // follow the SDK facility field names this server knows;
        // OPEN and CLOSE structure markers carry no data here,
        // nested runway and taxi structures are not modelled.
        let data_type = match facility.kind {
            FacilityKind::Airport => 0u32,
            FacilityKind::Vor => 19,
            FacilityKind::Ndb => 20,
            FacilityKind::Waypoint => 21,
        };
        let mut packet = recv_header(RECV_FACILITY_DATA);
        for value in [request_id, request_id, 0, data_type, 0, 0, 1] {
            packet.extend(value.to_le_bytes());
        }
        for field in &fields {
            encode_facility_field(&mut packet, field, facility);
        }
        self.send(client, finish(packet));
        let mut packet = recv_header(RECV_FACILITY_DATA_END);
        packet.extend(request_id.to_le_bytes());
        self.send(client, finish(packet));
    }

    /// Send subscribed input events whose value changed since
    /// the last frame. Called from poll.
    pub(super) fn input_event_changes(&mut self, variables: &Variables) {
        let clients: Vec<u64> = self.sessions.keys().copied().collect();
        for client in clients {
            let subscriptions: Vec<u64> = self
                .sessions
                .get(&client)
                .map(|session| session.input_subscriptions.keys().copied().collect())
                .unwrap_or_default();
            for hash in subscriptions {
                let Some((_, value)) = find_input_event(variables, hash) else {
                    continue;
                };
                let changed = self
                    .sessions
                    .get(&client)
                    .and_then(|session| session.input_subscriptions.get(&hash))
                    .is_some_and(|last| last.as_ref() != Some(&value));
                if changed {
                    if let Some(session) = self.sessions.get_mut(&client) {
                        session
                            .input_subscriptions
                            .insert(hash, Some(value.clone()));
                    }
                    let mut packet = recv_header(RECV_SUBSCRIBE_INPUT_EVENT);
                    packet.extend(hash.to_le_bytes());
                    encode_input_value(&mut packet, &value);
                    self.send(client, finish(packet));
                }
            }
        }
    }
}

fn encode_facility_field(packet: &mut Vec<u8>, field: &str, facility: &Facility) {
    match field.trim().to_ascii_uppercase().as_str() {
        "OPEN AIRPORT" | "CLOSE AIRPORT" | "OPEN VOR" | "CLOSE VOR" | "OPEN NDB" | "CLOSE NDB"
        | "OPEN WAYPOINT" | "CLOSE WAYPOINT" => {}
        "NAME" | "ICAO" => packet.extend(fixed_string(&facility.ident, 256)),
        "REGION" => packet.extend(fixed_string(&facility.region, 256)),
        "LATITUDE" => packet.extend(facility.latitude.to_le_bytes()),
        "LONGITUDE" => packet.extend(facility.longitude.to_le_bytes()),
        "ALTITUDE" => packet.extend(facility.altitude_m.to_le_bytes()),
        "MAGVAR" => packet.extend(facility.mag_var_deg.to_le_bytes()),
        "FREQUENCY" => packet.extend(facility.frequency_hz.to_le_bytes()),
        "LOCALIZER" => packet.extend(facility.localizer_deg.to_le_bytes()),
        "GLIDE_SLOPE" | "GLIDESLOPE" => packet.extend(facility.glide_slope_deg.to_le_bytes()),
        // Unknown fields encode as a zero float64 so packet
        // framing survives; SIMCONNECT.md names the subset.
        _ => packet.extend(0f64.to_le_bytes()),
    }
}
