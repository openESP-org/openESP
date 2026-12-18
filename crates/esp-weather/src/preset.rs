//! Deterministic weather presets for rendering and systems
//! work that needs the same sky every run: wet aprons, a
//! convective cell, fog on the field. A preset is a fixed
//! observation, applied through the same path as a METAR, so
//! cloud layers, visibility, precipitation and wind all land
//! in the same variables live weather drives. Nothing here
//! reads the clock or the network.
use super::{CloudLayer, Observation};
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Clear,
    Overcast,
    Rain,
    Storm,
    Fog,
    Snow,
}

impl Preset {
    pub fn name(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Overcast => "overcast",
            Self::Rain => "rain",
            Self::Storm => "storm",
            Self::Fog => "fog",
            Self::Snow => "snow",
        }
    }

    pub fn observation(self) -> Observation {
        // (wind dir, wind kt, gust kt, temp C, dewpoint C,
        // pressure hPa, visibility m, turbulence, precip
        // [rain, snow], cloud layers (base AGL m, coverage,
        // convective), convective, fog, haze)
        let (
            wind_direction,
            wind_knots,
            gust_knots,
            temperature_c,
            dewpoint_c,
            pressure_hpa,
            visibility_m,
            turbulence,
            precipitation,
            clouds,
            convective,
            fog,
            haze,
        ) = match self {
            Self::Clear => (
                270.0,
                6.0,
                6.0,
                18.0,
                8.0,
                1022.0,
                50_000.0,
                0.0,
                [0.0, 0.0],
                vec![],
                false,
                false,
                false,
            ),
            Self::Overcast => (
                240.0,
                10.0,
                10.0,
                12.0,
                9.0,
                1012.0,
                15_000.0,
                0.05,
                [0.0, 0.0],
                vec![(600.0, 1.0, false), (1800.0, 0.9, false)],
                false,
                false,
                true,
            ),
            Self::Rain => (
                220.0,
                14.0,
                22.0,
                11.0,
                10.0,
                1004.0,
                6_000.0,
                0.25,
                [0.65, 0.0],
                vec![(450.0, 1.0, false), (1200.0, 0.95, false)],
                false,
                false,
                true,
            ),
            Self::Storm => (
                200.0,
                22.0,
                38.0,
                21.0,
                18.0,
                998.0,
                4_000.0,
                0.85,
                [0.9, 0.0],
                vec![(700.0, 0.85, true), (2500.0, 0.7, false)],
                true,
                false,
                false,
            ),
            Self::Fog => (
                180.0,
                2.0,
                2.0,
                7.0,
                7.0,
                1018.0,
                350.0,
                0.0,
                [0.0, 0.0],
                vec![(60.0, 1.0, false)],
                false,
                true,
                true,
            ),
            Self::Snow => (
                320.0,
                12.0,
                18.0,
                -2.0,
                -4.0,
                1008.0,
                2_500.0,
                0.15,
                [0.0, 0.7],
                vec![(500.0, 1.0, false), (1500.0, 0.9, false)],
                false,
                false,
                true,
            ),
        };
        Observation {
            station: "PRESET".into(),
            wind_direction: Some(wind_direction),
            wind_knots: Some(wind_knots),
            gust_knots: Some(gust_knots),
            temperature_c: Some(temperature_c),
            dewpoint_c: Some(dewpoint_c),
            pressure_hpa: Some(pressure_hpa),
            visibility_m: Some(visibility_m),
            wind_variable: None,
            convective,
            windshear: matches!(self, Self::Storm),
            turbulence,
            precipitation,
            clouds: Some(
                clouds
                    .into_iter()
                    .map(|(base_agl_m, coverage, convective)| CloudLayer {
                        base_agl_m,
                        coverage,
                        convective,
                    })
                    .collect(),
            ),
            raw: format!("PRESET {}", self.name()),
            observed_unix: None,
            fog,
            haze,
        }
    }
}

impl FromStr for Preset {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "clear" => Ok(Self::Clear),
            "overcast" => Ok(Self::Overcast),
            "rain" => Ok(Self::Rain),
            "storm" | "cb" => Ok(Self::Storm),
            "fog" => Ok(Self::Fog),
            "snow" => Ok(Self::Snow),
            other => Err(format!(
                "unknown weather preset {other:?}: clear, overcast, rain, storm, fog or snow"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_deterministic_and_cover_the_render_cases() {
        for name in ["clear", "overcast", "rain", "storm", "fog", "snow"] {
            let preset: Preset = name.parse().unwrap();
            assert_eq!(preset.name(), name);
            assert_eq!(preset.observation(), preset.observation());
        }
        assert!("hail".parse::<Preset>().is_err());
        let storm = Preset::Storm.observation();
        assert!(storm.convective);
        assert!(storm.clouds.as_ref().unwrap()[0].convective);
        assert!(storm.precipitation[0] > 0.5);
        assert!(storm.gust_knots.unwrap() > storm.wind_knots.unwrap());
        let fog = Preset::Fog.observation();
        assert!(fog.fog && fog.visibility_m.unwrap() < 1000.0);
        let snow = Preset::Snow.observation();
        assert!(snow.precipitation[1] > 0.0 && snow.temperature_c.unwrap() < 0.0);
        let clear = Preset::Clear.observation();
        assert!(clear.clouds.as_ref().unwrap().is_empty());
        assert_eq!(clear.precipitation, [0.0, 0.0]);
    }
}
