//! The remaining FSX calls: AI objects, missions, flight files,
//! input mapping, menus, text and the relative camera. Menu items
//! and text are stored for the app to draw as an in-sim overlay,
//! and selections come back as events. The camera call is stored
//! for the app to apply.
//!
//! AI creation honestly fails. The renderer builds its draw list
//! once at load (user exterior and interior, scenery placements,
//! terrain) and has no path to add a model at runtime, and there
//! is no container-title lookup to resolve an AI aircraft title to
//! a model in the install, so a created object could not be
//! rendered or simulated. State-only objects a client can query
//! but never see would be faked traffic, so the create calls
//! return CREATE_OBJECT_FAILED until the renderer can add models
//! dynamically. Missions, flight files and input mapping have no
//! simulator counterpart either and return exceptions.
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

// SIMCONNECT_TEXT_RESULT values delivered as event data.
const TEXT_DISPLAYED: u32 = 0x0001_0000;
const TEXT_REMOVED: u32 = 0x0001_0002;
const TEXT_REPLACED: u32 = 0x0001_0003;
const TEXT_TIMEOUT: u32 = 0x0001_0004;

const MAX_MENU_ITEMS: usize = 32;
const MAX_TEXT_BYTES: usize = 4096;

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

/// One client menu-bar item, with its sub-items.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuItem {
    pub label: String,
    pub event_id: u32,
    pub data: u32,
    pub sub_items: Vec<MenuItem>,
}

/// Text a client asked to show. Menu text is the numbered-choice
/// form; the app routes digit keys to it while it is up.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayText {
    pub text: String,
    pub color: [u8; 3],
    pub menu: bool,
}

/// What the app should draw over the scene for SimConnect
/// clients: the menu bar and the current text, if any.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overlay {
    pub menu_items: Vec<MenuItem>,
    pub text: Option<OverlayText>,
}

pub(super) struct TextState {
    owner: u64,
    event_id: u32,
    text: OverlayText,
    expires_at: f64,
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

    /// The menu bar and text to draw over the scene.
    pub fn overlay(&self) -> Overlay {
        Overlay {
            menu_items: self
                .menu_items
                .iter()
                .map(|(_, item)| item.clone())
                .collect(),
            text: self.text.as_ref().map(|state| state.text.clone()),
        }
    }

    /// A menu-bar item or sub-item was picked in the sim. The
    /// owning client gets its event with the item data. Returns
    /// whether the event id named a live item.
    pub fn select_menu_item(&mut self, event_id: u32) -> bool {
        for (owner, item) in &self.menu_items {
            if item.event_id == event_id {
                let (owner, data) = (*owner, item.data);
                self.event(owner, event_id, data);
                return true;
            }
            for sub in &item.sub_items {
                if sub.event_id == event_id {
                    let (owner, data) = (*owner, sub.data);
                    self.event(owner, event_id, data);
                    return true;
                }
            }
        }
        false
    }

    /// A digit key was pressed while menu text is up. Choice is
    /// 1 to 10; the owning client gets MENU_SELECT_<choice> as
    /// event data and the text comes down.
    pub fn select_text_menu(&mut self, choice: u32) -> bool {
        if !(1..=10).contains(&choice) {
            return false;
        }
        let Some(state) = &self.text else {
            return false;
        };
        if !state.text.menu {
            return false;
        }
        let state = self.text.take().expect("checked");
        self.event(state.owner, state.event_id, choice - 1);
        true
    }

    /// Drop a client's menu items and text, on close or
    /// disconnect. No events are sent for them.
    pub(super) fn clear_overlay(&mut self, client: u64) {
        self.menu_items.retain(|(owner, _)| *owner != client);
        if self
            .text
            .as_ref()
            .is_some_and(|state| state.owner == client)
        {
            self.text = None;
        }
    }

    /// Expire timed text. Called from poll with the frame clock.
    pub(super) fn expire_text(&mut self, simulation_seconds: f64) {
        if self
            .text
            .as_ref()
            .is_some_and(|state| simulation_seconds >= state.expires_at)
        {
            let state = self.text.take().expect("checked");
            self.event(state.owner, state.event_id, TEXT_TIMEOUT);
        }
    }

    pub(super) fn handle_named_call(
        &mut self,
        client: u64,
        kind: u32,
        send_id: u32,
        body: &[u8],
        frame: Frame<'_>,
    ) {
        let Some(minimum) = minimum_body(kind) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, kind);
        };
        if body.len() < minimum {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        match kind {
            CAMERA_SET_RELATIVE_6DOF => self.set_camera(client, send_id, body),
            MENU_ADD_ITEM => self.menu_add_item(client, send_id, body),
            MENU_DELETE_ITEM => self.menu_delete_item(client, send_id, body),
            MENU_ADD_SUB_ITEM => self.menu_add_sub_item(client, send_id, body),
            MENU_DELETE_SUB_ITEM => self.menu_delete_sub_item(client, send_id, body),
            TEXT => self.set_text(client, send_id, body, frame),
            AI_CREATE_PARKED | AI_CREATE_ENROUTE | AI_CREATE_NON_ATC | AI_CREATE_SIMULATED => {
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

    fn menu_add_item(&mut self, client: u64, send_id: u32, body: &[u8]) {
        let (Some(label), Some(event_id), Some(data)) = (
            body_string(body, 0),
            body_u32(body, 256),
            body_u32(body, 260),
        ) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        if label.trim().is_empty() {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        // Re-adding an event id replaces the item in place.
        if let Some((_, item)) = self
            .menu_items
            .iter_mut()
            .find(|(owner, item)| *owner == client && item.event_id == event_id)
        {
            item.label = label;
            item.data = data;
            return;
        }
        if self.menu_items.len() >= MAX_MENU_ITEMS {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        self.menu_items.push((
            client,
            MenuItem {
                label,
                event_id,
                data,
                sub_items: Vec::new(),
            },
        ));
    }

    fn menu_delete_item(&mut self, client: u64, send_id: u32, body: &[u8]) {
        let Some(event_id) = body_u32(body, 0) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let before = self.menu_items.len();
        self.menu_items
            .retain(|(owner, item)| !(*owner == client && item.event_id == event_id));
        if self.menu_items.len() == before {
            self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
        }
    }

    fn menu_add_sub_item(&mut self, client: u64, send_id: u32, body: &[u8]) {
        let (Some(parent_id), Some(label), Some(event_id), Some(data)) = (
            body_u32(body, 0),
            body_string(body, 4),
            body_u32(body, 260),
            body_u32(body, 264),
        ) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        if label.trim().is_empty() {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        let Some((_, parent)) = self
            .menu_items
            .iter_mut()
            .find(|(owner, item)| *owner == client && item.event_id == parent_id)
        else {
            return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
        };
        if let Some(sub) = parent
            .sub_items
            .iter_mut()
            .find(|sub| sub.event_id == event_id)
        {
            sub.label = label;
            sub.data = data;
            return;
        }
        if parent.sub_items.len() >= MAX_MENU_ITEMS {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        parent.sub_items.push(MenuItem {
            label,
            event_id,
            data,
            sub_items: Vec::new(),
        });
    }

    fn menu_delete_sub_item(&mut self, client: u64, send_id: u32, body: &[u8]) {
        let (Some(parent_id), Some(event_id)) = (body_u32(body, 0), body_u32(body, 4)) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let Some((_, parent)) = self
            .menu_items
            .iter_mut()
            .find(|(owner, item)| *owner == client && item.event_id == parent_id)
        else {
            return self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
        };
        let before = parent.sub_items.len();
        parent.sub_items.retain(|sub| sub.event_id != event_id);
        if parent.sub_items.len() == before {
            self.exception(client, EXCEPTION_UNRECOGNIZED_ID, send_id, 0);
        }
    }

    fn set_text(&mut self, client: u64, send_id: u32, body: &[u8], frame: Frame<'_>) {
        // Type, duration seconds, event id, unit size, text.
        let (Some(text_type), Some(event_id), Some(unit_size)) =
            (body_u32(body, 0), body_u32(body, 8), body_u32(body, 12))
        else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let duration = f32::from_le_bytes(body[4..8].try_into().expect("4 bytes"));
        // Scroll and print types differ only in the high byte; the
        // low three bits pick the colour. Menu is its own type.
        let (menu, colour) = match text_type {
            0..=7 | 0x100..=0x107 => (false, text_type & 7),
            0x200 => (true, 1),
            _ => return self.exception(client, EXCEPTION_INVALID_ENUM, send_id, 0),
        };
        if !duration.is_finite() || duration < 0.0 {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        }
        let size = unit_size as usize;
        if size > MAX_TEXT_BYTES {
            return self.exception(client, EXCEPTION_INVALID_DATA_SIZE, send_id, 0);
        }
        let Some(bytes) = body.get(16..16 + size) else {
            return self.exception(client, EXCEPTION_ERROR, send_id, 0);
        };
        let text = c_string(bytes);
        if text.trim().is_empty() {
            // Empty text takes the caller's own text down.
            if self
                .text
                .as_ref()
                .is_some_and(|state| state.owner == client)
            {
                let state = self.text.take().expect("checked");
                self.event(state.owner, state.event_id, TEXT_REMOVED);
            }
            return;
        }
        if let Some(previous) = self.text.take() {
            self.event(previous.owner, previous.event_id, TEXT_REPLACED);
        }
        let color = match colour {
            0 => [0, 0, 0],
            2 => [255, 64, 64],
            3 => [64, 255, 64],
            4 => [96, 128, 255],
            5 => [255, 255, 64],
            6 => [255, 64, 255],
            7 => [64, 255, 255],
            _ => [255, 255, 255],
        };
        self.text = Some(TextState {
            owner: client,
            event_id,
            text: OverlayText { text, color, menu },
            expires_at: if duration > 0.0 {
                frame.simulation_seconds + f64::from(duration)
            } else {
                f64::INFINITY
            },
        });
        self.event(client, event_id, TEXT_DISPLAYED);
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
