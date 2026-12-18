use crate::{
    Draw, DrawData, DrawUniform, Renderer, TerrainMesh, Vertex, make_draw, upload_texture,
};
use anyhow::{Result, ensure};
use glam::Mat4;
use std::collections::BTreeMap;
use wgpu::util::DeviceExt;

impl Renderer {
    /// Replace the terrain geometry without rebuilding the rest of the scene.
    pub fn update_terrain(&mut self, terrain: &TerrainMesh) -> Result<()> {
        let (vertices, indices) = mesh(Some(terrain))?;
        let draws = textured_draws(
            &self.device,
            &self.queue,
            &self.draw_layout,
            &self.terrain_sampler,
            terrain,
            self.terrain_blend_pipeline,
        )?;
        let count = u32::try_from(indices.len())?;
        self.ground.vertices = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("terrain vertices"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
        self.ground.indices = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("terrain indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            });
        self.ground.count = count;
        self.terrain_draws = draws;
        self.field.update(&self.device, &self.queue, Some(terrain));
        self.ground_tracks_camera = false;
        Ok(())
    }
}

pub(super) fn mesh(terrain: Option<&TerrainMesh>) -> Result<(Vec<Vertex>, Vec<u32>)> {
    if let Some(terrain) = terrain {
        ensure!(
            terrain.vertices.len() == terrain.normals.len()
                && terrain.vertices.len() == terrain.land_classes.len()
                && terrain.vertices.len() == terrain.texture_sets.len()
                && !terrain.indices.is_empty()
                && terrain.indices.len().is_multiple_of(3)
                && terrain.vertices.iter().all(|vertex| vertex.is_finite())
                && terrain.normals.iter().all(|normal| normal.is_finite())
                && terrain
                    .indices
                    .iter()
                    .all(|index| (*index as usize) < terrain.vertices.len()),
            "invalid terrain mesh"
        );
        let vertices = terrain
            .vertices
            .iter()
            .zip(&terrain.normals)
            .zip(&terrain.land_classes)
            .map(|((position, normal), class)| Vertex {
                position: position.as_vec3().to_array(),
                normal: normal.as_vec3().to_array(),
                uv: [0.0; 2],
                tangent: {
                    let [r, g, b] = land_colour(*class);
                    [r, g, b, 1.0]
                },
                color: [1.0; 4],
            })
            .collect();
        return Ok((vertices, terrain.indices.clone()));
    }
    // Keep grid UVs precise near the camera while the surrounding fill reaches the horizon.
    let extent = 40_000.0;
    let pattern = 1_024.0;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut quad = |points: [(f64, f64); 4]| {
        let base = vertices.len() as u32;
        for (x, z) in points {
            vertices.push(Vertex {
                position: [x as f32, 0.0, z as f32],
                normal: [0.0, 1.0, 0.0],
                uv: [x as f32, z as f32],
                tangent: [0.0; 4],
                color: [1.0; 4],
            });
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    };
    quad([
        (-pattern, -pattern),
        (-pattern, pattern),
        (pattern, pattern),
        (pattern, -pattern),
    ]);
    quad([
        (-extent, pattern),
        (-extent, extent),
        (extent, extent),
        (extent, pattern),
    ]);
    quad([
        (-extent, -extent),
        (-extent, -pattern),
        (extent, -pattern),
        (extent, -extent),
    ]);
    quad([
        (-extent, -pattern),
        (-extent, pattern),
        (-pattern, pattern),
        (-pattern, -pattern),
    ]);
    quad([
        (pattern, -pattern),
        (pattern, pattern),
        (extent, pattern),
        (extent, -pattern),
    ]);
    Ok((vertices, indices))
}

/// Build opaque base draws and blended transition draws for the terrain.
pub(super) fn textured_draws(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    terrain: &TerrainMesh,
    blend_pipeline: usize,
) -> Result<Vec<Draw>> {
    let groups = texture_batches(terrain)?;
    let compressed = device
        .features()
        .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
    let mut result = Vec::new();
    for ((overlay, key), (vertices, indices)) in groups {
        let image = &terrain.textures[&key];
        if !compressed
            && !matches!(
                image.format,
                esp_assets::texture::Format::Rgba8 | esp_assets::texture::Format::Png
            )
        {
            continue;
        }
        let view = upload_texture(device, queue, image)?.create_view(&Default::default());
        result.push(make_draw(
            device,
            layout,
            sampler,
            &view,
            DrawData {
                vertices: &vertices,
                indices: &indices,
                transform: Mat4::IDENTITY,
                uniform: DrawUniform {
                    model: Mat4::IDENTITY.to_cols_array_2d(),
                    normal: Mat4::IDENTITY.to_cols_array_2d(),
                    diffuse: [1.0; 4],
                    settings: [
                        f32::from(image.flip_v),
                        if overlay { 5.0 } else { 4.0 },
                        0.0,
                        0.0,
                    ],
                    pbr: [0.0; 4],
                    normal_settings: [0.0; 4],
                    specular: [0.0; 4],
                    surface: [0.0; 4],
                    surface2: [0.0; 4],
                },
                blended: false,
                draw_order: 0,
                cast_shadow: true,
                node: None,
                transform_node: None,
                pipeline: if overlay { blend_pipeline } else { 0 },
                metallic_map: None,
                normal_map: None,
                emissive_map: None,
                specular_map: None,
                detail_map: None,
                reflection_map: None,
                fresnel_map: None,
            },
        ));
    }
    Ok(result)
}

type TextureBatches = BTreeMap<(bool, u32), (Vec<Vertex>, Vec<u32>)>;

fn texture_batches(terrain: &TerrainMesh) -> Result<TextureBatches> {
    let (vertices, _) = mesh(Some(terrain))?;
    let mut groups = TextureBatches::new();
    for triangle in terrain.indices.as_chunks::<3>().0 {
        let keys = triangle.map(|index| {
            terrain.texture_sets[index as usize].filter(|key| terrain.textures.contains_key(key))
        });
        let Some(base) = keys.iter().flatten().next().copied() else {
            continue;
        };
        let mut add = |key, overlay| -> Result<()> {
            let (group_vertices, group_indices) = groups.entry((overlay, key)).or_default();
            for (index, vertex_key) in triangle.iter().zip(keys) {
                let mut vertex = vertices[*index as usize];
                vertex.uv = [vertex.position[0] / 1200.0, -vertex.position[2] / 1200.0];
                vertex.tangent[3] = if !overlay || vertex_key == Some(key) {
                    1.0
                } else {
                    0.0
                };
                group_indices.push(u32::try_from(group_vertices.len())?);
                group_vertices.push(vertex);
            }
            Ok(())
        };
        add(base, false)?;
        let mut added = [None; 2];
        let mut count = 0;
        for key in keys.into_iter().flatten().filter(|key| *key != base) {
            if added.contains(&Some(key)) {
                continue;
            }
            add(key, true)?;
            added[count] = Some(key);
            count += 1;
        }
    }
    Ok(groups)
}

// Approximate colours until region/season texture lookup and water rendering are available.
// Class meanings are defined by the Prepar3D Terrain SDK's Olson table.
fn land_colour(class: Option<u8>) -> [f32; 3] {
    match class {
        Some(0 | 100 | 123..=127) => [0.07, 0.17, 0.23],
        Some(1 | 101..=121 | 136) => [0.36, 0.35, 0.32],
        Some(
            3..=6 | 13 | 19..=29 | 32..=34 | 48 | 54 | 60..=62 | 72 | 78 | 89 | 90 | 144 | 145,
        ) => [0.16, 0.26, 0.13],
        Some(8 | 11 | 50..=52 | 69 | 99 | 129 | 137 | 146) => [0.48, 0.39, 0.25],
        Some(9 | 42 | 53 | 63 | 130 | 131 | 133 | 138 | 141) => [0.32, 0.31, 0.26],
        Some(122 | 142 | 143) => [0.72, 0.75, 0.74],
        Some(
            2
            | 7
            | 10
            | 12
            | 16
            | 17
            | 30
            | 31
            | 35..=38
            | 40
            | 41
            | 43..=47
            | 55..=59
            | 64
            | 76
            | 91..=98
            | 128
            | 134
            | 135
            | 139
            | 140
            | 147,
        ) => [0.29, 0.35, 0.19],
        _ => [0.32, 0.32, 0.32],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    #[test]
    fn terrain_mesh_keeps_heights_and_rejects_bad_indices() {
        let mut terrain = TerrainMesh {
            vertices: vec![DVec3::ZERO, DVec3::X, DVec3::new(0.0, 10.0, 1.0)],
            normals: vec![DVec3::Y; 3],
            land_classes: vec![Some(0), Some(3), None],
            texture_sets: vec![None; 3],
            textures: Default::default(),
            indices: vec![0, 1, 2],
        };
        let (vertices, indices) = mesh(Some(&terrain)).unwrap();
        assert_eq!(vertices[2].position, [0.0, 10.0, 1.0]);
        assert_eq!(vertices[0].tangent, [0.07, 0.17, 0.23, 1.0]);
        assert_ne!(vertices[0].tangent, vertices[1].tangent);
        assert_eq!(indices, [0, 1, 2]);
        terrain.indices[2] = 3;
        assert!(mesh(Some(&terrain)).is_err());
        assert!(!mesh(None).unwrap().1.is_empty());
    }

    #[test]
    fn blends_texture_transitions_and_keeps_uvs_anchored() {
        let mut terrain = TerrainMesh {
            vertices: vec![
                DVec3::ZERO,
                DVec3::new(1200.0, 0.0, 0.0),
                DVec3::new(0.0, 0.0, 1200.0),
                DVec3::new(1200.0, 0.0, 1200.0),
            ],
            normals: vec![DVec3::Y; 4],
            land_classes: vec![None; 4],
            texture_sets: vec![Some(7), Some(9), Some(7), Some(9)],
            textures: [7, 9]
                .map(|key| {
                    (
                        key,
                        esp_assets::texture::Texture::rgba(1, 1, vec![255; 4], false),
                    )
                })
                .into(),
            indices: vec![0, 2, 3, 1, 3, 2],
        };
        let batches = texture_batches(&terrain).unwrap();
        assert_eq!(batches.len(), 4);
        let (vertices, indices) = &batches[&(false, 7)];
        assert_eq!(indices, &[0, 1, 2]);
        assert_eq!(vertices[1].uv, [0.0, -1.0]);
        assert_eq!(vertices[2].uv, [1.0, -1.0]);
        let (overlay, _) = &batches[&(true, 9)];
        assert_eq!(
            overlay
                .iter()
                .map(|vertex| vertex.tangent[3])
                .collect::<Vec<_>>(),
            [0.0, 0.0, 1.0]
        );
        terrain.textures.remove(&9);
        let fallback = texture_batches(&terrain).unwrap();
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[&(false, 7)].1.len(), 6);
    }

    #[test]
    fn terrain_shader_is_valid_wgsl() {
        let shader = naga::front::wgsl::parse_str(crate::AIRCRAFT_SHADER).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&shader)
        .unwrap();
    }

    #[test]
    #[ignore = "requires a GPU adapter"]
    fn renders_textured_terrain_offscreen() {
        pollster::block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::PRIMARY,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions::default())
                .await
                .unwrap();
            let bc = adapter.features() & wgpu::Features::TEXTURE_COMPRESSION_BC;
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    required_features: bc,
                    ..Default::default()
                })
                .await
                .unwrap();
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(crate::AIRCRAFT_SHADER.into()),
            });
            let two_sided_test = std::env::var("OPENESP_TWO_SIDED").ok();
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None, layout: None,
                vertex: wgpu::VertexState {
                    module: &shader, entry_point: Some("vs_main"), compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4, 4 => Float32x4],
                    })],
                },
                primitive: wgpu::PrimitiveState { cull_mode: None, front_face: if two_sided_test.is_some() { wgpu::FrontFace::Cw } else { wgpu::FrontFace::Ccw }, ..Default::default() },
                depth_stencil: None, multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader, entry_point: Some("fs_main"), compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8UnormSrgb, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
                }), multiview_mask: None, cache: None,
            });
            let emissive_path = std::env::var_os("OPENESP_EMISSIVE_TEXTURE");
            let cloud_test = std::env::var("OPENESP_CLOUD_OCCLUSION").ok();
            let shadow_test = std::env::var("OPENESP_CLOUD_SHADOW").ok();
            let spotlight_test = std::env::var("OPENESP_EFFECT_SPOTLIGHT").ok();
            let point_test = std::env::var("OPENESP_EFFECT_POINTLIGHT").ok();
            let visibility = std::env::var("OPENESP_VISIBILITY_METERS")
                .ok()
                .map(|value| value.parse::<f32>().unwrap())
                .unwrap_or(0.0);
            let normal_path = std::env::var_os("OPENESP_NORMAL_TEXTURE");
            let emissive_day = std::env::var_os("OPENESP_EMISSIVE_DAY").is_some();
            let panel_on = std::env::var_os("OPENESP_PANEL_LIGHT_ON").is_some();
            let encoded_mode = std::env::var("OPENESP_EMISSIVE_MODE")
                .ok()
                .map(|value| value.parse::<f32>().unwrap())
                .unwrap_or(1.0);
            let mut camera = crate::sky::CameraUniform {
                view_projection: Mat4::from_cols_array_2d(&[
                    [1.0 / 600.0, 0.0, 0.0, 0.0],
                    [0.0, 0.0, 0.0, 0.0],
                    [
                        0.0,
                        if two_sided_test.is_some() {
                            1.0 / 600.0
                        } else {
                            -1.0 / 600.0
                        },
                        0.0,
                        0.0,
                    ],
                    [0.0, 0.0, 0.0, 1.0],
                ])
                .to_cols_array_2d(),
                inverse_view_projection: Mat4::IDENTITY.to_cols_array_2d(),
                sun: if normal_path.is_some() {
                    [0.6, 0.8, 0.0, 0.0]
                } else if emissive_path.is_some() && !emissive_day {
                    [0.0, -1.0, 0.0, 0.0]
                } else {
                    [0.0, 1.0, 0.0, 0.0]
                },
                lighting: [f32::from(panel_on), visibility, 0.0, 0.0],
                clouds: [[0.0; 4]; 3],
                world: [0.0; 4],
                previous_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
                previous_world: [0.0; 4],
                temporal: [0.0; 4],
                moon: [0.0; 4],
                rain: [0.0, -9.0, 0.0, 0.0],
                ground: [0.0; 4],
                spotlights: [[[0.0; 4]; 4]; 8],
                photo: [-0.1, 1.12, 1.0, 0.0],
                photo2: [1.0, 0.0, 0.0, 0.0],
                interact: [0.0; 4],
                interact2: [0.0; 4],
                cloud_style: [[1.0; 4]; 3],
                rain2: [2.0, 0.0, 0.0, 0.0],
                gi_sky: [0.24, 0.32, 0.46, 0.0],
                gi_ground: [0.23, 0.20, 0.16, 0.0],
                shadow_view_projection: Mat4::IDENTITY.to_cols_array_2d(),
                shadow: [0.0; 4],
                effects: [0.0; 4],
                shadow_cascades: [Mat4::IDENTITY.to_cols_array_2d(); 2],
                shadow_params: [[0.0; 4]; 2],
                atmosphere: [0.0; 4],
                lights: [0.0; 4],
            };
            if let Some(mode) = &cloud_test {
                camera.sun[3] = 50.0;
                if mode == "cloud" {
                    camera.clouds[0] = [10.0, 30.0, 1.0, 0.0];
                }
                if mode == "behind" {
                    camera.clouds[0] = [-100.0, 30.0, 1.0, 0.0];
                }
            }
            if let Some(mode) = &shadow_test {
                camera.sun = [0.3, 0.9, 0.3, 0.0];
                if mode != "clear" {
                    camera.clouds[0] = [500.0, 600.0, 0.75, 0.0];
                }
                if mode == "moved" {
                    camera.world[0] = 1800.0;
                }
                if mode == "above" {
                    camera.sun[3] = 1500.0;
                }
            }
            if let Some(mode) = spotlight_test.as_ref().or(point_test.as_ref()) {
                let paths = std::env::var_os("OPENESP_AIRCRAFT_PATHS").unwrap();
                let aircraft = std::env::split_paths(&paths).next().unwrap();
                let root = std::path::PathBuf::from(std::env::var_os("OPENESP_P3D_ROOT").unwrap());
                let model = esp_assets::Model::load(&aircraft.join("model/B737_800.mdl")).unwrap();
                let content = esp_assets::effects::LightEffects::load_for_models(
                    &aircraft,
                    &root,
                    &[(false, &model)],
                )
                .unwrap();
                let effect_camera_layout =
                    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: None,
                        entries: &[wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        }],
                    });
                let mut effects = crate::effects::Effects::new(
                    &device,
                    &queue,
                    &effect_camera_layout,
                    wgpu::TextureFormat::Rgba8UnormSrgb,
                    1,
                    &content,
                )
                .unwrap();
                let node = content.attachments[0].node;
                let mut transforms = vec![Mat4::IDENTITY; model.nodes.len()];
                transforms[node] = Mat4::from_translation(glam::Vec3::new(0.0, 8.0, 0.0))
                    * Mat4::from_rotation_x(if mode == "away" {
                        0.0
                    } else {
                        std::f32::consts::PI
                    });
                let mut visible = vec![false; model.nodes.len()];
                visible[node] = point_test.is_none() && mode != "off";
                effects.update_model(false, &transforms, &visible).unwrap();
                let mut switches = [false; 14];
                switches[3] = mode == "nav";
                switches[2] = mode.starts_with("strobe");
                effects.switches(switches);
                let observer = crate::Camera::looking_at(DVec3::ZERO, DVec3::Z);
                camera.sun = [0.0, -1.0, 0.0, 0.0];
                let scale = if point_test.is_some() { 25.0 } else { 100.0 };
                camera.view_projection[0][0] = 1.0 / scale;
                camera.view_projection[2][1] = -1.0 / scale;
                let time = match mode.as_str() {
                    "strobe-first" => 0.02,
                    "strobe-between" => 0.15,
                    "strobe-second" => 0.21,
                    _ => 0.0,
                };
                camera.spotlights = effects.spotlight_uniforms(
                    &observer,
                    DVec3::ZERO,
                    Mat4::IDENTITY,
                    -glam::Vec3::Y,
                    false,
                    time,
                );
                if point_test.is_some() {
                    assert_eq!(
                        camera.spotlights.iter().any(|light| light[3][2] == 1.0),
                        mode != "strobe-between"
                    );
                } else {
                    assert_eq!(camera.spotlights[0][2][3] > 0.0, mode != "off");
                    assert_eq!(
                        effects.spotlight_uniforms(
                            &observer,
                            DVec3::ZERO,
                            Mat4::IDENTITY,
                            -glam::Vec3::Y,
                            true,
                            0.0
                        )[0][2][3]
                            > 0.0,
                        mode != "off"
                    );
                    assert_eq!(
                        effects.spotlight_uniforms(
                            &observer,
                            DVec3::ZERO,
                            Mat4::IDENTITY,
                            glam::Vec3::Y,
                            false,
                            0.0
                        )[0][2][3],
                        0.0
                    );
                }
            }
            camera.lights[0] = camera.spotlights.iter().filter(|l| l[2][3] > 0.0).count() as f32;
            let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&camera),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let (shadow_view, shadow_sampler) = crate::shadow::dummy_shadow(&device);
            let (env_view, env_sampler) = crate::env::dummy_cube(&device);
            let environment =
                crate::environment::Environment::new(&device, &camera_buffer, &shadow_view);
            let mut test_lights: Vec<crate::environment::Light> = camera.spotlights.to_vec();
            environment.upload_lights(
                &queue,
                &mut test_lights,
                Mat4::from_cols_array_2d(&camera.view_projection),
            );
            let camera_bind = crate::shadow::camera_bind(
                &device,
                &pipeline.get_bind_group_layout(0),
                &camera_buffer,
                &shadow_view,
                &shadow_sampler,
                &environment,
                (&env_view, &env_sampler),
            );
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            });
            let external = std::env::var_os("OPENESP_TERRAIN_TEXTURE");
            let external_second = std::env::var_os("OPENESP_TERRAIN_TEXTURE_2");
            let texture = external.as_ref().map_or_else(
                || esp_assets::texture::Texture::rgba(1, 1, vec![255, 0, 0, 255], false),
                |path| {
                    esp_assets::texture::Texture::load(std::path::Path::new(path), !bc.is_empty())
                        .unwrap()
                },
            );
            let second_texture = external_second.as_ref().map_or_else(
                || esp_assets::texture::Texture::rgba(1, 1, vec![0, 0, 255, 255], false),
                |path| {
                    esp_assets::texture::Texture::load(std::path::Path::new(path), !bc.is_empty())
                        .unwrap()
                },
            );
            let two_textures = external.is_none() || external_second.is_some();
            let terrain = TerrainMesh {
                vertices: vec![
                    glam::DVec3::new(-600.0, 0.0, 600.0),
                    glam::DVec3::new(1800.0, 0.0, 600.0),
                    glam::DVec3::new(-600.0, 0.0, -1800.0),
                ],
                normals: vec![
                    if two_sided_test
                        .as_deref()
                        .is_some_and(|mode| mode.ends_with("back"))
                    {
                        -glam::DVec3::Y
                    } else {
                        glam::DVec3::Y
                    };
                    3
                ],
                land_classes: vec![Some(3); 3],
                texture_sets: if two_textures {
                    vec![Some(7), Some(9), Some(7)]
                } else {
                    vec![Some(7); 3]
                },
                textures: [(7, texture), (9, second_texture)].into(),
                indices: if two_sided_test
                    .as_deref()
                    .is_some_and(|mode| mode.ends_with("back"))
                {
                    vec![0, 2, 1]
                } else {
                    vec![0, 1, 2]
                },
            };
            let mut draws = textured_draws(
                &device,
                &queue,
                &pipeline.get_bind_group_layout(1),
                &sampler,
                &terrain,
                0,
            )
            .unwrap();
            if two_sided_test
                .as_deref()
                .is_some_and(|mode| mode.starts_with("pbr"))
                || spotlight_test.as_deref() == Some("pbr")
            {
                for draw in &mut draws {
                    draw.uniform.pbr = [0.0, 0.7, 1.0, 0.0];
                    queue.write_buffer(&draw.buffer, 0, bytemuck::bytes_of(&draw.uniform));
                }
            }
            if cloud_test.is_some() {
                for draw in &mut draws {
                    draw.uniform.model[3][1] = -50.0;
                    queue.write_buffer(&draw.buffer, 0, bytemuck::bytes_of(&draw.uniform));
                }
            }
            if let Some(path) = &normal_path {
                let image =
                    esp_assets::texture::Texture::load(std::path::Path::new(path), !bc.is_empty())
                        .unwrap();
                let normal = crate::upload_texture_with_color_space(&device, &queue, &image, false)
                    .unwrap()
                    .create_view(&Default::default());
                let white = crate::upload_texture(
                    &device,
                    &queue,
                    &esp_assets::texture::Texture::rgba(1, 1, vec![255; 4], false),
                )
                .unwrap()
                .create_view(&Default::default());
                let vertices = [
                    Vertex {
                        position: [-600.0, 0.0, 600.0],
                        normal: [0.0, 1.0, 0.0],
                        uv: [0.0, 0.0],
                        tangent: [1.0, 0.0, 0.0, 1.0],
                        color: [1.0; 4],
                    },
                    Vertex {
                        position: [1800.0, 0.0, 600.0],
                        normal: [0.0, 1.0, 0.0],
                        uv: [2.0, 0.0],
                        tangent: [1.0, 0.0, 0.0, 1.0],
                        color: [1.0; 4],
                    },
                    Vertex {
                        position: [-600.0, 0.0, -1800.0],
                        normal: [0.0, 1.0, 0.0],
                        uv: [0.0, 2.0],
                        tangent: [1.0, 0.0, 0.0, 1.0],
                        color: [1.0; 4],
                    },
                ];
                draws = vec![make_draw(
                    &device,
                    &pipeline.get_bind_group_layout(1),
                    &sampler,
                    &white,
                    DrawData {
                        vertices: &vertices,
                        indices: &[0, 1, 2],
                        transform: Mat4::IDENTITY,
                        uniform: DrawUniform {
                            model: Mat4::IDENTITY.to_cols_array_2d(),
                            normal: Mat4::IDENTITY.to_cols_array_2d(),
                            diffuse: [1.0; 4],
                            settings: [0.0; 4],
                            pbr: [0.0; 4],
                            normal_settings: [
                                1.0,
                                -1.0,
                                crate::material::normal_encoding(
                                    image.normal_x_in_alpha,
                                    image.signed,
                                ),
                                0.0,
                            ],
                            specular: [0.0; 4],
                            surface: [0.0; 4],
                            surface2: [0.0; 4],
                        },
                        blended: false,
                        draw_order: 0,
                        cast_shadow: true,
                        node: None,
                        transform_node: None,
                        pipeline: 0,
                        metallic_map: None,
                        normal_map: Some(&normal),
                        emissive_map: None,
                        specular_map: None,
                        detail_map: None,
                        reflection_map: None,
                        fresnel_map: None,
                    },
                )];
            }
            if let Some(path) = &emissive_path {
                let image =
                    esp_assets::texture::Texture::load(std::path::Path::new(path), !bc.is_empty())
                        .unwrap();
                let emission = crate::upload_texture(&device, &queue, &image)
                    .unwrap()
                    .create_view(&Default::default());
                let black = crate::upload_texture(
                    &device,
                    &queue,
                    &esp_assets::texture::Texture::rgba(1, 1, vec![0, 0, 0, 255], false),
                )
                .unwrap()
                .create_view(&Default::default());
                for draw in &mut draws {
                    draw.uniform.normal_settings[3] = encoded_mode;
                    queue.write_buffer(&draw.buffer, 0, bytemuck::bytes_of(&draw.uniform));
                    draw.bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: None,
                        layout: &pipeline.get_bind_group_layout(1),
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: draw.buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&black),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&black),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::TextureView(&black),
                            },
                            wgpu::BindGroupEntry {
                                binding: 5,
                                resource: wgpu::BindingResource::TextureView(&emission),
                            },
                        ],
                    });
                }
            }
            assert_eq!(
                draws.len(),
                if normal_path.is_some() {
                    1
                } else if two_textures {
                    2
                } else {
                    1
                }
            );
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 64,
                    height: 64,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let output = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 64 * 64 * 4,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let view = target.create_view(&Default::default());
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &camera_bind, &[]);
                let cloud_dummy = |format| {
                    device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: None,
                            size: wgpu::Extent3d {
                                width: 1,
                                height: 1,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        })
                        .create_view(&Default::default())
                };
                let cloud_colour = cloud_dummy(wgpu::TextureFormat::Rgba16Float);
                let cloud_distance = cloud_dummy(wgpu::TextureFormat::R16Float);
                let cloud_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &pipeline.get_bind_group_layout(2),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&cloud_colour),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&cloud_distance),
                        },
                    ],
                });
                pass.set_bind_group(2, &cloud_bind, &[]);
                for draw in &draws {
                    pass.set_bind_group(1, &draw.bind, &[]);
                    pass.set_vertex_buffer(0, draw.vertices.slice(..));
                    pass.set_index_buffer(draw.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..draw.count, 0, 0..1);
                }
            }
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &output,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(64),
                    },
                },
                wgpu::Extent3d {
                    width: 64,
                    height: 64,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);
            let (sender, receiver) = std::sync::mpsc::channel();
            output
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send(result);
                });
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            receiver.recv().unwrap().unwrap();
            let pixels = output.slice(..).get_mapped_range().unwrap();
            let center = &pixels[(32 * 64 + 32) * 4..][..4];
            if let Some(mode) = &point_test {
                let brightest = pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|pixel| &pixel[..3])
                    .max()
                    .copied()
                    .unwrap();
                assert_eq!(
                    brightest > 50,
                    mode != "strobe-between",
                    "point light intensity: {brightest}"
                );
            } else if let Some(mode) = &spotlight_test {
                let brightest = pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| pixel[0])
                    .max()
                    .unwrap();
                assert_eq!(
                    brightest > 50,
                    mode == "on" || mode == "pbr",
                    "spotlight intensity: {brightest}"
                );
            } else if let Some(mode) = &cloud_test {
                let green = pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| u64::from(pixel[1]))
                    .sum::<u64>();
                if mode == "cloud" {
                    assert!(green > 20_000, "cloud did not obscure terrain: {green}");
                } else {
                    assert!(green < 1000, "unexpected green in clear terrain: {green}");
                }
            } else if visibility > 0.0 {
                let corner = &pixels[(5 * 64 + 5) * 4..][..4];
                assert!(
                    corner[0] > 100 && corner[1] > 100 && corner[2] > 100,
                    "fog pixel: {corner:?}"
                );
            } else if normal_path.is_some() {
                let pixels = pixels.as_chunks::<4>().0;
                let minimum = pixels.iter().map(|pixel| pixel[0]).min().unwrap();
                let maximum = pixels.iter().map(|pixel| pixel[0]).max().unwrap();
                assert!(
                    maximum.saturating_sub(minimum) > 5,
                    "normal map did not change lighting"
                );
            } else if emissive_path.is_some() {
                let lit = pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[..3].iter().any(|channel| *channel > 20));
                assert_eq!(
                    lit,
                    std::env::var_os("OPENESP_EMISSIVE_EXPECT_DARK").is_none()
                );
            } else if two_sided_test.is_some() && external.is_none() {
                assert!(
                    center[0] > 180,
                    "two-sided surface missed direct sunlight: {center:?}"
                );
            } else if external.is_none() {
                assert!(
                    center[0] > 40 && center[1] < 5 && center[2] > 40,
                    "pixel: {center:?}"
                );
            } else {
                assert!(
                    pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|pixel| pixel[..3] != center[..3])
                );
            }
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
                if let Some(mode) = &point_test {
                    match mode.as_str() {
                        "nav" => "../../target/b737-nav-point-lights.png",
                        "strobe-first" => "../../target/b737-strobe-first-light.png",
                        "strobe-second" => "../../target/b737-strobe-second-light.png",
                        _ => "../../target/b737-strobe-between-light.png",
                    }
                } else if let Some(mode) = &spotlight_test {
                    if mode == "pbr" {
                        "../../target/b737-landing-beam-pbr-headless.png"
                    } else if mode == "on" {
                        "../../target/b737-landing-beam-headless.png"
                    } else {
                        "../../target/b737-landing-beam-off-headless.png"
                    }
                } else if let Some(mode) = &two_sided_test {
                    match mode.as_str() {
                        "legacy-back" => "../../target/two-sided-legacy-back.png",
                        "pbr-front" => "../../target/two-sided-pbr-front.png",
                        "pbr-back" => "../../target/two-sided-pbr-back.png",
                        _ => "../../target/two-sided-legacy-front.png",
                    }
                } else if let Some(mode) = &shadow_test {
                    match mode.as_str() {
                        "clear" => "../../target/cloud-shadow-clear.png",
                        "moved" => "../../target/cloud-shadow-moved.png",
                        "above" => "../../target/cloud-shadow-above.png",
                        _ => "../../target/cloud-shadow-ground.png",
                    }
                } else if cloud_test.as_deref() == Some("cloud") {
                    "../../target/cloud-occlusion-headless.png"
                } else if cloud_test.is_some() {
                    "../../target/cloud-clear-headless.png"
                } else if visibility > 0.0 {
                    "../../target/visibility-headless.png"
                } else if normal_path.is_some() {
                    "../../target/legacy-bump-headless.png"
                } else if emissive_path.is_some() {
                    "../../target/emissive-headless.png"
                } else if external.is_some() {
                    "../../target/terrain-texture-headless.png"
                } else {
                    "../../target/terrain-blend-headless.png"
                },
            );
            image::save_buffer(path, &pixels, 64, 64, image::ColorType::Rgba8).unwrap();
        });
    }

    #[test]
    #[ignore = "requires a GPU adapter"]
    fn wet_ground_water_glint_and_splashes_offscreen() {
        let (device, queue) = pollster::block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::PRIMARY,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions::default())
                .await
                .unwrap();
            eprintln!("offscreen adapter: {:?}", adapter.get_info().name);
            adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await
                .unwrap()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(crate::AIRCRAFT_SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4, 4 => Float32x4],
                })],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let white = crate::upload_texture(
            &device,
            &queue,
            &esp_assets::texture::Texture::rgba(1, 1, vec![255; 4], false),
        )
        .unwrap()
        .create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 256,
                height: 256,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256 * 256 * 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        // Ground plane below and ahead of the camera, sun low ahead:
        // the geometry where wet pavement and water glint.
        let render = |mode: f32,
                      tangent: [f32; 4],
                      sun: [f32; 3],
                      wet: f32,
                      rain: f32,
                      above_clouds: bool| {
            let camera = crate::Camera::looking_at(
                glam::DVec3::new(0.0, 10.0, 0.0),
                glam::DVec3::new(0.0, 0.0, 100.0),
            );
            let matrix = camera.view_projection(1.0);
            let uniform = crate::sky::CameraUniform {
                view_projection: matrix.to_cols_array_2d(),
                inverse_view_projection: matrix.inverse().to_cols_array_2d(),
                sun: [
                    sun[0],
                    sun[1],
                    sun[2],
                    if above_clouds { 5000.0 } else { 10.0 },
                ],
                lighting: [0.0, 100_000.0, rain, 0.0],
                // Above a cloud base the screen rain overlay is
                // suppressed, which isolates ground splashes.
                clouds: if above_clouds {
                    [[660.0, 1400.0, 0.01, 0.0], [0.0; 4], [0.0; 4]]
                } else {
                    [[0.0; 4]; 3]
                },
                world: [0.0, 0.0, 3.7, 0.0],
                previous_view_projection: Mat4::IDENTITY.to_cols_array_2d(),
                previous_world: [0.0; 4],
                temporal: [0.0; 4],
                moon: [0.0; 4],
                rain: [0.0, -9.0, 0.0, wet],
                ground: [0.0, 0.0, 10.0, 5.0],
                spotlights: [[[0.0; 4]; 4]; 8],
                photo: [-0.1, 1.12, 1.0, 0.0],
                photo2: [1.0, 0.0, 0.0, 0.0],
                interact: [0.0; 4],
                interact2: [0.0; 4],
                cloud_style: [[1.0; 4]; 3],
                rain2: [2.0, 0.0, 0.0, 0.0],
                gi_sky: [0.24, 0.32, 0.46, 0.0],
                gi_ground: [0.23, 0.20, 0.16, 0.0],
                shadow_view_projection: Mat4::IDENTITY.to_cols_array_2d(),
                shadow: [0.0; 4],
                effects: [0.0; 4],
                shadow_cascades: [Mat4::IDENTITY.to_cols_array_2d(); 2],
                shadow_params: [[0.0; 4]; 2],
                atmosphere: [0.0; 4],
                lights: [0.0; 4],
            };
            let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&uniform),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let (shadow_view, shadow_sampler) = crate::shadow::dummy_shadow(&device);
            let (env_view, env_sampler) = crate::env::dummy_cube(&device);
            let environment =
                crate::environment::Environment::new(&device, &camera_buffer, &shadow_view);
            let camera_bind = crate::shadow::camera_bind(
                &device,
                &pipeline.get_bind_group_layout(0),
                &camera_buffer,
                &shadow_view,
                &shadow_sampler,
                &environment,
                (&env_view, &env_sampler),
            );
            let corners = [(-200.0, 2.0), (200.0, 2.0), (200.0, 400.0), (-200.0, 400.0)];
            let vertices: Vec<Vertex> = corners
                .iter()
                .map(|(x, z)| Vertex {
                    position: [*x, -10.0, *z],
                    normal: [0.0, 1.0, 0.0],
                    uv: [*x, *z],
                    tangent,
                    color: [1.0; 4],
                })
                .collect();
            let draw = make_draw(
                &device,
                &pipeline.get_bind_group_layout(1),
                &sampler,
                &white,
                DrawData {
                    vertices: &vertices,
                    indices: &[0, 1, 2, 0, 2, 3],
                    transform: Mat4::IDENTITY,
                    uniform: DrawUniform {
                        model: Mat4::IDENTITY.to_cols_array_2d(),
                        normal: Mat4::IDENTITY.to_cols_array_2d(),
                        diffuse: [0.25, 0.25, 0.25, 1.0],
                        settings: [0.0, mode, 0.0, 0.0],
                        pbr: [0.0; 4],
                        normal_settings: [0.0; 4],
                        specular: [0.0; 4],
                        surface: [0.0; 4],
                        surface2: [0.0; 4],
                    },
                    blended: false,
                    draw_order: 0,
                    cast_shadow: true,
                    node: None,
                    transform_node: None,
                    pipeline: 0,
                    metallic_map: None,
                    normal_map: None,
                    emissive_map: None,
                    specular_map: None,
                    detail_map: None,
                    reflection_map: None,
                    fresnel_map: None,
                },
            );
            let dummy = |format| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: None,
                        size: wgpu::Extent3d {
                            width: 1,
                            height: 1,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            let cloud_colour = dummy(wgpu::TextureFormat::Rgba16Float);
            let cloud_distance = dummy(wgpu::TextureFormat::R16Float);
            let cloud_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(2),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&cloud_colour),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&cloud_distance),
                    },
                ],
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let view = target.create_view(&Default::default());
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &camera_bind, &[]);
                pass.set_bind_group(1, &draw.bind, &[]);
                pass.set_bind_group(2, &cloud_bind, &[]);
                pass.set_vertex_buffer(0, draw.vertices.slice(..));
                pass.set_index_buffer(draw.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..draw.count, 0, 0..1);
            }
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &output,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256 * 4),
                        rows_per_image: Some(256),
                    },
                },
                target.size(),
            );
            queue.submit([encoder.finish()]);
            let (sender, receiver) = std::sync::mpsc::channel();
            output
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send(result);
                });
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            receiver.recv().unwrap().unwrap();
            let image = output.slice(..).get_mapped_range().unwrap().to_vec();
            output.unmap();
            image
        };
        let luminance = |image: &[u8]| {
            image
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0)
                .sum::<f64>()
                / (image.len() / 4) as f64
        };
        let bright = |image: &[u8]| {
            image
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 170 && p[1] > 170)
                .count()
        };
        let sun_ahead = [0.0, 0.30, 0.95];
        let sun_behind = [0.0, 0.30, -0.95];
        let dry = render(2.0, [0.0; 4], sun_ahead, 0.0, 0.0, false);
        let wet = render(2.0, [0.0; 4], sun_ahead, 1.0, 0.0, false);
        let water_tangent = [0.07, 0.17, 0.23, 1.0];
        let water_ahead = render(3.0, water_tangent, sun_ahead, 0.0, 0.0, false);
        let water_behind = render(3.0, water_tangent, sun_behind, 0.0, 0.0, false);
        // Splashes isolated: same wet pavement, rain on and off,
        // with the screen overlay suppressed above cloud base.
        let splash_off = render(2.0, [0.0; 4], sun_ahead, 1.0, 0.0, true);
        let splash_on = render(2.0, [0.0; 4], sun_ahead, 1.0, 1.0, true);
        let splash_changed = splash_off
            .as_chunks::<4>()
            .0
            .iter()
            .zip(splash_on.as_chunks::<4>().0.iter())
            .skip(256 * 170)
            .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 6))
            .count();
        eprintln!(
            "pavement luminance dry {:.1} wet {:.1} (bright px {} -> {}); water glint bright px ahead {} behind {}; splash changed px {}",
            luminance(&dry),
            luminance(&wet),
            bright(&dry),
            bright(&wet),
            bright(&water_ahead),
            bright(&water_behind),
            splash_changed
        );
        image::save_buffer(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/wet-pavement-headless.png"),
            &wet,
            256,
            256,
            image::ColorType::Rgba8,
        )
        .unwrap();
        image::save_buffer(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/water-glint-headless.png"),
            &water_ahead,
            256,
            256,
            image::ColorType::Rgba8,
        )
        .unwrap();
        assert!(
            bright(&wet) > bright(&dry) + 200,
            "wet pavement does not shine toward the sun"
        );
        assert!(
            bright(&water_ahead) > bright(&water_behind) + 200,
            "water has no sun glint"
        );
        assert!(
            splash_changed > 100,
            "rain splashes missing: {splash_changed}"
        );
        // Procedural ground detail: the same plane in terrain
        // mode must carry far more near-ground texture gradient
        // than in plain mode, at a similar mean luminance.
        let gradient = |image: &[u8]| {
            let mut total = 0.0;
            let mut count = 0usize;
            for row in 170..255 {
                for col in 0..240 {
                    let at = |c: usize| {
                        let p = &image[(row * 256 + c) * 4..][..3];
                        (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
                    };
                    total += (at(col + 16) - at(col)).abs();
                    count += 1;
                }
            }
            total / count as f64
        };
        let plain = render(0.0, [0.0; 4], sun_behind, 0.0, 0.0, false);
        let detailed = render(3.0, [0.16, 0.26, 0.13, 1.0], sun_behind, 0.0, 0.0, false);
        let (plain_gradient, detail_gradient) = (gradient(&plain), gradient(&detailed));
        eprintln!(
            "ground detail gradient plain {plain_gradient:.3} terrain {detail_gradient:.3}; luminance plain {:.1} terrain {:.1}",
            luminance(&plain),
            luminance(&detailed)
        );
        image::save_buffer(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/ground-detail-headless.png"),
            &detailed,
            256,
            256,
            image::ColorType::Rgba8,
        )
        .unwrap();
        assert!(
            detail_gradient > plain_gradient * 2.0 && detail_gradient > 0.8,
            "ground detail gradient {detail_gradient} vs plain {plain_gradient}"
        );
    }
}
