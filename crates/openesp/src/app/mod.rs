use anyhow::{Context, Result, ensure};
use clap::Parser;
use esp_assets::{Aircraft, gauge::MouseEvent};
use esp_physics::time::{Clock, STEP, SimTime};
use esp_render::{Camera, Renderer};
use esp_script::{Host, Reference, Value};
use esp_sim::variables::Variables;
use esp_sim::{animation::ModelState, interaction, picking};
use glam::{DVec3, Mat4, Vec3};
use std::{
    collections::HashSet,
    sync::{Arc, mpsc},
    time::Instant,
};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};

use crate::cli::Arguments;
#[cfg(test)]
use crate::cli::{parse_event, parse_utc_time};
use crate::{flight::Flight, navigation, scenery, speed_limits::SpeedLimits, vor, weather};

type LiveWeatherReceiver = mpsc::Receiver<
    anyhow::Result<(
        Vec<esp_weather::StationObservation>,
        Option<esp_weather::aloft::WindProfile>,
        Option<esp_weather::model::ModelWeather>,
        Option<esp_weather::taf::Taf>,
    )>,
>;

type LoadedAircraft = (
    Aircraft,
    Option<(Flight, SpeedLimits)>,
    Option<audio::Prepared>,
    Option<esp_assets::effects::LightEffects>,
);

struct App {
    arguments: Arguments,
    loaded: mpsc::Receiver<Result<LoadedAircraft>>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    terrain_stream: Option<terrain::Stream>,
    terrain_mesh: Option<Arc<esp_terrain::mesh::Mesh>>,
    autogen_stream: Option<autogen::Stream>,
    aircraft: Option<Aircraft>,
    instruments: Option<instruments::Instruments>,
    flight: Option<Flight>,
    audio: Option<audio::Runtime>,
    speed_limits: Option<SpeedLimits>,
    exterior_state: Option<ModelState>,
    interior_state: Option<ModelState>,
    variables: Variables,
    simconnect: Option<esp_simconnect::Hub>,
    simconnect_facilities: Vec<esp_simconnect::Facility>,
    simconnect_camera: esp_simconnect::CameraOffset,
    simconnect_facilities_scan: Option<mpsc::Receiver<Vec<esp_simconnect::Facility>>>,
    simconnect_facilities_centre: Option<(f64, f64)>,
    simconnect_overlay: simconnect_overlay::Painter,
    simconnect_ai: ai::AiTraffic,
    // Held for their Drop: stop external apps, restore registry.
    _external_apps: Option<esp_simconnect::Launcher>,
    _simconnect_registry: Option<esp_simconnect::RegistryPort>,
    simconnect_open_menu: Option<u32>,
    live_weather: Option<LiveWeatherReceiver>,
    weather_position: Option<Arc<std::sync::Mutex<(f64, f64)>>>,
    weather_stations: Vec<esp_weather::StationObservation>,
    weather_model: Option<esp_weather::model::ModelWeather>,
    weather_taf: Option<esp_weather::taf::Taf>,
    weather_applied_at: Option<(f64, f64)>,
    cloud_drift: esp_weather::CloudDrift,
    clock: Clock,
    sim_time: SimTime,
    door_open: bool,
    reported_diagnostics: HashSet<String>,
    camera: Camera,
    keys: HashSet<KeyCode>,
    keyboard_axes: [f64; 3],
    gamepad: gamepad::Gamepad,
    braking: [bool; 2],
    mouse_look: bool,
    cursor: Option<(f64, f64)>,
    pressed_panel: Option<(String, Vec<usize>, [f64; 2])>,
    pressed_model: Option<usize>,
    repeat_at: Option<Instant>,
    last_frame: Instant,
    frames: u64,
    script: Vec<script::Timed>,
    script_next: usize,
    script_time: f64,
    panel_window_image: Option<esp_assets::gauge::PanelImage>,
    error: Option<anyhow::Error>,
}

enum CockpitTarget {
    Model(usize),
    Panel(String, f64, f64),
}

impl App {
    fn apply_variable_overrides(&mut self) {
        for variable in &self.arguments.variables {
            self.variables.set(
                variable.category,
                &variable.name,
                Some(&variable.unit),
                Value::Number(variable.value),
            );
        }
    }

    fn run_script_actions(&mut self) -> Result<()> {
        while self
            .script
            .get(self.script_next)
            .is_some_and(|timed| timed.at <= self.script_time)
        {
            let timed = self.script[self.script_next].clone();
            self.script_next += 1;
            match timed.action {
                script::Action::Event { name, value } => {
                    eprintln!("script t={:.0} event {name}={value}", timed.at);
                    self.variables
                        .dispatch_event(&name, Value::Number(value))
                        .with_context(|| format!("script event {name}"))?;
                }
                script::Action::Click { x, y } => {
                    eprintln!("script t={:.0} click {x} {y}", timed.at);
                    let panel = self
                        .panel_window_image
                        .as_ref()
                        .context("script click needs --panel-window")?;
                    let areas = panel.visible_mouse_areas_at(x, y, &mut self.variables)?;
                    // A gauge click script error degrades that
                    // click, it must not kill the flight.
                    let handled = match panel.mouse_event(
                        MouseEvent::LeftSingle,
                        &areas,
                        [x, y],
                        &mut self.variables,
                    ) {
                        Ok(handled) => handled,
                        Err(error) => {
                            eprintln!("script click gauge error: {error:#}");
                            false
                        }
                    };
                    eprintln!(
                        "script click handled={handled} areas={} of {} at point, {} total",
                        areas.len(),
                        panel.mouse_areas_at(x, y).len(),
                        panel.mouse_areas.len()
                    );
                    for error in self.variables.dispatch_events() {
                        eprintln!("gauge event: {error}");
                    }
                }
                script::Action::Route(idents) => {
                    let refs: Vec<&str> = idents.iter().map(String::as_str).collect();
                    match self.variables.set_route(&refs) {
                        Ok(()) => eprintln!("script t={:.0} route {}", timed.at, idents.join(" ")),
                        Err(unknown) => {
                            eprintln!("script route unknown idents: {}", unknown.join(", "))
                        }
                    }
                }
                script::Action::DirectTo(ident) => match self.variables.direct_to(&ident) {
                    Ok(()) => eprintln!("script t={:.0} directto {ident}", timed.at),
                    Err(unknown) => eprintln!("script directto unknown ident: {unknown}"),
                },
                script::Action::Log => self.log_systems(timed.at),
            }
        }
        Ok(())
    }

    fn log_systems(&mut self, at: f64) {
        let read = |variables: &mut Variables, name: &str, unit: &str| -> f64 {
            variables
                .read(&Reference::new('A', name, Some(unit)))
                .ok()
                .and_then(|value| value.number().ok())
                .unwrap_or(f64::NAN)
        };
        let read_l = |variables: &mut Variables, name: &str| -> f64 {
            variables
                .read(&Reference::new('L', name, Some("number")))
                .ok()
                .and_then(|value| value.number().ok())
                .unwrap_or(f64::NAN)
        };
        let v = &mut self.variables;
        eprintln!(
            "systems t={at:.0} batt={:.0} mainV={:.1} avionicsV={:.1} apuRpm={:.0} apuGen={:.0} extPwr={:.0} \
             N1={:.1}/{:.1} N2={:.1}/{:.1} fuelGal={:.0} hydPsi={:.0} iasKt={:.0} altFt={:.0} hdg={:.0} \
             vsFpm={:.0} thr={:.0}/{:.0} apMaster={:.0} hdgHold={:.0} altHold={:.0} spdHold={:.0} athr={:.0} \
             gear={:.2} flaps={:.2} parkBrake={:.0} lights={:.0} \
             elecAc1={:.0} elecAcEss={:.0} elecDc1={:.0} elecDcEss={:.0} elecDcHot1={:.0} \
             bat1V={:.1} bat2V={:.1} apuN={:.0}",
            read(v, "ELECTRICAL MASTER BATTERY", "bool"),
            read(v, "ELECTRICAL MAIN BUS VOLTAGE", "volts"),
            read(v, "ELECTRICAL AVIONICS BUS VOLTAGE", "volts"),
            read(v, "APU PCT RPM", "percent"),
            read(v, "APU GENERATOR ACTIVE", "bool"),
            read(v, "EXTERNAL POWER ON:1", "bool"),
            read(v, "TURB ENG N1:1", "percent"),
            read(v, "TURB ENG N1:2", "percent"),
            read(v, "TURB ENG N2:1", "percent"),
            read(v, "TURB ENG N2:2", "percent"),
            read(v, "FUEL TOTAL QUANTITY", "gallons"),
            read(v, "HYDRAULIC PRESSURE:1", "psi"),
            read(v, "AIRSPEED INDICATED", "knots"),
            read(v, "INDICATED ALTITUDE", "feet"),
            read(v, "PLANE HEADING DEGREES MAGNETIC", "degrees"),
            read(v, "VERTICAL SPEED", "feet per minute"),
            read(v, "GENERAL ENG THROTTLE LEVER POSITION:1", "percent"),
            read(v, "GENERAL ENG THROTTLE LEVER POSITION:2", "percent"),
            read(v, "AUTOPILOT MASTER", "bool"),
            read(v, "AUTOPILOT HEADING LOCK", "bool"),
            read(v, "AUTOPILOT ALTITUDE LOCK", "bool"),
            read(v, "AUTOPILOT AIRSPEED HOLD", "bool"),
            read(v, "AUTOTHROTTLE ACTIVE", "bool"),
            read(v, "GEAR CENTER POSITION", "percent over 100"),
            read(v, "FLAPS HANDLE PERCENT", "percent over 100"),
            read(v, "BRAKE PARKING POSITION", "percent over 100"),
            read(v, "LIGHT STATES", "flags"),
            read_l(v, "A32NX_ELEC_AC_1_BUS_IS_POWERED"),
            read_l(v, "A32NX_ELEC_AC_ESS_BUS_IS_POWERED"),
            read_l(v, "A32NX_ELEC_DC_1_BUS_IS_POWERED"),
            read_l(v, "A32NX_ELEC_DC_ESS_BUS_IS_POWERED"),
            read_l(v, "A32NX_ELEC_DC_HOT_1_BUS_IS_POWERED"),
            read_l(v, "A32NX_ELEC_BAT_1_POTENTIAL"),
            read_l(v, "A32NX_ELEC_BAT_2_POTENTIAL"),
            read_l(v, "A32NX_APU_N"),
        );
        let text = |variables: &mut Variables, category, name: &str| -> String {
            match variables.read(&Reference::new(category, name, Some("string"))) {
                Ok(Value::Text(text)) => text,
                _ => String::new(),
            }
        };
        eprintln!(
            "gps t={at:.0} title={:?} waypoints={:.0} active={:.0} next={:?} dist_nm={:.1} bearing={:.0} ete_s={:.0} direct={:.0} legs={:.0} weather vis_m={:.0} rain={:.2} snow={:.2} wind_kt={:.0}",
            text(v, 'C', "fs9gps:FlightPlanTitle"),
            read(v, "GPS FLIGHT PLAN WP COUNT", "number"),
            read(v, "GPS FLIGHT PLAN WP INDEX", "number"),
            text(v, 'A', "GPS WP NEXT ID"),
            read(v, "GPS WP DISTANCE", "nmiles"),
            read(v, "GPS WP BEARING", "degrees"),
            read(v, "GPS WP ETE", "seconds"),
            read(v, "GPS IS DIRECTTO FLIGHTPLAN", "bool"),
            read(v, "OPENESP ROUTE LEG COUNT", "number"),
            read(v, "AMBIENT VISIBILITY", "meters"),
            read(v, "OPENESP PRECIPITATION RAIN", "number"),
            read(v, "OPENESP PRECIPITATION SNOW", "number"),
            read(v, "AMBIENT WIND VELOCITY", "knots"),
        );
    }

    fn reset_camera(&mut self) {
        if let Some(renderer) = &self.renderer {
            let rotation = glam::Quat::from_mat4(&renderer.aircraft_rotation);
            self.camera = if self.arguments.cockpit {
                Camera::looking_at(
                    renderer.cockpit_eye.unwrap_or(renderer.aircraft_origin),
                    renderer.cockpit_eye.unwrap_or(renderer.aircraft_origin) + DVec3::Z,
                )
            } else {
                let target = renderer.centre.as_dvec3();
                let mut camera = Camera::looking_at(
                    target + DVec3::new(-0.9, 0.4, 1.4) * f64::from(renderer.radius),
                    target,
                );
                camera.position =
                    renderer.aircraft_origin + (rotation.as_dquat() * camera.position);
                camera
            };
            self.camera.frame = rotation;
            if self.arguments.cockpit {
                // A pilot looks slightly down over the glareshield;
                // level pitch cuts the displays off the bottom.
                self.camera.pitch =
                    self.arguments.camera_pitch.unwrap_or(-10.0).to_radians() as f32;
            } else if let Some(pitch) = self.arguments.camera_pitch {
                self.camera.pitch = pitch.to_radians() as f32;
            }
            if let Some(yaw) = self.arguments.camera_yaw {
                self.camera.yaw += yaw.to_radians() as f32;
            }
        }
    }

    /// Apply the change in a SimConnect CameraSetRelative6DOF
    /// offset since the last frame, in aircraft axes. The offset
    /// is absolute from the eyepoint, so only the difference
    /// moves the camera; a disconnect returns it to zero.
    /// A left click on the SimConnect menu bar or an open
    /// dropdown. Parents toggle their dropdown; other items
    /// deliver their event to the owning client.
    fn simconnect_menu_click(&mut self) -> bool {
        let Some((x, y)) = self.cursor else {
            return false;
        };
        let Some(hit) = self.simconnect_overlay.hit(x, y) else {
            if self.simconnect_open_menu.take().is_some() {
                return true;
            }
            return false;
        };
        if hit.parent {
            self.simconnect_open_menu = if self.simconnect_open_menu == Some(hit.event_id) {
                None
            } else {
                Some(hit.event_id)
            };
        } else {
            self.simconnect_open_menu = None;
            if let Some(hub) = &mut self.simconnect {
                hub.select_menu_item(hit.event_id);
            }
        }
        true
    }

    fn apply_simconnect_camera(&mut self, offset: esp_simconnect::CameraOffset) {
        let applied = self.simconnect_camera;
        if offset == applied {
            return;
        }
        let Some(renderer) = &self.renderer else {
            return;
        };
        let rotation = glam::Quat::from_mat4(&renderer.aircraft_rotation);
        let delta = Vec3::from_array(offset.delta_m) - Vec3::from_array(applied.delta_m);
        self.camera.position += (rotation * delta).as_dvec3();
        self.camera.yaw += (offset.heading_deg - applied.heading_deg).to_radians();
        self.camera.pitch = (self.camera.pitch
            - (offset.pitch_deg - applied.pitch_deg).to_radians())
        .clamp(-1.55, 1.55);
        let bank = (offset.bank_deg - applied.bank_deg).to_radians();
        if bank != 0.0 {
            let forward = self.camera.forward();
            self.camera.frame =
                (glam::Quat::from_axis_angle(forward, -bank) * self.camera.frame).normalize();
        }
        self.simconnect_camera = offset;
    }

    fn update_flight_pose(&mut self, alpha: f64) -> Result<()> {
        let (Some(flight), Some(renderer)) = (&self.flight, &mut self.renderer) else {
            return Ok(());
        };
        let state = flight.sample(alpha)?;
        let (origin, orientation) = flight.pose(&state);
        let old = glam::Quat::from_mat4(&renderer.aircraft_rotation);
        let local_eye =
            old.as_dquat().conjugate() * (self.camera.position - renderer.aircraft_origin);
        self.camera.position = origin + orientation.as_dquat() * local_eye;
        self.camera.frame = (orientation * old.conjugate() * self.camera.frame).normalize();
        renderer.aircraft_origin = origin;
        renderer.aircraft_rotation = Mat4::from_quat(orientation);
        renderer.cockpit_eye = self
            .aircraft
            .as_ref()
            .and_then(|a| a.eyepoint)
            .map(|eye| origin + orientation.as_dquat() * eye.as_dvec3());
        Ok(())
    }

    fn cockpit_target(&self) -> Option<CockpitTarget> {
        let (cx, cy) = self.cursor?;
        let size = self.window.as_ref()?.inner_size();
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let renderer = self.renderer.as_ref()?;
        let aircraft = self.aircraft.as_ref()?;
        let interior = aircraft.interior.as_ref()?;
        let state = self.interior_state.as_ref()?;
        let aspect = size.width as f32 / size.height as f32;
        let nx = (cx / size.width as f64 * 2.0 - 1.0) as f32;
        let ny = (1.0 - cy / size.height as f64 * 2.0) as f32;
        let (ray_origin, ray_dir) = self.camera.ray(nx, ny, aspect)?;
        let aircraft_to_camera = (renderer.aircraft_origin - self.camera.position).as_vec3();
        let inverse = renderer.aircraft_rotation.inverse();
        let hit = picking::pick(
            interior,
            state,
            inverse.transform_vector3(aircraft_to_camera),
            inverse.transform_vector3(ray_origin),
            inverse.transform_vector3(ray_dir),
        )?;
        let mesh = &interior.lods[0].meshes[hit.mesh];
        if let Ok(index) = usize::try_from(mesh.mouse_rectangle) {
            return Some(CockpitTarget::Model(index));
        }
        let key = interior
            .materials
            .get(mesh.material)?
            .diffuse_texture
            .as_ref()?
            .to_ascii_uppercase();
        let panel = aircraft.panel_images.get(&key)?;
        Some(CockpitTarget::Panel(
            key,
            f64::from(hit.uv[0].rem_euclid(1.0)) * f64::from(panel.image.width()),
            f64::from(hit.uv[1].rem_euclid(1.0)) * f64::from(panel.image.height()),
        ))
    }

    fn cockpit_mouse(&mut self, event: MouseEvent) -> Result<()> {
        let hit = if event == MouseEvent::LeftRelease {
            self.repeat_at = None;
            self.pressed_model.take().map(CockpitTarget::Model)
        } else {
            self.cockpit_target()
        };
        let held_event = matches!(event, MouseEvent::LeftDrag | MouseEvent::DownRepeat);
        if held_event && self.pressed_model.is_some() {
            if let Some(CockpitTarget::Model(index)) = hit
                && self.pressed_model == Some(index)
            {
                return self.model_mouse(index, event);
            }
            return Ok(());
        }
        let panel_hit = match hit {
            Some(CockpitTarget::Model(index)) if !held_event => {
                if event == MouseEvent::LeftSingle {
                    self.pressed_model = Some(index);
                    self.repeat_at = Some(Instant::now() + std::time::Duration::from_millis(400));
                }
                return self.model_mouse(index, event);
            }
            Some(CockpitTarget::Panel(name, x, y)) => Some((name, x, y)),
            _ => None,
        };
        // DLL gauges get first shot at panel clicks; XML mouse
        // areas handle whatever they do not claim.
        if let Some((name, x, y)) = &panel_hit {
            let handled = self
                .aircraft
                .as_mut()
                .and_then(|aircraft| aircraft.panel_images.get_mut(name))
                .map(|panel| panel.dll_mouse(*x, *y, event.dll_flags(), &mut self.variables))
                .unwrap_or(false);
            if handled {
                if event == MouseEvent::LeftSingle {
                    self.pressed_panel = Some((name.clone(), Vec::new(), [*x, *y]));
                }
                return Ok(());
            }
        }
        let target = if event == MouseEvent::LeftRelease {
            self.repeat_at = None;
            self.pressed_panel.take()
        } else if matches!(event, MouseEvent::LeftDrag | MouseEvent::DownRepeat) {
            let Some((name, x, y)) = panel_hit else {
                return Ok(());
            };
            let Some((captured, areas, position)) = &mut self.pressed_panel else {
                return Ok(());
            };
            if *captured != name {
                return Ok(());
            }
            *position = [x, y];
            let mut areas = areas.clone();
            if event == MouseEvent::DownRepeat {
                let panel = self
                    .aircraft
                    .as_ref()
                    .context("aircraft is absent")?
                    .panel_images
                    .get(&name)
                    .context("captured panel is absent")?;
                let under_cursor = panel.mouse_areas_at(x, y);
                areas.retain(|index| under_cursor.contains(index));
            }
            Some((name, areas, *position))
        } else {
            if let Some((name, x, y)) = panel_hit {
                let panel = self
                    .aircraft
                    .as_ref()
                    .context("aircraft is absent")?
                    .panel_images
                    .get(&name)
                    .context("cockpit panel is absent")?;
                let areas = panel.visible_mouse_areas_at(x, y, &mut self.variables)?;
                Some((name, areas, [x, y]))
            } else {
                None
            }
        };
        let Some((name, areas, position)) = target else {
            return Ok(());
        };
        if event == MouseEvent::LeftSingle {
            self.pressed_panel = Some((name.clone(), areas.clone(), position));
            // shortcut: repeat timing is 400 ms then 100 ms, calibrate against original runtime behavior.
            self.repeat_at = Some(Instant::now() + std::time::Duration::from_millis(400));
        }
        let panel = self
            .aircraft
            .as_ref()
            .context("aircraft is absent")?
            .panel_images
            .get(&name)
            .context("captured panel is absent")?;
        let result = panel.mouse_event(event, &areas, position, &mut self.variables);
        for error in self.variables.dispatch_events() {
            eprintln!("cockpit event: {error}");
        }
        result?;
        Ok(())
    }

    fn model_mouse(&mut self, index: usize, event: MouseEvent) -> Result<()> {
        if let Some(state) = &mut self.interior_state
            && state.dispatch_mouse(index, event, &mut self.variables)
        {
            for error in self.variables.dispatch_events() {
                eprintln!("cockpit event: {error}");
            }
            return Ok(());
        }
        let model = self
            .aircraft
            .as_ref()
            .and_then(|aircraft| aircraft.interior.as_ref())
            .context("cockpit model is absent")?;
        interaction::model_mouse(model, index, event, &mut self.variables)?;
        Ok(())
    }

    fn frame(&mut self) -> Result<()> {
        if let Some(preset) = self.arguments.weather_preset {
            live_weather::apply(&mut self.variables, &preset.observation());
        }
        if self.aircraft.is_some() {
            if let Some(receiver) = &self.live_weather {
                match receiver.try_recv() {
                    Ok(Ok((stations, aloft, model, taf))) => {
                        eprintln!("weather: {} METAR station(s) in area", stations.len());
                        self.weather_stations = stations;
                        self.weather_model = model;
                        self.weather_taf = taf;
                        self.weather_applied_at = None;
                        if let Some(profile) = &aloft {
                            eprintln!(
                                "weather: winds aloft, {} levels (Open-Meteo, CC BY 4.0)",
                                profile.levels.len()
                            );
                            live_weather::apply_aloft(&mut self.variables, profile);
                        }
                    }
                    Ok(Err(error)) => {
                        eprintln!("weather: {error:#}; retaining current conditions")
                    }
                    Err(mpsc::TryRecvError::Disconnected) => self.live_weather = None,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            if let Some(position) = &self.weather_position {
                let read = |variables: &mut Variables, name| {
                    variables
                        .read(&Reference::new('A', name, Some("degrees")))
                        .ok()
                        .and_then(|value| value.number().ok())
                        .filter(|value| value.is_finite())
                };
                if let (Some(latitude), Some(longitude)) = (
                    read(&mut self.variables, "PLANE LATITUDE"),
                    read(&mut self.variables, "PLANE LONGITUDE"),
                ) && let Ok(mut current) = position.lock()
                {
                    *current = (latitude, longitude);
                }
            }
            if !self.weather_stations.is_empty() {
                let read = |variables: &mut Variables, name| {
                    variables
                        .read(&Reference::new('A', name, Some("degrees")))
                        .ok()
                        .and_then(|value| value.number().ok())
                        .filter(|value| value.is_finite())
                };
                let latitude =
                    read(&mut self.variables, "PLANE LATITUDE").unwrap_or(self.arguments.latitude);
                let longitude = read(&mut self.variables, "PLANE LONGITUDE")
                    .unwrap_or(self.arguments.longitude);
                let moved = self.weather_applied_at.is_none_or(|(lat, lon)| {
                    (latitude - lat).abs() > 0.02 || (longitude - lon).abs() > 0.02
                });
                if moved
                    && let Some(report) =
                        esp_weather::interpolate(&self.weather_stations, latitude, longitude)
                {
                    live_weather::apply(&mut self.variables, &report);
                    let distance = self
                        .weather_stations
                        .iter()
                        .map(|s| {
                            let lat = (latitude - s.latitude).to_radians();
                            let lon = (longitude - s.longitude).to_radians()
                                * latitude.to_radians().cos();
                            (lat * lat + lon * lon).sqrt() * 6371.0
                        })
                        .fold(f64::INFINITY, f64::min);
                    let state = esp_weather::sky::synthesize(
                        latitude,
                        longitude,
                        esp_weather::cache::now_unix(),
                        Some(&report),
                        if distance.is_finite() {
                            distance
                        } else {
                            999.0
                        },
                        self.weather_model.as_ref(),
                        self.weather_taf.as_ref(),
                    );
                    live_weather::apply_sky(&mut self.variables, &state);
                    self.weather_applied_at = Some((latitude, longitude));
                }
            }
        }
        if self.renderer.is_none() {
            match self.loaded.try_recv() {
                Ok(aircraft) => {
                    let (mut aircraft, flight, sound, effects) = aircraft?;
                    if let Some((flight, limits)) = flight {
                        self.flight = Some(flight);
                        self.speed_limits = Some(limits);
                    }
                    if let Some(sound) = sound {
                        match sound.open() {
                            Ok(audio) => self.audio = audio,
                            Err(error) => eprintln!("audio unavailable: {error:#}"),
                        }
                    }
                    let window = self.window.as_ref().context("window is absent")?;
                    window.set_title(&format!("openESP - {}", aircraft.title));
                    // Apron L vars (A32NX_START_STATE and friends)
                    // must exist before WASM guests construct;
                    // they are applied again with the rest of
                    // the aircraft setup below.
                    for (category, name, unit, value) in &aircraft.initial_variables {
                        self.variables
                            .set(*category, name, unit.as_deref(), value.clone());
                    }
                    self.instruments =
                        instruments::Instruments::load(&mut aircraft, &self.variables);
                    self.gamepad.set_aircraft(&aircraft.title);
                    let scene = if let Some(airport) = &self.arguments.scenery_airport {
                        scenery::airport_scene(
                            airport,
                            self.arguments.latitude,
                            self.arguments.longitude,
                        )?
                    } else if let Some(path) = &self.arguments.scenery_bgl {
                        scenery::airport(
                            path,
                            self.arguments.airport.as_deref(),
                            self.arguments.latitude,
                            self.arguments.longitude,
                        )?
                    } else if let (Some(latitude), Some(longitude), Some(course)) = (
                        self.arguments.vor_latitude,
                        self.arguments.vor_longitude,
                        self.arguments.ils_course,
                    ) {
                        let origin = navigation::Origin::new(
                            self.arguments.latitude,
                            self.arguments.longitude,
                        )?;
                        let (north, east) = origin.local_position(latitude, longitude)?;
                        scenery::AirportScene {
                            elevation_m: 0.0,
                            runways: vec![esp_render::Runway {
                                threshold: DVec3::new(east, 0.0, north),
                                heading: (course + self.arguments.magnetic_declination)
                                    .to_radians(),
                                length: 2000.0,
                                width: 45.0,
                            }],
                            taxiways: Vec::new(),
                            aprons: Vec::new(),
                            runway_surfaces: vec![0],
                            taxiway_surfaces: Vec::new(),
                            apron_surfaces: Vec::new(),
                        }
                    } else {
                        scenery::AirportScene {
                            elevation_m: 0.0,
                            runways: Vec::new(),
                            taxiways: Vec::new(),
                            aprons: Vec::new(),
                            runway_surfaces: Vec::new(),
                            taxiway_surfaces: Vec::new(),
                            apron_surfaces: Vec::new(),
                        }
                    };
                    let terrain = terrain::load(
                        &self.arguments,
                        scene.elevation_m,
                        self.sim_time.utc_month(),
                    )?;
                    let terrain = terrain.map(|(mesh, stream)| {
                        self.terrain_stream = Some(stream);
                        mesh
                    });
                    let world = terrain::world_load(&self.arguments, &scene)?;
                    let (terrain, world_render, world_photos, world_buildings) =
                        match (terrain, world) {
                            (Some(mesh), Some(world)) => {
                                (Some(mesh), None, world.photos, world.buildings)
                            }
                            (None, Some(world)) => (
                                Some(world.mesh),
                                Some(world.render),
                                world.photos,
                                world.buildings,
                            ),
                            (terrain, None) => (terrain, None, Vec::new(), Vec::new()),
                        };
                    self.terrain_mesh = terrain.clone();
                    let mut photos = terrain::photos(&self.arguments, terrain.as_deref())?;
                    photos.extend(world_photos);
                    let (mut autogen, autogen_stream) =
                        autogen::load(&self.arguments, terrain.as_deref());
                    autogen.autogen.buildings.extend(world_buildings);
                    self.autogen_stream = Some(autogen_stream);
                    let render_terrain = world_render.or_else(|| {
                        terrain
                            .as_deref()
                            .zip(self.terrain_stream.as_ref())
                            .map(|(mesh, stream)| stream.render_mesh(mesh))
                    });
                    let ground = terrain
                        .as_ref()
                        .map(|mesh| terrain::ground(mesh.clone(), &scene));
                    let reference_msl =
                        terrain
                            .as_ref()
                            .map(|mesh| mesh.reference_msl())
                            .or_else(|| {
                                self.arguments
                                    .scenery_bgl
                                    .as_ref()
                                    .map(|_| scene.elevation_m)
                            });
                    let extra: Vec<scenery::ExtraPlacement> = autogen
                        .library_objects
                        .iter()
                        .map(|object| scenery::ExtraPlacement {
                            guid: *object.guid.as_bytes(),
                            centre: object.centre,
                            heading: object.heading,
                        })
                        .collect();
                    let (objects, placements) =
                        if self.arguments.scenery_objects.is_some() || !extra.is_empty() {
                            let path = self.arguments.scenery_objects.clone();
                            let installed = self.arguments.fsx_root.clone().or_else(|| {
                                esp_installs::discover()
                                    .into_iter()
                                    .next()
                                    .map(|install| install.root)
                            });
                            let layers = if self.arguments.scenery_layers.is_empty() {
                                path.into_iter()
                                    .chain(self.arguments.scenery_library.iter().cloned())
                                    .map(|path| vec![path])
                                    .collect()
                            } else {
                                self.arguments.scenery_layers.clone()
                            };
                            scenery::objects_with_radius(
                                &layers,
                                self.arguments.scenery_textures.as_deref(),
                                self.arguments.latitude,
                                self.arguments.longitude,
                                ground.as_ref(),
                                reference_msl,
                                installed.as_deref(),
                                self.arguments.scenery_radius_km * 1000.0,
                                &extra,
                            )?
                        } else {
                            (Vec::new(), esp_render::Placements::default())
                        };
                    if let Some(flight) = &mut self.flight {
                        flight.set_origin_elevation(scene.elevation_m)?;
                        if let Some(ground) = ground {
                            flight.set_ground(ground);
                        }
                    }
                    let mut renderer = pollster::block_on(Renderer::new(
                        window.clone(),
                        &aircraft,
                        esp_render::Scene {
                            runways: &scene.runways,
                            taxiways: &scene.taxiways,
                            aprons: &scene.aprons,
                            objects: &objects,
                            placements: &placements,
                            photos: &photos,
                            terrain: render_terrain.as_ref(),
                            autogen: &autogen.autogen,
                        },
                        self.arguments.msaa,
                        self.arguments.cloud_divisor,
                    ))?;
                    renderer.set_photo(esp_render::PhotoSettings {
                        exposure: self.arguments.exposure as f32,
                        saturation: self.arguments.saturation as f32,
                        contrast: self.arguments.contrast as f32,
                        white_balance: self.arguments.white_balance as f32,
                        gamma: self.arguments.gamma as f32,
                    });
                    if let Some(effects) = &effects
                        && let Err(error) = renderer.set_light_effects(effects)
                    {
                        eprintln!("aircraft light effects: {error:#}");
                    }
                    self.renderer = Some(renderer);
                    self.exterior_state = Some(ModelState::new(&aircraft.exterior)?);
                    self.interior_state = aircraft
                        .interior
                        .as_ref()
                        .map(ModelState::new)
                        .transpose()?;
                    if let Err(error) = self.variables.configure_flaps(&aircraft.flaps) {
                        if self.flight.is_some() {
                            return Err(error.context("configuring flight control actuators"));
                        }
                        eprintln!("flap system: {error}");
                    }
                    if let Some(flight) = &self.flight {
                        Flight::configure_ground(&mut self.variables);
                        flight.configure_controls(&mut self.variables)?;
                        flight.publish_at(&flight.current, &mut self.variables)?;
                        if let Some(limits) = &self.speed_limits {
                            limits.publish(&flight.current, &mut self.variables)?;
                        }
                        flight.publish_loading(&mut self.variables);
                        flight.configure_engines(&mut self.variables)?;
                    }
                    self.variables.configure_electrical(
                        &aircraft.electrical,
                        self.arguments.engines_running,
                    )?;
                    for (category, name, unit, value) in &aircraft.initial_variables {
                        self.variables
                            .set(*category, name, unit.as_deref(), value.clone());
                    }
                    if self.arguments.engines_running {
                        // Powered preset: apron state seeds the
                        // overhead cold, so push the electrical
                        // pushbuttons to their running positions
                        // or study-level buses stay dark with the
                        // engines turning.
                        for name in [
                            "A32NX_OVHD_ELEC_BAT_1_PB_IS_AUTO",
                            "A32NX_OVHD_ELEC_BAT_2_PB_IS_AUTO",
                            "A32NX_OVHD_ELEC_BUS_TIE_PB_IS_AUTO",
                            "A32NX_OVHD_ELEC_AC_ESS_FEED_PB_IS_NORMAL",
                            "A32NX_OVHD_ELEC_GALY_AND_CAB_PB_IS_AUTO",
                            "A32NX_OVHD_ELEC_COMMERCIAL_PB_IS_ON",
                        ] {
                            self.variables.set_local_if_present(name, 1.0);
                        }
                    }
                    self.apply_variable_overrides();
                    for panel in aircraft.panel_images.values_mut() {
                        panel.update_scripts(0.0, &mut self.variables)?;
                    }
                    for error in self.variables.dispatch_events() {
                        eprintln!("gauge event: {error}");
                    }
                    for event in &self.arguments.events {
                        self.variables
                            .dispatch_event(&event.name, Value::Number(event.value))
                            .with_context(|| format!("startup event {}", event.name))?;
                    }
                    if let Some(index) = self.arguments.panel_window {
                        let panel = aircraft
                            .panel
                            .as_ref()
                            .context("aircraft has no panel for --panel-window")?;
                        self.panel_window_image = esp_assets::gauge::load_panel_window(
                            panel,
                            index,
                            self.arguments.dll_gauges,
                        )?;
                        ensure!(
                            self.panel_window_image.is_some(),
                            "panel window {index} is absent"
                        );
                    }
                    if let Some(path) = &self.arguments.script {
                        self.script = script::load(path)?;
                        eprintln!("script: {} timed action(s)", self.script.len());
                    }
                    self.aircraft = Some(aircraft);
                    self.update_flight_pose(1.0)?;
                    self.reset_camera();
                    self.last_frame = Instant::now();
                }
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("aircraft loader disconnected")
                }
            }
        }
        let now = Instant::now();
        let elapsed = (now - self.last_frame).as_secs_f64();
        self.last_frame = now;
        // A systems script replays at one sim second per frame,
        // independent of wall clock and render cost.
        let frame = if self.script.is_empty() {
            self.clock.advance(elapsed)?
        } else {
            esp_physics::time::Frame {
                steps: 60,
                alpha: 1.0,
                elapsed: 1.0,
                discarded: 0.0,
            }
        };
        let dt = frame.elapsed;
        if frame.discarded > 0.0
            && self
                .reported_diagnostics
                .insert("simulation catch-up limit".into())
        {
            eprintln!(
                "simulation catch-up capped; discarded {:.3}s after a frame stall",
                frame.discarded
            );
        }
        if self.repeat_at.is_some_and(|deadline| now >= deadline) {
            self.repeat_at = Some(now + std::time::Duration::from_millis(100));
            if let Err(error) = self.cockpit_mouse(MouseEvent::DownRepeat) {
                eprintln!("cockpit repeat: {error}");
            }
        }
        let axis = |positive, negative| {
            f32::from(self.keys.contains(&positive)) - f32::from(self.keys.contains(&negative))
        };
        let movement = Vec3::new(
            axis(KeyCode::KeyD, KeyCode::KeyA),
            axis(KeyCode::KeyE, KeyCode::KeyQ),
            axis(KeyCode::KeyW, KeyCode::KeyS),
        );
        let speed = if self.keys.contains(&KeyCode::ShiftLeft) {
            20.0
        } else if self.arguments.cockpit {
            1.0
        } else {
            5.0
        };
        self.camera.move_local(movement, dt.min(0.1) * speed);
        let roll = axis(KeyCode::ArrowRight, KeyCode::ArrowLeft) as f64;
        let pitch = axis(KeyCode::ArrowDown, KeyCode::ArrowUp) as f64;
        let rudder = axis(KeyCode::KeyX, KeyCode::KeyZ) as f64;
        for (index, (name, value)) in [
            ("AXIS_AILERONS_SET", roll),
            // FS elevator axis is negative nose up; ArrowDown
            // pulls, so it sends the negative value.
            ("AXIS_ELEVATOR_SET", -pitch),
            ("AXIS_RUDDER_SET", rudder),
        ]
        .into_iter()
        .enumerate()
        {
            if self.keyboard_axes[index] != value {
                self.variables
                    .dispatch_event(name, Value::Number(value * 16383.0))?;
                self.keyboard_axes[index] = value;
            }
        }
        let pad = self.gamepad.poll();
        for (name, value) in pad.events {
            // An axis for a system this aircraft does not have
            // (mixture on a jet, reversers on a piston) is not
            // fatal; report it once and keep flying.
            if let Err(error) = self.variables.dispatch_event(name, Value::Number(value))
                && self
                    .reported_diagnostics
                    .insert(format!("controls event {name}"))
            {
                eprintln!("controls: {name} unavailable on this aircraft: {error}");
            }
        }
        let keyboard_brake = self.keys.contains(&KeyCode::KeyB);
        let braking = [
            pad.left_brake || keyboard_brake,
            pad.right_brake || keyboard_brake,
        ];
        if braking != self.braking {
            self.braking = braking;
            for (name, held) in [
                ("BRAKE LEFT POSITION", braking[0]),
                ("BRAKE RIGHT POSITION", braking[1]),
            ] {
                self.variables
                    .set_number(name, "percent over 100", f64::from(held));
            }
        }
        self.variables.set_number(
            "EXIT OPEN:0",
            "percent",
            if self.door_open { 100.0 } else { 0.0 },
        );
        if let Some(flight) = &self.flight {
            flight.publish_at(&flight.current, &mut self.variables)?;
            if let Some(limits) = &self.speed_limits {
                limits.publish(&flight.current, &mut self.variables)?;
            }
        }
        self.apply_variable_overrides();
        self.variables.interpolate(1.0)?;
        self.run_script_actions()?;
        for step in 0..frame.steps {
            self.sim_time.advance(STEP)?;
            self.sim_time.publish(&mut self.variables);
            live_weather::advance_clouds(&mut self.variables, &mut self.cloud_drift, STEP)?;
            // Script replay advances a sim second per frame; gauge
            // scripts run once per frame at 1 Hz instead of 60 Hz
            // so a cold start replays in minutes, not hours.
            let scripted = !self.script.is_empty();
            if !scripted || step + 1 == frame.steps {
                let gauge_dt = if scripted { 1.0 } else { STEP };
                if let Some(aircraft) = &mut self.aircraft {
                    for panel in aircraft.panel_images.values_mut() {
                        panel.update_scripts(gauge_dt, &mut self.variables)?;
                    }
                }
                if let Some(panel) = &mut self.panel_window_image {
                    panel.update_scripts(gauge_dt, &mut self.variables)?;
                }
            }
            for error in self.variables.dispatch_events() {
                eprintln!("gauge event: {error}");
            }
            if let Some(flight) = &mut self.flight {
                self.variables.update_electrical()?;
                flight.advance(STEP, &mut self.variables)?;
                flight.publish_at(&flight.current, &mut self.variables)?;
                if let Some(limits) = &self.speed_limits {
                    limits.publish(&flight.current, &mut self.variables)?;
                }
            } else {
                self.variables.advance(STEP)?;
            }
            esp_sim::electrical::advance_battery(&mut self.variables, STEP)?;
            esp_sim::electrical::advance_apu(&mut self.variables, STEP)?;
            self.apply_variable_overrides();
        }
        if !self.script.is_empty() {
            self.script_time += 1.0;
        }
        self.variables.update_electrical()?;
        self.variables.interpolate(frame.alpha)?;
        if let Some(flight) = &self.flight {
            let state = flight.sample(frame.alpha)?;
            flight.publish_at(&state, &mut self.variables)?;
            if let Some(limits) = &self.speed_limits {
                limits.publish(&state, &mut self.variables)?;
            }
        }
        self.apply_variable_overrides();
        self.update_flight_pose(frame.alpha)?;
        if let (Some(audio), Some(renderer)) = (&mut self.audio, &self.renderer)
            && let Err(error) = audio.update(
                &mut self.variables,
                self.arguments.cockpit,
                &audio::Listener {
                    position: self.camera.position,
                    right: ((self.camera.frame * Vec3::Y)
                        .cross(self.camera.forward())
                        .normalize_or_zero())
                    .as_dvec3(),
                    aircraft_origin: renderer.aircraft_origin,
                    aircraft_rotation: renderer.aircraft_rotation,
                },
                dt,
            )
            && self.reported_diagnostics.insert("audio control".into())
        {
            eprintln!("audio control: {error:#}");
        }
        if let Some(renderer) = &self.renderer {
            let position = self
                .flight
                .as_ref()
                .map_or(renderer.aircraft_origin, |flight| {
                    DVec3::new(
                        flight.current.position.y,
                        -flight.current.position.z,
                        flight.current.position.x,
                    )
                });
            if let Some(stream) = &mut self.terrain_stream
                && let Some((mesh, render)) =
                    stream.update(position.x, position.z, self.sim_time.utc_month())
            {
                if let Some(renderer) = &mut self.renderer {
                    renderer.update_terrain(&render)?;
                }
                self.terrain_mesh = Some(Arc::clone(&mesh));
                if let Some(stream) = &mut self.autogen_stream {
                    stream.terrain_replaced();
                }
                if let Some(flight) = &mut self.flight {
                    flight.set_terrain(mesh);
                }
            }
            if let Some(stream) = &mut self.autogen_stream
                && let Some(autogen) =
                    stream.update(position.x, position.z, self.terrain_mesh.as_ref())
                && let Some(renderer) = &mut self.renderer
            {
                renderer.update_autogen(&autogen);
            }
        }
        let final_frame = self
            .arguments
            .frames
            .map_or(self.frames == 0, |limit| self.frames == limit - 1);
        if let Some(instruments) = &mut self.instruments
            && let Some(aircraft) = &mut self.aircraft
        {
            let changed = instruments.update(dt, &mut self.variables, aircraft);
            if let Some(renderer) = &self.renderer {
                for name in changed {
                    if let Some(panel) = aircraft.panel_images.get(&name) {
                        let _ = renderer.update_panel(
                            &name,
                            panel.image.width(),
                            panel.image.height(),
                            panel.image.as_raw(),
                        );
                    }
                }
            }
        }
        if let Some(aircraft) = &mut self.aircraft {
            for (name, panel) in &mut aircraft.panel_images {
                let changed = if self.script.is_empty() || final_frame {
                    panel.update(&mut self.variables)
                } else {
                    false
                };
                for (id, value) in panel.take_dll_key_events() {
                    if let Err(error) = self
                        .variables
                        .dispatch_key_event(id, esp_script::Value::Number(f64::from(value)))
                    {
                        eprintln!("dll gauge key event {id:#x}: {error}");
                    }
                }
                if changed && let Some(renderer) = &self.renderer {
                    renderer.update_panel(
                        name,
                        panel.image.width(),
                        panel.image.height(),
                        panel.image.as_raw(),
                    )?;
                }
            }
            for error in self.variables.dispatch_events() {
                eprintln!("gauge event: {error}");
            }
            // CAMERA STATE 2 is cockpit; behavior visibility for
            // pilot avatars and ground equipment reads it.
            self.variables.set_number(
                "CAMERA STATE",
                "enum",
                if self.arguments.cockpit { 2.0 } else { 4.0 },
            );
            if let Some(state) = &mut self.exterior_state {
                state.update(&aircraft.exterior, &mut self.variables, dt)?;
            }
            if let (Some(model), Some(state)) = (&aircraft.interior, &mut self.interior_state) {
                state.update(model, &mut self.variables, dt)?;
            }
        }
        if let Some(panel) = &mut self.panel_window_image {
            if self.script.is_empty() || final_frame {
                panel.update(&mut self.variables);
            }
            for error in self.variables.dispatch_events() {
                eprintln!("gauge event: {error}");
            }
            if let (Some(window), Some(renderer)) = (&self.window, &mut self.renderer) {
                let size = window.inner_size();
                let (width, height) = (size.width.max(1), size.height.max(1));
                let mut canvas = image::RgbaImage::new(width, height);
                let scale = (f64::from(height) / f64::from(panel.image.height()))
                    .min(f64::from(width) * 0.45 / f64::from(panel.image.width()));
                let target_w = (f64::from(panel.image.width()) * scale).round() as u32;
                let target_h = (f64::from(panel.image.height()) * scale).round() as u32;
                let resized = image::imageops::resize(
                    &panel.image,
                    target_w.max(1),
                    target_h.max(1),
                    image::imageops::FilterType::Triangle,
                );
                image::imageops::overlay(
                    &mut canvas,
                    &resized,
                    i64::from(width.saturating_sub(target_w)),
                    i64::from(height.saturating_sub(target_h)) / 2,
                );
                renderer.set_overlay(Some((width, height, canvas.as_raw())))?;
            }
        }
        for state in [&mut self.exterior_state, &mut self.interior_state]
            .into_iter()
            .flatten()
        {
            for diagnostic in state.diagnostics.drain(..) {
                if !self.reported_diagnostics.contains(&diagnostic) {
                    eprintln!("model: {diagnostic}");
                    self.reported_diagnostics.insert(diagnostic);
                }
            }
        }
        if let Some(scan) = &self.simconnect_facilities_scan
            && let Ok(mut facilities) = scan.try_recv()
        {
            // Keep the loaded airport even if the scan missed it.
            for facility in &self.simconnect_facilities {
                if facility.kind == esp_simconnect::FacilityKind::Airport
                    && !facilities.iter().any(|found| {
                        found.kind == esp_simconnect::FacilityKind::Airport
                            && found.ident.eq_ignore_ascii_case(&facility.ident)
                    })
                {
                    facilities.insert(0, facility.clone());
                }
            }
            let count = |kind| facilities.iter().filter(|f| f.kind == kind).count();
            eprintln!(
                "simconnect: facilities list {} airports, {} VOR, {} NDB, {} waypoints",
                count(esp_simconnect::FacilityKind::Airport),
                count(esp_simconnect::FacilityKind::Vor),
                count(esp_simconnect::FacilityKind::Ndb),
                count(esp_simconnect::FacilityKind::Waypoint),
            );
            self.variables
                .merge_gps_database(facilities.iter().map(gps_facility_from_simconnect));
            eprintln!(
                "gps: nav database {} facilities",
                self.variables.gps().database_len()
            );
            self.simconnect_facilities = facilities;
            self.simconnect_facilities_scan = None;
        }
        if self.simconnect_facilities_scan.is_none() {
            let read = |variables: &mut Variables, name: &str| {
                variables
                    .read(&Reference::new('A', name, Some("degrees")))
                    .ok()
                    .and_then(|value| value.number().ok())
            };
            if let (Some((centre_lat, centre_lon)), Some(latitude), Some(longitude)) = (
                self.simconnect_facilities_centre,
                read(&mut self.variables, "PLANE LATITUDE"),
                read(&mut self.variables, "PLANE LONGITUDE"),
            ) {
                let north = (latitude - centre_lat) * 110.57;
                let east = (longitude - centre_lon)
                    * 111.32
                    * centre_lat.to_radians().cos().abs().max(0.01);
                if north.hypot(east) > 100.0 {
                    self.simconnect_facilities_centre = Some((latitude, longitude));
                    self.simconnect_facilities_scan = Some(spawn_facilities_scan(
                        &self.arguments,
                        (latitude, longitude),
                    ));
                }
            }
        }
        let mut simconnect_camera = None;
        if let Some(hub) = &mut self.simconnect {
            let simulation_seconds = self
                .variables
                .read(&Reference::new('E', "SIMULATION TIME", Some("seconds")))
                .ok()
                .and_then(|value| value.number().ok())
                .unwrap_or(0.0);
            let title = self
                .aircraft
                .as_ref()
                .map(|aircraft| aircraft.title.as_str())
                .unwrap_or("");
            let stations: Vec<esp_simconnect::WeatherStation> = self
                .weather_stations
                .iter()
                .map(|station| esp_simconnect::WeatherStation {
                    ident: station.observation.station.clone(),
                    latitude: station.latitude,
                    longitude: station.longitude,
                    wind_direction: station.observation.wind_direction,
                    wind_knots: station.observation.wind_knots,
                    gust_knots: station.observation.gust_knots,
                    visibility_m: station.observation.visibility_m,
                    temperature_c: station.observation.temperature_c,
                    dewpoint_c: station.observation.dewpoint_c,
                    pressure_hpa: station.observation.pressure_hpa,
                })
                .collect();
            hub.poll(
                &mut self.variables,
                esp_simconnect::Frame {
                    simulation_seconds,
                    frame_rate: if dt > 0.0 { (1.0 / dt) as f32 } else { 0.0 },
                    sim_speed: 1.0,
                    paused: false,
                    aircraft_title: title,
                    facilities: &self.simconnect_facilities,
                    weather_stations: &stations,
                },
            );
            simconnect_camera = Some(hub.camera_offset().unwrap_or_default());
        }
        if let Some(offset) = simconnect_camera {
            self.apply_simconnect_camera(offset);
        }
        if let (Some(hub), Some(renderer)) = (&mut self.simconnect, &mut self.renderer) {
            let origin_altitude = self
                .variables
                .read(&Reference::new(
                    'A',
                    "WORLD ORIGIN ALTITUDE",
                    Some("meters"),
                ))
                .ok()
                .and_then(|value| value.number().ok())
                .filter(|value| value.is_finite())
                .unwrap_or(0.0);
            self.simconnect_ai.service(
                hub,
                renderer,
                self.arguments.latitude,
                self.arguments.longitude,
                origin_altitude,
            );
        }
        if let (Some(hub), Some(window)) = (&self.simconnect, &self.window) {
            let overlay = hub.overlay();
            if self.simconnect_open_menu.is_some_and(|open| {
                !overlay
                    .menu_items
                    .iter()
                    .any(|item| item.event_id == open && !item.sub_items.is_empty())
            }) {
                self.simconnect_open_menu = None;
            }
            let size = window.inner_size();
            if let Some(image) = self.simconnect_overlay.image(
                &overlay,
                self.simconnect_open_menu,
                size.width,
                size.height,
            ) && let Some(renderer) = &mut self.renderer
            {
                let image = image
                    .as_ref()
                    .map(|image| (image.width(), image.height(), image.as_raw().as_slice()));
                if let Err(error) = renderer.set_overlay(image) {
                    eprintln!("simconnect overlay: {error}");
                }
            }
        }
        if let Some(renderer) = &mut self.renderer {
            if let Some(state) = &self.exterior_state {
                renderer.update_model(false, &state.transforms, &state.visible)?;
            }
            if let Some(state) = &self.interior_state {
                renderer.update_model(true, &state.transforms, &state.visible)?;
            }
            let screenshot = if self
                .arguments
                .frames
                .map_or(self.frames == 0, |limit| self.frames == limit - 1)
            {
                self.arguments.screenshot.as_deref()
            } else {
                None
            };
            let origin =
                navigation::Origin::new(self.arguments.latitude, self.arguments.longitude)?;
            let (latitude, longitude) =
                origin.position(renderer.aircraft_origin.z, renderer.aircraft_origin.x)?;
            let sun =
                esp_physics::solar::direction(latitude, longitude, self.sim_time.unix_seconds())?;
            let panel_lights = self
                .variables
                .read(&Reference::new('A', "LIGHT PANEL", Some("bool")))
                .ok()
                .and_then(|value| value.number().ok())
                .is_some_and(|value| value != 0.0);
            let mut weather = live_weather::render_state(&mut self.variables, &self.cloud_drift);
            if self.arguments.blackrack_layers.iter().any(Option::is_some) {
                if weather.clouds.iter().all(Option::is_none) {
                    weather.clouds = self.arguments.blackrack_layers;
                } else {
                    // Weather still decides base and coverage; the
                    // imported install decides layer character.
                    for (layer, imported) in weather
                        .clouds
                        .iter_mut()
                        .zip(self.arguments.blackrack_layers.iter())
                    {
                        if let (Some(layer), Some(imported)) = (layer, imported) {
                            layer.style = imported.style;
                        }
                    }
                }
            }
            weather.season = esp_render::season(self.sim_time.utc_month(), latitude);
            if let Ok((moon, illumination)) =
                esp_physics::solar::moon(latitude, longitude, self.sim_time.unix_seconds())
            {
                weather.moon = [
                    moon.y as f32,
                    moon.z as f32,
                    moon.x as f32,
                    illumination as f32,
                ];
            }
            renderer.set_light_switches(effects::light_switches(&mut self.variables));
            // Script replay only needs the final screenshot frame;
            // rendering every sim second on a software GPU would
            // make a cold start take hours.
            if !self.script.is_empty() && screenshot.is_none() {
                self.frames += 1;
                return Ok(());
            }
            if renderer.render(
                &self.camera,
                self.arguments.cockpit,
                Vec3::new(sun.y as f32, sun.z as f32, sun.x as f32),
                panel_lights,
                weather,
                screenshot,
            )? {
                self.frames += 1;
            }
        }
        Ok(())
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        match event_loop.create_window(
            Window::default_attributes()
                .with_title("openESP - loading aircraft")
                .with_inner_size(winit::dpi::LogicalSize::new(1280, 800)),
        ) {
            Ok(window) => {
                self.window = Some(Arc::new(window));
            }
            Err(error) => {
                self.error = Some(error.into());
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                }
            }
            WindowEvent::Focused(false) => {
                if let Err(error) = self.cockpit_mouse(MouseEvent::LeftRelease) {
                    eprintln!("cockpit release: {error}");
                }
                self.cursor = None;
                if self.keys.contains(&KeyCode::KeyB) {
                    for name in ["BRAKE LEFT POSITION", "BRAKE RIGHT POSITION"] {
                        self.variables.set_number(name, "percent over 100", 0.0);
                    }
                }
                self.keys.clear();
                self.mouse_look = false;
                if let Some(window) = &self.window {
                    window.set_cursor_visible(true);
                    let _ = window.set_cursor_grab(winit::window::CursorGrabMode::None);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = Some((position.x, position.y));
                if self.pressed_panel.is_some()
                    && !self.mouse_look
                    && let Err(error) = self.cockpit_mouse(MouseEvent::LeftDrag)
                {
                    eprintln!("cockpit drag: {error}");
                }
            }
            WindowEvent::CursorLeft { .. } => self.cursor = None,
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state == ElementState::Released {
                    if let Err(error) = self.cockpit_mouse(MouseEvent::LeftRelease) {
                        eprintln!("cockpit release: {error}");
                    }
                } else if self.simconnect_menu_click() {
                    // Picked a SimConnect menu item; not a cockpit click.
                } else if self.arguments.cockpit
                    && !self.mouse_look
                    && let Err(error) = self.cockpit_mouse(MouseEvent::LeftSingle)
                {
                    eprintln!("cockpit click: {error}");
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.arguments.cockpit && !self.mouse_look => {
                let y = match delta {
                    MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                    MouseScrollDelta::PixelDelta(position) => position.y,
                };
                let event = if y > 0.0 {
                    Some(MouseEvent::WheelUp)
                } else if y < 0.0 {
                    Some(MouseEvent::WheelDown)
                } else {
                    None
                };
                if let Some(event) = event
                    && let Err(error) = self.cockpit_mouse(event)
                {
                    eprintln!("cockpit wheel: {error}");
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Right,
                ..
            } => {
                if state == ElementState::Pressed
                    && let Err(error) = self.cockpit_mouse(MouseEvent::LeftRelease)
                {
                    eprintln!("cockpit release: {error}");
                }
                self.mouse_look = state == ElementState::Pressed;
                if let Some(window) = &self.window {
                    window.set_cursor_visible(!self.mouse_look);
                    let grab = if self.mouse_look {
                        window
                            .set_cursor_grab(winit::window::CursorGrabMode::Locked)
                            .or_else(|_| {
                                window.set_cursor_grab(winit::window::CursorGrabMode::Confined)
                            })
                    } else {
                        window.set_cursor_grab(winit::window::CursorGrabMode::None)
                    };
                    if let Err(error) = grab {
                        eprintln!("mouse capture: {error}");
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(key) = event.physical_key {
                    if key == KeyCode::KeyB {
                        for name in ["BRAKE LEFT POSITION", "BRAKE RIGHT POSITION"] {
                            self.variables.set_number(
                                name,
                                "percent over 100",
                                f64::from(event.state == ElementState::Pressed),
                            );
                        }
                    }
                    if event.state == ElementState::Pressed {
                        self.keys.insert(key);
                        if !event.repeat
                            || matches!(
                                key,
                                KeyCode::F2 | KeyCode::F3 | KeyCode::Numpad7 | KeyCode::Numpad1
                            )
                        {
                            match key {
                                KeyCode::Escape => event_loop.exit(),
                                KeyCode::Tab => {
                                    if let Err(error) = self.cockpit_mouse(MouseEvent::LeftRelease)
                                    {
                                        eprintln!("cockpit release: {error}");
                                    }
                                    self.arguments.cockpit = !self.arguments.cockpit;
                                    self.reset_camera();
                                }
                                KeyCode::Home => self.reset_camera(),
                                KeyCode::KeyH => {
                                    if let Err(error) = self
                                        .variables
                                        .dispatch_event("HEADING_GYRO_SET", Value::Number(0.0))
                                    {
                                        eprintln!("heading gyro input: {error}");
                                    }
                                }
                                KeyCode::KeyN => {
                                    if let Err(error) = self.variables.dispatch_event(
                                        "TOGGLE_GPS_DRIVES_NAV1",
                                        Value::Number(0.0),
                                    ) {
                                        eprintln!("navigation source input: {error}");
                                    }
                                }
                                KeyCode::KeyO => self.door_open = !self.door_open,
                                KeyCode::F5 | KeyCode::F6 | KeyCode::F7 | KeyCode::F8 => {
                                    let name = match key {
                                        KeyCode::F5 => "FLAPS_UP",
                                        KeyCode::F6 => "FLAPS_DECR",
                                        KeyCode::F7 => "FLAPS_INCR",
                                        _ => "FLAPS_DOWN",
                                    };
                                    if let Err(error) =
                                        self.variables.dispatch_event(name, Value::Number(0.0))
                                    {
                                        eprintln!("flap input: {error}");
                                    }
                                }
                                KeyCode::F1 | KeyCode::F2 | KeyCode::F3 | KeyCode::F4 => {
                                    let event = match key {
                                        KeyCode::F1 => "THROTTLE_CUT",
                                        KeyCode::F2 => "THROTTLE_DECR",
                                        KeyCode::F3 => "THROTTLE_INCR",
                                        _ => "THROTTLE_FULL",
                                    };
                                    if let Err(error) =
                                        self.variables.dispatch_event(event, Value::Number(0.0))
                                    {
                                        eprintln!("throttle input: {error}");
                                    }
                                }
                                KeyCode::Numpad7 | KeyCode::Numpad1 => {
                                    let name = if key == KeyCode::Numpad7 {
                                        "ELEV_TRIM_UP"
                                    } else {
                                        "ELEV_TRIM_DN"
                                    };
                                    if let Err(error) =
                                        self.variables.dispatch_event(name, Value::Number(0.0))
                                    {
                                        eprintln!("trim input: {error}");
                                    }
                                }
                                KeyCode::Slash => {
                                    if let Err(error) = self
                                        .variables
                                        .dispatch_event("SPOILERS_TOGGLE", Value::Number(0.0))
                                    {
                                        eprintln!("spoiler input: {error}");
                                    }
                                }
                                KeyCode::KeyG => {
                                    if let Err(error) = self
                                        .variables
                                        .dispatch_event("GEAR_TOGGLE", Value::Number(0.0))
                                    {
                                        eprintln!("gear input: {error}");
                                    }
                                }
                                KeyCode::Digit1
                                | KeyCode::Digit2
                                | KeyCode::Digit3
                                | KeyCode::Digit4
                                | KeyCode::Digit5
                                | KeyCode::Digit6
                                | KeyCode::Digit7
                                | KeyCode::Digit8
                                | KeyCode::Digit9
                                | KeyCode::Digit0 => {
                                    let choice = match key {
                                        KeyCode::Digit1 => 1,
                                        KeyCode::Digit2 => 2,
                                        KeyCode::Digit3 => 3,
                                        KeyCode::Digit4 => 4,
                                        KeyCode::Digit5 => 5,
                                        KeyCode::Digit6 => 6,
                                        KeyCode::Digit7 => 7,
                                        KeyCode::Digit8 => 8,
                                        KeyCode::Digit9 => 9,
                                        _ => 10,
                                    };
                                    if let Some(hub) = &mut self.simconnect {
                                        hub.select_text_menu(choice);
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else {
                        self.keys.remove(&key);
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(error) = self.frame() {
                    self.error = Some(error);
                    event_loop.exit();
                }
                if self
                    .arguments
                    .frames
                    .is_some_and(|limit| self.frames >= limit)
                {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if self.mouse_look
            && let DeviceEvent::MouseMotion { delta: (x, y) } = event
        {
            self.camera.look(x, y);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
            Instant::now() + std::time::Duration::from_millis(16),
        ));
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

mod ai;
mod audio;
mod autogen;
mod controls;
mod effects;
mod gamepad;
mod installed_airport;
mod instruments;
mod launcher;
mod live_weather;
mod scenery_cache;
mod scenery_discovery;
mod scenery_folder;
mod script;
mod simconnect_overlay;
mod spawn;
mod terrain;
mod weather_report;

fn gps_facility_from_airport(
    airport: &esp_formats::bgl::airport::Airport,
) -> esp_nav::gps::Facility {
    let runway_name = |number: u8, designator: u8| {
        let suffix = match designator {
            1 => "L",
            2 => "R",
            3 => "C",
            4 => "W",
            5 => "A",
            6 => "B",
            _ => "",
        };
        format!("{number:02}{suffix}")
    };
    esp_nav::gps::Facility {
        ident: airport.ident.clone(),
        name: String::new(),
        city: String::new(),
        region: airport.region.clone(),
        kind: esp_nav::gps::FacilityKind::Airport,
        latitude: airport.latitude,
        longitude: airport.longitude,
        altitude_m: airport.elevation_m,
        mag_var_deg: 0.0,
        frequency_hz: 0,
        runways: airport
            .runways
            .iter()
            .flat_map(|runway| {
                [
                    (runway.primary_number, runway.primary_designator, 0.0),
                    (runway.secondary_number, runway.secondary_designator, 180.0),
                ]
                .into_iter()
                .map(move |(number, designator, offset)| {
                    esp_nav::gps::RunwayInfo {
                        designation: runway_name(number, designator),
                        length_m: f64::from(runway.length_m),
                        width_m: f64::from(runway.width_m),
                        heading_deg: (f64::from(runway.heading_deg) + offset).rem_euclid(360.0),
                        surface: runway.surface,
                        latitude: runway.latitude,
                        longitude: runway.longitude,
                    }
                })
            })
            .collect(),
        frequencies: Vec::new(),
    }
}

fn gps_facility_from_simconnect(facility: &esp_simconnect::Facility) -> esp_nav::gps::Facility {
    esp_nav::gps::Facility {
        ident: facility.ident.clone(),
        name: String::new(),
        city: String::new(),
        region: facility.region.clone(),
        kind: match facility.kind {
            esp_simconnect::FacilityKind::Airport => esp_nav::gps::FacilityKind::Airport,
            esp_simconnect::FacilityKind::Vor => esp_nav::gps::FacilityKind::Vor,
            esp_simconnect::FacilityKind::Ndb => esp_nav::gps::FacilityKind::Ndb,
            esp_simconnect::FacilityKind::Waypoint => esp_nav::gps::FacilityKind::Waypoint,
        },
        latitude: facility.latitude,
        longitude: facility.longitude,
        altitude_m: facility.altitude_m,
        mag_var_deg: f64::from(facility.mag_var_deg),
        frequency_hz: facility.frequency_hz,
        runways: Vec::new(),
        frequencies: Vec::new(),
    }
}

/// Scan stock and scenery-layer BGLs for airports and navaids
/// within 200 km of a centre on a background thread, for
/// SimConnect facilities lists and the GPS nav database. The
/// loaded airport list stays in place until it lands.
fn spawn_facilities_scan(
    arguments: &Arguments,
    centre: (f64, f64),
) -> mpsc::Receiver<Vec<esp_simconnect::Facility>> {
    let root = arguments.fsx_root.clone().or_else(|| {
        esp_installs::discover()
            .into_iter()
            .next()
            .map(|install| install.root)
    });
    let extra: Vec<std::path::PathBuf> =
        arguments.scenery_layers.iter().flatten().cloned().collect();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let found =
            esp_nav::airports::facilities_near(root.as_deref(), &extra, centre.0, centre.1, 200.0);
        let mut facilities: Vec<esp_simconnect::Facility> = found
            .airports
            .into_iter()
            .map(|airport| {
                esp_simconnect::Facility::airport(
                    airport.ident,
                    airport.region,
                    airport.latitude,
                    airport.longitude,
                    airport.elevation_m,
                )
            })
            .collect();
        facilities.extend(found.vors.into_iter().map(|vor| {
            // Flags name the fields that are really present: a
            // localizer or glide slope only with its subrecord,
            // DME with its subrecord or the DME flag bit, and a
            // nav signal for VOR types other than ILS.
            let mut flags = 0;
            if vor.kind != 4 {
                flags |= 1;
            }
            if vor.localizer.is_some() {
                flags |= 2;
            }
            if vor.glide_slope.is_some() {
                flags |= 4;
            }
            if vor.dme.is_some() || vor.flags & 0x10 != 0 {
                flags |= 8;
            }
            let glide = vor.glide_slope.as_ref();
            esp_simconnect::Facility {
                kind: esp_simconnect::FacilityKind::Vor,
                ident: vor.ident,
                region: vor.region,
                latitude: vor.latitude,
                longitude: vor.longitude,
                altitude_m: vor.elevation_m,
                mag_var_deg: vor.mag_var_deg,
                frequency_hz: vor.frequency_hz,
                vor_flags: flags,
                localizer_deg: vor
                    .localizer
                    .as_ref()
                    .map_or(0.0, |localizer| localizer.heading_deg),
                glide_latitude: glide.map_or(0.0, |glide| glide.latitude),
                glide_longitude: glide.map_or(0.0, |glide| glide.longitude),
                glide_altitude_m: glide.map_or(0.0, |glide| glide.elevation_m),
                glide_slope_deg: glide.map_or(0.0, |glide| glide.pitch_deg),
            }
        }));
        facilities.extend(found.ndbs.into_iter().map(|ndb| esp_simconnect::Facility {
            kind: esp_simconnect::FacilityKind::Ndb,
            ident: ndb.ident,
            region: ndb.region,
            latitude: ndb.latitude,
            longitude: ndb.longitude,
            altitude_m: ndb.elevation_m,
            mag_var_deg: ndb.mag_var_deg,
            frequency_hz: ndb.frequency_hz,
            ..Default::default()
        }));
        facilities.extend(
            found
                .waypoints
                .into_iter()
                .map(|waypoint| esp_simconnect::Facility {
                    kind: esp_simconnect::FacilityKind::Waypoint,
                    ident: waypoint.ident,
                    region: waypoint.region,
                    latitude: waypoint.latitude,
                    longitude: waypoint.longitude,
                    mag_var_deg: waypoint.mag_var_deg,
                    ..Default::default()
                }),
        );
        let _ = sender.send(facilities);
    });
    receiver
}

fn start_flight(mut arguments: Arguments, window: Option<Arc<Window>>) -> Result<App> {
    scenery_folder::configure(&mut arguments)?;
    scenery_discovery::configure(&mut arguments)?;
    installed_airport::configure(&mut arguments)?;
    spawn::configure(&mut arguments)?;
    if let Some(location) = arguments.location.clone() {
        let (latitude, longitude, station) = weather_report::resolve(&location)?;
        arguments.latitude = latitude;
        arguments.longitude = longitude;
        if arguments.airport.is_none() {
            arguments.airport = station;
        }
        arguments.live_weather = true;
    }
    anyhow::ensure!(
        !arguments.live_weather || arguments.airport.is_some(),
        "live weather requires a selected airport or --location ICAO"
    );
    let path = arguments.aircraft.clone().context("aircraft is required")?;
    let variant = arguments.variant;
    let dll_gauges = arguments.dll_gauges;
    let fsx_root = arguments.fsx_root.clone();
    let airspeed = arguments.airspeed;
    let engines_running = arguments.engines_running;
    let fuel_fraction = arguments.fuel_percent / 100.0;
    let payload = arguments.payload;
    navigation::Origin::new(arguments.latitude, arguments.longitude)?;
    anyhow::ensure!(
        arguments.vor_stations.len() <= 63,
        "at most 63 additional VOR stations are supported"
    );
    anyhow::ensure!(
        arguments.vor_elevation.is_finite(),
        "VOR elevation must be finite"
    );
    if let (Some(latitude), Some(longitude)) = (arguments.vor_latitude, arguments.vor_longitude) {
        vor::validate(
            latitude,
            longitude,
            arguments.vor_frequency,
            arguments.vor_range,
        )?;
        if let Some(course) = arguments.ils_course {
            vor::validate_ils(course, arguments.ils_glideslope, arguments.vor_frequency)?;
        }
    }
    if let (Some(latitude), Some(longitude)) = (
        arguments.destination_latitude,
        arguments.destination_longitude,
    ) {
        navigation::Origin::new(latitude, longitude)?;
    }
    navigation::validate_declination(arguments.magnetic_declination)?;
    let starting_wind = weather::vector(arguments.wind_direction, arguments.wind_speed)?;
    let (placement, height) = if let Some(distance) = arguments.approach_distance {
        let origin = navigation::Origin::new(arguments.latitude, arguments.longitude)?;
        let (north, east) = origin.local_position(
            arguments.vor_latitude.context("ILS latitude is required")?,
            arguments
                .vor_longitude
                .context("ILS longitude is required")?,
        )?;
        let (placement, relative_height) = navigation::approach_start(
            north,
            east,
            arguments.ils_course.context("ILS course is required")?
                + arguments.magnetic_declination,
            arguments.ils_glideslope,
            distance,
            airspeed.context("airspeed is required")?,
            starting_wind,
        )?;
        (placement, relative_height + arguments.vor_elevation)
    } else {
        (
            navigation::InitialPlacement::new(
                arguments.start_north.unwrap_or(0.0),
                arguments.start_east.unwrap_or(0.0),
                arguments.heading.unwrap_or(0.0),
            )?,
            arguments.height,
        )
    };
    let initial_weather = weather::Conditions::new(
        arguments.sea_level_pressure,
        arguments.sea_level_temperature,
    )?;
    initial_weather.at(height)?;
    let (sender, loaded) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("aircraft loader".into())
        .spawn(move || {
            let loaded = (|| {
                let aircraft =
                    Aircraft::load_with_options(&path, variant, fsx_root.as_deref(), dll_gauges)?;
                let content_root = fsx_root.clone().or_else(|| esp_installs::discover().into_iter().next().map(|install| install.root));
                let mut models = vec![(false, &aircraft.exterior)];
                if let Some(interior) = &aircraft.interior { models.push((true, interior)); }
                let effects = Some(content_root.as_deref().unwrap_or(&path)).and_then(|root| match esp_assets::effects::LightEffects::load_for_models(aircraft.paths.as_ref().map(|paths| paths.base.as_path()).unwrap_or(&path), root, &models) {
                    Ok(effects) => Some(effects),
                    Err(error) => { eprintln!("aircraft effects unavailable: {error:#}"); None }
                });
                let flight = airspeed.map(|knots| {
                    let data = esp_assets::flight::FlightData::load(&path, variant)?;
                    let mut flight=Flight::new(&data, knots, height,fuel_fraction,payload)?;
                    flight.place_initial(placement);
                    if engines_running {
                        flight.start_running_with_weather(&data, initial_weather)?;
                    } else if let Err(error) = flight.prepare_engines(&data) {
                        eprintln!("cold engine unavailable: {error:#}");
                    }
                    if height > 0.0 { flight.add_initial_wind(starting_wind); }
                    let limits = SpeedLimits::from_data(&data)?;
                    Ok::<_,anyhow::Error>((flight, limits))
                }).transpose().unwrap_or_else(|error| {
                    // MSFS packages carry no .air flight model yet.
                    // The aircraft still renders parked at the spawn
                    // origin instead of failing the whole load.
                    eprintln!("flight model unavailable, static placement: {error:#}");
                    None
                });
                if let Some((flight, _)) = &flight {
                    if flight.is_helicopter() {
                        eprintln!("flight: helicopter; arrows control cyclic, Z/X pedals, F1-F4 collective, B brakes");
                    } else {
                        eprintln!("flight: standard atmosphere; arrows control elevator/ailerons, Z/X rudder and steering, B brakes, F1-F4 throttle");
                    }
                }
                let sound = if flight.is_some() {
                    match audio::Prepared::load(aircraft.paths.as_ref().map(|paths| paths.base.as_path()).unwrap_or(&path), variant, content_root.as_deref()) {
                        Ok(sound) => Some(sound),
                        Err(error) => { eprintln!("aircraft sound unavailable: {error:#}"); None }
                    }
                } else { None };
                Ok((aircraft, flight, sound, effects))
            })();
            let _ = sender.send(loaded);
        })?;
    let mut variables = Variables::default();
    let mut sim_time = SimTime::now()?;
    if let Some(utc) = arguments.utc_time {
        sim_time.set_utc(utc)?;
    }
    sim_time.publish(&mut variables);
    variables.set_number("WORLD ORIGIN LATITUDE", "degrees", arguments.latitude);
    variables.set_number("WORLD ORIGIN LONGITUDE", "degrees", arguments.longitude);
    if let (Some(latitude), Some(longitude)) = (
        arguments.destination_latitude,
        arguments.destination_longitude,
    ) {
        variables
            .gps_mut()
            .direct_to_facility(esp_nav::gps::Facility {
                ident: "DEST".into(),
                name: String::new(),
                city: String::new(),
                region: String::new(),
                kind: esp_nav::gps::FacilityKind::Waypoint,
                latitude,
                longitude,
                altitude_m: 0.0,
                mag_var_deg: 0.0,
                frequency_hz: 0,
                runways: Vec::new(),
                frequencies: Vec::new(),
            });
        variables.publish_gps();
        variables.set_number(
            "GPS DRIVES NAV1",
            "bool",
            f64::from(arguments.approach_distance.is_none()),
        );
    }
    // The loaded scenery airport joins the GPS database with
    // its runways, over the built-in fixture record.
    if let Some(airport) = &arguments.scenery_airport {
        variables.merge_gps_database([gps_facility_from_airport(airport)]);
    }
    if let Some(route) = &arguments.flight_plan {
        let idents: Vec<&str> = route.split_whitespace().collect();
        variables.set_route(&idents).map_err(|unknown| {
            anyhow::anyhow!(
                "flight plan idents not in the nav database: {}",
                unknown.join(", ")
            )
        })?;
        eprintln!("flight plan: {route}");
    }
    variables.set_number("MAGVAR", "degrees", -arguments.magnetic_declination);
    variables.set_number(
        "VOR STATION COUNT",
        "number",
        (arguments.vor_stations.len() + 1) as f64,
    );
    for (offset, station) in arguments.vor_stations.iter().enumerate() {
        let index = offset + 2;
        for (name, unit, value) in [
            ("ACTIVE", "bool", 1.0),
            ("LATITUDE", "degrees", station.latitude),
            ("LONGITUDE", "degrees", station.longitude),
            ("FREQUENCY", "megahertz", station.frequency),
            ("RANGE", "nautical miles", station.range),
            ("ELEVATION", "meters", station.elevation),
            ("LOCALIZER", "bool", 0.0),
        ] {
            variables.set_number(&format!("VOR STATION {name}:{index}"), unit, value);
        }
    }
    if let (Some(latitude), Some(longitude)) = (arguments.vor_latitude, arguments.vor_longitude) {
        variables.set_number("VOR STATION ACTIVE", "bool", 1.0);
        variables.set_number("VOR STATION LATITUDE", "degrees", latitude);
        variables.set_number("VOR STATION LONGITUDE", "degrees", longitude);
        variables.set_number("VOR STATION ELEVATION", "meters", arguments.vor_elevation);
        variables.set_number(
            "VOR STATION FREQUENCY",
            "megahertz",
            arguments.vor_frequency,
        );
        variables.set_number("VOR STATION RANGE", "nautical miles", arguments.vor_range);
        if let Some(course) = arguments.ils_course {
            variables.set_number("VOR STATION LOCALIZER", "bool", 1.0);
            variables.set_number("ILS LOCALIZER COURSE", "degrees", course.rem_euclid(360.0));
            variables.set_number("ILS GLIDESLOPE ANGLE", "degrees", arguments.ils_glideslope);
        }
        variables.set_number(
            "NAV ACTIVE FREQUENCY:1",
            "megahertz",
            arguments.vor_frequency,
        );
    }
    variables.set_number(
        "AMBIENT WIND DIRECTION",
        "degrees",
        arguments.wind_direction.rem_euclid(360.0),
    );
    variables.set_number("AMBIENT WIND VELOCITY", "knots", arguments.wind_speed);
    variables.set_number(
        "SEA LEVEL PRESSURE",
        "millibars",
        arguments.sea_level_pressure,
    );
    variables.set_number(
        "SEA LEVEL TEMPERATURE",
        "celsius",
        arguments.sea_level_temperature,
    );
    variables.set_number("AMBIENT VISIBILITY", "meters", 100_000.0);
    if let Some(preset) = arguments.weather_preset {
        live_weather::apply(&mut variables, &preset.observation());
        eprintln!("weather preset: {}", preset.name());
    }
    // Spawn with the local QNH dialled in; without this a
    // preset or custom pressure leaves the altimeter reading
    // hundreds of feet off at the field.
    variables.sync_altimeters_to_qnh()?;
    let weather_position = arguments.live_weather.then(|| {
        Arc::new(std::sync::Mutex::new((
            arguments.latitude,
            arguments.longitude,
        )))
    });
    let live_weather = if arguments.live_weather {
        let station = arguments
            .airport
            .clone()
            .context("live weather requires an airport")?;
        let position = weather_position.clone().unwrap();
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("weather".into())
            .spawn(move || {
                let started = Instant::now();
                let mut follow = esp_weather::Follow::new(1.5, 600.0);
                let mut fetched_once = false;
                loop {
                    let (latitude, longitude) =
                        position.lock().map(|value| *value).unwrap_or((0.0, 0.0));
                    let now = started.elapsed().as_secs_f64();
                    if follow.should_fetch(latitude, longitude, now) {
                        // Area reports let weather blend between stations
                        // as the aircraft moves, and the fetch centre
                        // follows it on long flights. The departure
                        // station is only a fallback before the first
                        // successful area fetch; later failures keep the
                        // previous station set.
                        let report =
                            esp_weather::fetch_area(latitude, longitude, follow.radius_degrees())
                                .or_else(|area| {
                                    if fetched_once {
                                        Err(area)
                                    } else {
                                        esp_weather::fetch(&station)
                                            .map(|observation| {
                                                vec![esp_weather::StationObservation {
                                                    observation,
                                                    latitude,
                                                    longitude,
                                                }]
                                            })
                                            .map_err(|single| {
                                                area.context(format!("single station: {single:#}"))
                                            })
                                    }
                                });
                        match &report {
                            Ok(_) => {
                                fetched_once = true;
                                follow.record_success(latitude, longitude, now);
                            }
                            Err(_) => follow.record_failure(now),
                        }
                        // Winds aloft are best effort: a failed
                        // profile fetch keeps the previous profile
                        // and never blocks the METAR update.
                        let report = report.map(|stations| {
                            let aloft = esp_weather::aloft::fetch(latitude, longitude)
                                .inspect_err(|error| {
                                    eprintln!("weather: winds aloft unavailable: {error:#}")
                                })
                                .ok();
                            let model = esp_weather::model::fetch(
                                latitude,
                                longitude,
                                esp_weather::cache::now_unix(),
                            )
                            .inspect_err(|error| eprintln!("weather: model unavailable: {error:#}"))
                            .ok();
                            let taf = esp_weather::taf::fetch(&station)
                                .inspect_err(|error| {
                                    eprintln!("weather: TAF unavailable: {error:#}")
                                })
                                .ok();
                            (stations, aloft, model, taf)
                        });
                        if sender.send(report).is_err() {
                            break;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_secs(5));
                }
            })?;
        Some(receiver)
    } else {
        None
    };
    for event in ["AXIS_AILERONS_SET", "AXIS_ELEVATOR_SET", "AXIS_RUDDER_SET"] {
        variables.dispatch_event(event, Value::Number(0.0))?;
    }
    variables.set('P', "UNITS OF MEASURE", Some("enum"), Value::Number(0.0));
    variables.set_number("AUTOPILOT FLIGHT DIRECTOR ACTIVE", "bool", 0.0);
    variables.set_number("AUTOPILOT HEADING LOCK DIR", "degrees", 0.0);
    let simconnect_facilities = arguments
        .scenery_airport
        .iter()
        .map(|airport| {
            esp_simconnect::Facility::airport(
                airport.ident.clone(),
                airport.region.clone(),
                airport.latitude,
                airport.longitude,
                airport.elevation_m,
            )
        })
        .collect();
    let simconnect_enabled = arguments.simconnect
        || arguments.simconnect_port.is_some()
        || arguments.simconnect_pipe.is_some()
        || arguments.simconnect_xml.is_some()
        || arguments.exe_xml.is_some();
    // The scan feeds the GPS nav database as well as SimConnect
    // facilities, so it runs whether or not a client connects.
    let centre = arguments
        .scenery_airport
        .as_ref()
        .map(|airport| (airport.latitude, airport.longitude))
        .unwrap_or((arguments.latitude, arguments.longitude));
    let (simconnect_facilities_scan, simconnect_facilities_centre) = (
        Some(spawn_facilities_scan(&arguments, centre)),
        Some(centre),
    );
    let (simconnect, external_apps, simconnect_registry) = if simconnect_enabled {
        let mut hub = esp_simconnect::Hub::new();
        hub.set_diagnostic(arguments.simconnect_log);
        let mut comms = if let Some(path) = &arguments.simconnect_xml {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("read SimConnect.xml {}", path.display()))?;
            esp_simconnect::parse_simconnect_xml(&text).map_err(anyhow::Error::msg)?
        } else if arguments.simconnect || arguments.exe_xml.is_some() {
            esp_simconnect::default_msfs()
        } else {
            Vec::new()
        };
        if let Some(port) = arguments.simconnect_port {
            comms.push(esp_simconnect::CommConfig {
                description: "command line".into(),
                protocol: esp_simconnect::CommProtocol::Ipv4,
                scope: "local".into(),
                port: port.to_string(),
                address: None,
                max_clients: 64,
                max_recv_size: 41088,
                disabled: false,
            });
        }
        if let Some(pipe) = &arguments.simconnect_pipe {
            comms.push(esp_simconnect::CommConfig {
                description: "command line".into(),
                protocol: esp_simconnect::CommProtocol::Pipe,
                scope: "local".into(),
                port: pipe.clone(),
                address: None,
                max_clients: 64,
                max_recv_size: 41088,
                disabled: false,
            });
        }
        let mut registry = None;
        for comm in &comms {
            if let Some(pipe) = comm.pipe_name() {
                match hub.add_pipe(&pipe) {
                    Ok(()) => eprintln!("simconnect: listening on named pipe {pipe}"),
                    Err(error) => {
                        eprintln!("simconnect: named pipe {pipe} unavailable: {error}")
                    }
                }
            }
            if let Some(port) = comm.tcp_port() {
                if port == 0 {
                    continue;
                }
                let bind: std::net::SocketAddr = match comm.protocol {
                    esp_simconnect::CommProtocol::Ipv6 => {
                        (std::net::Ipv6Addr::LOCALHOST, port).into()
                    }
                    _ if comm.scope.eq_ignore_ascii_case("global") => {
                        (std::net::Ipv4Addr::UNSPECIFIED, port).into()
                    }
                    _ => (std::net::Ipv4Addr::LOCALHOST, port).into(),
                };
                match std::net::TcpListener::bind(bind) {
                    Ok(listener) => {
                        eprintln!("simconnect: listening on {bind}");
                        hub.add_listener(listener);
                        if registry.is_none() && comm.protocol == esp_simconnect::CommProtocol::Ipv4
                        {
                            match esp_simconnect::RegistryPort::write(port) {
                                Ok(guard) => registry = Some(guard),
                                Err(error) => eprintln!(
                                    "simconnect: registry port discovery unavailable: {error}"
                                ),
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("simconnect: cannot bind {bind}: {error}");
                    }
                }
            }
        }
        // exe.xml external apps: opt-in allowlist only. The
        // programs are the user's own installs, never bundled.
        let external_apps = if let Some(path) = &arguments.exe_xml {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("read exe.xml {}", path.display()))?;
            let entries = esp_formats::launch::parse(&text)
                .with_context(|| format!("parse exe.xml {}", path.display()))?;
            let apps: Vec<esp_simconnect::ExternalApp> = entries
                .into_iter()
                .map(|entry| esp_simconnect::ExternalApp {
                    name: entry.name,
                    disabled: entry.disabled,
                    manual_load: entry.manual_load,
                    path: entry.path,
                    command_line: entry.command_line,
                })
                .collect();
            let policy = if arguments.leave_external_running {
                esp_simconnect::ExitPolicy::LeaveRunning
            } else {
                esp_simconnect::ExitPolicy::KillOnExit
            };
            let mut launcher = esp_simconnect::Launcher::new(policy);
            for (name, result) in launcher.launch_all(&apps, &arguments.allow_external) {
                if let Err(error) = result {
                    eprintln!("simconnect: external app {name:?} not launched: {error}");
                }
            }
            Some(launcher)
        } else {
            None
        };
        (Some(hub), external_apps, registry)
    } else {
        (None, None, None)
    };
    let controls_path = arguments
        .controls
        .clone()
        .or_else(gamepad::default_config_path);
    let simconnect_ai = ai::AiTraffic::new(ai::roots(
        arguments
            .aircraft
            .as_deref()
            .unwrap_or(std::path::Path::new("")),
        arguments.fsx_root.as_deref(),
    ));
    Ok(App {
        arguments,
        loaded,
        window,
        renderer: None,
        terrain_stream: None,
        terrain_mesh: None,
        autogen_stream: None,
        aircraft: None,
        instruments: None,
        flight: None,
        audio: None,
        speed_limits: None,
        exterior_state: None,
        interior_state: None,
        variables,
        simconnect,
        simconnect_facilities,
        simconnect_camera: esp_simconnect::CameraOffset::default(),
        simconnect_facilities_scan,
        simconnect_facilities_centre,
        simconnect_overlay: simconnect_overlay::Painter::new(),
        simconnect_ai,
        _external_apps: external_apps,
        _simconnect_registry: simconnect_registry,
        simconnect_open_menu: None,
        live_weather,
        weather_position,
        weather_stations: Vec::new(),
        weather_model: None,
        weather_taf: None,
        weather_applied_at: None,
        cloud_drift: esp_weather::CloudDrift::default(),
        clock: Clock::default(),
        sim_time,
        door_open: false,
        reported_diagnostics: HashSet::new(),
        camera: Camera::looking_at(DVec3::ZERO, DVec3::Z),
        keys: HashSet::new(),
        keyboard_axes: [0.0; 3],
        gamepad: gamepad::Gamepad::new(controls_path),
        braking: [false; 2],
        mouse_look: false,
        cursor: None,
        pressed_panel: None,
        pressed_model: None,
        repeat_at: None,
        last_frame: Instant::now(),
        frames: 0,
        script: Vec::new(),
        script_next: 0,
        script_time: 0.0,
        panel_window_image: None,
        error: None,
    })
}

enum Inner {
    Launcher(Box<launcher::Launcher>),
    Flight(Box<App>),
}

/// Owns the window across the launcher and flight phases so starting a
/// flight from the menu reuses the same window and event loop.
struct Shell {
    inner: Inner,
    window: Option<Arc<Window>>,
    error: Option<anyhow::Error>,
}

impl Shell {
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.error = Some(error);
        event_loop.exit();
    }
}

impl ApplicationHandler for Shell {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            match event_loop.create_window(
                Window::default_attributes()
                    .with_title(match self.inner {
                        Inner::Launcher(_) => "openESP",
                        Inner::Flight(_) => "openESP - loading aircraft",
                    })
                    .with_inner_size(winit::dpi::LogicalSize::new(1280, 800)),
            ) {
                Ok(window) => self.window = Some(Arc::new(window)),
                Err(error) => return self.fail(event_loop, error.into()),
            }
        }
        match &mut self.inner {
            Inner::Launcher(launcher) => {
                let window = self.window.clone().unwrap();
                if let Err(error) = launcher.attach(window.clone()) {
                    return self.fail(event_loop, error);
                }
                window.request_redraw();
            }
            Inner::Flight(app) => {
                app.window = self.window.clone();
                app.resumed(event_loop);
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::CloseRequested) {
            event_loop.exit();
            return;
        }
        match &mut self.inner {
            Inner::Flight(app) => app.window_event(event_loop, id, event),
            Inner::Launcher(launcher) => {
                let Some(window) = self.window.clone() else {
                    return;
                };
                if let Err(error) = launcher.window_event(&window, event) {
                    return self.fail(event_loop, error);
                }
                match launcher.outcome.take() {
                    Some(launcher::Outcome::Quit) => event_loop.exit(),
                    Some(launcher::Outcome::Start(arguments)) => {
                        window.set_title("openESP - loading aircraft");
                        match start_flight(*arguments, Some(window.clone())) {
                            Ok(app) => {
                                self.inner = Inner::Flight(Box::new(app));
                                window.request_redraw();
                            }
                            Err(error) => self.fail(event_loop, error),
                        }
                    }
                    None => {
                        if launcher.wants_redraw() {
                            window.request_redraw();
                        }
                    }
                }
            }
        }
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if let Inner::Flight(app) = &mut self.inner {
            app.device_event(event_loop, id, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        match &mut self.inner {
            Inner::Flight(app) => app.about_to_wait(event_loop),
            Inner::Launcher(launcher) => {
                event_loop.set_control_flow(winit::event_loop::ControlFlow::Wait);
                if launcher.wants_redraw()
                    && let Some(window) = &self.window
                {
                    window.request_redraw();
                }
            }
        }
    }
}

pub(crate) fn run() -> Result<()> {
    let mut arguments = Arguments::parse();
    if let Some(path) = &arguments.blackrack_path {
        match esp_render::blackrack::import(path) {
            Ok(imported) => {
                eprintln!("{}", imported.report);
                if arguments.blackrack_report {
                    return Ok(());
                }
                arguments.blackrack_layers = imported.layers;
            }
            Err(reason) => {
                if arguments.blackrack_report {
                    anyhow::bail!(reason);
                }
                eprintln!("blackrack import skipped, built-in clouds: {reason}");
            }
        }
    }
    if arguments.weather_report {
        return weather_report::run(&arguments);
    }
    let inner = if arguments.aircraft.is_some() {
        Inner::Flight(Box::new(start_flight(arguments, None)?))
    } else {
        Inner::Launcher(Box::new(launcher::Launcher::new(arguments)))
    };
    let mut shell = Shell {
        inner,
        window: None,
        error: None,
    };
    EventLoop::new()?.run_app(&mut shell)?;
    if let Inner::Flight(app) = &mut shell.inner {
        if let Some(flight) = &app.flight {
            eprintln!("flight state: {:?}", flight.current);
            flight.report(
                weather::wind(&mut app.variables)?,
                weather::conditions(&mut app.variables)?,
            )?;
        }
        if let Some(error) = app.error.take() {
            return Err(error);
        }
    }
    if let Some(error) = shell.error.take() {
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_script::{Host, Reference};

    #[test]
    fn parses_utc_time_with_strict_bounds() {
        assert_eq!(parse_utc_time("23:59:59").unwrap(), 86_399.0);
        assert_eq!(parse_utc_time("07:05").unwrap(), 25_500.0);
        for invalid in ["24:00", "12:60", "3:05", "12:00:60", "12:00:00:00"] {
            assert!(parse_utc_time(invalid).is_err());
        }
    }

    #[test]
    fn approach_start_requires_ils_and_excludes_manual_placement() {
        let base = [
            "openesp",
            "--aircraft",
            "test",
            "--airspeed",
            "80",
            "--vor-latitude",
            "0",
            "--vor-longitude",
            "0",
            "--ils-course",
            "90",
            "--approach-distance",
            "5",
        ];
        let args = Arguments::try_parse_from(base).unwrap();
        assert_eq!(args.approach_distance, Some(5.0));
        assert!(
            Arguments::try_parse_from([
                "openesp",
                "--aircraft",
                "test",
                "--airspeed",
                "80",
                "--approach-distance",
                "5"
            ])
            .is_err()
        );
        let mut conflicting = base.to_vec();
        conflicting.extend(["--height", "500"]);
        assert!(Arguments::try_parse_from(conflicting).is_err());
    }

    #[test]
    fn parses_starting_position_and_heading_for_flight() {
        let args = Arguments::try_parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--airspeed",
            "80",
            "--heading",
            "-90",
            "--start-north",
            "-1000",
            "--start-east",
            "250",
        ])
        .unwrap();
        assert_eq!(args.heading, Some(-90.0));
        assert_eq!(args.start_north, Some(-1000.0));
        assert_eq!(args.start_east, Some(250.0));
        assert!(
            Arguments::try_parse_from(["openesp", "--aircraft", "test", "--heading", "90"])
                .is_err()
        );
    }

    #[test]
    fn validates_msaa_setting() {
        let args =
            Arguments::try_parse_from(["openesp", "--aircraft", "test", "--msaa", "8"]).unwrap();
        assert_eq!(args.msaa, 8);
        assert!(
            Arguments::try_parse_from(["openesp", "--aircraft", "test", "--msaa", "3"]).is_err()
        );
        assert_eq!(
            Arguments::try_parse_from(["openesp", "--aircraft", "test"])
                .unwrap()
                .msaa,
            4
        );
        assert_eq!(
            Arguments::try_parse_from(["openesp", "--aircraft", "test"])
                .unwrap()
                .cloud_divisor,
            2
        );
        assert_eq!(
            Arguments::try_parse_from([
                "openesp",
                "--aircraft",
                "test",
                "--cloud-resolution",
                "full"
            ])
            .unwrap()
            .cloud_divisor,
            1
        );
        assert!(
            Arguments::try_parse_from([
                "openesp",
                "--aircraft",
                "test",
                "--cloud-resolution",
                "eighth"
            ])
            .is_err()
        );
    }

    #[test]
    fn accepts_multiple_vor_stations_on_the_command_line() {
        let args = Arguments::try_parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--vor-station",
            "-33.9,151.2,113.5,40",
            "--vor-station",
            "-34,150,114.0,30,550",
        ])
        .unwrap();
        assert_eq!(args.vor_stations.len(), 2);
        assert_eq!(args.vor_stations[0].latitude, -33.9);
        assert_eq!(args.vor_stations[1].frequency, 114.0);
        assert_eq!(args.vor_stations[0].elevation, 0.0);
        assert_eq!(args.vor_stations[1].elevation, 550.0);
    }

    #[test]
    fn direct_to_requires_both_coordinates() {
        let args = Arguments::try_parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--destination-latitude",
            "-33.9",
            "--destination-longitude",
            "151.2",
        ])
        .unwrap();
        assert_eq!(args.destination_latitude, Some(-33.9));
        assert_eq!(args.destination_longitude, Some(151.2));
        assert!(
            Arguments::try_parse_from([
                "openesp",
                "--aircraft",
                "test",
                "--destination-latitude",
                "-33.9"
            ])
            .is_err()
        );
    }

    #[test]
    fn accepts_negative_geographic_origin() {
        let args = Arguments::try_parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--latitude",
            "-33.9",
            "--longitude",
            "-151.2",
            "--magnetic-declination",
            "-12.5",
        ])
        .unwrap();
        assert_eq!(args.latitude, -33.9);
        assert_eq!(args.longitude, -151.2);
        assert_eq!(args.magnetic_declination, -12.5);
    }

    #[test]
    fn accepts_negative_sea_level_temperatures() {
        let args = Arguments::try_parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--sea-level-temperature",
            "-20",
        ])
        .unwrap();
        assert_eq!(args.sea_level_temperature, -20.0);
    }

    #[test]
    fn parses_startup_events_with_finite_optional_values() {
        let event = parse_event("flaps_down").unwrap();
        assert_eq!(event.name, "FLAPS_DOWN");
        assert_eq!(event.value, 0.0);
        let event = parse_event(" FLAPS_SET = 8191.5 ").unwrap();
        assert_eq!(event.value, 8191.5);
        for text in ["", "=1", "FLAPS_SET=NaN", "FLAPS_SET=inf", "FLAPS_SET=1=2"] {
            assert!(parse_event(text).is_err(), "{text}");
        }
    }

    #[test]
    fn releases_captured_panel_without_a_cursor() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("panel");
        std::fs::create_dir_all(directory.join("example")).unwrap();
        std::fs::write(directory.join("panel.cfg"), "[VCockpit01]\nsize_mm=1,1\npixel_size=1,1\ntexture=$test\ngauge00=example!button,0,0,1,1").unwrap();
        std::fs::write(directory.join("example/button.xml"), r#"<Gauge><Size X="1" Y="1"/><MouseArea><Size X="1" Y="1"/><MouseClick><ClickType>LeftSingle+LeftRelease</ClickType><Script>(M:Event) 'LeftSingle' scmp 0 == if{ 1 (&gt;L:Pressed) } (M:Event) 'LeftRelease' scmp 0 == if{ 0 (&gt;L:Pressed) (L:Releases) ++ (&gt;L:Releases) }</Script></MouseClick></MouseArea></Gauge>"#).unwrap();
        let panel = esp_assets::panel::Panel::load(root.path(), None)
            .unwrap()
            .unwrap();
        let image = esp_assets::gauge::load_panel(&panel, "$test")
            .unwrap()
            .unwrap();
        let areas = image.mouse_areas_at(0.5, 0.5);
        let mut variables = Variables::default();
        image
            .mouse_event(MouseEvent::LeftSingle, &areas, [0.5, 0.5], &mut variables)
            .unwrap();
        let empty_model = || esp_assets::Model {
            compat: Default::default(),
            nodes: vec![],
            materials: vec![],
            lods: vec![],
            animations: vec![],
            visibility: vec![],
            mouse_rectangles: vec![],
            effects: vec![],
            updates: vec![],
            input_events: vec![],
            behavior_diagnostics: vec![],
        };
        let (_, loaded) = mpsc::channel();
        let mut app = App {
            arguments: Arguments::parse_from(["openesp", "--aircraft", "unused"]),
            loaded,
            window: None,
            renderer: None,
            terrain_stream: None,
            terrain_mesh: None,
            autogen_stream: None,
            aircraft: Some(Aircraft {
                title: "test".into(),
                paths: None,
                flaps: vec![],
                electrical: esp_formats::cfg::electrical::Electrical::from_config(
                    &esp_formats::cfg::Config::parse("").unwrap(),
                )
                .unwrap(),
                exterior: empty_model(),
                interior: None,
                panel: Some(panel),
                panel_images: [("$TEST".into(), image)].into(),
                eyepoint: None,
                texture_directories: vec![],
                ground_offset_m: None,
                static_pitch_deg: None,
                initial_variables: vec![],
            }),
            instruments: None,
            flight: None,
            audio: None,
            speed_limits: None,
            exterior_state: None,
            interior_state: None,
            variables,
            simconnect: None,
            simconnect_facilities: Vec::new(),
            simconnect_camera: esp_simconnect::CameraOffset::default(),
            simconnect_facilities_scan: None,
            simconnect_facilities_centre: None,
            simconnect_overlay: simconnect_overlay::Painter::new(),
            simconnect_ai: ai::AiTraffic::new(Vec::new()),
            simconnect_open_menu: None,
            live_weather: None,
            weather_position: None,
            weather_stations: Vec::new(),
            weather_model: None,
            weather_taf: None,
            weather_applied_at: None,
            cloud_drift: esp_weather::CloudDrift::default(),
            clock: Clock::default(),
            sim_time: SimTime::new(0.0).unwrap(),
            door_open: false,
            reported_diagnostics: HashSet::new(),
            camera: Camera::looking_at(DVec3::ZERO, DVec3::Z),
            keys: HashSet::new(),
            keyboard_axes: [0.0; 3],
            gamepad: gamepad::Gamepad::new(None),
            braking: [false; 2],
            mouse_look: true,
            cursor: None,
            pressed_panel: Some(("$TEST".into(), areas, [0.5, 0.5])),
            pressed_model: None,
            repeat_at: Some(Instant::now()),
            last_frame: Instant::now(),
            frames: 0,
            script: Vec::new(),
            script_next: 0,
            script_time: 0.0,
            panel_window_image: None,
            error: None,
            _external_apps: None,
            _simconnect_registry: None,
        };
        app.cockpit_mouse(MouseEvent::LeftRelease).unwrap();
        assert!(app.pressed_panel.is_none());
        assert!(app.repeat_at.is_none());
        assert_eq!(
            app.variables
                .read(&Reference::new('L', "Pressed", None))
                .unwrap(),
            Value::Number(0.0)
        );
        assert_eq!(
            app.variables
                .read(&Reference::new('L', "Releases", None))
                .unwrap(),
            Value::Number(1.0)
        );
        app.cockpit_mouse(MouseEvent::LeftRelease).unwrap();
        assert_eq!(
            app.variables
                .read(&Reference::new('L', "Releases", None))
                .unwrap(),
            Value::Number(1.0)
        );
        let mut model = empty_model();
        model
            .mouse_rectangles
            .push(esp_assets::ModelMouseRectangle {
                flags: 1 << 17,
                key_event: Some(0x102f0),
                node: None,
                callbacks: vec![],
            });
        app.aircraft.as_mut().unwrap().interior = Some(model);
        app.pressed_model = Some(0);
        app.repeat_at = Some(Instant::now());
        app.cockpit_mouse(MouseEvent::LeftRelease).unwrap();
        assert!(app.pressed_model.is_none());
        assert!(app.repeat_at.is_none());
        let reference = Reference::new('A', "AUTOPILOT FLIGHT DIRECTOR ACTIVE", Some("bool"));
        assert_eq!(app.variables.read(&reference).unwrap(), Value::Number(1.0));
        app.cockpit_mouse(MouseEvent::LeftRelease).unwrap();
        assert_eq!(app.variables.read(&reference).unwrap(), Value::Number(1.0));
    }
}
