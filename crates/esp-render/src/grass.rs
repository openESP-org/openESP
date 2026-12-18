use wgpu::{Device, Queue, RenderPipeline, TextureFormat};

/// Instanced grass clumps around the camera. Placement is computed
/// in the vertex shader from a snapped world grid, so there is no
/// instance buffer to update and clumps stay planted as the camera
/// moves. Blades sit on the terrain height from the ground field
/// and stay off runways, taxiways, aprons, water and steep slopes.
pub(super) struct Grass {
    pipeline: RenderPipeline,
    buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
    exclusions: Vec<crate::vegetation::Exclusion>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GrassUniform {
    centre: [f32; 4],
    camera_position: [f32; 4],
    exclusion_origin: [[f32; 4]; crate::vegetation::MAX_EXCLUSIONS],
    exclusion_size: [[f32; 4]; crate::vegetation::MAX_EXCLUSIONS],
}

const INSTANCES: u32 = 128 * 128;
const RADIUS: f32 = 110.0;

impl Grass {
    pub(super) fn new(
        device: &Device,
        camera_layout: &wgpu::BindGroupLayout,
        field_layout: &wgpu::BindGroupLayout,
        format: TextureFormat,
        samples: u32,
        exclusions: Vec<crate::vegetation::Exclusion>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("grass"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("grass.wgsl"),
                    "\n",
                    include_str!("vegetation.wgsl"),
                    "\n",
                    include_str!("atmosphere.wgsl"),
                    "\n",
                    include_str!("grade.wgsl"),
                    "\n",
                    include_str!("precipitation.wgsl")
                )
                .into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("grass"),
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grass"),
            bind_group_layouts: &[Some(camera_layout), Some(&layout), Some(field_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grass"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass"),
            size: std::mem::size_of::<GrassUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("grass"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            buffer,
            bind,
            exclusions,
        }
    }

    /// Fade by height above local ground: full below 60 m, gone by
    /// 200 m, where blades are sub-pixel anyway.
    fn fade(height: f64) -> f32 {
        (1.0 - (height - 60.0) / 140.0).clamp(0.0, 1.0) as f32
    }

    pub(super) fn draw(
        &self,
        queue: &Queue,
        pass: &mut wgpu::RenderPass<'_>,
        camera: glam::DVec3,
        height_above_ground: f64,
        field: &crate::vegetation::GroundField,
    ) {
        let fade = Self::fade(height_above_ground);
        if fade <= 0.0 {
            return;
        }
        let mut uniform = GrassUniform {
            centre: [camera.x as f32, camera.z as f32, RADIUS, fade],
            camera_position: [camera.x as f32, camera.z as f32, camera.y as f32, 0.0],
            exclusion_origin: [[0.0; 4]; crate::vegetation::MAX_EXCLUSIONS],
            exclusion_size: [[0.0; 4]; crate::vegetation::MAX_EXCLUSIONS],
        };
        for (index, (origin, size)) in self.exclusions.iter().enumerate() {
            uniform.exclusion_origin[index] = *origin;
            uniform.exclusion_size[index] = *size;
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniform));
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(1, &self.bind, &[]);
        pass.set_bind_group(2, field.bind(), &[]);
        pass.draw(0..12, 0..INSTANCES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grass_fades_out_with_height() {
        assert_eq!(Grass::fade(2.0), 1.0);
        assert_eq!(Grass::fade(60.0), 1.0);
        assert!((Grass::fade(130.0) - 0.5).abs() < 0.01);
        assert_eq!(Grass::fade(200.0), 0.0);
        assert_eq!(Grass::fade(1000.0), 0.0);
    }

    #[test]
    fn grass_shader_is_valid_wgsl() {
        let shader = naga::front::wgsl::parse_str(concat!(
            include_str!("grass.wgsl"),
            "\n",
            include_str!("vegetation.wgsl"),
            "\n",
            include_str!("atmosphere.wgsl"),
            "\n",
            include_str!("grade.wgsl"),
            "\n",
            include_str!("precipitation.wgsl")
        ))
        .unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&shader)
        .unwrap();
    }

    #[test]
    #[ignore = "requires a GPU adapter"]
    fn grass_coverage_exclusion_and_cost_offscreen() {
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
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        let camera = crate::Camera::looking_at(
            glam::DVec3::new(0.0, 2.0, 0.0),
            glam::DVec3::new(0.0, 0.0, 100.0),
        );
        let weather = crate::Weather {
            visibility_m: 100_000.0,
            origin_msl: 0.0,
            clouds: [None; 3],
            cloud_offset: [0.0; 2],
            precipitation: [0.0; 2],
            simulation_seconds: 1.0,
            wind: [0.0; 2],
            moon: [0.0; 4],
            season: 0.0,
            wiper: 2.0,
            repellent: 0.0,
            condensation: 0.0,
            rainbow: -1.0,
            halo: -1.0,
            icing: 0.0,
        };
        let uniform = crate::sky::uniform(
            &camera,
            camera.view_projection(2.0),
            glam::Vec3::new(0.2, 0.85, 0.48).normalize(),
            false,
            weather,
            false,
        );
        let camera_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: std::mem::size_of::<crate::sky::CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&camera_buffer, 0, bytemuck::bytes_of(&uniform));
        let camera_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 512,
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
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: target.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 512 * 256 * 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let render = |grass: &Grass,
                      field: &crate::vegetation::GroundField,
                      height: f64,
                      agl: f64|
         -> Vec<u8> {
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let view = target.create_view(&Default::default());
                let depth_view = depth.create_view(&Default::default());
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.35,
                                g: 0.33,
                                b: 0.28,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &camera_bind, &[]);
                grass.draw(
                    &queue,
                    &mut pass,
                    glam::DVec3::new(0.0, height, 0.0),
                    agl,
                    field,
                );
            }
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &output,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(512 * 4),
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
        let green_pixels = |image: &[u8]| {
            image
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[1] > p[0] + 12 && p[1] > p[2] + 12)
                .count()
        };
        let flat = crate::vegetation::GroundField::new(&device, &queue, None);
        let make_grass = |exclusions| {
            Grass::new(
                &device,
                &camera_layout,
                flat.layout(),
                wgpu::TextureFormat::Rgba8UnormSrgb,
                1,
                exclusions,
            )
        };
        let open = make_grass(Vec::new());
        let runway = make_grass(crate::vegetation::exclusions(
            &[crate::Runway {
                threshold: glam::DVec3::new(0.0, 0.0, -100.0),
                heading: 0.0,
                length: 3000.0,
                width: 45.0,
            }],
            &[],
            &[],
            false,
        ));
        let apron = make_grass(crate::vegetation::exclusions(
            &[],
            &[],
            &[crate::Apron {
                vertices: vec![
                    glam::DVec3::new(-100.0, 0.0, -10.0),
                    glam::DVec3::new(100.0, 0.0, -10.0),
                    glam::DVec3::new(100.0, 0.0, 200.0),
                    glam::DVec3::new(-100.0, 0.0, 200.0),
                ],
                indices: vec![0, 1, 2, 0, 2, 3],
            }],
            false,
        ));
        let terrain = |class: u8, height: f64| crate::TerrainMesh {
            vertices: vec![
                glam::DVec3::new(-1000.0, height, -1000.0),
                glam::DVec3::new(1000.0, height, -1000.0),
                glam::DVec3::new(1000.0, height, 1000.0),
                glam::DVec3::new(-1000.0, height, 1000.0),
            ],
            normals: vec![glam::DVec3::Y; 4],
            land_classes: vec![Some(class); 4],
            texture_sets: vec![None; 4],
            textures: Default::default(),
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let raised = crate::vegetation::GroundField::new(&device, &queue, Some(&terrain(20, 30.0)));
        let water = crate::vegetation::GroundField::new(&device, &queue, Some(&terrain(0, 0.0)));
        let open_image = render(&open, &flat, 2.0, 2.0);
        let runway_image = render(&runway, &flat, 2.0, 2.0);
        let apron_image = render(&apron, &flat, 2.0, 2.0);
        let high_image = render(&open, &flat, 300.0, 300.0);
        // Camera 32 m up over 30 m terrain: blades conform to the
        // raised ground instead of sitting on the airport plane.
        let raised_image = render(&open, &raised, 32.0, 2.0);
        let buried_image = render(&open, &flat, 32.0, 2.0);
        let water_image = render(&open, &water, 2.0, 2.0);
        let (
            open_green,
            runway_green,
            apron_green,
            high_green,
            raised_green,
            buried_green,
            water_green,
        ) = (
            green_pixels(&open_image),
            green_pixels(&runway_image),
            green_pixels(&apron_image),
            green_pixels(&high_image),
            green_pixels(&raised_image),
            green_pixels(&buried_image),
            green_pixels(&water_image),
        );
        eprintln!(
            "grass green pixels of {} instances: open {open_green}, runway excluded {runway_green}, apron excluded {apron_green}, at 300 m {high_green}, raised terrain {raised_green}, flat field at same camera {buried_green}, water {water_green}",
            INSTANCES
        );
        image::save_buffer(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/grass-headless.png"),
            &open_image,
            512,
            256,
            image::ColorType::Rgba8,
        )
        .unwrap();
        assert!(open_green > 1000, "grass barely visible: {open_green}");
        assert!(
            runway_green < open_green / 2,
            "runway exclusion failed: {runway_green} vs {open_green}"
        );
        assert!(
            apron_green < open_green / 4,
            "apron exclusion failed: {apron_green} vs {open_green}"
        );
        assert_eq!(high_green, 0, "grass drawn at altitude");
        assert!(
            raised_green > open_green / 2 && buried_green < raised_green / 4,
            "grass does not conform to terrain height: raised {raised_green}, flat {buried_green}"
        );
        assert!(
            water_green < open_green / 10,
            "grass grows on water: {water_green} vs {open_green}"
        );
        // Relative software cost of one grass draw.
        let start = std::time::Instant::now();
        for _ in 0..8 {
            render(&open, &flat, 2.0, 2.0);
        }
        eprintln!(
            "offscreen cost ms/frame at 512x256 (relative, software, incl readback): grass {:.2}",
            start.elapsed().as_secs_f64() * 125.0
        );
    }
}
