//! Runtime model upload and dynamic instances, for AI traffic
//! and other objects created after the scene loads. Upload is
//! shared with the load-time exterior, interior and scenery
//! models so a dynamic model gets the same materials, textures
//! and pipelines; pipelines and textures are cached across both.
use super::*;
use std::path::PathBuf;

/// One model instance placed in the world at runtime. The
/// origin is kept in f64 and only made camera-relative when
/// the draw uniform is written, like the user aircraft.
pub(super) struct DynamicModel {
    pub(super) id: u64,
    pub(super) origin: DVec3,
    pub(super) rotation: Mat4,
    pub(super) nodes: Vec<Mat4>,
    pub(super) draws: Vec<Draw>,
}

pub(super) struct Uploader {
    pub(super) pipelines: Vec<wgpu::RenderPipeline>,
    indices: HashMap<(PipelineKey, u32), usize>,
    keys: Vec<PipelineKey>,
    textures: HashMap<String, (wgpu::TextureView, bool, bool, bool)>,
    pub(super) panels: HashMap<String, wgpu::Texture>,
    layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    sample_count: u32,
    compressed: bool,
}

impl Uploader {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        device: &wgpu::Device,
        layout: wgpu::PipelineLayout,
        shader: wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        sample_count: u32,
        compressed: bool,
        ground_key: PipelineKey,
    ) -> Result<Self> {
        let mut uploader = Self {
            pipelines: Vec::new(),
            indices: HashMap::new(),
            keys: Vec::new(),
            textures: HashMap::new(),
            panels: HashMap::new(),
            layout,
            shader,
            format,
            sample_count,
            compressed,
        };
        uploader.pipeline(device, ground_key)?;
        Ok(uploader)
    }

    pub(super) fn pipeline(&mut self, device: &wgpu::Device, key: PipelineKey) -> Result<usize> {
        self.pipeline_samples(device, key, self.sample_count)
    }

    /// Same material pipeline at another MSAA count, for the
    /// environment cubemap faces which render single-sampled
    /// whatever the main pass uses.
    /// Single-sample variant of an existing pipeline index, for
    /// environment cubemap faces.
    pub(super) fn env_pipeline(&mut self, device: &wgpu::Device, index: usize) -> Result<usize> {
        let key = self.keys[index];
        self.pipeline_samples(device, key, 1)
    }

    pub(super) fn pipeline_samples(
        &mut self,
        device: &wgpu::Device,
        key: PipelineKey,
        samples: u32,
    ) -> Result<usize> {
        if let Some(&index) = self.indices.get(&(key, samples)) {
            return Ok(index);
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("aircraft material"),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4, 4 => Float32x4],
                })],
            },
            primitive: wgpu::PrimitiveState {
                front_face: wgpu::FrontFace::Cw,
                cull_mode: if key.double_sided {
                    None
                } else {
                    Some(wgpu::Face::Back)
                },
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(key.depth_write),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.format,
                    blend: key.blend()?,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let index = self.pipelines.len();
        self.pipelines.push(pipeline);
        self.keys.push(key);
        self.indices.insert((key, samples), index);
        Ok(index)
    }

    /// Upload the first LOD of a model. Textures resolve across
    /// `texture_roots` in order; `aircraft` supplies rendered
    /// panel images for `$` textures on the user aircraft only.
    /// A missing texture renders in the material diffuse colour:
    /// packages with holes in their texture set stay plausible
    /// instead of showing debug magenta banners.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        draw_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        model: &Model,
        texture_roots: &[PathBuf],
        aircraft: Option<&Aircraft>,
    ) -> Result<Vec<Draw>> {
        let transforms = model.transforms()?;
        let lod = model.lods.first().context("model has no LODs")?;
        let roots_key = texture_roots
            .iter()
            .map(|path| path.to_string_lossy())
            .collect::<Vec<_>>()
            .join("|");
        let mut draws = Vec::new();
        for mesh in &lod.meshes {
            let material = &model.materials[mesh.material];
            if material.source.flags & 0x00400000 != 0 {
                anyhow::ensure!(
                    (1..=8).contains(&material.source.alpha_test_function),
                    "unsupported FSX alpha test function {}",
                    material.source.alpha_test_function
                );
            }
            let key = PipelineKey::new(
                material.source.source_blend,
                material.source.destination_blend,
                material.source.flags,
                material.source.flags2,
            );
            let pipeline_index = self.pipeline(device, key)?;
            let mut flip_v = false;
            let mut missing_texture = false;
            let view = if let Some(name) = &material.diffuse_texture {
                let cache_key = format!("{roots_key}|{name}");
                if let Some((view, flip, missing, _)) = self.textures.get(&cache_key) {
                    flip_v = *flip;
                    missing_texture = *missing;
                    view.clone()
                } else {
                    let mut is_panel = false;
                    let resolved = esp_assets::resolve_texture_in(texture_roots, name);
                    let texture = match resolved {
                        // One unreadable texture degrades its
                        // material, not the whole aircraft.
                        Some(path) => match texture::Texture::load(&path, self.compressed) {
                            Ok(texture) => texture,
                            Err(error) => {
                                eprintln!("unreadable model texture {name}: {error:#}");
                                missing_texture = true;
                                texture::Texture::rgba(1, 1, vec![255; 4], false)
                            }
                        },
                        None if name.starts_with('$') => {
                            if let Some(panel) = aircraft
                                .and_then(|a| a.panel_images.get(&name.to_ascii_uppercase()))
                            {
                                is_panel = true;
                                eprintln!(
                                    "{name}: partial gauge rendering ({} missing gauges, {} omitted elements)",
                                    panel.omitted_gauges, panel.omitted_elements
                                );
                                texture::Texture::rgba(
                                    panel.image.width(),
                                    panel.image.height(),
                                    panel.image.as_raw().clone(),
                                    false,
                                )
                            } else {
                                eprintln!("missing cockpit panel texture {name}");
                                texture::Texture::rgba(1, 1, vec![0, 0, 0, 255], false)
                            }
                        }
                        None => {
                            eprintln!("missing model texture {name}");
                            missing_texture = true;
                            texture::Texture::rgba(1, 1, vec![255; 4], false)
                        }
                    };
                    flip_v = texture.flip_v;
                    let uploaded = upload_texture(device, queue, &texture)?;
                    let view = uploaded.create_view(&Default::default());
                    if is_panel {
                        self.panels.insert(name.to_ascii_uppercase(), uploaded);
                    }
                    self.textures
                        .insert(cache_key, (view.clone(), flip_v, missing_texture, false));
                    view
                }
            } else {
                upload_texture(
                    device,
                    queue,
                    &texture::Texture::rgba(1, 1, vec![255; 4], false),
                )?
                .create_view(&Default::default())
            };
            let metallic = material::linear_texture(
                device,
                queue,
                texture_roots,
                self.compressed,
                &mut self.textures,
                material.metallic_texture.as_deref(),
            )?;
            let normal_map = material::linear_texture(
                device,
                queue,
                texture_roots,
                self.compressed,
                &mut self.textures,
                material.normal_texture.as_deref(),
            )?;
            let emissive = material::texture(
                device,
                queue,
                texture_roots,
                self.compressed,
                &mut self.textures,
                material.emissive_texture.as_deref(),
                true,
            )?;
            let specular_map = material::linear_texture(
                device,
                queue,
                texture_roots,
                self.compressed,
                &mut self.textures,
                material.specular_texture.as_deref(),
            )?;
            let detail_map = material::texture(
                device,
                queue,
                texture_roots,
                self.compressed,
                &mut self.textures,
                material.detail_texture.as_deref(),
                true,
            )?;
            let reflection_map = material::texture(
                device,
                queue,
                texture_roots,
                self.compressed,
                &mut self.textures,
                material.reflection_texture.as_deref(),
                true,
            )?;
            let fresnel_map = material::linear_texture(
                device,
                queue,
                texture_roots,
                self.compressed,
                &mut self.textures,
                material.fresnel_texture.as_deref(),
            )?;
            let (mut specular, mut surface, surface2) = material::legacy_surface(
                &material.source,
                specular_map.as_ref().map(|(_, flip, _, _)| *flip),
                detail_map.as_ref().map(|(_, flip, _, _)| *flip),
                reflection_map.as_ref().map(|(_, flip, _, _)| *flip),
                fresnel_map.as_ref().map(|(_, flip, _, _)| *flip),
                flip_v,
            );
            if material.pbr.is_some() {
                // PBR specular slot carries the emissive factor;
                // surface.z carries occlusion strength.
                specular = [
                    material.emissive_factor[0],
                    material.emissive_factor[1],
                    material.emissive_factor[2],
                    1.0,
                ];
                surface[2] = material.occlusion_strength;
            }
            let frames = normal_map.as_ref().map(|_| tangent::frames(mesh));
            let vertices: Vec<_> = mesh
                .vertices
                .iter()
                .enumerate()
                .map(|(i, v)| Vertex {
                    position: v.position,
                    normal: v.normal,
                    uv: v.uv,
                    tangent: frames.as_ref().map_or([0.0; 4], |values| values[i]),
                    color: mesh
                        .colors
                        .as_ref()
                        .and_then(|colors| colors.get(i))
                        .copied()
                        .unwrap_or([1.0; 4]),
                })
                .collect();
            let uniform = DrawUniform {
                model: Mat4::IDENTITY.to_cols_array_2d(),
                normal: Mat4::IDENTITY.to_cols_array_2d(),
                diffuse: if material.diffuse_texture.is_some()
                    && material.pbr.is_none()
                    && !missing_texture
                {
                    [1.0, 1.0, 1.0, material.source.diffuse[3]]
                } else {
                    material.source.diffuse
                },
                settings: [
                    if flip_v { 1.0 } else { 0.0 },
                    0.0,
                    if material.source.flags & 0x00400000 != 0 {
                        material.source.alpha_test_threshold / 255.0
                    } else {
                        0.0
                    },
                    if material.source.flags & 0x00400000 != 0 {
                        material.source.alpha_test_function as f32
                    } else {
                        8.0
                    },
                ],
                pbr: material.pbr.as_ref().map_or([0.0; 4], |pbr| {
                    // A named COMP/metallic map that did not resolve
                    // (stock Asobo texture outside the package) must
                    // not fall back to the glTF factor defaults of
                    // metal 1, roughness 1, which render black.
                    let missing_map = metallic.is_none() && material.metallic_texture.is_some();
                    [
                        if missing_map {
                            0.0
                        } else {
                            pbr.metallic.clamp(0.0, 1.0)
                        },
                        if missing_map {
                            0.4
                        } else {
                            1.0 - pbr.smoothness.clamp(0.0, 1.0)
                        },
                        1.0,
                        if let Some((_, metallic_flip, _, _)) = &metallic {
                            // 1/2: P3D metallic map, 3/4: MSFS COMP
                            // layout, odd values share the diffuse
                            // V flip, even values flip against it.
                            let base = if pbr.flags & 1 != 0 { 3.0 } else { 1.0 };
                            if *metallic_flip == flip_v {
                                base
                            } else {
                                base + 1.0
                            }
                        } else {
                            0.0
                        },
                    ]
                }),
                normal_settings: {
                    let mut settings =
                        normal_map
                            .as_ref()
                            .map_or([0.0; 4], |(_, normal_flip, alpha, signed)| {
                                let scale = if material.pbr.is_some() {
                                    material.normal_scale
                                } else if material.source.bump_scale.is_finite()
                                    && material.source.bump_scale > 0.0
                                {
                                    material.source.bump_scale
                                } else {
                                    1.0
                                };
                                [
                                    1.0,
                                    if *normal_flip == flip_v {
                                        -scale
                                    } else {
                                        scale
                                    },
                                    material::normal_encoding(*alpha, *signed),
                                    0.0,
                                ]
                            });
                    settings[3] = match &emissive {
                        Some((_, emissive_flip, _, _)) => material::emissive_mode(
                            material.source.flags,
                            material.source.flags2,
                            material.pbr.is_some(),
                            *emissive_flip != flip_v,
                        ),
                        None if material.pbr.is_some()
                            && material.emissive_factor.iter().any(|v| *v > 0.0) =>
                        {
                            material::emissive_mode(
                                material.source.flags,
                                material.source.flags2,
                                true,
                                false,
                            )
                        }
                        None => 0.0,
                    };
                    settings
                },
                specular,
                surface,
                surface2,
            };
            draws.push(make_draw(
                device,
                draw_layout,
                sampler,
                &view,
                DrawData {
                    vertices: &vertices,
                    indices: &mesh.indices,
                    transform: transforms[mesh.transform_node.unwrap_or(mesh.node)],
                    uniform,
                    blended: material.source.source_blend != 2
                        || material.source.destination_blend != 1,
                    draw_order: material.draw_order,
                    cast_shadow: material.cast_shadow,
                    node: Some(mesh.node),
                    transform_node: mesh.transform_node,
                    pipeline: pipeline_index,
                    metallic_map: metallic.as_ref().map(|(view, _, _, _)| view),
                    normal_map: normal_map.as_ref().map(|(view, _, _, _)| view),
                    emissive_map: emissive.as_ref().map(|(view, _, _, _)| view),
                    specular_map: specular_map.as_ref().map(|(view, _, _, _)| view),
                    detail_map: detail_map.as_ref().map(|(view, _, _, _)| view),
                    reflection_map: reflection_map.as_ref().map(|(view, _, _, _)| view),
                    fresnel_map: fresnel_map.as_ref().map(|(view, _, _, _)| view),
                },
            ));
        }
        Ok(draws)
    }
}

/// Camera-relative model matrix and normal matrix for one
/// dynamic draw.
pub(super) fn dynamic_uniform(
    origin: DVec3,
    rotation: Mat4,
    node: Mat4,
    camera: DVec3,
) -> (Mat4, Mat4) {
    let model = rotation * node;
    let transform = Mat4::from_translation((origin - camera).as_vec3()) * model;
    (transform, model.inverse().transpose())
}

impl Renderer {
    /// Add a model instance at a world origin (east, up, north
    /// in meters from the scene origin) with an attitude
    /// rotation. Returns the instance id for update and remove.
    /// The first LOD is uploaded, with no animation state: gear,
    /// flaps and props stay as modelled.
    pub fn add_dynamic_model(
        &mut self,
        model: &Model,
        texture_roots: &[PathBuf],
        origin: DVec3,
        rotation: Mat4,
    ) -> Result<u64> {
        anyhow::ensure!(
            origin.is_finite() && rotation.is_finite(),
            "invalid dynamic model placement"
        );
        let mut draws = self.uploader.upload(
            &self.device,
            &self.queue,
            &self.draw_layout,
            &self.terrain_sampler,
            model,
            texture_roots,
            None,
        )?;
        anyhow::ensure!(
            draws.iter().any(|draw| draw.count > 0),
            "model has no geometry"
        );
        let nodes = draws.iter().map(|draw| draw.transform).collect();
        for draw in &mut draws {
            draw.uniform.settings[1] = 2.0;
            draw.node = None;
        }
        let id = self.next_dynamic;
        self.next_dynamic += 1;
        self.dynamic.push(DynamicModel {
            id,
            origin,
            rotation,
            nodes,
            draws,
        });
        Ok(id)
    }

    pub fn update_dynamic_model(&mut self, id: u64, origin: DVec3, rotation: Mat4) -> bool {
        if !origin.is_finite() || !rotation.is_finite() {
            return false;
        }
        let Some(dynamic) = self.dynamic.iter_mut().find(|dynamic| dynamic.id == id) else {
            return false;
        };
        dynamic.origin = origin;
        dynamic.rotation = rotation;
        true
    }

    pub fn remove_dynamic_model(&mut self, id: u64) -> bool {
        let before = self.dynamic.len();
        self.dynamic.retain(|dynamic| dynamic.id != id);
        self.dynamic.len() != before
    }

    pub fn dynamic_model_count(&self) -> usize {
        self.dynamic.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_uniform_is_camera_relative_and_rotated() {
        let origin = DVec3::new(10_000.0, 500.0, -20_000.0);
        let camera = origin + DVec3::new(0.0, 0.0, -100.0);
        let rotation = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let (transform, normal) = dynamic_uniform(origin, rotation, Mat4::IDENTITY, camera);
        // The model origin lands 100 m ahead of the camera, and
        // its forward axis points east after a 90 degree heading.
        assert!(
            transform
                .transform_point3(Vec3::ZERO)
                .abs_diff_eq(Vec3::new(0.0, 0.0, 100.0), 0.01)
        );
        assert!(
            transform
                .transform_vector3(Vec3::Z)
                .abs_diff_eq(Vec3::X, 0.001)
        );
        assert!(
            normal
                .transform_vector3(Vec3::Y)
                .abs_diff_eq(Vec3::Y, 0.001)
        );
        // Node transforms compose inside the instance rotation.
        let node = Mat4::from_translation(Vec3::new(0.0, 0.0, 10.0));
        let (transform, _) = dynamic_uniform(origin, rotation, node, camera);
        assert!(
            transform
                .transform_point3(Vec3::ZERO)
                .abs_diff_eq(Vec3::new(10.0, 0.0, 100.0), 0.01)
        );
    }
}
