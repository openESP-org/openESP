use anyhow::{Context, Result, ensure};
use esp_assets::flight::FlightData;
use esp_formats::air;
use esp_physics::{
    lookup::Grid,
    propeller::{Governor, Propeller, PropellerParameters},
};

pub fn propeller(data: &FlightData) -> Result<Propeller> {
    let config = &data.configuration;
    let propeller_type = config.number("propeller", "propeller_type")?;
    // SDK: 0 is constant speed, 1 is fixed pitch. Some add-ons write 2
    // for constant speed, so accept it as the same installation.
    ensure!(
        matches!(propeller_type, Some(0.0 | 1.0 | 2.0)),
        "only fixed-pitch and constant-speed propellers are supported yet"
    );
    let constant_speed = matches!(propeller_type, Some(0.0 | 2.0));
    let records = air::parse(&data.air)?;
    let grid = |id| -> Result<Grid> {
        let mut matches = records.iter().filter(|r| r.id == id);
        let record = matches
            .next()
            .with_context(|| format!("missing propeller AIR record {id:#x}"))?;
        ensure!(
            matches.next().is_none(),
            "duplicate propeller AIR record {id:#x}"
        );
        let Some(air::table::Table::Surface(table)) = record.table()? else {
            anyhow::bail!("AIR record {id:#x} is not a surface")
        };
        Grid::from_values(table.rows as usize, table.columns as usize, &table.values)
    };
    let required = |key| -> Result<f64> {
        config
            .number("propeller", key)?
            .with_context(|| format!("missing [propeller] {key}"))
    };
    let diameter = required("propeller_diameter")? * 0.3048;
    let inertia = required("propeller_moi")? * 1.3558179483314;
    let reduction = config
        .number("propeller", "gear_reduction_ratio")?
        .unwrap_or(1.0);
    let governor = if constant_speed {
        let feathering = [
            "prop_feathering_available",
            "constant_speed_prop_feathering",
            "prop_auto_feathering_available",
        ]
        .iter()
        .any(|key| {
            config
                .number("propeller", key)
                .ok()
                .flatten()
                .unwrap_or(0.0)
                != 0.0
        });
        // aircraft.cfg has no max_gov_rpm in the SDK layout: the top of
        // the governed range is the rated shaft speed, piston crankshaft
        // or turboprop power turbine. Both are engine-shaft RPM, matching
        // min_gov_rpm (25520 on a King Air, 1450 prop RPM through 17.6:1).
        let max_rpm = match config.number("propeller", "max_gov_rpm")? {
            Some(value) => value,
            None => config
                .number("piston_engine", "max_rated_rpm")?
                .or(config.number("TurbineEngineData", "rated_n2_rpm")?)
                .context("missing rated shaft RPM for propeller governor")?,
        };
        let min_rpm = config
            .number("propeller", "min_gov_rpm")?
            .filter(|value| *value > 0.0)
            .unwrap_or(max_rpm * 0.5);
        Some(Governor {
            min_rpm,
            max_rpm,
            beta_min: required("beta_min")?,
            beta_max: required("beta_max")?,
            beta_feather: if feathering {
                Some(required("beta_feather")?)
            } else {
                None
            },
        })
    } else {
        None
    };
    let beta = match governor {
        Some(governor) => governor.beta_min,
        None => required("fixed_pitch_beta")?,
    };
    let low_speed_limit = config
        .number("propeller", "low_speed_theory_limit")?
        .unwrap_or(80.0)
        * 0.3048;
    let thrust_scalar = config.number("propeller", "thrust_scalar")?.unwrap_or(1.0);
    ensure!(
        diameter > 0.0
            && inertia > 0.0
            && reduction > 0.0
            && low_speed_limit > 0.0
            && thrust_scalar >= 0.0,
        "invalid propeller dimensions, inertia or tuning"
    );
    Propeller::new(PropellerParameters {
        efficiency: grid(0x511)?,
        power: grid(0x512)?,
        diameter,
        inertia,
        reduction,
        beta,
        low_speed_limit,
        thrust_scalar,
        governor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_formats::cfg::Config;

    fn data(config: &str) -> FlightData {
        let mut air = Vec::new();
        for (id, value) in [(0x511_u32, 0.8), (0x512, 0.05)] {
            let values = [0.0, 0.0, 2.0, 10.0, value, value, 40.0, value, value];
            let mut record = Vec::new();
            record.extend(3_u32.to_le_bytes());
            record.extend(3_u32.to_le_bytes());
            record.extend(values.into_iter().flat_map(f64::to_le_bytes));
            air.extend(id.to_le_bytes());
            air.extend((record.len() as u32).to_le_bytes());
            air.extend(record);
        }
        FlightData {
            configuration: Config::parse(config).unwrap(),
            air,
        }
    }

    #[test]
    fn sdk_constant_speed_type_zero_gets_a_governor() {
        // King Air style values: governed shaft range 25520..29920 RPM.
        let king_air = data(
            "[propeller]\npropeller_type=0\npropeller_diameter=8.8\npropeller_moi=24\n\
             beta_min=15.2\nbeta_max=45\nbeta_feather=79.3\nmin_gov_rpm=25520\n\
             gear_reduction_ratio=17.6\nprop_auto_feathering_available=1\n\
             [TurbineEngineData]\nrated_n2_rpm=29920\n",
        );
        let governor = propeller(&king_air).unwrap().governor().unwrap();
        assert_eq!(governor.min_rpm, 25520.0);
        assert_eq!(governor.max_rpm, 29920.0);
        assert_eq!(governor.beta_feather, Some(79.3));
        // Full lever selects 1700 prop RPM, bottom of the range 1450.
        assert!((governor.selected_rpm(1.0) / 17.6 - 1700.0).abs() < 1.0);
        assert!((governor.selected_rpm(0.0) / 17.6 - 1450.0).abs() < 1.0);
    }

    #[test]
    fn piston_constant_speed_uses_rated_rpm_and_fixed_pitch_has_no_governor() {
        let baron = data(
            "[propeller]\npropeller_type=0\npropeller_diameter=6.4\npropeller_moi=6.9\n\
             beta_min=15.2\nbeta_max=45\nbeta_feather=82.5\nmin_gov_rpm=1100\n\
             prop_feathering_available=1\n[piston_engine]\nmax_rated_rpm=2700\n",
        );
        let governor = propeller(&baron).unwrap().governor().unwrap();
        assert_eq!((governor.min_rpm, governor.max_rpm), (1100.0, 2700.0));
        let fixed = data(
            "[propeller]\npropeller_type=1\npropeller_diameter=6.2\npropeller_moi=5\n\
             fixed_pitch_beta=18\n",
        );
        assert!(propeller(&fixed).unwrap().governor().is_none());
        let unknown = data(
            "[propeller]\npropeller_type=3\npropeller_diameter=6.2\npropeller_moi=5\n\
             fixed_pitch_beta=18\n",
        );
        assert!(propeller(&unknown).is_err());
    }
}
