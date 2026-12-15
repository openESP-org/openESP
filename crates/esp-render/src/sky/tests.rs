use super::*;

#[test]
fn camera_samples_clouds_relative_to_advected_world() {
    let camera = crate::Camera::looking_at(
        glam::DVec3::new(120.0, 100.0, -40.0),
        glam::DVec3::new(120.0, 100.0, 0.0),
    );
    let weather = Weather {
        visibility_m: 10_000.0,
        origin_msl: 300.0,
        clouds: [None; 3],
        cloud_offset: [70.0, -60.0],
        precipitation: [0.0; 2],
        simulation_seconds: 0.0,
    };
    let uniforms = uniform(
        &camera,
        glam::Mat4::IDENTITY,
        glam::Vec3::Y,
        false,
        weather,
        false,
    );
    assert_eq!(uniforms.world[..2], [50.0, 20.0]);
    assert_eq!(uniforms.sun[3], 400.0);
}

#[test]
fn sky_shader_is_valid_wgsl() {
    let shader = naga::front::wgsl::parse_str(crate::SKY_SHADER).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&shader)
    .unwrap();
}

#[test]
fn aircraft_shader_is_valid_wgsl() {
    let shader = naga::front::wgsl::parse_str(crate::AIRCRAFT_SHADER).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&shader)
    .unwrap();
}

struct Offscreen {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: RenderPipeline,
    buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
    target: wgpu::Texture,
    depth: wgpu::Texture,
    output: wgpu::Buffer,
    width: u32,
    height: u32,
}

impl Offscreen {
    fn new(width: u32, height: u32) -> Self {
        pollster::block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::PRIMARY,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions::default())
                .await
                .unwrap();
            eprintln!("offscreen adapter: {:?}", adapter.get_info().name);
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await
                .unwrap();
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
            let pipeline = pipeline(&device, &layout, wgpu::TextureFormat::Rgba8UnormSrgb, 1);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: std::mem::size_of::<CameraUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height,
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
                size: u64::from(width * height * 4),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            Self {
                device,
                queue,
                pipeline,
                buffer,
                bind,
                target,
                depth,
                output,
                width,
                height,
            }
        })
    }

    fn draw(&self, encoder: &mut wgpu::CommandEncoder) {
        let view = self.target.create_view(&Default::default());
        let depth_view = self.depth.create_view(&Default::default());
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
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        pass.draw(0..3, 0..1);
    }

    fn render(&self, uniform: &CameraUniform) -> Vec<u8> {
        self.queue
            .write_buffer(&self.buffer, 0, bytemuck::bytes_of(uniform));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.draw(&mut encoder);
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.output,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.width * 4),
                    rows_per_image: Some(self.height),
                },
            },
            self.target.size(),
        );
        self.queue.submit([encoder.finish()]);
        let (sender, receiver) = std::sync::mpsc::channel();
        self.output
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        receiver.recv().unwrap().unwrap();
        let image = self.output.slice(..).get_mapped_range().unwrap().to_vec();
        self.output.unmap();
        image
    }

    // Relative software-rasterizer cost only; not a frame time.
    fn batch_ms(&self, uniform: &CameraUniform, frames: u32) -> f64 {
        self.queue
            .write_buffer(&self.buffer, 0, bytemuck::bytes_of(uniform));
        let start = std::time::Instant::now();
        for _ in 0..frames {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.draw(&mut encoder);
            self.queue.submit([encoder.finish()]);
        }
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        start.elapsed().as_secs_f64() * 1000.0 / f64::from(frames)
    }
}

fn sky_uniform(
    position: glam::DVec3,
    target: glam::DVec3,
    sun: [f32; 4],
    clouds: [[f32; 4]; 3],
) -> CameraUniform {
    let camera = crate::Camera::looking_at(position, target);
    let matrix = camera.view_projection(2.0);
    CameraUniform {
        view_projection: matrix.to_cols_array_2d(),
        inverse_view_projection: matrix.inverse().to_cols_array_2d(),
        sun,
        lighting: [0.0, 100_000.0, 0.0, 0.0],
        clouds,
        world: [0.0; 4],
        spotlights: [[[0.0; 4]; 4]; 8],
    }
}

fn luminance(image: &[u8]) -> f64 {
    image
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| (f64::from(pixel[0]) + f64::from(pixel[1]) + f64::from(pixel[2])) / 3.0)
        .sum::<f64>()
        / (image.len() / 4) as f64
}

#[test]
#[ignore = "requires a GPU adapter"]
fn renders_reported_cloud_layer_offscreen() {
    let offscreen = Offscreen::new(256, 128);
    let mut uniform = sky_uniform(
        glam::DVec3::new(0.0, 50.0, 0.0),
        glam::DVec3::new(0.0, 50.3, 1.0),
        [0.2, 0.85, 0.48, 50.0],
        [[0.0; 4]; 3],
    );
    let mut images = Vec::new();
    for phase in 0..9 {
        if phase > 0 {
            uniform.clouds[0] = [660.0, 600.0, 0.75, 0.0];
        }
        if phase >= 2 {
            uniform.world[0] = -2000.0;
        }
        if phase == 3 {
            uniform.lighting[2] = 1.0;
        }
        if phase == 4 {
            uniform.lighting[2] = 0.0;
            uniform.lighting[3] = 1.0;
        }
        // Same sun elevation toward and away from the view direction,
        // each with and without the cloud layer, so the cloud
        // contribution can be separated from the sky behind it.
        match phase {
            5 => {
                uniform.lighting[3] = 0.0;
                uniform.sun = [0.55, 0.45, 0.70, 50.0];
            }
            6 | 8 => uniform.clouds[0] = [0.0; 4],
            7 => {
                uniform.clouds[0] = [660.0, 600.0, 0.75, 0.0];
                uniform.sun = [0.55, 0.45, -0.70, 50.0];
            }
            _ => {}
        }
        images.push(offscreen.render(&uniform));
    }
    let changed = images[0]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(images[1].as_chunks::<4>().0.iter())
        .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 10))
        .count();
    assert!(
        changed > 1000,
        "reported cloud layer did not change the sky: {changed} pixels"
    );
    let moved = images[1]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(images[2].as_chunks::<4>().0.iter())
        .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 10))
        .count();
    assert!(
        moved > 1000,
        "cloud advection did not change the sky: {moved} pixels"
    );
    for (index, name) in [(3, "rain"), (4, "snow")] {
        let changed = images[2]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(images[index].as_chunks::<4>().0.iter())
            .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 4))
            .count();
        assert!(
            changed > 20,
            "{name} did not affect rendered pixels: {changed}"
        );
        image::save_buffer(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../target/metar-{name}-headless.png")),
            &images[index],
            256,
            128,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
    let toward = luminance(&images[5]) - luminance(&images[6]);
    let away = luminance(&images[7]) - luminance(&images[8]);
    eprintln!("forward scattering luminance: toward {toward:.3}, away {away:.3}");
    assert!(
        toward > away + 2.0,
        "forward scattering did not brighten clouds: toward {toward}, away {away}"
    );
    let covered = images[5]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(images[6].as_chunks::<4>().0.iter())
        .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 10))
        .count();
    eprintln!("cloud covered pixels: {covered}");
    assert!(
        (2_000..30_000).contains(&covered),
        "cloud coverage out of range: {covered} pixels"
    );
    for (index, name) in [
        (1, "metar-clouds-headless.png"),
        (5, "metar-clouds-toward-sun-headless.png"),
        (2, "metar-clouds-moved-headless.png"),
    ] {
        image::save_buffer(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(name),
            &images[index],
            256,
            128,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn cloud_horizon_multilayer_and_cost_offscreen() {
    let offscreen = Offscreen::new(512, 256);
    let sun = [0.2, 0.85, 0.48, 600.0];
    // Camera just below the layer base looking horizontally: rays near
    // the horizon travel tens of kilometres inside the slab.
    let mut horizon = sky_uniform(
        glam::DVec3::new(0.0, 600.0, 0.0),
        glam::DVec3::new(0.0, 600.0, 1.0),
        sun,
        [[660.0, 600.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
    );
    let base = offscreen.render(&horizon);
    horizon.world[1] = 397.0;
    let shifted = offscreen.render(&horizon);
    horizon.clouds[0] = [0.0; 4];
    let clear = offscreen.render(&horizon);
    // Horizon band: centre rows, where the in-slab path is longest.
    fn band(image: &[u8]) -> Vec<&[u8; 4]> {
        image
            .as_chunks::<4>()
            .0
            .chunks(512)
            .enumerate()
            .filter(|(row, _)| (110..128).contains(row))
            .flat_map(|(_, row)| row.iter())
            .collect()
    }
    let (base_band, shifted_band, clear_band) = (band(&base), band(&shifted), band(&clear));
    let mean_abs = |a: &[&[u8; 4]], b: &[&[u8; 4]]| {
        a.iter()
            .zip(b)
            .map(|(a, b)| (0..3).map(|c| f64::from(a[c].abs_diff(b[c]))).sum::<f64>() / 3.0)
            .sum::<f64>()
            / a.len() as f64
    };
    // Shifting the field 397 m along the view direction rephases the
    // march samples without moving horizon features much; a large
    // change is sampling aliasing, not cloud structure.
    let instability = mean_abs(&base_band, &shifted_band);
    let covered = base_band
        .iter()
        .zip(&clear_band)
        .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 10))
        .count();
    let coverage = covered as f64 / base_band.len() as f64;
    fn vertical_gradient(image: &[u8]) -> f64 {
        let pixels = image.as_chunks::<4>().0;
        let lum = |x: usize, y: usize| {
            let p = &pixels[y * 512 + x];
            (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
        };
        (110..127)
            .flat_map(|y| (0..512).map(move |x| (lum(x, y) - lum(x, y + 1)).abs()))
            .sum::<f64>()
            / (17.0 * 512.0)
    }
    let excess_gradient = vertical_gradient(&base) - vertical_gradient(&clear);
    eprintln!(
        "horizon band: shift instability {instability:.3}, covered fraction {coverage:.3}, excess vertical gradient {excess_gradient:.3}"
    );
    image::save_buffer(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/cloud-horizon-headless.png"),
        &base,
        512,
        256,
        image::ColorType::Rgba8,
    )
    .unwrap();

    // Camera between two layers looking down at the lower deck: the
    // upper layer is never in view, so any darkening is its shadow
    // falling through the lower layer's light march.
    let deck = |upper: [f32; 4]| {
        sky_uniform(
            glam::DVec3::new(0.0, 2000.0, 0.0),
            glam::DVec3::new(0.0, 1500.0, 1.0),
            [0.2, 0.85, 0.48, 2000.0],
            [[660.0, 600.0, 0.75, 0.0], upper, [0.0; 4]],
        )
    };
    let lit = offscreen.render(&deck([0.0; 4]));
    let shadowed = offscreen.render(&deck([2400.0, 600.0, 1.0, 0.0]));
    let shadow_drop = luminance(&lit) - luminance(&shadowed);
    eprintln!(
        "upper layer shadow: lit {:.3}, shadowed {:.3}, drop {shadow_drop:.3}",
        luminance(&lit),
        luminance(&shadowed)
    );

    // Worst case: three overcast layers from below, plus the horizon.
    let overcast = sky_uniform(
        glam::DVec3::new(0.0, 50.0, 0.0),
        glam::DVec3::new(0.0, 50.3, 1.0),
        [0.2, 0.85, 0.48, 50.0],
        [
            [660.0, 600.0, 1.0, 0.0],
            [1800.0, 600.0, 1.0, 0.0],
            [3000.0, 600.0, 1.0, 0.0],
        ],
    );
    let clear_sky = sky_uniform(
        glam::DVec3::new(0.0, 50.0, 0.0),
        glam::DVec3::new(0.0, 50.3, 1.0),
        [0.2, 0.85, 0.48, 50.0],
        [[0.0; 4]; 3],
    );
    let mut horizon_cost = horizon;
    horizon_cost.clouds[0] = [660.0, 600.0, 0.75, 0.0];
    horizon_cost.world[1] = 0.0;
    // Minimum of interleaved batches: the least contended estimate on
    // a shared software rasterizer.
    let mut cost = [f64::MAX; 3];
    for _ in 0..3 {
        for (slot, (uniform, frames)) in [(&clear_sky, 10), (&horizon_cost, 8), (&overcast, 5)]
            .iter()
            .enumerate()
        {
            cost[slot] = cost[slot].min(offscreen.batch_ms(uniform, *frames));
        }
    }
    eprintln!(
        "offscreen cost ms/frame at 512x256 (relative, software): clear {:.2}, horizon {:.2}, overcast x3 {:.2}",
        cost[0], cost[1], cost[2]
    );

    assert!(
        instability < 2.2,
        "horizon cloud band aliases under a small shift: {instability}"
    );
    assert!(
        excess_gradient < 3.5,
        "horizon cloud band is streaked: excess vertical gradient {excess_gradient}"
    );
    assert!(
        coverage > 0.7,
        "horizon fix deleted the clouds: covered fraction {coverage}"
    );
    assert!(
        shadow_drop > 8.0,
        "upper layer does not shadow lower clouds: drop {shadow_drop}"
    );
}
