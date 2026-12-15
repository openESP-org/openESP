//! The remaining FSX calls: AI objects, missions, flight files,
//! input mapping, menus, text and the relative camera. There is no
//! AI traffic, mission system, menu or text overlay in the
//! simulator, so those calls are parsed and answered with the
//! exception the real server returns for the failure, never a
//! faked success. The camera call is stored for the app to apply.
//!
//! Packet ids follow the FSX SP2 function order after the
//! facilities calls, as with client data, facilities and weather;
//! they are reconstructed and unverified against a real add-on.

use super::*;

pub(super) const MAP_INPUT_EVENT: u32 = 0x11;
pub(super) const SET_INPUT_GROUP_PRIORITY: u32 = 0x12;
pub(super) const REMOVE_INPUT_EVENT: u32 = 0x13;
pub(super) const CLEAR_INPUT_GROUP: u32 = 0x14;
pub(super) const SET_INPUT_GROUP_STATE: u32 = 0x15;
pub(super) const REQUEST_RESERVED_KEY: u32 = 0x16;
pub(super) const AI_CREATE_PARKED: u32 = 0x22;
pub(super) const AI_CREATE_ENROUTE: u32 = 0x23;
pub(super) const AI_CREATE_NON_ATC: u32 = 0x24;
pub(super) const AI_CREATE_SIMULATED: u32 = 0x25;
pub(super) const AI_RELEASE_CONTROL: u32 = 0x26;
pub(super) const AI_REMOVE_OBJECT: u32 = 0x27;
pub(super) const AI_SET_FLIGHT_PLAN: u32 = 0x28;
pub(super) const EXECUTE_MISSION_ACTION: u32 = 0x29;
pub(super) const COMPLETE_MISSION_ACTION: u32 = 0x2a;
pub(super) const FLIGHT_LOAD: u32 = 0x2b;
pub(super) const FLIGHT_SAVE: u32 = 0x2c;
pub(super) const FLIGHT_PLAN_LOAD: u32 = 0x2d;
pub(super) const SET_SYSTEM_STATE: u32 = 0x36;
pub(super) const MENU_ADD_ITEM: u32 = 0x37;
pub(super) const MENU_DELETE_ITEM: u32 = 0x38;
pub(super) const MENU_ADD_SUB_ITEM: u32 = 0x39;
pub(super) const MENU_DELETE_SUB_ITEM: u32 = 0x3a;
pub(super) const TEXT: u32 = 0x3b;
pub(super) const CAMERA_SET_RELATIVE_6DOF: u32 = 0x3c;

const EXCEPTION_CREATE_OBJECT_FAILED: u32 = 22;
const EXCEPTION_LOAD_FLIGHTPLAN_FAILED: u32 = 23;
const EXCEPTION_ILLEGAL_OPERATION: u32 = 25;

/// A CameraSetRelative6DOF offset from the eyepoint: delta in
/// meters (right, up, forward), angles in degrees. Pitch is
/// positive nose down, heading positive to the right, bank
/// positive rolling right, as in the SDK.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraOffset {
    pub delta_m: [f32; 3],
    pub pitch_deg: f32,
    pub bank_deg: f32,
    pub heading_deg: f32,
}

/// Minimum body size per call, from the SDK signatures with
/// 256-byte padded strings and a 56-byte init position.
fn minimum_body(kind: u32) -> Option<usize> {
    Some(match kind {
        MAP_INPUT_EVENT => 280,
        SET_INPUT_GROUP_PRIORITY | CLEAR_INPUT_GROUP | SET_INPUT_GROUP_STATE => 8,
        REMOVE_INPUT_EVENT | REQUEST_RESERVED_KEY => 260,
        AI_CREATE_PARKED => 772,
        AI_CREATE_ENROUTE => 788,
        AI_CREATE_NON_ATC => 572,
        AI_CREATE_SIMULATED => 316,
        AI_RELEASE_CONTROL | AI_REMOVE_OBJECT => 8,
        AI_SET_FLIGHT_PLAN => 264,
        EXECUTE_MISSION_ACTION | COMPLETE_MISSION_ACTION => 16,
        FLIGHT_LOAD | FLIGHT_PLAN_LOAD => 256,
        FLIGHT_SAVE => 516,
        SET_SYSTEM_STATE => 520,
        MENU_ADD_ITEM => 264,
        MENU_DELETE_ITEM => 4,
        MENU_ADD_SUB_ITEM => 268,
        MENU_DELETE_SUB_ITEM => 8,
        TEXT => 16,
        CAMERA_SET_RELATIVE_6DOF => 24,
        _ => return None,
    })
}

impl Hub {
    pub(super) fn is_named_call(kind: u32) -> bool {
        minimum_body(kind).is_some()
    }

    /// The latest camera offset a client set, if any. Cleared when
    /// that client disconnects.
    pub fn camera_offset(&self) -> Option<CameraOffset> {
        self.camera.map(|(_, offset)| offset)
    }

    pub(super) fn handle_named_call(&mut self, client: u64, kind: u32, send_id: u32, body: &[u8]) {
        let Some(minimum) = minimum_body(kind) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, kind);
        };
        if body.len() < minimum {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        match kind {
            CAMERA_SET_RELATIVE_6DOF => self.set_camera(client, send_id, body),
            AI_CREATE_PARKED | AI_CREATE_ENROUTE | AI_CREATE_NON_ATC | AI_CREATE_SIMULATED => {
                // No AI object world and no renderer support for
                // extra objects, so creation honestly fails and no
                // assigned object id is ever sent.
                self.exception(client, EXCEPTION_CREATE_OBJECT_FAILED, send_id, 0)
            }
            AI_RELEASE_CONTROL | AI_REMOVE_OBJECT | AI_SET_FLIGHT_PLAN => {
                let object = body_u32(body, 0).unwrap_or(u32::MAX);
                let exception = if object == OBJECT_USER {
                    EXCEPTION_ILLEGAL_OPERATION
                } else {
                    EXCEPTION_UNRECOGNIZED_ID
                };
                self.exception(client, exception, send_id, 0)
            }
            FLIGHT_PLAN_LOAD => {
                self.exception(client, EXCEPTION_LOAD_FLIGHTPLAN_FAILED, send_id, 0)
            }
            _ => self.exception(client, EXCEPTION_ERROR, send_id, kind),
        }
    }

    fn set_camera(&mut self, client: u64, send_id: u32, body: &[u8]) {
        let fields: Option<Vec<f32>> = (0..6)
            .map(|index| {
                body.get(index * 4..index * 4 + 4)
                    .map(|bytes| f32::from_le_bytes(bytes.try_into().expect("4 bytes")))
            })
            .collect();
        let Some(fields) = fields else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        // SIMCONNECT_CAMERA_IGNORE_FIELD keeps the current field.
        let previous = self.camera_offset().unwrap_or_default();
        let keep = [
            previous.delta_m[0],
            previous.delta_m[1],
            previous.delta_m[2],
            previous.pitch_deg,
            previous.bank_deg,
            previous.heading_deg,
        ];
        let mut values = [0f32; 6];
        for (index, value) in fields.into_iter().enumerate() {
            if value == f32::MAX {
                values[index] = keep[index];
            } else if value.is_finite() {
                values[index] = value;
            } else {
                return self.exception(client, EXCEPTION_ERROR, send_id, index as u32);
            }
        }
        let offset = CameraOffset {
            delta_m: [
                values[0].clamp(-5.0, 5.0),
                values[1].clamp(-5.0, 5.0),
                values[2].clamp(-5.0, 5.0),
            ],
            pitch_deg: values[3].clamp(-90.0, 90.0),
            bank_deg: values[4].clamp(-180.0, 180.0),
            heading_deg: values[5].clamp(-180.0, 180.0),
        };
        self.camera = Some((client, offset));
    }
}
