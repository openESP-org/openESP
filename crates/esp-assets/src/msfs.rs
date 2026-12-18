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
    let nodes = source
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| Node {
            parent: parents[index],
            transform: node_transform(node),
            animation: None,
            visibility: None,
        })
        .collect();
    let mut meshes = Vec::new();
    for (node_index, node) in source.nodes.iter().enumerate() {
        // Static pose is engines off: rotor blur discs hide, the
        // still blades show. Behavior XML visibility is not
        // executed yet, so variant parts still all draw.
        if node.name.to_ascii_lowercase().contains("blur") {
            continue;
        }
        let Some(mesh_index) = node.mesh else {
            continue;
        };
        let Some(mesh) = source.meshes.get(mesh_index) else {
            continue;
        };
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
            let vertices = primitive
                .positions
                .iter()
                .enumerate()
                .map(|(i, position)| mdl::geometry::Vertex {
                    position: convert_position(*position),
                    normal: convert_position(
                        primitive.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                    ),
                    uv: primitive.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                })
                .collect();
            let mut indices = primitive.indices.clone();
            for triangle in indices.as_chunks_mut::<3>().0 {
                triangle.swap(1, 2);
            }
            meshes.push(Mesh {
                vertices,
                tangents: None,
                indices,
                node: node_index,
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
    Model {
        compat: ModelCompat {
            form: *b"GLTF",
            pbr_materials: materials.len(),
            ..ModelCompat::default()
        },
        nodes,
        materials,
        lods: vec![Lod { level: 0, meshes }],
        animations: Vec::new(),
        visibility: Vec::new(),
        mouse_rectangles: Vec::new(),
        effects: Vec::new(),
    }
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
            detail_scale: 1.0,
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
        detail_texture: None,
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
    // A SimObject folder passed directly.
    let Ok(model_dir) = crate::resolve_path(root, "model") else {
        return false;
    };
    let Ok(cfg_path) = crate::resolve_path(&model_dir, "model.cfg") else {
        return false;
    };
    std::fs::read_to_string(cfg_path)
        .map(|text| text.to_ascii_lowercase().contains("exterior"))
        .unwrap_or(false)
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

fn load_model_entry(model_dir: &Path, entry: &str, lod: usize) -> Result<Model> {
    let path = crate::resolve_path(model_dir, entry)?;
    let lower = entry.to_ascii_lowercase();
    if lower.ends_with(".xml") {
        load_model_file(&model_file_from_xml(&path, lod)?)
    } else {
        load_model_file(&path)
    }
}

/// Load an MSFS Community aircraft package, or a SimObject folder
/// inside one, into the engine Aircraft. Exterior and interior are
/// glTF through model.cfg [models] entries and ModelInfo XML.
/// Panel, sound, behavior XML and the flight model degrade to
/// absent instead of blocking the render.
pub fn load_aircraft(root: &Path, variant_index: u32) -> Result<Aircraft> {
    let simobject = if crate::resolve_path(root, "aircraft.cfg").is_ok()
        && crate::resolve_path(root, "SimObjects").is_err()
    {
        root.to_path_buf()
    } else {
        find_simobject(root)
            .with_context(|| format!("no SimObjects aircraft in {}", root.display()))?
    };
    let aircraft = read_config(&crate::resolve_path(&simobject, "aircraft.cfg")?)?;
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
    let exterior = load_model_entry(&model_dir, &exterior_entry, 0)?;
    let interior = match model_cfg.value("models", "interior")? {
        Some(entry) => match load_model_entry(&model_dir, entry, 2) {
            Ok(model) => Some(model),
            Err(error) => {
                eprintln!("msfs interior model skipped: {error:#}");
                None
            }
        },
        None => None,
    };
    let mut texture_directories = Vec::new();
    if let Some(suffix) = variant.texture.filter(|name| !name.is_empty())
        && let Ok(dir) = crate::resolve_path(&simobject, &format!("texture.{suffix}"))
    {
        texture_directories.push(dir);
    }
    if let Ok(dir) = crate::resolve_path(&simobject, "texture") {
        texture_directories.push(dir);
    }
    texture_directories.push(model_dir.clone());
    let eyepoint = eyepoint(&simobject);
    let flaps = cfg::aircraft::flaps(&aircraft).unwrap_or_default();
    let electrical = cfg::electrical::Electrical::from_config(&aircraft)
        .unwrap_or_else(|_| cfg::electrical::Electrical::from_config(&empty_config()).unwrap());
    Ok(Aircraft {
        title: variant.title.unwrap_or("Aircraft").into(),
        flaps,
        electrical,
        exterior,
        interior,
        panel: None,
        panel_images: HashMap::new(),
        eyepoint,
        texture_directories,
    })
}

fn empty_config() -> cfg::Config {
    cfg::Config::parse("").expect("empty config parses")
}

fn eyepoint(simobject: &Path) -> Option<Vec3> {
    let path = crate::resolve_path(simobject, "cameras.cfg").ok()?;
    let config = read_config(&path).ok()?;
    let views = cfg::camera::Views::from_config(&config).ok()?;
    let [longitudinal, lateral, vertical] = views.eyepoint_feet?;
    // MSFS eyepoint is feet from the reference datum, and the
    // datum itself is metres from the model origin in
    // flight_model.cfg, longitudinal, lateral, vertical.
    let datum = crate::resolve_path(simobject, "flight_model.cfg")
        .ok()
        .and_then(|path| read_config(&path).ok())
        .and_then(|config| {
            config
                .value("weight_and_balance", "reference_datum_position")
                .ok()
                .flatten()
                .map(str::to_string)
        })
        .and_then(|value| {
            let parts: Vec<f64> = value
                .split(',')
                .filter_map(|part| part.trim().parse().ok())
                .collect();
            (parts.len() == 3).then(|| [parts[0], parts[1], parts[2]])
        })
        .unwrap_or([0.0; 3]);
    Some(Vec3::new(
        (datum[1] + lateral * 0.3048) as f32,
        (datum[2] + vertical * 0.3048) as f32,
        (datum[0] + longitudinal * 0.3048) as f32,
    ))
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
        let pbr = model.materials[0].pbr.as_ref().unwrap();
        assert!((pbr.smoothness - 0.6).abs() < 1e-6);
    }
}
