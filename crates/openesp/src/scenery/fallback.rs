//! Procedural stand-ins for stock library GUIDs no installed
//! package resolves. Without a base install the placements were
//! skipped and MSFS fields rendered as runway on grey void.
//! The GUID carries no name, so the shape is inferred from how
//! the field uses it: many spread placements are trees or
//! lights, tight clusters are buildings, rare placements get a
//! deterministic building or vehicle by GUID hash. Own geometry
//! and colours, nothing copied from any stock library.

use esp_assets::{Lod, Material, Mesh, Model, ModelCompat, Node};
use esp_formats::mdl;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Kind {
    Tree,
    LightPost,
    Cone,
    Hangar,
    Terminal,
    Tower,
    Vehicle,
    Shed,
}

/// Classify an unresolved GUID from its placement pattern.
pub(crate) fn classify(guid: &[u8; 16], count: usize, spread_m: f64) -> Kind {
    let hash = guid.iter().fold(0u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(u32::from(*byte))
    });
    if count >= 25 && spread_m > 300.0 {
        return match hash % 3 {
            0 => Kind::Tree,
            1 => Kind::LightPost,
            _ => Kind::Cone,
        };
    }
    if count >= 8 && spread_m < 160.0 {
        return Kind::Hangar;
    }
    if count >= 8 {
        return if hash % 2 == 0 {
            Kind::Tree
        } else {
            Kind::Shed
        };
    }
    match hash % 8 {
        0 | 1 => Kind::Hangar,
        2 => Kind::Terminal,
        3 => Kind::Tower,
        4 | 5 => Kind::Vehicle,
        _ => Kind::Shed,
    }
}

struct Builder {
    materials: Vec<Material>,
    meshes: Vec<Mesh>,
}

impl Builder {
    fn material(&mut self, colour: [f32; 3]) -> usize {
        self.materials.push(Material {
            name: String::new(),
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
                diffuse: [colour[0], colour[1], colour[2], 1.0],
                specular: [0.25, 0.25, 0.25, 1.0],
                specular_power: 18.0,
                detail_scale: 1.0,
                bump_scale: 1.0,
                reflection_scale: 0.4,
                precipitation_offset: 0.0,
                specular_map_power_scale: 1.0,
                specular_bloom_floor: 0.0,
                ambient_light_scale: 1.0,
                source_blend: 2,
                destination_blend: 1,
                alpha_test_function: 0,
                alpha_test_threshold: 0.0,
                final_alpha_multiply: 1.0,
            },
            diffuse_texture: None,
            metallic_texture: None,
            normal_texture: None,
            emissive_texture: None,
            specular_texture: None,
            detail_texture: None,
            reflection_texture: None,
            fresnel_texture: None,
            pbr: None,
            draw_order: 0,
            cast_shadow: true,
            normal_scale: 1.0,
            emissive_factor: [0.0; 3],
            occlusion_strength: 1.0,
            blend_factors: None,
        });
        self.materials.len() - 1
    }

    fn quad(&mut self, material: usize, corners: [[f32; 3]; 4], normal: [f32; 3]) {
        let mesh = match self
            .meshes
            .iter_mut()
            .find(|mesh| mesh.material == material)
        {
            Some(mesh) => mesh,
            None => {
                self.meshes.push(Mesh {
                    vertices: Vec::new(),
                    tangents: None,
                    colors: None,
                    indices: Vec::new(),
                    node: 0,
                    transform_node: None,
                    material,
                    mouse_rectangle: -1,
                    skin_weights: None,
                    bones: None,
                });
                self.meshes.last_mut().unwrap()
            }
        };
        let base = mesh.vertices.len() as u32;
        mesh.vertices
            .extend(corners.map(|position| mdl::geometry::Vertex {
                position,
                normal,
                uv: [0.0, 0.0],
            }));
        mesh.indices
            .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Axis-aligned box, centre x/z, base y, full size.
    fn box_(&mut self, material: usize, centre: [f32; 3], size: [f32; 3]) {
        let [cx, base, cz] = centre;
        let [hx, h, hz] = [size[0] * 0.5, size[1], size[2] * 0.5];
        let top = base + h;
        // Sides wound outward, roof up. No floor.
        self.quad(
            material,
            [
                [cx - hx, base, cz + hz],
                [cx + hx, base, cz + hz],
                [cx + hx, top, cz + hz],
                [cx - hx, top, cz + hz],
            ],
            [0.0, 0.0, 1.0],
        );
        self.quad(
            material,
            [
                [cx + hx, base, cz - hz],
                [cx - hx, base, cz - hz],
                [cx - hx, top, cz - hz],
                [cx + hx, top, cz - hz],
            ],
            [0.0, 0.0, -1.0],
        );
        self.quad(
            material,
            [
                [cx + hx, base, cz + hz],
                [cx + hx, base, cz - hz],
                [cx + hx, top, cz - hz],
                [cx + hx, top, cz + hz],
            ],
            [1.0, 0.0, 0.0],
        );
        self.quad(
            material,
            [
                [cx - hx, base, cz - hz],
                [cx - hx, base, cz + hz],
                [cx - hx, top, cz + hz],
                [cx - hx, top, cz - hz],
            ],
            [-1.0, 0.0, 0.0],
        );
        self.quad(
            material,
            [
                [cx - hx, top, cz - hz],
                [cx + hx, top, cz - hz],
                [cx + hx, top, cz + hz],
                [cx - hx, top, cz + hz],
            ],
            [0.0, 1.0, 0.0],
        );
    }

    /// Gable roof prism along z, eaves at base y.
    fn gable(&mut self, material: usize, centre: [f32; 3], size: [f32; 3]) {
        let [cx, base, cz] = centre;
        let [hx, h, hz] = [size[0] * 0.5, size[1], size[2] * 0.5];
        let slope = (hx * hx + h * h).sqrt();
        let normal = [h / slope, hx / slope, 0.0];
        self.quad(
            material,
            [
                [cx, base + h, cz - hz],
                [cx + hx, base, cz - hz],
                [cx + hx, base, cz + hz],
                [cx, base + h, cz + hz],
            ],
            normal,
        );
        self.quad(
            material,
            [
                [cx - hx, base, cz - hz],
                [cx, base + h, cz - hz],
                [cx, base + h, cz + hz],
                [cx - hx, base, cz + hz],
            ],
            [-normal[0], normal[1], 0.0],
        );
        for sign in [1.0f32, -1.0] {
            self.quad(
                material,
                [
                    [cx - hx, base, cz + sign * hz],
                    [cx + hx, base, cz + sign * hz],
                    [cx, base + h, cz + sign * hz],
                    [cx, base + h, cz + sign * hz],
                ],
                [0.0, 0.0, sign],
            );
        }
    }

    /// Cone or cylinder frustum, 8 sides.
    fn frustum(
        &mut self,
        material: usize,
        centre: [f32; 2],
        base: f32,
        height: f32,
        radius_bottom: f32,
        radius_top: f32,
    ) {
        const SIDES: usize = 8;
        for side in 0..SIDES {
            let a0 = side as f32 / SIDES as f32 * std::f32::consts::TAU;
            let a1 = (side + 1) as f32 / SIDES as f32 * std::f32::consts::TAU;
            let mid = (a0 + a1) * 0.5;
            let normal = [mid.cos(), 0.35, mid.sin()];
            let len =
                (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            self.quad(
                material,
                [
                    [
                        centre[0] + a0.cos() * radius_bottom,
                        base,
                        centre[1] + a0.sin() * radius_bottom,
                    ],
                    [
                        centre[0] + a1.cos() * radius_bottom,
                        base,
                        centre[1] + a1.sin() * radius_bottom,
                    ],
                    [
                        centre[0] + a1.cos() * radius_top,
                        base + height,
                        centre[1] + a1.sin() * radius_top,
                    ],
                    [
                        centre[0] + a0.cos() * radius_top,
                        base + height,
                        centre[1] + a0.sin() * radius_top,
                    ],
                ],
                [normal[0] / len, normal[1] / len, normal[2] / len],
            );
        }
    }
}

pub(crate) fn model(kind: Kind, guid: &[u8; 16]) -> Model {
    let mut b = Builder {
        materials: Vec::new(),
        meshes: Vec::new(),
    };
    let shade = f32::from(guid[0]) / 255.0;
    match kind {
        Kind::Tree => {
            let trunk = b.material([0.23, 0.16, 0.11]);
            let leaf = b.material([0.13 + shade * 0.08, 0.26 + shade * 0.10, 0.10]);
            b.frustum(trunk, [0.0, 0.0], 0.0, 2.2, 0.22, 0.14);
            b.frustum(leaf, [0.0, 0.0], 1.6, 4.6, 2.1, 0.25);
            b.frustum(leaf, [0.0, 0.0], 3.6, 3.4, 1.45, 0.12);
        }
        Kind::LightPost => {
            let pole = b.material([0.32, 0.34, 0.36]);
            let head = b.material([0.85, 0.82, 0.70]);
            b.frustum(pole, [0.0, 0.0], 0.0, 7.5, 0.14, 0.10);
            b.box_(head, [0.0, 7.5, 0.0], [1.6, 0.35, 0.5]);
        }
        Kind::Cone => {
            let orange = b.material([0.78, 0.32, 0.08]);
            let white = b.material([0.85, 0.85, 0.83]);
            b.frustum(orange, [0.0, 0.0], 0.0, 0.75, 0.32, 0.07);
            b.frustum(white, [0.0, 0.0], 0.30, 0.18, 0.225, 0.17);
        }
        Kind::Hangar => {
            let wall = b.material([0.55 + shade * 0.15, 0.57, 0.58]);
            let roof = b.material([0.30, 0.34, 0.38]);
            let door = b.material([0.20, 0.24, 0.28]);
            b.box_(wall, [0.0, 0.0, 0.0], [34.0, 7.0, 42.0]);
            b.gable(roof, [0.0, 7.0, 0.0], [35.0, 4.5, 43.0]);
            b.box_(door, [0.0, 0.0, 21.05], [26.0, 6.4, 0.15]);
        }
        Kind::Terminal => {
            let wall = b.material([0.68, 0.66, 0.62]);
            let glass = b.material([0.16, 0.24, 0.32]);
            let roof = b.material([0.36, 0.37, 0.39]);
            b.box_(wall, [0.0, 0.0, 0.0], [52.0, 9.0, 24.0]);
            b.box_(glass, [0.0, 2.6, 12.05], [48.0, 3.6, 0.15]);
            b.box_(glass, [0.0, 2.6, -12.05], [48.0, 3.6, 0.15]);
            b.box_(roof, [0.0, 9.0, 0.0], [54.0, 0.7, 26.0]);
        }
        Kind::Tower => {
            let shaft = b.material([0.60, 0.59, 0.56]);
            let glass = b.material([0.14, 0.22, 0.30]);
            let roof = b.material([0.30, 0.31, 0.33]);
            b.box_(shaft, [0.0, 0.0, 0.0], [5.0, 22.0, 5.0]);
            b.box_(glass, [0.0, 22.0, 0.0], [8.5, 3.2, 8.5]);
            b.box_(roof, [0.0, 25.2, 0.0], [9.5, 0.6, 9.5]);
        }
        Kind::Vehicle => {
            let body = b.material([0.72, 0.73, 0.74]);
            let glass = b.material([0.15, 0.20, 0.26]);
            let tyre = b.material([0.08, 0.08, 0.09]);
            b.box_(body, [0.0, 0.45, 0.0], [1.9, 0.75, 4.6]);
            b.box_(glass, [0.0, 1.2, -0.2], [1.7, 0.65, 2.4]);
            for x in [-0.85, 0.85] {
                for z in [-1.55, 1.55] {
                    b.box_(tyre, [x, 0.0, z], [0.28, 0.62, 0.62]);
                }
            }
        }
        Kind::Shed => {
            let wall = b.material([0.50 + shade * 0.18, 0.48, 0.44]);
            let roof = b.material([0.33, 0.30, 0.28]);
            b.box_(wall, [0.0, 0.0, 0.0], [9.0, 3.6, 12.0]);
            b.gable(roof, [0.0, 3.6, 0.0], [9.6, 1.8, 12.6]);
        }
    }
    Model {
        compat: ModelCompat::default(),
        nodes: vec![Node {
            name: "stock fallback".into(),
            parent: None,
            transform: glam::Mat4::IDENTITY,
            animation: None,
            visibility: None,
            visibility_all: vec![],
        }],
        materials: b.materials,
        lods: vec![Lod {
            level: 0,
            meshes: b.meshes,
        }],
        animations: Vec::new(),
        visibility: Vec::new(),
        mouse_rectangles: Vec::new(),
        effects: Vec::new(),
        updates: Vec::new(),
        input_events: Vec::new(),
        behavior_diagnostics: Vec::new(),
    }
}

/// Append one placement into a merged model for its kind.
/// Thousands of stock placements as separate scene objects
/// each upload their own buffers and draws; merged by kind
/// the whole fallback layer is a handful of draws. Shade is
/// fixed per kind so materials merge too.
pub(crate) fn append_transformed(
    merged: &mut std::collections::HashMap<Kind, Model>,
    kind: Kind,
    transform: glam::Mat4,
) {
    let source = model(kind, &[128u8; 16]);
    let target = merged.entry(kind).or_insert_with(|| Model {
        compat: ModelCompat::default(),
        nodes: vec![Node {
            name: "stock fallback merged".into(),
            parent: None,
            transform: glam::Mat4::IDENTITY,
            animation: None,
            visibility: None,
            visibility_all: vec![],
        }],
        materials: Vec::new(),
        lods: vec![Lod {
            level: 0,
            meshes: Vec::new(),
        }],
        animations: Vec::new(),
        visibility: Vec::new(),
        mouse_rectangles: Vec::new(),
        effects: Vec::new(),
        updates: Vec::new(),
        input_events: Vec::new(),
        behavior_diagnostics: Vec::new(),
    });
    if target.materials.is_empty() {
        target.materials = source.materials;
    }
    let normal_matrix = glam::Mat3::from_mat4(transform).inverse().transpose();
    for mesh in &source.lods[0].meshes {
        let target_mesh = match target.lods[0]
            .meshes
            .iter_mut()
            .find(|candidate| candidate.material == mesh.material)
        {
            Some(candidate) => candidate,
            None => {
                target.lods[0].meshes.push(Mesh {
                    vertices: Vec::new(),
                    tangents: None,
                    colors: None,
                    indices: Vec::new(),
                    node: 0,
                    transform_node: None,
                    material: mesh.material,
                    mouse_rectangle: -1,
                    skin_weights: None,
                    bones: None,
                });
                target.lods[0].meshes.last_mut().unwrap()
            }
        };
        let base = target_mesh.vertices.len() as u32;
        target_mesh
            .vertices
            .extend(mesh.vertices.iter().map(|vertex| {
                let position = transform.transform_point3(glam::Vec3::from_array(vertex.position));
                let normal =
                    (normal_matrix * glam::Vec3::from_array(vertex.normal)).normalize_or_zero();
                mdl::geometry::Vertex {
                    position: position.to_array(),
                    normal: normal.to_array(),
                    uv: vertex.uv,
                }
            }));
        target_mesh
            .indices
            .extend(mesh.indices.iter().map(|index| base + index));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_follows_placement_pattern() {
        let guid = [3u8; 16];
        assert!(matches!(
            classify(&guid, 175, 900.0),
            Kind::Tree | Kind::LightPost | Kind::Cone
        ));
        assert_eq!(classify(&guid, 28, 60.0), Kind::Hangar);
        assert!(matches!(
            classify(&guid, 1, 0.0),
            Kind::Hangar | Kind::Terminal | Kind::Tower | Kind::Vehicle | Kind::Shed
        ));
    }

    #[test]
    fn fallback_models_have_geometry_above_ground() {
        for kind in [
            Kind::Tree,
            Kind::LightPost,
            Kind::Cone,
            Kind::Hangar,
            Kind::Terminal,
            Kind::Tower,
            Kind::Vehicle,
            Kind::Shed,
        ] {
            let model = model(kind, &[7u8; 16]);
            let mesh = &model.lods[0].meshes[0];
            assert!(!mesh.indices.is_empty(), "{kind:?}");
            assert!(
                mesh.vertices.iter().all(|v| v.position[1] >= 0.0),
                "{kind:?}"
            );
            assert!(
                mesh.vertices.iter().any(|v| v.position[1] > 0.5),
                "{kind:?}"
            );
        }
    }
}
