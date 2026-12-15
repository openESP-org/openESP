use super::*;
use esp_physics::helicopter::{
    Controls as RotorControls, Helicopter as RotorModel, Output as RotorOutput, Parameters,
};

// Fuel burn is estimated from shaft power: aircraft.cfg carries no
// helicopter fuel-flow table. Piston and turbine specific fuel
// consumption in kg per kWh, picked by the authored fuel type.
const PISTON_SFC: f64 = 0.28;
const TURBINE_SFC: f64 = 0.38;

/// Rotor state for an engine_type 3 aircraft. The fixed-wing
/// aerodynamic model and propulsion are absent; this owns the rotor,
/// its controls for the current step and the fuel it burns.
pub struct Rotor {
    model: RotorModel,
    pub controls: RotorControls,
    pub output: RotorOutput,
    pub engines: u32,
    pub running: bool,
    fuel_per_joule: f64,
    pub fuel_kilograms_per_second: f64,
}

impl Rotor {
    pub fn new(data: &FlightData, cg: DVec3) -> Result<Self> {
        let model = RotorModel::new(Parameters::from_data(data, cg)?)?;
        let engines = data
            .configuration
            .number("GeneralEngineData", "number_of_engines")?
            .unwrap_or(1.0);
        ensure!(
            engines.fract() == 0.0 && (1.0..=4.0).contains(&engines),
            "invalid helicopter engine count"
        );
        let sfc = match data.configuration.number("fuel", "fuel_type")? {
            Some(2.0) => TURBINE_SFC,
            _ => PISTON_SFC,
        };
        Ok(Self {
            model,
            controls: RotorControls::default(),
            output: RotorOutput::default(),
            engines: engines as u32,
            running: false,
            fuel_per_joule: sfc / 3.6e6,
            fuel_kilograms_per_second: 0.0,
        })
    }

    pub fn start_running(&mut self) {
        self.model.start_running();
        self.running = true;
        self.controls.throttle = 1.0;
    }

    #[cfg(test)]
    pub fn hover_collective(&self, mass: f64, density: f64) -> Result<f64> {
        self.model.hover_collective(mass, density)
    }

    pub fn rotor_fraction(&self) -> f64 {
        self.model.rotor_fraction()
    }

    /// Hub height above the surface for ground effect.
    pub fn hub_height(&self, state: &State, surface_elevation: f64) -> f64 {
        let hub = state.position + state.orientation * self.model.hub();
        (-hub.z - surface_elevation).max(0.0)
    }

    /// Advance rotor speed and disc tilt once per flight step. The
    /// wrench inside the integrator comes from `wrench`, which reads
    /// the same controls at each sub-state.
    pub fn advance(
        &mut self,
        dt: f64,
        density: f64,
        velocity: DVec3,
        angular_velocity: DVec3,
        hub_height: f64,
        fuel_available: bool,
    ) -> Result<()> {
        if !fuel_available {
            self.controls.throttle = 0.0;
        }
        self.output = self.model.advance(
            dt,
            self.controls,
            density,
            velocity,
            angular_velocity,
            Some(hub_height),
        )?;
        self.running = self.controls.throttle > 0.05 && fuel_available;
        self.fuel_kilograms_per_second = if self.running {
            self.output.power.max(0.0) * self.fuel_per_joule
        } else {
            0.0
        };
        Ok(())
    }

    pub fn wrench(
        &self,
        density: f64,
        velocity: DVec3,
        angular_velocity: DVec3,
        hub_height: f64,
    ) -> Result<esp_physics::flight::Wrench> {
        Ok(self
            .model
            .output(
                self.controls,
                density,
                velocity,
                angular_velocity,
                Some(hub_height),
            )?
            .wrench)
    }

    pub fn publish(&self, variables: &mut Variables) {
        let fraction = self.rotor_fraction();
        let rpm = fraction * self.model.rated_rpm();
        let tilt = self.model.tilt();
        let max_disc = self.model.max_disc();
        variables.set_number("ROTOR RPM PCT", "percent", fraction * 100.0);
        variables.set_number("ROTOR RPM", "rpm", rpm);
        variables.set_number("DISK PITCH ANGLE", "degrees", tilt[0].to_degrees());
        variables.set_number("DISK BANK ANGLE", "degrees", tilt[1].to_degrees());
        variables.set_number("DISK PITCH PCT", "percent", tilt[0] / max_disc * 100.0);
        variables.set_number("DISK BANK PCT", "percent", tilt[1] / max_disc * 100.0);
        variables.set_number("OPENESP ROTOR THRUST", "newtons", self.output.thrust);
        variables.set_number("OPENESP ROTOR POWER", "watts", self.output.power);
        let engines = f64::from(self.engines);
        for id in 1..=self.engines {
            // Indexed copies: the sound engine reads ROTOR RPM PCT
            // per engine, and gauges expect the general engine vars.
            variables.set_number(&format!("ROTOR RPM PCT:{id}"), "percent", fraction * 100.0);
            variables.set_number(
                &format!("GENERAL ENG PCT MAX RPM:{id}"),
                "percent",
                fraction * 100.0,
            );
            variables.set_number(
                &format!("GENERAL ENG COMBUSTION:{id}"),
                "bool",
                f64::from(self.running),
            );
            variables.set_number(
                &format!("ENG FUEL FLOW PPH:{id}"),
                "pounds per hour",
                self.fuel_kilograms_per_second / engines / 0.45359237 * 3600.0,
            );
            variables.set_number(
                &format!("ENG TORQUE:{id}"),
                "foot pounds",
                self.output.torque / engines / 1.3558179483314,
            );
        }
    }
}
