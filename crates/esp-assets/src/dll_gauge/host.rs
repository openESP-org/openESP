//! The PANELS function table handed to a gauge through its
//! ImportTable, in gauges.h order. Slots with no implementation
//! get a logging trap stub, so a gauge calling one is named in
//! the log instead of jumping through a null pointer.

use super::{ModuleState, element, loader, shim_string, with_state};
use anyhow::Result;
use esp_script::{Host, Program, Reference, Value};

pub const PANELS_SLOTS: usize = 64;

/// Panel service ids sent to the gauge callback, SDK order.
pub mod service {
    pub const PRE_QUERY: i32 = 0;
    pub const POST_QUERY: i32 = 1;
    pub const PRE_INSTALL: i32 = 2;
    pub const POST_INSTALL: i32 = 3;
    pub const PRE_INITIALIZE: i32 = 4;
    pub const POST_INITIALIZE: i32 = 5;
    pub const PRE_GENERATE: i32 = 6;
    pub const POST_GENERATE: i32 = 7;
    pub const PANEL_OPEN: i32 = 8;
    pub const PANEL_CLOSE: i32 = 9;
    pub const PRE_UPDATE: i32 = 10;
    pub const POST_UPDATE: i32 = 11;
    pub const PRE_DRAW: i32 = 12;
    pub const POST_DRAW: i32 = 13;
    pub const PRE_KILL: i32 = 14;
    pub const POST_KILL: i32 = 15;
}

/// Slot names in table order, for trap messages and reports.
const SLOT_NAMES: [&str; PANELS_SLOTS] = [
    "is_panel_window_visible_ident",
    "tooltip_units_getset",
    "element_list_query",
    "element_list_install",
    "element_list_initialize",
    "element_list_update",
    "element_list_generate",
    "element_list_plot",
    "element_list_erase",
    "element_list_kill",
    "mouse_list_install",
    "mouse_list_register",
    "mouse_list_unregister",
    "panel_window_toggle",
    "trigger_key_event",
    "register_var_by_name",
    "initialize_var",
    "initialize_var_by_name",
    "lookup_var",
    "unregister_var_by_name",
    "unregister_all_named_vars",
    "panel_window_close_ident",
    "panel_window_open_ident",
    "panel_window_toggle_hud_color",
    "panel_window_toggle_hud_units",
    "radio_stack_popup",
    "radio_stack_autoclose",
    "check_named_variable",
    "register_named_variable",
    "get_named_variable_value",
    "get_named_variable_typed_value",
    "set_named_variable_value",
    "set_named_variable_typed_value",
    "get_name_of_named_variable",
    "panel_resource_string_get",
    "panel_window_toggle_menu_id",
    "element_use_color",
    "set_gauge_flags",
    "get_gauge_flags",
    "gauge_calculator_code_precompile",
    "execute_calculator_code",
    "format_calculator_string",
    "get_units_enum",
    "get_aircraft_var_enum",
    "aircraft_varget",
    "panel_register_c_callback",
    "panel_get_registered_c_callback",
    "panel_get_aircraft_c_callback",
    "send_key_event",
    "register_key_event_handler",
    "unregister_key_event_handler",
    "process_shared_event_out",
    "is_master",
    "set_named_variable_value_sync",
    "set_named_variable_sync_enabled",
    "get_event_description",
    "get_event_token_string",
    "query_pdk",
    "get_event_count",
    "get_event_id_by_index",
    "open_ui_panel",
    "reserved_61",
    "reserved_62",
    "reserved_63",
];

pub fn fill_panels(state: &mut ModuleState) {
    let traps = loader::TrapPage::new(PANELS_SLOTS).ok();
    for (index, slot) in state.panels.iter_mut().enumerate() {
        *slot = match index {
            0 => is_panel_window_visible_ident as *const () as usize,
            2 => element_list_0 as *const () as usize,
            3 => element_list_1 as *const () as usize,
            4 => element_list_2 as *const () as usize,
            5 => element_list_3 as *const () as usize,
            6 => element_list_4 as *const () as usize,
            7 => element_list_5 as *const () as usize,
            8 => element_list_6 as *const () as usize,
            9 => element_list_7 as *const () as usize,
            10 => mouse_list_install as *const () as usize,
            11 => mouse_list_register as *const () as usize,
            12 => mouse_list_unregister as *const () as usize,
            13 | 21 | 22 | 35 => panel_window as *const () as usize,
            14 | 48 => trigger_key_event as *const () as usize,
            15 => register_var_by_name as *const () as usize,
            16 => initialize_var as *const () as usize,
            17 => initialize_var_by_name as *const () as usize,
            18 => lookup_var as *const () as usize,
            19 => unregister_var_by_name as *const () as usize,
            20 => unregister_all_named_vars as *const () as usize,
            27 => check_named_variable as *const () as usize,
            28 => register_named_variable as *const () as usize,
            29 | 30 => get_named_variable_value as *const () as usize,
            31 | 32 | 53 => set_named_variable_value as *const () as usize,
            33 => get_name_of_named_variable as *const () as usize,
            34 => panel_resource_string_get as *const () as usize,
            37 => set_gauge_flags as *const () as usize,
            38 => get_gauge_flags as *const () as usize,
            40 => execute_calculator_code as *const () as usize,
            41 => format_calculator_string as *const () as usize,
            42 => get_units_enum as *const () as usize,
            43 => get_aircraft_var_enum as *const () as usize,
            44 => aircraft_varget as *const () as usize,
            49 => register_key_event_handler as *const () as usize,
            50 => unregister_key_event_handler as *const () as usize,
            52 => is_master as *const () as usize,
            _ => traps
                .as_ref()
                .map(|traps| traps.stub(index, panels_trap as *const () as usize))
                .unwrap_or(panels_trap as *const () as usize),
        };
    }
    state.traps = traps;
}

/// Write our PANELS pointer into the module ImportTable. Entries
/// are { UINT32 import_id, PPANELS panels } packed to 4 bytes, so
/// the pointer sits at +4 and entries stride 12; id 0x0f is
/// PANELS, a zero id terminates the table.
pub fn publish_panels(
    state: &std::sync::Arc<std::sync::Mutex<ModuleState>>,
    image: &loader::Image,
) -> Result<()> {
    let Some(table) = image.export("ImportTable") else {
        // Some modules only export Linkage and use no PANELS
        // functions; they still load and receive callbacks.
        eprintln!("dll gauge: no ImportTable export, PANELS not published");
        return Ok(());
    };
    let panels = state.lock().unwrap().panels.as_ptr() as usize;
    unsafe {
        for index in 0..64 {
            let entry = table + index * 12;
            if !image.contains(entry) {
                break;
            }
            let id = std::ptr::read_unaligned(entry as *const u32);
            if id == 0 {
                break;
            }
            if id == 0x0f {
                std::ptr::write_unaligned((entry + 4) as *mut usize, panels);
            }
        }
    }
    Ok(())
}

extern "win64" fn panels_trap(id: usize) -> usize {
    let name = SLOT_NAMES.get(id).copied().unwrap_or("unknown");
    with_state(|state| {
        if state.missing_called.insert(format!("PANELS.{name}")) {
            state.note(format!("PANELS.{name} is not implemented yet"));
        }
    });
    0
}

extern "win64" fn is_panel_window_visible_ident(_panel_id: u32) -> i32 {
    1
}

/// Element routines: the element chain (static images, needles,
/// strings) is not walked yet. Gauges that draw through elements
/// get their callback and variables, and draw nothing until the
/// element layouts are implemented. Logged once per module.
macro_rules! element_list_fn {
    ($name:ident, $action:expr) => {
        extern "win64" fn $name(element: usize, _extra: usize) {
            element::list_action($action, element);
        }
    };
}
element_list_fn!(element_list_0, 0);
element_list_fn!(element_list_1, 1);
element_list_fn!(element_list_2, 2);
element_list_fn!(element_list_3, 3);
element_list_fn!(element_list_4, 4);
element_list_fn!(element_list_5, 5);
element_list_fn!(element_list_6, 6);
element_list_fn!(element_list_7, 7);

extern "win64" fn mouse_list_install(rect: usize, gauge: usize, _size: usize) {
    with_state(|state| {
        if gauge != 0 {
            state.current_gauge_header = gauge;
        }
        state.mouse_rects.retain(|(header, _)| *header != gauge);
        if rect != 0 {
            state.mouse_rects.push((gauge, rect));
        }
    });
}

extern "win64" fn mouse_list_register(rect: usize, gauge: usize, _size: usize) {
    mouse_list_install(rect, gauge, 0);
}

extern "win64" fn mouse_list_unregister(_rect: usize, gauge: usize, _size: usize) {
    with_state(|state| state.mouse_rects.retain(|(header, _)| *header != gauge));
}

extern "win64" fn panel_window(_id: u32) -> i32 {
    1
}

extern "win64" fn trigger_key_event(event_id: u32, value: u32) -> i32 {
    with_state(|state| state.key_events.push((event_id, value)));
    0
}

extern "win64" fn register_var_by_name(var: usize, var_type: i32, name: *const u8) {
    if let Some(name) = unsafe { shim_string(name) } {
        with_state(|state| {
            state.registered_vars.insert(name, (var, var_type));
        });
    }
}

extern "win64" fn initialize_var(module_var: usize) {
    if module_var != 0 {
        with_state(|state| refresh_module_var(state, module_var));
    }
}

/// MODULE_VAR packed layout: id at 0, var_ptr at 4, var_type at
/// 12, var_value at 16, var_old at 24. Token ids map through
/// the token table; named variables through the L: store;
/// MODULE_VAR_NONE and unknown ids keep the gauge-set value.
pub fn refresh_module_var(state: &mut ModuleState, module_var: usize) {
    if module_var == 0 {
        return;
    }
    let value = if let Some(name) = state.module_var_names.get(&module_var).cloned() {
        Some(read_named(state, &name))
    } else {
        let id = unsafe { std::ptr::read_unaligned(module_var as *const i32) };
        token_value(state, id)
    };
    if let Some(value) = value {
        unsafe {
            let old = std::ptr::read_unaligned((module_var + 16) as *const f64);
            std::ptr::write_unaligned((module_var + 24) as *mut f64, old);
            std::ptr::write_unaligned((module_var + 16) as *mut f64, value);
        }
    }
}

/// Token variable ids in gauges.h order for the common flight,
/// engine and systems variables, mapped to simvar references.
/// Unknown ids return None and are logged once by lookup_var.
fn token_reference(id: i32) -> Option<(&'static str, &'static str, f64)> {
    TOKEN_TABLE
        .iter()
        .find(|(token, _, _, _)| *token == id)
        .map(|(_, name, units, scale)| (*name, *units, *scale))
}

fn token_value(state: &mut ModuleState, id: i32) -> Option<f64> {
    if id == 1 {
        // TICK18 counts at 18 Hz; host elapsed is not tracked
        // here, so report update count via named store.
        let count = match state
            .named_vars
            .iter_mut()
            .find(|(name, _)| name == "__tick18")
        {
            Some((_, value)) => {
                *value += 1.0;
                *value
            }
            None => {
                state.named_vars.push(("__tick18".into(), 1.0));
                1.0
            }
        };
        return Some(count);
    }
    let (name, units, scale) = token_reference(id)?;
    let host = state.host.map(|host| host.0)?;
    let reference = Reference::new('A', name, Some(units));
    unsafe { (*host).read(&reference) }
        .ok()
        .and_then(|value| value.number().ok())
        .map(|value| value * scale)
}

extern "win64" fn initialize_var_by_name(module_var: usize, name: *const u8) {
    let Some(name) = (unsafe { shim_string(name) }) else {
        return;
    };
    with_state(|state| {
        let id = named_id(state, &name);
        state.module_var_names.insert(module_var, name);
        if module_var != 0 {
            unsafe {
                std::ptr::write_unaligned(module_var as *mut i32, id);
            }
        }
    });
    lookup_var(module_var);
}

extern "win64" fn lookup_var(module_var: usize) {
    if module_var == 0 {
        return;
    }
    with_state(|state| {
        let id = unsafe { std::ptr::read_unaligned(module_var as *const i32) };
        if !state.module_var_names.contains_key(&module_var)
            && id >= 0
            && token_reference(id).is_none()
            && state.missing_called.insert(format!("token {id}"))
        {
            state.note(format!("token variable id {id} is not mapped yet"));
        }
        refresh_module_var(state, module_var);
    });
}

extern "win64" fn unregister_var_by_name(name: *const u8) {
    if let Some(name) = unsafe { shim_string(name) } {
        with_state(|state| {
            state.registered_vars.remove(&name);
        });
    }
}

extern "win64" fn unregister_all_named_vars() {
    with_state(|state| state.registered_vars.clear());
}

fn named_id(state: &mut ModuleState, name: &str) -> i32 {
    let key = name.trim().to_ascii_uppercase();
    if let Some(id) = state.named_ids.get(&key) {
        return *id;
    }
    let id = state.named_vars.len() as i32;
    state.named_vars.push((key.clone(), 0.0));
    state.named_ids.insert(key, id);
    id
}

fn read_named(state: &mut ModuleState, name: &str) -> f64 {
    if let Some(host) = state.host.map(|host| host.0) {
        let reference = Reference::new('L', name, Some("number"));
        if let Ok(value) = unsafe { (*host).read(&reference) }
            && let Ok(number) = value.number()
        {
            return number;
        }
    }
    let id = named_id(state, name);
    state.named_vars[id as usize].1
}

fn write_named(state: &mut ModuleState, name: &str, value: f64) {
    let id = named_id(state, name);
    state.named_vars[id as usize].1 = value;
    if let Some(host) = state.host.map(|host| host.0) {
        let reference = Reference::new('L', name, Some("number"));
        let _ = unsafe { (*host).write(&reference, Value::Number(value)) };
    }
}

extern "win64" fn check_named_variable(name: *const u8) -> i32 {
    let Some(name) = (unsafe { shim_string(name) }) else {
        return -1;
    };
    with_state(|state| {
        state
            .named_ids
            .get(&name.trim().to_ascii_uppercase())
            .copied()
            .unwrap_or(-1)
    })
    .unwrap_or(-1)
}

extern "win64" fn register_named_variable(name: *const u8) -> i32 {
    let Some(name) = (unsafe { shim_string(name) }) else {
        return -1;
    };
    with_state(|state| named_id(state, &name)).unwrap_or(-1)
}

extern "win64" fn get_named_variable_value(id: i32, _units: i32) -> f64 {
    with_state(|state| {
        let Some((name, _)) = state.named_vars.get(id as usize).cloned() else {
            return 0.0;
        };
        read_named(state, &name)
    })
    .unwrap_or(0.0)
}

extern "win64" fn set_named_variable_value(id: i32, value: f64, _units: i32) {
    with_state(|state| {
        if let Some((name, _)) = state.named_vars.get(id as usize).cloned() {
            write_named(state, &name, value);
        }
    });
}

extern "win64" fn get_name_of_named_variable(id: i32) -> *const u8 {
    // Names live in the module state for the module lifetime.
    with_state(|state| {
        state
            .named_vars
            .get(id as usize)
            .map(|(name, _)| name.as_ptr())
            .unwrap_or(std::ptr::null())
    })
    .unwrap_or(std::ptr::null())
}

extern "win64" fn panel_resource_string_get(_id: u32) -> *const u8 {
    c"".as_ptr().cast()
}

extern "win64" fn set_gauge_flags(name: *const u8, flags: u32) {
    if let Some(name) = unsafe { shim_string(name) } {
        with_state(|state| {
            state.gauge_flags.insert(name, flags);
        });
    }
}

extern "win64" fn get_gauge_flags(name: *const u8) -> u32 {
    let Some(name) = (unsafe { shim_string(name) }) else {
        return 0;
    };
    with_state(|state| state.gauge_flags.get(&name).copied().unwrap_or(0)).unwrap_or(0)
}

extern "win64" fn execute_calculator_code(
    code: *const u8,
    fvalue: *mut f64,
    ivalue: *mut i32,
    svalue: *mut *const u8,
) -> i32 {
    let Some(code) = (unsafe { shim_string(code) }) else {
        return 0;
    };
    let result = with_state(|state| evaluate(state, &code));
    match result {
        Some(Ok(Some(Value::Number(number)))) => unsafe {
            if !fvalue.is_null() {
                *fvalue = number;
            }
            if !ivalue.is_null() {
                *ivalue = number as i32;
            }
            1
        },
        Some(Ok(Some(Value::Text(text)))) => unsafe {
            if !svalue.is_null() {
                // Leaked on purpose: the gauge reads it after we
                // return and the SDK gives no free function.
                *svalue = std::ffi::CString::new(text)
                    .map(|text| text.into_raw().cast::<u8>().cast_const())
                    .unwrap_or(std::ptr::null());
            }
            1
        },
        Some(Ok(None)) => 1,
        Some(Err(error)) => {
            with_state(|state| {
                if state.missing_called.insert(format!("calculator {code}")) {
                    state.note(format!("calculator code failed: {code}: {error}"));
                }
            });
            0
        }
        None => 0,
    }
}

struct DynHost(*mut dyn Host);

impl Host for DynHost {
    fn read(&mut self, reference: &Reference) -> std::result::Result<Value, esp_script::Error> {
        unsafe { (*self.0).read(reference) }
    }
    fn write(
        &mut self,
        reference: &Reference,
        value: Value,
    ) -> std::result::Result<(), esp_script::Error> {
        unsafe { (*self.0).write(reference, value) }
    }
}

fn evaluate(
    state: &mut ModuleState,
    code: &str,
) -> std::result::Result<Option<Value>, esp_script::Error> {
    let program = Program::compile(code)?;
    match state.host {
        Some(host) => program.evaluate(&mut DynHost(host.0)),
        None => {
            // No sim host during load: L variables still work
            // against the module store, key events queue.
            struct Local<'a>(&'a mut ModuleState);
            impl Host for Local<'_> {
                fn read(
                    &mut self,
                    reference: &Reference,
                ) -> std::result::Result<Value, esp_script::Error> {
                    match reference.category {
                        'L' => Ok(Value::Number(read_named(self.0, &reference.name))),
                        _ => Err(esp_script::Error::Variable(reference.name.clone())),
                    }
                }
                fn write(
                    &mut self,
                    reference: &Reference,
                    value: Value,
                ) -> std::result::Result<(), esp_script::Error> {
                    match reference.category {
                        'L' => {
                            write_named(self.0, &reference.name, value.number()?);
                            Ok(())
                        }
                        'K' => {
                            self.0.key_events.push((0, value.number()? as u32));
                            Ok(())
                        }
                        _ => Err(esp_script::Error::Variable(reference.name.clone())),
                    }
                }
            }
            program.evaluate(&mut Local(state))
        }
    }
}

extern "win64" fn format_calculator_string(
    result: *mut u8,
    result_size: u32,
    format: *const u8,
) -> i32 {
    let Some(format) = (unsafe { shim_string(format) }) else {
        return 0;
    };
    if result.is_null() || result_size == 0 {
        return 0;
    }
    let text = with_state(|state| {
        let template = esp_script::FormattedString::compile(&format).ok()?;
        match state.host {
            Some(host) => template.evaluate(&mut DynHost(host.0)).ok(),
            None => None,
        }
    })
    .flatten();
    let Some(text) = text else {
        return 0;
    };
    let bytes = text.as_bytes();
    let count = bytes.len().min(result_size as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), result, count);
        *result.add(count) = 0;
    }
    1
}

extern "win64" fn get_units_enum(name: *const u8) -> i32 {
    let Some(name) = (unsafe { shim_string(name) }) else {
        return -1;
    };
    with_state(|state| {
        let key = name.trim().to_ascii_lowercase();
        match state.units.iter().position(|unit| *unit == key) {
            Some(index) => index as i32,
            None => {
                state.units.push(key);
                state.units.len() as i32 - 1
            }
        }
    })
    .unwrap_or(-1)
}

extern "win64" fn get_aircraft_var_enum(name: *const u8) -> i32 {
    let Some(name) = (unsafe { shim_string(name) }) else {
        return -1;
    };
    with_state(|state| {
        let key = name.trim().to_ascii_uppercase();
        match state.aircraft_vars.iter().position(|var| *var == key) {
            Some(index) => index as i32,
            None => {
                state.aircraft_vars.push(key);
                state.aircraft_vars.len() as i32 - 1
            }
        }
    })
    .unwrap_or(-1)
}

extern "win64" fn aircraft_varget(simvar: i32, units: i32, index: i32) -> f64 {
    with_state(|state| {
        let Some(name) = state.aircraft_vars.get(simvar as usize).cloned() else {
            if state
                .missing_called
                .insert(format!("aircraft_varget {simvar}"))
            {
                state.note(format!(
                    "aircraft_varget enum {simvar} was never registered by name"
                ));
            }
            return 0.0;
        };
        let unit = state
            .units
            .get(units as usize)
            .cloned()
            .unwrap_or_else(|| "number".into());
        let name = if index > 0 {
            format!("{name}:{index}")
        } else {
            name
        };
        let Some(host) = state.host.map(|host| host.0) else {
            return 0.0;
        };
        let reference = Reference::new('A', &name, Some(&unit));
        unsafe { (*host).read(&reference) }
            .ok()
            .and_then(|value| value.number().ok())
            .unwrap_or(0.0)
    })
    .unwrap_or(0.0)
}

extern "win64" fn register_key_event_handler(handler: usize, userdata: usize) {
    with_state(|state| state.key_handlers.push((handler, userdata)));
}

extern "win64" fn unregister_key_event_handler(handler: usize, userdata: usize) {
    with_state(|state| {
        state
            .key_handlers
            .retain(|entry| *entry != (handler, userdata));
    });
}

extern "win64" fn is_master() -> i32 {
    1
}

/// (token id, simvar name, units, scale). Ids count from
/// MODULE_VAR_NONE in the SDK GAUGE_TOKEN declaration order.
/// Scales convert simvar units to token units where they
/// differ, for example flap and gear positions are 0..16383.
static TOKEN_TABLE: &[(i32, &str, &str, f64)] = &[
    (60, "SIM ON GROUND", "bool", 1.0),
    (61, "AIRSPEED INDICATED", "knots", 1.0),
    (64, "AIRSPEED MACH", "mach", 20480.0),
    (65, "VERTICAL SPEED", "meters per second", 256.0),
    (73, "PLANE ALTITUDE", "meters", 1.0),
    (75, "KOHLSMAN SETTING MB", "millibars", 1.0),
    (76, "KOHLSMAN SETTING HG", "inHg", 1.0),
    (77, "PLANE PITCH DEGREES", "degrees", 1.0),
    (78, "ATTITUDE INDICATOR PITCH DEGREES", "degrees", 1.0),
    (79, "PLANE BANK DEGREES", "degrees", 1.0),
    (80, "ATTITUDE INDICATOR BANK DEGREES", "degrees", 1.0),
    (81, "PLANE HEADING DEGREES MAGNETIC", "degrees", 1.0),
    (82, "MAGVAR", "degrees", 1.0),
    (86, "PLANE HEADING DEGREES TRUE", "degrees", 1.0),
    (103, "AUTOPILOT MASTER", "bool", 1.0),
    (107, "AUTOPILOT HEADING LOCK DIR", "degrees", 1.0),
    (109, "AUTOPILOT ALTITUDE LOCK VAR", "feet", 1.0),
    (116, "AUTOPILOT AIRSPEED HOLD VAR", "knots", 1.0),
    (135, "ENG N1 RPM:1", "percent", 1.0),
    (136, "ENG N2 RPM:1", "percent", 1.0),
    (137, "ENG FUEL FLOW GPH:1", "gallons per hour", 1.0),
    (138, "ENG FUEL FLOW PPH:1", "pounds per hour", 1.0),
    (170, "ENG N1 RPM:2", "percent", 1.0),
    (171, "ENG N2 RPM:2", "percent", 1.0),
    (267, "NUMBER OF ENGINES", "number", 1.0),
    (323, "BRAKE PARKING POSITION", "position", 16383.0),
    (325, "SPOILERS HANDLE POSITION", "position", 16383.0),
    (328, "FLAPS HANDLE PERCENT", "percent over 100", 16383.0),
    (331, "GEAR HANDLE POSITION", "position", 16383.0),
    (332, "GEAR CENTER POSITION", "position", 16383.0),
    (333, "GEAR LEFT POSITION", "position", 16383.0),
    (334, "GEAR RIGHT POSITION", "position", 16383.0),
    (390, "RECIP ENG RPM:1", "rpm", 1.0),
    (
        558,
        "GENERAL ENG THROTTLE LEVER POSITION:1",
        "position",
        1.0,
    ),
    (614, "RADIO HEIGHT", "feet", 1.0),
    (624, "TURB ENG N1:1", "percent", 1.0),
    (625, "TURB ENG N2:1", "percent", 1.0),
    (630, "TURB ENG EPR:1", "number", 1.0),
    (631, "TURB ENG ITT:1", "celsius", 1.0),
    (638, "TURB ENG FUEL FLOW PPH:1", "pounds per hour", 1.0),
    (643, "TURB ENG N1:2", "percent", 1.0),
    (644, "TURB ENG N2:2", "percent", 1.0),
    (700, "PROP RPM:1", "rpm", 1.0),
];
