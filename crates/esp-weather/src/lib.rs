//! esp-weather owns weather observations and external weather data sources.
use anyhow::{Context, Result, ensure};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub station: String,
    pub wind_direction: Option<f64>,
    pub wind_knots: Option<f64>,
    pub gust_knots: Option<f64>,
    pub temperature_c: Option<f64>,
    pub dewpoint_c: Option<f64>,
    pub pressure_hpa: Option<f64>,
    pub visibility_m: Option<f64>,
    /// Reported variable wind direction range, for example 180V240.
    pub wind_variable: Option<(f64, f64)>,
    /// Cumulonimbus, towering cumulus or thunderstorm reported.
    pub convective: bool,
    /// Wind shear reported in the vicinity (WS token).
    pub windshear: bool,
    /// Normalized turbulence intensity 0..1 derived from gust spread,
    /// convection and wind shear. METAR does not report turbulence
    /// directly, so this is an estimate for the flight model.
    pub turbulence: f64,
    /// Normalized observed rainfall and snowfall intensities.
    pub precipitation: [f64; 2],
    /// None means the report did not specify sky conditions; an empty list is clear sky.
    pub clouds: Option<Vec<CloudLayer>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudLayer {
    pub base_agl_m: f64,
    pub coverage: f64,
    pub convective: bool,
}

/// One station report with its position, for interpolation between stations.
#[derive(Clone, Debug, PartialEq)]
pub struct StationObservation {
    pub observation: Observation,
    pub latitude: f64,
    pub longitude: f64,
}

/// Estimate turbulence from what a METAR does report. Gust spread is the
/// strongest signal, then convection and reported wind shear.
pub fn turbulence_intensity(
    wind_knots: Option<f64>,
    gust_knots: Option<f64>,
    convective: bool,
    windshear: bool,
) -> f64 {
    let spread = match (wind_knots, gust_knots) {
        (Some(wind), Some(gust)) => (gust - wind).max(0.0),
        _ => 0.0,
    };
    let mut intensity = (spread / 25.0).clamp(0.0, 0.8);
    if convective {
        intensity = intensity.max(0.55);
    }
    if windshear {
        intensity = intensity.max(0.7);
    }
    if wind_knots.is_some_and(|wind| wind >= 35.0) {
        intensity = intensity.max(0.4);
    }
    intensity.clamp(0.0, 1.0)
}

/// Accumulated cloud displacement in local east/north metres.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CloudDrift {
    pub east: f64,
    pub north: f64,
}

impl CloudDrift {
    pub fn advance(&mut self, dt: f64, wind_east: f64, wind_north: f64) -> Result<()> {
        ensure!(
            dt.is_finite() && dt >= 0.0 && wind_east.is_finite() && wind_north.is_finite(),
            "invalid cloud advection"
        );
        let east = self.east + wind_east * dt;
        let north = self.north + wind_north * dt;
        ensure!(
            east.is_finite() && north.is_finite(),
            "invalid cloud displacement"
        );
        *self = Self { east, north };
        Ok(())
    }
}

/// Parse the primary fields of a raw METAR, leaving missing values unset.
pub fn parse(raw: &str, station: &str) -> Result<Observation> {
    let mut words = raw.split_whitespace().peekable();
    if matches!(words.peek(), Some(&"METAR" | &"SPECI")) {
        words.next();
    }
    let found = words.next().context("METAR missing station")?;
    ensure!(
        found.eq_ignore_ascii_case(station),
        "METAR station mismatch"
    );
    let mut result = Observation {
        station: found.to_ascii_uppercase(),
        wind_direction: None,
        wind_knots: None,
        gust_knots: None,
        temperature_c: None,
        dewpoint_c: None,
        pressure_hpa: None,
        visibility_m: None,
        wind_variable: None,
        convective: false,
        windshear: false,
        turbulence: 0.0,
        precipitation: [0.0; 2],
        clouds: None,
    };
    let words: Vec<_> = words.collect();
    for (index, &word) in words.iter().enumerate() {
        if matches!(word, "RMK" | "NOSIG" | "TEMPO" | "BECMG") {
            break;
        }
        if !word.is_ascii() {
            continue;
        }
        if word == "WS" {
            result.windshear = true;
        }
        if word.contains("TS") && !word.starts_with("VC") {
            result.convective = true;
        }
        if !word.starts_with("VC")
            && !word.starts_with("RE")
            && !word.contains("BLSN")
            && !word.contains("DRSN")
        {
            let intensity: f64 = if word.starts_with('-') {
                0.3
            } else if word.starts_with('+') {
                1.0
            } else {
                0.6
            };
            if word.contains("RA") || word.contains("DZ") {
                result.precipitation[0] = result.precipitation[0].max(intensity);
            }
            if word.contains("SN") || word.contains("SG") {
                result.precipitation[1] = result.precipitation[1].max(intensity);
            }
        }
        if matches!(word, "CLR" | "SKC" | "NSC" | "NCD" | "CAVOK") {
            result.clouds = Some(Vec::new());
        } else if word.len() >= 5 && word.starts_with("VV") {
            if let Ok(height) = word[2..5].parse::<u32>() {
                result.clouds.get_or_insert_with(Vec::new).push(CloudLayer {
                    base_agl_m: f64::from(height) * 30.48,
                    coverage: 1.0,
                    convective: false,
                });
            }
        } else if word.len() >= 6 {
            let coverage = match &word[..3] {
                "FEW" => Some(0.19),
                "SCT" => Some(0.44),
                "BKN" => Some(0.75),
                "OVC" => Some(1.0),
                _ => None,
            };
            if let Some(coverage) = coverage
                && let Ok(height) = word[3..6].parse::<u32>()
            {
                let convective = word[6..].starts_with("CB") || word[6..].starts_with("TCU");
                result.convective |= convective;
                result.clouds.get_or_insert_with(Vec::new).push(CloudLayer {
                    base_agl_m: f64::from(height) * 30.48,
                    coverage,
                    convective,
                });
            }
        }
        if let Some(wind) = word.strip_suffix("KT").or_else(|| word.strip_suffix("MPS")) {
            if wind.len() >= 5 && wind.is_ascii() {
                let (direction, rest) = wind.split_at(3);
                let (speed, gust) = rest
                    .split_once('G')
                    .map_or((rest, None), |(speed, gust)| (speed, Some(gust)));
                if let Ok(speed) = speed.parse::<f64>() {
                    let factor = if word.ends_with("MPS") {
                        3600.0 / 1852.0
                    } else {
                        1.0
                    };
                    result.wind_direction = direction.parse::<f64>().ok().filter(|v| *v <= 360.0);
                    result.wind_knots = Some(speed * factor);
                    result.gust_knots =
                        gust.and_then(|v| v.parse::<f64>().ok()).map(|v| v * factor);
                }
            }
        } else if word.len() == 5 && word.starts_with('Q') {
            result.pressure_hpa = word[1..]
                .parse::<f64>()
                .ok()
                .filter(|v| (800.0..=1100.0).contains(v));
        } else if word.len() == 5 && word.starts_with('A') {
            result.pressure_hpa = word[1..]
                .parse::<f64>()
                .ok()
                .map(|value| value * 0.3386389)
                .filter(|v| (800.0..=1100.0).contains(v));
        } else if let Some(value) = word.strip_suffix("SM") {
            let value = value.trim_start_matches(['P', 'M']);
            let miles = value
                .split_once('/')
                .and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?))
                .or_else(|| value.parse::<f64>().ok())
                .map(|miles| {
                    let whole = if value.contains('/') && index > 0 {
                        words[index - 1]
                            .parse::<u8>()
                            .ok()
                            .filter(|value| *value < 10)
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    miles + f64::from(whole)
                });
            result.visibility_m = miles
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v * 1609.344);
        } else if word.len() == 7
            && word.as_bytes()[3] == b'V'
            && let (Ok(from), Ok(to)) = (word[..3].parse::<f64>(), word[4..].parse::<f64>())
            && from <= 360.0
            && to <= 360.0
        {
            result.wind_variable = Some((from, to));
        } else if let Some((temperature, dewpoint)) = word.split_once('/') {
            if !temperature.is_empty() && temperature.len() <= 3 {
                let (negative, digits) = temperature
                    .strip_prefix('M')
                    .map_or((false, temperature), |value| (true, value));
                if let Ok(value) = digits.parse::<f64>() {
                    result.temperature_c = Some(if negative { -value } else { value });
                    let (negative, digits) = dewpoint
                        .strip_prefix('M')
                        .map_or((false, dewpoint), |value| (true, value));
                    if dewpoint.len() <= 3
                        && let Ok(value) = digits.parse::<f64>()
                    {
                        result.dewpoint_c = Some(if negative { -value } else { value });
                    }
                }
            }
        } else if word == "CAVOK" {
            result.visibility_m = Some(10_000.0);
        } else if word.len() == 4
            && word.bytes().all(|v| v.is_ascii_digit())
            && let Ok(value) = word.parse::<f64>()
        {
            // 0000 means below 50 m, not literally zero.
            result.visibility_m = Some(value.max(50.0));
        }
    }
    result.turbulence = turbulence_intensity(
        result.wind_knots,
        result.gust_knots,
        result.convective,
        result.windshear,
    );
    ensure!(
        result.wind_knots.is_some()
            || result.pressure_hpa.is_some()
            || result.temperature_c.is_some(),
        "METAR lacks usable weather data"
    );
    Ok(result)
}

/// Fetch the latest report from NOAA's Aviation Weather Center.
pub fn fetch(station: &str) -> Result<Observation> {
    ensure!(
        station.len() == 4 && station.bytes().all(|b| b.is_ascii_alphanumeric()),
        "invalid METAR station"
    );
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let text = agent
        .get("https://aviationweather.gov/api/data/metar")
        .query("ids", station)
        .query("format", "raw")
        .header("User-Agent", "openESP/0.1 (flight simulator)")
        .call()
        .context("fetching METAR")?
        .body_mut()
        .read_to_string()
        .context("reading METAR")?;
    parse(text.lines().next().context("no METAR available")?, station)
}

fn distance_km(latitude: f64, longitude: f64, other_lat: f64, other_lon: f64) -> f64 {
    let lat = (latitude - other_lat).to_radians();
    let lon = (longitude - other_lon).to_radians() * latitude.to_radians().cos();
    (lat * lat + lon * lon).sqrt() * 6371.0
}

/// Blend station reports at a position with inverse-distance-squared
/// weights. Wind is averaged as a vector so directions wrap correctly,
/// visibility geometrically, and cloud layers come from the nearest
/// station because layers do not blend. Returns None with no stations.
pub fn interpolate(
    stations: &[StationObservation],
    latitude: f64,
    longitude: f64,
) -> Option<Observation> {
    if !latitude.is_finite() || !longitude.is_finite() {
        return None;
    }
    let mut nearest: Option<(&StationObservation, f64)> = None;
    let mut weights = Vec::with_capacity(stations.len());
    for station in stations {
        if !station.latitude.is_finite() || !station.longitude.is_finite() {
            continue;
        }
        let distance = distance_km(latitude, longitude, station.latitude, station.longitude);
        if nearest.is_none_or(|(_, best)| distance < best) {
            nearest = Some((station, distance));
        }
        weights.push((station, 1.0 / (distance * distance + 25.0)));
    }
    let (nearest, nearest_distance) = nearest?;
    if nearest_distance < 1.0 || weights.len() == 1 {
        return Some(nearest.observation.clone());
    }
    let weighted = |value: &dyn Fn(&Observation) -> Option<f64>| -> Option<f64> {
        let (sum, total) =
            weights
                .iter()
                .fold((0.0, 0.0), |(sum, total), (station, w)| {
                    match value(&station.observation) {
                        Some(v) if v.is_finite() => (sum + v * w, total + w),
                        _ => (sum, total),
                    }
                });
        (total > 0.0).then_some(sum / total)
    };
    // Wind vector in knots, x north and y east, direction is where it
    // comes from, matching parse output.
    let (mut north, mut east, mut wind_weight) = (0.0, 0.0, 0.0);
    for (station, w) in &weights {
        if let (Some(direction), Some(speed)) = (
            station.observation.wind_direction,
            station.observation.wind_knots,
        ) {
            let radians = direction.to_radians();
            north += -speed * radians.cos() * w;
            east += -speed * radians.sin() * w;
            wind_weight += w;
        }
    }
    let (wind_direction, wind_knots) = if wind_weight > 0.0 {
        let speed = (north * north + east * east).sqrt() / wind_weight;
        let direction = (-east).atan2(-north).to_degrees().rem_euclid(360.0);
        (Some(direction), Some(speed))
    } else {
        (None, weighted(&|o| o.wind_knots))
    };
    let mut result = nearest.observation.clone();
    result.wind_direction = wind_direction;
    result.wind_knots = wind_knots;
    result.gust_knots = weighted(&|o| o.gust_knots);
    result.temperature_c = weighted(&|o| o.temperature_c);
    result.dewpoint_c = weighted(&|o| o.dewpoint_c);
    result.pressure_hpa = weighted(&|o| o.pressure_hpa);
    result.visibility_m = weighted(&|o| o.visibility_m.map(|v| v.max(50.0).ln())).map(f64::exp);
    result.precipitation = [
        weighted(&|o| Some(o.precipitation[0])).unwrap_or(0.0),
        weighted(&|o| Some(o.precipitation[1])).unwrap_or(0.0),
    ];
    result.turbulence = weighted(&|o| Some(o.turbulence)).unwrap_or(0.0);
    Some(result)
}

/// Parse the Aviation Weather Center JSON response. Entries without a
/// usable raw report or position are skipped; an empty result is an error
/// so callers keep their previous conditions.
pub fn parse_area_json(text: &str) -> Result<Vec<StationObservation>> {
    let value: serde_json::Value = serde_json::from_str(text).context("parsing METAR JSON")?;
    let entries = value.as_array().context("METAR JSON is not a list")?;
    let mut stations = Vec::new();
    for entry in entries {
        let (Some(raw), Some(latitude), Some(longitude)) = (
            entry.get("rawOb").and_then(|v| v.as_str()),
            entry.get("lat").and_then(|v| v.as_f64()),
            entry.get("lon").and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        let Some(station) = entry
            .get("icaoId")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| {
                raw.split_whitespace()
                    .find(|word| *word != "METAR" && *word != "SPECI")
                    .map(str::to_string)
            })
        else {
            continue;
        };
        if let Ok(observation) = parse(raw, &station) {
            stations.push(StationObservation {
                observation,
                latitude,
                longitude,
            });
        }
    }
    ensure!(!stations.is_empty(), "no usable METAR stations in area");
    Ok(stations)
}

/// Fetch every reporting station in a box around a position, for
/// interpolation as the aircraft moves between stations.
pub fn fetch_area(
    latitude: f64,
    longitude: f64,
    radius_degrees: f64,
) -> Result<Vec<StationObservation>> {
    ensure!(
        latitude.is_finite()
            && longitude.is_finite()
            && radius_degrees.is_finite()
            && radius_degrees > 0.0,
        "invalid METAR area"
    );
    let bbox = format!(
        "{:.3},{:.3},{:.3},{:.3}",
        (latitude - radius_degrees).max(-90.0),
        (longitude - radius_degrees).max(-180.0),
        (latitude + radius_degrees).min(90.0),
        (longitude + radius_degrees).min(180.0)
    );
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let text = agent
        .get("https://aviationweather.gov/api/data/metar")
        .query("bbox", &bbox)
        .query("format", "json")
        .header("User-Agent", "openESP/0.1 (flight simulator)")
        .call()
        .context("fetching area METAR")?
        .body_mut()
        .read_to_string()
        .context("reading area METAR")?;
    parse_area_json(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn advection_is_continuous_when_wind_changes() {
        let mut drift = CloudDrift::default();
        drift.advance(10.0, 5.0, 0.0).unwrap();
        assert_eq!(
            drift,
            CloudDrift {
                east: 50.0,
                north: 0.0
            }
        );
        drift.advance(5.0, 0.0, -4.0).unwrap();
        assert_eq!(
            drift,
            CloudDrift {
                east: 50.0,
                north: -20.0
            }
        );
        assert!(drift.advance(f64::NAN, 1.0, 1.0).is_err());
        assert_eq!(
            drift,
            CloudDrift {
                east: 50.0,
                north: -20.0
            }
        );
    }
    #[test]
    fn parses_us_and_international_reports_without_using_remarks() {
        let us = parse(
            "METAR KLAX 080753Z 05006G16KT 10SM CLR 22/06 A3001 RMK Q0999",
            "KLAX",
        )
        .unwrap();
        assert_eq!(
            (us.wind_direction, us.wind_knots, us.gust_knots),
            (Some(50.0), Some(6.0), Some(16.0))
        );
        assert_eq!(us.temperature_c, Some(22.0));
        assert!((us.pressure_hpa.unwrap() - 1016.25).abs() < 0.1);
        assert!((us.visibility_m.unwrap() - 16093.44).abs() < 0.1);
        let european = parse("EGLL 081020Z 27005MPS 9999 BKN020 M02/M05 Q1008", "EGLL").unwrap();
        assert_eq!(european.temperature_c, Some(-2.0));
        assert_eq!(european.pressure_hpa, Some(1008.0));
        assert_eq!(european.visibility_m, Some(9999.0));
        assert_eq!(
            european.clouds,
            Some(vec![CloudLayer {
                base_agl_m: 609.6,
                coverage: 0.75,
                convective: false
            }])
        );
        assert_eq!(us.clouds, Some(vec![]));
        assert!((european.wind_knots.unwrap() - 9.719).abs() < 0.01);
        let mixed = parse("KJFK 081020Z 00000KT 1 1/2SM -RA 05/04 A2992", "KJFK").unwrap();
        assert!((mixed.visibility_m.unwrap() - 1.5 * 1609.344).abs() < 0.1);
        assert_eq!(mixed.temperature_c, Some(5.0));
        assert_eq!(mixed.precipitation, [0.3, 0.0]);
        let snow = parse(
            "METAR TEST 081020Z 00000KT 2000 +SHSN BKN010 M02/M04 Q1005",
            "TEST",
        )
        .unwrap();
        assert_eq!(snow.precipitation, [0.0, 1.0]);
        let clear = parse(
            "METAR TEST 081020Z 00000KT CAVOK 05/04 Q1005 NOSIG RMK RAB05",
            "TEST",
        )
        .unwrap();
        assert_eq!(clear.precipitation, [0.0, 0.0]);
        let layers = parse(
            "METAR LQBK 220600Z 33007KT 9999 SCT012 BKN027 12/10 Q1015",
            "LQBK",
        )
        .unwrap()
        .clouds
        .unwrap();
        assert_eq!(layers.len(), 2);
        assert!((layers[0].base_agl_m - 365.76).abs() < 0.01);
        assert!((layers[1].base_agl_m - 822.96).abs() < 0.01);
        assert_eq!((layers[0].coverage, layers[1].coverage), (0.44, 0.75));
        assert!(parse("METAR KLAX 080753Z 05006KT", "EGLL").is_err());
    }

    #[test]
    fn parses_variable_wind_dewpoint_convection_and_shear() {
        let report = parse(
            "METAR KORD 081853Z 27018G35KT 240V320 1/2SM +TSRA BKN008CB OVC025 24/22 A2980 WS",
            "KORD",
        )
        .unwrap();
        assert_eq!(report.wind_variable, Some((240.0, 320.0)));
        assert_eq!(report.dewpoint_c, Some(22.0));
        assert!(report.convective && report.windshear);
        assert!(report.clouds.as_ref().unwrap()[0].convective);
        assert!(report.turbulence >= 0.7, "{}", report.turbulence);
        assert_eq!(report.precipitation[0], 1.0);
        let calm = parse("EGLL 081020Z VRB03KT 9999 FEW045 12/05 Q1015", "EGLL").unwrap();
        assert_eq!(calm.wind_direction, None);
        assert_eq!(calm.wind_knots, Some(3.0));
        assert_eq!(calm.turbulence, 0.0);
        let fog = parse("EGLL 081020Z 00000KT 0000 VV002 05/05 Q1000", "EGLL").unwrap();
        assert_eq!(fog.visibility_m, Some(50.0));
        assert_eq!(fog.clouds.unwrap()[0].coverage, 1.0);
        let gusty = parse("KLAX 081020Z 27020G40KT 10SM CLR 20/10 A3000", "KLAX").unwrap();
        let steady = parse("KLAX 081020Z 27020KT 10SM CLR 20/10 A3000", "KLAX").unwrap();
        assert!(gusty.turbulence > steady.turbulence + 0.5);
    }

    #[test]
    fn interpolation_blends_wind_as_vector_and_uses_nearest_clouds() {
        let station = |raw: &str, id: &str, latitude: f64, longitude: f64| StationObservation {
            observation: parse(raw, id).unwrap(),
            latitude,
            longitude,
        };
        let stations = vec![
            station(
                "AAAA 081020Z 35010KT 1000 BKN005 10/08 Q1000",
                "AAAA",
                50.0,
                0.0,
            ),
            station(
                "BBBB 081020Z 01010KT 9999 SCT040 20/05 Q1020",
                "BBBB",
                50.0,
                2.0,
            ),
        ];
        let middle = interpolate(&stations, 50.0, 1.0).unwrap();
        // Vector average of 350 and 010 at equal speed points north, not south.
        let direction = middle.wind_direction.unwrap();
        assert!(direction < 5.0 || direction > 355.0, "{direction}");
        assert!((middle.wind_knots.unwrap() - 9.85).abs() < 0.1);
        assert!((middle.temperature_c.unwrap() - 15.0).abs() < 0.5);
        assert!((middle.pressure_hpa.unwrap() - 1010.0).abs() < 1.0);
        // Geometric mean visibility sits between the two reports.
        let visibility = middle.visibility_m.unwrap();
        assert!(visibility > 1000.0 && visibility < 9999.0);
        let at_a = interpolate(&stations, 50.0, 0.0).unwrap();
        assert_eq!(at_a.station, "AAAA");
        assert_eq!(at_a.clouds.unwrap()[0].coverage, 0.75);
        assert!(interpolate(&[], 50.0, 0.0).is_none());
        assert!(interpolate(&stations, f64::NAN, 0.0).is_none());
    }

    #[test]
    fn parses_area_json_and_skips_unusable_entries() {
        let text = r#"[
            {"icaoId":"KLAX","lat":33.94,"lon":-118.4,"rawOb":"METAR KLAX 080753Z 05006KT 10SM CLR 22/06 A3001"},
            {"icaoId":"KSFO","lat":37.62,"lon":-122.38,"rawOb":"METAR KSFO 080753Z 28012G22KT 10SM SCT020 16/10 A3010"},
            {"icaoId":"XXXX","rawOb":"METAR XXXX 080753Z 00000KT 10SM CLR 10/05 A3000"},
            {"icaoId":"YYYY","lat":1.0,"lon":2.0,"rawOb":"garbage"}
        ]"#;
        let stations = parse_area_json(text).unwrap();
        assert_eq!(stations.len(), 2);
        assert_eq!(stations[1].observation.gust_knots, Some(22.0));
        assert!(parse_area_json("[]").is_err());
        assert!(parse_area_json("not json").is_err());
    }

    #[test]
    #[ignore = "requires network access to aviationweather.gov"]
    fn fetches_real_metar() {
        assert_eq!(fetch("KLAX").unwrap().station, "KLAX");
    }
}
