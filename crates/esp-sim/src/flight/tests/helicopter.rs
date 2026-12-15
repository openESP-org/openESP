use super::*;

// Synthetic light helicopter in the shape of an FSX R22: skid
// contacts, engine_type 3, main and tail rotor sections, no wing
// geometry and an empty AIR file.
fn data() -> FlightData {
    let configuration = esp_formats::cfg::Config::parse(
        "[GeneralEngineData]\nengine_type=3\nnumber_of_engines=1\n\
         [weight_and_balance]\nempty_weight=880\nempty_weight_roll_MOI=500\n\
         empty_weight_pitch_MOI=800\nempty_weight_yaw_MOI=800\n\
         empty_weight_coupled_MOI=0\nreference_datum_position=0,0,0\n\
         empty_weight_CG_position=0,0,0\nstation_load.0=340,0,0,0,Pilot\n\
         [fuel]\nfuel_type=1\nnumber_of_tank_selectors=1\nCenter1=0,0,0,20,0\n\
         [helicopter]\nreference_frontal_area=15\nreference_side_area=38\n\
         governed_pct_rpm_ref=1.0\ncorrelator_available=1\n\
         cyclic_pitch_control_scalar=1\ncyclic_roll_control_scalar=1\n\
         pedal_control_scalar=1\n\
         [mainrotor]\nposition=0,0,3\nradius=12.6\nratedrpm=530\n\
         number_of_blades=2\nweight_per_blade=26\nweight_to_moi_factor=0.58\n\
         max_disc_angle=10\n\
         [secondaryrotor]\nposition=-11.8,0,1\ntailrotor=1\nradius=1.75\n\
         [fuselage_aerodynamics]\ndrag_force_cf=0.7\nside_drag_force_cf=0.9\n\
         [contact_points]\nstatic_pitch=0\nstatic_cg_height=2.1\n\
         point.0=3,3,-2,-2,1200,0,0,0,0.1,2.5,0.5,0,0,1\n\
         point.1=3,3,2,-2,1200,0,0,0,0.1,2.5,0.5,0,0,2\n\
         point.2=3,-3,-2,-2,1200,0,0,0,0.1,2.5,0.5,0,0,1\n\
         point.3=3,-3,2,-2,1200,0,0,0,0.1,2.5,0.5,0,0,2\n",
    )
    .unwrap();
    FlightData {
        configuration,
        air: Vec::new(),
    }
}

fn read(variables: &mut Variables, name: &str, unit: &str) -> f64 {
    variables
        .read(&Reference::new('A', name, Some(unit)))
        .unwrap()
        .number()
        .unwrap()
}

fn set_collective(variables: &mut Variables, fraction: f64) {
    variables
        .dispatch_event(
            "AXIS_COLLECTIVE_SET",
            Value::Number(fraction * 32766.0 - 16383.0),
        )
        .unwrap();
}

fn hover() -> (Flight, Variables, f64) {
    let data = data();
    let mut flight = Flight::new(&data, 0.0, 30.0, 0.5, true).unwrap();
    assert!(flight.is_helicopter());
    flight.start_running(&data).unwrap();
    let mut variables = controls(&data);
    flight.configure_engines(&mut variables).unwrap();
    let collective = flight
        .helicopter
        .as_ref()
        .unwrap()
        .hover_collective(flight.loading.mass.kilograms(), 1.221)
        .unwrap();
    set_collective(&mut variables, collective);
    (flight, variables, collective)
}

fn advance(flight: &mut Flight, variables: &mut Variables, seconds: f64) {
    for _ in 0..(seconds * 60.0) as u32 {
        flight.advance(1.0 / 60.0, variables).unwrap();
    }
}

#[test]
fn hover_collective_holds_altitude_at_governed_rpm_and_burns_fuel() {
    let (mut flight, mut variables, collective) = hover();
    assert!((0.3..0.9).contains(&collective), "{collective}");
    let weight = flight.loading.mass.kilograms() * 9.80665;
    advance(&mut flight, &mut variables, 4.0);
    let altitude = -flight.current.position.z;
    assert!((altitude - 30.0).abs() < 2.0, "altitude {altitude}");
    assert!(
        flight.current.velocity.z.abs() < 1.0,
        "vertical speed {}",
        flight.current.velocity.z
    );
    let thrust = flight.helicopter.as_ref().unwrap().output.thrust;
    assert!(
        (thrust / weight - 1.0).abs() < 0.1,
        "thrust {thrust} weight {weight}"
    );
    let rpm_pct = read(&mut variables, "ROTOR RPM PCT", "percent");
    assert!((95.0..105.0).contains(&rpm_pct), "rotor {rpm_pct}%");
    assert_eq!(
        read(&mut variables, "ROTOR RPM", "rpm"),
        rpm_pct / 100.0 * 530.0
    );
    assert!(read(&mut variables, "ENG FUEL FLOW PPH:1", "pounds per hour") > 10.0);
    assert!(
        read(&mut variables, "FUEL TOTAL QUANTITY", "gallons") < 10.0,
        "fuel did not burn"
    );
    assert_eq!(
        read(&mut variables, "GENERAL ENG COMBUSTION:1", "bool"),
        1.0
    );
}

#[test]
fn collective_increase_climbs_and_lifts_off_the_skids() {
    let (mut flight, mut variables, collective) = hover();
    set_collective(&mut variables, collective + 0.15);
    advance(&mut flight, &mut variables, 3.0);
    assert!(
        -flight.current.position.z > 32.0,
        "altitude {}",
        -flight.current.position.z
    );
    assert!(flight.current.velocity.z < -0.5);

    let data = data();
    let mut flight = Flight::new(&data, 0.0, 0.0, 0.5, true).unwrap();
    flight.start_running(&data).unwrap();
    let mut variables = controls(&data);
    flight.configure_engines(&mut variables).unwrap();
    // Parked at flat collective: the skids carry the weight.
    advance(&mut flight, &mut variables, 2.0);
    assert!(flight.on_ground);
    assert!(flight.current.position.truncate().length() < 0.5);
    set_collective(&mut variables, 0.85);
    advance(&mut flight, &mut variables, 6.0);
    assert!(!flight.on_ground, "still on the skids");
    assert!(
        -flight.current.position.z > 3.0,
        "height {}",
        -flight.current.position.z
    );
}

#[test]
fn pedals_yaw_the_nose_both_ways() {
    for (pedal, sign) in [(100.0, 1.0), (-100.0, -1.0)] {
        let (mut flight, mut variables, _) = hover();
        variables.set_number("RUDDER DEFLECTION PCT", "percent", pedal);
        advance(&mut flight, &mut variables, 1.5);
        let forward = flight.current.orientation * DVec3::X;
        let heading = forward.y.atan2(forward.x);
        assert!(
            heading * sign > 0.15,
            "pedal {pedal} heading {heading} omega {:?} output {:?} controls {:?} velocity {:?} position {:?}",
            flight.current.angular_velocity,
            flight.helicopter.as_ref().unwrap().output,
            flight.helicopter.as_ref().unwrap().controls,
            flight.current.velocity,
            flight.current.position
        );
    }
}

#[test]
fn cyclic_tilts_the_disc_and_moves_the_aircraft() {
    let (mut flight, mut variables, _) = hover();
    // Stick forward is elevator-negative in the fixed-wing input
    // convention and must accelerate the helicopter forward.
    variables.set_number("ELEVATOR DEFLECTION PCT", "percent", -60.0);
    advance(&mut flight, &mut variables, 4.0);
    assert!(
        flight.current.velocity.x > 2.0,
        "forward speed {}",
        flight.current.velocity.x
    );
    assert!(read(&mut variables, "DISK PITCH ANGLE", "degrees") > 1.0);
}

#[test]
fn cold_rotor_spools_with_governor_and_stops_with_brake() {
    let data = data();
    let mut flight = Flight::new(&data, 0.0, 0.0, 0.5, true).unwrap();
    flight.prepare_engines(&data).unwrap();
    let mut variables = controls(&data);
    flight.configure_engines(&mut variables).unwrap();
    assert_eq!(read(&mut variables, "ROTOR RPM PCT", "percent"), 0.0);
    variables
        .dispatch_event("ROTOR_GOV_TOGGLE", Value::Number(0.0))
        .unwrap();
    variables
        .dispatch_event("ROTOR_CLUTCH_TOGGLE", Value::Number(0.0))
        .unwrap();
    advance(&mut flight, &mut variables, 10.0);
    let spooled = read(&mut variables, "ROTOR RPM PCT", "percent");
    assert!((95.0..105.0).contains(&spooled), "spooled {spooled}%");
    advance(&mut flight, &mut variables, 5.0);
    let settled = read(&mut variables, "ROTOR RPM PCT", "percent");
    assert!((settled - spooled).abs() < 1.0, "{spooled} -> {settled}");
    variables
        .dispatch_event("ROTOR_GOV_TOGGLE", Value::Number(0.0))
        .unwrap();
    variables
        .dispatch_event("ROTOR_BRAKE_TOGGLE", Value::Number(0.0))
        .unwrap();
    assert_eq!(
        read(&mut variables, "ROTOR BRAKE HANDLE POS", "percent over 100"),
        1.0
    );
    advance(&mut flight, &mut variables, 5.0);
    let braked = read(&mut variables, "ROTOR RPM PCT", "percent");
    assert!(braked < 20.0, "braked {braked}%");
}

#[test]
fn throttle_keys_drive_collective_and_indexed_throttle_the_lever() {
    let (mut flight, mut variables, _) = hover();
    set_collective(&mut variables, 0.0);
    for _ in 0..10 {
        variables
            .dispatch_event("THROTTLE_INCR", Value::Number(0.0))
            .unwrap();
    }
    assert_eq!(read(&mut variables, "COLLECTIVE POSITION", "percent"), 10.0);
    assert_eq!(
        read(
            &mut variables,
            "GENERAL ENG THROTTLE LEVER POSITION:1",
            "percent"
        ),
        100.0
    );
    variables
        .dispatch_event("AXIS_THROTTLE_SET", Value::Number(16383.0))
        .unwrap();
    assert_eq!(
        read(&mut variables, "COLLECTIVE POSITION", "percent"),
        100.0
    );
    variables
        .dispatch_event("THROTTLE1_SET", Value::Number(0.0))
        .unwrap();
    assert_eq!(
        read(
            &mut variables,
            "GENERAL ENG THROTTLE LEVER POSITION:1",
            "percent"
        ),
        0.0
    );
    assert_eq!(
        read(&mut variables, "COLLECTIVE POSITION", "percent"),
        100.0
    );
    // The flight still advances with the lever at idle and the
    // governor switch on: the governor holds rotor speed.
    advance(&mut flight, &mut variables, 1.0);
    assert!(read(&mut variables, "ROTOR RPM PCT", "percent") > 90.0);
}
