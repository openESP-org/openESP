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

use super::scenery_cache::{AirportSummary, Index, ObjectEntry, Stamp};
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
    let mut index = Index::open_default();
    let result = discover(
        folder,
        arguments.airport.as_deref(),
        arguments.scenery_radius_km * 1000.0,
        &mut index,
    );
    index.save();
    index.report();
    let discovery = result?;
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
    pub(super) airports: Vec<(PathBuf, AirportSummary)>,
    pub(super) objects: Vec<ObjectFile>,
}

/// A BGL that can contribute placements, exclusions or library models.
/// Bounds come from the header QMIDs when the file declares them.
#[derive(Clone)]
pub(super) struct ObjectFile {
    pub(super) path: PathBuf,
    bounds: Option<Vec<Bounds>>,
    library: bool,
}

impl ObjectFile {
    fn entry(&self) -> ObjectEntry {
        ObjectEntry {
            bounds: self.bounds.clone(),
            library: self.library,
        }
    }

    fn from_entry(path: PathBuf, entry: ObjectEntry) -> Self {
        Self {
            path,
            bounds: entry.bounds,
            library: entry.library,
        }
    }
}

impl ObjectFile {
    /// Whether this file can affect scenery near a point. Library files are
    /// always kept: their models may be referenced from anywhere, and the
    /// object loader only decodes models a retained placement needs.
    pub(super) fn near(&self, latitude: f64, longitude: f64, radius_m: f64) -> bool {
        self.library
            || self.bounds.as_ref().is_none_or(|bounds| {
                bounds
                    .iter()
                    .any(|bounds| bounds.near(latitude, longitude, radius_m))
            })
    }
}

/// Scan one add-on folder (or its `Scenery` directory) for airport and
/// object/library BGLs. Files unchanged since the last scan come from
/// the persistent index instead of being read again. In strict mode a
/// bad BGL fails the scan; otherwise it is reported and skipped so one
/// broken file cannot hide the rest. Bad files are not indexed, so they
/// are retried (and reported) on every scan.
pub(super) fn scan(folder: &Path, strict: bool, index: &mut Index) -> Result<FolderScan> {
    ensure!(
        folder.is_dir(),
        "scenery folder {} does not exist",
        folder.display()
    );
    let directory = esp_assets::resolve_path(folder, "scenery")
        .ok()
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| folder.to_path_buf());
    // MSFS Community scenery nests BGLs below scenery/global/<name>
    // and scenery/world/<name>, so the scan recurses a few levels.
    // Symlinked directories are not followed, which keeps cycles out.
    let mut files = Vec::new();
    let mut pending = vec![(directory.clone(), 0usize)];
    while let Some((current, depth)) = pending.pop() {
        for entry in
            std::fs::read_dir(&current).with_context(|| format!("reading {}", current.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type().ok();
            if depth < 4 && kind.is_some_and(|kind| kind.is_dir()) {
                pending.push((path, depth + 1));
                continue;
            }
            let is_file = kind
                .map(|kind| kind.is_file() || (kind.is_symlink() && path.is_file()))
                .unwrap_or_else(|| path.is_file());
            if is_file
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("bgl"))
            {
                let stamp = if index.enabled() {
                    entry.metadata().ok().and_then(|m| Stamp::from_metadata(&m))
                } else {
                    None
                };
                files.push((path, stamp));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut scan = FolderScan {
        directory,
        files: files.len(),
        airports: Vec::new(),
        objects: Vec::new(),
    };
    let mut seen = std::collections::HashSet::new();
    for (path, stamp) in files {
        let key = if index.enabled() {
            let key = Index::key(&path);
            seen.insert(key.clone());
            Some(key)
        } else {
            None
        };
        if let Some(key) = &key
            && let Some((airports, object)) = index.lookup(key, stamp)
        {
            scan.airports
                .extend(airports.into_iter().map(|airport| (path.clone(), airport)));
            if let Some(object) = object {
                scan.objects.push(ObjectFile::from_entry(path, object));
            }
            continue;
        }
        match scan_file(&path) {
            Ok((airports, objects)) => {
                let summaries: Vec<AirportSummary> =
                    airports.iter().map(AirportSummary::from_airport).collect();
                if let Some(key) = key {
                    index.insert(
                        key,
                        stamp,
                        summaries.clone(),
                        objects.as_ref().map(ObjectFile::entry),
                    );
                }
                scan.airports
                    .extend(summaries.into_iter().map(|airport| (path.clone(), airport)));
                if let Some(objects) = objects {
                    scan.objects.push(objects);
                }
            }
            // An unsupported header (FS9 ground BGL and friends)
            // skips one file with a warning even in strict mode;
            // other errors still fail a strict scan.
            Err(error)
                if error.chain().any(|cause| {
                    matches!(
                        cause.downcast_ref::<esp_formats::bgl::Error>(),
                        Some(esp_formats::bgl::Error::Header)
                    )
                }) =>
            {
                eprintln!(
                    "scenery: skipping {}: unsupported BGL header",
                    path.display()
                )
            }
            Err(error) if strict => return Err(error),
            Err(error) => eprintln!("scenery: skipping {}: {error:#}", path.display()),
        }
    }
    if index.enabled() {
        index.retain_directory(&scan.directory, &seen);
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

/// Full records for one airport in a scanned folder, parsed on demand:
/// scans and the index only carry summaries, so geometry is read only
/// for the airport being selected.
pub(super) fn layer_airports(scan: &FolderScan, ident: &str) -> Result<Vec<Airport>> {
    let mut records = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (path, airport) in &scan.airports {
        if airport.ident().eq_ignore_ascii_case(ident) && seen.insert(path.clone()) {
            let (airports, _) = scan_file(path)?;
            records.extend(
                airports
                    .into_iter()
                    .filter(|airport| airport.ident.eq_ignore_ascii_case(ident)),
            );
        }
    }
    Ok(records)
}

/// Merge definitions of one airport across scenery layers, highest
/// priority first. Each layer holds every record for the airport in that
/// layer. A layer's delete record removes parts of lower layers only;
/// parts no layer deletes are combined, as in FSX.
pub(super) fn merge_airports(layers: &[Vec<Airport>]) -> Option<Airport> {
    let first = layers.iter().find_map(|layer| layer.first())?;
    let mut merged = Airport {
        ident: first.ident.clone(),
        region: first.region.clone(),
        latitude: first.latitude,
        longitude: first.longitude,
        elevation_m: first.elevation_m,
        runways: Vec::new(),
        helipads: Vec::new(),
        taxi_points: Vec::new(),
        taxi_parkings: Vec::new(),
        taxi_paths: Vec::new(),
        aprons: Vec::new(),
        waypoints: Vec::new(),
        delete: None,
        uses_v5_records: layers.iter().flatten().any(|a| a.uses_v5_records),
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

fn discover(
    folder: &Path,
    ident: Option<&str>,
    radius_m: f64,
    index: &mut Index,
) -> Result<Discovery> {
    let scan = scan(folder, true, index)?;
    ensure!(
        scan.files > 0,
        "no BGL files found in {}",
        scan.directory.display()
    );
    let mut idents: Vec<String> = Vec::new();
    for (_, airport) in &scan.airports {
        if ident.is_none_or(|ident| airport.ident().eq_ignore_ascii_case(ident))
            && !idents
                .iter()
                .any(|seen| seen.eq_ignore_ascii_case(airport.ident()))
        {
            idents.push(airport.ident().to_owned());
        }
    }
    let mut selected = None;
    for ident in &idents {
        let records = layer_airports(&scan, ident)?;
        if let Some(merged) = merge_airports(&[records])
            && (!merged.runways.is_empty() || !merged.helipads.is_empty())
        {
            selected = Some(merged);
            break;
        }
    }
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
        .find(|(_, airport)| airport.ident().eq_ignore_ascii_case(&merged.ident))
        .map(|(path, _)| path.clone())
        .expect("merged airport came from the scan");
    let objects: Vec<PathBuf> = scan
        .objects
        .iter()
        .filter(|file| file.near(merged.latitude, merged.longitude, radius_m))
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
        assert!(discover(empty.path(), None, 50_000.0, &mut Index::disabled()).is_err());
    }

    fn write_bgl(path: &Path, kind: u32, records: &[u8]) {
        let mut bytes = vec![0u8; 92];
        let put = |bytes: &mut [u8], offset: usize, value: u32| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        put(&mut bytes, 0, 0x19920201);
        put(&mut bytes, 4, 56);
        put(&mut bytes, 16, 0x08051803);
        put(&mut bytes, 20, 1);
        put(&mut bytes, 56, kind);
        put(&mut bytes, 60, 1);
        put(&mut bytes, 64, 1);
        put(&mut bytes, 68, 76);
        put(&mut bytes, 72, 16);
        put(&mut bytes, 76, 0x1234);
        put(&mut bytes, 80, 1);
        put(&mut bytes, 84, 92);
        put(&mut bytes, 88, records.len() as u32);
        bytes.extend(records);
        std::fs::write(path, bytes).unwrap();
    }

    fn airport_record(ident: &str) -> Vec<u8> {
        let mut code = 0u32;
        for byte in ident.bytes() {
            code = code * 38 + u32::from(byte - b'A') + 12;
        }
        let mut body = vec![0u8; 50];
        body[34..38].copy_from_slice(&(code << 5).to_le_bytes());
        let mut runway = vec![0u8; 38];
        runway[2..6].copy_from_slice(&[9, 0, 27, 0]);
        runway[26..30].copy_from_slice(&3000f32.to_le_bytes());
        runway[30..34].copy_from_slice(&45f32.to_le_bytes());
        runway[34..38].copy_from_slice(&90f32.to_le_bytes());
        let mut record = Vec::new();
        record.extend(0x003cu16.to_le_bytes());
        record.extend(100u32.to_le_bytes());
        record.extend(body);
        record.extend(0x003eu16.to_le_bytes());
        record.extend(44u32.to_le_bytes());
        record.extend(runway);
        record
    }

    #[test]
    fn scan_index_populates_hits_invalidates_and_recovers() {
        let root = tempfile::tempdir().unwrap();
        let scenery = root.path().join("Scenery");
        std::fs::create_dir_all(&scenery).unwrap();
        write_bgl(&scenery.join("airport.bgl"), 3, &airport_record("AAAA"));
        write_bgl(&scenery.join("objects.bgl"), 0x25, &[]);
        write_bgl(&scenery.join("library.bgl"), 0x2b, &[]);
        write_bgl(&scenery.join("terrain.bgl"), 0x67, &[]);
        let cache = root.path().join("cache/scenery-index.bin");

        let scan_once = |cache: &Path| {
            let mut index = Index::open_at(cache.to_path_buf());
            let scan = scan(root.path(), false, &mut index).unwrap();
            index.save();
            (scan, index.hits, index.misses)
        };

        // First scan reads every file and populates the index.
        let (scanned, hits, misses) = scan_once(&cache);
        assert_eq!((hits, misses), (0, 4));
        assert_eq!(scanned.files, 4);
        assert_eq!(scanned.airports.len(), 1);
        assert_eq!(scanned.airports[0].1.ident(), "AAAA");
        assert_eq!(scanned.objects.len(), 2);
        assert!(scanned.objects.iter().any(|file| file.library));
        assert!(cache.is_file());
        let populated = std::fs::read(&cache).unwrap();

        // Second scan is served from the index and does not rewrite it.
        let (scanned, hits, misses) = scan_once(&cache);
        assert_eq!((hits, misses), (4, 0));
        assert_eq!(scanned.airports[0].1.ident(), "AAAA");
        assert_eq!(scanned.objects.len(), 2);
        assert_eq!(std::fs::read(&cache).unwrap(), populated);

        // A changed file is rescanned; the rest still hit.
        let mut changed = airport_record("BBBB");
        changed.extend(airport_record("CCCC"));
        write_bgl(&scenery.join("airport.bgl"), 3, &changed);
        let (scanned, hits, misses) = scan_once(&cache);
        assert_eq!((hits, misses), (3, 1));
        assert_eq!(scanned.airports.len(), 2);
        assert_eq!(scanned.airports[0].1.ident(), "BBBB");

        // A corrupt index falls back to a full scan and is rebuilt.
        std::fs::write(&cache, b"garbage, not an index").unwrap();
        let (scanned, hits, misses) = scan_once(&cache);
        assert_eq!((hits, misses), (0, 4));
        assert_eq!(scanned.airports[0].1.ident(), "BBBB");
        let (_, hits, misses) = scan_once(&cache);
        assert_eq!((hits, misses), (4, 0));

        // Deleted files are pruned from the index.
        std::fs::remove_file(scenery.join("terrain.bgl")).unwrap();
        let (scanned, hits, misses) = scan_once(&cache);
        assert_eq!((hits, misses), (3, 0));
        assert_eq!(scanned.files, 3);
        assert!(!String::from_utf8_lossy(&std::fs::read(&cache).unwrap()).contains("terrain.bgl"));

        // A disabled index and an unwritable cache path never break scans.
        let mut index = Index::disabled();
        assert_eq!(scan(root.path(), false, &mut index).unwrap().files, 3);
        assert_eq!((index.hits, index.misses), (0, 0));
        let blocker = root.path().join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let (scanned, _, misses) = scan_once(&blocker.join("scenery-index.bin"));
        assert_eq!(scanned.files, 3);
        assert_eq!(misses, 3);
    }

    #[test]
    fn strict_scan_skips_unsupported_bgl_header() {
        let root = tempfile::tempdir().unwrap();
        let scenery = root.path().join("Scenery");
        std::fs::create_dir_all(&scenery).unwrap();
        write_bgl(&scenery.join("airport.bgl"), 3, &airport_record("AAAA"));
        // FS9 ground BGL header, as in LOWK-APRON_GROUND.bgl.
        let mut legacy = vec![0x01, 0x00, 0xe0, 0x1b];
        legacy.resize(256, 0);
        std::fs::write(scenery.join("LOWK-APRON_GROUND.bgl"), legacy).unwrap();
        let scanned = scan(root.path(), true, &mut Index::disabled()).unwrap();
        assert_eq!(scanned.files, 2);
        assert_eq!(scanned.airports.len(), 1);
        assert_eq!(scanned.airports[0].1.ident(), "AAAA");
    }

    fn airport(runways: &[u8], delete: Option<DeleteAirport>) -> Airport {
        use esp_formats::bgl::airport::{Apron, Helipad, Runway, TaxiParking, TaxiPath, TaxiPoint};
        Airport {
            ident: "TEST".into(),
            region: String::new(),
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
            waypoints: Vec::new(),
            aprons: vec![Apron {
                surface: 0,
                draw_surface: true,
                vertices: vec![(0.0, 0.0)],
                indices: vec![],
            }],
            delete,
            uses_v5_records: false,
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
        let package = discover(&folder, Some("ltfo"), 50_000.0, &mut Index::disabled()).unwrap();
        let direct = discover(
            &folder.join("Scenery"),
            Some("LTFO"),
            50_000.0,
            &mut Index::disabled(),
        )
        .unwrap();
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
        assert!(discover(&folder, Some("ZZZZ"), 50_000.0, &mut Index::disabled()).is_err());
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
