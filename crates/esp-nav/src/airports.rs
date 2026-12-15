//! Read stock airport records from an installed simulator's regional BGLs.
use anyhow::{Context, Result};
use esp_formats::bgl::{Bgl, airport::Airport};
use std::path::{Path, PathBuf};

fn stock_apx_files(root: &Path) -> Vec<PathBuf> {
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
                        name.to_string_lossy()
                            .to_ascii_uppercase()
                            .starts_with("APX")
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
fn file_near(path: &Path, latitude: f64, longitude: f64, radius_km: f64) -> bool {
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
            if !probe.kinds.contains(&3) {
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

fn distance_km(latitude: f64, longitude: f64, airport: &Airport) -> f64 {
    let north = (airport.latitude - latitude) * 110.57;
    let east = (airport.longitude - longitude)
        * 111.32
        * latitude.to_radians().cos().abs().max(0.01);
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
            || distance_km(latitude, longitude, &airport) > radius_km
        {
            continue;
        }
        by_ident.insert(airport.ident.to_ascii_uppercase(), airport);
    }
    let mut airports: Vec<Airport> = by_ident.into_values().collect();
    airports.sort_by(|a, b| {
        distance_km(latitude, longitude, a)
            .partial_cmp(&distance_km(latitude, longitude, b))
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
        for path in stock_apx_files(root) {
            if file_near(&path, latitude, longitude, radius_km) {
                candidates.extend(airports_in_file(&path));
            }
        }
    }
    for path in extra_files {
        if file_near(path, latitude, longitude, radius_km) {
            candidates.extend(airports_in_file(path));
        }
    }
    merge_near(candidates, latitude, longitude, radius_km)
}

pub struct FoundAirport {
    pub path: PathBuf,
    pub airport: Airport,
}

/// Search stock regional APX files for an ICAO identifier, without writing to the installation.
pub fn find(root: &Path, ident: &str) -> Result<Option<FoundAirport>> {
    let scenery = root.join("Scenery");
    let mut regions = std::fs::read_dir(&scenery)
        .with_context(|| format!("reading {}", scenery.display()))?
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
    for region in regions {
        let directory = region.join("scenery");
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        let mut files = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("bgl"))
                    && path.file_name().is_some_and(|name| {
                        name.to_string_lossy()
                            .to_ascii_uppercase()
                            .starts_with("APX")
                    })
            })
            .collect::<Vec<_>>();
        files.sort();
        for path in files {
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
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn airport(ident: &str, latitude: f64, longitude: f64) -> Airport {
        Airport {
            ident: ident.to_owned(),
            latitude,
            longitude,
            elevation_m: 0.0,
            runways: Vec::new(),
            helipads: Vec::new(),
            taxi_points: Vec::new(),
            taxi_parkings: Vec::new(),
            taxi_paths: Vec::new(),
            aprons: Vec::new(),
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
