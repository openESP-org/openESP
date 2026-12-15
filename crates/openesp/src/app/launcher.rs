//! Free-flight launcher shown when --aircraft is omitted. The menu is
//! CPU-rasterized into an image and presented as a fullscreen quad, reusing
//! the gauge text stack (ab_glyph, fontdb, imageproc) instead of adding a
//! GUI framework next to wgpu 30.
use ab_glyph::{FontArc, FontVec};
use anyhow::Result;
use esp_render::Overlay;
use image::{Rgba, RgbaImage};
use imageproc::drawing::{draw_text_mut, text_size};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use winit::{
    event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    keyboard::{Key, NamedKey},
    window::Window,
};

use crate::cli::Arguments;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Variant {
    index: u32,
    title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AircraftEntry {
    path: PathBuf,
    folder: String,
    category: String,
    variants: Vec<Variant>,
}

impl AircraftEntry {
    fn title(&self) -> &str {
        self.variants
            .first()
            .map_or(&self.folder, |variant| &variant.title)
    }

    fn matches(&self, filter: &str) -> bool {
        filter.is_empty()
            || self.folder.to_lowercase().contains(filter)
            || self.category.to_lowercase().contains(filter)
            || self
                .variants
                .iter()
                .any(|variant| variant.title.to_lowercase().contains(filter))
    }
}

/// List flyable containers under SimObjects/Airplanes and Rotorcraft.
/// Folders without a readable config or any [fltsim.N] variant are skipped,
/// as in the simulator's own aircraft list.
fn discover_aircraft(root: &Path) -> Vec<AircraftEntry> {
    let mut entries = Vec::new();
    for category in ["Airplanes", "Rotorcraft"] {
        let Some(directory) = ["SimObjects", category]
            .iter()
            .try_fold(root.to_path_buf(), |base, name| {
                esp_assets::resolve_path(&base, name).ok()
            })
            .filter(|path| path.is_dir())
        else {
            continue;
        };
        let Ok(children) = std::fs::read_dir(&directory) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = children
            .filter_map(|child| child.ok().map(|child| child.path()))
            .filter(|path| path.is_dir())
            .collect();
        paths.sort();
        for path in paths {
            if let Some(entry) = read_entry(&path, category) {
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|a, b| {
        a.title()
            .to_lowercase()
            .cmp(&b.title().to_lowercase())
            .then_with(|| a.folder.to_lowercase().cmp(&b.folder.to_lowercase()))
    });
    entries
}

fn read_entry(path: &Path, category: &str) -> Option<AircraftEntry> {
    let config_path = esp_assets::aircraft_config_path(path).ok()?;
    let bytes = std::fs::read(&config_path).ok()?;
    let config = esp_formats::cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252).ok()?;
    let folder = path.file_name()?.to_string_lossy().into_owned();
    let variants = esp_formats::cfg::aircraft::configurations(&config)
        .ok()?
        .into_iter()
        .map(|variant| Variant {
            index: variant.index,
            title: variant
                .title
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map_or_else(|| format!("{folder} ({})", variant.index), str::to_owned),
        })
        .collect::<Vec<_>>();
    (!variants.is_empty()).then(|| AircraftEntry {
        path: path.to_path_buf(),
        folder,
        category: category.into(),
        variants,
    })
}

#[derive(Clone, Debug)]
struct InstallChoice {
    label: String,
    root: Option<PathBuf>,
}

fn install_choices(arguments: &Arguments) -> Vec<InstallChoice> {
    let mut choices = Vec::new();
    if let Some(root) = &arguments.fsx_root {
        choices.push(InstallChoice {
            label: format!("Custom (--fsx-root): {}", root.display()),
            root: Some(root.clone()),
        });
    }
    for install in esp_installs::discover() {
        if choices
            .iter()
            .any(|choice| choice.root.as_ref() == Some(&install.root))
        {
            continue;
        }
        let name = match install.simulator {
            esp_installs::Simulator::Prepar3d6 => "Prepar3D v6",
            esp_installs::Simulator::Prepar3d5 => "Prepar3D v5",
            esp_installs::Simulator::Prepar3d4 => "Prepar3D v4",
            esp_installs::Simulator::Prepar3d3 => "Prepar3D v3",
            esp_installs::Simulator::FsxSteam => "FSX Steam Edition",
            esp_installs::Simulator::Fsx => "Flight Simulator X",
        };
        choices.push(InstallChoice {
            label: format!("{name}: {}", install.root.display()),
            root: Some(install.root),
        });
    }
    if choices.is_empty() {
        choices.push(InstallChoice {
            label: "No simulator found, restart with --fsx-root <path>".into(),
            root: None,
        });
    }
    choices
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Install,
    Aircraft,
    Variant,
    Airport,
    Start,
    Weather,
    Time,
    Fly,
}

const FOCUS_ORDER: [Focus; 8] = [
    Focus::Install,
    Focus::Aircraft,
    Focus::Variant,
    Focus::Airport,
    Focus::Start,
    Focus::Weather,
    Focus::Time,
    Focus::Fly,
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum WeatherKind {
    Clear,
    Live,
    Breezy,
    Manual(f64, f64),
}

#[derive(Clone, Debug)]
struct Choice<T> {
    label: String,
    value: T,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    None,
    Quit,
    Start,
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Char(char),
    Backspace,
    Tab { shift: bool },
    Up,
    Down,
    Left,
    Right,
    Enter,
    Escape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartPosition {
    Runway,
    Parking(usize),
}

fn parse_start(text: &str) -> std::result::Result<Option<(StartPosition, String)>, String> {
    let text = text.trim().to_ascii_uppercase();
    if text.is_empty() {
        return Ok(None);
    }
    if let Some(index) = text.strip_prefix('P') {
        if !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) {
            let index = index
                .parse::<usize>()
                .map_err(|_| "parking index is too large".to_string())?;
            return Ok(Some((StartPosition::Parking(index), text)));
        }
        return Err("parking start looks like P0, P1, and so on".into());
    }
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let suffix = &text[digits..];
    if (1..=2).contains(&digits)
        && suffix.len() <= 1
        && suffix
            .bytes()
            .all(|b| matches!(b, b'L' | b'R' | b'C' | b'W' | b'A' | b'B'))
    {
        let number = text[..digits].parse::<u32>().unwrap();
        if (1..=36).contains(&number) {
            return Ok(Some((
                StartPosition::Runway,
                format!("{number:02}{suffix}"),
            )));
        }
    }
    Err("start position is a runway like 25R, parking like P2, or blank".into())
}

struct Menu {
    installs: Vec<InstallChoice>,
    install: usize,
    aircraft: Vec<AircraftEntry>,
    filter: String,
    selected: Option<usize>,
    variant: usize,
    airport: String,
    start: String,
    weather: Vec<Choice<WeatherKind>>,
    weather_index: usize,
    times: Vec<Choice<Option<f64>>>,
    time_index: usize,
    focus: Focus,
    error: Option<String>,
    scroll: usize,
}

impl Menu {
    fn new(arguments: &Arguments) -> Self {
        Self::with_installs(install_choices(arguments), arguments)
    }

    fn with_installs(installs: Vec<InstallChoice>, arguments: &Arguments) -> Self {
        let aircraft = installs
            .first()
            .and_then(|choice| choice.root.as_deref())
            .map(discover_aircraft)
            .unwrap_or_default();
        let selected = (!aircraft.is_empty()).then_some(0);
        let variant = selected
            .and_then(|index| {
                aircraft[index]
                    .variants
                    .iter()
                    .position(|variant| variant.index == arguments.variant)
            })
            .unwrap_or(0);
        let mut weather = vec![
            Choice {
                label: "Clear and calm".into(),
                value: WeatherKind::Clear,
            },
            Choice {
                label: "Live METAR".into(),
                value: WeatherKind::Live,
            },
            Choice {
                label: "Breezy, wind 270 at 12 kt".into(),
                value: WeatherKind::Breezy,
            },
        ];
        if arguments.wind_speed > 0.0 {
            weather.push(Choice {
                label: format!(
                    "Manual, wind {:.0} at {:.0} kt",
                    arguments.wind_direction, arguments.wind_speed
                ),
                value: WeatherKind::Manual(arguments.wind_direction, arguments.wind_speed),
            });
        }
        let weather_index = if arguments.live_weather {
            1
        } else if arguments.wind_speed > 0.0 {
            weather.len() - 1
        } else {
            0
        };
        let mut times = Vec::new();
        if let Some(utc) = arguments.utc_time {
            let total = utc as u64;
            times.push(Choice {
                label: format!(
                    "{:02}:{:02} UTC (--utc-time)",
                    total / 3600,
                    total / 60 % 60
                ),
                value: Some(utc),
            });
        }
        times.extend([
            Choice {
                label: "Now".into(),
                value: None,
            },
            Choice {
                label: "Dawn, 06:00 UTC".into(),
                value: Some(6.0 * 3600.0),
            },
            Choice {
                label: "Noon, 12:00 UTC".into(),
                value: Some(12.0 * 3600.0),
            },
            Choice {
                label: "Dusk, 18:00 UTC".into(),
                value: Some(18.0 * 3600.0),
            },
            Choice {
                label: "Night, 22:00 UTC".into(),
                value: Some(22.0 * 3600.0),
            },
        ]);
        Self {
            installs,
            install: 0,
            aircraft,
            filter: String::new(),
            selected,
            variant,
            airport: arguments
                .airport
                .as_deref()
                .unwrap_or_default()
                .to_ascii_uppercase(),
            start: arguments
                .runway
                .clone()
                .or_else(|| arguments.parking.map(|index| format!("P{index}")))
                .unwrap_or_default(),
            weather,
            weather_index,
            times,
            time_index: 0,
            focus: Focus::Aircraft,
            error: None,
            scroll: 0,
        }
    }

    fn filtered(&self) -> Vec<usize> {
        let filter = self.filter.to_lowercase();
        self.aircraft
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.matches(&filter))
            .map(|(index, _)| index)
            .collect()
    }

    fn entry(&self) -> Option<&AircraftEntry> {
        self.selected.and_then(|index| self.aircraft.get(index))
    }

    fn select(&mut self, index: usize) {
        if self.selected != Some(index) {
            self.selected = Some(index);
            self.variant = 0;
        }
        self.error = None;
    }

    fn move_selection(&mut self, delta: i32) {
        let filtered = self.filtered();
        if filtered.is_empty() {
            return;
        }
        let position = self
            .selected
            .and_then(|selected| filtered.iter().position(|&index| index == selected))
            .unwrap_or(0) as i32;
        let next = (position + delta).clamp(0, filtered.len() as i32 - 1) as usize;
        self.select(filtered[next]);
    }

    fn cycle_install(&mut self, delta: i32) {
        let count = self.installs.len() as i32;
        self.install = (self.install as i32 + delta).rem_euclid(count) as usize;
        self.aircraft = self.installs[self.install]
            .root
            .as_deref()
            .map(discover_aircraft)
            .unwrap_or_default();
        self.filter.clear();
        self.scroll = 0;
        self.selected = (!self.aircraft.is_empty()).then_some(0);
        self.variant = 0;
        self.error = None;
    }

    fn cycle(&mut self, delta: i32) {
        match self.focus {
            Focus::Install => self.cycle_install(delta),
            Focus::Variant => {
                if let Some(entry) = self.entry() {
                    let count = entry.variants.len() as i32;
                    self.variant = (self.variant as i32 + delta).rem_euclid(count) as usize;
                }
            }
            Focus::Weather => {
                let count = self.weather.len() as i32;
                self.weather_index = (self.weather_index as i32 + delta).rem_euclid(count) as usize;
            }
            Focus::Time => {
                let count = self.times.len() as i32;
                self.time_index = (self.time_index as i32 + delta).rem_euclid(count) as usize;
            }
            _ => {}
        }
        self.error = None;
    }

    fn move_focus(&mut self, delta: i32) {
        let position = FOCUS_ORDER
            .iter()
            .position(|&focus| focus == self.focus)
            .unwrap() as i32;
        let next = (position + delta).rem_euclid(FOCUS_ORDER.len() as i32) as usize;
        self.focus = FOCUS_ORDER[next];
    }

    fn refilter(&mut self) {
        let filtered = self.filtered();
        self.scroll = 0;
        self.selected = filtered.first().copied();
        self.variant = 0;
        self.error = None;
    }

    fn input(&mut self, input: Input) -> Action {
        match input {
            Input::Escape => return Action::Quit,
            Input::Enter => {
                return match self.validate() {
                    Ok(()) => Action::Start,
                    Err(error) => {
                        self.error = Some(error);
                        Action::None
                    }
                };
            }
            Input::Tab { shift } => self.move_focus(if shift { -1 } else { 1 }),
            Input::Up | Input::Down => {
                let delta = if matches!(input, Input::Up) { -1 } else { 1 };
                if self.focus == Focus::Aircraft {
                    self.move_selection(delta);
                } else {
                    self.move_focus(delta);
                }
            }
            Input::Left => self.cycle(-1),
            Input::Right => self.cycle(1),
            Input::Backspace => match self.focus {
                Focus::Aircraft => {
                    self.filter.pop();
                    self.refilter();
                }
                Focus::Airport => {
                    self.airport.pop();
                    self.error = None;
                }
                Focus::Start => {
                    self.start.pop();
                    self.error = None;
                }
                _ => {}
            },
            Input::Char(character) => match self.focus {
                Focus::Aircraft if !character.is_control() => {
                    self.filter.push(character);
                    self.refilter();
                }
                Focus::Airport if character.is_ascii_alphanumeric() && self.airport.len() < 6 => {
                    self.airport.push(character.to_ascii_uppercase());
                    self.error = None;
                }
                Focus::Start if character.is_ascii_alphanumeric() && self.start.len() < 5 => {
                    self.start.push(character.to_ascii_uppercase());
                    self.error = None;
                }
                _ => {}
            },
        }
        Action::None
    }

    fn validate(&self) -> std::result::Result<(), String> {
        if self.entry().is_none() {
            return Err(if self.aircraft.is_empty() {
                "no aircraft found in this simulator install".into()
            } else {
                "no aircraft matches the filter".into()
            });
        }
        if !self.airport.is_empty() && !(3..=6).contains(&self.airport.len()) {
            return Err("airport is an ICAO code like KLAX, or blank".into());
        }
        let start = parse_start(&self.start)?;
        if start.is_some() && self.airport.is_empty() {
            return Err("a runway or parking start needs an airport".into());
        }
        if self.weather[self.weather_index].value == WeatherKind::Live && self.airport.is_empty() {
            return Err("live METAR weather needs an airport".into());
        }
        Ok(())
    }

    fn apply(&self, arguments: &mut Arguments) {
        let entry = self.entry().expect("validated menu has an aircraft");
        arguments.aircraft = Some(entry.path.clone());
        arguments.variant = entry.variants[self.variant].index;
        arguments.fsx_root = self.installs[self.install].root.clone();
        arguments.airport = (!self.airport.is_empty()).then(|| self.airport.clone());
        arguments.runway = None;
        arguments.parking = None;
        match parse_start(&self.start).ok().flatten() {
            Some((StartPosition::Runway, runway)) => {
                arguments.runway = Some(runway);
                arguments.engines_running = true;
            }
            Some((StartPosition::Parking(index), _)) => {
                arguments.parking = Some(index);
                arguments.engines_running = true;
            }
            None => {
                if arguments.airspeed.is_none() {
                    arguments.airspeed = Some(80.0);
                    arguments.engines_running = true;
                }
            }
        }
        if arguments.runway.is_some() || arguments.parking.is_some() {
            arguments.heading = None;
            arguments.start_north = None;
            arguments.start_east = None;
            arguments.approach_distance = None;
        }
        match self.weather[self.weather_index].value {
            WeatherKind::Clear => {
                arguments.live_weather = false;
                arguments.wind_direction = 0.0;
                arguments.wind_speed = 0.0;
            }
            WeatherKind::Live => arguments.live_weather = true,
            WeatherKind::Breezy => {
                arguments.live_weather = false;
                arguments.wind_direction = 270.0;
                arguments.wind_speed = 12.0;
            }
            WeatherKind::Manual(direction, speed) => {
                arguments.live_weather = false;
                arguments.wind_direction = direction;
                arguments.wind_speed = speed;
            }
        }
        arguments.utc_time = self.times[self.time_index].value;
    }

    fn summary(&self) -> String {
        let Some(entry) = self.entry() else {
            return "Pick an aircraft to fly".into();
        };
        let place = if self.airport.is_empty() {
            "local test area".to_string()
        } else if self.start.trim().is_empty() {
            format!("airborne near {}", self.airport)
        } else {
            format!(
                "{} {}",
                self.airport,
                self.start.trim().to_ascii_uppercase()
            )
        };
        format!(
            "{} at {}, {}, {}",
            entry.variants[self.variant].title,
            place,
            self.weather[self.weather_index].label.to_lowercase(),
            self.times[self.time_index].label.to_lowercase()
        )
    }
}

#[derive(Clone, Copy, Debug)]
enum HitTarget {
    Focus(Focus),
    Aircraft(usize),
    Cycle(Focus, i32),
    Fly,
}

#[derive(Clone, Copy, Debug)]
struct Hit {
    rect: [f32; 4],
    target: HitTarget,
}

impl Hit {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= f64::from(self.rect[0])
            && x < f64::from(self.rect[0] + self.rect[2])
            && y >= f64::from(self.rect[1])
            && y < f64::from(self.rect[1] + self.rect[3])
    }
}

const BG: Rgba<u8> = Rgba([10, 18, 32, 255]);
const PANEL: Rgba<u8> = Rgba([17, 29, 48, 255]);
const FIELD: Rgba<u8> = Rgba([23, 38, 61, 255]);
const ACCENT: Rgba<u8> = Rgba([56, 132, 220, 255]);
const TEXT: Rgba<u8> = Rgba([232, 238, 247, 255]);
const MUTED: Rgba<u8> = Rgba([148, 166, 190, 255]);
const ERROR: Rgba<u8> = Rgba([248, 113, 113, 255]);

fn fill(image: &mut RgbaImage, rect: [f32; 4], color: Rgba<u8>) {
    let x0 = rect[0].max(0.0) as u32;
    let y0 = rect[1].max(0.0) as u32;
    let x1 = ((rect[0] + rect[2]).max(0.0) as u32).min(image.width());
    let y1 = ((rect[1] + rect[3]).max(0.0) as u32).min(image.height());
    for y in y0..y1 {
        for x in x0..x1 {
            image.put_pixel(x, y, color);
        }
    }
}

fn border(image: &mut RgbaImage, rect: [f32; 4], color: Rgba<u8>, width: f32) {
    fill(image, [rect[0], rect[1], rect[2], width], color);
    fill(
        image,
        [rect[0], rect[1] + rect[3] - width, rect[2], width],
        color,
    );
    fill(image, [rect[0], rect[1], width, rect[3]], color);
    fill(
        image,
        [rect[0] + rect[2] - width, rect[1], width, rect[3]],
        color,
    );
}

struct Painter<'a> {
    image: RgbaImage,
    font: Option<&'a FontArc>,
    bold: Option<&'a FontArc>,
    scale: f32,
    hits: Vec<Hit>,
}

impl Painter<'_> {
    fn text(&mut self, text: &str, x: f32, y: f32, size: f32, color: Rgba<u8>, max_width: f32) {
        self.draw_text(text, x, y, size, color, max_width, false);
    }

    fn text_bold(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        color: Rgba<u8>,
        max_width: f32,
    ) {
        self.draw_text(text, x, y, size, color, max_width, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        color: Rgba<u8>,
        max_width: f32,
        bold: bool,
    ) {
        let font = if bold {
            self.bold.or(self.font)
        } else {
            self.font
        };
        let Some(font) = font else {
            return;
        };
        let mut shown = text.to_string();
        while !shown.is_empty() && text_size(size, font, &shown).0 as f32 > max_width {
            shown.pop();
            if shown.len() > 3 {
                let cut = shown.len() - 3;
                shown.truncate(cut);
                shown.push_str("...");
                if text_size(size, font, &shown).0 as f32 <= max_width {
                    break;
                }
                shown.truncate(cut);
            }
        }
        draw_text_mut(
            &mut self.image,
            color,
            x as i32,
            y as i32,
            size,
            font,
            &shown,
        );
    }

    fn field(
        &mut self,
        rect: [f32; 4],
        label: &str,
        value: &str,
        focus: Focus,
        focused: bool,
        arrows: bool,
    ) {
        let scale = self.scale;
        self.text(label, rect[0], rect[1], 15.0 * scale, MUTED, rect[2]);
        let box_rect = [rect[0], rect[1] + 20.0 * scale, rect[2], 34.0 * scale];
        fill(&mut self.image, box_rect, FIELD);
        border(
            &mut self.image,
            box_rect,
            if focused {
                ACCENT
            } else {
                Rgba([44, 63, 92, 255])
            },
            if focused { 2.0 } else { 1.0 },
        );
        let inset = if arrows { 34.0 * scale } else { 12.0 * scale };
        self.text(
            value,
            box_rect[0] + inset,
            box_rect[1] + 7.0 * scale,
            18.0 * scale,
            TEXT,
            box_rect[2] - inset * 2.0,
        );
        self.hits.push(Hit {
            rect: box_rect,
            target: HitTarget::Focus(focus),
        });
        if arrows {
            for (side, glyph, delta) in [(0.0, "<", -1), (1.0, ">", 1)] {
                let arrow = [
                    box_rect[0] + side * (box_rect[2] - 30.0 * scale),
                    box_rect[1],
                    30.0 * scale,
                    box_rect[3],
                ];
                self.text_bold(
                    glyph,
                    arrow[0] + 10.0 * scale,
                    arrow[1] + 7.0 * scale,
                    18.0 * scale,
                    MUTED,
                    20.0 * scale,
                );
                self.hits.push(Hit {
                    rect: arrow,
                    target: HitTarget::Cycle(focus, delta),
                });
            }
        }
    }
}

pub(super) fn load_fonts() -> (Option<FontArc>, Option<FontArc>) {
    let mut database = fontdb::Database::new();
    database.load_system_fonts();
    let face = |bold: bool| {
        let weight = if bold {
            fontdb::Weight::BOLD
        } else {
            fontdb::Weight::NORMAL
        };
        let named = [
            "Segoe UI",
            "Arial",
            "Helvetica",
            "Liberation Sans",
            "DejaVu Sans",
            "Noto Sans",
        ]
        .iter()
        .find_map(|family| {
            let actual = database
                .faces()
                .flat_map(|face| &face.families)
                .find(|(name, _)| name.eq_ignore_ascii_case(family))
                .map(|(name, _)| name.clone())?;
            database.query(&fontdb::Query {
                families: &[fontdb::Family::Name(&actual)],
                weight,
                ..fontdb::Query::default()
            })
        });
        let id = named
            .or_else(|| {
                database.query(&fontdb::Query {
                    families: &[fontdb::Family::SansSerif],
                    weight,
                    ..fontdb::Query::default()
                })
            })
            .or_else(|| database.faces().next().map(|face| face.id))?;
        database
            .with_face_data(id, |data, index| {
                FontVec::try_from_vec_and_index(data.to_vec(), index)
                    .ok()
                    .map(FontArc::from)
            })
            .flatten()
    };
    (face(false), face(true))
}

pub(super) enum Outcome {
    Quit,
    Start(Box<Arguments>),
}

pub(super) struct Launcher {
    arguments: Option<Arguments>,
    menu: Menu,
    overlay: Option<Overlay>,
    font: Option<FontArc>,
    bold: Option<FontArc>,
    hits: Vec<Hit>,
    cursor: Option<(f64, f64)>,
    shift: bool,
    frames: u64,
    dirty: bool,
    pub(super) outcome: Option<Outcome>,
}

impl Launcher {
    pub(super) fn new(arguments: Arguments) -> Self {
        let menu = Menu::new(&arguments);
        let (font, bold) = load_fonts();
        if font.is_none() {
            eprintln!("launcher: no system font found, menu text will be blank");
        }
        Self {
            arguments: Some(arguments),
            menu,
            overlay: None,
            bold,
            font,
            hits: Vec::new(),
            cursor: None,
            shift: false,
            frames: 0,
            dirty: true,
            outcome: None,
        }
    }

    pub(super) fn attach(&mut self, window: Arc<Window>) -> Result<()> {
        if self.overlay.is_none() {
            self.overlay = Some(pollster::block_on(Overlay::new(window))?);
            self.dirty = true;
        }
        Ok(())
    }

    pub(super) fn wants_redraw(&self) -> bool {
        self.dirty
            || self
                .arguments
                .as_ref()
                .is_some_and(|arguments| arguments.frames.is_some())
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Quit => self.outcome = Some(Outcome::Quit),
            Action::Start => {
                if let Some(mut arguments) = self.arguments.take() {
                    self.menu.apply(&mut arguments);
                    self.outcome = Some(Outcome::Start(Box::new(arguments)));
                }
            }
        }
        self.dirty = true;
    }

    fn click(&mut self, x: f64, y: f64) {
        let Some(hit) = self.hits.iter().rev().find(|hit| hit.contains(x, y)) else {
            return;
        };
        match hit.target {
            HitTarget::Focus(focus) => self.menu.focus = focus,
            HitTarget::Aircraft(index) => {
                self.menu.focus = Focus::Aircraft;
                self.menu.select(index);
            }
            HitTarget::Cycle(focus, delta) => {
                self.menu.focus = focus;
                self.menu.cycle(delta);
            }
            HitTarget::Fly => {
                self.menu.focus = Focus::Fly;
                let action = self.menu.input(Input::Enter);
                self.act(action);
                return;
            }
        }
        self.menu.error = None;
        self.dirty = true;
    }

    pub(super) fn window_event(&mut self, window: &Window, event: WindowEvent) -> Result<()> {
        match event {
            WindowEvent::Resized(size) => {
                if let Some(overlay) = &mut self.overlay {
                    overlay.resize(size.width, size.height);
                }
                self.dirty = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = Some((position.x, position.y));
            }
            WindowEvent::CursorLeft { .. } => self.cursor = None,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if let Some((x, y)) = self.cursor {
                    self.click(x, y);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(position) => (position.y / 40.0) as f32,
                };
                if lines != 0.0 {
                    self.menu.focus = Focus::Aircraft;
                    self.menu.move_selection(if lines > 0.0 { -1 } else { 1 });
                    self.dirty = true;
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.shift = modifiers.state().shift_key();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && let Some(input) = keyboard_input(&event, self.shift)
                {
                    let action = self.menu.input(input);
                    self.act(action);
                }
            }
            WindowEvent::RedrawRequested => self.redraw(window)?,
            _ => {}
        }
        Ok(())
    }

    fn redraw(&mut self, window: &Window) -> Result<()> {
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let (image, hits) = draw_menu(
            &mut self.menu,
            self.font.as_ref(),
            self.bold.as_ref(),
            size.width,
            size.height,
        );
        self.hits = hits;
        let Some(overlay) = &mut self.overlay else {
            return Ok(());
        };
        let (screenshot, limit) = self.arguments.as_ref().map_or((None, None), |arguments| {
            let screenshot = if arguments
                .frames
                .map_or(self.frames == 0, |limit| self.frames == limit - 1)
            {
                arguments.screenshot.clone()
            } else {
                None
            };
            (screenshot, arguments.frames)
        });
        if overlay.present(
            image.width(),
            image.height(),
            image.as_raw(),
            screenshot.as_deref(),
        )? {
            self.frames += 1;
            self.dirty = false;
            if limit.is_some_and(|limit| self.frames >= limit) {
                self.outcome = Some(Outcome::Quit);
            }
        }
        Ok(())
    }
}

fn keyboard_input(event: &KeyEvent, shift: bool) -> Option<Input> {
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => Some(Input::Escape),
        Key::Named(NamedKey::Enter) => Some(Input::Enter),
        Key::Named(NamedKey::Tab) => Some(Input::Tab { shift }),
        Key::Named(NamedKey::ArrowUp) => Some(Input::Up),
        Key::Named(NamedKey::ArrowDown) => Some(Input::Down),
        Key::Named(NamedKey::ArrowLeft) => Some(Input::Left),
        Key::Named(NamedKey::ArrowRight) => Some(Input::Right),
        Key::Named(NamedKey::Backspace) => Some(Input::Backspace),
        Key::Character(text) => text.chars().next().map(Input::Char),
        _ => None,
    }
}

fn draw_menu(
    menu: &mut Menu,
    font: Option<&FontArc>,
    bold: Option<&FontArc>,
    width: u32,
    height: u32,
) -> (RgbaImage, Vec<Hit>) {
    let scale = (height as f32 / 800.0).clamp(0.65, 1.5);
    let mut painter = Painter {
        image: RgbaImage::from_pixel(width, height, BG),
        font,
        bold,
        scale,
        hits: Vec::new(),
    };
    fill(
        &mut painter.image,
        [0.0, 0.0, width as f32, 92.0 * scale],
        Rgba([13, 26, 46, 255]),
    );
    let margin = (width as f32 * 0.06).clamp(24.0, 96.0);
    let content = width as f32 - margin * 2.0;
    painter.text_bold("openESP", margin, 22.0 * scale, 40.0 * scale, TEXT, content);
    painter.text(
        "Free flight",
        margin + 190.0 * scale,
        38.0 * scale,
        20.0 * scale,
        MUTED,
        content - 190.0 * scale,
    );

    let panel = [
        margin,
        112.0 * scale,
        content,
        height as f32 - 132.0 * scale,
    ];
    fill(&mut painter.image, panel, PANEL);
    border(&mut painter.image, panel, Rgba([36, 56, 86, 255]), 1.0);
    let inner = panel[0] + 24.0 * scale;
    let inner_width = panel[2] - 48.0 * scale;
    let mut y = panel[1] + 18.0 * scale;
    let row = 66.0 * scale;

    painter.field(
        [inner, y, inner_width, row],
        "Simulator",
        &menu.installs[menu.install].label.clone(),
        Focus::Install,
        menu.focus == Focus::Install,
        true,
    );
    y += row + 6.0 * scale;

    let filter_label = if menu.filter.is_empty() {
        "Aircraft (type to filter)".to_string()
    } else {
        format!("Aircraft, filter: {}", menu.filter)
    };
    painter.text(&filter_label, inner, y, 15.0 * scale, MUTED, inner_width);
    y += 22.0 * scale;
    let list_height = (panel[1] + panel[3] - y - 4.0 * row - 92.0 * scale).max(90.0 * scale);
    let list = [inner, y, inner_width, list_height];
    fill(&mut painter.image, list, FIELD);
    border(
        &mut painter.image,
        list,
        if menu.focus == Focus::Aircraft {
            ACCENT
        } else {
            Rgba([44, 63, 92, 255])
        },
        if menu.focus == Focus::Aircraft {
            2.0
        } else {
            1.0
        },
    );
    painter.hits.push(Hit {
        rect: list,
        target: HitTarget::Focus(Focus::Aircraft),
    });
    let filtered = menu.filtered();
    let row_height = 30.0 * scale;
    let visible = ((list_height - 8.0 * scale) / row_height).floor().max(1.0) as usize;
    if let Some(selected) = menu.selected
        && let Some(position) = filtered.iter().position(|&index| index == selected)
    {
        if position < menu.scroll {
            menu.scroll = position;
        } else if position >= menu.scroll + visible {
            menu.scroll = position + 1 - visible;
        }
    }
    menu.scroll = menu.scroll.min(filtered.len().saturating_sub(visible));
    if filtered.is_empty() {
        painter.text(
            if menu.aircraft.is_empty() {
                "No aircraft found. Check the simulator install above."
            } else {
                "No aircraft matches the filter."
            },
            list[0] + 12.0 * scale,
            list[1] + 10.0 * scale,
            17.0 * scale,
            MUTED,
            list[2] - 24.0 * scale,
        );
    }
    for (slot, &index) in filtered.iter().skip(menu.scroll).take(visible).enumerate() {
        let entry = &menu.aircraft[index];
        let rect = [
            list[0] + 4.0 * scale,
            list[1] + 4.0 * scale + slot as f32 * row_height,
            list[2] - 8.0 * scale,
            row_height - 2.0 * scale,
        ];
        if menu.selected == Some(index) {
            fill(&mut painter.image, rect, ACCENT);
        }
        if menu.selected == Some(index) {
            painter.text_bold(
                entry.title(),
                rect[0] + 10.0 * scale,
                rect[1] + 5.0 * scale,
                17.0 * scale,
                TEXT,
                rect[2] * 0.72,
            );
        } else {
            painter.text(
                entry.title(),
                rect[0] + 10.0 * scale,
                rect[1] + 5.0 * scale,
                17.0 * scale,
                TEXT,
                rect[2] * 0.72,
            );
        }
        painter.text(
            &format!("{} / {}", entry.category, entry.folder),
            rect[0] + rect[2] * 0.74,
            rect[1] + 6.0 * scale,
            14.0 * scale,
            if menu.selected == Some(index) {
                TEXT
            } else {
                MUTED
            },
            rect[2] * 0.25,
        );
        painter.hits.push(Hit {
            rect,
            target: HitTarget::Aircraft(index),
        });
    }
    y += list_height + 12.0 * scale;

    let variant_label = menu.entry().map_or_else(
        || "No variant".to_string(),
        |entry| {
            format!(
                "{} of {}: {}",
                menu.variant + 1,
                entry.variants.len(),
                entry.variants[menu.variant].title
            )
        },
    );
    painter.field(
        [inner, y, inner_width, row],
        "Variant (left and right arrows)",
        &variant_label,
        Focus::Variant,
        menu.focus == Focus::Variant,
        true,
    );
    y += row + 6.0 * scale;

    let half = (inner_width - 16.0 * scale) / 2.0;
    let airport_value = if menu.airport.is_empty() {
        "blank for local test area".to_string()
    } else {
        menu.airport.clone()
    };
    painter.field(
        [inner, y, half, row],
        "Airport ICAO",
        &airport_value,
        Focus::Airport,
        menu.focus == Focus::Airport,
        false,
    );
    let start_value = if menu.start.is_empty() {
        "blank, airborne".to_string()
    } else {
        menu.start.clone()
    };
    painter.field(
        [inner + half + 16.0 * scale, y, half, row],
        "Start: runway 25R or parking P2",
        &start_value,
        Focus::Start,
        menu.focus == Focus::Start,
        false,
    );
    y += row + 6.0 * scale;

    painter.field(
        [inner, y, half, row],
        "Weather",
        &menu.weather[menu.weather_index].label.clone(),
        Focus::Weather,
        menu.focus == Focus::Weather,
        true,
    );
    painter.field(
        [inner + half + 16.0 * scale, y, half, row],
        "Time of day",
        &menu.times[menu.time_index].label.clone(),
        Focus::Time,
        menu.focus == Focus::Time,
        true,
    );
    y += row + 10.0 * scale;

    if let Some(error) = &menu.error.clone() {
        painter.text_bold(error, inner, y, 16.0 * scale, ERROR, inner_width);
    } else {
        painter.text(
            "Tab moves, arrows choose, type to filter or enter codes, Enter flies, Esc quits",
            inner,
            y,
            15.0 * scale,
            MUTED,
            inner_width,
        );
    }
    y += 28.0 * scale;
    painter.text(
        &menu.summary(),
        inner,
        y + 8.0 * scale,
        16.0 * scale,
        TEXT,
        inner_width - 190.0 * scale,
    );
    let button = [
        inner + inner_width - 170.0 * scale,
        y,
        170.0 * scale,
        44.0 * scale,
    ];
    fill(
        &mut painter.image,
        button,
        if menu.focus == Focus::Fly {
            Rgba([74, 154, 245, 255])
        } else {
            ACCENT
        },
    );
    painter.text_bold(
        "Fly now",
        button[0] + 42.0 * scale,
        button[1] + 10.0 * scale,
        20.0 * scale,
        TEXT,
        120.0 * scale,
    );
    painter.hits.push(Hit {
        rect: button,
        target: HitTarget::Fly,
    });
    (painter.image, painter.hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn write_aircraft(root: &Path, category: &str, folder: &str, config: &str) {
        let directory = root.join("SimObjects").join(category).join(folder);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("aircraft.cfg"), config).unwrap();
    }

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        write_aircraft(
            root.path(),
            "Airplanes",
            "C172",
            "[fltsim.1]\ntitle=Cessna Skyhawk IFR\n[fltsim.0]\ntitle=Cessna Skyhawk\n[General]\ncategory=airplane\n",
        );
        write_aircraft(
            root.path(),
            "Airplanes",
            "B738",
            "[fltsim.0]\ntitle=Boeing 737-800\n",
        );
        let heli = root.path().join("SimObjects/Rotorcraft/R22");
        std::fs::create_dir_all(&heli).unwrap();
        std::fs::write(heli.join("sim.cfg"), "[fltsim.0]\ntitle=Robinson R22\n").unwrap();
        write_aircraft(root.path(), "Airplanes", "NoVariants", "[General]\n");
        std::fs::create_dir_all(root.path().join("SimObjects/Airplanes/Broken")).unwrap();
        root
    }

    fn make_menu(root: &Path, extra: &[&str]) -> Menu {
        let mut args = vec!["openesp", "--fsx-root", root.to_str().unwrap()];
        args.extend(extra);
        let arguments = Arguments::try_parse_from(args).unwrap();
        Menu::new(&arguments)
    }

    #[test]
    fn discovers_aircraft_and_variants_from_simobjects() {
        let root = fixture();
        let entries = discover_aircraft(root.path());
        let titles: Vec<_> = entries.iter().map(|entry| entry.title()).collect();
        assert_eq!(titles, ["Boeing 737-800", "Cessna Skyhawk", "Robinson R22"]);
        let cessna = &entries[1];
        assert_eq!(cessna.category, "Airplanes");
        assert_eq!(
            cessna
                .variants
                .iter()
                .map(|variant| (variant.index, variant.title.as_str()))
                .collect::<Vec<_>>(),
            [(0, "Cessna Skyhawk"), (1, "Cessna Skyhawk IFR")]
        );
        assert!(discover_aircraft(&root.path().join("missing")).is_empty());
    }

    #[test]
    fn reads_windows_1252_titles_and_missing_titles() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("SimObjects/Airplanes/Cafe");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("Aircraft.CFG"),
            b"[fltsim.0]\ntitle=Caf\xe9 Racer\n[fltsim.2]\n",
        )
        .unwrap();
        let entries = discover_aircraft(root.path());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].variants[0].title, "Café Racer");
        assert_eq!(entries[0].variants[1].title, "Cafe (2)");
    }

    #[test]
    fn filter_and_navigation_select_aircraft() {
        let root = fixture();
        let mut menu = make_menu(root.path(), &[]);
        assert_eq!(menu.entry().unwrap().title(), "Boeing 737-800");
        menu.input(Input::Down);
        assert_eq!(menu.entry().unwrap().title(), "Cessna Skyhawk");
        menu.input(Input::Down);
        menu.input(Input::Down);
        assert_eq!(menu.entry().unwrap().title(), "Robinson R22");
        for character in "cessna".chars() {
            menu.input(Input::Char(character));
        }
        assert_eq!(menu.filtered().len(), 1);
        assert_eq!(menu.entry().unwrap().folder, "C172");
        menu.input(Input::Backspace);
        menu.input(Input::Backspace);
        menu.input(Input::Backspace);
        menu.input(Input::Backspace);
        menu.input(Input::Backspace);
        menu.input(Input::Backspace);
        assert_eq!(menu.filtered().len(), 3);
        for character in "zzz".chars() {
            menu.input(Input::Char(character));
        }
        assert_eq!(menu.input(Input::Enter), Action::None);
        assert!(menu.error.as_deref().unwrap().contains("filter"));
        assert_eq!(menu.input(Input::Escape), Action::Quit);
    }

    #[test]
    fn tab_cycles_focus_and_arrows_cycle_choices() {
        let root = fixture();
        let mut menu = make_menu(root.path(), &[]);
        assert_eq!(menu.focus, Focus::Aircraft);
        menu.input(Input::Tab { shift: false });
        assert_eq!(menu.focus, Focus::Variant);
        menu.input(Input::Tab { shift: true });
        assert_eq!(menu.focus, Focus::Aircraft);
        menu.input(Input::Down);
        menu.input(Input::Tab { shift: false });
        menu.input(Input::Right);
        assert_eq!(menu.variant, 1);
        menu.input(Input::Right);
        assert_eq!(menu.variant, 0);
        menu.input(Input::Left);
        assert_eq!(menu.variant, 1);
    }

    #[test]
    fn apply_maps_choices_onto_arguments() {
        let root = fixture();
        let mut menu = make_menu(root.path(), &[]);
        menu.input(Input::Down);
        menu.focus = Focus::Variant;
        menu.input(Input::Right);
        menu.focus = Focus::Airport;
        for character in "klax".chars() {
            menu.input(Input::Char(character));
        }
        menu.focus = Focus::Start;
        for character in "6l".chars() {
            menu.input(Input::Char(character));
        }
        menu.focus = Focus::Weather;
        menu.input(Input::Right);
        menu.focus = Focus::Time;
        menu.input(Input::Right);
        assert_eq!(menu.input(Input::Enter), Action::Start);
        let mut arguments =
            Arguments::try_parse_from(["openesp", "--heading", "90", "--airspeed", "80"]).unwrap();
        menu.apply(&mut arguments);
        assert!(arguments.aircraft.unwrap().ends_with("C172"));
        assert_eq!(arguments.variant, 1);
        assert_eq!(arguments.fsx_root.as_deref(), Some(root.path()));
        assert_eq!(arguments.airport.as_deref(), Some("KLAX"));
        assert_eq!(arguments.runway.as_deref(), Some("06L"));
        assert_eq!(arguments.parking, None);
        assert!(arguments.live_weather);
        assert!(arguments.engines_running);
        assert_eq!(arguments.heading, None);
        assert_eq!(arguments.utc_time, Some(6.0 * 3600.0));
    }

    #[test]
    fn apply_parking_and_airborne_defaults() {
        let root = fixture();
        let menu = make_menu(root.path(), &["--airport", "EGLL", "--parking", "2"]);
        assert_eq!(menu.airport, "EGLL");
        assert_eq!(menu.start, "P2");
        let mut arguments = Arguments::try_parse_from(["openesp"]).unwrap();
        menu.apply(&mut arguments);
        assert_eq!(arguments.parking, Some(2));
        assert_eq!(arguments.airspeed, None);

        let mut menu = make_menu(root.path(), &[]);
        menu.focus = Focus::Weather;
        menu.input(Input::Right);
        menu.input(Input::Right);
        let mut arguments = Arguments::try_parse_from(["openesp"]).unwrap();
        menu.apply(&mut arguments);
        assert_eq!(arguments.airspeed, Some(80.0));
        assert!(arguments.engines_running);
        assert_eq!(arguments.wind_direction, 270.0);
        assert_eq!(arguments.wind_speed, 12.0);
        assert!(!arguments.live_weather);
    }

    #[test]
    fn validation_rejects_incomplete_choices() {
        let root = fixture();
        let mut menu = make_menu(root.path(), &[]);
        menu.focus = Focus::Weather;
        menu.input(Input::Right);
        assert_eq!(menu.input(Input::Enter), Action::None);
        assert!(menu.error.as_deref().unwrap().contains("live METAR"));
        menu.focus = Focus::Airport;
        for character in "KL".chars() {
            menu.input(Input::Char(character));
        }
        assert_eq!(menu.input(Input::Enter), Action::None);
        assert!(menu.error.as_deref().unwrap().contains("ICAO"));
        menu.input(Input::Char('A'));
        menu.input(Input::Char('X'));
        menu.focus = Focus::Start;
        for character in "99".chars() {
            menu.input(Input::Char(character));
        }
        assert_eq!(menu.input(Input::Enter), Action::None);
        assert!(menu.error.as_deref().unwrap().contains("runway"));
        assert_eq!(
            parse_start("p12").unwrap().unwrap().0,
            StartPosition::Parking(12)
        );
        assert_eq!(parse_start(" 6 ").unwrap().unwrap().1, "06");
        assert!(parse_start("P").is_err());
        assert!(parse_start("37").is_err());
    }

    #[test]
    fn install_cycle_rediscover_aircraft() {
        let first = fixture();
        let second = tempfile::tempdir().unwrap();
        write_aircraft(
            second.path(),
            "Airplanes",
            "Cub",
            "[fltsim.0]\ntitle=Piper Cub\n",
        );
        let arguments = Arguments::try_parse_from(["openesp"]).unwrap();
        let mut menu = Menu::with_installs(
            vec![
                InstallChoice {
                    label: "first".into(),
                    root: Some(first.path().to_path_buf()),
                },
                InstallChoice {
                    label: "second".into(),
                    root: Some(second.path().to_path_buf()),
                },
            ],
            &arguments,
        );
        assert_eq!(menu.aircraft.len(), 3);
        menu.focus = Focus::Install;
        menu.input(Input::Right);
        assert_eq!(menu.aircraft.len(), 1);
        assert_eq!(menu.entry().unwrap().title(), "Piper Cub");
        menu.input(Input::Right);
        assert_eq!(menu.aircraft.len(), 3);
    }

    #[test]
    fn flag_defaults_are_preselected() {
        let root = fixture();
        let menu = make_menu(
            root.path(),
            &[
                "--airport",
                "KLAX",
                "--runway",
                "25R",
                "--live-weather",
                "--utc-time",
                "07:05",
                "--variant",
                "1",
            ],
        );
        assert_eq!(menu.start, "25R");
        assert_eq!(menu.weather[menu.weather_index].value, WeatherKind::Live);
        assert_eq!(menu.times[menu.time_index].value, Some(25_500.0));
        assert_eq!(menu.variant, 0);
    }

    #[test]
    #[ignore = "writes the menu image to OPENESP_LAUNCHER_PNG for inspection"]
    fn writes_menu_png_for_inspection() {
        let path = std::env::var_os("OPENESP_LAUNCHER_PNG").unwrap();
        let root = fixture();
        let mut menu = make_menu(root.path(), &["--airport", "KLAX", "--runway", "25R"]);
        menu.input(Input::Down);
        let (font, bold) = load_fonts();
        let (image, _) = draw_menu(&mut menu, font.as_ref(), bold.as_ref(), 1280, 800);
        image.save(path).unwrap();
    }

    #[test]
    fn draws_menu_image_with_hits() {
        let root = fixture();
        let mut menu = make_menu(root.path(), &["--airport", "KLAX"]);
        let (font, bold) = load_fonts();
        let (image, hits) = draw_menu(&mut menu, font.as_ref(), bold.as_ref(), 1280, 800);
        assert_eq!(image.dimensions(), (1280, 800));
        let accent = image.pixels().filter(|pixel| **pixel == ACCENT).count();
        let background = image.pixels().filter(|pixel| **pixel == BG).count();
        assert!(accent > 5_000, "accent pixels: {accent}");
        assert!(background > 10_000 && background < 900_000);
        assert!(hits.iter().any(|hit| matches!(hit.target, HitTarget::Fly)));
        assert_eq!(
            hits.iter()
                .filter(|hit| matches!(hit.target, HitTarget::Aircraft(_)))
                .count(),
            3
        );
        if font.is_some() {
            let bright = image
                .pixels()
                .filter(|pixel| pixel[0] > 200 && pixel[1] > 200 && pixel[2] > 200)
                .count();
            assert!(bright > 500, "text pixels: {bright}");
        }
        let (small, _) = draw_menu(&mut menu, font.as_ref(), bold.as_ref(), 640, 400);
        assert_eq!(small.dimensions(), (640, 400));
    }
}
