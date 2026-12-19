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
    /// Local (east, height, north) for autogen library objects,
    /// which are placed against the terrain mesh directly.
    local: Option<[f64; 3]>,
}

/// A library object placed by autogen annotation, in the local
/// frame. Resolved against the same model libraries and global
/// models as BGL placements.
pub(crate) struct ExtraPlacement {
    pub(crate) guid: [u8; 16],
    pub(crate) centre: [f64; 3],
    pub(crate) heading: f64,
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
    Ok(objects_with_radius(
        layers,
        texture_directory,
        latitude,
        longitude,
        ground,
        reference_msl,
        simulator_root,
        OBJECT_RADIUS_M,
        &[],
    )?
    .0)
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
    extra: &[ExtraPlacement],
) -> Result<(Vec<esp_render::SceneryObject>, esp_render::Placements)> {
    let (objects, placements, report) = load_objects(
        layers,
        texture_directory,
        latitude,
        longitude,
        ground,
        reference_msl,
        simulator_root,
        radius_m,
        extra,
    )?;
    if report.total() > 0 {
        eprintln!(
            "scenery: rendering {} windsock(s), {} beacon(s) and {} static effect placement(s); {} effect placement(s) not rendered (unresolved or no static particles), {} invalid placement(s) skipped",
            report.windsocks,
            report.beacons,
            report.effects,
            report.effects_not_rendered,
            report.invalid
        );
    }
    Ok((objects, placements))
}

/// What became of the windsock, beacon and effect placements inside
/// the cull radius that no higher layer excludes.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PlacementReport {
    pub(crate) windsocks: usize,
    pub(crate) beacons: usize,
    /// Effect placements rendered as their static particles.
    pub(crate) effects: usize,
    /// Effect placements with no resolvable definition or no static
    /// particles to draw. Moving particles are never faked.
    pub(crate) effects_not_rendered: usize,
    pub(crate) invalid: usize,
}

impl PlacementReport {
    fn total(&self) -> usize {
        self.windsocks + self.beacons + self.effects + self.effects_not_rendered + self.invalid
    }
}

enum OtherKind {
    Windsock(esp_formats::bgl::scenery::Windsock),
    Beacon { kind: u8 },
    Effect { name: String, parameters: String },
}

struct OtherPlaced {
    layer: usize,
    kind: OtherKind,
    latitude: f64,
    longitude: f64,
    altitude_m: f64,
    flags: u16,
    heading_deg: f64,
}

/// BGL section kinds some part of openESP decodes: airports, placed
/// objects, model libraries, exclusions and the terrain family.
/// Everything else (0x13, 0x17, 0x22, 0x27 to 0x2a, 0x2c and friends
/// in real add-ons) is counted and logged, never silently dropped
/// and never guessed at.
fn decoded_bgl_section(kind: u32) -> bool {
    matches!(
        kind,
        3 | 0x25
            | 0x2b
            | 0x2e
            | 0x65
            | 0x67..=0x6a
            | 0x6c
            | 0x6e..=0x6f
            | 0x78..=0x83
            | 0x8c..=0x98
    )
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
    extra: &[ExtraPlacement],
) -> Result<(
    Vec<esp_render::SceneryObject>,
    esp_render::Placements,
    PlacementReport,
)> {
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
    let mut undecoded_sections: std::collections::BTreeMap<u32, usize> =
        std::collections::BTreeMap::new();
    let mut other_records: std::collections::BTreeMap<u16, usize> =
        std::collections::BTreeMap::new();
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
            let bgl = match esp_formats::bgl::Bgl::parse(&bytes) {
                Ok(bgl) => bgl,
                // Legacy files such as FS9 ground BGLs are skipped
                // with a warning instead of aborting the scenery.
                Err(esp_formats::bgl::Error::Header) => {
                    eprintln!(
                        "scenery: skipping {}: unsupported BGL header",
                        path.display()
                    );
                    continue;
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("parsing {}", path.display()));
                }
            };
            for section in &bgl.sections {
                if !decoded_bgl_section(section.kind) {
                    *undecoded_sections.entry(section.kind).or_default() += 1;
                }
            }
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
                // FSX libraries keep textures in ../texture, MSFS
                // model libraries in a texture folder beside the BGL.
                let textures = texture_directory.map(Path::to_path_buf).unwrap_or_else(|| {
                    esp_assets::resolve_path(parent, "texture")
                        .ok()
                        .or_else(|| {
                            parent
                                .parent()
                                .and_then(|root| esp_assets::resolve_path(root, "texture").ok())
                        })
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
                            *other_records.entry(record.kind).or_default() += 1;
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
                                    local: None,
                                });
                            }
                            Definition::Windsock(sock) => other.push(OtherPlaced {
                                layer,
                                kind: OtherKind::Windsock(sock),
                                latitude,
                                longitude,
                                altitude_m: object.placement.altitude_meters(),
                                flags: object.placement.flags,
                                heading_deg: object.placement.orientation_degrees()[2],
                            }),
                            Definition::Beacon { kind, .. } => other.push(OtherPlaced {
                                layer,
                                kind: OtherKind::Beacon { kind },
                                latitude,
                                longitude,
                                altitude_m: object.placement.altitude_meters(),
                                flags: object.placement.flags,
                                heading_deg: object.placement.orientation_degrees()[2],
                            }),
                            Definition::Effect { name, parameters } => other.push(OtherPlaced {
                                layer,
                                kind: OtherKind::Effect {
                                    name: String::from_utf8_lossy(name).into_owned(),
                                    parameters: String::from_utf8_lossy(parameters).into_owned(),
                                },
                                latitude,
                                longitude,
                                altitude_m: object.placement.altitude_meters(),
                                flags: object.placement.flags,
                                heading_deg: object.placement.orientation_degrees()[2],
                            }),
                        }
                    }
                }
            }
        }
    }
    if !undecoded_sections.is_empty() {
        let total: usize = undecoded_sections.values().sum();
        let kinds: Vec<String> = undecoded_sections
            .iter()
            .map(|(kind, count)| format!("0x{kind:02x} x{count}"))
            .collect();
        eprintln!(
            "scenery: {total} undecoded BGL section(s) skipped ({})",
            kinds.join(", ")
        );
    }
    if !other_records.is_empty() {
        let total: usize = other_records.values().sum();
        let kinds: Vec<String> = other_records
            .iter()
            .map(|(kind, count)| format!("0x{kind:02x} x{count}"))
            .collect();
        eprintln!(
            "scenery: {total} placed-object record(s) of undecoded kind skipped ({})",
            kinds.join(", ")
        );
    }
    for object in extra {
        let Ok((latitude, longitude)) = origin.position(object.centre[2], object.centre[0]) else {
            continue;
        };
        placed.push(Placed {
            layer: 0,
            guid: object.guid,
            scale: 1.0,
            latitude,
            longitude,
            altitude_m: 0.0,
            flags: 1,
            orientation: [0.0, 0.0, object.heading.to_degrees()],
            local: Some(object.centre),
        });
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
    other.retain(|object| {
        let Ok((north, east)) = origin.local_position(object.latitude, object.longitude) else {
            return false;
        };
        north.hypot(east) <= radius_m
            && !exclusions.iter().any(|(layer, exclusion)| {
                *layer > object.layer
                    && exclusion.contains(object.latitude, object.longitude)
                    && match object.kind {
                        OtherKind::Windsock(_) => exclusion.excludes_windsock(),
                        OtherKind::Beacon { .. } => exclusion.excludes_beacon(),
                        OtherKind::Effect { .. } => exclusion.excludes_effect(),
                    }
            })
    });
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
                // One bad library model skips only itself.
                let decoded = esp_assets::msfs::model_from_library_record(record.data);
                match decoded {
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
    // Stock GUIDs no installed package resolves get procedural
    // stand-ins instead of vanishing: trees, lights, hangars and
    // vehicles inferred from the placement pattern.
    let mut fallback_kinds: HashMap<[u8; 16], fallback::Kind> = HashMap::new();
    {
        let mut patterns: HashMap<[u8; 16], (usize, f64, f64, f64, f64)> = HashMap::new();
        for object in &placed {
            if models.contains_key(&object.guid) {
                continue;
            }
            let Ok((north, east)) = origin.local_position(object.latitude, object.longitude) else {
                continue;
            };
            let entry = patterns
                .entry(object.guid)
                .or_insert((0, east, east, north, north));
            entry.0 += 1;
            entry.1 = entry.1.min(east);
            entry.2 = entry.2.max(east);
            entry.3 = entry.3.min(north);
            entry.4 = entry.4.max(north);
        }
        if !patterns.is_empty() {
            let placements: usize = patterns.values().map(|pattern| pattern.0).sum();
            eprintln!(
                "scenery: {} stock GUID(s), {placements} placement(s), rendered as procedural stand-ins",
                patterns.len()
            );
            for (guid, (count, min_east, max_east, min_north, max_north)) in patterns {
                let spread = (max_east - min_east).hypot(max_north - min_north);
                fallback_kinds.insert(guid, fallback::classify(&guid, count, spread));
            }
        }
    }
    // The airport scene uses a flat ground plane at the selected airport's
    // elevation. Object-only libraries do not contain a terrain datum.
    let airport_elevation =
        reference_msl.or_else(|| airport_elevation.map(|(_, elevation)| elevation));
    let (placements, report) =
        build_placements(&other, &origin, ground, airport_elevation, simulator_root);
    let mut result = Vec::new();
    let mut merged_fallback: HashMap<fallback::Kind, esp_assets::Model> = HashMap::new();
    for object in &placed {
        let resolved = models.get(&object.guid);
        let fallback_kind = fallback_kinds.get(&object.guid).copied();
        if resolved.is_none() && fallback_kind.is_none() {
            continue;
        }
        let (north, east) = origin.local_position(object.latitude, object.longitude)?;
        let [pitch, bank, heading] = object.orientation.map(f64::to_radians);
        let local_ground = ground.map(|ground| ground.surface(north, east).elevation);
        let (east, height, north) = match object.local {
            Some([east, height, north]) => (east, height, north),
            None => (
                east,
                placement_height(
                    object.flags,
                    object.altitude_m,
                    airport_elevation,
                    local_ground,
                ),
                north,
            ),
        };
        let transform =
            glam::Mat4::from_translation(glam::Vec3::new(east as f32, height as f32, north as f32))
                * glam::Mat4::from_rotation_y(heading as f32)
                * glam::Mat4::from_rotation_x(pitch as f32)
                * glam::Mat4::from_rotation_z(bank as f32)
                * glam::Mat4::from_scale(glam::Vec3::splat(object.scale));
        match (resolved, fallback_kind) {
            (Some((model, textures)), _) => result.push(esp_render::SceneryObject {
                model: model.clone(),
                transform,
                textures: textures.clone(),
            }),
            (None, Some(kind)) => {
                fallback::append_transformed(&mut merged_fallback, kind, transform)
            }
            (None, None) => {}
        }
    }
    for (_, model) in merged_fallback {
        result.push(esp_render::SceneryObject {
            model: Arc::new(model),
            transform: glam::Mat4::IDENTITY,
            textures: PathBuf::new(),
        });
    }
    eprintln!("scenery: loaded {} placed model(s)", result.len());
    Ok((result, placements, report))
}

fn build_placements(
    other: &[OtherPlaced],
    origin: &Origin,
    ground: Option<&esp_sim::flight::ground::Ground>,
    airport_elevation: Option<f64>,
    simulator_root: Option<&Path>,
) -> (esp_render::Placements, PlacementReport) {
    use std::collections::HashMap;
    let mut placements = esp_render::Placements::default();
    let mut report = PlacementReport::default();
    let mut effect_cache: HashMap<String, Option<Vec<esp_render::EffectParticle>>> = HashMap::new();
    for object in other {
        let Ok((north, east)) = origin.local_position(object.latitude, object.longitude) else {
            report.invalid += 1;
            continue;
        };
        let local_ground = ground.map(|ground| ground.surface(north, east).elevation);
        let height = placement_height(
            object.flags,
            object.altitude_m,
            airport_elevation,
            local_ground,
        );
        if !height.is_finite() {
            report.invalid += 1;
            continue;
        }
        let position = DVec3::new(east, height, north);
        let heading = object.heading_deg.to_radians();
        match &object.kind {
            OtherKind::Windsock(sock) => {
                if !sock.pole_height.is_finite()
                    || !(0.1..=30.0).contains(&sock.pole_height)
                    || !sock.sock_length.is_finite()
                    || !(0.1..=20.0).contains(&sock.sock_length)
                {
                    report.invalid += 1;
                    continue;
                }
                placements.windsocks.push(esp_render::Windsock {
                    position,
                    pole_height: sock.pole_height,
                    sock_length: sock.sock_length,
                    pole_color: sock.pole_color,
                    sock_color: sock.sock_color,
                    lighted: sock.flags & 1 != 0,
                    heading,
                });
                report.windsocks += 1;
            }
            OtherKind::Beacon { kind } => {
                placements.beacons.push(esp_render::Beacon {
                    position,
                    kind: *kind,
                    heading,
                });
                report.beacons += 1;
            }
            OtherKind::Effect { name, parameters } => {
                let particles = effect_cache
                    .entry(name.to_ascii_lowercase())
                    .or_insert_with(|| static_effect_particles(simulator_root, name));
                match particles {
                    Some(particles) if !particles.is_empty() => {
                        placements.effects.push(esp_render::EffectPlacement {
                            position,
                            heading,
                            gates: effect_gates(parameters),
                            particles: particles.clone(),
                        });
                        report.effects += 1;
                    }
                    _ => report.effects_not_rendered += 1,
                }
            }
        }
    }
    (placements, report)
}

/// DAY, NIGHT, DAWN and DUSK gates from an effect placement parameter
/// string such as `DAY=1;NIGHT=1;`.
fn effect_gates(parameters: &str) -> [bool; 4] {
    let mut gates = [false; 4];
    for pair in parameters.split(';') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let enabled = matches!(value.trim(), "1" | "true" | "TRUE" | "True");
        match key.trim().to_ascii_uppercase().as_str() {
            "DAY" => gates[0] = enabled,
            "NIGHT" => gates[1] = enabled,
            "DAWN" => gates[2] = enabled,
            "DUSK" => gates[3] = enabled,
            _ => {}
        }
    }
    gates
}

/// Static particles of a named effect from the simulator Effects
/// folder, or None when the name is unsafe, the file is missing or
/// the definition does not parse. Only static type 19 particles with
/// a known blend mode become render proxies; everything else in the
/// definition is left unrendered rather than approximated.
fn static_effect_particles(
    simulator_root: Option<&Path>,
    name: &str,
) -> Option<Vec<esp_render::EffectParticle>> {
    let root = simulator_root?;
    let stem = name.trim();
    let stem = stem
        .strip_suffix(".fx")
        .or_else(|| stem.strip_suffix(".FX"))
        .unwrap_or(stem);
    if stem.is_empty() || stem.contains(['/', '\\', ':']) || stem == "." || stem == ".." {
        return None;
    }
    let path = esp_assets::resolve_path(root, "Effects")
        .and_then(|dir| esp_assets::resolve_path(&dir, &format!("{stem}.fx")))
        .ok()?;
    let bytes = std::fs::read(&path).ok()?;
    let config = esp_formats::cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252).ok()?;
    let particles = esp_formats::cfg::effect::particles(&config).ok()?;
    let average = |values: [f64; 2]| (values[0] + values[1]) * 0.5;
    Some(
        particles
            .iter()
            .filter(|particle| {
                particle.is_static && particle.kind == 19 && matches!(particle.blend_mode, 1 | 2)
            })
            .filter_map(|particle| {
                let size = [
                    average(particle.scale[0]) as f32,
                    average(particle.scale[1]) as f32,
                ];
                let offset = glam::Vec3::new(
                    average(particle.emitter_offset[0]) as f32,
                    average(particle.emitter_offset[1]) as f32,
                    average(particle.emitter_offset[2]) as f32,
                );
                (size.iter().all(|value| value.is_finite() && *value > 0.0) && offset.is_finite())
                    .then_some(esp_render::EffectParticle {
                        offset,
                        size,
                        colour: particle
                            .color_start
                            .map(|value| (value / 255.0).clamp(0.0, 1.0) as f32),
                        additive: particle.blend_mode == 2,
                        delay: average(particle.delay).max(0.0),
                        rate: average(particle.rate).max(0.0),
                        lifetime: average(particle.lifetime).max(0.0),
                    })
            })
            .collect(),
    )
}

mod fallback;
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
    fn undecoded_bgl_sections_are_the_ones_counted_and_logged() {
        for kind in [3, 0x25, 0x2b, 0x2e, 0x67, 0x8c] {
            assert!(decoded_bgl_section(kind), "0x{kind:02x}");
        }
        // The kinds the LOWK add-on carries that nothing decodes yet.
        for kind in [0x13, 0x17, 0x22, 0x27, 0x28, 0x29, 0x2a, 0x2c] {
            assert!(!decoded_bgl_section(kind), "0x{kind:02x}");
        }
    }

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
            region: String::new(),
            latitude: 0.0,
            longitude: 0.0,
            elevation_m: 0.0,
            runways: vec![],
            helipads: vec![pad],
            taxi_points: vec![],
            taxi_parkings: vec![],
            taxi_paths: vec![],
            aprons: vec![],
            waypoints: vec![],
            delete: None,
            uses_v5_records: false,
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
                &[],
            )
            .unwrap()
            .0
            .len()
        };
        // Placements sit at the origin, about 16 km and about 314 km away.
        assert_eq!(load(10_000.0), 1);
        assert_eq!(load(OBJECT_RADIUS_M), 2);
        assert_eq!(load(400_000.0), 3);
        // Autogen library objects resolve against the same library.
        let extra = [ExtraPlacement {
            guid,
            centre: [500.0, 0.0, 500.0],
            heading: 0.5,
        }];
        let (models, _) = objects_with_radius(
            &[vec![low]],
            None,
            0.0,
            0.0,
            None,
            None,
            None,
            10_000.0,
            &extra,
        )
        .unwrap();
        assert_eq!(models.len(), 2);
    }

    #[test]
    fn placements_render_after_culling_and_exclusions() {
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
            load_objects(
                layers,
                None,
                0.0,
                0.0,
                None,
                None,
                None,
                OBJECT_RADIUS_M,
                &[],
            )
            .unwrap()
        };
        // The far windsock is culled; the near one and the beacon
        // render, the effect has no simulator root to resolve against
        // so it is reported not rendered, and the model still loads.
        let (models, placements, report) = load(&[vec![low.clone()]]);
        assert_eq!(models.len(), 1);
        assert_eq!(placements.windsocks.len(), 1);
        assert_eq!(placements.windsocks[0].pole_height, 3.0);
        assert_eq!(placements.windsocks[0].sock_length, 2.0);
        assert!(placements.windsocks[0].lighted);
        assert_eq!(placements.beacons.len(), 1);
        assert_eq!(placements.beacons[0].kind, 0xf5);
        assert!(placements.effects.is_empty());
        assert_eq!(
            report,
            PlacementReport {
                windsocks: 1,
                beacons: 1,
                effects: 0,
                effects_not_rendered: 1,
                invalid: 0
            }
        );
        // A higher windsock-only exclusion removes the near windsock
        // from the count and leaves the rest alone.
        let high = root.path().join("high.bgl");
        write_bgl(&high, &[(0x2e, 1, exclusion(1 << 10))]);
        let (models, placements, report) = load(&[vec![low], vec![high]]);
        assert_eq!(models.len(), 1);
        assert!(placements.windsocks.is_empty());
        assert_eq!(
            report,
            PlacementReport {
                windsocks: 0,
                beacons: 1,
                effects: 0,
                effects_not_rendered: 1,
                invalid: 0
            }
        );
    }

    #[test]
    fn static_effect_particles_resolve_from_simulator_root() {
        let root = tempfile::tempdir().unwrap();
        let effects = root.path().join("Effects");
        std::fs::create_dir_all(&effects).unwrap();
        std::fs::write(
            effects.join("fx_nav.fx"),
            "[Emitter.0]\nRate=1,1\n[Particle.0]\nStatic=1\nType=19\nX Scale=0.5,0.5\nY Scale=0.4,0.4\n[ParticleAttributes.0]\nBlend Mode=2\nColor Start=255,0,0,200\n[Emitter.1]\nRate=5,5\n[Particle.1]\nStatic=0\nType=19\n[ParticleAttributes.1]\nBlend Mode=2\n",
        )
        .unwrap();
        let particles = static_effect_particles(Some(root.path()), "fx_nav").unwrap();
        assert_eq!(particles.len(), 1, "only the static particle renders");
        assert_eq!(particles[0].size, [0.5, 0.4]);
        assert!(particles[0].additive);
        assert!((particles[0].colour[3] - 200.0 / 255.0).abs() < 0.01);
        assert!(static_effect_particles(Some(root.path()), "../fx_nav").is_none());
        assert!(static_effect_particles(Some(root.path()), "fx_missing").is_none());
        assert!(static_effect_particles(None, "fx_nav").is_none());
        assert_eq!(
            effect_gates("DAY=1;NIGHT=0;DAWN=1;"),
            [true, false, true, false]
        );
        assert_eq!(effect_gates(""), [false; 4]);
    }

    #[test]
    fn invalid_windsock_geometry_is_skipped_not_fatal() {
        let root = tempfile::tempdir().unwrap();
        let mut payload = [f32::NAN.to_le_bytes(), 2.0f32.to_le_bytes()].concat();
        payload.extend([10, 20, 30, 255, 40, 50, 60, 255, 1, 0]);
        let low = root.path().join("low.bgl");
        write_bgl(&low, &[(0x25, 1, placed_other(0x0c, 0.0, 0.0, &payload))]);
        let (_, placements, report) = load_objects(
            &[vec![low]],
            None,
            0.0,
            0.0,
            None,
            None,
            None,
            OBJECT_RADIUS_M,
            &[],
        )
        .unwrap();
        assert!(placements.windsocks.is_empty());
        assert_eq!(report.invalid, 1);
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
