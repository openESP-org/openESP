//! Turning autogen annotations into placed instances.
//!
//! Building heights follow the annotation height distribution and
//! vegetation areas are scattered with trees, both picked by a
//! hash of the position so the same file always places the same
//! objects. The simulator randomises these per session and takes
//! tree size and density from its autogen descriptions; without
//! those definitions the sizes here are the documented defaults
//! in spirit, not the exact stock values.

use anyhow::Result;
use esp_formats::autogen::{Annotation, Footprint};
use esp_formats::autogen_descriptions::Descriptions;
use esp_formats::bgl::qmid::Qmid;
use esp_nav::navigation::Origin;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    /// East, ground height, north in the local frame, metres.
    pub centre: [f64; 3],
    /// Width along axis, height, depth across axis, metres.
    pub size: [f32; 3],
    /// Width axis as (east, north) unit vector.
    pub axis: [f32; 2],
    pub colour: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LibraryPlacement {
    pub guid: Uuid,
    pub centre: [f64; 3],
    /// Clockwise from true north, radians.
    pub heading: f64,
    pub width: f32,
    pub depth: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placed {
    pub buildings: Vec<Instance>,
    pub trees: Vec<Instance>,
    pub library_objects: Vec<LibraryPlacement>,
    /// Trees dropped by the per-file cap.
    pub dropped_trees: usize,
    /// Trees whose size came from an autogen description
    /// grouping rather than the fallback size.
    pub description_scaled_trees: usize,
}

/// LOD13 cells (QMID level 15, the land-class grid) whose area
/// intersects a circle, nearest centre first. Streaming loads
/// in this order so the closest tiles land first.
pub fn cells_near(latitude: f64, longitude: f64, radius_m: f64) -> Vec<Qmid> {
    if !latitude.is_finite() || !longitude.is_finite() || !radius_m.is_finite() || radius_m < 0.0 {
        return Vec::new();
    }
    let radius_m = radius_m.min(60_000.0);
    // Level 15 cell size in degrees; one spare cell each way
    // covers the conservative margin in Bounds::near.
    let (cell_lon, cell_lat) = (120.0 / 8192.0, 90.0 / 8192.0);
    let lat_span = (radius_m / 100_000.0 / cell_lat).ceil() as i64 + 1;
    let cos = latitude.to_radians().cos().abs().max(0.01);
    let lon_span = (radius_m / 100_000.0 / cos / cell_lon).ceil() as i64 + 1;
    let centre_u = ((longitude + 180.0) / cell_lon).floor() as i64;
    let centre_v = ((90.0 - latitude) / cell_lat).floor() as i64;
    let columns = 3i64 << 13;
    let rows = 2i64 << 13;
    let mut cells = Vec::new();
    for v in (centre_v - lat_span)..=(centre_v + lat_span) {
        if !(0..rows).contains(&v) {
            continue;
        }
        for u in (centre_u - lon_span)..=(centre_u + lon_span) {
            let Some(cell) = Qmid::new(15, u.rem_euclid(columns) as u32, v as u32) else {
                continue;
            };
            if cell.bounds().near(latitude, longitude, radius_m) {
                cells.push(cell);
            }
        }
    }
    cells.sort_by(|a, b| {
        let distance = |cell: &Qmid| {
            let bounds = cell.bounds();
            let lat = (bounds.north + bounds.south) * 0.5 - latitude;
            let mut lon = (bounds.west + bounds.east) * 0.5 - longitude;
            lon = (lon + 540.0).rem_euclid(360.0) - 180.0;
            lat.hypot(lon * cos)
        };
        distance(a).total_cmp(&distance(b))
    });
    cells.dedup();
    cells
}

const MAX_TREES_PER_FILE: usize = 20_000;
// Linear-space wall colours.
const WALLS: [[f32; 3]; 6] = [
    [0.35, 0.27, 0.20],
    [0.27, 0.13, 0.08],
    [0.45, 0.38, 0.27],
    [0.20, 0.20, 0.19],
    [0.40, 0.24, 0.13],
    [0.30, 0.30, 0.26],
];

fn hash(x: f64, z: f64, salt: u64) -> f64 {
    let mut state = (x * 8.0).round() as i64 as u64
        ^ ((z * 8.0).round() as i64 as u64).rotate_left(32)
        ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    state ^= state >> 30;
    state = state.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    state ^= state >> 27;
    state = state.wrapping_mul(0x94d0_49bb_1331_11eb);
    state ^= state >> 31;
    (state >> 11) as f64 / (1u64 << 53) as f64
}

struct Frame {
    origin: Origin,
    bounds: esp_formats::bgl::qmid::Bounds,
}

impl Frame {
    /// Centre-relative cell fractions to local (east, north).
    fn centre_relative(&self, point: [f32; 2]) -> Result<(f64, f64)> {
        let latitude = (self.bounds.north + self.bounds.south) * 0.5
            - f64::from(point[1]) * (self.bounds.north - self.bounds.south);
        let longitude = (self.bounds.west + self.bounds.east) * 0.5
            + f64::from(point[0]) * (self.bounds.east - self.bounds.west);
        let (north, east) = self.origin.local_position(latitude, longitude)?;
        Ok((east, north))
    }

    /// North-west-relative cell fractions to local (east, north).
    fn corner_relative(&self, point: [f32; 2]) -> Result<(f64, f64)> {
        let latitude =
            self.bounds.north - f64::from(point[1]) * (self.bounds.north - self.bounds.south);
        let longitude =
            self.bounds.west + f64::from(point[0]) * (self.bounds.east - self.bounds.west);
        let (north, east) = self.origin.local_position(latitude, longitude)?;
        Ok((east, north))
    }

    fn cell_size(&self) -> Result<(f64, f64)> {
        let (west, south) = self.corner_relative([0.0, 1.0])?;
        let (east, north) = self.corner_relative([1.0, 0.0])?;
        Ok(((east - west).abs(), (north - south).abs()))
    }
}

fn building_height(annotation: &Annotation, east: f64, north: f64) -> f32 {
    let weights = annotation.building_heights.unwrap_or([10, 10, 10, 10]);
    let total: i32 = weights.iter().sum();
    let bands = [(1.0, 2.0), (3.0, 5.0), (6.0, 8.0), (9.0, 12.0)];
    let (low, high) = if total <= 0 {
        bands[0]
    } else {
        let mut pick = hash(east, north, 1) * f64::from(total);
        let mut band = bands[3];
        for (weight, candidate) in weights.iter().zip(bands) {
            if pick < f64::from(*weight) {
                band = candidate;
                break;
            }
            pick -= f64::from(*weight);
        }
        band
    };
    let floors = low + hash(east, north, 2) * (high - low + 1.0);
    (floors.floor().min(high) * 3.1 + 0.6) as f32
}

/// Centre (east, north), size (width, depth), width axis.
type Box2 = ([f64; 2], [f32; 2], [f32; 2]);

fn footprint_box(frame: &Frame, footprint: &Footprint) -> Result<Option<Box2>> {
    let first = frame.centre_relative(footprint.position)?;
    let second = frame.centre_relative([
        footprint.position[0] + footprint.direction[0],
        footprint.position[1] + footprint.direction[1],
    ])?;
    let opposite = frame.centre_relative([
        footprint.position[0] + footprint.offset[0],
        footprint.position[1] + footprint.offset[1],
    ])?;
    let axis = [second.0 - first.0, second.1 - first.1];
    let width = axis[0].hypot(axis[1]);
    let depth_edge = [opposite.0 - second.0, opposite.1 - second.1];
    let depth = depth_edge[0].hypot(depth_edge[1]);
    if !(0.5..=500.0).contains(&width) || !(0.5..=500.0).contains(&depth) {
        return Ok(None);
    }
    let centre = [(first.0 + opposite.0) * 0.5, (first.1 + opposite.1) * 0.5];
    Ok(Some((
        centre,
        [width as f32, depth as f32],
        [(axis[0] / width) as f32, (axis[1] / width) as f32],
    )))
}

/// Place one annotation file. Instances whose centre is beyond
/// `radius_m` from the local origin are culled. `height` gives
/// the ground height at an (east, north) position.
pub fn place(
    annotation: &Annotation,
    cell: Qmid,
    latitude: f64,
    longitude: f64,
    radius_m: f64,
    height: &dyn Fn(f64, f64) -> f64,
) -> Result<Placed> {
    place_with_descriptions(
        annotation,
        cell,
        latitude,
        longitude,
        [0.0, 0.0],
        radius_m,
        height,
        None,
    )
}

/// As `place`, culling around an east/north centre instead of
/// the local origin, with tree sizes scaled by the autogen
/// description grouping for each vegetation class where one
/// resolves. The base size stays the fallback documented at
/// the top of this module; only the relative scale is real.
#[allow(clippy::too_many_arguments)]
pub fn place_with_descriptions(
    annotation: &Annotation,
    cell: Qmid,
    latitude: f64,
    longitude: f64,
    centre: [f64; 2],
    radius_m: f64,
    height: &dyn Fn(f64, f64) -> f64,
    descriptions: Option<&Descriptions>,
) -> Result<Placed> {
    let frame = Frame {
        origin: Origin::new(latitude, longitude)?,
        bounds: cell.bounds(),
    };
    let mut placed = Placed::default();
    let near = |east: f64, north: f64| (east - centre[0]).hypot(north - centre[1]) <= radius_m;

    let mut add_building = |centre: [f64; 2], size: [f32; 2], axis: [f32; 2], height_m: f32| {
        if !near(centre[0], centre[1]) {
            return;
        }
        let pick = (hash(centre[0], centre[1], 3) * WALLS.len() as f64) as usize;
        placed.buildings.push(Instance {
            centre: [centre[0], height(centre[0], centre[1]), centre[1]],
            size: [size[0], height_m, size[1]],
            axis,
            colour: WALLS[pick.min(WALLS.len() - 1)],
        });
    };

    for building in &annotation.buildings {
        if let Some((centre, size, axis)) = footprint_box(&frame, &building.footprint)? {
            let height_m = building_height(annotation, centre[0], centre[1]);
            add_building(centre, size, axis, height_m);
        }
    }
    for row_house in &annotation.row_houses {
        if let Some((centre, size, axis)) = footprint_box(&frame, row_house)? {
            let height_m = 6.5 + (hash(centre[0], centre[1], 4) * 3.0) as f32;
            add_building(centre, size, axis, height_m);
        }
    }
    for poly in &annotation.poly_buildings {
        let points = poly
            .vertices
            .iter()
            .map(|vertex| frame.corner_relative(*vertex))
            .collect::<Result<Vec<_>>>()?;
        if let Some((centre, size, axis)) = polygon_box(&points) {
            // The extrusion profile GUID carries the storey count
            // in the simulator autogen definitions, which are not
            // decoded yet; fall back to the height distribution.
            let height_m = building_height(annotation, centre[0], centre[1]);
            add_building(centre, size, axis, height_m);
        }
    }
    for object in &annotation.library_objects {
        let footprint = Footprint {
            position: object.position,
            direction: object.direction,
            offset: object.offset.unwrap_or(object.direction),
        };
        if let Some((centre, size, axis)) = footprint_box(&frame, &footprint)?
            && near(centre[0], centre[1])
        {
            placed.library_objects.push(LibraryPlacement {
                guid: object.guid,
                centre: [centre[0], height(centre[0], centre[1]), centre[1]],
                heading: f64::from(axis[0]).atan2(f64::from(axis[1])),
                width: size[0],
                depth: size[1],
            });
        }
    }

    let (cell_width, cell_height) = frame.cell_size()?;
    let spacing = match &annotation.fs9_vegetation {
        Some(fs9) if fs9.max_density <= 0 => None,
        Some(fs9) => Some(16.0 - 9.0 * f64::from(fs9.max_density) / 100.0),
        None => Some(11.0),
    };
    if let Some(spacing) = spacing {
        let scatter = |placed: &mut Placed, east: f64, north: f64, kind: Option<Uuid>| {
            if !near(east, north) {
                return;
            }
            if placed.trees.len() >= MAX_TREES_PER_FILE {
                placed.dropped_trees += 1;
                return;
            }
            let height_m = match &annotation.fs9_vegetation {
                Some(fs9) => {
                    let class =
                        usize::from(hash(east, north, 5) * 100.0 >= f64::from(fs9.percent_class1));
                    let [low, high] = fs9.heights[class];
                    low + (hash(east, north, 6) as f32) * (high - low).max(0.0)
                }
                None => 7.0 + (hash(east, north, 6) * 8.0) as f32,
            }
            .clamp(2.0, 40.0);
            let height_m = match (descriptions, kind) {
                (Some(descriptions), Some(kind)) => {
                    match descriptions.scale(kind, hash(east, north, 11), hash(east, north, 12)) {
                        Some(scale) => {
                            placed.description_scaled_trees += 1;
                            (height_m * scale.clamp(0.25, 4.0)).clamp(2.0, 60.0)
                        }
                        None => height_m,
                    }
                }
                _ => height_m,
            };
            let shade = 0.75 + (hash(east, north, 7) * 0.5) as f32;
            placed.trees.push(Instance {
                centre: [east, height(east, north), north],
                size: [height_m * 0.55, height_m, height_m * 0.55],
                axis: {
                    let angle = hash(east, north, 8) * std::f64::consts::PI;
                    [angle.sin() as f32, angle.cos() as f32]
                },
                colour: [0.03 * shade, 0.09 * shade, 0.02 * shade],
            });
        };
        for rect in &annotation.vegetation_rects {
            let (x0, x1) = (
                rect.position[0].min(rect.position[0] + rect.offset[0]),
                rect.position[0].max(rect.position[0] + rect.offset[0]),
            );
            let (y0, y1) = (
                rect.position[1].min(rect.position[1] + rect.offset[1]),
                rect.position[1].max(rect.position[1] + rect.offset[1]),
            );
            let columns = ((f64::from(x1 - x0) * cell_width) / spacing).ceil() as i64;
            let rows = ((f64::from(y1 - y0) * cell_height) / spacing).ceil() as i64;
            for row in 0..rows.max(0) {
                for column in 0..columns.max(0) {
                    let fx = x0 + (x1 - x0) * (column as f32 + 0.5) / columns.max(1) as f32;
                    let fy = y0 + (y1 - y0) * (row as f32 + 0.5) / rows.max(1) as f32;
                    let (east, north) = frame.centre_relative([fx, fy])?;
                    let jitter = spacing * 0.35;
                    scatter(
                        &mut placed,
                        east + (hash(east, north, 9) - 0.5) * 2.0 * jitter,
                        north + (hash(east, north, 10) - 0.5) * 2.0 * jitter,
                        rect.kind,
                    );
                }
            }
        }
        for poly in &annotation.vegetation_polys {
            let points = poly
                .vertices
                .iter()
                .map(|vertex| frame.corner_relative(*vertex))
                .collect::<Result<Vec<_>>>()?;
            let (mut min, mut max) = ([f64::MAX; 2], [f64::MIN; 2]);
            for point in &points {
                min = [min[0].min(point.0), min[1].min(point.1)];
                max = [max[0].max(point.0), max[1].max(point.1)];
            }
            if !min[0].is_finite() || max[0] <= min[0] || max[1] <= min[1] {
                continue;
            }
            let columns = ((max[0] - min[0]) / spacing).ceil() as i64;
            let rows = ((max[1] - min[1]) / spacing).ceil() as i64;
            for row in 0..rows.max(0) {
                for column in 0..columns.max(0) {
                    let east = min[0] + (column as f64 + 0.5) * spacing;
                    let north = min[1] + (row as f64 + 0.5) * spacing;
                    let east = east + (hash(east, north, 9) - 0.5) * spacing * 0.7;
                    let north = north + (hash(east, north, 10) - 0.5) * spacing * 0.7;
                    if inside_polygon(&points, east, north) {
                        scatter(&mut placed, east, north, Some(poly.kind));
                    }
                }
            }
        }
    }
    Ok(placed)
}

fn polygon_box(points: &[(f64, f64)]) -> Option<Box2> {
    let mut axis = [1.0, 0.0];
    let mut longest = 0.0;
    for pair in points.windows(2) {
        let edge = [pair[1].0 - pair[0].0, pair[1].1 - pair[0].1];
        let length = edge[0].hypot(edge[1]);
        if length > longest {
            longest = length;
            axis = [edge[0] / length, edge[1] / length];
        }
    }
    if longest < 0.5 {
        return None;
    }
    let across = [-axis[1], axis[0]];
    let (mut min, mut max) = ([f64::MAX; 2], [f64::MIN; 2]);
    for point in points {
        let along = point.0 * axis[0] + point.1 * axis[1];
        let side = point.0 * across[0] + point.1 * across[1];
        min = [min[0].min(along), min[1].min(side)];
        max = [max[0].max(along), max[1].max(side)];
    }
    let size = [max[0] - min[0], max[1] - min[1]];
    if size.iter().any(|value| !(0.5..=500.0).contains(value)) {
        return None;
    }
    let centre_along = (min[0] + max[0]) * 0.5;
    let centre_side = (min[1] + max[1]) * 0.5;
    Some((
        [
            axis[0] * centre_along + across[0] * centre_side,
            axis[1] * centre_along + across[1] * centre_side,
        ],
        [size[0] as f32, size[1] as f32],
        [axis[0] as f32, axis[1] as f32],
    ))
}

fn inside_polygon(points: &[(f64, f64)], east: f64, north: f64) -> bool {
    let mut inside = false;
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if (a.1 > north) != (b.1 > north) && east < a.0 + (north - a.1) / (b.1 - a.1) * (b.0 - a.0)
        {
            inside = !inside;
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_formats::autogen::{Building, PolyVegetation, RectVegetation};

    fn cell_at(latitude: f64, longitude: f64) -> Qmid {
        let u = ((longitude + 180.0) / 0.0146484375).floor() as u32;
        let v = ((90.0 - latitude) / 0.010986328125).floor() as u32;
        Qmid::new(15, u, v).unwrap()
    }

    fn annotation() -> Annotation {
        Annotation {
            building_heights: Some([20, 0, 0, 0]),
            buildings: vec![Building {
                roof: Uuid::nil(),
                footprint: Footprint {
                    position: [-0.05, -0.05],
                    direction: [0.1, 0.0],
                    offset: [0.1, 0.1],
                },
            }],
            vegetation_rects: vec![RectVegetation {
                kind: Some(Uuid::nil()),
                position: [-0.5, 0.1],
                offset: [0.4, 0.4],
            }],
            vegetation_polys: vec![PolyVegetation {
                kind: Uuid::nil(),
                vertices: vec![
                    [0.6, 0.6],
                    [0.95, 0.6],
                    [0.95, 0.95],
                    [0.6, 0.95],
                    [0.6, 0.6],
                ],
            }],
            ..Default::default()
        }
    }

    #[test]
    fn places_buildings_and_scatters_trees_deterministically() {
        let (latitude, longitude) = (41.17, 40.84);
        let cell = cell_at(latitude, longitude);
        let ground = |east: f64, _north: f64| east * 0.001;
        let placed = place(&annotation(), cell, latitude, longitude, 50_000.0, &ground).unwrap();
        assert_eq!(placed.buildings.len(), 1);
        let building = placed.buildings[0];
        // 0.1 of a LOD13 cell at this latitude is about 122 m east
        // by 122 m north, and the height band is 1-2 floors.
        assert!((building.size[0] - 122.0).abs() < 6.0, "{building:?}");
        assert!((building.size[2] - 122.0).abs() < 6.0, "{building:?}");
        assert!(building.size[1] <= 2.0 * 3.1 + 0.6, "{building:?}");
        assert!((building.axis[0] - 1.0).abs() < 0.01);
        // Footprint centre is the cell centre, east and north of
        // the origin near the cell south-west corner.
        assert!((550.0..650.0).contains(&building.centre[0]), "{building:?}");
        assert!((100.0..180.0).contains(&building.centre[2]), "{building:?}");
        assert!(placed.trees.len() > 500, "{}", placed.trees.len());
        assert!(placed.trees.iter().all(|tree| tree.size[1] >= 2.0));
        assert_eq!(placed.dropped_trees, 0);
        let again = place(&annotation(), cell, latitude, longitude, 50_000.0, &ground).unwrap();
        assert_eq!(placed, again);
    }

    #[test]
    fn culls_beyond_the_radius_and_honours_fs9_density() {
        let (latitude, longitude) = (41.17, 40.84);
        let cell = cell_at(latitude, longitude);
        let flat = |_east: f64, _north: f64| 0.0;
        let culled = place(&annotation(), cell, latitude, longitude, 10.0, &flat).unwrap();
        assert!(culled.buildings.is_empty());
        assert!(culled.trees.len() < 20);
        let mut fs9 = annotation();
        fs9.fs9_vegetation = Some(esp_formats::autogen::Fs9Vegetation {
            classes: [1, 2],
            percent_class1: 100,
            max_density: 0,
            heights: [[5.0, 6.0], [9.0, 10.0]],
        });
        let placed = place(&fs9, cell, latitude, longitude, 50_000.0, &flat).unwrap();
        assert!(placed.trees.is_empty());
        fs9.fs9_vegetation.as_mut().unwrap().max_density = 100;
        let placed = place(&fs9, cell, latitude, longitude, 50_000.0, &flat).unwrap();
        assert!(!placed.trees.is_empty());
        assert!(
            placed
                .trees
                .iter()
                .all(|tree| (5.0..=6.0).contains(&tree.size[1]))
        );
    }

    #[test]
    fn enumerates_cells_nearest_first_and_wraps_longitude() {
        let cells = cells_near(41.17, 40.84, 15_000.0);
        // A 15 km circle over roughly 1.2 km cells.
        assert!((300..700).contains(&cells.len()), "{}", cells.len());
        assert_eq!(cells[0], cell_at(41.17, 40.84));
        let mut unique = cells.clone();
        unique.sort_by_key(|cell| (cell.u(), cell.v()));
        unique.dedup();
        assert_eq!(unique.len(), cells.len());
        assert!(
            cells
                .iter()
                .all(|cell| cell.bounds().near(41.17, 40.84, 15_000.0))
        );
        // Moving east shifts the set east; overlap stays large so
        // streaming only loads the new fringe.
        let moved = cells_near(41.17, 40.84 + 0.05, 15_000.0);
        let overlap = moved.iter().filter(|cell| cells.contains(cell)).count();
        assert!(overlap > cells.len() / 2, "{overlap} of {}", cells.len());
        assert!(moved.iter().any(|cell| !cells.contains(cell)));
        // Date line and poles do not panic or duplicate.
        let wrapped = cells_near(0.0, 179.99, 5_000.0);
        assert!(!wrapped.is_empty());
        assert!(wrapped.iter().any(|cell| cell.bounds().west < -179.0));
        assert!(!cells_near(89.9, 0.0, 5_000.0).is_empty());
        assert!(cells_near(f64::NAN, 0.0, 5_000.0).is_empty());
        assert!(cells_near(0.0, 0.0, -1.0).is_empty());
    }

    #[test]
    fn description_groupings_scale_tree_sizes() {
        let (latitude, longitude) = (41.17, 40.84);
        let cell = cell_at(latitude, longitude);
        let flat = |_east: f64, _north: f64| 0.0;
        let descriptions = Descriptions::parse(
            "<Grouping id='{00000000-0000-0000-0000-000000000000}'>\
             <ReferenceEntry><TargetGuid>{11111111-1111-1111-1111-111111111111}</TargetGuid>\
             <RelativeWeight>1</RelativeWeight><MinScale>2</MinScale><MaxScale>2</MaxScale>\
             </ReferenceEntry></Grouping>",
        )
        .unwrap();
        let plain = place(&annotation(), cell, latitude, longitude, 50_000.0, &flat).unwrap();
        let scaled = place_with_descriptions(
            &annotation(),
            cell,
            latitude,
            longitude,
            [0.0, 0.0],
            50_000.0,
            &flat,
            Some(&descriptions),
        )
        .unwrap();
        assert_eq!(plain.description_scaled_trees, 0);
        assert_eq!(scaled.description_scaled_trees, scaled.trees.len());
        assert_eq!(plain.trees.len(), scaled.trees.len());
        for (before, after) in plain.trees.iter().zip(&scaled.trees) {
            assert_eq!(before.centre, after.centre);
            assert!((after.size[1] - (before.size[1] * 2.0).clamp(2.0, 60.0)).abs() < 0.01);
        }
        assert_eq!(plain.buildings, scaled.buildings);
        // Culling follows the given centre, not the origin, so a
        // streamed tile far from the start position still places.
        let building = plain.buildings[0].centre;
        let centred = place_with_descriptions(
            &annotation(),
            cell,
            latitude,
            longitude,
            [building[0], building[2]],
            100.0,
            &flat,
            None,
        )
        .unwrap();
        assert_eq!(centred.buildings.len(), 1);
        let away = place_with_descriptions(
            &annotation(),
            cell,
            latitude,
            longitude,
            [building[0] + 10_000.0, building[2]],
            100.0,
            &flat,
            None,
        )
        .unwrap();
        assert!(away.buildings.is_empty());
    }
}
