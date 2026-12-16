//! --weather-report: fetch every live source for a location, dump
//! each field with source and timestamp, and show the synthesized
//! sky. This is the window test in text form. Cache fallback is
//! labelled with its age, never passed off as live.

use anyhow::{Context, Result, ensure};
use esp_weather::{cache, model, sky, taf};
use std::path::PathBuf;

pub(super) struct Fetched {
    pub latitude: f64,
    pub longitude: f64,
    pub station: Option<String>,
    pub stations: Vec<esp_weather::StationObservation>,
    pub model: Option<model::ModelWeather>,
    pub taf: Option<taf::Taf>,
    pub lines: Vec<String>,
}

fn cache_dir(arguments: &crate::cli::Arguments) -> PathBuf {
    arguments
        .weather_cache
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("openesp-weather-cache"))
}

/// Resolve --location: "lat,lon" or a 4-letter ICAO station, whose
/// position comes from the AWC station record itself.
pub(super) fn resolve(location: &str) -> Result<(f64, f64, Option<String>)> {
    if let Some((lat, lon)) = location.split_once(',') {
        let latitude: f64 = lat.trim().parse().context("location latitude")?;
        let longitude: f64 = lon.trim().parse().context("location longitude")?;
        ensure!(
            (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude),
            "location out of range"
        );
        return Ok((latitude, longitude, None));
    }
    let station = location.trim().to_ascii_uppercase();
    ensure!(
        station.len() == 4 && station.bytes().all(|b| b.is_ascii_alphanumeric()),
        "location must be lat,lon or a 4-letter ICAO code"
    );
    let first = esp_weather::fetch_station(&station)?;
    Ok((first.latitude, first.longitude, Some(station)))
}

pub(super) fn fetch_all(arguments: &crate::cli::Arguments, unix: i64) -> Result<Fetched> {
    let location = arguments
        .location
        .clone()
        .or_else(|| arguments.airport.clone())
        .unwrap_or_else(|| format!("{},{}", arguments.latitude, arguments.longitude));
    let (latitude, longitude, station) = resolve(&location)?;
    let dir = cache_dir(arguments);
    let mut lines = Vec::new();

    let stations = match esp_weather::fetch_area(latitude, longitude, 1.5) {
        Ok(stations) => {
            lines.push(format!(
                "source METAR area (aviationweather.gov, live): {} station(s)",
                stations.len()
            ));
            stations
        }
        Err(error) => {
            lines.push(format!("source METAR area unavailable: {error:#}"));
            Vec::new()
        }
    };
    for entry in stations.iter().take(6) {
        lines.push(format!(
            "  {} at {:.3},{:.3} observed {}: {}",
            entry.observation.station,
            entry.latitude,
            entry.longitude,
            entry
                .observation
                .observed_unix
                .map(model::format_unix)
                .unwrap_or_else(|| "time unknown".into()),
            entry.observation.raw
        ));
    }

    let model_key = format!("openmeteo-{latitude:.2}-{longitude:.2}");
    let model = match model::fetch_raw(latitude, longitude) {
        Ok(raw) => {
            let _ = cache::store(&dir, &model_key, &raw);
            lines.push("source Open-Meteo model (live, CC BY 4.0)".into());
            model::parse(&raw, unix).ok()
        }
        Err(error) => match cache::load(&dir, &model_key) {
            Some((raw, age)) => {
                lines.push(format!(
                    "source Open-Meteo model unavailable ({error:#}), using cache aged {age} s, not live"
                ));
                model::parse(&raw, unix).ok()
            }
            None => {
                lines.push(format!(
                    "source Open-Meteo model unavailable: {error:#}, no cache"
                ));
                None
            }
        },
    };
    if let Some(model) = &model {
        lines.push(format!(
            "  model grid {:.3},{:.3} elev {:.0} m valid {}: temp {:?} C dew {:?} C RH {:?}% pressure {:?} hPa wind {:?} at {:?} kt gust {:?}",
            model.latitude, model.longitude, model.elevation_m,
            model::format_unix(model.valid_unix),
            model.temperature_c, model.dewpoint_c, model.humidity_percent,
            model.pressure_hpa, model.wind_direction, model.wind_knots, model.gust_knots
        ));
        lines.push(format!(
            "  cloud total {:?} low {:?} mid {:?} high {:?}, visibility {:?} m, precip {:?} mm/h rain {:?} showers {:?} snow {:?} cm/h prob {:?}, weather code {:?}",
            model.cloud_cover, model.cloud_low, model.cloud_mid, model.cloud_high,
            model.visibility_m, model.precipitation_mm_h, model.rain_mm_h,
            model.showers_mm_h, model.snowfall_cm_h, model.precipitation_probability,
            model.weather_code
        ));
        lines.push(format!(
            "  CAPE {:?} J/kg, lifted index {:?}, freezing level {:?} m, boundary layer {:?} m, day {:?}",
            model.cape_j_kg, model.lifted_index, model.freezing_level_m,
            model.boundary_layer_m, model.is_day
        ));
        for level in &model.levels {
            lines.push(format!(
                "  {} hPa: height {:?} m temp {:?} C RH {:?}% wind {:?} at {:?} kt",
                level.pressure_hpa,
                level.height_m,
                level.temperature_c,
                level.humidity_percent,
                level.wind_direction,
                level.wind_knots
            ));
        }
    }

    let taf = station
        .as_deref()
        .and_then(|station| match taf::fetch(station) {
            Ok(taf) => {
                lines.push(format!(
                    "source TAF {station} (aviationweather.gov, live) valid {} to {}: {}",
                    model::format_unix(taf.valid_from),
                    model::format_unix(taf.valid_to),
                    taf.raw
                ));
                Some(taf)
            }
            Err(error) => {
                lines.push(format!("source TAF {station} unavailable: {error:#}"));
                None
            }
        });

    Ok(Fetched {
        latitude,
        longitude,
        station,
        stations,
        model,
        taf,
        lines,
    })
}

pub(super) fn nearest_km(fetched: &Fetched) -> f64 {
    fetched
        .stations
        .iter()
        .map(|s| {
            let lat = (fetched.latitude - s.latitude).to_radians();
            let lon = (fetched.longitude - s.longitude).to_radians()
                * fetched.latitude.to_radians().cos();
            (lat * lat + lon * lon).sqrt() * 6371.0
        })
        .fold(f64::INFINITY, f64::min)
}

pub(super) fn run(arguments: &crate::cli::Arguments) -> Result<()> {
    let unix = cache::now_unix();
    let fetched = fetch_all(arguments, unix)?;
    println!(
        "weather report for {:.3}, {:.3}{} at {} (real time)",
        fetched.latitude,
        fetched.longitude,
        fetched
            .station
            .as_deref()
            .map(|s| format!(" ({s})"))
            .unwrap_or_default(),
        model::format_unix(unix)
    );
    for line in &fetched.lines {
        println!("{line}");
    }
    let report = esp_weather::interpolate(&fetched.stations, fetched.latitude, fetched.longitude);
    let distance = nearest_km(&fetched);
    let state = sky::synthesize(
        fetched.latitude,
        fetched.longitude,
        unix,
        report.as_ref(),
        if distance.is_finite() {
            distance
        } else {
            999.0
        },
        fetched.model.as_ref(),
        fetched.taf.as_ref(),
    );
    print!("{}", state.report());
    println!(
        "credit: METAR/TAF NOAA Aviation Weather Center; model Weather data by Open-Meteo.com (CC BY 4.0)"
    );
    Ok(())
}
