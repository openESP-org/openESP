//! Model weather from Open-Meteo: the spatial, vertical picture that
//! a single METAR cannot give. Cloud cover by level, CAPE, lifted
//! index, freezing level, humidity and temperature on pressure
//! levels, precipitation rate and type, visibility. Free API, no
//! key, data CC BY 4.0 (credit: Weather data by Open-Meteo.com),
//! free tier non-commercial, 10k calls/day. One call per refresh.

use anyhow::{Context, Result, ensure};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Level {
    pub pressure_hpa: u32,
    pub height_m: Option<f64>,
    pub temperature_c: Option<f64>,
    pub humidity_percent: Option<f64>,
    pub wind_direction: Option<f64>,
    pub wind_knots: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelWeather {
    pub latitude: f64,
    pub longitude: f64,
    pub elevation_m: f64,
    /// Unix seconds of the model hour the fields describe.
    pub valid_unix: i64,
    pub temperature_c: Option<f64>,
    pub dewpoint_c: Option<f64>,
    pub humidity_percent: Option<f64>,
    pub pressure_hpa: Option<f64>,
    pub wind_direction: Option<f64>,
    pub wind_knots: Option<f64>,
    pub gust_knots: Option<f64>,
    pub cloud_cover: Option<f64>,
    pub cloud_low: Option<f64>,
    pub cloud_mid: Option<f64>,
    pub cloud_high: Option<f64>,
    pub visibility_m: Option<f64>,
    pub precipitation_mm_h: Option<f64>,
    pub rain_mm_h: Option<f64>,
    pub showers_mm_h: Option<f64>,
    pub snowfall_cm_h: Option<f64>,
    pub precipitation_probability: Option<f64>,
    /// WMO weather code: 0 clear, 1-3 cloud, 45/48 fog, 51-57 drizzle,
    /// 61-67 rain, 71-77 snow, 80-82 showers, 95-99 thunderstorm.
    pub weather_code: Option<u32>,
    pub cape_j_kg: Option<f64>,
    pub lifted_index: Option<f64>,
    pub freezing_level_m: Option<f64>,
    pub boundary_layer_m: Option<f64>,
    pub is_day: Option<bool>,
    pub levels: Vec<Level>,
}

const LEVELS: [u32; 7] = [1000, 925, 850, 700, 500, 400, 300];

fn hourly_names() -> Vec<String> {
    let mut names: Vec<String> = [
        "temperature_2m",
        "dew_point_2m",
        "relative_humidity_2m",
        "pressure_msl",
        "wind_speed_10m",
        "wind_direction_10m",
        "wind_gusts_10m",
        "cloud_cover",
        "cloud_cover_low",
        "cloud_cover_mid",
        "cloud_cover_high",
        "visibility",
        "precipitation",
        "rain",
        "showers",
        "snowfall",
        "precipitation_probability",
        "weather_code",
        "cape",
        "lifted_index",
        "freezing_level_height",
        "boundary_layer_height",
        "is_day",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for level in LEVELS {
        for field in [
            "temperature",
            "relative_humidity",
            "wind_speed",
            "wind_direction",
            "geopotential_height",
        ] {
            names.push(format!("{field}_{level}hPa"));
        }
    }
    names
}

/// Days since epoch for a civil date (Howard Hinnant's algorithm).
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) fn parse_iso_hour(text: &str) -> Option<i64> {
    // "2026-12-16T15:00" in GMT, as requested from the API.
    let (date, time) = text.split_once('T')?;
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let hour: i64 = time.get(..2)?.parse().ok()?;
    let minute: i64 = time.get(3..5)?.parse().ok()?;
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60)
}

pub fn format_unix(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Parse an Open-Meteo response at the hour nearest `unix`, linearly
/// interpolating numeric fields between the bracketing hours so a
/// scrub through time does not jump on the hour.
pub fn parse(text: &str, unix: i64) -> Result<ModelWeather> {
    let value: serde_json::Value = serde_json::from_str(text).context("parsing Open-Meteo JSON")?;
    ensure!(
        value.get("error").and_then(|v| v.as_bool()) != Some(true),
        "Open-Meteo returned an error: {}",
        value
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
    );
    let hourly = value.get("hourly").context("Open-Meteo has no hourly")?;
    let times: Vec<i64> = hourly
        .get("time")
        .and_then(|v| v.as_array())
        .context("Open-Meteo has no times")?
        .iter()
        .filter_map(|t| t.as_str().and_then(parse_iso_hour))
        .collect();
    ensure!(times.len() >= 2, "Open-Meteo has too few hours");
    let upper = times
        .iter()
        .position(|t| *t >= unix)
        .unwrap_or(times.len() - 1);
    let lower = upper.saturating_sub(1);
    let span = (times[upper] - times[lower]).max(1) as f64;
    let frac = ((unix - times[lower]) as f64 / span).clamp(0.0, 1.0);
    let series = |name: &str| -> Option<f64> {
        let values = hourly.get(name)?.as_array()?;
        let at = |i: usize| {
            values
                .get(i)
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
        };
        match (at(lower), at(upper)) {
            (Some(a), Some(b)) => Some(a + (b - a) * frac),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    };
    let percent = |name: &str| series(name).map(|v| (v / 100.0).clamp(0.0, 1.0));
    let levels = LEVELS
        .iter()
        .map(|&pressure| Level {
            pressure_hpa: pressure,
            height_m: series(&format!("geopotential_height_{pressure}hPa")),
            temperature_c: series(&format!("temperature_{pressure}hPa")),
            humidity_percent: series(&format!("relative_humidity_{pressure}hPa")),
            wind_direction: series(&format!("wind_direction_{pressure}hPa")),
            wind_knots: series(&format!("wind_speed_{pressure}hPa")),
        })
        .collect();
    Ok(ModelWeather {
        latitude: value
            .get("latitude")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        longitude: value
            .get("longitude")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        elevation_m: value
            .get("elevation")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        valid_unix: unix,
        temperature_c: series("temperature_2m"),
        dewpoint_c: series("dew_point_2m"),
        humidity_percent: series("relative_humidity_2m"),
        pressure_hpa: series("pressure_msl"),
        wind_direction: series("wind_direction_10m"),
        wind_knots: series("wind_speed_10m"),
        gust_knots: series("wind_gusts_10m"),
        cloud_cover: percent("cloud_cover"),
        cloud_low: percent("cloud_cover_low"),
        cloud_mid: percent("cloud_cover_mid"),
        cloud_high: percent("cloud_cover_high"),
        visibility_m: series("visibility"),
        precipitation_mm_h: series("precipitation"),
        rain_mm_h: series("rain"),
        showers_mm_h: series("showers"),
        snowfall_cm_h: series("snowfall"),
        precipitation_probability: percent("precipitation_probability"),
        weather_code: series("weather_code").map(|v| v.round() as u32),
        cape_j_kg: series("cape"),
        lifted_index: series("lifted_index"),
        freezing_level_m: series("freezing_level_height"),
        boundary_layer_m: series("boundary_layer_height"),
        is_day: series("is_day").map(|v| v > 0.5),
        levels,
    })
}

pub fn fetch(latitude: f64, longitude: f64, unix: i64) -> Result<ModelWeather> {
    let text = fetch_raw(latitude, longitude)?;
    parse(&text, unix)
}

pub fn fetch_raw(latitude: f64, longitude: f64) -> Result<String> {
    ensure!(
        (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude),
        "invalid model position"
    );
    let agent = crate::agent(Duration::from_secs(20));
    agent
        .get("https://api.open-meteo.com/v1/forecast")
        .query("latitude", format!("{latitude:.4}"))
        .query("longitude", format!("{longitude:.4}"))
        .query("hourly", hourly_names().join(","))
        .query("wind_speed_unit", "kn")
        .query("timezone", "GMT")
        // Yesterday through tomorrow: historical scrub, now, forecast.
        .query("past_days", "1")
        .query("forecast_days", "3")
        .header("User-Agent", "openESP/0.1 (flight simulator)")
        .call()
        .context("fetching Open-Meteo model")?
        .body_mut()
        .read_to_string()
        .context("reading Open-Meteo model")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{
        "latitude": 36.31, "longitude": 32.28, "elevation": 27.0,
        "hourly": {
            "time": ["2026-12-16T14:00", "2026-12-16T15:00"],
            "temperature_2m": [14.0, 12.0], "dew_point_2m": [2.0, 2.0],
            "relative_humidity_2m": [45, 50], "pressure_msl": [1017.0, 1016.0],
            "wind_speed_10m": [12.0, 14.0], "wind_direction_10m": [50, 55],
            "wind_gusts_10m": [20.0, 24.0],
            "cloud_cover": [10, 20], "cloud_cover_low": [10, 10],
            "cloud_cover_mid": [0, 10], "cloud_cover_high": [0, 0],
            "visibility": [20000, 18000], "precipitation": [0.0, 0.4],
            "rain": [0.0, 0.4], "showers": [0.0, 0.0], "snowfall": [0.0, 0.0],
            "precipitation_probability": [0, 40], "weather_code": [1, 61],
            "cape": [100.0, 900.0], "lifted_index": [4.0, -2.0],
            "freezing_level_height": [2100, 1900], "boundary_layer_height": [400, 300],
            "is_day": [1, 0],
            "temperature_850hPa": [4.0, 3.0], "relative_humidity_850hPa": [40, 60],
            "wind_speed_850hPa": [10.0, 12.0], "wind_direction_850hPa": [40, 45],
            "geopotential_height_850hPa": [1480, 1470]
        }
    }"#;

    #[test]
    fn parses_and_interpolates_between_hours() {
        let noon = parse_iso_hour("2026-12-16T14:30").unwrap();
        let model = parse(FIXTURE, noon).unwrap();
        assert_eq!(model.temperature_c, Some(13.0));
        assert_eq!(model.cloud_cover, Some(0.15));
        assert_eq!(model.cape_j_kg, Some(500.0));
        assert_eq!(model.weather_code, Some(31));
        assert_eq!(model.levels.len(), 7);
        let level = model.levels.iter().find(|l| l.pressure_hpa == 850).unwrap();
        assert_eq!(level.humidity_percent, Some(50.0));
        assert!(parse(FIXTURE, noon).unwrap().is_day.is_some());
        assert!(parse("not json", noon).is_err());
        assert!(parse(r#"{"error":true,"reason":"bad"}"#, noon).is_err());
    }

    #[test]
    fn iso_and_unix_round_trip() {
        assert_eq!(parse_iso_hour("1970-01-01T00:00"), Some(0));
        let unix = parse_iso_hour("2026-12-16T14:54").unwrap();
        assert_eq!(format_unix(unix), "2026-12-16 14:54:00 UTC");
    }

    #[test]
    #[ignore = "requires network access to api.open-meteo.com"]
    fn fetches_real_model() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let model = fetch(36.299, 32.300, now).unwrap();
        assert!(model.temperature_c.is_some() && model.cloud_low.is_some());
    }
}
