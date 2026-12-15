//! Autogen tile streaming.
//!
//! Annotation files are indexed once by LOD13 cell (photo
//! scenery) and by land-class texture (number and region).
//! Tiles within the radius of the aircraft are placed on a
//! worker thread as it moves and evicted beyond a wider
//! radius, so the resident set and the instance budget stay
//! bounded however far the flight goes. A cell with a photo
//! annotation uses it; otherwise the land-class annotation for
//! the texture set the terrain classification picked for that
//! cell is placed on the same cell grid. Which texture
//! variation the simulator would show is not known here (the
//! ground renderer always draws variation 1), so variation 1
//! is preferred and any other variation is counted and
//! labelled as a fallback in the log.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use crate::cli::Arguments;
use esp_formats::autogen_descriptions::Descriptions;
use esp_formats::bgl::land_lookup::TextureSet;
use esp_formats::bgl::qmid::Qmid;

pub(super) struct Loaded {
    pub(super) autogen: esp_render::Autogen,
    pub(super) library_objects: Vec<esp_terrain::autogen::LibraryPlacement>,
}

const MAX_BUILDINGS: usize = 80_000;
const MAX_TREES: usize = 120_000;
const MAX_RADIUS_M: f64 = 15_000.0;
/// Tiles are kept this far past the load radius so crossing
/// back and forth over the edge does not reload them.
const EVICT_MARGIN_M: f64 = 3_000.0;
/// Movement that triggers a fresh tile selection; about one
/// cell, so the fringe loads well before it is reached.
const RELOAD_M: f64 = 1_200.0;
/// Hard bound on resident tiles, empty ones included. A 15 km
/// load circle plus the eviction ring is about 700 cells.
const MAX_TILES: usize = 900;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Source {
    Photo,
    LandClass {
        fallback_variant: bool,
    },
    #[default]
    None,
}

#[derive(Default)]
struct Tile {
    buildings: Vec<esp_render::AutogenInstance>,
    trees: Vec<esp_render::AutogenInstance>,
    library_objects: Vec<esp_terrain::autogen::LibraryPlacement>,
    source: Source,
    centre: [f64; 2],
    dropped_trees: usize,
    description_scaled_trees: usize,
    failed: bool,
}

#[derive(Default)]
struct Index {
    photo: HashMap<(u32, u32), PathBuf>,
    /// (texture number, region) to (variant, path), variant
    /// ascending.
    landclass: HashMap<(u16, u8), Vec<(u8, PathBuf)>>,
    unrecognised: usize,
}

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

fn index_directories(directories: &[PathBuf]) -> Index {
    let mut index = Index::default();
    let mut landclass: HashMap<(u16, u8), BTreeMap<u8, PathBuf>> = HashMap::new();
    for directory in directories {
        let Ok(entries) = std::fs::read_dir(directory) else {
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
            if let Some(cell) = esp_formats::autogen::cell_from_filename(name) {
                index.photo.insert((cell.u(), cell.v()), path);
            } else if let Some(texture) =
                esp_formats::autogen::texture_annotation_from_filename(name)
            {
                landclass
                    .entry((texture.number, texture.region))
                    .or_default()
                    .insert(texture.variant, path);
            } else {
                index.unrecognised += 1;
            }
        }
    }
    index.landclass = landclass
        .into_iter()
        .map(|(key, variants)| (key, variants.into_iter().collect()))
        .collect();
    index
}

/// Autogen description groupings from the XML form, where a
/// scenery or SDK folder provides one. The installed
/// AutogenDescriptions.spb is detected and reported but not
/// decoded: it is a compiled SimProp binary and the property
/// definition schema for its elements ships with the SDK, not
/// with the simulator, so its tag GUIDs cannot be named from
/// public sources. Without descriptions, tree sizes keep the
/// labelled fallback in esp-terrain.
fn load_descriptions(arguments: &Arguments) -> Option<Arc<Descriptions>> {
    let mut directories: Vec<PathBuf> = Vec::new();
    if let Some(root) = &arguments.fsx_root {
        directories.push(root.join("Autogen"));
    }
    if let Some(folder) = &arguments.scenery {
        directories.push(folder.join("Autogen"));
        if let Some(parent) = folder.parent() {
            directories.push(parent.join("Autogen"));
        }
    }
    let mut merged: Option<Descriptions> = None;
    let mut spb_seen = false;
    for directory in &directories {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name.eq_ignore_ascii_case("AutogenDescriptions.spb") {
                spb_seen = true;
            } else if name.eq_ignore_ascii_case("AutogenDescriptions.xml") {
                match std::fs::read_to_string(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|text| Ok(Descriptions::parse(&text)?))
                {
                    Ok(descriptions) => {
                        let target = merged.get_or_insert_with(Descriptions::default);
                        target.groupings.extend(descriptions.groupings);
                        target.models.extend(descriptions.models);
                    }
                    Err(error) => eprintln!("autogen descriptions {}: {error:#}", path.display()),
                }
            }
        }
    }
    match &merged {
        Some(descriptions) => eprintln!(
            "autogen descriptions: {} grouping(s), {} model entr(ies) from XML",
            descriptions.groupings.len(),
            descriptions.models.len()
        ),
        None if spb_seen => eprintln!(
            "autogen descriptions: AutogenDescriptions.spb detected but not decoded \
             (no public property definition schema); tree sizes use the fallback"
        ),
        None => {}
    }
    merged.map(Arc::new)
}

struct Job {
    cells: Vec<((u32, u32), Tile)>,
    centre: [f64; 2],
}

pub(super) struct Stream {
    index: Arc<Index>,
    descriptions: Option<Arc<Descriptions>>,
    latitude: f64,
    longitude: f64,
    radius: f64,
    tiles: HashMap<(u32, u32), Tile>,
    centre: [f64; 2],
    pending: Option<mpsc::Receiver<Job>>,
    retry_at: Instant,
    terrain_changed: bool,
    reported_library_objects: usize,
}

impl Stream {
    fn new(arguments: &Arguments) -> Self {
        let index = index_directories(&texture_directories(arguments));
        eprintln!(
            "autogen: indexed {} photo cell(s), {} land-class texture(s), {} unrecognised annotation(s)",
            index.photo.len(),
            index.landclass.len(),
            index.unrecognised
        );
        Self {
            index: Arc::new(index),
            descriptions: load_descriptions(arguments),
            latitude: arguments.latitude,
            longitude: arguments.longitude,
            radius: (arguments.scenery_radius_km * 1000.0).min(MAX_RADIUS_M),
            tiles: HashMap::new(),
            centre: [0.0, 0.0],
            pending: None,
            retry_at: Instant::now(),
            terrain_changed: false,
            reported_library_objects: 0,
        }
    }

    /// The terrain mesh was replaced; land-class cells that had
    /// no texture set may resolve now.
    pub(super) fn terrain_replaced(&mut self) {
        self.terrain_changed = true;
    }

    fn desired(&self, east: f64, north: f64) -> Vec<Qmid> {
        let Ok(origin) = crate::navigation::Origin::new(self.latitude, self.longitude) else {
            return Vec::new();
        };
        let Ok((latitude, longitude)) = origin.position(north, east) else {
            return Vec::new();
        };
        esp_terrain::autogen::cells_near(latitude, longitude, self.radius)
    }

    fn missing(&self, east: f64, north: f64) -> Vec<Qmid> {
        self.desired(east, north)
            .into_iter()
            .filter(|cell| !self.tiles.contains_key(&(cell.u(), cell.v())))
            .collect()
    }

    /// Synchronous first load around the start position.
    fn load_initial(&mut self, terrain: Option<&esp_terrain::mesh::Mesh>) -> Loaded {
        let cells = self.missing(0.0, 0.0);
        let job = load_cells(
            &self.index,
            self.descriptions.as_deref(),
            self.latitude,
            self.longitude,
            [0.0, 0.0],
            self.radius,
            terrain,
            &cells,
        );
        self.merge(job);
        let library_objects = self
            .tiles
            .values()
            .flat_map(|tile| tile.library_objects.iter().copied())
            .filter(|object| object.centre[0].hypot(object.centre[2]) <= self.radius)
            .collect();
        Loaded {
            autogen: self.assemble([0.0, 0.0]),
            library_objects,
        }
    }

    /// Poll the worker and start a new selection when the
    /// aircraft has moved a cell or the terrain changed.
    /// Returns replacement instances when tiles changed.
    pub(super) fn update(
        &mut self,
        east: f64,
        north: f64,
        terrain: Option<&Arc<esp_terrain::mesh::Mesh>>,
    ) -> Option<esp_render::Autogen> {
        let mut changed = false;
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(job) => {
                    self.pending = None;
                    self.centre = job.centre;
                    self.merge(job);
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    eprintln!("autogen streaming: worker disconnected");
                    self.pending = None;
                    self.retry_at = Instant::now() + Duration::from_secs(10);
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let moved = (east - self.centre[0]).hypot(north - self.centre[1]) > RELOAD_M;
        if self.pending.is_none()
            && Instant::now() >= self.retry_at
            && (moved || self.terrain_changed)
            && east.is_finite()
            && north.is_finite()
        {
            if self.terrain_changed {
                // Cells placed without a texture set, or with a
                // stale one, get another chance. Photo cells and
                // resolved land-class cells are kept.
                self.tiles.retain(|_, tile| tile.source != Source::None);
                self.terrain_changed = false;
            }
            let cells = self.missing(east, north);
            if cells.is_empty() {
                self.centre = [east, north];
            } else {
                let (index, descriptions) = (Arc::clone(&self.index), self.descriptions.clone());
                let (latitude, longitude, radius) = (self.latitude, self.longitude, self.radius);
                let terrain = terrain.cloned();
                let (sender, receiver) = mpsc::channel();
                self.pending = Some(receiver);
                std::thread::spawn(move || {
                    let job = load_cells(
                        &index,
                        descriptions.as_deref(),
                        latitude,
                        longitude,
                        [east, north],
                        radius,
                        terrain.as_deref(),
                        &cells,
                    );
                    let _ = sender.send(job);
                });
            }
        }
        changed.then(|| self.assemble([east, north]))
    }

    fn merge(&mut self, job: Job) {
        let loaded = job.cells.len();
        for (key, tile) in job.cells {
            self.tiles.insert(key, tile);
        }
        let evicted = self.evict(job.centre);
        let (mut photo, mut landclass, mut fallback, mut failed) = (0, 0, 0, 0);
        let (mut scaled, mut library) = (0, 0);
        for tile in self.tiles.values() {
            match tile.source {
                Source::Photo => photo += 1,
                Source::LandClass { fallback_variant } => {
                    landclass += 1;
                    fallback += usize::from(fallback_variant);
                }
                Source::None => {}
            }
            failed += usize::from(tile.failed);
            scaled += tile.description_scaled_trees;
            library += tile.library_objects.len();
        }
        if library > self.reported_library_objects {
            eprintln!(
                "autogen: {} library object(s) in streamed tiles are not placed; \
                 only the start area library objects are",
                library - self.reported_library_objects
            );
            self.reported_library_objects = library;
        }
        eprintln!(
            "autogen: {loaded} tile(s) loaded, {evicted} evicted, {} resident \
             ({photo} photo, {landclass} land-class, {fallback} fallback variation, \
             {failed} failed, {scaled} description-scaled tree(s))",
            self.tiles.len()
        );
    }

    fn evict(&mut self, centre: [f64; 2]) -> usize {
        let before = self.tiles.len();
        let limit = self.radius + EVICT_MARGIN_M;
        self.tiles.retain(|_, tile| {
            (tile.centre[0] - centre[0]).hypot(tile.centre[1] - centre[1]) <= limit
        });
        if self.tiles.len() > MAX_TILES {
            let mut keys: Vec<((u32, u32), f64)> = self
                .tiles
                .iter()
                .map(|(key, tile)| {
                    (
                        *key,
                        (tile.centre[0] - centre[0]).hypot(tile.centre[1] - centre[1]),
                    )
                })
                .collect();
            keys.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (key, _) in keys.into_iter().take(self.tiles.len() - MAX_TILES) {
                self.tiles.remove(&key);
            }
        }
        before - self.tiles.len()
    }

    fn assemble(&self, centre: [f64; 2]) -> esp_render::Autogen {
        let mut autogen = esp_render::Autogen::default();
        let mut dropped_trees = 0;
        for tile in self.tiles.values() {
            dropped_trees += tile.dropped_trees;
            autogen.buildings.extend(
                tile.buildings
                    .iter()
                    .filter(|instance| within(instance, centre, self.radius))
                    .copied(),
            );
            autogen.trees.extend(
                tile.trees
                    .iter()
                    .filter(|instance| within(instance, centre, self.radius))
                    .copied(),
            );
        }
        let dropped = cap(&mut autogen.buildings, MAX_BUILDINGS, centre)
            + cap(&mut autogen.trees, MAX_TREES, centre);
        eprintln!(
            "autogen: {} building(s), {} tree(s) within {:.0} m; {} over caps",
            autogen.buildings.len(),
            autogen.trees.len(),
            self.radius,
            dropped + dropped_trees
        );
        autogen
    }
}

fn within(instance: &esp_render::AutogenInstance, centre: [f64; 2], radius: f64) -> bool {
    (instance.centre[0] - centre[0]).hypot(instance.centre[2] - centre[1]) <= radius
}

#[allow(clippy::too_many_arguments)]
fn load_cells(
    index: &Index,
    descriptions: Option<&Descriptions>,
    latitude: f64,
    longitude: f64,
    centre: [f64; 2],
    radius: f64,
    terrain: Option<&esp_terrain::mesh::Mesh>,
    cells: &[Qmid],
) -> Job {
    let height = |east: f64, north: f64| {
        terrain
            .and_then(|mesh| mesh.height(east, north))
            .unwrap_or(0.0)
    };
    let texture = |east: f64, north: f64| terrain.and_then(|mesh| mesh.texture_set(east, north));
    let mut loaded = Vec::with_capacity(cells.len());
    for cell in cells {
        let tile = load_tile(
            index,
            descriptions,
            latitude,
            longitude,
            centre,
            radius,
            &height,
            &texture,
            *cell,
        );
        loaded.push(((cell.u(), cell.v()), tile));
    }
    Job {
        cells: loaded,
        centre,
    }
}

#[allow(clippy::too_many_arguments)]
fn load_tile(
    index: &Index,
    descriptions: Option<&Descriptions>,
    latitude: f64,
    longitude: f64,
    centre: [f64; 2],
    radius: f64,
    height: &dyn Fn(f64, f64) -> f64,
    texture: &dyn Fn(f64, f64) -> Option<TextureSet>,
    cell: Qmid,
) -> Tile {
    let bounds = cell.bounds();
    let cell_centre = {
        let origin = crate::navigation::Origin::new(latitude, longitude);
        match origin.and_then(|origin| {
            origin.local_position(
                (bounds.north + bounds.south) * 0.5,
                (bounds.west + bounds.east) * 0.5,
            )
        }) {
            Ok((north, east)) => [east, north],
            Err(_) => centre,
        }
    };
    let mut tile = Tile {
        centre: cell_centre,
        ..Tile::default()
    };
    let (path, source) = if let Some(path) = index.photo.get(&(cell.u(), cell.v())) {
        (path.clone(), Source::Photo)
    } else {
        let Some(set) = texture(cell_centre[0], cell_centre[1]) else {
            return tile;
        };
        let Some(variants) = index.landclass.get(&(set.number, set.region)) else {
            return tile;
        };
        // Variation 1 is what the ground renderer draws; any
        // other variation is a labelled fallback.
        let (variant, path) = variants
            .iter()
            .find(|(variant, _)| *variant == 1)
            .unwrap_or(&variants[0]);
        (
            path.clone(),
            Source::LandClass {
                fallback_variant: *variant != 1,
            },
        )
    };
    tile.source = source;
    let annotation = match std::fs::read(&path)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| Ok(esp_formats::autogen::Annotation::parse(&bytes)?))
    {
        Ok(annotation) => annotation,
        Err(error) => {
            eprintln!("autogen {}: {error:#}", path.display());
            tile.failed = true;
            return tile;
        }
    };
    // Place the whole cell even when its fringe is past the
    // radius; assembly filters to the radius around the
    // aircraft, and the retained tile serves re-entry.
    match esp_terrain::autogen::place_with_descriptions(
        &annotation,
        cell,
        latitude,
        longitude,
        centre,
        radius + 2_000.0,
        height,
        descriptions,
    ) {
        Ok(placed) => {
            tile.buildings = placed.buildings.iter().map(convert).collect();
            tile.trees = placed.trees.iter().map(convert).collect();
            tile.library_objects = placed.library_objects;
            tile.dropped_trees = placed.dropped_trees;
            tile.description_scaled_trees = placed.description_scaled_trees;
        }
        Err(error) => {
            eprintln!("autogen {}: {error:#}", path.display());
            tile.failed = true;
        }
    }
    tile
}

pub(super) fn load(
    arguments: &Arguments,
    terrain: Option<&esp_terrain::mesh::Mesh>,
) -> (Loaded, Stream) {
    let mut stream = Stream::new(arguments);
    let loaded = stream.load_initial(terrain);
    (loaded, stream)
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
fn cap(instances: &mut Vec<esp_render::AutogenInstance>, limit: usize, centre: [f64; 2]) -> usize {
    if instances.len() <= limit {
        return 0;
    }
    instances.sort_by(|a, b| {
        let distance = |instance: &esp_render::AutogenInstance| {
            (instance.centre[0] - centre[0]).hypot(instance.centre[2] - centre[1])
        };
        distance(a).total_cmp(&distance(b))
    });
    let dropped = instances.len() - limit;
    instances.truncate(limit);
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(label: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = label.to_vec();
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    /// One building and one vegetation rectangle per file.
    fn annotation_bytes() -> Vec<u8> {
        let floats = |values: &[f32]| {
            values
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>()
        };
        let mut gblr = vec![0u8; 16];
        gblr.extend(floats(&[-0.05, -0.05, 0.1, 0.0, 0.1, 0.1]));
        let mut vgre = vec![0u8; 16];
        vgre.extend(floats(&[-0.5, 0.1, 0.1, 0.1]));
        let body = [
            chunk(b"GBLD", &chunk(b"GBLR", &gblr)),
            chunk(b"VGRG", &chunk(b"VGRE", &vgre)),
        ]
        .concat();
        let mut out = b"RIFF".to_vec();
        out.extend(((body.len() + 4) as u32).to_le_bytes());
        out.extend(b"AGNX");
        out.extend(body);
        out
    }

    fn cell_name(cell: Qmid) -> String {
        let mut name = String::new();
        for bit in (0..15).rev() {
            let digit = (((cell.v() >> bit) & 1) << 1) | ((cell.u() >> bit) & 1);
            name.push(char::from(b'0' + digit as u8));
        }
        format!("{name}an.agn")
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("openesp-autogen-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn stream(index: Index, radius: f64) -> Stream {
        Stream {
            index: Arc::new(index),
            descriptions: None,
            latitude: 41.17,
            longitude: 40.84,
            radius,
            tiles: HashMap::new(),
            centre: [0.0, 0.0],
            pending: None,
            retry_at: Instant::now(),
            terrain_changed: false,
            reported_library_objects: 0,
        }
    }

    #[test]
    fn streams_photo_tiles_as_the_aircraft_moves() {
        let dir = temp_dir("photo");
        // Annotate every cell in a 6 km circle around the start
        // and another around a point 20 km east.
        let origin = crate::navigation::Origin::new(41.17, 40.84).unwrap();
        let (east_lat, east_lon) = origin.position(0.0, 20_000.0).unwrap();
        let mut written = 0;
        for cell in esp_terrain::autogen::cells_near(41.17, 40.84, 6_000.0)
            .into_iter()
            .chain(esp_terrain::autogen::cells_near(
                east_lat, east_lon, 6_000.0,
            ))
        {
            let path = dir.join(cell_name(cell));
            if !path.exists() {
                std::fs::write(&path, annotation_bytes()).unwrap();
                written += 1;
            }
        }
        assert!(written > 50, "{written}");
        let index = index_directories(std::slice::from_ref(&dir));
        assert_eq!(index.photo.len(), written);
        let mut stream = stream(index, 6_000.0);
        let loaded = stream.load_initial(None);
        assert!(loaded.autogen.buildings.len() > 50);
        assert!(loaded.autogen.buildings.len() <= stream.tiles.len());
        assert!(!loaded.autogen.trees.is_empty());
        let start_tiles = stream.tiles.len();
        assert!(start_tiles <= MAX_TILES);
        // Staying put loads nothing new.
        assert!(stream.update(100.0, 0.0, None).is_none());
        // Flying 20 km east streams the far tiles in on the
        // worker and evicts the start tiles.
        assert!(stream.update(20_000.0, 0.0, None).is_none());
        let deadline = Instant::now() + Duration::from_secs(30);
        let autogen = loop {
            if let Some(autogen) = stream.update(20_000.0, 0.0, None) {
                break autogen;
            }
            assert!(Instant::now() < deadline, "autogen worker did not finish");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(!autogen.buildings.is_empty());
        assert!(
            autogen
                .buildings
                .iter()
                .all(|building| (building.centre[0] - 20_000.0).abs() < 7_000.0),
            "buildings should follow the aircraft"
        );
        assert!(stream.tiles.len() <= MAX_TILES);
        assert!(
            stream
                .tiles
                .values()
                .all(|tile| (tile.centre[0] - 20_000.0).hypot(tile.centre[1]) <= 9_000.0),
            "start tiles should be evicted"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn places_land_class_annotations_by_texture_set() {
        let dir = temp_dir("landclass");
        std::fs::write(dir.join("001b2an3.agn"), annotation_bytes()).unwrap();
        std::fs::write(dir.join("002b2an1.agn"), annotation_bytes()).unwrap();
        std::fs::write(dir.join("junk.agn"), annotation_bytes()).unwrap();
        let index = index_directories(std::slice::from_ref(&dir));
        assert_eq!(index.landclass.len(), 2);
        assert_eq!(index.unrecognised, 1);
        let cell = esp_terrain::autogen::cells_near(41.17, 40.84, 1_000.0)[0];
        let flat = |_east: f64, _north: f64| 0.0;
        let load = |number: u16| {
            load_tile(
                &index,
                None,
                41.17,
                40.84,
                [0.0, 0.0],
                6_000.0,
                &flat,
                &|_east, _north| Some(TextureSet { number, region: 1 }),
                cell,
            )
        };
        // Only variation 3 exists for texture 1: placed, but
        // labelled a fallback variation.
        let fallback = load(1);
        assert_eq!(
            fallback.source,
            Source::LandClass {
                fallback_variant: true
            }
        );
        assert_eq!(fallback.buildings.len(), 1);
        assert!(!fallback.trees.is_empty());
        let exact = load(2);
        assert_eq!(
            exact.source,
            Source::LandClass {
                fallback_variant: false
            }
        );
        // A texture with no annotation, and no texture at all,
        // both place nothing.
        assert_eq!(load(9).source, Source::None);
        let none = load_tile(
            &index,
            None,
            41.17,
            40.84,
            [0.0, 0.0],
            6_000.0,
            &flat,
            &|_east, _north| None,
            cell,
        );
        assert_eq!(none.source, Source::None);
        assert!(none.buildings.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cap_keeps_the_nearest_instances() {
        let make = |east: f64| esp_render::AutogenInstance {
            centre: [east, 0.0, 0.0],
            size: [1.0; 3],
            axis: [1.0, 0.0],
            colour: [0.0; 3],
        };
        let mut instances = vec![make(300.0), make(100.0), make(200.0)];
        assert_eq!(cap(&mut instances, 2, [0.0, 0.0]), 1);
        assert_eq!(
            instances.iter().map(|i| i.centre[0]).collect::<Vec<_>>(),
            [100.0, 200.0]
        );
        // The centre follows the aircraft, not the origin.
        let mut instances = vec![make(300.0), make(100.0), make(200.0)];
        assert_eq!(cap(&mut instances, 1, [1_000.0, 0.0]), 2);
        assert_eq!(instances[0].centre[0], 300.0);
        assert_eq!(cap(&mut instances, 5, [0.0, 0.0]), 0);
    }
}
