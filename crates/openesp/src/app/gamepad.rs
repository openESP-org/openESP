//! gilrs adapter: every connected stick, yoke, pedal set and
//! throttle quadrant at once, mapped through `controls` profiles.
//!
//! gilrs names eight axes and nineteen buttons per device through
//! its SDL mapping database. Axes and buttons it cannot name still
//! arrive as events with a platform code; those are kept as
//! `raw:<code>` so extra quadrant levers and toe brakes stay
//! assignable in the config. Raw codes are platform specific, so a
//! raw binding written on Windows will not match on Linux.

use super::controls::{AxisId, ButtonId, Config, DeviceSnapshot, Mapper, Output};
use gilrs::{Axis, Button, EventType, Gilrs};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

pub(super) struct Gamepad {
    gilrs: Option<Gilrs>,
    config: Config,
    mapper: Mapper,
    aircraft: Option<String>,
    raw_axes: HashMap<(usize, u32), f64>,
    raw_buttons: HashMap<(usize, u32), bool>,
    reported: HashSet<String>,
    last_poll: Instant,
}

pub(super) struct Input {
    pub events: Vec<(&'static str, f64)>,
    pub left_brake: bool,
    pub right_brake: bool,
}

impl From<Output> for Input {
    fn from(output: Output) -> Self {
        Self {
            events: output.events,
            left_brake: output.left_brake,
            right_brake: output.right_brake,
        }
    }
}

fn axis_id(axis: Axis) -> Option<AxisId> {
    Some(match axis {
        Axis::LeftStickX => AxisId::LeftStickX,
        Axis::LeftStickY => AxisId::LeftStickY,
        Axis::LeftZ => AxisId::LeftZ,
        Axis::RightStickX => AxisId::RightStickX,
        Axis::RightStickY => AxisId::RightStickY,
        Axis::RightZ => AxisId::RightZ,
        Axis::DPadX => AxisId::DPadX,
        Axis::DPadY => AxisId::DPadY,
        Axis::Unknown => return None,
    })
}

fn button_id(button: Button) -> Option<ButtonId> {
    Some(match button {
        Button::South => ButtonId::South,
        Button::East => ButtonId::East,
        Button::North => ButtonId::North,
        Button::West => ButtonId::West,
        Button::C => ButtonId::C,
        Button::Z => ButtonId::Z,
        Button::LeftTrigger => ButtonId::LeftTrigger,
        Button::LeftTrigger2 => ButtonId::LeftTrigger2,
        Button::RightTrigger => ButtonId::RightTrigger,
        Button::RightTrigger2 => ButtonId::RightTrigger2,
        Button::Select => ButtonId::Select,
        Button::Start => ButtonId::Start,
        Button::Mode => ButtonId::Mode,
        Button::LeftThumb => ButtonId::LeftThumb,
        Button::RightThumb => ButtonId::RightThumb,
        Button::DPadUp => ButtonId::HatUp,
        Button::DPadDown => ButtonId::HatDown,
        Button::DPadLeft => ButtonId::HatLeft,
        Button::DPadRight => ButtonId::HatRight,
        Button::Unknown => return None,
    })
}

/// Where the controls file lives unless `--controls` says otherwise:
/// `%APPDATA%\openESP\controls.cfg` on Windows,
/// `~/Library/Application Support/openESP/controls.cfg` on macOS,
/// `$XDG_CONFIG_HOME/openesp/controls.cfg` or
/// `~/.config/openesp/controls.cfg` elsewhere.
pub(super) fn default_config_path() -> Option<PathBuf> {
    default_config_path_for(std::env::consts::OS, |name| std::env::var_os(name))
}

fn default_config_path_for(
    os: &str,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = match os {
        "windows" => get("APPDATA")
            .map(PathBuf::from)
            .or_else(|| get("USERPROFILE").map(|home| PathBuf::from(home).join("AppData/Roaming")))?
            .join("openESP"),
        "macos" => PathBuf::from(get("HOME")?).join("Library/Application Support/openESP"),
        _ => match get("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
            Some(config) => PathBuf::from(config).join("openesp"),
            None => PathBuf::from(get("HOME")?).join(".config/openesp"),
        },
    };
    Some(base.join("controls.cfg"))
}

/// Load the config if it exists, otherwise write the generic
/// profile there so it can be edited. Any failure falls back to
/// the generic profile in memory and says so.
fn load_config(path: Option<PathBuf>) -> Config {
    let Some(path) = path else {
        return Config::generic();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => match Config::parse(&text) {
            Ok(config) => {
                eprintln!("controls: loaded {}", path.display());
                config
            }
            Err(error) => {
                eprintln!(
                    "controls: {} is invalid ({error}); using generic profile",
                    path.display()
                );
                Config::generic()
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let config = Config::generic();
            let written = path
                .parent()
                .map(std::fs::create_dir_all)
                .transpose()
                .and_then(|_| std::fs::write(&path, config.to_config()));
            match written {
                Ok(()) => eprintln!(
                    "controls: wrote generic profile to {}; edit it to assign axes and buttons",
                    path.display()
                ),
                Err(error) => eprintln!(
                    "controls: cannot write {} ({error}); using generic profile",
                    path.display()
                ),
            }
            config
        }
        Err(error) => {
            eprintln!(
                "controls: cannot read {} ({error}); using generic profile",
                path.display()
            );
            Config::generic()
        }
    }
}

impl Gamepad {
    pub(super) fn new(config_path: Option<PathBuf>) -> Self {
        let gilrs = match Gilrs::new() {
            Ok(gilrs) => Some(gilrs),
            Err(error) => {
                eprintln!("gamepad input unavailable: {error}");
                None
            }
        };
        let config = load_config(config_path);
        let mapper = Mapper::new(config.profile_for(None));
        Self {
            gilrs,
            config,
            mapper,
            aircraft: None,
            raw_axes: HashMap::new(),
            raw_buttons: HashMap::new(),
            reported: HashSet::new(),
            last_poll: Instant::now(),
        }
    }

    /// Select the per-aircraft profile once the aircraft title is
    /// known. Bindings not overridden fall back to `[default]`.
    pub(super) fn set_aircraft(&mut self, title: &str) {
        if self.aircraft.as_deref() == Some(title) {
            return;
        }
        self.aircraft = Some(title.to_string());
        self.mapper
            .set_profile(self.config.profile_for(Some(title)));
        eprintln!("controls: profile for {title}");
    }

    pub(super) fn poll(&mut self) -> Input {
        let now = Instant::now();
        let dt = (now - self.last_poll).as_secs_f64().min(0.25);
        self.last_poll = now;
        let Some(gilrs) = &mut self.gilrs else {
            return Output::default().into();
        };
        while let Some(event) = gilrs.next_event() {
            let id = usize::from(event.id);
            match event.event {
                EventType::AxisChanged(Axis::Unknown, value, code) => {
                    self.raw_axes
                        .insert((id, code.into_u32()), f64::from(value));
                }
                EventType::ButtonPressed(Button::Unknown, code)
                | EventType::ButtonRepeated(Button::Unknown, code) => {
                    self.raw_buttons.insert((id, code.into_u32()), true);
                }
                EventType::ButtonReleased(Button::Unknown, code) => {
                    self.raw_buttons.insert((id, code.into_u32()), false);
                }
                EventType::ButtonChanged(Button::Unknown, value, code) => {
                    self.raw_buttons.insert((id, code.into_u32()), value > 0.5);
                }
                EventType::Disconnected => {
                    self.raw_axes.retain(|(device, _), _| *device != id);
                    self.raw_buttons.retain(|(device, _), _| *device != id);
                }
                _ => {}
            }
        }
        let mut devices = Vec::new();
        for (id, pad) in gilrs.gamepads() {
            if !pad.is_connected() {
                continue;
            }
            let name = pad.name().to_string();
            if self.reported.insert(name.clone()) {
                let ids = match (pad.vendor_id(), pad.product_id()) {
                    (Some(vendor), Some(product)) => format!(" {vendor:04x}:{product:04x}"),
                    _ => String::new(),
                };
                eprintln!(
                    "controls: connected {name}{ids} (force feedback {})",
                    if pad.is_ff_supported() {
                        "supported by device, not driven yet"
                    } else {
                        "not supported"
                    }
                );
            }
            let mut snapshot = DeviceSnapshot {
                name,
                vendor: pad.vendor_id(),
                product: pad.product_id(),
                ..DeviceSnapshot::default()
            };
            for gilrs_axis in [
                Axis::LeftStickX,
                Axis::LeftStickY,
                Axis::LeftZ,
                Axis::RightStickX,
                Axis::RightStickY,
                Axis::RightZ,
                Axis::DPadX,
                Axis::DPadY,
            ] {
                // Only report axes the device actually has, so a
                // quadrant without a right stick does not dispatch
                // a centred rudder over the pedals.
                if pad.axis_data(gilrs_axis).is_some()
                    && let Some(axis) = axis_id(gilrs_axis)
                {
                    snapshot.axes.insert(axis, f64::from(pad.value(gilrs_axis)));
                }
            }
            for gilrs_button in [
                Button::South,
                Button::East,
                Button::North,
                Button::West,
                Button::C,
                Button::Z,
                Button::LeftTrigger,
                Button::LeftTrigger2,
                Button::RightTrigger,
                Button::RightTrigger2,
                Button::Select,
                Button::Start,
                Button::Mode,
                Button::LeftThumb,
                Button::RightThumb,
                Button::DPadUp,
                Button::DPadDown,
                Button::DPadLeft,
                Button::DPadRight,
            ] {
                if pad.button_data(gilrs_button).is_some()
                    && let Some(button) = button_id(gilrs_button)
                {
                    snapshot
                        .buttons
                        .insert(button, pad.is_pressed(gilrs_button));
                }
            }
            // Hats that report as axes instead of buttons.
            if let Some(&x) = snapshot.axes.get(&AxisId::DPadX) {
                snapshot.buttons.insert(ButtonId::HatLeft, x < -0.5);
                snapshot.buttons.insert(ButtonId::HatRight, x > 0.5);
            }
            if let Some(&y) = snapshot.axes.get(&AxisId::DPadY) {
                snapshot.buttons.insert(ButtonId::HatUp, y < -0.5);
                snapshot.buttons.insert(ButtonId::HatDown, y > 0.5);
            }
            let index = usize::from(id);
            for (&(device, code), &value) in &self.raw_axes {
                if device == index {
                    snapshot.axes.insert(AxisId::Raw(code), value);
                }
            }
            for (&(device, code), &held) in &self.raw_buttons {
                if device == index {
                    snapshot.buttons.insert(ButtonId::Raw(code), held);
                }
            }
            devices.push(snapshot);
        }
        self.mapper.update(&devices, dt).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_follows_platform_conventions() {
        let env = |pairs: &[(&str, &str)]| {
            let pairs: Vec<_> = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            }
        };
        assert_eq!(
            default_config_path_for(
                "windows",
                env(&[("APPDATA", "C:\\Users\\u\\AppData\\Roaming")])
            ),
            Some(PathBuf::from(
                "C:\\Users\\u\\AppData\\Roaming/openESP/controls.cfg"
            ))
        );
        assert_eq!(
            default_config_path_for("linux", env(&[("HOME", "/home/u")])),
            Some(PathBuf::from("/home/u/.config/openesp/controls.cfg"))
        );
        assert_eq!(
            default_config_path_for(
                "linux",
                env(&[("XDG_CONFIG_HOME", "/tmp/cfg"), ("HOME", "/home/u")])
            ),
            Some(PathBuf::from("/tmp/cfg/openesp/controls.cfg"))
        );
        assert_eq!(default_config_path_for("linux", env(&[])), None);
    }

    #[test]
    fn missing_config_writes_generic_and_invalid_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/controls.cfg");
        let config = load_config(Some(path.clone()));
        assert_eq!(config, Config::generic());
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(Config::parse(&text).unwrap(), Config::generic());
        std::fs::write(&path, "[default]\naxis * nope aileron\n").unwrap();
        assert_eq!(load_config(Some(path)), Config::generic());
        assert_eq!(load_config(None), Config::generic());
    }
}
