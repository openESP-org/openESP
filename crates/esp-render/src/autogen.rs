use wgpu::util::DeviceExt;
use wgpu::{Device, Queue, RenderPipeline, TextureFormat};

/// One placed autogen object in the local frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutogenInstance {
    /// East, ground height, north, metres.
    pub centre: [f64; 3],
    /// Width along axis, height, depth across axis, metres.
    pub size: [f32; 3],
    /// Width axis as (east, north) unit vector.
    pub axis: [f32; 2],
    pub colour: [f32; 3],
}

/// Autogen buildings and trees for the scene, drawn instanced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Autogen {
    pub buildings: Vec<AutogenInstance>,
    pub trees: Vec<AutogenInstance>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct InstanceRaw {
    centre: [f32; 3],
    size: [f32; 3],
    axis: [f32; 2],
    colour: [f32; 3],
    pad: f32,
}

impl From<&AutogenInstance> for InstanceRaw {
    fn from(instance: &AutogenInstance) -> Self {
        Self {
            centre: instance.centre.map(|value| value as f32),
            size: instance.size,
            axis: instance.axis,
            colour: instance.colour,
            pad: 0.0,
        }
    }
}

const INSTANCE_ATTRIBUTES: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
    2 => Float32x3, 3 => Float32x3, 4 => Float32x2, 5 => Float32x3
];
const BOX_ATTRIBUTES: &[wgpu::VertexAttribute] =
    &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
const TREE_ATTRIBUTES: &[wgpu::VertexAttribute] =
    &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2];

fn instance_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<InstanceRaw>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: INSTANCE_ATTRIBUTES,
    }
}

fn box_geometry() -> (Vec<[f32; 6]>, Vec<u32>) {
    // Unit box: x and z in -0.5..0.5, y in 0..1. Position, normal.
    let faces: [([f32; 3], [[f32; 3]; 4]); 5] = [
        (
            [0.0, 1.0, 0.0],
            [
                [-0.5, 1.0, -0.5],
                [0.5, 1.0, -0.5],
                [0.5, 1.0, 0.5],
                [-0.5, 1.0, 0.5],
            ],
        ),
        (
            [0.0, 0.0, 1.0],
            [
                [-0.5, 0.0, 0.5],
                [0.5, 0.0, 0.5],
                [0.5, 1.0, 0.5],
                [-0.5, 1.0, 0.5],
            ],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [0.5, 0.0, -0.5],
                [-0.5, 0.0, -0.5],
                [-0.5, 1.0, -0.5],
                [0.5, 1.0, -0.5],
            ],
        ),
        (
            [1.0, 0.0, 0.0],
            [
                [0.5, 0.0, 0.5],
                [0.5, 0.0, -0.5],
                [0.5, 1.0, -0.5],
                [0.5, 1.0, 0.5],
            ],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [-0.5, 0.0, -0.5],
                [-0.5, 0.0, 0.5],
                [-0.5, 1.0, 0.5],
                [-0.5, 1.0, -0.5],
            ],
        ),
    ];
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (normal, corners) in faces {
        let base = vertices.len() as u32;
        for corner in corners {
            vertices.push([
                corner[0], corner[1], corner[2], normal[0], normal[1], normal[2],
            ]);
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (vertices, indices)
}

fn tree_geometry() -> (Vec<[f32; 5]>, Vec<u32>) {
    // Crossed trunk and canopy quads. Position is a fraction of
    // the instance size; uv.y below zero marks the trunk.
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for quad in 0..4 {
        let angle = quad as f32 % 2.0 * std::f32::consts::FRAC_PI_2;
        let (sin, cos) = angle.sin_cos();
        let canopy = quad >= 2;
        let (half_width, base, top) = if canopy {
            (0.5, 0.22, 1.0)
        } else {
            (0.045, 0.0, 0.42)
        };
        let corners = [
            (-half_width, base, -1.0, 0.0),
            (half_width, base, 1.0, 0.0),
            (half_width, top, 1.0, 1.0),
            (-half_width, top, -1.0, 1.0),
        ];
        let start = vertices.len() as u32;
        for (side, y, u, v) in corners {
            vertices.push([side * cos, y, side * sin, u, if canopy { v } else { -1.0 }]);
        }
        indices.extend([start, start + 1, start + 2, start, start + 2, start + 3]);
    }
    (vertices, indices)
}

struct Batch {
    pipeline: RenderPipeline,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    instances: wgpu::Buffer,
    instance_count: u32,
}

impl Batch {
    fn set_instances(&mut self, device: &Device, label: &str, instances: &[AutogenInstance]) {
        // Keep a one instance buffer when empty; the count is
        // what the draw uses, and zero sized buffers are invalid.
        let raw: Vec<InstanceRaw> = if instances.is_empty() {
            vec![bytemuck::Zeroable::zeroed()]
        } else {
            instances.iter().map(InstanceRaw::from).collect()
        };
        self.instances = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(&raw),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.instance_count = instances.len() as u32;
    }
}

pub(super) struct AutogenDraw {
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    buildings: Batch,
    trees: Batch,
    building_casters: RenderPipeline,
    tree_casters: RenderPipeline,
}

impl AutogenDraw {
    pub(super) fn new(
        device: &Device,
        camera_layout: &wgpu::BindGroupLayout,
        caster_layout: &wgpu::BindGroupLayout,
        format: TextureFormat,
        samples: u32,
        autogen: &Autogen,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("autogen"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("autogen.wgsl"),
                    "\n",
                    include_str!("shadow.wgsl"),
                    "\n",
                    include_str!("lights.wgsl"),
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
            label: Some("autogen"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("autogen"),
            bind_group_layouts: &[Some(camera_layout), Some(&layout)],
            immediate_size: 0,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("autogen"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("autogen"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let make_batch = |label: &str,
                          vertex_entry: &str,
                          fragment_entry: &str,
                          geometry: wgpu::VertexBufferLayout<'static>,
                          vertices: &[u8],
                          indices: &[u32],
                          instances: &[AutogenInstance],
                          blended: bool|
         -> Batch {
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex_entry),
                    compilation_options: Default::default(),
                    buffers: &[Some(geometry), Some(instance_layout())],
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: TextureFormat::Depth32Float,
                    depth_write_enabled: Some(!blended),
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
                    entry_point: Some(fragment_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: blended.then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            let mut batch = Batch {
                pipeline,
                vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: vertices,
                    usage: wgpu::BufferUsages::VERTEX,
                }),
                indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytemuck::cast_slice(indices),
                    usage: wgpu::BufferUsages::INDEX,
                }),
                index_count: indices.len() as u32,
                instances: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: std::mem::size_of::<InstanceRaw>() as u64,
                    usage: wgpu::BufferUsages::VERTEX,
                    mapped_at_creation: false,
                }),
                instance_count: 0,
            };
            batch.set_instances(device, label, instances);
            batch
        };
        let (box_vertices, box_indices) = box_geometry();
        let buildings = make_batch(
            "autogen buildings",
            "vs_building",
            "fs_building",
            wgpu::VertexBufferLayout {
                array_stride: 24,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: BOX_ATTRIBUTES,
            },
            bytemuck::cast_slice(&box_vertices),
            &box_indices,
            &autogen.buildings,
            false,
        );
        let (tree_vertices, tree_indices) = tree_geometry();
        let trees = make_batch(
            "autogen trees",
            "vs_tree",
            "fs_tree",
            wgpu::VertexBufferLayout {
                array_stride: 20,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: TREE_ATTRIBUTES,
            },
            bytemuck::cast_slice(&tree_vertices),
            &tree_indices,
            &autogen.trees,
            true,
        );
        let caster_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("autogen shadow casters"),
            source: wgpu::ShaderSource::Wgsl(include_str!("autogen_shadow.wgsl").into()),
        });
        let caster_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("autogen shadow casters"),
                bind_group_layouts: &[Some(caster_layout), Some(&layout)],
                immediate_size: 0,
            });
        let caster_pipeline =
            |label: &str, entry: &str, geometry: wgpu::VertexBufferLayout<'static>| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&caster_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &caster_shader,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        buffers: &[Some(geometry), Some(instance_layout())],
                    },
                    primitive: wgpu::PrimitiveState {
                        cull_mode: None,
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
                        module: &caster_shader,
                        entry_point: Some("fs_shadow"),
                        compilation_options: Default::default(),
                        targets: &[],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let building_casters = caster_pipeline(
            "autogen building casters",
            "vs_building_shadow",
            wgpu::VertexBufferLayout {
                array_stride: 24,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: BOX_ATTRIBUTES,
            },
        );
        let tree_casters = caster_pipeline(
            "autogen tree casters",
            "vs_tree_shadow",
            wgpu::VertexBufferLayout {
                array_stride: 20,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: TREE_ATTRIBUTES,
            },
        );
        Self {
            uniform,
            bind,
            buildings,
            trees,
            building_casters,
            tree_casters,
        }
    }

    /// Replace both instance buffers, for streamed tiles. The
    /// pipelines and geometry are reused; only the per instance
    /// data is re-uploaded.
    pub(super) fn replace(&mut self, device: &Device, autogen: &Autogen) {
        self.buildings
            .set_instances(device, "autogen buildings", &autogen.buildings);
        self.trees
            .set_instances(device, "autogen trees", &autogen.trees);
    }

    /// Depth-only instanced draw into the current shadow
    /// cascade. Group 0 (camera plus cascade matrix) is bound
    /// by the shadow pass; this sets group 1 and the batches.
    pub(super) fn draw_casters(
        &self,
        queue: &Queue,
        pass: &mut wgpu::RenderPass<'_>,
        camera: glam::DVec3,
    ) {
        if self.buildings.instance_count == 0 && self.trees.instance_count == 0 {
            return;
        }
        queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&[camera.x as f32, camera.y as f32, camera.z as f32, 0.0]),
        );
        pass.set_bind_group(1, &self.bind, &[]);
        for (batch, pipeline) in [
            (&self.buildings, &self.building_casters),
            (&self.trees, &self.tree_casters),
        ] {
            if batch.instance_count == 0 {
                continue;
            }
            pass.set_pipeline(pipeline);
            pass.set_vertex_buffer(0, batch.vertices.slice(..));
            pass.set_vertex_buffer(1, batch.instances.slice(..));
            pass.set_index_buffer(batch.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..batch.index_count, 0, 0..batch.instance_count);
        }
    }

    pub(super) fn draw(&self, queue: &Queue, pass: &mut wgpu::RenderPass<'_>, camera: glam::DVec3) {
        if self.buildings.instance_count == 0 && self.trees.instance_count == 0 {
            return;
        }
        queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&[camera.x as f32, camera.y as f32, camera.z as f32, 0.0]),
        );
        pass.set_bind_group(1, &self.bind, &[]);
        for batch in [&self.buildings, &self.trees]
            .into_iter()
            .filter(|batch| batch.instance_count > 0)
        {
            pass.set_pipeline(&batch.pipeline);
            pass.set_vertex_buffer(0, batch.vertices.slice(..));
            pass.set_vertex_buffer(1, batch.instances.slice(..));
            pass.set_index_buffer(batch.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..batch.index_count, 0, 0..batch.instance_count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autogen_shader_is_valid_wgsl() {
        let shader = naga::front::wgsl::parse_str(concat!(
            include_str!("autogen.wgsl"),
            "\n",
            include_str!("shadow.wgsl"),
            "\n",
            include_str!("lights.wgsl"),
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
    fn geometry_is_indexed_and_finite() {
        let (vertices, indices) = box_geometry();
        assert_eq!(indices.len(), 30);
        assert!(vertices.iter().flatten().all(|value| value.is_finite()));
        let (vertices, indices) = tree_geometry();
        assert_eq!(indices.len(), 24);
        assert!(vertices.iter().flatten().all(|value| value.is_finite()));
    }

    #[test]
    #[ignore = "requires a GPU adapter"]
    fn autogen_instances_render_offscreen() {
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
        let camera_layout = crate::shadow::camera_layout(&device);
        let camera = crate::Camera::looking_at(
            glam::DVec3::new(0.0, 30.0, -120.0),
            glam::DVec3::new(0.0, 8.0, 100.0),
        );
        let weather = crate::Weather {
            visibility_m: 100_000.0,
            origin_msl: 0.0,
            clouds: [None; 3],
            cloud_offset: [0.0; 2],
            precipitation: [0.0; 2],
            simulation_seconds: 1.0,
            wind: [3.0, 0.0],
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
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let shadow = crate::shadow::Shadow::new(&device, &draw_layout, &camera_buffer);
        let environment =
            crate::environment::Environment::new(&device, &camera_buffer, shadow.view());
        let (env_view, env_sampler) = crate::env::dummy_cube(&device);
        let camera_bind = crate::shadow::camera_bind(
            &device,
            &camera_layout,
            &camera_buffer,
            shadow.view(),
            shadow.sampler(),
            &environment,
            &env_view,
            &env_sampler,
        );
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
        let mut autogen = Autogen::default();
        for row in 0..6 {
            for column in 0..10 {
                autogen.buildings.push(AutogenInstance {
                    centre: [f64::from(column - 5) * 45.0, 0.0, f64::from(row) * 55.0],
                    size: [22.0, 9.0 + (row * 3 + column) as f32 % 18.0, 16.0],
                    axis: [1.0, 0.0],
                    colour: [0.35, 0.27, 0.20],
                });
                autogen.trees.push(AutogenInstance {
                    centre: [
                        f64::from(column - 5) * 45.0 + 18.0,
                        0.0,
                        f64::from(row) * 55.0 + 20.0,
                    ],
                    size: [7.0, 13.0, 7.0],
                    axis: [0.7, 0.7],
                    colour: [0.03, 0.09, 0.02],
                });
            }
        }
        let render_draw = |draw: &AutogenDraw| -> Vec<u8> {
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
                                r: 0.55,
                                g: 0.65,
                                b: 0.75,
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
                draw.draw(&queue, &mut pass, camera.position);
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
        let render = |autogen: &Autogen| -> Vec<u8> {
            render_draw(&AutogenDraw::new(
                &device,
                &camera_layout,
                shadow.caster_layout(),
                wgpu::TextureFormat::Rgba8UnormSrgb,
                1,
                autogen,
            ))
        };
        let empty = render(&Autogen::default());
        let clear = [empty[0], empty[1], empty[2]];
        let covered = |image: &[u8]| {
            image
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| {
                    pixel[..3]
                        .iter()
                        .zip(clear)
                        .any(|(value, clear)| value.abs_diff(clear) > 12)
                })
                .count()
        };
        let green = |image: &[u8]| {
            image
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[1] > pixel[0] + 10 && pixel[1] > pixel[2] + 6)
                .count()
        };
        let image = render(&autogen);
        let (empty_covered, covered_pixels, green_pixels) =
            (covered(&empty), covered(&image), green(&image));
        eprintln!(
            "autogen offscreen: {} buildings, {} trees, covered {covered_pixels} of {} pixels (empty {empty_covered}), green {green_pixels}",
            autogen.buildings.len(),
            autogen.trees.len(),
            512 * 256
        );
        image::save_buffer(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/autogen-headless.png"),
            &image,
            512,
            256,
            image::ColorType::Rgba8,
        )
        .unwrap();
        assert_eq!(empty_covered, 0);
        assert!(
            covered_pixels > 8000,
            "autogen barely visible: {covered_pixels}"
        );
        assert!(
            green_pixels > 300,
            "autogen trees not green: {green_pixels}"
        );
        // Streaming replaces instances on a live draw: empty to
        // full to empty must track the fresh-draw pixel counts.
        let mut draw = AutogenDraw::new(
            &device,
            &camera_layout,
            shadow.caster_layout(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
            1,
            &Autogen::default(),
        );
        assert_eq!(covered(&render_draw(&draw)), 0);
        draw.replace(&device, &autogen);
        let streamed = covered(&render_draw(&draw));
        draw.replace(&device, &Autogen::default());
        let cleared = covered(&render_draw(&draw));
        eprintln!("autogen offscreen replace: streamed {streamed}, cleared {cleared}");
        assert_eq!(streamed, covered_pixels);
        assert_eq!(cleared, 0);
    }
}
