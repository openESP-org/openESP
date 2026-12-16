use crate::variables::Variables;
use anyhow::{Result, ensure};
use esp_physics::{atmosphere::Atmosphere, flight::Motion as State};
use esp_script::{Host, Reference};
use glam::DVec3;

/// Approximate local surface contamination inferred from recent precipitation.
#[derive(Clone, Copy, Debug, Default)]
pub struct SurfaceCondition {
    pub wetness: f64,
    pub snow: f64,
}

impl SurfaceCondition {
    pub fn advance(self, dt: f64, rain: f64, snow: f64, temperature_c: f64) -> Result<Self> {
        ensure!(
            dt.is_finite()
                && dt >= 0.0
                && rain.is_finite()
                && snow.is_finite()
                && temperature_c.is_finite(),
            "invalid surface weather"
        );
        let rain = rain.clamp(0.0, 1.0);
        let snowfall = snow.clamp(0.0, 1.0);
        let wet = self.wetness + (1.0 - self.wetness) * (1.0 - (-rain * dt / 120.0).exp());
        let wetness = (wet * (-(1.0 - rain) * dt / 1800.0).exp()).clamp(0.0, 1.0);
        let accumulated = self.snow + (1.0 - self.snow) * (1.0 - (-snowfall * dt / 1200.0).exp());
        let melt = if temperature_c > 0.0 {
            1.0 / 1800.0
        } else {
            0.0
        };
        Ok(Self {
            wetness,
            snow: (accumulated * (-melt * dt).exp()).clamp(0.0, 1.0),
        })
    }
    pub fn surface(
        self,
        mut surface: esp_physics::ground::Surface,
    ) -> esp_physics::ground::Surface {
        surface.tyre_friction *= (1.0 - 0.3 * self.wetness) * (1.0 - 0.65 * self.snow);
        surface.rolling_resistance += 0.02 * self.snow;
        // Soft wet ground: the softer the surface already is, the
        // more rain turns it to drag. Pavement barely notices,
        // grass bogs.
        let softness = (surface.rolling_resistance / 0.085).clamp(0.0, 1.0);
        surface.rolling_resistance += 0.05 * self.wetness * softness;
        surface
    }
}

pub fn precipitation(variables: &mut Variables) -> [f64; 2] {
    ["OPENESP PRECIPITATION RAIN", "OPENESP PRECIPITATION SNOW"].map(|name| {
        variables
            .read(&Reference::new('A', name, Some("number")))
            .ok()
            .and_then(|value| value.number().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    })
}

/// Reported cloud layers as (base MSL, top MSL, coverage,
/// convective). Depth follows the renderer: a convective cell
/// towers, a scattered layer has cumulus depth, overcast is a deck.
fn cloud_layers(variables: &mut Variables) -> Vec<(f64, f64, f64, bool)> {
    let read = |variables: &mut Variables, name: &str, unit: &str| {
        variables
            .read(&Reference::new('A', name, Some(unit)))
            .ok()
            .and_then(|value| value.number().ok())
            .filter(|value| value.is_finite())
    };
    let mut layers = Vec::new();
    for index in 1..=3 {
        let base = read(variables, &format!("OPENESP CLOUD BASE:{index}"), "meters");
        let coverage = read(variables, &format!("OPENESP CLOUD COVER:{index}"), "number");
        let convective = read(
            variables,
            &format!("OPENESP CLOUD CONVECTIVE:{index}"),
            "number",
        )
        .is_some_and(|value| value > 0.5);
        if let (Some(base), Some(coverage)) = (base, coverage)
            && coverage > 0.0
        {
            let depth = if convective {
                4200.0
            } else if base > 5500.0 {
                600.0
            } else if coverage > 0.9 {
                650.0
            } else {
                1400.0
            };
            layers.push((base, base + depth, coverage.clamp(0.0, 1.0), convective));
        }
    }
    layers
}

/// How deep in cloud the aircraft is, 0 clear to 1 in a convective
/// core. Drives the in-cloud turbulence bump and icing moisture:
/// entering cloud should be felt, not just seen.
pub fn in_cloud(variables: &mut Variables, altitude_msl: f64) -> f64 {
    cloud_layers(variables)
        .into_iter()
        .filter(|(base, top, _, _)| (*base..=*top).contains(&altitude_msl))
        .map(|(_, _, coverage, convective)| {
            if convective {
                coverage.max(0.9)
            } else {
                coverage
            }
        })
        .fold(0.0, f64::max)
}

/// Approximate visible liquid moisture from the reported cloud layer and rain.
pub fn icing_moisture(variables: &mut Variables, altitude_msl: f64, origin_msl: f64) -> f64 {
    let layers = cloud_layers(variables);
    let lowest_base = layers
        .iter()
        .map(|layer| layer.0)
        .fold(None, |old: Option<f64>, base| {
            Some(old.map_or(base, |old| old.min(base)))
        });
    let mut moisture = in_cloud(variables, altitude_msl);
    if altitude_msl <= lowest_base.unwrap_or(origin_msl + 2000.0) {
        moisture = moisture.max(precipitation(variables)[0]);
    }
    moisture
}

/// Ice accumulation is a bounded approximation until liquid-water content is available.
pub fn structural_ice(
    previous: f64,
    dt: f64,
    temperature_c: f64,
    moisture: f64,
    deice: bool,
) -> Result<f64> {
    ensure!(
        (0.0..=1.0).contains(&previous)
            && dt.is_finite()
            && dt >= 0.0
            && temperature_c.is_finite()
            && (0.0..=1.0).contains(&moisture),
        "invalid icing state"
    );
    let cold_factor = if (-25.0..=0.0).contains(&temperature_c) {
        (1.0 + temperature_c / 25.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let growth = (1.0 - previous) * (1.0 - (-moisture * cold_factor * dt / 900.0).exp());
    let removal = if deice {
        1.0 / 180.0
    } else if temperature_c > 2.0 {
        1.0 / 600.0
    } else {
        0.0
    };
    Ok(((previous + growth) * (-removal * dt).exp()).clamp(0.0, 1.0))
}

#[derive(Clone, Copy)]
pub struct Conditions {
    pub sea_pressure: f64,
    pub sea_temperature: f64,
}

impl Conditions {
    pub fn new(pressure_hpa: f64, temperature_celsius: f64) -> Result<Self> {
        ensure!(
            (800.0..=1100.0).contains(&pressure_hpa)
                && (-60.0..=60.0).contains(&temperature_celsius),
            "invalid sea level weather"
        );
        Ok(Self {
            sea_pressure: pressure_hpa * 100.0,
            sea_temperature: temperature_celsius + 273.15,
        })
    }

    pub fn at(self, altitude: f64) -> Result<Atmosphere> {
        Atmosphere::with_sea_level(altitude, self.sea_pressure, self.sea_temperature)
    }
}

pub fn conditions(variables: &mut Variables) -> Result<Conditions> {
    let pressure = variables
        .read(&Reference::new(
            'A',
            "SEA LEVEL PRESSURE",
            Some("millibars"),
        ))?
        .number()?;
    let temperature = variables
        .read(&Reference::new(
            'A',
            "SEA LEVEL TEMPERATURE",
            Some("celsius"),
        ))?
        .number()?;
    Conditions::new(pressure, temperature)
}

pub fn origin_elevation(variables: &mut Variables) -> f64 {
    variables
        .read(&Reference::new(
            'A',
            "WORLD ORIGIN ALTITUDE",
            Some("meters"),
        ))
        .ok()
        .and_then(|value| value.number().ok())
        .unwrap_or(0.0)
}

pub fn vector(direction_degrees: f64, speed_knots: f64) -> Result<DVec3> {
    ensure!(
        direction_degrees.is_finite() && speed_knots.is_finite() && speed_knots >= 0.0,
        "invalid wind"
    );
    let direction = direction_degrees.to_radians();
    let speed = speed_knots * 1852.0 / 3600.0;
    Ok(DVec3::new(
        -speed * direction.cos(),
        -speed * direction.sin(),
        0.0,
    ))
}

pub fn wind(variables: &mut Variables) -> Result<DVec3> {
    let direction = variables
        .read(&Reference::new(
            'A',
            "AMBIENT WIND DIRECTION",
            Some("degrees"),
        ))?
        .number()?;
    let speed = variables
        .read(&Reference::new('A', "AMBIENT WIND VELOCITY", Some("knots")))?
        .number()?;
    let peak = variables
        .read(&Reference::new('A', "OPENESP WIND GUST", Some("knots")))
        .ok()
        .and_then(|value| value.number().ok())
        .filter(|value| value.is_finite() && *value > speed)
        .unwrap_or(speed);
    let time = variables
        .read(&Reference::new('E', "SIMULATION TIME", Some("seconds")))
        .ok()
        .and_then(|value| value.number().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0);
    // METAR provides a mean and a peak, not the actual gust time series.
    // Use a bounded, smooth deterministic approximation around the mean.
    let variation = ((time * 0.41).sin() + 0.5 * (time * 0.19).sin()) / 1.5;
    let mut wind = vector(direction, (speed + (peak - speed) * variation).max(0.0))?;
    // Winds aloft: the surface report governs near the ground and
    // the pressure-level profile takes over with height, so a
    // jet-stream cruise does not fly in the departure METAR wind.
    // Gust variation above is part of the surface wind and dilutes
    // with the same blend.
    if let Some(aloft) = wind_aloft(variables) {
        let height = variables
            .read(&Reference::new(
                'A',
                "PLANE ALT ABOVE GROUND",
                Some("meters"),
            ))
            .ok()
            .and_then(|value| value.number().ok())
            .filter(|value| value.is_finite() && *value >= 0.0)
            .unwrap_or(0.0);
        let blend = ((height - 150.0) / 650.0).clamp(0.0, 1.0);
        let blend = blend * blend * (3.0 - 2.0 * blend);
        wind = wind * (1.0 - blend) + aloft * blend;
    }
    let reported = variables
        .read(&Reference::new('A', "OPENESP TURBULENCE", Some("number")))
        .ok()
        .and_then(|value| value.number().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    // Inside cloud the air is working: cumulus bumps, a convective
    // core throws the aircraft around. Felt on entry, gone on exit.
    let altitude = variables
        .read(&Reference::new('A', "PLANE ALTITUDE", Some("meters")))
        .ok()
        .and_then(|value| value.number().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0);
    let turbulence = reported.max(in_cloud(variables, altitude) * 0.75);
    if turbulence > 0.0 {
        // Mechanical turbulence fades with height above the surface;
        // a floor remains for convective conditions aloft.
        let height = variables
            .read(&Reference::new(
                'A',
                "PLANE ALT ABOVE GROUND",
                Some("meters"),
            ))
            .ok()
            .and_then(|value| value.number().ok())
            .filter(|value| value.is_finite() && *value >= 0.0)
            .unwrap_or(0.0);
        let scale = turbulence * (1.0 - height / 3000.0).clamp(0.35, 1.0);
        // Vertical and lateral gust amplitudes in m/s. The frequencies
        // are incommensurate so the motion does not visibly repeat.
        let vertical = scale
            * 3.0
            * ((time * 0.53).sin() + 0.6 * (time * 1.31 + 1.7).sin() + 0.3 * (time * 2.9).sin())
            / 1.9;
        let lateral = scale * 2.0 * ((time * 0.37 + 0.9).sin() + 0.5 * (time * 1.13).sin()) / 1.5;
        let radians = direction.to_radians();
        // Lateral axis perpendicular to the mean wind, z is down.
        wind += DVec3::new(lateral * radians.sin(), -lateral * radians.cos(), vertical);
    }
    Ok(wind)
}

/// Pressure-level wind at the aircraft altitude from the
/// OPENESP WIND ALOFT variables, as a NED vector in m/s. Levels are
/// stored lowest first; empty slots have zero altitude.
fn wind_aloft(variables: &mut Variables) -> Option<DVec3> {
    let altitude = variables
        .read(&Reference::new('A', "PLANE ALTITUDE", Some("meters")))
        .ok()
        .and_then(|value| value.number().ok())
        .filter(|value| value.is_finite())?;
    let mut levels = Vec::new();
    for index in 1..=9 {
        let read = |variables: &mut Variables, kind: &str, unit: &str| {
            variables
                .read(&Reference::new(
                    'A',
                    &format!("OPENESP WIND ALOFT {kind}:{index}"),
                    Some(unit),
                ))
                .ok()
                .and_then(|value| value.number().ok())
                .filter(|value| value.is_finite())
        };
        if let (Some(level_altitude), Some(direction), Some(speed)) = (
            read(variables, "ALT", "meters"),
            read(variables, "DIR", "degrees"),
            read(variables, "SPEED", "knots"),
        ) && level_altitude > 0.0
            && speed >= 0.0
        {
            levels.push((level_altitude, vector(direction, speed).ok()?));
        }
    }
    if levels.len() < 2 {
        return None;
    }
    levels.sort_by(|a, b| a.0.total_cmp(&b.0));
    if altitude <= levels[0].0 {
        return Some(levels[0].1);
    }
    if altitude >= levels[levels.len() - 1].0 {
        return Some(levels[levels.len() - 1].1);
    }
    let upper = levels.iter().position(|level| level.0 >= altitude)?;
    let (low, high) = (levels[upper - 1], levels[upper]);
    let fraction = (altitude - low.0) / (high.0 - low.0);
    Some(low.1 + (high.1 - low.1) * fraction)
}

pub fn publish(state: &State, wind: DVec3, variables: &mut Variables) {
    let body = state.orientation.conjugate() * wind;
    for (name, value) in [
        ("AMBIENT WIND X", wind.y),
        ("AMBIENT WIND Y", -wind.z),
        ("AMBIENT WIND Z", wind.x),
        ("AIRCRAFT WIND X", body.y),
        ("AIRCRAFT WIND Y", -body.z),
        ("AIRCRAFT WIND Z", body.x),
    ] {
        variables.set_number(name, "meters per second", value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icing_requires_cold_liquid_moisture_and_deice_removes_it() {
        assert_eq!(structural_ice(0.0, 600.0, -5.0, 0.0, false).unwrap(), 0.0);
        assert_eq!(structural_ice(0.0, 600.0, 5.0, 1.0, false).unwrap(), 0.0);
        assert_eq!(structural_ice(0.0, 600.0, -30.0, 1.0, false).unwrap(), 0.0);
        let ice = structural_ice(0.0, 600.0, -5.0, 1.0, false).unwrap();
        assert!(ice > 0.3);
        assert!(structural_ice(ice, 600.0, -5.0, 1.0, true).unwrap() < ice);
        assert!(structural_ice(ice, 600.0, 10.0, 0.0, false).unwrap() < ice);
        let mut variables = Variables::default();
        variables.set_number("OPENESP CLOUD BASE:1", "meters", 1000.0);
        variables.set_number("OPENESP CLOUD COVER:1", "number", 0.75);
        assert_eq!(icing_moisture(&mut variables, 1200.0, 0.0), 0.75);
        assert_eq!(icing_moisture(&mut variables, 2500.0, 0.0), 0.0);
        variables.set_number("OPENESP PRECIPITATION RAIN", "number", 0.6);
        assert_eq!(icing_moisture(&mut variables, 500.0, 0.0), 0.6);
        // Cumulus depth is 1400 m, so 2000 m is inside, 2500 above.
        assert_eq!(in_cloud(&mut variables, 2000.0), 0.75);
        assert_eq!(in_cloud(&mut variables, 2500.0), 0.0);
        variables.set_number("OPENESP CLOUD CONVECTIVE:1", "number", 1.0);
        assert_eq!(in_cloud(&mut variables, 4000.0), 0.9);
        assert_eq!(in_cloud(&mut variables, 6000.0), 0.0);
    }

    #[test]
    fn precipitation_accumulates_and_drying_restores_grip() {
        let base = esp_physics::ground::Surface {
            elevation: 0.0,
            rolling_resistance: 0.02,
            tyre_friction: 0.8,
        };
        let dry = SurfaceCondition::default();
        let wet = dry.advance(600.0, 1.0, 0.0, 10.0).unwrap();
        let snowy = wet.advance(2400.0, 0.0, 1.0, -5.0).unwrap();
        assert!(wet.wetness > 0.99);
        assert!(snowy.snow > 0.8);
        assert!(snowy.surface(base).tyre_friction < wet.surface(base).tyre_friction);
        assert!(wet.surface(base).tyre_friction < dry.surface(base).tyre_friction);
        let recovered = snowy.advance(20_000.0, 0.0, 0.0, 10.0).unwrap();
        assert!(recovered.surface(base).tyre_friction > 0.79);
        assert!(dry.advance(f64::NAN, 0.0, 0.0, 0.0).is_err());
    }

    #[test]
    fn reported_gust_changes_air_relative_speed_and_returns_to_steady_wind() {
        use crate::flight::Flight;
        use esp_script::Value;
        let mut variables = Variables::default();
        variables.set_number("AMBIENT WIND DIRECTION", "degrees", 0.0);
        variables.set_number("AMBIENT WIND VELOCITY", "knots", 20.0);
        variables.set_number("OPENESP WIND GUST", "knots", 30.0);
        let state = State {
            velocity: DVec3::X * 50.0,
            ..State::default()
        };
        let mut minimum = f64::INFINITY;
        let mut maximum = 0.0f64;
        for step in 0..300 {
            variables.set(
                'E',
                "SIMULATION TIME",
                Some("seconds"),
                Value::Number(f64::from(step) / 10.0),
            );
            Flight::publish(&state, &mut variables).unwrap();
            let airspeed = variables
                .read(&Reference::new(
                    'A',
                    "AIRSPEED TRUE",
                    Some("meters per second"),
                ))
                .unwrap()
                .number()
                .unwrap();
            minimum = minimum.min(airspeed);
            maximum = maximum.max(airspeed);
        }
        assert!(maximum - minimum > 5.0, "gust did not affect airspeed");
        assert!(minimum >= 50.0 + 10.0 * 1852.0 / 3600.0 - 1e-6);
        assert!(maximum <= 50.0 + 30.0 * 1852.0 / 3600.0 + 1e-6);
        variables.set_number("OPENESP WIND GUST", "knots", 20.0);
        assert!((wind(&mut variables).unwrap().length() - 20.0 * 1852.0 / 3600.0).abs() < 1e-9);
    }

    #[test]
    fn nonstandard_weather_updates_instruments_and_barometric_setting() {
        use crate::{flight::Flight, speed_limits::SpeedLimits};
        use esp_script::Value;
        let mut vars = Variables::default();
        vars.set_number("SEA LEVEL PRESSURE", "millibars", 980.0);
        vars.set_number("SEA LEVEL TEMPERATURE", "celsius", 15.0);
        let state = State {
            position: DVec3::new(0.0, 0.0, -2000.0),
            velocity: DVec3::X * 100.0,
            ..State::default()
        };
        let limits =
            SpeedLimits::from_config(&esp_formats::cfg::Config::parse("").unwrap()).unwrap();
        let read = |vars: &mut Variables, name, unit| {
            vars.read(&Reference::new('A', name, Some(unit)))
                .unwrap()
                .number()
                .unwrap()
        };
        Flight::publish(&state, &mut vars).unwrap();
        limits.publish(&state, &mut vars).unwrap();
        assert!(read(&mut vars, "PRESSURE ALTITUDE", "meters") > 2000.0);
        vars.dispatch_event("BAROMETRIC", Value::Number(0.0))
            .unwrap();
        Flight::publish(&state, &mut vars).unwrap();
        limits.publish(&state, &mut vars).unwrap();
        assert!((read(&mut vars, "INDICATED ALTITUDE", "meters") - 2000.0).abs() < 1e-8);
        assert!((read(&mut vars, "KOHLSMAN SETTING MB", "millibars") - 980.0).abs() < 1e-10);
        let cool_pressure = read(&mut vars, "DYNAMIC PRESSURE", "pascals");
        vars.set_number("SEA LEVEL TEMPERATURE", "celsius", 45.0);
        Flight::publish(&state, &mut vars).unwrap();
        limits.publish(&state, &mut vars).unwrap();
        assert!(read(&mut vars, "DYNAMIC PRESSURE", "pascals") < cool_pressure);
        assert!(read(&mut vars, "AMBIENT TEMPERATURE", "celsius") > 30.0);
        vars.set_number("PLANE ALTITUDE", "feet", 18_000.0);
        vars.dispatch_event("BAROMETRIC", Value::Number(0.0))
            .unwrap();
        assert_eq!(read(&mut vars, "KOHLSMAN SETTING MB", "millibars"), 1013.25);
        assert!(Conditions::new(0.0, 15.0).is_err());
        assert!(Conditions::new(1013.25, f64::NAN).is_err());
    }

    #[test]
    fn turbulence_adds_bounded_vertical_and_lateral_gusts() {
        use esp_script::Value;
        let mut variables = Variables::default();
        variables.set_number("AMBIENT WIND DIRECTION", "degrees", 270.0);
        variables.set_number("AMBIENT WIND VELOCITY", "knots", 15.0);
        let sample = |variables: &mut Variables, time: f64| {
            variables.set('E', "SIMULATION TIME", Some("seconds"), Value::Number(time));
            wind(variables).unwrap()
        };
        // No turbulence variable: purely horizontal steady wind.
        for step in 0..50 {
            let w = sample(&mut variables, f64::from(step) * 0.37);
            assert_eq!(w.z, 0.0);
            assert!(w.x.abs() < 1e-9, "lateral gust without turbulence: {w:?}");
        }
        variables.set_number("OPENESP TURBULENCE", "number", 1.0);
        let mut max_vertical = 0.0f64;
        let mut max_lateral = 0.0f64;
        for step in 0..600 {
            let w = sample(&mut variables, f64::from(step) * 0.1);
            assert!(w.z.abs() <= 3.0 + 1e-9, "vertical gust unbounded: {w:?}");
            max_vertical = max_vertical.max(w.z.abs());
            max_lateral = max_lateral.max(w.x.abs());
        }
        assert!(max_vertical > 1.5, "no vertical turbulence: {max_vertical}");
        assert!(max_lateral > 0.8, "no lateral turbulence: {max_lateral}");
        // Turbulence fades with height but does not vanish.
        variables.set_number("PLANE ALT ABOVE GROUND", "meters", 6000.0);
        let mut high = 0.0f64;
        for step in 0..600 {
            high = high.max(sample(&mut variables, f64::from(step) * 0.1).z.abs());
        }
        assert!(high < max_vertical * 0.5 && high > 0.3, "{high}");
    }

    #[test]
    fn winds_aloft_take_over_with_height() {
        let mut variables = Variables::default();
        variables.set_number("AMBIENT WIND DIRECTION", "degrees", 270.0);
        variables.set_number("AMBIENT WIND VELOCITY", "knots", 10.0);
        for (index, altitude, direction, speed) in [
            (1, 800.0, 300.0, 25.0),
            (2, 3000.0, 300.0, 40.0),
            (3, 9000.0, 270.0, 90.0),
        ] {
            variables.set_number(
                &format!("OPENESP WIND ALOFT ALT:{index}"),
                "meters",
                altitude,
            );
            variables.set_number(
                &format!("OPENESP WIND ALOFT DIR:{index}"),
                "degrees",
                direction,
            );
            variables.set_number(&format!("OPENESP WIND ALOFT SPEED:{index}"), "knots", speed);
        }
        let knots = |wind: DVec3| wind.length() * 3600.0 / 1852.0;
        variables.set_number("PLANE ALTITUDE", "meters", 100.0);
        variables.set_number("PLANE ALT ABOVE GROUND", "meters", 0.0);
        assert!((knots(wind(&mut variables).unwrap()) - 10.0).abs() < 0.01);
        // At cruise the profile wind replaces the surface report.
        variables.set_number("PLANE ALTITUDE", "meters", 9000.0);
        variables.set_number("PLANE ALT ABOVE GROUND", "meters", 9000.0);
        let cruise = wind(&mut variables).unwrap();
        assert!((knots(cruise) - 90.0).abs() < 0.01, "{cruise:?}");
        assert!(cruise.y > 40.0, "westerly aloft blows east: {cruise:?}");
        // Halfway up the blend the wind sits between the two.
        variables.set_number("PLANE ALTITUDE", "meters", 9000.0);
        variables.set_number("PLANE ALT ABOVE GROUND", "meters", 475.0);
        let middle = knots(wind(&mut variables).unwrap());
        assert!(middle > 30.0 && middle < 80.0, "{middle}");
        // Without a profile the surface wind holds at any height.
        let mut plain = Variables::default();
        plain.set_number("AMBIENT WIND DIRECTION", "degrees", 270.0);
        plain.set_number("AMBIENT WIND VELOCITY", "knots", 10.0);
        plain.set_number("PLANE ALTITUDE", "meters", 9000.0);
        plain.set_number("PLANE ALT ABOVE GROUND", "meters", 9000.0);
        assert!((knots(wind(&mut plain).unwrap()) - 10.0).abs() < 0.01);
    }

    #[test]
    fn winds_use_meteorological_from_direction_and_body_axes() {
        let north = vector(0.0, 20.0).unwrap();
        assert!((north.x + 20.0 * 1852.0 / 3600.0).abs() < 1e-12);
        let east = vector(90.0, 20.0).unwrap();
        assert!((east.y + 20.0 * 1852.0 / 3600.0).abs() < 1e-12);
        assert!(vector(0.0, -1.0).is_err());
        assert!(vector(f64::NAN, 1.0).is_err());
        let mut variables = Variables::default();
        let state = State {
            orientation: glam::DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2),
            ..State::default()
        };
        publish(&state, north, &mut variables);
        let lateral = variables
            .read(&Reference::new('A', "AIRCRAFT WIND X", Some("knots")))
            .unwrap()
            .number()
            .unwrap();
        assert!((lateral - 20.0).abs() < 1e-10);
    }

    #[test]
    #[ignore = "requires original aircraft and OPENESP_AIRCRAFT_PATHS"]
    fn wind_and_temperature_change_flight_forces() {
        use crate::flight::Flight;
        let paths = std::env::var_os("OPENESP_AIRCRAFT_PATHS").expect("set OPENESP_AIRCRAFT_PATHS");
        let paths: Vec<_> = std::env::split_paths(&paths).collect();
        assert!(!paths.is_empty());
        for path in paths {
            let data = esp_assets::flight::FlightData::load(&path, 0).unwrap();
            let setup = || {
                let mut vars = Variables::default();
                Flight::configure_ground(&mut vars);
                vars.configure_flaps(
                    &esp_formats::cfg::aircraft::flaps(&data.configuration).unwrap(),
                )
                .unwrap();
                for name in [
                    "ELEVATOR DEFLECTION PCT",
                    "AILERON LEFT DEFLECTION PCT",
                    "RUDDER DEFLECTION PCT",
                ] {
                    vars.set_number(name, "percent", 0.0);
                }
                vars
            };
            let mut calm_vars = setup();
            let mut wind_vars = setup();
            wind_vars.set_number("AMBIENT WIND DIRECTION", "degrees", 0.0);
            wind_vars.set_number("AMBIENT WIND VELOCITY", "knots", 30.0);
            let mut calm = Flight::new(&data, 130.0, 1500.0, 0.5, true).unwrap();
            let mut headwind = Flight::new(&data, 130.0, 1500.0, 0.5, true).unwrap();
            Flight::publish(&calm.current, &mut calm_vars).unwrap();
            Flight::publish(&headwind.current, &mut wind_vars).unwrap();
            let read = |vars: &mut Variables, name| {
                vars.read(&Reference::new('A', name, Some("knots")))
                    .unwrap()
                    .number()
                    .unwrap()
            };
            assert!((read(&mut calm_vars, "AIRSPEED TRUE") - 130.0).abs() < 1e-9);
            assert!((read(&mut wind_vars, "AIRSPEED TRUE") - 160.0).abs() < 1e-9);
            assert!((read(&mut wind_vars, "GROUND VELOCITY") - 130.0).abs() < 1e-9);
            for _ in 0..60 {
                calm.advance(1.0 / 60.0, &mut calm_vars).unwrap();
                headwind.advance(1.0 / 60.0, &mut wind_vars).unwrap();
            }
            assert!(
                headwind.current.velocity.z < calm.current.velocity.z,
                "headwind did not increase lift"
            );
            let mut cold_vars = setup();
            let mut hot_vars = setup();
            cold_vars.set_number("SEA LEVEL TEMPERATURE", "celsius", -20.0);
            hot_vars.set_number("SEA LEVEL TEMPERATURE", "celsius", 45.0);
            let mut cold = Flight::new(&data, 130.0, 1500.0, 0.5, true).unwrap();
            let mut hot = Flight::new(&data, 130.0, 1500.0, 0.5, true).unwrap();
            for _ in 0..60 {
                cold.advance(1.0 / 60.0, &mut cold_vars).unwrap();
                hot.advance(1.0 / 60.0, &mut hot_vars).unwrap();
            }
            assert!(
                cold.current.velocity.z < hot.current.velocity.z,
                "denser air did not increase lift"
            );
        }
    }
}
