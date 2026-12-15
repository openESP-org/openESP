use anyhow::{Context, Result, ensure};
use glam::DVec3;
use std::path::{Path, PathBuf};

use crate::navigation::Origin;

pub struct AirportScene {
    pub elevation_m: f64,
    pub runways: Vec<esp_render::Runway>,
    pub taxiways: Vec<esp_render::Taxiway>,
    pub aprons: Vec<esp_render::Apron>,
    pub runway_surfaces: Vec<u16>,
    pub taxiway_surfaces: Vec<u16>,
    pub apron_surfaces: Vec<u16>,
}

/// Place BGL airport surfaces on the current local ground plane.
pub fn airport(
    path: &Path,
    ident: Option<&str>,
    latitude: f64,
    longitude: f64,
) -> Result<AirportScene> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let airports = esp_formats::bgl::Bgl::parse(&bytes)?.airports()?;
    let airport = airports
        .iter()
        .find(|airport| {
            ident.map_or(
                !airport.runways.is_empty() || !airport.helipads.is_empty(),
                |ident| airport.ident.eq_ignore_ascii_case(ident),
            )
        })
        .with_context(|| {
            format!(
                "airport {} not found in {}",
                ident.unwrap_or("with runways or helipads"),
                path.display()
            )
        })?;
    airport_scene(airport, latitude, longitude)
}

pub(crate) fn airport_scene(
    airport: &esp_formats::bgl::airport::Airport,
    latitude: f64,
    longitude: f64,
) -> Result<AirportScene> {
    ensure!(
        !airport.runways.is_empty() || !airport.helipads.is_empty(),
        "airport {} has no runways or helipads",
        airport.ident
    );
    let origin = Origin::new(latitude, longitude)?;
    let runways = airport
        .runways
        .iter()
        .map(|runway| {
            ensure!(
                runway.length_m.is_finite()
                    && (1.0..=20_000.0).contains(&runway.length_m)
                    && runway.width_m.is_finite()
                    && (1.0..=1_000.0).contains(&runway.width_m)
                    && runway.heading_deg.is_finite(),
                "invalid runway geometry at {}",
                airport.ident
            );
            let (north, east) = origin.local_position(runway.latitude, runway.longitude)?;
            let heading = f64::from(runway.heading_deg).to_radians();
            let half_length = f64::from(runway.length_m) * 0.5;
            Ok(esp_render::Runway {
                threshold: DVec3::new(
                    east - heading.sin() * half_length,
                    0.0,
                    north - heading.cos() * half_length,
                ),
                heading,
                length: runway.length_m,
                width: runway.width_m,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut taxiways = Vec::new();
    let mut taxiway_surfaces = Vec::new();
    for path in &airport.taxi_paths {
        // Runway links are already covered by the dedicated runway surface.
        if !matches!(path.kind, 1 | 3)
            || !path.draw_surface
            || !path.width_m.is_finite()
            || !(0.1..=1000.0).contains(&path.width_m)
        {
            continue;
        }
        let Some(start) = airport.taxi_points.get(path.start as usize) else {
            continue;
        };
        let end = match path.kind {
            1 => airport
                .taxi_points
                .get(path.end as usize)
                .map(|p| (p.latitude, p.longitude)),
            3 => airport
                .taxi_parkings
                .get(path.end as usize)
                .map(|p| (p.latitude, p.longitude)),
            _ => None,
        };
        let Some((end_latitude, end_longitude)) = end else {
            continue;
        };
        let (start_north, start_east) = origin.local_position(start.latitude, start.longitude)?;
        let (end_north, end_east) = origin.local_position(end_latitude, end_longitude)?;
        taxiways.push(esp_render::Taxiway {
            start: DVec3::new(start_east, 0.0, start_north),
            end: DVec3::new(end_east, 0.0, end_north),
            width: path.width_m,
            centerline: path.centerline,
        });
        taxiway_surfaces.push(u16::from(path.surface));
    }
    let mut aprons = airport
        .aprons
        .iter()
        .filter(|apron| apron.draw_surface)
        .map(|apron| {
            let vertices = apron
                .vertices
                .iter()
                .map(|&(latitude, longitude)| {
                    let (north, east) = origin.local_position(latitude, longitude)?;
                    Ok(DVec3::new(east, 0.0, north))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(esp_render::Apron {
                vertices,
                indices: apron.indices.clone(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut apron_surfaces: Vec<u16> = airport
        .aprons
        .iter()
        .filter(|apron| apron.draw_surface)
        .map(|apron| u16::from(apron.surface))
        .collect();
    for pad in airport.helipads.iter().filter(|pad| !pad.transparent) {
        ensure!(
            pad.length_m.is_finite()
                && (0.1..=1000.0).contains(&pad.length_m)
                && pad.width_m.is_finite()
                && (0.1..=1000.0).contains(&pad.width_m)
                && pad.heading_deg.is_finite(),
            "invalid helipad geometry at {}",
            airport.ident
        );
        let (north, east) = origin.local_position(pad.latitude, pad.longitude)?;
        let heading = f64::from(pad.heading_deg).to_radians();
        let along = DVec3::new(heading.sin(), 0.0, heading.cos()) * f64::from(pad.length_m) * 0.5;
        let across = DVec3::new(heading.cos(), 0.0, -heading.sin()) * f64::from(pad.width_m) * 0.5;
        let center = DVec3::new(east, 0.0, north);
        aprons.push(esp_render::Apron {
            vertices: vec![
                center - along - across,
                center + along - across,
                center + along + across,
                center - along + across,
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
        });
        apron_surfaces.push(u16::from(pad.surface));
    }
    Ok(AirportScene {
        elevation_m: airport.elevation_m,
        runways,
        taxiways,
        aprons,
        runway_surfaces: airport
            .runways
            .iter()
            .map(|runway| runway.surface)
            .collect(),
        taxiway_surfaces,
        apron_surfaces,
    })
}

/// Default cull radius for placed objects, matching
/// `--scenery-radius-km`. The terrain mesh covers 30 km around the
/// origin, so this keeps a margin beyond it without loading a whole
/// stock installation.
pub(crate) const OBJECT_RADIUS_M: f64 = 50_000.0;

struct Placed {
    layer: usize,
    guid: [u8; 16],
    scale: f32,
    latitude: f64,
    longitude: f64,
    altitude_m: f64,
    flags: u16,
    orientation: [f64; 3],
}

/// Load placed library objects from scenery layers, lowest priority first.
/// Files within one layer share its priority: exclusion rectangles remove
/// placements from lower layers only, and a model GUID in a higher layer
/// replaces the same GUID below it.
/// Default-radius entry kept for callers that do not set a radius.
#[allow(clippy::too_many_arguments, dead_code)]
pub fn objects(
    layers: &[Vec<PathBuf>],
    texture_directory: Option<&Path>,
    latitude: f64,
    longitude: f64,
    ground: Option<&esp_sim::flight::ground::Ground>,
    reference_msl: Option<f64>,
    simulator_root: Option<&Path>,
) -> Result<Vec<esp_render::SceneryObject>> {
    objects_with_radius(
        layers,
        texture_directory,
        latitude,
        longitude,
        ground,
        reference_msl,
        simulator_root,
        OBJECT_RADIUS_M,
    )
}

/// As [`objects`], culling placements farther than `radius_m` from the
/// local origin instead of the default radius.
#[allow(clippy::too_many_arguments)]
pub(crate) fn objects_with_radius(
    layers: &[Vec<PathBuf>],
    texture_directory: Option<&Path>,
    latitude: f64,
    longitude: f64,
    ground: Option<&esp_sim::flight::ground::Ground>,
    reference_msl: Option<f64>,
    simulator_root: Option<&Path>,
    radius_m: f64,
) -> Result<Vec<esp_render::SceneryObject>> {
    let (objects, unrendered) = load_objects(
        layers,
        texture_directory,
        latitude,
        longitude,
        ground,
        reference_msl,
        simulator_root,
        radius_m,
    )?;
    if unrendered.total() > 0 {
        eprintln!(
            "scenery: {} windsock, {} beacon and {} effect placement(s) parsed but not rendered yet",
            unrendered.windsocks, unrendered.beacons, unrendered.effects
        );
    }
    Ok(objects)
}

/// Placed windsocks, beacons and effects inside the cull radius that no
/// higher layer excludes. They parse but do not render yet, so loading
/// reports them instead of dropping them silently.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Unrendered {
    pub(crate) windsocks: usize,
    pub(crate) beacons: usize,
    pub(crate) effects: usize,
}

impl Unrendered {
    fn total(&self) -> usize {
        self.windsocks + self.beacons + self.effects
    }
}

#[derive(Clone, Copy)]
enum OtherKind {
    Windsock,
    Beacon,
    Effect,
}

struct OtherPlaced {
    layer: usize,
    kind: OtherKind,
    latitude: f64,
    longitude: f64,
}

#[allow(clippy::too_many_arguments)]
fn load_objects(
    layers: &[Vec<PathBuf>],
    texture_directory: Option<&Path>,
    latitude: f64,
    longitude: f64,
    ground: Option<&esp_sim::flight::ground::Ground>,
    reference_msl: Option<f64>,
    simulator_root: Option<&Path>,
    radius_m: f64,
) -> Result<(Vec<esp_render::SceneryObject>, Unrendered)> {
    use std::{
        collections::{HashMap, HashSet},
        sync::Arc,
    };
    let origin = Origin::new(latitude, longitude)?;
    let mut seen = HashSet::new();
    let mut placed = Vec::new();
    let mut other = Vec::new();
    let mut exclusions = Vec::new();
    let mut libraries = Vec::new();
    let mut airport_elevation: Option<(f64, f64)> = None;
    for (layer, paths) in layers.iter().enumerate() {
        for path in paths {
            let identity = std::fs::canonicalize(path)
                .with_context(|| format!("resolving {}", path.display()))?;
            if !seen.insert(identity) {
                continue;
            }
            let bytes =
                std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            let bgl = esp_formats::bgl::Bgl::parse(&bytes)
                .with_context(|| format!("parsing {}", path.display()))?;
            if let Ok(airports) = bgl.airports() {
                for airport in airports {
                    let Ok((north, east)) =
                        origin.local_position(airport.latitude, airport.longitude)
                    else {
                        continue;
                    };
                    let distance = north.hypot(east);
                    if distance <= 25_000.0
                        && airport.elevation_m.is_finite()
                        && airport_elevation.is_none_or(|(best, _)| distance < best)
                    {
                        airport_elevation = Some((distance, airport.elevation_m));
                    }
                }
            }
            exclusions.extend(
                bgl.exclusions()?
                    .into_iter()
                    .map(|exclusion| (layer, exclusion)),
            );
            if bgl
                .sections
                .iter()
                .any(|section| section.kind == 0x2b && section.class == 5)
            {
                let parent = path.parent().unwrap_or(Path::new("."));
                let textures = texture_directory.map(Path::to_path_buf).unwrap_or_else(|| {
                    parent
                        .parent()
                        .and_then(|root| esp_assets::resolve_path(root, "texture").ok())
                        .unwrap_or_else(|| parent.to_path_buf())
                });
                libraries.push((path.clone(), textures));
            }
            for section in bgl.sections.iter().filter(|section| section.kind == 0x25) {
                let esp_formats::bgl::Directory::Direct(subsections) = &section.directory else {
                    continue;
                };
                for subsection in subsections {
                    for record in esp_formats::bgl::scenery::parse(subsection.records.data)? {
                        let Some(object) = record.decode()? else {
                            continue;
                        };
                        use esp_formats::bgl::scenery::Definition;
                        let latitude = object.placement.latitude_degrees();
                        let longitude = object.placement.longitude_degrees();
                        match object.definition {
                            Definition::Library { guid, scale } => {
                                ensure!(
                                    scale.is_finite() && scale > 0.0,
                                    "invalid scenery object scale"
                                );
                                placed.push(Placed {
                                    layer,
                                    guid: *guid.as_bytes(),
                                    scale,
                                    latitude,
                                    longitude,
                                    altitude_m: object.placement.altitude_meters(),
                                    flags: object.placement.flags,
                                    orientation: object.placement.orientation_degrees(),
                                });
                            }
                            Definition::Windsock(_) => other.push(OtherPlaced {
                                layer,
                                kind: OtherKind::Windsock,
                                latitude,
                                longitude,
                            }),
                            Definition::Beacon { .. } => other.push(OtherPlaced {
                                layer,
                                kind: OtherKind::Beacon,
                                latitude,
                                longitude,
                            }),
                            Definition::Effect { .. } => other.push(OtherPlaced {
                                layer,
                                kind: OtherKind::Effect,
                                latitude,
                                longitude,
                            }),
                        }
                    }
                }
            }
        }
    }
    let total = placed.len();
    placed.retain(|object| {
        let Ok((north, east)) = origin.local_position(object.latitude, object.longitude) else {
            return false;
        };
        north.hypot(east) <= radius_m
            && !exclusions.iter().any(|(layer, exclusion)| {
                *layer > object.layer
                    && exclusion.excludes_library()
                    && exclusion.contains(object.latitude, object.longitude)
            })
    });
    if placed.len() != total {
        eprintln!(
            "scenery: excluded or culled {} of {total} placed model(s)",
            total - placed.len()
        );
    }
    let mut unrendered = Unrendered::default();
    for object in &other {
        let Ok((north, east)) = origin.local_position(object.latitude, object.longitude) else {
            continue;
        };
        let excluded = exclusions.iter().any(|(layer, exclusion)| {
            *layer > object.layer
                && exclusion.contains(object.latitude, object.longitude)
                && match object.kind {
                    OtherKind::Windsock => exclusion.excludes_windsock(),
                    OtherKind::Beacon => exclusion.excludes_beacon(),
                    OtherKind::Effect => exclusion.excludes_effect(),
                }
        });
        if north.hypot(east) <= radius_m && !excluded {
            match object.kind {
                OtherKind::Windsock => unrendered.windsocks += 1,
                OtherKind::Beacon => unrendered.beacons += 1,
                OtherKind::Effect => unrendered.effects += 1,
            }
        }
    }
    // Only models a retained placement references are decoded, so distant
    // and excluded scenery does not force its libraries to load.
    let needed: HashSet<[u8; 16]> = placed.iter().map(|object| object.guid).collect();
    let mut models = HashMap::new();
    for (path, textures) in &libraries {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let bgl = esp_formats::bgl::Bgl::parse(&bytes)
            .with_context(|| format!("parsing {}", path.display()))?;
        for section in bgl
            .sections
            .iter()
            .filter(|section| section.kind == 0x2b && section.class == 5)
        {
            for record in section.guid_records()? {
                if !needed.contains(record.guid.as_bytes()) {
                    continue;
                }
                match esp_assets::Model::from_bytes(record.data) {
                    Ok(model) => {
                        models.insert(*record.guid.as_bytes(), (Arc::new(model), textures.clone()));
                    }
                    Err(error) => eprintln!("scenery model {}: {error:#}", record.guid),
                }
            }
        }
    }
    if let Some(root) = simulator_root {
        let mut missing: HashSet<[u8; 16]> = needed
            .iter()
            .filter(|guid| !models.contains_key(*guid))
            .copied()
            .collect();
        global_models::load(root, &mut missing, &mut models);
    }
    // The airport scene uses a flat ground plane at the selected airport's
    // elevation. Object-only libraries do not contain a terrain datum.
    let airport_elevation =
        reference_msl.or_else(|| airport_elevation.map(|(_, elevation)| elevation));
    let mut result = Vec::new();
    for object in &placed {
        let Some((model, textures)) = models.get(&object.guid) else {
            continue;
        };
        let (north, east) = origin.local_position(object.latitude, object.longitude)?;
        let [pitch, bank, heading] = object.orientation.map(f64::to_radians);
        let local_ground = ground.map(|ground| ground.surface(north, east).elevation);
        let height = placement_height(
            object.flags,
            object.altitude_m,
            airport_elevation,
            local_ground,
        );
        let transform =
            glam::Mat4::from_translation(glam::Vec3::new(east as f32, height as f32, north as f32))
                * glam::Mat4::from_rotation_y(heading as f32)
                * glam::Mat4::from_rotation_x(pitch as f32)
                * glam::Mat4::from_rotation_z(bank as f32)
                * glam::Mat4::from_scale(glam::Vec3::splat(object.scale));
        result.push(esp_render::SceneryObject {
            model: model.clone(),
            transform,
            textures: textures.clone(),
        });
    }
    eprintln!("scenery: loaded {} placed model(s)", result.len());
    Ok((result, unrendered))
}

mod global_models;

fn placement_height(
    flags: u16,
    altitude_m: f64,
    ground_msl: Option<f64>,
    local_ground: Option<f64>,
) -> f64 {
    if flags & 1 != 0 {
        local_ground.unwrap_or(0.0) + altitude_m
    } else {
        ground_msl.map_or(0.0, |ground| altitude_m - ground)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_agl_and_msl_objects_against_airport_ground() {
        assert_eq!(placement_height(0, 105.0, Some(100.0), Some(70.0)), 5.0);
        assert_eq!(placement_height(0, 105.0, None, Some(70.0)), 0.0);
        assert_eq!(placement_height(1, 105.0, Some(100.0), Some(70.0)), 175.0);
        assert_eq!(placement_height(1, 105.0, None, None), 105.0);
    }

    #[test]
    fn builds_heliport_without_runways() {
        use esp_formats::bgl::airport::{Airport, Helipad};
        let pad = Helipad {
            surface: 0,
            kind: 1,
            transparent: false,
            closed: false,
            latitude: 0.0,
            longitude: 0.0,
            elevation_m: 0.0,
            length_m: 30.0,
            width_m: 20.0,
            heading_deg: 90.0,
        };
        let mut airport = Airport {
            ident: "HEL1".into(),
            latitude: 0.0,
            longitude: 0.0,
            elevation_m: 0.0,
            runways: vec![],
            helipads: vec![pad],
            taxi_points: vec![],
            taxi_parkings: vec![],
            taxi_paths: vec![],
            aprons: vec![],
            delete: None,
        };
        let scene = airport_scene(&airport, 0.0, 0.0).unwrap();
        assert!(scene.runways.is_empty());
        assert_eq!(scene.aprons.len(), 1);
        let vertices = &scene.aprons[0].vertices;
        assert!(((vertices[1] - vertices[0]).length() - 30.0).abs() < 1e-6);
        assert!(((vertices[2] - vertices[1]).length() - 20.0).abs() < 1e-6);
        assert!((vertices[1].x - vertices[0].x - 30.0).abs() < 1e-6);
        airport.helipads[0].transparent = true;
        assert!(airport_scene(&airport, 0.0, 0.0).unwrap().aprons.is_empty());
    }

    #[test]
    #[ignore = "requires a P3D airport BGL in OPENESP_AIRPORT_BGL"]
    fn loads_real_airport_runway_positions() {
        let path = std::env::var_os("OPENESP_AIRPORT_BGL").expect("set OPENESP_AIRPORT_BGL");
        let scene = airport(Path::new(&path), Some("KLAX"), 33.9377117, -118.4010096).unwrap();
        let runways = scene.runways;
        assert!(scene.taxiways.len() >= 406);
        assert_eq!(scene.aprons.len(), 22);
        assert_eq!(runways.len(), 4);
        assert!(runways.iter().any(|r| (r.length - 3938.93).abs() < 0.1));
        let first = runways
            .iter()
            .find(|r| (r.length - 3938.93).abs() < 0.1)
            .unwrap();
        let center = first.threshold
            + DVec3::new(first.heading.sin(), 0.0, first.heading.cos())
                * f64::from(first.length)
                * 0.5;
        assert!(center.length() < 2.0);
        assert!(super::airport(Path::new(&path), Some("ZZZZ"), 33.9, -118.4).is_err());
    }

    #[test]
    #[ignore = "requires LTFO airport BGL in OPENESP_SCENERY_PLACEMENT_BGL"]
    fn loads_real_parking_taxi_links() {
        let path = std::env::var_os("OPENESP_SCENERY_PLACEMENT_BGL").unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let airports = esp_formats::bgl::Bgl::parse(&bytes)
            .unwrap()
            .airports()
            .unwrap();
        let airport_data = airports
            .iter()
            .find(|airport| airport.ident == "LTFO")
            .unwrap();
        let parking_links = airport_data
            .taxi_paths
            .iter()
            .filter(|path| path.kind == 3)
            .collect::<Vec<_>>();
        assert!(!airport_data.taxi_parkings.is_empty());
        assert!(!parking_links.is_empty());
        for path in &parking_links {
            let stand = &airport_data.taxi_parkings[path.end as usize];
            assert!((stand.latitude - airport_data.latitude).abs() < 0.1);
            assert!((stand.longitude - airport_data.longitude).abs() < 0.1);
        }
        let scene = airport(
            Path::new(&path),
            Some("LTFO"),
            airport_data.latitude,
            airport_data.longitude,
        )
        .unwrap();
        assert_eq!(
            scene.runway_surfaces,
            airport_data
                .runways
                .iter()
                .map(|runway| runway.surface)
                .collect::<Vec<_>>()
        );
        assert_eq!(scene.taxiway_surfaces.len(), scene.taxiways.len());
        assert_eq!(scene.apron_surfaces.len(), scene.aprons.len());
        let normal_links = airport_data
            .taxi_paths
            .iter()
            .filter(|path| path.kind == 1 && path.draw_surface)
            .count();
        assert_eq!(
            scene.taxiways.len(),
            normal_links
                + parking_links
                    .iter()
                    .filter(|path| path.draw_surface)
                    .count()
        );
    }
}

#[cfg(test)]
mod object_tests {
    use super::*;

    fn put(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn position(bytes: &mut [u8], offset: usize, latitude: f64, longitude: f64) {
        put(
            bytes,
            offset,
            ((longitude + 180.0) / 360.0 * 805_306_368.0) as u32,
        );
        put(
            bytes,
            offset + 4,
            ((90.0 - latitude) / 180.0 * 536_870_912.0) as u32,
        );
    }

    fn placed(latitude: f64, longitude: f64, guid: [u8; 16]) -> Vec<u8> {
        let mut record = vec![0u8; 64];
        record[..2].copy_from_slice(&0x000bu16.to_le_bytes());
        record[2..4].copy_from_slice(&64u16.to_le_bytes());
        position(&mut record, 4, latitude, longitude);
        record[44..60].copy_from_slice(&guid);
        put(&mut record, 60, 1f32.to_bits());
        record
    }

    fn placed_other(kind: u16, latitude: f64, longitude: f64, payload: &[u8]) -> Vec<u8> {
        let mut record = vec![0u8; 44 + payload.len()];
        record[..2].copy_from_slice(&kind.to_le_bytes());
        record[2..4].copy_from_slice(&((44 + payload.len()) as u16).to_le_bytes());
        position(&mut record, 4, latitude, longitude);
        record[44..].copy_from_slice(payload);
        record
    }

    fn library(guid: [u8; 16]) -> Vec<u8> {
        let mut body = b"MDLXMDLD".to_vec();
        body.extend(0u32.to_le_bytes());
        let mut model = b"RIFF".to_vec();
        model.extend((body.len() as u32).to_le_bytes());
        model.extend(body);
        let mut payload = guid.to_vec();
        payload.extend(24u32.to_le_bytes());
        payload.extend((model.len() as u32).to_le_bytes());
        payload.extend(model);
        payload
    }

    fn exclusion(flags: u16) -> Vec<u8> {
        let mut record = vec![0u8; 20];
        record[..2].copy_from_slice(&flags.to_le_bytes());
        position(&mut record, 4, 0.15, 0.05);
        position(&mut record, 12, 0.05, 0.15);
        record
    }

    fn write_bgl(path: &Path, sections: &[(u32, u16, Vec<u8>)]) {
        let directories = 56 + sections.len() * 20;
        let mut payload_offset = directories + sections.len() * 16;
        let mut bytes = vec![0u8; payload_offset];
        put(&mut bytes, 0, 0x19920201);
        put(&mut bytes, 4, 56);
        put(&mut bytes, 16, 0x08051803);
        put(&mut bytes, 20, sections.len() as u32);
        for (index, (kind, class, payload)) in sections.iter().enumerate() {
            let section = 56 + index * 20;
            put(&mut bytes, section, *kind);
            bytes[section + 4..section + 6].copy_from_slice(&class.to_le_bytes());
            put(&mut bytes, section + 8, 1);
            put(&mut bytes, section + 12, (directories + index * 16) as u32);
            put(&mut bytes, section + 16, 16);
            let directory = directories + index * 16;
            put(&mut bytes, directory + 4, 1);
            put(&mut bytes, directory + 8, payload_offset as u32);
            put(&mut bytes, directory + 12, payload.len() as u32);
            payload_offset += payload.len();
            bytes.extend(payload);
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn exclusions_remove_lower_placements_and_distant_ones_are_culled() {
        let root = tempfile::tempdir().unwrap();
        let guid = [7u8; 16];
        let mut placements = placed(0.0, 0.0, guid);
        placements.extend(placed(0.1, 0.1, guid));
        placements.extend(placed(2.0, 2.0, guid));
        let low = root.path().join("low.bgl");
        write_bgl(&low, &[(0x25, 1, placements), (0x2b, 5, library(guid))]);
        let high = root.path().join("high.bgl");
        write_bgl(
            &high,
            &[
                (0x2e, 1, exclusion(1 << 7)),
                (0x25, 1, placed(0.1, 0.1, guid)),
            ],
        );
        let load = |layers: &[Vec<PathBuf>]| {
            objects(layers, None, 0.0, 0.0, None, None, None)
                .unwrap()
                .len()
        };
        // The 0.1,0.1 placement from the low layer is excluded, the same
        // placement in the exclusion's own layer stays, and the placement
        // at 2,2 is beyond the loading radius.
        assert_eq!(load(&[vec![low.clone()], vec![high]]), 2);
        // A windsock-only exclusion does not remove library objects.
        let windsock = root.path().join("windsock.bgl");
        write_bgl(
            &windsock,
            &[
                (0x2e, 1, exclusion(1 << 10)),
                (0x25, 1, placed(0.1, 0.1, guid)),
            ],
        );
        assert_eq!(load(&[vec![low.clone()], vec![windsock]]), 3);
        // Without any exclusion only the distant placement is culled.
        assert_eq!(load(&[vec![low]]), 2);
    }

    #[test]
    fn cull_radius_controls_which_placements_load() {
        let root = tempfile::tempdir().unwrap();
        let guid = [7u8; 16];
        let mut placements = placed(0.0, 0.0, guid);
        placements.extend(placed(0.1, 0.1, guid));
        placements.extend(placed(2.0, 2.0, guid));
        let low = root.path().join("low.bgl");
        write_bgl(&low, &[(0x25, 1, placements), (0x2b, 5, library(guid))]);
        let load = |radius_m: f64| {
            objects_with_radius(
                &[vec![low.clone()]],
                None,
                0.0,
                0.0,
                None,
                None,
                None,
                radius_m,
            )
            .unwrap()
            .len()
        };
        // Placements sit at the origin, about 16 km and about 314 km away.
        assert_eq!(load(10_000.0), 1);
        assert_eq!(load(OBJECT_RADIUS_M), 2);
        assert_eq!(load(400_000.0), 3);
    }

    #[test]
    fn unrendered_placements_are_counted_after_culling_and_exclusions() {
        let root = tempfile::tempdir().unwrap();
        let guid = [7u8; 16];
        let mut windsock_payload = [3.0f32.to_le_bytes(), 2.0f32.to_le_bytes()].concat();
        windsock_payload.extend([10, 20, 30, 255, 40, 50, 60, 255, 1, 0]);
        let mut effect_payload = vec![0u8; 80];
        effect_payload[..6].copy_from_slice(b"fx_nav");
        effect_payload.extend(b"DAY=1\0");
        let mut placements = placed(0.0, 0.0, guid);
        placements.extend(placed_other(0x0c, 0.1, 0.1, &windsock_payload));
        placements.extend(placed_other(0x0c, 2.0, 2.0, &windsock_payload));
        placements.extend(placed_other(0x11, 0.0, 0.0, &[0xf5, 1, 0, 0]));
        placements.extend(placed_other(0x0d, 0.0, 0.0, &effect_payload));
        let low = root.path().join("low.bgl");
        write_bgl(&low, &[(0x25, 1, placements), (0x2b, 5, library(guid))]);
        let load = |layers: &[Vec<PathBuf>]| {
            load_objects(layers, None, 0.0, 0.0, None, None, None, OBJECT_RADIUS_M).unwrap()
        };
        // The far windsock is culled; the near one, the beacon and the
        // effect are counted, and the library model still renders.
        let (models, unrendered) = load(&[vec![low.clone()]]);
        assert_eq!(models.len(), 1);
        assert_eq!(
            unrendered,
            Unrendered {
                windsocks: 1,
                beacons: 1,
                effects: 1
            }
        );
        // A higher windsock-only exclusion removes the near windsock
        // from the count and leaves the rest alone.
        let high = root.path().join("high.bgl");
        write_bgl(&high, &[(0x2e, 1, exclusion(1 << 10))]);
        let (models, unrendered) = load(&[vec![low], vec![high]]);
        assert_eq!(models.len(), 1);
        assert_eq!(
            unrendered,
            Unrendered {
                windsocks: 0,
                beacons: 1,
                effects: 1
            }
        );
    }

    #[test]
    #[ignore = "requires scenery BGL with a placed model in OPENESP_SCENERY_OBJECT_BGL"]
    fn loads_real_placed_model_from_embedded_library() {
        let path =
            std::env::var_os("OPENESP_SCENERY_OBJECT_BGL").expect("set OPENESP_SCENERY_OBJECT_BGL");
        let objects = objects(
            &[vec![PathBuf::from(&path)]],
            None,
            48.63158628,
            9.43264246,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(objects.len(), 1);
        assert!(
            objects[0]
                .transform
                .transform_point3(glam::Vec3::ZERO)
                .length()
                < 1.0
        );
        assert!(!objects[0].model.lods[0].meshes.is_empty());
    }

    #[test]
    #[ignore = "requires P3D placement and library BGLs"]
    fn loads_p3d_scenery_objects_from_multiple_libraries() {
        let placement = std::env::var_os("OPENESP_SCENERY_PLACEMENT_BGL")
            .expect("set OPENESP_SCENERY_PLACEMENT_BGL");
        let libraries = std::env::var_os("OPENESP_SCENERY_OBJECT_BGLS")
            .expect("set OPENESP_SCENERY_OBJECT_BGLS");
        let libraries: Vec<_> = std::env::split_paths(&libraries).collect();
        let mut layer = vec![PathBuf::from(&placement)];
        layer.extend(libraries.iter().cloned());
        let objects = objects(&[layer], None, 41.168, 40.835, None, None, None).unwrap();
        assert!(!objects.is_empty(), "no placed objects found");
        let mut reversed = libraries.clone();
        reversed.push(placement.clone().into());
        reversed.push(placement.clone().into());
        let mut layer = vec![libraries[0].clone()];
        layer.extend(reversed.iter().cloned());
        let objects_from_library =
            super::objects(&[layer], None, 41.168, 40.835, None, None, None).unwrap();
        assert_eq!(
            objects_from_library.len(),
            objects.len(),
            "placements in additional BGLs must load once"
        );
        let distinct: std::collections::HashSet<_> = objects
            .iter()
            .map(|object| std::sync::Arc::as_ptr(&object.model))
            .collect();
        assert!(
            distinct.len() >= 2,
            "expected models from multiple libraries"
        );
        for object in objects {
            assert!(object.transform.is_finite());
            assert!(
                object
                    .model
                    .lods
                    .iter()
                    .any(|lod| lod.meshes.iter().any(|mesh| !mesh.indices.is_empty()))
            );
        }
    }
}
