use anyhow::{Result, ensure};
use esp_formats::cfg::electrical::Electrical as Definition;
use esp_script::Reference;

use esp_physics::variables::VariableStore;

pub struct Electrical {
    definition: Definition,
}

impl Electrical {
    pub fn new(definition: Definition) -> Self {
        Self { definition }
    }

    pub fn engine_indices(&self) -> Vec<u32> {
        self.definition
            .generators
            .iter()
            .map(|g| g.engine)
            .collect()
    }

    pub fn initialize(&self, variables: &mut dyn VariableStore, running: bool) {
        variables.set_number(
            "ELECTRICAL BATTERY ESTIMATED CAPACITY PCT",
            "percent",
            100.0,
        );
        variables.set_number(
            "OPENESP BATTERY CAPACITY",
            "number",
            self.definition.battery_capacity_ah,
        );
        for (name, active) in [
            ("ELECTRICAL MASTER BATTERY", running),
            ("AVIONICS MASTER SWITCH", running),
            ("ELECTRICAL BATTERY BUS CONTACT SWITCH", true),
        ] {
            variables.set_number(name, "bool", f64::from(active));
        }
        for generator in &self.definition.generators {
            let index = generator.engine;
            variables.set_number(
                &format!("GENERAL ENG GENERATOR SWITCH:{index}"),
                "bool",
                f64::from(running),
            );
            variables.set_number(
                &format!("ELECTRICAL GENALT BUS CONTACT SWITCH:{index}"),
                "bool",
                1.0,
            );
        }
    }

    pub fn update(&self, variables: &mut dyn VariableStore) -> Result<()> {
        let read = |variables: &mut dyn VariableStore, name: &str| -> Result<bool> {
            Ok(variables
                .read(&Reference::new('A', name, Some("bool")))?
                .number()?
                != 0.0)
        };
        let battery = read(variables, "ELECTRICAL MASTER BATTERY")?;
        let avionics = read(variables, "AVIONICS MASTER SWITCH")?;
        let capacity = variables
            .read(&Reference::new(
                'A',
                "ELECTRICAL BATTERY ESTIMATED CAPACITY PCT",
                Some("percent over 100"),
            ))?
            .number()?
            .clamp(0.0, 1.0);
        let battery_voltage = if capacity <= 0.0 {
            0.0
        } else {
            self.definition.battery_voltage * (0.7 + 0.3 * capacity)
        };
        let mut sources = [0.0_f64; 8];
        // Generator voltage is regulated; battery voltage approximates charge level.
        sources[3] = battery_voltage;
        if battery {
            sources[2] = battery_voltage;
        }
        let mut links = Vec::new();
        let mut generator_capacity = [0.0_f64; 8];
        if read(variables, "ELECTRICAL BATTERY BUS CONTACT SWITCH")? {
            links.push((0, 2));
        }
        for generator in &self.definition.generators {
            let index = generator.engine;
            let switch = read(variables, &format!("GENERAL ENG GENERATOR SWITCH:{index}"))?;
            // An uninstantiated engine has no source of shaft power.
            let combustion = variables
                .read(&Reference::new(
                    'A',
                    &format!("GENERAL ENG COMBUSTION:{index}"),
                    Some("bool"),
                ))
                .ok()
                .map(|v| v.number())
                .transpose()?
                .is_some_and(|v| v != 0.0);
            // Approximate a regulator cut-in and increasing current capability
            // with shaft speed. Legacy integrations without RPM data retain the
            // previous combustion-based behavior.
            let mut shaft_speed = |name: &str| -> Result<Option<f64>> {
                variables
                    .read(&Reference::new(
                        'A',
                        &format!("{name}:{index}"),
                        Some("percent"),
                    ))
                    .ok()
                    .map(|v| v.number().map_err(Into::into))
                    .transpose()
            };
            let piston_speed = shaft_speed("GENERAL ENG PCT MAX RPM")?;
            let turbine_speed = shaft_speed("TURB ENG N2")?;
            let speed_factor = if let Some(percent) = piston_speed {
                ensure!(
                    percent.is_finite() && percent >= 0.0,
                    "invalid generator shaft speed"
                );
                ((percent / 100.0 - 0.15) / 0.25).clamp(0.0, 1.0)
            } else if let Some(percent) = turbine_speed {
                ensure!(
                    percent.is_finite() && percent >= 0.0,
                    "invalid generator shaft speed"
                );
                ((percent / 100.0 - 0.25) / 0.30).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let active = generator.count > 0
                && self.definition.generator_amperes > 0.0
                && self.definition.generator_voltage > 0.0
                && switch
                && combustion
                && speed_factor > 0.0;
            let bus = index as usize + 3;
            ensure!(bus < sources.len(), "generator bus index is out of range");
            if active {
                sources[bus] = self.definition.generator_voltage;
                generator_capacity[bus] =
                    self.definition.generator_amperes * f64::from(generator.count) * speed_factor;
            }
            if read(
                variables,
                &format!("ELECTRICAL GENALT BUS CONTACT SWITCH:{index}"),
            )? {
                links.push((0, bus));
            }
            for name in ["GENERAL ENG GENERATOR ACTIVE", "ELECTRICAL GENALT ACTIVE"] {
                variables.set_number(&format!("{name}:{index}"), "bool", f64::from(active));
            }
            variables.set_number(
                &format!("ELECTRICAL GENALT SWITCH:{index}"),
                "bool",
                f64::from(switch),
            );
            variables.set_number(
                &format!("GENERAL ENG MASTER ALTERNATOR:{index}"),
                "bool",
                f64::from(switch),
            );
        }
        // APU generator and ground power feed the main bus at
        // generator voltage. The APU must be spooled past 95
        // percent with its generator switch on; external power
        // must be available (on the ground) and switched on.
        let optional = |variables: &mut dyn VariableStore, name: &str, unit: &str| -> f64 {
            variables
                .read(&Reference::new('A', name, Some(unit)))
                .ok()
                .and_then(|value| value.number().ok())
                .unwrap_or(0.0)
        };
        let apu_rpm = optional(variables, "APU PCT RPM", "percent");
        let apu_generator_switch = optional(variables, "APU GENERATOR SWITCH", "bool") != 0.0;
        let apu_active =
            apu_generator_switch && apu_rpm >= 95.0 && self.definition.generator_voltage > 0.0;
        variables.set_number("APU GENERATOR ACTIVE", "bool", f64::from(apu_active));
        variables.set_number(
            "APU VOLTS",
            "volts",
            if apu_rpm >= 95.0 {
                self.definition.generator_voltage
            } else {
                0.0
            },
        );
        let on_ground = optional(variables, "SIM ON GROUND", "bool") != 0.0;
        variables.set_number("EXTERNAL POWER AVAILABLE:1", "bool", f64::from(on_ground));
        let external_on = on_ground && optional(variables, "EXTERNAL POWER ON:1", "bool") != 0.0;
        let mut auxiliary_capacity = 0.0;
        if apu_active || external_on {
            sources[0] = sources[0].max(self.definition.generator_voltage);
            auxiliary_capacity = self.definition.generator_amperes.max(100.0);
        }
        let propagate = |voltage: &mut [f64; 8], links: &[(usize, usize)]| {
            for _ in 0..8 {
                for &(a, b) in links {
                    let shared = voltage[a].max(voltage[b]);
                    voltage[a] = shared;
                    voltage[b] = shared;
                }
            }
        };
        propagate(&mut sources, &links);
        let feeder = self
            .definition
            .circuits
            .iter()
            .find(|c| c.name == "avionics_bus")
            .unwrap();
        // The avionics contactor can draw from any source bus except its own
        // output, which would be a self-powered circuit.
        if avionics
            && feeder.bus != 1
            && sources[feeder.bus] > 0.0
            && sources[feeder.bus] >= feeder.minimum_voltage
        {
            sources[1] = sources[feeder.bus];
            links.push((1, feeder.bus));
        }
        if self.definition.always_available {
            sources.fill(
                self.definition
                    .battery_voltage
                    .max(self.definition.generator_voltage),
            );
        }
        for (name, voltage) in [
            ("ELECTRICAL MAIN BUS VOLTAGE", sources[0]),
            ("ELECTRICAL AVIONICS BUS VOLTAGE", sources[1]),
            ("ELECTRICAL BATTERY BUS VOLTAGE", sources[2]),
            ("ELECTRICAL HOT BATTERY BUS VOLTAGE", sources[3]),
            ("ELECTRICAL BATTERY VOLTAGE", battery_voltage),
        ] {
            variables.set_number(name, "volts", voltage);
        }
        for index in 1..=4 {
            variables.set_number(
                &format!("ELECTRICAL GENALT BUS VOLTAGE:{index}"),
                "volts",
                sources[index + 3],
            );
        }
        for circuit in &self.definition.circuits {
            let voltage = sources[circuit.bus];
            let powered = self.definition.always_available
                || (voltage > 0.0 && voltage >= circuit.minimum_voltage);
            variables.set_number(circuit_variable(circuit.name), "bool", f64::from(powered));
        }
        // Legacy circuit amperages are rated loads, so this is an estimate
        // for the switched consumers currently represented by the simulator.
        let mut battery_network = [false; 8];
        battery_network[2] = battery;
        for _ in 0..8 {
            for &(a, b) in &links {
                let connected = battery_network[a] || battery_network[b];
                battery_network[a] = connected;
                battery_network[b] = connected;
            }
        }
        let switch_on = |variables: &mut dyn VariableStore, name: &str| -> bool {
            variables
                .read(&Reference::new('A', name, Some("bool")))
                .ok()
                .and_then(|value| value.number().ok())
                .is_some_and(|value| value != 0.0)
        };
        let pump_powered = switch_on(variables, "CIRCUIT FUEL PUMP ON");
        let mut any_fuel_pump = false;
        for generator in &self.definition.generators {
            let index = generator.engine;
            let active = pump_powered
                && switch_on(variables, &format!("GENERAL ENG FUEL PUMP SWITCH:{index}"));
            variables.set_number(
                &format!("GENERAL ENG FUEL PUMP ON:{index}"),
                "bool",
                f64::from(active),
            );
            any_fuel_pump |= active;
        }
        let mut total_load = 0.0;
        let mut battery_network_load = 0.0;
        for circuit in &self.definition.circuits {
            let enabled = match circuit.name {
                "additional_system" => true,
                "avionics_bus" | "avionics" => avionics,
                "autopilot" => switch_on(variables, "AUTOPILOT MASTER"),
                "pitot_heat" => switch_on(variables, "PITOT HEAT"),
                "fuel_pump" => any_fuel_pump,
                "starter1" | "starter2" | "starter3" | "starter4" => {
                    let index = circuit.name.as_bytes()[7] - b'0';
                    switch_on(variables, &format!("GENERAL ENG STARTER ACTIVE:{index}"))
                }
                "light_nav" => switch_on(variables, "LIGHT NAV"),
                "light_beacon" => switch_on(variables, "LIGHT BEACON"),
                "light_landing" => switch_on(variables, "LIGHT LANDING"),
                "light_taxi" => switch_on(variables, "LIGHT TAXI"),
                "light_strobe" => switch_on(variables, "LIGHT STROBE"),
                "light_panel" => switch_on(variables, "LIGHT PANEL"),
                "light_cabin" => switch_on(variables, "LIGHT CABIN"),
                "light_recognition" => switch_on(variables, "LIGHT RECOGNITION"),
                "light_wing" => switch_on(variables, "LIGHT WING"),
                "light_logo" => switch_on(variables, "LIGHT LOGO"),
                _ => false,
            };
            if enabled
                && sources[circuit.bus] > 0.0
                && sources[circuit.bus] >= circuit.minimum_voltage
            {
                total_load += circuit.amperes;
                if battery_network[circuit.bus] {
                    battery_network_load += circuit.amperes;
                }
            }
        }
        let available_generation: f64 = generator_capacity
            .iter()
            .zip(battery_network)
            .filter_map(|(capacity, connected)| connected.then_some(*capacity))
            .sum::<f64>()
            + if battery_network[0] {
                auxiliary_capacity
            } else {
                0.0
            };
        let battery_load = if battery && !self.definition.always_available {
            let balance = available_generation - battery_network_load;
            if balance < 0.0 {
                if capacity > 0.0 { balance } else { 0.0 }
            } else if self.definition.generator_voltage > battery_voltage {
                balance.min(self.definition.battery_charging_current)
                    * ((1.0 - capacity) * 5.0).clamp(0.0, 1.0)
            } else {
                0.0
            }
        } else {
            0.0
        };
        let mut light_states = 0.0;
        for (name, bit) in [
            ("LIGHT NAV", 1.0),
            ("LIGHT BEACON", 2.0),
            ("LIGHT LANDING", 4.0),
            ("LIGHT TAXI", 8.0),
            ("LIGHT STROBE", 16.0),
            ("LIGHT PANEL", 32.0),
            ("LIGHT RECOGNITION", 64.0),
            ("LIGHT WING", 128.0),
            ("LIGHT LOGO", 256.0),
            ("LIGHT CABIN", 512.0),
        ] {
            if switch_on(variables, name) {
                light_states += bit;
            }
        }
        variables.set_number("LIGHT STATES", "flags", light_states);
        variables.set_number("ELECTRICAL TOTAL LOAD AMPS", "amperes", total_load);
        variables.set_number("ELECTRICAL BATTERY LOAD", "amperes", battery_load);
        Ok(())
    }
}

/// Spool the APU toward 100 percent when switched on, decay to
/// zero when off. Real APU starts take roughly half a minute to
/// generator speed; the starter indication drops out past 50.
pub fn advance_apu(variables: &mut dyn VariableStore, dt: f64) -> Result<()> {
    ensure!(dt.is_finite() && dt >= 0.0, "invalid APU timestep");
    let read = |variables: &mut dyn VariableStore, name: &str, unit: &str| -> f64 {
        variables
            .read(&Reference::new('A', name, Some(unit)))
            .ok()
            .and_then(|value| value.number().ok())
            .unwrap_or(0.0)
    };
    let on = read(variables, "APU SWITCH", "bool") != 0.0;
    let rpm = read(variables, "APU PCT RPM", "percent").clamp(0.0, 110.0);
    let target = if on { 100.0 } else { 0.0 };
    let tau = if on { 9.0 } else { 7.0 };
    let next = target + (rpm - target) * (-dt / tau).exp();
    let next = if (next - target).abs() < 0.05 {
        target
    } else {
        next
    };
    variables.set_number("APU PCT RPM", "percent", next);
    variables.set_number(
        "APU PCT STARTER",
        "percent",
        if on && next < 50.0 { next * 2.0 } else { 0.0 },
    );
    Ok(())
}

/// Integrate battery charge once per simulation step; electrical updates remain
/// instantaneous so repeated gauge or rendering updates cannot drain it.
pub fn advance_battery(variables: &mut dyn VariableStore, dt: f64) -> Result<()> {
    ensure!(dt.is_finite() && dt >= 0.0, "invalid battery timestep");
    let capacity = match variables.read(&Reference::new(
        'A',
        "OPENESP BATTERY CAPACITY",
        Some("number"),
    )) {
        Ok(value) => value.number()?,
        Err(_) => return Ok(()),
    };
    let charge = variables
        .read(&Reference::new(
            'A',
            "ELECTRICAL BATTERY ESTIMATED CAPACITY PCT",
            Some("percent over 100"),
        ))?
        .number()?;
    let current = variables
        .read(&Reference::new(
            'A',
            "ELECTRICAL BATTERY LOAD",
            Some("amperes"),
        ))?
        .number()?;
    ensure!(
        capacity.is_finite() && capacity > 0.0 && charge.is_finite() && current.is_finite(),
        "invalid battery state"
    );
    let next = (charge + current * dt / (capacity * 3600.0)).clamp(0.0, 1.0);
    variables.set_number(
        "ELECTRICAL BATTERY ESTIMATED CAPACITY PCT",
        "percent over 100",
        next,
    );
    Ok(())
}
fn circuit_variable(name: &str) -> &str {
    match name {
        "additional_system" => "CIRCUIT GENERAL PANEL ON",
        "flap_motor" => "CIRCUIT FLAP MOTOR ON",
        "gear_motor" => "CIRCUIT GEAR MOTOR ON",
        "autopilot" => "CIRCUIT AUTOPILOT ON",
        "avionics_bus" => "CIRCUIT AVIONICS BUS ON",
        "avionics" => "CIRCUIT AVIONICS ON",
        "pitot_heat" => "CIRCUIT PITOT HEAT ON",
        "marker_beacon" => "CIRCUIT MARKER BEACON ON",
        "gear_warning" => "CIRCUIT GEAR WARNING ON",
        "fuel_pump" => "CIRCUIT FUEL PUMP ON",
        "starter1" => "CIRCUIT STARTER ON:1",
        "starter2" => "CIRCUIT STARTER ON:2",
        "starter3" => "CIRCUIT STARTER ON:3",
        "starter4" => "CIRCUIT STARTER ON:4",
        "light_nav" => "CIRCUIT NAV LIGHTS ON",
        "light_beacon" => "CIRCUIT BEACON LIGHTS ON",
        "light_landing" => "CIRCUIT LANDING LIGHTS ON",
        "light_taxi" => "CIRCUIT TAXI LIGHTS ON",
        "light_strobe" => "CIRCUIT STROBE LIGHTS ON",
        "light_panel" => "CIRCUIT PANEL LIGHTS ON",
        "light_cabin" => "CIRCUIT CABIN LIGHTS ON",
        "prop_sync" => "CIRCUIT PROP SYNC ON",
        "auto_feather" => "CIRCUIT AUTO FEATHER ON",
        "auto_brakes" => "CIRCUIT AUTO BRAKES ON",
        "standby_vacuum" => "CIRCUIT STANDBY VACUUM ON",
        "hydraulic_pump" => "CIRCUIT HYDRAULIC PUMP ON",
        "fuel_transfer_pump" => "CIRCUIT FUEL TRANSFER PUMP ON",
        "propeller_deice" => "CIRCUIT PROPELLER DEICE ON",
        "light_recognition" => "CIRCUIT RECOGNITION LIGHTS ON",
        "light_wing" => "CIRCUIT WING LIGHTS ON",
        "light_logo" => "CIRCUIT LOGO LIGHTS ON",
        "directional_gyro" => "CIRCUIT DIRECTIONAL GYRO ON",
        "directional_gyro_slaving" => "CIRCUIT DIRECTIONAL GYRO SLAVING ON",
        _ => unreachable!("circuit definition without simulation variable"),
    }
}
