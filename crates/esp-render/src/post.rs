//! HDR frame pipeline: the scene renders into RGBA16F linear
//! radiance, this pass temporally resolves it against history and
//! applies the photographic grade once, writing display colour to
//! the surface and blended HDR back as next frame's history.
//! Before this, every fragment shader graded itself into the sRGB
//! surface, so blending and MSAA resolve happened in display
//! space and bright values clipped per fragment.
use wgpu::util::DeviceExt;

pub(super) const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

const POST_SHADER: &str = concat!(
    include_str!("post.wgsl"),
    "\n",
    include_str!("grade.wgsl"),
    "\n",
    include_str!("post_resolve.wgsl")
);

pub(super) struct Post {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    scene: wgpu::TextureView,
    history: [wgpu::TextureView; 2],
    /// Index of the history texture holding the previous frame.
    read: usize,
    valid: bool,
    frame: u64,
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

impl Post {
    pub(super) fn new(
        device: &wgpu::Device,
        camera_layout: &wgpu::BindGroupLayout,
        surface_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post"),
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
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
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
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("post params"),
            contents: bytemuck::bytes_of(&[0.0f32; 4]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        Self {
            pipeline,
            layout,
            sampler,
            params,
            scene: hdr_target(device, width, height, "hdr scene"),
            history: [
                hdr_target(device, width, height, "hdr history a"),
                hdr_target(device, width, height, "hdr history b"),
            ],
            read: 0,
            valid: false,
            frame: 0,
        }
    }

    pub(super) fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        self.scene = hdr_target(device, width, height, "hdr scene");
        self.history = [
            hdr_target(device, width, height, "hdr history a"),
            hdr_target(device, width, height, "hdr history b"),
        ];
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera_bind: &wgpu::BindGroup,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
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
                0.0,
            ]),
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

    #[test]
    fn post_shader_is_valid_wgsl() {
        let shader = naga::front::wgsl::parse_str(POST_SHADER).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&shader)
        .unwrap();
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
