//! MSFS instrument programs in the live sim: WASM modules and
//! HTML gauges panel.cfg names, drawing into the panel
//! textures the interior model names. Variable access goes
//! through a bank synced with the simulator registry each
//! update, units kept: A, L, B, H and E variables in, guest
//! writes and key events back out. Client data areas and
//! CommBus messages are shared between modules, as in
//! SimConnect, and large frame steps substep at 30 Hz.

use std::path::{Path, PathBuf};

use esp_assets::{Aircraft, gauge::PanelImage};
use esp_instruments::{
    VarBank, VarValue,
    html::HtmlInstrument,
    wasm::{ClientDataHub, WasmModule},
};
use esp_script::Value;
use esp_sim::variables::Variables;

struct HtmlGauge {
    texture: String,
    instrument: HtmlInstrument,
    uploaded: u64,
}

pub struct Instruments {
    wasm: Vec<WasmModule>,
    html: Vec<HtmlGauge>,
    /// Panel texture key to canvas size, for the upload loop.
    pub textures: Vec<(String, u32, u32)>,
    reported: std::collections::HashSet<String>,
    /// Modules that trapped. Guest state after a trap is not
    /// recoverable, and calling in again only spams the log
    /// with executor panics, so they stay dark and named.
    dead: std::collections::HashSet<String>,
    /// A failure list reached the WASM modules, from the JS
    /// SystemsHost or the host default below.
    failure_sent: bool,
    updated: bool,
}

fn sync_in(bank: &mut VarBank, variables: &Variables, dt: f64) {
    for category in ['A', 'L', 'B', 'H', 'E'] {
        for (name, value, unit) in variables.entries_with_units(category) {
            let value = match value {
                Value::Number(number) => {
                    // E clocks in the registry are end of frame.
                    // The WASM host advances them by dt during
                    // update, so sync the start of frame value
                    // or the guest step doubles.
                    let number = if category == 'E'
                        && (name == "SIMULATION TIME" || name == "ABSOLUTE TIME")
                    {
                        number - dt
                    } else {
                        number
                    };
                    VarValue::Number(number)
                }
                Value::Text(text) => VarValue::Text(text),
            };
            bank.set_clean(category, &name, unit.as_deref(), value);
        }
    }
}

fn sync_out(bank: &mut VarBank, variables: &mut Variables) {
    // Only guest writes go back. Copying the whole bank out
    // overwrote fresh registry values with the stale copies
    // sync_in had just put there, and A var writes from
    // SimConnect_SetDataOnSimObject never reached the sim.
    for category in ['A', 'L', 'B', 'H'] {
        for (name, value, unit) in bank.take_dirty(category) {
            let value = match value {
                VarValue::Number(number) => Value::Number(number),
                VarValue::Text(text) => Value::Text(text),
            };
            variables.set(category, &name, unit.as_deref(), value);
        }
    }
    for (name, value) in std::mem::take(&mut bank.events) {
        let _ = variables.dispatch_event(&name, Value::Number(value));
    }
    bank.logs.clear();
}

struct WasmEntry {
    module: String,
    gauge: String,
    width: u32,
    height: u32,
}

/// WASM gauges panel.cfg names, in panel order. The gauge name
/// is not the file stem: fadec-a32nx.wasm exports
/// Gauge_Fadec_gauge_callback and extra-backend-a32nx.wasm
/// exports Gauge_Extra_Backend_gauge_callback, so loading by
/// stem installed neither and they never updated live, while
/// the probe auto-detected them and ran clean.
fn wasm_entries(panel_cfg: &Path) -> Vec<WasmEntry> {
    let Ok(bytes) = std::fs::read(panel_cfg) else {
        return Vec::new();
    };
    let Ok(config) = esp_formats::cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252) else {
        return Vec::new();
    };
    let mut entries: Vec<WasmEntry> = Vec::new();
    for (section, properties) in config.sections.iter() {
        let Some(section) = section else { continue };
        if !section.to_ascii_lowercase().starts_with("vcockpit") {
            continue;
        }
        for (key, value) in properties.iter() {
            if !key.to_ascii_lowercase().starts_with("htmlgauge") {
                continue;
            }
            let mut parts = value.split(',');
            let Some(gauge_path) = parts.next() else {
                continue;
            };
            let Some(query) = gauge_path.split('?').nth(1) else {
                continue;
            };
            let mut module = None;
            let mut gauge = None;
            for pair in query.split('&') {
                if let Some((name, value)) = pair.split_once('=') {
                    match name {
                        "wasm_module" => module = Some(value.trim().to_string()),
                        "wasm_gauge" => gauge = Some(value.trim().to_string()),
                        _ => {}
                    }
                }
            }
            let (Some(module), Some(gauge)) = (module, gauge) else {
                continue;
            };
            // htmlgauge00 = path,x,y,width,height[,suffix]
            let fields: Vec<&str> = parts.collect();
            let width = fields
                .get(2)
                .and_then(|field| field.trim().parse().ok())
                .unwrap_or(512);
            let height = fields
                .get(3)
                .and_then(|field| field.trim().parse().ok())
                .unwrap_or(512);
            // terronnd is listed for both NDs; one instance
            // feeds both through the shared bank and client
            // data, a second would double-write its L vars.
            if entries
                .iter()
                .any(|entry| entry.module == module && entry.gauge == gauge)
            {
                continue;
            }
            entries.push(WasmEntry {
                module,
                gauge,
                width,
                height,
            });
        }
    }
    entries
}

struct VcEntry {
    texture: String,
    width: u32,
    height: u32,
    gauges: Vec<String>,
}

fn vc_entries(panel_cfg: &Path) -> Vec<VcEntry> {
    let Ok(bytes) = std::fs::read(panel_cfg) else {
        return Vec::new();
    };
    let Ok(config) = esp_formats::cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for (section, properties) in config.sections.iter() {
        let Some(section) = section else { continue };
        if !section.to_ascii_lowercase().starts_with("vcockpit") {
            continue;
        }
        let mut entry = VcEntry {
            texture: String::new(),
            width: 512,
            height: 512,
            gauges: Vec::new(),
        };
        for (key, value) in properties.iter() {
            let lower = key.to_ascii_lowercase();
            if lower == "texture" {
                entry.texture = value.trim().trim_matches('"').to_string();
            } else if lower == "pixel_size" || lower == "size_mm" {
                let parts: Vec<u32> = value
                    .split(',')
                    .filter_map(|part| part.trim().parse().ok())
                    .collect();
                if parts.len() == 2 && parts[0] > 0 && parts[1] > 0 {
                    entry.width = parts[0].min(1024);
                    entry.height = parts[1].min(1024);
                }
            } else if lower.starts_with("htmlgauge")
                && let Some(path) = value.split(',').next()
            {
                entry.gauges.push(path.trim().to_string());
            }
        }
        if !entry.texture.is_empty() && !entry.gauges.is_empty() {
            entries.push(entry);
        }
    }
    entries
}

/// Resolve an htmlgauge path against the package html_ui tree.
/// Entries look like `A32NX/Clock/clock.html` or carry a query
/// string for WASM instruments.
fn html_path(package: &Path, gauge: &str) -> Option<PathBuf> {
    let path = gauge.split('?').next()?.trim();
    for base in [
        package.join("html_ui/Pages/VCockpit/Instruments"),
        package.join("html_ui/Pages"),
        package.join("html_ui"),
        package.to_path_buf(),
    ] {
        if let Ok(found) = esp_assets::resolve_path(&base, path) {
            return Some(found);
        }
    }
    None
}

impl Instruments {
    /// Load every WASM module in the panel folder and every HTML
    /// gauge panel.cfg names. Failures are logged per instrument
    /// and never block the aircraft: a dark display with a named
    /// reason beats no aeroplane.
    pub fn load(aircraft: &mut Aircraft, variables: &Variables) -> Option<Self> {
        let paths = aircraft.paths.clone()?;
        let panel_dir = esp_assets::resolve_path(&paths.base, "panel").ok()?;
        let mut instruments = Instruments {
            wasm: Vec::new(),
            html: Vec::new(),
            textures: Vec::new(),
            reported: std::collections::HashSet::new(),
            dead: std::collections::HashSet::new(),
            failure_sent: false,
            updated: false,
        };
        // One client data hub for the whole aircraft: areas are
        // shared by name between modules, as in SimConnect.
        let client_hub = ClientDataHub::new();
        // Seed each bank before install: guests read start
        // state and ambient inputs while constructing, and a
        // bank synced only on first update gives them zeros
        // (FBW systems divided by zero ambient pressure and
        // trapped on a NaN clamp).
        let mut seed = VarBank::new();
        sync_in(&mut seed, variables, 0.0);
        let panel_cfg_path = esp_assets::resolve_path(&panel_dir, "panel.cfg").ok();
        let named = panel_cfg_path
            .as_deref()
            .map(wasm_entries)
            .unwrap_or_default();
        if named.is_empty() {
            // No panel.cfg WASM entries: load the panel folder
            // and let the host auto-detect gauge callbacks from
            // exports instead of guessing from the file stem.
            if let Ok(entries) = std::fs::read_dir(&panel_dir) {
                let mut modules: Vec<PathBuf> = entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("wasm"))
                    })
                    .collect();
                modules.sort();
                for path in modules {
                    let name = path
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    match std::fs::read(&path)
                        .map_err(anyhow::Error::from)
                        .and_then(|bytes| {
                            WasmModule::load_shared(
                                &bytes,
                                &name,
                                &paths.package,
                                None,
                                512,
                                512,
                                client_hub.clone(),
                                seed.clone(),
                            )
                        }) {
                        Ok((module, report)) => {
                            eprintln!(
                                "instruments: wasm {name} loaded, {} imports, callbacks {:?}",
                                report.imports.len(),
                                report.gauge_callbacks
                            );
                            instruments.wasm.push(module);
                        }
                        Err(error) => {
                            eprintln!("instruments: wasm {name} failed: {error:#}")
                        }
                    }
                }
            }
        } else {
            for entry in named {
                let Ok(module_path) = esp_assets::resolve_path(&panel_dir, &entry.module) else {
                    eprintln!("instruments: wasm {} not found in panel", entry.module);
                    continue;
                };
                let name = entry
                    .module
                    .trim_end_matches(".wasm")
                    .trim_end_matches(".WASM")
                    .to_string();
                match std::fs::read(&module_path)
                    .map_err(anyhow::Error::from)
                    .and_then(|bytes| {
                        WasmModule::load_shared(
                            &bytes,
                            &name,
                            &paths.package,
                            Some(&entry.gauge),
                            entry.width.max(1),
                            entry.height.max(1),
                            client_hub.clone(),
                            seed.clone(),
                        )
                    }) {
                    Ok((module, report)) => {
                        eprintln!(
                            "instruments: wasm {name} loaded, {} imports, callbacks {:?}",
                            report.imports.len(),
                            report.gauge_callbacks
                        );
                        instruments.wasm.push(module);
                    }
                    Err(error) => eprintln!("instruments: wasm {name} failed: {error:#}"),
                }
            }
        }
        // HTML gauges into their VCockpit panel textures.
        let Some(panel_cfg) = panel_cfg_path else {
            return if instruments.wasm.is_empty() {
                None
            } else {
                Some(instruments)
            };
        };
        for entry in vc_entries(&panel_cfg) {
            let key = format!("${}", entry.texture.to_ascii_uppercase());
            for gauge in &entry.gauges {
                if gauge.contains("wasm_module=") {
                    continue;
                }
                let Some(path) = html_path(&paths.package, gauge) else {
                    eprintln!("instruments: html {gauge} not found in package");
                    continue;
                };
                match HtmlInstrument::load(&paths.package, &path, entry.width, entry.height) {
                    Ok(instrument) => {
                        sync_in(&mut instrument.bank.borrow_mut(), variables, 0.0);
                        eprintln!(
                            "instruments: html {gauge} loaded into {} ({}x{})",
                            entry.texture, entry.width, entry.height
                        );
                        instruments.html.push(HtmlGauge {
                            texture: key.clone(),
                            instrument,
                            uploaded: 0,
                        });
                    }
                    Err(error) => {
                        eprintln!("instruments: html {gauge} failed: {error:#}");
                    }
                }
            }
            if instruments.html.iter().any(|gauge| gauge.texture == key) {
                aircraft
                    .panel_images
                    .entry(key.clone())
                    .or_insert_with(|| PanelImage::blank(entry.width, entry.height));
                instruments.textures.push((key, entry.width, entry.height));
            }
        }
        if instruments.wasm.is_empty() && instruments.html.is_empty() {
            None
        } else {
            Some(instruments)
        }
    }

    /// Route CommBus messages to every WASM module except the
    /// sender. FBW_FAILURE_REQUEST gets the host default empty
    /// failure list when the JS SystemsHost has not sent one:
    /// systems and fbw wait on that list, and no failures is
    /// the sane default for a cold start.
    fn route_commbus(&mut self, messages: Vec<(Option<usize>, String, Vec<u8>)>) {
        let mut queue = messages;
        let mut index = 0;
        while index < queue.len() {
            let (source, name, payload) = queue[index].clone();
            index += 1;
            if name == "FBW_FAILURE_UPDATE" {
                self.failure_sent = true;
            }
            if name == "FBW_FAILURE_REQUEST" && !self.failure_sent {
                queue.push((None, "FBW_FAILURE_UPDATE".into(), b"[]".to_vec()));
            }
            for (module_index, module) in self.wasm.iter_mut().enumerate() {
                if source == Some(module_index) || self.dead.contains(&module.name) {
                    continue;
                }
                match module.deliver_commbus(&name, &payload) {
                    Ok(true) => {
                        if self
                            .reported
                            .insert(format!("commbus {} {name}", module.name))
                        {
                            eprintln!(
                                "instruments: commbus {name} delivered to {} ({} bytes)",
                                module.name,
                                payload.len()
                            );
                        }
                    }
                    Ok(false) => {}
                    Err(error) => {
                        eprintln!(
                            "instruments: wasm {} commbus {name}: {error:#}",
                            module.name
                        );
                        self.dead.insert(module.name.clone());
                    }
                }
            }
        }
    }

    /// Run every instrument one step and copy lit canvases into
    /// the panel images. Returns texture keys that changed.
    pub fn update(
        &mut self,
        dt: f64,
        variables: &mut Variables,
        aircraft: &mut Aircraft,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        let dt = if dt.is_finite() && dt > 0.0 {
            dt
        } else {
            0.016
        };
        // Script replay advances a sim second per frame. A
        // systems module integrating electrical and hydraulic
        // state in one 1 s step caps or traps; MSFS calls it
        // per frame, so substep at 30 Hz and sync once.
        let steps = (dt / (1.0 / 30.0)).ceil().clamp(1.0, 60.0) as usize;
        let step = dt / steps as f64;
        let mut messages: Vec<(Option<usize>, String, Vec<u8>)> = Vec::new();
        for (module_index, module) in self.wasm.iter_mut().enumerate() {
            if self.dead.contains(&module.name) {
                continue;
            }
            // Install-time and CommBus writes first, or sync_in
            // would overwrite them with registry defaults.
            sync_out(&mut module.state().bank, variables);
            sync_in(&mut module.state().bank, variables, dt);
            let mut failure = None;
            for _ in 0..steps {
                if let Err(error) = module.update(step) {
                    failure = Some(error);
                    break;
                }
            }
            if failure.is_none()
                && let Err(error) = module.draw()
            {
                failure = Some(error);
            }
            if let Some(error) = failure {
                eprintln!("instruments: wasm {} update: {error:#}", module.name);
                self.dead.insert(module.name.clone());
            }
            sync_out(&mut module.state().bank, variables);
            for (name, payload) in std::mem::take(&mut module.state().commbus_calls) {
                messages.push((Some(module_index), name, payload));
            }
        }
        self.route_commbus(messages);
        for gauge in &mut self.html {
            {
                let mut bank = gauge.instrument.bank.borrow_mut();
                sync_out(&mut bank, variables);
                sync_in(&mut bank, variables, dt);
            }
            if let Err(error) = gauge.instrument.update(dt)
                && self.reported.insert(format!("html {}", gauge.texture))
            {
                eprintln!("instruments: html {} update: {error:#}", gauge.texture);
            }
            {
                let mut bank = gauge.instrument.bank.borrow_mut();
                sync_out(&mut bank, variables);
            }
            // Static displays must not re-upload every frame:
            // nineteen panel textures a frame is real bandwidth
            // and staging memory on software renderers.
            let canvas = &gauge.instrument.canvas;
            let hash = canvas
                .rgba
                .iter()
                .fold(0xcbf29ce484222325u64, |hash, byte| {
                    (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
                });
            if hash != gauge.uploaded
                && let Some(panel) = aircraft.panel_images.get_mut(&gauge.texture)
                && panel.image.width() == canvas.width
                && panel.image.height() == canvas.height
            {
                panel.image.as_mut().copy_from_slice(&canvas.rgba);
                gauge.uploaded = hash;
                changed.push(gauge.texture.clone());
            }
        }
        // HTML CommBus calls (SystemsHost failure list) route
        // to the WASM modules that registered for them.
        let mut messages: Vec<(Option<usize>, String, Vec<u8>)> = Vec::new();
        for gauge in &mut self.html {
            let mut bank = gauge.instrument.bank.borrow_mut();
            for (name, payload) in std::mem::take(&mut bank.commbus) {
                messages.push((None, name, payload));
            }
        }
        self.route_commbus(messages);
        // No failure list from JS on the first frame: feed the
        // empty default so systems does not wait forever.
        if !self.updated {
            self.updated = true;
            if !self.failure_sent
                && self.wasm.iter().any(|module| {
                    module
                        .commbus_names()
                        .iter()
                        .any(|name| name == "FBW_FAILURE_UPDATE")
                })
            {
                self.route_commbus(vec![(None, "FBW_FAILURE_UPDATE".into(), b"[]".to_vec())]);
            }
        }
        changed
    }
}
