use super::*;

impl Flight {
    #[cfg(test)]
    pub fn start_running(&mut self, data: &FlightData) -> Result<()> {
        self.start_running_with_weather(data, crate::weather::Conditions::new(1013.25, 15.0)?)
    }

    pub fn start_running_with_weather(
        &mut self,
        data: &FlightData,
        weather: crate::weather::Conditions,
    ) -> Result<()> {
        ensure!(
            self.loading.usable_fuel_gallons > 0.0,
            "cannot start running engines without fuel"
        );
        if let Some(rotor) = &mut self.helicopter {
            rotor.start_running();
            return Ok(());
        }
        let mut engines = crate::content::propulsion(data)?;
        engines.start_running(
            &weather.at(self.msl_altitude(&self.current))?,
            self.current.air_velocity(DVec3::ZERO),
        )?;
        self.engines = Some(engines);
        Ok(())
    }

    pub fn prepare_engines(&mut self, data: &FlightData) -> Result<()> {
        // The rotor is built with the flight model; cold it simply
        // sits stopped until the governor or throttle spools it.
        if self.helicopter.is_some() {
            return Ok(());
        }
        if matches!(
            data.configuration
                .number("GeneralEngineData", "engine_type")?,
            Some(0.0 | 1.0 | 5.0)
        ) {
            self.engines = Some(crate::content::propulsion(data)?);
        }
        Ok(())
    }

    pub fn configure_engines(&self, variables: &mut Variables) -> Result<()> {
        if let Some(rotor) = &self.helicopter {
            variables.configure_engines(1..=rotor.engines)?;
            variables.configure_fuel_selectors(self.fuel_selectors);
            variables.configure_collective(rotor.running);
            for id in 1..=rotor.engines {
                variables.set_number(
                    &format!("GENERAL ENG THROTTLE LEVER POSITION:{id}"),
                    "percent",
                    if rotor.running { 100.0 } else { 0.0 },
                );
                variables.set_number(&format!("GENERAL ENG STARTER:{id}"), "bool", 0.0);
                variables.set_number(&format!("GENERAL ENG STARTER ACTIVE:{id}"), "bool", 0.0);
            }
            rotor.publish(variables);
            return self.publish_hydraulics(variables);
        }
        let wind = crate::weather::wind(variables)?;
        let weather = crate::weather::conditions(variables)?;
        if let Some(engines) = &self.engines {
            variables.configure_engines(engines.indices())?;
            variables.configure_throttle_limit(engines.throttle_lower_limit())?;
            variables.configure_fuel_selectors(self.fuel_selectors);
            variables.set_number("MASTER IGNITION SWITCH", "bool", 1.0);
            if !engines.is_piston() {
                variables.set_number("TURB ENG IGNITION SWITCH", "enum", 1.0);
                variables.set_number("TURB ENG IGNITION ON", "bool", 0.0);
            }
            for id in engines.indices() {
                variables.set_number(&format!("GENERAL ENG STARTER:{id}"), "bool", 0.0);
                variables.set_number(&format!("GENERAL ENG STARTER ACTIVE:{id}"), "bool", 0.0);
            }
            if engines.is_turboprop() {
                for id in engines.indices() {
                    variables.set_number(
                        &format!("GENERAL ENG PROPELLER LEVER POSITION:{id}"),
                        "percent",
                        100.0,
                    );
                    variables.set_number(
                        &format!("GENERAL ENG MIXTURE LEVER POSITION:{id}"),
                        "percent",
                        100.0,
                    );
                }
            }
            if engines.is_piston() {
                let air = weather.at(self.msl_altitude(&self.current))?;
                for (index, id) in engines.indices().enumerate() {
                    let running = engines
                        .output(index, &air, self.current.air_velocity(wind))?
                        .combustion();
                    variables.set_number(
                        &format!("RECIP ENG MAGNETO:{id}"),
                        "enum",
                        if running { 3.0 } else { 0.0 },
                    );
                    variables.set_number(
                        &format!("GENERAL ENG MIXTURE LEVER POSITION:{id}"),
                        "percent",
                        100.0,
                    );
                    variables.set_number(
                        &format!("GENERAL ENG PROPELLER LEVER POSITION:{id}"),
                        "percent",
                        100.0,
                    );
                    for side in ["LEFT", "RIGHT"] {
                        variables.set_number(
                            &format!("RECIP ENG {side} MAGNETO:{id}"),
                            "bool",
                            f64::from(running),
                        );
                    }
                }
            }
            self.publish_engines(variables)?;
        }
        self.publish_hydraulics(variables)
    }

    /// Publish hydraulic pressure from the current engine
    /// state, so a running spawn reads pressure before the
    /// first step instead of a seeded zero.
    pub fn publish_hydraulics(&self, variables: &mut Variables) -> Result<()> {
        if let Some(hydraulics) = &self.hydraulics {
            hydraulics.update(variables)?;
        }
        Ok(())
    }

    pub fn publish_engines(&self, variables: &mut Variables) -> Result<()> {
        if let Some(rotor) = &self.helicopter {
            rotor.publish(variables);
            return Ok(());
        }
        let Some(engines) = &self.engines else {
            return Ok(());
        };
        let air = crate::weather::conditions(variables)?.at(self.msl_altitude(&self.current))?;
        let wind = crate::weather::wind(variables)?;
        let mut suction: Option<f64> = None;
        for (index, id) in engines.indices().enumerate() {
            let output = engines.output(index, &air, self.current.air_velocity(wind))?;
            match output {
                EngineOutput::Turbine(output) => {
                    // Indications the spool model does not carry are
                    // derived from N1/N2 so ECAM and model fan
                    // animations read live values instead of zeros:
                    // EGT rises with N1, oil pressure with N2, fuel
                    // pressure needs combustion or a boost pump.
                    let egt = if output.combustion {
                        380.0 + output.n1 * 6.5
                    } else {
                        15.0
                    };
                    let oil_pressure = (output.n2 * 1.1).min(95.0);
                    let fuel_pressure = if output.combustion { 45.0 } else { 0.0 };
                    for (name, unit, value) in [
                        ("TURB ENG N1", "percent", output.n1),
                        ("TURB ENG CORRECTED N1", "percent", output.n1),
                        ("ENG N1 RPM", "percent", output.n1),
                        ("TURB ENG N2", "percent", output.n2),
                        ("TURB ENG CORRECTED N2", "percent", output.n2),
                        // Fan speed for animations, about 52 rpm
                        // per percent N1 on a CFM56-class fan.
                        ("GENERAL ENG RPM", "rpm", output.n1 * 52.0),
                        ("GENERAL ENG PCT MAX RPM", "percent", output.n2),
                        ("TURB ENG ITT", "rankine", (egt + 273.15) * 1.8),
                        ("GENERAL ENG EXHAUST GAS TEMPERATURE", "celsius", egt),
                        ("ENG EXHAUST GAS TEMPERATURE", "celsius", egt),
                        ("GENERAL ENG OIL PRESSURE", "psi", oil_pressure),
                        ("ENG OIL PRESSURE", "psi", oil_pressure),
                        ("GENERAL ENG FUEL PRESSURE", "psi", fuel_pressure),
                        ("TURB ENG BLEED AIR", "psi", output.n2 * 0.55),
                        ("TURB ENG JET THRUST", "newtons", output.net_thrust),
                        (
                            "TURB ENG REVERSE NOZZLE PERCENT",
                            "percent over 100",
                            output.reverse_nozzle,
                        ),
                        (
                            "TURB ENG FUEL FLOW PPH",
                            "pounds per hour",
                            output.fuel_kilograms_per_second / 0.45359237 * 3600.0,
                        ),
                    ] {
                        variables.set_number(&format!("{name}:{id}"), unit, value);
                    }
                }
                EngineOutput::Turboprop(output) => {
                    for (name, unit, value) in [
                        ("TURB ENG N1", "percent", output.ng),
                        ("TURB ENG CORRECTED N1", "percent", output.corrected_ng),
                        ("TURB ENG N2", "percent", output.n2),
                        ("TURB ENG CORRECTED N2", "percent", output.n2),
                        (
                            "TURB ENG MAX TORQUE PERCENT",
                            "percent",
                            output.torque_percent,
                        ),
                        ("ENG TORQUE", "foot pounds", output.torque / 1.3558179483314),
                        ("GENERAL ENG RPM", "rpm", output.prop_rpm),
                        ("GENERAL ENG PCT MAX RPM", "percent", output.n2),
                        ("PROP RPM", "rpm", output.prop_rpm),
                        ("PROP ROTATION ANGLE", "radians", output.propeller_angle),
                        ("PROP MAX RPM PERCENT", "percent", output.n2),
                        ("PROP THRUST", "newtons", output.thrust),
                        ("PROP BETA", "degrees", output.prop_beta),
                        (
                            "TURB ENG ITT",
                            "rankine",
                            (output.itt_celsius + 273.15) * 1.8,
                        ),
                        (
                            "TURB ENG FUEL FLOW PPH",
                            "pounds per hour",
                            output.fuel_kilograms_per_second / 0.45359237 * 3600.0,
                        ),
                    ] {
                        variables.set_number(&format!("{name}:{id}"), unit, value);
                    }
                }
                EngineOutput::Piston(output) => {
                    if let Some(pressure) = output.suction_inhg {
                        suction = Some(suction.unwrap_or(0.0).max(pressure));
                    }
                    for (name, unit, value) in [
                        ("GENERAL ENG RPM", "rpm", output.rpm),
                        ("GENERAL ENG PCT MAX RPM", "percent", output.rpm_percent),
                        ("PROP RPM", "rpm", output.propeller.rpm),
                        ("PROP ROTATION ANGLE", "radians", output.propeller_angle),
                        ("PROP MAX RPM PERCENT", "percent", output.rpm_percent),
                        ("PROP THRUST", "newtons", output.propeller.thrust),
                        ("PROP BETA", "degrees", output.prop_beta),
                        (
                            "RECIP ENG MANIFOLD PRESSURE",
                            "pascals",
                            output.manifold_pressure,
                        ),
                        ("RECIP ENG BRAKE POWER", "watts", output.cycle.shaft_power),
                        ("RECIP ENG FUEL AIR RATIO", "number", output.mixture_ratio),
                        (
                            "GENERAL ENG EXHAUST GAS TEMPERATURE",
                            "celsius",
                            output.exhaust_temperature_c,
                        ),
                        (
                            "ENG EXHAUST GAS TEMPERATURE",
                            "celsius",
                            output.exhaust_temperature_c,
                        ),
                        (
                            "GENERAL ENG OIL TEMPERATURE",
                            "celsius",
                            output.oil_temperature_c,
                        ),
                        ("GENERAL ENG OIL PRESSURE", "psi", output.oil_pressure_psi),
                        ("ENG OIL TEMPERATURE", "celsius", output.oil_temperature_c),
                        ("ENG OIL PRESSURE", "psi", output.oil_pressure_psi),
                    ] {
                        variables.set_number(&format!("{name}:{id}"), unit, value);
                    }
                }
            }
            for (name, unit, value) in [
                (
                    "ENG FUEL FLOW PPH",
                    "pounds per hour",
                    output.fuel_kilograms_per_second() / 0.45359237 * 3600.0,
                ),
                (
                    "GENERAL ENG COMBUSTION",
                    "bool",
                    f64::from(output.combustion()),
                ),
            ] {
                variables.set_number(&format!("{name}:{id}"), unit, value);
            }
        }
        if let Some(pressure) = suction {
            let failed = variables
                .read(&Reference::new('A', "PARTIAL PANEL VACUUM", Some("enum")))?
                .number()?
                != 0.0;
            variables.set_number(
                "SUCTION PRESSURE",
                "inhg",
                if failed { 0.0 } else { pressure },
            );
        }
        Ok(())
    }
}
