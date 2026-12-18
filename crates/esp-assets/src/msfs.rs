//! Convert MSFS glTF models into the engine Model the renderer
//! already draws, so Community aircraft and scenery placements share
//! the PBR path with P3D content. Coordinate conversion: glTF is
//! right handed Y up, openESP model space matches MDL, so X flips
//! and triangle winding reverses.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use esp_formats::{cfg, gltf, mdl};
use glam::{Mat4, Quat, Vec3};

use crate::animation::{Animation, Key, Track, Visibility};
use crate::{Aircraft, Lod, Material, Mesh, Model, ModelCompat, Node};

fn convert_position(v: [f32; 3]) -> [f32; 3] {
    [-v[0], v[1], v[2]]
}

pub fn model_from_gltf(source: &gltf::Model) -> Model {
    let materials = if source.materials.is_empty() {
        vec![default_material(&gltf::Material::default())]
    } else {
        source.materials.iter().map(default_material).collect()
    };
    let mut parents = vec![None; source.nodes.len()];
    for (index, node) in source.nodes.iter().enumerate() {
        for child in &node.children {
            if *child < parents.len() {
                parents[*child] = Some(index);
            }
        }
    }
    let animations = convert_animations(source);
    let mut animated_nodes = vec![false; source.nodes.len()];
    for animation in &animations {
        for track in &animation.tracks {
            if let Some(flag) = animated_nodes.get_mut(track.id as usize) {
                *flag = true;
            }
        }
    }
    let mut nodes: Vec<Node> = source
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| Node {
            name: node.name.clone(),
            parent: parents[index],
            transform: node_transform(node),
            animation: animated_nodes[index].then_some(index),
            visibility: None,
            visibility_all: vec![],
        })
        .collect();
    // Blur discs and blurred blades stay in the model; behavior
    // visibility decides, and this parked default hides them when
    // no behavior binds the node. Still parts get the inverse
    // default only when a blurred sibling exists in the name.
    let mut visibility = Vec::new();
    for (index, node) in source.nodes.iter().enumerate() {
        let lower = node.name.to_ascii_lowercase();
        if lower.contains("blur") {
            let condition = visibility.len();
            visibility.push(Visibility {
                default_visible: false,
                source: Some(crate::animation::Source::Code {
                    expression: "(A:PROP RPM:1, rpm) 400 >= (A:TURB ENG N1:1, percent) 25 >= or (A:ROTOR RPM PCT, percent) 40 >= or".into(),
                    lag: None,
                }),
            });
            nodes[index].visibility = Some(condition);
        }
    }
    let mut meshes = Vec::new();
    let mut behavior_diagnostics = Vec::new();
    for (node_index, node) in source.nodes.iter().enumerate() {
        let Some(mesh_index) = node.mesh else {
            continue;
        };
        let Some(mesh) = source.meshes.get(mesh_index) else {
            continue;
        };
        let skin = node.skin.and_then(|index| source.skins.get(index));
        for primitive in &mesh.primitives {
            let hidden = primitive
                .material
                .and_then(|index| source.materials.get(index))
                .is_some_and(|material| {
                    material
                        .extensions
                        .iter()
                        .any(|name| name.contains("occluder") || name.contains("invisible"))
                });
            if hidden {
                continue;
            }
            // Skinned vertices are authored in model space. Split
            // by dominant joint and move each group into joint
            // space with the inverse bind matrix, so the animated
            // joint transform positions it and bind pose is exact.
            // Optimized MSFS skins carry one joint per vertex.
            let joint_of = |vertex: usize| -> Option<usize> {
                let skin = skin?;
                let joints = primitive.joints.get(vertex)?;
                let weights = primitive
                    .weights
                    .get(vertex)
                    .copied()
                    .unwrap_or([1.0, 0.0, 0.0, 0.0]);
                let slot = weights
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .map(|(slot, _)| slot)
                    .unwrap_or(0);
                skin.joints.get(joints[slot] as usize).copied()
            };
            let mut groups: Vec<(Option<usize>, Vec<u32>)> = Vec::new();
            for triangle in primitive.indices.as_chunks::<3>().0 {
                let joint = if skin.is_some() {
                    joint_of(triangle[0] as usize)
                } else {
                    None
                };
                match groups.iter_mut().find(|(group, _)| *group == joint) {
                    Some((_, indices)) => indices.extend_from_slice(triangle),
                    None => groups.push((joint, triangle.to_vec())),
                }
            }
            if groups.is_empty() {
                groups.push((None, Vec::new()));
            }
            for (joint, group_indices) in groups {
                let inverse_bind = joint.and_then(|joint_node| {
                    let skin = skin?;
                    let slot = skin.joints.iter().position(|j| *j == joint_node)?;
                    skin.inverse_bind_matrices
                        .get(slot)
                        .map(|matrix| Mat4::from_cols_array(matrix))
                });
                if joint.is_some() && inverse_bind.is_none() {
                    behavior_diagnostics.push(format!(
                        "skinned node {} joint has no inverse bind matrix; bind pose kept",
                        node.name
                    ));
                }
                let mut remap: HashMap<u32, u32> = HashMap::new();
                let mut vertices = Vec::new();
                let mut tangents = Vec::new();
                let mut colors = Vec::new();
                let mut indices = Vec::with_capacity(group_indices.len());
                for &index in &group_indices {
                    let local = *remap.entry(index).or_insert_with(|| {
                        let i = index as usize;
                        let position = primitive.positions.get(i).copied().unwrap_or([0.0; 3]);
                        let normal = primitive.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
                        let (position, normal) = match inverse_bind {
                            Some(matrix) => {
                                let p = matrix.transform_point3(Vec3::from_array(position));
                                let n = matrix.transform_vector3(Vec3::from_array(normal));
                                (
                                    convert_position(p.to_array()),
                                    convert_position(n.normalize_or_zero().to_array()),
                                )
                            }
                            None => (convert_position(position), convert_position(normal)),
                        };
                        vertices.push(mdl::geometry::Vertex {
                            position,
                            normal,
                            uv: primitive.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                        });
                        if let Some(tangent) = primitive.tangents.get(i) {
                            let first = match inverse_bind {
                                Some(matrix) => {
                                    let v = matrix.transform_vector3(Vec3::new(
                                        tangent[0], tangent[1], tangent[2],
                                    ));
                                    Vec3::new(-v.x, v.y, v.z)
                                }
                                None => Vec3::new(-tangent[0], tangent[1], tangent[2]),
                            };
                            let normal = Vec3::from_array(vertices.last().unwrap().normal);
                            tangents.push(mdl::geometry::Tangent {
                                first: first.to_array(),
                                second: (normal.cross(first) * (-tangent[3])).to_array(),
                            });
                        }
                        if let Some(color) = primitive.colors.get(i) {
                            colors.push(*color);
                        }
                        (vertices.len() - 1) as u32
                    });
                    indices.push(local);
                }
                for triangle in indices.as_chunks_mut::<3>().0 {
                    triangle.swap(1, 2);
                }
                let colors = (colors.len() == vertices.len()
                    && colors
                        .iter()
                        .any(|color| color.iter().any(|value| (*value - 1.0).abs() > 0.004)))
                .then_some(colors);
                let vertex_count = vertices.len();
                meshes.push(Mesh {
                    vertices,
                    tangents: (tangents.len() == vertex_count && !tangents.is_empty())
                        .then_some(tangents),
                    colors,
                    indices,
                    node: node_index,
                    transform_node: if inverse_bind.is_some() { joint } else { None },
                    material: primitive
                        .material
                        .filter(|index| *index < materials.len())
                        .unwrap_or(0),
                    mouse_rectangle: -1,
                    skin_weights: None,
                    bones: None,
                });
            }
        }
    }
    Model {
        compat: ModelCompat {
            form: *b"GLTF",
            pbr_materials: materials.len(),
            ..ModelCompat::default()
        },
        nodes,
        materials,
        lods: vec![Lod { level: 0, meshes }],
        animations,
        visibility,
        mouse_rectangles: Vec::new(),
        effects: Vec::new(),
        updates: Vec::new(),
        input_events: Vec::new(),
        behavior_diagnostics,
    }
}

/// glTF animations become engine animations with key times
/// normalized to 0..100. Behavior binding rescales to the
/// authored ANIM_LENGTH frame range. STEP and CUBICSPLINE
/// channels are sampled so the linear track sampler keeps their
/// shape. Rotation quaternions mirror like node transforms;
/// translation x flips; scale passes through.
fn convert_animations(source: &gltf::Model) -> Vec<Animation> {
    let mut animations = Vec::new();
    for animation in &source.animations {
        let duration = animation
            .channels
            .iter()
            .filter_map(|channel| channel.times.iter().copied().reduce(f32::max))
            .reduce(f32::max)
            .unwrap_or(0.0);
        let mut tracks = Vec::new();
        for channel in &animation.channels {
            if channel.node >= source.nodes.len() || channel.times.is_empty() {
                continue;
            }
            let kind = match channel.path.as_str() {
                "rotation" => 0,
                "scale" => 1,
                "translation" => 2,
                _ => continue,
            };
            let samples = sample_times(channel, duration);
            let mut keys = Vec::with_capacity(samples.len());
            for time in samples {
                let value = channel.sample(time);
                let key = match kind {
                    0 if value.len() >= 4 => {
                        let q = glam::Quat::from_xyzw(value[0], -value[1], -value[2], value[3])
                            .normalize();
                        glam::Vec4::from_array(q.to_array())
                    }
                    1 if value.len() >= 3 => glam::Vec4::new(value[0], value[1], value[2], 0.0),
                    2 if value.len() >= 3 => glam::Vec4::new(-value[0], value[1], value[2], 0.0),
                    _ => continue,
                };
                if !key.is_finite() {
                    continue;
                }
                let normalized = if duration > 0.0 {
                    time / duration * 100.0
                } else {
                    0.0
                };
                if keys
                    .last()
                    .is_some_and(|last: &Key| (last.time - normalized).abs() < 1e-6)
                {
                    continue;
                }
                keys.push(Key {
                    time: normalized,
                    value: key,
                });
            }
            if !keys.is_empty() {
                tracks.push(Track {
                    id: channel.node as u32,
                    kind,
                    keys,
                });
            }
        }
        animations.push(Animation {
            name: animation.name.clone(),
            length: 100.0,
            kind: "MSFS".into(),
            parameters: String::new(),
            source: None,
            tracks,
            absolute: true,
            wrap: false,
            delta: false,
        });
    }
    animations
}

fn sample_times(channel: &gltf::Channel, duration: f32) -> Vec<f32> {
    let mut times = channel.times.clone();
    if channel.interpolation == "STEP" {
        // Duplicate each key just before the jump so linear
        // sampling holds the stepped value.
        let mut stepped = Vec::new();
        for pair in channel.times.windows(2) {
            stepped.push(pair[0]);
            stepped.push((pair[1] - 1e-4).max(pair[0]));
        }
        if let Some(last) = channel.times.last() {
            stepped.push(*last);
        }
        times = stepped;
    } else if channel.interpolation == "CUBICSPLINE" {
        let mut subdivided = Vec::new();
        for pair in channel.times.windows(2) {
            for step in 0..4 {
                subdivided.push(pair[0] + (pair[1] - pair[0]) * step as f32 / 4.0);
            }
        }
        if let Some(last) = channel.times.last() {
            subdivided.push(*last);
        }
        times = subdivided;
    }
    if times.first().is_some_and(|time| *time > 0.0) {
        times.insert(0, 0.0);
    }
    if duration > 0.0 && times.last().is_some_and(|time| *time < duration) {
        times.push(duration);
    }
    times
}

fn node_transform(node: &gltf::Node) -> Mat4 {
    if let Some(matrix) = node.matrix {
        let m = Mat4::from_cols_array(&matrix);
        // Flip X on both sides to mirror into model space.
        let flip = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        return flip * m * flip;
    }
    // Mirror conjugation flips the Y and Z quaternion components:
    // a glTF X rotation keeps its direction in mirrored space,
    // Y and Z rotations reverse.
    let rotation = Quat::from_xyzw(
        node.rotation[0],
        -node.rotation[1],
        -node.rotation[2],
        node.rotation[3],
    );
    Mat4::from_scale_rotation_translation(
        Vec3::from_array(node.scale),
        rotation,
        Vec3::new(
            -node.translation[0],
            node.translation[1],
            node.translation[2],
        ),
    )
}

fn default_material(source: &gltf::Material) -> Material {
    let base = if source.base_color == [0.0; 4] {
        [1.0, 1.0, 1.0, 1.0]
    } else {
        source.base_color
    };
    Material {
        name: source.name.clone(),
        source: mdl::material::Material {
            // Alpha test bit and double sided bit follow the MDL
            // material encoding the renderer pipeline key reads.
            flags: if source.alpha_mode == "MASK" {
                0x400000
            } else {
                0
            },
            flags2: if source.double_sided { 8 } else { 0 },
            diffuse_texture: -1,
            detail_texture: -1,
            bump_texture: -1,
            specular_texture: -1,
            emissive_texture: -1,
            reflection_texture: -1,
            fresnel_texture: -1,
            diffuse: base,
            specular: [1.0, 1.0, 1.0, 1.0],
            specular_power: 32.0,
            detail_scale: if source.detail_scale > 0.0 {
                source.detail_scale
            } else {
                1.0
            },
            bump_scale: 1.0,
            reflection_scale: 1.0,
            precipitation_offset: 0.0,
            specular_map_power_scale: 1.0,
            specular_bloom_floor: 0.0,
            ambient_light_scale: 1.0,
            // Blend factor codes follow the MDL encoding: 5 is
            // SrcAlpha, 6 is OneMinusSrcAlpha, 2/1 is One/Zero.
            source_blend: if source.alpha_mode == "BLEND" { 5 } else { 2 },
            destination_blend: if source.alpha_mode == "BLEND" { 6 } else { 1 },
            alpha_test_function: if source.alpha_mode == "MASK" { 7 } else { 0 },
            alpha_test_threshold: source.alpha_cutoff * 255.0,
            final_alpha_multiply: 1.0,
        },
        diffuse_texture: source.base_color_texture.clone(),
        metallic_texture: source.metallic_roughness_texture.clone(),
        normal_texture: source.normal_texture.clone(),
        emissive_texture: source.emissive_texture.clone(),
        specular_texture: None,
        detail_texture: source.detail_texture.clone(),
        reflection_texture: None,
        fresnel_texture: None,
        pbr: Some(mdl::material::PbrMaterial {
            // Bit 0 marks the MSFS COMP texture layout (occlusion,
            // roughness, metallic) against the P3D metallic map
            // layout (metallic, occlusion, smoothness in alpha).
            flags: 1,
            albedo: base,
            metallic: source.metallic,
            smoothness: 1.0 - source.roughness,
            render_mode: match source.alpha_mode.as_str() {
                "MASK" => 1,
                "BLEND" => 2,
                _ => 0,
            },
            unknown_blend: [0; 2],
            masked_threshold: source.alpha_cutoff,
            albedo_texture: -1,
            metallic_texture: -1,
            normal_texture: -1,
            emissive_texture: -1,
            detail_texture: -1,
            extra: [0; 30],
        }),
        draw_order: source.draw_order,
        cast_shadow: source.cast_shadow,
        normal_scale: source.normal_scale,
        emissive_factor: source.emissive,
        occlusion_strength: source.occlusion_strength,
        blend_factors: source.blend_factors,
    }
}

/// True when root is an MSFS Community package or a SimObjects
/// aircraft folder whose model.cfg points at ModelInfo XML.
pub fn is_msfs_aircraft(root: &Path) -> bool {
    if root.join("manifest.json").is_file() && find_simobject(root).is_some() {
        return true;
    }
    if root.join("SimObjects").is_dir() || root.join("Simobjects").is_dir() {
        return find_simobject(root).is_some();
    }
    // A SimObject folder passed directly. The model folder may
    // carry a variant suffix (model.M), so scan model folders.
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name != "model" && !name.starts_with("model.") {
            continue;
        }
        let Ok(cfg_path) = crate::resolve_path(&entry.path(), "model.cfg") else {
            continue;
        };
        if std::fs::read_to_string(cfg_path)
            .map(|text| {
                let text = text.to_ascii_lowercase();
                text.contains("exterior") && text.contains(".xml")
            })
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

fn find_simobject(root: &Path) -> Option<PathBuf> {
    let simobjects = crate::resolve_path(root, "SimObjects").ok()?;
    let mut best: Option<(usize, PathBuf)> = None;
    for category in ["Airplanes", "Rotorcraft"] {
        let Ok(dir) = crate::resolve_path(&simobjects, category) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Ok(cfg_path) = crate::resolve_path(&path, "aircraft.cfg") else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(&cfg_path) else {
                continue;
            };
            let variants = text.to_ascii_lowercase().matches("[fltsim.").count();
            if variants > 0 && best.as_ref().is_none_or(|(count, _)| variants > *count) {
                best = Some((variants, path));
            }
        }
    }
    best.map(|(_, path)| path)
}

fn read_config(path: &Path) -> Result<cfg::Config> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252)
        .with_context(|| format!("parsing {}", path.display()))
}

/// Decode a scenery library record: MDL for FSX/P3D libraries,
/// RIFF GLTF container for MSFS libraries.
pub fn model_from_library_record(data: &[u8]) -> Result<Model> {
    if gltf::riff_gltf_glb(data).is_some() {
        let parsed = gltf::parse(data, &|uri| {
            Err(format!("external buffer {uri} in library model"))
        })?;
        Ok(model_from_gltf(&parsed))
    } else {
        Model::from_bytes(data)
    }
}

/// Load one glTF/GLB model file, resolving external buffers beside it.
pub fn load_model_file(path: &Path) -> Result<Model> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let parsed = gltf::parse(&bytes, &|uri| {
        let buffer = crate::resolve_path(&dir, uri).map_err(|error| error.to_string())?;
        std::fs::read(&buffer).map_err(|error| error.to_string())
    })
    .with_context(|| format!("parsing {}", path.display()))?;
    Ok(model_from_gltf(&parsed))
}

/// ModelInfo XML lists LOD files highest detail first. The
/// exterior takes LOD00; the interior takes a lower LOD because
/// both models and their textures stay resident, and a study
/// interior at LOD00 beside the exterior is what OOM-killed the
/// FlyByWire A32NX render on a small machine.
fn model_file_from_xml(xml_path: &Path, lod: usize) -> Result<PathBuf> {
    let text = std::fs::read_to_string(xml_path)
        .with_context(|| format!("reading {}", xml_path.display()))?;
    let mut files = Vec::new();
    let mut search = text.as_str();
    while let Some(at) = search.to_ascii_lowercase().find("modelfile") {
        let rest = &search[at + "modelfile".len()..];
        if let Some(quoted) = rest
            .trim_start()
            .strip_prefix('=')
            .map(str::trim_start)
            .and_then(|value| value.strip_prefix('"'))
            && let Some(end) = quoted.find('"')
        {
            files.push(quoted[..end].to_string());
        }
        search = rest;
    }
    let name = files
        .get(lod.min(files.len().saturating_sub(1)))
        .with_context(|| format!("no ModelFile in {}", xml_path.display()))?;
    let dir = xml_path.parent().unwrap_or(Path::new("."));
    crate::resolve_path(dir, name)
}

fn load_model_entry(
    package_root: &Path,
    model_dir: &Path,
    entry: &str,
    lod: usize,
) -> Result<Model> {
    let path = crate::resolve_path(model_dir, entry)?;
    let lower = entry.to_ascii_lowercase();
    if lower.ends_with(".xml") {
        let mut model = load_model_file(&model_file_from_xml(&path, lod)?)?;
        match crate::behavior::Behavior::load(package_root, &path) {
            Ok(behavior) => behavior.apply(&mut model),
            Err(error) => model
                .behavior_diagnostics
                .push(format!("behavior load: {error:#}")),
        }
        Ok(model)
    } else {
        load_model_file(&path)
    }
}

fn package_root(root: &Path, simobject: &Path) -> PathBuf {
    let mut current = Some(simobject);
    while let Some(dir) = current {
        if crate::resolve_path(dir, "ModelBehaviorDefs").is_ok()
            || dir.join("manifest.json").is_file()
        {
            return dir.to_path_buf();
        }
        current = dir.parent();
    }
    root.to_path_buf()
}

/// Variation container and its base container for a package or
/// SimObject folder, without loading models. Flight data and
/// sound lookup need the same split the model loader uses.
pub fn containers(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let simobject = if crate::resolve_path(root, "aircraft.cfg").is_ok()
        && crate::resolve_path(root, "SimObjects").is_err()
    {
        root.to_path_buf()
    } else {
        find_simobject(root)?
    };
    let base = crate::resolve_path(&simobject, "aircraft.cfg")
        .and_then(|path| read_config(&path))
        .ok()
        .and_then(|config| {
            config
                .value("variation", "base_container")
                .ok()
                .flatten()
                .map(|value| value.trim().trim_matches('"').to_string())
        })
        .filter(|value| !value.is_empty())
        .and_then(|value| crate::resolve_path(&simobject, &value).ok())
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| simobject.clone());
    Some((simobject, base))
}

/// Load an MSFS Community aircraft package, or a SimObject folder
/// inside one, into the engine Aircraft. Exterior and interior are
/// glTF through model.cfg [models] entries and ModelInfo XML, with
/// behavior XML bound onto both. Panel, sound, WASM and JS degrade
/// to absent instead of blocking the render.
pub fn load_aircraft(root: &Path, variant_index: u32) -> Result<Aircraft> {
    let simobject = if crate::resolve_path(root, "aircraft.cfg").is_ok()
        && crate::resolve_path(root, "SimObjects").is_err()
    {
        root.to_path_buf()
    } else {
        find_simobject(root)
            .with_context(|| format!("no SimObjects aircraft in {}", root.display()))?
    };
    let package = package_root(root, &simobject);
    let aircraft = read_config(&crate::resolve_path(&simobject, "aircraft.cfg")?)?;
    // A variation container overlays a base container: model and
    // texture folders come from the variation, flight model,
    // cameras, panel and sound from the base. FlyByWire ships
    // exactly this split, and reading only the variation folder
    // loses the eyepoint, contact points and panel.
    let base = aircraft
        .value("variation", "base_container")
        .ok()
        .flatten()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| {
            let value = value.trim_matches('"');
            crate::resolve_path(&simobject, value).ok()
        })
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| simobject.clone());
    let base_aircraft = if base == simobject {
        None
    } else {
        crate::resolve_path(&base, "aircraft.cfg")
            .and_then(|path| read_config(&path))
            .ok()
    };
    let base_aircraft = base_aircraft.as_ref().unwrap_or(&aircraft);
    let variants = cfg::aircraft::configurations(&aircraft)?;
    let variant = variants
        .iter()
        .find(|candidate| candidate.index == variant_index)
        .or_else(|| variants.first())
        .context("aircraft.cfg has no fltsim variants")?;
    let model_name = match variant.model.filter(|name| !name.is_empty()) {
        Some(suffix) => format!("model.{suffix}"),
        None => "model".into(),
    };
    let model_dir = crate::resolve_path(&simobject, &model_name)?;
    let model_cfg = read_config(&crate::resolve_path(&model_dir, "model.cfg")?)?;
    // Packages name the exterior entry "exterior" or, in the
    // FSX-descended spelling FlyByWire uses, "normal".
    let exterior_entry = match model_cfg.value("models", "exterior")? {
        Some(entry) => entry.to_string(),
        None => model_cfg
            .value("models", "normal")?
            .context("model.cfg has no [models] exterior or normal entry")?
            .to_string(),
    };
    let mut exterior = load_model_entry(&package, &model_dir, &exterior_entry, 0)?;
    // Interior LOD01: LOD02 is a shell with almost no animations,
    // LOD00 beside the exterior OOM-killed small machines.
    let mut interior = match model_cfg.value("models", "interior")? {
        Some(entry) => match load_model_entry(&package, &model_dir, entry, 1) {
            Ok(model) => Some(model),
            Err(error) => {
                eprintln!("msfs interior model skipped: {error:#}");
                None
            }
        },
        None => None,
    };
    let mut texture_directories: Vec<PathBuf> = Vec::new();
    let mut queue: Vec<PathBuf> = Vec::new();
    if let Some(suffix) = variant.texture.filter(|name| !name.is_empty())
        && let Ok(dir) = crate::resolve_path(&simobject, &format!("texture.{suffix}"))
    {
        queue.push(dir);
    }
    if let Ok(dir) = crate::resolve_path(&simobject, "texture") {
        queue.push(dir);
    }
    // texture.cfg in the variant folder lists fallback folders
    // (interior, shared, stock) relative to that folder. Follow
    // them in order, each fallback may list its own.
    let mut index = 0;
    while index < queue.len() {
        let dir = queue[index].clone();
        index += 1;
        if texture_directories.contains(&dir) {
            continue;
        }
        texture_directories.push(dir.clone());
        if let Ok(cfg_path) = crate::resolve_path(&dir, "texture.cfg")
            && let Ok(config) = read_config(&cfg_path)
            && let Ok(fallbacks) = cfg::texture::fallbacks(&config)
        {
            for fallback in fallbacks {
                for base in [&dir, &simobject, &package] {
                    if let Ok(path) = crate::resolve_path(base, fallback.path) {
                        if path.is_dir() && !queue.contains(&path) {
                            queue.push(path);
                        }
                        break;
                    }
                }
            }
        }
    }
    if !texture_directories.contains(&model_dir) {
        texture_directories.push(model_dir.clone());
    }
    let flight_model = crate::resolve_path(&base, "flight_model.cfg")
        .ok()
        .and_then(|path| read_config(&path).ok());
    let reference = flight_model
        .as_ref()
        .and_then(|config| cfg::aircraft::ReferencePoints::from_config(config).ok());
    let datum = reference
        .as_ref()
        .and_then(|points| points.datum_feet)
        .unwrap_or([0.0; 3]);
    let empty_cg = reference
        .as_ref()
        .and_then(|points| points.empty_cg_feet)
        .unwrap_or([0.0; 3]);
    let eyepoint = eyepoint(&base, datum);
    let (ground_offset_m, static_pitch_deg) = flight_model
        .as_ref()
        .map(|config| ground_pose(config, datum, empty_cg))
        .unwrap_or((None, None));
    let flaps = cfg::aircraft::flaps(base_aircraft)
        .ok()
        .filter(|flaps| !flaps.is_empty())
        .or_else(|| {
            flight_model
                .as_ref()
                .and_then(|config| cfg::aircraft::flaps(config).ok())
        })
        .unwrap_or_default();
    let systems = crate::resolve_path(&base, "systems.cfg")
        .ok()
        .and_then(|path| read_config(&path).ok());
    let electrical = systems
        .as_ref()
        .and_then(|config| cfg::electrical::Electrical::from_config(config).ok())
        .or_else(|| cfg::electrical::Electrical::from_config(base_aircraft).ok())
        .unwrap_or_else(|| cfg::electrical::Electrical::from_config(&empty_config()).unwrap());
    // Panel textures are named materials with no diffuse map.
    // Point them at the panel canvas the instrument host draws,
    // using the VCockpit texture names from panel.cfg.
    let panel_textures = panel_texture_names(&base);
    if !panel_textures.is_empty() {
        for model in std::iter::once(&mut exterior).chain(interior.iter_mut()) {
            for material in &mut model.materials {
                if material.diffuse_texture.is_none()
                    && panel_textures
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(&material.name))
                {
                    material.diffuse_texture = Some(format!("${}", material.name));
                }
            }
        }
    }
    Ok(Aircraft {
        title: variant.title.unwrap_or("Aircraft").into(),
        paths: Some(crate::AircraftPaths {
            package: package.clone(),
            container: simobject.clone(),
            base: base.clone(),
        }),
        flaps,
        electrical,
        exterior,
        interior,
        panel: None,
        panel_images: HashMap::new(),
        eyepoint,
        texture_directories,
        ground_offset_m,
        static_pitch_deg,
        initial_variables: apron_variables(&base),
    })
}

/// VCockpit texture names from panel.cfg, in file order.
fn panel_texture_names(base: &Path) -> Vec<String> {
    let Ok(panel_dir) = crate::resolve_path(base, "panel") else {
        return Vec::new();
    };
    let Ok(path) = crate::resolve_path(&panel_dir, "panel.cfg") else {
        return Vec::new();
    };
    let Ok(config) = read_config(&path) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for (section, properties) in config.sections.iter() {
        let Some(section) = section else { continue };
        if !section.to_ascii_lowercase().starts_with("vcockpit") {
            continue;
        }
        for (key, value) in properties.iter() {
            if key.eq_ignore_ascii_case("texture") {
                let name = value.trim().trim_matches('"').to_string();
                if !name.is_empty() && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

fn empty_config() -> cfg::Config {
    cfg::Config::parse("").expect("empty config parses")
}

fn eyepoint(simobject: &Path, datum: [f64; 3]) -> Option<Vec3> {
    let path = crate::resolve_path(simobject, "cameras.cfg").ok()?;
    let config = read_config(&path).ok()?;
    let views = cfg::camera::Views::from_config(&config).ok()?;
    let [longitudinal, lateral, vertical] = views.eyepoint_feet?;
    // Eyepoint and datum are both feet, longitudinal, lateral,
    // vertical. Sum in feet, then convert. Lateral keeps its sign:
    // pilot eyepoints sit at negative lateral in these packages
    // and the interior pilot seat is at negative model x.
    let base = Vec3::new(
        (datum[1] + lateral) as f32,
        (datum[2] + vertical) as f32,
        (datum[0] + longitudinal) as f32,
    ) * 0.3048;
    // Pilot camera InitialXyz is metres lateral, vertical,
    // longitudinal from the eyepoint.
    let offset = cfg::camera::definitions(&config)
        .ok()
        .and_then(|cameras| {
            cameras
                .into_iter()
                .find(|camera| camera.index == 0)
                .and_then(|camera| camera.initial_xyz_meters)
        })
        .or_else(|| {
            // Duplicate GUIDs elsewhere in cameras.cfg must not
            // lose the pilot offset.
            let value = config.value("CAMERADEFINITION.0", "InitialXyz").ok()??;
            let parts: Vec<f64> = value
                .split(',')
                .filter_map(|part| part.trim().parse().ok())
                .collect();
            (parts.len() == 3).then(|| [parts[0], parts[1], parts[2]])
        })
        .map(|[x, y, z]| Vec3::new(x as f32, y as f32, z as f32))
        .unwrap_or(Vec3::ZERO);
    Some(base + offset)
}

/// Parked origin height and pitch. Static CG height is the CG
/// altitude at rest; the CG sits at datum plus empty CG vertical
/// in model space, so origin height is the difference. Contact
/// point verticals are compression points below the ground plane
/// and would sink the model if used directly.
fn ground_pose(
    config: &cfg::Config,
    datum: [f64; 3],
    empty_cg: [f64; 3],
) -> (Option<f32>, Option<f32>) {
    let Ok(contacts) = cfg::contact::ContactPoints::from_config(config) else {
        return (None, None);
    };
    let origin_ft = contacts
        .static_cg_height_feet
        .map(|height| height - (datum[2] + empty_cg[2]));
    (
        origin_ft
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| (value * 0.3048) as f32),
        contacts.static_pitch_degrees.map(|value| value as f32),
    )
}

/// Initial variables from the package apron state: LocalVars
/// become L variables, gear and control positions become the A
/// variables behavior code reads parked. Only mappings that are
/// unambiguous are taken.
fn apron_variables(simobject: &Path) -> Vec<(char, String, Option<String>, esp_script::Value)> {
    let mut variables = Vec::new();
    let Ok(path) = crate::resolve_path(simobject, "apron.flt") else {
        return variables;
    };
    let Ok(config) = read_config(&path) else {
        return variables;
    };
    for (section, properties) in &config.sections {
        let Some(section) = section else { continue };
        if section.eq_ignore_ascii_case("LocalVars.0") {
            for (name, value) in properties {
                let parsed = value
                    .trim()
                    .parse::<f64>()
                    .map(esp_script::Value::Number)
                    .unwrap_or_else(|_| esp_script::Value::Text(value.trim().to_string()));
                variables.push(('L', name.to_string(), None, parsed));
            }
        }
    }
    let number = |section: &str, key: &str| {
        config
            .value(section, key)
            .ok()
            .flatten()
            .and_then(|value| value.trim().parse::<f64>().ok())
    };
    let boolean = |section: &str, key: &str| {
        config.value(section, key).ok().flatten().map(|value| {
            f64::from(value.trim().eq_ignore_ascii_case("true") || value.trim() == "1")
        })
    };
    let mut push_a = |name: &str, unit: &str, value: Option<f64>| {
        if let Some(value) = value {
            variables.push((
                'A',
                name.to_string(),
                Some(unit.to_string()),
                esp_script::Value::Number(value),
            ));
        }
    };
    push_a("SIM ON GROUND", "bool", boolean("SimVars.0", "SimOnGround"));
    push_a(
        "GEAR HANDLE POSITION",
        "bool",
        number("Controls.0", "GearsHandle").map(|value| f64::from(value > 0.0)),
    );
    for (key, name) in [
        ("Gear1", "GEAR CENTER POSITION"),
        ("Gear2", "GEAR LEFT POSITION"),
        ("Gear3", "GEAR RIGHT POSITION"),
    ] {
        push_a(name, "percent", number("Controls.0", key));
    }
    for (index, key) in ["Gear1", "Gear2", "Gear3"].iter().enumerate() {
        push_a(
            &format!("GEAR ANIMATION POSITION:{index}"),
            "percent",
            number("Controls.0", key),
        );
    }
    push_a(
        "BRAKE PARKING POSITION",
        "percent",
        number("Controls.0", "ParkingBrake").map(|value| value * 100.0),
    );
    push_a(
        "FLAPS HANDLE PERCENT",
        "percent over 100",
        number("Controls.0", "FlapsHandle").map(|value| value / 100.0),
    );
    push_a(
        "SPOILERS HANDLE POSITION",
        "percent over 100",
        number("Controls.0", "SpoilersHandle").map(|value| value / 100.0),
    );
    // Yoke and rudder are authored 0..100 with 50 neutral.
    push_a(
        "ELEVATOR DEFLECTION PCT",
        "percent over 100",
        number("Controls.0", "YokeY").map(|value| (value - 50.0) / 50.0),
    );
    push_a(
        "AILERON LEFT DEFLECTION PCT",
        "percent over 100",
        number("Controls.0", "YokeX").map(|value| (value - 50.0) / 50.0),
    );
    push_a(
        "AILERON RIGHT DEFLECTION PCT",
        "percent over 100",
        number("Controls.0", "YokeX").map(|value| (50.0 - value) / 50.0),
    );
    push_a(
        "RUDDER DEFLECTION PCT",
        "percent over 100",
        number("Controls.0", "Rudder").map(|value| (value - 50.0) / 50.0),
    );
    for (key, name) in [
        ("BeaconLights", "LIGHT BEACON"),
        ("LandingLights", "LIGHT LANDING"),
        ("LogoLights", "LIGHT LOGO"),
        ("NavLights", "LIGHT NAV"),
        ("PanelLights", "LIGHT PANEL"),
        ("RecognitionLights", "LIGHT RECOGNITION"),
        ("StrobeLights", "LIGHT STROBE"),
        ("TaxiLights", "LIGHT TAXI"),
        ("WingLights", "LIGHT WING"),
        ("PitotHeat", "PITOT HEAT"),
    ] {
        push_a(name, "bool", boolean("Switches.0", key));
    }
    variables
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_synthetic_gltf_to_engine_model() {
        let source = gltf::Model {
            materials: vec![gltf::Material {
                name: "paint".into(),
                base_color: [0.8, 0.1, 0.1, 1.0],
                metallic: 0.2,
                roughness: 0.4,
                ..gltf::Material::default()
            }],
            meshes: vec![gltf::Mesh {
                name: "tri".into(),
                primitives: vec![gltf::Primitive {
                    positions: vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    normals: vec![[0.0, 0.0, 1.0]; 3],
                    tangents: vec![],
                    colors: vec![[0.5, 0.5, 0.5, 1.0]; 3],
                    joints: vec![],
                    weights: vec![],
                    uvs: vec![[0.0, 0.0]; 3],
                    indices: vec![0, 1, 2],
                    material: Some(0),
                }],
            }],
            nodes: vec![gltf::Node {
                name: "root".into(),
                mesh: Some(0),
                ..gltf::Node::default()
            }],
            roots: vec![0],
            ..gltf::Model::default()
        };
        let model = model_from_gltf(&source);
        assert_eq!(model.compat.form, *b"GLTF");
        assert_eq!(model.lods[0].meshes[0].vertices[0].position[0], -1.0);
        assert_eq!(model.lods[0].meshes[0].indices, [0, 2, 1]);
        assert_eq!(
            model.lods[0].meshes[0].colors.as_ref().unwrap()[0],
            [0.5, 0.5, 0.5, 1.0]
        );
        let pbr = model.materials[0].pbr.as_ref().unwrap();
        assert!((pbr.smoothness - 0.6).abs() < 1e-6);
    }

    #[test]
    fn ground_pose_uses_contact_points_and_static_pitch() {
        let config = cfg::Config::parse(
            "[contact_points]\nstatic_pitch=0\nstatic_cg_height=3.7\npoint.0=1,-0.2,4.5,-6.3,2000,1,1.5,0,0.45,1.1,1,0,0,2,0,0\npoint.2=2,11,0,-3,100,0,0,0,0,0,0,0,0,4,0,0",
        )
        .unwrap();
        let (origin, pitch) = ground_pose(&config, [3.7, 0.0, 1.8], [-4.039, 0.0, -1.355]);
        // 3.7 - (1.8 - 1.355) feet = 3.255 feet.
        assert!((origin.unwrap() - 3.255 * 0.3048).abs() < 1e-5);
        assert_eq!(pitch, Some(0.0));
    }

    #[test]
    fn apron_state_publishes_local_and_gear_variables() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("apron.flt"),
            "[SimVars.0]\nSimOnGround=True\n[Controls.0]\nGear1=100\nParkingBrake=1\nYokeX=50\n[LocalVars.0]\nREADY=1\n",
        )
        .unwrap();
        let variables = apron_variables(dir.path());
        assert!(
            variables.iter().any(|(c, n, _, v)| *c == 'L'
                && n == "READY"
                && *v == esp_script::Value::Number(1.0))
        );
        assert!(variables.iter().any(|(c, n, _, v)| *c == 'A'
            && n == "GEAR CENTER POSITION"
            && *v == esp_script::Value::Number(100.0)));
    }
}
