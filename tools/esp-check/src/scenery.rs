use crate::{aircraft::record_model, compat::Feature, report::Report};
use esp_formats::bgl::{Bgl, Directory, scenery::Definition};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub fn check_folder(report: &mut Report, folder: &Path, fsx_root: Option<&Path>) {
    report.line("", &format!("scenery: {}", folder.display()));
    // Same discovery as the app: an add-on root with a Scenery directory, or
    // the directory holding the BGL files itself. Not recursive.
    let directory = esp_assets::resolve_path(folder, "scenery")
        .ok()
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| folder.to_path_buf());
    let mut files = Vec::new();
    match std::fs::read_dir(&directory) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let path = entry.path();
                        if path.is_file()
                            && path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("bgl"))
                        {
                            files.push(path);
                        }
                    }
                    Err(error) => {
                        report.failure("  ", &format!("reading {}: {error}", directory.display()))
                    }
                }
            }
        }
        Err(error) => {
            report.failure("  ", &format!("reading {}: {error}", directory.display()));
            return;
        }
    }
    files.sort();
    if files.is_empty() {
        report.failure(
            "  ",
            &format!(
                "no aircraft.cfg or sim.cfg and no BGL files found in {}",
                directory.display()
            ),
        );
        return;
    }
    report.line(
        "  ",
        &format!("{} BGL file(s) in {}", files.len(), directory.display()),
    );
    match texture_directory(folder) {
        Some(path) => report.line("  ", &format!("texture directory: {}", path.display())),
        None => report.line("  ", "texture directory: none found"),
    }
    scan_vegetation(report, folder);
    scan_vegetation(report, &directory);
    if let Some(path) = texture_directory(folder) {
        scan_vegetation(report, &path);
    }
    check_files(report, &files, fsx_root);
}

/// SpeedTree and autogen files sitting in a scenery package.
/// SpeedTree is not rendered here, and v6 replaced it outright;
/// LOD13 autogen annotations are placed as instanced proxies.
fn scan_vegetation(report: &mut Report, directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("srt") => report.record(Feature::SpeedTree),
            Some("agn") => {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                if esp_formats::autogen::cell_from_filename(name).is_some() {
                    report.record(Feature::AutogenAnnotation);
                } else {
                    report.record(Feature::AutogenLandclass);
                }
            }
            Some("spb") => report.record(Feature::AutogenDescriptions),
            _ => {}
        }
    }
}

/// Check a Prepar3D add-on.xml package: report every component and
/// whether openESP consumes it, then check scenery components as
/// scenery folders and SimObjects components as aircraft.
pub fn check_addon(report: &mut Report, package: &Path, fsx_root: Option<&Path>) {
    let xml = if package.is_dir() {
        match esp_assets::resolve_path(package, "add-on.xml") {
            Ok(path) => path,
            Err(error) => {
                report.line("", &format!("add-on package: {}", package.display()));
                report.failure("  ", &format!("add-on.xml: {error}"));
                return;
            }
        }
    } else {
        package.to_path_buf()
    };
    let root = xml.parent().unwrap_or(Path::new("."));
    report.line("", &format!("add-on package: {}", root.display()));
    let text = match std::fs::read_to_string(&xml) {
        Ok(text) => text,
        Err(error) => {
            report.failure("  ", &format!("reading {}: {error}", xml.display()));
            return;
        }
    };
    let addon = match esp_formats::addon::AddOn::parse(&text) {
        Ok(addon) => addon,
        Err(error) => {
            report.failure("  ", &format!("{}: {error}", xml.display()));
            return;
        }
    };
    report.record(Feature::AddonXml);
    scan_vegetation(report, root);
    report.line(
        "  ",
        &format!(
            "name: {}, document version: {}, {} component(s)",
            addon.name,
            addon.version.as_deref().unwrap_or("unspecified"),
            addon.components.len()
        ),
    );
    for launch_name in ["dll.xml", "exe.xml"] {
        if let Ok(path) = esp_assets::resolve_path(root, launch_name)
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            match esp_formats::launch::parse(&text) {
                Ok(entries) => {
                    for entry in entries {
                        report.record(Feature::LaunchEntry);
                        report.warning(
                            "  ",
                            &format!(
                                "{launch_name} entry {:?} ({}) is not loaded or launched; external programs connect over SimConnect TCP",
                                entry.name, entry.path
                            ),
                        );
                    }
                }
                Err(error) => report.warning("  ", &format!("{launch_name}: {error}")),
            }
        }
    }
    for component in &addon.components {
        let path = root.join(component.path.replace('\\', "/"));
        let state = if component.active {
            "active"
        } else {
            "inactive"
        };
        report.line(
            "  ",
            &format!(
                "component {}: {} ({state})",
                component.category,
                path.display()
            ),
        );
        if !esp_formats::addon::AddOn::category_known(&component.category) {
            report.record(Feature::AddonComponent(component.category.clone()));
            report.warning(
                "    ",
                &format!("unknown add-on component category {}", component.category),
            );
            continue;
        }
        if !component.active {
            continue;
        }
        if !path.exists() {
            let message = format!("component path does not exist: {}", path.display());
            if component.required {
                report.failure("    ", &message);
            } else {
                report.warning("    ", &message);
            }
            continue;
        }
        match component.category.to_ascii_lowercase().as_str() {
            "scenery" => {
                report.record(Feature::AddonComponent(component.category.clone()));
                check_folder(report, &path, fsx_root);
            }
            "simobjects" => {
                report.record(Feature::AddonComponent(component.category.clone()));
                check_simobjects(report, &path, fsx_root);
            }
            "effects" => {
                report.record(Feature::EffectFiles);
                let count = std::fs::read_dir(&path)
                    .map(|entries| {
                        entries
                            .filter_map(Result::ok)
                            .filter(|entry| {
                                entry
                                    .path()
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("fx"))
                            })
                            .count()
                    })
                    .unwrap_or(0);
                report.line(
                    "    ",
                    &format!(
                        "{count} effect file(s); placed static particles render, moving particles do not"
                    ),
                );
            }
            "dll" | "exe" => {
                report.record(Feature::NativeModule);
                report.warning(
                    "    ",
                    "native module components are not loaded in-process; external programs can connect over SimConnect TCP when it is enabled (--simconnect-port)",
                );
                report.line(
                    "    ",
                    &format!(
                        "SimConnect server supports: {}",
                        esp_simconnect::SUPPORTED.join(", ")
                    ),
                );
            }
            other => {
                report.record(Feature::AddonComponent(component.category.clone()));
                let _ = other;
            }
        }
    }
}

fn check_simobjects(report: &mut Report, root: &Path, fsx_root: Option<&Path>) {
    let mut aircraft = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((directory, depth)) = stack.pop() {
        if esp_assets::aircraft_config_path(&directory).is_ok() {
            aircraft.push(directory);
            continue;
        }
        if depth >= 2 {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&directory) {
            for entry in entries.filter_map(Result::ok) {
                if entry.path().is_dir() {
                    stack.push((entry.path(), depth + 1));
                }
            }
        }
    }
    aircraft.sort();
    if aircraft.is_empty() {
        report.warning("    ", "no aircraft folders found in SimObjects component");
    }
    for folder in aircraft {
        crate::aircraft::check(report, &folder, fsx_root, None);
    }
}

pub fn check_file(report: &mut Report, path: &Path, fsx_root: Option<&Path>) {
    report.line("", &format!("scenery file: {}", path.display()));
    check_files(report, std::slice::from_ref(&path.to_path_buf()), fsx_root);
}

fn texture_directory(folder: &Path) -> Option<PathBuf> {
    esp_assets::resolve_path(folder, "texture")
        .ok()
        .filter(|path| path.is_dir())
        .or_else(|| {
            folder
                .parent()
                .and_then(|parent| esp_assets::resolve_path(parent, "texture").ok())
                .filter(|path| path.is_dir())
        })
}

fn check_files(report: &mut Report, files: &[PathBuf], fsx_root: Option<&Path>) {
    let mut defined = BTreeSet::new();
    let mut placed = BTreeSet::new();
    for path in files {
        let (file_defined, file_placed) = check_bgl(report, path);
        for guid in file_defined {
            if !defined.insert(guid) {
                report.warning(
                    "  ",
                    &format!("duplicate library model {guid} in {}", path.display()),
                );
            }
        }
        placed.extend(file_placed);
    }
    let unresolved: Vec<_> = placed.difference(&defined).collect();
    if !unresolved.is_empty() {
        report.record(Feature::UnresolvedLibraryGuid);
        let shown: Vec<String> = unresolved
            .iter()
            .take(10)
            .map(|guid| guid.to_string())
            .collect();
        let more = unresolved.len().saturating_sub(shown.len());
        let suffix = if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        };
        let note = if fsx_root.is_some() {
            "esp-check does not resolve simulator global libraries yet"
        } else {
            "they may resolve from stock simulator libraries; pass --fsx-root to check shared content"
        };
        report.warning(
            "  ",
            &format!(
                "{} placed library GUID(s) not defined in the checked files ({}{suffix}); {note}",
                unresolved.len(),
                shown.join(", ")
            ),
        );
    }
}

fn check_bgl(report: &mut Report, path: &Path) -> (BTreeSet<uuid::Uuid>, BTreeSet<uuid::Uuid>) {
    let mut defined = BTreeSet::new();
    let mut placed_guids = BTreeSet::new();
    report.line("  ", &format!("file: {}", path.display()));
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            report.failure("    ", &format!("reading {}: {error}", path.display()));
            return (defined, placed_guids);
        }
    };
    let bgl = match Bgl::parse(&bytes) {
        Ok(bgl) => bgl,
        // One legacy file (FS9 ground BGL and friends) must not fail
        // the whole package: skip it with a warning, as the app does.
        Err(esp_formats::bgl::Error::Header) => {
            report.record(Feature::BglUnsupportedHeader);
            report.warning(
                "    ",
                &format!("skipping {}: unsupported BGL header", path.display()),
            );
            return (defined, placed_guids);
        }
        Err(error) => {
            report.failure("    ", &format!("{}: {error}", path.display()));
            return (defined, placed_guids);
        }
    };
    let mut kinds: BTreeMap<u32, usize> = BTreeMap::new();
    for section in &bgl.sections {
        *kinds.entry(section.kind).or_default() += 1;
    }
    let section_kinds: Vec<u32> = kinds.keys().copied().collect();
    let kinds: Vec<String> = kinds
        .iter()
        .map(|(kind, count)| format!("0x{kind:02x} x{count}"))
        .collect();
    report.line(
        "    ",
        &format!(
            "sections: {} ({})",
            bgl.sections.len(),
            if kinds.is_empty() {
                "none".to_owned()
            } else {
                kinds.join(", ")
            }
        ),
    );
    for kind in &section_kinds {
        report.record(match *kind {
            3 => Feature::BglAirport,
            0x25 => Feature::BglPlacedObjects,
            0x2b => Feature::BglLibrary,
            0x2e => Feature::BglExclusion,
            0x65 | 0x67..=0x6a | 0x6c | 0x6e..=0x6f | 0x78..=0x83 | 0x8c..=0x98 => {
                Feature::BglTerrain
            }
            other => Feature::BglUnknownSection(other),
        });
    }
    check_airports(report, path, &bgl);
    check_exclusions(report, path, &bgl);
    check_placed(report, path, &bgl, &mut placed_guids);
    check_library(report, path, &bgl, &mut defined);
    (defined, placed_guids)
}

fn check_airports(report: &mut Report, path: &Path, bgl: &Bgl<'_>) {
    match bgl.airports() {
        Ok(airports) => {
            if airports.iter().any(|airport| airport.uses_v5_records) {
                report.record(Feature::BglAirportV5);
            }
            let runways: usize = airports.iter().map(|airport| airport.runways.len()).sum();
            let parking: usize = airports
                .iter()
                .map(|airport| airport.taxi_parkings.len())
                .sum();
            let helipads: usize = airports.iter().map(|airport| airport.helipads.len()).sum();
            report.line(
                "    ",
                &format!(
                    "airports: {} ({} runway(s), {} parking stand(s), {} helipad(s))",
                    airports.len(),
                    runways,
                    parking,
                    helipads
                ),
            );
            for airport in airports.iter().take(20) {
                report.line(
                    "      ",
                    &format!(
                        "{}: {} runway(s), {} parking stand(s), {} helipad(s), {} taxi path(s), {} apron(s)",
                        airport.ident,
                        airport.runways.len(),
                        airport.taxi_parkings.len(),
                        airport.helipads.len(),
                        airport.taxi_paths.len(),
                        airport.aprons.len(),
                    ),
                );
            }
            if airports.len() > 20 {
                report.line(
                    "      ",
                    &format!("and {} more airport(s)", airports.len() - 20),
                );
            }
        }
        Err(error) => report.failure(
            "    ",
            &format!("decoding airports in {}: {error}", path.display()),
        ),
    }
}

fn check_exclusions(report: &mut Report, path: &Path, bgl: &Bgl<'_>) {
    match bgl.exclusions() {
        Ok(exclusions) => report.line(
            "    ",
            &format!("exclusion rectangles: {}", exclusions.len()),
        ),
        Err(error) => report.failure(
            "    ",
            &format!("decoding exclusions in {}: {error}", path.display()),
        ),
    }
}

fn check_placed(
    report: &mut Report,
    path: &Path,
    bgl: &Bgl<'_>,
    placed_guids: &mut BTreeSet<uuid::Uuid>,
) {
    let (mut library, mut windsock, mut effect, mut beacon, mut other) = (0, 0, 0, 0, 0);
    for section in bgl.sections.iter().filter(|section| section.kind == 0x25) {
        let Directory::Direct(subsections) = &section.directory else {
            report.warning(
                "    ",
                "placed-object section (kind 0x25) with an unsupported directory layout skipped, as in the app",
            );
            continue;
        };
        for subsection in subsections {
            let records = match esp_formats::bgl::scenery::parse(subsection.records.data) {
                Ok(records) => records,
                Err(error) => {
                    report.failure(
                        "    ",
                        &format!("decoding placed objects in {}: {error}", path.display()),
                    );
                    continue;
                }
            };
            for record in records {
                match record.decode() {
                    Ok(Some(object)) => match object.definition {
                        Definition::Library { guid, scale } => {
                            library += 1;
                            report.record(Feature::BglPlacedLibrary);
                            placed_guids.insert(guid);
                            if !scale.is_finite() || scale <= 0.0 {
                                report.failure(
                                    "    ",
                                    &format!(
                                        "placed library object {guid} in {} has invalid scale {scale}",
                                        path.display()
                                    ),
                                );
                            }
                        }
                        Definition::Windsock(_) => {
                            windsock += 1;
                            report.record(Feature::BglPlacedWindsock);
                        }
                        Definition::Effect { .. } => {
                            effect += 1;
                            report.record(Feature::BglPlacedEffect);
                        }
                        Definition::Beacon { .. } => {
                            beacon += 1;
                            report.record(Feature::BglPlacedBeacon);
                        }
                    },
                    Ok(None) => {
                        other += 1;
                        report.record(Feature::BglPlacedOther);
                    }
                    Err(error) => report.failure(
                        "    ",
                        &format!(
                            "decoding placed object record 0x{:02x} in {}: {error}",
                            record.kind,
                            path.display()
                        ),
                    ),
                }
            }
        }
    }
    report.line(
        "    ",
        &format!(
            "placed objects: {} ({} library, {} windsock(s), {} effect(s), {} beacon(s), {} other record(s))",
            library + windsock + effect + beacon,
            library,
            windsock,
            effect,
            beacon,
            other
        ),
    );
}

fn check_library(
    report: &mut Report,
    path: &Path,
    bgl: &Bgl<'_>,
    defined: &mut BTreeSet<uuid::Uuid>,
) {
    let (mut models, mut nodes, mut meshes) = (0usize, 0usize, 0usize);
    for section in bgl.sections.iter().filter(|section| section.kind == 0x2b) {
        if section.class != 5 {
            report.warning(
                "    ",
                &format!(
                    "model library section (kind 0x2b, class {}) skipped, as in the app",
                    section.class
                ),
            );
            continue;
        }
        let records = match section.guid_records() {
            Ok(records) => records,
            Err(error) => {
                report.failure(
                    "    ",
                    &format!("decoding model library in {}: {error}", path.display()),
                );
                continue;
            }
        };
        for record in records {
            defined.insert(record.guid);
            match esp_assets::msfs::model_from_library_record(record.data) {
                Ok(model) => {
                    record_model(report, &model);
                    models += 1;
                    nodes += model.nodes.len();
                    meshes += model.lods.iter().map(|lod| lod.meshes.len()).sum::<usize>();
                }
                Err(error) => report.failure(
                    "    ",
                    &format!(
                        "library model {} in {}: {error:#}",
                        record.guid,
                        path.display()
                    ),
                ),
            }
        }
    }
    report.line(
        "    ",
        &format!("model library: {models} model(s) ({nodes} node(s), {meshes} mesh(es))"),
    );
}
