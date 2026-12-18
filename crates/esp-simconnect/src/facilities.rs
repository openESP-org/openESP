//! Facilities lists. The app supplies airports, VOR/ILS, NDB and
//! waypoint facilities near the aircraft from the stock and
//! scenery BGLs. Subscribers get the full list again when it
//! changes, not only the additions.

use super::*;

pub(super) const REQUEST_FACILITIES_LIST: u32 = 0x1f;
pub(super) const SUBSCRIBE_TO_FACILITIES: u32 = 0x20;
pub(super) const UNSUBSCRIBE_TO_FACILITIES: u32 = 0x21;

pub(super) fn recv_id(list_type: u32) -> Option<u32> {
    // SIMCONNECT_FACILITY_LIST_TYPE to SIMCONNECT_RECV_ID.
    match list_type {
        0 => Some(18), // airport
        1 => Some(21), // waypoint
        2 => Some(20), // ndb
        3 => Some(19), // vor
        _ => None,
    }
}

impl Hub {
    pub(super) fn handle_facilities(
        &mut self,
        client: u64,
        kind: u32,
        send_id: u32,
        body: &[u8],
        frame: Frame<'_>,
    ) {
        let Some(list_type) = body_u32(body, 0) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        if recv_id(list_type).is_none() {
            return self.exception(client, EXCEPTION_INVALID_ENUM, send_id, 0);
        }
        match kind {
            REQUEST_FACILITIES_LIST => {
                let Some(request_id) = body_u32(body, 4) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                self.send_facilities(client, list_type, request_id, frame.facilities);
            }
            SUBSCRIBE_TO_FACILITIES => {
                let Some(request_id) = body_u32(body, 4) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.facility_subscriptions.insert(list_type, request_id);
                    session.facility_sent = frame.facilities.to_vec();
                }
                self.send_facilities(client, list_type, request_id, frame.facilities);
            }
            UNSUBSCRIBE_TO_FACILITIES => {
                if let Some(session) = self.sessions.get_mut(&client) {
                    session.facility_subscriptions.remove(&list_type);
                }
            }
            _ => self.exception(client, EXCEPTION_ERROR, send_id, kind),
        }
    }

    pub(super) fn facilities_changed(&mut self, frame: Frame<'_>) {
        if frame.facilities == self.last_facilities.as_slice() {
            return;
        }
        self.last_facilities = frame.facilities.to_vec();
        let subscribers: Vec<(u64, u32, u32)> = self
            .sessions
            .iter()
            .filter(|(_, session)| {
                session.opened && session.facility_sent.as_slice() != frame.facilities
            })
            .flat_map(|(client, session)| {
                session
                    .facility_subscriptions
                    .iter()
                    .map(|(list_type, request_id)| (*client, *list_type, *request_id))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (client, list_type, request_id) in subscribers {
            if let Some(session) = self.sessions.get_mut(&client) {
                session.facility_sent = frame.facilities.to_vec();
            }
            self.send_facilities(client, list_type, request_id, frame.facilities);
        }
    }

    pub(super) fn send_facilities(
        &self,
        client: u64,
        list_type: u32,
        request_id: u32,
        facilities: &[Facility],
    ) {
        let kind = match list_type {
            0 => FacilityKind::Airport,
            1 => FacilityKind::Waypoint,
            2 => FacilityKind::Ndb,
            _ => FacilityKind::Vor,
        };
        let entries: Vec<&Facility> = facilities
            .iter()
            .filter(|facility| facility.kind == kind)
            .collect();
        let chunks: Vec<&[&Facility]> = if entries.is_empty() {
            vec![&[]]
        } else {
            entries.chunks(100).collect()
        };
        let out_of = chunks.len() as u32;
        for (index, chunk) in chunks.into_iter().enumerate() {
            let mut packet = recv_header(recv_id(list_type).expect("checked"));
            for value in [request_id, chunk.len() as u32, index as u32, out_of] {
                packet.extend(value.to_le_bytes());
            }
            for facility in chunk {
                // SIMCONNECT_DATA_FACILITY_AIRPORT, packed, then the
                // fields each derived structure adds in declaration
                // order: waypoint mag var, NDB frequency, VOR flags,
                // localizer, glide slope position and angle.
                packet.extend(fixed_string(&facility.ident, 6));
                packet.extend(fixed_string(&facility.region, 3));
                packet.extend(facility.latitude.to_le_bytes());
                packet.extend(facility.longitude.to_le_bytes());
                packet.extend(facility.altitude_m.to_le_bytes());
                if kind != FacilityKind::Airport {
                    packet.extend(facility.mag_var_deg.to_le_bytes());
                }
                if matches!(kind, FacilityKind::Ndb | FacilityKind::Vor) {
                    packet.extend(facility.frequency_hz.to_le_bytes());
                }
                if kind == FacilityKind::Vor {
                    packet.extend(facility.vor_flags.to_le_bytes());
                    packet.extend(facility.localizer_deg.to_le_bytes());
                    packet.extend(facility.glide_latitude.to_le_bytes());
                    packet.extend(facility.glide_longitude.to_le_bytes());
                    packet.extend(facility.glide_altitude_m.to_le_bytes());
                    packet.extend(facility.glide_slope_deg.to_le_bytes());
                }
            }
            self.send(client, finish(packet));
        }
    }
}
