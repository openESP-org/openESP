use std::path::Path;

use anyhow::{Context, Result};
use esp_formats::cfg;

pub struct FlightData {
    pub configuration: cfg::Config,
    pub air: Vec<u8>,
}

impl FlightData {
    pub fn load(root: &Path, index: u32) -> Result<Self> {
        if super::msfs::is_msfs_aircraft(root) {
            return load_msfs(root);
        }
        let configuration = super::config(&super::aircraft_config_path(root)?)?;
        let variants = cfg::aircraft::configurations(&configuration)?;
        let variant = variants
            .iter()
            .find(|v| v.index == index)
            .with_context(|| format!("aircraft variant {index} is absent"))?;
        let name = variant
            .sim
            .filter(|name| !name.trim().is_empty())
            .context("aircraft variant has no AIR file reference")?;
        let path = super::resolve_path(root, &format!("{name}.air"))?;
        let air = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Self { configuration, air })
    }
}

/// MSFS packages have no .air file. The flight model data lives
/// in modular cfg files, so merge them into the single config
/// the simulator reads and synthesize the AIR records the
/// aerodynamics and turbine models consume from the authored
/// AERODYNAMICS coefficients and engine tables. Generic tables
/// only fill gaps the package does not author.
fn load_msfs(root: &Path) -> Result<FlightData> {
    let (_container, base) = super::msfs::containers(root)
        .with_context(|| format!("no SimObjects aircraft in {}", root.display()))?;
    let mut merged: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let set = |merged: &mut Vec<(String, Vec<(String, String)>)>,
               section: &str,
               key: &str,
               value: &str| {
        let section = section.to_ascii_lowercase();
        let key = key.to_ascii_lowercase();
        let slot = match merged.iter_mut().find(|(name, _)| *name == section) {
            Some(slot) => &mut slot.1,
            None => {
                merged.push((section, Vec::new()));
                &mut merged.last_mut().unwrap().1
            }
        };
        match slot.iter_mut().find(|(name, _)| *name == key) {
            Some(entry) => entry.1 = value.to_string(),
            None => slot.push((key, value.to_string())),
        }
    };
    for file in [
        "aircraft.cfg",
        "flight_model.cfg",
        "engines.cfg",
        "systems.cfg",
        "cameras.cfg",
        "gameplay.cfg",
    ] {
        let Ok(path) = super::resolve_path(&base, file) else {
            continue;
        };
        let Ok(config) = super::config(&path) else {
            continue;
        };
        for (section, properties) in config.sections.iter() {
            let Some(section) = section else { continue };
            if section.eq_ignore_ascii_case("version") {
                continue;
            }
            for (key, value) in properties.iter() {
                set(&mut merged, section, key, value);
            }
        }
    }
    // FADEC aircraft author zero fuel scalars because their own
    // systems compute fuel flow. The legacy turbine model needs
    // the physical defaults instead.
    let number = |merged: &Vec<(String, Vec<(String, String)>)>, section: &str, key: &str| {
        merged
            .iter()
            .find(|(name, _)| name == section)
            .and_then(|(_, properties)| properties.iter().find(|(name, _)| name == key))
            .and_then(|(_, value)| value.trim().trim_matches('"').parse::<f64>().ok())
    };
    if number(&merged, "generalenginedata", "fuel_flow_scalar") == Some(0.0) {
        set(&mut merged, "generalenginedata", "fuel_flow_scalar", "1");
    }
    if number(
        &merged,
        "turbineenginedata",
        "thrustspecificfuelconsumption",
    ) == Some(0.0)
    {
        set(
            &mut merged,
            "turbineenginedata",
            "thrustspecificfuelconsumption",
            "0.5",
        );
    }
    // Legacy tank entries from the MSFS fuel system definition.
    let tanks: Vec<(String, String)> = merged
        .iter()
        .find(|(name, _)| name == "fuel_system")
        .map(|(_, properties)| {
            properties
                .iter()
                .filter(|(key, _)| key.starts_with("tank."))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default();
    let tank_names = [
        "Center1",
        "LeftMain",
        "RightMain",
        "Center2",
        "LeftAux",
        "RightAux",
    ];
    for (index, (_key, value)) in tanks.iter().enumerate() {
        let field = |name: &str| {
            value.split('#').find_map(|part| {
                part.split_once(':')
                    .filter(|(key, _)| key.trim().eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.trim().to_string())
            })
        };
        let Some(capacity) = field("Capacity") else {
            continue;
        };
        let position = field("Position").unwrap_or_else(|| "0,0,0".into());
        let unusable = field("UnusableCapacity").unwrap_or_else(|| "0".into());
        if let Some(name) = tank_names.get(index) {
            set(
                &mut merged,
                "fuel",
                name,
                &format!("{position},{capacity},{unusable}"),
            );
        }
    }
    let mut text = String::new();
    for (section, properties) in &merged {
        text.push_str(&format!("[{section}]\n"));
        for (key, value) in properties {
            text.push_str(&format!("{key}={value}\n"));
        }
    }
    let configuration = cfg::Config::parse(&text)
        .map_err(|error| anyhow::anyhow!("merged MSFS config: {error}"))?;
    let air = synthesize_air(&configuration);
    Ok(FlightData { configuration, air })
}

fn record(air: &mut Vec<u8>, id: u32, data: &[u8]) {
    air.extend(id.to_le_bytes());
    air.extend((data.len() as u32).to_le_bytes());
    air.extend(data);
}

fn curve_record(air: &mut Vec<u8>, id: u32, points: &[(f64, f64)]) {
    let mut data = (points.len() as u32).to_le_bytes().to_vec();
    for (input, output) in points {
        data.extend(input.to_le_bytes());
        data.extend(output.to_le_bytes());
    }
    record(air, id, &data);
}

fn grid_record(
    air: &mut Vec<u8>,
    id: u32,
    corner: f64,
    rows: &[f64],
    cols: &[f64],
    values: &[Vec<f64>],
) {
    let mut data = Vec::new();
    data.extend(((rows.len() + 1) as u32).to_le_bytes());
    data.extend(((cols.len() + 1) as u32).to_le_bytes());
    data.extend(corner.to_le_bytes());
    for col in cols {
        data.extend(col.to_le_bytes());
    }
    for (row, line) in rows.iter().zip(values) {
        data.extend(row.to_le_bytes());
        for value in line {
            data.extend(value.to_le_bytes());
        }
    }
    record(air, id, &data);
}

/// Parse an MSFS table: rows split by commas, fields by colons.
/// Curve tables are `x:y, x:y`; grid tables carry a header row
/// of column inputs after a corner value.
fn table_rows(value: &str) -> Vec<Vec<f64>> {
    value
        .split(',')
        .filter_map(|row| {
            let fields: Vec<f64> = row
                .split(':')
                .filter_map(|field| field.trim().parse().ok())
                .collect();
            (!fields.is_empty()).then_some(fields)
        })
        .collect()
}

fn synthesize_air(config: &cfg::Config) -> Vec<u8> {
    let mut air = Vec::new();
    let value = |section: &str, key: &str| {
        config
            .value(section, key)
            .ok()
            .flatten()
            .map(str::to_string)
    };
    let number = |section: &str, key: &str, fallback: f64| {
        config
            .number(section, key)
            .ok()
            .flatten()
            .unwrap_or(fallback)
    };
    let aero = |key: &str, fallback: f64| number("aerodynamics", key, fallback);
    // Lift and pitch curves from the authored AoA tables.
    let lift = value("aerodynamics", "lift_coef_aoa_table")
        .map(|text| table_rows(&text))
        .filter(|rows| rows.len() >= 2)
        .map(|rows| {
            rows.iter()
                .filter(|row| row.len() >= 2)
                .map(|row| (row[0], row[1]))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            vec![
                (-0.26, -1.2),
                (0.0, 0.25),
                (0.14, 1.25),
                (0.26, 1.55),
                (0.35, 1.3),
                (0.6, 1.1),
            ]
        });
    curve_record(&mut air, 0x404, &lift);
    let pitch = value("aerodynamics", "pitch_moment_aoa_table")
        .map(|text| table_rows(&text))
        .filter(|rows| rows.len() >= 2)
        .map(|rows| {
            rows.iter()
                .filter(|row| row.len() >= 2)
                .map(|row| (row[0], row[1]))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec![(-0.26, -0.6), (0.0, 0.0), (0.26, 0.9), (0.6, 1.6)]);
    curve_record(&mut air, 0x473, &pitch);
    // Coefficient parameter records, field order per the AIR
    // 0x1539..0x1544 layout the physics model reads.
    let params = |air: &mut Vec<u8>, id: u32, fields: &[f64]| {
        let mut data = Vec::new();
        for field in fields {
            data.extend(field.to_le_bytes());
        }
        record(air, id, &data);
    };
    params(
        &mut air,
        0x1539,
        &[
            aero("lift_coef_spoilers", 0.0),
            aero("lift_coef_flaps", 0.0),
            0.0,
            aero("lift_coef_horizontal_incidence", 0.0),
            aero("lift_coef_delta_elevator", 0.0),
            0.0,
        ],
    );
    params(
        &mut air,
        0x1540,
        &[
            aero("drag_coef_zero_lift", 0.02),
            aero("drag_coef_flaps", 0.0),
            aero("drag_coef_gear", 0.0),
            aero("drag_coef_spoilers", 0.0),
        ],
    );
    params(
        &mut air,
        0x1541,
        &[
            aero("pitch_moment_horizontal_incidence", 0.0),
            aero("pitch_moment_delta_elevator", 0.0),
            aero("pitch_moment_delta_elevator_propwash", 0.0),
            aero("lift_coef_pitch_rate", 0.0),
            aero("lift_coef_daoa", 0.0),
            aero("pitch_moment_daoa", 0.0),
            aero("pitch_moment_pitch_damping", 0.0),
            aero("pitch_moment_pitch_propwash", 0.0),
            aero("pitch_moment_aoa_0", 0.0),
            aero("pitch_moment_flaps", 0.0),
            aero("pitch_moment_delta_trim", 0.0),
            aero("pitch_moment_gear", 0.0),
            aero("pitch_moment_spoilers", 0.0),
        ],
    );
    params(
        &mut air,
        0x1542,
        &[
            aero("side_force_slip_angle", 0.0),
            aero("side_force_roll_rate", 0.0),
            aero("side_force_yaw_rate", 0.0),
            aero("side_force_delta_rudder", 0.0),
        ],
    );
    params(
        &mut air,
        0x1543,
        &[
            aero("roll_moment_slip_angle", 0.0),
            aero("roll_moment_roll_damping", 0.0),
            aero("roll_moment_yaw_rate", 0.0),
            aero("roll_moment_spoilers", 0.0),
            aero("roll_moment_delta_aileron", 0.0),
            aero("roll_moment_delta_rudder", 0.0),
        ],
    );
    params(
        &mut air,
        0x1544,
        &[
            aero("yaw_moment_slip_angle", 0.0),
            aero("yaw_moment_roll", 0.0),
            aero("yaw_moment_yaw_damping", 0.0),
            aero("yaw_moment_yaw_propwash", 0.0),
            0.0,
            0.0,
            aero("yaw_moment_delta_aileron", 0.0),
            aero("yaw_moment_delta_rudder", 0.0),
            aero("yaw_moment_delta_rudder_propwash", 0.0),
        ],
    );
    if number("generalenginedata", "engine_type", 0.0) == 1.0 {
        synthesize_turbine(&mut air, config, &value, &number);
    }
    air
}

fn synthesize_turbine(
    air: &mut Vec<u8>,
    _config: &cfg::Config,
    value: &dyn Fn(&str, &str) -> Option<String>,
    number: &dyn Fn(&str, &str, f64) -> f64,
) {
    let grid_from = |air: &mut Vec<u8>, id: u32, text: Option<String>| -> bool {
        let Some(text) = text else { return false };
        let rows = table_rows(&text);
        if rows.len() < 3 || rows[0].len() < 3 {
            return false;
        }
        let corner = rows[0][0];
        let cols = rows[0][1..].to_vec();
        let row_inputs: Vec<f64> = rows[1..].iter().map(|row| row[0]).collect();
        let values: Vec<Vec<f64>> = rows[1..]
            .iter()
            .map(|row| {
                let mut line = row[1..].to_vec();
                line.resize(cols.len(), *line.last().unwrap_or(&0.0));
                line
            })
            .collect();
        grid_record(air, id, corner, &row_inputs, &cols, &values);
        true
    };
    // N1 from N2 and Mach, thrust fraction from N1 and Mach:
    // both authored as MSFS engine tables.
    if !grid_from(air, 0x1502, value("turbineenginedata", "n2_to_n1_table")) {
        grid_record(
            air,
            0x1502,
            0.0,
            &[0.0, 60.0, 100.0, 115.0],
            &[0.0, 0.5, 0.9],
            &[
                vec![0.0, 0.0, 0.0],
                vec![15.0, 15.0, 20.0],
                vec![85.0, 85.0, 85.0],
                vec![100.0, 100.0, 100.0],
            ],
        );
    }
    let idle_n2 = number("turbineenginedata", "low_idle_n2", 60.0);
    let high_n2 = number("turbineenginedata", "high_n2", 104.0);
    // Commanded N2 against throttle and inverse pressure ratio,
    // low and high Mach corners.
    for (id, corner, top) in [(0x1503, 0.0, high_n2), (0x1504, 1.0, high_n2 * 0.97)] {
        grid_record(
            air,
            id,
            corner,
            &[0.0, 0.5, 1.0],
            &[0.5, 1.0, 2.0],
            &[
                vec![idle_n2, idle_n2, idle_n2],
                vec![(idle_n2 + top) / 2.0; 3],
                vec![top; 3],
            ],
        );
    }
    curve_record(
        air,
        0x1505,
        &[
            (0.0, 0.0),
            (0.35, 25.0),
            (0.65, idle_n2),
            (1.0, high_n2 * 1.1),
        ],
    );
    if !grid_from(
        air,
        0x1506,
        value("turbineenginedata", "n1_and_mach_on_thrust_table"),
    ) {
        grid_record(
            air,
            0x1506,
            0.0,
            &[0.0, 20.0, 60.0, 100.0],
            &[0.0, 0.5, 0.9],
            &[
                vec![0.0, 0.0, 0.0],
                vec![0.05, 0.03, 0.0],
                vec![0.45, 0.3, 0.1],
                vec![1.0, 0.75, 0.45],
            ],
        );
    }
    let airflow = value("turbineenginedata", "corrected_airflow_table")
        .filter(|text| table_rows(text).iter().flatten().any(|v| *v != 0.0));
    if !grid_from(air, 0x1507, airflow) {
        grid_record(
            air,
            0x1507,
            0.0,
            &[0.0, 20.0, 60.0, 100.0],
            &[0.0, 0.5, 0.9],
            &[
                vec![0.0, 0.0, 0.0],
                vec![0.2, 0.2, 0.2],
                vec![0.6, 0.6, 0.6],
                vec![1.0, 1.0, 1.0],
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::SoundSet;

    #[test]
    fn loads_rotorcraft_flight_and_sounds_from_sim_cfg() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("SIM.CFG"),
            "[fltsim.0]\ntitle=Rotorcraft\nsim=Rotor\n",
        )
        .unwrap();
        std::fs::write(root.path().join("Rotor.air"), [1, 2, 3]).unwrap();
        std::fs::create_dir(root.path().join("sound")).unwrap();
        std::fs::write(root.path().join("sound/sound.cfg"), "[sound_engine]\n").unwrap();
        let flight = FlightData::load(root.path(), 0).unwrap();
        assert_eq!(flight.air, [1, 2, 3]);
        assert!(SoundSet::load(root.path(), 0, None).is_ok());
        std::fs::write(
            root.path().join("aircraft.cfg"),
            "[fltsim.0]\ntitle=Aircraft\nsim=Other\n",
        )
        .unwrap();
        assert_eq!(
            super::super::aircraft_config_path(root.path()).unwrap(),
            root.path().join("aircraft.cfg")
        );
        assert!(FlightData::load(root.path(), 0).is_err());
    }

    #[test]
    fn synthesizes_msfs_flight_data_from_modular_cfg() {
        let root = tempfile::tempdir().unwrap();
        let container = root.path().join("SimObjects/AirPlanes/Test");
        std::fs::create_dir_all(container.join("model")).unwrap();
        std::fs::write(root.path().join("manifest.json"), "{}").unwrap();
        std::fs::write(
            container.join("aircraft.cfg"),
            "[FLTSIM.0]\ntitle=Test Jet\n",
        )
        .unwrap();
        std::fs::write(
            container.join("model/model.cfg"),
            "[models]\nnormal=test.xml\n",
        )
        .unwrap();
        std::fs::write(
            container.join("flight_model.cfg"),
            "[WEIGHT_AND_BALANCE]\nempty_weight=90000\n[AERODYNAMICS]\nlift_coef_aoa_table=0:0.2, 0.14:1.3\npitch_moment_aoa_table=0:0, 0.14:0.8\ndrag_coef_zero_lift=0.02\n[FUEL_SYSTEM]\nTank.1=Name:Center#Capacity:2000#Position:-4,0,1\n",
        )
        .unwrap();
        std::fs::write(
            container.join("engines.cfg"),
            "[GENERALENGINEDATA]\nengine_type=1\nfuel_flow_scalar=0\n[TURBINEENGINEDATA]\nstatic_thrust=27000\nThrustSpecificFuelConsumption=0\n",
        )
        .unwrap();
        let data = FlightData::load(root.path(), 0).unwrap();
        assert_eq!(
            data.configuration
                .number("weight_and_balance", "empty_weight")
                .unwrap(),
            Some(90000.0)
        );
        assert_eq!(
            data.configuration
                .number("generalenginedata", "fuel_flow_scalar")
                .unwrap(),
            Some(1.0)
        );
        assert!(
            data.configuration
                .value("fuel", "Center1")
                .unwrap()
                .is_some()
        );
        let records = esp_formats::air::parse(&data.air).unwrap();
        let ids: Vec<u32> = records.iter().map(|record| record.id).collect();
        for id in [0x404, 0x473, 0x1539, 0x1544, 0x1502, 0x1506] {
            assert!(ids.contains(&id), "missing record {id:#x}");
        }
    }
}
