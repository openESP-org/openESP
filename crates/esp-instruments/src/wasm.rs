//! MSFS WASM gauge and standalone module host on wasmtime.
//!
//! Lifecycle follows the SDK: `module_init`/`module_deinit` for
//! standalone modules, `NAME_gauge_callback` with panel service
//! ids for 2020 gauges, `NAME_gauge_init/update/draw/kill` for
//! 2024 gauges. Imports bind to the variable bank: named L vars,
//! aircraft vars, calculator code, key events, CommBus, and a
//! SimConnect subset with real dispatch delivery into guest
//! memory. WASI preview1 gets a read-only preopened package
//! directory and no network. Unimplemented imports trap by name.

use crate::{Canvas, VarBank, VarStore, VarValue, calculator};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::Path;
use wasmtime::{
    Caller, Config, Engine, ExternType, Instance, Linker, Memory, Module, Ref, Store, StoreLimits,
    StoreLimitsBuilder, Val,
};
use wasmtime_wasi::preview1::WasiP1Ctx;
use wasmtime_wasi::{DirPerms, FilePerms, WasiCtxBuilder};

pub mod service {
    pub const PRE_INSTALL: i32 = 2;
    pub const POST_INSTALL: i32 = 3;
    pub const PRE_INITIALIZE: i32 = 4;
    pub const POST_INITIALIZE: i32 = 5;
    pub const PRE_UPDATE: i32 = 10;
    pub const POST_UPDATE: i32 = 11;
    pub const PRE_DRAW: i32 = 12;
    pub const POST_DRAW: i32 = 13;
    pub const PRE_KILL: i32 = 14;
    pub const POST_KILL: i32 = 15;
}

#[derive(Clone, Debug)]
struct Datum {
    name: String,
    unit: String,
    data_type: i32,
}

#[derive(Clone, Debug)]
struct Request {
    request_id: i32,
    define_id: i32,
    period: i32,
    client_data: bool,
}

pub struct HostState {
    pub bank: VarBank,
    pub canvas: Canvas,
    pub log: Vec<String>,
    pub traps: Vec<String>,
    named_vars: Vec<String>,
    aircraft_vars: Vec<String>,
    units: Vec<String>,
    definitions: HashMap<i32, Vec<Datum>>,
    client_definitions: HashMap<i32, Vec<(i32, i32)>>,
    client_data: HashMap<i32, Vec<u8>>,
    client_names: HashMap<String, i32>,
    requests: Vec<Request>,
    event_names: HashMap<i32, String>,
    system_events: Vec<(i32, String)>,
    commbus: HashMap<String, i32>,
    pub commbus_calls: Vec<(String, Vec<u8>)>,
    dispatch_callback: Option<(i32, i32)>,
    dispatch_open_sent: bool,
    system_events_sent: Vec<i32>,
    nvg_color: [u8; 4],
    nvg_path: Vec<(f32, f32, f32, f32)>,
    wasi: WasiP1Ctx,
    limits: StoreLimits,
}

impl HostState {
    fn note(&mut self, message: String) {
        if self.log.len() < 512 && !self.log.contains(&message) {
            self.log.push(message);
        }
    }
}

pub struct WasmModule {
    store: Store<HostState>,
    instance: Instance,
    gauge: Option<String>,
    time: f64,
    scratch: Option<(i32, i32)>,
    pub name: String,
}

pub struct LoadReport {
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub gauge_callbacks: Vec<String>,
}

impl WasmModule {
    pub fn load(
        bytes: &[u8],
        name: &str,
        package_dir: &Path,
        gauge: Option<&str>,
        width: u32,
        height: u32,
    ) -> Result<(Self, LoadReport)> {
        let mut config = Config::new();
        config.consume_fuel(true);
        config.cranelift_opt_level(wasmtime::OptLevel::None);
        let engine = Engine::new(&config)?;
        let module = Module::new(&engine, bytes).context("compile wasm module")?;
        let report = LoadReport {
            imports: module
                .imports()
                .map(|import| format!("{}.{}", import.module(), import.name()))
                .collect(),
            exports: module
                .exports()
                .map(|export| export.name().to_owned())
                .collect(),
            gauge_callbacks: module
                .exports()
                .map(|export| export.name().to_owned())
                .filter(|name| name.contains("_gauge_") || name.starts_with("module_"))
                .collect(),
        };
        let mut wasi = WasiCtxBuilder::new();
        wasi.inherit_stdout().inherit_stderr();
        if package_dir.is_dir() {
            wasi.preopened_dir(package_dir, ".", DirPerms::READ, FilePerms::READ)
                .context("preopen package directory")?;
        }
        let state = HostState {
            bank: VarBank::new(),
            canvas: Canvas::new(width.max(1), height.max(1)),
            log: Vec::new(),
            traps: Vec::new(),
            named_vars: Vec::new(),
            aircraft_vars: Vec::new(),
            units: Vec::new(),
            definitions: HashMap::new(),
            client_definitions: HashMap::new(),
            client_data: HashMap::new(),
            client_names: HashMap::new(),
            requests: Vec::new(),
            event_names: HashMap::new(),
            system_events: Vec::new(),
            commbus: HashMap::new(),
            commbus_calls: Vec::new(),
            dispatch_callback: None,
            dispatch_open_sent: false,
            system_events_sent: Vec::new(),
            nvg_color: [255, 255, 255, 255],
            nvg_path: Vec::new(),
            wasi: wasi.build_p1(),
            limits: StoreLimitsBuilder::new()
                .memory_size(512 * 1024 * 1024)
                .instances(4)
                .memories(2)
                .tables(4)
                .build(),
        };
        let mut store = Store::new(&engine, state);
        store.limiter(|state| &mut state.limits);
        store.set_fuel(200_000_000)?;
        let mut linker = Linker::new(&engine);
        linker.allow_shadowing(true);
        wasmtime_wasi::preview1::add_to_linker_sync(&mut linker, |state: &mut HostState| {
            &mut state.wasi
        })?;
        for import in module.imports() {
            let ExternType::Func(ty) = import.ty() else {
                continue;
            };
            if import.module() == "wasi_snapshot_preview1" && import.name() != "commit_pages" {
                continue;
            }
            let func_name = import.name().to_owned();
            linker.func_new(
                import.module(),
                import.name(),
                ty,
                move |mut caller: Caller<'_, HostState>, args: &[Val], results: &mut [Val]| {
                    dispatch(&mut caller, &func_name, args, results)
                },
            )?;
        }
        linker.define_unknown_imports_as_traps(&module)?;
        let instance = linker
            .instantiate(&mut store, &module)
            .context("instantiate wasm module")?;
        let gauge = gauge.map(str::to_owned).or_else(|| {
            report
                .exports
                .iter()
                .find_map(|export| export.strip_suffix("_gauge_callback").map(str::to_owned))
        });
        let mut host = Self {
            store,
            instance,
            gauge,
            time: 0.0,
            scratch: None,
            name: name.to_owned(),
        };
        host.call_optional("__wasm_call_ctors", &[])?;
        host.call_optional("module_init", &[])?;
        host.install()?;
        Ok((host, report))
    }

    fn install(&mut self) -> Result<()> {
        if let Some(gauge) = self.gauge.clone() {
            let width = self.store.data().canvas.width as i32;
            let height = self.store.data().canvas.height as i32;
            if self.has(&format!("{gauge}_gauge_init")) {
                let data = self.scratch(64)?;
                self.write_i32(data, width)?;
                self.write_i32(data + 4, height)?;
                self.call(
                    &format!("{gauge}_gauge_init"),
                    &[Val::I64(1), Val::I32(data)],
                )?;
            } else if self.has(&format!("{gauge}_gauge_callback")) {
                for service_id in [
                    service::PRE_INSTALL,
                    service::POST_INSTALL,
                    service::PRE_INITIALIZE,
                    service::POST_INITIALIZE,
                ] {
                    let data = self.scratch(64)?;
                    self.write_i32(data, width)?;
                    self.write_i32(data + 4, height)?;
                    self.call(
                        &format!("{gauge}_gauge_callback"),
                        &[Val::I64(1), Val::I32(service_id), Val::I32(data)],
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn update(&mut self, dt: f64) -> Result<()> {
        self.time += dt;
        self.store.set_fuel(200_000_000)?;
        self.deliver_dispatch()?;
        if let Some(gauge) = self.gauge.clone() {
            if self.has(&format!("{gauge}_gauge_update")) {
                self.call(
                    &format!("{gauge}_gauge_update"),
                    &[Val::I64(1), Val::F32((dt as f32).to_bits())],
                )?;
            } else if self.has(&format!("{gauge}_gauge_callback")) {
                for service_id in [service::PRE_UPDATE, service::POST_UPDATE] {
                    self.call(
                        &format!("{gauge}_gauge_callback"),
                        &[Val::I64(1), Val::I32(service_id), Val::I32(0)],
                    )?;
                }
            }
        }
        for export in [
            "module_pre_sim_physics_update",
            "module_pre_sim_systems_update",
            "module_late_update",
            "module_update",
        ] {
            self.call_optional(export, &[Val::F32((dt as f32).to_bits())])?;
        }
        Ok(())
    }

    pub fn draw(&mut self) -> Result<()> {
        self.store.set_fuel(200_000_000)?;
        let (width, height) = {
            let canvas = &self.store.data().canvas;
            (canvas.width as i32, canvas.height as i32)
        };
        let data = self.scratch(64).unwrap_or(0);
        if data != 0 {
            let _ = self.write_f32(data, -1.0);
            let _ = self.write_f32(data + 4, -1.0);
            let _ = self.write_f64(data + 8, self.time);
            let _ = self.write_f32(data + 16, 0.016);
            let _ = self.write_i32(data + 20, width);
            let _ = self.write_i32(data + 24, height);
            let _ = self.write_i32(data + 28, width);
            let _ = self.write_i32(data + 32, height);
        }
        if let Some(gauge) = self.gauge.clone() {
            if self.has(&format!("{gauge}_gauge_draw")) {
                self.call(
                    &format!("{gauge}_gauge_draw"),
                    &[Val::I64(1), Val::I32(data)],
                )?;
            } else if self.has(&format!("{gauge}_gauge_callback")) {
                for service_id in [service::PRE_DRAW, service::POST_DRAW] {
                    self.call(
                        &format!("{gauge}_gauge_callback"),
                        &[Val::I64(1), Val::I32(service_id), Val::I32(data)],
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn mouse(&mut self, x: f32, y: f32, flags: i32) -> Result<()> {
        if let Some(gauge) = self.gauge.clone() {
            if self.has(&format!("{gauge}_mouse_callback")) {
                self.call(
                    &format!("{gauge}_mouse_callback"),
                    &[
                        Val::F32(x.to_bits()),
                        Val::F32(y.to_bits()),
                        Val::I32(flags),
                    ],
                )?;
            } else if self.has(&format!("{gauge}_gauge_mouse_handler")) {
                self.call(
                    &format!("{gauge}_gauge_mouse_handler"),
                    &[
                        Val::I64(1),
                        Val::F32(x.to_bits()),
                        Val::F32(y.to_bits()),
                        Val::I32(flags),
                    ],
                )?;
            }
        }
        Ok(())
    }

    pub fn kill(&mut self) -> Result<()> {
        if let Some(gauge) = self.gauge.clone() {
            if self.has(&format!("{gauge}_gauge_kill")) {
                self.call(&format!("{gauge}_gauge_kill"), &[Val::I64(1)])?;
            } else if self.has(&format!("{gauge}_gauge_callback")) {
                for service_id in [service::PRE_KILL, service::POST_KILL] {
                    self.call(
                        &format!("{gauge}_gauge_callback"),
                        &[Val::I64(1), Val::I32(service_id), Val::I32(0)],
                    )?;
                }
            }
        }
        self.call_optional("module_deinit", &[])
    }

    pub fn state(&mut self) -> &mut HostState {
        self.store.data_mut()
    }

    fn has(&mut self, name: &str) -> bool {
        self.instance.get_func(&mut self.store, name).is_some()
    }

    fn call_optional(&mut self, name: &str, args: &[Val]) -> Result<()> {
        if self.has(name) {
            self.call(name, args)
        } else {
            Ok(())
        }
    }

    fn call(&mut self, name: &str, args: &[Val]) -> Result<()> {
        let Some(func) = self.instance.get_func(&mut self.store, name) else {
            bail!("wasm export {name} missing");
        };
        let mut results = vec![Val::I32(0); func.ty(&self.store).results().len()];
        func.call(&mut self.store, args, &mut results)
            .with_context(|| format!("wasm call {name}"))?;
        Ok(())
    }

    fn memory(&mut self) -> Result<Memory> {
        self.instance
            .get_memory(&mut self.store, "memory")
            .context("wasm module exports no memory")
    }

    fn scratch(&mut self, size: i32) -> Result<i32> {
        // The buffer is reused across install, draw and dispatch,
        // so it must grow: writing a dispatch payload larger than
        // the 64 byte install struct into the old allocation
        // corrupts the guest heap and later call_indirect traps
        // on a null table element (FBW systems.wasm).
        if let Some((ptr, capacity)) = self.scratch
            && capacity >= size
        {
            return Ok(ptr);
        }
        let Some(malloc) = self.instance.get_func(&mut self.store, "malloc") else {
            bail!("wasm module exports no malloc for host structs");
        };
        let mut results = [Val::I32(0)];
        malloc.call(&mut self.store, &[Val::I32(size)], &mut results)?;
        let ptr = results[0].unwrap_i32();
        self.scratch = Some((ptr, size));
        Ok(ptr)
    }

    fn write_i32(&mut self, ptr: i32, value: i32) -> Result<()> {
        let memory = self.memory()?;
        memory.write(&mut self.store, ptr as usize, &value.to_le_bytes())?;
        Ok(())
    }

    fn write_f32(&mut self, ptr: i32, value: f32) -> Result<()> {
        let memory = self.memory()?;
        memory.write(&mut self.store, ptr as usize, &value.to_le_bytes())?;
        Ok(())
    }

    fn write_f64(&mut self, ptr: i32, value: f64) -> Result<()> {
        let memory = self.memory()?;
        memory.write(&mut self.store, ptr as usize, &value.to_le_bytes())?;
        Ok(())
    }

    fn deliver_dispatch(&mut self) -> Result<()> {
        let Some((callback_index, dispatch_context)) = self.store.data().dispatch_callback else {
            return Ok(());
        };
        let requests = self.store.data().requests.clone();
        let system_events = self.store.data().system_events.clone();
        let mut payloads: Vec<Vec<u8>> = Vec::new();
        if !self.store.data().dispatch_open_sent {
            // SIMCONNECT_RECV_OPEN must arrive before data or
            // events; guests initialize their handler tables on
            // it and trap on uninitialized entries without it.
            let mut buf = vec![0u8; 24 + 256 + 32];
            let total = buf.len() as i32;
            put_i32(&mut buf, 0, total);
            put_i32(&mut buf, 4, 6);
            put_i32(&mut buf, 8, 2);
            buf[12..19].copy_from_slice(b"openESP");
            put_i32(&mut buf, 12 + 256, 1);
            put_i32(&mut buf, 12 + 256 + 16, 6);
            payloads.push(buf);
            self.store.data_mut().dispatch_open_sent = true;
        }
        for (event_id, _name) in &system_events {
            if self.store.data().system_events_sent.contains(event_id) {
                continue;
            }
            self.store.data_mut().system_events_sent.push(*event_id);
            let mut buf = vec![0u8; 24];
            put_i32(&mut buf, 0, 24);
            put_i32(&mut buf, 4, 6);
            put_i32(&mut buf, 8, 4);
            put_i32(&mut buf, 16, *event_id);
            payloads.push(buf);
        }
        for request in &requests {
            if request.period == 0 {
                continue;
            }
            let state = self.store.data_mut();
            let mut data: Vec<u8> = Vec::new();
            let define_count;
            if request.client_data {
                data = state
                    .client_data
                    .get(&request.define_id)
                    .cloned()
                    .unwrap_or_default();
                define_count = 1;
            } else {
                let datums = state
                    .definitions
                    .get(&request.define_id)
                    .cloned()
                    .unwrap_or_default();
                define_count = datums.len() as i32;
                for datum in &datums {
                    let (category, var) = split_datum(&datum.name);
                    let value = state
                        .bank
                        .get(category, &var, Some(&datum.unit))
                        .map(|value| value.number())
                        .unwrap_or(0.0);
                    match datum.data_type {
                        1 => data.extend_from_slice(&(value as i32).to_le_bytes()),
                        2 => data.extend_from_slice(&(value as i64).to_le_bytes()),
                        3 => data.extend_from_slice(&(value as f32).to_le_bytes()),
                        5..=11 => {
                            let size = [8usize, 32, 64, 128, 256, 260, 256]
                                [(datum.data_type - 5) as usize];
                            let text = state
                                .bank
                                .get(category, &var, Some(&datum.unit))
                                .map(|value| match value {
                                    VarValue::Text(text) => text,
                                    VarValue::Number(number) => number.to_string(),
                                })
                                .unwrap_or_default();
                            let mut field = vec![0u8; size];
                            let bytes = text.as_bytes();
                            let count = bytes.len().min(size - 1);
                            field[..count].copy_from_slice(&bytes[..count]);
                            data.extend_from_slice(&field);
                        }
                        _ => data.extend_from_slice(&value.to_le_bytes()),
                    }
                }
            }
            // SIMCONNECT_RECV_SIMOBJECT_DATA has dwObjectID at
            // 16 and data at 40; RECV_CLIENT_DATA drops the
            // object id, data at 36.
            let header = if request.client_data {
                36usize
            } else {
                40usize
            };
            let mut buf = vec![0u8; header + data.len()];
            let total = buf.len() as i32;
            put_i32(&mut buf, 0, total);
            put_i32(&mut buf, 4, 6);
            put_i32(&mut buf, 8, if request.client_data { 16 } else { 8 });
            put_i32(&mut buf, 12, request.request_id);
            if request.client_data {
                put_i32(&mut buf, 16, request.define_id);
                put_i32(&mut buf, 32, define_count);
            } else {
                put_i32(&mut buf, 20, request.define_id);
                put_i32(&mut buf, 36, define_count);
            }
            buf[header..].copy_from_slice(&data);
            payloads.push(buf);
        }
        // Period ONCE (1) requests deliver a single dispatch.
        self.store
            .data_mut()
            .requests
            .retain(|request| request.period != 1);
        if payloads.is_empty() {
            return Ok(());
        }
        let table = self
            .instance
            .get_table(&mut self.store, "__indirect_function_table")
            .context("dispatch callback set but no indirect function table")?;
        let Some(Ref::Func(Some(func))) = table.get(&mut self.store, callback_index as u64) else {
            bail!("dispatch callback index {callback_index} is not a function");
        };
        for payload in payloads {
            let ptr = self.scratch(payload.len().max(64) as i32)?;
            let memory = self.memory()?;
            memory.write(&mut self.store, ptr as usize, &payload)?;
            let mut results = vec![Val::I32(0); func.ty(&self.store).results().len()];
            func.call(
                &mut self.store,
                &[
                    Val::I32(ptr),
                    Val::I32(payload.len() as i32),
                    Val::I32(dispatch_context),
                ],
                &mut results,
            )
            .context("simconnect dispatch callback")?;
        }
        Ok(())
    }
}

fn put_i32(buf: &mut [u8], offset: usize, value: i32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn split_datum(name: &str) -> (char, String) {
    let trimmed = name.trim();
    if let Some((category, rest)) = trimmed.split_once(':')
        && category.len() == 1
    {
        return (category.chars().next().unwrap(), rest.to_owned());
    }
    ('A', trimmed.to_owned())
}

fn read_cstring(caller: &mut Caller<'_, HostState>, ptr: i32) -> String {
    if ptr == 0 {
        return String::new();
    }
    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return String::new();
    };
    let data = memory.data(&*caller);
    let start = (ptr as usize).min(data.len());
    let end = data[start..]
        .iter()
        .position(|byte| *byte == 0)
        .map(|offset| start + offset)
        .unwrap_or(data.len());
    String::from_utf8_lossy(&data[start..end]).into_owned()
}

fn read_bytes(caller: &mut Caller<'_, HostState>, ptr: i32, len: i32) -> Vec<u8> {
    if ptr == 0 || len <= 0 {
        return Vec::new();
    }
    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let data = memory.data(&*caller);
    let start = (ptr as usize).min(data.len());
    let end = (start + len as usize).min(data.len());
    data[start..end].to_vec()
}

fn write_bytes(caller: &mut Caller<'_, HostState>, ptr: i32, bytes: &[u8]) {
    if ptr == 0 {
        return;
    }
    if let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) {
        let _ = memory.write(&mut *caller, ptr as usize, bytes);
    }
}

fn arg_i32(args: &[Val], index: usize) -> i32 {
    match args.get(index) {
        Some(Val::I32(value)) => *value,
        Some(Val::I64(value)) => *value as i32,
        _ => 0,
    }
}

fn arg_f64(args: &[Val], index: usize) -> f64 {
    match args.get(index) {
        Some(Val::F64(value)) => f64::from_bits(*value),
        Some(Val::F32(value)) => f32::from_bits(*value) as f64,
        Some(Val::I32(value)) => *value as f64,
        _ => 0.0,
    }
}

fn arg_f32(args: &[Val], index: usize) -> f32 {
    arg_f64(args, index) as f32
}

fn set_result(results: &mut [Val], value: Val) {
    if let Some(first) = results.first_mut() {
        *first = value;
    }
}

fn dispatch(
    caller: &mut Caller<'_, HostState>,
    name: &str,
    args: &[Val],
    results: &mut [Val],
) -> Result<()> {
    for result in results.iter_mut() {
        *result = match result {
            Val::I64(_) => Val::I64(0),
            Val::F32(_) => Val::F32(0),
            Val::F64(_) => Val::F64(0),
            _ => Val::I32(0),
        };
    }
    match name {
        "commit_pages" => set_result(results, Val::I32(0)),
        "register_named_variable" => {
            let var = read_cstring(caller, arg_i32(args, 0));
            let state = caller.data_mut();
            let id = match state.named_vars.iter().position(|known| *known == var) {
                Some(index) => index as i32 + 1,
                None => {
                    state.named_vars.push(var);
                    state.named_vars.len() as i32
                }
            };
            set_result(results, Val::I32(id));
        }
        "unregister_all_named_vars" => caller.data_mut().named_vars.clear(),
        "get_named_variable_value" | "get_named_variable_typed_value" => {
            let id = arg_i32(args, 0);
            let state = caller.data_mut();
            let value = state
                .named_vars
                .get((id - 1).max(0) as usize)
                .cloned()
                .map(|var| state.bank.number('L', &var))
                .unwrap_or(0.0);
            set_result(results, Val::F64(value.to_bits()));
        }
        "set_named_variable_value" | "set_named_variable_typed_value" => {
            let id = arg_i32(args, 0);
            let value = arg_f64(args, 1);
            let state = caller.data_mut();
            if let Some(var) = state.named_vars.get((id - 1).max(0) as usize).cloned() {
                state.bank.set_number('L', &var, value);
            }
        }
        "get_aircraft_var_enum" => {
            let var = read_cstring(caller, arg_i32(args, 0));
            let state = caller.data_mut();
            let id = match state.aircraft_vars.iter().position(|known| *known == var) {
                Some(index) => index as i32 + 1,
                None => {
                    state.aircraft_vars.push(var);
                    state.aircraft_vars.len() as i32
                }
            };
            set_result(results, Val::I32(id));
        }
        "get_units_enum" => {
            let unit = read_cstring(caller, arg_i32(args, 0));
            let state = caller.data_mut();
            let id = match state.units.iter().position(|known| *known == unit) {
                Some(index) => index as i32 + 1,
                None => {
                    state.units.push(unit);
                    state.units.len() as i32
                }
            };
            set_result(results, Val::I32(id));
        }
        "aircraft_varget" => {
            let id = arg_i32(args, 0);
            let unit_id = arg_i32(args, 1);
            let index = arg_i32(args, 2);
            let state = caller.data_mut();
            let value = state
                .aircraft_vars
                .get((id - 1).max(0) as usize)
                .cloned()
                .map(|var| {
                    let var = if index > 0 && !var.contains(':') {
                        format!("{var}:{index}")
                    } else {
                        var
                    };
                    let unit = state.units.get((unit_id - 1).max(0) as usize).cloned();
                    state
                        .bank
                        .get('A', &var, unit.as_deref())
                        .map(|value| value.number())
                        .unwrap_or(0.0)
                })
                .unwrap_or(0.0);
            set_result(results, Val::F64(value.to_bits()));
        }
        "execute_calculator_code" => {
            let code = read_cstring(caller, arg_i32(args, 0));
            let result_ptr = arg_i32(args, 1);
            let state = caller.data_mut();
            match calculator(&mut state.bank, &code) {
                Ok(value) => {
                    if result_ptr != 0 {
                        write_bytes(caller, result_ptr, &value.unwrap_or(0.0).to_le_bytes());
                    }
                    set_result(results, Val::I32(1));
                }
                Err(error) => {
                    caller
                        .data_mut()
                        .note(format!("calculator failed: {code}: {error}"));
                    set_result(results, Val::I32(0));
                }
            }
        }
        "trigger_key_event" | "trigger_key_event_EX1" => {
            let id = arg_i32(args, 0);
            let value = arg_i32(args, 1);
            caller
                .data_mut()
                .bank
                .event(&format!("KEY_EVENT_{id}"), value as f64);
            set_result(results, Val::I32(0));
        }
        "register_key_event_handler_EX1" | "unregister_key_event_handler_EX1" => {
            caller
                .data_mut()
                .note(format!("{name} recorded, key handlers not dispatched yet"));
        }
        "fsCommBusRegister" => {
            let bus = read_cstring(caller, arg_i32(args, 0));
            caller.data_mut().commbus.insert(bus, arg_i32(args, 1));
            set_result(results, Val::I32(0));
        }
        "fsCommBusUnregister" => {
            let bus = read_cstring(caller, arg_i32(args, 0));
            caller.data_mut().commbus.remove(&bus);
            set_result(results, Val::I32(0));
        }
        "fsCommBusUnregisterAll" => {
            caller.data_mut().commbus.clear();
            set_result(results, Val::I32(0));
        }
        "fsCommBusCall" => {
            let bus = read_cstring(caller, arg_i32(args, 0));
            let payload = read_bytes(caller, arg_i32(args, 1), arg_i32(args, 2));
            let state = caller.data_mut();
            state.note(format!("commbus call {bus} {} bytes", payload.len()));
            state.commbus_calls.push((bus, payload));
            set_result(results, Val::I32(0));
        }
        name if name.starts_with("SimConnect_") => simconnect(caller, name, args, results),
        name if name.starts_with("nvg") => nanovg(caller, name, args, results),
        name if name.starts_with("fsRender") => {
            let state = caller.data_mut();
            state.note(format!("{name} recorded, fsRender rasterizer not modelled"));
            set_result(results, Val::I32(1));
        }
        name if name.starts_with("__wasm_eac_reserved_import_slot") => {
            set_result(results, Val::I32(0));
        }
        other => {
            caller
                .data_mut()
                .traps
                .push(format!("unimplemented wasm import env.{other}"));
            bail!("unimplemented wasm import env.{other}");
        }
    }
    Ok(())
}

fn simconnect(caller: &mut Caller<'_, HostState>, name: &str, args: &[Val], results: &mut [Val]) {
    match name {
        "SimConnect_Open" => {
            write_bytes(caller, arg_i32(args, 0), &1i64.to_le_bytes());
        }
        "SimConnect_AddToDataDefinition" => {
            let datum = read_cstring(caller, arg_i32(args, 2));
            let unit = read_cstring(caller, arg_i32(args, 3));
            caller
                .data_mut()
                .definitions
                .entry(arg_i32(args, 1))
                .or_default()
                .push(Datum {
                    name: datum,
                    unit,
                    data_type: arg_i32(args, 4),
                });
        }
        "SimConnect_ClearDataDefinition" => {
            caller.data_mut().definitions.remove(&arg_i32(args, 1));
        }
        "SimConnect_RequestDataOnSimObject" | "SimConnect_RequestDataOnSimObjectType" => {
            let request = Request {
                request_id: arg_i32(args, 1),
                define_id: arg_i32(args, 2),
                period: arg_i32(args, 4),
                client_data: false,
            };
            let state = caller.data_mut();
            state
                .requests
                .retain(|known| known.request_id != request.request_id);
            state.requests.push(request);
        }
        "SimConnect_SetDataOnSimObject" => {
            let define_id = arg_i32(args, 1);
            let payload = read_bytes(caller, arg_i32(args, 6), arg_i32(args, 5));
            let state = caller.data_mut();
            let datums = state
                .definitions
                .get(&define_id)
                .cloned()
                .unwrap_or_default();
            let mut offset = 0usize;
            for datum in &datums {
                let (category, var) = split_datum(&datum.name);
                let (value, width) = match datum.data_type {
                    1 => (
                        payload
                            .get(offset..offset + 4)
                            .map(|b| i32::from_le_bytes(b.try_into().unwrap()) as f64)
                            .unwrap_or(0.0),
                        4,
                    ),
                    3 => (
                        payload
                            .get(offset..offset + 4)
                            .map(|b| f32::from_le_bytes(b.try_into().unwrap()) as f64)
                            .unwrap_or(0.0),
                        4,
                    ),
                    2 => (
                        payload
                            .get(offset..offset + 8)
                            .map(|b| i64::from_le_bytes(b.try_into().unwrap()) as f64)
                            .unwrap_or(0.0),
                        8,
                    ),
                    _ => (
                        payload
                            .get(offset..offset + 8)
                            .map(|b| f64::from_le_bytes(b.try_into().unwrap()))
                            .unwrap_or(0.0),
                        8,
                    ),
                };
                state
                    .bank
                    .set(category, &var, Some(&datum.unit), VarValue::Number(value));
                offset += width;
            }
        }
        "SimConnect_MapClientEventToSimEvent" => {
            let event = read_cstring(caller, arg_i32(args, 2));
            caller
                .data_mut()
                .event_names
                .insert(arg_i32(args, 1), event);
        }
        "SimConnect_TransmitClientEvent" | "SimConnect_TransmitClientEvent_EX1" => {
            let event_id = arg_i32(args, 2);
            let value = arg_i32(args, 4);
            let state = caller.data_mut();
            let event = state
                .event_names
                .get(&event_id)
                .cloned()
                .unwrap_or_else(|| format!("CLIENT_EVENT_{event_id}"));
            state.bank.event(&event, value as f64);
        }
        "SimConnect_SubscribeToSystemEvent" => {
            let event = read_cstring(caller, arg_i32(args, 2));
            caller
                .data_mut()
                .system_events
                .push((arg_i32(args, 1), event));
        }
        "SimConnect_UnsubscribeFromSystemEvent" => {
            let event_id = arg_i32(args, 1);
            caller
                .data_mut()
                .system_events
                .retain(|(known, _)| *known != event_id);
        }
        "SimConnect_CallDispatch" => {
            caller.data_mut().dispatch_callback = Some((arg_i32(args, 1), arg_i32(args, 2)));
        }
        "SimConnect_GetNextDispatch" => {
            set_result(results, Val::I32(-1));
            return;
        }
        "SimConnect_MapClientDataNameToID" => {
            let area = read_cstring(caller, arg_i32(args, 1));
            caller
                .data_mut()
                .client_names
                .insert(area, arg_i32(args, 2));
        }
        "SimConnect_CreateClientData" => {
            let size = arg_i32(args, 2).max(0) as usize;
            caller
                .data_mut()
                .client_data
                .insert(arg_i32(args, 1), vec![0u8; size]);
        }
        "SimConnect_AddToClientDataDefinition" => {
            caller
                .data_mut()
                .client_definitions
                .entry(arg_i32(args, 1))
                .or_default()
                .push((arg_i32(args, 2), arg_i32(args, 3)));
        }
        "SimConnect_ClearClientDataDefinition" => {
            caller
                .data_mut()
                .client_definitions
                .remove(&arg_i32(args, 1));
        }
        "SimConnect_RequestClientData" => {
            let request = Request {
                request_id: arg_i32(args, 2),
                define_id: arg_i32(args, 1),
                period: arg_i32(args, 4),
                client_data: true,
            };
            // RequestClientData(handle, clientDataID, requestID,
            // defineID, period, ...): client data is keyed by
            // clientDataID here, matching SetClientData.
            let state = caller.data_mut();
            state
                .requests
                .retain(|known| known.request_id != request.request_id);
            state.requests.push(request);
        }
        "SimConnect_SetClientData" => {
            let payload = read_bytes(caller, arg_i32(args, 6), arg_i32(args, 5));
            caller
                .data_mut()
                .client_data
                .insert(arg_i32(args, 1), payload);
        }
        other => {
            caller
                .data_mut()
                .note(format!("{other} accepted, no-op in wasm host"));
        }
    }
    set_result(results, Val::I32(0));
}

fn nanovg(caller: &mut Caller<'_, HostState>, name: &str, args: &[Val], results: &mut [Val]) {
    match name {
        "nvgCreateInternal" | "nvgCreate" => set_result(results, Val::I32(1)),
        "nvgBeginFrame" => caller.data_mut().canvas.clear([0, 0, 0, 255]),
        "nvgBeginPath" => caller.data_mut().nvg_path.clear(),
        "nvgRect" => caller.data_mut().nvg_path.push((
            arg_f32(args, 1),
            arg_f32(args, 2),
            arg_f32(args, 3),
            arg_f32(args, 4),
        )),
        "nvgCircle" => {
            let radius = arg_f32(args, 3);
            caller.data_mut().nvg_path.push((
                arg_f32(args, 1) - radius,
                arg_f32(args, 2) - radius,
                radius * 2.0,
                radius * 2.0,
            ));
        }
        "nvgFillColor" | "nvgStrokeColor" => {
            let channel = |index: usize| (arg_f32(args, index).clamp(0.0, 1.0) * 255.0) as u8;
            caller.data_mut().nvg_color = [channel(1), channel(2), channel(3), channel(4)];
        }
        "nvgFill" => {
            let state = caller.data_mut();
            let color = state.nvg_color;
            for (x, y, w, h) in std::mem::take(&mut state.nvg_path) {
                state.canvas.fill_rect(x, y, w, h, color);
            }
        }
        "nvgStroke" => {
            let state = caller.data_mut();
            let color = state.nvg_color;
            for (x, y, w, h) in std::mem::take(&mut state.nvg_path) {
                state.canvas.stroke_rect(x, y, w, h, color);
            }
        }
        "nvgText" => {
            let text = read_cstring(caller, arg_i32(args, 3));
            let state = caller.data_mut();
            let color = state.nvg_color;
            state
                .canvas
                .text(arg_f32(args, 1), arg_f32(args, 2), 16.0, color, &text);
            set_result(results, Val::F32((text.len() as f32 * 9.0).to_bits()));
        }
        other => caller
            .data_mut()
            .note(format!("{other} recorded, nanovg subset")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"
(module
  (import "env" "register_named_variable" (func $reg (param i32) (result i32)))
  (import "env" "set_named_variable_value" (func $set (param i32 f64)))
  (import "env" "get_named_variable_value" (func $get (param i32) (result f64)))
  (import "env" "execute_calculator_code" (func $calc (param i32 i32 i32 i32) (result i32)))
  (import "env" "nvgBeginFrame" (func $begin (param i32 f32 f32 f32)))
  (import "env" "nvgFillColor" (func $color (param i32 f32 f32 f32 f32)))
  (import "env" "nvgBeginPath" (func $path (param i32)))
  (import "env" "nvgRect" (func $rect (param i32 f32 f32 f32 f32)))
  (import "env" "nvgFill" (func $fill (param i32)))
  (import "env" "nvgText" (func $text (param i32 f32 f32 i32 i32) (result f32)))
  (memory (export "memory") 1)
  (global $bump (mut i32) (i32.const 4096))
  (func (export "malloc") (param i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get 0)))
    (local.get $ptr))
  (data (i32.const 100) "SYNTH_SPEED\00")
  (data (i32.const 200) "(A:AIRSPEED INDICATED, knots) (>L:FROM_CALC, number)\00")
  (data (i32.const 300) "WASM PFD\00")
  (global $id (mut i32) (i32.const 0))
  (func (export "synth_gauge_callback") (param i64 i32 i32) (result i32)
    (if (i32.eq (local.get 1) (i32.const 2))
      (then (global.set $id (call $reg (i32.const 100)))))
    (if (i32.eq (local.get 1) (i32.const 10))
      (then
        (drop (call $calc (i32.const 200) (i32.const 0) (i32.const 0) (i32.const 0)))
        (call $set (global.get $id)
          (f64.add (call $get (global.get $id)) (f64.const 1)))))
    (if (i32.eq (local.get 1) (i32.const 12))
      (then
        (call $begin (i32.const 1) (f32.const 256) (f32.const 256) (f32.const 1))
        (call $color (i32.const 1) (f32.const 0) (f32.const 0.2) (f32.const 0.6) (f32.const 1))
        (call $path (i32.const 1))
        (call $rect (i32.const 1) (f32.const 0) (f32.const 0) (f32.const 256) (f32.const 256))
        (call $fill (i32.const 1))
        (call $color (i32.const 1) (f32.const 1) (f32.const 1) (f32.const 1) (f32.const 1))
        (drop (call $text (i32.const 1) (f32.const 16) (f32.const 16) (i32.const 300) (i32.const 0)))))
    (i32.const 1))
)
"#;

    #[test]
    fn synthetic_gauge_lifecycle_vars_and_canvas() {
        let dir = tempfile::tempdir().unwrap();
        let (mut module, report) = WasmModule::load(
            FIXTURE.as_bytes(),
            "synth.wasm",
            dir.path(),
            Some("synth"),
            256,
            256,
        )
        .unwrap();
        assert!(
            report
                .gauge_callbacks
                .iter()
                .any(|name| name == "synth_gauge_callback")
        );
        module
            .state()
            .bank
            .set_number('A', "AIRSPEED INDICATED", 250.0);
        module.update(0.016).unwrap();
        module.update(0.016).unwrap();
        assert_eq!(module.state().bank.number('L', "FROM_CALC"), 250.0);
        assert_eq!(module.state().bank.number('L', "SYNTH_SPEED"), 2.0);
        module.draw().unwrap();
        assert!(module.state().canvas.lit_pixels() > 10_000);
        module.mouse(10.0, 10.0, 1).unwrap();
        module.kill().unwrap();
    }

    #[test]
    fn simconnect_dispatch_open_then_large_payload() {
        // Regression: install scratch is 64 bytes, dispatch
        // payload here is 40 + 32*8 = 296 bytes. Reusing the
        // small allocation corrupted the guest heap and trapped
        // call_indirect on a null table element in FBW systems.
        let mut datums = String::new();
        for _ in 0..32 {
            datums.push_str(
                "(drop (call $add (i32.const 1) (i32.const 7) (i32.const 100) (i32.const 200) (i32.const 4) (f64.const 0) (i32.const 0)))\n",
            );
        }
        let wat = format!(
            r#"(module
          (import "env" "register_named_variable" (func $reg (param i32) (result i32)))
          (import "env" "set_named_variable_value" (func $set (param i32 f64)))
          (import "env" "SimConnect_Open" (func $open (param i32 i32 i32 i32 i32 i32) (result i32)))
          (import "env" "SimConnect_AddToDataDefinition" (func $add (param i32 i32 i32 i32 i32 f64 i32) (result i32)))
          (import "env" "SimConnect_RequestDataOnSimObject" (func $req (param i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
          (import "env" "SimConnect_CallDispatch" (func $dispatch (param i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (table (export "__indirect_function_table") 2 funcref)
          (elem (i32.const 1) $callback)
          (global $bump (mut i32) (i32.const 4096))
          (global $id (mut i32) (i32.const 0))
          (global $seen (mut f64) (f64.const 0))
          (func (export "malloc") (param i32) (result i32)
            (local $ptr i32)
            (local.set $ptr (global.get $bump))
            (global.set $bump (i32.add (global.get $bump)
              (i32.and (i32.add (local.get 0) (i32.const 15)) (i32.const -16))))
            (local.get $ptr))
          (data (i32.const 100) "AIRSPEED INDICATED\00")
          (data (i32.const 200) "knots\00")
          (data (i32.const 300) "DISPATCH_SEEN\00")
          (func $callback (param i32 i32 i32)
            (global.set $seen (f64.add (global.get $seen)
              (f64.convert_i32_s (i32.load (i32.add (local.get 0) (i32.const 8))))))
            (call $set (global.get $id) (global.get $seen)))
          (func (export "synth_gauge_callback") (param i64 i32 i32) (result i32)
            (if (i32.eq (local.get 1) (i32.const 2))
              (then
                (global.set $id (call $reg (i32.const 300)))
                (drop (call $open (i32.const 512) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)))
                {datums}
                (drop (call $req (i32.const 1) (i32.const 9) (i32.const 7) (i32.const 0) (i32.const 2) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)))
                (drop (call $dispatch (i32.const 1) (i32.const 1) (i32.const 0)))))
            (i32.const 1)))
        "#
        );
        let dir = tempfile::tempdir().unwrap();
        let (mut module, _) = WasmModule::load(
            wat.as_bytes(),
            "dispatch.wasm",
            dir.path(),
            Some("synth"),
            64,
            64,
        )
        .unwrap();
        module
            .state()
            .bank
            .set_number('A', "AIRSPEED INDICATED", 250.0);
        module.update(0.016).unwrap();
        module.update(0.016).unwrap();
        // RECV_OPEN (2) once, then SIMOBJECT_DATA (8) per update.
        assert_eq!(module.state().bank.number('L', "DISPATCH_SEEN"), 18.0);
    }

    #[test]
    fn unknown_import_traps_by_name() {
        let wat = r#"(module
          (import "env" "fsChartsOpen" (func $open (result i32)))
          (memory (export "memory") 1)
          (func (export "module_init") (drop (call $open))))"#;
        let dir = tempfile::tempdir().unwrap();
        let error = WasmModule::load(wat.as_bytes(), "trap.wasm", dir.path(), None, 64, 64)
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains("fsChartsOpen"), "{error:#}");
    }
}
