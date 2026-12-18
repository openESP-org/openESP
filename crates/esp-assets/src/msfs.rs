//! Convert MSFS glTF models into the engine Model the renderer
//! already draws, so Community aircraft and scenery placements share
//! the PBR path with P3D content. Coordinate conversion: glTF is
//! right handed Y up, openESP model space matches MDL, so X flips
//! and triangle winding reverses.

use crate::{Lod, Material, Mesh, Model, ModelCompat, Node};
use esp_formats::{gltf, mdl};
use glam::{Mat4, Quat, Vec3};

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
        let Some(mesh_index) = node.mesh else {
            continue;
        };
        let Some(mesh) = source.meshes.get(mesh_index) else {
            continue;
        };
        for primitive in &mesh.primitives {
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
    let rotation = Quat::from_xyzw(
        -node.rotation[0],
        node.rotation[1],
        node.rotation[2],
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
            flags: 0,
            flags2: 0,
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
            source_blend: 0,
            destination_blend: 0,
            alpha_test_function: 0,
            alpha_test_threshold: source.alpha_cutoff,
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
            flags: 0,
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
