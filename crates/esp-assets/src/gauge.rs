use anyhow::{Context, Result};
use esp_formats::{
    cfg::panel::{Gauge as PanelGauge, WindowKind},
    gauge::Gauge,
};
use esp_script::{Host, Macros, Program};
use glam::{DAffine2, DVec2};
use image::{
    Rgba, RgbaImage,
    imageops::{FilterType, overlay, resize},
};
use rayon::prelude::*;
use std::sync::Arc;

use crate::{panel::Panel, texture::gauge_bitmap};

#[cfg(test)]
mod default_case;
mod fallback;
mod mask;
#[cfg(test)]
mod mouse_area_test;
mod rotation;
mod text;
use mask::Mask;
use rotation::Motion;

/// Gauge load errors repeat for every panel texture and aircraft variant
/// that shares a gauge; report each distinct message once per process.
pub(super) fn report_once(message: String) {
    static REPORTED: std::sync::Mutex<Option<std::collections::HashSet<String>>> =
        std::sync::Mutex::new(None);
    let mut reported = REPORTED.lock().unwrap_or_else(|error| error.into_inner());
    let reported = reported.get_or_insert_with(Default::default);
    if reported.len() < 512 && reported.insert(message.clone()) {
        eprintln!("{message}");
    }
}

fn gauge_macros(document: &Gauge<'_>) -> Macros {
    let mut macros = Macros::default();
    for node in document.macros() {
        let Some(name) = node.attribute("Name") else {
            continue;
        };
        let value = node
            .children()
            .find(|child| child.has_tag_name("MacroValue"))
            .map(esp_formats::gauge::text_content)
            .unwrap_or_else(|| esp_formats::gauge::text_content(node));
        macros.insert(name, &value);
    }
    macros
}

pub struct PanelImage {
    pub image: RgbaImage,
    pub omitted_gauges: usize,
    pub omitted_elements: usize,
    /// DLL gauges that were found but not executed, named gauges missing
    /// from a found DLL, and DLL files that could not be inspected. These
    /// are also counted in omitted_gauges; the list says which and why.
    pub dll_gauges: Vec<DllGaugeReport>,
    /// Distinct gauge references that resolved to nothing: no XML
    /// gauge, no DLL gauge and no built-in fallback. Stock gauges
    /// such as SimIcons1024, n_number_plaque and fs9gps land here
    /// when no FSX root supplies them. Each still gets a placeholder
    /// slot and one counted log line; the panel loads without them.
    pub missing_gauges: Vec<String>,
    pub mouse_areas: Vec<PanelMouseArea>,
    dll_modules: Vec<crate::dll_gauge::LoadedModule>,
    dll_slots: Vec<DllSlot>,
    dll_key_events: Vec<(u32, u32)>,
    dll_update_elapsed: f64,
    gauges: Vec<Canvas>,
    conditions: Vec<Condition>,
    updates: Vec<Update>,
    motion_elapsed: f64,
    background: Rgba<u8>,
    /// 2D panel window background bitmap, sized to the window.
    background_image: Option<RgbaImage>,
}

struct DllSlot {
    module: usize,
    gauge: String,
    canvas: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DllGaugeReport {
    pub reference: String,
    pub module_file: String,
    pub architecture: Option<esp_formats::pe::Architecture>,
    /// DLLs and functions the module imports: the host surface that
    /// executing it would need. Empty when the module was unreadable.
    pub imports: Vec<esp_formats::pe::Import>,
    /// Loader groundwork from the module inspection: base
    /// relocations to apply, TLS callbacks to call, and why either
    /// failed to parse. None counts mean the directory is absent.
    pub relocation_count: Option<usize>,
    pub tls_callback_count: Option<usize>,
    pub loader_error: Option<String>,
    /// Whether this module can execute here and which imports
    /// would trap, from static analysis. Nothing runs to fill it.
    pub loadability: Option<crate::dll_gauge::Loadability>,
    pub outcome: DllGaugeOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticBackground {
    pub resource_id: Option<u32>,
    pub resource_name: Option<String>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DllGaugeOutcome {
    /// The gauge exists in the DLL. It is known, not run: no DLL code is
    /// executed. `background` is set only when the module's sole bitmap
    /// was drawn as static art; the gauge still counts as omitted.
    PresentNotExecuted {
        header: esp_formats::gau::GaugeHeader,
        bitmap_count: Option<usize>,
        background: Option<StaticBackground>,
    },
    /// The gauge module was loaded and executes on update. Only
    /// with the explicit --dll-gauges opt-in.
    Executing {
        header: esp_formats::gau::GaugeHeader,
        missing_imports: Vec<String>,
    },
    GaugeMissing {
        available: Vec<String>,
    },
    Unreadable {
        error: String,
    },
}

type DllGaugeLoad = (
    Option<Canvas>,
    Option<DllGaugeReport>,
    Option<(crate::dll_gauge::LoadedModule, String)>,
);

fn dll_gauge(
    panel: &Panel,
    gauge: &PanelGauge<'_>,
    width: u32,
    height: u32,
    layout_width: f64,
    layout_height: f64,
    execute: bool,
) -> Result<DllGaugeLoad> {
    let reference = gauge.reference;
    match panel.inspect_dll_gauge(reference) {
        Ok(None) => Ok((None, None, None)),
        Ok(Some(dll)) => {
            let module_file = dll
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let loadability = std::fs::read(&dll.path)
                .ok()
                .and_then(|bytes| crate::dll_gauge::analyze(&bytes).ok());
            let mut canvas = None;
            let mut executing = None;
            let outcome = match dll.gauge {
                Some(header) => {
                    let background = dll.background.as_ref().map(|background| StaticBackground {
                        resource_id: background.resource_id,
                        resource_name: background.resource_name.clone(),
                        width: background.image.width(),
                        height: background.image.height(),
                    });
                    if execute && loadability.as_ref().is_some_and(|report| report.executable) {
                        match crate::dll_gauge::LoadedModule::load(&dll.path) {
                            Ok(mut module) => {
                                let native = dll
                                    .background
                                    .as_ref()
                                    .map_or((256, 256), |bg| (bg.image.width(), bg.image.height()));
                                module.set_canvas_size(&header.name, native.0, native.1);
                                let aspect = f64::from(native.1) / f64::from(native.0);
                                let width_mm = gauge
                                    .width
                                    .or_else(|| {
                                        (header.size_x_mm > 0).then(|| f64::from(header.size_x_mm))
                                    })
                                    .unwrap_or_else(|| {
                                        gauge.height.map_or(f64::from(native.0), |h| h / aspect)
                                    });
                                let height_mm = gauge.height.unwrap_or(width_mm * aspect);
                                canvas = Some(Canvas {
                                    size: native,
                                    target: (
                                        dimension(width_mm * f64::from(width) / layout_width)?,
                                        dimension(height_mm * f64::from(height) / layout_height)?,
                                    ),
                                    position: (
                                        (gauge.x * f64::from(width) / layout_width).round() as i64,
                                        (gauge.y * f64::from(height) / layout_height).round()
                                            as i64,
                                    ),
                                    layers: vec![Layer {
                                        image: RgbaImage::new(native.0, native.1),
                                        text: None,
                                        masks: Vec::new(),
                                        motion: Vec::new(),
                                        transform: DAffine2::IDENTITY,
                                        visible: true,
                                        conditions: Vec::new(),
                                    }],
                                    cached: None,
                                    fallback: None,
                                });
                                eprintln!(
                                    "dll gauge {reference}: executing from {module_file} ({} imports trap if called)",
                                    module.missing_imports.len()
                                );
                                executing = Some((module, header.name.clone()));
                            }
                            Err(error) => {
                                eprintln!("dll gauge {reference}: load failed: {error:#}");
                            }
                        }
                    }
                    if executing.is_some() {
                        DllGaugeOutcome::Executing {
                            header,
                            missing_imports: executing
                                .as_ref()
                                .map(|(module, _)| module.missing_imports.clone())
                                .unwrap_or_default(),
                        }
                    } else {
                        eprintln!(
                            "dll gauge {reference}: present in {module_file} ({:?}), not executed{}",
                            dll.module.architecture,
                            if background.is_some() {
                                ", static bitmap background drawn"
                            } else {
                                ""
                            }
                        );
                        if let Some(background) = &dll.background {
                            let image = &background.image;
                            let aspect = f64::from(image.height()) / f64::from(image.width());
                            let width_mm = gauge
                                .width
                                .or_else(|| {
                                    (header.size_x_mm > 0).then(|| f64::from(header.size_x_mm))
                                })
                                .unwrap_or_else(|| {
                                    gauge
                                        .height
                                        .map_or(f64::from(image.width()), |height| height / aspect)
                                });
                            let height_mm = gauge.height.unwrap_or(width_mm * aspect);
                            canvas = Some(Canvas {
                                size: (image.width(), image.height()),
                                target: (
                                    dimension(width_mm * f64::from(width) / layout_width)?,
                                    dimension(height_mm * f64::from(height) / layout_height)?,
                                ),
                                position: (
                                    (gauge.x * f64::from(width) / layout_width).round() as i64,
                                    (gauge.y * f64::from(height) / layout_height).round() as i64,
                                ),
                                layers: vec![Layer {
                                    image: (**image).clone(),
                                    text: None,
                                    masks: Vec::new(),
                                    motion: Vec::new(),
                                    transform: DAffine2::IDENTITY,
                                    visible: true,
                                    conditions: Vec::new(),
                                }],
                                cached: None,
                                fallback: None,
                            });
                        }
                        DllGaugeOutcome::PresentNotExecuted {
                            header,
                            bitmap_count: dll.bitmap_count,
                            background,
                        }
                    }
                }
                None => {
                    eprintln!(
                        "dll gauge {reference}: not in {module_file} ({} gauges)",
                        dll.module.gauges.len()
                    );
                    DllGaugeOutcome::GaugeMissing {
                        available: dll
                            .module
                            .gauges
                            .iter()
                            .map(|gauge| gauge.name.clone())
                            .collect(),
                    }
                }
            };
            Ok((
                canvas,
                Some(DllGaugeReport {
                    reference: reference.to_owned(),
                    module_file,
                    architecture: Some(dll.module.architecture),
                    imports: dll.module.imports.clone(),
                    relocation_count: dll.module.relocation_count,
                    tls_callback_count: dll.module.tls_callback_count,
                    loader_error: dll.module.loader_error.clone(),
                    loadability,
                    outcome,
                }),
                executing,
            ))
        }
        Err(error) => {
            eprintln!("dll gauge {reference}: {error:#}");
            Ok((
                None,
                Some(DllGaugeReport {
                    reference: reference.to_owned(),
                    module_file: String::new(),
                    architecture: None,
                    imports: Vec::new(),
                    relocation_count: None,
                    tls_callback_count: None,
                    loader_error: None,
                    loadability: None,
                    outcome: DllGaugeOutcome::Unreadable {
                        error: format!("{error:#}"),
                    },
                }),
                None,
            ))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEvent {
    LeftSingle,
    LeftRelease,
    LeftDrag,
    RightSingle,
    RightRelease,
    RightDrag,
    DownRepeat,
    WheelUp,
    WheelDown,
}

impl MouseEvent {
    /// MOUSE_* flag bits passed to DLL gauge mouse callbacks.
    pub fn dll_flags(self) -> u32 {
        match self {
            Self::LeftSingle => 0x2000_0000,
            Self::LeftRelease => 0x0002_0000,
            Self::LeftDrag => 0x0080_0000,
            Self::RightSingle => 0x8000_0000,
            Self::RightRelease => 0x0008_0000,
            Self::RightDrag => 0x0200_0000,
            Self::DownRepeat => 0x0020_0000,
            Self::WheelUp => 0x0000_4000,
            Self::WheelDown => 0x0000_2000,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::LeftSingle => "LeftSingle",
            Self::LeftRelease => "LeftRelease",
            Self::LeftDrag => "LeftDrag",
            Self::RightSingle => "RightSingle",
            Self::RightRelease => "RightRelease",
            Self::RightDrag => "RightDrag",
            Self::DownRepeat => "DownRepeat",
            Self::WheelUp => "WheelUp",
            Self::WheelDown => "WheelDown",
        }
    }
}

pub struct PanelMouseArea {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub script: Program,
    pub events: Vec<MouseEvent>,
    pub repeat: bool,
    gauge_origin: (f64, f64),
    gauge_scale: (f64, f64),
    visibility: Vec<Arc<Program>>,
}

impl PanelMouseArea {
    fn visible(&self, host: &mut impl Host) -> std::result::Result<bool, esp_script::Error> {
        for program in &self.visibility {
            let value = program
                .evaluate(host)?
                .ok_or(esp_script::Error::Stack)?
                .number()?;
            if value == 0.0 {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
struct MouseAreaSource {
    bounds: (f64, f64, f64, f64),
    source: String,
    events: Vec<MouseEvent>,
    repeat: bool,
    visibility: Vec<Arc<Program>>,
}

struct Canvas {
    size: (u32, u32),
    target: (u32, u32),
    position: (i64, i64),
    layers: Vec<Layer>,
    cached: Option<RgbaImage>,
    fallback: Option<fallback::Instrument>,
}

struct Layer {
    image: RgbaImage,
    text: Option<text::Text>,
    masks: Vec<Mask>,
    motion: Vec<Motion>,
    transform: DAffine2,
    conditions: Vec<Requirement>,
    visible: bool,
}

struct Condition {
    program: Program,
    value: Option<f64>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    reported: bool,
}

struct Update {
    program: Program,
    interval: Option<f64>,
    elapsed: f64,
    initialized: bool,
    reported: bool,
}

#[derive(Clone)]
enum Requirement {
    Visible(usize),
    Case(usize, f64),
}

impl PanelImage {
    /// Blank panel canvas for instrument hosts that draw outside
    /// the XML gauge system, such as MSFS HTML and WASM gauges.
    pub fn blank(width: u32, height: u32) -> Self {
        Self {
            image: RgbaImage::from_pixel(width.max(1), height.max(1), Rgba([0, 0, 0, 255])),
            omitted_gauges: 0,
            omitted_elements: 0,
            dll_gauges: Vec::new(),
            missing_gauges: Vec::new(),
            mouse_areas: Vec::new(),
            dll_modules: Vec::new(),
            dll_slots: Vec::new(),
            dll_key_events: Vec::new(),
            dll_update_elapsed: 0.0,
            gauges: Vec::new(),
            conditions: Vec::new(),
            updates: Vec::new(),
            motion_elapsed: 0.0,
            background: Rgba([0, 0, 0, 255]),
            background_image: None,
        }
    }

    pub fn left_click(&self, x: f64, y: f64, host: &mut impl Host) -> Result<bool> {
        let areas = self.mouse_areas_at(x, y);
        self.mouse_event(MouseEvent::LeftSingle, &areas, [x, y], host)
    }

    pub fn mouse_areas_at(&self, x: f64, y: f64) -> Vec<usize> {
        self.mouse_areas
            .iter()
            .enumerate()
            .filter_map(|(index, area)| {
                (x >= area.x && y >= area.y && x < area.x + area.w && y < area.y + area.h)
                    .then_some(index)
            })
            .collect()
    }

    pub fn visible_mouse_areas_at(
        &self,
        x: f64,
        y: f64,
        host: &mut impl Host,
    ) -> Result<Vec<usize>> {
        let mut visible = Vec::new();
        for index in self.mouse_areas_at(x, y) {
            if self.mouse_areas[index].visible(host)? {
                visible.push(index);
            }
        }
        Ok(visible)
    }
    pub fn mouse_event(
        &self,
        event: MouseEvent,
        areas: &[usize],
        position: [f64; 2],
        host: &mut impl Host,
    ) -> Result<bool> {
        anyhow::ensure!(
            position.iter().all(|v| v.is_finite()),
            "invalid mouse position"
        );
        struct MouseHost<'a, H>(&'a mut H, MouseEvent, [f64; 2]);
        impl<H: Host> Host for MouseHost<'_, H> {
            fn read(
                &mut self,
                reference: &esp_script::Reference,
            ) -> std::result::Result<esp_script::Value, esp_script::Error> {
                if reference.category == 'M' {
                    match reference.name.as_str() {
                        "EVENT" => Ok(esp_script::Value::Text(self.1.name().into())),
                        "X" => Ok(esp_script::Value::Number(self.2[0])),
                        "Y" => Ok(esp_script::Value::Number(self.2[1])),
                        _ => self.0.read(reference),
                    }
                } else {
                    self.0.read(reference)
                }
            }
            fn write(
                &mut self,
                reference: &esp_script::Reference,
                value: esp_script::Value,
            ) -> std::result::Result<(), esp_script::Error> {
                self.0.write(reference, value)
            }
        }
        let mut handled = false;
        let mut failure = None;
        for &index in areas {
            let area = self
                .mouse_areas
                .get(index)
                .context("invalid mouse area index")?;
            let accepts = area.events.contains(&event)
                || (event == MouseEvent::DownRepeat
                    && area.repeat
                    && area.events.contains(&MouseEvent::LeftSingle));
            if accepts {
                let position = [
                    (position[0] - area.gauge_origin.0) / area.gauge_scale.0,
                    (position[1] - area.gauge_origin.1) / area.gauge_scale.1,
                ];
                let mut host = MouseHost(host, event, position);
                if event != MouseEvent::LeftRelease {
                    match area.visible(&mut host) {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(error) => {
                            failure.get_or_insert(error);
                            continue;
                        }
                    }
                }
                if let Err(error) = area.script.evaluate(&mut host) {
                    failure.get_or_insert(error);
                }
                handled = true;
            }
        }
        match failure {
            Some(error) => Err(error.into()),
            None => Ok(handled),
        }
    }

    pub fn advance(&mut self, dt: f64, host: &mut impl Host) -> Result<bool> {
        self.update_scripts(dt, host)?;
        Ok(self.update(host))
    }

    pub fn update_scripts(&mut self, dt: f64, host: &mut impl Host) -> Result<()> {
        anyhow::ensure!(dt.is_finite() && dt >= 0.0, "invalid gauge timestep");
        self.motion_elapsed += dt;
        self.dll_update_elapsed += dt;
        for update in &mut self.updates {
            let elapsed = update
                .interval
                .map(|interval| update.elapsed + dt % interval);
            let due = !update.initialized
                || update
                    .interval
                    .zip(elapsed)
                    .is_none_or(|(interval, elapsed)| {
                        dt >= interval || elapsed >= interval * (1.0 - 1e-12)
                    });
            if !due {
                update.elapsed = elapsed.unwrap_or(0.0);
                continue;
            }
            update.initialized = true;
            if let Some(interval) = update.interval {
                // Missed updates are coalesced so slow frames cannot trigger an unbounded script burst.
                let remainder = elapsed.unwrap_or(0.0) % interval;
                update.elapsed = if remainder >= interval * (1.0 - 1e-12) {
                    0.0
                } else {
                    remainder
                };
            } else {
                update.elapsed = 0.0;
            }
            if let Err(error) = update.program.evaluate(host)
                && !update.reported
            {
                eprintln!("gauge update: {error}");
                update.reported = true;
            }
        }
        Ok(())
    }

    pub fn take_dll_key_events(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.dll_key_events)
    }

    /// Forward a click in panel pixels to executing DLL gauges.
    /// Returns true when a gauge mouse rect handled it.
    pub fn dll_mouse(&mut self, x: f64, y: f64, flags: u32, host: &mut impl Host) -> bool {
        let mut handled = false;
        for slot in &self.dll_slots {
            let canvas = &self.gauges[slot.canvas];
            let (cx, cy) = (canvas.position.0 as f64, canvas.position.1 as f64);
            if x >= cx
                && y >= cy
                && x < cx + f64::from(canvas.target.0)
                && y < cy + f64::from(canvas.target.1)
            {
                let local_x = (x - cx) * f64::from(canvas.size.0) / f64::from(canvas.target.0);
                let local_y = (y - cy) * f64::from(canvas.size.1) / f64::from(canvas.target.1);
                handled |= self.dll_modules[slot.module].mouse(
                    &slot.gauge,
                    local_x as i32,
                    local_y as i32,
                    flags,
                    host,
                );
            }
        }
        handled
    }

    pub fn update(&mut self, host: &mut impl Host) -> bool {
        // FSX drives gauge PRE_UPDATE at 18 Hz, draw per frame.
        let update_due = self.dll_update_elapsed >= 1.0 / 18.0;
        if update_due {
            self.dll_update_elapsed %= 1.0 / 18.0;
        }
        let mut dll_changed = false;
        for slot in &self.dll_slots {
            let module = &mut self.dll_modules[slot.module];
            module.update_gauge_due(&slot.gauge, host, update_due);
            self.dll_key_events.extend(module.take_key_events());
            if let Some(canvas) = module.canvas(&slot.gauge) {
                let drawn = canvas;
                let layer = &mut self.gauges[slot.canvas].layers[0];
                if layer.image.as_raw() != drawn.as_raw() {
                    layer.image = drawn;
                    self.gauges[slot.canvas].cached = None;
                    dll_changed = true;
                }
            }
        }
        for condition in &mut self.conditions {
            let result = condition
                .program
                .evaluate(host)
                .and_then(|value| value.ok_or(esp_script::Error::Stack)?.number());
            match result {
                Ok(mut value) => {
                    if let Some(minimum) = condition.minimum {
                        value = value.max(minimum);
                    }
                    if let Some(maximum) = condition.maximum {
                        value = value.min(maximum);
                    }
                    condition.value = Some(value);
                }
                Err(error) if !condition.reported => {
                    eprintln!("gauge expression: {error}");
                    condition.reported = true;
                }
                Err(_) => {}
            }
        }
        let dt = std::mem::take(&mut self.motion_elapsed);
        let mut changed = false;
        for gauge in &mut self.gauges {
            let mut dirty = false;
            if let Some(instrument) = &mut gauge.fallback {
                dirty |= instrument.update(host);
            }
            for layer in &mut gauge.layers {
                for motion in &mut layer.motion {
                    motion.advance(&self.conditions, dt, host);
                }
                let transform = rotation::transform(&layer.motion, &self.conditions);
                for mask in &mut layer.masks {
                    dirty |= mask.update(&self.conditions, dt, host);
                }
                let visible = transform.is_some()
                    && layer.masks.iter().all(Mask::ready)
                    && layer
                        .conditions
                        .iter()
                        .all(|requirement| match requirement {
                            Requirement::Visible(index) => self.conditions[*index]
                                .value
                                .is_some_and(|value| value != 0.0),
                            Requirement::Case(index, expected) => {
                                self.conditions[*index].value == Some(*expected)
                            }
                        });
                dirty |= visible != layer.visible;
                if visible && let Some(text) = &mut layer.text {
                    dirty |= text.update(&mut layer.image, host);
                }
                if let Some(transform) = transform {
                    dirty |= visible && layer.transform != transform;
                    layer.transform = transform;
                }
                layer.visible = visible;
            }
            if dirty {
                gauge.cached = None;
                changed = true;
            }
        }
        if changed || dll_changed {
            self.compose();
        }
        changed || dll_changed
    }

    fn compose(&mut self) {
        let mut dirty: Option<[i64; 4]> = None;
        let width = i64::from(self.image.width());
        let height = i64::from(self.image.height());
        for gauge in &mut self.gauges {
            if gauge.cached.is_some() {
                continue;
            }
            let mut art = gauge.fallback.as_ref().map_or_else(
                || RgbaImage::new(gauge.size.0, gauge.size.1),
                |instrument| instrument.image.clone(),
            );
            for layer in &gauge.layers {
                if layer.visible {
                    mask::draw(&layer.image, layer.transform, &layer.masks, &mut art);
                }
            }
            let scaled = resize(&art, gauge.target.0, gauge.target.1, FilterType::Triangle);
            gauge.cached = Some(scaled);
            let bounds = [
                gauge.position.0.clamp(0, width),
                gauge.position.1.clamp(0, height),
                gauge
                    .position
                    .0
                    .saturating_add(i64::from(gauge.target.0))
                    .clamp(0, width),
                gauge
                    .position
                    .1
                    .saturating_add(i64::from(gauge.target.1))
                    .clamp(0, height),
            ];
            if bounds[0] < bounds[2] && bounds[1] < bounds[3] {
                dirty = Some(match dirty {
                    Some(previous) => [
                        previous[0].min(bounds[0]),
                        previous[1].min(bounds[1]),
                        previous[2].max(bounds[2]),
                        previous[3].max(bounds[3]),
                    ],
                    None => bounds,
                });
            }
        }
        let Some([left, top, right, bottom]) = dirty else {
            return;
        };
        for y in top..bottom {
            for x in left..right {
                let pixel = self
                    .background_image
                    .as_ref()
                    .and_then(|image| image.get_pixel_checked(x as u32, y as u32).copied())
                    .unwrap_or(self.background);
                self.image.put_pixel(x as u32, y as u32, pixel);
            }
        }
        for gauge in &self.gauges {
            let x = left.max(gauge.position.0);
            let y = top.max(gauge.position.1);
            let end_x = right.min(gauge.position.0.saturating_add(i64::from(gauge.target.0)));
            let end_y = bottom.min(gauge.position.1.saturating_add(i64::from(gauge.target.1)));
            if x >= end_x || y >= end_y {
                continue;
            }
            let image = image::imageops::crop_imm(
                gauge.cached.as_ref().expect("gauge image was composed"),
                (x - gauge.position.0) as u32,
                (y - gauge.position.1) as u32,
                (end_x - x) as u32,
                (end_y - y) as u32,
            );
            overlay(&mut self.image, &*image, x, y);
        }
    }
}

/// Inert placeholder for a missing or failed gauge slot: a bordered
/// dark box at the authored position and size (20 mm square when the
/// panel gives no size, as SimIcons1024 slots do). It draws no fake
/// instrument and takes no input. Zero-size slots get nothing.
fn placeholder(
    gauge: &PanelGauge<'_>,
    width: u32,
    height: u32,
    layout_width: f64,
    layout_height: f64,
) -> Option<Canvas> {
    let width_mm = gauge.width.unwrap_or(20.0);
    let height_mm = gauge.height.unwrap_or(20.0);
    if !(width_mm > 0.0 && height_mm > 0.0) {
        return None;
    }
    let size = (
        (width_mm.round() as u32).clamp(1, 512),
        (height_mm.round() as u32).clamp(1, 512),
    );
    let mut image = RgbaImage::from_pixel(size.0, size.1, Rgba([32, 32, 32, 255]));
    for x in 0..size.0 {
        image.put_pixel(x, 0, Rgba([128, 128, 128, 255]));
        image.put_pixel(x, size.1 - 1, Rgba([128, 128, 128, 255]));
    }
    for y in 0..size.1 {
        image.put_pixel(0, y, Rgba([128, 128, 128, 255]));
        image.put_pixel(size.0 - 1, y, Rgba([128, 128, 128, 255]));
    }
    Some(Canvas {
        size,
        target: (
            dimension(width_mm * f64::from(width) / layout_width).ok()?,
            dimension(height_mm * f64::from(height) / layout_height).ok()?,
        ),
        position: (
            (gauge.x * f64::from(width) / layout_width).round() as i64,
            (gauge.y * f64::from(height) / layout_height).round() as i64,
        ),
        layers: vec![Layer {
            image,
            text: None,
            masks: Vec::new(),
            motion: Vec::new(),
            transform: DAffine2::IDENTITY,
            visible: true,
            conditions: Vec::new(),
        }],
        cached: None,
        fallback: None,
    })
}

pub fn load_panel(panel: &Panel, texture: &str) -> Result<Option<PanelImage>> {
    load_panel_with(panel, texture, false)
}

/// With execute_dll_gauges, 64-bit .gau/.dll gauges found in the
/// panel or Gauges folder are loaded and run. Native code in
/// process: only enable for aircraft the user trusts.
pub fn load_panel_with(
    panel: &Panel,
    texture: &str,
    execute_dll_gauges: bool,
) -> Result<Option<PanelImage>> {
    let layout = panel.layout()?;
    let Some(window) = layout.windows.iter().find(|w| {
        w.kind == WindowKind::VirtualCockpit
            && w.texture
                .is_some_and(|name| name.eq_ignore_ascii_case(texture))
    }) else {
        return Ok(None);
    };
    let pixels = window
        .pixel_size
        .as_ref()
        .context("cockpit panel has no pixel_size")?;
    let dimensions = window
        .size_mm
        .as_ref()
        .context("cockpit panel has no size_mm")?;
    let width = dimension(pixels.width)?;
    let height = dimension(pixels.height.context("cockpit panel has no pixel height")?)?;
    let layout_height = dimensions
        .height
        .context("cockpit panel has no layout height")?;
    build_panel_image(
        panel,
        window,
        width,
        height,
        dimensions.width,
        layout_height,
        None,
        execute_dll_gauges,
    )
    .map(Some)
}

/// Load a 2D panel window (Window00, Window16, ...) as a live
/// image with mouse areas, for popup instruments such as an FMC
/// that never appear on a VC texture.
pub fn load_panel_window(
    panel: &Panel,
    index: u32,
    execute_dll_gauges: bool,
) -> Result<Option<PanelImage>> {
    let layout = panel.layout()?;
    let Some(window) = layout
        .windows
        .iter()
        .find(|w| w.kind == WindowKind::Window && w.index == index)
    else {
        return Ok(None);
    };
    let dimensions = window
        .size_mm
        .as_ref()
        .context("panel window has no size_mm")?;
    let width = dimension(dimensions.width)?;
    let layout_height = dimensions.height.unwrap_or(dimensions.width * 0.75);
    let height = dimension(layout_height)?;
    let background_image = window.file_1024.or(window.file).and_then(|name| {
        let path = panel.directory.join(name);
        let bytes = std::fs::read(&path).ok()?;
        let image = gauge_bitmap(&bytes, false, false).ok()?;
        Some(image::imageops::resize(
            &image,
            width,
            height,
            image::imageops::FilterType::Triangle,
        ))
    });
    build_panel_image(
        panel,
        window,
        width,
        height,
        dimensions.width,
        layout_height,
        background_image,
        execute_dll_gauges,
    )
    .map(Some)
}

#[allow(clippy::too_many_arguments)]
fn build_panel_image(
    panel: &Panel,
    window: &esp_formats::cfg::panel::Window<'_>,
    width: u32,
    height: u32,
    layout_width: f64,
    layout_height: f64,
    background_image: Option<RgbaImage>,
    execute_dll_gauges: bool,
) -> Result<PanelImage> {
    let dimensions_width = layout_width;
    anyhow::ensure!(
        dimensions_width > 0.0 && layout_height > 0.0,
        "invalid panel layout size"
    );
    let background = Rgba(panel.background(window.section)?);
    let output = background_image
        .clone()
        .unwrap_or_else(|| RgbaImage::from_pixel(width, height, background));
    let fonts = text::FontResolver::default();
    let loaded: Vec<Result<_>> = window
        .gauges
        .par_iter()
        .map(|gauge| {
            let mut conditions = Vec::new();
            let mut omitted_elements = 0;
            let Some(xml) = panel.read_xml_gauge(gauge.reference, 8 * 1024 * 1024)? else {
                let Some(instrument) = fallback::Instrument::new(gauge.reference) else {
                    let (canvas, report, executing) = dll_gauge(
                        panel,
                        gauge,
                        width,
                        height,
                        dimensions_width,
                        layout_height,
                        execute_dll_gauges,
                    )?;
                    let missing = canvas.is_none() && report.is_none();
                    return Ok((
                        canvas.map(|canvas| {
                            (canvas, Vec::new(), 0, Vec::new(), Vec::new(), executing)
                        }),
                        report,
                        missing.then_some(
                            "not found (no XML gauge, DLL gauge or built-in fallback; stock gauges need an FSX root)",
                        ),
                    ));
                };
                let (native_width, native_height) = instrument.size();
                let target_width = dimension(gauge.width.unwrap_or(f64::from(native_width)) * f64::from(width) / dimensions_width)?;
                let target_height = dimension(gauge.height.unwrap_or(f64::from(native_height)) * f64::from(height) / layout_height)?;
                let mut raw_areas = Vec::new();
                if let Some(index) = instrument.obs_index() {
                    for (bounds, event) in [((0.0, 80.0, 64.0, 48.0), "DEC"), ((64.0, 80.0, 64.0, 48.0), "INC")] {
                        raw_areas.push(MouseAreaSource { bounds, source: format!("0 (>K:VOR{index}_OBI_{event})"), events: vec![MouseEvent::LeftSingle], repeat: true, visibility: Vec::new() });
                    }
                    raw_areas.push(MouseAreaSource {
                        bounds: (0.0, 0.0, 128.0, 128.0),
                        source: format!("(M:Event) 'WheelUp' scmp 0 == if{{ 0 (>K:VOR{index}_OBI_INC) }} (M:Event) 'WheelDown' scmp 0 == if{{ 0 (>K:VOR{index}_OBI_DEC) }}"),
                        events: vec![MouseEvent::WheelUp, MouseEvent::WheelDown], repeat: false, visibility: Vec::new(),
                    });
                }
                if instrument.is_nav_gps_switch() {
                    raw_areas.push(MouseAreaSource {
                        bounds: (0.0, 0.0, 128.0, 128.0),
                        source: "0 (>K:TOGGLE_GPS_DRIVES_NAV1)".to_owned(),
                        events: vec![MouseEvent::LeftSingle], repeat: false, visibility: Vec::new(),
                    });
                }
                if instrument.is_heading_indicator() {
                    for (bounds, event) in [
                        ((0.0, 80.0, 32.0, 48.0), "GYRO_DRIFT_DEC"),
                        ((32.0, 80.0, 32.0, 48.0), "GYRO_DRIFT_INC"),
                        ((64.0, 80.0, 32.0, 48.0), "HEADING_BUG_DEC"),
                        ((96.0, 80.0, 32.0, 48.0), "HEADING_BUG_INC"),
                    ] {
                        raw_areas.push(MouseAreaSource { bounds, source: format!("0 (>K:{event})"), events: vec![MouseEvent::LeftSingle], repeat: true, visibility: Vec::new() });
                    }
                    for (bounds, prefix) in [((0.0, 0.0, 64.0, 128.0), "GYRO_DRIFT"), ((64.0, 0.0, 64.0, 128.0), "HEADING_BUG")] {
                        raw_areas.push(MouseAreaSource {
                            bounds,
                            source: format!("(M:Event) 'WheelUp' scmp 0 == if{{ 0 (>K:{prefix}_INC) }} (M:Event) 'WheelDown' scmp 0 == if{{ 0 (>K:{prefix}_DEC) }}"),
                            events: vec![MouseEvent::WheelUp, MouseEvent::WheelDown], repeat: false, visibility: Vec::new(),
                        });
                    }
                }
                if instrument.is_altimeter() {
                    for (bounds, event) in [((0.0, 80.0, 64.0, 48.0), "KOHLSMAN_DEC"), ((64.0, 80.0, 64.0, 48.0), "KOHLSMAN_INC")] {
                        raw_areas.push(MouseAreaSource { bounds, source: format!("1 (>K:{event})"), events: vec![MouseEvent::LeftSingle], repeat: true, visibility: Vec::new() });
                    }
                    raw_areas.push(MouseAreaSource {
                        bounds: (0.0, 0.0, 128.0, 128.0),
                        source: "(M:Event) 'WheelUp' scmp 0 == if{ 1 (>K:KOHLSMAN_INC) } (M:Event) 'WheelDown' scmp 0 == if{ 1 (>K:KOHLSMAN_DEC) }".to_owned(),
                        events: vec![MouseEvent::WheelUp, MouseEvent::WheelDown], repeat: false, visibility: Vec::new(),
                    });
                }
                if instrument.is_flaps() {
                    for (bounds, event) in [((0.0, 0.0, 128.0, 64.0), "FLAPS_DECR"), ((0.0, 64.0, 128.0, 64.0), "FLAPS_INCR")] {
                        raw_areas.push(MouseAreaSource { bounds, source: format!("0 (>K:{event})"), events: vec![MouseEvent::LeftSingle], repeat: false, visibility: Vec::new() });
                    }
                    raw_areas.push(MouseAreaSource {
                        bounds: (0.0, 0.0, 128.0, 128.0),
                        source: "(M:Event) 'WheelUp' scmp 0 == if{ 0 (>K:FLAPS_DECR) } (M:Event) 'WheelDown' scmp 0 == if{ 0 (>K:FLAPS_INCR) }".to_owned(),
                        events: vec![MouseEvent::WheelUp, MouseEvent::WheelDown], repeat: false, visibility: Vec::new(),
                    });
                }
                if let Some(index) = instrument.radio_index() {
                    for (bounds, event) in [
                        ((188.0, 20.0, 20.0, 56.0), "SWAP"),
                        ((208.0, 0.0, 24.0, 48.0), "WHOLE_DEC"),
                        ((232.0, 0.0, 24.0, 48.0), "WHOLE_INC"),
                        ((208.0, 48.0, 24.0, 48.0), "FRACT_DEC"),
                        ((232.0, 48.0, 24.0, 48.0), "FRACT_INC"),
                    ] {
                        raw_areas.push(MouseAreaSource { bounds, source: format!("0 (>K:NAV{index}_RADIO_{event})"), events: vec![MouseEvent::LeftSingle], repeat: event != "SWAP", visibility: Vec::new() });
                    }
                    for (bounds, part) in [((208.0, 0.0, 48.0, 48.0), "WHOLE"), ((208.0, 48.0, 48.0, 48.0), "FRACT")] {
                        raw_areas.push(MouseAreaSource {
                            bounds,
                            source: format!("(M:Event) 'WheelUp' scmp 0 == if{{ 0 (>K:NAV{index}_RADIO_{part}_INC) }} (M:Event) 'WheelDown' scmp 0 == if{{ 0 (>K:NAV{index}_RADIO_{part}_DEC) }}"),
                            events: vec![MouseEvent::WheelUp, MouseEvent::WheelDown], repeat: false, visibility: Vec::new(),
                        });
                    }
                }
                return Ok((Some((
                    Canvas {
                        size: (native_width, native_height),
                        target: (target_width, target_height),
                        position: (
                            (gauge.x * f64::from(width) / dimensions_width).round() as i64,
                            (gauge.y * f64::from(height) / layout_height).round() as i64,
                        ),
                        layers: Vec::new(),
                        cached: None,
                        fallback: Some(instrument),
                    },
                    conditions,
                    omitted_elements,
                    raw_areas,
                    Vec::new(),
                    None,
                )), None, None));
            };
            let text = match std::str::from_utf8(&xml) {
                Ok(text) => text,
                Err(error) => {
                    report_once(format!("gauge {}: {error}", gauge.reference));
                    return Ok((None, None, Some("has unusable gauge XML")));
                }
            };
            let document = match Gauge::parse(text) {
                Ok(document) => document,
                Err(error) => {
                    report_once(format!("gauge {}: {error}", gauge.reference));
                    return Ok((None, None, Some("has unusable gauge XML")));
                }
            };
            let macros = gauge_macros(&document);
            let mut updates = Vec::new();
            for node in document
                .root()
                .children()
                .filter(|node| node.has_tag_name("Update"))
            {
                let frequency = node.attribute("Frequency").map(str::to_owned).or_else(|| {
                    node.children()
                        .find(|node| node.has_tag_name("Frequency"))
                        .map(esp_formats::gauge::text_content)
                });
                // An invalid frequency degrades to updating every
                // frame instead of dropping the update entirely.
                let frequency = frequency
                    .map(|text| text.trim().parse::<u32>())
                    .transpose()
                    .ok()
                    .flatten()
                    .filter(|frequency| *frequency != 0);
                let source = node
                    .children()
                    .find(|node| node.has_tag_name("Script"))
                    .map(esp_formats::gauge::text_content)
                    .unwrap_or_else(|| esp_formats::gauge::text_content(node));
                match Program::compile_with_macros(source.trim(), &macros) {
                    Ok(program) if !source.trim().is_empty() => updates.push(Update {
                        program,
                        interval: frequency.map(|frequency| 1.0 / f64::from(frequency)),
                        elapsed: 0.0,
                        initialized: false,
                        reported: false,
                    }),
                    Err(error) => {
                        report_once(format!(
                            "unsupported gauge update {}: {error}",
                            gauge.reference
                        ));
                        omitted_elements += 1;
                    }
                    _ => {
                        omitted_elements += 1;
                    }
                }
            }
            let module = gauge
                .reference
                .split_once('!')
                .context("invalid gauge reference")?
                .0;
            let size = match document.size()? {
                Some(size) => Some(size),
                None => {
                    let image = document.root().children().find(|n| n.has_tag_name("Image"));
                    if let Some(name) = image
                        .filter(|n| n.attribute("ImageSizes").is_none())
                        .and_then(|n| n.attribute("Name"))
                    {
                        panel
                            .read_resource(module, name, 64 * 1024 * 1024)?
                            .map(|data| gauge_bitmap(&data, false, false))
                            .transpose()?
                            .map(|image| [image.width(), image.height()])
                    } else {
                        None
                    }
                }
            };
            let Some([w, h]) = size else {
                return Ok((None, None, Some("has no usable size")));
            };
            if w == 0 || h == 0 || w > 8192 || h > 8192 {
                anyhow::bail!("invalid gauge size {w}x{h}");
            }
            let mut layers = Vec::new();
            let mut stack = vec![(
                document.root(),
                0.0,
                0.0,
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )];
            let mut visited = 0usize;
            while let Some((node, x, y, mut parents, mut motion, mut masks)) = stack.pop() {
                visited += 1;
                if visited > 100_000 {
                    report_once(format!(
                        "gauge {}: element limit exceeded, remaining elements omitted",
                        gauge.reference
                    ));
                    omitted_elements += 1;
                    break;
                }
                if node.has_tag_name("Element")
                    && node.children().any(|child| {
                        child.is_element()
                            && matches!(
                                child.tag_name().name(),
                                "Rotate" | "LeftScript" | "TopScript" | "ClipRect"
                            )
                    })
                {
                    omitted_elements += 1;
                    continue;
                }
                if node.has_tag_name("Element")
                    && let Some(visibility) = node
                        .children()
                        .find(|c| c.has_tag_name("Visibility") || c.has_tag_name("Visible"))
                {
                    let source = esp_formats::gauge::text_content(visibility);
                    let source = source.trim();
                    match Program::compile_with_macros(source, &macros) {
                        Ok(program) if !source.is_empty() => {
                            parents.push(Requirement::Visible(conditions.len()));
                            conditions.push(Condition {
                                program,
                                value: None,
                                minimum: None,
                                maximum: None,
                                reported: false,
                            });
                        }
                        _ => {
                            omitted_elements += 1;
                            continue;
                        }
                    }
                }
                if node.has_tag_name("Select") {
                    let Some(expression) = node.children().find(|c| c.has_tag_name("Expression"))
                    else {
                        omitted_elements += 1;
                        continue;
                    };
                    // Some stock gauges leave unfinished selectors without a
                    // script. Display their zero case until a script is supplied.
                    let source = expression
                        .children()
                        .find(|c| c.has_tag_name("Script"))
                        .and_then(|c| c.text())
                        .filter(|source| !source.trim().is_empty())
                        .unwrap_or("0");
                    let Ok(program) = Program::compile_with_macros(source.trim(), &macros) else {
                        omitted_elements += 1;
                        continue;
                    };
                    let bound = |name| -> Result<Option<f64>> {
                        let value = expression
                            .children()
                            .find(|c| c.has_tag_name(name))
                            .and_then(|c| c.text())
                            .map(|v| v.trim().parse::<f64>())
                            .transpose()?;
                        anyhow::ensure!(value.is_none_or(f64::is_finite), "invalid select bound");
                        Ok(value.filter(|value| *value != -9_999_999.0))
                    };
                    let (minimum, maximum) = match (bound("Minimum"), bound("Maximum")) {
                        (Ok(minimum), Ok(maximum))
                            if minimum.zip(maximum).is_none_or(|(min, max)| min <= max) =>
                        {
                            (minimum, maximum)
                        }
                        _ => {
                            omitted_elements += 1;
                            continue;
                        }
                    };
                    let index = conditions.len();
                    conditions.push(Condition {
                        program,
                        value: None,
                        minimum,
                        maximum,
                        reported: false,
                    });
                    for case in node.children().filter(|c| c.has_tag_name("Case")).rev() {
                        let Some(value) = case
                            .children()
                            .find(|c| c.has_tag_name("ExpressionResult"))
                            .and_then(|c| c.text())
                            .and_then(|text| text.trim().parse::<f64>().ok())
                            .filter(|value| value.is_finite())
                        else {
                            omitted_elements += 1;
                            continue;
                        };
                        let mut requirements = parents.clone();
                        requirements.push(Requirement::Case(index, value));
                        stack.push((case, x, y, requirements, motion.clone(), masks.clone()));
                    }
                    continue;
                }
                let (x, y) = if node.has_tag_name("Element") {
                    let (mut px, mut py) = match position(node) {
                        Ok(position) => position,
                        Err(error) => {
                            report_once(format!(
                                "gauge element {}: {error:#}; element skipped, gauge continues",
                                gauge.reference
                            ));
                            omitted_elements += 1;
                            continue;
                        }
                    };
                    if let Some(mask) = node.children().find(|c| c.has_tag_name("MaskImage")) {
                        match Mask::parse(
                            panel,
                            module,
                            mask,
                            motion.clone(),
                            DVec2::new(px, py),
                            &conditions,
                        ) {
                            Ok(mask) => {
                                px += mask.anchor().x;
                                py += mask.anchor().y;
                                masks.push(mask);
                            }
                            Err(error) => {
                                report_once(format!("gauge mask {}: {error:#}", gauge.reference));
                                omitted_elements += 1;
                                continue;
                            }
                        }
                    }
                    match Motion::element(node, (x + px, y + py), (px, py), &mut conditions, &macros) {
                        Ok(transform) => motion.push(transform),
                        Err(error) => {
                            report_once(format!("gauge rotation {}: {error}", gauge.reference));
                            omitted_elements += 1;
                            continue;
                        }
                    }
                    (x + px, y + py)
                } else {
                    (x, y)
                };
                if node.has_tag_name("Image") {
                    let Some(name) = node.attribute("Name") else {
                        omitted_elements += 1;
                        continue;
                    };
                    let flag = |key| {
                        node.attribute(key)
                            .or_else(|| {
                                node.children()
                                    .find(|c| c.has_tag_name(key))
                                    .and_then(|c| c.text())
                            })
                            .is_some_and(|v| {
                                v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
                            })
                    };
                    let bytes = match panel.read_resource(module, name, 64 * 1024 * 1024) {
                        Ok(Some(bytes)) => bytes,
                        Ok(None) => {
                            omitted_elements += 1;
                            continue;
                        }
                        Err(error) => {
                            report_once(format!(
                                "gauge image {}: {name}: {error:#}",
                                gauge.reference
                            ));
                            omitted_elements += 1;
                            continue;
                        }
                    };
                    let bitmap = match gauge_bitmap(&bytes, flag("Alpha"), flag("Transparent")) {
                        Ok(bitmap) => bitmap,
                        Err(error)
                            if matches!(
                                error.downcast_ref::<esp_formats::texture::bmp::Error>(),
                                Some(esp_formats::texture::bmp::Error::AlphaFormat)
                            ) =>
                        {
                            omitted_elements += 1;
                            continue;
                        }
                        Err(error) => {
                            report_once(format!(
                                "gauge image {}: {name}: {error:#}; element skipped, gauge continues",
                                gauge.reference
                            ));
                            omitted_elements += 1;
                            continue;
                        }
                    };
                    let mut motion = motion.clone();
                    match Motion::image(node) {
                        Ok(transform) => motion.push(transform),
                        Err(error) => {
                            report_once(format!(
                                "gauge image {}: {name}: {error:#}; element skipped, gauge continues",
                                gauge.reference
                            ));
                            omitted_elements += 1;
                            continue;
                        }
                    }
                    let transform = rotation::transform(&motion, &conditions);
                    layers.push(Layer {
                        image: bitmap,
                        text: None,
                        masks: masks.clone(),
                        motion,
                        transform: transform.unwrap_or(DAffine2::IDENTITY),
                        visible: parents.is_empty()
                            && transform.is_some()
                            && masks.iter().all(Mask::ready),
                        conditions: parents.clone(),
                    });
                }
                if node.has_tag_name("GaugeText") || node.has_tag_name("FormattedText") {
                    let parsed = if node.has_tag_name("GaugeText") {
                        text::Text::parse(node, (w, h), &fonts, panel, module, &macros)
                    } else {
                        text::Text::parse_formatted(node, &fonts, panel, module, &macros)
                    };
                    match parsed {
                        Ok((text, image)) => {
                            let transform = rotation::transform(&motion, &conditions);
                            layers.push(Layer {
                                image,
                                text: Some(text),
                                masks: masks.clone(),
                                motion: motion.clone(),
                                transform: transform.unwrap_or(DAffine2::IDENTITY),
                                visible: parents.is_empty()
                                    && transform.is_some()
                                    && masks.iter().all(Mask::ready),
                                conditions: parents.clone(),
                            });
                        }
                        Err(error) => {
                            report_once(format!("gauge text {}: {error:#}", gauge.reference));
                            omitted_elements += 1;
                        }
                    }
                }
                for child in node.children().filter(|c| c.is_element()).rev() {
                    if child.has_tag_name("Element")
                        || child.has_tag_name("Image")
                        || child.has_tag_name("Select")
                        || child.has_tag_name("GaugeText")
                        || child.has_tag_name("FormattedText")
                    {
                        stack.push((child, x, y, parents.clone(), motion.clone(), masks.clone()));
                    }
                }
            }
            let target_width = dimension(
                gauge.width.unwrap_or(f64::from(w)) * f64::from(width) / dimensions_width,
            )?;
            let target_height = dimension(
                gauge.height.unwrap_or(f64::from(h)) * f64::from(height) / layout_height,
            )?;
            let canvas = Canvas {
                size: (w, h),
                target: (target_width, target_height),
                position: (
                    (gauge.x * f64::from(width) / dimensions_width).round() as i64,
                    (gauge.y * f64::from(height) / layout_height).round() as i64,
                ),
                layers,
                cached: None,
                fallback: None,
            };
            let mut raw_areas = Vec::new();
            if let Err(error) = collect_mouse_areas(document.root(), 0.0, 0.0, &mut raw_areas, &macros) {
                report_once(format!(
                    "gauge mouse areas {}: {error:#}; gauge draws without input",
                    gauge.reference
                ));
                raw_areas.clear();
            }
            Ok((
                Some((
                    canvas,
                    conditions,
                    omitted_elements,
                    raw_areas,
                    updates,
                    None,
                )),
                None,
                None,
            ))
        })
        .collect();
    let mut gauges = Vec::new();
    let mut conditions = Vec::new();
    let mut mouse_areas = Vec::new();
    let mut updates = Vec::new();
    let mut omitted_gauges = 0;
    let mut omitted_elements = 0;
    let mut dll_gauges = Vec::new();
    let mut dll_modules = Vec::new();
    let mut dll_slots = Vec::new();
    let mut missing_gauges: Vec<String> = Vec::new();
    // One counted log line per distinct missing or failed gauge, so
    // ten SimIcons1024 slots report once, not ten times.
    let mut reported: std::collections::BTreeMap<(String, String), usize> =
        std::collections::BTreeMap::new();
    for (gauge, loaded) in window.gauges.iter().zip(loaded) {
        let (loaded, dll_report, reason) = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                // One broken gauge never takes the panel down with it.
                *reported
                    .entry((
                        gauge.reference.to_owned(),
                        format!("failed to load: {error:#}"),
                    ))
                    .or_default() += 1;
                omitted_gauges += 1;
                if let Some(canvas) =
                    placeholder(gauge, width, height, dimensions_width, layout_height)
                {
                    gauges.push(canvas);
                }
                continue;
            }
        };
        // A DLL gauge counts as omitted even when its static background
        // was drawn: the gauge itself was not executed.
        let present_not_executed = matches!(
            dll_report.as_ref().map(|report| &report.outcome),
            Some(DllGaugeOutcome::PresentNotExecuted { .. })
        );
        if present_not_executed {
            omitted_gauges += 1;
        }
        if let Some(report) = dll_report {
            dll_gauges.push(report);
        }
        let Some((
            mut canvas,
            mut gauge_conditions,
            omitted,
            raw_areas,
            mut gauge_updates,
            executing,
        )) = loaded
        else {
            if !present_not_executed {
                omitted_gauges += 1;
                if let Some(reason) = reason {
                    *reported
                        .entry((gauge.reference.to_owned(), reason.to_owned()))
                        .or_default() += 1;
                    if reason.starts_with("not found")
                        && !missing_gauges.iter().any(|name| name == gauge.reference)
                    {
                        missing_gauges.push(gauge.reference.to_owned());
                    }
                    if let Some(canvas) =
                        placeholder(gauge, width, height, dimensions_width, layout_height)
                    {
                        gauges.push(canvas);
                    }
                }
            }
            continue;
        };
        for layer in &mut canvas.layers {
            for mask in &mut layer.masks {
                mask.rebase(conditions.len());
            }
            for motion in &mut layer.motion {
                motion.rebase(conditions.len());
            }
            for requirement in &mut layer.conditions {
                match requirement {
                    Requirement::Visible(index) | Requirement::Case(index, _) => {
                        *index += conditions.len()
                    }
                }
            }
        }
        conditions.append(&mut gauge_conditions);
        updates.append(&mut gauge_updates);
        omitted_elements += omitted;
        let sx = f64::from(canvas.target.0) / f64::from(canvas.size.0);
        let sy = f64::from(canvas.target.1) / f64::from(canvas.size.1);
        let cx = canvas.position.0 as f64;
        let cy = canvas.position.1 as f64;
        for raw in raw_areas {
            let (ax, ay, aw, ah) = raw.bounds;
            match compile_mouse_script(&raw.source) {
                Ok(script) => mouse_areas.push(PanelMouseArea {
                    x: cx + ax * sx,
                    y: cy + ay * sy,
                    w: aw * sx,
                    h: ah * sy,
                    script,
                    events: raw.events,
                    repeat: raw.repeat,
                    gauge_origin: (cx, cy),
                    gauge_scale: (sx, sy),
                    visibility: raw.visibility,
                }),
                Err(error) => report_once(format!("mouse script: {error}")),
            }
        }
        if let Some((module, gauge_name)) = executing {
            // One module instance per DLL file, shared across
            // every gauge reference, as in FSX/P3D. Duplicate
            // loads from the parallel pass are dropped here.
            let module_index = match dll_modules
                .iter()
                .position(|loaded: &crate::dll_gauge::LoadedModule| loaded.path() == module.path())
            {
                Some(index) => index,
                None => {
                    dll_modules.push(module);
                    dll_modules.len() - 1
                }
            };
            dll_slots.push(DllSlot {
                module: module_index,
                gauge: gauge_name,
                canvas: gauges.len(),
            });
        }
        gauges.push(canvas);
    }
    for ((reference, reason), slots) in reported {
        eprintln!(
            "gauge {reference}: {reason} ({slots} slot(s)); placeholder shown, panel continues"
        );
    }
    let mut result = PanelImage {
        image: output,
        omitted_gauges,
        omitted_elements,
        dll_gauges,
        missing_gauges,
        mouse_areas,
        dll_modules,
        dll_slots,
        dll_key_events: Vec::new(),
        dll_update_elapsed: 1.0,
        gauges,
        conditions,
        updates,
        motion_elapsed: 0.0,
        background,
        background_image,
    };
    result.compose();
    Ok(result)
}

fn compile_mouse_script(source: &str) -> std::result::Result<Program, esp_script::Error> {
    match Program::compile(source) {
        Err(esp_script::Error::Conditional)
            if source.matches('}').count() == source.matches('{').count() + 1 =>
        {
            let Some(repaired) = source.trim_end().strip_suffix('}') else {
                return Err(esp_script::Error::Conditional);
            };
            Program::compile(repaired)
        }
        result => result,
    }
}

fn dimension(value: f64) -> Result<u32> {
    anyhow::ensure!(
        value.is_finite() && (1.0..=8192.0).contains(&value),
        "invalid panel image dimension {value}"
    );
    Ok(value.round() as u32)
}

fn position(node: roxmltree::Node<'_, '_>) -> Result<(f64, f64)> {
    if let Some(position) = node.children().find(|c| c.has_tag_name("FloatPosition")) {
        let text = position.text().context("empty FloatPosition")?;
        let (x, y) = text.split_once(',').context("invalid FloatPosition")?;
        return finite_position(x.trim().parse()?, y.trim().parse()?);
    }
    if let Some(position) = node.children().find(|c| c.has_tag_name("Position")) {
        return finite_position(
            position.attribute("X").context("missing X")?.parse()?,
            position.attribute("Y").context("missing Y")?.parse()?,
        );
    }
    Ok((0.0, 0.0))
}

fn finite_position(x: f64, y: f64) -> Result<(f64, f64)> {
    anyhow::ensure!(x.is_finite() && y.is_finite(), "invalid gauge position");
    Ok((x, y))
}

fn area_size(node: roxmltree::Node<'_, '_>) -> Result<(f64, f64)> {
    let Some(size) = node.children().find(|c| c.has_tag_name("Size")) else {
        return Ok((0.0, 0.0));
    };
    let (w, h) = if let Some(w) = size.attribute("X") {
        (
            w.parse()?,
            size.attribute("Y")
                .context("missing mouse height")?
                .parse()?,
        )
    } else {
        let text = esp_formats::gauge::text_content(size);
        let (w, h) = text.split_once(',').context("invalid mouse size")?;
        (w.trim().parse()?, h.trim().parse()?)
    };
    let (w, h) = finite_position(w, h)?;
    anyhow::ensure!(w >= 0.0 && h >= 0.0, "negative mouse size");
    Ok((w, h))
}

fn collect_mouse_areas(
    node: roxmltree::Node<'_, '_>,
    offset_x: f64,
    offset_y: f64,
    out: &mut Vec<MouseAreaSource>,
    macros: &Macros,
) -> Result<()> {
    // Legacy FS9 gauges use <Mouse><Area Left Top Width Height>
    // with <Visible> and <Click> children instead of the FSX
    // MouseArea/MouseClick form.
    for mouse in node.descendants().filter(|n| n.has_tag_name("Mouse")) {
        for area in mouse.children().filter(|n| n.has_tag_name("Area")) {
            let attribute = |name: &str| {
                area.attribute(name)
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|value| value.is_finite())
            };
            let (Some(x), Some(y), Some(w), Some(h)) = (
                attribute("Left"),
                attribute("Top"),
                attribute("Width"),
                attribute("Height"),
            ) else {
                continue;
            };
            if w <= 0.0 || h <= 0.0 {
                continue;
            }
            let Some(click) = area.children().find(|n| n.has_tag_name("Click")) else {
                continue;
            };
            let source = esp_formats::gauge::text_content(click);
            if source.trim().is_empty() {
                continue;
            }
            let mut visibility = Vec::new();
            if let Some(visible) = area.children().find(|n| n.has_tag_name("Visible")) {
                let text = esp_formats::gauge::text_content(visible);
                match Program::compile_with_macros(text.trim(), macros) {
                    Ok(program) if !text.trim().is_empty() => visibility.push(Arc::new(program)),
                    _ => continue,
                }
            }
            let source = macros.expand(&source).unwrap_or(source);
            out.push(MouseAreaSource {
                bounds: (offset_x + x, offset_y + y, w, h),
                source,
                events: vec![MouseEvent::LeftSingle],
                repeat: false,
                visibility,
            });
        }
    }
    let mut stack = vec![(
        node,
        offset_x,
        offset_y,
        None::<(f64, f64)>,
        Vec::<Arc<Program>>::new(),
    )];
    while let Some((node, offset_x, offset_y, parent_extent, parents)) = stack.pop() {
        for child in node.children().filter(|c| c.has_tag_name("MouseArea")) {
            let bounds = position(child).and_then(|(dx, dy)| {
                let (x, y) = finite_position(offset_x + dx, offset_y + dy)?;
                let (w, h) = match area_size(child) {
                    Ok(size) => size,
                    Err(error) => {
                        let single_number = child
                            .children()
                            .find(|node| node.has_tag_name("Size"))
                            .map(esp_formats::gauge::text_content)
                            .and_then(|text| text.trim().parse::<f64>().ok())
                            .is_some_and(|number| number.is_finite() && number > 0.0);
                        if !single_number {
                            return Err(error);
                        }
                        let Some((right, bottom)) = parent_extent else {
                            return Err(error);
                        };
                        let (w, h) = (right - x, bottom - y);
                        if x < offset_x || y < offset_y || w <= 0.0 || h <= 0.0 {
                            return Err(error);
                        }
                        (w, h)
                    }
                };
                Ok((x, y, w, h))
            });
            let (x, y, w, h) = match bounds {
                Ok(bounds) => bounds,
                Err(error) => {
                    eprintln!("mouse area {:?}: {error}", child.attribute("id"));
                    continue;
                }
            };
            let mut visibility = parents.clone();
            if let Some(node) = child
                .children()
                .find(|node| node.has_tag_name("Visibility"))
            {
                let source = esp_formats::gauge::text_content(node);
                match Program::compile_with_macros(source.trim(), macros) {
                    Ok(program) if !source.trim().is_empty() => visibility.push(Arc::new(program)),
                    _ => {
                        eprintln!("unsupported mouse visibility: {source}");
                        continue;
                    }
                }
            }
            for click in child.children().filter(|c| c.has_tag_name("MouseClick")) {
                let click_type = click
                    .children()
                    .find(|c| c.has_tag_name("ClickType"))
                    .map(esp_formats::gauge::text_content)
                    .unwrap_or_default();
                let mut events = Vec::new();
                if click_type.trim().is_empty() {
                    events.push(MouseEvent::LeftSingle);
                } else {
                    for kind in click_type.split('+').map(str::trim) {
                        match kind.to_ascii_lowercase().as_str() {
                            "leftsingle" => events.push(MouseEvent::LeftSingle),
                            "leftrelease" => events.push(MouseEvent::LeftRelease),
                            "leftdrag" => events.push(MouseEvent::LeftDrag),
                            "rightsingle" => events.push(MouseEvent::RightSingle),
                            "rightrelease" => events.push(MouseEvent::RightRelease),
                            "rightdrag" => events.push(MouseEvent::RightDrag),
                            "rightall" => events.extend([
                                MouseEvent::RightSingle,
                                MouseEvent::RightRelease,
                                MouseEvent::RightDrag,
                            ]),
                            "leftall" => events.extend([
                                MouseEvent::LeftSingle,
                                MouseEvent::LeftRelease,
                                MouseEvent::LeftDrag,
                            ]),
                            "wheelup" => events.push(MouseEvent::WheelUp),
                            "wheeldown" => events.push(MouseEvent::WheelDown),
                            "wheel" => events.extend([MouseEvent::WheelUp, MouseEvent::WheelDown]),
                            _ => report_once(format!("unsupported mouse event: {kind}")),
                        }
                    }
                }
                if events.is_empty() {
                    continue;
                }
                let repeat = click
                    .children()
                    .find(|child| child.has_tag_name("ClickRepeat"))
                    .map(|node| {
                        let text = esp_formats::gauge::text_content(node);
                        match text.trim().to_ascii_lowercase().as_str() {
                            "true" | "yes" => Ok(true),
                            "false" | "no" => Ok(false),
                            _ => anyhow::bail!("invalid ClickRepeat"),
                        }
                    })
                    .transpose()?
                    .unwrap_or(false);
                let source = if let Some(script) =
                    click.children().find(|c| c.has_tag_name("Script"))
                {
                    esp_formats::gauge::text_content(script)
                } else if let Some(key) = click.children().find(|c| c.has_tag_name("KeyEvent")) {
                    let key = esp_formats::gauge::text_content(key);
                    let key = key.trim();
                    anyhow::ensure!(
                        !key.is_empty()
                            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                        "invalid mouse KeyEvent"
                    );
                    format!("(>K:{key})")
                } else {
                    continue;
                };
                if !source.trim().is_empty() {
                    let source = macros.expand(&source).unwrap_or(source);
                    out.push(MouseAreaSource {
                        bounds: (x, y, w, h),
                        source,
                        events,
                        repeat,
                        visibility: visibility.clone(),
                    });
                }
            }
            stack.push((child, x, y, Some((x + w, y + h)), visibility));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_script::{Error, Reference, Value};

    #[test]
    #[ignore = "requires the gauge's installed Arial font"]
    fn gauge_text_repaints_changed_values_and_restores_hidden_background() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        std::fs::create_dir_all(directory.join("example")).unwrap();
        std::fs::write(directory.join("panel.cfg"),"[VCockpit01]\nsize_mm=100,30\npixel_size=100,30\ntexture=$text\ngauge00=example!text,0,0,100,30\nbackground_color=2,3,4").unwrap();
        std::fs::write(directory.join("example/text.xml"),r#"<Gauge><Size X="100" Y="30"/><Element><Visibility>(L:Visible)</Visibility><GaugeText><Size>100,30</Size><FontFace>Arial</FontFace><FontHeight>22</FontHeight><FontColor>cyan</FontColor><Transparent>True</Transparent><HorizontalAlign>RIGHT</HorizontalAlign><GaugeString>%((L:Value))%!4.1f!</GaugeString></GaugeText></Element></Gauge>"#).unwrap();
        struct TextHost {
            visible: f64,
            value: f64,
        }
        impl Host for TextHost {
            fn read(&mut self, r: &Reference) -> Result<Value, Error> {
                Ok(Value::Number(if r.name == "VISIBLE" {
                    self.visible
                } else {
                    self.value
                }))
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$text").unwrap().unwrap();
        assert_eq!(image.omitted_elements, 0);
        let mut host = TextHost {
            visible: 1.0,
            value: 12.3,
        };
        assert!(image.update(&mut host));
        let before = image.image.clone();
        assert!(before.pixels().any(|p| p.0[1] > 100 && p.0[2] > 100));
        assert!(!image.update(&mut host));
        host.value = 98.7;
        assert!(image.update(&mut host));
        assert_ne!(image.image, before);
        host.visible = 0.0;
        assert!(image.update(&mut host));
        assert!(image.image.pixels().all(|p| p.0 == [2, 3, 4, 255]));
    }

    #[test]
    fn reports_dll_gauges_distinctly_from_missing_gauges() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=100,100\npixel_size=100,100\ntexture=$panel\ngauge00=Example!Attitude,0,0,50,50\ngauge01=Example!Missing,50,0,50,50\ngauge02=Absent!Gauge,0,50,50,50\ngauge03=Broken!Gauge,50,50,50,50",
        )
        .unwrap();
        std::fs::write(
            directory.join("Example.gau"),
            crate::panel::dll_fixture::build(false, &["Attitude", "Clock"]),
        )
        .unwrap();
        std::fs::write(directory.join("Broken.gau"), b"not a dll").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let image = load_panel(&panel, "$panel").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 4);
        assert_eq!(image.dll_gauges.len(), 3);
        let present = &image.dll_gauges[0];
        assert_eq!(present.reference, "Example!Attitude");
        assert_eq!(present.module_file, "Example.gau");
        assert_eq!(
            present.architecture,
            Some(esp_formats::pe::Architecture::X86)
        );
        match &present.outcome {
            DllGaugeOutcome::PresentNotExecuted {
                header,
                bitmap_count,
                background,
            } => {
                assert_eq!(header.name, "Attitude");
                assert_eq!(header.size_x_mm, 80);
                assert_eq!(*bitmap_count, Some(0));
                assert_eq!(*background, None);
            }
            outcome => panic!("unexpected outcome {outcome:?}"),
        }
        match &image.dll_gauges[1].outcome {
            DllGaugeOutcome::GaugeMissing { available } => {
                assert_eq!(available, &["Attitude", "Clock"]);
            }
            outcome => panic!("unexpected outcome {outcome:?}"),
        }
        assert!(matches!(
            image.dll_gauges[2].outcome,
            DllGaugeOutcome::Unreadable { .. }
        ));
    }

    #[test]
    fn draws_only_unambiguous_dll_gauge_backgrounds() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=100,100\npixel_size=100,100\ntexture=$panel\nbackground_color=10,20,30\ngauge00=Solo!Attitude,10,10,2,2\ngauge01=Pair!Attitude,20,10,2,2\ngauge02=Duo!Attitude,30,10,2,2",
        )
        .unwrap();
        let dib = crate::panel::dll_fixture::background_dib();
        std::fs::write(
            directory.join("Solo.gau"),
            crate::panel::dll_fixture::build_with_bitmaps(false, &["Attitude"], &[&dib]),
        )
        .unwrap();
        std::fs::write(
            directory.join("Pair.gau"),
            crate::panel::dll_fixture::build_with_bitmaps(false, &["Attitude"], &[&dib, &dib]),
        )
        .unwrap();
        std::fs::write(
            directory.join("Duo.gau"),
            crate::panel::dll_fixture::build_with_bitmaps(true, &["Attitude", "Clock"], &[&dib]),
        )
        .unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$panel").unwrap().unwrap();
        // All three gauges are omitted as gauges; only Solo's sole bitmap
        // is drawn, as static art at its panel position and size.
        assert_eq!(image.omitted_gauges, 3);
        assert_eq!(image.dll_gauges.len(), 3);
        assert_eq!(image.image.get_pixel(10, 10).0, [255, 0, 0, 255]);
        assert_eq!(image.image.get_pixel(11, 10).0, [0, 255, 0, 255]);
        assert_eq!(image.image.get_pixel(10, 11).0, [0, 0, 255, 255]);
        assert_eq!(image.image.get_pixel(11, 11).0, [255, 255, 255, 255]);
        assert_eq!(image.image.get_pixel(20, 10).0, [10, 20, 30, 255]);
        assert_eq!(image.image.get_pixel(30, 10).0, [10, 20, 30, 255]);
        let backgrounds: Vec<_> = image
            .dll_gauges
            .iter()
            .map(|report| match &report.outcome {
                DllGaugeOutcome::PresentNotExecuted {
                    bitmap_count,
                    background,
                    ..
                } => (*bitmap_count, background.clone()),
                outcome => panic!("unexpected outcome {outcome:?}"),
            })
            .collect();
        assert_eq!(
            backgrounds,
            [
                (
                    Some(1),
                    Some(StaticBackground {
                        resource_id: Some(101),
                        resource_name: None,
                        width: 2,
                        height: 2,
                    })
                ),
                (Some(2), None),
                (Some(1), None),
            ]
        );
        // Nothing about the static art responds to simulation state.
        let before = image.image.clone();
        assert!(!image.update(&mut TestHost(1.0)));
        assert_eq!(image.image, before);
    }

    #[test]
    fn missing_stock_gauges_placeholder_and_panel_still_loads() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        std::fs::create_dir_all(&directory).unwrap();
        // SimIcons1024 slots carry no size, the plaque does, fs9gps is
        // a full window gauge. None exist without an FSX root. The
        // broken XML gauge must not take the panel down either.
        std::fs::write(
            directory.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=200,100\npixel_size=200,100\ntexture=$panel\nbackground_color=10,20,30\ngauge00=SimIcons1024!ECU Icon,0,0\ngauge01=SimIcons1024!ECU Icon,22,0\ngauge02=SimIcons1024!GPS Icon,44,0\ngauge03=n_number_plaque!n_number_plaque,70,0,67,19\ngauge04=fs9gps!gps_500,0,50,100,50\ngauge05=Broken!Gauge,150,50,40,40",
        )
        .unwrap();
        std::fs::create_dir_all(directory.join("Broken")).unwrap();
        std::fs::write(directory.join("Broken/Gauge.xml"), "<Gauge><Size").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$panel").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 6);
        assert_eq!(
            image.missing_gauges,
            [
                "SimIcons1024!ECU Icon",
                "SimIcons1024!GPS Icon",
                "n_number_plaque!n_number_plaque",
                "fs9gps!gps_500",
            ]
        );
        // Every slot got an inert placeholder; updating is a no-op.
        assert_eq!(image.gauges.len(), 6);
        assert_eq!(image.image.get_pixel(0, 0).0, [128, 128, 128, 255]);
        assert_eq!(image.image.get_pixel(10, 10).0, [32, 32, 32, 255]);
        let before = image.image.clone();
        assert!(!image.update(&mut TestHost(1.0)));
        assert_eq!(image.image, before);
    }

    struct TestHost(f64);

    impl Host for TestHost {
        fn read(&mut self, _: &Reference) -> Result<Value, Error> {
            Ok(Value::Number(self.0))
        }

        fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
            Err(Error::Type)
        }
    }

    #[test]
    fn missing_flight_gauge_uses_live_fallback_and_installed_xml_takes_precedence() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        std::fs::create_dir_all(&panel_path).unwrap();
        std::fs::write(panel_path.join("panel.cfg"), "[VCockpit01]\nsize_mm=128,128\npixel_size=128,128\ntexture=$screen\ngauge00=Cessna172!Airspeed,0,0,128,128").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 0);
        let mut host = TestHost(50.0);
        assert!(image.update(&mut host));
        let before = image.image.clone();
        assert!(!image.update(&mut host));
        host.0 = 120.0;
        assert!(image.update(&mut host));
        assert_ne!(before, image.image);
        let module = panel_path.join("Cessna172");
        std::fs::create_dir(&module).unwrap();
        std::fs::write(
            module.join("Airspeed.xml"),
            "<Gauge><Size X=\"128\" Y=\"128\"/></Gauge>",
        )
        .unwrap();
        let original = load_panel(&panel, "$screen").unwrap().unwrap();
        assert!(original.gauges[0].fallback.is_none());
    }

    #[test]
    fn fallback_vor_displays_signal_and_dispatches_obs_controls() {
        struct NavHost {
            needle: f64,
            events: Vec<String>,
        }
        impl Host for NavHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                Ok(Value::Number(match reference.name.as_str() {
                    "NAV OBS:1" => 90.0,
                    "HSI CDI NEEDLE VALID" => 1.0,
                    "HSI CDI NEEDLE" => self.needle,
                    "HSI TF FLAGS" => 1.0,
                    _ => 0.0,
                }))
            }
            fn write(&mut self, reference: &Reference, _: Value) -> Result<(), Error> {
                if reference.category == 'K' {
                    self.events.push(reference.name.clone());
                }
                Ok(())
            }
        }
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        std::fs::create_dir_all(&panel_path).unwrap();
        std::fs::write(panel_path.join("panel.cfg"), "[VCockpit01]\nsize_mm=128,128\npixel_size=128,128\ntexture=$screen\ngauge00=Cessna!VOR1,0,0,128,128").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 0);
        let mut host = NavHost {
            needle: -80.0,
            events: Vec::new(),
        };
        assert!(image.update(&mut host));
        let before = image.image.clone();
        host.needle = 80.0;
        assert!(image.update(&mut host));
        assert_ne!(before, image.image);
        assert!(image.left_click(20.0, 100.0, &mut host).unwrap());
        assert!(image.left_click(100.0, 100.0, &mut host).unwrap());
        let areas = image.mouse_areas_at(50.0, 40.0);
        assert!(
            image
                .mouse_event(MouseEvent::WheelUp, &areas, [50.0, 40.0], &mut host)
                .unwrap()
        );
        assert_eq!(
            host.events,
            ["VOR1_OBI_DEC", "VOR1_OBI_INC", "VOR1_OBI_INC"]
        );
    }

    #[test]
    fn fallback_turn_indicator_moves_in_response_to_turn_rate() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        std::fs::create_dir_all(&panel_path).unwrap();
        std::fs::write(panel_path.join("panel.cfg"), "[VCockpit01]\nsize_mm=128,128\npixel_size=128,128\ntexture=$screen\ngauge00=Cessna!Turn_Indicator,0,0,128,128").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        let mut host = TestHost(0.0);
        assert!(image.update(&mut host));
        let level = image.image.clone();
        host.0 = 3.0;
        assert!(image.update(&mut host));
        let right = image.image.clone();
        assert_ne!(right, level);
        host.0 = -3.0;
        assert!(image.update(&mut host));
        assert_ne!(right, image.image);
    }

    #[test]
    fn fallback_turn_indicator_shows_slip_ball_position() {
        struct BallHost(f64);
        impl Host for BallHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                Ok(Value::Number(
                    if reference.name == "TURN COORDINATOR BALL" {
                        self.0
                    } else {
                        0.0
                    },
                ))
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let mut gauge = fallback::Instrument::new("Cessna!Turn_Indicator").unwrap();
        let mut host = BallHost(-1.0);
        assert!(gauge.update(&mut host));
        let left = gauge.image.clone();
        host.0 = 1.0;
        assert!(gauge.update(&mut host));
        assert_ne!(left, gauge.image);
    }

    #[test]
    fn fallback_flaps_indicate_actual_angle_and_accept_controls() {
        struct FlapHost {
            angle: f64,
            events: Vec<String>,
        }
        impl Host for FlapHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                if reference.name == "TRAILING EDGE FLAPS LEFT ANGLE" {
                    Ok(Value::Number(self.angle))
                } else {
                    Err(Error::Variable(reference.name.clone()))
                }
            }
            fn write(&mut self, reference: &Reference, _: Value) -> Result<(), Error> {
                if reference.category == 'K' {
                    self.events.push(reference.name.clone());
                }
                Ok(())
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("panel");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("panel.cfg"), "[VCockpit01]\nsize_mm=128,128\npixel_size=128,128\ntexture=$screen\ngauge00=Cessna!Flaps,0,0,128,128").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 0);
        let mut host = FlapHost {
            angle: 0.0,
            events: Vec::new(),
        };
        assert!(image.update(&mut host));
        let before = image.image.clone();
        host.angle = 12.7;
        assert!(image.update(&mut host));
        assert_ne!(before, image.image);
        assert!(image.left_click(40.0, 100.0, &mut host).unwrap());
        assert!(image.left_click(40.0, 20.0, &mut host).unwrap());
        let areas = image.mouse_areas_at(50.0, 50.0);
        assert!(
            image
                .mouse_event(MouseEvent::WheelDown, &areas, [50.0, 50.0], &mut host)
                .unwrap()
        );
        assert_eq!(host.events, ["FLAPS_INCR", "FLAPS_DECR", "FLAPS_INCR"]);
    }

    #[test]
    fn fallback_heading_indicator_adjusts_gyro_and_heading_bug() {
        struct HeadingHost {
            heading: f64,
            bug: f64,
            events: Vec<String>,
        }
        impl Host for HeadingHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                match reference.name.as_str() {
                    "HEADING INDICATOR" => Ok(Value::Number(self.heading)),
                    "AUTOPILOT HEADING LOCK DIR" => Ok(Value::Number(self.bug)),
                    _ => Err(Error::Variable(reference.name.clone())),
                }
            }
            fn write(&mut self, reference: &Reference, _: Value) -> Result<(), Error> {
                if reference.category != 'K' {
                    return Err(Error::Type);
                }
                self.events.push(reference.name.clone());
                match reference.name.as_str() {
                    "GYRO_DRIFT_INC" => self.heading += 1.0,
                    "GYRO_DRIFT_DEC" => self.heading -= 1.0,
                    "HEADING_BUG_INC" => self.bug += 1.0,
                    "HEADING_BUG_DEC" => self.bug -= 1.0,
                    _ => return Err(Error::Variable(reference.name.clone())),
                }
                Ok(())
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("panel");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("panel.cfg"), "[VCockpit01]\nsize_mm=128,128\npixel_size=128,128\ntexture=$screen\ngauge00=Cessna!Heading_Indicator,0,0,128,128").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        let mut host = HeadingHost {
            heading: 0.0,
            bug: 90.0,
            events: Vec::new(),
        };
        assert!(image.update(&mut host));
        let original = image.image.clone();
        assert!(image.left_click(40.0, 100.0, &mut host).unwrap());
        assert!(image.update(&mut host));
        assert_ne!(original, image.image);
        assert!(image.left_click(20.0, 100.0, &mut host).unwrap());
        assert!(image.left_click(110.0, 100.0, &mut host).unwrap());
        assert!(image.update(&mut host));
        assert_ne!(original, image.image);
        let areas = image.mouse_areas_at(100.0, 50.0);
        assert!(
            image
                .mouse_event(MouseEvent::WheelDown, &areas, [100.0, 50.0], &mut host)
                .unwrap()
        );
        assert_eq!(
            host.events,
            [
                "GYRO_DRIFT_INC",
                "GYRO_DRIFT_DEC",
                "HEADING_BUG_INC",
                "HEADING_BUG_DEC"
            ]
        );
        assert!(image.update(&mut host));
        assert_eq!(original, image.image);
    }
    #[test]
    fn fallback_altimeter_hands_move_continuously_through_thousand_foot_rollover() {
        struct AltitudeHost(f64);
        impl Host for AltitudeHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                match reference.name.as_str() {
                    "INDICATED ALTITUDE" => Ok(Value::Number(self.0)),
                    "KOHLSMAN SETTING HG:1" => Ok(Value::Number(29.92)),
                    _ => Err(Error::Variable(reference.name.clone())),
                }
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let mut gauge = fallback::Instrument::new("Cessna!Altimeter").unwrap();
        let mut host = AltitudeHost(999.9);
        assert!(gauge.update(&mut host));
        let before = gauge.image.clone();
        host.0 = 1000.1;
        assert!(gauge.update(&mut host));
        let changed = before
            .pixels()
            .zip(gauge.image.pixels())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed < 100,
            "hands jumped at 1000 feet: {changed} pixels changed"
        );
        host.0 = 250.0;
        assert!(gauge.update(&mut host));
        let hundreds = gauge.image.clone();
        host.0 = 1250.0;
        assert!(gauge.update(&mut host));
        let thousands = gauge.image.clone();
        assert_ne!(hundreds, thousands);
        host.0 = 10250.0;
        assert!(gauge.update(&mut host));
        assert_ne!(hundreds, gauge.image);
        assert_ne!(thousands, gauge.image);
    }
    #[test]
    fn fallback_altimeter_displays_and_adjusts_barometric_setting() {
        struct AltimeterHost {
            setting: f64,
            events: Vec<(String, f64)>,
        }
        impl Host for AltimeterHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                match reference.name.as_str() {
                    "INDICATED ALTITUDE" => Ok(Value::Number(1200.0)),
                    "KOHLSMAN SETTING HG:1" => Ok(Value::Number(self.setting)),
                    _ => Err(Error::Variable(reference.name.clone())),
                }
            }
            fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
                if reference.category != 'K' {
                    return Err(Error::Type);
                }
                let index = value.number()?;
                self.events.push((reference.name.clone(), index));
                match reference.name.as_str() {
                    "KOHLSMAN_INC" => self.setting += 0.01,
                    "KOHLSMAN_DEC" => self.setting -= 0.01,
                    _ => return Err(Error::Variable(reference.name.clone())),
                }
                Ok(())
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("panel");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("panel.cfg"), "[VCockpit01]\nsize_mm=128,128\npixel_size=128,128\ntexture=$screen\ngauge00=Cessna!Altimeter,0,0,128,128").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        let mut host = AltimeterHost {
            setting: 29.92,
            events: Vec::new(),
        };
        assert!(image.update(&mut host));
        let before = image.image.clone();
        assert!(image.left_click(100.0, 100.0, &mut host).unwrap());
        assert!(image.update(&mut host));
        assert_ne!(before, image.image);
        assert!(image.left_click(20.0, 100.0, &mut host).unwrap());
        let areas = image.mouse_areas_at(64.0, 64.0);
        assert!(
            image
                .mouse_event(MouseEvent::WheelUp, &areas, [64.0, 64.0], &mut host)
                .unwrap()
        );
        assert_eq!(
            host.events,
            [
                ("KOHLSMAN_INC".to_owned(), 1.0),
                ("KOHLSMAN_DEC".to_owned(), 1.0),
                ("KOHLSMAN_INC".to_owned(), 1.0)
            ]
        );
    }
    #[test]
    fn fallback_dme_displays_each_receiver_and_blanks_lost_signals() {
        struct DmeHost {
            signals: [bool; 2],
            distances: [f64; 2],
        }
        impl Host for DmeHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                let value = match reference.name.as_str() {
                    "NAV HAS DME:1" => f64::from(self.signals[0]),
                    "NAV HAS DME:2" => f64::from(self.signals[1]),
                    "NAV DME:1" => self.distances[0],
                    "NAV DME:2" => self.distances[1],
                    _ => return Err(Error::Variable(reference.name.clone())),
                };
                Ok(Value::Number(value))
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("panel");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("panel.cfg"), "[VCockpit01]\nsize_mm=256,96\npixel_size=256,96\ntexture=$screen\ngauge00=Bendix_King_Radio!Bendix-King Radio DME,0,0,256,96").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 0);
        let mut host = DmeHost {
            signals: [true, false],
            distances: [10.0, 12.0],
        };
        assert!(image.update(&mut host));
        let first = image.image.clone();
        host.distances[0] = 9.0;
        assert!(image.update(&mut host));
        assert_ne!(first, image.image);
        host.signals[1] = true;
        assert!(image.update(&mut host));
        let both = image.image.clone();
        host.signals[1] = false;
        assert!(image.update(&mut host));
        assert_ne!(both, image.image);
        let lost = image.image.clone();
        host.distances[1] = 99.0;
        image.update(&mut host);
        assert_eq!(lost, image.image);
        host.signals[0] = false;
        assert!(image.update(&mut host));
        assert_ne!(lost, image.image);
    }
    #[test]
    fn fallback_nav_gps_selector_controls_and_displays_the_selected_source() {
        struct NavHost {
            gps: bool,
            toggles: usize,
        }
        impl Host for NavHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                if reference.name == "GPS DRIVES NAV1" {
                    Ok(Value::Number(f64::from(self.gps)))
                } else {
                    Err(Error::Variable(reference.name.clone()))
                }
            }
            fn write(&mut self, reference: &Reference, _: Value) -> Result<(), Error> {
                if reference.category == 'K' && reference.name == "TOGGLE_GPS_DRIVES_NAV1" {
                    self.gps = !self.gps;
                    self.toggles += 1;
                    Ok(())
                } else {
                    Err(Error::Variable(reference.name.clone()))
                }
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("panel");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("panel.cfg"), "[VCockpit01]\nsize_mm=256,128\npixel_size=256,128\ntexture=$screen\ngauge00=Cessna!Nav GPS Switch,0,0,128,128\ngauge01=Cessna!Nav_GPS_Annunciator,128,0,128,128").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 0);
        let mut host = NavHost {
            gps: false,
            toggles: 0,
        };
        assert!(image.update(&mut host));
        let nav = image.image.clone();
        assert!(image.left_click(64.0, 64.0, &mut host).unwrap());
        assert!(host.gps);
        assert_eq!(host.toggles, 1);
        assert!(image.update(&mut host));
        let gps = image.image.clone();
        assert_ne!(nav, gps);
        assert_ne!(
            image::imageops::crop_imm(&nav, 128, 0, 128, 128).to_image(),
            image::imageops::crop_imm(&gps, 128, 0, 128, 128).to_image()
        );
        assert!(!image.left_click(192.0, 64.0, &mut host).unwrap());
        assert!(image.left_click(64.0, 64.0, &mut host).unwrap());
        assert!(!host.gps);
        assert!(image.update(&mut host));
        assert_eq!(nav, image.image);
    }
    #[test]
    fn fallback_magnetic_compass_tracks_heading_and_wraps_at_north() {
        struct CompassHost(Option<f64>);
        impl Host for CompassHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                if reference.name == "MAGNETIC COMPASS" {
                    self.0
                        .map(Value::Number)
                        .ok_or_else(|| Error::Variable(reference.name.clone()))
                } else {
                    Err(Error::Variable(reference.name.clone()))
                }
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        assert!(fallback::Instrument::new("Cessna172!Whiskey_Compass").is_some());
        let mut gauge = fallback::Instrument::new("CessnaWAlpha!Whiskey_Compass_Alpha").unwrap();
        let mut host = CompassHost(None);
        assert!(gauge.update(&mut host));
        let missing = gauge.image.clone();
        host.0 = Some(0.0);
        assert!(gauge.update(&mut host));
        let north = gauge.image.clone();
        assert_ne!(missing, north);
        host.0 = Some(90.0);
        assert!(gauge.update(&mut host));
        assert_ne!(north, gauge.image);
        host.0 = Some(360.0);
        assert!(gauge.update(&mut host));
        assert_eq!(north, gauge.image);
        assert!(!gauge.update(&mut host));
    }
    #[test]
    fn fallback_clock_reads_utc_and_updates_when_seconds_change() {
        struct ClockHost(f64);
        impl Host for ClockHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                if reference.category == 'E' && reference.name == "ZULU TIME" {
                    Ok(Value::Number(self.0))
                } else {
                    Err(Error::Variable(reference.name.clone()))
                }
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let mut clock = fallback::Instrument::new("Cessna172!Clock").unwrap();
        let mut host = ClockHost(43_200.0);
        assert!(clock.update(&mut host));
        let before = clock.image.clone();
        host.0 += 0.5;
        assert!(!clock.update(&mut host));
        host.0 += 0.5;
        assert!(clock.update(&mut host));
        assert_ne!(before, clock.image);
    }

    #[test]
    fn fallback_fuel_gauges_follow_tank_quantities_and_engine_flow() {
        struct FuelHost {
            left: f64,
            flow: f64,
        }
        impl Host for FuelHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                let value = match reference.name.as_str() {
                    "FUEL TANK LEFT MAIN QUANTITY" => self.left,
                    "FUEL TANK RIGHT MAIN QUANTITY" => 15.0,
                    "FUEL TANK LEFT MAIN CAPACITY" | "FUEL TANK RIGHT MAIN CAPACITY" => 26.5,
                    "ENG FUEL FLOW PPH:1" => self.flow,
                    "FUEL WEIGHT PER GALLON" => 6.0,
                    _ => return Err(Error::Variable(reference.name.clone())),
                };
                Ok(Value::Number(value))
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("panel");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("panel.cfg"), "[VCockpit01]\nsize_mm=256,128\npixel_size=256,128\ntexture=$screen\ngauge00=Cessna172!Fuel,0,0,128,128\ngauge01=Cessna172!EGT_Fuel_Flow,128,0,128,128").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 0);
        let mut host = FuelHost {
            left: 20.0,
            flow: 48.0,
        };
        assert!(image.update(&mut host));
        let before = image.image.clone();
        host.left = 2.0;
        host.flow = 60.0;
        assert!(image.update(&mut host));
        assert_ne!(before, image.image);
        assert!(!image.update(&mut host));
    }

    #[test]
    fn fallback_exhaust_temperature_updates_independently_of_fuel_flow() {
        struct EngineHost(Option<f64>);
        impl Host for EngineHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                match reference.name.as_str() {
                    "ENG EXHAUST GAS TEMPERATURE:1" => self
                        .0
                        .map(Value::Number)
                        .ok_or_else(|| Error::Variable(reference.name.clone())),
                    "ENG FUEL FLOW PPH:1" => Ok(Value::Number(48.0)),
                    "FUEL WEIGHT PER GALLON" => Ok(Value::Number(6.0)),
                    _ => Err(Error::Variable(reference.name.clone())),
                }
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let mut gauge = fallback::Instrument::new("Cessna172!EGT_Fuel_Flow").unwrap();
        let mut host = EngineHost(None);
        assert!(gauge.update(&mut host));
        let missing = gauge.image.clone();
        host.0 = Some(1250.0);
        assert!(gauge.update(&mut host));
        let warm = gauge.image.clone();
        assert_ne!(missing, warm);
        host.0 = Some(1400.0);
        assert!(gauge.update(&mut host));
        assert_ne!(warm, gauge.image);
        assert!(!gauge.update(&mut host));
    }
    #[test]
    fn fallback_vacuum_and_ammeter_show_available_values_independently() {
        struct SystemHost {
            suction: f64,
            amps: Option<f64>,
        }
        impl Host for SystemHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                match reference.name.as_str() {
                    "SUCTION PRESSURE" => Ok(Value::Number(self.suction)),
                    "ELECTRICAL BATTERY LOAD" => self
                        .amps
                        .map(Value::Number)
                        .ok_or_else(|| Error::Variable(reference.name.clone())),
                    _ => Err(Error::Variable(reference.name.clone())),
                }
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let mut gauge = fallback::Instrument::new("Cessna!Vacuum_Ampermeter").unwrap();
        let mut host = SystemHost {
            suction: 0.0,
            amps: None,
        };
        assert!(gauge.update(&mut host));
        let stopped = gauge.image.clone();
        host.suction = 5.0;
        assert!(gauge.update(&mut host));
        let running = gauge.image.clone();
        assert_ne!(stopped, running);
        host.amps = Some(-10.0);
        assert!(gauge.update(&mut host));
        assert_ne!(running, gauge.image);
    }
    #[test]
    fn fallback_oil_gauge_tracks_pressure_and_temperature() {
        struct OilHost {
            pressure: f64,
            temperature: f64,
        }
        impl Host for OilHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                match reference.name.as_str() {
                    "GENERAL ENG OIL PRESSURE:1" => Ok(Value::Number(self.pressure)),
                    "GENERAL ENG OIL TEMPERATURE:1" => Ok(Value::Number(self.temperature)),
                    _ => Err(Error::Variable(reference.name.clone())),
                }
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Err(Error::Type)
            }
        }
        let mut gauge = fallback::Instrument::new("Cessna182s!Oil_Press_Temp").unwrap();
        let mut host = OilHost {
            pressure: 0.0,
            temperature: 15.0,
        };
        assert!(gauge.update(&mut host));
        let cold = gauge.image.clone();
        host.pressure = 65.0;
        host.temperature = 85.0;
        assert!(gauge.update(&mut host));
        assert_ne!(cold, gauge.image);
        assert!(!gauge.update(&mut host));
    }

    #[test]
    fn fallback_radio_displays_precise_frequencies_and_dispatches_tuning() {
        struct RadioHost {
            standby: f64,
            events: Vec<String>,
        }
        impl Host for RadioHost {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                Ok(Value::Number(
                    if reference.name == "NAV STANDBY FREQUENCY:1" {
                        self.standby
                    } else {
                        113_000_000.0
                    },
                ))
            }
            fn write(&mut self, reference: &Reference, _: Value) -> Result<(), Error> {
                if reference.category == 'K' {
                    self.events.push(reference.name.clone());
                }
                Ok(())
            }
        }
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        std::fs::create_dir_all(&panel_path).unwrap();
        std::fs::write(panel_path.join("panel.cfg"), "[VCockpit01]\nsize_mm=256,96\npixel_size=256,96\ntexture=$screen\ngauge00=Bendix_King_Radio!Bendix-King Radio Nav-Comm 1,0,0,256,96").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 0);
        let mut host = RadioHost {
            standby: 110_025_000.0,
            events: Vec::new(),
        };
        assert!(image.update(&mut host));
        let before = image.image.clone();
        host.standby = 110_050_000.0;
        assert!(image.update(&mut host));
        assert_ne!(before, image.image);
        assert!(image.left_click(195.0, 40.0, &mut host).unwrap());
        assert!(image.left_click(240.0, 20.0, &mut host).unwrap());
        assert!(image.left_click(215.0, 70.0, &mut host).unwrap());
        let areas = image.mouse_areas_at(240.0, 70.0);
        assert!(
            image
                .mouse_event(MouseEvent::WheelUp, &areas, [240.0, 70.0], &mut host)
                .unwrap()
        );
        assert_eq!(
            host.events,
            [
                "NAV1_RADIO_SWAP",
                "NAV1_RADIO_WHOLE_INC",
                "NAV1_RADIO_FRACT_DEC",
                "NAV1_RADIO_FRACT_INC"
            ]
        );
    }
    #[test]
    fn composes_images_with_hidden_elements() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        let module = panel_path.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(panel_path.join("panel.cfg"),"[VCockpit01]\nsize_mm=8,8\npixel_size=8,8\ntexture=$screen\nbackground_color=10,20,30\ngauge00=Example!Dial,2,2,4,4").unwrap();
        std::fs::write(module.join("dial.xml"),r#"<Gauge Name="Dial"><Size X="4" Y="4"/><Element><Position X="1" Y="1"/><Image Name="red.bmp"/></Element><Element><Visibility>0</Visibility><Image Name="red.bmp"/></Element></Gauge>"#).unwrap();
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("red.bmp"), data).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let result = load_panel(&panel, "$SCREEN").unwrap().unwrap();
        assert_eq!(result.omitted_elements, 0);
        assert_eq!(result.omitted_gauges, 0);
        assert_eq!(result.image.get_pixel(3, 3).0, [255, 0, 0, 255]);
        assert_eq!(result.image.get_pixel(2, 2).0, [10, 20, 30, 255]);
    }

    #[test]
    fn uses_background_bitmap_for_unsized_gauge() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        let module = panel_path.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(
            panel_path.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=4,4\npixel_size=4,4\ntexture=$screen\ngauge00=example!dial,1,1",
        )
        .unwrap();
        std::fs::write(
            module.join("dial.xml"),
            r#"<Gauge Name="Dial"><Image Name="background.bmp"/></Gauge>"#,
        )
        .unwrap();
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(
                &[255, 0, 0, 0, 255, 0],
                2,
                1,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        std::fs::write(module.join("background.bmp"), data).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let result = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(result.omitted_gauges, 0);
        assert_eq!(result.image.get_pixel(1, 1).0, [255, 0, 0, 255]);
        assert_eq!(result.image.get_pixel(2, 1).0, [0, 255, 0, 255]);
        assert_eq!(result.image.get_pixel(3, 1).0, [0, 0, 0, 255]);
    }

    #[test]
    fn updates_visible_layers_and_restores_background() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        let module = panel_path.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(
            panel_path.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=2,2\npixel_size=2,2\ntexture=$screen\ngauge00=example!dial,0,0",
        )
        .unwrap();
        std::fs::write(module.join("dial.xml"), r#"<Gauge><Size X="2" Y="2"/><Element><Visibility>(L:POWER, bool)</Visibility><Element><Image Name="lamp.bmp"/></Element></Element></Gauge>"#).unwrap();
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("lamp.bmp"), data).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        let mut host = TestHost(0.0);
        assert!(!image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [0, 0, 0, 255]);
        host.0 = 1.0;
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert!(!image.update(&mut host));
        host.0 = 0.0;
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [0, 0, 0, 255]);
    }

    #[test]
    fn selects_gauge_images_from_expression() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        let module = panel_path.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(
            panel_path.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=2,2\npixel_size=2,2\ntexture=$screen\ngauge00=example!dial,0,0",
        )
        .unwrap();
        std::fs::write(module.join("dial.xml"), r#"<Gauge><Size X="2" Y="2"/><Element><Select><Expression><Minimum>0</Minimum><Maximum>1</Maximum><Script>(L:SWITCH, bool)</Script></Expression><Case><ExpressionResult>0</ExpressionResult><Image Name="off.bmp"/></Case><Case><ExpressionResult>1</ExpressionResult><Image Name="on.bmp"/></Case></Select></Element></Gauge>"#).unwrap();
        for (name, color) in [("off.bmp", [255, 0, 0]), ("on.bmp", [0, 255, 0])] {
            let mut data = Vec::new();
            image::codecs::bmp::BmpEncoder::new(&mut data)
                .encode(&color, 1, 1, image::ExtendedColorType::Rgb8)
                .unwrap();
            std::fs::write(module.join(name), data).unwrap();
        }
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        let mut host = TestHost(0.0);
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        host.0 = 1.0;
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [0, 255, 0, 255]);
        host.0 = 2.0;
        assert!(!image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [0, 255, 0, 255]);
    }

    #[test]
    fn retains_conditions_for_each_gauge() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        let module = panel_path.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(panel_path.join("panel.cfg"), "[VCockpit01]\nsize_mm=2,1\npixel_size=2,1\ntexture=$screen\ngauge00=example!first,0,0\ngauge01=example!second,1,0").unwrap();
        std::fs::write(module.join("first.xml"), r#"<Gauge><Size X="1" Y="1"/><Element><Visibility>1</Visibility><Image Name="lamp.bmp"/></Element></Gauge>"#).unwrap();
        std::fs::write(module.join("second.xml"), r#"<Gauge><Size X="1" Y="1"/><Element><Visibility>(L:POWER, bool)</Visibility><Image Name="lamp.bmp"/></Element></Gauge>"#).unwrap();
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("lamp.bmp"), data).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        let mut host = TestHost(0.0);
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(image.image.get_pixel(1, 0).0, [0, 0, 0, 255]);
        host.0 = 1.0;
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(1, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn delayed_gauge_motion_uses_elapsed_simulation_time() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        let module = directory.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(directory.join("panel.cfg"), "[VCockpit01]\nsize_mm=12,1\npixel_size=12,1\ntexture=$screen\ngauge00=example!dial,0,0,12,1").unwrap();
        std::fs::write(module.join("dial.xml"), r#"<SimBase.Document Type="AceXML"><SimGauge.Gauge><Size>12,1</Size><Element><FloatPosition>0,0</FloatPosition><Image Name="dot.bmp"/><Shift><Scale>1,0</Scale><Delay><DelayValue>2</DelayValue><DelayUnits>PIXELS_PER_SECOND</DelayUnits></Delay><Expression><Script>(L:POWER,number)</Script></Expression></Shift></Element></SimGauge.Gauge></SimBase.Document>"#).unwrap();
        let mut bytes = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut bytes)
            .encode(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("dot.bmp"), bytes).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        let mut host = TestHost(0.0);
        image.advance(0.0, &mut host).unwrap();
        assert_eq!(image.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        host.0 = 10.0;
        image.update_scripts(0.25, &mut host).unwrap();
        image.update_scripts(0.75, &mut host).unwrap();
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(2, 0).0, [255, 0, 0, 255]);
        assert!(!image.update(&mut host));
        image.advance(4.0, &mut host).unwrap();
        assert_eq!(image.image.get_pixel(10, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn repaint_preserves_overlapping_gauges_and_clips_offscreen_artwork() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        let module = directory.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(directory.join("panel.cfg"), "[VCockpit01]\nsize_mm=4,1\npixel_size=4,1\ntexture=$screen\nbackground_color=25,25,25\ngauge00=example!back,-1,0\ngauge01=example!front,0,0").unwrap();
        std::fs::write(module.join("back.xml"), r#"<Gauge><Size X="3" Y="1"/><Element><Visibility>(L:POWER,bool)</Visibility><Image Name="back.bmp"/></Element></Gauge>"#).unwrap();
        std::fs::write(
            module.join("front.xml"),
            r#"<Gauge><Size X="3" Y="1"/><Image Name="front.bmp" Transparent="True"/></Gauge>"#,
        )
        .unwrap();
        for (name, pixels) in [
            ("back.bmp", [255, 0, 0, 255, 0, 0, 255, 0, 0]),
            ("front.bmp", [0, 0, 0, 0, 0, 255, 0, 0, 0]),
        ] {
            let mut bytes = Vec::new();
            image::codecs::bmp::BmpEncoder::new(&mut bytes)
                .encode(&pixels, 3, 1, image::ExtendedColorType::Rgb8)
                .unwrap();
            std::fs::write(module.join(name), bytes).unwrap();
        }
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        let mut host = TestHost(1.0);
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(image.image.get_pixel(1, 0).0, [0, 0, 255, 255]);
        assert_eq!(image.image.get_pixel(3, 0).0, [25, 25, 25, 255]);
        host.0 = 0.0;
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(0, 0).0, [25, 25, 25, 255]);
        assert_eq!(image.image.get_pixel(1, 0).0, [0, 0, 255, 255]);
        assert!(!image.update(&mut host));
    }

    #[test]
    fn collects_mouse_areas_with_panel_coordinates() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        let module = panel_path.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(
            panel_path.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=4,4\npixel_size=8,8\ntexture=$screen\ngauge00=example!dial,1,1,2,2",
        )
        .unwrap();
        std::fs::write(
            module.join("dial.xml"),
            r#"<SimBase.Document Type="AceXML"><SimGauge.Gauge><Size>2,2</Size>
            <Image Name="bg.bmp"/>
            <MouseArea id="Outer"><FloatPosition>0,0</FloatPosition><Size>2,2</Size>
                <MouseArea id="Inner"><FloatPosition>1,0</FloatPosition><Size>1,1</Size>
                    <MouseClick id="MouseClick"><ClickType>LeftSingle+LeftDrag</ClickType>
                    <Script>(M:X) (&gt;K:X) (M:Y) (&gt;K:Y)</Script></MouseClick>
                </MouseArea>
            </MouseArea></SimGauge.Gauge></SimBase.Document>"#,
        )
        .unwrap();
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(&[0, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("bg.bmp"), data).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let result = load_panel(&panel, "$screen").unwrap().unwrap();
        // The nested area is scaled into panel pixel coordinates.
        assert_eq!(result.mouse_areas.len(), 1);
        let area = &result.mouse_areas[0];
        assert_eq!((area.x, area.y, area.w, area.h), (4.0, 2.0, 2.0, 2.0));
        struct Coordinates(Vec<f64>);
        impl Host for Coordinates {
            fn read(&mut self, _: &Reference) -> Result<Value, Error> {
                Err(Error::Type)
            }
            fn write(&mut self, _: &Reference, value: Value) -> Result<(), Error> {
                self.0.push(value.number()?);
                Ok(())
            }
        }
        let mut host = Coordinates(Vec::new());
        result.left_click(5.0, 3.0, &mut host).unwrap();
        assert_eq!(host.0, [1.5, 0.5]);
        result
            .mouse_event(MouseEvent::LeftDrag, &[0], [7.0, 5.0], &mut host)
            .unwrap();
        assert_eq!(host.0, [1.5, 0.5, 2.5, 1.5]);
    }

    #[test]
    fn keeps_release_handlers_separate_from_presses() {
        let root = tempfile::tempdir().unwrap();
        let panel_path = root.path().join("panel");
        let module = panel_path.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(
            panel_path.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=2,2\npixel_size=2,2\ntexture=$screen\ngauge00=example!dial,0,0,2,2",
        )
        .unwrap();
        std::fs::write(
            module.join("dial.xml"),
            r#"<SimBase.Document Type="AceXML"><SimGauge.Gauge><Size>2,2</Size>
            <Image Name="bg.bmp"/>
            <MouseArea><FloatPosition>0,0</FloatPosition><Size>2,2</Size>
                <MouseClick><ClickType>LeftRelease</ClickType><Script>1 (&gt;K:REL)</Script></MouseClick>
            </MouseArea>
            <MouseArea><FloatPosition>0,0</FloatPosition><Size>2,2</Size>
                <MouseClick><ClickType>LeftSingle</ClickType><Script>1 (&gt;K:PRESS)</Script></MouseClick>
            </MouseArea>
            </SimGauge.Gauge></SimBase.Document>"#,
        )
        .unwrap();
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(&[0, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("bg.bmp"), data).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let result = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(result.mouse_areas.len(), 2);
        assert_eq!(result.mouse_areas[0].events, [MouseEvent::LeftRelease]);
        assert_eq!(result.mouse_areas[1].events, [MouseEvent::LeftSingle]);
        // Script writes to K:, so use a permissive host.
        struct SinkHost;
        impl Host for SinkHost {
            fn read(&mut self, _: &Reference) -> Result<Value, Error> {
                Ok(Value::Number(0.0))
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                Ok(())
            }
        }
        result.mouse_areas[0]
            .script
            .evaluate(&mut SinkHost)
            .unwrap();
    }

    #[test]
    fn key_events_and_scripts_follow_mouse_bounds() {
        let gauge = Gauge::parse(r#"<Gauge><MouseArea><Position X="1" Y="2"/><Size X="4" Y="4"/>
            <MouseClick><KeyEvent>TEST</KeyEvent></MouseClick>
            <MouseArea><Position X="1" Y="1"/><Size X="2" Y="2"/>
            <MouseClick><KeyEvent>IGNORED</KeyEvent><Script>(M:Event) 'LeftSingle' scmp 0 == if{ 2 (&gt;K:OTHER) }<!-- comment --></Script></MouseClick>
            </MouseArea></MouseArea></Gauge>"#).unwrap();
        let mut raw = Vec::new();
        collect_mouse_areas(gauge.root(), 0.0, 0.0, &mut raw, &Macros::default()).unwrap();
        let mut panel = PanelImage {
            image: RgbaImage::new(8, 8),
            omitted_gauges: 0,
            omitted_elements: 0,
            dll_gauges: Vec::new(),
            missing_gauges: Vec::new(),
            mouse_areas: raw
                .into_iter()
                .map(|raw| PanelMouseArea {
                    x: raw.bounds.0,
                    y: raw.bounds.1,
                    w: raw.bounds.2,
                    h: raw.bounds.3,
                    script: Program::compile(&raw.source).unwrap(),
                    events: raw.events,
                    repeat: raw.repeat,
                    gauge_origin: (0.0, 0.0),
                    gauge_scale: (1.0, 1.0),
                    visibility: raw.visibility,
                })
                .collect(),
            dll_modules: Vec::new(),
            dll_slots: Vec::new(),
            dll_key_events: Vec::new(),
            dll_update_elapsed: 1.0,
            gauges: vec![],
            conditions: vec![],
            updates: vec![],
            motion_elapsed: 0.0,
            background: Rgba([0; 4]),
            background_image: None,
        };
        #[derive(Default)]
        struct Events(Vec<(String, Value)>);
        impl Host for Events {
            fn read(&mut self, _: &Reference) -> Result<Value, Error> {
                Err(Error::Type)
            }
            fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
                self.0.push((reference.name.clone(), value));
                Ok(())
            }
        }
        let mut host = Events::default();
        assert!(panel.left_click(2.5, 3.5, &mut host).unwrap());
        assert_eq!(
            host.0,
            [
                ("TEST".into(), Value::Number(0.0)),
                ("OTHER".into(), Value::Number(2.0))
            ]
        );
        assert!(!panel.left_click(5.0, 6.0, &mut host).unwrap());
        assert!(panel.left_click(f64::NAN, 3.0, &mut host).is_err());
        panel.mouse_areas[0].script = Program::compile("(A:MISSING,bool)").unwrap();
        assert!(panel.left_click(1.5, 2.5, &mut host).is_err());
        host.0.clear();
        assert!(panel.left_click(2.5, 3.5, &mut host).is_err());
        assert_eq!(host.0, [("OTHER".into(), Value::Number(2.0))]);
    }

    #[test]
    fn rejects_invalid_mouse_geometry_without_discarding_valid_controls() {
        for data in [
            "<FloatPosition>NaN,0</FloatPosition>",
            "<FloatPosition>bad</FloatPosition>",
            "<Size>-1,2</Size>",
            "<Size>1,NaN</Size>",
            "<Size X='1'/>",
        ] {
            let source = format!(
                "<Gauge><MouseArea>{data}<MouseClick><KeyEvent>BAD</KeyEvent></MouseClick></MouseArea><MouseArea><Size>1,1</Size><MouseClick><KeyEvent>GOOD</KeyEvent></MouseClick></MouseArea></Gauge>"
            );
            let gauge = Gauge::parse(&source).unwrap();
            let mut raw = Vec::new();
            collect_mouse_areas(gauge.root(), 0.0, 0.0, &mut raw, &Macros::default()).unwrap();
            assert_eq!(raw.len(), 1, "{data}");
            assert_eq!(raw[0].source, "(>K:GOOD)");
        }
    }

    #[test]
    fn rejects_script_injection_in_key_names() {
        let gauge = Gauge::parse("<Gauge><MouseArea><MouseClick><KeyEvent>TEST) 1 (&gt;L:VALUE</KeyEvent></MouseClick></MouseArea></Gauge>").unwrap();
        assert!(
            collect_mouse_areas(gauge.root(), 0.0, 0.0, &mut Vec::new(), &Macros::default())
                .is_err()
        );
    }

    #[test]
    fn captured_release_and_wheel_use_their_event_context() {
        #[derive(Default)]
        struct Values(std::collections::HashMap<String, Value>);
        impl Host for Values {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                Ok(self
                    .0
                    .get(&reference.name)
                    .cloned()
                    .unwrap_or(Value::Number(0.0)))
            }
            fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
                self.0.insert(reference.name.clone(), value);
                Ok(())
            }
        }
        let panel = PanelImage {
            image: RgbaImage::new(8, 8),
            omitted_gauges: 0, omitted_elements: 0, dll_gauges: Vec::new(), missing_gauges: Vec::new(),
            mouse_areas: vec![PanelMouseArea {
                x: 1.0, y: 1.0, w: 2.0, h: 2.0,
                script: Program::compile("(M:Event) 'LeftSingle' scmp 0 == if{ 1 (>L:PRESSED) } (M:Event) 'LeftRelease' scmp 0 == if{ 0 (>L:PRESSED) } (M:Event) 'WheelUp' scmp 0 == if{ 1 (>L:WHEEL) } (M:Event) 'WheelDown' scmp 0 == if{ -1 (>L:WHEEL) }").unwrap(),
                events: vec![MouseEvent::LeftSingle, MouseEvent::LeftRelease, MouseEvent::WheelUp, MouseEvent::WheelDown],
                repeat: false,
                gauge_origin: (0.0, 0.0),
                gauge_scale: (1.0, 1.0),
                visibility: vec![],
            }],
            dll_modules: Vec::new(),
            dll_slots: Vec::new(),
            dll_key_events: Vec::new(), dll_update_elapsed: 1.0,
            gauges: vec![], conditions: vec![], background: Rgba([0; 4]), background_image: None,
            updates: vec![], motion_elapsed: 0.0,
        };
        let captured = panel.mouse_areas_at(2.0, 2.0);
        let mut host = Values::default();
        panel
            .mouse_event(MouseEvent::LeftSingle, &captured, [2.0, 2.0], &mut host)
            .unwrap();
        assert_eq!(host.0["PRESSED"], Value::Number(1.0));
        assert!(panel.mouse_areas_at(5.0, 5.0).is_empty());
        panel
            .mouse_event(MouseEvent::LeftRelease, &captured, [5.0, 5.0], &mut host)
            .unwrap();
        assert_eq!(host.0["PRESSED"], Value::Number(0.0));
        panel
            .mouse_event(MouseEvent::WheelUp, &captured, [2.0, 2.0], &mut host)
            .unwrap();
        assert_eq!(host.0["WHEEL"], Value::Number(1.0));
        panel
            .mouse_event(MouseEvent::WheelDown, &captured, [2.0, 2.0], &mut host)
            .unwrap();
        assert_eq!(host.0["WHEEL"], Value::Number(-1.0));
        assert!(
            panel
                .mouse_event(MouseEvent::WheelUp, &[usize::MAX], [2.0, 2.0], &mut host)
                .is_err()
        );
    }

    #[test]
    fn only_repeat_enabled_presses_receive_down_repeat() {
        let gauge = Gauge::parse(r#"<Gauge><MouseArea><Size X="2" Y="2"/>
            <MouseClick><ClickRepeat>True</ClickRepeat><Script>(M:Event) (&gt;L:EVENT)</Script></MouseClick>
            <MouseClick><ClickRepeat>False</ClickRepeat><KeyEvent>ONCE</KeyEvent></MouseClick>
            </MouseArea></Gauge>"#).unwrap();
        let mut raw = Vec::new();
        collect_mouse_areas(gauge.root(), 0.0, 0.0, &mut raw, &Macros::default()).unwrap();
        assert!(raw[0].repeat);
        assert!(!raw[1].repeat);
        struct Writes(Vec<(String, Value)>);
        impl Host for Writes {
            fn read(&mut self, _: &Reference) -> Result<Value, Error> {
                Err(Error::Type)
            }
            fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
                self.0.push((reference.name.clone(), value));
                Ok(())
            }
        }
        let panel = PanelImage {
            image: RgbaImage::new(2, 2),
            omitted_gauges: 0,
            omitted_elements: 0,
            dll_gauges: Vec::new(),
            missing_gauges: Vec::new(),
            mouse_areas: raw
                .into_iter()
                .map(|area| PanelMouseArea {
                    x: area.bounds.0,
                    y: area.bounds.1,
                    w: area.bounds.2,
                    h: area.bounds.3,
                    script: Program::compile(&area.source).unwrap(),
                    events: area.events,
                    repeat: area.repeat,
                    gauge_origin: (0.0, 0.0),
                    gauge_scale: (1.0, 1.0),
                    visibility: area.visibility,
                })
                .collect(),
            dll_modules: Vec::new(),
            dll_slots: Vec::new(),
            dll_key_events: Vec::new(),
            dll_update_elapsed: 1.0,
            gauges: vec![],
            conditions: vec![],
            updates: vec![],
            motion_elapsed: 0.0,
            background: Rgba([0; 4]),
            background_image: None,
        };
        let mut host = Writes(Vec::new());
        panel
            .mouse_event(MouseEvent::DownRepeat, &[0, 1], [1.0, 1.0], &mut host)
            .unwrap();
        assert_eq!(host.0, [("EVENT".into(), Value::Text("DownRepeat".into()))]);
        assert!(
            !panel
                .mouse_event(MouseEvent::DownRepeat, &[1], [1.0, 1.0], &mut host)
                .unwrap()
        );
        assert_eq!(host.0.len(), 1);
    }

    #[test]
    fn hidden_parent_blocks_input_but_captured_release_clears_state() {
        let gauge = Gauge::parse(r#"<Gauge><MouseArea><Size X="2" Y="2"/>
            <Visibility>(L:Visible,bool)</Visibility>
            <MouseArea><Size X="2" Y="2"/><Visibility>1</Visibility>
            <MouseClick><ClickType>LeftSingle+LeftRelease+WheelUp</ClickType>
            <ClickRepeat>True</ClickRepeat><Script>(M:Event) 'LeftRelease' scmp 0 == if{ 0 (&gt;L:Pressed) } els{ 1 (&gt;L:Pressed) }</Script>
            </MouseClick></MouseArea></MouseArea></Gauge>"#).unwrap();
        let mut raw = Vec::new();
        collect_mouse_areas(gauge.root(), 0.0, 0.0, &mut raw, &Macros::default()).unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].visibility.len(), 2);
        let panel = PanelImage {
            image: RgbaImage::new(2, 2),
            omitted_gauges: 0,
            omitted_elements: 0,
            dll_gauges: Vec::new(),
            missing_gauges: Vec::new(),
            mouse_areas: raw
                .into_iter()
                .map(|area| PanelMouseArea {
                    x: area.bounds.0,
                    y: area.bounds.1,
                    w: area.bounds.2,
                    h: area.bounds.3,
                    script: Program::compile(&area.source).unwrap(),
                    events: area.events,
                    repeat: area.repeat,
                    gauge_origin: (0.0, 0.0),
                    gauge_scale: (1.0, 1.0),
                    visibility: area.visibility,
                })
                .collect(),
            dll_modules: Vec::new(),
            dll_slots: Vec::new(),
            dll_key_events: Vec::new(),
            dll_update_elapsed: 1.0,
            gauges: vec![],
            conditions: vec![],
            updates: vec![],
            motion_elapsed: 0.0,
            background: Rgba([0; 4]),
            background_image: None,
        };
        struct State {
            visible: f64,
            pressed: f64,
        }
        impl Host for State {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                match reference.name.as_str() {
                    "VISIBLE" => Ok(Value::Number(self.visible)),
                    "PRESSED" => Ok(Value::Number(self.pressed)),
                    _ => Err(Error::Variable(reference.name.clone())),
                }
            }
            fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
                assert_eq!(reference.name, "PRESSED");
                self.pressed = value.number()?;
                Ok(())
            }
        }
        let mut host = State {
            visible: 0.0,
            pressed: 0.0,
        };
        assert!(
            panel
                .visible_mouse_areas_at(1.0, 1.0, &mut host)
                .unwrap()
                .is_empty()
        );
        for event in [
            MouseEvent::LeftSingle,
            MouseEvent::LeftDrag,
            MouseEvent::WheelUp,
            MouseEvent::DownRepeat,
        ] {
            assert!(
                !panel
                    .mouse_event(event, &[0], [1.0, 1.0], &mut host)
                    .unwrap()
            );
            assert_eq!(host.pressed, 0.0);
        }
        host.visible = 1.0;
        let captured = panel.visible_mouse_areas_at(1.0, 1.0, &mut host).unwrap();
        assert_eq!(captured, [0]);
        assert!(
            panel
                .mouse_event(MouseEvent::LeftSingle, &captured, [1.0, 1.0], &mut host)
                .unwrap()
        );
        assert_eq!(host.pressed, 1.0);
        host.visible = 0.0;
        assert!(
            panel
                .mouse_event(MouseEvent::LeftRelease, &captured, [3.0, 3.0], &mut host)
                .unwrap()
        );
        assert_eq!(host.pressed, 0.0);
        host.visible = f64::NAN;
        assert!(panel.visible_mouse_areas_at(1.0, 1.0, &mut host).is_err());
        assert!(
            panel
                .mouse_event(MouseEvent::WheelUp, &[0], [1.0, 1.0], &mut host)
                .is_err()
        );
        assert_eq!(host.pressed, 0.0);
    }

    #[test]
    fn invalid_parent_visibility_omits_its_controls() {
        let gauge = Gauge::parse(r#"<Gauge><MouseArea><Visibility>unsupported</Visibility>
            <MouseArea><Size X="1" Y="1"/><MouseClick><KeyEvent>BAD</KeyEvent></MouseClick></MouseArea>
            </MouseArea><MouseArea><Size X="1" Y="1"/><MouseClick><KeyEvent>GOOD</KeyEvent></MouseClick></MouseArea></Gauge>"#).unwrap();
        let mut raw = Vec::new();
        collect_mouse_areas(gauge.root(), 0.0, 0.0, &mut raw, &Macros::default()).unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].source, "(>K:GOOD)");
    }

    #[test]
    fn runs_xml_updates_before_artwork_and_respects_frequency() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        let module = directory.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(directory.join("panel.cfg"), "[VCockpit01]\nsize_mm=1,1\npixel_size=1,1\ntexture=$test\ngauge00=example!update,0,0,1,1").unwrap();
        std::fs::write(
            module.join("update.xml"),
            r#"<Gauge><Size X="1" Y="1"/>
            <Update Frequency="2">(L:Ticks) ++ (&gt;L:Ticks) 1 (&gt;L:Visible)</Update>
            <Update>(L:Frames) ++ (&gt;L:Frames)</Update>
            <Element><Visibility>(L:Visible)</Visibility><Image Name="lamp.bmp"/></Element>
            </Gauge>"#,
        )
        .unwrap();
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("lamp.bmp"), data).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$test").unwrap().unwrap();
        #[derive(Default)]
        struct Values(std::collections::HashMap<String, Value>);
        impl Host for Values {
            fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
                Ok(self
                    .0
                    .get(&reference.name)
                    .cloned()
                    .unwrap_or(Value::Number(0.0)))
            }
            fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
                self.0.insert(reference.name.clone(), value);
                Ok(())
            }
        }
        let mut host = Values::default();
        assert_eq!(image.image.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert!(image.advance(0.0, &mut host).unwrap());
        assert_eq!(image.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(host.0["TICKS"], Value::Number(1.0));
        image.advance(0.25, &mut host).unwrap();
        assert_eq!(host.0["TICKS"], Value::Number(1.0));
        image.advance(0.25, &mut host).unwrap();
        assert_eq!(host.0["TICKS"], Value::Number(2.0));
        assert_eq!(host.0["FRAMES"], Value::Number(3.0));
        image.advance(10.0, &mut host).unwrap();
        assert_eq!(host.0["TICKS"], Value::Number(3.0));
        for dt in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(image.advance(dt, &mut host).is_err());
            assert_eq!(host.0["FRAMES"], Value::Number(4.0));
        }
        image.advance(f64::MAX, &mut host).unwrap();
        image.advance(f64::MAX, &mut host).unwrap();
        assert!(
            image
                .updates
                .iter()
                .all(|update| update.elapsed.is_finite())
        );
        let mut image = load_panel(&panel, "$test").unwrap().unwrap();
        let mut host = Values::default();
        image.update_scripts(0.0, &mut host).unwrap();
        for _ in 0..60 {
            image.update_scripts(1.0 / 60.0, &mut host).unwrap();
        }
        assert_eq!(host.0["TICKS"], Value::Number(3.0));
        assert_eq!(host.0["FRAMES"], Value::Number(61.0));
        assert_eq!(image.image.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert!(image.update(&mut host));
        assert_eq!(host.0["FRAMES"], Value::Number(61.0));
        assert_eq!(image.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn failed_updates_do_not_stop_other_scripts() {
        let mut panel = PanelImage {
            image: RgbaImage::new(1, 1),
            omitted_gauges: 0,
            omitted_elements: 0,
            dll_gauges: Vec::new(),
            missing_gauges: Vec::new(),
            mouse_areas: vec![],
            dll_modules: Vec::new(),
            dll_slots: Vec::new(),
            dll_key_events: Vec::new(),
            dll_update_elapsed: 1.0,
            gauges: vec![],
            conditions: vec![],
            background: Rgba([0; 4]),
            background_image: None,
            motion_elapsed: 0.0,
            updates: ["(A:MISSING,bool)", "(>K:TEST)"]
                .into_iter()
                .map(|source| Update {
                    program: Program::compile(source).unwrap(),
                    interval: None,
                    elapsed: 0.0,
                    initialized: false,
                    reported: false,
                })
                .collect(),
        };
        struct Events(usize);
        impl Host for Events {
            fn read(&mut self, _: &Reference) -> Result<Value, Error> {
                Err(Error::Type)
            }
            fn write(&mut self, _: &Reference, _: Value) -> Result<(), Error> {
                self.0 += 1;
                Ok(())
            }
        }
        let mut host = Events(0);
        panel.advance(0.0, &mut host).unwrap();
        assert_eq!(host.0, 1);
        assert!(panel.updates[0].reported);
        panel.advance(0.1, &mut host).unwrap();
        assert_eq!(host.0, 2);
    }

    #[test]
    fn loads_gauge_with_macros_loop_text_and_bad_element() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        let module = directory.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(directory.join("panel.cfg"), "[VCockpit01]\nsize_mm=100,100\npixel_size=100,100\ntexture=$test\ngauge00=example!gauge,0,0,100,100").unwrap();
        std::fs::write(
            module.join("gauge.xml"),
            r##"<Gauge><Size X="100" Y="100"/>
            <Macro Name="RangeMiles"><MacroValue>320 160 80 40 20 10 6 (L:Scale, number) case</MacroValue></Macro>
            <Macro Name="c">C:fs9gps</Macro>
            <Update><Script>( * comment *) 'A ' (@c:Ident, string) scat (&gt;@c:Ident, string) 45 90 60 rng (&gt;L:InRange, bool)</Script></Update>
            <Element><Visible>@RangeMiles 0 &gt;</Visible>
              <FormattedText X="90" Y="20" Font="Arial" FontSize="10" Adjust="Left" Color="#00ff80">
                <String>%(0 sp1)%{loop}%(l1)%!d!%(l1 ++ s1 l1 3 &lt;)%{next}</String>
              </FormattedText>
            </Element>
            <Element><Visibility>1 nosuchtoken</Visibility>
              <GaugeText><Size>10,10</Size><GaugeString>bad</GaugeString></GaugeText>
            </Element>
            </Gauge>"##,
        )
        .unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let image = load_panel(&panel, "$test").unwrap().unwrap();
        assert_eq!(image.omitted_gauges, 0);
        assert_eq!(image.omitted_elements, 1);
        assert_eq!(image.updates.len(), 1);
    }

    #[test]
    fn reads_ace_update_frequency_and_omits_invalid_values() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        let module = directory.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(directory.join("panel.cfg"), "[VCockpit01]\nsize_mm=1,1\npixel_size=1,1\ntexture=$test\ngauge00=example!update,0,0,1,1").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        for frequency in ["0", "-1", "NaN", "1.5", "4294967296"] {
            std::fs::write(module.join("update.xml"), format!("<SimBase.Document Type='AceXML'><SimGauge.Gauge><Size>1,1</Size><Update><Frequency>{frequency}</Frequency><Script>1 (&gt;L:VALUE)</Script></Update></SimGauge.Gauge></SimBase.Document>")).unwrap();
            let image = load_panel(&panel, "$test").unwrap().unwrap();
            assert_eq!(image.updates.len(), 1, "{frequency}");
            assert_eq!(image.updates[0].interval, None, "{frequency}");
        }
        std::fs::write(module.join("update.xml"), "<SimBase.Document Type='AceXML'><SimGauge.Gauge><Size>1,1</Size><Update><Frequency>2</Frequency><Script>1 (&gt;L:VALUE)</Script></Update></SimGauge.Gauge></SimBase.Document>").unwrap();
        let image = load_panel(&panel, "$test").unwrap().unwrap();
        assert_eq!(image.updates.len(), 1);
        assert_eq!(image.updates[0].interval, Some(0.5));
    }
    #[test]
    fn rotates_nested_images_about_their_axis_and_skips_unchanged_frames() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        let module = directory.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(
        directory.join("panel.cfg"),
        "[VCockpit01]\nsize_mm=9,9\npixel_size=9,9\ntexture=$screen\ngauge00=example!needle,0,0",
    )
    .unwrap();
        std::fs::write(module.join("needle.xml"), r#"<Gauge><Size X="9" Y="9"/><Element><Position X="1" Y="1"/><Element><Position X="3" Y="3"/><Image Name="needle.bmp"><Transparent>True</Transparent><Axis X="1" Y="3"/></Image><Rotation><PointsTo>NORTH</PointsTo><Expression><Minimum>0</Minimum><Maximum>1.5707963267948966</Maximum><Script>(L:Angle,number)</Script></Expression></Rotation></Element></Element></Gauge>"#).unwrap();
        let mut pixels = vec![0; 3 * 4 * 3];
        for y in 0..4 {
            pixels[(y * 3 + 1) * 3] = 255;
        }
        let mut bytes = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut bytes)
            .encode(&pixels, 3, 4, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("needle.bmp"), bytes).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_elements, 0);
        let mut host = TestHost(0.0);
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(4, 1).0, [255, 0, 0, 255]);
        assert!(!image.update(&mut host));
        host.0 = std::f64::consts::FRAC_PI_2;
        assert!(image.update(&mut host));
        assert!(image.image.get_pixel(7, 4)[0] > 240);
        assert_eq!(image.image.get_pixel(4, 1).0, [0, 0, 0, 255]);
        assert!(!image.update(&mut host));
        host.0 = 100.0;
        assert!(
            !image.update(&mut host),
            "rotation must clamp at the expression maximum"
        );
    }

    #[test]
    fn shifts_artwork_within_fixed_mask_and_preserves_mask_colors() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        let module = directory.join("example");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(directory.join("panel.cfg"), "[VCockpit01]\nsize_mm=8,8\npixel_size=8,8\ntexture=$screen\nbackground_color=10,20,30\ngauge00=example!masked,0,0").unwrap();
        std::fs::write(module.join("masked.xml"), r#"<Gauge><Size X="8" Y="8"/><Element><FloatPosition>1,1</FloatPosition><Element><FloatPosition>3,3</FloatPosition><Image Name="strip.bmp"/><MaskImage Name="mask.bmp"><Axis>1,0</Axis></MaskImage><Shift><Scale>1,0</Scale><Expression><Minimum>-2</Minimum><Maximum>0</Maximum><Script>(L:Value)</Script></Expression><FailureTable><Failure/></FailureTable></Shift></Element></Element></Gauge>"#).unwrap();
        for (name, pixels) in [
            ("strip.bmp", [255, 0, 0, 0, 255, 0, 0, 0, 255]),
            ("mask.bmp", [0, 0, 0, 1, 1, 1, 255, 255, 0]),
        ] {
            let mut bytes = Vec::new();
            image::codecs::bmp::BmpEncoder::new(&mut bytes)
                .encode(&pixels, 3, 1, image::ExtendedColorType::Rgb8)
                .unwrap();
            std::fs::write(module.join(name), bytes).unwrap();
        }
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let mut image = load_panel(&panel, "$screen").unwrap().unwrap();
        assert_eq!(image.omitted_elements, 0);
        let mut host = TestHost(0.0);
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(5, 4).0, [255, 0, 0, 255]);
        assert_eq!(image.image.get_pixel(6, 4).0, [255, 255, 0, 255]);
        assert_eq!(image.image.get_pixel(7, 4).0, [10, 20, 30, 255]);
        host.0 = -1.0;
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(4, 4).0, [10, 20, 30, 255]);
        assert_eq!(image.image.get_pixel(5, 4).0, [0, 255, 0, 255]);
        assert_eq!(image.image.get_pixel(6, 4).0, [255, 255, 0, 255]);
        assert!(!image.update(&mut host));
        host.0 = -2.0;
        assert!(image.update(&mut host));
        assert_eq!(image.image.get_pixel(5, 4).0, [0, 0, 255, 255]);
        host.0 = -10.0;
        assert!(!image.update(&mut host));
    }
}
