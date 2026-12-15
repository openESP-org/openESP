//! Read stock airport records from an installed simulator's regional BGLs.
use anyhow::Result;
use esp_formats::bgl::{
    Bgl,
    airport::Airport,
    nav::{Ndb, Vor, Waypoint},
};
use std::path::{Path, PathBuf};

fn stock_files(root: &Path, prefixes: &[&str]) -> Vec<PathBuf> {
    let scenery = root.join("Scenery");
    let Ok(entries) = std::fs::read_dir(&scenery) else {
        return Vec::new();
    };
    let mut regions = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.len() == 4 && name.bytes().all(|byte| byte.is_ascii_digit())
                })
        })
        .collect::<Vec<_>>();
    regions.sort();
    let mut files = Vec::new();
    for region in regions {
        let Ok(entries) = std::fs::read_dir(region.join("scenery")) else {
            continue;
        };
        let mut region_files = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("bgl"))
                    && path.file_name().is_some_and(|name| {
                        let name = name.to_string_lossy().to_ascii_uppercase();
                        prefixes.iter().any(|prefix| name.starts_with(prefix))
                    })
            })
            .collect::<Vec<_>>();
        region_files.sort();
        files.extend(region_files);
    }
    files
}

fn airports_in_file(path: &Path) -> Vec<Airport> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let Ok(bgl) = Bgl::parse(&bytes) else {
        return Vec::new();
    };
    bgl.airports().unwrap_or_default()
}

/// Whether a BGL file can hold airports near a point, from its
/// header bounds alone. Files with no decodable bounds are kept.
fn file_near(path: &Path, kinds: &[u32], latitude: f64, longitude: f64, radius_km: f64) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut prefix = vec![0u8; 8192];
    let Ok(read) = file.read(&mut prefix) else {
        return false;
    };
    prefix.truncate(read);
    match Bgl::probe(&prefix) {
        Ok(Some(probe)) => {
            if !probe.kinds.iter().any(|kind| kinds.contains(kind)) {
                return false;
            }
            match probe.bounds() {
                Some(bounds) => bounds
                    .iter()
                    .any(|bounds| bounds.near(latitude, longitude, radius_km * 1000.0)),
                None => true,
            }
        }
        // Too short a prefix for the section table, or not a BGL:
        // let the full parse decide.
        _ => true,
    }
}

fn distance_km(latitude: f64, longitude: f64, other_lat: f64, other_lon: f64) -> f64 {
    let north = (other_lat - latitude) * 110.57;
    let east = (other_lon - longitude) * 111.32 * latitude.to_radians().cos().abs().max(0.01);
    north.hypot(east)
}

/// Airports within a radius, nearest first. Later candidates win
/// over earlier ones with the same ident, so scenery layers in
/// ascending priority order override the stock record.
pub fn merge_near(
    candidates: Vec<Airport>,
    latitude: f64,
    longitude: f64,
    radius_km: f64,
) -> Vec<Airport> {
    let mut by_ident: std::collections::HashMap<String, Airport> = Default::default();
    for airport in candidates {
        if airport.ident.is_empty()
            || !airport.latitude.is_finite()
            || !airport.longitude.is_finite()
            || distance_km(latitude, longitude, airport.latitude, airport.longitude) > radius_km
        {
            continue;
        }
        by_ident.insert(airport.ident.to_ascii_uppercase(), airport);
    }
    let mut airports: Vec<Airport> = by_ident.into_values().collect();
    airports.sort_by(|a, b| {
        distance_km(latitude, longitude, a.latitude, a.longitude)
            .partial_cmp(&distance_km(latitude, longitude, b.latitude, b.longitude))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.ident.cmp(&b.ident))
    });
    airports
}

/// Airports near a point from the stock APX files under an install
/// root plus extra BGL files (scenery layers, lowest priority
/// first). Unreadable files are skipped.
pub fn near(
    root: Option<&Path>,
    extra_files: &[PathBuf],
    latitude: f64,
    longitude: f64,
    radius_km: f64,
) -> Vec<Airport> {
    let mut candidates = Vec::new();
    if let Some(root) = root {
        for path in stock_files(root, &["APX"]) {
            if file_near(&path, &[3], latitude, longitude, radius_km) {
                candidates.extend(airports_in_file(&path));
            }
        }
    }
    for path in extra_files {
        if file_near(path, &[3], latitude, longitude, radius_km) {
            candidates.extend(airports_in_file(path));
        }
    }
    merge_near(candidates, latitude, longitude, radius_km)
}

/// Airports and navaids within a radius, each list nearest first.
#[derive(Default)]
pub struct NearFacilities {
    pub airports: Vec<Airport>,
    pub vors: Vec<Vor>,
    pub ndbs: Vec<Ndb>,
    pub waypoints: Vec<Waypoint>,
}

fn merge_nav<T>(
    candidates: Vec<T>,
    latitude: f64,
    longitude: f64,
    radius_km: f64,
    key: impl Fn(&T) -> String,
    position: impl Fn(&T) -> (f64, f64),
) -> Vec<T> {
    let mut by_key: std::collections::HashMap<String, T> = Default::default();
    for candidate in candidates {
        let (lat, lon) = position(&candidate);
        if !lat.is_finite()
            || !lon.is_finite()
            || distance_km(latitude, longitude, lat, lon) > radius_km
        {
            continue;
        }
        by_key.insert(key(&candidate), candidate);
    }
    let mut merged: Vec<T> = by_key.into_values().collect();
    merged.sort_by(|a, b| {
        let (a_lat, a_lon) = position(a);
        let (b_lat, b_lon) = position(b);
        distance_km(latitude, longitude, a_lat, a_lon)
            .partial_cmp(&distance_km(latitude, longitude, b_lat, b_lon))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| key(a).cmp(&key(b)))
    });
    merged
}

/// Airports, VOR/ILS, NDB and waypoint facilities near a point
/// from the stock APX, NVX and ATX files under an install root
/// plus extra BGL files (scenery layers, lowest priority first;
/// later records win over earlier ones with the same ident and
/// region). Terminal waypoints come from the merged airports.
/// Unreadable files are skipped.
pub fn facilities_near(
    root: Option<&Path>,
    extra_files: &[PathBuf],
    latitude: f64,
    longitude: f64,
    radius_km: f64,
) -> NearFacilities {
    let mut files = Vec::new();
    if let Some(root) = root {
        files.extend(stock_files(root, &["APX", "NVX", "ATX"]));
    }
    files.extend(extra_files.iter().cloned());
    let (mut airports, mut vors, mut ndbs, mut waypoints) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for path in files {
        if !file_near(
            &path,
            &[3, 0x13, 0x17, 0x22],
            latitude,
            longitude,
            radius_km,
        ) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(bgl) = Bgl::parse(&bytes) else {
            continue;
        };
        airports.extend(bgl.airports().unwrap_or_default());
        vors.extend(bgl.vors().unwrap_or_default());
        ndbs.extend(bgl.ndbs().unwrap_or_default());
        waypoints.extend(bgl.waypoints().unwrap_or_default());
    }
    let airports = merge_near(airports, latitude, longitude, radius_km);
    for airport in &airports {
        waypoints.extend(airport.waypoints.iter().cloned());
    }
    NearFacilities {
        airports,
        vors: merge_nav(
            vors,
            latitude,
            longitude,
            radius_km,
            |vor| {
                format!(
                    "{}|{}|{}",
                    vor.ident.to_ascii_uppercase(),
                    vor.region,
                    vor.kind == 4
                )
            },
            |vor| (vor.latitude, vor.longitude),
        ),
        ndbs: merge_nav(
            ndbs,
            latitude,
            longitude,
            radius_km,
            |ndb| format!("{}|{}", ndb.ident.to_ascii_uppercase(), ndb.region),
            |ndb| (ndb.latitude, ndb.longitude),
        ),
        waypoints: merge_nav(
            waypoints,
            latitude,
            longitude,
            radius_km,
            |waypoint| {
                format!(
                    "{}|{}",
                    waypoint.ident.to_ascii_uppercase(),
                    waypoint.region
                )
            },
            |waypoint| (waypoint.latitude, waypoint.longitude),
        ),
    }
}

pub struct FoundAirport {
    pub path: PathBuf,
    pub airport: Airport,
}

/// Search stock regional APX files for an ICAO identifier, without writing to the installation.
pub fn find(root: &Path, ident: &str) -> Result<Option<FoundAirport>> {
    for path in stock_files(root, &["APX"]) {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(bgl) = Bgl::parse(&bytes) else {
            continue;
        };
        let Ok(airports) = bgl.airports() else {
            continue;
        };
        if let Some(airport) = airports.into_iter().find(|airport| {
            airport.ident.eq_ignore_ascii_case(ident)
                && (!airport.runways.is_empty() || !airport.helipads.is_empty())
        }) {
            return Ok(Some(FoundAirport { path, airport }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn airport(ident: &str, latitude: f64, longitude: f64) -> Airport {
        Airport {
            ident: ident.to_owned(),
            region: String::new(),
            latitude,
            longitude,
            elevation_m: 0.0,
            runways: Vec::new(),
            helipads: Vec::new(),
            taxi_points: Vec::new(),
            taxi_parkings: Vec::new(),
            taxi_paths: Vec::new(),
            aprons: Vec::new(),
            waypoints: Vec::new(),
            delete: None,
            uses_v5_records: false,
        }
    }

    #[test]
    fn merge_near_filters_dedupes_and_sorts() {
        let airports = merge_near(
            vec![
                airport("LTFM", 41.275, 28.751),
                airport("LTAJ", 36.9, 30.79),
                airport("ltfm", 41.28, 28.76),
                airport("EGLL", 51.47, -0.46),
                airport("", 41.0, 29.0),
            ],
            41.0,
            29.0,
            600.0,
        );
        let idents: Vec<&str> = airports.iter().map(|a| a.ident.as_str()).collect();
        assert_eq!(idents, ["ltfm", "LTAJ"]);
        assert_eq!(airports[0].latitude, 41.28);
    }

    #[test]
    fn facilities_near_reads_nav_sections_and_filters_by_range() {
        // Minimal BGL: one NDB section, one record near Istanbul,
        // one far away. Record layout mirrors the formats fixture.
        fn encode(text: &str) -> u32 {
            text.bytes()
                .fold(0, |value, byte| value * 38 + u32::from(byte - b'A') + 12)
        }
        fn ndb(ident: &str, latitude: f64, longitude: f64) -> Vec<u8> {
            let mut body = vec![0u8; 34];
            let put = |body: &mut [u8], offset: usize, value: u32| {
                body[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            };
            put(&mut body, 2, 362_000);
            put(
                &mut body,
                6,
                ((longitude + 180.0) * (805_306_368.0 / 360.0)) as u32,
            );
            put(
                &mut body,
                10,
                ((90.0 - latitude) * (536_870_912.0 / 180.0)) as u32,
            );
            put(&mut body, 26, encode(ident) << 5 | 3);
            put(&mut body, 30, encode("LT"));
            let mut bytes = 0x17u16.to_le_bytes().to_vec();
            bytes.extend(40u32.to_le_bytes());
            bytes.extend(body);
            bytes
        }
        let payload = [ndb("BK", 41.0, 29.0), ndb("FAR", 51.5, -0.5)].concat();
        let mut bytes = vec![0u8; 76 + 16];
        let put = |bytes: &mut [u8], offset: usize, value: u32| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        put(&mut bytes, 0, 0x19920201);
        put(&mut bytes, 4, 56);
        put(&mut bytes, 16, 0x08051803);
        put(&mut bytes, 20, 1);
        put(&mut bytes, 56, 0x17);
        put(&mut bytes, 60, 1);
        put(&mut bytes, 64, 1);
        put(&mut bytes, 68, 76);
        put(&mut bytes, 72, 16);
        put(&mut bytes, 80, 2);
        put(&mut bytes, 84, 92);
        put(&mut bytes, 88, payload.len() as u32);
        bytes.extend(payload);
        let dir = std::env::temp_dir().join("openesp-nav-facilities-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("NVX00000.bgl");
        std::fs::write(&path, bytes).unwrap();
        let found = facilities_near(None, &[path], 41.0, 29.0, 200.0);
        assert_eq!(found.ndbs.len(), 1);
        assert_eq!(found.ndbs[0].ident, "BK");
        assert!(found.vors.is_empty() && found.waypoints.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn near_skips_missing_and_unreadable_files() {
        let root = std::env::temp_dir().join("openesp-nav-near-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Scenery/0602/scenery")).unwrap();
        std::fs::write(root.join("Scenery/0602/scenery/APX00000.bgl"), b"not a bgl").unwrap();
        let airports = near(Some(&root), &[root.join("missing.bgl")], 41.0, 29.0, 200.0);
        assert!(airports.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "requires installed Prepar3D in OPENESP_P3D_ROOT"]
    fn finds_real_stock_airports_by_icao() {
        let root = PathBuf::from(std::env::var_os("OPENESP_P3D_ROOT").unwrap());
        for (ident, latitude, longitude) in [("KLAX", 33.94, -118.40), ("EGLL", 51.47, -0.46)] {
            let found = find(&root, ident).unwrap().unwrap();
            assert_eq!(found.airport.ident, ident);
            assert!((found.airport.latitude - latitude).abs() < 0.1);
            assert!((found.airport.longitude - longitude).abs() < 0.1);
            assert!(!found.airport.runways.is_empty());
        }
    }
}
