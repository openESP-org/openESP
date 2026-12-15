use wgpu::{Device, RenderPipeline, TextureFormat};

#[cfg(test)]
mod tests;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CameraUniform {
    pub view_projection: [[f32; 4]; 4],
    pub inverse_view_projection: [[f32; 4]; 4],
    pub sun: [f32; 4],
    pub lighting: [f32; 4],
    pub clouds: [[f32; 4]; 3],
    pub world: [f32; 4],
    pub spotlights: [[[f32; 4]; 4]; 8],
}

#[derive(Clone, Copy, Debug)]
pub struct CloudLayer {
    pub base_msl: f64,
    pub coverage: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Weather {
    pub visibility_m: f64,
    pub origin_msl: f64,
    pub clouds: [Option<CloudLayer>; 3],
    /// Displacement of cloud patterns in local east/north metres.
    pub cloud_offset: [f64; 2],
    pub precipitation: [f64; 2],
    pub simulation_seconds: f64,
}

/// Vertical extent for a reported layer. METAR gives only the base:
/// scattered and broken low layers are usually cumulus with real
/// towers, overcast is a deck, and high layers are cirrus, so only
/// the first group gets a thick slab for the tower field to fill.
fn layer_thickness(base_msl: f64, coverage: f64) -> f32 {
    if base_msl > 5500.0 {
        return 600.0;
    }
    let towering = ((0.98 - coverage) / 0.18).clamp(0.0, 1.0);
    let towering = towering * towering * (3.0 - 2.0 * towering);
    (650.0 + 750.0 * towering) as f32
}

pub(super) fn uniform(
    camera: &crate::Camera,
    matrix: glam::Mat4,
    sun: glam::Vec3,
    panel_lights: bool,
    weather: Weather,
    cockpit: bool,
) -> CameraUniform {
    CameraUniform {
        view_projection: matrix.to_cols_array_2d(),
        inverse_view_projection: matrix.inverse().to_cols_array_2d(),
        sun: [
            sun.x,
            sun.y,
            sun.z,
            (camera.position.y + weather.origin_msl).max(0.0) as f32,
        ],
        lighting: [
            f32::from(panel_lights),
            if weather.visibility_m.is_finite() {
                weather.visibility_m.clamp(1.0, 1_000_000.0) as f32
            } else {
                100_000.0
            },
            weather.precipitation[0].clamp(0.0, 1.0) as f32,
            weather.precipitation[1].clamp(0.0, 1.0) as f32,
        ],
        clouds: weather.clouds.map(|layer| {
            layer
                .filter(|layer| layer.base_msl.is_finite() && layer.coverage.is_finite())
                .map_or([0.0; 4], |layer| {
                    [
                        layer.base_msl as f32,
                        layer_thickness(layer.base_msl, layer.coverage.clamp(0.0, 1.0)),
                        layer.coverage.clamp(0.0, 1.0) as f32,
                        0.0,
                    ]
                })
        }),
        world: [
            (camera.position.x - weather.cloud_offset[0]) as f32,
            (camera.position.z - weather.cloud_offset[1]) as f32,
            weather.simulation_seconds.rem_euclid(40960.0) as f32,
            f32::from(cockpit),
        ],
        spotlights: [[[0.0; 4]; 4]; 8],
    }
}

/// Sky background: atmosphere at full resolution, clouds either marched
/// inline (divisor 1) or into a reduced-resolution target that the
/// composite entry point upsamples. The sky is drawn first and scene
/// geometry overwrites it, so no scene depth is involved either way.
pub(super) struct Sky {
    direct: RenderPipeline,
    march: RenderPipeline,
    composite: RenderPipeline,
    cloud_layout: wgpu::BindGroupLayout,
    divisor: u32,
    // Colour, distance and their bind group; absent at full resolution.
    clouds: Option<(wgpu::TextureView, wgpu::TextureView, wgpu::BindGroup)>,
}

impl Sky {
    pub(super) fn new(
        device: &Device,
        camera_layout: &wgpu::BindGroupLayout,
        format: TextureFormat,
        samples: u32,
        divisor: u32,
        width: u32,
        height: u32,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("atmospheric scattering"),
            source: wgpu::ShaderSource::Wgsl(crate::SKY_SHADER.into()),
        });
        let cloud_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("clouds"),
            entries: &[0, 1].map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }),
        });
        let scene_pipeline = |label, entry, layout: &wgpu::PipelineLayout| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: TextureFormat::Depth32Float,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let direct_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky"),
            bind_group_layouts: &[Some(camera_layout)],
            immediate_size: 0,
        });
        let composite_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky composite"),
            bind_group_layouts: &[Some(camera_layout), Some(&cloud_layout)],
            immediate_size: 0,
        });
        let direct = scene_pipeline("sky", "fs_main", &direct_layout);
        let composite = scene_pipeline("sky composite", "fs_composite", &composite_layout);
        let march = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cloud march"),
            layout: Some(&direct_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_clouds"),
                compilation_options: Default::default(),
                targets: &[
                    Some(wgpu::ColorTargetState {
                        format: TextureFormat::Rgba16Float,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                    Some(wgpu::ColorTargetState {
                        format: TextureFormat::R16Float,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                ],
            }),
            multiview_mask: None,
            cache: None,
        });
        let mut sky = Self {
            direct,
            march,
            composite,
            cloud_layout,
            divisor: match divisor {
                1 | 4 => divisor,
                _ => 2,
            },
            clouds: None,
        };
        sky.resize(device, width, height);
        sky
    }

    pub(super) fn camera_layout(&self) -> wgpu::BindGroupLayout {
        self.direct.get_bind_group_layout(0)
    }

    pub(super) fn resize(&mut self, device: &Device, width: u32, height: u32) {
        if self.divisor == 1 {
            self.clouds = None;
            return;
        }
        let size = wgpu::Extent3d {
            width: (width / self.divisor).max(1),
            height: (height / self.divisor).max(1),
            depth_or_array_layers: 1,
        };
        let target = |label, format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let colour = target("cloud colour", TextureFormat::Rgba16Float);
        let distance = target("cloud distance", TextureFormat::R16Float);
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("clouds"),
            layout: &self.cloud_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&colour),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&distance),
                },
            ],
        });
        self.clouds = Some((colour, distance, bind));
    }

    /// March the reduced cloud target, if this frame has clouds to march.
    /// Clear frames skip it and draw the direct sky instead, so a stale
    /// target is never composited.
    pub(super) fn march_clouds(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        camera_bind: &wgpu::BindGroup,
        has_clouds: bool,
    ) {
        let Some((colour, distance, _)) = &self.clouds else {
            return;
        };
        if !has_clouds {
            return;
        }
        fn attachment<'a>(
            view: &'a wgpu::TextureView,
        ) -> Option<wgpu::RenderPassColorAttachment<'a>> {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("cloud march"),
            color_attachments: &[attachment(colour), attachment(distance)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.march);
        pass.set_bind_group(0, camera_bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Draw the sky into the scene pass. The caller has bound group 0.
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, has_clouds: bool) {
        match (&self.clouds, has_clouds) {
            (Some((_, _, bind)), true) => {
                pass.set_pipeline(&self.composite);
                pass.set_bind_group(1, bind, &[]);
            }
            _ => pass.set_pipeline(&self.direct),
        }
        pass.draw(0..3, 0..1);
    }
}
