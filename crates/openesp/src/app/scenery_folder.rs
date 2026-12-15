use anyhow::{Context, Result, ensure};
use esp_formats::bgl::{
    Bgl,
    airport::{Airport, DeleteAirport},
    qmid::Bounds,
};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

use crate::cli::Arguments;

struct Discovery {
    airport: PathBuf,
    merged: Airport,
    objects: Vec<PathBuf>,
}

pub(super) fn configure(arguments: &mut Arguments) -> Result<()> {
    let Some(folder) = arguments.scenery.as_deref() else {
        return Ok(());
    };
    let discovery = discover(folder, arguments.airport.as_deref())?;
    arguments.scenery_bgl = Some(discovery.airport);
    arguments.airport = Some(discovery.merged.ident.clone());
    arguments.latitude = discovery.merged.latitude;
    arguments.longitude = discovery.merged.longitude;
    arguments.scenery_airport = Some(discovery.merged);
    if let Some(first) = discovery.objects.first() {
        arguments.scenery_objects = Some(first.clone());
        arguments.scenery_library = discovery.objects.iter().skip(1).cloned().collect();
        arguments.scenery_layers = vec![discovery.objects];
    }
    Ok(())
}

pub(super) struct FolderScan {
    pub(super) directory: PathBuf,
    pub(super) files: usize,
    pub(super) airports: Vec<(PathBuf, Airport)>,
    pub(super) objects: Vec<ObjectFile>,
}

/// A BGL that can contribute placements, exclusions or library models.
/// Bounds come from the header QMIDs when the file declares them.
pub(super) struct ObjectFile {
    pub(super) path: PathBuf,
    bounds: Option<Vec<Bounds>>,
    library: bool,
}

impl ObjectFile {
    /// Whether this file can affect scenery near a point. Library files are
    /// always kept: their models may be referenced from anywhere, and the
    /// object loader only decodes models a retained placement needs.
    pub(super) fn near(&self, latitude: f64, longitude: f64) -> bool {
        self.library
            || self.bounds.as_ref().is_none_or(|bounds| {
                bounds
                    .iter()
                    .any(|bounds| bounds.near(latitude, longitude, crate::scenery::OBJECT_RADIUS_M))
            })
    }
}

/// Scan one add-on folder (or its `Scenery` directory) for airport and
/// object/library BGLs. In strict mode a bad BGL fails the scan; otherwise
/// it is reported and skipped so one broken file cannot hide the rest.
pub(super) fn scan(folder: &Path, strict: bool) -> Result<FolderScan> {
    ensure!(
        folder.is_dir(),
        "scenery folder {} does not exist",
        folder.display()
    );
    let directory = esp_assets::resolve_path(folder, "scenery")
        .ok()
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| folder.to_path_buf());
    let mut files = Vec::new();
    for entry in
        std::fs::read_dir(&directory).with_context(|| format!("reading {}", directory.display()))?
    {
        let path = entry?.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("bgl"))
        {
            files.push(path);
        }
    }
    files.sort();
    let mut scan = FolderScan {
        directory,
        files: files.len(),
        airports: Vec::new(),
        objects: Vec::new(),
    };
    for path in files {
        match scan_file(&path) {
            Ok((airports, objects)) => {
                scan.airports
                    .extend(airports.into_iter().map(|airport| (path.clone(), airport)));
                if let Some(objects) = objects {
                    scan.objects.push(objects);
                }
            }
            Err(error) if strict => return Err(error),
            Err(error) => eprintln!("scenery: skipping {}: {error:#}", path.display()),
        }
    }
    Ok(scan)
}

/// Read only the header and section table of a BGL file. Files without
/// airport, placement, exclusion or library sections need no further
/// reading, and placement files are not parsed until the selected airport
/// is known and distant ones can be culled by their header bounds.
fn probe_file(path: &Path) -> Result<esp_formats::bgl::Probe> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = file
            .read(&mut chunk)
            .with_context(|| format!("reading {}", path.display()))?;
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(probe) =
            Bgl::probe(&bytes).with_context(|| format!("parsing {}", path.display()))?
        {
            return Ok(probe);
        }
        if read == 0 {
            // Too short for its own section table: report the parse error.
            Bgl::parse(&bytes).with_context(|| format!("parsing {}", path.display()))?;
            unreachable!("a BGL too short to probe cannot parse");
        }
    }
}

fn scan_file(path: &Path) -> Result<(Vec<Airport>, Option<ObjectFile>)> {
    let probe = probe_file(path)?;
    let has = |kind: u32| probe.kinds.contains(&kind);
    let objects = (has(0x25) || has(0x2b) || has(0x2e)).then(|| ObjectFile {
        path: path.to_path_buf(),
        bounds: probe.bounds(),
        library: has(0x2b),
    });
    if !has(3) {
        return Ok((Vec::new(), objects));
    }
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let bgl = Bgl::parse(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    let airports = bgl
        .airports()
        .with_context(|| format!("decoding airports in {}", path.display()))?;
    Ok((airports, objects))
}

/// Merge definitions of one airport across scenery layers, highest
/// priority first. Each layer holds every record for the airport in that
/// layer. A layer's delete record removes parts of lower layers only;
/// parts no layer deletes are combined, as in FSX.
pub(super) fn merge_airports(layers: &[Vec<Airport>]) -> Option<Airport> {
    let first = layers.iter().find_map(|layer| layer.first())?;
    let mut merged = Airport {
        ident: first.ident.clone(),
        latitude: first.latitude,
        longitude: first.longitude,
        elevation_m: first.elevation_m,
        runways: Vec::new(),
        helipads: Vec::new(),
        taxi_points: Vec::new(),
        taxi_parkings: Vec::new(),
        taxi_paths: Vec::new(),
        aprons: Vec::new(),
        delete: None,
    };
    let mut deleted = DeleteAirport::default();
    for layer in layers {
        for airport in layer {
            for runway in &airport.runways {
                let duplicate = merged.runways.iter().any(|kept| {
                    kept.primary_number == runway.primary_number
                        && kept.primary_designator == runway.primary_designator
                });
                if !duplicate && !deleted.deletes_runway(runway) {
                    merged.runways.push(runway.clone());
                }
            }
            if !deleted.all_helipads() {
                for pad in &airport.helipads {
                    if !merged.helipads.contains(pad) {
                        merged.helipads.push(pad.clone());
                    }
                }
            }
            if !deleted.all_aprons() {
                for apron in &airport.aprons {
                    if !merged.aprons.contains(apron) {
                        merged.aprons.push(apron.clone());
                    }
                }
            }
            if !deleted.all_taxiways() {
                let points = merged.taxi_points.len();
                let parkings = merged.taxi_parkings.len();
                merged
                    .taxi_points
                    .extend(airport.taxi_points.iter().cloned());
                merged
                    .taxi_parkings
                    .extend(airport.taxi_parkings.iter().cloned());
                for path in &airport.taxi_paths {
                    let end_offset = match path.kind {
                        1 => points,
                        3 => parkings,
                        _ => 0,
                    };
                    let (Some(start), Some(end)) = (
                        u16::try_from(points + usize::from(path.start)).ok(),
                        u16::try_from(end_offset + usize::from(path.end)).ok(),
                    ) else {
                        continue;
                    };
                    let mut path = path.clone();
                    path.start = start;
                    path.end = end;
                    merged.taxi_paths.push(path);
                }
            }
        }
        for airport in layer {
            if let Some(delete) = &airport.delete {
                deleted.flags |= delete.flags;
                deleted.runways.extend(delete.runways.iter().cloned());
            }
        }
    }
    Some(merged)
}

fn discover(folder: &Path, ident: Option<&str>) -> Result<Discovery> {
    let scan = scan(folder, true)?;
    ensure!(
        scan.files > 0,
        "no BGL files found in {}",
        scan.directory.display()
    );
    let mut idents: Vec<String> = Vec::new();
    for (_, airport) in &scan.airports {
        if ident.is_none_or(|ident| airport.ident.eq_ignore_ascii_case(ident))
            && !idents
                .iter()
                .any(|seen| seen.eq_ignore_ascii_case(&airport.ident))
        {
            idents.push(airport.ident.clone());
        }
    }
    let selected = idents.iter().find_map(|ident| {
        let records: Vec<Airport> = scan
            .airports
            .iter()
            .filter(|(_, airport)| airport.ident.eq_ignore_ascii_case(ident))
            .map(|(_, airport)| airport.clone())
            .collect();
        let merged = merge_airports(&[records])?;
        (!merged.runways.is_empty() || !merged.helipads.is_empty()).then_some(merged)
    });
    let merged = selected.with_context(|| {
        format!(
            "airport {} not found in {}",
            ident.unwrap_or("with runways or helipads"),
            scan.directory.display()
        )
    })?;
    let airport_path = scan
        .airports
        .iter()
        .find(|(_, airport)| airport.ident.eq_ignore_ascii_case(&merged.ident))
        .map(|(path, _)| path.clone())
        .expect("merged airport came from the scan");
    let objects: Vec<PathBuf> = scan
        .objects
        .iter()
        .filter(|file| file.near(merged.latitude, merged.longitude))
        .map(|file| file.path.clone())
        .collect();
    eprintln!(
        "scenery: discovered {} at {}, {} object/library BGLs",
        merged.ident,
        airport_path.display(),
        objects.len()
    );
    Ok(Discovery {
        airport: airport_path,
        merged,
        objects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn folder_source_accepts_airport_and_excludes_explicit_files() {
        let base = [
            "openesp",
            "--aircraft",
            "test",
            "--scenery",
            "addon",
            "--airport",
            "LTFO",
        ];
        assert!(Arguments::try_parse_from(base).is_ok());
        let mut both = base.to_vec();
        both.extend(["--scenery-bgl", "airport.bgl"]);
        assert!(Arguments::try_parse_from(both).is_err());
        assert!(
            Arguments::try_parse_from(["openesp", "--aircraft", "test", "--airport", "LTFO"])
                .is_ok()
        );
        let empty = tempfile::tempdir().unwrap();
        assert!(discover(empty.path(), None).is_err());
    }

    fn airport(runways: &[u8], delete: Option<DeleteAirport>) -> Airport {
        use esp_formats::bgl::airport::{Apron, Helipad, Runway, TaxiParking, TaxiPath, TaxiPoint};
        Airport {
            ident: "TEST".into(),
            latitude: 0.0,
            longitude: 0.0,
            elevation_m: 0.0,
            runways: runways
                .iter()
                .map(|number| Runway {
                    primary_number: *number,
                    primary_designator: 0,
                    secondary_number: number + 18,
                    secondary_designator: 0,
                    surface: 0,
                    latitude: 0.0,
                    longitude: 0.0,
                    elevation_m: 0.0,
                    length_m: 3000.0,
                    width_m: 45.0,
                    heading_deg: 90.0,
                })
                .collect(),
            helipads: vec![Helipad {
                surface: 0,
                kind: 1,
                transparent: false,
                closed: false,
                latitude: 0.0,
                longitude: 0.0,
                elevation_m: 0.0,
                length_m: 30.0,
                width_m: 20.0,
                heading_deg: 0.0,
            }],
            taxi_points: vec![TaxiPoint {
                latitude: 0.0,
                longitude: 0.0,
                kind: 1,
            }],
            taxi_parkings: vec![TaxiParking {
                latitude: 0.0,
                longitude: 0.0,
                heading_deg: 0.0,
            }],
            taxi_paths: vec![TaxiPath {
                start: 0,
                end: 0,
                kind: 3,
                surface: 0,
                width_m: 20.0,
                draw_surface: true,
                centerline: false,
            }],
            aprons: vec![Apron {
                surface: 0,
                draw_surface: true,
                vertices: vec![(0.0, 0.0)],
                indices: vec![],
            }],
            delete,
        }
    }

    #[test]
    fn merge_applies_delete_records_to_lower_layers_only() {
        use esp_formats::bgl::airport::DeletedRunway;
        let delete = DeleteAirport {
            flags: 1 << 2,
            runways: vec![DeletedRunway {
                surface: 0,
                primary_number: 18,
                secondary_number: 36,
                primary_designator: 0,
                secondary_designator: 0,
            }],
        };
        let mut low = airport(&[9, 18], None);
        low.aprons[0].vertices = vec![(1.0, 1.0)];
        let merged = merge_airports(&[vec![airport(&[9], Some(delete))], vec![low]]).unwrap();
        // Runway 18 is deleted, 09 is the higher definition, aprons are
        // deleted below so only the higher apron remains.
        assert_eq!(merged.runways.len(), 1);
        assert_eq!(merged.aprons.len(), 1);
        assert_eq!(merged.helipads.len(), 1);
        // Taxi data from both layers combines with offset indices.
        assert_eq!(merged.taxi_points.len(), 2);
        assert_eq!(merged.taxi_parkings.len(), 2);
        assert_eq!(merged.taxi_paths.len(), 2);
        assert_eq!(
            (merged.taxi_paths[1].start, merged.taxi_paths[1].end),
            (1, 1)
        );

        let delete_all = DeleteAirport {
            flags: (1 << 5) | (1 << 4),
            runways: vec![],
        };
        let mut delete_only = airport(&[], Some(delete_all.clone()));
        delete_only.helipads.clear();
        let merged = merge_airports(&[vec![delete_only], vec![airport(&[9], None)]]).unwrap();
        assert!(merged.runways.is_empty() && merged.helipads.is_empty());

        // A delete record does not remove its own layer.
        let merged =
            merge_airports(&[vec![airport(&[9], None), airport(&[], Some(delete_all))]]).unwrap();
        assert_eq!(merged.runways.len(), 1);
    }

    #[test]
    #[ignore = "requires LTFO in OPENESP_SCENERY_FOLDER and Prepar3D in OPENESP_P3D_ROOT"]
    fn discovers_real_addon_and_supports_direct_scenery_directory() {
        let folder = PathBuf::from(std::env::var_os("OPENESP_SCENERY_FOLDER").unwrap());
        let package = discover(&folder, Some("ltfo")).unwrap();
        let direct = discover(&folder.join("Scenery"), Some("LTFO")).unwrap();
        assert_eq!(package.airport, direct.airport);
        assert_eq!(package.objects, direct.objects);
        assert!(package.objects.len() > 10);
        assert!(
            package.objects.iter().any(|path| path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains("GP"))
        );
        assert!(discover(&folder, Some("ZZZZ")).is_err());
        let mut args = Arguments::parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--scenery",
            folder.to_str().unwrap(),
            "--airport",
            "LTFO",
        ]);
        configure(&mut args).unwrap();
        assert_eq!(args.airport.as_deref(), Some("LTFO"));
        assert!(args.scenery_objects.is_some());
        assert!(args.latitude.abs() > 1.0 && args.longitude.abs() > 1.0);
        let models = crate::scenery::objects(
            &args.scenery_layers,
            None,
            args.latitude,
            args.longitude,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(models.len() >= 448);
        let root =
            PathBuf::from(std::env::var_os("OPENESP_P3D_ROOT").expect("set OPENESP_P3D_ROOT"));
        let scene = crate::scenery::airport(
            args.scenery_bgl.as_deref().unwrap(),
            args.airport.as_deref(),
            args.latitude,
            args.longitude,
        )
        .unwrap();
        let elevation =
            esp_terrain::elevation::Terrain::load(&root, args.latitude, args.longitude, 45_000.0)
                .unwrap();
        let mesh = std::sync::Arc::new(
            esp_terrain::mesh::Mesh::build(
                &elevation,
                args.latitude,
                args.longitude,
                30_000.0,
                256,
                scene.elevation_m,
            )
            .unwrap(),
        );
        let ground = super::super::terrain::ground(mesh, &scene);
        let grounded = crate::scenery::objects(
            &args.scenery_layers,
            None,
            args.latitude,
            args.longitude,
            Some(&ground),
            Some(scene.elevation_m),
            None,
        )
        .unwrap();
        let with_global = crate::scenery::objects(
            &args.scenery_layers,
            None,
            args.latitude,
            args.longitude,
            Some(&ground),
            Some(scene.elevation_m),
            Some(&root),
        )
        .unwrap();
        eprintln!(
            "LTFO: {} add-on objects, {} with global libraries",
            grounded.len(),
            with_global.len()
        );
        assert!(
            with_global.len() > grounded.len(),
            "LTFO global library references were not resolved"
        );
        assert_eq!(models.len(), grounded.len());
        assert!(models.iter().zip(&grounded).any(|(before, after)| {
            (before.transform.w_axis.y - after.transform.w_axis.y).abs() > 0.5
        }));
    }
}
