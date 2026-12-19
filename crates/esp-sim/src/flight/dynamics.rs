use super::*;

/// Indexed engine variable names without allocating per step. Engines
/// beyond four fall back to a formatted name.
fn indexed_name<'a>(
    names: [&'static str; 4],
    prefix: &str,
    index: u32,
) -> std::borrow::Cow<'a, str> {
    match names.get((index as usize).wrapping_sub(1)) {
        Some(name) => std::borrow::Cow::Borrowed(name),
        None => std::borrow::Cow::Owned(format!("{prefix}:{index}")),
    }
}

const THROTTLE_NAMES: [&str; 4] = [
    "GENERAL ENG THROTTLE LEVER POSITION:1",
    "GENERAL ENG THROTTLE LEVER POSITION:2",
    "GENERAL ENG THROTTLE LEVER POSITION:3",
    "GENERAL ENG THROTTLE LEVER POSITION:4",
];
const SELECTOR_NAMES: [&str; 4] = [
    "FUEL TANK SELECTOR:1",
    "FUEL TANK SELECTOR:2",
    "FUEL TANK SELECTOR:3",
    "FUEL TANK SELECTOR:4",
];
const FUEL_VALVE_NAMES: [&str; 4] = [
    "GENERAL ENG FUEL VALVE:1",
    "GENERAL ENG FUEL VALVE:2",
    "GENERAL ENG FUEL VALVE:3",
    "GENERAL ENG FUEL VALVE:4",
];
const MIXTURE_NAMES: [&str; 4] = [
    "GENERAL ENG MIXTURE LEVER POSITION:1",
    "GENERAL ENG MIXTURE LEVER POSITION:2",
    "GENERAL ENG MIXTURE LEVER POSITION:3",
    "GENERAL ENG MIXTURE LEVER POSITION:4",
];
const MAGNETO_LEFT_NAMES: [&str; 4] = [
    "RECIP ENG LEFT MAGNETO:1",
    "RECIP ENG LEFT MAGNETO:2",
    "RECIP ENG LEFT MAGNETO:3",
    "RECIP ENG LEFT MAGNETO:4",
];
const MAGNETO_RIGHT_NAMES: [&str; 4] = [
    "RECIP ENG RIGHT MAGNETO:1",
    "RECIP ENG RIGHT MAGNETO:2",
    "RECIP ENG RIGHT MAGNETO:3",
    "RECIP ENG RIGHT MAGNETO:4",
];
const STARTER_NAMES: [&str; 4] = [
    "GENERAL ENG STARTER:1",
    "GENERAL ENG STARTER:2",
    "GENERAL ENG STARTER:3",
    "GENERAL ENG STARTER:4",
];
const STARTER_CIRCUIT_NAMES: [&str; 4] = [
    "CIRCUIT STARTER ON:1",
    "CIRCUIT STARTER ON:2",
    "CIRCUIT STARTER ON:3",
    "CIRCUIT STARTER ON:4",
];
const STARTER_ACTIVE_NAMES: [&str; 4] = [
    "GENERAL ENG STARTER ACTIVE:1",
    "GENERAL ENG STARTER ACTIVE:2",
    "GENERAL ENG STARTER ACTIVE:3",
    "GENERAL ENG STARTER ACTIVE:4",
];
const PROP_LEVER_NAMES: [&str; 4] = [
    "GENERAL ENG PROPELLER LEVER POSITION:1",
    "GENERAL ENG PROPELLER LEVER POSITION:2",
    "GENERAL ENG PROPELLER LEVER POSITION:3",
    "GENERAL ENG PROPELLER LEVER POSITION:4",
];

impl Flight {
    pub fn advance(&mut self, dt: f64, variables: &mut Variables) -> Result<()> {
        ensure!(
            dt.is_finite() && (0.0..=0.25).contains(&dt),
            "invalid aircraft timestep"
        );
        let wind = crate::weather::wind(variables)?;
        let weather = crate::weather::conditions(variables)?;
        let [rain, snow] = crate::weather::precipitation(variables);
        let surface_condition = self.surface_condition.advance(
            dt,
            rain,
            snow,
            weather.at(self.origin_elevation)?.temperature - 273.15,
        )?;
        let altitude = self.msl_altitude(&self.current);
        let moisture = crate::weather::icing_moisture(variables, altitude, self.origin_elevation);
        let deice_switch = variables
            .read(&Reference::new(
                'A',
                "STRUCTURAL DEICE SWITCH",
                Some("bool"),
            ))
            .ok()
            .and_then(|value| value.number().ok())
            .is_some_and(|value| value != 0.0);
        let structural_ice = crate::weather::structural_ice(
            self.structural_ice,
            dt,
            weather.at(altitude)?.temperature - 273.15,
            moisture,
            self.structural_deice_available && deice_switch,
        )?;
        let enabled = |variables: &mut Variables, name| {
            variables
                .read(&Reference::new('A', name, Some("bool")))
                .ok()
                .and_then(|value| value.number().ok())
                .is_some_and(|value| value != 0.0)
        };
        let pitot_heat =
            enabled(variables, "PITOT HEAT") && enabled(variables, "CIRCUIT PITOT HEAT ON");
        // Small probes ice and clear more quickly than the whole airframe.
        let pitot_ice = crate::weather::structural_ice(
            self.pitot_ice,
            dt * 8.0,
            weather.at(altitude)?.temperature - 273.15,
            moisture,
            false,
        )? * if pitot_heat {
            (-dt * 8.0 * self.pitot_heat_effectiveness / 180.0).exp()
        } else {
            1.0
        };
        let pitot_ice_blocked = if self.pitot_ice_blocked {
            pitot_ice > 0.1
        } else {
            pitot_ice >= 0.5
        };
        let hydraulic_fraction = self
            .hydraulics
            .as_ref()
            .map(|h| h.update(variables))
            .transpose()?;
        variables.advance_flaps(dt, hydraulic_fraction)?;
        let spoiler_power = match self.spoiler_system_type {
            Some(0) => f64::from(
                variables
                    .read(&Reference::new(
                        'A',
                        "ELECTRICAL MAIN BUS VOLTAGE",
                        Some("volts"),
                    ))
                    .ok()
                    .and_then(|v| v.number().ok())
                    .is_some_and(|v| v > 0.0),
            ),
            Some(1) => hydraulic_fraction.unwrap_or(1.0),
            Some(4) => 0.0,
            _ => 1.0,
        };
        let armed = variables
            .read(&Reference::new('A', "SPOILERS ARMED", Some("bool")))?
            .number()?
            != 0.0;
        let mut throttles_idle = true;
        if let Some(engines) = &self.engines {
            for index in engines.indices() {
                let position = variables
                    .read(&Reference::new(
                        'A',
                        &indexed_name(THROTTLE_NAMES, "GENERAL ENG THROTTLE LEVER POSITION", index),
                        Some("percent over 100"),
                    ))?
                    .number()?;
                throttles_idle &= position <= 0.05;
            }
        }
        let ground_speed = self.current.velocity.truncate().length() * 3600.0 / 1852.0;
        let handle = variables
            .read(&Reference::new(
                'A',
                "SPOILERS HANDLE POSITION",
                Some("percent over 100"),
            ))?
            .number()?;
        ensure!((0.0..=1.0).contains(&handle), "invalid spoiler handle");
        if self.spoiler_auto_deployed && handle < 1.0 {
            self.spoiler_auto_deployed = false;
        }
        if self.spoiler_auto_deployed
            && (!armed
                || !throttles_idle
                || (self.auto_spoiler_auto_retracts && ground_speed < self.auto_spoiler_min_speed))
        {
            self.spoiler_auto_deployed = false;
            variables.set_number("SPOILERS HANDLE POSITION", "percent over 100", 0.0);
        }
        if !self.on_ground && !self.spoiler_auto_deployed {
            self.spoiler_airborne = true;
        }
        if self.on_ground && self.spoiler_airborne {
            self.spoiler_airborne = false;
            if self.auto_spoiler_available
                && armed
                && throttles_idle
                && ground_speed >= self.auto_spoiler_min_speed
            {
                self.spoiler_auto_deployed = true;
                variables.set_number("SPOILERS HANDLE POSITION", "percent over 100", 1.0);
            }
        }
        let flap_handle = variables.flap_handle_fraction();
        let elevator_input = variables.control_input("ELEVATOR DEFLECTION PCT")?;
        let aileron_input = variables.control_input("AILERON LEFT DEFLECTION PCT")?;
        let right_input = if variables.has_control_input("AILERON RIGHT DEFLECTION PCT") {
            variables.control_input("AILERON RIGHT DEFLECTION PCT")?
        } else {
            -aileron_input
        };
        let rudder_input = variables.control_input("RUDDER DEFLECTION PCT")?;
        ensure!(
            [elevator_input, aileron_input, right_input, rudder_input]
                .iter()
                .all(|value| value.is_finite() && (-1.0..=1.0).contains(value)),
            "invalid flight control input"
        );
        let mut autopilot_inputs = AutopilotInputs::from_state(&self.current)?;
        autopilot_inputs.altitude = self.msl_altitude(&self.current);
        let air_now = weather.at(self.msl_altitude(&self.current))?;
        let tas = self.current.air_velocity(wind).length();
        autopilot_inputs.indicated_airspeed_knots =
            air_now.calibrated_airspeed(self.current.air_velocity(wind).x.max(0.0))? * 3600.0
                / 1852.0;
        autopilot_inputs.mach = tas / air_now.sound_speed;
        // The autopilot drives fixed-wing surfaces; it has no
        // collective or cyclic output, so it stays off a helicopter.
        let autopilot = if self.helicopter.is_some() {
            crate::autopilot::Output::default()
        } else {
            self.autopilot.update(dt, autopilot_inputs, variables)?
        };
        if let Some(throttle) = autopilot.throttle
            && let Some(engines) = &self.engines
        {
            for index in engines.indices() {
                variables.set_number(
                    &format!("GENERAL ENG THROTTLE LEVER POSITION:{index}"),
                    "percent",
                    throttle * 100.0,
                );
            }
        }
        let elevator_input = autopilot.elevator.unwrap_or(elevator_input);
        let aileron_input = autopilot.aileron.unwrap_or(aileron_input);
        let right_input = autopilot.aileron.map_or(right_input, |aileron| -aileron);
        let mut control = |name| -> Result<f64> {
            Ok(variables
                .read(&Reference::new('A', name, Some("percent over 100")))?
                .number()?)
        };
        let spoiler_handle = control("SPOILERS HANDLE POSITION")?;
        let gear_handle = control("GEAR HANDLE POSITION")? != 0.0;
        let air = weather.at(self.msl_altitude(&self.current))?;
        let ias =
            air.calibrated_airspeed(self.current.air_velocity(wind).x.max(0.0))? * 3600.0 / 1852.0;
        let gear_power = match self.gear.system_type() {
            Some(0) => f64::from(
                control("CIRCUIT GEAR MOTOR ON")
                    .ok()
                    .is_some_and(|v| v != 0.0),
            ),
            Some(1) => hydraulic_fraction.unwrap_or(1.0),
            Some(4) => 0.0,
            _ => 1.0,
        };
        if gear_power > 0.0 {
            self.gear
                .advance(gear_handle || self.on_ground, ias, dt * gear_power)?;
        }
        ensure!(
            (0.0..=1.0).contains(&spoiler_handle),
            "invalid spoiler handle"
        );
        let pressure = hydraulic_fraction.unwrap_or(1.0);
        let authority = self
            .hydraulic_boost
            .map(|boost| 1.0 - boost * (1.0 - pressure));
        let aileron = aileron_input * authority[1];
        let targets = self.model.as_ref().map_or([0.0; 2], |model| {
            model.spoiler_targets(spoiler_handle, aileron, flap_handle)
        });
        let travel = if dt == 0.0 || spoiler_power == 0.0 {
            0.0
        } else if self.spoiler_extension_time > 0.0 {
            dt / self.spoiler_extension_time * spoiler_power
        } else {
            1.0
        };
        for (surface, target) in self.spoiler_surfaces.iter_mut().zip(targets) {
            *surface += (target - *surface).clamp(-travel, travel);
        }
        let spoilers = (self.spoiler_surfaces[0] + self.spoiler_surfaces[1]) * 0.5;
        // Alpha rate for the cl_adot and cm_adot derivatives, filtered
        // because it is a finite difference of the flight state. One
        // step of lag keeps it explicit inside the RK4 force calls.
        if dt > 0.0 {
            let velocity = self.current.air_velocity(wind);
            if velocity.length() > 5.0 {
                let alpha = velocity.z.atan2(velocity.x);
                if let Some(previous) = self.previous_alpha {
                    let delta = (alpha - previous + std::f64::consts::PI)
                        .rem_euclid(2.0 * std::f64::consts::PI)
                        - std::f64::consts::PI;
                    let raw = (delta / dt).clamp(-3.0, 3.0);
                    self.alpha_dot += (raw - self.alpha_dot) * (1.0 - (-dt / 0.08).exp());
                }
                self.previous_alpha = Some(alpha);
            }
        }
        let controls = Controls {
            elevator: elevator_input * authority[0],
            aileron,
            rudder: rudder_input * authority[2],
            elevator_trim: control("ELEVATOR TRIM PCT")?,
            aileron_trim: control("AILERON TRIM PCT")?,
            rudder_trim: control("RUDDER TRIM PCT")?,
            spoilers,
            spoiler_difference: self.spoiler_surfaces[0] - self.spoiler_surfaces[1],
            gear: self.gear.extension(),
            ground_height: None,
            sound_speed: None,
            structural_ice: self.structural_ice,
            alpha_dot: self.alpha_dot,
        };
        let ground_controls = GroundControls {
            steering: rudder_input,
            brakes: [
                control("BRAKE LEFT POSITION")?,
                control("BRAKE RIGHT POSITION")?,
            ],
            parking_brake: control("BRAKE PARKING POSITION")? != 0.0,
        };
        variables.set_control_surfaces([
            controls.elevator,
            aileron,
            right_input * authority[1],
            controls.rudder,
        ]);
        variables.set_number(
            "ELEVATOR TRIM POSITION",
            "radians",
            controls.elevator_trim
                * self
                    .model
                    .as_ref()
                    .map_or(0.0, |model| model.elevator_trim_limit()),
        );
        let lateral_trim = self
            .model
            .as_ref()
            .map_or([0.0; 2], |model| model.lateral_trim_angles(controls));
        for (name, angle) in ["AILERON TRIM", "RUDDER TRIM"]
            .into_iter()
            .zip(lateral_trim)
        {
            variables.set_number(name, "radians", angle);
        }
        for (name, position) in ["SPOILERS LEFT POSITION", "SPOILERS RIGHT POSITION"]
            .into_iter()
            .zip(self.spoiler_surfaces)
        {
            variables.set_number(name, "percent over 100", position);
        }
        self.flaps.clear();
        self.flaps.extend(variables.flap_angles());
        let mut new_loading = None;
        let mut power_fractions = Vec::new();
        let mut selectors = Vec::new();
        if let Some(engines) = &mut self.engines {
            self.commands.clear();
            let master_ignition = !self.master_ignition_available
                || variables
                    .read(&Reference::new('A', "MASTER IGNITION SWITCH", Some("bool")))?
                    .number()?
                    != 0.0;
            let ignition_mode = if engines.is_piston() {
                0.0
            } else {
                variables
                    .read(&Reference::new(
                        'A',
                        "TURB ENG IGNITION SWITCH",
                        Some("enum"),
                    ))?
                    .number()?
            };
            ensure!(
                ignition_mode.fract() == 0.0 && (0.0..=2.0).contains(&ignition_mode),
                "invalid turbine ignition switch position"
            );
            let ignition_power = if engines.is_piston() {
                false
            } else {
                match variables.read(&Reference::new(
                    'A',
                    "ELECTRICAL MAIN BUS VOLTAGE",
                    Some("volts"),
                )) {
                    Ok(value) => value.number()? > 0.0,
                    Err(esp_script::Error::Variable(_)) => false,
                    Err(error) => return Err(error.into()),
                }
            };
            let mut any_ignition = false;
            for index in engines.indices() {
                let throttle = variables
                    .read(&Reference::new(
                        'A',
                        &indexed_name(THROTTLE_NAMES, "GENERAL ENG THROTTLE LEVER POSITION", index),
                        Some("percent over 100"),
                    ))?
                    .number()?;
                let selector_index = if self.fuel_selectors <= 1 {
                    1
                } else {
                    index.min(self.fuel_selectors)
                };
                let selector = if self.fuel_selectors == 0 {
                    1
                } else {
                    variables
                        .read(&Reference::new(
                            'A',
                            &indexed_name(SELECTOR_NAMES, "FUEL TANK SELECTOR", selector_index),
                            Some("enum"),
                        ))?
                        .number()? as u32
                };
                selectors.push(selector);
                let fuel_valve = master_ignition
                    && self.weights.selected_fuel(&self.loading, selector) > 0.0
                    && variables
                        .read(&Reference::new(
                            'A',
                            &indexed_name(FUEL_VALVE_NAMES, "GENERAL ENG FUEL VALVE", index),
                            Some("bool"),
                        ))?
                        .number()?
                        != 0.0;
                let (mixture, magnetos) = if engines.is_piston() {
                    let mixture = variables
                        .read(&Reference::new(
                            'A',
                            &indexed_name(
                                MIXTURE_NAMES,
                                "GENERAL ENG MIXTURE LEVER POSITION",
                                index,
                            ),
                            Some("percent over 100"),
                        ))?
                        .number()?;
                    let mut magnetos = [false; 2];
                    for (active, names) in magnetos
                        .iter_mut()
                        .zip([MAGNETO_LEFT_NAMES, MAGNETO_RIGHT_NAMES])
                    {
                        *active = variables
                            .read(&Reference::new(
                                'A',
                                &indexed_name(names, "RECIP ENG LEFT MAGNETO", index),
                                Some("bool"),
                            ))?
                            .number()?
                            != 0.0;
                    }
                    if !master_ignition {
                        magnetos = [false; 2];
                    }
                    (mixture, magnetos)
                } else {
                    (1.0, [true; 2])
                };
                let starter = {
                    let requested = variables
                        .read(&Reference::new(
                            'A',
                            &indexed_name(STARTER_NAMES, "GENERAL ENG STARTER", index),
                            Some("bool"),
                        ))?
                        .number()?
                        != 0.0;
                    let powered = variables
                        .read(&Reference::new(
                            'A',
                            &indexed_name(STARTER_CIRCUIT_NAMES, "CIRCUIT STARTER ON", index),
                            Some("bool"),
                        ))
                        .ok()
                        .and_then(|v| v.number().ok())
                        .is_some_and(|v| v != 0.0);
                    let active = requested && powered;
                    variables.set_number(
                        &indexed_name(STARTER_ACTIVE_NAMES, "GENERAL ENG STARTER ACTIVE", index),
                        "bool",
                        f64::from(active),
                    );
                    active
                };
                let ignition = master_ignition
                    && !engines.is_piston()
                    && (ignition_mode == 2.0 && ignition_power || ignition_mode == 1.0 && starter);
                any_ignition |= ignition;
                let prop_lever = variables
                    .read(&Reference::new(
                        'A',
                        &indexed_name(
                            PROP_LEVER_NAMES,
                            "GENERAL ENG PROPELLER LEVER POSITION",
                            index,
                        ),
                        Some("percent over 100"),
                    ))
                    .ok()
                    .and_then(|value| value.number().ok())
                    .filter(|value| value.is_finite())
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0);
                self.commands.push(Command {
                    throttle,
                    fuel_valve,
                    mixture,
                    prop_lever,
                    magnetos,
                    starter,
                    ignition,
                });
            }
            if !engines.is_piston() {
                variables.set_number("TURB ENG IGNITION ON", "bool", f64::from(any_ignition));
            }
            let air = weather.at(self.origin_elevation - self.current.position.z)?;
            let velocity = self.current.air_velocity(wind);
            engines.advance(
                dt,
                &air,
                velocity,
                &self.commands,
                self.loading.usable_fuel_gallons > 0.0,
            )?;
            let mass_per_gallon = self.loading.fuel_pounds_per_gallon * 0.45359237;
            let mut demands = Vec::new();
            let mut loading = None;
            for (index, _) in engines.indices().enumerate() {
                demands.push(
                    engines
                        .output(index, &air, velocity)?
                        .fuel_kilograms_per_second()
                        * dt,
                );
            }
            power_fractions.resize(demands.len(), 1.0);
            for (index, &selector) in selectors.iter().enumerate() {
                if selectors[..index].contains(&selector) {
                    continue;
                }
                let demand: f64 = demands
                    .iter()
                    .zip(&selectors)
                    .filter(|(_, route)| **route == selector)
                    .map(|(&demand, _)| demand)
                    .sum();
                if demand == 0.0 {
                    continue;
                }
                let previous = loading.as_ref().unwrap_or(&self.loading);
                let requested = demand / mass_per_gallon;
                let supplied = self
                    .weights
                    .selected_fuel(previous, selector)
                    .min(requested);
                let fraction = (supplied / requested).clamp(0.0, 1.0);
                for (engine_fraction, &route) in power_fractions.iter_mut().zip(&selectors) {
                    if route == selector {
                        *engine_fraction = fraction;
                    }
                }
                loading = Some(self.weights.burn_selected(
                    previous,
                    selector,
                    requested,
                    self.payload,
                )?);
            }
            new_loading = loading;
        }
        let surface_elevation = self.surface_at(&self.current).elevation;
        if let Some(rotor) = &mut self.helicopter {
            let read = |variables: &mut Variables, name: &str, unit: &str| -> Option<f64> {
                variables
                    .read(&Reference::new('A', name, Some(unit)))
                    .ok()
                    .and_then(|value| value.number().ok())
                    .filter(|value| value.is_finite())
            };
            let collective = read(variables, "COLLECTIVE POSITION", "percent over 100")
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let lever = read(
                variables,
                "GENERAL ENG THROTTLE LEVER POSITION:1",
                "percent over 100",
            )
            .unwrap_or(if rotor.running { 1.0 } else { 0.0 })
            .clamp(0.0, 1.0);
            let governor =
                read(variables, "ROTOR GOV SWITCH POS", "bool").is_some_and(|value| value != 0.0);
            let clutch =
                read(variables, "ROTOR CLUTCH SWITCH POS", "bool").is_none_or(|value| value != 0.0);
            let brake = read(variables, "ROTOR BRAKE HANDLE POS", "percent over 100")
                .is_some_and(|value| value > 0.5);
            let selector =
                read(variables, "FUEL TANK SELECTOR:1", "enum").map_or(1, |value| value as u32);
            // Stick back is elevator-positive and tilts the disc
            // back; right stick and right pedal are positive. A
            // mild stability augmentation tilts the disc back toward
            // level as the fuselage pitches and banks, as the SAS on
            // many helicopters does; full stick still overrides it.
            let (_, pitch, bank) = self.current.orientation.to_euler(EulerRot::ZYX);
            rotor.controls = esp_physics::helicopter::Controls {
                collective,
                cyclic_pitch: (-controls.elevator + 2.5 * pitch).clamp(-1.0, 1.0),
                cyclic_roll: (aileron - 2.5 * bank).clamp(-1.0, 1.0),
                pedal: controls.rudder,
                throttle: if clutch {
                    if governor { 1.0 } else { lever }
                } else {
                    0.0
                },
                rotor_brake: brake,
            };
            let hub_height = rotor.hub_height(&self.current, surface_elevation);
            let fuel_available = self.weights.selected_fuel(&self.loading, selector) > 0.0;
            rotor.advance(
                dt,
                air.density,
                self.current.air_velocity(wind),
                self.current.angular_velocity,
                hub_height,
                fuel_available,
            )?;
            let gallons = rotor.fuel_kilograms_per_second * dt
                / (self.loading.fuel_pounds_per_gallon * 0.45359237);
            if gallons > 0.0 {
                new_loading = Some(self.weights.burn_selected(
                    &self.loading,
                    selector,
                    gallons,
                    self.payload,
                )?);
            }
        }
        let mut next = self.current;
        let max_step =
            if self
                .gear
                .clearance(&next, self.loading.cg, self.surface_at(&next).elevation)
                < 10.0
            {
                1.0 / 240.0
            } else {
                1.0 / 60.0
            };
        let steps = (dt / max_step).ceil().max(1.0) as u32;
        for _ in 0..steps {
            let before = next;
            next = esp_physics::flight::integrate(
                &next,
                &self.loading.mass,
                dt / f64::from(steps),
                DVec3::Z * 9.80665,
                |state| {
                    let surface = self.surface_at(state);
                    let air = weather.at(self.msl_altitude(state))?;
                    let mut controls = controls;
                    controls.sound_speed = Some(air.sound_speed);
                    let mut loads = esp_physics::flight::Wrench::default();
                    if let Some(model) = &self.model {
                        controls.ground_height =
                            Some(model.wing_height(state, self.loading.cg, surface.elevation));
                        loads = model.forces(
                            state.air_velocity(wind),
                            state.angular_velocity,
                            air.density,
                            controls,
                            &self.flaps,
                            self.loading.cg,
                        )?;
                    }
                    if let Some(rotor) = &self.helicopter {
                        let hub_height = rotor.hub_height(state, surface.elevation);
                        let wrench = rotor.wrench(
                            air.density,
                            state.air_velocity(wind),
                            state.angular_velocity,
                            hub_height,
                        )?;
                        loads.force += wrench.force;
                        loads.moment += wrench.moment;
                    }
                    if let Some(engines) = &self.engines {
                        let thrust = engines.wrench(
                            &air,
                            state.air_velocity(wind),
                            state.angular_velocity,
                            self.loading.cg,
                            &power_fractions,
                        )?;
                        loads.force += thrust.force;
                        loads.moment += thrust.moment;
                        if let Some(model) = &self.model {
                            let velocity = state.air_velocity(wind);
                            let wash = engines.tail_wash(&air, velocity, &power_fractions)?;
                            let wash_loads = model.tail_wash_forces(
                                (velocity, wash),
                                state.angular_velocity,
                                air.density,
                                controls,
                                &self.flaps,
                                self.loading.cg,
                            )?;
                            loads.force += wash_loads.force;
                            loads.moment += wash_loads.moment;
                        }
                    }
                    let ground =
                        self.gear
                            .forces(state, self.loading.cg, surface, ground_controls)?;
                    loads.force += ground.wrench.force;
                    loads.moment += ground.wrench.moment;
                    Ok(loads)
                },
            )?
            .into();
            let surface = self.surface_at(&next);
            self.gear.solve_friction(
                &mut next,
                &self.loading.mass,
                self.loading.cg,
                surface,
                ground_controls,
                dt / f64::from(steps),
            )?;
            self.gear.advance_wheel_motion(
                &next,
                self.loading.cg,
                surface,
                ground_controls,
                dt / f64::from(steps),
            )?;
            if let Some(impact) = self.gear.impact(&before, &next, self.loading.cg, surface) {
                ensure!(
                    !impact.scrape,
                    "scrape contact {} reached the ground; scrape forces are not simulated yet",
                    impact.index
                );
                anyhow::bail!(
                    "ground impact at contact {}: {:.2} m/s exceeds configured {:.2} m/s damage threshold",
                    impact.index,
                    impact.speed,
                    impact.damage_speed
                );
            }
        }
        ensure!(
            next.position.z + self.surface_at(&next).elevation < 0.0,
            "aircraft center of gravity penetrated the ground"
        );
        crate::navigation::publish_acceleration(&self.current, &next, dt, variables)?;
        self.previous = self.current;
        self.previous_cg = self.loading.cg;
        if let Some(loading) = new_loading {
            next.rebase(loading.cg - self.loading.cg)?;
            self.loading = loading;
            let mut exhausted = false;
            for (command, &selector) in self.commands.iter_mut().zip(&selectors) {
                if command.fuel_valve && self.weights.selected_fuel(&self.loading, selector) == 0.0
                {
                    command.fuel_valve = false;
                    exhausted = true;
                }
            }
            if exhausted && let Some(engines) = &mut self.engines {
                engines.advance(
                    0.0,
                    &weather.at(self.origin_elevation - next.position.z)?,
                    next.air_velocity(wind),
                    &self.commands,
                    self.loading.usable_fuel_gallons > 0.0,
                )?;
            }
        }
        self.current = next;
        self.surface_condition = surface_condition;
        self.structural_ice = structural_ice;
        self.pitot_ice = pitot_ice;
        self.pitot_ice_blocked = pitot_ice_blocked;
        variables.set_number("PITOT ICE PCT", "percent", pitot_ice * 100.0);
        variables.set_number(
            "OPENESP PITOT ICE BLOCKED",
            "bool",
            f64::from(pitot_ice_blocked),
        );
        self.on_ground = self
            .gear
            .forces(
                &self.current,
                self.loading.cg,
                self.surface_at(&self.current),
                ground_controls,
            )?
            .on_ground;
        self.publish_loading(variables);
        self.publish_engines(variables)?;
        Ok(())
    }
}
