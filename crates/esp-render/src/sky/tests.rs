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
    sky: Sky,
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
                backends: wgpu::Backends::all(),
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
            let sky = Sky::new(
                &device,
                &layout,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                1,
                1,
                width,
                height,
            );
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
                sky,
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

    fn draw(&self, encoder: &mut wgpu::CommandEncoder, has_clouds: bool) {
        self.sky.march_clouds(encoder, &self.bind, has_clouds);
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
        pass.set_bind_group(0, &self.bind, &[]);
        self.sky.draw(&mut pass, has_clouds);
    }

    fn render_temporal(&mut self, uniform: &CameraUniform) -> Vec<u8> {
        let mut uniform = *uniform;
        let has_clouds = uniform.clouds.iter().any(|c| c[2] > 0.0);
        self.sky.prepare(&mut uniform, has_clouds);
        self.render(&uniform)
    }

    fn set_divisor(&mut self, divisor: u32) {
        self.sky.divisor = divisor;
        self.sky.resize(&self.device, self.width, self.height);
    }

    fn render(&self, uniform: &CameraUniform) -> Vec<u8> {
        self.queue
            .write_buffer(&self.buffer, 0, bytemuck::bytes_of(uniform));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.draw(&mut encoder, uniform.clouds.iter().any(|c| c[2] > 0.0));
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
            self.draw(&mut encoder, uniform.clouds.iter().any(|c| c[2] > 0.0));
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
        previous_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
        previous_world: [0.0; 4],
        temporal: [0.0; 4],
        moon: [0.0; 4],
        rain: [0.0, -9.0, 0.0, 0.0],
        ground: [0.0; 4],
        spotlights: [[[0.0; 4]; 4]; 8],
        photo: [-0.1, 1.12, 1.0, 0.0],
        photo2: [1.0, 0.0, 0.0, 0.0],
        interact: [0.0; 4],
        interact2: [0.0; 4],
        cloud_style: [[1.0; 4]; 3],
        rain2: [2.0, 0.0, 0.0, 0.0],
        gi_sky: [0.24, 0.32, 0.46, 0.0],
        gi_ground: [0.23, 0.20, 0.16, 0.0],
        shadow_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
        shadow: [0.0; 4],
        effects: [0.0; 4],
        shadow_cascades: [glam::Mat4::IDENTITY.to_cols_array_2d(); 2],
        shadow_params: [[0.0; 4]; 2],
        atmosphere: [0.0; 4],
        lights: [0.0; 4],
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

#[test]
#[ignore = "requires a GPU adapter"]
fn cloud_resolution_error_and_cost_offscreen() {
    let mut offscreen = Offscreen::new(512, 256);
    let scenes = [
        (
            "broken",
            sky_uniform(
                glam::DVec3::new(0.0, 50.0, 0.0),
                glam::DVec3::new(0.0, 50.3, 1.0),
                [0.2, 0.85, 0.48, 50.0],
                [[660.0, 600.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
            ),
        ),
        (
            "horizon",
            sky_uniform(
                glam::DVec3::new(0.0, 600.0, 0.0),
                glam::DVec3::new(0.0, 600.0, 1.0),
                [0.2, 0.85, 0.48, 600.0],
                [[660.0, 600.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
            ),
        ),
        (
            "overcast",
            sky_uniform(
                glam::DVec3::new(0.0, 50.0, 0.0),
                glam::DVec3::new(0.0, 50.3, 1.0),
                [0.2, 0.85, 0.48, 50.0],
                [
                    [660.0, 600.0, 1.0, 0.0],
                    [1800.0, 600.0, 1.0, 0.0],
                    [3000.0, 600.0, 1.0, 0.0],
                ],
            ),
        ),
    ];
    // Error of each reduced march against the full-resolution reference.
    let mut horizon_images: Vec<Vec<u8>> = Vec::new();
    for (name, uniform) in &scenes {
        let mut images = Vec::new();
        for divisor in [1, 2, 4] {
            offscreen.set_divisor(divisor);
            images.push(offscreen.render(uniform));
        }
        for (slot, image) in images.iter().enumerate().skip(1) {
            let mut mean = 0.0;
            let mut max = 0u8;
            let mut over10 = 0usize;
            for (a, b) in images[0]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(image.as_chunks::<4>().0.iter())
            {
                let diffs = [
                    a[0].abs_diff(b[0]),
                    a[1].abs_diff(b[1]),
                    a[2].abs_diff(b[2]),
                ];
                mean += diffs.iter().map(|d| f64::from(*d)).sum::<f64>() / 3.0;
                max = max.max(*diffs.iter().max().unwrap());
                over10 += usize::from(diffs.iter().any(|d| *d > 10));
            }
            mean /= 512.0 * 256.0;
            eprintln!(
                "{name} divisor {}: mean abs error {mean:.3}, max {max}, pixels over 10: {over10}",
                [1, 2, 4][slot]
            );
            assert!(mean < [0.0, 1.0, 1.5][slot], "{name} mean error {mean}");
            assert!(max < 100, "{name} max error {max}");
        }
        if *name == "horizon" {
            horizon_images = images.clone();
        }
        if *name == "broken" {
            for (slot, label) in ["full", "half", "quarter"].iter().enumerate() {
                image::save_buffer(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../../target/cloud-{label}-headless.png")),
                    &images[slot],
                    512,
                    256,
                    image::ColorType::Rgba8,
                )
                .unwrap();
            }
        }
    }
    // Horizon streak metrics from the full-resolution test, at half and
    // quarter resolution: shift instability and excess vertical gradient
    // in the centre band must not regress past the same thresholds.
    let horizon = scenes[1].1;
    let mut shifted = horizon;
    shifted.world[1] = 397.0;
    let mut clear = horizon;
    clear.clouds[0] = [0.0; 4];
    fn band_mean_abs(a: &[u8], b: &[u8]) -> f64 {
        fn rows(image: &[u8]) -> Vec<&[u8; 4]> {
            image
                .as_chunks::<4>()
                .0
                .chunks(512)
                .skip(110)
                .take(18)
                .flat_map(|row| row.iter())
                .collect()
        }
        let (a, b) = (rows(a), rows(b));
        a.iter()
            .zip(&b)
            .map(|(a, b)| (0..3).map(|c| f64::from(a[c].abs_diff(b[c]))).sum::<f64>() / 3.0)
            .sum::<f64>()
            / a.len() as f64
    }
    fn band_gradient(image: &[u8]) -> f64 {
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
    offscreen.set_divisor(1);
    let clear_image = offscreen.render(&clear);
    for (slot, divisor) in [(1usize, 2u32), (2, 4)] {
        offscreen.set_divisor(divisor);
        let shifted_image = offscreen.render(&shifted);
        let instability = band_mean_abs(&horizon_images[slot], &shifted_image);
        let excess = band_gradient(&horizon_images[slot]) - band_gradient(&clear_image);
        eprintln!(
            "horizon divisor {divisor}: shift instability {instability:.3}, excess vertical gradient {excess:.3}"
        );
        assert!(
            instability < 2.2,
            "divisor {divisor} instability {instability}"
        );
        assert!(excess < 3.5, "divisor {divisor} excess gradient {excess}");
    }
    // Relative software-rasterizer cost, minimum of interleaved batches.
    let mut cost = [[f64::MAX; 3]; 2];
    for _ in 0..3 {
        for (slot, divisor) in [1, 2, 4].iter().enumerate() {
            offscreen.set_divisor(*divisor);
            cost[0][slot] = cost[0][slot].min(offscreen.batch_ms(&scenes[1].1, 8));
            cost[1][slot] = cost[1][slot].min(offscreen.batch_ms(&scenes[2].1, 5));
        }
    }
    eprintln!(
        "offscreen cost ms/frame at 512x256 (relative, software): horizon full {:.2} half {:.2} quarter {:.2}; overcast x3 full {:.2} half {:.2} quarter {:.2}",
        cost[0][0], cost[0][1], cost[0][2], cost[1][0], cost[1][1], cost[1][2]
    );
    assert!(
        cost[1][1] < cost[1][0] * 0.5,
        "half-resolution overcast not cheaper: {:?}",
        cost[1]
    );
    assert!(
        cost[1][2] < cost[1][0] * 0.3,
        "quarter-resolution overcast not cheaper: {:?}",
        cost[1]
    );
}

#[test]
#[ignore = "requires a GPU adapter"]
fn high_cloud_layer_is_thin_and_streaked_offscreen() {
    let mut offscreen = Offscreen::new(512, 256);
    offscreen.set_divisor(2);
    let scene = |clouds: [[f32; 4]; 3]| {
        sky_uniform(
            glam::DVec3::new(0.0, 50.0, 0.0),
            glam::DVec3::new(0.0, 50.3, 1.0),
            [0.2, 0.85, 0.48, 50.0],
            clouds,
        )
    };
    let clear = offscreen.render(&scene([[0.0; 4]; 3]));
    let low = offscreen.render(&scene([[660.0, 600.0, 0.75, 0.0], [0.0; 4], [0.0; 4]]));
    let high = offscreen.render(&scene([[8000.0, 600.0, 0.75, 0.0], [0.0; 4], [0.0; 4]]));
    let stats = |image: &[u8]| {
        let mut mean = 0.0;
        let mut covered = 0usize;
        for (a, b) in clear
            .as_chunks::<4>()
            .0
            .iter()
            .zip(image.as_chunks::<4>().0.iter())
        {
            let diff = (0..3).map(|c| f64::from(a[c].abs_diff(b[c]))).sum::<f64>() / 3.0;
            mean += diff;
            covered += usize::from(diff > 10.0);
        }
        (mean / (512.0 * 256.0), covered as f64 / (512.0 * 256.0))
    };
    let (low_mean, low_covered) = stats(&low);
    let (high_mean, high_covered) = stats(&high);
    // Fibres stretched along x vary faster across y than along x.
    let pixels = high.as_chunks::<4>().0;
    let lum = |x: usize, y: usize| {
        let p = &pixels[y * 512 + x];
        (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
    };
    let (mut dx, mut dy) = (0.0, 0.0);
    for y in 0..127 {
        for x in 0..511 {
            dx += (lum(x, y) - lum(x + 1, y)).abs();
            dy += (lum(x, y) - lum(x, y + 1)).abs();
        }
    }
    eprintln!(
        "low layer: mean diff {low_mean:.3}, covered {low_covered:.3}; high layer: mean diff {high_mean:.3}, covered {high_covered:.3}, gradient dx {dx:.0} dy {dy:.0}"
    );
    image::save_buffer(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/cloud-cirrus-headless.png"),
        &high,
        512,
        256,
        image::ColorType::Rgba8,
    )
    .unwrap();
    assert!(
        high_mean > 1.0 && high_mean < low_mean * 0.7,
        "high layer not thinner than low: {high_mean} vs {low_mean}"
    );
    assert!(
        high_covered > 0.03 && high_covered < low_covered,
        "high layer coverage {high_covered} vs low {low_covered}"
    );
    assert!(dy > dx * 1.15, "high layer not streaked: dx {dx} dy {dy}");
}

#[test]
fn layer_thickness_towers_only_for_scattered_low_layers() {
    // FEW, SCT and BKN low layers get the full cumulus slab.
    for coverage in [0.19, 0.44, 0.75] {
        assert_eq!(layer_thickness(660.0, coverage, false), 1400.0);
    }
    assert_eq!(layer_thickness(660.0, 1.0, false), 650.0);
    assert_eq!(layer_thickness(8000.0, 0.44, false), 600.0);
    let near_overcast = layer_thickness(660.0, 0.9, false);
    assert!((650.0..1400.0).contains(&near_overcast));
    // A reported CB towers regardless of coverage.
    assert_eq!(layer_thickness(900.0, 0.44, true), 4200.0);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn cumulus_towers_vary_in_height_offscreen() {
    let mut offscreen = Offscreen::new(512, 256);
    offscreen.set_divisor(2);
    // Camera below the base looking up through the layer, so tower
    // tops and the gaps between them trace the silhouette.
    let scene = |clouds: [[f32; 4]; 3]| {
        sky_uniform(
            glam::DVec3::new(0.0, 200.0, 0.0),
            glam::DVec3::new(0.0, 666.0, 1000.0),
            [0.2, 0.85, 0.48, 200.0],
            clouds,
        )
    };
    let clear = offscreen.render(&scene([[0.0; 4]; 3]));
    let scattered = offscreen.render(&scene([[660.0, 1400.0, 0.44, 0.0], [0.0; 4], [0.0; 4]]));
    let overcast = offscreen.render(&scene([[660.0, 650.0, 1.0, 0.0], [0.0; 4], [0.0; 4]]));
    // Mean and standard deviation of the silhouette top row over the
    // columns that have cloud above the horizon rows.
    let silhouette = |image: &[u8]| {
        let (clear, pixels) = (clear.as_chunks::<4>().0, image.as_chunks::<4>().0);
        let mut tops = Vec::new();
        for x in 0..512 {
            let top = (0..200).find(|&y| {
                let (a, b) = (&clear[y * 512 + x], &pixels[y * 512 + x]);
                (0..3).map(|c| f64::from(a[c].abs_diff(b[c]))).sum::<f64>() / 3.0 > 10.0
            });
            if let Some(top) = top {
                tops.push(top as f64);
            }
        }
        let mean = tops.iter().sum::<f64>() / tops.len() as f64;
        let variance = tops.iter().map(|top| (top - mean).powi(2)).sum::<f64>() / tops.len() as f64;
        (mean, variance.sqrt(), tops.len())
    };
    let (sct_mean, sct_std, sct_columns) = silhouette(&scattered);
    let (ovc_mean, ovc_std, ovc_columns) = silhouette(&overcast);
    eprintln!(
        "silhouette top row: scattered mean {sct_mean:.1} std {sct_std:.1} columns {sct_columns}; overcast mean {ovc_mean:.1} std {ovc_std:.1} columns {ovc_columns}"
    );
    image::save_buffer(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/cloud-towers-headless.png"),
        &scattered,
        512,
        256,
        image::ColorType::Rgba8,
    )
    .unwrap();
    assert!(
        sct_std > 10.0,
        "scattered layer silhouette is a flat slab: std {sct_std}"
    );
    assert!(
        sct_std > ovc_std * 1.5,
        "towers no rougher than overcast deck: {sct_std} vs {ovc_std}"
    );
    // The deck fills the frame top in every column; towers leave gaps.
    assert!(
        sct_mean > ovc_mean + 3.0,
        "scattered layer has no gaps between towers: {sct_mean} vs {ovc_mean}"
    );
}

#[test]
fn halton_jitter_stays_inside_the_texel() {
    for index in 1..=8 {
        assert!((0.0..1.0).contains(&halton(index, 2)));
        assert!((0.0..1.0).contains(&halton(index, 3)));
    }
    assert_eq!(halton(1, 2), 0.5);
    assert_eq!(halton(2, 2), 0.25);
}

#[test]
fn history_drops_on_teleport_weather_and_time_jumps() {
    let uniform = sky_uniform(
        glam::DVec3::new(0.0, 50.0, 0.0),
        glam::DVec3::new(0.0, 50.0, 1.0),
        [0.2, 0.85, 0.48, 50.0],
        [[660.0, 1400.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
    );
    let previous = PreviousFrame {
        view_projection: uniform.view_projection,
        position: [0.0, 0.0, 50.0],
        sun: [0.2, 0.85, 0.48],
        clouds: uniform.clouds,
        seconds: 0.0,
    };
    assert!(history_compatible(&previous, &uniform));
    let mut moved = uniform;
    moved.world[0] = 4000.0;
    assert!(!history_compatible(&previous, &moved));
    let mut weather = uniform;
    weather.clouds[0][2] = 0.19;
    assert!(!history_compatible(&previous, &weather));
    let mut sun = uniform;
    sun.sun = [-0.2, 0.85, -0.48, 50.0];
    assert!(!history_compatible(&previous, &sun));
    let mut time = uniform;
    time.world[2] = 60.0;
    assert!(!history_compatible(&previous, &time));
    // The 40960 s wrap is a normal frame step, not a jump.
    let wrapped = PreviousFrame {
        seconds: 40959.99,
        ..previous
    };
    let mut after_wrap = uniform;
    after_wrap.world[2] = 0.01;
    assert!(history_compatible(&wrapped, &after_wrap));
}

fn image_error(a: &[u8], b: &[u8]) -> (f64, u8, usize) {
    let mut mean = 0.0;
    let mut max = 0u8;
    let mut over10 = 0usize;
    for (a, b) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        let diffs = [
            a[0].abs_diff(b[0]),
            a[1].abs_diff(b[1]),
            a[2].abs_diff(b[2]),
        ];
        mean += diffs.iter().map(|d| f64::from(*d)).sum::<f64>() / 3.0;
        max = max.max(*diffs.iter().max().unwrap());
        over10 += usize::from(diffs.iter().any(|d| *d > 10));
    }
    (mean / (a.len() / 4) as f64, max, over10)
}

#[test]
#[ignore = "requires a GPU adapter"]
fn temporal_cloud_accumulation_offscreen() {
    let mut offscreen = Offscreen::new(512, 256);
    let scene = |yaw: f64, seconds: f32| {
        let mut uniform = sky_uniform(
            glam::DVec3::new(0.0, 50.0, 0.0),
            glam::DVec3::new(yaw.sin() * 1000.0, 80.0, yaw.cos() * 1000.0),
            [0.2, 0.85, 0.48, 50.0],
            [[660.0, 1400.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
        );
        uniform.world[2] = seconds;
        uniform
    };
    // Static camera: jittered accumulation against the full-res march.
    offscreen.set_divisor(1);
    let reference = offscreen.render(&scene(0.0, 0.0));
    offscreen.set_divisor(2);
    let mut first = Vec::new();
    let mut accumulated = Vec::new();
    let mut previous = Vec::new();
    for frame in 0..16 {
        let image = offscreen.render_temporal(&scene(0.0, frame as f32 * 0.016));
        if frame == 0 {
            first = image.clone();
        }
        previous = std::mem::replace(&mut accumulated, image);
    }
    let unjittered = offscreen.render(&scene(0.0, 0.256));
    // Jitter without accumulation is the flicker temporal removes.
    let jittered = |frame: u32| {
        let mut uniform = scene(0.0, frame as f32 * 0.016);
        uniform.temporal[0] = (halton(frame % 8 + 1, 2) - 0.5) * 1.2 / 256.0;
        uniform.temporal[1] = (halton(frame % 8 + 1, 3) - 0.5) * 1.2 / 128.0;
        offscreen.render(&uniform)
    };
    let flicker_plain = image_error(&jittered(14), &jittered(15)).0;
    let flicker_temporal = image_error(&previous, &accumulated).0;
    eprintln!(
        "static flicker frame to frame: jitter only {flicker_plain:.3}, temporal {flicker_temporal:.3}"
    );
    let (first_mean, first_max, _) = image_error(&reference, &first);
    let (acc_mean, acc_max, acc_over10) = image_error(&reference, &accumulated);
    let (plain_mean, _, _) = image_error(&reference, &unjittered);
    eprintln!(
        "static half-res vs full: first frame mean {first_mean:.3} max {first_max}; unjittered mean {plain_mean:.3}; accumulated mean {acc_mean:.3} max {acc_max} pixels over 10: {acc_over10}"
    );
    image::save_buffer(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/cloud-temporal-headless.png"),
        &accumulated,
        512,
        256,
        image::ColorType::Rgba8,
    )
    .unwrap();
    // Accumulation box-filters the texel, so against a point-sampled
    // reference it only has to stay in the same band as one plain
    // half-res frame; what it buys is the flicker reduction above.
    assert!(
        acc_mean < plain_mean * 1.05,
        "accumulated error {acc_mean} vs plain half-res {plain_mean}"
    );
    assert!(
        flicker_temporal < flicker_plain * 0.35,
        "temporal flicker {flicker_temporal} vs jitter only {flicker_plain}"
    );

    // Quarter resolution with accumulation improves on plain quarter
    // but does not reach plain half; that gap is reported, not hidden.
    offscreen.set_divisor(4);
    let mut quarter_first = Vec::new();
    let mut quarter = Vec::new();
    for frame in 0..16 {
        let image = offscreen.render_temporal(&scene(0.0, frame as f32 * 0.016));
        if frame == 0 {
            quarter_first = image.clone();
        }
        quarter = image;
    }
    let quarter_plain = offscreen.render(&scene(0.0, 0.256));
    let (quarter_first_mean, _, _) = image_error(&reference, &quarter_first);
    let (quarter_plain_mean, _, _) = image_error(&reference, &quarter_plain);
    let (quarter_mean, quarter_max, _) = image_error(&reference, &quarter);
    eprintln!(
        "static quarter-res vs full: first frame mean {quarter_first_mean:.3}; plain mean {quarter_plain_mean:.3}; accumulated mean {quarter_mean:.3} max {quarter_max}; plain half mean {plain_mean:.3}"
    );
    assert!(
        quarter_mean < quarter_plain_mean,
        "quarter accumulated {quarter_mean} vs plain quarter {quarter_plain_mean}"
    );
    assert!(
        quarter_mean < plain_mean * 1.55,
        "quarter accumulated {quarter_mean} vs plain half {plain_mean}"
    );
    // Quarter-resolution pan: reprojection at four-pixel texels
    // must not ghost worse than the static error it removes.
    offscreen.set_divisor(4);
    let mut quarter_panned = Vec::new();
    for frame in 0..12 {
        quarter_panned =
            offscreen.render_temporal(&scene(frame as f64 * 0.01, frame as f32 * 0.016));
    }
    let quarter_fresh = offscreen.render(&scene(0.11, 0.176));
    let (quarter_pan_mean, quarter_pan_max, _) = image_error(&quarter_fresh, &quarter_panned);
    eprintln!("quarter pan ghosting vs fresh: mean {quarter_pan_mean:.3} max {quarter_pan_max}");
    assert!(
        quarter_pan_mean < 1.5,
        "quarter pan ghosting mean {quarter_pan_mean}"
    );

    // Slow pan: reprojection should track without visible ghosting,
    // measured against a fresh march at the final pose.
    offscreen.set_divisor(2);
    let mut panned = Vec::new();
    for frame in 0..12 {
        panned = offscreen.render_temporal(&scene(frame as f64 * 0.01, frame as f32 * 0.016));
    }
    let fresh = offscreen.render(&scene(0.11, 0.176));
    let (pan_mean, pan_max, pan_over10) = image_error(&fresh, &panned);
    eprintln!(
        "pan ghosting vs fresh: mean {pan_mean:.3} max {pan_max} pixels over 10: {pan_over10}"
    );
    assert!(pan_mean < 1.5, "pan ghosting mean {pan_mean}");

    // Sudden turn: most history reprojects off-screen or fails the
    // distance check, so the frame should stay close to fresh.
    offscreen.set_divisor(2);
    for frame in 0..8 {
        offscreen.render_temporal(&scene(0.0, frame as f32 * 0.016));
    }
    let turned = offscreen.render_temporal(&scene(0.5, 0.128));
    let fresh_turned = offscreen.render(&scene(0.5, 0.128));
    let (turn_mean, turn_max, turn_over10) = image_error(&fresh_turned, &turned);
    eprintln!(
        "sudden turn ghosting vs fresh: mean {turn_mean:.3} max {turn_max} pixels over 10: {turn_over10}"
    );
    assert!(turn_mean < 2.0, "sudden turn ghosting mean {turn_mean}");

    // Relative software cost of the temporal blend at half resolution.
    offscreen.set_divisor(2);
    offscreen.render_temporal(&scene(0.0, 0.0));
    let mut temporal_uniform = scene(0.0, 0.016);
    offscreen.sky.prepare(&mut temporal_uniform, true);
    let plain_uniform = scene(0.0, 0.016);
    let mut cost = [f64::MAX; 2];
    for _ in 0..3 {
        cost[0] = cost[0].min(offscreen.batch_ms(&plain_uniform, 8));
        cost[1] = cost[1].min(offscreen.batch_ms(&temporal_uniform, 8));
    }
    eprintln!(
        "offscreen cost ms/frame at 512x256 (relative, software): half plain {:.2}, half temporal {:.2}, ratio {:.3}",
        cost[0],
        cost[1],
        cost[1] / cost[0]
    );
    assert!(
        cost[1] < cost[0] * 1.35,
        "temporal blend too expensive: {cost:?}"
    );
}

#[test]
#[ignore = "requires a GPU adapter"]
fn geometry_samples_cloud_target_offscreen() {
    use wgpu::util::DeviceExt;
    let mut offscreen = Offscreen::new(512, 256);
    offscreen.set_divisor(2);
    let device = offscreen.device.clone();
    let device = &device;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(crate::AIRCRAFT_SHADER.into()),
    });
    // Explicit layouts matching the renderer, so the sky cloud bind
    // group is compatible with the geometry pipeline.
    let camera_layout = crate::shadow::camera_layout(device);
    let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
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
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[
            Some(&camera_layout),
            Some(&draw_layout),
            Some(offscreen.sky.cloud_layout()),
        ],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<crate::Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4, 4 => Float32x4],
            })],
        },
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let (shadow_view, shadow_sampler) = crate::shadow::dummy_shadow(device);
    let (env_view, env_sampler) = crate::env::dummy_cube(device);
    let environment = crate::environment::Environment::new(device, &offscreen.buffer, &shadow_view);
    let plane_camera_bind = crate::shadow::camera_bind(
        device,
        &camera_layout,
        &offscreen.buffer,
        &shadow_view,
        &shadow_sampler,
        &environment,
        (&env_view, &env_sampler),
    );
    let white = device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let draw_uniform = crate::DrawUniform {
        model: glam::Mat4::IDENTITY.to_cols_array_2d(),
        normal: glam::Mat4::IDENTITY.to_cols_array_2d(),
        diffuse: [0.35, 0.45, 0.25, 1.0],
        settings: [0.0; 4],
        pbr: [0.0; 4],
        normal_settings: [0.0; 4],
        specular: [0.0; 4],
        surface: [0.0; 4],
        surface2: [0.0; 4],
    };
    let draw_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&draw_uniform),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let draw_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &draw_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: draw_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&white),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&white),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&white),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(&white),
            },
        ],
    });
    // A wall of "terrain" at a fixed distance, filling the frame.
    let plane = |distance: f32| {
        let vertex = |x: f32, y: f32| crate::Vertex {
            position: [x, y, distance],
            normal: [0.0, 0.0, -1.0],
            uv: [0.0, 0.0],
            tangent: [0.0; 4],
            color: [1.0; 4],
        };
        let extent = distance * 2.0;
        let vertices = [
            vertex(-extent, -extent),
            vertex(extent, -extent),
            vertex(-extent, extent),
            vertex(extent, extent),
        ];
        (
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&[0u32, 1, 2, 2, 1, 3]),
                usage: wgpu::BufferUsages::INDEX,
            }),
        )
    };
    let render_plane = |offscreen: &mut Offscreen,
                        uniform: &CameraUniform,
                        distance: f32,
                        sampled: bool|
     -> Vec<u8> {
        let mut uniform = *uniform;
        if sampled {
            offscreen.sky.prepare(&mut uniform, true);
        } else {
            uniform.temporal = [0.0; 4];
        }
        offscreen
            .queue
            .write_buffer(&offscreen.buffer, 0, bytemuck::bytes_of(&uniform));
        let (vertices, indices) = plane(distance);
        let mut encoder = offscreen.device.create_command_encoder(&Default::default());
        offscreen
            .sky
            .march_clouds(&mut encoder, &offscreen.bind, true);
        {
            let view = offscreen.target.create_view(&Default::default());
            let depth_view = offscreen.depth.create_view(&Default::default());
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
            pass.set_bind_group(0, &offscreen.bind, &[]);
            offscreen.sky.draw(&mut pass, true);
            pass.set_bind_group(0, &plane_camera_bind, &[]);
            pass.set_bind_group(2, offscreen.sky.cloud_bind(), &[]);
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(1, &draw_bind, &[]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..6, 0, 0..1);
        }
        encoder.copy_texture_to_buffer(
            offscreen.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &offscreen.output,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(offscreen.width * 4),
                    rows_per_image: Some(offscreen.height),
                },
            },
            offscreen.target.size(),
        );
        offscreen.queue.submit([encoder.finish()]);
        let (sender, receiver) = std::sync::mpsc::channel();
        offscreen
            .output
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        offscreen
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        receiver.recv().unwrap().unwrap();
        let image = offscreen
            .output
            .slice(..)
            .get_mapped_range()
            .unwrap()
            .to_vec();
        offscreen.output.unmap();
        image
    };
    let scene = |altitude: f64, pitch_m: f64, clouds: [[f32; 4]; 3]| {
        sky_uniform(
            glam::DVec3::new(0.0, altitude, 0.0),
            glam::DVec3::new(0.0, altitude + pitch_m, 1000.0),
            [0.2, 0.85, 0.48, altitude as f32],
            clouds,
        )
    };
    let broken = [[660.0, 1400.0, 0.75, 0.0], [0.0; 4], [0.0; 4]];
    let deck = [[660.0, 650.0, 1.0, 0.0], [0.0; 4], [0.0; 4]];
    let scenes = [
        // Far terrain under a broken deck, cloud in front of it.
        ("below deck far", scene(50.0, 30.0, broken), 6000.0),
        // Ground seen from above the deck, cloud between.
        ("above deck", scene(3000.0, -700.0, broken), 4000.0),
        // Surface just above a deck that is mostly behind it.
        ("peak over deck", scene(1200.0, -60.0, deck), 2000.0),
        // Terrain inside the cloud layer, near (inline) and far.
        ("inside cloud near", scene(1000.0, 0.0, broken), 400.0),
        ("inside cloud far", scene(1000.0, 0.0, broken), 2500.0),
        // Near surface still marches inline in both paths.
        ("near inline", scene(1000.0, 0.0, broken), 150.0),
    ];
    for (name, uniform, distance) in &scenes {
        offscreen.set_divisor(2);
        let inline = render_plane(&mut offscreen, uniform, *distance, false);
        offscreen.set_divisor(2);
        let sampled = render_plane(&mut offscreen, uniform, *distance, true);
        let (mean, max, over10) = image_error(&inline, &sampled);
        let signed = luminance(&sampled) - luminance(&inline);
        eprintln!("geometry {name} signed luminance diff {signed:.2}");
        eprintln!(
            "geometry {name} at {distance} m: sampled vs inline mean {mean:.3} max {max} pixels over 10: {over10}"
        );
        assert!(mean < 5.0, "{name} mean error {mean}");
    }
    // Aerial perspective: at sunset in low visibility, distant
    // terrain toward the sun takes a warm haze tint; away from the
    // sun it stays blue-grey. Altitude thins the same fog.
    let fog_scene = |sun_z: f32, altitude: f64| {
        let mut uniform = sky_uniform(
            glam::DVec3::new(0.0, altitude, 0.0),
            glam::DVec3::new(0.0, altitude, 1000.0),
            [0.0, 0.04, sun_z, altitude as f32],
            [[0.0; 4]; 3],
        );
        uniform.lighting[1] = 2500.0;
        uniform
    };
    let warmth = |image: &[u8]| {
        let pixels = image.as_chunks::<4>().0;
        let (mut red, mut blue) = (0.0, 0.0);
        for y in 100..160 {
            for x in 200..312 {
                red += f64::from(pixels[y * 512 + x][0]);
                blue += f64::from(pixels[y * 512 + x][2]);
            }
        }
        red / blue.max(1.0)
    };
    offscreen.set_divisor(2);
    let fog_toward = render_plane(&mut offscreen, &fog_scene(1.0, 50.0), 4000.0, false);
    let fog_away = render_plane(&mut offscreen, &fog_scene(-1.0, 50.0), 4000.0, false);
    let fog_high = render_plane(&mut offscreen, &fog_scene(1.0, 6000.0), 4000.0, false);
    eprintln!(
        "terrain fog red/blue: toward sun {:.2}, away {:.2}; luminance low {:.1} high {:.1}",
        warmth(&fog_toward),
        warmth(&fog_away),
        luminance(&fog_toward),
        luminance(&fog_high)
    );
    assert!(
        warmth(&fog_toward) > warmth(&fog_away) * 1.25,
        "fog not warm toward sun: {} vs {}",
        warmth(&fog_toward),
        warmth(&fog_away)
    );
    // Relative software cost, above-deck scene: inline march per
    // geometry pixel against sampling the marched target. Readback
    // overhead is common to both.
    let mut cost = [f64::MAX; 2];
    for _ in 0..3 {
        for (slot, sampled) in [(0, false), (1, true)] {
            offscreen.set_divisor(2);
            let start = std::time::Instant::now();
            for _ in 0..4 {
                render_plane(&mut offscreen, &scenes[1].1, scenes[1].2, sampled);
            }
            cost[slot] = cost[slot].min(start.elapsed().as_secs_f64() * 250.0);
        }
    }
    eprintln!(
        "offscreen cost ms/frame at 512x256 (relative, software): geometry inline {:.2}, geometry sampled {:.2}, ratio {:.3}",
        cost[0],
        cost[1],
        cost[1] / cost[0]
    );
    assert!(
        cost[1] < cost[0] * 0.7,
        "sampled geometry not cheaper: {cost:?}"
    );
}

#[test]
#[ignore = "requires a GPU adapter"]
fn atmosphere_sun_moon_stars_and_horizon_offscreen() {
    let offscreen = Offscreen::new(512, 256);
    let clear = [[0.0; 4]; 3];
    // Noon, looking at the sun: the disc is 0.53 degrees across, a
    // few pixels at this size, not the old three-times-too-wide one.
    let noon = offscreen.render(&sky_uniform(
        glam::DVec3::new(0.0, 50.0, 0.0),
        glam::DVec3::new(0.0, 900.0, 480.0),
        [0.0, 0.85, 0.48, 50.0],
        clear,
    ));
    let disc_pixels = noon
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 245 && p[1] > 245 && p[2] > 240)
        .count();
    eprintln!("sun disc saturated pixels: {disc_pixels}");
    assert!(
        (1..40).contains(&disc_pixels),
        "sun disc size wrong: {disc_pixels} saturated pixels"
    );
    // Sunset toward the sun is warm; away from it is not.
    let sunset = |sun_z: f32| {
        offscreen.render(&sky_uniform(
            glam::DVec3::new(0.0, 50.0, 0.0),
            glam::DVec3::new(0.0, 50.0, 1000.0),
            [0.0, 0.03, sun_z, 50.0],
            clear,
        ))
    };
    let warmth = |image: &[u8]| {
        let pixels = image.as_chunks::<4>().0;
        let (mut red, mut blue) = (0.0, 0.0);
        for y in 55..95 {
            for x in 200..312 {
                red += f64::from(pixels[y * 512 + x][0]);
                blue += f64::from(pixels[y * 512 + x][2]);
            }
        }
        red / blue.max(1.0)
    };
    let (toward, away) = (warmth(&sunset(1.0)), warmth(&sunset(-1.0)));
    eprintln!("sunset red/blue ratio: toward {toward:.2}, away {away:.2}");
    assert!(toward > away * 1.1, "sunset not warm toward sun");
    // Night: full moon disc and stars; neither at noon away from sun.
    let mut night_uniform = sky_uniform(
        glam::DVec3::new(0.0, 50.0, 0.0),
        glam::DVec3::new(0.0, 650.0, 800.0),
        [0.0, -0.3, -0.95, 50.0],
        clear,
    );
    night_uniform.moon = [0.0, 0.6, 0.8, 1.0];
    let night = offscreen.render(&night_uniform);
    let moon_pixels = night
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 150 && p[1] > 150 && p[2] > 150)
        .count();
    let star_pixels = night
        .as_chunks::<4>()
        .0
        .chunks(512)
        .take(128)
        .flatten()
        .filter(|p| p[0] > 70 && p[1] > 70 && p[2] > 70)
        .count();
    eprintln!("night moon pixels {moon_pixels}, bright upper pixels {star_pixels}");
    assert!(moon_pixels >= 1, "full moon disc missing");
    assert!(star_pixels > moon_pixels + 10, "stars missing at night");
    image::save_buffer(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/atmosphere-night-headless.png"),
        &night,
        512,
        256,
        image::ColorType::Rgba8,
    )
    .unwrap();
    // Horizon dip at 10 km: the bright-to-dark transition in the
    // centre column sits below the frame centre (geometric dip is
    // about 3.2 degrees, roughly 14 rows here).
    let high = offscreen.render(&sky_uniform(
        glam::DVec3::new(0.0, 10000.0, 0.0),
        glam::DVec3::new(0.0, 10000.0, 1000.0),
        [0.2, 0.85, 0.48, 10000.0],
        clear,
    ));
    let pixels = high.as_chunks::<4>().0;
    let column_lum = |y: usize| {
        let p = &pixels[y * 512 + 256];
        (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
    };
    let reference = column_lum(90);
    let horizon_row = (100..200)
        .max_by(|&a, &b| column_lum(a).total_cmp(&column_lum(b)))
        .unwrap_or(0);
    eprintln!(
        "horizon transition row at 10 km: {horizon_row} (centre 128, reference lum {reference:.0})"
    );
    assert!(
        (130..155).contains(&horizon_row),
        "horizon dip wrong at altitude: row {horizon_row}"
    );
    assert!(
        column_lum(250) < column_lum(horizon_row) * 0.6,
        "earth below horizon not darker than limb: {} vs {}",
        column_lum(250),
        column_lum(horizon_row)
    );
}

#[test]
#[ignore = "requires a GPU adapter"]
fn precipitation_day_night_and_windshield_offscreen() {
    let offscreen = Offscreen::new(512, 256);
    let scene = |sun: [f32; 4], rain: f32, cockpit: f32| {
        let mut uniform = sky_uniform(
            glam::DVec3::new(0.0, 50.0, 0.0),
            glam::DVec3::new(0.0, 50.0, 1000.0),
            sun,
            [[660.0, 1400.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
        );
        uniform.lighting[2] = rain;
        uniform.world[2] = 3.7;
        uniform.world[3] = cockpit;
        uniform
    };
    let changed = |a: &[u8], b: &[u8]| {
        a.as_chunks::<4>()
            .0
            .iter()
            .zip(b.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 8))
            .count()
    };
    let day_clear = offscreen.render(&scene([0.2, 0.85, 0.48, 50.0], 0.0, 0.0));
    let day_rain = offscreen.render(&scene([0.2, 0.85, 0.48, 50.0], 1.0, 0.0));
    let night_clear = offscreen.render(&scene([0.0, -0.3, -0.95, 50.0], 0.0, 0.0));
    let night_rain = offscreen.render(&scene([0.0, -0.3, -0.95, 50.0], 1.0, 0.0));
    let cockpit_rain = offscreen.render(&scene([0.2, 0.85, 0.48, 50.0], 1.0, 1.0));
    let day_changed = changed(&day_clear, &day_rain);
    let night_changed = changed(&night_clear, &night_rain);
    let cockpit_changed = changed(&day_clear, &cockpit_rain);
    let day_brightening = luminance(&day_rain) - luminance(&day_clear);
    let night_brightening = luminance(&night_rain) - luminance(&night_clear);
    eprintln!(
        "rain changed pixels: day {day_changed}, night {night_changed}, cockpit {cockpit_changed}; brightening day {day_brightening:.2} night {night_brightening:.2}"
    );
    image::save_buffer(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/rain-day-headless.png"),
        &day_rain,
        512,
        256,
        image::ColorType::Rgba8,
    )
    .unwrap();
    assert!(day_changed > 500, "day rain barely visible: {day_changed}");
    assert!(
        night_brightening < day_brightening * 0.5,
        "night rain glows: {night_brightening} vs day {day_brightening}"
    );
    assert!(
        cockpit_changed > 100 && cockpit_changed < day_changed,
        "windshield drops wrong density: {cockpit_changed} vs exterior {day_changed}"
    );
}

#[test]
#[ignore = "requires a GPU adapter"]
fn rain_slants_with_apparent_wind_offscreen() {
    let offscreen = Offscreen::new(512, 256);
    // Rain mask isolated against the same scene without rain.
    let mask = |wind_east: f32, seconds: f32| {
        let scene = |rain: f32| {
            let mut uniform = sky_uniform(
                glam::DVec3::new(0.0, 50.0, 0.0),
                glam::DVec3::new(0.0, 50.0, 1000.0),
                [0.2, 0.85, 0.48, 50.0],
                [[660.0, 1400.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
            );
            uniform.lighting[2] = rain;
            uniform.world[2] = seconds;
            uniform.rain = [wind_east, -9.0, 0.0, 1.0];
            uniform
        };
        let clear = offscreen.render(&scene(0.0));
        let wet = offscreen.render(&scene(1.0));
        clear
            .as_chunks::<4>()
            .0
            .iter()
            .zip(wet.as_chunks::<4>().0.iter())
            .map(|(a, b)| {
                i32::from(b[0]) + i32::from(b[1]) + i32::from(b[2])
                    - i32::from(a[0])
                    - i32::from(a[1])
                    - i32::from(a[2])
                    > 24
            })
            .collect::<Vec<_>>()
    };
    // Streak orientation by projection sharpness: projecting mask
    // pixels onto u = x + slant * y piles each streak into one bin
    // only at its true slant.
    let slant = |wind_east: f32| {
        let mask = mask(wind_east, 3.70);
        let points: Vec<(f64, f64)> = mask
            .iter()
            .enumerate()
            .filter(|(_, on)| **on)
            .map(|(i, _)| ((i % 512) as f64, (i / 512) as f64))
            .collect();
        let mut best = (0.0f64, 0.0f64);
        for step in -40..=40 {
            let candidate = f64::from(step) * 0.05;
            let mut bins = std::collections::HashMap::new();
            for (x, y) in &points {
                *bins
                    .entry((x + candidate * y).round() as i64)
                    .or_insert(0u64) += 1;
            }
            let sharpness: u64 = bins.values().map(|count| count * count).sum();
            if sharpness as f64 > best.1 {
                best = (candidate, sharpness as f64);
            }
        }
        (best.0, points.len())
    };
    let calm = slant(0.0);
    let east = slant(12.0);
    let west = slant(-12.0);
    eprintln!(
        "rain streak slant (dx per dy, mask px): calm {calm:?}, wind east 12 m/s {east:?}, west {west:?}"
    );
    assert!(calm.0.abs() <= 0.2, "calm rain not vertical: {calm:?}");
    assert!(
        east.0 < -0.7,
        "east wind did not slant rain right: {east:?}"
    );
    assert!(west.0 > 0.7, "west wind did not slant rain left: {west:?}");
}

#[test]
#[ignore = "requires a GPU adapter"]
fn moon_terminator_and_moonlit_clouds_offscreen() {
    let offscreen = Offscreen::new(1024, 512);
    let moon_scene = |illumination: f32| {
        let mut uniform = sky_uniform(
            glam::DVec3::new(0.0, 50.0, 0.0),
            glam::DVec3::new(0.0, 650.0, 800.0),
            [0.95, -0.10, 0.28, 50.0],
            [[0.0; 4]; 3],
        );
        uniform.moon = [0.0, 0.6, 0.8, illumination];
        uniform
    };
    let bright = |image: &[u8]| {
        let pixels = image.as_chunks::<4>().0;
        let mut count = 0usize;
        let mut centroid_x = 0.0f64;
        for (index, pixel) in pixels.iter().enumerate() {
            if pixel[0] > 180 && pixel[1] > 180 && pixel[2] > 180 {
                count += 1;
                centroid_x += (index % 1024) as f64;
            }
        }
        (count, centroid_x / count.max(1) as f64)
    };
    let full = bright(&offscreen.render(&moon_scene(1.0)));
    let half = bright(&offscreen.render(&moon_scene(0.5)));
    let crescent_image = offscreen.render(&moon_scene(0.15));
    image::save_buffer(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/moon-crescent-headless.png"),
        &crescent_image,
        1024,
        512,
        image::ColorType::Rgba8,
    )
    .unwrap();
    let crescent = bright(&crescent_image);
    eprintln!(
        "moon bright px and centroid x: full {full:?}, half {half:?}, crescent {crescent:?} (centre 512)"
    );
    assert!(full.0 >= 8, "full moon disc too small: {full:?}");
    assert!(
        half.0 < full.0 && half.0 * 3 > full.0,
        "half moon is not about half lit: {half:?} vs {full:?}"
    );
    assert!(
        half.1 > full.1 + 0.5,
        "lit limb does not face the sun: half centroid {} vs full {}",
        half.1,
        full.1
    );
    assert!(crescent.0 < half.0, "crescent not thinner: {crescent:?}");

    let cloud_scene = |moon: [f32; 4]| {
        let mut uniform = sky_uniform(
            glam::DVec3::new(0.0, 50.0, 0.0),
            glam::DVec3::new(0.0, 50.0, 1000.0),
            [0.0, -0.3, -0.95, 50.0],
            [[660.0, 1400.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
        );
        uniform.moon = moon;
        uniform
    };
    let dark = offscreen.render(&cloud_scene([0.0; 4]));
    let moonlit = offscreen.render(&cloud_scene([0.0, 0.6, 0.8, 1.0]));
    let (dark_lum, moonlit_lum) = (luminance(&dark), luminance(&moonlit));
    eprintln!("night cloud luminance: no moon {dark_lum:.2}, full moon {moonlit_lum:.2}");
    image::save_buffer(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/moonlit-clouds-headless.png"),
        &moonlit,
        1024,
        512,
        image::ColorType::Rgba8,
    )
    .unwrap();
    assert!(
        moonlit_lum > dark_lum * 1.5 + 1.0,
        "moonlight does not lift night clouds: {moonlit_lum:.2} vs {dark_lum:.2}"
    );
}

#[test]
fn exposure_adapts_like_an_eye() {
    let noon = target_exposure(0.8, 0.0, 50_000.0, false);
    let dusk = target_exposure(0.0, 0.0, 50_000.0, false);
    let night = target_exposure(-0.3, 0.0, 50_000.0, false);
    assert!(noon < night && night < dusk, "{noon} {dusk} {night}");
    assert!(night - noon < 0.45, "night stays night: {noon} {night}");
    assert!(target_exposure(0.8, 1.0, 50_000.0, false) > noon);
    assert!(target_exposure(0.8, 0.0, 50_000.0, true) < noon);
    // Closing down into bright light is faster than opening into dark.
    let closing = adapt_exposure(2.0, 0.5, 0.5);
    let opening = adapt_exposure(0.5, 2.0, 0.5);
    assert!(2.0 - closing > opening - 0.5);
    assert_eq!(adapt_exposure(1.0, 2.0, 0.0), 1.0);
    assert_eq!(adapt_exposure(1.0, 2.0, 10.0), 2.0);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn photo_grade_showcase_offscreen() {
    let offscreen = Offscreen::new(1024, 512);
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../openesp-showcase/photo");
    std::fs::create_dir_all(&dir).unwrap();
    // name, sun direction and altitude, visibility, rain, clouds, exposure
    type Scene = (&'static str, [f32; 4], f32, f32, [[f32; 4]; 3]);
    let scenes: [Scene; 5] = [
        (
            "noon-clear",
            [0.35, 0.85, 0.39, 120.0],
            60_000.0,
            0.0,
            [[0.0; 4]; 3],
        ),
        (
            "golden-hour",
            [0.92, 0.10, 0.38, 120.0],
            40_000.0,
            0.0,
            [[900.0, 900.0, 0.35, 0.0], [0.0; 4], [0.0; 4]],
        ),
        (
            "fog-morning",
            [0.92, 0.16, 0.35, 60.0],
            700.0,
            0.0,
            [[0.0; 4]; 3],
        ),
        (
            "overcast-rain",
            [0.35, 0.55, 0.75, 120.0],
            4_000.0,
            0.8,
            [[600.0, 800.0, 0.95, 0.0], [0.0; 4], [0.0; 4]],
        ),
        (
            "dusk-blue-hour",
            [0.92, -0.04, 0.38, 120.0],
            50_000.0,
            0.0,
            [[0.0; 4]; 3],
        ),
    ];
    for (name, sun, visibility, rain, clouds) in scenes {
        let mut uniform = sky_uniform(
            glam::DVec3::new(0.0, 120.0, 0.0),
            glam::DVec3::new(900.0, 110.0, 380.0),
            sun,
            clouds,
        );
        uniform.lighting[1] = visibility;
        uniform.lighting[2] = rain;
        uniform.rain = [3.0, -9.0, 1.0, rain];
        if name.starts_with("night") {
            uniform.moon = [0.45, 0.62, 0.55, 0.95];
        }
        let coverage = clouds.iter().map(|c| c[2]).fold(0.0, f32::max);
        uniform.photo[0] = target_exposure(sun[1], coverage, visibility, false);
        let image = offscreen.render(&uniform);
        let mean = luminance(&image);
        let clipped = image
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] >= 254 && p[1] >= 254 && p[2] >= 254)
            .count() as f64
            / (image.len() / 4) as f64;
        eprintln!(
            "photo {name}: mean {mean:.1} clipped {:.4} exposure {:.2}",
            clipped, uniform.photo[0]
        );
        assert!(mean > 4.0 && mean < 235.0, "{name} mean {mean}");
        assert!(clipped < 0.02, "{name} clipped {clipped}");
        image::save_buffer(
            dir.join(format!("{name}.png")),
            &image,
            1024,
            512,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn cloud_showcase_offscreen() {
    // Before/after tuning renders. OPENESP_CLOUD_SET names the set
    // folder under openesp-showcase/clouds (default "after").
    let set = std::env::var("OPENESP_CLOUD_SET").unwrap_or_else(|_| "after".into());
    let root = std::env::var("OPENESP_CLOUD_ROOT").unwrap_or_else(|_| "clouds".into());
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../openesp-showcase")
        .join(&root)
        .join(&set);
    std::fs::create_dir_all(&dir).unwrap();
    let mut offscreen = Offscreen::new(1280, 640);
    let divisor: u32 = std::env::var("OPENESP_CLOUD_DIVISOR")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    offscreen.set_divisor(divisor);
    // Frame count for temporal convergence checks; snapshots at
    // 1/4/16/64 frames are saved beside the final image.
    let frames: u32 = std::env::var("OPENESP_CLOUD_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let only = std::env::var("OPENESP_CLOUD_ONLY").unwrap_or_default();
    // name, camera, target, sun dir + altitude, rain, layers, world offset
    type Scene = (
        &'static str,
        [f64; 3],
        [f64; 3],
        [f32; 4],
        f32,
        [[f32; 4]; 3],
        [f32; 2],
    );
    let scenes: [Scene; 20] = [
        (
            "cumulus-broken",
            [0.0, 900.0, 0.0],
            [300.0, 1250.0, 1000.0],
            [0.72, 0.58, 0.38, 900.0],
            0.0,
            [[1200.0, 1400.0, 0.45, 0.0], [0.0; 4], [0.0; 4]],
            [1800.0, -1200.0],
        ),
        (
            "deck-above",
            [0.0, 5200.0, 0.0],
            [600.0, 4820.0, 1000.0],
            [0.85, 0.38, 0.36, 5200.0],
            0.0,
            [[1200.0, 900.0, 0.97, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "sunset-layers",
            [0.0, 1180.0, 0.0],
            [920.0, 1250.0, 380.0],
            [0.92, 0.10, 0.38, 1180.0],
            0.0,
            [
                [900.0, 1100.0, 0.50, 0.0],
                [7000.0, 600.0, 0.45, 0.0],
                [0.0; 4],
            ],
            [0.0, 0.0],
        ),
        (
            "cb-storm",
            [0.0, 1500.0, 0.0],
            [250.0, 2100.0, 1000.0],
            [0.78, 0.45, 0.44, 1500.0],
            0.6,
            [[900.0, 4200.0, 0.55, 1.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "cirrus-high",
            [0.0, 6000.0, 0.0],
            [500.0, 6800.0, 1000.0],
            [0.80, 0.35, 0.48, 6000.0],
            0.0,
            [[7500.0, 600.0, 0.50, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "godrays-broken",
            [0.0, 700.0, 0.0],
            [900.0, 1050.0, 350.0],
            [0.90, 0.22, 0.37, 700.0],
            0.0,
            [[1100.0, 1200.0, 0.62, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "fly-1-approach",
            [0.0, 1050.0, 0.0],
            [200.0, 1400.0, 1000.0],
            [0.72, 0.58, 0.38, 1050.0],
            0.0,
            [[1200.0, 1400.0, 0.55, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "fly-2-edge",
            [0.0, 1500.0, 0.0],
            [200.0, 1550.0, 1000.0],
            [0.72, 0.58, 0.38, 1500.0],
            0.0,
            [[1200.0, 1400.0, 0.55, 0.0], [0.0; 4], [0.0; 4]],
            [-1400.0, 0.0],
        ),
        (
            "fly-3-inside",
            [0.0, 1700.0, 0.0],
            [200.0, 1720.0, 1000.0],
            [0.72, 0.58, 0.38, 1700.0],
            0.0,
            [[1200.0, 1400.0, 0.55, 0.0], [0.0; 4], [0.0; 4]],
            [-2600.0, 0.0],
        ),
        (
            "fly-4-core",
            [0.0, 1850.0, 0.0],
            [200.0, 1860.0, 1000.0],
            [0.72, 0.58, 0.38, 1850.0],
            0.0,
            [[1200.0, 1400.0, 0.75, 0.0], [0.0; 4], [0.0; 4]],
            [-3900.0, 0.0],
        ),
        (
            "overcast-below",
            [0.0, 300.0, 0.0],
            [300.0, 650.0, 1000.0],
            [0.60, 0.65, 0.47, 300.0],
            0.3,
            [[800.0, 900.0, 0.97, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "night-airfield-sky",
            [0.0, 130.0, 0.0],
            [300.0, 220.0, 1000.0],
            [-0.40, -0.28, 0.60, 130.0],
            0.0,
            [[1800.0, 900.0, 0.30, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "night-overcast-glow",
            [0.0, 300.0, 0.0],
            [300.0, 520.0, 1000.0],
            [-0.40, -0.35, 0.60, 300.0],
            0.0,
            [[900.0, 800.0, 0.95, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        // Isolated convective cell 16 km ahead in clear air. The
        // world offset puts a cell axis on the view centreline:
        // silhouette, anvil, rain core and virga framed whole,
        // not a broken field around the camera.
        (
            "cb-silhouette",
            [0.0, 3000.0, 0.0],
            [0.0, 3070.0, 1000.0],
            [-0.85, 0.45, 0.27, 3000.0],
            0.0,
            [[900.0, 6800.0, 0.35, 1.0], [0.0; 4], [0.0; 4]],
            [8195.0, 143.0],
        ),
        // The cell sits in a system: congestus around it and
        // high debris above, not alone in empty sky.
        (
            "cb-ground",
            [0.0, 150.0, 0.0],
            [0.0, 430.0, 1000.0],
            [-0.85, 0.45, 0.27, 150.0],
            0.0,
            [
                [900.0, 6800.0, 0.35, 1.0],
                [1600.0, 2600.0, 0.34, 0.0],
                [7200.0, 700.0, 0.18, 0.0],
            ],
            [8195.0, 143.0],
        ),
        (
            "cb-airliner",
            [0.0, 10200.0, 0.0],
            [0.0, 9850.0, 1000.0],
            [-0.70, 0.42, -0.58, 10200.0],
            0.0,
            [
                [900.0, 9800.0, 0.35, 1.0],
                [1200.0, 4200.0, 0.50, 0.0],
                [8600.0, 1100.0, 0.15, 0.0],
            ],
            [8195.0, 143.0],
        ),
        (
            "cb-lightning",
            [0.0, 3000.0, 0.0],
            [0.0, 3070.0, 1000.0],
            [0.30, -0.06, 0.95, 3000.0],
            0.4,
            [[900.0, 6800.0, 0.35, 1.0], [0.0; 4], [0.0; 4]],
            [8195.0, 143.0],
        ),
        (
            "altocumulus",
            [0.0, 2900.0, 0.0],
            [350.0, 3400.0, 1000.0],
            [0.72, 0.55, 0.42, 2900.0],
            0.0,
            [[3400.0, 500.0, 0.55, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "deck-below-mammatus",
            [0.0, 500.0, 0.0],
            [300.0, 950.0, 1000.0],
            [0.85, 0.18, 0.49, 500.0],
            0.0,
            [[1100.0, 1600.0, 0.85, 1.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
        (
            "cumulus-window",
            [0.0, 2100.0, 0.0],
            [300.0, 1750.0, 1000.0],
            [-0.55, 0.62, 0.56, 2100.0],
            0.0,
            [[1300.0, 1500.0, 0.42, 0.0], [0.0; 4], [0.0; 4]],
            [0.0, 0.0],
        ),
    ];
    // Live-weather proof scene from the environment, so a render
    // can be driven by synthesized real data without editing code:
    // OPENESP_WEATHER_SCENE=name;sun_elev_sin;visibility_m;rain;
    // base,depth,cover,convective[;base,depth,cover,convective...]
    let scenes: Vec<Scene> = match std::env::var("OPENESP_WEATHER_SCENE") {
        Ok(spec) => {
            let parts: Vec<&str> = spec.split(';').collect();
            let name: &'static str = Box::leak(parts[0].to_string().into_boxed_str());
            let sun_y: f32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0.4);
            let rain: f32 = parts.get(3).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let mut clouds = [[0.0f32; 4]; 3];
            for (slot, layer) in parts.iter().skip(4).take(3).enumerate() {
                let values: Vec<f32> = layer.split(',').filter_map(|v| v.parse().ok()).collect();
                if values.len() == 4 {
                    clouds[slot] = [values[0], values[1], values[2], values[3]];
                }
            }
            vec![(
                name,
                [0.0, 120.0, 0.0],
                [250.0, 420.0, 1000.0],
                [0.75, sun_y, 0.45, 120.0],
                rain,
                clouds,
                [0.0, 0.0],
            )]
        }
        Err(_) => scenes.into_iter().collect(),
    };
    for (name, camera, target, sun, rain, clouds, offset) in scenes {
        if !only.is_empty() && !only.split(',').any(|wanted| wanted == name) {
            continue;
        }
        let started = std::time::Instant::now();
        let mut uniform = sky_uniform(
            glam::DVec3::from_array(camera),
            glam::DVec3::from_array(target),
            sun,
            clouds,
        );
        uniform.world[0] = offset[0];
        uniform.world[1] = offset[1];
        if let Ok(extra) = std::env::var("OPENESP_CLOUD_OFFSET") {
            let parts: Vec<f32> = extra.split(',').filter_map(|v| v.parse().ok()).collect();
            if parts.len() == 2 {
                uniform.world[0] += parts[0];
                uniform.world[1] += parts[1];
            }
        }
        uniform.lighting[2] = rain;
        if let Ok(visibility) = std::env::var("OPENESP_WEATHER_VISIBILITY")
            && let Ok(visibility) = visibility.parse::<f32>()
        {
            uniform.lighting[1] = visibility;
        }
        uniform.rain = [3.0, -9.0, 1.0, rain];
        if name.starts_with("night") {
            uniform.moon = [0.45, 0.62, 0.55, 0.95];
        }
        if name == "cb-lightning" {
            // Just after a strike in the flash cycle.
            uniform.world[2] = 5.43;
        }
        let coverage = clouds.iter().map(|c| c[2]).fold(0.0, f32::max);
        uniform.photo[0] = target_exposure(sun[1], coverage, 60_000.0, false);
        // Several frames so temporal accumulation settles like
        // flight, not like the first frame after a teleport.
        let mut image = Vec::new();
        for frame in 1..=frames.max(1) {
            if frame > 1 {
                uniform.world[2] += 0.016;
            }
            image = offscreen.render_temporal(&uniform);
            if frames > 8 && matches!(frame, 1 | 4 | 16 | 64) {
                image::save_buffer(
                    dir.join(format!("{name}-f{frame}.png")),
                    &image,
                    1280,
                    640,
                    image::ColorType::Rgba8,
                )
                .unwrap();
            }
        }
        let mean = luminance(&image);
        let blacks = image
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] < 8 && p[1] < 8 && p[2] < 8)
            .count() as f64
            / (image.len() / 4) as f64;
        let mut sorted: Vec<u8> = image
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| ((u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) / 3) as u8)
            .collect();
        sorted.sort_unstable();
        let p5 = sorted[sorted.len() / 20];
        let p95 = sorted[19 * sorted.len() / 20];
        let clipped = sorted.iter().filter(|v| **v >= 254).count() as f64 / sorted.len() as f64;
        eprintln!(
            "cloud {set} {name}: mean {mean:.1} blacks {blacks:.3} p5 {p5} p95 {p95} clip {clipped:.4} divisor {divisor} {:.1}s",
            started.elapsed().as_secs_f32()
        );
        assert!(mean > 2.0 && mean < 245.0, "{name} mean {mean}");
        image::save_buffer(
            dir.join(format!("{name}.png")),
            &image,
            1280,
            640,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}

/// Built-in clouds against the same framing with style mapped
/// from a user's own Blackrack/EVE install. Set
/// OPENESP_BLACKRACK_PATH to the install; renders land in
/// openesp-showcase/blackrack/. Nothing from the install is
/// copied into the repo; the images are our renderer.
#[test]
#[ignore = "requires a GPU adapter and OPENESP_BLACKRACK_PATH"]
fn blackrack_mapped_comparison() {
    let path = std::env::var("OPENESP_BLACKRACK_PATH").expect("OPENESP_BLACKRACK_PATH");
    let imported = crate::blackrack::import(std::path::Path::new(&path)).expect("import");
    eprintln!("{}", imported.report);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../openesp-showcase/blackrack");
    std::fs::create_dir_all(&dir).unwrap();
    let mut offscreen = Offscreen::new(1280, 640);
    offscreen.set_divisor(2);
    // Same framing as the cb-airliner showcase scene.
    let camera = glam::DVec3::new(0.0, 10200.0, 0.0);
    let target = glam::DVec3::new(0.0, 9850.0, 1000.0);
    let sun = [-0.70, 0.42, -0.58, 10200.0];
    let builtin = [
        [900.0, 9800.0, 0.35, 1.0],
        [1200.0, 4200.0, 0.50, 0.0],
        [8600.0, 1100.0, 0.15, 0.0],
    ];
    // In flight with live weather, weather decides base and
    // coverage and the import only carries layer character, so
    // that combination is rendered too.
    let mapped_style = imported.layers.map(|layer| {
        layer.map_or([1.0; 4], |layer| {
            [
                layer.style.density,
                layer.style.edge,
                layer.style.detail,
                layer.style.brightness,
            ]
        })
    });
    for (name, layers, style) in [
        ("cb-airliner-builtin", builtin, [[1.0; 4]; 3]),
        ("cb-airliner-mapped-style", builtin, mapped_style),
        (
            "cb-airliner-mapped",
            imported.layers.map(|layer| {
                layer.map_or([0.0; 4], |layer| {
                    [
                        layer.base_msl as f32,
                        layer.style.thickness_m,
                        layer.coverage as f32,
                        f32::from(layer.convective),
                    ]
                })
            }),
            imported.layers.map(|layer| {
                layer.map_or([1.0; 4], |layer| {
                    [
                        layer.style.density,
                        layer.style.edge,
                        layer.style.detail,
                        layer.style.brightness,
                    ]
                })
            }),
        ),
    ] {
        let mut uniform = sky_uniform(camera, target, sun, layers);
        uniform.cloud_style = style;
        uniform.world[0] = 8195.0;
        uniform.world[1] = 143.0;
        let coverage = layers.iter().map(|c| c[2]).fold(0.0, f32::max);
        uniform.photo[0] = target_exposure(sun[1], coverage, 60_000.0, false);
        let mut image = offscreen.render_temporal(&uniform);
        for _ in 0..7 {
            uniform.world[2] += 0.016;
            image = offscreen.render_temporal(&uniform);
        }
        let mean = luminance(&image);
        eprintln!("blackrack {name}: mean {mean:.1}");
        assert!(mean > 2.0 && mean < 245.0, "{name} mean {mean}");
        image::save_buffer(
            dir.join(format!("{name}.png")),
            &image,
            1280,
            640,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}

#[test]
fn sky_probe_is_blue_clear_grey_overcast_dark_night() {
    let (sky, ground) = sky_irradiance(0.85, 0.0, 60_000.0);
    assert!(sky[2] > sky[1] && sky[1] > sky[0], "clear sky {sky:?}");
    assert!(ground[0] > ground[2], "warm bounce {ground:?}");
    let mean = (sky[0] + sky[1] + sky[2]) / 3.0;
    // Physical sun to sky ratio: noon sky diffuse is roughly a
    // tenth of direct sun, not a third. The old range encoded
    // the ambient level that flattened every shadow side.
    assert!((0.10..0.18).contains(&mean), "noon mean {mean}");
    let (overcast, _) = sky_irradiance(0.85, 1.0, 60_000.0);
    assert!(
        (overcast[2] - overcast[0]).abs() < (sky[2] - sky[0]) * 0.6,
        "overcast greys {overcast:?} vs {sky:?}"
    );
    let (night, night_ground) = sky_irradiance(-0.3, 0.0, 60_000.0);
    assert!(night.iter().all(|v| *v < 0.001), "night {night:?}");
    assert!(night_ground.iter().all(|v| *v < 0.001));
    let (dusk, _) = sky_irradiance(0.02, 0.0, 60_000.0);
    assert!(dusk[1] < sky[1] * 0.6, "dusk dims {dusk:?}");
}

#[test]
fn rainbow_needs_low_sun_and_shower() {
    assert_eq!(rainbow_strength(0.8, 1.0, 1.0, 0.0), 0.0);
    assert_eq!(rainbow_strength(-0.1, 1.0, 1.0, 0.0), 0.0);
    assert_eq!(rainbow_strength(0.2, 0.0, 0.0, 0.0), 0.0);
    let strong = rainbow_strength(0.15, 0.8, 0.5, 0.3);
    let weak = rainbow_strength(0.55, 0.8, 0.5, 0.3);
    assert!(strong > weak && weak > 0.0, "{strong} {weak}");
    // Shower just passed: wet ground, rain stopped, still a bow.
    assert!(rainbow_strength(0.15, 0.0, 1.0, 0.2) > 0.1);
    // Solid overcast kills the direct sun.
    assert!(rainbow_strength(0.15, 0.8, 0.5, 1.0) < strong * 0.3);
}

#[test]
fn glass_moisture_deposits_in_cloud_and_clears_at_speed() {
    let mut moisture = 0.0;
    for _ in 0..600 {
        moisture = update_glass_moisture(moisture, 1.0, 70.0, 0.1);
    }
    assert!(moisture > 0.9, "{moisture}");
    for _ in 0..600 {
        moisture = update_glass_moisture(moisture, 0.0, 70.0, 0.1);
    }
    assert!(moisture < 0.05, "{moisture}");
    // Parked in fog it beads slowly and stays.
    let parked = update_glass_moisture(0.0, 0.8, 0.0, 1.0);
    assert!(parked > 0.0 && parked < 0.2, "{parked}");
}

#[test]
fn in_cloud_density_matches_layer_depth() {
    let layer = CloudLayer {
        base_msl: 1000.0,
        coverage: 0.6,
        convective: false,
        style: CloudStyle::default(),
    };
    assert_eq!(in_cloud_density(500.0, &[Some(layer), None, None]), 0.0);
    assert!((in_cloud_density(1300.0, &[Some(layer), None, None]) - 0.6).abs() < 0.01);
    let cell = CloudLayer {
        convective: true,
        ..layer
    };
    assert!(in_cloud_density(4000.0, &[Some(cell), None, None]) > 0.85);
}

#[test]
fn wiper_sweep_parks_and_travels() {
    assert_eq!(wiper_sweep(10.0, 0.0), (0.0, false));
    let mut peak = 0.0_f64;
    for i in 0..200 {
        let (sweep, moving) = wiper_sweep(f64::from(i) * 0.02, 2.0);
        assert!((0.0..=1.0).contains(&sweep));
        if moving {
            peak = peak.max(sweep);
        }
    }
    assert!(peak > 0.95, "{peak}");
    // Intermittent parks most of the cycle.
    let parked = (0..700)
        .filter(|i| !wiper_sweep(f64::from(*i) * 0.01, 1.0).1)
        .count();
    assert!(parked > 500, "{parked}");
}

/// Living-effects showcase: rainbow, double bow, halo, glory,
/// in-cloud glass, contrail. OPENESP_EFFECTS_SET names the set
/// folder under openesp-showcase/effects2 (default "after").
/// Built-in renderer only, synthetic sky scenes, no aircraft or
/// scenery geometry: judge the optics, not a place.
#[test]
#[ignore = "requires a GPU adapter; writes showcase renders"]
fn effects_showcase_offscreen() {
    let set = std::env::var("OPENESP_EFFECTS_SET").unwrap_or_else(|_| "after".into());
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../openesp-showcase/effects2")
        .join(&set);
    std::fs::create_dir_all(&dir).unwrap();
    let mut offscreen = Offscreen::new(1280, 640);
    offscreen.set_divisor(2);
    // Sun low behind the camera, looking away: antisolar point
    // ahead and below the horizon, bow arc across the frame.
    let sun_low = [0.0_f32, 0.22, -0.975, 120.0];
    let shower_clouds = [[700.0, 1400.0, 0.55, 0.0], [0.0; 4], [0.0; 4]];
    let scenes: Vec<(&str, CameraUniform)> = {
        let mut rainbow = sky_uniform(
            glam::DVec3::new(0.0, 120.0, 0.0),
            glam::DVec3::new(0.0, 150.0, 1000.0),
            sun_low,
            shower_clouds,
        );
        rainbow.lighting = [0.0, 18_000.0, 0.45, 0.0];
        rainbow.effects = [0.95, 0.0, 0.0, 0.0];
        rainbow.photo2 = [1.0, 0.0, 1280.0, 640.0];
        let mut double = rainbow;
        double.effects = [1.0, 0.0, 0.0, 0.0];
        double.lighting = [0.0, 25_000.0, 0.25, 0.0];
        let mut halo = sky_uniform(
            glam::DVec3::new(0.0, 120.0, 0.0),
            glam::DVec3::new(0.0, 320.0, -1000.0),
            [0.0, 0.30, -0.954, 120.0],
            [[0.0; 4], [0.0; 4], [9000.0, 600.0, 0.45, 0.0]],
        );
        halo.effects = [0.0, 0.0, 0.9, 0.0];
        halo.photo2 = [1.0, 0.0, 1280.0, 640.0];
        let mut glory = sky_uniform(
            glam::DVec3::new(0.0, 3200.0, 0.0),
            glam::DVec3::new(0.0, 2400.0, 1000.0),
            [0.0, 0.55, -0.835, 3200.0],
            [[1400.0, 650.0, 0.92, 0.0], [0.0; 4], [0.0; 4]],
        );
        glory.photo2 = [1.0, 0.0, 1280.0, 640.0];
        let mut in_cloud = sky_uniform(
            glam::DVec3::new(0.0, 1500.0, 0.0),
            glam::DVec3::new(0.0, 1480.0, 1000.0),
            [0.3, 0.45, -0.84, 1500.0],
            [[1100.0, 1400.0, 0.95, 0.0], [0.0; 4], [0.0; 4]],
        );
        in_cloud.world = [0.0, 0.0, 3.0, 1.0];
        in_cloud.effects = [0.0, 0.92, 0.0, 0.0];
        in_cloud.rain = [0.0, -9.0, -55.0, 0.4];
        in_cloud.photo2 = [1.0, 0.0, 1280.0, 640.0];
        let mut contrail = sky_uniform(
            glam::DVec3::new(-420.0, 10_620.0, -900.0),
            glam::DVec3::new(0.0, 10_480.0, -700.0),
            [-0.5, 0.42, -0.76, 10_600.0],
            [[0.0; 4], [0.0; 4], [9500.0, 600.0, 0.35, 0.0]],
        );
        contrail.interact = [0.0, 0.0, 18.0, 1.0];
        contrail.interact2 = [0.0, 230.0, 1.0, 10_500.0];
        contrail.ground = [-420.0, -900.0, 10_620.0, 0.0];
        contrail.rain2 = [0.0, 0.0, 0.8, 0.0];
        contrail.effects = [0.0, 0.0, 0.4, 0.0];
        contrail.photo2 = [1.0, 0.0, 1280.0, 640.0];
        vec![
            ("rainbow", rainbow),
            ("double-rainbow", double),
            ("halo-sundogs", halo),
            ("glory", glory),
            ("in-cloud-glass", in_cloud),
            ("contrail", contrail),
        ]
    };
    let only = std::env::var("OPENESP_EFFECTS_ONLY").unwrap_or_default();
    for (name, mut uniform) in scenes {
        if !only.is_empty() && !only.split(',').any(|wanted| wanted == name) {
            continue;
        }
        let coverage = uniform.clouds.iter().map(|c| c[2]).fold(0.0, f32::max);
        uniform.photo[0] = target_exposure(uniform.sun[1], coverage, 60_000.0, false);
        let mut image = offscreen.render_temporal(&uniform);
        for _ in 0..7 {
            uniform.world[2] += 0.016;
            image = offscreen.render_temporal(&uniform);
        }
        let mean = luminance(&image);
        eprintln!("effects {name}: mean {mean:.1}");
        assert!(mean > 2.0 && mean < 245.0, "{name} mean {mean}");
        image::save_buffer(
            dir.join(format!("{name}.png")),
            &image,
            1280,
            640,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}
