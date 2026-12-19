//! Hosts for MSFS instrument programs: WASM gauge and standalone
//! modules, and HTML/CSS/JS glass cockpit instruments. Both run
//! sandboxed against the same variable bank and draw into the same
//! RGBA panel canvas the XML and DLL gauges use.
//!
//! WASM modules get wasmtime with fuel and memory limits, WASI
//! preview1 with a read-only preopened package directory, and no
//! network. MSFS `env` imports are bound to the variable bank,
//! calculator and event queue; anything unimplemented traps by
//! name so the log says exactly which call a module needed.
//!
//! HTML instruments run in QuickJS with a minimal DOM, CSS subset
//! and canvas 2D rasterizer. That covers simple instruments and
//! the SimVar bridge honestly; full Avionics Framework displays
//! need a real web engine and stay dark, reported as such.

pub mod html;
pub mod wasm;

use esp_script::{Error, Host, Reference, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// One simulator variable value shared by every instrument host.
#[derive(Debug, Clone, PartialEq)]
pub enum VarValue {
    Number(f64),
    Text(String),
}

impl VarValue {
    pub fn number(&self) -> f64 {
        match self {
            VarValue::Number(value) => *value,
            VarValue::Text(text) => text.parse().unwrap_or(0.0),
        }
    }
}

/// The variable and event surface instrument programs talk to.
/// Categories follow the calculator dialect: A aircraft, L local,
/// B input event, H html event, K key event, E environment.
pub trait VarStore {
    fn get(&mut self, category: char, name: &str, unit: Option<&str>) -> Option<VarValue>;
    fn set(&mut self, category: char, name: &str, unit: Option<&str>, value: VarValue);
    fn event(&mut self, name: &str, value: f64);
    fn log(&mut self, message: String);
}

/// In-memory store used by probes and tests, and as the bridge
/// buffer the simulator drains into its own variable registry.
/// Values keep the unit they were written in and reads convert
/// to the requested unit: the registry stores indicated altitude
/// in metres and N1 in percent, while a guest data definition
/// asking for feet or percent over 100 must not get the raw
/// stored number. Writes through `set` are marked dirty so the
/// app syncs only guest writes back out; `set_clean` is the
/// registry-to-bank direction and never echoes back.
#[derive(Clone, Debug, Default)]
pub struct VarBank {
    values: HashMap<(char, String), (VarValue, Option<String>)>,
    dirty: std::collections::HashSet<(char, String)>,
    pub events: Vec<(String, f64)>,
    pub logs: Vec<String>,
    /// CommBus messages from HTML instruments, for the app to
    /// route to WASM modules registered on the same name.
    pub commbus: Vec<(String, Vec<u8>)>,
}

impl VarBank {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_number(&mut self, category: char, name: &str, value: f64) {
        self.set(category, name, None, VarValue::Number(value));
    }

    pub fn set_clean(&mut self, category: char, name: &str, unit: Option<&str>, value: VarValue) {
        let key = key(category, name);
        self.values
            .insert(key.clone(), (value, unit.map(str::to_owned)));
        self.dirty.remove(&key);
    }

    pub fn entries(&self, category: char) -> Vec<(String, VarValue)> {
        let mut entries: Vec<_> = self
            .values
            .iter()
            .filter(|((known, _), _)| *known == category.to_ascii_uppercase())
            .map(|((_, name), (value, _))| (name.clone(), value.clone()))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    /// Guest writes since the last drain, with their units.
    pub fn take_dirty(&mut self, category: char) -> Vec<(String, VarValue, Option<String>)> {
        let category = category.to_ascii_uppercase();
        let mut entries: Vec<_> = self
            .dirty
            .iter()
            .filter(|(known, _)| *known == category)
            .filter_map(|key| {
                self.values
                    .get(key)
                    .map(|(value, unit)| (key.1.clone(), value.clone(), unit.clone()))
            })
            .collect();
        self.dirty.retain(|(known, _)| *known != category);
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    pub fn number(&mut self, category: char, name: &str) -> f64 {
        self.get(category, name, None)
            .map(|value| value.number())
            .unwrap_or(0.0)
    }
}

fn key(category: char, name: &str) -> (char, String) {
    (
        category.to_ascii_uppercase(),
        name.trim().to_ascii_uppercase(),
    )
}

/// (dimension, factor to the dimension base, offset to base).
fn unit_scale(unit: &str) -> Option<(&'static str, f64, f64)> {
    let unit = unit.trim().to_ascii_lowercase();
    let scale = match unit.as_str() {
        "meters" | "meter" | "metres" | "metre" => ("length", 1.0, 0.0),
        "feet" | "foot" | "ft" => ("length", 0.3048, 0.0),
        "inches" | "inch" => ("length", 0.0254, 0.0),
        "centimeters" | "centimeter" | "cm" => ("length", 0.01, 0.0),
        "millimeters" | "millimeter" | "mm" => ("length", 0.001, 0.0),
        "kilometers" | "kilometer" | "km" => ("length", 1000.0, 0.0),
        "nautical miles" | "nautical mile" | "nm" => ("length", 1852.0, 0.0),
        "miles" | "mile" => ("length", 1609.344, 0.0),
        "meter per second" | "meters per second" | "m/s" => ("speed", 1.0, 0.0),
        "knots" | "knot" | "kt" => ("speed", 0.514444, 0.0),
        "feet per second" => ("speed", 0.3048, 0.0),
        "feet per minute" | "fpm" => ("speed", 0.00508, 0.0),
        "kilometers per hour" | "km/h" => ("speed", 1.0 / 3.6, 0.0),
        "miles per hour" | "mph" => ("speed", 0.44704, 0.0),
        "percent" => ("percent", 1.0, 0.0),
        "percent over 100" => ("percent", 100.0, 0.0),
        "degrees" | "degree" | "degree latitude" | "degree longitude" => ("angle", 1.0, 0.0),
        "radians" | "radian" => ("angle", 57.29577951308232, 0.0),
        "millibars" | "millibar" | "hectopascals" | "hectopascal" | "mb" | "hpa" => {
            ("pressure", 1.0, 0.0)
        }
        "inches of mercury" | "inhg" => ("pressure", 33.8638866667, 0.0),
        "pascals" | "pascal" | "pa" => ("pressure", 0.01, 0.0),
        "psi" | "pounds per square inch" => ("pressure", 68.9475729, 0.0),
        "celsius" => ("temperature", 1.0, 0.0),
        "fahrenheit" => ("temperature", 5.0 / 9.0, -32.0 * 5.0 / 9.0),
        "kelvin" => ("temperature", 1.0, -273.15),
        "gallons" | "gallon" => ("volume", 1.0, 0.0),
        "liters" | "liter" | "litres" | "litre" => ("volume", 0.264172052, 0.0),
        "pounds" | "pound" | "lbs" => ("mass", 1.0, 0.0),
        "kilograms" | "kilogram" | "kg" => ("mass", 2.20462262, 0.0),
        "slugs" | "slug" => ("mass", 32.1740486, 0.0),
        "hertz" | "hz" => ("frequency", 1.0, 0.0),
        "kilohertz" | "khz" => ("frequency", 1000.0, 0.0),
        "megahertz" | "mhz" => ("frequency", 1_000_000.0, 0.0),
        "seconds" | "second" => ("time", 1.0, 0.0),
        "minutes" | "minute" => ("time", 60.0, 0.0),
        "hours" | "hour" => ("time", 3600.0, 0.0),
        "milliseconds" | "millisecond" => ("time", 0.001, 0.0),
        "degree per second" | "degrees per second" => ("angular speed", 1.0, 0.0),
        "radian per second" | "radians per second" => ("angular speed", 57.29577951308232, 0.0),
        "rpm" => ("angular speed", 6.0, 0.0),
        "meter per second squared" | "meters per second squared" => ("acceleration", 1.0, 0.0),
        "feet per second squared" => ("acceleration", 0.3048, 0.0),
        "g force" => ("acceleration", 9.80665, 0.0),
        "gallons per hour" => ("fuel flow", 1.0, 0.0),
        "pounds per hour" => ("fuel flow mass", 1.0, 0.0),
        "kilograms per hour" => ("fuel flow mass", 2.20462262, 0.0),
        "slugs feet squared" => ("inertia", 1.0, 0.0),
        "bool" | "boolean" | "enum" | "number" | "position" | "mask" | "flags" => {
            ("unitless", 1.0, 0.0)
        }
        _ => return None,
    };
    Some(scale)
}

pub fn convert_unit(value: f64, from: Option<&str>, to: Option<&str>) -> f64 {
    let (Some(from), Some(to)) = (from, to) else {
        return value;
    };
    if from.eq_ignore_ascii_case(to) {
        return value;
    }
    match (unit_scale(from), unit_scale(to)) {
        (Some((dimension, factor, offset)), Some((target, target_factor, target_offset)))
            if dimension == target =>
        {
            (value * factor + offset - target_offset) / target_factor
        }
        _ => value,
    }
}

impl VarStore for VarBank {
    fn get(&mut self, category: char, name: &str, unit: Option<&str>) -> Option<VarValue> {
        let (value, stored_unit) = self.values.get(&key(category, name))?;
        Some(match value {
            VarValue::Number(number) => {
                VarValue::Number(convert_unit(*number, stored_unit.as_deref(), unit))
            }
            VarValue::Text(text) => VarValue::Text(text.clone()),
        })
    }

    fn set(&mut self, category: char, name: &str, unit: Option<&str>, value: VarValue) {
        let key = key(category, name);
        let entry = (value, unit.map(str::to_owned));
        if self.values.get(&key) != Some(&entry) {
            self.values.insert(key.clone(), entry);
            self.dirty.insert(key);
        }
    }

    fn event(&mut self, name: &str, value: f64) {
        self.events.push((name.to_owned(), value));
    }

    fn log(&mut self, message: String) {
        self.logs.push(message);
    }
}

/// Calculator host adapter so WASM `execute_calculator_code` and
/// JS calculator strings run the same RPN dialect as XML gauges.
pub struct CalculatorHost<'a>(pub &'a mut dyn VarStore);

impl Host for CalculatorHost<'_> {
    fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
        match self.0.get(
            reference.category,
            &reference.name,
            reference.unit.as_deref(),
        ) {
            Some(VarValue::Number(value)) => Ok(Value::Number(value)),
            Some(VarValue::Text(text)) => Ok(Value::Text(text)),
            None => Ok(Value::Number(0.0)),
        }
    }

    fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
        let value = match value {
            Value::Number(number) => VarValue::Number(number),
            Value::Text(text) => VarValue::Text(text),
        };
        self.0.set(
            reference.category,
            &reference.name,
            reference.unit.as_deref(),
            value,
        );
        Ok(())
    }
}

/// Run one calculator expression against the store. Returns the
/// numeric result when the expression leaves one.
pub fn calculator(store: &mut dyn VarStore, code: &str) -> anyhow::Result<Option<f64>> {
    let program = esp_script::Program::compile(code)
        .map_err(|error| anyhow::anyhow!("calculator compile: {error:?}"))?;
    let result = match program.evaluate(&mut CalculatorHost(store)) {
        Ok(result) => result,
        Err(_) => {
            // Event-only writes like (>H:FCU_HDG_PULL) leave no
            // value; record them as events instead of failing.
            let trimmed = code.trim();
            if let Some(inner) = trimmed
                .strip_prefix("(>")
                .and_then(|rest| rest.strip_suffix(')'))
                && let Some((category, name)) = inner.split_once(':')
                && category.len() == 1
            {
                store.event(name, 0.0);
                return Ok(None);
            }
            anyhow::bail!("calculator run failed: {code}");
        }
    };
    Ok(result.and_then(|value| value.number().ok()))
}

/// RGBA panel texture an instrument draws into.
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            rgba: vec![0; (width * height * 4) as usize],
        }
    }

    pub fn clear(&mut self, color: [u8; 4]) {
        for pixel in self.rgba.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&color);
        }
    }

    fn blend(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let index = ((y as u32 * self.width + x as u32) * 4) as usize;
        let alpha = color[3] as f32 / 255.0;
        for channel in 0..3 {
            let dst = self.rgba[index + channel] as f32;
            self.rgba[index + channel] =
                (color[channel] as f32 * alpha + dst * (1.0 - alpha)) as u8;
        }
        self.rgba[index + 3] = 255;
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
        let x0 = x.floor() as i32;
        let y0 = y.floor() as i32;
        let x1 = (x + w).ceil() as i32;
        let y1 = (y + h).ceil() as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend(px, py, color);
            }
        }
    }

    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
        self.fill_rect(x, y, w, 1.0, color);
        self.fill_rect(x, y + h - 1.0, w, 1.0, color);
        self.fill_rect(x, y, 1.0, h, color);
        self.fill_rect(x + w - 1.0, y, 1.0, h, color);
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: [u8; 4]) {
        let r = radius.ceil() as i32;
        for py in (cy as i32 - r)..=(cy as i32 + r) {
            for px in (cx as i32 - r)..=(cx as i32 + r) {
                let dx = px as f32 + 0.5 - cx;
                let dy = py as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= radius * radius {
                    self.blend(px, py, color);
                }
            }
        }
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: [u8; 4]) {
        let steps = ((x1 - x0).abs().max((y1 - y0).abs()) * 2.0).ceil().max(1.0) as i32;
        for step in 0..=steps {
            let t = step as f32 / steps as f32;
            self.fill_circle(
                x0 + (x1 - x0) * t,
                y0 + (y1 - y0) * t,
                (width / 2.0).max(0.5),
                color,
            );
        }
    }

    /// Draw text with a system font when one is available; falls
    /// back to block glyphs so a display is never silently blank.
    pub fn text(&mut self, x: f32, y: f32, size: f32, color: [u8; 4], text: &str) -> f32 {
        match font() {
            Some(font) => self.text_font(font, x, y, size, color, text),
            None => {
                let mut cursor = x;
                for ch in text.chars() {
                    if !ch.is_whitespace() {
                        self.fill_rect(cursor, y, size * 0.5, size * 0.7, color);
                    }
                    cursor += size * 0.6;
                }
                cursor - x
            }
        }
    }

    fn text_font(
        &mut self,
        font: &ab_glyph::FontArc,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 4],
        text: &str,
    ) -> f32 {
        use ab_glyph::{Font, PxScale, ScaleFont};
        let scaled = font.as_scaled(PxScale::from(size));
        let mut cursor = x;
        let mut previous = None;
        for ch in text.chars() {
            let glyph_id = scaled.glyph_id(ch);
            if let Some(prev) = previous {
                cursor += scaled.kern(prev, glyph_id);
            }
            let glyph = glyph_id.with_scale_and_position(
                PxScale::from(size),
                ab_glyph::point(cursor, y + scaled.ascent()),
            );
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                outlined.draw(|gx, gy, coverage| {
                    let mut shaded = color;
                    shaded[3] = (color[3] as f32 * coverage) as u8;
                    self.blend(
                        bounds.min.x as i32 + gx as i32,
                        bounds.min.y as i32 + gy as i32,
                        shaded,
                    );
                });
            }
            cursor += scaled.h_advance(glyph_id);
            previous = Some(glyph_id);
        }
        cursor - x
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let index = ((y * self.width + x) * 4) as usize;
        self.rgba[index..index + 4].try_into().unwrap()
    }

    pub fn lit_pixels(&self) -> usize {
        self.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] > 24 || pixel[1] > 24 || pixel[2] > 24)
            .count()
    }
}

fn font() -> Option<&'static ab_glyph::FontArc> {
    static FONT: OnceLock<Option<ab_glyph::FontArc>> = OnceLock::new();
    FONT.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let id = ["DejaVu Sans", "Liberation Sans", "Noto Sans", "Arial"]
            .iter()
            .find_map(|name| {
                db.faces()
                    .find(|face| face.families.iter().any(|(family, _)| family == name))
                    .map(|face| face.id)
            })
            .or_else(|| {
                db.query(&fontdb::Query {
                    families: &[fontdb::Family::SansSerif],
                    ..Default::default()
                })
            })?;
        db.with_face_data(id, |data, _| {
            ab_glyph::FontArc::try_from_vec(data.to_vec()).ok()
        })?
    })
    .as_ref()
}

/// Wwise placeholder: banks are proprietary and unreadable here,
/// so sound events map by name to loose wav files in the package
/// when the author shipped them, and report silence otherwise.
pub struct SoundMap {
    pub events: HashMap<String, PathBuf>,
    pub bank_files: Vec<PathBuf>,
}

impl SoundMap {
    pub fn scan(package: &Path) -> Self {
        let mut events = HashMap::new();
        let mut bank_files = Vec::new();
        let mut stack = vec![package.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "bnk") {
                    bank_files.push(path);
                } else if path.extension().is_some_and(|ext| ext == "wav")
                    && let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
                {
                    events.insert(stem.to_ascii_lowercase(), path);
                }
            }
        }
        Self { events, bank_files }
    }

    /// Resolve one Wwise event name to a playable file, if any.
    pub fn resolve(&self, event: &str) -> Option<&Path> {
        self.events
            .get(&event.trim().to_ascii_lowercase())
            .map(PathBuf::as_path)
    }

    pub fn summary(&self) -> String {
        format!(
            "{} wwise banks (unreadable, placeholder), {} loose wav events mapped",
            self.bank_files.len(),
            self.events.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_writes_local_vars() {
        let mut bank = VarBank::new();
        bank.set_number('A', "AIRSPEED INDICATED", 250.0);
        let result = calculator(
            &mut bank,
            "(A:AIRSPEED INDICATED, knots) 2 * (>L:DOUBLE_SPEED, number)",
        )
        .unwrap();
        assert_eq!(bank.number('L', "DOUBLE_SPEED"), 500.0);
        let _ = result;
    }

    #[test]
    fn bank_converts_units_and_tracks_guest_writes() {
        let mut bank = VarBank::new();
        bank.set_clean(
            'A',
            "INDICATED ALTITUDE",
            Some("meters"),
            VarValue::Number(304.8),
        );
        bank.set_clean(
            'A',
            "TURB ENG N1:1",
            Some("percent"),
            VarValue::Number(85.0),
        );
        let altitude = bank
            .get('A', "INDICATED ALTITUDE", Some("Feet"))
            .unwrap()
            .number();
        assert!((altitude - 1000.0).abs() < 1e-6, "{altitude}");
        let n1 = bank
            .get('A', "TURB ENG N1:1", Some("percent over 100"))
            .unwrap()
            .number();
        assert!((n1 - 0.85).abs() < 1e-9, "{n1}");
        // Registry sync in is not a guest write and must not echo.
        assert!(bank.take_dirty('A').is_empty());
        bank.set(
            'L',
            "A32NX_ELEC_DC_ESS_BUS_IS_POWERED",
            Some("bool"),
            VarValue::Number(1.0),
        );
        let dirty = bank.take_dirty('L');
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0].0, "A32NX_ELEC_DC_ESS_BUS_IS_POWERED");
        assert!(bank.take_dirty('L').is_empty());
    }

    #[test]
    fn canvas_draws_lit_pixels() {
        let mut canvas = Canvas::new(64, 32);
        canvas.clear([0, 0, 0, 255]);
        canvas.fill_rect(4.0, 4.0, 20.0, 10.0, [0, 255, 0, 255]);
        canvas.text(4.0, 16.0, 12.0, [255, 255, 255, 255], "PFD 250");
        assert!(canvas.lit_pixels() > 200);
    }

    #[test]
    fn sound_map_resolves_loose_wav() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("click.wav"), b"RIFF").unwrap();
        std::fs::write(dir.path().join("sounds.bnk"), b"BKHD").unwrap();
        let map = SoundMap::scan(dir.path());
        assert!(map.resolve("Click").is_some());
        assert!(map.resolve("missing").is_none());
        assert_eq!(map.bank_files.len(), 1);
    }
}
