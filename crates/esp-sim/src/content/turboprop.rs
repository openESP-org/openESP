use anyhow::{Context, Result, ensure};
use esp_assets::flight::FlightData;
use esp_formats::{air, cfg};
use esp_physics::{
    lookup::{Curve, Grid},
    turboprop::{TurbopropEngine, TurbopropParameters, Turboprops, foot_pounds_to_newton_metres},
};
use glam::DVec3;

const POUND_FORCE: f64 = 4.4482216152605;

pub fn turboprops(data: &FlightData) -> Result<Turboprops> {
    let config = &data.configuration;
    ensure!(
        config.number("GeneralEngineData", "engine_type")? == Some(5.0),
        "turboprop propulsion requires engine_type 5"
    );
    let records = air::parse(&data.air)?;
    let record = |id| -> Result<Option<&air::Record<'_>>> {
        let mut found = records.iter().filter(|r| r.id == id);
        let record = found.next();
        ensure!(
            found.next().is_none(),
            "duplicate engine AIR record {id:#x}"
        );
        Ok(record)
    };
    let grid = |id| -> Result<Grid> {
        let record = record(id)?.with_context(|| format!("missing engine AIR record {id:#x}"))?;
        let Some(air::table::Table::Surface(table)) = record.table()? else {
            anyhow::bail!("AIR record {id:#x} is not a surface")
        };
        Grid::from_values(table.rows as usize, table.columns as usize, &table.values)
            .with_context(|| format!("engine AIR record {id:#x}"))
    };
    let curve = |id| -> Result<Option<Curve>> {
        match record(id)? {
            None => Ok(None),
            Some(record) => {
                let Some(air::table::Table::Curve(table)) = record.table()? else {
                    anyhow::bail!("AIR record {id:#x} is not a curve")
                };
                Ok(Some(Curve::from_values(
                    &table
                        .points
                        .iter()
                        .map(|point| (point.input, point.output))
                        .collect::<Vec<_>>(),
                )?))
            }
        }
    };
    let propeller = super::propeller(data)?;
    let rated_shaft_rpm = match config.number("TurbineEngineData", "rated_n2_rpm")? {
        Some(value) => value,
        None => propeller
            .governor()
            .map(|governor| governor.max_rpm)
            .context("missing [TurbineEngineData] rated_n2_rpm")?,
    };
    let datum = cfg::aircraft::ReferencePoints::from_config(config)?
        .datum_feet
        .context("missing engine reference datum")?;
    let engines = cfg::engine::engines(config)?
        .into_iter()
        .map(|definition| -> Result<TurbopropEngine> {
            let index = definition
                .index
                .checked_add(1)
                .context("engine index is too large")?;
            let [x, y, z] = definition.position_feet;
            let pitch = definition.pitch_degrees.to_radians();
            let heading = definition.heading_degrees.to_radians();
            Ok(TurbopropEngine {
                index,
                position: DVec3::new(x + datum[0], y + datum[1], -z - datum[2]) * 0.3048,
                direction: DVec3::new(
                    pitch.cos() * heading.cos(),
                    pitch.cos() * heading.sin(),
                    pitch.sin(),
                ),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(!engines.is_empty(), "aircraft has no configured engines");
    let maximum_torque = config
        .number("turboprop_engine", "maximum_torque")?
        .context("missing [turboprop_engine] maximum_torque")?;
    let reverse_scalar = config
        .number("propeller", "prop_reverse_available")?
        .unwrap_or(0.0);
    Turboprops::new(TurbopropParameters {
        low_ng: grid(0x1503)?,
        high_ng: grid(0x1504)?,
        torque_curve: curve(0x1508)?,
        density_curve: curve(0x1548)?,
        propeller,
        maximum_torque: foot_pounds_to_newton_metres(maximum_torque),
        rated_shaft_rpm,
        power_scalar: config
            .number("turboprop_engine", "power_scalar")?
            .unwrap_or(1.0),
        fuel_scalar: config
            .number("GeneralEngineData", "fuel_flow_scalar")?
            .unwrap_or(1.0),
        specific_consumption: config
            .number("turboprop_engine", "PowerSpecificFuelConsumption")?
            .unwrap_or(0.55),
        fuel_flow_gain: config
            .number("TurbineEngineData", "fuel_flow_gain")?
            .unwrap_or(0.011),
        throttle_lower_limit: config
            .number("GeneralEngineData", "min_throttle_limit")?
            .unwrap_or(0.0),
        reverse_scalar,
        beta_reverse: config
            .number("propeller", "minimum_reverse_beta")?
            .unwrap_or(if reverse_scalar > 0.0 { -14.0 } else { 0.0 }),
        exhaust_thrust: config
            .number("TurbineEngineData", "static_thrust")?
            .unwrap_or(0.0)
            * POUND_FORCE,
        engines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_formats::cfg::Config;
    use esp_physics::{atmosphere::Atmosphere, turboprop::Command};

    fn record(air: &mut Vec<u8>, id: u32, data: &[u8]) {
        air.extend(id.to_le_bytes());
        air.extend((data.len() as u32).to_le_bytes());
        air.extend(data);
    }

    fn grid(air: &mut Vec<u8>, id: u32, corner: f64, rows: &[(f64, f64, f64)]) {
        let mut values = vec![corner, 1.0, 3.0];
        for &(row, sea, high) in rows {
            values.extend([row, sea, high]);
        }
        let mut data = Vec::new();
        data.extend(((rows.len() + 1) as u32).to_le_bytes());
        data.extend(3_u32.to_le_bytes());
        data.extend(values.into_iter().flat_map(f64::to_le_bytes));
        record(air, id, &data);
    }

    fn curve(air: &mut Vec<u8>, id: u32, points: &[(f64, f64)]) {
        let mut data = (points.len() as u32).to_le_bytes().to_vec();
        for &(input, output) in points {
            data.extend(input.to_le_bytes());
            data.extend(output.to_le_bytes());
        }
        record(air, id, &data);
    }

    #[test]
    fn loads_king_air_style_turboprop_from_cfg_and_air() {
        let config = Config::parse(
            "[GeneralEngineData]\nengine_type=5\nengine.0=0,-5.5,0\nengine.1=0,5.5,0\n\
             min_throttle_limit=-0.25\nfuel_flow_scalar=1\n\
             [weight_and_balance]\nreference_datum_position=0,0,0\n\
             [propeller]\npropeller_type=0\npropeller_diameter=8.8\npropeller_moi=24\n\
             beta_min=15.2\nbeta_max=45\nbeta_feather=79.3\nmin_gov_rpm=25520\n\
             gear_reduction_ratio=17.6\nprop_auto_feathering_available=1\n\
             prop_reverse_available=1\nminimum_reverse_beta=-14\n\
             [TurbineEngineData]\nfuel_flow_gain=0.011\ninlet_area=1\nrated_n2_rpm=29920\n\
             static_thrust=158\n\
             [turboprop_engine]\npower_scalar=1\nmaximum_torque=3270\n\
             PowerSpecificFuelConsumption=0.55\n",
        )
        .unwrap();
        let mut air = Vec::new();
        grid(
            &mut air,
            0x511,
            0.0,
            &[(10.0, 0.5, 0.5), (25.0, 0.82, 0.82), (45.0, 0.75, 0.75)],
        );
        // Propeller grids are beta against advance ratio, not the Ng axes.
        grid(
            &mut air,
            0x512,
            0.0,
            &[(10.0, 0.03, 0.03), (25.0, 0.09, 0.09), (45.0, 0.28, 0.28)],
        );
        grid(
            &mut air,
            0x1503,
            0.0,
            &[(0.0, 62.0, 62.0), (0.5, 85.0, 92.0), (1.0, 104.0, 112.0)],
        );
        grid(
            &mut air,
            0x1504,
            0.8,
            &[(0.0, 62.0, 62.0), (0.5, 86.0, 93.0), (1.0, 105.0, 113.0)],
        );
        curve(
            &mut air,
            0x1508,
            &[
                (0.0, 0.0),
                (62.0, 0.08),
                (85.0, 0.45),
                (100.0, 1.0),
                (112.0, 1.25),
            ],
        );
        curve(
            &mut air,
            0x1548,
            &[(0.0, 0.0), (0.0012, 0.7), (0.002377, 1.0)],
        );
        let data = FlightData {
            configuration: config,
            air,
        };
        let mut model = turboprops(&data).unwrap();
        assert_eq!(model.indices().collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(model.throttle_lower_limit(), -0.25);
        let atmosphere = Atmosphere::standard(0.0).unwrap();
        model.start_running(&atmosphere, DVec3::ZERO).unwrap();
        let idle = model.output(0, &atmosphere, DVec3::ZERO).unwrap();
        assert!((idle.ng - 62.0).abs() < 1.0 && idle.prop_rpm < 1450.0);
        let commands = vec![
            Command {
                throttle: 1.0,
                ..Command::default()
            };
            2
        ];
        for _ in 0..600 {
            model
                .advance(1.0 / 60.0, &atmosphere, DVec3::ZERO, &commands, true)
                .unwrap();
        }
        let full = model.output(0, &atmosphere, DVec3::ZERO).unwrap();
        assert!(
            full.torque_percent > 90.0,
            "torque {}%",
            full.torque_percent
        );
        assert!(full.prop_rpm > 1500.0 && full.thrust > 4000.0);
        let wrench = model
            .wrench(
                &atmosphere,
                DVec3::ZERO,
                DVec3::ZERO,
                DVec3::ZERO,
                &[1.0, 1.0],
            )
            .unwrap();
        assert!(wrench.force.x > 8000.0);
        assert!(wrench.moment.z.abs() < 1.0, "yaw {}", wrench.moment.z);
    }
}
