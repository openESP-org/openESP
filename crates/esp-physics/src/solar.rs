//! Approximate solar direction from UTC and geographic coordinates.

use anyhow::{Result, ensure};
use glam::DVec3;

/// Direction toward the sun in local north, east, up axes.
///
/// The apparent equatorial coordinates use the US Naval Observatory's
/// approximation, valid to roughly one arcminute near the year 2000.
pub fn direction(latitude: f64, longitude: f64, unix_seconds: f64) -> Result<DVec3> {
    ensure!(
        latitude.is_finite()
            && (-90.0..=90.0).contains(&latitude)
            && longitude.is_finite()
            && (-180.0..=180.0).contains(&longitude)
            && unix_seconds.is_finite(),
        "invalid solar position input"
    );
    let days = unix_seconds / 86_400.0 - 10_957.5;
    let anomaly = (357.529 + 0.98560028 * days).rem_euclid(360.0).to_radians();
    let mean = (280.459 + 0.98564736 * days).rem_euclid(360.0);
    let longitude_sun = (mean + 1.915 * anomaly.sin() + 0.020 * (2.0 * anomaly).sin()).to_radians();
    let obliquity = (23.439 - 0.00000036 * days).to_radians();
    let right_ascension = (obliquity.cos() * longitude_sun.sin()).atan2(longitude_sun.cos());
    let declination = (obliquity.sin() * longitude_sun.sin()).asin();
    let equation = (mean.to_radians() - right_ascension + std::f64::consts::PI)
        .rem_euclid(std::f64::consts::TAU)
        - std::f64::consts::PI;
    let hour_angle =
        (unix_seconds.rem_euclid(86_400.0) / 240.0 + longitude - 180.0).to_radians() + equation;
    Ok(local_direction(latitude, declination, hour_angle))
}

fn local_direction(latitude_deg: f64, declination: f64, hour_angle: f64) -> DVec3 {
    let latitude = latitude_deg.to_radians();
    DVec3::new(
        latitude.cos() * declination.sin() - latitude.sin() * declination.cos() * hour_angle.cos(),
        -declination.cos() * hour_angle.sin(),
        latitude.sin() * declination.sin() + latitude.cos() * declination.cos() * hour_angle.cos(),
    )
}

/// Direction toward the moon in local north, east, up axes, and the
/// illuminated fraction of its disc.
///
/// Low-precision lunar position (mean longitude, anomaly and argument
/// of latitude with the largest periodic term), good to a fraction of
/// a degree: enough for a disc in the sky, not for occultations.
pub fn moon(latitude: f64, longitude: f64, unix_seconds: f64) -> Result<(DVec3, f64)> {
    ensure!(
        latitude.is_finite()
            && (-90.0..=90.0).contains(&latitude)
            && longitude.is_finite()
            && (-180.0..=180.0).contains(&longitude)
            && unix_seconds.is_finite(),
        "invalid lunar position input"
    );
    let days = unix_seconds / 86_400.0 - 10_957.5;
    let mean_longitude = (218.316 + 13.176_396 * days).rem_euclid(360.0).to_radians();
    let anomaly = (134.963 + 13.064_993 * days).rem_euclid(360.0).to_radians();
    let argument = (93.272 + 13.229_350 * days).rem_euclid(360.0).to_radians();
    let ecliptic_longitude = mean_longitude + 6.289_f64.to_radians() * anomaly.sin();
    let ecliptic_latitude = 5.128_f64.to_radians() * argument.sin();
    let obliquity = (23.439 - 0.00000036 * days).to_radians();
    let right_ascension = (obliquity.cos() * ecliptic_latitude.cos() * ecliptic_longitude.sin()
        - obliquity.sin() * ecliptic_latitude.sin())
    .atan2(ecliptic_latitude.cos() * ecliptic_longitude.cos());
    let declination = (obliquity.sin() * ecliptic_latitude.cos() * ecliptic_longitude.sin()
        + obliquity.cos() * ecliptic_latitude.sin())
    .asin();
    // Greenwich sidereal time, then local hour angle.
    let sidereal = (280.460_618_37 + 360.985_647_366_29 * days)
        .rem_euclid(360.0)
        .to_radians();
    let hour_angle = sidereal + longitude.to_radians() - right_ascension;
    let direction = local_direction(latitude, declination, hour_angle);
    // Illumination from elongation against the sun.
    let sun = direction_sun_equatorial(days);
    let moon_equatorial = DVec3::new(
        declination.cos() * right_ascension.cos(),
        declination.cos() * right_ascension.sin(),
        declination.sin(),
    );
    let illumination = (1.0 - sun.dot(moon_equatorial)) / 2.0;
    Ok((direction, illumination.clamp(0.0, 1.0)))
}

fn direction_sun_equatorial(days: f64) -> DVec3 {
    let anomaly = (357.529 + 0.98560028 * days).rem_euclid(360.0).to_radians();
    let mean = (280.459 + 0.98564736 * days).rem_euclid(360.0);
    let longitude_sun = (mean + 1.915 * anomaly.sin() + 0.020 * (2.0 * anomaly).sin()).to_radians();
    let obliquity = (23.439 - 0.00000036 * days).to_radians();
    let right_ascension = (obliquity.cos() * longitude_sun.sin()).atan2(longitude_sun.cos());
    let declination = (obliquity.sin() * longitude_sun.sin()).asin();
    DVec3::new(
        declination.cos() * right_ascension.cos(),
        declination.cos() * right_ascension.sin(),
        declination.sin(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_tracks_time_longitude_and_seasons() {
        let equinox = 1_710_936_000.0;
        let noon = direction(0.0, 0.0, equinox).unwrap();
        assert!(noon.z > 0.999 && (noon.length() - 1.0).abs() < 1e-12);
        let morning = direction(0.0, 0.0, equinox - 6.0 * 3600.0).unwrap();
        assert!(morning.y > 0.99 && morning.z.abs() < 0.05);
        let shifted = direction(0.0, 90.0, equinox - 6.0 * 3600.0).unwrap();
        assert!(shifted.abs_diff_eq(noon, 0.002));
        let summer = direction(51.5, 0.0, 1_718_971_200.0)
            .unwrap()
            .z
            .asin()
            .to_degrees();
        let winter = direction(51.5, 0.0, 1_734_782_400.0)
            .unwrap()
            .z
            .asin()
            .to_degrees();
        assert!((summer - 61.9).abs() < 0.3);
        assert!((winter - 15.1).abs() < 0.3);
        assert!(direction(f64::NAN, 0.0, equinox).is_err());
    }

    #[test]
    fn moon_phase_tracks_known_full_and_new_moons() {
        // Full moon 2024-01-25 17:54 UTC, new moon 2024-02-09 22:59 UTC.
        let (direction, full) = moon(51.5, 0.0, 1_706_203_640.0).unwrap();
        assert!((direction.length() - 1.0).abs() < 1e-9);
        assert!(full > 0.95, "full moon illumination {full}");
        let (_, new) = moon(51.5, 0.0, 1_707_516_340.0).unwrap();
        assert!(new < 0.05, "new moon illumination {new}");
        assert!(moon(f64::NAN, 0.0, 0.0).is_err());
    }
}
