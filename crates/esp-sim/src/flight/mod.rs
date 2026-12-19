pub use self::state::SessionState;
use crate::autopilot::{Autopilot, Inputs as AutopilotInputs};
use crate::hydraulics::Hydraulics;
use crate::loading::{Loading, WeightBalance};
use crate::variables::Variables;
use anyhow::{Context, Result, ensure};
use esp_assets::flight::FlightData;
use esp_physics::{
    aerodynamics::{Aerodynamics, Controls},
    atmosphere::Atmosphere,
    flight::Motion as State,
    ground::{Controls as GroundControls, LandingGear, Surface},
    propulsion::{Command, Output as EngineOutput, Propulsion},
};
use esp_script::{Host, Reference};
use glam::{DMat3, DQuat, DVec3, EulerRot, Quat};

#[cfg(test)]
#[path = "../../../../tests/support/content.rs"]
mod content;

pub struct Flight {
    /// Fixed-wing aerodynamics; absent on a helicopter, whose rotor
    /// model carries fuselage drag instead.
    model: Option<Aerodynamics>,
    helicopter: Option<helicopter::Rotor>,
    loading: Loading,
    weights: WeightBalance,
    payload: bool,
    engines: Option<Propulsion>,
    commands: Vec<Command>,
    fuel_selectors: u32,
    master_ignition_available: bool,
    pub current: SessionState,
    previous: SessionState,
    previous_cg: DVec3,
    flaps: Vec<f64>,
    spoiler_surfaces: [f64; 2],
    spoiler_extension_time: f64,
    spoiler_system_type: Option<u32>,
    auto_spoiler_available: bool,
    auto_spoiler_min_speed: f64,
    auto_spoiler_auto_retracts: bool,
    spoiler_airborne: bool,
    spoiler_auto_deployed: bool,
    gear: LandingGear,
    hydraulics: Option<Hydraulics>,
    hydraulic_boost: [f64; 3],
    aileron_up_limit: f64,
    autopilot: Autopilot,
    on_ground: bool,
    ground: Option<ground::Ground>,
    origin_elevation: f64,
    surface_condition: crate::weather::SurfaceCondition,
    structural_ice: f64,
    previous_alpha: Option<f64>,
    alpha_dot: f64,
    structural_deice_available: bool,
    pitot_ice: f64,
    pitot_ice_blocked: bool,
    pitot_heat_effectiveness: f64,
}

pub mod ground;

// Physical surface properties of the local test grid. Scenery surfaces will
// supply their own coefficients when terrain contact is connected.
const TEST_SURFACE: Surface = Surface {
    elevation: 0.0,
    rolling_resistance: 0.02,
    tyre_friction: 0.8,
};

impl Flight {
    pub fn set_ground(&mut self, ground: ground::Ground) {
        self.origin_elevation = ground.reference_msl();
        self.ground = Some(ground);
    }

    pub fn set_origin_elevation(&mut self, elevation: f64) -> Result<()> {
        ensure!(elevation.is_finite(), "invalid world origin elevation");
        self.origin_elevation = elevation;
        Ok(())
    }

    fn msl_altitude(&self, state: &State) -> f64 {
        self.origin_elevation - state.position.z
    }

    pub fn set_terrain(&mut self, mesh: std::sync::Arc<esp_terrain::mesh::Mesh>) {
        if let Some(ground) = &mut self.ground {
            ground.set_terrain(mesh);
        }
    }

    fn surface_at(&self, state: &State) -> Surface {
        let surface = self.ground.as_ref().map_or(TEST_SURFACE, |ground| {
            ground.surface(state.position.x, state.position.y)
        });
        self.surface_condition.surface(surface)
    }

    pub fn new(
        data: &FlightData,
        knots: f64,
        height: f64,
        fuel_fraction: f64,
        payload: bool,
    ) -> Result<Self> {
        let helicopter = matches!(
            data.configuration
                .number("GeneralEngineData", "engine_type")?,
            Some(3.0)
        );
        ensure!(
            knots.is_finite()
                && knots >= 0.0
                && height.is_finite()
                && height >= 0.0
                // A helicopter can start in a hover.
                && (height == 0.0 || knots > 0.0 || helicopter),
            "invalid flight starting state"
        );
        let aileron_up_limit = data
            .configuration
            .number("airplane_geometry", "aileron_up_limit")?
            .unwrap_or(20.0);
        let hydraulics = Hydraulics::from_config(&data.configuration)?;
        let boost = |key| -> Result<f64> {
            let value = data
                .configuration
                .number("airplane_geometry", key)?
                .unwrap_or(0.0);
            ensure!((0.0..=1.0).contains(&value), "invalid {key}");
            Ok(value)
        };
        let hydraulic_boost = [
            boost("elevator_hydraulic_boost_percent")?,
            boost("aileron_hydraulic_boost_percent")?,
            boost("rudder_hydraulic_boost_percent")?,
        ];
        let spoiler_extension_time = data
            .configuration
            .number("airplane_geometry", "spoiler_extension_time")?
            .unwrap_or(0.0);
        let spoiler_type = data
            .configuration
            .number("airplane_geometry", "spoiler_system_type")?;
        ensure!(
            spoiler_type.is_none_or(|kind| kind.fract() == 0.0 && (0.0..=4.0).contains(&kind)),
            "invalid spoiler system type"
        );
        let spoiler_system_type = spoiler_type.map(|kind| kind as u32);
        let auto_spoiler_available = data
            .configuration
            .number("airplane_geometry", "auto_spoiler_available")?
            .unwrap_or(0.0)
            != 0.0;
        let auto_spoiler_min_speed = data
            .configuration
            .number("airplane_geometry", "auto_spoiler_min_speed")?
            .unwrap_or(0.0);
        let auto_spoiler_auto_retracts = data
            .configuration
            .number("airplane_geometry", "auto_spoiler_auto_retracts")?
            .unwrap_or(1.0)
            != 0.0;
        ensure!(
            spoiler_extension_time >= 0.0 && auto_spoiler_min_speed >= 0.0,
            "invalid spoiler extension time"
        );
        let weights = WeightBalance::from_config(&data.configuration)?;
        let master_ignition = data
            .configuration
            .number("GeneralEngineData", "master_ignition_switch")?
            .unwrap_or(0.0);
        ensure!(
            master_ignition == 0.0 || master_ignition == 1.0,
            "invalid master ignition switch configuration"
        );
        let fuel_selectors = data
            .configuration
            .number("fuel", "number_of_tank_selectors")?
            .unwrap_or(1.0);
        ensure!(
            fuel_selectors.fract() == 0.0 && (0.0..=4.0).contains(&fuel_selectors),
            "invalid fuel selector count"
        );
        let loading = weights.load(fuel_fraction, payload)?;
        let (model, helicopter) = if helicopter {
            (None, Some(helicopter::Rotor::new(data, loading.cg)?))
        } else {
            (Some(crate::loading::aerodynamic_model(data)?), None)
        };
        let pitot_heat_effectiveness = data
            .configuration
            .number("pitot_static", "pitot_heat")?
            .unwrap_or(1.0);
        ensure!(
            pitot_heat_effectiveness.is_finite() && pitot_heat_effectiveness >= 0.0,
            "invalid pitot heat effectiveness"
        );
        let previous_cg = loading.cg;
        Atmosphere::standard(height)?;
        let gear = crate::loading::landing_gear(data)?;
        let mut current: SessionState = State {
            position: DVec3::new(0.0, 0.0, -height),
            velocity: DVec3::X * (knots * 1852.0 / 3600.0),
            ..State::default()
        }
        .into();
        if height == 0.0 {
            let pitch = data
                .configuration
                .number("contact_points", "static_pitch")?
                .context("missing ground starting pitch")?
                .to_radians();
            let cg_height = data
                .configuration
                .number("contact_points", "static_cg_height")?
                .context("missing ground starting height")?
                * 0.3048;
            current.position.z = -cg_height;
            current.orientation = DQuat::from_rotation_y(pitch);
        }
        let on_ground = gear
            .forces(
                &current,
                loading.cg,
                TEST_SURFACE,
                GroundControls::default(),
            )?
            .on_ground;
        Ok(Self {
            model,
            helicopter,
            loading,
            weights,
            payload,
            engines: None,
            commands: Vec::new(),
            fuel_selectors: fuel_selectors as u32,
            master_ignition_available: master_ignition != 0.0,
            previous_cg,
            current,
            previous: current,
            flaps: Vec::new(),
            spoiler_surfaces: [0.0; 2],
            spoiler_extension_time,
            spoiler_system_type,
            auto_spoiler_available,
            auto_spoiler_min_speed,
            auto_spoiler_auto_retracts,
            spoiler_airborne: !on_ground,
            spoiler_auto_deployed: false,
            gear,
            hydraulics,
            hydraulic_boost,
            aileron_up_limit,
            autopilot: Autopilot::default(),
            on_ground,
            ground: None,
            origin_elevation: 0.0,
            surface_condition: crate::weather::SurfaceCondition::default(),
            structural_ice: 0.0,
            previous_alpha: None,
            alpha_dot: 0.0,
            pitot_ice: 0.0,
            pitot_ice_blocked: false,
            pitot_heat_effectiveness,
            structural_deice_available: data
                .configuration
                .number("deice_system", "structural_deice_type")?
                .unwrap_or(0.0)
                > 0.0,
        })
    }

    pub fn configure_ground(variables: &mut Variables) {
        variables.set_number("ELEVATOR TRIM PCT", "percent", 0.0);
        variables.set_number("AILERON TRIM PCT", "percent", 0.0);
        variables.set_number("RUDDER TRIM PCT", "percent", 0.0);
        variables.set_number("GEAR HANDLE POSITION", "bool", 1.0);
        variables.set_number("HYDRAULIC SWITCH", "bool", 0.0);
        variables.set_number("HYDRAULIC FAILURE", "bool", 0.0);
        variables.set_number("SPOILERS ARMED", "bool", 0.0);
        variables.set_number("ELEVATOR TRIM POSITION", "radians", 0.0);
        for name in [
            "SPOILERS HANDLE POSITION",
            "SPOILERS LEFT POSITION",
            "SPOILERS RIGHT POSITION",
        ] {
            variables.set_number(name, "percent over 100", 0.0);
        }
        for name in ["BRAKE LEFT POSITION", "BRAKE RIGHT POSITION"] {
            variables.set_number(name, "percent over 100", 0.0);
        }
        // Ground spawns park with the brake set, apron and
        // runway alike; PARKING_BRAKES toggles it off.
        variables.set_number("BRAKE PARKING POSITION", "percent over 100", 1.0);
        variables.set_number("BRAKE PARKING INDICATOR", "bool", 1.0);
    }

    pub fn is_helicopter(&self) -> bool {
        self.helicopter.is_some()
    }

    pub fn configure_controls(&self, variables: &mut Variables) -> Result<()> {
        Autopilot::configure(variables, self.msl_altitude(&self.current))?;
        variables.configure_aileron_travel(self.aileron_up_limit)
    }

    pub fn add_initial_wind(&mut self, wind: DVec3) {
        self.current.velocity += wind;
        self.previous = self.current;
    }

    pub fn place_initial(&mut self, placement: crate::navigation::InitialPlacement) {
        placement.apply(&mut self.current);
        self.previous = self.current;
    }
}

mod dynamics;
mod engines;
mod helicopter;
mod instruments;
mod loading;
mod pose;
mod report;
mod state;

#[cfg(test)]
mod tests;
