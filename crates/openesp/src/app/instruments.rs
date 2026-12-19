//! MSFS instrument programs in the live sim: WASM modules from
//! the panel folder and HTML gauges from panel.cfg VCockpit
//! entries, drawing into the panel textures the interior model
//! names. Variable access goes through a bank synced with the
//! simulator registry each update: A, L, B and H variables in,
//! L, B and H writes and key events back out.

use std::path::{Path, PathBuf};

use esp_assets::{Aircraft, gauge::PanelImage};
use esp_instruments::{VarBank, VarStore, VarValue, html::HtmlInstrument, wasm::WasmModule};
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
}

fn sync_in(bank: &mut VarBank, variables: &Variables) {
    for category in ['A', 'L', 'B', 'H', 'E'] {
        for (name, value) in variables.entries(category) {
            let value = match value {
                Value::Number(number) => VarValue::Number(number),
                Value::Text(text) => VarValue::Text(text),
            };
            bank.set(category, &name, None, value);
        }
    }
}

fn sync_out(bank: &mut VarBank, variables: &mut Variables) {
    for category in ['L', 'B', 'H'] {
        for (name, value) in bank.entries(category) {
            let value = match value {
                VarValue::Number(number) => Value::Number(number),
                VarValue::Text(text) => Value::Text(text),
            };
            variables.set(category, &name, None, value);
        }
    }
    for (name, value) in std::mem::take(&mut bank.events) {
        let _ = variables.dispatch_event(&name, Value::Number(value));
    }
    bank.logs.clear();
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
    pub fn load(aircraft: &mut Aircraft) -> Option<Self> {
        let paths = aircraft.paths.clone()?;
        let panel_dir = esp_assets::resolve_path(&paths.base, "panel").ok()?;
        let mut instruments = Instruments {
            wasm: Vec::new(),
            html: Vec::new(),
            textures: Vec::new(),
            reported: std::collections::HashSet::new(),
        };
        // Standalone and gauge WASM modules beside panel.cfg.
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
                        WasmModule::load(&bytes, &name, &paths.package, Some(&name), 512, 512)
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
        let panel_cfg = esp_assets::resolve_path(&panel_dir, "panel.cfg").ok()?;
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

    /// Run every instrument one step and copy lit canvases into
    /// the panel images. Returns texture keys that changed.
    pub fn update(
        &mut self,
        dt: f64,
        variables: &mut Variables,
        aircraft: &mut Aircraft,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        for module in &mut self.wasm {
            sync_in(&mut module.state().bank, variables);
            if let Err(error) = module.update(dt)
                && self.reported.insert(format!("wasm {}", module.name))
            {
                eprintln!("instruments: wasm {} update: {error:#}", module.name);
            }
            let _ = module.draw();
            sync_out(&mut module.state().bank, variables);
        }
        for gauge in &mut self.html {
            {
                let mut bank = gauge.instrument.bank.borrow_mut();
                sync_in(&mut bank, variables);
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
        changed
    }
}
