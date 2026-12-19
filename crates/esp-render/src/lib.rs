//! esp-render owns the wgpu renderer.
use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use esp_assets::{Aircraft, Model, texture};
use glam::{DVec3, Mat4, Vec3};
use std::{collections::HashMap, path::Path, sync::Arc};
use wgpu::util::DeviceExt;
use winit::window::Window;

mod aero;
mod autogen;
pub mod blackrack;
pub mod camera;
mod draw;
mod dynamic;
mod effects;
mod env;
mod environment;
mod grass;
mod ground;
mod material;
mod overlay;
mod placements;
mod post;
mod shadow;
mod sky;
mod tangent;
mod vegetation;
pub use autogen::{Autogen, AutogenInstance};
pub use camera::Camera;
use draw::make_draw;
use material::{PipelineKey, texture_format};
const AIRCRAFT_SHADER: &str = concat!(
    include_str!("aircraft.wgsl"),
    "\n",
    include_str!("shadow.wgsl"),
    "\n",
    include_str!("lights.wgsl"),
    "\n",
    include_str!("atmosphere.wgsl"),
    "\n",
    include_str!("clouds.wgsl"),
    "\n",
    include_str!("grade.wgsl"),
    "\n",
    include_str!("precipitation.wgsl")
);
const SKY_SHADER: &str = concat!(
    include_str!("sky.wgsl"),
    "\n",
    include_str!("atmosphere.wgsl"),
    "\n",
    include_str!("clouds.wgsl"),
    "\n",
    include_str!("optics.wgsl"),
    "\n",
    include_str!("grade.wgsl"),
    "\n",
    include_str!("precipitation.wgsl")
);
pub use overlay::Overlay;
pub use placements::{Beacon, EffectParticle, EffectPlacement, Placements, Windsock};
pub use sky::{CloudLayer, CloudStyle, PhotoSettings, Weather, season, wiper_sweep};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DrawUniform {
    model: [[f32; 4]; 4],
    normal: [[f32; 4]; 4],
    diffuse: [f32; 4],
    settings: [f32; 4],
    pbr: [f32; 4],
    normal_settings: [f32; 4],
    specular: [f32; 4],
    surface: [f32; 4],
    surface2: [f32; 4],
}

struct Draw {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    transform: Mat4,
    uniform: DrawUniform,
    buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
    blended: bool,
    draw_order: i32,
    cast_shadow: bool,
    centre: Vec3,
    node: Option<usize>,
    transform_node: Option<usize>,
    visible: bool,
    pipeline: usize,
}

struct DrawData<'a> {
    vertices: &'a [Vertex],
    indices: &'a [u32],
    transform: Mat4,
    uniform: DrawUniform,
    blended: bool,
    draw_order: i32,
    cast_shadow: bool,
    node: Option<usize>,
    transform_node: Option<usize>,
    pipeline: usize,
    metallic_map: Option<&'a wgpu::TextureView>,
    normal_map: Option<&'a wgpu::TextureView>,
    emissive_map: Option<&'a wgpu::TextureView>,
    specular_map: Option<&'a wgpu::TextureView>,
    detail_map: Option<&'a wgpu::TextureView>,
    reflection_map: Option<&'a wgpu::TextureView>,
    fresnel_map: Option<&'a wgpu::TextureView>,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    depth: wgpu::TextureView,
    multisampled_color: Option<wgpu::TextureView>,
    sample_count: u32,
    uploader: dynamic::Uploader,
    dynamic: Vec<dynamic::DynamicModel>,
    next_dynamic: u64,
    sky: sky::Sky,
    camera_buffer: wgpu::Buffer,
    camera_bind: wgpu::BindGroup,
    shadow: shadow::Shadow,
    environment: environment::Environment,
    airfield_lights: Vec<(DVec3, [f32; 3], f32, f32)>,
    aero: aero::Aero,
    exterior: Vec<Draw>,
    interior: Vec<Draw>,
    ground: Draw,
    terrain_draws: Vec<Draw>,
    draw_layout: wgpu::BindGroupLayout,
    terrain_sampler: wgpu::Sampler,
    terrain_blend_pipeline: usize,
    ground_tracks_camera: bool,
    photos: Vec<Draw>,
    runway: Vec<Draw>,
    objects: Vec<Draw>,
    placement_statics: Vec<Draw>,
    placement_dynamics: Vec<placements::Dynamic>,
    effects: Option<effects::Effects>,
    autogen: autogen::AutogenDraw,
    grass: grass::Grass,
    trees: vegetation::Trees,
    field: vegetation::GroundField,
    previous_camera: Option<(DVec3, f64)>,
    camera_velocity: DVec3,
    wetness: f32,
    glass_moisture: f32,
    photo: PhotoSettings,
    adapted_ev: Option<f32>,
    pub centre: Vec3,
    pub radius: f32,
    pub aircraft_origin: DVec3,
    pub aircraft_rotation: Mat4,
    pub cockpit_eye: Option<DVec3>,
    scene_overlay: overlay::SceneOverlay,
    post: post::Post,
    env: env::EnvProbe,
    env_buffers: Vec<wgpu::Buffer>,
    env_binds: Vec<wgpu::BindGroup>,
}

#[derive(Clone, Copy, Debug)]
pub struct Runway {
    pub threshold: DVec3,
    /// Clockwise from true north, in radians.
    pub heading: f64,
    pub length: f32,
    pub width: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Taxiway {
    pub start: DVec3,
    pub end: DVec3,
    pub width: f32,
    pub centerline: bool,
}

#[derive(Clone, Debug)]
pub struct Apron {
    pub vertices: Vec<DVec3>,
    pub indices: Vec<u16>,
}

pub struct SceneryObject {
    pub model: Arc<Model>,
    pub transform: Mat4,
    pub textures: std::path::PathBuf,
}

/// A geographically projected photo tile draped over terrain.
pub struct PhotoTile {
    pub vertices: Vec<DVec3>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct TerrainMesh {
    pub vertices: Vec<DVec3>,
    pub normals: Vec<DVec3>,
    pub land_classes: Vec<Option<u8>>,
    pub texture_sets: Vec<Option<u32>>,
    pub textures: HashMap<u32, texture::Texture>,
    pub indices: Vec<u32>,
}

pub struct Scene<'a> {
    pub runways: &'a [Runway],
    pub taxiways: &'a [Taxiway],
    pub aprons: &'a [Apron],
    pub objects: &'a [SceneryObject],
    pub placements: &'a Placements,
    pub photos: &'a [PhotoTile],
    pub terrain: Option<&'a TerrainMesh>,
    pub autogen: &'a Autogen,
}

fn apron_mesh(aprons: &[Apron]) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for apron in aprons {
        let base = vertices.len() as u32;
        vertices.extend(apron.vertices.iter().map(|point| Vertex {
            position: [point.x as f32, 0.01, point.z as f32],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 0.0],
            tangent: [0.0; 4],
            color: [1.0; 4],
        }));
        for triangle in apron.indices.as_chunks::<3>().0 {
            let [a, b, c] = triangle.map(|index| apron.vertices[usize::from(index)]);
            let winding = (b.z - a.z) * (c.x - a.x) - (b.x - a.x) * (c.z - a.z);
            if winding > 0.0 {
                indices.extend(triangle.map(|i| base + u32::from(i)));
            } else if winding < 0.0 {
                indices.extend([
                    base + u32::from(triangle[0]),
                    base + u32::from(triangle[2]),
                    base + u32::from(triangle[1]),
                ]);
            }
        }
    }
    (vertices, indices)
}

fn taxiway_mesh(taxiways: &[Taxiway], markings: bool) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for taxiway in taxiways {
        if markings && !taxiway.centerline {
            continue;
        }
        let start = taxiway.start.as_vec3();
        let end = taxiway.end.as_vec3();
        let Some(direction) = (end - start).try_normalize() else {
            continue;
        };
        let across = Vec3::new(direction.z, 0.0, -direction.x);
        let mut quad = |corners: [Vec3; 4], height: f32| {
            let base = vertices.len() as u32;
            vertices.extend(corners.map(|point| Vertex {
                position: [point.x, height, point.z],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 0.0],
                tangent: [0.0; 4],
                color: [1.0; 4],
            }));
            indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        };
        if !markings {
            let side = across * taxiway.width * 0.5;
            quad([start - side, end - side, end + side, start + side], 0.02);
            continue;
        }
        // Painted taxiway: centreline, double edge lines and a
        // hold-short double bar at each end. Centreline alone
        // reads as a yellow ribbon on grey, not an airport.
        let line = across * 0.08;
        quad([start - line, end - line, end + line, start + line], 0.025);
        let edge = (taxiway.width * 0.5 - 0.45).max(0.3);
        for sign in [-1.0, 1.0] {
            for inset in [0.0, 0.35] {
                let offset = across * sign * (edge - inset);
                quad(
                    [
                        start + offset - line,
                        end + offset - line,
                        end + offset + line,
                        start + offset + line,
                    ],
                    0.025,
                );
            }
        }
        let length = (end - start).length();
        if length > 30.0 {
            for at in [6.0, length - 6.0] {
                for gap in [0.0, 0.9] {
                    let centre = start + direction * (at + gap);
                    let half = across * (taxiway.width * 0.5 - 0.3);
                    let bar = direction * 0.22;
                    quad(
                        [
                            centre - half - bar,
                            centre - half + bar,
                            centre + half + bar,
                            centre + half - bar,
                        ],
                        0.026,
                    );
                }
            }
        }
    }
    (vertices, indices)
}

fn runway_mesh(markings: bool, length: f32, width: f32) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut rectangle = |left: f32, right: f32, start: f32, end: f32, height: f32| {
        let base = vertices.len() as u32;
        vertices.extend(
            [(left, start), (left, end), (right, end), (right, start)].map(|(x, z)| Vertex {
                position: [x, height, z],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 0.0],
                tangent: [0.0; 4],
                color: [1.0; 4],
            }),
        );
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    };
    if markings {
        let edge = (width * 0.5 - 1.0).max(0.0);
        rectangle(-edge - 0.5, -edge, 0.0, length, 0.06);
        rectangle(edge, edge + 0.5, 0.0, length, 0.06);
        for step in 0..((length - 150.0).max(0.0) / 60.0).floor() as u32 {
            let start = 150.0 + step as f32 * 60.0;
            rectangle(-0.45, 0.45, start, (start + 30.0).min(length), 0.06);
        }
        for side in [-1.0, 1.0] {
            for stripe in 0..4 {
                let center = side * (width * (0.08 + stripe as f32 * 0.09));
                rectangle(
                    center - 0.75,
                    center + 0.75,
                    6.0_f32.min(length),
                    36.0_f32.min(length),
                    0.06,
                );
            }
        }
        // Aiming point bars and touchdown zone pairs: the
        // markings a pilot actually aims at, missing before.
        if length > 900.0 {
            for side in [-1.0, 1.0] {
                let center = side * width * 0.22;
                rectangle(center - 3.0, center + 3.0, 300.0, 345.0, 0.06);
                for start in [150.0, 225.0, 375.0, 450.0, 525.0, 600.0] {
                    rectangle(center - 1.5, center + 1.5, start, start + 22.5, 0.06);
                }
            }
        }
        // Blast pad chevrons before the threshold.
        for step in 0..3 {
            let start = -45.0 + step as f32 * 15.0;
            rectangle(
                -width * 0.32,
                -width * 0.32 + 1.2,
                start,
                start + 9.0,
                0.055,
            );
            rectangle(width * 0.32 - 1.2, width * 0.32, start, start + 9.0, 0.055);
        }
    } else {
        rectangle(-width * 0.5, width * 0.5, 0.0, length, 0.03);
    }
    (vertices, indices)
}

/// Apron floodlight pools around a parked aircraft at night.
/// Scenery lamp placements carry no light positions yet, so three
/// mast lights around the stand stand in for them; without this
/// the aircraft is a black silhouette on a black apron while the
/// terminal windows burn. Fills only spotlight slots the aircraft
/// effects left empty, fades out with speed and height so taxi
/// and flight never carry the pools along.
fn apron_floodlights(
    lights: &mut Vec<environment::Light>,
    camera: DVec3,
    origin: DVec3,
    sun_y: f32,
    speed: f32,
) {
    let night = 1.0 - sky::daylight_factor(sun_y);
    let parked = (1.0 - (speed / 4.0).clamp(0.0, 1.0))
        * (1.0 - ((origin.y as f32 - 6.0) / 14.0).clamp(0.0, 1.0));
    let intensity = 650.0 * night.powf(1.5) * parked;
    if intensity < 50.0 {
        return;
    }
    let masts = [
        (DVec3::new(38.0, 17.0, 30.0), [1.0, 0.93, 0.82]),
        (DVec3::new(-42.0, 17.0, 26.0), [0.92, 0.96, 1.0]),
        (DVec3::new(6.0, 18.0, -46.0), [1.0, 0.90, 0.78]),
    ];
    for (offset, colour) in masts {
        let position = (origin + offset - camera).as_vec3();
        lights.push([
            // Wide pools: a 70 m cutoff left scenery concrete
            // strips pure black against the lit fallback apron.
            [position.x, position.y, position.z, 62.0],
            [0.0, -1.0, 0.0, 1.0],
            [colour[0], colour[1], colour[2], intensity],
            [1.0, 1.5, 1.0, 0.0],
        ]);
    }
}

/// Airfield lamps as clustered point lights: runway edge,
/// taxiway edge and apron mast positions derived from the
/// airport geometry, the dynamic lighting P3D gives every
/// lamp. Scenery placements carry no light positions, so the
/// geometry is the source. Tuple is position, colour, range,
/// intensity; night scaling happens per frame.
fn airfield_lights(
    runways: &[Runway],
    taxiways: &[Taxiway],
    aprons: &[Apron],
) -> Vec<(DVec3, [f32; 3], f32, f32)> {
    let mut lights = Vec::new();
    for runway in runways {
        let direction = DVec3::new(runway.heading.sin(), 0.0, runway.heading.cos());
        let side = DVec3::new(direction.z, 0.0, -direction.x);
        let steps = (runway.length / 60.0).floor() as u32;
        for step in 0..=steps {
            let along = f64::from(step) * 60.0;
            for sign in [-1.0, 1.0] {
                let position = runway.threshold
                    + direction * along
                    + side * (sign * f64::from(runway.width * 0.5 + 3.0))
                    + DVec3::new(0.0, 0.6, 0.0);
                lights.push((position, [1.0, 0.92, 0.75], 70.0, 140.0));
            }
        }
    }
    let mut taxi_positions: Vec<DVec3> = Vec::new();
    for taxiway in taxiways {
        let length = (taxiway.end - taxiway.start).length();
        if !length.is_finite() || length < 20.0 {
            continue;
        }
        let direction = (taxiway.end - taxiway.start) / length;
        let side = DVec3::new(direction.z, 0.0, -direction.x);
        let steps = (length / 45.0).floor() as u32;
        for step in 0..=steps {
            for sign in [-1.0, 1.0] {
                let position = taxiway.start
                    + direction * (f64::from(step) * 45.0)
                    + side * (sign * f64::from(taxiway.width * 0.5 + 2.0))
                    + DVec3::new(0.0, 0.5, 0.0);
                // MSFS taxiway polylines overlap heavily; one
                // lamp per spot, not one per segment.
                if taxi_positions
                    .iter()
                    .any(|placed| (*placed - position).length() < 30.0)
                {
                    continue;
                }
                taxi_positions.push(position);
                lights.push((position, [0.25, 0.45, 1.0], 38.0, 35.0));
            }
        }
        if lights.len() > 900 {
            break;
        }
    }
    // One mast ring per apron outline flooded MSFS fields with
    // a hundred outlines into daylight at night. Largest aprons
    // only, masts deduplicated by distance, dimmer and shorter
    // ranged so pools fall off into dark ground between stands.
    let mut aprons: Vec<&Apron> = aprons.iter().filter(|a| !a.vertices.is_empty()).collect();
    aprons.sort_by_key(|apron| std::cmp::Reverse(apron.vertices.len()));
    let mut mast_positions: Vec<DVec3> = Vec::new();
    for apron in aprons.into_iter().take(12) {
        let centre = apron.vertices.iter().sum::<DVec3>() / apron.vertices.len() as f64;
        let radius = apron
            .vertices
            .iter()
            .map(|vertex| (*vertex - centre).length())
            .fold(0.0, f64::max)
            .clamp(45.0, 260.0);
        let masts = ((radius / 70.0).ceil() as u32).clamp(3, 8);
        for mast in 0..masts {
            let angle = f64::from(mast) / f64::from(masts) * std::f64::consts::TAU;
            let position = centre + DVec3::new(angle.cos() * radius, 16.0, angle.sin() * radius);
            if mast_positions
                .iter()
                .any(|placed| (*placed - position).length() < 55.0)
            {
                continue;
            }
            mast_positions.push(position);
            lights.push((position, [1.0, 0.93, 0.82], 75.0, 170.0));
        }
        if lights.len() > 1100 {
            break;
        }
    }
    lights
}

/// Camera velocity from the last frame, smoothed. Teleports and
/// paused or rewound simulation time read as no motion, so rain
/// does not lurch when the aircraft is repositioned.
fn camera_velocity(
    previous: Option<(DVec3, f64)>,
    position: DVec3,
    seconds: f64,
    smoothed: DVec3,
) -> DVec3 {
    let Some((before, then)) = previous else {
        return DVec3::ZERO;
    };
    let dt = seconds - then;
    if !(dt > 0.0 && dt <= 1.0) || !position.is_finite() {
        return DVec3::ZERO;
    }
    let step = position - before;
    if step.length() > 100.0 + 350.0 * dt {
        return DVec3::ZERO;
    }
    let raw = (step / dt).clamp_length_max(320.0);
    smoothed.lerp(raw, 0.45)
}

/// Ground wetness: soaks in about twenty seconds of heavy rain and
/// dries over roughly four minutes after it stops.
fn update_wetness(wetness: f32, rain: f64, dt: f64) -> f32 {
    if !(dt > 0.0 && dt <= 1.0) {
        return wetness;
    }
    let rain = rain.clamp(0.0, 1.0) as f32;
    let rate = if rain > 0.02 {
        rain / 20.0
    } else {
        -1.0 / 240.0
    };
    (wetness + rate * dt as f32).clamp(0.0, 1.0)
}

impl Renderer {
    pub async fn new(
        window: Arc<Window>,
        aircraft: &Aircraft,
        scene: Scene<'_>,
        requested_samples: u32,
        cloud_divisor: u32,
    ) -> Result<Self> {
        let Scene {
            runways,
            taxiways,
            aprons,
            objects,
            placements,
            photos,
            terrain,
            autogen,
        } = scene;
        // Avoid initializing secondary GL drivers when using native GPU APIs.
        // Some Windows GL drivers can fail even when DX12 was selected for
        // rendering.
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await?;
        eprintln!(
            "GPU: {} ({:?})",
            adapter.get_info().name,
            adapter.get_info().backend
        );
        let compressed = adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: if compressed {
                    wgpu::Features::TEXTURE_COMPRESSION_BC
                } else {
                    wgpu::Features::empty()
                },
                ..Default::default()
            })
            .await?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .context("surface has no supported configuration")?;
        if surface
            .get_capabilities(&adapter)
            .usages
            .contains(wgpu::TextureUsages::COPY_SRC)
        {
            config.usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let color_flags = adapter
            .get_texture_format_features(post::SCENE_FORMAT)
            .flags;
        let depth_flags = adapter
            .get_texture_format_features(wgpu::TextureFormat::Depth32Float)
            .flags;
        let sample_count = [8, 4, 2, 1]
            .into_iter()
            .find(|&count| {
                count <= requested_samples
                    && color_flags.sample_count_supported(count)
                    && depth_flags.sample_count_supported(count)
                    && (count == 1
                        || color_flags
                            .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE))
            })
            .unwrap_or(1);
        eprintln!("anti-aliasing: {sample_count}x MSAA");
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&device, &config);
        let camera_layout = shadow::camera_layout(&device);
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("draw"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 9,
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
        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("camera"),
            contents: bytemuck::bytes_of(&sky::CameraUniform {
                view_projection: Mat4::IDENTITY.to_cols_array_2d(),
                inverse_view_projection: Mat4::IDENTITY.to_cols_array_2d(),
                sun: [0.0, 1.0, 0.0, 0.0],
                lighting: [0.0; 4],
                clouds: [[0.0; 4]; 3],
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
                gi_sky: [0.28, 0.37, 0.53, 0.0],
                gi_ground: [0.26, 0.23, 0.18, 0.0],
                shadow_view_projection: Mat4::IDENTITY.to_cols_array_2d(),
                shadow: [0.0; 4],
                effects: [0.0; 4],
                shadow_cascades: [Mat4::IDENTITY.to_cols_array_2d(); 2],
                shadow_params: [[0.0; 4]; 2],
                atmosphere: [0.0; 4],
                lights: [0.0; 4],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let shadow = shadow::Shadow::new(&device, &draw_layout, &camera_buffer);
        let environment = environment::Environment::new(&device, &camera_buffer, shadow.view());
        let env = env::EnvProbe::new(&device);
        let camera_bind = shadow::camera_bind(
            &device,
            &camera_layout,
            &camera_buffer,
            shadow.view(),
            shadow.sampler(),
            &environment,
            (env.cube_view(), env.sampler()),
        );
        // Environment faces bind a dummy cube: binding the real
        // cube while rendering into it would be a feedback loop,
        // and the face uniform zeroes the cube blend anyway.
        // One uniform and bind group per face: queue writes land
        // before the encoder submits, so faces sharing a buffer
        // would all render with the last face matrix written.
        let (env_dummy_view, env_dummy_sampler) = env::dummy_cube(&device);
        let mut env_buffers = Vec::new();
        let mut env_binds = Vec::new();
        for _ in 0..6 {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("env camera"),
                size: size_of::<sky::CameraUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            env_binds.push(shadow::camera_bind(
                &device,
                &camera_layout,
                &buffer,
                shadow.view(),
                shadow.sampler(),
                &environment,
                (&env_dummy_view, &env_dummy_sampler),
            ));
            env_buffers.push(buffer);
        }
        let sky = sky::Sky::new(
            &device,
            &camera_layout,
            post::SCENE_FORMAT,
            sample_count,
            cloud_divisor,
            config.width,
            config.height,
        );
        eprintln!(
            "clouds: {}",
            match cloud_divisor {
                1 => "full resolution",
                4 => "quarter resolution",
                _ => "half resolution",
            }
        );
        let field = vegetation::GroundField::new(&device, &queue, terrain);
        let grass = grass::Grass::new(
            &device,
            &camera_layout,
            field.layout(),
            post::SCENE_FORMAT,
            sample_count,
            vegetation::exclusions(runways, taxiways, aprons, false),
        );
        let autogen = autogen::AutogenDraw::new(
            &device,
            &camera_layout,
            shadow.caster_layout(),
            post::SCENE_FORMAT,
            sample_count,
            autogen,
        );
        let trees = vegetation::Trees::new(
            &device,
            &camera_layout,
            field.layout(),
            post::SCENE_FORMAT,
            sample_count,
            vegetation::exclusions(runways, taxiways, aprons, true),
        );
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[
                Some(&camera_layout),
                Some(&draw_layout),
                Some(sky.cloud_layout()),
            ],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("aircraft"),
            source: wgpu::ShaderSource::Wgsl(AIRCRAFT_SHADER.into()),
        });
        let ground_key = PipelineKey {
            source: 2,
            destination: 1,
            depth_write: true,
            double_sided: true,
        };
        let mut uploader = dynamic::Uploader::new(
            &device,
            layout,
            shader,
            post::SCENE_FORMAT,
            sample_count,
            compressed,
            ground_key,
        )?;
        let aero = aero::Aero::new(&device, &camera_layout, post::SCENE_FORMAT, sample_count);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        let exterior = uploader.upload(
            &device,
            &queue,
            &draw_layout,
            &sampler,
            &aircraft.exterior,
            &aircraft.texture_directories,
            Some(aircraft),
        )?;
        let interior = if let Some(interior) = &aircraft.interior {
            uploader.upload(
                &device,
                &queue,
                &draw_layout,
                &sampler,
                interior,
                &aircraft.texture_directories,
                Some(aircraft),
            )?
        } else {
            Vec::new()
        };
        let mut scenery_draws = Vec::new();
        for object in objects {
            anyhow::ensure!(object.transform.is_finite(), "invalid scenery transform");
            for mut draw in uploader.upload(
                &device,
                &queue,
                &draw_layout,
                &sampler,
                &object.model,
                std::slice::from_ref(&object.textures),
                None,
            )? {
                draw.transform = object.transform * draw.transform;
                draw.uniform.settings[1] = 2.0;
                draw.node = None;
                scenery_draws.push(draw);
            }
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let transforms = aircraft.exterior.transforms()?;
        for mesh in &aircraft.exterior.lods[0].meshes {
            for vertex in &mesh.vertices {
                let p = transforms[mesh.node].transform_point3(Vec3::from_array(vertex.position));
                min = min.min(p);
                max = max.max(p);
            }
        }
        anyhow::ensure!(
            min.is_finite() && max.is_finite(),
            "aircraft has no finite geometry bounds"
        );
        let aircraft_origin = DVec3::new(
            0.0,
            f64::from(aircraft.ground_offset_m.unwrap_or(-min.y)),
            0.0,
        );
        let centre = (min + max) * 0.5;
        let radius = ((max - min).length() * 0.5).max(1.0);
        let (vertices, indices) = ground::mesh(terrain)?;
        let white = upload_texture(
            &device,
            &queue,
            &texture::Texture::rgba(1, 1, vec![255; 4], false),
        )?
        .create_view(&Default::default());
        let ground = make_draw(
            &device,
            &draw_layout,
            &sampler,
            &white,
            DrawData {
                vertices: &vertices,
                indices: &indices,
                transform: Mat4::IDENTITY,
                uniform: DrawUniform {
                    model: Mat4::IDENTITY.to_cols_array_2d(),
                    normal: Mat4::IDENTITY.to_cols_array_2d(),
                    diffuse: [0.32, 0.32, 0.32, 1.0],
                    settings: [0.0, if terrain.is_some() { 3.0 } else { 1.0 }, 0.0, 0.0],
                    pbr: [0.0; 4],
                    normal_settings: [0.0; 4],
                    specular: [0.0; 4],
                    surface: [0.0; 4],
                    surface2: [0.0; 4],
                },
                blended: false,
                draw_order: 0,
                cast_shadow: true,
                node: None,
                transform_node: None,
                pipeline: 0,
                metallic_map: None,
                normal_map: None,
                emissive_map: None,
                specular_map: None,
                detail_map: None,
                reflection_map: None,
                fresnel_map: None,
            },
        );
        let photo_key = PipelineKey {
            source: 5,
            destination: 6,
            depth_write: false,
            double_sided: true,
        };
        let photo_pipeline = uploader.pipeline(&device, photo_key)?;
        let additive_key = PipelineKey {
            source: 5,
            destination: 2,
            depth_write: false,
            double_sided: true,
        };
        let additive_pipeline = uploader.pipeline(&device, additive_key)?;
        let (placement_statics, placement_dynamics) = placements::build(
            &device,
            &draw_layout,
            &sampler,
            &white,
            0,
            photo_pipeline,
            additive_pipeline,
            placements,
        )?;
        let terrain_draws = terrain.map_or(Ok(Vec::new()), |terrain| {
            ground::textured_draws(
                &device,
                &queue,
                &draw_layout,
                &sampler,
                terrain,
                photo_pipeline,
            )
        })?;
        let photo_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        let mut photo_draws = Vec::with_capacity(photos.len());
        for photo in photos {
            anyhow::ensure!(
                photo.width > 0
                    && photo.height > 0
                    && photo.vertices.len() == photo.uvs.len()
                    && photo.vertices.iter().all(|vertex| vertex.is_finite())
                    && photo.uvs.iter().flatten().all(|value| value.is_finite())
                    && !photo.indices.is_empty()
                    && photo.indices.len().is_multiple_of(3)
                    && photo
                        .indices
                        .iter()
                        .all(|index| (*index as usize) < photo.vertices.len())
                    && (photo.width as usize)
                        .checked_mul(photo.height as usize)
                        .and_then(|n| n.checked_mul(4))
                        == Some(photo.rgba.len()),
                "invalid photo tile"
            );
            let vertices: Vec<_> = photo
                .vertices
                .iter()
                .zip(&photo.uvs)
                .map(|(position, uv)| Vertex {
                    position: [
                        position.x as f32,
                        position.y as f32 + 0.1,
                        position.z as f32,
                    ],
                    normal: [0.0, 1.0, 0.0],
                    uv: *uv,
                    tangent: [0.0; 4],
                    color: [1.0; 4],
                })
                .collect();
            let image =
                texture::Texture::rgba(photo.width, photo.height, photo.rgba.clone(), false);
            let view = upload_texture(&device, &queue, &image)?.create_view(&Default::default());
            photo_draws.push(make_draw(
                &device,
                &draw_layout,
                &photo_sampler,
                &view,
                DrawData {
                    vertices: &vertices,
                    indices: &photo.indices,
                    transform: Mat4::IDENTITY,
                    uniform: DrawUniform {
                        model: Mat4::IDENTITY.to_cols_array_2d(),
                        normal: Mat4::IDENTITY.to_cols_array_2d(),
                        diffuse: [1.0; 4],
                        settings: [0.0, 2.0, 0.0, 0.0],
                        pbr: [0.0; 4],
                        normal_settings: [0.0; 4],
                        specular: [0.0; 4],
                        surface: [0.0; 4],
                        surface2: [0.0; 4],
                    },
                    blended: true,
                    draw_order: 0,
                    cast_shadow: true,
                    node: None,
                    transform_node: None,
                    pipeline: photo_pipeline,
                    metallic_map: None,
                    normal_map: None,
                    emissive_map: None,
                    specular_map: None,
                    detail_map: None,
                    reflection_map: None,
                    fresnel_map: None,
                },
            ));
        }
        let mut runway_draws = Vec::new();
        anyhow::ensure!(
            aprons
                .iter()
                .all(|apron| apron.vertices.iter().all(|p| p.is_finite())
                    && apron.indices.len().is_multiple_of(3)
                    && apron
                        .indices
                        .iter()
                        .all(|i| usize::from(*i) < apron.vertices.len())),
            "invalid apron geometry"
        );
        let (vertices, indices) = apron_mesh(aprons);
        if !indices.is_empty() {
            runway_draws.push(make_draw(
                &device,
                &draw_layout,
                &sampler,
                &white,
                DrawData {
                    vertices: &vertices,
                    indices: &indices,
                    transform: Mat4::IDENTITY,
                    uniform: DrawUniform {
                        model: Mat4::IDENTITY.to_cols_array_2d(),
                        normal: Mat4::IDENTITY.to_cols_array_2d(),
                        diffuse: [0.23, 0.23, 0.23, 1.0],
                        settings: [0.0, 2.25, 0.0, 0.0],
                        pbr: [0.0; 4],
                        normal_settings: [0.0; 4],
                        specular: [0.0; 4],
                        surface: [0.0; 4],
                        surface2: [0.0, 0.0, 0.0, 1.0],
                    },
                    blended: false,
                    draw_order: 0,
                    cast_shadow: true,
                    node: None,
                    transform_node: None,
                    pipeline: 0,
                    metallic_map: None,
                    normal_map: None,
                    emissive_map: None,
                    specular_map: None,
                    detail_map: None,
                    reflection_map: None,
                    fresnel_map: None,
                },
            ));
        }
        for (markings, color) in [
            (false, [0.18, 0.18, 0.18, 1.0]),
            (true, [0.8, 0.62, 0.04, 1.0]),
        ] {
            anyhow::ensure!(
                taxiways.iter().all(|t| t.start.is_finite()
                    && t.end.is_finite()
                    && t.width.is_finite()
                    && (0.1..=1000.0).contains(&t.width)),
                "invalid taxiway geometry"
            );
            let (vertices, indices) = taxiway_mesh(taxiways, markings);
            if indices.is_empty() {
                continue;
            }
            runway_draws.push(make_draw(
                &device,
                &draw_layout,
                &sampler,
                &white,
                DrawData {
                    vertices: &vertices,
                    indices: &indices,
                    transform: Mat4::IDENTITY,
                    uniform: DrawUniform {
                        model: Mat4::IDENTITY.to_cols_array_2d(),
                        normal: Mat4::IDENTITY.to_cols_array_2d(),
                        diffuse: color,
                        settings: [0.0, if markings { 2.0 } else { 2.25 }, 0.0, 0.0],
                        pbr: [0.0; 4],
                        normal_settings: [0.0; 4],
                        specular: [0.0; 4],
                        surface: [0.0; 4],
                        surface2: [0.0, 0.0, 0.0, 1.0],
                    },
                    blended: false,
                    draw_order: 0,
                    cast_shadow: true,
                    node: None,
                    transform_node: None,
                    pipeline: 0,
                    metallic_map: None,
                    normal_map: None,
                    emissive_map: None,
                    specular_map: None,
                    detail_map: None,
                    reflection_map: None,
                    fresnel_map: None,
                },
            ));
        }
        for runway in runways {
            anyhow::ensure!(
                runway.threshold.is_finite()
                    && runway.heading.is_finite()
                    && runway.length.is_finite()
                    && (1.0..=20_000.0).contains(&runway.length)
                    && runway.width.is_finite()
                    && (1.0..=1_000.0).contains(&runway.width),
                "invalid runway position"
            );
            let transform = Mat4::from_translation(runway.threshold.as_vec3())
                * Mat4::from_rotation_y(runway.heading as f32);
            anyhow::ensure!(
                transform.is_finite(),
                "runway is outside the renderable scene"
            );
            for (markings, color) in [
                (false, [0.12, 0.12, 0.12, 1.0]),
                (true, [0.92, 0.92, 0.92, 1.0]),
            ] {
                let (vertices, indices) = runway_mesh(markings, runway.length, runway.width);
                runway_draws.push(make_draw(
                    &device,
                    &draw_layout,
                    &sampler,
                    &white,
                    DrawData {
                        vertices: &vertices,
                        indices: &indices,
                        transform,
                        uniform: DrawUniform {
                            model: Mat4::IDENTITY.to_cols_array_2d(),
                            normal: Mat4::IDENTITY.to_cols_array_2d(),
                            diffuse: color,
                            settings: [0.0, if markings { 2.0 } else { 2.25 }, 0.0, 0.0],
                            pbr: [0.0; 4],
                            normal_settings: [0.0; 4],
                            specular: [0.0; 4],
                            surface: [0.0; 4],
                            surface2: [0.0, 0.0, 0.0, 1.0],
                        },
                        blended: false,
                        draw_order: 0,
                        cast_shadow: true,
                        node: None,
                        transform_node: None,
                        pipeline: 0,
                        metallic_map: None,
                        normal_map: None,
                        emissive_map: None,
                        specular_map: None,
                        detail_map: None,
                        reflection_map: None,
                        fresnel_map: None,
                    },
                ));
            }
        }
        let airfield_lights = airfield_lights(runways, taxiways, aprons);
        let aircraft_rotation = aircraft.static_pitch_deg.map_or(Mat4::IDENTITY, |pitch| {
            Mat4::from_rotation_x(-pitch.to_radians())
        });
        let cockpit_eye = aircraft
            .eyepoint
            .map(|eye| aircraft_origin + aircraft_rotation.transform_point3(eye).as_dvec3());
        let scene_overlay = overlay::SceneOverlay::new(&device, config.format);
        let post = post::Post::new(
            &device,
            &sky.camera_layout(),
            config.format,
            config.width,
            config.height,
            sample_count,
        );
        let depth = depth_target(&device, &config, sample_count);
        let multisampled_color = color_target(&device, &config, sample_count);
        Ok(Self {
            surface,
            device,
            queue,
            config,
            depth,
            multisampled_color,
            sample_count,
            uploader,
            dynamic: Vec::new(),
            next_dynamic: 1,
            sky,
            camera_buffer,
            camera_bind,
            shadow,
            environment,
            airfield_lights,
            aero,
            exterior,
            interior,
            ground,
            terrain_draws,
            draw_layout,
            terrain_sampler: sampler,
            terrain_blend_pipeline: photo_pipeline,
            ground_tracks_camera: terrain.is_none(),
            photos: photo_draws,
            runway: runway_draws,
            objects: scenery_draws,
            placement_statics,
            placement_dynamics,
            effects: None,
            grass,
            autogen,
            trees,
            field,
            previous_camera: None,
            camera_velocity: DVec3::ZERO,
            wetness: 0.0,
            glass_moisture: 0.0,
            photo: PhotoSettings::default(),
            adapted_ev: None,
            centre,
            radius,
            aircraft_origin,
            aircraft_rotation,
            cockpit_eye,
            scene_overlay,
            post,
            env,
            env_buffers,
            env_binds,
        })
    }

    pub fn set_photo(&mut self, photo: PhotoSettings) {
        self.photo = photo;
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.depth = depth_target(&self.device, &self.config, self.sample_count);
        self.multisampled_color = color_target(&self.device, &self.config, self.sample_count);
        self.sky.resize(&self.device, width, height);
        self.post.resize(&self.device, width, height);
    }

    pub fn update_panel(&self, name: &str, width: u32, height: u32, pixels: &[u8]) -> Result<()> {
        let Some(texture) = self.uploader.panels.get(name) else {
            return Ok(());
        };
        anyhow::ensure!(
            texture.width() == width
                && texture.height() == height
                && pixels.len() == width as usize * height as usize * 4,
            "invalid panel texture update"
        );
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }

    /// Replace the autogen instances, for tiles streamed in as
    /// the aircraft moves.
    pub fn update_autogen(&mut self, autogen: &Autogen) {
        self.autogen.replace(&self.device, autogen);
    }

    pub fn update_model(
        &mut self,
        cockpit: bool,
        transforms: &[Mat4],
        visible: &[bool],
    ) -> Result<()> {
        let draws = if cockpit {
            &mut self.interior
        } else {
            &mut self.exterior
        };
        for draw in draws {
            if let Some(node) = draw.node {
                let transform_node = draw.transform_node.unwrap_or(node);
                draw.transform = *transforms
                    .get(transform_node)
                    .context("missing scene transform")?;
                draw.visible = *visible.get(node).context("missing scene visibility")?;
            }
        }
        if let Some(effects) = &mut self.effects {
            effects.update_model(cockpit, transforms, visible)?;
        }
        Ok(())
    }

    /// Set the RGBA image composited over the scene (client menu
    /// and text), or clear it with None. Drawn after the scene
    /// pass, so screenshots include it.
    pub fn set_overlay(&mut self, image: Option<(u32, u32, &[u8])>) -> Result<()> {
        self.scene_overlay.set(&self.device, &self.queue, image)
    }

    pub fn render(
        &mut self,
        camera: &Camera,
        cockpit: bool,
        sun: Vec3,
        panel_lights: bool,
        weather: Weather,
        screenshot: Option<&Path>,
    ) -> Result<bool> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(false);
            }
            error => anyhow::bail!("surface acquisition failed: {error:?}"),
        };
        // Temporal AA jitter: shift the projection by a sub-pixel
        // Halton offset each frame; the post pass blends history
        // so edges supersample over time.
        let jitter = self.post.jitter();
        let matrix = Mat4::from_translation(Vec3::new(
            2.0 * jitter[0] / self.config.width.max(1) as f32,
            2.0 * jitter[1] / self.config.height.max(1) as f32,
            0.0,
        )) * camera
            .view_projection(self.config.width as f32 / self.config.height as f32);
        if let Some((previous, _)) = self.previous_camera
            && (camera.position - previous).length() > 100.0
        {
            self.post.invalidate();
        }
        anyhow::ensure!(
            sun.is_finite() && sun.length_squared() > 0.0,
            "invalid sun direction"
        );
        let sun = sun.normalize();
        let mut camera_uniform = sky::uniform(camera, matrix, sun, panel_lights, weather, cockpit);
        let dt = self
            .previous_camera
            .map_or(0.0, |(_, then)| weather.simulation_seconds - then);
        self.camera_velocity = camera_velocity(
            self.previous_camera,
            camera.position,
            weather.simulation_seconds,
            self.camera_velocity,
        );
        self.previous_camera = Some((camera.position, weather.simulation_seconds));
        // Spawning into rain means it has already been raining:
        // the apron starts soaked instead of drying in over the
        // first twenty seconds of the session.
        if dt == 0.0 && weather.precipitation[0] > 0.02 {
            self.wetness = (weather.precipitation[0] as f32).clamp(0.0, 1.0);
        }
        self.wetness = update_wetness(self.wetness, weather.precipitation[0], dt);
        // Drops move with the wind and fall; relative to the camera
        // they also carry the aircraft's own motion, which is what
        // slants rain across the windshield on the takeoff roll.
        camera_uniform.rain[0] -= self.camera_velocity.x as f32;
        camera_uniform.rain[1] -= self.camera_velocity.y as f32;
        camera_uniform.rain[2] -= self.camera_velocity.z as f32;
        camera_uniform.rain[3] = self.wetness;
        // Living effects state: cloud and fog deposit moisture on
        // the glass, the slipstream clears it after exit, and the
        // rainbow and halo follow sun, shower and cirrus unless
        // the weather overrides them. See EFFECTS.md.
        let altitude_msl = camera.position.y + weather.origin_msl;
        let mut density = sky::in_cloud_density(altitude_msl, &weather.clouds);
        if weather.visibility_m < 1200.0 {
            density = density.max(1.0 - (weather.visibility_m / 1200.0) as f32);
        }
        let speed = self.camera_velocity.length() as f32;
        self.glass_moisture = sky::update_glass_moisture(self.glass_moisture, density, speed, dt);
        let coverage = weather
            .clouds
            .iter()
            .flatten()
            .map(|layer| layer.coverage)
            .fold(0.0, f64::max) as f32;
        camera_uniform.effects = [
            if weather.rainbow >= 0.0 {
                weather.rainbow.clamp(0.0, 1.0) as f32
            } else {
                sky::rainbow_strength(sun.y, weather.precipitation[0], self.wetness, coverage)
            },
            self.glass_moisture,
            if weather.halo >= 0.0 {
                weather.halo.clamp(0.0, 1.0) as f32
            } else {
                sky::halo_strength(sun.y, &weather.clouds)
            },
            weather.icing.clamp(0.0, 1.0) as f32,
        ];
        let target = sky::target_exposure(sun.y, coverage, weather.visibility_m as f32, cockpit);
        let adapted = match self.adapted_ev {
            Some(current) => sky::adapt_exposure(current, target, dt),
            None => target,
        };
        self.adapted_ev = Some(adapted);
        camera_uniform.photo = [
            adapted + self.photo.exposure,
            self.photo.saturation,
            self.photo.contrast,
            self.photo.white_balance,
        ];
        // Dew: wet ground under a low sun, or a still clear morning
        // after a wet night. Drives droplet sparkle on grass.
        let low_sun = (1.0 - (sun.y / 0.35).clamp(0.0, 1.0)).max(0.0);
        // photo2.zw carries the surface size in pixels so screen
        // space effects (windshield rain, wiper arcs) scale with
        // resolution instead of assuming one.
        camera_uniform.photo2 = [
            self.photo.gamma,
            (self.wetness * low_sun).clamp(0.0, 1.0),
            self.config.width as f32,
            self.config.height as f32,
        ];
        camera_uniform.interact = [
            self.aircraft_origin.x as f32,
            self.aircraft_origin.z as f32,
            self.radius.max(2.0),
            1.0,
        ];
        camera_uniform.interact2 = [
            self.camera_velocity.x as f32,
            self.camera_velocity.z as f32,
            (speed / 25.0).clamp(0.0, 1.0),
            self.aircraft_origin.y as f32,
        ];
        // Clustered lights: every effect light, apron
        // floodlights and the airfield lamp field, culled per
        // frustum cluster in environment.rs. The eight uniform
        // slots stay filled for compatibility paths.
        let mut lights: Vec<environment::Light> = Vec::new();
        if let Some(effects) = &self.effects {
            lights = effects.all_lights(
                camera,
                self.aircraft_origin,
                self.aircraft_rotation,
                sun,
                cockpit,
                weather.simulation_seconds,
            );
            for (slot, light) in camera_uniform.spotlights.iter_mut().zip(&lights) {
                *slot = *light;
            }
        }
        apron_floodlights(
            &mut lights,
            camera.position,
            self.aircraft_origin,
            sun.y,
            speed,
        );
        let lamp_night = (1.0 - sky::daylight_factor(sun.y)).powf(1.2);
        if lamp_night > 0.02 {
            for (position, colour, range, intensity) in &self.airfield_lights {
                let relative = (*position - camera.position).as_vec3();
                if relative.length() > 4000.0 {
                    continue;
                }
                lights.push([
                    [relative.x, relative.y, relative.z, *range],
                    [0.0, -1.0, 0.0, 1.0],
                    [colour[0], colour[1], colour[2], intensity * lamp_night],
                    [1.0, 1.5, 1.0, 0.0],
                ]);
            }
        }
        camera_uniform.lights[0] =
            self.environment
                .upload_lights(&self.queue, &mut lights, matrix) as f32;
        camera_uniform.atmosphere = [1.0, coverage, 1.0, 1.0];
        let has_clouds = weather
            .clouds
            .iter()
            .flatten()
            .any(|layer| layer.coverage > 0.0);
        self.sky.prepare(&mut camera_uniform, has_clouds);
        let shadow_centre = {
            let ground_y = self
                .field
                .height_at(self.aircraft_origin.x, self.aircraft_origin.z);
            Vec3::new(
                (self.aircraft_origin.x - camera.position.x) as f32,
                (ground_y - camera.position.y) as f32,
                (self.aircraft_origin.z - camera.position.z) as f32,
            )
        };
        let height_above = self.aircraft_origin.y
            - self
                .field
                .height_at(self.aircraft_origin.x, self.aircraft_origin.z);
        self.shadow.prepare(
            &mut camera_uniform,
            shadow_centre,
            sun,
            height_above,
            coverage,
        );
        // Environment cubemap blend and mip count ride in the
        // unused w components of the GI probe fields.
        camera_uniform.gi_sky[3] = self.env.blend();
        camera_uniform.gi_ground[3] = (env::ENV_MIPS - 1) as f32;
        self.queue
            .write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&camera_uniform));
        if let Some(effects) = &mut self.effects {
            effects.update(
                &self.queue,
                camera,
                self.aircraft_origin,
                self.aircraft_rotation,
            );
        }
        placements::update(&mut self.placement_dynamics, camera.position, sun, weather);
        self.aero.update(
            &self.queue,
            &aero::AeroInputs {
                aircraft_origin: self.aircraft_origin,
                aircraft_rotation: self.aircraft_rotation,
                camera_position: camera.position,
                velocity: self.camera_velocity,
                radius: self.radius,
                height_above_ground: height_above,
                wetness: self.wetness,
                condensation: weather.condensation as f32,
                daylight: sky::daylight_factor(sun.y),
                time: weather.simulation_seconds,
            },
            dt,
        );
        let draws = if cockpit {
            &mut self.interior
        } else {
            &mut self.exterior
        };
        if self.ground_tracks_camera {
            self.ground.transform = Mat4::from_translation(Vec3::new(
                camera.position.x.round() as f32,
                0.0,
                camera.position.z.round() as f32,
            ));
        }
        for draw in draws
            .iter_mut()
            .chain(std::iter::once(&mut self.ground))
            .chain(self.terrain_draws.iter_mut())
            .chain(self.photos.iter_mut())
            .chain(self.runway.iter_mut())
            .chain(self.objects.iter_mut())
            .chain(self.placement_statics.iter_mut())
            .chain(self.placement_dynamics.iter_mut().map(|d| &mut d.draw))
        {
            let (origin, rotation) = if draw.uniform.settings[1] > 0.0 {
                (DVec3::ZERO, Mat4::IDENTITY)
            } else {
                (self.aircraft_origin, self.aircraft_rotation)
            };
            let model = rotation * draw.transform;
            let transform = Mat4::from_translation((origin - camera.position).as_vec3()) * model;
            draw.uniform.model = transform.to_cols_array_2d();
            draw.uniform.normal = model.inverse().transpose().to_cols_array_2d();
            self.queue
                .write_buffer(&draw.buffer, 0, bytemuck::bytes_of(&draw.uniform));
        }
        for dynamic in &mut self.dynamic {
            for (draw, node) in dynamic.draws.iter_mut().zip(&dynamic.nodes) {
                let (transform, normal) = dynamic::dynamic_uniform(
                    dynamic.origin,
                    dynamic.rotation,
                    *node,
                    camera.position,
                );
                draw.uniform.model = transform.to_cols_array_2d();
                draw.uniform.normal = normal.to_cols_array_2d();
                self.queue
                    .write_buffer(&draw.buffer, 0, bytemuck::bytes_of(&draw.uniform));
            }
        }
        let mut transparent: Vec<_> = draws.iter().filter(|d| d.visible && d.blended).collect();
        transparent.sort_by(|a, b| {
            let distance = |d: &Draw| {
                (self.aircraft_origin
                    + (self.aircraft_rotation * d.transform)
                        .transform_point3(d.centre)
                        .as_dvec3()
                    - camera.position)
                    .length_squared()
            };
            a.draw_order
                .cmp(&b.draw_order)
                .then_with(|| distance(b).total_cmp(&distance(a)))
        });
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut casters: Vec<&Draw> = Vec::new();
            if !cockpit {
                casters.extend(draws.iter());
            }
            casters.extend(self.objects.iter());
            casters.extend(self.placement_statics.iter());
            for dynamic in &self.dynamic {
                casters.extend(dynamic.draws.iter());
            }
            self.shadow.render_casters(
                &self.queue,
                &mut encoder,
                shadow_centre,
                &casters,
                &self.autogen,
                camera.position,
            );
            self.environment.dispatch(&mut encoder);
        }
        self.sky
            .march_clouds(&mut encoder, &self.camera_bind, has_clouds);
        // Screenshots render every face in one frame so a
        // two-frame capture still reflects the world.
        let faces = if screenshot.is_some() { 6 } else { 1 };
        for _ in 0..faces {
            // Dynamic environment cubemap: one face per frame at
            // the aircraft, sky and inline-marched clouds plus the
            // opaque world (terrain, runway, apron, buildings,
            // traffic), never the aircraft itself. Paint and glass
            // sample it next frame; six frames to a full refresh.
            {
                let probe_offset =
                    (self.aircraft_origin + DVec3::new(0.0, 2.0, 0.0) - camera.position).as_vec3();
                let (face, face_matrix) = self.env.next_face(probe_offset);
                let mut env_uniform = camera_uniform;
                env_uniform.view_projection = face_matrix.to_cols_array_2d();
                env_uniform.inverse_view_projection = face_matrix.inverse().to_cols_array_2d();
                env_uniform.sun[3] = (weather.origin_msl + self.aircraft_origin.y + 2.0) as f32;
                // No cube sampling inside the cube, no reduced cloud
                // target from the main camera, no cockpit veil, no
                // rainbow or halo optics, no windshield rain.
                env_uniform.gi_sky[3] = 0.0;
                env_uniform.temporal = [0.0; 4];
                env_uniform.world[3] = 0.0;
                env_uniform.effects[0] = 0.0;
                env_uniform.effects[2] = 0.0;
                env_uniform.lighting[2] = 0.0;
                self.queue.write_buffer(
                    &self.env_buffers[face],
                    0,
                    bytemuck::bytes_of(&env_uniform),
                );
                let mut env_pipelines: HashMap<usize, usize> = HashMap::new();
                let mut env_draws: Vec<&Draw> = Vec::new();
                // Photo tiles stay out: hundreds of draws for
                // ground detail a 128 pixel reflection cannot
                // resolve, and the ground plane covers the same
                // apron and fields at probe scale.
                env_draws.push(&self.ground);
                env_draws.extend(self.terrain_draws.iter());
                env_draws.extend(self.runway.iter());
                env_draws.extend(self.objects.iter());
                env_draws.extend(self.placement_statics.iter());
                for dynamic in &self.dynamic {
                    env_draws.extend(dynamic.draws.iter().filter(|d| d.visible && !d.blended));
                }
                for draw in &env_draws {
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        env_pipelines.entry(draw.pipeline)
                    {
                        let variant = self.uploader.env_pipeline(&self.device, draw.pipeline)?;
                        entry.insert(variant);
                    }
                }
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("environment face"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: self.env.face_view(face),
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: self.env.depth_view(),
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
                    pass.set_bind_group(0, &self.env_binds[face], &[]);
                    self.sky.draw_env(&mut pass);
                    pass.set_bind_group(2, self.sky.cloud_bind(), &[]);
                    for draw in env_draws {
                        if !draw.visible || draw.count == 0 {
                            continue;
                        }
                        pass.set_pipeline(&self.uploader.pipelines[env_pipelines[&draw.pipeline]]);
                        pass.set_bind_group(1, &draw.bind, &[]);
                        pass.set_vertex_buffer(0, draw.vertices.slice(..));
                        pass.set_index_buffer(draw.indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..draw.count, 0, 0..1);
                    }
                }
                self.env.finish_face(&self.device, &mut encoder, face);
            }
            if faces > 1 {
                // Screenshot captures refresh every face in one
                // frame. Submit and wait per face so a software
                // rasterizer does not hold six scene renders of
                // command state in memory at once.
                let done = std::mem::replace(
                    &mut encoder,
                    self.device.create_command_encoder(&Default::default()),
                );
                self.queue.submit([done.finish()]);
                let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("aircraft scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: self
                        .multisampled_color
                        .as_ref()
                        .unwrap_or_else(|| self.post.scene_view()),
                    resolve_target: self
                        .multisampled_color
                        .as_ref()
                        .map(|_| self.post.scene_view()),
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.56,
                            g: 0.56,
                            b: 0.56,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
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
            pass.set_bind_group(0, &self.camera_bind, &[]);
            self.sky.draw(&mut pass, has_clouds);
            pass.set_bind_group(2, self.sky.cloud_bind(), &[]);
            let draw_one = |pass: &mut wgpu::RenderPass<'_>, draw: &Draw| {
                pass.set_pipeline(&self.uploader.pipelines[draw.pipeline]);
                pass.set_bind_group(1, &draw.bind, &[]);
                pass.set_vertex_buffer(0, draw.vertices.slice(..));
                pass.set_index_buffer(draw.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..draw.count, 0, 0..1);
            };
            draw_one(&mut pass, &self.ground);
            for draw in &self.terrain_draws {
                draw_one(&mut pass, draw);
            }
            for draw in &self.photos {
                draw_one(&mut pass, draw);
            }
            for draw in &self.runway {
                draw_one(&mut pass, draw);
            }
            for draw in &self.objects {
                draw_one(&mut pass, draw);
            }
            for draw in &self.placement_statics {
                draw_one(&mut pass, draw);
            }
            self.autogen.draw(&self.queue, &mut pass, camera.position);
            let height_above_ground =
                camera.position.y - self.field.height_at(camera.position.x, camera.position.z);
            self.trees.draw(
                &self.queue,
                &mut pass,
                camera.position,
                height_above_ground,
                &self.field,
                weather.season,
            );
            self.grass.draw(
                &self.queue,
                &mut pass,
                camera.position,
                height_above_ground,
                &self.field,
            );
            // Trees and grass bind the ground field at group 2; the
            // aircraft material expects the cloud target there.
            pass.set_bind_group(2, self.sky.cloud_bind(), &[]);
            for draw in draws.iter().filter(|d| d.visible && !d.blended) {
                draw_one(&mut pass, draw);
            }
            for dynamic in &self.dynamic {
                for draw in dynamic.draws.iter().filter(|d| d.visible && !d.blended) {
                    draw_one(&mut pass, draw);
                }
            }
            for draw in transparent {
                draw_one(&mut pass, draw);
            }
            let mut dynamic_transparent: Vec<_> = self
                .dynamic
                .iter()
                .flat_map(|dynamic| {
                    dynamic
                        .draws
                        .iter()
                        .filter(|d| d.visible && d.blended)
                        .map(move |draw| (dynamic.origin, draw))
                })
                .collect();
            dynamic_transparent.sort_by(|a, b| {
                (b.0 - camera.position)
                    .length_squared()
                    .total_cmp(&(a.0 - camera.position).length_squared())
            });
            for (_, draw) in dynamic_transparent {
                draw_one(&mut pass, draw);
            }
            for dynamic in &self.placement_dynamics {
                if dynamic.draw.visible {
                    draw_one(&mut pass, &dynamic.draw);
                }
            }
            if let Some(effects) = &self.effects {
                effects.draw(&mut pass, weather.simulation_seconds, cockpit);
            }
            if !cockpit {
                pass.set_bind_group(0, &self.camera_bind, &[]);
                self.aero.draw(&mut pass);
            }
        }
        self.post.draw(
            &self.device,
            &self.queue,
            &mut encoder,
            &self.camera_bind,
            &view,
            &self.depth,
            self.config.width,
            self.config.height,
        );
        self.scene_overlay.draw(&mut encoder, &view);
        let capture = if screenshot.is_some() {
            anyhow::ensure!(
                self.config.usage.contains(wgpu::TextureUsages::COPY_SRC),
                "surface does not support screenshots"
            );
            let stride =
                (self.config.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("screenshot"),
                size: u64::from(stride) * u64::from(self.config.height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &frame.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(stride),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: self.config.width,
                    height: self.config.height,
                    depth_or_array_layers: 1,
                },
            );
            Some((buffer, stride))
        } else {
            None
        };
        self.queue.submit([encoder.finish()]);
        if let Some((buffer, stride)) = capture {
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send(result);
                });
            self.device.poll(wgpu::PollType::wait_indefinitely())?;
            receiver.recv()??;
            let mapped = buffer.slice(..).get_mapped_range()?;
            let mut pixels: Vec<_> = mapped
                .chunks_exact(stride as usize)
                .flat_map(|row| row[..self.config.width as usize * 4].iter().copied())
                .collect();
            if matches!(
                self.config.format,
                wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
            ) {
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            } else {
                anyhow::ensure!(
                    matches!(
                        self.config.format,
                        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
                    ),
                    "unsupported screenshot surface format"
                );
            }
            if let Some(path) = screenshot {
                image::save_buffer(
                    path,
                    &pixels,
                    self.config.width,
                    self.config.height,
                    image::ColorType::Rgba8,
                )?;
            }
        }
        self.queue.present(frame);
        Ok(true)
    }
}

fn depth_target(
    device: &wgpu::Device,
    config: &wgpu::SurfaceConfiguration,
    sample_count: u32,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width: config.width,
                height: config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            // SSAO in the post pass samples the scene depth.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn color_target(
    device: &wgpu::Device,
    config: &wgpu::SurfaceConfiguration,
    sample_count: u32,
) -> Option<wgpu::TextureView> {
    if sample_count == 1 {
        return None;
    }
    Some(
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("multisampled hdr scene"),
                size: wgpu::Extent3d {
                    width: config.width,
                    height: config.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: post::SCENE_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default()),
    )
}
fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &texture::Texture,
) -> Result<wgpu::Texture> {
    upload_texture_with_color_space(device, queue, image, true)
}

fn upload_texture_with_color_space(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &texture::Texture,
    srgb: bool,
) -> Result<wgpu::Texture> {
    let format = texture_format(image.format, srgb);
    let base = image.mips.first().context("texture has no mips")?;
    anyhow::ensure!(
        base.width <= device.limits().max_texture_dimension_2d
            && base.height <= device.limits().max_texture_dimension_2d,
        "texture exceeds GPU dimension limit"
    );
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: base.width,
            height: base.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: image.mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let (bw, bh) = format.block_dimensions();
    let block = format
        .block_copy_size(None)
        .context("texture has no copy layout")?;
    for (level, mip) in image.mips.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &mip.data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(mip.width.div_ceil(bw) * block),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: mip.width.next_multiple_of(bw),
                height: mip.height.next_multiple_of(bh),
                depth_or_array_layers: 1,
            },
        );
    }
    Ok(texture)
}

#[cfg(test)]
mod runway_tests {
    use super::*;

    #[test]
    fn apron_triangles_are_oriented_upward_and_degenerates_skipped() {
        let apron = Apron {
            vertices: vec![DVec3::ZERO, DVec3::X, DVec3::Z],
            indices: vec![0, 1, 2, 0, 2, 1, 0, 0, 1],
        };
        let (vertices, indices) = apron_mesh(&[apron]);
        assert_eq!(vertices.len(), 3);
        assert_eq!(indices, [0, 2, 1, 0, 2, 1]);
    }

    #[test]
    fn taxiway_mesh_preserves_width_and_centerline_flags() {
        let segment = Taxiway {
            start: DVec3::ZERO,
            end: DVec3::Z * 100.0,
            width: 20.0,
            centerline: true,
        };
        let (vertices, indices) = taxiway_mesh(&[segment], false);
        assert_eq!(vertices.len(), 4);
        assert_eq!(indices.len(), 6);
        assert_eq!(
            (vertices[0].position[0] - vertices[3].position[0]).abs(),
            20.0
        );
        assert!(taxiway_mesh(&[segment], true).1.len() > 6);
        assert!(
            taxiway_mesh(
                &[Taxiway {
                    centerline: false,
                    ..segment
                }],
                true
            )
            .1
            .is_empty()
        );
        assert!(
            taxiway_mesh(
                &[Taxiway {
                    end: DVec3::ZERO,
                    ..segment
                }],
                false
            )
            .1
            .is_empty()
        );
    }

    #[test]
    fn runway_surface_and_markings_have_valid_triangles() {
        for marked in [false, true] {
            let (vertices, indices) = runway_mesh(marked, 2000.0, 45.0);
            assert!(!vertices.is_empty());
            assert_eq!(indices.len() % 3, 0);
            assert!(indices.iter().all(|&i| (i as usize) < vertices.len()));
            assert!(
                vertices
                    .iter()
                    .all(|v| v.position.iter().all(|x| x.is_finite()))
            );
        }
    }

    #[test]
    fn twilight_curve_and_apron_floodlights_stay_in_bounds() {
        // Sunset, civil end, nautical night, morning.
        assert!((sky::daylight_factor(0.0) - 0.48).abs() < 0.03);
        assert!(sky::daylight_factor(-0.105) < 0.05);
        assert_eq!(sky::daylight_factor(-0.21), 0.0);
        assert!(sky::daylight_factor(0.15) > 0.99);
        let mut slots: Vec<environment::Light> = Vec::new();
        apron_floodlights(
            &mut slots,
            DVec3::ZERO,
            DVec3::new(0.0, 3.0, 0.0),
            -0.3,
            0.0,
        );
        assert_eq!(slots.iter().filter(|slot| slot[2][3] > 0.0).count(), 3);
        // Day, taxi speed and altitude all switch the pools off.
        for (sun_y, speed, height) in [(0.5, 0.0, 3.0), (-0.3, 9.0, 3.0), (-0.3, 0.0, 80.0)] {
            let mut slots: Vec<environment::Light> = Vec::new();
            apron_floodlights(
                &mut slots,
                DVec3::ZERO,
                DVec3::new(0.0, height, 0.0),
                sun_y,
                speed,
            );
            assert!(slots.iter().all(|slot| slot[2][3] == 0.0));
        }
    }

    #[test]
    fn camera_velocity_and_wetness_follow_motion_and_rain() {
        let start = Some((DVec3::ZERO, 10.0));
        let moving = camera_velocity(start, DVec3::new(0.0, 0.0, 30.0), 10.5, DVec3::ZERO);
        assert!((moving.z - 27.0).abs() < 0.01, "{moving:?}");
        // Teleport and paused time read as no motion.
        assert_eq!(
            camera_velocity(start, DVec3::new(5000.0, 0.0, 0.0), 10.5, moving),
            DVec3::ZERO
        );
        assert_eq!(
            camera_velocity(start, DVec3::ZERO, 10.0, moving),
            DVec3::ZERO
        );
        assert_eq!(
            camera_velocity(None, DVec3::ZERO, 10.0, moving),
            DVec3::ZERO
        );
        // Soaks in heavy rain, dries slowly, ignores bad dt.
        assert!((update_wetness(0.0, 1.0, 1.0) - 0.05).abs() < 0.001);
        assert_eq!(update_wetness(0.99, 1.0, 1.0), 1.0);
        assert!((update_wetness(1.0, 0.0, 1.0) - (1.0 - 1.0 / 240.0)).abs() < 0.001);
        assert_eq!(update_wetness(0.5, 1.0, 0.0), 0.5);
    }
}
