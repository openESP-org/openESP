//! Helicopter rotor basics: blade-element thrust with momentum-theory
//! inflow, profile and induced torque, tail-rotor anti-torque, cyclic
//! disc tilt with flap lag, ground effect and fuselage drag.
//!
//! Geometry and control scalars come from the aircraft.cfg
//! [helicopter], [mainrotor], [secondaryrotor] and
//! [fuselage_aerodynamics] sections; blade solidity and profile drag
//! come from the AIR main-rotor record when present. Vortex ring
//! state, retreating-blade stall, blade twist and coaxial rotors are
//! not modelled. The rotor is assumed to turn counter-clockwise seen
//! from above, as on most FSX/P3D helicopters, so torque reaction
//! yaws the nose right and the tail rotor pushes right to counter it.

use anyhow::{Context, Result, ensure};
use esp_assets::flight::FlightData;
use esp_formats::{
    air::{self, helicopter::HelicopterRecord},
    cfg::{
        Config,
        helicopter::{
            FuselageAerodynamics, Helicopter as HelicopterConfig, MainRotor, SecondaryRotor,
        },
    },
};
use glam::DVec3;

use crate::flight::Wrench;

const FOOT: f64 = 0.3048;
const POUND: f64 = 0.45359237;
// Used only when the AIR file has no main-rotor record: a typical
// light-helicopter solidity, blade lift slope and profile drag.
const DEFAULT_SOLIDITY: f64 = 0.04;
const LIFT_SLOPE: f64 = 5.7;
const DEFAULT_PROFILE_DRAG: f64 = 0.01;
// Collective pitch travel. FSX does not author it in aircraft.cfg.
const COLLECTIVE_MIN: f64 = -0.035;
const COLLECTIVE_TRAVEL: f64 = 0.245;

#[derive(Clone, Copy, Debug)]
pub struct Parameters {
    pub radius: f64,
    pub rated_omega: f64,
    pub solidity: f64,
    pub profile_drag: f64,
    /// Hub position relative to the centre of gravity, body axes
    /// (forward, right, down), metres.
    pub hub: DVec3,
    /// Tail-rotor position relative to the centre of gravity.
    pub tail: Option<DVec3>,
    pub max_disc: f64,
    pub static_tilt: [f64; 2],
    pub cyclic_scalar: [f64; 2],
    pub pedal_scalar: f64,
    pub torque_scalar: f64,
    pub collective_torque_scalar: f64,
    pub tail_translating_scalar: f64,
    pub governed_fraction: f64,
    pub correlator: bool,
    pub rotor_brake_scalar: f64,
    pub rotor_inertia: f64,
    pub frontal_area: f64,
    pub side_area: f64,
    pub frontal_drag: f64,
    pub side_drag: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Controls {
    /// 0..1.
    pub collective: f64,
    /// -1..1, positive tilts the disc forward (nose-down thrust).
    pub cyclic_pitch: f64,
    /// -1..1, positive tilts the disc right.
    pub cyclic_roll: f64,
    /// -1..1, positive is right pedal (nose right).
    pub pedal: f64,
    /// 0..1 engine throttle; the governor holds rotor speed near
    /// rated while this is up.
    pub throttle: f64,
    pub rotor_brake: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Output {
    pub wrench: Wrench,
    pub thrust: f64,
    pub torque: f64,
    pub power: f64,
    pub induced_velocity: f64,
    pub tail_thrust: f64,
    pub rotor_fraction: f64,
}

pub struct Helicopter {
    parameters: Parameters,
    omega: f64,
    /// Disc tilt in radians: pitch (forward positive), roll (right
    /// positive), relative to the mast.
    tilt: [f64; 2],
}

fn body_point(datum: [f64; 3], position_feet: [f64; 3], cg: DVec3) -> DVec3 {
    DVec3::new(
        datum[0] + position_feet[0],
        datum[1] + position_feet[1],
        -datum[2] - position_feet[2],
    ) * FOOT
        - cg
}

impl Parameters {
    pub fn from_data(data: &FlightData, cg: DVec3) -> Result<Self> {
        let config = &data.configuration;
        let mut parameters = Self::from_config(config, cg)?;
        let records = air::parse(&data.air)?;
        for record in &records {
            if let Some(HelicopterRecord::MainRotor(main)) = record.helicopter()? {
                if main.rotor.solidity > 0.0 && main.rotor.solidity < 0.3 {
                    parameters.solidity = main.rotor.solidity;
                }
                if main.rotor.drag_coefficient > 0.0 && main.rotor.drag_coefficient < 0.1 {
                    parameters.profile_drag = main.rotor.drag_coefficient;
                }
            }
        }
        parameters.validate()?;
        Ok(parameters)
    }

    pub fn from_config(config: &Config, cg: DVec3) -> Result<Self> {
        let helicopter = HelicopterConfig::from_config(config)?;
        let main = MainRotor::from_config(config)?;
        let secondary = SecondaryRotor::from_config(config)?;
        let fuselage = FuselageAerodynamics::from_config(config)?;
        let datum = esp_formats::cfg::aircraft::ReferencePoints::from_config(config)?
            .datum_feet
            .context("missing reference datum")?;
        let radius = main.radius_feet.context("missing [mainrotor] radius")? * FOOT;
        let rated_omega =
            main.rated_rpm.context("missing [mainrotor] ratedrpm")? * std::f64::consts::TAU / 60.0;
        let hub = body_point(
            datum,
            main.position_feet.context("missing [mainrotor] position")?,
            cg,
        );
        let tail = match (secondary.tail_rotor, secondary.position_feet) {
            (Some(false), _) => None,
            (_, Some(position)) => Some(body_point(datum, position, cg)),
            _ => None,
        };
        let blades = main.blades.unwrap_or(2.0);
        let blade_mass = main.blade_weight_pounds.unwrap_or(0.0) * POUND;
        let moi_factor = main.weight_to_moi_factor.unwrap_or(1.0 / 3.0);
        let rotor_inertia = if blade_mass > 0.0 {
            blades * blade_mass * radius * radius * moi_factor
        } else {
            // No authored blade weight: a slender-rod estimate from a
            // nominal blade mass of 2% of a tonne per blade would be
            // invented data, so use a small fixed inertia and let the
            // governor time constant dominate spool behaviour.
            50.0
        };
        let parameters = Self {
            radius,
            rated_omega,
            solidity: DEFAULT_SOLIDITY,
            profile_drag: DEFAULT_PROFILE_DRAG,
            hub,
            tail,
            max_disc: main.max_disc_degrees.unwrap_or(10.0).to_radians(),
            static_tilt: [
                main.static_pitch_degrees.unwrap_or(0.0).to_radians(),
                main.static_bank_degrees.unwrap_or(0.0).to_radians(),
            ],
            cyclic_scalar: [
                helicopter.cyclic_pitch_control_scalar.unwrap_or(1.0),
                helicopter.cyclic_roll_control_scalar.unwrap_or(1.0),
            ],
            pedal_scalar: helicopter.pedal_control_scalar.unwrap_or(1.0),
            torque_scalar: helicopter.torque_scalar.unwrap_or(1.0),
            collective_torque_scalar: helicopter.collective_on_rotor_torque_scalar.unwrap_or(1.0),
            tail_translating_scalar: helicopter.tail_rotor_translating_scalar.unwrap_or(1.0),
            governed_fraction: helicopter.governed_pct_rpm_ref.unwrap_or(1.0),
            correlator: helicopter.correlator_available.unwrap_or(false),
            rotor_brake_scalar: helicopter.rotor_brake_scalar.unwrap_or(1.0),
            rotor_inertia,
            frontal_area: helicopter.reference_frontal_area_sq_feet.unwrap_or(0.0) * FOOT * FOOT,
            side_area: helicopter.reference_side_area_sq_feet.unwrap_or(0.0) * FOOT * FOOT,
            frontal_drag: fuselage.drag_force.unwrap_or(0.8),
            side_drag: fuselage.side_drag_force.unwrap_or(0.8),
        };
        parameters.validate()?;
        Ok(parameters)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.radius > 0.0
                && self.rated_omega > 0.0
                && self.solidity > 0.0
                && self.profile_drag >= 0.0
                && self.hub.is_finite()
                && self
                    .tail
                    .is_none_or(|tail| tail.is_finite() && tail.x < 0.0)
                && self.max_disc > 0.0
                && self.rotor_inertia > 0.0
                && self.governed_fraction > 0.0,
            "invalid helicopter parameters"
        );
        Ok(())
    }
}

impl Helicopter {
    pub fn new(parameters: Parameters) -> Result<Self> {
        parameters.validate()?;
        Ok(Self {
            parameters,
            omega: 0.0,
            tilt: parameters.static_tilt,
        })
    }

    pub fn start_running(&mut self) {
        self.omega = self.parameters.rated_omega * self.parameters.governed_fraction;
    }

    pub fn rotor_fraction(&self) -> f64 {
        self.omega / self.parameters.rated_omega
    }

    pub fn rated_rpm(&self) -> f64 {
        self.parameters.rated_omega * 60.0 / std::f64::consts::TAU
    }

    /// Hub position relative to the centre of gravity, body axes.
    pub fn hub(&self) -> DVec3 {
        self.parameters.hub
    }

    /// Disc tilt in radians: pitch (forward positive), roll (right
    /// positive), relative to the mast.
    pub fn tilt(&self) -> [f64; 2] {
        self.tilt
    }

    /// Maximum disc tilt from full cyclic, radians.
    pub fn max_disc(&self) -> f64 {
        self.parameters.max_disc
    }

    /// Collective that holds a hover at this mass and density with
    /// the rotor at governed speed, by bisection on thrust.
    pub fn hover_collective(&self, mass: f64, density: f64) -> Result<f64> {
        ensure!(
            mass > 0.0 && density > 0.0 && mass.is_finite() && density.is_finite(),
            "invalid hover mass or density"
        );
        let weight = mass * 9.80665;
        let thrust = |collective| {
            let mut probe = Helicopter {
                parameters: self.parameters,
                omega: self.parameters.rated_omega * self.parameters.governed_fraction,
                tilt: self.parameters.static_tilt,
            };
            probe
                .advance(
                    0.0,
                    Controls {
                        collective,
                        throttle: 1.0,
                        ..Controls::default()
                    },
                    density,
                    DVec3::ZERO,
                    DVec3::ZERO,
                    None,
                )
                .map(|output| output.thrust)
        };
        ensure!(
            thrust(1.0)? >= weight,
            "rotor cannot hover at this mass and density"
        );
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..60 {
            let middle = 0.5 * (low + high);
            if thrust(middle)? < weight {
                low = middle;
            } else {
                high = middle;
            }
        }
        Ok(0.5 * (low + high))
    }

    /// Advance rotor speed and disc tilt by dt and return the wrench
    /// at the start of the step. Velocity and angular velocity are
    /// body axes; hub_height is metres above ground when known.
    pub fn advance(
        &mut self,
        dt: f64,
        controls: Controls,
        density: f64,
        velocity: DVec3,
        angular_velocity: DVec3,
        hub_height: Option<f64>,
    ) -> Result<Output> {
        ensure!(dt.is_finite() && dt >= 0.0, "invalid helicopter input");
        let output = self.output(controls, density, velocity, angular_velocity, hub_height)?;
        if dt > 0.0 {
            let p = self.parameters;
            let tip_speed = self.omega * p.radius;
            // Disc flap lag toward cyclic plus flapback from forward
            // and side velocity.
            let mu_x = if tip_speed > 1.0 {
                velocity.x / tip_speed
            } else {
                0.0
            };
            let mu_y = if tip_speed > 1.0 {
                velocity.y / tip_speed
            } else {
                0.0
            };
            let target = [
                p.static_tilt[0] + controls.cyclic_pitch * p.max_disc * p.cyclic_scalar[0]
                    - 0.35 * mu_x,
                p.static_tilt[1] + controls.cyclic_roll * p.max_disc * p.cyclic_scalar[1]
                    - 0.35 * mu_y,
            ];
            let tau = 0.12 * (p.rated_omega / self.omega.max(1.0)).clamp(0.5, 4.0);
            let blend = 1.0 - (-dt / tau).exp();
            self.tilt[0] += (target[0] - self.tilt[0]) * blend;
            self.tilt[1] += (target[1] - self.tilt[1]) * blend;

            if controls.throttle > 0.05 {
                // Governed spool with collective droop; a correlator
                // feeds throttle in with collective and cancels most
                // of the droop.
                let droop = 0.04
                    * p.collective_torque_scalar
                    * controls.collective
                    * if p.correlator { 0.25 } else { 1.0 };
                let target = p.rated_omega
                    * p.governed_fraction
                    * (0.25 + 0.75 * controls.throttle)
                    * (1.0 - droop);
                let tau = (p.rotor_inertia * p.rated_omega / 60_000.0).clamp(0.8, 4.0);
                self.omega += (target - self.omega) * (1.0 - (-dt / tau).exp());
            } else {
                // Free rotor: aerodynamic torque spins it down, or up
                // in autorotative descent when torque goes negative.
                let brake = if controls.rotor_brake {
                    p.rotor_brake_scalar * 2.0 * self.omega
                } else {
                    0.0
                };
                self.omega = (self.omega - dt * (output.torque / p.rotor_inertia + brake))
                    .clamp(0.0, p.rated_omega * 1.3);
            }
        }
        Ok(output)
    }

    /// Wrench and rotor loads at the current rotor speed and disc
    /// tilt, without advancing either. Velocity and angular velocity
    /// are body axes; hub_height is metres above ground when known.
    pub fn output(
        &self,
        controls: Controls,
        density: f64,
        velocity: DVec3,
        angular_velocity: DVec3,
        hub_height: Option<f64>,
    ) -> Result<Output> {
        let p = self.parameters;
        ensure!(
            density.is_finite()
                && density > 0.0
                && velocity.is_finite()
                && angular_velocity.is_finite()
                && (0.0..=1.0).contains(&controls.collective)
                && (-1.0..=1.0).contains(&controls.cyclic_pitch)
                && (-1.0..=1.0).contains(&controls.cyclic_roll)
                && (-1.0..=1.0).contains(&controls.pedal)
                && (0.0..=1.0).contains(&controls.throttle)
                && hub_height.is_none_or(|height| height.is_finite() && height >= 0.0),
            "invalid helicopter input"
        );
        let tip_speed = self.omega * p.radius;
        let area = std::f64::consts::PI * p.radius * p.radius;
        let (thrust, torque, induced) = if tip_speed > 1.0 {
            let theta = COLLECTIVE_MIN + controls.collective * COLLECTIVE_TRAVEL;
            let mu = velocity.truncate().length() / tip_speed;
            // Climb speed positive up; body z is down.
            let climb = -velocity.z / tip_speed;
            let mut lambda_i = 0.03;
            let mut ct;
            for _ in 0..50 {
                let lambda = lambda_i + climb;
                ct = 0.5 * p.solidity * LIFT_SLOPE * (theta / 3.0 - lambda / 2.0);
                let next = if ct <= 0.0 {
                    // Descending or flat pitch: momentum theory has
                    // no positive induced flow to solve for.
                    (ct / (2.0 * (mu * mu + lambda * lambda).sqrt().max(0.02))).max(-0.1)
                } else {
                    ct / (2.0 * (mu * mu + lambda * lambda).sqrt().max(1e-6))
                };
                if (next - lambda_i).abs() < 1e-10 {
                    lambda_i = next;
                    break;
                }
                lambda_i = 0.5 * (lambda_i + next);
            }
            let lambda = lambda_i + climb;
            ct = 0.5 * p.solidity * LIFT_SLOPE * (theta / 3.0 - lambda / 2.0);
            let cq = p.solidity * p.profile_drag / 8.0 * (1.0 + 4.65 * mu * mu) + lambda * ct;
            let scale = density * area * tip_speed * tip_speed;
            (
                ct * scale,
                cq * scale * p.radius * p.torque_scalar,
                lambda_i * tip_speed,
            )
        } else {
            (0.0, 0.0, 0.0)
        };
        // Cheeseman-Bennett ground effect, capped near the surface.
        let ground_factor = hub_height.map_or(1.0, |height| {
            let ratio = p.radius / (4.0 * height.max(p.radius * 0.3));
            (1.0 / (1.0 - ratio * ratio)).min(1.3)
        });
        let thrust = thrust.max(0.0) * ground_factor;

        // Thrust acts along the tilted disc normal. Pitch tilt
        // forward gives a forward component; body z is down.
        let (pitch, roll) = (self.tilt[0], self.tilt[1]);
        let normal = DVec3::new(
            pitch.sin() * roll.cos(),
            roll.sin(),
            -pitch.cos() * roll.cos(),
        )
        .normalize();
        let mut force = normal * thrust;
        let mut moment = p.hub.cross(force);
        // Torque reaction yaws the nose right (positive z, down).
        moment.z += torque;
        let mut tail_thrust = 0.0;
        if let Some(tail) = p.tail {
            let arm = -tail.x;
            let trim = torque / arm;
            tail_thrust = (trim - controls.pedal * p.pedal_scalar * trim.abs().max(1.0))
                .clamp(-2.0 * trim.abs() - 100.0, 2.0 * trim.abs() + 100.0);
            let side = DVec3::Y * tail_thrust * p.tail_translating_scalar;
            force += side;
            moment += tail.cross(side);
        }
        // Fuselage drag on the authored reference areas.
        let drag = |speed: f64, area: f64, coefficient: f64| {
            -0.5 * density * speed.abs() * speed * area * coefficient.clamp(0.0, 2.0)
        };
        force.x += drag(velocity.x, p.frontal_area, p.frontal_drag);
        force.y += drag(velocity.y, p.side_area, p.side_drag);
        // Hub and fuselage rate damping, scaled with thrust so a
        // stopped rotor does not damp like a flying one.
        let damping = thrust * p.hub.z.abs().max(0.2);
        moment.x -= damping * 0.08 * angular_velocity.x;
        moment.y -= damping * 0.08 * angular_velocity.y;
        moment.z -= damping * 0.02 * angular_velocity.z;

        let output = Output {
            wrench: Wrench { force, moment },
            thrust,
            torque,
            power: torque * self.omega,
            induced_velocity: induced,
            tail_thrust,
            rotor_fraction: self.rotor_fraction(),
        };
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Robinson R22-like numbers: 3.84 m radius, 530 rpm, two blades.
    fn r22() -> Helicopter {
        let mut helicopter = Helicopter::new(Parameters {
            radius: 3.84,
            rated_omega: 530.0 * std::f64::consts::TAU / 60.0,
            solidity: 0.03,
            profile_drag: 0.01,
            hub: DVec3::new(0.0, 0.0, -0.9),
            tail: Some(DVec3::new(-3.6, 0.0, -0.3)),
            max_disc: 10f64.to_radians(),
            static_tilt: [0.0, 0.0],
            cyclic_scalar: [1.0, 1.0],
            pedal_scalar: 1.0,
            torque_scalar: 1.0,
            collective_torque_scalar: 1.0,
            tail_translating_scalar: 1.0,
            governed_fraction: 1.0,
            correlator: true,
            rotor_brake_scalar: 1.0,
            rotor_inertia: 180.0,
            frontal_area: 1.4,
            side_area: 3.5,
            frontal_drag: 0.7,
            side_drag: 0.9,
        })
        .unwrap();
        helicopter.start_running();
        helicopter
    }

    fn hover(collective: f64) -> Controls {
        Controls {
            collective,
            throttle: 1.0,
            ..Controls::default()
        }
    }

    #[test]
    fn hover_collective_lifts_the_weight_with_plausible_power() {
        let mut helicopter = r22();
        let collective = helicopter.hover_collective(600.0, 1.225).unwrap();
        assert!((0.4..0.9).contains(&collective), "{collective}");
        let output = helicopter
            .advance(
                0.0,
                hover(collective),
                1.225,
                DVec3::ZERO,
                DVec3::ZERO,
                None,
            )
            .unwrap();
        assert!((output.thrust - 600.0 * 9.80665).abs() < 1.0, "{output:?}");
        // R22 hover power is tens of kilowatts, not single digits
        // and not hundreds.
        assert!((30_000.0..110_000.0).contains(&output.power), "{output:?}");
        assert!((3.0..9.0).contains(&output.induced_velocity), "{output:?}");
        // Thinner air needs more collective, then cannot hover.
        assert!(helicopter.hover_collective(600.0, 0.8).unwrap() > collective);
        assert!(helicopter.hover_collective(600.0, 0.3).is_err());
    }

    #[test]
    fn tail_rotor_balances_torque_and_pedals_yaw() {
        let mut helicopter = r22();
        let collective = helicopter.hover_collective(600.0, 1.225).unwrap();
        let neutral = helicopter
            .advance(
                0.0,
                hover(collective),
                1.225,
                DVec3::ZERO,
                DVec3::ZERO,
                None,
            )
            .unwrap();
        assert!(neutral.wrench.moment.z.abs() < 1.0, "{neutral:?}");
        // Translating tendency: tail thrust pushes the aircraft right.
        assert!(neutral.wrench.force.y > 100.0, "{neutral:?}");
        let mut controls = hover(collective);
        controls.pedal = 1.0;
        let right = helicopter
            .advance(0.0, controls, 1.225, DVec3::ZERO, DVec3::ZERO, None)
            .unwrap();
        assert!(right.wrench.moment.z > 100.0, "{right:?}");
        controls.pedal = -1.0;
        let left = helicopter
            .advance(0.0, controls, 1.225, DVec3::ZERO, DVec3::ZERO, None)
            .unwrap();
        assert!(left.wrench.moment.z < -100.0, "{left:?}");
    }

    #[test]
    fn cyclic_tilts_thrust_and_ground_effect_helps() {
        let mut helicopter = r22();
        let collective = helicopter.hover_collective(600.0, 1.225).unwrap();
        let mut controls = hover(collective);
        controls.cyclic_pitch = 1.0;
        for _ in 0..120 {
            helicopter
                .advance(1.0 / 60.0, controls, 1.225, DVec3::ZERO, DVec3::ZERO, None)
                .unwrap();
        }
        let forward = helicopter
            .advance(0.0, controls, 1.225, DVec3::ZERO, DVec3::ZERO, None)
            .unwrap();
        assert!(forward.wrench.force.x > 500.0, "{forward:?}");
        assert!(forward.wrench.force.z < -5_000.0, "{forward:?}");
        // Hub above the CG: forward thrust pitches the nose down,
        // which is negative rotation about the rightward y axis.
        assert!(forward.wrench.moment.y < 0.0, "{forward:?}");
        controls.cyclic_pitch = 0.0;
        controls.cyclic_roll = 1.0;
        for _ in 0..120 {
            helicopter
                .advance(1.0 / 60.0, controls, 1.225, DVec3::ZERO, DVec3::ZERO, None)
                .unwrap();
        }
        let right = helicopter
            .advance(0.0, controls, 1.225, DVec3::ZERO, DVec3::ZERO, None)
            .unwrap();
        assert!(right.wrench.force.y > 500.0, "{right:?}");
        let mut fresh = r22();
        let low = fresh
            .advance(
                0.0,
                hover(collective),
                1.225,
                DVec3::ZERO,
                DVec3::ZERO,
                Some(1.5),
            )
            .unwrap();
        let high = fresh
            .advance(
                0.0,
                hover(collective),
                1.225,
                DVec3::ZERO,
                DVec3::ZERO,
                Some(30.0),
            )
            .unwrap();
        assert!(low.thrust > high.thrust * 1.05, "{low:?} {high:?}");
    }

    #[test]
    fn forward_speed_adds_translational_lift_and_drag() {
        let mut helicopter = r22();
        let collective = helicopter.hover_collective(600.0, 1.225).unwrap();
        let still = helicopter
            .advance(
                0.0,
                hover(collective),
                1.225,
                DVec3::ZERO,
                DVec3::ZERO,
                None,
            )
            .unwrap();
        let moving = helicopter
            .advance(
                0.0,
                hover(collective),
                1.225,
                DVec3::X * 25.0,
                DVec3::ZERO,
                None,
            )
            .unwrap();
        assert!(moving.thrust > still.thrust, "{moving:?} {still:?}");
        assert!(moving.wrench.force.x < 0.0, "fuselage drag: {moving:?}");
        assert!(moving.induced_velocity < still.induced_velocity);
    }

    #[test]
    fn rotor_spools_droops_and_autorotates() {
        let mut helicopter = r22();
        helicopter.omega = 0.0;
        for _ in 0..600 {
            helicopter
                .advance(
                    1.0 / 60.0,
                    hover(0.3),
                    1.225,
                    DVec3::ZERO,
                    DVec3::ZERO,
                    None,
                )
                .unwrap();
        }
        assert!(
            helicopter.rotor_fraction() > 0.9,
            "{}",
            helicopter.rotor_fraction()
        );
        // Full collective without a correlator droops the rotor.
        helicopter.parameters.correlator = false;
        let before = helicopter.rotor_fraction();
        for _ in 0..600 {
            helicopter
                .advance(
                    1.0 / 60.0,
                    hover(1.0),
                    1.225,
                    DVec3::ZERO,
                    DVec3::ZERO,
                    None,
                )
                .unwrap();
        }
        assert!(helicopter.rotor_fraction() < before - 0.01);
        // Throttle off in a descent at low collective: the rotor
        // keeps turning instead of stopping.
        helicopter.start_running();
        let controls = Controls {
            collective: 0.15,
            ..Controls::default()
        };
        for _ in 0..600 {
            helicopter
                .advance(
                    1.0 / 60.0,
                    controls,
                    1.225,
                    DVec3::Z * 8.0,
                    DVec3::ZERO,
                    None,
                )
                .unwrap();
        }
        assert!(
            helicopter.rotor_fraction() > 0.5,
            "autorotation spun down: {}",
            helicopter.rotor_fraction()
        );
        assert!(
            helicopter
                .advance(0.0, hover(2.0), 1.225, DVec3::ZERO, DVec3::ZERO, None)
                .is_err()
        );
    }

    #[test]
    fn loads_from_cfg_sections() {
        let config = Config::parse(
            "[weight_and_balance]\nreference_datum_position=0,0,0\n\
             [helicopter]\nreference_frontal_area=17.7\nreference_side_area=40\n\
             governed_pct_rpm_ref=1.04\ncorrelator_available=1\n\
             cyclic_roll_control_scalar=0.9\npedal_control_scalar=1.1\n\
             [mainrotor]\nposition=-8.5,0,4.91\nradius=12.583\nratedrpm=510\n\
             number_of_blades=2\nweight_per_blade=26\nweight_to_moi_factor=0.58\n\
             max_disc_angle=12\n[secondaryrotor]\nposition=-22.8,-0.74,1.8\ntailrotor=1\n\
             [fuselage_aerodynamics]\ndrag_force_cf=0.55\nside_drag_force_cf=0.9\n",
        )
        .unwrap();
        let parameters = Parameters::from_config(&config, DVec3::ZERO).unwrap();
        assert!((parameters.radius - 12.583 * FOOT).abs() < 1e-9);
        assert!((parameters.hub.z + 4.91 * FOOT).abs() < 1e-9);
        assert!(parameters.tail.unwrap().x < -6.0);
        assert_eq!(parameters.governed_fraction, 1.04);
        assert!(parameters.correlator);
        assert!(parameters.rotor_inertia > 100.0);
        assert!(Parameters::from_config(&Config::parse("").unwrap(), DVec3::ZERO).is_err());
    }
}
