use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use crate::cli::Arguments;

pub(super) struct Loaded {
    pub(super) autogen: esp_render::Autogen,
    pub(super) library_objects: Vec<esp_terrain::autogen::LibraryPlacement>,
}

const MAX_BUILDINGS: usize = 80_000;
const MAX_TREES: usize = 120_000;
const MAX_RADIUS_M: f64 = 15_000.0;

/// Texture directories that may hold .agn files, lowest priority
/// first so a higher scenery layer replaces the same cell below.
fn texture_directories(arguments: &Arguments) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if path.is_dir() && !directories.contains(&path) {
            directories.push(path);
        }
    };
    if let Some(root) = &arguments.fsx_root
        && let Ok(path) = esp_assets::resolve_path(root, "Scenery/World/texture")
    {
        push(path);
    }
    let sibling_texture = |bgl: &Path| -> Option<PathBuf> {
        let parent = bgl.parent()?;
        let root = parent.parent()?;
        esp_assets::resolve_path(root, "texture").ok()
    };
    for layer in &arguments.scenery_layers {
        for path in layer {
            if let Some(texture) = sibling_texture(path) {
                push(texture);
            }
        }
    }
    if let Some(path) = &arguments.scenery_objects
        && let Some(texture) = sibling_texture(path)
    {
        push(texture);
    }
    if let Some(folder) = &arguments.scenery {
        if let Ok(texture) = esp_assets::resolve_path(folder, "texture") {
            push(texture);
        }
        if let Some(parent) = folder.parent()
            && let Ok(texture) = esp_assets::resolve_path(parent, "texture")
        {
            push(texture);
        }
    }
    if let Some(texture) = &arguments.scenery_textures {
        push(texture.clone());
    }
    directories
}

pub(super) fn load(arguments: &Arguments, terrain: Option<&esp_terrain::mesh::Mesh>) -> Loaded {
    let radius = (arguments.scenery_radius_km * 1000.0).min(MAX_RADIUS_M);
    let mut files: HashMap<String, PathBuf> = HashMap::new();
    let mut landclass_named = 0usize;
    for directory in texture_directories(arguments) {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("agn"))
            })
            .collect();
        paths.sort();
        for path in paths {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(cell) = esp_formats::autogen::cell_from_filename(name) else {
                landclass_named += 1;
                continue;
            };
            if !cell
                .bounds()
                .near(arguments.latitude, arguments.longitude, radius + 2_000.0)
            {
                continue;
            }
            files.insert(name.to_ascii_lowercase(), path);
        }
    }
    let mut loaded = Loaded {
        autogen: esp_render::Autogen::default(),
        library_objects: Vec::new(),
    };
    if files.is_empty() {
        if landclass_named > 0 {
            eprintln!(
                "autogen: {landclass_named} land-class texture annotation(s) not placed; only LOD13 photo scenery annotations are"
            );
        }
        return loaded;
    }
    let height = |east: f64, north: f64| {
        terrain
            .and_then(|mesh| mesh.height(east, north))
            .unwrap_or(0.0)
    };
    let (mut parsed, mut failed, mut dropped_trees) = (0usize, 0usize, 0usize);
    let mut seen_cells = HashSet::new();
    let mut paths: Vec<PathBuf> = files.into_values().collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let Some(cell) = esp_formats::autogen::cell_from_filename(name) else {
            continue;
        };
        if !seen_cells.insert((cell.u(), cell.v())) {
            continue;
        }
        let annotation = match std::fs::read(&path)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| Ok(esp_formats::autogen::Annotation::parse(&bytes)?))
        {
            Ok(annotation) => annotation,
            Err(error) => {
                failed += 1;
                if failed <= 5 {
                    eprintln!("autogen {}: {error:#}", path.display());
                }
                continue;
            }
        };
        match esp_terrain::autogen::place(
            &annotation,
            cell,
            arguments.latitude,
            arguments.longitude,
            radius,
            &height,
        ) {
            Ok(placed) => {
                parsed += 1;
                dropped_trees += placed.dropped_trees;
                loaded
                    .autogen
                    .buildings
                    .extend(placed.buildings.iter().map(convert));
                loaded
                    .autogen
                    .trees
                    .extend(placed.trees.iter().map(convert));
                loaded.library_objects.extend(placed.library_objects);
            }
            Err(error) => {
                failed += 1;
                if failed <= 5 {
                    eprintln!("autogen {}: {error:#}", path.display());
                }
            }
        }
    }
    let dropped = cap(&mut loaded.autogen.buildings, MAX_BUILDINGS)
        + cap(&mut loaded.autogen.trees, MAX_TREES);
    eprintln!(
        "autogen: {parsed} annotation file(s) placed, {} building(s), {} tree(s), {} library object(s); {failed} file(s) failed, {} tree(s) over caps, {landclass_named} land-class annotation(s) not placed",
        loaded.autogen.buildings.len(),
        loaded.autogen.trees.len(),
        loaded.library_objects.len(),
        dropped + dropped_trees,
    );
    loaded
}

fn convert(instance: &esp_terrain::autogen::Instance) -> esp_render::AutogenInstance {
    esp_render::AutogenInstance {
        centre: instance.centre,
        size: instance.size,
        axis: instance.axis,
        colour: instance.colour,
    }
}

/// Keep the nearest instances when over the cap; returns how many
/// were dropped.
fn cap(instances: &mut Vec<esp_render::AutogenInstance>, limit: usize) -> usize {
    if instances.len() <= limit {
        return 0;
    }
    instances.sort_by(|a, b| {
        let distance =
            |instance: &esp_render::AutogenInstance| instance.centre[0].hypot(instance.centre[2]);
        distance(a).total_cmp(&distance(b))
    });
    let dropped = instances.len() - limit;
    instances.truncate(limit);
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_keeps_the_nearest_instances() {
        let make = |east: f64| esp_render::AutogenInstance {
            centre: [east, 0.0, 0.0],
            size: [1.0; 3],
            axis: [1.0, 0.0],
            colour: [0.0; 3],
        };
        let mut instances = vec![make(300.0), make(100.0), make(200.0)];
        assert_eq!(cap(&mut instances, 2), 1);
        assert_eq!(
            instances.iter().map(|i| i.centre[0]).collect::<Vec<_>>(),
            [100.0, 200.0]
        );
        assert_eq!(cap(&mut instances, 5), 0);
    }
}
