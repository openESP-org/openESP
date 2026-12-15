use anyhow::{Context, Result, ensure};
use glam::DVec3;
use std::f64::consts::PI;

use crate::{
    atmosphere::Atmosphere,
    flight::Wrench,
    lookup::{Curve, Grid},
    propeller::{self, Propeller},
};

const FOOT_POUND: f64 = 1.3558179483314;
const POUND: f64 = 0.45359237;

pub struct TurbopropEngine {
    pub index: u32,
    pub position: DVec3,
    pub direction: DVec3,
}

pub struct TurbopropParameters {
    /// Commanded corrected gas-generator speed (CN1, percent) against
    /// throttle and inverse pressure ratio, AIR 1503 and 1504. For a
    /// turboprop these tables command CN1, not CN2 as on a jet.
    pub low_ng: Grid,
    pub high_ng: Grid,
    /// AIR 1508 torque scalar against CN1, when authored.
    pub torque_curve: Option<Curve>,
    /// AIR 1548 torque scalar against density in slugs per cubic foot.
    /// The legacy model squares the sampled scalar.
    pub density_curve: Option<Curve>,
    pub propeller: Propeller,
    /// Maximum prop-shaft torque in newton metres.
    pub maximum_torque: f64,
    /// Rated power-turbine shaft speed in RPM, before the gearbox.
    pub rated_shaft_rpm: f64,
    pub power_scalar: f64,
    pub fuel_scalar: f64,
    /// Power specific fuel consumption, pounds per shaft horsepower hour.
    pub specific_consumption: f64,
    pub fuel_flow_gain: f64,
    pub throttle_lower_limit: f64,
    /// Propeller reverse scalar from [propeller], 0 disables reverse.
    pub reverse_scalar: f64,
    /// Most negative blade angle in reverse, degrees.
    pub beta_reverse: f64,
    /// Exhaust jet thrust at rated torque, newtons.
    pub exhaust_thrust: f64,
    pub engines: Vec<TurbopropEngine>,
}

pub struct Turboprops {
    low_ng: Grid,
    high_ng: Grid,
    torque_curve: Option<Curve>,
    density_curve: Option<Curve>,
    propeller: Propeller,
    maximum_torque: f64,
    rated_shaft_rpm: f64,
    power_scalar: f64,
    fuel_scalar: f64,
    specific_consumption: f64,
    spool_tau: f64,
    throttle_lower_limit: f64,
    reverse_scalar: f64,
    beta_reverse: f64,
    exhaust_thrust: f64,
    engines: Vec<Engine>,
}

struct Engine {
    index: u32,
    position: DVec3,
    direction: DVec3,
    /// Corrected gas-generator speed, percent.
    cn1: f64,
    /// Power-turbine shaft speed, RPM before the gearbox.
    shaft_rpm: f64,
    beta: f64,
    angle: f64,
    lit: bool,
    command: Command,
    fuel_available: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub throttle: f64,
    pub prop_lever: f64,
    pub fuel_valve: bool,
    pub starter: bool,
    pub ignition: bool,
}

impl Default for Command {
    fn default() -> Self {
        Self {
            throttle: 0.0,
            prop_lever: 1.0,
            fuel_valve: true,
            starter: false,
            ignition: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Output {
    /// Gas-generator speed, percent.
    pub ng: f64,
    pub corrected_ng: f64,
    /// Power-turbine speed as a percent of rated shaft RPM.
    pub n2: f64,
    pub shaft_rpm: f64,
    pub prop_rpm: f64,
    pub prop_beta: f64,
    pub propeller_angle: f64,
    /// Prop-shaft torque in newton metres.
    pub torque: f64,
    pub torque_percent: f64,
    pub shaft_power: f64,
    pub thrust: f64,
    pub fuel_kilograms_per_second: f64,
    pub combustion: bool,
    pub itt_celsius: f64,
}

impl Turboprops {
    pub fn new(parameters: TurbopropParameters) -> Result<Self> {
        let TurbopropParameters {
            low_ng,
            high_ng,
            torque_curve,
            density_curve,
            propeller,
            maximum_torque,
            rated_shaft_rpm,
            power_scalar,
            fuel_scalar,
            specific_consumption,
            fuel_flow_gain,
            throttle_lower_limit,
            reverse_scalar,
            beta_reverse,
            exhaust_thrust,
            engines,
        } = parameters;
        ensure!(!engines.is_empty(), "aircraft has no configured engines");
        ensure!(
            low_ng.corner < high_ng.corner && low_ng.corner >= 0.0,
            "invalid commanded Ng Mach range"
        );
        ensure!(
            [
                maximum_torque,
                rated_shaft_rpm,
                power_scalar,
                fuel_scalar,
                specific_consumption,
                fuel_flow_gain,
                reverse_scalar,
                exhaust_thrust
            ]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
                && maximum_torque > 0.0
                && rated_shaft_rpm > 0.0
                && fuel_flow_gain > 0.0,
            "invalid turboprop parameters"
        );
        ensure!(
            throttle_lower_limit.is_finite()
                && (-1.0..=0.0).contains(&throttle_lower_limit)
                && beta_reverse.is_finite()
                && beta_reverse <= 0.0,
            "invalid turboprop reverse configuration"
        );
        ensure!(
            torque_curve
                .as_ref()
                .is_none_or(|curve| curve.outputs_nonnegative()),
            "negative turboprop torque curve"
        );
        ensure!(
            density_curve
                .as_ref()
                .is_none_or(|curve| curve.outputs_nonnegative()),
            "negative turboprop density curve"
        );
        let beta = propeller.initial_beta();
        Ok(Self {
            low_ng,
            high_ng,
            torque_curve,
            density_curve,
            propeller,
            maximum_torque,
            rated_shaft_rpm,
            power_scalar,
            fuel_scalar,
            specific_consumption,
            // No spool table is authored for turboprops. A first-order
            // gas-generator lag scaled by fuel_flow_gain gives idle to
            // takeoff spool in a few seconds at the common 0.011 gain.
            spool_tau: (0.018 / fuel_flow_gain).clamp(0.6, 4.0),
            throttle_lower_limit,
            reverse_scalar,
            beta_reverse,
            exhaust_thrust,
            engines: engines
                .into_iter()
                .map(|engine| Engine {
                    index: engine.index,
                    position: engine.position,
                    direction: engine.direction,
                    cn1: 0.0,
                    shaft_rpm: 0.0,
                    beta,
                    angle: 0.0,
                    lit: false,
                    command: Command::default(),
                    fuel_available: false,
                })
                .collect(),
        })
    }

    pub fn indices(&self) -> impl Iterator<Item = u32> + '_ {
        self.engines.iter().map(|e| e.index)
    }

    pub fn throttle_lower_limit(&self) -> f64 {
        if self.reverse_scalar > 0.0 && self.beta_reverse < 0.0 {
            self.throttle_lower_limit
        } else {
            0.0
        }
    }

    fn target_cn1(&self, throttle: f64, air: &Atmosphere, speed: f64) -> f64 {
        let mach = speed / air.sound_speed;
        let inverse_pressure = 101325.0 / air.pressure;
        let low = self.low_ng.sample(throttle, inverse_pressure);
        let high = self.high_ng.sample(throttle, inverse_pressure);
        let alpha = ((mach - self.low_ng.corner) / (self.high_ng.corner - self.low_ng.corner))
            .clamp(0.0, 1.0);
        (low + (high - low) * alpha).max(0.0)
    }

    fn torque_fraction(&self, cn1: f64, air: &Atmosphere, speed: f64) -> f64 {
        let curve = match &self.torque_curve {
            Some(curve) => curve.sample(cn1),
            // Fallback shape when 1508 is absent: little torque at idle
            // Ng, rated torque near 100 percent.
            None => ((cn1 - 50.0) / 50.0).clamp(0.0, 1.2).powi(2),
        };
        let density = match &self.density_curve {
            Some(curve) => {
                let slugs = air.density * 0.00194032;
                curve.sample(slugs).powi(2)
            }
            None => {
                let mach = speed / air.sound_speed;
                air.pressure / 101325.0 * (1.0 + 0.2 * mach * mach).powf(3.5)
            }
        };
        (curve * density * self.power_scalar).clamp(0.0, 1.75)
    }

    /// Prop-shaft torque available from the gas generator, newton metres.
    fn available_torque(&self, engine: &Engine, air: &Atmosphere, speed: f64) -> f64 {
        if engine.lit {
            self.maximum_torque * self.torque_fraction(engine.cn1, air, speed)
        } else {
            0.0
        }
    }

    fn propeller_sample(
        &self,
        air: &Atmosphere,
        shaft_rpm: f64,
        axial_speed: f64,
        beta: f64,
    ) -> Result<propeller::Output> {
        // Reversing blade angles are outside most authored efficiency
        // tables. Sample the magnitude and sign the thrust in output.
        self.propeller
            .sample_beta(air, shaft_rpm, axial_speed, beta.abs())
    }

    pub fn start_running(&mut self, air: &Atmosphere, velocity: DVec3) -> Result<()> {
        validate_air(air, velocity)?;
        for index in 0..self.engines.len() {
            let speed = velocity.dot(self.engines[index].direction).max(0.0);
            self.engines[index].cn1 = self.target_cn1(0.0, air, velocity.length());
            self.engines[index].lit = true;
            self.engines[index].fuel_available = true;
            self.engines[index].command = Command::default();
            // Settle at the idle shaft equilibrium at minimum beta, so a
            // running start does not begin with a governed-RPM transient
            // the idle torque cannot sustain.
            let beta = self.propeller.initial_beta();
            self.engines[index].beta = beta;
            let available = self.available_torque(&self.engines[index], air, velocity.length())
                / self.propeller.gear_reduction_ratio();
            let net = |rpm: f64| -> Result<f64> {
                Ok(available
                    - self
                        .propeller_sample(air, rpm, speed, beta)?
                        .absorbed_torque)
            };
            let mut shaft_rpm = self.rated_shaft_rpm;
            let mut previous = (0.0, net(0.0)?);
            for step in 1..=20 {
                let rpm = self.rated_shaft_rpm * f64::from(step) / 20.0;
                let value = net(rpm)?;
                if previous.1 > 0.0 && value <= 0.0 {
                    let (mut lo, mut hi) = (previous.0, rpm);
                    for _ in 0..40 {
                        let mid = (lo + hi) * 0.5;
                        if net(mid)? > 0.0 {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                    shaft_rpm = (lo + hi) * 0.5;
                    break;
                }
                previous = (rpm, value);
            }
            self.engines[index].shaft_rpm = shaft_rpm;
        }
        Ok(())
    }

    pub fn advance(
        &mut self,
        dt: f64,
        air: &Atmosphere,
        velocity: DVec3,
        commands: &[Command],
        fuel_available: bool,
    ) -> Result<()> {
        validate_air(air, velocity)?;
        ensure!(
            dt.is_finite() && (0.0..=0.25).contains(&dt) && commands.len() == self.engines.len(),
            "invalid turboprop timestep or command count"
        );
        ensure!(
            commands.iter().all(|c| c.throttle.is_finite()
                && (self.throttle_lower_limit()..=1.0).contains(&c.throttle)
                && c.prop_lever.is_finite()
                && (0.0..=1.0).contains(&c.prop_lever)),
            "invalid turboprop controls"
        );
        let speed = velocity.length();
        for (index, &command) in commands.iter().enumerate() {
            let reversing = command.throttle < 0.0;
            let lever = if reversing {
                // Reverse lever travel raises Ng again from idle, to
                // roughly the ground-idle plus reverse schedule.
                let fraction = command.throttle / self.throttle_lower_limit;
                fraction * 0.35
            } else {
                command.throttle
            };
            let target = self.target_cn1(lever, air, speed);
            let engine = &mut self.engines[index];
            let lit = (engine.lit || (command.ignition && engine.cn1 >= 15.0))
                && fuel_available
                && command.fuel_valve;
            engine.lit = lit;
            let goal = if lit {
                target
            } else if command.starter {
                25.0
            } else {
                0.0
            };
            let tau = if command.starter && !lit {
                2.5
            } else {
                self.spool_tau
            };
            engine.cn1 += (goal - engine.cn1) * (1.0 - (-dt / tau).exp());
            if engine.cn1 < 0.01 && !lit {
                engine.cn1 = 0.0;
            }
            // Blade angle: reverse travel overrides the governor, a
            // feathering lever position feathers, otherwise the
            // constant-speed governor holds the selected shaft speed.
            if reversing {
                let fraction = command.throttle / self.throttle_lower_limit;
                let goal_beta = self.beta_reverse * fraction;
                engine.beta += (goal_beta - engine.beta).clamp(-20.0 * dt, 20.0 * dt);
            } else if let Some(governor) = self.propeller.governor() {
                let rate = governor.beta_rate(engine.shaft_rpm, command.prop_lever, engine.beta);
                engine.beta = governor.clamp_beta(engine.beta + rate * dt, command.prop_lever);
            }
            let beta = engine.beta;
            let axial = velocity.dot(engine.direction).max(0.0);
            let (mut rpm, mut angle) = (engine.shaft_rpm, engine.angle);
            let (cn1, lit) = (engine.cn1, engine.lit);
            let available = if lit {
                self.maximum_torque * self.torque_fraction(cn1, air, speed)
                    / self.propeller.gear_reduction_ratio()
            } else {
                0.0
            };
            let inertia = self.propeller.engine_shaft_inertia();
            let derivative = |rpm: f64| -> Result<f64> {
                let absorbed = self
                    .propeller_sample(air, rpm.max(0.0), axial, beta)?
                    .absorbed_torque;
                Ok((available - absorbed) / inertia * 30.0 / PI)
            };
            let steps = (dt * 240.0).ceil().max(1.0) as u32;
            let h = dt / f64::from(steps);
            for _ in 0..steps {
                let a = derivative(rpm)?;
                let b = derivative(rpm + h * a * 0.5)?;
                let c = derivative(rpm + h * b * 0.5)?;
                let d = derivative(rpm + h * c)?;
                let next = (rpm + h * (a + 2.0 * b + 2.0 * c + d) / 6.0).max(0.0);
                angle = (angle
                    + h * (rpm + next) * 0.5 * PI / 30.0 / self.propeller.gear_reduction_ratio())
                .rem_euclid(2.0 * PI);
                rpm = next;
                ensure!(rpm.is_finite(), "non-finite turboprop shaft speed");
            }
            let engine = &mut self.engines[index];
            engine.shaft_rpm = rpm;
            engine.angle = angle;
            engine.command = command;
            engine.fuel_available = fuel_available;
        }
        Ok(())
    }

    pub fn output(&self, index: usize, air: &Atmosphere, velocity: DVec3) -> Result<Output> {
        validate_air(air, velocity)?;
        let engine = self.engines.get(index).context("engine is absent")?;
        let speed = velocity.length();
        let axial = velocity.dot(engine.direction).max(0.0);
        let prop = self.propeller_sample(air, engine.shaft_rpm, axial, engine.beta)?;
        let mach = speed / air.sound_speed;
        let theta = air.temperature / 288.15 * (1.0 + 0.2 * mach * mach);
        let torque = self.available_torque(engine, air, speed);
        let shaft_power = torque * prop.rpm * PI / 30.0;
        let thrust = if engine.beta < 0.0 {
            -prop.thrust.abs() * self.reverse_scalar
        } else {
            prop.thrust + self.exhaust_thrust * (torque / self.maximum_torque).clamp(0.0, 1.2)
        };
        let rated_power = self.maximum_torque
            * (self.rated_shaft_rpm / self.propeller.gear_reduction_ratio())
            * PI
            / 30.0;
        let fuel = if engine.lit {
            // Power specific consumption on shaft power, with an idle
            // floor: a gas generator at idle Ng burns far more per shaft
            // horsepower than at rated power.
            let power_hp = shaft_power.max(0.0) / 745.69987158227;
            let floor_hp =
                rated_power / 745.69987158227 * 0.35 * (engine.cn1 / 100.0).clamp(0.0, 1.2).powi(2);
            power_hp.max(floor_hp) * self.specific_consumption * self.fuel_scalar * POUND / 3600.0
        } else {
            0.0
        };
        let output = Output {
            ng: engine.cn1 * theta.sqrt(),
            corrected_ng: engine.cn1,
            n2: engine.shaft_rpm / self.rated_shaft_rpm * 100.0,
            shaft_rpm: engine.shaft_rpm,
            prop_rpm: prop.rpm,
            prop_beta: engine.beta,
            propeller_angle: engine.angle,
            torque,
            torque_percent: torque / self.maximum_torque * 100.0,
            shaft_power,
            thrust,
            fuel_kilograms_per_second: fuel,
            combustion: engine.lit,
            // Linear Ng estimate until an ITT table is authored in the
            // content: about 550 C at idle Ng, 820 C near rated Ng.
            itt_celsius: if engine.lit {
                air.temperature - 273.15 + 150.0 + 670.0 * (engine.cn1 / 104.0).clamp(0.0, 1.2)
            } else {
                air.temperature - 273.15
            },
        };
        ensure!(
            [
                output.ng,
                output.n2,
                output.torque,
                output.shaft_power,
                output.thrust,
                output.fuel_kilograms_per_second
            ]
            .iter()
            .all(|v| v.is_finite()),
            "invalid turboprop output"
        );
        Ok(output)
    }

    pub fn tail_wash(
        &self,
        air: &Atmosphere,
        velocity: DVec3,
        power_fractions: &[f64],
    ) -> Result<propeller::TailWash> {
        ensure!(
            velocity.is_finite()
                && air.density.is_finite()
                && air.density > 0.0
                && power_fractions.len() == self.engines.len(),
            "invalid propeller wash conditions"
        );
        let radius = self.propeller.radius();
        let area = PI * radius * radius;
        let mut wash = propeller::TailWash::default();
        for (index, engine) in self.engines.iter().enumerate() {
            let output = self.output(index, air, velocity)?;
            let thrust = output.thrust.max(0.0) * power_fractions[index];
            if thrust == 0.0 {
                continue;
            }
            let axial = velocity.dot(engine.direction).max(0.0);
            let wake = (axial * axial + 2.0 * thrust / (air.density * area)).sqrt() - axial;
            // Twin turboprops wash the tail less directly than a single
            // centreline prop; without tail geometry here, apply half.
            wash.horizontal += engine.direction * wake * 0.5;
            wash.vertical += engine.direction * wake * 0.5;
        }
        Ok(wash)
    }

    pub fn wrench(
        &self,
        air: &Atmosphere,
        velocity: DVec3,
        angular_velocity: DVec3,
        cg: DVec3,
        power_fractions: &[f64],
    ) -> Result<Wrench> {
        ensure!(
            cg.is_finite()
                && angular_velocity.is_finite()
                && power_fractions.len() == self.engines.len()
                && power_fractions
                    .iter()
                    .all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
            "invalid turboprop CG or power fraction"
        );
        let mut wrench = Wrench::default();
        for (index, engine) in self.engines.iter().enumerate() {
            let output = self.output(index, air, velocity)?;
            let thrust = if output.thrust > 0.0 {
                output.thrust * power_fractions[index]
            } else {
                output.thrust
            };
            let force = engine.direction * thrust;
            wrench.force += force;
            wrench.moment += (engine.position - cg).cross(force);
            // Shaft torque reaction on the airframe, about the thrust axis.
            wrench.moment -= engine.direction * output.torque * power_fractions[index];
            let momentum = engine.direction * self.propeller.angular_momentum(output.shaft_rpm);
            wrench.moment += -angular_velocity.cross(momentum);
        }
        Ok(wrench)
    }
}

fn validate_air(air: &Atmosphere, velocity: DVec3) -> Result<()> {
    ensure!(
        [air.temperature, air.pressure, air.density, air.sound_speed]
            .iter()
            .all(|v| v.is_finite() && *v > 0.0)
            && velocity.is_finite(),
        "invalid turboprop inlet conditions"
    );
    Ok(())
}

pub fn foot_pounds_to_newton_metres(value: f64) -> f64 {
    value * FOOT_POUND
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::propeller::{Governor, PropellerParameters};

    fn grid(corner: f64, rows: &[(f64, f64, f64)]) -> Grid {
        // Corner is the table Mach value, then inverse-pressure columns.
        let mut values = vec![corner, 1.0, 3.0];
        for &(throttle, sea, high) in rows {
            values.extend([throttle, sea, high]);
        }
        Grid::from_values(rows.len() + 1, 3, &values).unwrap()
    }

    /// King Air class twin: 3270 ft-lb, 1700 prop RPM, 17.6:1 gearbox.
    fn king_air() -> Turboprops {
        let table = |values: [f64; 3]| {
            Grid::from_values(
                4,
                3,
                &[
                    0.0, 0.0, 1.0, //
                    10.0, values[0], values[0], //
                    25.0, values[1], values[1], //
                    45.0, values[2], values[2],
                ],
            )
            .unwrap()
        };
        Turboprops::new(TurbopropParameters {
            low_ng: grid(
                0.0,
                &[(0.0, 62.0, 62.0), (0.5, 85.0, 92.0), (1.0, 104.0, 112.0)],
            ),
            high_ng: grid(
                0.8,
                &[(0.0, 62.0, 62.0), (0.5, 86.0, 93.0), (1.0, 105.0, 113.0)],
            ),
            torque_curve: Some(
                Curve::from_values(&[
                    (0.0, 0.0),
                    (62.0, 0.08),
                    (85.0, 0.45),
                    (100.0, 1.0),
                    (112.0, 1.25),
                ])
                .unwrap(),
            ),
            density_curve: None,
            propeller: Propeller::new(PropellerParameters {
                efficiency: table([0.5, 0.82, 0.75]),
                power: table([0.03, 0.09, 0.28]),
                diameter: 8.8 * 0.3048,
                inertia: 24.0 * FOOT_POUND,
                reduction: 17.6,
                beta: 15.2,
                low_speed_limit: 80.0 * 0.3048,
                thrust_scalar: 1.0,
                governor: Some(Governor {
                    min_rpm: 25520.0,
                    max_rpm: 29920.0,
                    beta_min: 15.2,
                    beta_max: 45.0,
                    beta_feather: Some(79.3),
                }),
            })
            .unwrap(),
            maximum_torque: foot_pounds_to_newton_metres(3270.0),
            rated_shaft_rpm: 29920.0,
            power_scalar: 1.0,
            fuel_scalar: 1.0,
            specific_consumption: 0.55,
            fuel_flow_gain: 0.011,
            throttle_lower_limit: -0.25,
            reverse_scalar: 1.0,
            beta_reverse: -14.0,
            exhaust_thrust: 700.0,
            engines: vec![
                TurbopropEngine {
                    index: 1,
                    position: DVec3::new(0.0, -1.6, 0.0),
                    direction: DVec3::X,
                },
                TurbopropEngine {
                    index: 2,
                    position: DVec3::new(0.0, 1.6, 0.0),
                    direction: DVec3::X,
                },
            ],
        })
        .unwrap()
    }

    fn run(
        model: &mut Turboprops,
        air: &Atmosphere,
        velocity: DVec3,
        command: Command,
        seconds: f64,
    ) {
        let commands = vec![command; model.engines.len()];
        let steps = (seconds * 60.0) as u32;
        for _ in 0..steps {
            model
                .advance(1.0 / 60.0, air, velocity, &commands, true)
                .unwrap();
        }
    }

    #[test]
    fn idle_ng_and_prop_rpm_settle_below_governed_range() {
        let air = Atmosphere::standard(0.0).unwrap();
        let mut model = king_air();
        model.start_running(&air, DVec3::ZERO).unwrap();
        let idle = model.output(0, &air, DVec3::ZERO).unwrap();
        assert!((idle.ng - 62.0).abs() < 1.0, "idle Ng {}", idle.ng);
        assert!(
            idle.prop_rpm > 700.0 && idle.prop_rpm < 1450.0,
            "idle prop RPM {}",
            idle.prop_rpm
        );
        assert!(idle.torque_percent > 2.0 && idle.torque_percent < 20.0);
        assert!(idle.fuel_kilograms_per_second > 0.005);
        eprintln!(
            "idle Ng {:.1} prop {:.0} rpm torque {:.1}% fuel {:.3} kg/s",
            idle.ng, idle.prop_rpm, idle.torque_percent, idle.fuel_kilograms_per_second
        );
    }

    #[test]
    fn takeoff_power_reaches_rated_torque_and_governed_rpm() {
        let air = Atmosphere::standard(0.0).unwrap();
        let mut model = king_air();
        model.start_running(&air, DVec3::ZERO).unwrap();
        let command = Command {
            throttle: 1.0,
            ..Command::default()
        };
        // Spool is seconds, not instant and not tens of seconds.
        run(&mut model, &air, DVec3::ZERO, command, 1.0);
        let spooling = model.output(0, &air, DVec3::ZERO).unwrap();
        assert!(
            spooling.ng > 75.0 && spooling.ng < 100.0,
            "Ng {}",
            spooling.ng
        );
        run(&mut model, &air, DVec3::ZERO, command, 9.0);
        let full = model.output(0, &air, DVec3::ZERO).unwrap();
        assert!(full.ng > 100.0 && full.ng < 108.0, "Ng {}", full.ng);
        assert!(
            full.torque_percent > 95.0 && full.torque_percent < 120.0,
            "torque {}%",
            full.torque_percent
        );
        // 3270 ft-lb at 1700 RPM is about 1050 shp.
        assert!(
            full.shaft_power > 700_000.0 && full.shaft_power < 900_000.0,
            "shaft power {} W",
            full.shaft_power
        );
        assert!(
            full.prop_rpm > 1600.0 && full.prop_rpm < 1750.0,
            "prop RPM {}",
            full.prop_rpm
        );
        // About 4 lb of static thrust per shaft horsepower.
        assert!(
            full.thrust > 12000.0 && full.thrust < 21000.0,
            "static thrust {}",
            full.thrust
        );
        let fuel_pph = full.fuel_kilograms_per_second / POUND * 3600.0;
        assert!(fuel_pph > 350.0 && fuel_pph < 800.0, "fuel {fuel_pph} pph");
        eprintln!(
            "takeoff Ng {:.1} prop {:.0} rpm torque {:.1}% shp {:.0} thrust {:.0} N fuel {:.0} pph beta {:.1}",
            full.ng,
            full.prop_rpm,
            full.torque_percent,
            full.shaft_power / 745.7,
            full.thrust,
            fuel_pph,
            full.prop_beta
        );
    }

    #[test]
    fn prop_lever_selects_rpm_and_feather_kills_thrust() {
        let air = Atmosphere::standard(0.0).unwrap();
        let cruise = |lever: f64| {
            let mut model = king_air();
            model.start_running(&air, DVec3::X * 80.0).unwrap();
            run(
                &mut model,
                &air,
                DVec3::X * 80.0,
                Command {
                    throttle: 0.65,
                    prop_lever: lever,
                    ..Command::default()
                },
                15.0,
            );
            model.output(0, &air, DVec3::X * 80.0).unwrap()
        };
        let fast = cruise(1.0);
        let slow = cruise(0.2);
        assert!(
            fast.prop_rpm > slow.prop_rpm + 100.0,
            "{} vs {}",
            fast.prop_rpm,
            slow.prop_rpm
        );
        assert!(slow.prop_beta > fast.prop_beta);
        let mut model = king_air();
        model.start_running(&air, DVec3::X * 80.0).unwrap();
        run(
            &mut model,
            &air,
            DVec3::X * 80.0,
            Command {
                throttle: 0.0,
                prop_lever: 0.0,
                fuel_valve: false,
                ..Command::default()
            },
            15.0,
        );
        let feathered = model.output(0, &air, DVec3::X * 80.0).unwrap();
        assert!(feathered.prop_beta > 60.0, "beta {}", feathered.prop_beta);
        assert!(feathered.thrust < fast.thrust * 0.5);
    }

    #[test]
    fn torque_lapses_with_altitude_and_reverse_makes_negative_thrust() {
        let sea = Atmosphere::standard(0.0).unwrap();
        let high = Atmosphere::standard(6000.0).unwrap();
        let full_at = |air: &Atmosphere| {
            let mut model = king_air();
            model.start_running(air, DVec3::X * 60.0).unwrap();
            run(
                &mut model,
                air,
                DVec3::X * 60.0,
                Command {
                    throttle: 1.0,
                    ..Command::default()
                },
                12.0,
            );
            model.output(0, air, DVec3::X * 60.0).unwrap()
        };
        let low = full_at(&sea);
        let altitude = full_at(&high);
        assert!(
            altitude.torque < low.torque * 0.85,
            "torque {} at altitude vs {} at sea level",
            altitude.torque,
            low.torque
        );
        let mut model = king_air();
        model.start_running(&sea, DVec3::ZERO).unwrap();
        run(
            &mut model,
            &sea,
            DVec3::ZERO,
            Command {
                throttle: -0.25,
                ..Command::default()
            },
            8.0,
        );
        let reverse = model.output(0, &sea, DVec3::ZERO).unwrap();
        assert!(reverse.prop_beta < -10.0, "beta {}", reverse.prop_beta);
        assert!(reverse.thrust < -500.0, "reverse thrust {}", reverse.thrust);
        assert!(reverse.ng > 62.0 && reverse.ng < 95.0, "Ng {}", reverse.ng);
    }

    #[test]
    fn shutdown_spools_down_and_starter_lights_the_gas_generator() {
        let air = Atmosphere::standard(0.0).unwrap();
        let mut model = king_air();
        model.start_running(&air, DVec3::X * 50.0).unwrap();
        run(
            &mut model,
            &air,
            DVec3::X * 50.0,
            Command {
                throttle: 0.0,
                fuel_valve: false,
                ..Command::default()
            },
            10.0,
        );
        let off = model.output(0, &air, DVec3::X * 50.0).unwrap();
        assert!(!off.combustion && off.ng < 10.0 && off.torque == 0.0);
        let mut cold = king_air();
        run(
            &mut cold,
            &air,
            DVec3::ZERO,
            Command {
                throttle: 0.0,
                starter: true,
                ignition: true,
                ..Command::default()
            },
            20.0,
        );
        let started = cold.output(0, &air, DVec3::ZERO).unwrap();
        assert!(started.combustion && started.ng > 55.0, "Ng {}", started.ng);
    }
}
