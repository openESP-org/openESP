//! Renderer-ready world scene: DEM terrain grid, draped imagery,
//! building footprints, airport flatten and water mask, built from
//! the rolling cache through a prioritised fetch queue. Synthetic
//! fallback data is labelled as such and never passed off as real.

use anyhow::{Context, Result, ensure};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::cache::{RollingCache, TileKey};
use crate::dem::DemTile;
use crate::source::{self, Source};
use crate::tile::{Bounds, TileId};

#[derive(Clone, Debug)]
pub struct FetchJob {
    pub source_id: &'static str,
    pub tile: TileId,
    pub distance_m: f64,
}

pub type FetchOutcome = (HashMap<(String, TileId), Vec<u8>>, Vec<String>);

/// Nearest-first fetch queue with dedupe. Processing is budgeted so
/// a frame never stalls on the network; cache hits are free.
#[derive(Default)]
pub struct FetchQueue {
    jobs: VecDeque<FetchJob>,
    seen: HashSet<(String, TileId)>,
}

impl FetchQueue {
    pub fn push(&mut self, source: &Source, tile: TileId, distance_m: f64) {
        if self.seen.insert((source.id.to_string(), tile)) {
            self.jobs.push_back(FetchJob {
                source_id: source.id,
                tile,
                distance_m,
            });
        }
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Fetch up to `budget` network tiles (cache hits do not count).
    /// Returns fetched bytes keyed by source and tile, plus errors
    /// for tiles that failed so callers can fall back per tile.
    pub fn process(
        &mut self,
        cache: &mut RollingCache,
        budget: usize,
        offline: bool,
    ) -> FetchOutcome {
        let mut jobs: Vec<_> = self.jobs.drain(..).collect();
        jobs.sort_by(|a, b| a.distance_m.total_cmp(&b.distance_m));
        let mut done = HashMap::new();
        let mut errors = Vec::new();
        let mut spent = 0;
        for job in jobs {
            let Some(src) = source::by_id(job.source_id) else {
                continue;
            };
            let key = TileKey::new(src, job.tile);
            let cached = cache.contains(&key);
            if !cached && (offline || spent >= budget) {
                if offline {
                    errors.push(format!("{} {:?} not in cache (offline)", src.id, job.tile));
                } else {
                    self.jobs.push_back(job);
                }
                continue;
            }
            match crate::fetch_tile(cache, src, job.tile) {
                Ok(bytes) => {
                    if !cached {
                        spent += 1;
                    }
                    done.insert((src.id.to_string(), job.tile), bytes);
                }
                Err(error) => errors.push(format!("{} {:?}: {error:#}", src.id, job.tile)),
            }
        }
        (done, errors)
    }
}

/// Airport flatten: local east/north polygon held at airport height,
/// blended back to DEM over `blend_m` so runways sit flat and the
/// surrounding terrain does not cliff.
#[derive(Clone, Debug)]
pub struct Flatten {
    pub polygon: Vec<[f64; 2]>,
    pub height_msl: f64,
    pub blend_m: f64,
}

impl Flatten {
    pub fn apply(&self, east: f64, north: f64, height: f64) -> f64 {
        if self.polygon.len() < 3 {
            return height;
        }
        let inside = point_in_polygon([east, north], &self.polygon);
        let distance = polygon_distance([east, north], &self.polygon);
        let weight = if inside {
            1.0
        } else if self.blend_m > 0.0 {
            (1.0 - distance / self.blend_m).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let weight = weight * weight * (3.0 - 2.0 * weight);
        height + (self.height_msl - height) * weight
    }

    pub fn excludes(&self, east: f64, north: f64, margin_m: f64) -> bool {
        self.polygon.len() >= 3
            && (point_in_polygon([east, north], &self.polygon)
                || polygon_distance([east, north], &self.polygon) < margin_m)
    }
}

fn point_in_polygon(point: [f64; 2], polygon: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let (xi, yi) = (polygon[i][0], polygon[i][1]);
        let (xj, yj) = (polygon[j][0], polygon[j][1]);
        if (yi > point[1]) != (yj > point[1])
            && point[0] < (xj - xi) * (point[1] - yi) / (yj - yi) + xi
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn polygon_distance(point: [f64; 2], polygon: &[[f64; 2]]) -> f64 {
    let mut best = f64::MAX;
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        let ab = [b[0] - a[0], b[1] - a[1]];
        let t = if ab[0] * ab[0] + ab[1] * ab[1] > 0.0 {
            ((point[0] - a[0]) * ab[0] + (point[1] - a[1]) * ab[1])
                / (ab[0] * ab[0] + ab[1] * ab[1])
        } else {
            0.0
        }
        .clamp(0.0, 1.0);
        let dx = point[0] - (a[0] + ab[0] * t);
        let dy = point[1] - (a[1] + ab[1] * t);
        best = best.min((dx * dx + dy * dy).sqrt());
    }
    best
}

#[derive(Clone, Debug)]
pub struct Building {
    /// Local east, ground height relative to reference, north.
    pub centre: [f64; 3],
    pub size: [f32; 3],
    pub axis: [f32; 2],
    pub colour: [f32; 3],
}

/// Parse building footprints from GeoJSON (Overture/OSM exports).
/// Polygon and MultiPolygon features, height from `height`,
/// `building:levels`/`num_floors` times 3 m, else 8 m. Footprints
/// inside the airport flatten exclusion are dropped.
pub fn buildings_from_geojson(
    text: &str,
    origin_lat: f64,
    origin_lon: f64,
    reference_msl: f64,
    height_at: &dyn Fn(f64, f64) -> f64,
    flatten: Option<&Flatten>,
) -> Result<Vec<Building>> {
    let root: serde_json::Value = serde_json::from_str(text).context("parsing GeoJSON")?;
    let features = root
        .get("features")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_else(|| vec![root.clone()]);
    let cos_lat = origin_lat.to_radians().cos();
    let local = |lon: f64, lat: f64| {
        [
            (lon - origin_lon) * 111_320.0 * cos_lat,
            (lat - origin_lat) * 110_540.0,
        ]
    };
    let mut buildings = Vec::new();
    for feature in &features {
        let props = feature.get("properties");
        let height = props
            .and_then(|p| p.get("height"))
            .and_then(|v| v.as_f64())
            .or_else(|| {
                ["building:levels", "num_floors", "levels"]
                    .iter()
                    .find_map(|key| props.and_then(|p| p.get(key)).and_then(|v| v.as_f64()))
                    .map(|floors| floors * 3.0)
            })
            .unwrap_or(8.0)
            .clamp(2.0, 400.0);
        let geometry = feature.get("geometry").unwrap_or(feature);
        let polygons: Vec<Vec<[f64; 2]>> = match geometry.get("type").and_then(|v| v.as_str()) {
            Some("Polygon") => geometry
                .get("coordinates")
                .and_then(|v| v.as_array())
                .map(|rings| vec![parse_ring(rings.first())])
                .unwrap_or_default(),
            Some("MultiPolygon") => geometry
                .get("coordinates")
                .and_then(|v| v.as_array())
                .map(|polys| {
                    polys
                        .iter()
                        .filter_map(|poly| poly.as_array())
                        .map(|rings| parse_ring(rings.first()))
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        for ring in polygons {
            if ring.len() < 3 {
                continue;
            }
            let points: Vec<[f64; 2]> = ring.iter().map(|p| local(p[0], p[1])).collect();
            let centre = [
                points.iter().map(|p| p[0]).sum::<f64>() / points.len() as f64,
                points.iter().map(|p| p[1]).sum::<f64>() / points.len() as f64,
            ];
            if flatten.is_some_and(|f| f.excludes(centre[0], centre[1], 30.0)) {
                continue;
            }
            // Principal axis from the longest edge, footprint extent
            // projected onto it and its perpendicular.
            let mut axis = [1.0f64, 0.0];
            let mut longest = 0.0;
            for i in 0..points.len() {
                let a = points[i];
                let b = points[(i + 1) % points.len()];
                let edge = [b[0] - a[0], b[1] - a[1]];
                let len = (edge[0] * edge[0] + edge[1] * edge[1]).sqrt();
                if len > longest {
                    longest = len;
                    axis = [edge[0] / len, edge[1] / len];
                }
            }
            let extent = |dir: [f64; 2]| {
                let values: Vec<f64> = points
                    .iter()
                    .map(|p| (p[0] - centre[0]) * dir[0] + (p[1] - centre[1]) * dir[1])
                    .collect();
                values.iter().cloned().fold(f64::MIN, f64::max)
                    - values.iter().cloned().fold(f64::MAX, f64::min)
            };
            let width = extent(axis).clamp(3.0, 300.0) as f32;
            let depth = extent([-axis[1], axis[0]]).clamp(3.0, 300.0) as f32;
            let shade =
                0.72 + ((centre[0] * 12.9898 + centre[1] * 78.233).sin() * 0.5 + 0.5) * 0.28;
            buildings.push(Building {
                centre: [
                    centre[0],
                    height_at(centre[0], centre[1]) - reference_msl,
                    centre[1],
                ],
                size: [width, height as f32, depth],
                axis: [axis[0] as f32, axis[1] as f32],
                colour: [
                    0.78 * shade as f32,
                    0.74 * shade as f32,
                    0.70 * shade as f32,
                ],
            });
        }
    }
    Ok(buildings)
}

fn parse_ring(value: Option<&serde_json::Value>) -> Vec<[f64; 2]> {
    value
        .and_then(|v| v.as_array())
        .map(|points| {
            points
                .iter()
                .filter_map(|p| p.as_array())
                .filter_map(|p| Some([p.first()?.as_f64()?, p.get(1)?.as_f64()?]))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct ImageryTile {
    pub bounds: Bounds,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct SceneStats {
    pub dem_tiles: usize,
    pub imagery_tiles: usize,
    pub synthetic_tiles: usize,
    pub water_fraction: f64,
    pub height_range: (f64, f64),
    pub errors: Vec<String>,
}

pub struct WorldScene {
    /// Grid side, vertices row-major south to north, east ascending.
    pub side: usize,
    pub radius_m: f64,
    pub reference_msl: f64,
    /// East, height relative to reference, north.
    pub vertices: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub indices: Vec<u32>,
    /// FSX land class per vertex: 0 water, 20 forest-ish, None open.
    pub land_classes: Vec<Option<u8>>,
    pub imagery: Vec<ImageryTile>,
    pub buildings: Vec<Building>,
    pub attribution: Vec<&'static str>,
    pub synthetic: bool,
    pub stats: SceneStats,
}

impl WorldScene {
    pub fn height(&self, east: f64, north: f64) -> Option<f64> {
        if east.abs() > self.radius_m || north.abs() > self.radius_m {
            return None;
        }
        let cells = self.side - 1;
        let x = ((east + self.radius_m) / (2.0 * self.radius_m) * cells as f64)
            .clamp(0.0, cells as f64);
        let z = ((north + self.radius_m) / (2.0 * self.radius_m) * cells as f64)
            .clamp(0.0, cells as f64);
        let x0 = (x.floor() as usize).min(cells - 1);
        let z0 = (z.floor() as usize).min(cells - 1);
        let h = |xx: usize, zz: usize| self.vertices[zz * self.side + xx][1];
        let (fx, fz) = (x - x0 as f64, z - z0 as f64);
        Some(
            h(x0, z0) * (1.0 - fx) * (1.0 - fz)
                + h(x0 + 1, z0) * fx * (1.0 - fz)
                + h(x0, z0 + 1) * (1.0 - fx) * fz
                + h(x0 + 1, z0 + 1) * fx * fz,
        )
    }
}

fn synthetic_height(east: f64, north: f64, reference: f64) -> f64 {
    // Labelled synthetic relief: rolling hills rising away from the
    // airport so the horizon is never a grey void offline.
    let distance = (east * east + north * north).sqrt();
    let rise = (distance / 30_000.0).powf(1.6) * 900.0;
    reference
        + rise
        + 120.0 * (east / 4200.0).sin() * (north / 5100.0).cos()
        + 45.0 * (east / 1300.0 + north / 1700.0).sin()
}

fn synthetic_imagery(tile: TileId) -> ImageryTile {
    let side = 64u32;
    let mut rgba = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let field = ((x / 8 + tile.x * 7) % 5) as u8;
            let patch = ((y / 8 + tile.y * 3) % 4) as u8;
            rgba.extend_from_slice(&[92 + field * 14, 118 + patch * 12, 64 + field * 6, 255]);
        }
    }
    ImageryTile {
        bounds: tile.bounds(),
        width: side,
        height: side,
        rgba,
    }
}

/// Build a world scene around an origin. DEM and imagery tiles are
/// fetched through the queue into the rolling cache; missing tiles
/// fall back to labelled synthetic relief per tile, never silently.
#[allow(clippy::too_many_arguments)]
pub fn build_scene(
    cache: &mut RollingCache,
    latitude: f64,
    longitude: f64,
    radius_m: f64,
    cells: usize,
    reference_msl: f64,
    flatten: Option<&Flatten>,
    offline: bool,
) -> Result<WorldScene> {
    ensure!(
        latitude.is_finite() && longitude.is_finite() && radius_m > 1000.0 && cells >= 16,
        "invalid world scene parameters"
    );
    let dem_source = source::by_id("aws-terrarium").unwrap();
    let imagery_source = source::by_id("eox-s2cloudless-2016").unwrap();
    // Zoom so one tile spans roughly a quarter of the scene diameter.
    let zoom = (8..=13)
        .find(|z| TileId::ground_resolution_m(latitude, *z) * 256.0 <= radius_m)
        .unwrap_or(13);
    let centre = TileId::from_lat_lon(latitude, longitude, zoom)?;
    let tile_span = TileId::ground_resolution_m(latitude, zoom) * 256.0;
    let ring_radius = ((radius_m / tile_span).ceil() as u32).clamp(1, 4);
    let mut queue = FetchQueue::default();
    let mut tiles = Vec::new();
    for dy in -(ring_radius as i64)..=(ring_radius as i64) {
        for dx in -(ring_radius as i64)..=(ring_radius as i64) {
            if let Some(tile) = centre.offset(dx, dy) {
                let distance = ((dx * dx + dy * dy) as f64).sqrt() * tile_span;
                queue.push(dem_source, tile, distance);
                queue.push(imagery_source, tile, distance + 1.0);
                tiles.push(tile);
            }
        }
    }
    let (fetched, errors) = queue.process(cache, 200, offline);
    let mut stats = SceneStats {
        errors,
        ..Default::default()
    };
    let mut dems: HashMap<TileId, DemTile> = HashMap::new();
    let mut imagery = Vec::new();
    for tile in &tiles {
        if let Some(bytes) = fetched.get(&(dem_source.id.to_string(), *tile)) {
            match DemTile::decode_terrarium(*tile, bytes) {
                Ok(dem) => {
                    dems.insert(*tile, dem);
                    stats.dem_tiles += 1;
                }
                Err(error) => stats.errors.push(format!("dem {tile:?}: {error:#}")),
            }
        }
        match fetched.get(&(imagery_source.id.to_string(), *tile)) {
            Some(bytes) => match image::load_from_memory(bytes) {
                Ok(image) => {
                    let rgba = image.to_rgba8();
                    let (width, height) = rgba.dimensions();
                    imagery.push(ImageryTile {
                        bounds: tile.bounds(),
                        width,
                        height,
                        rgba: rgba.into_raw(),
                    });
                    stats.imagery_tiles += 1;
                }
                Err(error) => stats.errors.push(format!("imagery {tile:?}: {error}")),
            },
            None => {
                imagery.push(synthetic_imagery(*tile));
                stats.synthetic_tiles += 1;
            }
        }
    }
    let synthetic = dems.is_empty();
    let cos_lat = latitude.to_radians().cos().max(0.01);
    let height_at = |east: f64, north: f64| -> f64 {
        let lat = latitude + north / 110_540.0;
        let lon = longitude + east / (111_320.0 * cos_lat);
        if let Ok(tile) = TileId::from_lat_lon(lat, lon, zoom)
            && let Some(dem) = dems.get(&tile)
        {
            let bounds = tile.bounds();
            let u = (lon - bounds.west) / (bounds.east - bounds.west);
            let v = (bounds.north - lat) / (bounds.north - bounds.south);
            return f64::from(dem.sample(u, v));
        }
        synthetic_height(east, north, reference_msl)
    };
    let side = cells + 1;
    let step = 2.0 * radius_m / cells as f64;
    let mut vertices = Vec::with_capacity(side * side);
    let mut land_classes = Vec::with_capacity(side * side);
    let mut water = 0usize;
    let mut range = (f64::MAX, f64::MIN);
    for row in 0..side {
        let north = -radius_m + row as f64 * step;
        for col in 0..side {
            let east = -radius_m + col as f64 * step;
            let mut height = height_at(east, north);
            let is_water = !synthetic && height <= 0.5;
            if is_water {
                height = height.clamp(-2.0, 0.0);
                water += 1;
            }
            if let Some(flatten) = flatten {
                height = flatten.apply(east, north, height);
            }
            range.0 = range.0.min(height);
            range.1 = range.1.max(height);
            land_classes.push(if is_water { Some(0) } else { None });
            vertices.push([east, height - reference_msl, north]);
        }
    }
    stats.water_fraction = water as f64 / vertices.len() as f64;
    stats.height_range = range;
    let mut normals = Vec::with_capacity(vertices.len());
    for row in 0..side {
        for col in 0..side {
            let h = |x: usize, z: usize| vertices[z * side + x][1];
            let dx = h((col + 1).min(cells), row) - h(col.saturating_sub(1), row);
            let dz = h(col, (row + 1).min(cells)) - h(col, row.saturating_sub(1));
            let n = [-dx, 2.0 * step, -dz];
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
            normals.push(n.map(|v| v / len));
        }
    }
    let mut indices = Vec::with_capacity(cells * cells * 6);
    for row in 0..cells {
        for col in 0..cells {
            let a = (row * side + col) as u32;
            let b = a + 1;
            let c = a + side as u32;
            let d = c + 1;
            indices.extend([a, c, d, a, d, b]);
        }
    }
    Ok(WorldScene {
        side,
        radius_m,
        reference_msl,
        vertices,
        normals,
        indices,
        land_classes,
        imagery,
        buildings: Vec::new(),
        attribution: crate::attribution_lines(&[dem_source, imagery_source]),
        synthetic,
        stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatten_holds_airport_and_blends() {
        let flatten = Flatten {
            polygon: vec![
                [-1000.0, -500.0],
                [1000.0, -500.0],
                [1000.0, 500.0],
                [-1000.0, 500.0],
            ],
            height_msl: 450.0,
            blend_m: 1000.0,
        };
        assert_eq!(flatten.apply(0.0, 0.0, 900.0), 450.0);
        let edge = flatten.apply(1500.0, 0.0, 900.0);
        assert!(edge > 450.0 && edge < 900.0, "{edge}");
        assert_eq!(flatten.apply(5000.0, 0.0, 900.0), 900.0);
        assert!(flatten.excludes(0.0, 0.0, 30.0));
        assert!(!flatten.excludes(5000.0, 0.0, 30.0));
    }

    #[test]
    fn geojson_buildings_extrude_and_exclude() {
        // Two invented footprints near LOWK, one inside the flatten.
        let text = r#"{"type":"FeatureCollection","features":[
          {"type":"Feature","properties":{"height":24},"geometry":{"type":"Polygon",
           "coordinates":[[[14.340,46.650],[14.341,46.650],[14.341,46.651],[14.340,46.651],[14.340,46.650]]]}},
          {"type":"Feature","properties":{"building:levels":3},"geometry":{"type":"Polygon",
           "coordinates":[[[14.330,46.640],[14.331,46.640],[14.331,46.641],[14.330,46.641],[14.330,46.640]]]}}
        ]}"#;
        let flatten = Flatten {
            polygon: vec![
                [-500.0, -500.0],
                [500.0, -500.0],
                [500.0, 500.0],
                [-500.0, 500.0],
            ],
            height_msl: 450.0,
            blend_m: 500.0,
        };
        let buildings =
            buildings_from_geojson(text, 46.6405, 14.3305, 450.0, &|_, _| 452.0, Some(&flatten))
                .unwrap();
        assert_eq!(buildings.len(), 1);
        assert_eq!(buildings[0].size[1], 24.0);
        assert!((buildings[0].centre[1] - 2.0).abs() < 1e-9);
    }

    #[test]
    fn offline_scene_is_labelled_synthetic_with_relief() {
        let dir = std::env::temp_dir().join(format!("esp-world-scene-{}", std::process::id()));
        let mut cache = RollingCache::open(&dir, 64 * 1024 * 1024).unwrap();
        let flatten = Flatten {
            polygon: vec![
                [-1500.0, -800.0],
                [1500.0, -800.0],
                [1500.0, 800.0],
                [-1500.0, 800.0],
            ],
            height_msl: 450.0,
            blend_m: 1500.0,
        };
        let scene = build_scene(
            &mut cache,
            46.6405,
            14.3305,
            30_000.0,
            64,
            450.0,
            Some(&flatten),
            true,
        )
        .unwrap();
        assert!(scene.synthetic);
        assert_eq!(scene.stats.dem_tiles, 0);
        assert!(scene.stats.synthetic_tiles > 0);
        assert!(!scene.imagery.is_empty());
        assert_eq!(scene.height(0.0, 0.0), Some(0.0));
        assert!(
            scene.stats.height_range.1 > 900.0,
            "{:?}",
            scene.stats.height_range
        );
        assert_eq!(scene.indices.len(), 64 * 64 * 6);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn queue_dedupes_and_refuses_stream_only() {
        let mut queue = FetchQueue::default();
        let dem = source::by_id("aws-terrarium").unwrap();
        let tile = TileId::new(11, 1100, 720).unwrap();
        queue.push(dem, tile, 10.0);
        queue.push(dem, tile, 5.0);
        assert_eq!(queue.len(), 1);
        let dir = std::env::temp_dir().join(format!("esp-world-queue-{}", std::process::id()));
        let mut cache = RollingCache::open(&dir, 1024 * 1024).unwrap();
        let google = source::by_id("google-photorealistic-3d-tiles").unwrap();
        assert!(crate::fetch_tile(&mut cache, google, tile).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
