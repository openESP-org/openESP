//! Client data areas: named byte areas shared between SimConnect
//! clients, the mechanism add-on SDKs use to exchange structs.
//! Areas persist for the hub lifetime and are zero filled until set.

use super::*;

pub(super) const MAP_CLIENT_DATA_NAME: u32 = 0x19;
pub(super) const CREATE_CLIENT_DATA: u32 = 0x1a;
pub(super) const ADD_TO_CLIENT_DATA_DEFINITION: u32 = 0x1b;
pub(super) const CLEAR_CLIENT_DATA_DEFINITION: u32 = 0x1c;
pub(super) const REQUEST_CLIENT_DATA: u32 = 0x1d;
pub(super) const SET_CLIENT_DATA: u32 = 0x1e;

const RECV_CLIENT_DATA: u32 = 16;
const MAX_AREA_SIZE: usize = 8192;
const MAX_TOTAL_SIZE: usize = 1 << 20;
const OFFSET_AUTO: u32 = 0xffff_ffff;
const PERIOD_ON_SET: u32 = 5;

pub(super) struct Area {
    data: Vec<u8>,
    read_only: bool,
    creator: u64,
    // False for areas auto-created by a reader before the writer
    // connected; an explicit create then adopts the area.
    explicit: bool,
}

#[derive(Clone)]
pub(super) struct ClientDatum {
    offset: usize,
    size: usize,
    epsilon: f32,
    datum_id: u32,
}

pub(super) struct ClientRequest {
    area: String,
    define_id: u32,
    period: u32,
    flags: u32,
    origin: u32,
    interval: u32,
    limit: u32,
    sent: u32,
    skipped: u32,
    last_second: i64,
    last: Vec<Vec<u8>>,
}

impl Hub {
    fn ensure_area(&mut self, name: &str, creator: u64, size: usize) -> &mut Area {
        self.client_areas
            .entry(name.to_owned())
            .or_insert_with(|| Area {
                data: vec![0; size.min(MAX_AREA_SIZE)],
                read_only: false,
                creator,
                explicit: false,
            })
    }

    pub(super) fn handle_client_data(
        &mut self,
        client: u64,
        kind: u32,
        send_id: u32,
        body: &[u8],
        frame: Frame<'_>,
    ) {
        match kind {
            MAP_CLIENT_DATA_NAME => {
                let (Some(name), Some(id)) = (body_string(body, 0), body_u32(body, 256)) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let name = name.trim().to_ascii_uppercase();
                if name.is_empty() {
                    return self.exception(client, EXCEPTION_NAME_UNRECOGNIZED, send_id, 0);
                }
                let session = self.sessions.get_mut(&client).expect("session");
                if session
                    .client_data_names
                    .get(&id)
                    .is_some_and(|mapped| *mapped != name)
                    || session
                        .client_data_names
                        .iter()
                        .any(|(mapped_id, mapped)| *mapped == name && *mapped_id != id)
                {
                    return self.exception(client, EXCEPTION_DUPLICATE_ID, send_id, 0);
                }
                session.client_data_names.insert(id, name);
            }
            CREATE_CLIENT_DATA => {
                let fields: Option<Vec<u32>> =
                    (0..3).map(|index| body_u32(body, index * 4)).collect();
                let Some(fields) = fields else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let (id, size, flags) = (fields[0], fields[1] as usize, fields[2]);
                let Some(name) = self.area_name(client, id) else {
                    return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
                };
                if size == 0 || size > MAX_AREA_SIZE {
                    return self.exception(client, EXCEPTION_INVALID_DATA_SIZE, send_id, 0);
                }
                if let Some(area) = self.client_areas.get_mut(&name) {
                    if area.explicit && area.data.len() != size {
                        return self.exception(client, EXCEPTION_ALREADY_CREATED, send_id, 0);
                    }
                    if !area.explicit {
                        area.data.resize(size, 0);
                        area.read_only = flags & 1 != 0;
                        area.creator = client;
                        area.explicit = true;
                    }
                    return;
                }
                let total: usize = self.client_areas.values().map(|area| area.data.len()).sum();
                if total + size > MAX_TOTAL_SIZE {
                    return self.exception(client, EXCEPTION_INVALID_DATA_SIZE, send_id, 0);
                }
                self.client_areas.insert(
                    name,
                    Area {
                        data: vec![0; size],
                        read_only: flags & 1 != 0,
                        creator: client,
                        explicit: true,
                    },
                );
            }
            ADD_TO_CLIENT_DATA_DEFINITION => {
                let parsed = (|| {
                    Some((
                        body_u32(body, 0)?,
                        body_u32(body, 4)?,
                        body_u32(body, 8)?,
                        f32::from_le_bytes(body.get(12..16)?.try_into().ok()?),
                        body_u32(body, 16)?,
                    ))
                })();
                let Some((define_id, offset, size_or_type, epsilon, datum_id)) = parsed else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let (offset, size) = if offset == OFFSET_AUTO {
                    // Size field carries a SIMCONNECT_DATATYPE here.
                    if !matches!(size_or_type, 1..=10 | 15 | 16) {
                        return self.exception(client, EXCEPTION_INVALID_DATA_TYPE, send_id, 0);
                    }
                    let offset = self
                        .sessions
                        .get(&client)
                        .and_then(|session| session.client_definitions.get(&define_id))
                        .map(|definition| {
                            definition
                                .iter()
                                .map(|datum| datum.offset + datum.size)
                                .max()
                                .unwrap_or(0)
                        })
                        .unwrap_or(0);
                    (offset, data_size(size_or_type))
                } else {
                    (offset as usize, size_or_type as usize)
                };
                if size == 0 || offset + size > MAX_AREA_SIZE {
                    return self.exception(client, EXCEPTION_OUT_OF_BOUNDS, send_id, 0);
                }
                let session = self.sessions.get_mut(&client).expect("session");
                session
                    .client_definitions
                    .entry(define_id)
                    .or_default()
                    .push(ClientDatum {
                        offset,
                        size,
                        epsilon,
                        datum_id,
                    });
            }
            CLEAR_CLIENT_DATA_DEFINITION => {
                let Some(define_id) = body_u32(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.client_definitions.remove(&define_id);
                    session
                        .client_requests
                        .retain(|_, request| request.define_id != define_id);
                }
            }
            REQUEST_CLIENT_DATA => {
                let fields: Option<Vec<u32>> =
                    (0..8).map(|index| body_u32(body, index * 4)).collect();
                let Some(fields) = fields else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let (id, request_id, define_id, period, flags, origin, interval, limit) = (
                    fields[0], fields[1], fields[2], fields[3], fields[4], fields[5], fields[6],
                    fields[7],
                );
                let Some(name) = self.area_name(client, id) else {
                    return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
                };
                if period > PERIOD_ON_SET {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                }
                let definition_size = self
                    .sessions
                    .get(&client)
                    .and_then(|session| session.client_definitions.get(&define_id))
                    .map(|definition| {
                        definition
                            .iter()
                            .map(|datum| datum.offset + datum.size)
                            .max()
                            .unwrap_or(0)
                    });
                let Some(definition_size) = definition_size else {
                    return self.exception(client, EXCEPTION_DEFINITION_ERROR, send_id, 0);
                };
                self.ensure_area(&name, client, definition_size);
                if period == 0 {
                    if let Some(session) = self.sessions.get_mut(&client) {
                        session.client_requests.remove(&request_id);
                    }
                    return;
                }
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.client_requests.insert(
                        request_id,
                        ClientRequest {
                            area: name,
                            define_id,
                            period,
                            flags,
                            origin,
                            interval,
                            limit,
                            sent: 0,
                            skipped: 0,
                            last_second: i64::MIN,
                            last: Vec::new(),
                        },
                    );
                }
                if period == 1 {
                    self.send_client_data(client, request_id, frame, true);
                    if let Some(session) = self.sessions.get_mut(&client) {
                        session.client_requests.remove(&request_id);
                    }
                }
            }
            SET_CLIENT_DATA => self.set_client_data(client, send_id, body, frame),
            _ => self.exception(client, EXCEPTION_ERROR, send_id, kind),
        }
    }

    fn area_name(&self, client: u64, id: u32) -> Option<String> {
        self.sessions
            .get(&client)
            .and_then(|session| session.client_data_names.get(&id).cloned())
    }

    fn set_client_data(&mut self, client: u64, send_id: u32, body: &[u8], frame: Frame<'_>) {
        // ClientDataID, DefineID, Flags, Reserved, cbUnitSize, data.
        let fields: Option<Vec<u32>> = (0..5).map(|index| body_u32(body, index * 4)).collect();
        let Some(fields) = fields else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let (id, define_id, flags) = (fields[0], fields[1], fields[2]);
        let Some(name) = self.area_name(client, id) else {
            return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
        };
        let definition: Vec<ClientDatum> = self
            .sessions
            .get(&client)
            .and_then(|session| session.client_definitions.get(&define_id).cloned())
            .unwrap_or_default();
        if definition.is_empty() {
            return self.exception(client, EXCEPTION_DEFINITION_ERROR, send_id, 0);
        }
        let size = definition
            .iter()
            .map(|datum| datum.offset + datum.size)
            .max()
            .unwrap_or(0);
        let area = self.ensure_area(&name, client, size);
        if area.read_only && area.creator != client {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        if area.data.len() < size {
            area.data.resize(size, 0);
        }
        let data = &body[20.min(body.len())..];
        if flags & 1 != 0 {
            // Tagged: datum id and value pairs.
            let mut offset = 0usize;
            while offset + 4 <= data.len() {
                let datum_id = u32_at(data, offset);
                offset += 4;
                let Some(datum) = definition.iter().find(|datum| datum.datum_id == datum_id) else {
                    return self.exception(client, EXCEPTION_DATUM_ID, send_id, 0);
                };
                let Some(bytes) = data.get(offset..offset + datum.size) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                offset += datum.size;
                let area = self.client_areas.get_mut(&name).expect("area");
                area.data[datum.offset..datum.offset + datum.size].copy_from_slice(bytes);
            }
        } else {
            let mut offset = 0usize;
            for datum in &definition {
                let Some(bytes) = data.get(offset..offset + datum.size) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                offset += datum.size;
                let area = self.client_areas.get_mut(&name).expect("area");
                area.data[datum.offset..datum.offset + datum.size].copy_from_slice(bytes);
            }
        }
        // ON_SET requests across all clients fire now.
        let due: Vec<(u64, u32)> = self
            .sessions
            .iter()
            .flat_map(|(client, session)| {
                session
                    .client_requests
                    .iter()
                    .filter(|(_, request)| request.period == PERIOD_ON_SET && request.area == name)
                    .map(|(request_id, _)| (*client, *request_id))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (client, request_id) in due {
            self.send_client_data(client, request_id, frame, false);
        }
    }

    pub(super) fn periodic_client_data(&mut self, client: u64, frame: Frame<'_>) {
        let due: Vec<u32> = self
            .sessions
            .get(&client)
            .map(|session| {
                session
                    .client_requests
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
            self.send_client_data(client, request_id, frame, false);
        }
        if let Some(session) = self.sessions.get_mut(&client) {
            session
                .client_requests
                .retain(|_, request| request.limit == 0 || request.sent < request.limit);
        }
    }

    fn send_client_data(
        &mut self,
        client: u64,
        request_id: u32,
        frame: Frame<'_>,
        immediate: bool,
    ) {
        let Some(session) = self.sessions.get_mut(&client) else {
            return;
        };
        let Some(request) = session.client_requests.get_mut(&request_id) else {
            return;
        };
        if !immediate && request.period != PERIOD_ON_SET {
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
        let (area_name, define_id, flags) =
            (request.area.clone(), request.define_id, request.flags);
        let Some(definition) = session.client_definitions.get(&define_id).cloned() else {
            return;
        };
        let local_id = session
            .client_data_names
            .iter()
            .find(|(_, name)| **name == area_name)
            .map_or(0, |(id, _)| *id);
        let area_data: Vec<u8> = self
            .client_areas
            .get(&area_name)
            .map(|area| area.data.clone())
            .unwrap_or_default();
        let changed_only = flags & 1 != 0;
        let tagged = flags & 2 != 0;
        let request = session
            .client_requests
            .get_mut(&request_id)
            .expect("request");
        let mut payload = Vec::new();
        let mut count = 0u32;
        let mut values = Vec::with_capacity(definition.len());
        for (index, datum) in definition.iter().enumerate() {
            let mut bytes = vec![0u8; datum.size];
            if let Some(source) = area_data.get(datum.offset..datum.offset + datum.size) {
                bytes.copy_from_slice(source);
            }
            let changed = match request.last.get(index) {
                Some(before) => datum_changed(before, &bytes, datum.epsilon),
                None => true,
            };
            values.push(bytes.clone());
            if changed_only && !changed && request.sent > 0 {
                continue;
            }
            if tagged {
                payload.extend(datum.datum_id.to_le_bytes());
            }
            payload.extend(bytes);
            count += 1;
        }
        request.last = values;
        request.last_second = frame.simulation_seconds.floor() as i64;
        if count == 0 {
            return;
        }
        request.sent += 1;
        let mut packet = recv_header(RECV_CLIENT_DATA);
        for value in [request_id, local_id, define_id, flags, 1, 1, count] {
            packet.extend(value.to_le_bytes());
        }
        packet.extend(payload);
        self.send(client, finish(packet));
    }
}

fn datum_changed(before: &[u8], now: &[u8], epsilon: f32) -> bool {
    if epsilon != 0.0 && before.len() == now.len() {
        let difference = match before.len() {
            4 => {
                let before = f32::from_le_bytes(before.try_into().expect("4 bytes"));
                let now = f32::from_le_bytes(now.try_into().expect("4 bytes"));
                f64::from((now - before).abs())
            }
            8 => {
                let before = f64::from_le_bytes(before.try_into().expect("8 bytes"));
                let now = f64::from_le_bytes(now.try_into().expect("8 bytes"));
                (now - before).abs()
            }
            _ => return before != now,
        };
        return difference > f64::from(epsilon.abs());
    }
    before != now
}
