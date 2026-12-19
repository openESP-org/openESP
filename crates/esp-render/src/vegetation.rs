use wgpu::{Device, Queue, RenderPipeline, TextureFormat};

/// Exclusion rectangle for vegetation: origin x, z and heading
/// sin, cos, then length, half width and margins along and across.
pub(super) type Exclusion = ([f32; 4], [f32; 4]);

pub(super) const MAX_EXCLUSIONS: usize = 64;

/// Rectangles vegetation must stay out of. Trees keep a wider
/// clear zone than grass, especially off runway ends.
pub(super) fn exclusions(
    runways: &[crate::Runway],
    taxiways: &[crate::Taxiway],
    aprons: &[crate::Apron],
    trees: bool,
) -> Vec<Exclusion> {
    let (runway_margin, taxiway_margin, apron_margin) = if trees {
        ([150.0, 60.0], [20.0, 18.0], [20.0, 20.0])
    } else {
        ([30.0, 12.0], [5.0, 3.0], [3.0, 3.0])
    };
    let mut result: Vec<Exclusion> = runways
        .iter()
        .map(|runway| {
            (
                [
                    runway.threshold.x as f32,
                    runway.threshold.z as f32,
                    runway.heading.sin() as f32,
                    runway.heading.cos() as f32,
                ],
                [
                    runway.length,
                    runway.width * 0.5,
                    runway_margin[0],
                    runway_margin[1],
                ],
            )
        })
        .collect();
    // MSFS fields ship a hundred small apron outlines; one
    // exclusion each overflowed the uniform and trees grew on
    // the stands. Merge overlapping or near apron boxes into
    // clusters first, largest first.
    let mut boxes: Vec<(glam::DVec3, glam::DVec3)> = aprons
        .iter()
        .filter(|apron| !apron.vertices.is_empty())
        .map(|apron| {
            let (mut min, mut max) = (glam::DVec3::MAX, glam::DVec3::MIN);
            for point in &apron.vertices {
                min = min.min(*point);
                max = max.max(*point);
            }
            (min, max)
        })
        .collect();
    boxes.sort_by(|a, b| {
        let area = |b: &(glam::DVec3, glam::DVec3)| (b.1.x - b.0.x) * (b.1.z - b.0.z);
        area(b).total_cmp(&area(a))
    });
    let grow = f64::from(apron_margin[1]) + 25.0;
    let mut clusters: Vec<(glam::DVec3, glam::DVec3)> = Vec::new();
    for (min, max) in boxes {
        match clusters.iter_mut().find(|(cmin, cmax)| {
            min.x - grow <= cmax.x
                && max.x + grow >= cmin.x
                && min.z - grow <= cmax.z
                && max.z + grow >= cmin.z
        }) {
            Some((cmin, cmax)) => {
                *cmin = cmin.min(min);
                *cmax = cmax.max(max);
            }
            None => clusters.push((min, max)),
        }
    }
    for (min, max) in clusters {
        result.push((
            [((min.x + max.x) * 0.5) as f32, min.z as f32, 0.0, 1.0],
            [
                (max.z - min.z) as f32,
                ((max.x - min.x) * 0.5) as f32,
                apron_margin[0],
                apron_margin[1],
            ],
        ));
    }
    let mut taxiways: Vec<&crate::Taxiway> = taxiways.iter().collect();
    taxiways.sort_by(|a, b| {
        (b.end - b.start)
            .length()
            .total_cmp(&(a.end - a.start).length())
    });
    for taxiway in taxiways {
        let delta = taxiway.end - taxiway.start;
        let length = (delta.x * delta.x + delta.z * delta.z).sqrt();
        if length > 0.0 {
            result.push((
                [
                    taxiway.start.x as f32,
                    taxiway.start.z as f32,
                    (delta.x / length) as f32,
                    (delta.z / length) as f32,
                ],
                [
                    length as f32,
                    taxiway.width * 0.5,
                    taxiway_margin[0],
                    taxiway_margin[1],
                ],
            ));
        }
    }
    result.truncate(MAX_EXCLUSIONS);
    result
}

fn is_water(class: Option<u8>) -> bool {
    matches!(class, Some(0 | 100 | 123..=127))
}

/// How much vegetation a land class grows, 0..1. Class meanings
/// follow the same Olson table as the terrain colours.
fn vegetation_density(class: Option<u8>) -> f32 {
    match class {
        Some(0 | 100 | 123..=127) => 0.0,
        Some(1 | 101..=121 | 136) => 0.06,
        Some(
            3..=6 | 13 | 19..=29 | 32..=34 | 48 | 54 | 60..=62 | 72 | 78 | 89 | 90 | 144 | 145,
        ) => 0.92,
        Some(8 | 11 | 50..=52 | 69 | 99 | 129 | 137 | 146) => 0.12,
        Some(9 | 42 | 53 | 63 | 130 | 131 | 133 | 138 | 141) => 0.05,
        Some(122 | 142 | 143) => 0.02,
        Some(_) => 0.45,
        None => 0.08,
    }
}

// 1536 texels over the 60 km terrain mesh is about 39 m per texel,
// so tree and grass placement follows land-class and water
// boundaries near airports more closely and bilinear height
// sampling stays nearer the mesh. The field is 37.7 MB and
// re-rasterises only when terrain streams in; the scanline fill
// below keeps that cost near the old 768-texel bounding-box fill.
const FIELD_TEXELS: usize = 1536;

/// Terrain height, vegetation density and water flag rasterised
/// from the terrain mesh. Grass and trees sample it in the vertex
/// shader so they sit on the ground and grow where the land class
/// says; without terrain it is flat, sparse and dry everywhere.
pub(super) struct GroundField {
    layout: wgpu::BindGroupLayout,
    bind: Option<wgpu::BindGroup>,
    bounds: [f32; 4],
    heights: Vec<f32>,
    texels: usize,
}

impl GroundField {
    pub(super) fn new(
        device: &Device,
        queue: &Queue,
        terrain: Option<&crate::TerrainMesh>,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ground field"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let mut field = Self {
            layout,
            bind: None,
            bounds: [0.0, 0.0, 1.0, 1.0],
            heights: vec![0.0],
            texels: 1,
        };
        field.update(device, queue, terrain);
        field
    }

    pub(super) fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
    }

    pub(super) fn bind(&self) -> &wgpu::BindGroup {
        self.bind.as_ref().expect("field updated at construction")
    }

    pub(super) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        terrain: Option<&crate::TerrainMesh>,
    ) {
        let (bounds, texels, data) = rasterise(terrain);
        self.bounds = bounds;
        self.texels = texels;
        self.heights = data.iter().step_by(4).copied().collect();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ground field"),
            size: wgpu::Extent3d {
                width: texels as u32,
                height: texels as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(&data),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(texels as u32 * 16),
                rows_per_image: Some(texels as u32),
            },
            texture.size(),
        );
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ground field bounds"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniform, 0, bytemuck::bytes_of(&bounds));
        let view = texture.create_view(&Default::default());
        self.bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ground field"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        }));
    }

    /// Terrain height at a world position, for height above ground.
    pub(super) fn height_at(&self, x: f64, z: f64) -> f64 {
        let texels = self.texels as f64;
        let u = ((x - f64::from(self.bounds[0])) / f64::from(self.bounds[2]) * texels - 0.5)
            .clamp(0.0, texels - 1.0);
        let v = ((z - f64::from(self.bounds[1])) / f64::from(self.bounds[2]) * texels - 0.5)
            .clamp(0.0, texels - 1.0);
        let (x0, z0) = (u.floor() as usize, v.floor() as usize);
        let (x1, z1) = ((x0 + 1).min(self.texels - 1), (z0 + 1).min(self.texels - 1));
        let (fx, fz) = (u - x0 as f64, v - z0 as f64);
        let at = |x: usize, z: usize| f64::from(self.heights[z * self.texels + x]);
        let top = at(x0, z0) * (1.0 - fx) + at(x1, z0) * fx;
        let bottom = at(x0, z1) * (1.0 - fx) + at(x1, z1) * fx;
        top * (1.0 - fz) + bottom * fz
    }
}

fn rasterise(terrain: Option<&crate::TerrainMesh>) -> ([f32; 4], usize, Vec<f32>) {
    let Some(terrain) = terrain.filter(|terrain| !terrain.indices.is_empty()) else {
        return ([0.0, 0.0, 1.0, 1.0], 1, vec![0.0, 0.30, 0.0, 1.0]);
    };
    let (mut min, mut max) = (glam::DVec3::MAX, glam::DVec3::MIN);
    for vertex in &terrain.vertices {
        min = min.min(*vertex);
        max = max.max(*vertex);
    }
    let extent = (max.x - min.x).max(max.z - min.z).max(1.0);
    let texels = FIELD_TEXELS;
    let mut data = vec![0.0f32; texels * texels * 4];
    for texel in data.as_chunks_mut::<4>().0 {
        *texel = [f32::MIN, 0.30, 0.0, 1.0];
    }
    let scale = texels as f64 / extent;
    for triangle in terrain.indices.as_chunks::<3>().0 {
        let points: [glam::DVec3; 3] = triangle.map(|i| terrain.vertices[i as usize]);
        let classes: [Option<u8>; 3] = triangle.map(|i| terrain.land_classes[i as usize]);
        let xs = points.map(|p| (p.x - min.x) * scale);
        let zs = points.map(|p| (p.z - min.z) * scale);
        let z_range = (zs.iter().copied().fold(f64::MAX, f64::min).floor() as i64)
            ..=(zs.iter().copied().fold(f64::MIN, f64::max).ceil() as i64);
        let denominator = (zs[1] - zs[2]) * (xs[0] - xs[2]) + (xs[2] - xs[1]) * (zs[0] - zs[2]);
        if denominator.abs() < 1e-9 {
            continue;
        }
        // Barycentric weights and the interpolated values are all
        // linear in x, so step them across each row instead of
        // recomputing them per texel, and scan only the x interval
        // the triangle crosses on that row. At 1536 texels over a
        // 256-cell mesh this loop is the terrain-streaming hitch
        // if it walks bounding boxes naively.
        let da_dx = (zs[1] - zs[2]) / denominator;
        let db_dx = (zs[2] - zs[0]) / denominator;
        let heights = points.map(|point| point.y);
        let densities = classes.map(|class| f64::from(vegetation_density(class)));
        let waters = classes.map(|class| f64::from(is_water(class)));
        let value = |values: [f64; 3], a: f64, b: f64| {
            values[2] + a * (values[0] - values[2]) + b * (values[1] - values[2])
        };
        for z in z_range {
            if z < 0 || z >= texels as i64 {
                continue;
            }
            let pz = z as f64 + 0.5;
            // X interval where this row crosses the triangle, from
            // the edges that straddle pz. One texel of margin each
            // side preserves the barycentric tolerance below.
            let (mut lo, mut hi) = (f64::MAX, f64::MIN);
            for edge in 0..3 {
                let (x0, z0) = (xs[edge], zs[edge]);
                let (x1, z1) = (xs[(edge + 1) % 3], zs[(edge + 1) % 3]);
                if (z0 <= pz && pz < z1) || (z1 <= pz && pz < z0) {
                    let x = x0 + (x1 - x0) * (pz - z0) / (z1 - z0);
                    lo = lo.min(x);
                    hi = hi.max(x);
                }
            }
            if lo > hi {
                continue;
            }
            let x_start = ((lo.floor() as i64) - 1).max(0);
            let x_end = ((hi.ceil() as i64) + 1).min(texels as i64 - 1);
            let px = x_start as f64 + 0.5;
            let mut a =
                ((zs[1] - zs[2]) * (px - xs[2]) + (xs[2] - xs[1]) * (pz - zs[2])) / denominator;
            let mut b =
                ((zs[2] - zs[0]) * (px - xs[2]) + (xs[0] - xs[2]) * (pz - zs[2])) / denominator;
            for x in x_start..=x_end {
                let (weight_a, weight_b) = (a, b);
                a += da_dx;
                b += db_dx;
                let c = 1.0 - weight_a - weight_b;
                if weight_a < -0.01 || weight_b < -0.01 || c < -0.01 {
                    continue;
                }
                let height = value(heights, weight_a, weight_b) as f32;
                let index = (z as usize * texels + x as usize) * 4;
                if height < data[index] {
                    continue;
                }
                data[index] = height;
                // Most triangles share one land class; skip the
                // interpolation where it cannot change anything.
                data[index + 1] = if densities[0] == densities[1] && densities[1] == densities[2] {
                    densities[0] as f32
                } else {
                    value(densities, weight_a, weight_b) as f32
                };
                data[index + 2] = if waters[0] == waters[1] && waters[1] == waters[2] {
                    waters[0] as f32
                } else {
                    value(waters, weight_a, weight_b) as f32
                };
            }
        }
    }
    // Texels no triangle covered (outside the mesh) sit at the
    // lowest covered height instead of a sentinel.
    let lowest = data
        .iter()
        .step_by(4)
        .copied()
        .filter(|height| *height > f32::MIN / 2.0)
        .fold(f32::MAX, f32::min);
    for texel in data.as_chunks_mut::<4>().0 {
        if texel[0] <= f32::MIN / 2.0 {
            texel[0] = if lowest == f32::MAX { 0.0 } else { lowest };
        }
    }
    (
        [min.x as f32, min.z as f32, extent as f32, texels as f32],
        texels,
        data,
    )
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TreesUniform {
    centre: [f32; 4],
    camera_position: [f32; 4],
    exclusion_origin: [[f32; 4]; MAX_EXCLUSIONS],
    exclusion_size: [[f32; 4]; MAX_EXCLUSIONS],
}

const TREE_INSTANCES: u32 = 192 * 192;
const TREE_RADIUS: f32 = 2200.0;

/// Instanced trees around the camera, placed by land class.
pub(super) struct Trees {
    pipeline: RenderPipeline,
    buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
    exclusions: Vec<Exclusion>,
}

impl Trees {
    pub(super) fn new(
        device: &Device,
        camera_layout: &wgpu::BindGroupLayout,
        field_layout: &wgpu::BindGroupLayout,
        format: TextureFormat,
        samples: u32,
        exclusions: Vec<Exclusion>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("trees"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("trees.wgsl"),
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
            label: Some("trees"),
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
            label: Some("trees"),
            bind_group_layouts: &[Some(camera_layout), Some(&layout), Some(field_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("trees"),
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
            label: Some("trees"),
            size: std::mem::size_of::<TreesUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("trees"),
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

    /// Full below 900 m above ground, gone by 1800 m. The old
    /// 350/700 m fade plus 850 m radius made a hard ring of
    /// trees ending in bare terrain, the horizon strip in every
    /// exterior render. P3D autogen draw distance is kilometres;
    /// 2.2 km of canopy dissolving into haze reads as forest
    /// continuing, not a strip.
    fn fade(height_above_ground: f64) -> f32 {
        (1.0 - (height_above_ground - 900.0) / 900.0).clamp(0.0, 1.0) as f32
    }

    pub(super) fn draw(
        &self,
        queue: &Queue,
        pass: &mut wgpu::RenderPass<'_>,
        camera: glam::DVec3,
        height_above_ground: f64,
        field: &GroundField,
        season: f32,
    ) {
        let fade = Self::fade(height_above_ground);
        if fade <= 0.0 {
            return;
        }
        let mut uniform = TreesUniform {
            centre: [camera.x as f32, camera.z as f32, TREE_RADIUS, fade],
            camera_position: [
                camera.x as f32,
                camera.z as f32,
                camera.y as f32,
                season.clamp(-1.0, 1.0),
            ],
            exclusion_origin: [[0.0; 4]; MAX_EXCLUSIONS],
            exclusion_size: [[0.0; 4]; MAX_EXCLUSIONS],
        };
        for (index, (origin, size)) in self.exclusions.iter().enumerate() {
            uniform.exclusion_origin[index] = *origin;
            uniform.exclusion_size[index] = *size;
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniform));
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(1, &self.bind, &[]);
        pass.set_bind_group(2, field.bind(), &[]);
        pass.draw(0..30, 0..TREE_INSTANCES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terrain(class: Option<u8>, height: f64) -> crate::TerrainMesh {
        crate::TerrainMesh {
            vertices: vec![
                glam::DVec3::new(-1000.0, height, -1000.0),
                glam::DVec3::new(1000.0, height, -1000.0),
                glam::DVec3::new(1000.0, height, 1000.0),
                glam::DVec3::new(-1000.0, height, 1000.0),
            ],
            normals: vec![glam::DVec3::Y; 4],
            land_classes: vec![class; 4],
            texture_sets: vec![None; 4],
            textures: Default::default(),
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    #[test]
    fn density_and_exclusions_follow_land_class_and_pavement() {
        assert_eq!(vegetation_density(Some(0)), 0.0);
        assert!(vegetation_density(Some(20)) > 0.9);
        assert!(vegetation_density(Some(110)) < 0.1);
        let runway = crate::Runway {
            threshold: glam::DVec3::ZERO,
            heading: 0.0,
            length: 3000.0,
            width: 45.0,
        };
        let apron = crate::Apron {
            vertices: vec![
                glam::DVec3::new(100.0, 0.0, 100.0),
                glam::DVec3::new(300.0, 0.0, 100.0),
                glam::DVec3::new(300.0, 0.0, 250.0),
            ],
            indices: vec![0, 1, 2],
        };
        let taxiway = crate::Taxiway {
            start: glam::DVec3::new(0.0, 0.0, 500.0),
            end: glam::DVec3::new(400.0, 0.0, 500.0),
            width: 23.0,
            centerline: true,
        };
        let grass = exclusions(&[runway], &[taxiway], std::slice::from_ref(&apron), false);
        let trees = exclusions(&[runway], &[taxiway], std::slice::from_ref(&apron), true);
        assert_eq!(grass.len(), 3);
        // Runway first, tree margins wider than grass margins.
        assert!(trees[0].1[3] > grass[0].1[3]);
        // Apron rectangle covers its bounding box.
        assert_eq!(grass[1].0[..2], [200.0, 100.0]);
        assert_eq!(grass[1].1[..2], [150.0, 100.0]);
        // Taxiway along east: heading sin 1, cos 0.
        assert_eq!(grass[2].0[2..], [1.0, 0.0]);
        assert_eq!(grass[2].1[0], 400.0);
    }

    #[test]
    fn field_rasterises_height_density_and_water() {
        let (bounds, texels, data) = rasterise(Some(&terrain(Some(20), 40.0)));
        assert_eq!(texels, FIELD_TEXELS);
        let centre = (texels / 2 * texels + texels / 2) * 4;
        assert!((data[centre] - 40.0).abs() < 0.01);
        assert!(data[centre + 1] > 0.9);
        assert_eq!(data[centre + 2], 0.0);
        assert_eq!(bounds[2], 2000.0);
        let (_, _, water) = rasterise(Some(&terrain(Some(0), -2.0)));
        assert_eq!(water[centre + 1], 0.0);
        assert_eq!(water[centre + 2], 1.0);
        let (_, texels, flat) = rasterise(None);
        assert_eq!(texels, 1);
        assert_eq!(flat, [0.0, 0.30, 0.0, 1.0]);
    }

    #[test]
    fn field_rasterise_scanline_leaves_no_holes_on_a_slope() {
        // Height linear in x across two triangles: every texel is
        // covered, the centre row rises monotonically, and the
        // sampled heights track the plane to within a texel step.
        let terrain = crate::TerrainMesh {
            vertices: vec![
                glam::DVec3::new(-1000.0, 0.0, -1000.0),
                glam::DVec3::new(1000.0, 100.0, -1000.0),
                glam::DVec3::new(1000.0, 100.0, 1000.0),
                glam::DVec3::new(-1000.0, 0.0, 1000.0),
            ],
            normals: vec![glam::DVec3::Y; 4],
            land_classes: vec![Some(20); 4],
            texture_sets: vec![None; 4],
            textures: Default::default(),
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let (bounds, texels, data) = rasterise(Some(&terrain));
        let row = texels / 2;
        let mut previous = f32::MIN;
        for x in 0..texels {
            let height = data[(row * texels + x) * 4];
            assert!(height >= previous, "height fell at texel {x}");
            let expected = (x as f32 + 0.5) / texels as f32 * 100.0;
            assert!(
                (height - expected).abs() < 1.0,
                "texel {x}: height {height}, plane {expected}"
            );
            previous = height;
        }
        assert!(data.iter().step_by(4).all(|h| (0.0..=100.0).contains(h)));
        assert_eq!(bounds[2], 2000.0);
    }

    #[test]
    fn field_rasterise_cost_at_streaming_mesh_size() {
        // The streaming terrain mesh: 256 cells over 60 km.
        let side = 257;
        let mut vertices = Vec::with_capacity(side * side);
        for row in 0..side {
            for col in 0..side {
                vertices.push(glam::DVec3::new(
                    -30_000.0 + col as f64 * 60_000.0 / 256.0,
                    (col as f64 * 0.1).sin() * 50.0,
                    -30_000.0 + row as f64 * 60_000.0 / 256.0,
                ));
            }
        }
        let mut indices = Vec::new();
        for row in 0..256 {
            for col in 0..256 {
                let a = (row * side + col) as u32;
                indices.extend([
                    a,
                    a + side as u32,
                    a + side as u32 + 1,
                    a,
                    a + side as u32 + 1,
                    a + 1,
                ]);
            }
        }
        let terrain = crate::TerrainMesh {
            normals: vec![glam::DVec3::Y; vertices.len()],
            land_classes: vec![Some(20); vertices.len()],
            texture_sets: vec![None; vertices.len()],
            textures: Default::default(),
            vertices,
            indices,
        };
        let start = std::time::Instant::now();
        let (bounds, texels, data) = rasterise(Some(&terrain));
        eprintln!(
            "ground field rasterise: {} texels, {:.1} m/texel, {:.1} ms",
            texels,
            bounds[2] / texels as f32,
            start.elapsed().as_secs_f64() * 1000.0
        );
        assert_eq!(texels, FIELD_TEXELS);
        assert!(bounds[2] / (texels as f32) < 40.0);
        assert!(data.iter().step_by(4).all(|height| height.is_finite()));
    }

    #[test]
    fn season_flips_with_hemisphere_and_mutes_in_tropics() {
        assert!(crate::season(7, 45.0) > 0.9);
        assert!(crate::season(1, 45.0) < -0.9);
        assert!(crate::season(7, -45.0) < -0.9);
        assert!(crate::season(1, -45.0) > 0.9);
        assert!(crate::season(7, 5.0).abs() < 0.2);
        assert!(crate::season(4, 45.0).abs() < 0.35);
    }

    #[test]
    fn trees_shader_is_valid_wgsl() {
        let shader = naga::front::wgsl::parse_str(concat!(
            include_str!("trees.wgsl"),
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
    fn trees_follow_land_class_and_exclusions_offscreen() {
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
            glam::DVec3::new(0.0, 25.0, 0.0),
            glam::DVec3::new(0.0, 8.0, 300.0),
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
        let render = |trees: &Trees, field: &GroundField, agl: f64, season: f32| -> Vec<u8> {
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
                trees.draw(
                    &queue,
                    &mut pass,
                    glam::DVec3::new(0.0, 25.0, 0.0),
                    agl,
                    field,
                    season,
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
                .filter(|p| p[1] > p[0] + 10 && p[1] > p[2] + 6)
                .count()
        };
        let forest = GroundField::new(&device, &queue, Some(&terrain(Some(20), 0.0)));
        let water = GroundField::new(&device, &queue, Some(&terrain(Some(0), 0.0)));
        let urban = GroundField::new(&device, &queue, Some(&terrain(Some(110), 0.0)));
        let make_trees = |exclusions| {
            Trees::new(
                &device,
                &camera_layout,
                forest.layout(),
                wgpu::TextureFormat::Rgba8UnormSrgb,
                1,
                exclusions,
            )
        };
        let open = make_trees(Vec::new());
        let runway = make_trees(exclusions(
            &[crate::Runway {
                threshold: glam::DVec3::new(0.0, 0.0, -100.0),
                heading: 0.0,
                length: 3000.0,
                width: 45.0,
            }],
            &[],
            &[],
            true,
        ));
        let forest_image = render(&open, &forest, 25.0, 1.0);
        let winter_image = render(&open, &forest, 25.0, -1.0);
        let water_image = render(&open, &water, 25.0, 1.0);
        let urban_image = render(&open, &urban, 25.0, 1.0);
        let runway_image = render(&runway, &forest, 25.0, 1.0);
        let high_image = render(&open, &forest, 1900.0, 1.0);
        let (forest_green, water_green, urban_green, runway_green, high_green) = (
            green_pixels(&forest_image),
            green_pixels(&water_image),
            green_pixels(&urban_image),
            green_pixels(&runway_image),
            green_pixels(&high_image),
        );
        eprintln!(
            "tree green pixels of {} instances: forest {forest_green}, water {water_green}, urban {urban_green}, runway excluded {runway_green}, at 1900 m AGL {high_green}",
            TREE_INSTANCES
        );
        image::save_buffer(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/trees-headless.png"),
            &forest_image,
            512,
            256,
            image::ColorType::Rgba8,
        )
        .unwrap();
        assert!(forest_green > 3000, "forest barely visible: {forest_green}");
        assert_eq!(water_green, 0, "trees grow on water");
        assert!(
            urban_green < forest_green / 3,
            "urban grows like forest: {urban_green} vs {forest_green}"
        );
        assert!(
            runway_green < forest_green * 3 / 4,
            "runway exclusion failed: {runway_green} vs {forest_green}"
        );
        assert_eq!(high_green, 0, "trees drawn at altitude");
        let winter_green = green_pixels(&winter_image);
        // Blob shadows darken the clear colour where no canopy is.
        let shadow_pixels = forest_image
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| (150..190).contains(&p[0]) && p[2] > p[1] + 8 && p[1] <= p[0] + 20)
            .count();
        eprintln!(
            "tree winter green {winter_green} vs summer {forest_green}; shadow pixels {shadow_pixels}"
        );
        assert!(
            winter_green < forest_green * 3 / 4,
            "winter canopy as green as summer: {winter_green} vs {forest_green}"
        );
        assert!(shadow_pixels > 200, "no ground shadows: {shadow_pixels}");
        let start = std::time::Instant::now();
        for _ in 0..8 {
            render(&open, &forest, 25.0, 1.0);
        }
        eprintln!(
            "offscreen cost ms/frame at 512x256 (relative, software, incl readback): trees {:.2}",
            start.elapsed().as_secs_f64() * 125.0
        );
    }
}
