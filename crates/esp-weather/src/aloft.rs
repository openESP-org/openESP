//! Winds aloft from Open-Meteo pressure levels.
//!
//! Open-Meteo's free API needs no key and its data is CC BY 4.0
//! (credit: Weather data by Open-Meteo.com); the free tier is for
//! non-commercial use, which matches how live METAR weather is
//! already opt-in. One request per live-weather refresh returns
//! hourly wind and geopotential height on pressure levels, so a
//! flight uses a handful of calls, far under the free limits.

use anyhow::{Context, Result, ensure};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const LEVELS_HPA: [u32; 9] = [1000, 925, 850, 700, 500, 400, 300, 250, 200];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindLevel {
    /// Geopotential height, metres above sea level.
    pub altitude_m: f64,
    /// Meteorological direction the wind comes from, degrees.
    pub direction_degrees: f64,
    pub speed_knots: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindProfile {
    /// Sorted by altitude, lowest first.
    pub levels: Vec<WindLevel>,
}

impl WindProfile {
    /// Wind at an altitude as (direction from, knots), blending
    /// neighbouring levels as vectors so direction wraps correctly.
    /// Outside the profile the nearest level holds.
    pub fn at(&self, altitude_m: f64) -> Option<(f64, f64)> {
        if !altitude_m.is_finite() || self.levels.is_empty() {
            return None;
        }
        let vector = |level: &WindLevel| {
            let radians = level.direction_degrees.to_radians();
            (
                -level.speed_knots * radians.cos(),
                -level.speed_knots * radians.sin(),
            )
        };
        let (north, east) = if altitude_m <= self.levels[0].altitude_m {
            vector(&self.levels[0])
        } else if altitude_m >= self.levels[self.levels.len() - 1].altitude_m {
            vector(&self.levels[self.levels.len() - 1])
        } else {
            let upper = self
                .levels
                .iter()
                .position(|level| level.altitude_m >= altitude_m)
                .unwrap();
            let (low, high) = (&self.levels[upper - 1], &self.levels[upper]);
            let fraction = (altitude_m - low.altitude_m) / (high.altitude_m - low.altitude_m);
            let (low_north, low_east) = vector(low);
            let (high_north, high_east) = vector(high);
            (
                low_north + (high_north - low_north) * fraction,
                low_east + (high_east - low_east) * fraction,
            )
        };
        let speed = (north * north + east * east).sqrt();
        let direction = (-east).atan2(-north).to_degrees().rem_euclid(360.0);
        Some((direction, speed))
    }
}

/// Parse an Open-Meteo forecast response, taking the hourly entry
/// whose UTC hour starts with `hour` (for example "2026-12-15T14").
/// Levels at or below the model surface elevation are dropped:
/// pressure levels under high ground carry invented values.
pub fn parse_open_meteo(text: &str, hour: &str) -> Result<WindProfile> {
    let value: serde_json::Value = serde_json::from_str(text).context("parsing Open-Meteo JSON")?;
    ensure!(
        value.get("error").and_then(|v| v.as_bool()) != Some(true),
        "Open-Meteo returned an error: {}",
        value
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
    );
    let hourly = value
        .get("hourly")
        .context("Open-Meteo has no hourly data")?;
    let times = hourly
        .get("time")
        .and_then(|v| v.as_array())
        .context("Open-Meteo has no hourly times")?;
    let index = times
        .iter()
        .position(|time| time.as_str().is_some_and(|time| time.starts_with(hour)))
        .context("Open-Meteo has no entry for the requested hour")?;
    let elevation = value
        .get("elevation")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let series = |name: String| -> Option<f64> {
        hourly
            .get(&name)
            .and_then(|v| v.as_array())
            .and_then(|values| values.get(index))
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
    };
    let mut levels = Vec::new();
    for level in LEVELS_HPA {
        let (Some(speed), Some(direction), Some(height)) = (
            series(format!("wind_speed_{level}hPa")),
            series(format!("wind_direction_{level}hPa")),
            series(format!("geopotential_height_{level}hPa")),
        ) else {
            continue;
        };
        if speed < 0.0 || height <= elevation {
            continue;
        }
        levels.push(WindLevel {
            altitude_m: height,
            direction_degrees: direction.rem_euclid(360.0),
            speed_knots: speed,
        });
    }
    levels.sort_by(|a, b| a.altitude_m.total_cmp(&b.altitude_m));
    levels.dedup_by(|a, b| (a.altitude_m - b.altitude_m).abs() < 1.0);
    ensure!(levels.len() >= 2, "Open-Meteo profile has too few levels");
    Ok(WindProfile { levels })
}

fn utc_hour_prefix(unix_seconds: u64) -> String {
    // Civil date from days since epoch (Howard Hinnant's algorithm).
    let days = (unix_seconds / 86_400) as i64;
    let hour = (unix_seconds % 86_400) / 3600;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{:02}T{hour:02}", {
        day_of_year - (153 * month_prime + 2) / 5 + 1
    })
}

/// Fetch the current winds-aloft profile over a position.
pub fn fetch(latitude: f64, longitude: f64) -> Result<WindProfile> {
    ensure!(
        latitude.is_finite()
            && longitude.is_finite()
            && (-90.0..=90.0).contains(&latitude)
            && (-180.0..=180.0).contains(&longitude),
        "invalid winds aloft position"
    );
    let hourly = LEVELS_HPA
        .iter()
        .flat_map(|level| {
            [
                format!("wind_speed_{level}hPa"),
                format!("wind_direction_{level}hPa"),
                format!("geopotential_height_{level}hPa"),
            ]
        })
        .collect::<Vec<_>>()
        .join(",");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let text = agent
        .get("https://api.open-meteo.com/v1/forecast")
        .query("latitude", format!("{latitude:.4}"))
        .query("longitude", format!("{longitude:.4}"))
        .query("hourly", &hourly)
        .query("wind_speed_unit", "kn")
        .query("timezone", "GMT")
        .query("forecast_days", "1")
        .header("User-Agent", "openESP/0.1 (flight simulator)")
        .call()
        .context("fetching winds aloft")?
        .body_mut()
        .read_to_string()
        .context("reading winds aloft")?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock before epoch")?
        .as_secs();
    parse_open_meteo(&text, &utc_hour_prefix(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{
        "latitude": 41.0, "longitude": 29.0, "elevation": 120.0,
        "hourly": {
            "time": ["2026-12-15T13:00", "2026-12-15T14:00"],
            "wind_speed_1000hPa": [4.0, 5.0],
            "wind_direction_1000hPa": [350.0, 10.0],
            "geopotential_height_1000hPa": [80.0, 90.0],
            "wind_speed_925hPa": [8.0, 10.0],
            "wind_direction_925hPa": [340.0, 350.0],
            "geopotential_height_925hPa": [760.0, 780.0],
            "wind_speed_850hPa": [18.0, 20.0],
            "wind_direction_850hPa": [320.0, 330.0],
            "geopotential_height_850hPa": [1480.0, 1500.0],
            "wind_speed_700hPa": [30.0, 34.0],
            "wind_direction_700hPa": [290.0, 300.0],
            "geopotential_height_700hPa": [2980.0, 3000.0],
            "wind_speed_500hPa": [55.0, null],
            "wind_direction_500hPa": [270.0, 275.0],
            "geopotential_height_500hPa": [5580.0, 5600.0],
            "wind_speed_400hPa": [70.0, 75.0],
            "wind_direction_400hPa": [260.0, 265.0],
            "geopotential_height_400hPa": [7180.0, 7200.0],
            "wind_speed_300hPa": [85.0, 90.0],
            "wind_direction_300hPa": [250.0, 255.0],
            "geopotential_height_300hPa": [9180.0, 9200.0],
            "wind_speed_250hPa": [95.0, 100.0],
            "wind_direction_250hPa": [245.0, 250.0],
            "geopotential_height_250hPa": [10380.0, 10400.0],
            "wind_speed_200hPa": [80.0, 85.0],
            "wind_direction_200hPa": [240.0, 245.0],
            "geopotential_height_200hPa": [11780.0, 11800.0]
        }
    }"#;

    #[test]
    fn parses_profile_for_the_requested_hour() {
        let profile = parse_open_meteo(FIXTURE, "2026-12-15T14").unwrap();
        // The 1000 hPa level sits below the 120 m surface and the
        // 500 hPa speed is null, so both are dropped.
        assert_eq!(profile.levels.len(), 7);
        assert_eq!(profile.levels[0].altitude_m, 780.0);
        assert_eq!(profile.levels[0].speed_knots, 10.0);
        let (direction, speed) = profile.at(1500.0).unwrap();
        assert!((direction - 330.0).abs() < 0.01 && (speed - 20.0).abs() < 0.01);
        // Between levels the wind strengthens and veers smoothly.
        let (direction, speed) = profile.at(2250.0).unwrap();
        assert!(speed > 20.0 && speed < 34.0, "{speed}");
        assert!(direction > 300.0 && direction < 330.0, "{direction}");
        // Ends hold instead of extrapolating.
        assert_eq!(profile.at(0.0), profile.at(780.0));
        assert_eq!(profile.at(20_000.0), profile.at(11_800.0));
        assert!(profile.at(f64::NAN).is_none());
        assert!(parse_open_meteo(FIXTURE, "2026-12-16T00").is_err());
        assert!(parse_open_meteo(r#"{"error":true,"reason":"bad"}"#, "x").is_err());
        assert!(parse_open_meteo("not json", "x").is_err());
    }

    #[test]
    fn direction_blends_across_north() {
        let profile = WindProfile {
            levels: vec![
                WindLevel {
                    altitude_m: 500.0,
                    direction_degrees: 350.0,
                    speed_knots: 10.0,
                },
                WindLevel {
                    altitude_m: 1500.0,
                    direction_degrees: 10.0,
                    speed_knots: 10.0,
                },
            ],
        };
        let (direction, speed) = profile.at(1000.0).unwrap();
        assert!(direction < 1.0 || direction > 359.0, "{direction}");
        assert!((speed - 9.85).abs() < 0.05, "{speed}");
    }

    #[test]
    fn utc_hour_prefix_matches_known_dates() {
        assert_eq!(utc_hour_prefix(0), "1970-01-01T00");
        assert_eq!(utc_hour_prefix(1_767_225_600), "2026-01-01T00");
        assert_eq!(utc_hour_prefix(1_797_292_800), "2026-12-15T00");
    }

    #[test]
    #[ignore = "requires network access to api.open-meteo.com"]
    fn fetches_real_profile() {
        let profile = fetch(41.0, 29.0).unwrap();
        assert!(profile.levels.len() >= 5);
    }
}
