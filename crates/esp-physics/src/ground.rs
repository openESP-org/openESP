use anyhow::{Result, ensure};
use esp_assets::flight::FlightData;
use esp_formats::cfg::{self, contact::ContactPoints};
use glam::{DMat3, DVec3};

use crate::flight::{MassProperties, Motion, Wrench};

mod friction;

pub struct LandingGear {
    wheels: Vec<Wheel>,
    brake_scale: f64,
    contacts: Vec<Contact>,
    system_type: Option<u32>,
}

struct Contact {
    index: u32,
    position: DVec3,
    damage_speed: f64,
    scrape: bool,
}

#[derive(Debug)]
pub struct Impact {
    pub index: u32,
    pub speed: f64,
    pub damage_speed: f64,
    pub scrape: bool,
}

struct Wheel {
    index: u32,
    sound_type: u32,
    position: DVec3,
    spring: f64,
    damper: f64,
    maximum_compression: f64,
    steering: f64,
    brake_map: u32,
    extension: f64,
    extension_seconds: f64,
    retraction_seconds: f64,
    extension_limit: f64,
    radius: f64,
    rotation: f64,
    angular_speed: f64,
    steer_angle: f64,
    /// Class 3 skid contact: supports weight and grips in every
    /// horizontal direction instead of rolling.
    skid: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct WheelMotion {
    pub index: u32,
    pub rotation: f64,
    pub rpm: f64,
    pub steer_angle: f64,
}

/// Nosewheel steering authority by ground speed. The tiller
/// gives full travel at taxi speed; by takeoff speed only
/// rudder-pedal steering remains, about a fifth of travel, so a
/// full rudder input on the roll does not slew the nosewheel
/// to its stop.
pub fn steering_scale(ground_speed_ms: f64) -> f64 {
    let speed = ground_speed_ms.abs();
    if speed <= 8.0 {
        return 1.0;
    }
    let blend = ((speed - 8.0) / 27.0).clamp(0.0, 1.0);
    let blend = blend * blend * (3.0 - 2.0 * blend);
    1.0 - 0.8 * blend
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Controls {
    pub steering: f64,
    pub brakes: [f64; 2],
    pub parking_brake: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Surface {
    /// Elevation above the local NED origin, in meters.
    pub elevation: f64,
    pub rolling_resistance: f64,
    pub tyre_friction: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Output {
    pub wrench: Wrench,
    pub on_ground: bool,
    /// Largest fraction of maximum suspension travel used by any wheel.
    pub maximum_compression_ratio: f64,
}

impl LandingGear {
    /// Loaded wheel contacts grouped by authored center/auxiliary/left/right sound type.
    pub fn sound_contacts(&self, state: &Motion, cg: DVec3, surface: Surface) -> [bool; 4] {
        let mut contacts = [false; 4];
        for wheel in &self.wheels {
            let Some(contact) = contacts.get_mut(wheel.sound_type as usize) else {
                continue;
            };
            if wheel.extension < 1.0 {
                continue;
            }
            let arm = wheel.position - cg;
            let compression = state.position.z + (state.orientation * arm).z + surface.elevation;
            if compression < 0.0 {
                continue;
            }
            let velocity = state.velocity + state.orientation * state.angular_velocity.cross(arm);
            let excess = (compression - wheel.maximum_compression).max(0.0);
            let normal = wheel.spring * (compression + 19.0 * excess) + wheel.damper * velocity.z;
            *contact |= normal > 0.0;
        }
        contacts
    }
    pub fn animation_positions(
        &self,
        state: &Motion,
        cg: DVec3,
        surface: Surface,
    ) -> impl Iterator<Item = (u32, f64)> + '_ {
        let state = *state;
        self.wheels.iter().map(move |wheel| {
            let arm = state.orientation * (wheel.position - cg);
            let compression = if wheel.extension == 1.0 {
                (state.position.z + arm.z + surface.elevation).max(0.0)
            } else {
                0.0
            };
            (
                wheel.index,
                100.0
                    * (wheel.extension + (compression / wheel.maximum_compression).clamp(0.0, 1.0)),
            )
        })
    }

    pub fn retractable(&self) -> bool {
        self.wheels.iter().any(|w| w.retraction_seconds > 0.0)
    }

    pub fn system_type(&self) -> Option<u32> {
        self.system_type
    }

    pub fn extensions(&self) -> impl Iterator<Item = (u32, f64)> + '_ {
        self.wheels
            .iter()
            .map(|wheel| (wheel.index, wheel.extension))
    }

    pub fn wheel_motion(&self) -> impl Iterator<Item = WheelMotion> + '_ {
        self.wheels.iter().map(|wheel| WheelMotion {
            index: wheel.index,
            rotation: wheel.rotation,
            rpm: wheel.angular_speed * 30.0 / std::f64::consts::PI,
            steer_angle: wheel.steer_angle,
        })
    }

    /// Kinematic wheel animation follows rolling contact. Wheel rotational
    /// inertia and tyre slip are not part of the contact solver yet.
    pub fn advance_wheel_motion(
        &mut self,
        state: &Motion,
        cg: DVec3,
        surface: Surface,
        controls: Controls,
        dt: f64,
    ) -> Result<()> {
        ensure!(dt.is_finite() && dt >= 0.0, "invalid wheel timestep");
        self.forces(state, cg, surface, controls)?;
        for wheel in &mut self.wheels {
            let arm = wheel.position - cg;
            let world_arm = state.orientation * arm;
            let compression = state.position.z + world_arm.z + surface.elevation;
            let contact = wheel.extension == 1.0 && compression >= 0.0;
            let velocity = state.velocity + state.orientation * state.angular_velocity.cross(arm);
            if wheel.skid {
                wheel.angular_speed = 0.0;
                wheel.steer_angle = 0.0;
                continue;
            }
            let caster = (wheel.steering - std::f64::consts::PI).abs() < 1e-6;
            let body_velocity = state.orientation.conjugate() * velocity;
            wheel.steer_angle = if caster && velocity.truncate().length_squared() > 1e-12 {
                body_velocity.y.atan2(body_velocity.x)
            } else if caster {
                wheel.steer_angle
            } else {
                controls.steering
                    * steering_scale(state.velocity.truncate().length())
                    * wheel.steering
            };
            if contact && wheel.radius > 0.0 {
                let direction = state.orientation
                    * DVec3::new(wheel.steer_angle.cos(), wheel.steer_angle.sin(), 0.0);
                if let Some(direction) = DVec3::new(direction.x, direction.y, 0.0).try_normalize() {
                    let brake = if wheel.brake_map == 0 {
                        0.0
                    } else if controls.parking_brake {
                        1.0
                    } else {
                        controls.brakes[wheel.brake_map as usize - 1]
                    };
                    wheel.angular_speed = if brake >= 1.0 {
                        0.0
                    } else {
                        velocity.dot(direction) / wheel.radius
                    };
                }
            }
            wheel.rotation =
                (wheel.rotation + wheel.angular_speed * dt).rem_euclid(std::f64::consts::TAU);
        }
        Ok(())
    }

    pub fn extension(&self) -> f64 {
        self.wheels.iter().map(|w| w.extension).sum::<f64>() / self.wheels.len() as f64
    }

    pub fn advance(&mut self, down: bool, airspeed_knots: f64, dt: f64) -> Result<()> {
        ensure!(
            airspeed_knots.is_finite() && airspeed_knots >= 0.0 && dt.is_finite() && dt >= 0.0,
            "invalid landing gear control"
        );
        for wheel in &mut self.wheels {
            if wheel.retraction_seconds == 0.0 {
                continue;
            }
            if down {
                if wheel.extension_limit > 0.0 && airspeed_knots > wheel.extension_limit {
                    continue;
                }
                let step = if wheel.extension_seconds > 0.0 {
                    dt / wheel.extension_seconds
                } else {
                    1.0
                };
                wheel.extension = (wheel.extension + step).min(1.0);
            } else {
                wheel.extension = (wheel.extension - dt / wheel.retraction_seconds).max(0.0);
            }
        }
        Ok(())
    }

    pub fn from_data(data: &FlightData, empty_cg: DVec3, empty_mass_kg: f64) -> Result<Self> {
        let config = &data.configuration;
        let contacts = ContactPoints::from_config(config)?;
        for rejected in &contacts.rejected {
            let class = rejected
                .source
                .split(',')
                .next()
                .and_then(|v| v.trim().parse::<u32>().ok());
            ensure!(
                matches!(class, Some(0 | 2 | 3)),
                "invalid landing gear: {}",
                rejected.error
            );
            eprintln!(
                "ground contact {} omitted: {}",
                rejected.index, rejected.error
            );
        }
        ensure!(
            contacts.points.iter().all(|p| matches!(p.class, 0..=3)),
            "only wheel, scrape and skid ground contacts are supported"
        );
        let datum = cfg::aircraft::ReferencePoints::from_config(config)?
            .datum_feet
            .unwrap_or([0.0; 3]);
        let position =
            |p: [f64; 3]| DVec3::new(p[0] + datum[0], p[1] + datum[1], -p[2] - datum[2]) * 0.3048;
        let collision_contacts = contacts
            .points
            .iter()
            .filter(|p| p.class != 0)
            .map(|p| Contact {
                index: p.index,
                position: position(p.position_feet),
                damage_speed: p.impact_feet_per_minute * 0.3048 / 60.0,
                scrape: p.class == 2,
            })
            .collect();
        let definitions = contacts
            .points
            .iter()
            .filter(|p| matches!(p.class, 1 | 3))
            .collect::<Vec<_>>();
        ensure!(
            definitions.len() >= 3,
            "at least three wheel or skid contact points are required"
        );
        // The empty-aircraft support loads determine the spring rates from the
        // configured static compressions. For additional wheels, solve the
        // minimum-norm load distribution. Unloaded supports need additional
        // stiffness data rather than an invented spring rate.
        let arms = definitions
            .iter()
            .map(|p| {
                let r = position(p.position_feet) - empty_cg;
                DVec3::new(1.0, r.x, r.y)
            })
            .collect::<Vec<_>>();
        let matrix = arms.iter().fold(DMat3::ZERO, |m, a| {
            m + DMat3::from_cols(*a * a.x, *a * a.y, *a * a.z)
        });
        ensure!(
            matrix.determinant().abs() > 1e-12,
            "wheel supports do not span the aircraft center of gravity"
        );
        let multipliers = matrix.inverse() * DVec3::new(empty_mass_kg * 9.80665, 0.0, 0.0);
        let support = arms.iter().map(|a| a.dot(multipliers));
        let mut wheels = Vec::new();
        for (point, load) in definitions.into_iter().zip(support) {
            ensure!(
                load > 0.0,
                "cannot derive suspension stiffness for unloaded contact {}",
                point.index
            );
            // Skid rows sometimes author zero travel for a rigid
            // tube; a small flex keeps the spring derivation finite.
            let compression_feet = if point.class == 3 && point.static_compression_feet == 0.0 {
                0.1
            } else {
                point.static_compression_feet
            };
            let ratio = if point.class == 3 && point.maximum_compression_ratio < 1.0 {
                2.5
            } else {
                point.maximum_compression_ratio
            };
            ensure!(
                compression_feet > 0.0 && ratio >= 1.0,
                "invalid suspension for contact {}",
                point.index
            );
            let spring = load / (compression_feet * 0.3048);
            let damper = 2.0 * point.damping_ratio * (spring * load / 9.80665).sqrt();
            wheels.push(Wheel {
                index: point.index,
                sound_type: point.sound_type,
                position: position(point.position_feet),
                spring,
                damper,
                maximum_compression: compression_feet * ratio * 0.3048,
                steering: point.steering_degrees.to_radians(),
                brake_map: point.brake_map,
                extension: 1.0,
                extension_seconds: point.extension_seconds,
                retraction_seconds: point.retraction_seconds,
                extension_limit: point.extension_limit_knots,
                radius: point.wheel_radius_feet * 0.3048,
                rotation: 0.0,
                angular_speed: 0.0,
                steer_angle: 0.0,
                skid: point.class == 3,
            });
        }
        let brake_scale = config.number("brakes", "toe_brakes_scale")?.unwrap_or(1.0);
        ensure!(brake_scale >= 0.0, "invalid toe brake scalar");
        Ok(Self {
            wheels,
            brake_scale,
            contacts: collision_contacts,
            system_type: contacts.gear_system_type,
        })
    }

    pub fn impact(
        &self,
        before: &Motion,
        after: &Motion,
        cg: DVec3,
        surface: Surface,
    ) -> Option<Impact> {
        for contact in &self.contacts {
            if !contact.scrape
                && self
                    .wheels
                    .iter()
                    .find(|w| w.index == contact.index)
                    .is_some_and(|w| w.extension < 1.0)
            {
                continue;
            }
            let arm = contact.position - cg;
            let old = (before.position + before.orientation * arm).z + surface.elevation;
            let new = (after.position + after.orientation * arm).z + surface.elevation;
            let speed = (before.velocity + before.orientation * before.angular_velocity.cross(arm))
                .z
                .max(0.0);
            if new >= 0.0
                && (contact.scrape
                    || (old < 0.0 && contact.damage_speed > 0.0 && speed > contact.damage_speed))
            {
                return Some(Impact {
                    index: contact.index,
                    speed,
                    damage_speed: contact.damage_speed,
                    scrape: contact.scrape,
                });
            }
        }
        None
    }

    pub fn forces(
        &self,
        state: &Motion,
        cg: DVec3,
        surface: Surface,
        controls: Controls,
    ) -> Result<Output> {
        ensure!(
            surface.elevation.is_finite()
                && surface.rolling_resistance.is_finite()
                && surface.rolling_resistance >= 0.0
                && surface.tyre_friction.is_finite()
                && surface.tyre_friction >= 0.0,
            "invalid ground surface"
        );
        ensure!(
            cg.is_finite()
                && state.position.is_finite()
                && state.velocity.is_finite()
                && state.orientation.is_finite()
                && state.angular_velocity.is_finite(),
            "invalid ground contact state"
        );
        ensure!(
            controls.steering.is_finite()
                && controls.steering.abs() <= 1.0
                && controls
                    .brakes
                    .iter()
                    .all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
            "invalid ground controls"
        );
        let mut output = Output::default();
        for wheel in &self.wheels {
            if wheel.extension < 1.0 {
                continue;
            }
            let arm = wheel.position - cg;
            let world_arm = state.orientation * arm;
            let compression = state.position.z + world_arm.z + surface.elevation;
            if compression < 0.0 {
                continue;
            }
            let velocity = state.velocity + state.orientation * state.angular_velocity.cross(arm);
            let excess = (compression - wheel.maximum_compression).max(0.0);
            // Progressive bump stop beyond the authored suspension travel.
            let normal =
                (wheel.spring * (compression + 19.0 * excess) + wheel.damper * velocity.z).max(0.0);
            if normal == 0.0 {
                continue;
            }
            let force = state.orientation.conjugate() * (-DVec3::Z * normal);
            output.wrench.force += force;
            output.wrench.moment += arm.cross(force);
            output.on_ground = true;
            output.maximum_compression_ratio = output
                .maximum_compression_ratio
                .max(compression / wheel.maximum_compression);
        }
        ensure!(
            output.wrench.force.is_finite() && output.wrench.moment.is_finite(),
            "non-finite landing gear forces"
        );
        Ok(output)
    }

    /// Apply tyre impulses and their midpoint pose correction after integrating
    /// the non-friction forces over `dt`.
    pub fn solve_friction(
        &self,
        state: &mut Motion,
        mass: &MassProperties,
        cg: DVec3,
        surface: Surface,
        controls: Controls,
        dt: f64,
    ) -> Result<()> {
        friction::solve(self, state, mass, cg, surface, controls, dt)
    }

    pub fn clearance(&self, state: &Motion, cg: DVec3, elevation: f64) -> f64 {
        self.wheels
            .iter()
            .map(|w| -(state.position + state.orientation * (w.position - cg)).z - elevation)
            .fold(f64::INFINITY, f64::min)
    }

    pub fn wheel_indices(&self) -> impl Iterator<Item = u32> + '_ {
        self.wheels.iter().map(|w| w.index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flight::MassProperties;

    fn tripod() -> LandingGear {
        let spring = 100.0 * 9.80665 / 0.1;
        LandingGear {
            wheels: [
                DVec3::new(2.0, 0.0, 1.0),
                DVec3::new(-1.0, -1.0, 1.0),
                DVec3::new(-1.0, 1.0, 1.0),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, position)| Wheel {
                index: i as u32,
                sound_type: i as u32,
                position,
                spring,
                damper: 2.0 * 0.8 * (spring * 100.0).sqrt(),
                maximum_compression: 0.25,
                steering: if i == 0 { 30.0_f64.to_radians() } else { 0.0 },
                brake_map: i as u32,
                extension: 1.0,
                extension_seconds: 1.0,
                retraction_seconds: 1.0,
                extension_limit: 0.0,
                radius: 0.3,
                rotation: 0.0,
                angular_speed: 0.0,
                steer_angle: 0.0,
                skid: false,
            })
            .collect(),
            brake_scale: 1.0,
            contacts: vec![],
            system_type: None,
        }
    }

    #[test]
    fn retracted_wheels_do_not_apply_ground_forces_and_obey_extension_limits() {
        let mut gear = tripod();
        let state = Motion {
            position: DVec3::new(0.0, 0.0, -0.9),
            ..Motion::default()
        };
        assert!(
            gear.forces(&state, DVec3::ZERO, SURFACE, Controls::default())
                .unwrap()
                .on_ground
        );
        for wheel in &mut gear.wheels {
            wheel.extension_limit = 100.0;
        }
        gear.advance(false, 0.0, 1.0).unwrap();
        assert!(
            !gear
                .forces(&state, DVec3::ZERO, SURFACE, Controls::default())
                .unwrap()
                .on_ground
        );
        gear.advance(true, 110.0, 1.0).unwrap();
        assert_eq!(gear.extension(), 0.0);
        gear.advance(true, 90.0, 1.0).unwrap();
        assert!(
            gear.forces(&state, DVec3::ZERO, SURFACE, Controls::default())
                .unwrap()
                .on_ground
        );
    }

    #[test]
    fn sound_contacts_follow_individual_loaded_wheels_and_sound_types() {
        let mut gear = tripod();
        gear.wheels[1].sound_type = 2;
        gear.wheels[2].sound_type = 3;
        let mut state = Motion {
            position: DVec3::new(0.0, 0.0, -0.9),
            ..Motion::default()
        };
        assert_eq!(
            gear.sound_contacts(&state, DVec3::ZERO, SURFACE),
            [true, false, true, true]
        );
        gear.wheels[1].extension = 0.0;
        assert_eq!(
            gear.sound_contacts(&state, DVec3::ZERO, SURFACE),
            [true, false, false, true]
        );
        state.position.z = -2.0;
        assert_eq!(
            gear.sound_contacts(&state, DVec3::ZERO, SURFACE),
            [false; 4]
        );
    }

    #[test]
    fn wheel_animation_uses_contact_velocity_radius_steering_and_brakes() {
        let mut gear = tripod();
        let mut state = Motion {
            position: DVec3::new(0.0, 0.0, -0.9),
            velocity: DVec3::X * 3.0,
            ..Motion::default()
        };
        gear.advance_wheel_motion(&state, DVec3::ZERO, SURFACE, Controls::default(), 0.1)
            .unwrap();
        let wheels = gear.wheel_motion().collect::<Vec<_>>();
        assert!((wheels[0].rotation - 1.0).abs() < 1e-12);
        assert!((wheels[0].rpm - 10.0 * 30.0 / std::f64::consts::PI).abs() < 1e-10);
        let steering = Controls {
            steering: 0.5,
            parking_brake: true,
            ..Controls::default()
        };
        gear.advance_wheel_motion(&state, DVec3::ZERO, SURFACE, steering, 0.1)
            .unwrap();
        let wheels = gear.wheel_motion().collect::<Vec<_>>();
        assert!((wheels[0].steer_angle - 15.0_f64.to_radians()).abs() < 1e-12);
        assert!(wheels[0].rpm > 0.0);
        assert_eq!(wheels[1].rpm, 0.0);
        state.position.z = -2.0;
        gear.advance_wheel_motion(&state, DVec3::ZERO, SURFACE, Controls::default(), 0.1)
            .unwrap();
        assert_eq!(gear.wheel_motion().nth(1).unwrap().rpm, 0.0);
    }

    const SURFACE: Surface = Surface {
        elevation: 0.0,
        rolling_resistance: 0.02,
        tyre_friction: 0.8,
    };

    #[test]
    fn suspension_balances_weight_and_never_pulls_the_aircraft_down() {
        let gear = tripod();
        let mut state = Motion {
            position: DVec3::new(0.0, 0.0, -0.9),
            ..Motion::default()
        };
        let output = gear
            .forces(&state, DVec3::ZERO, SURFACE, Controls::default())
            .unwrap();
        assert!((output.wrench.force.z + 300.0 * 9.80665).abs() < 1e-10);
        assert!(output.wrench.moment.length() < 1e-10);
        assert!(output.on_ground);
        state.velocity.z = -10.0;
        assert!(
            !gear
                .forces(&state, DVec3::ZERO, SURFACE, Controls::default())
                .unwrap()
                .on_ground
        );
        state.position.z = -2.0;
        assert_eq!(gear.clearance(&state, DVec3::ZERO, 0.0), 1.0);
        assert_eq!(
            gear.forces(&state, DVec3::ZERO, SURFACE, Controls::default())
                .unwrap()
                .wrench
                .force,
            DVec3::ZERO
        );
    }

    #[test]
    fn drop_settles_on_the_configured_springs_without_energy_growth() {
        let gear = tripod();
        let mass =
            MassProperties::new(300.0, DMat3::from_diagonal(DVec3::new(400.0, 600.0, 600.0)))
                .unwrap();
        let mut state = Motion {
            position: DVec3::new(0.0, 0.0, -1.5),
            ..Motion::default()
        };
        for _ in 0..2400 {
            state
                .advance(&mass, 1.0 / 240.0, DVec3::Z * 9.80665, |s| {
                    Ok(gear
                        .forces(s, DVec3::ZERO, SURFACE, Controls::default())?
                        .wrench)
                })
                .unwrap();
        }
        assert!((state.position.z + 0.9).abs() < 1e-6, "{state:?}");
        assert!(state.velocity.length() < 1e-6, "{state:?}");
        assert!(state.angular_velocity.length() < 1e-6, "{state:?}");
    }

    #[test]
    fn braking_opposes_motion_and_respects_the_friction_circle() {
        let gear = tripod();
        let mass =
            MassProperties::new(300.0, DMat3::from_diagonal(DVec3::new(400.0, 600.0, 600.0)))
                .unwrap();
        let mut state = Motion {
            position: DVec3::new(0.0, 0.0, -0.9),
            velocity: DVec3::new(15.0, 0.0, 0.0),
            ..Motion::default()
        };
        let mut coasting = state;
        let mut braking = state;
        gear.solve_friction(
            &mut coasting,
            &mass,
            DVec3::ZERO,
            SURFACE,
            Controls::default(),
            1.0 / 240.0,
        )
        .unwrap();
        gear.solve_friction(
            &mut braking,
            &mass,
            DVec3::ZERO,
            SURFACE,
            Controls {
                parking_brake: true,
                ..Controls::default()
            },
            1.0 / 240.0,
        )
        .unwrap();
        assert!(braking.velocity.x < coasting.velocity.x);
        state.velocity.y = 15.0;
        let initial = state;
        gear.solve_friction(
            &mut state,
            &mass,
            DVec3::ZERO,
            SURFACE,
            Controls {
                parking_brake: true,
                ..Controls::default()
            },
            1.0 / 240.0,
        )
        .unwrap();
        let impulse = (state.velocity - initial.velocity) * mass.kilograms();
        assert!(impulse.dot(initial.velocity) < 0.0);
        assert!(
            impulse.truncate().length() <= 300.0 * 9.80665 * SURFACE.tyre_friction / 240.0 + 1e-9
        );
    }

    #[test]
    fn swept_contacts_detect_hard_touchdowns_and_scrapes() {
        let mut gear = tripod();
        gear.contacts.push(Contact {
            index: 0,
            position: DVec3::Z,
            damage_speed: 5.0,
            scrape: false,
        });
        let before = Motion {
            position: -DVec3::Z * 1.01,
            velocity: DVec3::Z * 6.0,
            ..Motion::default()
        };
        let after = Motion {
            position: -DVec3::Z * 0.99,
            velocity: DVec3::ZERO,
            ..before
        };
        let impact = gear.impact(&before, &after, DVec3::ZERO, SURFACE).unwrap();
        assert_eq!(impact.index, 0);
        assert_eq!(
            impact.speed, 6.0,
            "collision must retain approach speed before suspension damping"
        );
        assert!(
            gear.impact(
                &Motion {
                    velocity: DVec3::Z,
                    ..before
                },
                &after,
                DVec3::ZERO,
                SURFACE
            )
            .is_none()
        );
        gear.contacts[0].scrape = true;
        assert!(
            gear.impact(&after, &after, DVec3::ZERO, SURFACE)
                .unwrap()
                .scrape
        );
    }

    #[test]
    fn tyre_impulses_dissipate_translation_and_rotation_energy() {
        let gear = tripod();
        let mass =
            MassProperties::new(300.0, DMat3::from_diagonal(DVec3::new(400.0, 600.0, 600.0)))
                .unwrap();
        let energy = |s: &Motion| {
            0.5 * mass.kilograms() * s.velocity.length_squared()
                + 0.5 * s.angular_velocity.dot(mass.inertia * s.angular_velocity)
        };
        for index in 0..24 {
            let i = f64::from(index);
            let mut state = Motion {
                position: -DVec3::Z * 0.9,
                velocity: DVec3::new(5.0 * i - 40.0, 11.0 - i, 0.0),
                angular_velocity: DVec3::new(0.17 * i - 2.0, 1.0 - 0.11 * i, 0.07 * i - 0.5),
                ..Motion::default()
            };
            let before = energy(&state);
            gear.solve_friction(
                &mut state,
                &mass,
                DVec3::ZERO,
                SURFACE,
                Controls {
                    steering: 0.4,
                    brakes: [0.7, 0.1],
                    parking_brake: false,
                },
                1.0 / 240.0,
            )
            .unwrap();
            assert!(
                energy(&state) <= before + 1e-8,
                "tyre impulses added energy for case {index}"
            );
        }
    }

    #[test]
    fn static_grip_holds_a_steady_force_and_yields_when_overloaded() {
        let gear = tripod();
        let mass =
            MassProperties::new(300.0, DMat3::from_diagonal(DVec3::new(400.0, 600.0, 600.0)))
                .unwrap();
        let controls = Controls {
            parking_brake: true,
            ..Controls::default()
        };
        let mut state = Motion {
            position: -DVec3::Z * 0.9,
            ..Motion::default()
        };
        let step = |state: &mut Motion, push: f64| {
            state
                .advance(&mass, 1.0 / 240.0, DVec3::Z * 9.80665, |s| {
                    let mut loads = gear.forces(s, DVec3::ZERO, SURFACE, controls)?.wrench;
                    loads.force += DVec3::X * push;
                    Ok(loads)
                })
                .unwrap();
            gear.solve_friction(state, &mass, DVec3::ZERO, SURFACE, controls, 1.0 / 240.0)
                .unwrap();
        };
        for _ in 0..2400 {
            step(&mut state, 300.0);
        }
        let before = state.position;
        for _ in 0..2400 {
            step(&mut state, 300.0);
        }
        assert!(
            (state.position - before).truncate().length() < 0.001,
            "static tyre contact crept: {state:?}"
        );
        step(&mut state, 1_000_000.0);
        assert!(
            state.velocity.x > 1.0,
            "overloaded brakes incorrectly pinned the aircraft"
        );
    }
    #[test]
    fn skid_contacts_support_weight_and_grip_in_every_direction() {
        // Four class 3 skid points, 2 ft below the datum, around a
        // 600 kg helicopter whose CG sits at the datum.
        let config = esp_formats::cfg::Config::parse(
            "[weight_and_balance]\nreference_datum_position=0,0,0\n\
             [contact_points]\nstatic_pitch=0\nstatic_cg_height=2.1\n\
             point.0=3,3,-2,-2,1200,0,0,0,0.1,2.5,0.5,0,0,1\n\
             point.1=3,3,2,-2,1200,0,0,0,0.1,2.5,0.5,0,0,2\n\
             point.2=3,-3,-2,-2,1200,0,0,0,0.1,2.5,0.5,0,0,1\n\
             point.3=3,-3,2,-2,1200,0,0,0,0.1,2.5,0.5,0,0,2\n",
        )
        .unwrap();
        let data = FlightData {
            configuration: config,
            air: Vec::new(),
        };
        let gear = LandingGear::from_data(&data, DVec3::ZERO, 600.0).unwrap();
        assert_eq!(gear.wheel_indices().count(), 4);
        // Static compression is 0.1 ft, so the CG rests that far
        // below the uncompressed 2 ft skid height.
        let state = Motion {
            position: DVec3::new(0.0, 0.0, -(2.0 - 0.1) * 0.3048),
            ..Motion::default()
        };
        let output = gear
            .forces(&state, DVec3::ZERO, SURFACE, Controls::default())
            .unwrap();
        assert!(output.on_ground);
        assert!(
            (output.wrench.force.z + 600.0 * 9.80665).abs() < 1.0,
            "{output:?}"
        );
        assert!(output.wrench.moment.length() < 1.0, "{output:?}");
        // A skid does not roll: friction removes most of a forward
        // and a sideways slide in one step, unlike a free wheel.
        let mass = MassProperties::new(
            600.0,
            DMat3::from_diagonal(DVec3::new(800.0, 1200.0, 1200.0)),
        )
        .unwrap();
        for velocity in [DVec3::X, DVec3::Y] {
            let mut sliding = Motion { velocity, ..state };
            gear.solve_friction(
                &mut sliding,
                &mass,
                DVec3::ZERO,
                SURFACE,
                Controls::default(),
                0.25,
            )
            .unwrap();
            assert!(
                sliding.velocity.length() < 0.25,
                "skid kept sliding at {:?}",
                sliding.velocity
            );
        }
        // Skids have no wheel rotation to animate.
        let mut gear = gear;
        gear.advance_wheel_motion(
            &Motion {
                velocity: DVec3::X * 3.0,
                ..state
            },
            DVec3::ZERO,
            SURFACE,
            Controls::default(),
            0.1,
        )
        .unwrap();
        assert!(gear.wheel_motion().all(|wheel| wheel.rpm == 0.0));
    }

    /// A320-class tripod: springs sized so static compression
    /// matches the light tripod at 65 tonnes.
    fn heavy_tripod() -> (LandingGear, MassProperties) {
        let mut gear = tripod();
        let scale = 65_000.0 / 300.0;
        for wheel in &mut gear.wheels {
            wheel.spring *= scale;
            wheel.damper *= scale.sqrt();
            wheel.steering = if wheel.index == 0 {
                75.0_f64.to_radians()
            } else {
                0.0
            };
        }
        let mass = MassProperties::new(
            65_000.0,
            DMat3::from_diagonal(DVec3::new(4.0e6, 6.0e6, 6.0e6)),
        )
        .unwrap();
        (gear, mass)
    }

    fn taxi_step(
        gear: &LandingGear,
        mass: &MassProperties,
        state: &mut Motion,
        thrust_n: f64,
        controls: Controls,
        dt: f64,
    ) {
        state
            .advance(mass, dt, DVec3::Z * 9.80665, |s| {
                let mut loads = gear.forces(s, DVec3::ZERO, SURFACE, controls)?.wrench;
                // Thrust along the body x axis, through the CG.
                loads.force += DVec3::X * thrust_n;
                Ok(loads)
            })
            .unwrap();
        gear.solve_friction(state, mass, DVec3::ZERO, SURFACE, controls, dt)
            .unwrap();
    }

    #[test]
    fn taxi_idle_breakaway_rolling_and_steering_proof() {
        // Printed with --nocapture as the scripted taxi log.
        let (gear, mass) = heavy_tripod();
        let weight = 65_000.0 * 9.80665;
        let idle = 0.015 * weight;
        let parked = Motion {
            position: -DVec3::Z * 0.9,
            ..Motion::default()
        };
        for (label, controls, thrust, seconds) in [
            (
                "parked, parking brake, idle thrust",
                Controls {
                    parking_brake: true,
                    ..Controls::default()
                },
                idle,
                10.0,
            ),
            (
                "parked, brakes off, idle thrust",
                Controls::default(),
                idle,
                10.0,
            ),
            (
                "parked, brakes off, 5 percent weight thrust",
                Controls::default(),
                0.05 * weight,
                10.0,
            ),
        ] {
            let mut state = parked;
            for _ in 0..(seconds * 240.0) as usize {
                taxi_step(&gear, &mass, &mut state, thrust, controls, 1.0 / 240.0);
            }
            println!(
                "taxi {label}: moved {:.3} m, speed {:.3} m/s",
                state.position.truncate().length(),
                state.velocity.truncate().length()
            );
            if thrust == idle {
                assert!(
                    state.position.truncate().length() < 0.01,
                    "{label} crept: {state:?}"
                );
            } else {
                assert!(state.velocity.x > 2.0, "{label} did not break away");
            }
        }
        // Rolling resistance alone from taxi speed.
        let mut state = Motion {
            velocity: DVec3::X * 5.0,
            ..parked
        };
        for _ in 0..1200 {
            taxi_step(
                &gear,
                &mass,
                &mut state,
                0.0,
                Controls::default(),
                1.0 / 240.0,
            );
        }
        println!(
            "taxi coast from 5 m/s for 5 s: speed {:.2} m/s (rolling decel {:.3} m/s2)",
            state.velocity.x,
            (5.0 - state.velocity.x) / 5.0
        );
        assert!((3.8..4.2).contains(&state.velocity.x), "{state:?}");
        // Brake hold against well above idle thrust.
        let mut state = parked;
        for _ in 0..2400 {
            taxi_step(
                &gear,
                &mass,
                &mut state,
                0.10 * weight,
                Controls {
                    brakes: [1.0, 1.0],
                    ..Controls::default()
                },
                1.0 / 240.0,
            );
        }
        println!(
            "taxi full brakes vs 10 percent weight thrust: moved {:.3} m",
            state.position.truncate().length()
        );
        assert!(state.position.truncate().length() < 0.01);
        // Nosewheel steering turns the aircraft at taxi speed
        // and mostly stops mattering at takeoff speed.
        let yaw_rate = |speed: f64| {
            let mut state = Motion {
                velocity: DVec3::X * speed,
                ..parked
            };
            let controls = Controls {
                steering: 0.5,
                ..Controls::default()
            };
            for _ in 0..720 {
                taxi_step(
                    &gear,
                    &mass,
                    &mut state,
                    0.02 * weight,
                    controls,
                    1.0 / 240.0,
                );
            }
            state.angular_velocity.z
        };
        let taxi_yaw = yaw_rate(5.0);
        let fast_yaw = yaw_rate(35.0);
        println!(
            "taxi steering 0.5: yaw rate {taxi_yaw:.3} rad/s at 5 m/s, {fast_yaw:.3} rad/s at 35 m/s, scale {:.2}/{:.2}",
            steering_scale(5.0),
            steering_scale(35.0)
        );
        assert!(taxi_yaw.abs() > 0.02, "no taxi turn: {taxi_yaw}");
        // Yaw rate alone does not fade with speed (it grows
        // with speed for a given angle); the turn radius does.
        // Faded steering at takeoff speed turns far wider.
        let taxi_radius = 5.0 / taxi_yaw.abs();
        let fast_radius = 35.0 / fast_yaw.abs();
        println!("taxi turn radius {taxi_radius:.0} m at 5 m/s, {fast_radius:.0} m at 35 m/s");
        assert!(
            fast_radius > taxi_radius * 3.0,
            "steering did not fade: radius {taxi_radius} vs {fast_radius}"
        );
    }
}
