//! Sun shadow map: one cascade fitted to the aircraft.
//!
//! Adapted from the unfinished run8 shadow work. One 2048 map
//! over a 190 m radius gives about 0.19 m texels at the stand,
//! where shadows are judged; distant terrain keeps cloud shadow
//! and the contact ellipse. Cascades are a later track.

use glam::{Mat4, Vec3};
use wgpu::{Device, RenderPipeline, TextureFormat};

const SHADOW_SIZE: u32 = 2048;
const SHADOW_RADIUS: f32 = 190.0;

/// Camera bind group layout: the uniform, the shadow map and
/// the environment cubemap, so every pipeline that binds the
/// camera can receive shadows and reflect the world.
pub(super) fn camera_layout(device: &Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("camera"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::Cube,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

pub(super) fn camera_bind(
    device: &Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
    shadow_view: &wgpu::TextureView,
    shadow_sampler: &wgpu::Sampler,
    env_view: &wgpu::TextureView,
    env_sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("camera"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(shadow_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(shadow_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(env_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(env_sampler),
            },
        ],
    })
}

/// A 1x1 shadow map stand-in for tests that render receivers
/// without a shadow pass; strength stays zero in their uniforms.
#[cfg(test)]
pub(super) fn dummy_shadow(device: &Device) -> (wgpu::TextureView, wgpu::Sampler) {
    let view = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default());
    (view, comparison_sampler(device))
}

fn comparison_sampler(device: &Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("shadow"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    })
}

/// Light view-projection for a frustum centred on a
/// camera-relative ground point, plus its depth extent. The
/// centre is snapped to shadow texels in light space, or the
/// whole map shimmers as the aircraft taxis.
fn shadow_matrix(centre: Vec3, sun: Vec3, height_above_ground: f64) -> (Mat4, f32) {
    let sun = sun.normalize();
    let extent = SHADOW_RADIUS + height_above_ground.clamp(0.0, 2000.0) as f32 + 100.0;
    let up = if sun.y > 0.98 { Vec3::Z } else { Vec3::Y };
    let eye = centre + sun * extent;
    let view = Mat4::look_at_rh(eye, centre, up);
    let texel = SHADOW_RADIUS * 2.0 / SHADOW_SIZE as f32;
    let centre_light = view.transform_point3(centre);
    let snapped = Vec3::new(
        (centre_light.x / texel).floor() * texel,
        (centre_light.y / texel).floor() * texel,
        centre_light.z,
    );
    let shift = view.inverse().transform_vector3(snapped - centre_light);
    let view = Mat4::look_at_rh(eye + shift, centre + shift, up);
    let projection = Mat4::orthographic_rh(
        -SHADOW_RADIUS,
        SHADOW_RADIUS,
        -SHADOW_RADIUS,
        SHADOW_RADIUS,
        0.0,
        extent * 2.0,
    );
    (projection * view, extent)
}

/// Sun shadow map centred on the aircraft. Casters are the
/// exterior aircraft, scenery objects, placement statics and
/// dynamic models. Autogen buildings and trees do not cast yet.
pub(super) struct Shadow {
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    draw_pipeline: RenderPipeline,
    // Uniform-only camera bind for the caster pass: the full
    // camera bind also carries the shadow map, which cannot be
    // bound as a resource while it is the depth attachment.
    caster_bind: wgpu::BindGroup,
    active: bool,
}

impl Shadow {
    pub(super) fn new(
        device: &Device,
        draw_layout: &wgpu::BindGroupLayout,
        camera_buffer: &wgpu::Buffer,
    ) -> Self {
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("shadow map"),
                size: wgpu::Extent3d {
                    width: SHADOW_SIZE,
                    height: SHADOW_SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let caster_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow camera"),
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
        let caster_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow camera"),
            layout: &caster_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow casters"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shadow_cast.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow casters"),
            bind_group_layouts: &[Some(&caster_layout), Some(draw_layout)],
            immediate_size: 0,
        });
        let draw_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow casters"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<crate::Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x3,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x2,
                            offset: 24,
                            shader_location: 2,
                        },
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState {
                front_face: wgpu::FrontFace::Cw,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            view,
            sampler: comparison_sampler(device),
            draw_pipeline,
            caster_bind,
            active: false,
        }
    }

    pub(super) fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub(super) fn sampler(&self) -> &wgpu::Sampler {
        &self.sampler
    }

    /// Fill the shadow fields of this frame's uniform. Centre is
    /// the ground point under the aircraft, camera-relative.
    /// Cloud cover softens direct sun, so it softens the shadow.
    pub(super) fn prepare(
        &mut self,
        uniform: &mut crate::sky::CameraUniform,
        centre: Vec3,
        sun: Vec3,
        height_above_ground: f64,
        coverage: f32,
    ) -> bool {
        let strength =
            ((sun.y - 0.02) / 0.10).clamp(0.0, 1.0) * (1.0 - 0.75 * coverage.clamp(0.0, 1.0));
        self.active = strength > 0.01 && centre.is_finite() && sun.is_finite();
        if !self.active {
            uniform.shadow = [0.0; 4];
            uniform.shadow_view_projection = Mat4::IDENTITY.to_cols_array_2d();
            return false;
        }
        let (matrix, extent) = shadow_matrix(centre, sun, height_above_ground);
        let texel = SHADOW_RADIUS * 2.0 / SHADOW_SIZE as f32;
        uniform.shadow_view_projection = matrix.to_cols_array_2d();
        uniform.shadow = [0.92 * strength, texel, extent * 2.0, SHADOW_RADIUS];
        true
    }

    pub(super) fn render_casters(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        centre: Vec3,
        casters: &[&crate::Draw],
    ) {
        if !self.active {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow map"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.caster_bind, &[]);
        pass.set_pipeline(&self.draw_pipeline);
        for draw in casters {
            if !draw.visible || draw.blended || draw.count == 0 {
                continue;
            }
            // Ground surfaces receive, they do not cast. Settings
            // mode 1..6 marks terrain, pavement, photo and lamps.
            if draw.uniform.settings[1] > 0.5 {
                continue;
            }
            let model = Mat4::from_cols_array_2d(&draw.uniform.model);
            let world_centre = model.transform_point3(draw.centre);
            let offset = world_centre - centre;
            if offset.x * offset.x + offset.z * offset.z
                > (SHADOW_RADIUS + 250.0) * (SHADOW_RADIUS + 250.0)
            {
                continue;
            }
            pass.set_bind_group(1, &draw.bind, &[]);
            pass.set_vertex_buffer(0, draw.vertices.slice(..));
            pass.set_index_buffer(draw.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..draw.count, 0, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_frustum_projects_centre_and_sun_side() {
        let centre = Vec3::new(10.0, -30.0, 40.0);
        let sun = Vec3::new(0.5, 0.8, 0.3).normalize();
        let (matrix, extent) = shadow_matrix(centre, sun, 0.0);
        let projected = matrix.project_point3(centre);
        assert!(projected.x.abs() < 0.01, "{projected:?}");
        assert!(projected.y.abs() < 0.01, "{projected:?}");
        assert!((0.4..0.6).contains(&projected.z), "{projected:?}");
        let raised = matrix.project_point3(centre + Vec3::Y * 20.0);
        assert!(raised.z < projected.z, "{raised:?} vs {projected:?}");
        let outside = matrix.project_point3(centre + Vec3::X * (SHADOW_RADIUS + 400.0));
        assert!(
            outside.x.abs() > 1.0 || outside.y.abs() > 1.0,
            "{outside:?}"
        );
        let (_, high_extent) = shadow_matrix(centre, sun, 1000.0);
        assert!(high_extent > extent + 900.0);
        let (overhead, _) = shadow_matrix(centre, Vec3::Y, 0.0);
        assert!(overhead.is_finite());
        assert!(overhead.project_point3(centre).z.is_finite());
    }

    #[test]
    fn shadow_shaders_are_valid_wgsl() {
        let shader = naga::front::wgsl::parse_str(include_str!("shadow_cast.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&shader)
        .unwrap();
    }
}
