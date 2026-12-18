//! HDR frame pipeline: the scene renders into RGBA16F linear
//! radiance, this pass temporally resolves it against history and
//! applies the photographic grade once, writing display colour to
//! the surface and blended HDR back as next frame's history.
//! Before this, every fragment shader graded itself into the sRGB
//! surface, so blending and MSAA resolve happened in display
//! space and bright values clipped per fragment.
//!
//! Two more passes live here because they need the HDR frame:
//! SSAO from the scene depth at half resolution, and a bloom
//! pyramid over extracted highlights. Both apply to the display
//! frame only, never to temporal history.
use wgpu::util::DeviceExt;

pub(super) const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

const POST_SHADER: &str = concat!(
    include_str!("post.wgsl"),
    "\n",
    include_str!("grade.wgsl"),
    "\n",
    include_str!("post_resolve.wgsl")
);
const BLOOM_SHADER: &str = include_str!("bloom.wgsl");
const SSAO_SHADER: &str = include_str!("ssao.wgsl");

/// Bloom pyramid levels below full resolution: half down to a
/// thirty-second. Five levels give lamps a skirt tens of pixels
/// wide at 1080p without a wide kernel anywhere.
const BLOOM_LEVELS: usize = 5;

pub(super) struct Post {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    params2: wgpu::Buffer,
    scene: wgpu::TextureView,
    history: [wgpu::TextureView; 2],
    /// Index of the history texture holding the previous frame.
    read: usize,
    valid: bool,
    frame: u64,
    bloom_down: wgpu::RenderPipeline,
    bloom_up: wgpu::RenderPipeline,
    bloom_layout: wgpu::BindGroupLayout,
    bloom_levels: Vec<(wgpu::TextureView, u32, u32)>,
    ssao_pipeline: wgpu::RenderPipeline,
    ssao_layout: wgpu::BindGroupLayout,
    ssao_params: wgpu::Buffer,
    ao: wgpu::TextureView,
}

fn hdr_target(device: &wgpu::Device, width: u32, height: u32, label: &str) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    vertex: &str,
    fragment: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl Post {
    pub(super) fn new(
        device: &wgpu::Device,
        camera_layout: &wgpu::BindGroupLayout,
        surface_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        sample_count: u32,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                sampler_entry(2),
                uniform_entry(3),
                texture_entry(4),
                texture_entry(5),
                uniform_entry(6),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post"),
            source: wgpu::ShaderSource::Wgsl(POST_SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post"),
            bind_group_layouts: &[Some(camera_layout), Some(&layout)],
            immediate_size: 0,
        });
        let target = |format| wgpu::ColorTargetState {
            format,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("post"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_post"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_post"),
                targets: &[Some(target(surface_format)), Some(target(SCENE_FORMAT))],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = |label| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::bytes_of(&[0.0f32; 4]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        };
        // Bloom pyramid: one bind layout for every level pass.
        let bloom_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom"),
            entries: &[texture_entry(0), sampler_entry(1), uniform_entry(2)],
        });
        let bloom_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bloom"),
            source: wgpu::ShaderSource::Wgsl(BLOOM_SHADER.into()),
        });
        let bloom_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("bloom"),
                bind_group_layouts: &[Some(&bloom_layout)],
                immediate_size: 0,
            });
        let bloom_down = fullscreen_pipeline(
            device,
            "bloom down",
            &bloom_shader,
            &bloom_pipeline_layout,
            "vs_bloom",
            "fs_down",
            SCENE_FORMAT,
            None,
        );
        let bloom_up = fullscreen_pipeline(
            device,
            "bloom up",
            &bloom_shader,
            &bloom_pipeline_layout,
            "vs_bloom",
            "fs_up",
            SCENE_FORMAT,
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::REPLACE,
            }),
        );
        // SSAO reads the scene depth. An MSAA depth buffer needs
        // the multisampled texture type in WGSL; everything else
        // in the shader is identical.
        let ssao_source = if sample_count > 1 {
            SSAO_SHADER.replace("texture_depth_2d", "texture_depth_multisampled_2d")
        } else {
            SSAO_SHADER.to_string()
        };
        let ssao_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: sample_count > 1,
                    },
                    count: None,
                },
                uniform_entry(1),
            ],
        });
        let ssao_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ssao"),
            source: wgpu::ShaderSource::Wgsl(ssao_source.into()),
        });
        let ssao_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao"),
            bind_group_layouts: &[Some(camera_layout), Some(&ssao_layout)],
            immediate_size: 0,
        });
        let ssao_pipeline = fullscreen_pipeline(
            device,
            "ssao",
            &ssao_shader,
            &ssao_pipeline_layout,
            "vs_ssao",
            "fs_ssao",
            SCENE_FORMAT,
            None,
        );
        let mut post = Self {
            pipeline,
            layout,
            sampler,
            params: params("post params"),
            params2: params("post params 2"),
            scene: hdr_target(device, width, height, "hdr scene"),
            history: [
                hdr_target(device, width, height, "hdr history a"),
                hdr_target(device, width, height, "hdr history b"),
            ],
            read: 0,
            valid: false,
            frame: 0,
            bloom_down,
            bloom_up,
            bloom_layout,
            bloom_levels: Vec::new(),
            ssao_pipeline,
            ssao_layout,
            ssao_params: params("ssao params"),
            ao: hdr_target(device, width / 2, height / 2, "ssao"),
        };
        post.make_levels(device, width, height);
        post
    }

    fn make_levels(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        self.bloom_levels = (0..BLOOM_LEVELS)
            .map(|level| {
                let divisor = 2u32 << level;
                let w = (width / divisor).max(1);
                let h = (height / divisor).max(1);
                (hdr_target(device, w, h, "bloom level"), w, h)
            })
            .collect();
        self.ao = hdr_target(device, width / 2, height / 2, "ssao");
    }

    pub(super) fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        self.scene = hdr_target(device, width, height, "hdr scene");
        self.history = [
            hdr_target(device, width, height, "hdr history a"),
            hdr_target(device, width, height, "hdr history b"),
        ];
        self.make_levels(device, width, height);
        self.valid = false;
    }

    /// The HDR target the scene pass renders (or resolves) into.
    pub(super) fn scene_view(&self) -> &wgpu::TextureView {
        &self.scene
    }

    pub(super) fn invalidate(&mut self) {
        self.valid = false;
    }

    /// Sub-pixel projection jitter for this frame, in pixels.
    /// Halton(2,3) over 16 frames covers the pixel footprint
    /// evenly; without jitter temporal blending only averages the
    /// same sample position and does not supersample edges.
    pub(super) fn jitter(&mut self) -> [f32; 2] {
        self.frame += 1;
        let index = (self.frame % 16) + 1;
        [halton(index, 2) - 0.5, halton(index, 3) - 0.5]
    }

    fn pass<'a>(
        encoder: &'a mut wgpu::CommandEncoder,
        label: &str,
        view: &'a wgpu::TextureView,
        clear: bool,
    ) -> wgpu::RenderPass<'a> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: if clear {
                        wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
    }

    /// SSAO from depth, then the bloom pyramid over the HDR
    /// scene. Both write half-resolution textures the composite
    /// samples. Runs before the composite in the same encoder.
    #[allow(clippy::too_many_arguments)]
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera_bind: &wgpu::BindGroup,
        depth_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        queue.write_buffer(
            &self.ssao_params,
            0,
            bytemuck::bytes_of(&[
                1.0 / width.max(1) as f32,
                1.0 / height.max(1) as f32,
                (self.frame % 64) as f32 * 0.618,
                0.0,
            ]),
        );
        let ssao_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ssao"),
            layout: &self.ssao_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.ssao_params.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = Self::pass(encoder, "ssao", &self.ao, true);
            pass.set_pipeline(&self.ssao_pipeline);
            pass.set_bind_group(0, camera_bind, &[]);
            pass.set_bind_group(1, &ssao_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // Down the pyramid. The first level extracts highlights
        // above the threshold; the rest only blur. One params
        // buffer is rewritten between passes, which is safe
        // because queue writes order against the encoder submit
        // as a whole, so each pass needs its own buffer instead.
        let mut sources: Vec<(&wgpu::TextureView, u32, u32)> = vec![(&self.scene, width, height)];
        for level in &self.bloom_levels {
            sources.push((&level.0, level.1, level.2));
        }
        let mut param_buffers = Vec::new();
        for (index, level) in self.bloom_levels.iter().enumerate() {
            let (source, source_w, source_h) = sources[index];
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("bloom level params"),
                contents: bytemuck::bytes_of(&[
                    1.0 / source_w.max(1) as f32,
                    1.0 / source_h.max(1) as f32,
                    if index == 0 { 1.0 } else { 0.0 },
                    0.0,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bloom down"),
                layout: &self.bloom_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(source),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: buffer.as_entire_binding(),
                    },
                ],
            });
            let mut pass = Self::pass(encoder, "bloom down", &level.0, true);
            pass.set_pipeline(&self.bloom_down);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            param_buffers.push(buffer);
        }
        // Back up, adding each level into the next larger one.
        for index in (1..self.bloom_levels.len()).rev() {
            let (source, source_w, source_h) = {
                let level = &self.bloom_levels[index];
                (&level.0, level.1, level.2)
            };
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("bloom level params"),
                contents: bytemuck::bytes_of(&[
                    1.0 / source_w.max(1) as f32,
                    1.0 / source_h.max(1) as f32,
                    0.0,
                    0.0,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bloom up"),
                layout: &self.bloom_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(source),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: buffer.as_entire_binding(),
                    },
                ],
            });
            let target = &self.bloom_levels[index - 1].0;
            let mut pass = Self::pass(encoder, "bloom up", target, false);
            pass.set_pipeline(&self.bloom_up);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            param_buffers.push(buffer);
        }
        // Buffers must outlive the submit; the caller submits
        // this encoder before returning, and wgpu keeps bind
        // group resources alive through the command buffer.
        drop(param_buffers);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera_bind: &wgpu::BindGroup,
        surface_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        self.prepare(
            device,
            queue,
            encoder,
            camera_bind,
            depth_view,
            width,
            height,
        );
        // Conservative weight: no motion vectors yet, so history is
        // screen-space and the neighbourhood clamp does rejection.
        let weight = if self.valid { 0.82 } else { 0.0 };
        queue.write_buffer(
            &self.params,
            0,
            bytemuck::bytes_of(&[
                weight,
                1.0 / width.max(1) as f32,
                1.0 / height.max(1) as f32,
                // Bloom strength in linear HDR before the grade.
                0.32,
            ]),
        );
        queue.write_buffer(
            &self.params2,
            0,
            bytemuck::bytes_of(&[0.75f32, 0.0, 0.0, 0.0]),
        );
        let write = 1 - self.read;
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.scene),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.history[self.read]),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&self.ao),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&self.bloom_levels[0].0),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.params2.as_entire_binding(),
                },
            ],
        });
        let attachment = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hdr post"),
            color_attachments: &[attachment(surface_view), attachment(&self.history[write])],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, camera_bind, &[]);
        pass.set_bind_group(1, &bind, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        self.read = write;
        self.valid = true;
    }
}

fn halton(mut index: u64, base: u64) -> f32 {
    let mut result = 0.0f64;
    let mut fraction = 1.0f64;
    while index > 0 {
        fraction /= base as f64;
        result += fraction * (index % base) as f64;
        index /= base;
    }
    result as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate(shader: &str) {
        let parsed = naga::front::wgsl::parse_str(shader).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&parsed)
        .unwrap();
    }

    #[test]
    fn post_shader_is_valid_wgsl() {
        validate(POST_SHADER);
    }

    #[test]
    fn bloom_and_ssao_shaders_are_valid_wgsl() {
        validate(BLOOM_SHADER);
        validate(SSAO_SHADER);
        validate(&SSAO_SHADER.replace("texture_depth_2d", "texture_depth_multisampled_2d"));
    }

    #[test]
    fn halton_covers_the_pixel() {
        let points: Vec<_> = (1..=16).map(|i| [halton(i, 2), halton(i, 3)]).collect();
        for point in &points {
            assert!(point[0] > 0.0 && point[0] < 1.0);
            assert!(point[1] > 0.0 && point[1] < 1.0);
        }
        let mean_x: f32 = points.iter().map(|p| p[0]).sum::<f32>() / 16.0;
        assert!((mean_x - 0.5).abs() < 0.05, "mean {mean_x}");
    }
}
