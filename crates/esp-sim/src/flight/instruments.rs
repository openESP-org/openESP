use super::*;

impl Flight {
    /// Publish using this flight's local terrain and mean-sea-level datum.
    pub fn publish_at(&self, state: &State, variables: &mut Variables) -> Result<()> {
        variables.set_number("WORLD ORIGIN ALTITUDE", "meters", self.origin_elevation);
        variables.set_number(
            "GROUND ALTITUDE",
            "meters",
            self.origin_elevation + self.surface_at(state).elevation,
        );
        Self::publish(state, variables)
    }

    pub fn publish(state: &State, variables: &mut Variables) -> Result<()> {
        let wind = crate::weather::wind(variables)?;
        crate::weather::publish(state, wind, variables);
        crate::navigation::publish(state, variables)?;
        let air = state.air_velocity(wind);
        let speed = air.length();
        let origin = crate::weather::origin_elevation(variables);
        let altitude = origin - state.position.z;
        let ground = variables
            .read(&Reference::new('A', "GROUND ALTITUDE", Some("meters")))
            .ok()
            .and_then(|value| value.number().ok())
            .unwrap_or(origin);
        let atmosphere = crate::weather::conditions(variables)?.at(altitude)?;
        let (heading, pitch, bank) = state.orientation.to_euler(EulerRot::ZYX);
        variables.set_number("AIRSPEED TRUE", "meters per second", speed);
        let blocked = |variables: &mut Variables, name| -> Result<bool> {
            Ok(variables
                .read(&Reference::new('A', name, Some("bool")))?
                .number()?
                != 0.0)
        };
        let pitot_blocked = blocked(variables, "PITOT BLOCKED")?
            || blocked(variables, "OPENESP PITOT ICE BLOCKED").unwrap_or(false);
        let static_blocked = blocked(variables, "STATIC PORT BLOCKED")?;
        // The pitot tube faces forward: it senses the axial
        // component, so a parked aircraft in a cross or tail
        // wind does not read the full wind speed.
        let axial_speed = air.x.max(0.0);
        let total_pressure = atmosphere.pressure + atmosphere.impact_pressure(axial_speed)?;
        let [pitot_pressure, static_pressure] = variables.air_data_pressures(
            total_pressure,
            atmosphere.pressure,
            pitot_blocked,
            static_blocked,
        )?;
        let indicated_airspeed = Atmosphere::calibrated_airspeed_from_impact_pressure(
            (pitot_pressure - static_pressure).max(0.0),
        )?;
        variables.set_number(
            "AIRSPEED INDICATED",
            "meters per second",
            indicated_airspeed,
        );
        let selected = if variables
            .read(&Reference::new('A', "TRUE AIRSPEED SELECTED", Some("bool")))?
            .number()?
            != 0.0
        {
            speed
        } else {
            indicated_airspeed
        };
        for name in [
            "AIRSPEED SELECT INDICATED OR TRUE",
            "AIRSPEED SELECT INDICATED OR TRUE:2",
        ] {
            variables.set_number(name, "meters per second", selected);
        }
        variables.set_number("AIRSPEED MACH", "mach", speed / atmosphere.sound_speed);
        variables.set_number("AMBIENT PRESSURE", "pascals", atmosphere.pressure);
        variables.set_number(
            "AMBIENT TEMPERATURE",
            "celsius",
            atmosphere.temperature - 273.15,
        );
        variables.set_number(
            "TOTAL AIR TEMPERATURE",
            "celsius",
            atmosphere.temperature * (1.0 + 0.2 * (speed / atmosphere.sound_speed).powi(2))
                - 273.15,
        );
        variables.set_number("PLANE ALTITUDE", "meters", altitude);
        variables.set_number("PLANE ALT ABOVE GROUND", "meters", altitude - ground);
        for (setting_name, indicated_name) in [
            ("KOHLSMAN SETTING MB:1", "INDICATED ALTITUDE:1"),
            ("KOHLSMAN SETTING MB:2", "INDICATED ALTITUDE:2"),
            ("KOHLSMAN SETTING MB:3", "INDICATED ALTITUDE:3"),
            ("KOHLSMAN SETTING MB:4", "INDICATED ALTITUDE:4"),
        ] {
            let setting = variables
                .read(&Reference::new('A', setting_name, Some("pascals")))?
                .number()?;
            let indicated = Atmosphere::indicated_altitude(static_pressure, setting)?;
            variables.set_number(indicated_name, "meters", indicated);
            if indicated_name.ends_with(":1") {
                variables.set_number("INDICATED ALTITUDE", "meters", indicated);
            }
        }
        for name in ["PLANE PITCH DEGREES", "ATTITUDE INDICATOR PITCH DEGREES"] {
            variables.set_number(name, "radians", -pitch);
        }
        for name in ["PLANE BANK DEGREES", "ATTITUDE INDICATOR BANK DEGREES"] {
            variables.set_number(name, "radians", -bank);
        }
        variables.set_number(
            "PLANE HEADING DEGREES TRUE",
            "radians",
            heading.rem_euclid(std::f64::consts::TAU),
        );
        variables.set_number("INCIDENCE ALPHA", "radians", air.z.atan2(air.x));
        variables.set_number(
            "INCIDENCE BETA",
            "radians",
            if speed > 0.0 {
                (air.y / speed).clamp(-1.0, 1.0).asin()
            } else {
                0.0
            },
        );
        variables.set_number(
            "VERTICAL SPEED",
            "meters per second",
            if static_blocked {
                0.0
            } else {
                -state.velocity.z
            },
        );
        variables.set_number(
            "GROUND VELOCITY",
            "meters per second",
            state.velocity.truncate().length(),
        );
        Ok(())
    }
}
