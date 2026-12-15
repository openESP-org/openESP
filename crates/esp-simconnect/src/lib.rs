//! SimConnect-compatible server over TCP, speaking the FSX SP2 wire
//! protocol (protocol version 4) that Prepar3D inherited: 16-byte
//! send headers with the type ORed with 0xf0000000, 12-byte receive
//! headers, 256-byte padded strings, arguments in API declaration
//! order. This is a tested core subset, not the whole API. Supported
//! calls are listed in [`SUPPORTED`]; anything else gets a
//! SIMCONNECT_EXCEPTION error reply naming the send id, never silence
//! or a faked success. Named-pipe transport and FSUIPC offsets are
//! not implemented; clients connect over TCP as they would to a
//! SimConnect.xml configured Prepar3D.
//!
//! The hub owns no simulator state. The app polls it once per frame
//! with its variables, and client reader threads only move packets.

use esp_script::{Host, Reference, Value};
use esp_sim::variables::Variables;
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc::{self, Receiver, Sender},
};

pub const SUPPORTED: &[&str] = &[
    "SimConnect_Open",
    "SimConnect_MapClientEventToSimEvent",
    "SimConnect_TransmitClientEvent",
    "SimConnect_SetSystemEventState",
    "SimConnect_AddToDataDefinition",
    "SimConnect_ClearDataDefinition",
    "SimConnect_RequestDataOnSimObject (user object, all periods, changed and tagged flags)",
    "SimConnect_SetDataOnSimObject (numeric and fixed string datums)",
    "SimConnect_SubscribeToSystemEvent (Frame, Sim, Pause, SimStart, SimStop, AircraftLoaded)",
    "SimConnect_UnsubscribeFromSystemEvent",
    "SimConnect_RequestSystemState (AircraftLoaded, Sim, DialogMode, FlightLoaded, FlightPlan)",
];

const PROTOCOL: u32 = 4;
const SEND_MASK: u32 = 0xf000_0000;
const MAX_PACKET: usize = 1 << 20;
const OBJECT_USER: u32 = 0;

// Send packet types.
const OPEN: u32 = 0x01;
const MAP_CLIENT_EVENT: u32 = 0x04;
const TRANSMIT_CLIENT_EVENT: u32 = 0x05;
const SET_SYSTEM_EVENT_STATE: u32 = 0x06;
const ADD_TO_DATA_DEFINITION: u32 = 0x0c;
const CLEAR_DATA_DEFINITION: u32 = 0x0d;
const REQUEST_DATA: u32 = 0x0e;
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
const RECV_SYSTEM_STATE: u32 = 10;
const RECV_EVENT_FILENAME: u32 = 5;

// SIMCONNECT_EXCEPTION values used here.
const EXCEPTION_ERROR: u32 = 1;
const EXCEPTION_UNRECOGNIZED_ID: u32 = 3;
const EXCEPTION_UNOPENED: u32 = 4;
const EXCEPTION_VERSION_MISMATCH: u32 = 5;
const EXCEPTION_NAME_UNRECOGNIZED: u32 = 7;
const EXCEPTION_EVENT_ID_DUPLICATE: u32 = 9;
const EXCEPTION_INVALID_DATA_TYPE: u32 = 18;
const EXCEPTION_DEFINITION_ERROR: u32 = 28;

#[derive(Clone, Copy, Debug, Default)]
pub struct Frame<'a> {
    pub simulation_seconds: f64,
    pub frame_rate: f32,
    pub sim_speed: f32,
    pub paused: bool,
    pub aircraft_title: &'a str,
}

struct Datum {
    name: String,
    unit: Option<String>,
    data_type: u32,
    epsilon: f32,
    datum_id: u32,
}

struct Request {
    define_id: u32,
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
    definitions: HashMap<u32, Vec<Datum>>,
    requests: HashMap<u32, Request>,
    events: HashMap<u32, String>,
    subscriptions: HashMap<u32, String>,
    system_event_state: HashMap<u32, bool>,
    aircraft_loaded_sent: bool,
}

enum Message {
    Connected(u64, Sender<Vec<u8>>),
    Packet(u64, Vec<u8>),
    Closed(u64),
}

pub struct Hub {
    receiver: Receiver<Message>,
    writers: HashMap<u64, Sender<Vec<u8>>>,
    sessions: HashMap<u64, Session>,
    last_paused: bool,
    last_title: String,
}

impl Hub {
    /// Start accepting SimConnect clients on an already-bound
    /// listener. Binding is the caller's choice; the app binds
    /// loopback only unless told otherwise.
    pub fn spawn(listener: TcpListener) -> Self {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut next_id = 1u64;
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let id = next_id;
                next_id += 1;
                let (writer_sender, writer_receiver) = mpsc::channel::<Vec<u8>>();
                if sender.send(Message::Connected(id, writer_sender)).is_err() {
                    return;
                }
                if let Ok(mut write_half) = stream.try_clone() {
                    std::thread::spawn(move || {
                        while let Ok(packet) = writer_receiver.recv() {
                            if write_half.write_all(&packet).is_err() {
                                break;
                            }
                        }
                    });
                }
                let sender = sender.clone();
                std::thread::spawn(move || read_client(id, stream, sender));
            }
        });
        Self {
            receiver,
            writers: HashMap::new(),
            sessions: HashMap::new(),
            last_paused: false,
            last_title: String::new(),
        }
    }

    pub fn client_count(&self) -> usize {
        self.sessions
            .values()
            .filter(|session| session.opened)
            .count()
    }

    fn send(&self, client: u64, packet: Vec<u8>) {
        if let Some(writer) = self.writers.get(&client) {
            let _ = writer.send(packet);
        }
    }

    fn exception(&self, client: u64, exception: u32, send_id: u32, index: u32) {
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
                    self.writers.remove(&id);
                    self.sessions.remove(&id);
                }
                Message::Packet(id, packet) => self.handle(id, &packet, variables, frame),
            }
        }
        let title_changed =
            frame.aircraft_title != self.last_title && !frame.aircraft_title.is_empty();
        let pause_changed = frame.paused != self.last_paused;
        self.last_title = frame.aircraft_title.to_owned();
        self.last_paused = frame.paused;
        let clients: Vec<u64> = self.sessions.keys().copied().collect();
        for client in clients {
            self.periodic(client, variables, frame);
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
                    "sim" if pause_changed => {
                        self.event(client, event_id, u32::from(!frame.paused));
                    }
                    "pause" if pause_changed => {
                        self.event(client, event_id, u32::from(frame.paused));
                    }
                    "aircraftloaded" if title_changed => {
                        let mut packet = recv_header(RECV_EVENT_FILENAME);
                        packet.extend(0u32.to_le_bytes());
                        packet.extend(event_id.to_le_bytes());
                        packet.extend(0u32.to_le_bytes());
                        packet.extend(fixed_string(frame.aircraft_title, 256));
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

    fn handle(&mut self, client: u64, packet: &[u8], variables: &mut Variables, frame: Frame<'_>) {
        if packet.len() < 16 {
            return;
        }
        let protocol = u32_at(packet, 4);
        let kind = u32_at(packet, 8) & !SEND_MASK;
        let send_id = u32_at(packet, 12);
        let body = &packet[16..];
        if kind != OPEN && !self.sessions.get(&client).is_some_and(|s| s.opened) {
            self.exception(client, EXCEPTION_UNOPENED, send_id, 0);
            return;
        }
        match kind {
            OPEN => self.open(client, protocol, send_id, body, frame),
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
                    return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
                }
                let name = self
                    .sessions
                    .get(&client)
                    .and_then(|session| session.events.get(&event_id).cloned());
                match name {
                    Some(name) => {
                        if variables
                            .dispatch_event(&name, Value::Number(f64::from(data as i32)))
                            .is_err()
                        {
                            self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0);
                        }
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
                if !matches!(data_type, 1..=10) {
                    return self.exception(client, EXCEPTION_INVALID_DATA_TYPE, send_id, 0);
                }
                // Validate the datum now, as the real server does, so
                // a bad name fails at definition time.
                if read_datum(variables, &name, unit_option(&unit), frame).is_none()
                    && !is_string_type(data_type)
                {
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
                if object != OBJECT_USER {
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
            SET_DATA => self.set_data(client, send_id, body, variables),
            SUBSCRIBE_SYSTEM_EVENT => {
                let (Some(event_id), Some(name)) = (body_u32(body, 0), body_string(body, 4)) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "frame" | "sim" | "pause" | "simstart" | "simstop" | "aircraftloaded"
                ) {
                    return self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0);
                }
                let session = self.sessions.get_mut(&client).expect("session");
                session.subscriptions.insert(event_id, name.clone());
                if name.eq_ignore_ascii_case("simstart") && !session.aircraft_loaded_sent {
                    session.aircraft_loaded_sent = true;
                    self.event(client, event_id, 0);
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
                packet.extend(fixed_string(&text, 256));
                self.send(client, finish(packet));
            }
            _ => self.exception(client, EXCEPTION_ERROR, send_id, kind),
        }
    }

    fn open(&mut self, client: u64, protocol: u32, send_id: u32, body: &[u8], frame: Frame<'_>) {
        // Open body: name[256], reserved u32, reserved u8, "XSF",
        // then client version and build. Accept the FSX SP2 protocol
        // and its predecessors; Prepar3D clients use the same wire.
        if !(2..=PROTOCOL).contains(&protocol) || body.len() < 256 + 4 + 4 + 16 {
            self.exception(client, EXCEPTION_VERSION_MISMATCH, send_id, 0);
            return;
        }
        let name = body_string(body, 0).unwrap_or_default();
        if let Some(session) = self.sessions.get_mut(&client) {
            session.opened = true;
            session.name = name.clone();
        }
        eprintln!("simconnect: client {name:?} connected");
        let mut packet = recv_header(RECV_OPEN);
        packet.extend(fixed_string("openESP", 256));
        // Application version and build, then SimConnect version and
        // build. The SimConnect pair names the FSX SP2 interface this
        // server speaks; the application pair is openESP itself.
        for value in [0u32, 1, 0, 0, 10, 0, 61637, 0, 0, 0] {
            packet.extend(value.to_le_bytes());
        }
        self.send(client, finish(packet));
        let _ = frame;
    }

    fn set_data(&mut self, client: u64, send_id: u32, body: &[u8], variables: &mut Variables) {
        // DefineID, ObjectID, Flags, Reserved, cbUnitSize, data.
        let fields: Option<Vec<u32>> = (0..5).map(|index| body_u32(body, index * 4)).collect();
        let Some(fields) = fields else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let (define_id, object) = (fields[0], fields[1]);
        if object != OBJECT_USER {
            return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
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
            if is_string_type(data_type) {
                let text = c_string(bytes);
                variables.set('A', &name, unit.as_deref(), Value::Text(text));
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
                match unit.as_deref() {
                    Some(unit) => variables.set_number(&name, unit, value),
                    None => variables.set('A', &name, None, Value::Number(value)),
                }
            }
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
        let flags = request.flags;
        let Some(definition) = session.definitions.get(&define_id) else {
            return;
        };
        let changed_only = flags & 1 != 0;
        let tagged = flags & 2 != 0;
        let mut payload = Vec::new();
        let mut count = 0u32;
        let mut values = Vec::with_capacity(definition.len());
        for (index, datum) in definition.iter().enumerate() {
            let value = read_datum(variables, &datum.name, datum.unit.as_deref(), frame);
            values.push(value);
            let changed = match (value, request.last_values.get(index).copied().flatten()) {
                (Some(now), Some(before)) => (now - before).abs() > f64::from(datum.epsilon.abs()),
                _ => true,
            };
            if changed_only && !changed && request.sent > 0 {
                continue;
            }
            if tagged {
                payload.extend(datum.datum_id.to_le_bytes());
            }
            payload.extend(encode_datum(datum, value, frame));
            count += 1;
        }
        request.last_values = values;
        request.last_second = frame.simulation_seconds.floor() as i64;
        if count == 0 {
            return;
        }
        request.sent += 1;
        let mut packet = recv_header(RECV_SIMOBJECT_DATA);
        for value in [request_id, OBJECT_USER, define_id, flags, 1, 1, count] {
            packet.extend(value.to_le_bytes());
        }
        packet.extend(payload);
        self.send(client, finish(packet));
    }
}

fn read_client(id: u64, mut stream: TcpStream, sender: Sender<Message>) {
    let _ = stream.set_nodelay(true);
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
        _ => 8,
    }
}

fn read_datum(
    variables: &mut Variables,
    name: &str,
    unit: Option<&str>,
    frame: Frame<'_>,
) -> Option<f64> {
    if name.eq_ignore_ascii_case("TITLE") {
        return Some(0.0);
    }
    variables
        .read(&Reference::new('A', name, unit))
        .ok()
        .and_then(|value| value.number().ok())
        .filter(|value| value.is_finite())
        .or_else(|| {
            // Environment variables live in the E category.
            variables
                .read(&Reference::new('E', name, unit))
                .ok()
                .and_then(|value| value.number().ok())
                .filter(|value| value.is_finite())
        })
        .or_else(|| {
            name.eq_ignore_ascii_case("SIMULATION TIME")
                .then_some(frame.simulation_seconds)
        })
}

fn encode_datum(datum: &Datum, value: Option<f64>, frame: Frame<'_>) -> Vec<u8> {
    if is_string_type(datum.data_type) {
        let text = if datum.name.eq_ignore_ascii_case("TITLE") {
            frame.aircraft_title.to_owned()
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
        }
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
        let state = read_packet(&mut client);
        assert_eq!(u32_at(&state, 8), RECV_SYSTEM_STATE);
        assert_eq!(c_string(&state[24..24 + 256]), "Test Plane");
        let landing = variables
            .read(&Reference::new('A', "LIGHT LANDING", Some("bool")))
            .unwrap()
            .number()
            .unwrap();
        assert_eq!(landing, 1.0);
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
