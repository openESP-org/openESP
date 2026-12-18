//! Dynamic environment cubemap at the aircraft.
//!
//! P3D dynamic reflections render the world into a cubemap at
//! the aircraft so terrain, runway, buildings and clouds reflect
//! in paint and glass. This is that probe: 128 pixel faces,
//! RGBA16F, a full mip chain for roughness, one face refreshed
//! per frame so the cost is amortized over six frames and the
//! reflection lags reality by at most that. The material shader
//! samples it in place of the analytic sky gradient once every
//! face has rendered once; the analytic probe stays as the
//! fallback and as the sun lobe the cube is too coarse to hold.
//!
//! Faces render with the same scene draws as the main pass,
//! minus the aircraft itself and minus transparent and effect
//! geometry. Draw uniforms are camera-relative, so a face
//! camera is the main camera translated to the probe position:
//! view-projection carries the offset, geometry does not move.

use glam::{Mat4, Vec3};

pub(super) const ENV_SIZE: u32 = 128;
pub(super) const ENV_MIPS: u32 = 8;

pub(super) struct EnvProbe {
    texture: wgpu::Texture,
    cube_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    face_views: Vec<wgpu::TextureView>,
    depth: wgpu::TextureView,
    /// Next face to refresh, 0..6 in wgpu cube order:
    /// +X, -X, +Y, -Y, +Z, -Z.
    next_face: usize,
    /// Faces rendered since creation or invalidation. The probe
    /// blends in only once all six exist.
    ready_faces: usize,
    mip_pipeline: wgpu::RenderPipeline,
    mip_layout: wgpu::BindGroupLayout,
    mip_sampler: wgpu::Sampler,
}

const MIP_SHADER: &str = r#"
@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var mip_sampler: sampler;
struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}
@vertex fn vs_mip(@builtin(vertex_index) index: u32) -> Output {
    let corners = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    var out: Output;
    out.position = vec4(corners[index], 0.0, 1.0);
    out.uv = corners[index] * vec2(0.5, -0.5) + 0.5;
    return out;
}
@fragment fn fs_mip(input: Output) -> @location(0) vec4<f32> {
    return textureSample(source_texture, mip_sampler, input.uv);
}
"#;

impl EnvProbe {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("environment cubemap"),
            size: wgpu::Extent3d {
                width: ENV_SIZE,
                height: ENV_SIZE,
                depth_or_array_layers: 6,
            },
            mip_level_count: ENV_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: crate::post::SCENE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let cube_view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("environment cubemap"),
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..Default::default()
        });
        let face_views = (0..6)
            .map(|face| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("environment face"),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: face,
                    array_layer_count: Some(1),
                    base_mip_level: 0,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let depth = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("environment depth"),
                size: wgpu::Extent3d {
                    width: ENV_SIZE,
                    height: ENV_SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("environment cubemap"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let mip_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("env mip"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let mip_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("env mip"),
            source: wgpu::ShaderSource::Wgsl(MIP_SHADER.into()),
        });
        let mip_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("env mip"),
            bind_group_layouts: &[Some(&mip_layout)],
            immediate_size: 0,
        });
        let mip_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("env mip"),
            layout: Some(&mip_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &mip_shader,
                entry_point: Some("vs_mip"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &mip_shader,
                entry_point: Some("fs_mip"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: crate::post::SCENE_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            texture,
            cube_view,
            sampler,
            face_views,
            depth,
            next_face: 0,
            ready_faces: 0,
            mip_pipeline,
            mip_layout,
            mip_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("env mip"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
        }
    }

    pub(super) fn cube_view(&self) -> &wgpu::TextureView {
        &self.cube_view
    }

    pub(super) fn sampler(&self) -> &wgpu::Sampler {
        &self.sampler
    }

    /// Blend factor for the material shader: zero until every
    /// face exists, then full. A partial cube reflects black
    /// wedges, which reads worse than the analytic probe.
    pub(super) fn blend(&self) -> f32 {
        if self.ready_faces >= 6 { 1.0 } else { 0.0 }
    }

    /// Face to render this frame and its view-projection. The
    /// probe sits at the aircraft origin, a few metres above
    /// the apron, so paint reflects the stand and glass
    /// reflects the terminal. `probe_offset` is the probe
    /// position in camera-relative coordinates.
    pub(super) fn next_face(&mut self, probe_offset: Vec3) -> (usize, Mat4) {
        let face = self.next_face;
        self.next_face = (self.next_face + 1) % 6;
        (face, face_view_projection(face, probe_offset))
    }

    pub(super) fn face_view(&self, face: usize) -> &wgpu::TextureView {
        &self.face_views[face]
    }

    pub(super) fn depth_view(&self) -> &wgpu::TextureView {
        &self.depth
    }

    /// Mark a face rendered and rebuild its mip chain. Mips are
    /// per face, generated by rendering each level from the one
    /// above; roughness in the material shader picks the level.
    pub(super) fn finish_face(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        face: usize,
    ) {
        self.ready_faces = (self.ready_faces + 1).min(6);
        for mip in 1..ENV_MIPS {
            let source = self.texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("env mip source"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: face as u32,
                array_layer_count: Some(1),
                base_mip_level: mip - 1,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let target = self.texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("env mip target"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: face as u32,
                array_layer_count: Some(1),
                base_mip_level: mip,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("env mip"),
                layout: &self.mip_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&source),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.mip_sampler),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("env mip"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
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
            pass.set_pipeline(&self.mip_pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

/// Cube face view-projection in camera-relative space. Standard
/// cube orientations for a left-handed world with +Y up, matching
/// the wgpu cube sampling convention, translated so the probe
/// sits at `probe_offset` instead of the camera.
pub(super) fn face_view_projection(face: usize, probe_offset: Vec3) -> Mat4 {
    let (forward, up) = match face {
        0 => (Vec3::X, Vec3::Y),
        1 => (Vec3::NEG_X, Vec3::Y),
        2 => (Vec3::Y, Vec3::NEG_Z),
        3 => (Vec3::NEG_Y, Vec3::Z),
        4 => (Vec3::Z, Vec3::Y),
        _ => (Vec3::NEG_Z, Vec3::Y),
    };
    let projection = Mat4::perspective_infinite_reverse_lh(std::f32::consts::FRAC_PI_2, 1.0, 0.1);
    let view = Mat4::look_to_lh(Vec3::ZERO, forward, up);
    projection * view * Mat4::from_translation(-probe_offset)
}

/// A 1x1 dummy cube for passes that bind the camera layout while
/// rendering into the real cube, where binding the cube itself
/// would be a feedback loop.
pub(super) fn dummy_cube(device: &wgpu::Device) -> (wgpu::TextureView, wgpu::Sampler) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("env dummy cube"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 6,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::post::SCENE_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("env dummy cube"),
        dimension: Some(wgpu::TextureViewDimension::Cube),
        ..Default::default()
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("env dummy cube"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    });
    (view, sampler)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_projections_look_along_their_axes() {
        let axes = [
            Vec3::X,
            Vec3::NEG_X,
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::NEG_Z,
        ];
        for (face, axis) in axes.iter().enumerate() {
            let matrix = face_view_projection(face, Vec3::ZERO);
            let ahead = matrix.project_point3(*axis * 10.0);
            assert!(ahead.x.abs() < 0.01, "face {face} x {}", ahead.x);
            assert!(ahead.y.abs() < 0.01, "face {face} y {}", ahead.y);
            // Reverse-Z infinite projection: depth in (0, 1),
            // nearer geometry larger.
            assert!(ahead.z > 0.0 && ahead.z < 1.0, "face {face} z {}", ahead.z);
            let nearer = matrix.project_point3(*axis * 1.0);
            assert!(nearer.z > ahead.z, "face {face} near z {}", nearer.z);
            // Behind the probe must not project in front.
            let behind = matrix * (*axis * -10.0).extend(1.0);
            assert!(behind.w < 0.0, "face {face} behind w {}", behind.w);
        }
        // Translated probe: geometry at the probe position sits
        // at the face centre however far the camera is.
        let offset = Vec3::new(30.0, -5.0, 40.0);
        let matrix = face_view_projection(4, offset);
        let ahead = matrix.project_point3(offset + Vec3::Z * 10.0);
        assert!(ahead.x.abs() < 0.01 && ahead.y.abs() < 0.01);
    }

    #[test]
    fn mip_shader_is_valid_wgsl() {
        let shader = naga::front::wgsl::parse_str(MIP_SHADER).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&shader)
        .unwrap();
    }
}
