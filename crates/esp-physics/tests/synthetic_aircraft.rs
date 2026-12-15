use esp_assets::flight::FlightData;
use esp_formats::cfg::Config;
use esp_physics::aerodynamics::{Aerodynamics, Controls};
use glam::DVec3;

fn record(air: &mut Vec<u8>, id: u32, data: &[u8]) {
    air.extend(id.to_le_bytes());
    air.extend((data.len() as u32).to_le_bytes());
    air.extend(data);
}

fn curve(air: &mut Vec<u8>, id: u32, points: &[(f64, f64)]) {
    let mut data = (points.len() as u32).to_le_bytes().to_vec();
    for (input, output) in points {
        data.extend(input.to_le_bytes());
        data.extend(output.to_le_bytes());
    }
    record(air, id, &data);
}

fn coefficients(air: &mut Vec<u8>, id: u32, values: &[f64]) {
    let mut data = Vec::new();
    for value in values {
        data.extend(value.to_le_bytes());
    }
    record(air, id, &data);
}

/// Synthetic aircraft with a lift curve that stalls at 16 degrees.
/// Wing area is in square feet as authored in aircraft.cfg.
fn aircraft(wing_area_ft2: f64, span_ft: f64) -> Aerodynamics {
    aircraft_with_pitch(wing_area_ft2, span_ft, [0.0; 13])
}

fn aircraft_with_pitch(wing_area_ft2: f64, span_ft: f64, pitch: [f64; 13]) -> Aerodynamics {
    let config = Config::parse(&format!(
        "[weight_and_balance]\nreference_datum_position=0,0,0\n\
         [airplane_geometry]\nwing_area={wing_area_ft2}\nwing_span={span_ft}\n\
         wing_root_chord=5\noswald_efficiency_factor=0.8\n\
         elevator_up_limit=25\nelevator_down_limit=20\naileron_up_limit=20\n\
         aileron_down_limit=20\nrudder_limit=25\nhtail_incidence=0\n"
    ))
    .unwrap();
    let mut air = Vec::new();
    // CL against alpha in radians, peaking at 1.5 near 16 degrees.
    curve(
        &mut air,
        0x404,
        &[
            (-0.2, -0.9),
            (0.0, 0.25),
            (0.28, 1.5),
            (0.35, 1.1),
            (0.6, 0.8),
        ],
    );
    curve(&mut air, 0x473, &[(-0.2, 0.16), (0.0, 0.0), (0.6, -0.48)]);
    coefficients(&mut air, 0x1539, &[0.0; 6]);
    coefficients(&mut air, 0x1540, &[0.03, 0.0, 0.0, 0.0]);
    coefficients(&mut air, 0x1541, &pitch);
    coefficients(&mut air, 0x1542, &[0.0; 4]);
    coefficients(&mut air, 0x1543, &[0.0; 6]);
    coefficients(&mut air, 0x1544, &[0.0; 9]);
    let data = FlightData {
        configuration: config,
        air,
    };
    Aerodynamics::from_data(&data, || Ok(DVec3::ZERO), || Ok(DVec3::ZERO)).unwrap()
}

fn lift_at(model: &Aerodynamics, speed: f64, alpha: f64) -> f64 {
    let velocity = DVec3::new(speed * alpha.cos(), 0.0, speed * alpha.sin());
    -model
        .forces(
            velocity,
            DVec3::ZERO,
            1.225,
            Controls::default(),
            &[],
            DVec3::ZERO,
        )
        .unwrap()
        .force
        .z
}

/// Slowest speed at which maximum lift still carries the weight.
fn stall_speed(model: &Aerodynamics, mass_kg: f64) -> f64 {
    let weight = mass_kg * 9.80665;
    let (mut lo, mut hi) = (1.0, 200.0);
    for _ in 0..60 {
        let mid = (lo + hi) / 2.0;
        if lift_at(model, mid, 0.28) < weight {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) / 2.0
}

#[test]
fn heavier_aircraft_stalls_faster_by_square_root_of_mass() {
    let model = aircraft(174.0, 36.0);
    let light = stall_speed(&model, 800.0);
    let heavy = stall_speed(&model, 3200.0);
    assert!(light > 15.0 && light < 35.0, "light stall {light}");
    assert!(
        (heavy / light - 2.0).abs() < 0.05,
        "4x mass should stall 2x faster: {light} vs {heavy}"
    );
}

#[test]
fn bigger_wing_stalls_slower_and_lifts_more() {
    let small = aircraft(100.0, 30.0);
    let big = aircraft(400.0, 60.0);
    let ratio = stall_speed(&small, 1000.0) / stall_speed(&big, 1000.0);
    assert!(
        (ratio - 2.0).abs() < 0.05,
        "4x wing area should halve stall speed, ratio {ratio}"
    );
    let lift_ratio = lift_at(&big, 40.0, 0.1) / lift_at(&small, 40.0, 0.1);
    assert!((lift_ratio - 4.0).abs() < 0.1, "lift ratio {lift_ratio}");
}

#[test]
fn lift_collapses_past_the_stall_break() {
    let model = aircraft(174.0, 36.0);
    let peak = lift_at(&model, 40.0, 0.28);
    let stalled = lift_at(&model, 40.0, 0.45);
    assert!(stalled < peak * 0.85, "peak {peak} stalled {stalled}");
}

#[test]
fn more_thrust_climbs_better_at_the_same_weight() {
    // Steady climb gradient from excess thrust over drag at cruise alpha.
    let model = aircraft(174.0, 36.0);
    let velocity = DVec3::new(50.0, 0.0, 5.0);
    let drag = -model
        .forces(
            velocity,
            DVec3::ZERO,
            1.225,
            Controls::default(),
            &[],
            DVec3::ZERO,
        )
        .unwrap()
        .force
        .x;
    let weight = 1100.0 * 9.80665;
    let gradient = |thrust: f64| (thrust - drag) / weight;
    assert!(gradient(4000.0) > gradient(2000.0) + 0.1);
    assert!(gradient(2000.0) > 0.0, "drag {drag}");
}

#[test]
fn alpha_dot_derivatives_add_lift_and_pitch_damping() {
    // Pitch block order: cm_ih, cm_de, cm_de_propwash, cl_q, cl_adot,
    // cm_adot, cm_q, then the remaining terms.
    let mut pitch = [0.0; 13];
    pitch[4] = 2.0;
    pitch[5] = -4.0;
    let model = aircraft_with_pitch(174.0, 36.0, pitch);
    let velocity = DVec3::new(50.0 * 0.1f64.cos(), 0.0, 50.0 * 0.1f64.sin());
    let sample = |alpha_dot: f64| {
        model
            .forces(
                velocity,
                DVec3::ZERO,
                1.225,
                Controls {
                    alpha_dot,
                    ..Controls::default()
                },
                &[],
                DVec3::ZERO,
            )
            .unwrap()
    };
    let steady = sample(0.0);
    let rising = sample(0.5);
    let falling = sample(-0.5);
    // dCL = cl_adot * alpha_dot * chord / (2V) is about 0.015 here,
    // a few hundred newtons at this dynamic pressure.
    let lift_gain = -(rising.force.z - steady.force.z);
    assert!(
        lift_gain > 200.0 && lift_gain < 600.0,
        "lift gain {lift_gain}"
    );
    assert!((falling.force.z - steady.force.z - lift_gain).abs() < 1.0);
    // Negative cm_adot with alpha rising is a nose-down damping moment
    // in forward-right-down axes, and it reverses with alpha falling.
    let moment = rising.moment.y - steady.moment.y;
    assert!(moment > 500.0 && moment < 2000.0, "moment {moment}");
    assert!((falling.moment.y - steady.moment.y + moment).abs() < 1.0);
    assert!(
        model
            .forces(
                velocity,
                DVec3::ZERO,
                1.225,
                Controls {
                    alpha_dot: f64::NAN,
                    ..Controls::default()
                },
                &[],
                DVec3::ZERO,
            )
            .is_err()
    );
}
