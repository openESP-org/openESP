use anyhow::Result;
use glam::DVec3;

use crate::{atmosphere::Atmosphere, flight::Wrench, piston, turbine, turboprop};

pub enum Propulsion {
    Piston {
        model: Box<piston::Pistons>,
        commands: Vec<piston::Command>,
    },
    Turbine {
        model: Box<turbine::Turbines>,
        commands: Vec<turbine::Command>,
    },
    Turboprop {
        model: Box<turboprop::Turboprops>,
        commands: Vec<turboprop::Command>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub throttle: f64,
    pub fuel_valve: bool,
    pub mixture: f64,
    pub prop_lever: f64,
    pub magnetos: [bool; 2],
    pub starter: bool,
    pub ignition: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Output {
    Piston(piston::EngineOutput),
    Turbine(turbine::Output),
    Turboprop(turboprop::Output),
}

impl Output {
    pub fn fuel_kilograms_per_second(&self) -> f64 {
        match self {
            Self::Piston(output) => output.fuel_kilograms_per_second,
            Self::Turbine(output) => output.fuel_kilograms_per_second,
            Self::Turboprop(output) => output.fuel_kilograms_per_second,
        }
    }

    pub fn combustion(&self) -> bool {
        match self {
            Self::Piston(output) => output.combustion,
            Self::Turbine(output) => output.combustion,
            Self::Turboprop(output) => output.combustion,
        }
    }
}

impl Propulsion {
    pub fn is_piston(&self) -> bool {
        matches!(self, Self::Piston { .. })
    }

    pub fn is_turboprop(&self) -> bool {
        matches!(self, Self::Turboprop { .. })
    }

    pub fn throttle_lower_limit(&self) -> f64 {
        match self {
            Self::Piston { .. } => 0.0,
            Self::Turbine { model, .. } => model.throttle_lower_limit(),
            Self::Turboprop { model, .. } => model.throttle_lower_limit(),
        }
    }

    pub fn indices(&self) -> impl Iterator<Item = u32> + '_ {
        let (piston, turbine, turboprop) = match self {
            Self::Piston { model, .. } => (Some(model), None, None),
            Self::Turbine { model, .. } => (None, Some(model), None),
            Self::Turboprop { model, .. } => (None, None, Some(model)),
        };
        piston
            .into_iter()
            .flat_map(|p| p.indices())
            .chain(turbine.into_iter().flat_map(|t| t.indices()))
            .chain(turboprop.into_iter().flat_map(|t| t.indices()))
    }

    pub fn start_running(&mut self, air: &Atmosphere, velocity: DVec3) -> Result<()> {
        match self {
            Self::Piston { model, .. } => model.start_running(air, velocity),
            Self::Turbine { model, .. } => model.start_running(air, velocity.length()),
            Self::Turboprop { model, .. } => model.start_running(air, velocity),
        }
    }

    pub fn advance(
        &mut self,
        dt: f64,
        air: &Atmosphere,
        velocity: DVec3,
        controls: &[Command],
        fuel_available: bool,
    ) -> Result<()> {
        match self {
            Self::Piston { model, commands } => {
                commands.clear();
                commands.extend(controls.iter().map(|c| piston::Command {
                    throttle: c.throttle,
                    fuel_valve: c.fuel_valve,
                    mixture: c.mixture,
                    prop_lever: c.prop_lever,
                    magnetos: c.magnetos,
                    starter: c.starter,
                }));
                model.advance(dt, air, velocity, commands, fuel_available)
            }
            Self::Turbine { model, commands } => {
                commands.clear();
                commands.extend(controls.iter().map(|c| turbine::Command {
                    throttle: c.throttle,
                    fuel_valve: c.fuel_valve,
                    starter: c.starter,
                    ignition: c.ignition,
                }));
                model.advance(dt, air, velocity.length(), commands, fuel_available)
            }
            Self::Turboprop { model, commands } => {
                commands.clear();
                commands.extend(controls.iter().map(|c| turboprop::Command {
                    throttle: c.throttle,
                    prop_lever: c.prop_lever,
                    fuel_valve: c.fuel_valve,
                    starter: c.starter,
                    ignition: c.ignition,
                }));
                model.advance(dt, air, velocity, commands, fuel_available)
            }
        }
    }

    pub fn output(&self, index: usize, air: &Atmosphere, velocity: DVec3) -> Result<Output> {
        match self {
            Self::Piston { model, .. } => Ok(Output::Piston(model.output(index, air, velocity)?)),
            Self::Turbine { model, .. } => Ok(Output::Turbine(model.output(
                index,
                air,
                velocity.length(),
            )?)),
            Self::Turboprop { model, .. } => {
                Ok(Output::Turboprop(model.output(index, air, velocity)?))
            }
        }
    }

    pub fn tail_wash(
        &self,
        air: &Atmosphere,
        velocity: DVec3,
        power_fractions: &[f64],
    ) -> Result<crate::propeller::TailWash> {
        match self {
            Self::Piston { model, .. } => model.tail_wash(air, velocity, power_fractions),
            Self::Turbine { .. } => Ok(crate::propeller::TailWash::default()),
            Self::Turboprop { model, .. } => model.tail_wash(air, velocity, power_fractions),
        }
    }
    pub fn wrench(
        &self,
        air: &Atmosphere,
        velocity: DVec3,
        angular_velocity: DVec3,
        cg: DVec3,
        power_fractions: &[f64],
    ) -> Result<Wrench> {
        match self {
            Self::Piston { model, .. } => {
                model.wrench(air, velocity, angular_velocity, cg, power_fractions)
            }
            Self::Turbine { model, .. } => model.wrench(air, velocity, cg, power_fractions),
            Self::Turboprop { model, .. } => {
                model.wrench(air, velocity, angular_velocity, cg, power_fractions)
            }
        }
    }
}
