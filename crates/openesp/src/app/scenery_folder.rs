use anyhow::{Context, Result, ensure};
use esp_formats::bgl::Bgl;
use std::path::{Path, PathBuf};

use crate::cli::Arguments;

struct Discovery {
    airport: PathBuf,
    ident: String,
    latitude: f64,
    longitude: f64,
    objects: Vec<PathBuf>,
}

pub(super) fn configure(arguments: &mut Arguments) -> Result<()> {
    let Some(folder) = arguments.scenery.as_deref() else {
        return Ok(());
    };
    let discovery = discover(folder, arguments.airport.as_deref())?;
    arguments.scenery_bgl = Some(discovery.airport);
    arguments.airport = Some(discovery.ident);
    arguments.latitude = discovery.latitude;
    arguments.longitude = discovery.longitude;
    if let Some(first) = discovery.objects.first() {
        arguments.scenery_objects = Some(first.clone());
        arguments.scenery_library = discovery.objects.into_iter().skip(1).collect();
    }
    Ok(())
}

pub(super) struct FolderScan {
    pub(super) directory: PathBuf,
    pub(super) files: usize,
    pub(super) airports: Vec<(PathBuf, esp_formats::bgl::airport::Airport)>,
    pub(super) objects: Vec<PathBuf>,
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
                if objects {
                    scan.objects.push(path);
                }
            }
            Err(error) if strict => return Err(error),
            Err(error) => eprintln!("scenery: skipping {}: {error:#}", path.display()),
        }
    }
    Ok(scan)
}

fn scan_file(path: &Path) -> Result<(Vec<esp_formats::bgl::airport::Airport>, bool)> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let bgl = Bgl::parse(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    let airports = if bgl.sections.iter().any(|section| section.kind == 3) {
        bgl.airports()
            .with_context(|| format!("decoding airports in {}", path.display()))?
    } else {
        Vec::new()
    };
    let objects = bgl
        .sections
        .iter()
        .any(|section| matches!(section.kind, 0x25 | 0x2b));
    Ok((airports, objects))
}

fn discover(folder: &Path, ident: Option<&str>) -> Result<Discovery> {
    let scan = scan(folder, true)?;
    ensure!(
        scan.files > 0,
        "no BGL files found in {}",
        scan.directory.display()
    );
    let (airport_path, airport) = scan
        .airports
        .iter()
        .find(|(_, airport)| {
            (!airport.runways.is_empty() || !airport.helipads.is_empty())
                && ident.is_none_or(|ident| airport.ident.eq_ignore_ascii_case(ident))
        })
        .with_context(|| {
            format!(
                "airport {} not found in {}",
                ident.unwrap_or("with runways or helipads"),
                scan.directory.display()
            )
        })?;
    eprintln!(
        "scenery: discovered {} at {}, {} object/library BGLs",
        airport.ident,
        airport_path.display(),
        scan.objects.len()
    );
    Ok(Discovery {
        airport: airport_path.clone(),
        ident: airport.ident.clone(),
        latitude: airport.latitude,
        longitude: airport.longitude,
        objects: scan.objects,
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
            args.scenery_objects.as_deref().unwrap(),
            &args.scenery_library,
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
            args.scenery_objects.as_deref().unwrap(),
            &args.scenery_library,
            None,
            args.latitude,
            args.longitude,
            Some(&ground),
            Some(scene.elevation_m),
            None,
        )
        .unwrap();
        let with_global = crate::scenery::objects(
            args.scenery_objects.as_deref().unwrap(),
            &args.scenery_library,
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
