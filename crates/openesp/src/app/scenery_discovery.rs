//! Resolve scenery.cfg areas and Prepar3D add-on.xml packages to scenery
//! folders, then feed them to the same loaders `--scenery` uses.
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};

use super::scenery_folder;
use crate::cli::Arguments;

#[derive(Debug)]
struct ResolvedFolder {
    title: String,
    path: PathBuf,
}

pub(super) fn configure(arguments: &mut Arguments) -> Result<()> {
    if arguments.scenery_cfg.is_none() && arguments.addons.is_empty() {
        return Ok(());
    }
    let mut folders = Vec::new();
    for addon in &arguments.addons {
        folders.extend(addon_folders(addon)?);
    }
    if let Some(cfg) = &arguments.scenery_cfg {
        folders.extend(scenery_cfg_folders(cfg, arguments.fsx_root.as_deref())?);
    }
    ensure!(
        !folders.is_empty(),
        "no active scenery folders resolved from the given scenery.cfg or add-on packages"
    );
    let mut index = super::scenery_cache::Index::open_default();
    let mut scans = Vec::new();
    for folder in &folders {
        let scan = match scenery_folder::scan(&folder.path, false, &mut index) {
            Ok(scan) => scan,
            Err(error) => {
                index.save();
                return Err(error);
            }
        };
        if scan.files == 0 {
            eprintln!(
                "scenery: skipping '{}': no BGL files in {}",
                folder.title,
                scan.directory.display()
            );
            continue;
        }
        scans.push((folder, scan));
    }
    index.save();
    index.report();
    let ident = arguments.airport.as_deref();
    // Candidate airports in priority order, merged across folders with
    // delete records applied to lower folders.
    let mut idents: Vec<String> = Vec::new();
    for (_, scan) in &scans {
        for (_, airport) in &scan.airports {
            if ident.is_none_or(|ident| airport.ident.eq_ignore_ascii_case(ident))
                && !idents
                    .iter()
                    .any(|seen| seen.eq_ignore_ascii_case(&airport.ident))
            {
                idents.push(airport.ident.clone());
            }
        }
    }
    let selected = idents.iter().find_map(|ident| {
        let layers: Vec<Vec<_>> = scans
            .iter()
            .map(|(_, scan)| {
                scan.airports
                    .iter()
                    .filter(|(_, airport)| airport.ident.eq_ignore_ascii_case(ident))
                    .map(|(_, airport)| airport.clone())
                    .collect()
            })
            .collect();
        let merged = scenery_folder::merge_airports(&layers)?;
        if merged.runways.is_empty() && merged.helipads.is_empty() {
            return None;
        }
        let (folder, airport_path) = scans.iter().find_map(|(folder, scan)| {
            scan.airports
                .iter()
                .find(|(_, airport)| airport.ident.eq_ignore_ascii_case(ident))
                .map(|(path, _)| (*folder, path.clone()))
        })?;
        Some((folder, airport_path, merged))
    });
    let Some((folder, airport_path, airport)) = selected else {
        bail!(
            "airport {} not found in {} scenery folders from scenery.cfg/add-on packages",
            ident.unwrap_or("with runways or helipads"),
            scans.len()
        );
    };
    eprintln!(
        "scenery: discovered {} in '{}' at {}, {} scenery folders",
        airport.ident,
        folder.title,
        airport_path.display(),
        scans.len()
    );
    arguments.scenery_bgl = Some(airport_path);
    arguments.airport = Some(airport.ident.clone());
    arguments.latitude = airport.latitude;
    arguments.longitude = airport.longitude;
    arguments.scenery_airport = Some(airport);
    // Lowest priority first, one layer per folder. Files whose header
    // bounds are all far from the selected airport are dropped here so
    // their placements are never parsed.
    let mut layers: Vec<Vec<PathBuf>> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, scan) in scans.iter().rev() {
        let mut layer = Vec::new();
        for file in &scan.objects {
            if !file.near(
                arguments.latitude,
                arguments.longitude,
                arguments.scenery_radius_km * 1000.0,
            ) {
                continue;
            }
            let identity = std::fs::canonicalize(&file.path).unwrap_or_else(|_| file.path.clone());
            if seen.insert(identity) {
                layer.push(file.path.clone());
            }
        }
        if !layer.is_empty() {
            layers.push(layer);
        }
    }
    let objects: Vec<PathBuf> = layers.iter().flatten().cloned().collect();
    if let Some(first) = objects.first() {
        arguments.scenery_objects = Some(first.clone());
        arguments.scenery_library = objects.into_iter().skip(1).collect();
        arguments.scenery_layers = layers;
    }
    Ok(())
}

fn scenery_cfg_folders(cfg_path: &Path, fsx_root: Option<&Path>) -> Result<Vec<ResolvedFolder>> {
    ensure!(
        cfg_path.is_file(),
        "scenery.cfg {} does not exist or is not a file",
        cfg_path.display()
    );
    let bytes =
        std::fs::read(cfg_path).with_context(|| format!("reading {}", cfg_path.display()))?;
    let config = esp_formats::cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252)
        .with_context(|| format!("parsing {}", cfg_path.display()))?;
    let areas = esp_formats::cfg::scenery::areas(&config)
        .with_context(|| format!("parsing areas in {}", cfg_path.display()))?;
    let cfg_dir = cfg_path.parent().unwrap_or(Path::new("."));
    // FSX keeps scenery.cfg outside the install root and resolves Local
    // paths against that root. Without --fsx-root, try the cfg folder and
    // each ancestor in turn, which covers a cfg copied into the root or a
    // subfolder of it.
    let bases: Vec<PathBuf> = match fsx_root {
        Some(root) => vec![root.to_path_buf()],
        None => cfg_dir.ancestors().map(Path::to_path_buf).collect(),
    };
    let mut folders = Vec::new();
    for area in areas {
        if !area.active {
            continue;
        }
        let Some(local) = area.local else {
            eprintln!(
                "scenery: skipping remote area '{}' ({})",
                area.title,
                area.remote.unwrap_or_default()
            );
            continue;
        };
        let resolved = if is_absolute(local) {
            existing_dir(Path::new("/"), local)
        } else {
            bases.iter().find_map(|base| existing_dir(base, local))
        };
        match resolved {
            Some(path) => folders.push(ResolvedFolder {
                title: area.title.to_owned(),
                path,
            }),
            None if area.required => {
                bail!(
                    "required scenery area '{}' folder not found: {}",
                    area.title,
                    candidate(&bases[0], local).display()
                );
            }
            None => eprintln!(
                "scenery: skipping area '{}': folder not found: {}",
                area.title,
                candidate(&bases[0], local).display()
            ),
        }
    }
    Ok(folders)
}

fn addon_folders(addon_path: &Path) -> Result<Vec<ResolvedFolder>> {
    let xml_path = if addon_path.is_file() {
        addon_path.to_path_buf()
    } else if addon_path.is_dir() {
        esp_assets::resolve_path(addon_path, "add-on.xml")
            .with_context(|| format!("no add-on.xml found in {}", addon_path.display()))?
    } else {
        bail!("add-on path {} does not exist", addon_path.display());
    };
    let bytes =
        std::fs::read(&xml_path).with_context(|| format!("reading {}", xml_path.display()))?;
    let addon = esp_formats::addon::AddOn::parse(&String::from_utf8_lossy(&bytes))
        .with_context(|| format!("parsing {}", xml_path.display()))?;
    let base = xml_path.parent().unwrap_or(Path::new("."));
    let mut folders = Vec::new();
    for component in addon.scenery() {
        if !component.active {
            continue;
        }
        let title = format!(
            "{}: {}",
            addon.name,
            component.name.as_deref().unwrap_or(&component.path)
        );
        match existing_dir(base, &component.path) {
            Some(path) => folders.push(ResolvedFolder { title, path }),
            None => eprintln!(
                "scenery: skipping '{}': folder not found: {}",
                title,
                candidate(base, &component.path).display()
            ),
        }
    }
    Ok(folders)
}

fn is_absolute(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    raw.starts_with(['/', '\\'])
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

fn candidate(base: &Path, raw: &str) -> PathBuf {
    let normalized = raw.replace('\\', "/");
    if is_absolute(raw) {
        PathBuf::from(normalized)
    } else {
        base.join(normalized)
    }
}

/// The folder `raw` names under `base`, if it exists. Matching accepts
/// Windows-style capitalization, like the rest of the scenery loader.
fn existing_dir(base: &Path, raw: &str) -> Option<PathBuf> {
    let exact = candidate(base, raw);
    if exact.is_dir() {
        return Some(exact);
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        // A drive-letter path only resolves on Windows, where the exact
        // check above already applies.
        return None;
    }
    esp_assets::resolve_path(base, raw)
        .ok()
        .filter(|path| path.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn mkdir(path: &Path) -> PathBuf {
        std::fs::create_dir_all(path).unwrap();
        path.to_path_buf()
    }

    #[test]
    fn scenery_cfg_resolves_active_areas_in_layer_order() {
        let root = tempfile::tempdir().unwrap();
        let high = mkdir(&root.path().join("Addon Scenery/High"));
        let base = mkdir(&root.path().join("Scenery/Base"));
        let absolute = mkdir(&root.path().join("elsewhere"));
        mkdir(&root.path().join("Addon Scenery/Off"));
        let cfg = root.path().join("scenery.cfg");
        std::fs::write(
            &cfg,
            format!(
                "[Area.001]\nTitle=Base\nLocal=Scenery\\BASE\nLayer=1\nActive=TRUE\nRequired=TRUE\n\n\
                 [Area.002]\nTitle=High\nLocal=Addon Scenery\\High\nLayer=115\nActive=TRUE\n\n\
                 [Area.003]\nTitle=Off\nLocal=Addon Scenery\\Off\nLayer=200\nActive=FALSE\n\n\
                 [Area.004]\nTitle=Remote Mesh\nRemote=\\\\server\\mesh\nLayer=150\nActive=TRUE\n\n\
                 [Area.005]\nTitle=Gone\nLocal=Addon Scenery\\Gone\nLayer=120\nActive=TRUE\n\n\
                 [Area.006]\nTitle=Absolute\nLocal={}\nLayer=130\nActive=TRUE\n",
                absolute.display()
            ),
        )
        .unwrap();
        let folders = scenery_cfg_folders(&cfg, None).unwrap();
        let titles: Vec<_> = folders.iter().map(|folder| folder.title.as_str()).collect();
        assert_eq!(titles, ["Absolute", "High", "Base"]);
        assert_eq!(folders[0].path, absolute);
        assert_eq!(folders[1].path, high);
        assert_eq!(folders[2].path, base);
    }

    #[test]
    fn scenery_cfg_relative_paths_use_fsx_root_or_cfg_ancestors() {
        let root = tempfile::tempdir().unwrap();
        let high = mkdir(&root.path().join("Addon Scenery/High"));
        let text = "[Area.001]\nTitle=High\nLocal=Addon Scenery\\High\nLayer=1\nActive=TRUE\n";
        let nested = mkdir(&root.path().join("config"));
        let cfg = nested.join("scenery.cfg");
        std::fs::write(&cfg, text).unwrap();
        // No --fsx-root: the cfg folder's parent is the install root.
        assert_eq!(scenery_cfg_folders(&cfg, None).unwrap()[0].path, high);
        let elsewhere = tempfile::tempdir().unwrap();
        let cfg = elsewhere.path().join("scenery.cfg");
        std::fs::write(&cfg, text).unwrap();
        assert!(scenery_cfg_folders(&cfg, None).unwrap().is_empty());
        assert_eq!(
            scenery_cfg_folders(&cfg, Some(root.path())).unwrap()[0].path,
            high
        );
    }

    #[test]
    fn scenery_cfg_required_missing_area_is_fatal() {
        let root = tempfile::tempdir().unwrap();
        let cfg = root.path().join("scenery.cfg");
        std::fs::write(
            &cfg,
            "[Area.001]\nTitle=Needed\nLocal=Scenery\\Needed\nLayer=1\nActive=TRUE\nRequired=TRUE\n",
        )
        .unwrap();
        let error = scenery_cfg_folders(&cfg, None).unwrap_err();
        assert!(error.to_string().contains("Needed"), "{error}");
        assert!(scenery_cfg_folders(&root.path().join("nope.cfg"), None).is_err());
    }

    #[test]
    fn addon_resolves_scenery_components_only() {
        let root = tempfile::tempdir().unwrap();
        let package = mkdir(&root.path().join("package"));
        let example = mkdir(&package.join("Content/Example"));
        mkdir(&package.join("Content/Library"));
        mkdir(&package.join("Content/Effects"));
        let absolute = mkdir(&root.path().join("absolute"));
        std::fs::write(
            package.join("add-on.xml"),
            format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<SimBase.Document Type="AddOnXml" version="4,0" id="add-on">
  <AddOn.Name>Example Airport</AddOn.Name>
  <AddOn.Component>
    <Category>Scenery</Category>
    <Path>Content\Example</Path>
    <Name>Example</Name>
    <Layer>127</Layer>
  </AddOn.Component>
  <AddOn.Component>
    <Category>Effects</Category>
    <Path>Content\Effects</Path>
  </AddOn.Component>
  <AddOn.Component>
    <Category>Scenery</Category>
    <Path>Content\Library</Path>
    <Name>Library</Name>
    <Active>FALSE</Active>
  </AddOn.Component>
  <AddOn.Component>
    <Category>Scenery</Category>
    <Path>Content\Gone</Path>
    <Name>Gone</Name>
    <Layer>200</Layer>
  </AddOn.Component>
  <AddOn.Component>
    <Category>Scenery</Category>
    <Path>{}</Path>
    <Name>Absolute</Name>
  </AddOn.Component>
</SimBase.Document>"#,
                absolute.display()
            ),
        )
        .unwrap();
        for argument in [package.clone(), package.join("add-on.xml")] {
            let folders = addon_folders(&argument).unwrap();
            let titles: Vec<_> = folders.iter().map(|folder| folder.title.as_str()).collect();
            // No layer means topmost, so the absolute component wins.
            assert_eq!(
                titles,
                ["Example Airport: Absolute", "Example Airport: Example"]
            );
            assert_eq!(folders[0].path, absolute);
            assert_eq!(folders[1].path, example);
        }
        let empty = tempfile::tempdir().unwrap();
        assert!(addon_folders(empty.path()).is_err());
        assert!(addon_folders(&empty.path().join("nope")).is_err());
    }

    fn ident_code(ident: &str) -> u32 {
        let mut value = 0u32;
        for byte in ident.bytes() {
            let digit = match byte {
                b'0'..=b'9' => u32::from(byte - b'0') + 2,
                b'A'..=b'Z' => u32::from(byte - b'A') + 12,
                _ => panic!("bad ident"),
            };
            value = value * 38 + digit;
        }
        value << 5
    }

    fn position(body: &mut [u8], offset: usize, latitude: f64, longitude: f64) {
        let lon = ((longitude + 180.0) / 360.0 * 805_306_368.0) as u32;
        let lat = ((90.0 - latitude) / 180.0 * 536_870_912.0) as u32;
        body[offset..offset + 4].copy_from_slice(&lon.to_le_bytes());
        body[offset + 4..offset + 8].copy_from_slice(&lat.to_le_bytes());
    }

    fn airport_record(ident: &str, latitude: f64, longitude: f64) -> Vec<u8> {
        let mut runway_body = vec![0u8; 38];
        runway_body[2..6].copy_from_slice(&[9, 0, 27, 0]);
        position(&mut runway_body, 14, latitude, longitude);
        runway_body[26..30].copy_from_slice(&3000f32.to_le_bytes());
        runway_body[30..34].copy_from_slice(&45f32.to_le_bytes());
        runway_body[34..38].copy_from_slice(&90f32.to_le_bytes());
        let mut body = vec![0u8; 50];
        position(&mut body, 6, latitude, longitude);
        body[34..38].copy_from_slice(&ident_code(ident).to_le_bytes());
        let mut record = Vec::new();
        record.extend(0x003cu16.to_le_bytes());
        record.extend(((56 + 44) as u32).to_le_bytes());
        record.extend(body);
        record.extend(0x003eu16.to_le_bytes());
        record.extend(44u32.to_le_bytes());
        record.extend(runway_body);
        record
    }

    fn write_bgl(path: &Path, kind: u32, records: &[u8]) {
        write_bgl_at(path, kind, records, 0);
    }

    fn qmid(level: u32, u: u32, v: u32) -> u32 {
        let mut packed = 1u32 << (2 * level + 1);
        for bit in 0..level {
            packed |= ((u >> bit) & 1) << (2 * bit);
            packed |= ((v >> bit) & 1) << (2 * bit + 1);
        }
        packed
    }

    fn write_bgl_at(path: &Path, kind: u32, records: &[u8], qmid: u32) {
        let mut bytes = vec![0u8; 92];
        let put = |bytes: &mut [u8], offset: usize, value: u32| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        put(&mut bytes, 0, 0x19920201);
        put(&mut bytes, 4, 56);
        put(&mut bytes, 16, 0x08051803);
        put(&mut bytes, 20, 1);
        put(&mut bytes, 24, qmid);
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

    #[test]
    fn discovery_selects_airport_across_folders_by_priority() {
        let root = tempfile::tempdir().unwrap();
        let area = mkdir(&root.path().join("Addon Scenery/Area/Scenery"));
        let mut area_records = airport_record("BBBB", 10.0, 20.0);
        area_records.extend(airport_record("AAAA", 10.0, 20.0));
        write_bgl(&area.join("area.bgl"), 3, &area_records);
        write_bgl(&area.join("area_objects.bgl"), 0x25, &[]);
        let cfg = root.path().join("scenery.cfg");
        std::fs::write(
            &cfg,
            "[Area.001]\nTitle=Area\nLocal=Addon Scenery\\Area\nLayer=10\nActive=TRUE\n",
        )
        .unwrap();
        let package = mkdir(&root.path().join("package"));
        let addon_scenery = mkdir(&package.join("Content/Scenery"));
        write_bgl(
            &addon_scenery.join("addon.bgl"),
            3,
            &airport_record("AAAA", 30.0, 40.0),
        );
        write_bgl(&addon_scenery.join("addon_objects.bgl"), 0x25, &[]);
        std::fs::write(
            package.join("add-on.xml"),
            r#"<?xml version="1.0" encoding="utf-8"?>
<SimBase.Document Type="AddOnXml" version="4,0" id="add-on">
  <AddOn.Name>Package</AddOn.Name>
  <AddOn.Component>
    <Category>Scenery</Category>
    <Path>Content</Path>
  </AddOn.Component>
</SimBase.Document>"#,
        )
        .unwrap();

        let parse = |airport: &str| {
            Arguments::parse_from([
                "openesp",
                "--aircraft",
                "test",
                "--scenery-cfg",
                cfg.to_str().unwrap(),
                "--addon",
                package.to_str().unwrap(),
                "--airport",
                airport,
                "--runway",
                "09",
            ])
        };
        // AAAA exists in both: the add-on package outranks the cfg area.
        let mut args = parse("AAAA");
        configure(&mut args).unwrap();
        assert_eq!(
            args.scenery_bgl.as_deref(),
            Some(addon_scenery.join("addon.bgl").as_path())
        );
        assert!((args.latitude - 30.0).abs() < 0.01);
        assert!((args.longitude - 40.0).abs() < 0.01);
        // Object BGLs from both folders load, lowest priority first.
        let mut objects = vec![args.scenery_objects.clone().unwrap()];
        objects.extend(args.scenery_library.iter().cloned());
        assert_eq!(
            objects,
            [
                area.join("area_objects.bgl"),
                addon_scenery.join("addon_objects.bgl")
            ]
        );
        // BBBB only exists in the cfg area.
        let mut args = parse("BBBB");
        configure(&mut args).unwrap();
        assert_eq!(
            args.scenery_bgl.as_deref(),
            Some(area.join("area.bgl").as_path())
        );
        assert!((args.latitude - 10.0).abs() < 0.01);
        // An airport in neither is an error, not a stock fallback.
        let mut args = parse("ZZZZ");
        assert!(configure(&mut args).is_err());
    }

    #[test]
    fn discovery_culls_distant_object_files_by_header_bounds() {
        let root = tempfile::tempdir().unwrap();
        let area = mkdir(&root.path().join("Addon Scenery/Area/Scenery"));
        write_bgl(
            &area.join("area.bgl"),
            3,
            &airport_record("AAAA", 10.0, 20.0),
        );
        // Level 8 cell containing 10,20 and one on another continent.
        let near = qmid(8, 106, 56);
        let far = qmid(8, 56, 30);
        write_bgl_at(&area.join("near_objects.bgl"), 0x25, &[], near);
        // Adjacent cell east of the airport: its west edge is about
        // 68 km away, outside the default radius but inside 100 km.
        write_bgl_at(&area.join("mid_objects.bgl"), 0x25, &[], qmid(8, 107, 56));
        write_bgl_at(&area.join("far_objects.bgl"), 0x25, &[], far);
        write_bgl_at(&area.join("far_library.bgl"), 0x2b, &[], far);
        write_bgl(&area.join("exclusions.bgl"), 0x2e, &[]);
        write_bgl(&area.join("terrain.bgl"), 0x67, &[]);
        let cfg = root.path().join("scenery.cfg");
        std::fs::write(
            &cfg,
            "[Area.001]\nTitle=Area\nLocal=Addon Scenery\\Area\nLayer=10\nActive=TRUE\n",
        )
        .unwrap();
        let mut args = Arguments::parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--scenery-cfg",
            cfg.to_str().unwrap(),
            "--airport",
            "AAAA",
            "--runway",
            "09",
        ]);
        configure(&mut args).unwrap();
        let mut objects = vec![args.scenery_objects.clone().unwrap()];
        objects.extend(args.scenery_library.iter().cloned());
        assert_eq!(
            objects,
            [
                area.join("exclusions.bgl"),
                area.join("far_library.bgl"),
                area.join("near_objects.bgl"),
            ]
        );
        assert_eq!(args.scenery_layers, [objects]);
        assert_eq!(args.scenery_airport.unwrap().runways.len(), 1);

        let mut args = Arguments::parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--scenery-cfg",
            cfg.to_str().unwrap(),
            "--airport",
            "AAAA",
            "--runway",
            "09",
            "--scenery-radius-km",
            "100",
        ]);
        configure(&mut args).unwrap();
        let mut objects = vec![args.scenery_objects.clone().unwrap()];
        objects.extend(args.scenery_library.iter().cloned());
        assert_eq!(
            objects,
            [
                area.join("exclusions.bgl"),
                area.join("far_library.bgl"),
                area.join("mid_objects.bgl"),
                area.join("near_objects.bgl"),
            ]
        );
    }

    #[test]
    fn discovery_flags_conflict_with_explicit_scenery_sources() {
        let base = ["openesp", "--aircraft", "test"];
        for extra in [
            vec![
                "--scenery-cfg",
                "scenery.cfg",
                "--airport",
                "AAAA",
                "--runway",
                "09",
            ],
            vec![
                "--addon",
                "package",
                "--addon",
                "other",
                "--airport",
                "AAAA",
                "--parking",
                "0",
            ],
            vec!["--scenery-cfg", "scenery.cfg", "--addon", "package"],
        ] {
            let mut argv = base.to_vec();
            argv.extend(extra);
            assert!(Arguments::try_parse_from(argv).is_ok());
        }
        for extra in [
            vec!["--scenery-cfg", "scenery.cfg", "--scenery", "folder"],
            vec!["--scenery-cfg", "scenery.cfg", "--scenery-bgl", "a.bgl"],
            vec!["--addon", "package", "--scenery", "folder"],
            vec!["--addon", "package", "--scenery-bgl", "a.bgl"],
            vec!["--addon", "package", "--scenery-objects", "a.bgl"],
            vec!["--scenery-cfg", "scenery.cfg", "--scenery-library", "a.bgl"],
            vec!["--addon", "package", "--scenery-textures", "texture"],
        ] {
            let mut argv = base.to_vec();
            argv.extend(extra);
            assert!(Arguments::try_parse_from(argv.clone()).is_err(), "{argv:?}");
        }
    }
}
