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
    pub previous_view_projection: [[f32; 4]; 4],
    pub previous_world: [f32; 4],
    pub temporal: [f32; 4],
    pub moon: [f32; 4],
    /// Apparent drop velocity (east, up, north) m/s and wetness 0..1.
    pub rain: [f32; 4],
    /// Camera ground position (east, north, height) and wind speed.
    pub ground: [f32; 4],
    pub spotlights: [[[f32; 4]; 4]; 8],
    /// Exposure stops, saturation, contrast, white balance.
    pub photo: [f32; 4],
    /// Gamma trim, dew 0..1, unused, unused.
    pub photo2: [f32; 4],
    /// Aircraft world east/north, interaction radius, strength.
    pub interact: [f32; 4],
    /// Aircraft velocity east/north, wash strength, height above ground.
    pub interact2: [f32; 4],
    /// Per-layer cloud style: density, edge width, detail and
    /// brightness multipliers, all 1 for built-in clouds.
    pub cloud_style: [[f32; 4]; 3],
    /// Wiper mode 0..3, rain repellent 0..1, condensation 0..1,
    /// HDR pipeline flag (scene shaders skip their own grade).
    pub rain2: [f32; 4],
    /// Sky hemisphere irradiance from the CPU probe, rgb.
    pub gi_sky: [f32; 4],
    /// Ground-bounce hemisphere irradiance, rgb.
    pub gi_ground: [f32; 4],
    /// Sun shadow map view-projection, camera-relative space.
    pub shadow_view_projection: [[f32; 4]; 4],
    /// Shadow strength, texel size in metres, depth range, unused.
    pub shadow: [f32; 4],
    /// Rainbow strength, glass cloud-moisture deposit, halo
    /// strength, airframe icing, all 0..1. Filled by the renderer
    /// from weather and sun; see optics.wgsl and EFFECTS.md.
    pub effects: [f32; 4],
    /// Far shadow cascades (about 650 m and 2 km radii); the
    /// near cascade keeps shadow_view_projection above.
    pub shadow_cascades: [[[f32; 4]; 4]; 2],
    /// Per far cascade: texel metres, depth range, radius, strength.
    pub shadow_params: [[f32; 4]; 2],
    /// Atmosphere LUT valid flag, cloud coverage, turbidity,
    /// froxel fog strength.
    pub atmosphere: [f32; 4],
    /// Clustered light count, unused, unused, unused.
    pub lights: [f32; 4],
}

/// Hemispheric sky and ground irradiance for the ambient probe,
/// in the renderer's linear units where white paint in noon sun
/// sits near 1.0. Clear noon sky ambient averages the old flat
/// 0.35 but blue-weighted; ground bounce is warmer and dimmer.
/// Overcast collapses both toward grey diffuse, low sun dims and
/// cools the sky term, night falls to near zero so the existing
/// night ambient floors carry it. This is an analytic stand-in
/// for integrating the sky; when atmosphere LUTs land, the probe
/// should sample the sky-view LUT instead.
pub fn sky_irradiance(sun_y: f32, coverage: f32, visibility_m: f32) -> ([f32; 4], [f32; 4]) {
    let daylight = daylight_factor(sun_y);
    let cover = coverage.clamp(0.0, 1.0);
    // Haze whitens the sky dome and lifts ambient a little.
    let haze = (1.0 - (visibility_m / 40_000.0).clamp(0.0, 1.0)) * 0.5;
    let clear_sky = [0.085, 0.125, 0.21];
    let overcast_sky = [0.30, 0.32, 0.36];
    let mut sky = [0.0; 4];
    for i in 0..3 {
        let base = clear_sky[i] + (overcast_sky[i] - clear_sky[i]) * cover;
        sky[i] = base * daylight * (1.0 + haze * 0.3);
    }
    // Low sun: the dome cools and dims faster than the daylight
    // curve, the warm part is near the horizon where a hemisphere
    // probe cannot put it.
    let low = (1.0 - (sun_y / 0.35).clamp(0.0, 1.0)).max(0.0);
    sky[0] *= 1.0 - 0.25 * low;
    sky[1] *= 1.0 - 0.35 * low;
    sky[2] *= 1.0 - 0.30 * low;
    let ground_albedo = [0.15, 0.13, 0.10];
    let mut ground = [0.0; 4];
    for i in 0..3 {
        // Bounce is sun and sky light off the surface below,
        // greyed by overcast like the sky term.
        let tint = ground_albedo[i] + (0.16 - ground_albedo[i]) * cover;
        ground[i] = tint * daylight * (0.75 + 0.25 * cover);
    }
    (sky, ground)
}

/// User photographic trims. Defaults are the calibrated look; the
/// hooks exist so a monitor calibration screen can drive them.
#[derive(Clone, Copy, Debug)]
pub struct PhotoSettings {
    pub exposure: f32,
    pub saturation: f32,
    pub contrast: f32,
    pub white_balance: f32,
    pub gamma: f32,
}

impl Default for PhotoSettings {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            saturation: 1.12,
            contrast: 1.0,
            white_balance: 0.0,
            gamma: 1.0,
        }
    }
}

/// Twilight light level shared with the shaders (grade.wgsl
/// daylight_factor): 1 in full day, about 0.48 at sunset, 0.03 at
/// the end of civil twilight, 0 by nautical night. Illuminance
/// falls a hundredfold across civil twilight, so the curve is
/// steep below the horizon and near the old one above it.
pub fn daylight_factor(sun_y: f32) -> f32 {
    let t = ((sun_y + 0.21) / 0.30).clamp(0.0, 1.0);
    let s = t * t * (3.0 - 2.0 * t);
    s.powf(2.8)
}

/// Metered exposure in stops for the scene, before the user offset.
/// Noon seats white paint just under clip; dusk and night open up
/// like an eye or a camera meter, bounded so night stays night.
/// Overcast opens a little, bright fog closes a little, and the
/// cockpit meters for the sky so the panel sits darker, the way a
/// head-mounted camera exposes.
pub fn target_exposure(sun_y: f32, coverage: f32, visibility_m: f32, cockpit: bool) -> f32 {
    let dusk = ((0.25 - sun_y) / 0.45).clamp(0.0, 1.0);
    let dusk = dusk * dusk * (3.0 - 2.0 * dusk);
    // Past twilight the meter stops opening: night stays night,
    // and only actual light sources lift anything out of black.
    let night = ((-0.04 - sun_y) / 0.20).clamp(0.0, 1.0);
    let night = night * night * (3.0 - 2.0 * night);
    // Bounded hard: deep night sits only 0.3 stops above noon.
    // The old +1.35/-0.85 pair left night half a stop brighter
    // than noon, lifting every ambient floor with it.
    let mut ev = 0.2 + 0.85 * dusk - 0.85 * night;
    ev += 0.25 * coverage.clamp(0.0, 1.0) * (1.0 - dusk);
    if visibility_m < 3000.0 {
        ev -= 0.3 * (1.0 - visibility_m.max(0.0) / 3000.0);
    }
    if cockpit {
        ev -= 0.3;
    }
    ev
}

/// Eye adaptation: fast when the scene brightens (exposure closing),
/// slow into darkness. Returns the new adapted exposure.
pub fn adapt_exposure(current: f32, target: f32, dt: f64) -> f32 {
    if !(0.0..=2.0).contains(&dt) || dt == 0.0 {
        return if dt == 0.0 { current } else { target };
    }
    let rate = if target < current { 1.4 } else { 0.4 };
    let blend = 1.0 - (-rate * dt).exp();
    current + (target - current) * blend as f32
}

/// Per-layer cloud style multipliers. Neutral by default; an
/// imported cloud config (see blackrack.rs) fills these from the
/// user's own install so their layer character carries over.
#[derive(Clone, Copy, Debug)]
pub struct CloudStyle {
    /// Layer thickness in metres; 0 derives it from the report.
    pub thickness_m: f32,
    pub density: f32,
    /// Edge turnover width multiplier; below 1 is harder edges.
    pub edge: f32,
    /// Detail noise scale and erosion strength multiplier.
    pub detail: f32,
    pub brightness: f32,
}

impl Default for CloudStyle {
    fn default() -> Self {
        Self {
            thickness_m: 0.0,
            density: 1.0,
            edge: 1.0,
            detail: 1.0,
            brightness: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CloudLayer {
    pub base_msl: f64,
    pub coverage: f64,
    /// Cumulonimbus or towering cumulus reported for this layer.
    pub convective: bool,
    pub style: CloudStyle,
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
    /// Wind the air moves with, east and north metres per second.
    pub wind: [f64; 2],
    /// Moon direction (east, up, north) and illuminated fraction.
    pub moon: [f32; 4],
    /// Season -1 winter to 1 summer at the aircraft latitude.
    pub season: f32,
    /// Wiper mode: 0 off, 1 intermittent, 2 low, 3 high.
    pub wiper: f64,
    /// Rain repellent coating 0..1: beading and fast runoff.
    pub repellent: f64,
    /// Interior condensation 0..1 from dewpoint spread.
    pub condensation: f64,
    /// Rainbow override 0..1, negative for automatic from sun and
    /// precipitation.
    pub rainbow: f64,
    /// Halo override 0..1, negative for automatic from high cloud.
    pub halo: f64,
    /// Airframe icing 0..1 from the simulation icing model.
    pub icing: f64,
}

/// Season factor for vegetation colour: -1 midwinter, 1 midsummer,
/// flipped in the southern hemisphere and muted in the tropics.
pub fn season(month: u8, latitude: f64) -> f32 {
    let annual = -(((f64::from(month) - 0.5) / 12.0) * std::f64::consts::TAU).cos();
    let hemisphere = if latitude < 0.0 { -1.0 } else { 1.0 };
    (annual * hemisphere * (latitude.abs() / 30.0).clamp(0.15, 1.0)) as f32
}

/// Vertical extent for a reported layer. METAR gives only the base:
/// scattered and broken low layers are usually cumulus with real
/// towers, overcast is a deck, and high layers are cirrus, so only
/// the first group gets a thick slab for the tower field to fill.
fn layer_thickness(base_msl: f64, coverage: f64, convective: bool) -> f32 {
    if convective {
        // A convective cell towers kilometres above its base; the
        // anvil spreads in the top of the slab.
        return 4200.0;
    }
    if base_msl > 5500.0 {
        return 600.0;
    }
    let towering = ((0.98 - coverage) / 0.18).clamp(0.0, 1.0);
    let towering = towering * towering * (3.0 - 2.0 * towering);
    (650.0 + 750.0 * towering) as f32
}

/// Terminal fall speed of a raindrop, m/s.
pub(super) const DROP_FALL_SPEED: f32 = 9.0;

pub(super) fn uniform(
    camera: &crate::Camera,
    matrix: glam::Mat4,
    sun: glam::Vec3,
    panel_lights: bool,
    weather: Weather,
    cockpit: bool,
) -> CameraUniform {
    let coverage = weather
        .clouds
        .iter()
        .flatten()
        .map(|layer| layer.coverage)
        .fold(0.0, f64::max) as f32;
    let (gi_sky, gi_ground) = sky_irradiance(sun.y, coverage, weather.visibility_m as f32);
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
                        if layer.style.thickness_m > 0.0 {
                            layer.style.thickness_m
                        } else {
                            layer_thickness(
                                layer.base_msl,
                                layer.coverage.clamp(0.0, 1.0),
                                layer.convective,
                            )
                        },
                        layer.coverage.clamp(0.0, 1.0) as f32,
                        f32::from(layer.convective),
                    ]
                })
        }),
        world: [
            (camera.position.x - weather.cloud_offset[0]) as f32,
            (camera.position.z - weather.cloud_offset[1]) as f32,
            weather.simulation_seconds.rem_euclid(40960.0) as f32,
            f32::from(cockpit),
        ],
        previous_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
        previous_world: [0.0; 4],
        temporal: [0.0; 4],
        moon: weather.moon,
        rain: [
            weather.wind[0] as f32,
            -DROP_FALL_SPEED,
            weather.wind[1] as f32,
            weather.precipitation[0].clamp(0.0, 1.0) as f32,
        ],
        ground: [
            camera.position.x as f32,
            camera.position.z as f32,
            camera.position.y as f32,
            (weather.wind[0].powi(2) + weather.wind[1].powi(2)).sqrt() as f32,
        ],
        spotlights: [[[0.0; 4]; 4]; 8],
        photo: [-0.1, 1.12, 1.0, 0.0],
        photo2: [1.0, 0.0, 0.0, 0.0],
        interact: [0.0; 4],
        interact2: [0.0; 4],
        cloud_style: weather.clouds.map(|layer| {
            layer.map_or([1.0; 4], |layer| {
                [
                    layer.style.density,
                    layer.style.edge,
                    layer.style.detail,
                    layer.style.brightness,
                ]
            })
        }),
        rain2: [
            weather.wiper.clamp(0.0, 3.0) as f32,
            weather.repellent.clamp(0.0, 1.0) as f32,
            weather.condensation.clamp(0.0, 1.0) as f32,
            1.0,
        ],
        gi_sky,
        gi_ground,
        shadow_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
        shadow: [0.0; 4],
        effects: [0.0, 0.0, 0.0, weather.icing.clamp(0.0, 1.0) as f32],
        shadow_cascades: [glam::Mat4::IDENTITY.to_cols_array_2d(); 2],
        shadow_params: [[0.0; 4]; 2],
        atmosphere: [0.0, coverage, 1.0, 1.0],
        lights: [0.0; 4],
    }
}

/// How deep in cloud the camera is, 0 clear to 1 convective core.
/// Same layer depths as esp-sim weather::in_cloud, so what wets
/// the glass is what the flight model feels.
pub fn in_cloud_density(altitude_msl: f64, clouds: &[Option<CloudLayer>; 3]) -> f32 {
    let mut density = 0.0_f64;
    for layer in clouds.iter().flatten() {
        let thickness = if layer.style.thickness_m > 0.0 {
            f64::from(layer.style.thickness_m)
        } else {
            f64::from(layer_thickness(
                layer.base_msl,
                layer.coverage.clamp(0.0, 1.0),
                layer.convective,
            ))
        };
        if (layer.base_msl..=layer.base_msl + thickness).contains(&altitude_msl) {
            let cover = layer.coverage.clamp(0.0, 1.0);
            density = density.max(if layer.convective {
                cover.max(0.9)
            } else {
                cover
            });
        }
    }
    density as f32
}

/// Glass moisture deposit: cloud and fog wet the windshield even
/// with no rain falling, and the slipstream strips it after exit.
/// Deposit is fast in cloud, clearing scales with airspeed, and
/// parked in fog it slowly beads up again.
pub fn update_glass_moisture(current: f32, density: f32, speed_mps: f32, dt: f64) -> f32 {
    if !(0.0..=2.0).contains(&dt) || dt == 0.0 {
        return current.clamp(0.0, 1.0);
    }
    let density = density.clamp(0.0, 1.0);
    let deposit = density * (0.25 + speed_mps.max(0.0) / 60.0).min(1.5);
    // In cloud, impingement beats the slipstream: the faster
    // you fly through it, the wetter the glass gets. Clearing
    // only wins once the cloud is behind you.
    let clearing = (0.02 + speed_mps.max(0.0) / 45.0) * (1.0 - density * 0.92);
    let rate = deposit * 0.35 - clearing * current;
    (current + rate * dt as f32).clamp(0.0, 1.0)
}

/// Automatic rainbow strength. The bow needs sun behind the
/// observer and rain ahead: sun elevation under 42 degrees or
/// the primary cone is under the horizon, rain falling or a
/// shower just passed (wet ground with clearing sky), and it
/// fades as the sun climbs and the arc sinks.
pub fn rainbow_strength(sun_y: f32, rain: f64, wetness: f32, coverage: f32) -> f32 {
    if sun_y <= 0.005 || sun_y >= 0.67 {
        return 0.0;
    }
    let shower = (rain.clamp(0.0, 1.0) as f32).max(wetness.clamp(0.0, 1.0) * 0.55);
    if shower < 0.03 {
        return 0.0;
    }
    let elevation = 1.0 - (sun_y / 0.67).powi(2);
    // Solid overcast means no direct sun to refract.
    let sunlit = 1.0 - 0.85 * coverage.clamp(0.0, 1.0);
    (shower * elevation * sunlit).clamp(0.0, 1.0)
}

/// Automatic halo strength from high ice cloud: cirrus coverage
/// with the sun up. Thin cover halos best; solid deck hides it.
pub fn halo_strength(sun_y: f32, clouds: &[Option<CloudLayer>; 3]) -> f32 {
    if sun_y <= 0.0 {
        return 0.0;
    }
    let mut strength = 0.0_f32;
    for layer in clouds.iter().flatten() {
        if layer.base_msl > 5500.0 {
            let cover = layer.coverage.clamp(0.0, 1.0) as f32;
            strength = strength.max(cover * (1.0 - 0.55 * cover));
        }
    }
    strength
}

/// Wiper sweep position 0 parked to 1 full travel, and whether
/// the blade is moving. Mirrors wiper_sweep in precipitation.wgsl
/// so native model wiper animations driven from here stay in
/// sync with the clearing arc. Mode 0 off, 1 intermittent,
/// 2 low, 3 high.
pub fn wiper_sweep(time: f64, mode: f64) -> (f64, bool) {
    if mode < 0.5 {
        return (0.0, false);
    }
    let (period, duty) = if mode < 1.5 {
        (7.0, 0.20)
    } else if mode > 2.5 {
        (0.9, 1.0)
    } else {
        (1.6, 1.0)
    };
    let phase = (time / period + 0.31).rem_euclid(1.0);
    if phase > duty {
        return (0.0, false);
    }
    let swing = phase / duty;
    let triangle = 1.0 - (swing * 2.0 - 1.0).abs();
    (triangle * triangle * (3.0 - 2.0 * triangle), true)
}

struct CloudTarget {
    colour: wgpu::TextureView,
    distance: wgpu::TextureView,
    bind: wgpu::BindGroup,
}

/// What the previous marched frame looked like, for temporal
/// reprojection and for deciding when history no longer applies.
#[derive(Clone, Copy)]
struct PreviousFrame {
    view_projection: [[f32; 4]; 4],
    // Cloud-space camera position: world x, world z, altitude.
    position: [f32; 3],
    sun: [f32; 3],
    clouds: [[f32; 4]; 3],
    seconds: f32,
}

fn history_compatible(previous: &PreviousFrame, uniform: &CameraUniform) -> bool {
    let moved = (uniform.world[0] - previous.position[0]).powi(2)
        + (uniform.world[1] - previous.position[1]).powi(2)
        + (uniform.sun[3] - previous.position[2]).powi(2);
    if moved > 3000.0_f32.powi(2) {
        return false;
    }
    let sun_dot = (uniform.sun[0] * previous.sun[0]
        + uniform.sun[1] * previous.sun[1]
        + uniform.sun[2] * previous.sun[2])
        / (uniform.sun[..3].iter().map(|c| c * c).sum::<f32>().sqrt()
            * previous.sun.iter().map(|c| c * c).sum::<f32>().sqrt());
    if sun_dot < 0.998 || sun_dot.is_nan() {
        return false;
    }
    // Layer changes are discrete weather updates, not motion.
    for (layer, before) in uniform.clouds.iter().zip(&previous.clouds) {
        if (layer[0] - before[0]).abs() > 60.0
            || (layer[1] - before[1]).abs() > 60.0
            || (layer[2] - before[2]).abs() > 0.08
        {
            return false;
        }
    }
    // Simulation time wraps at 40960 s in the uniform.
    let mut elapsed = uniform.world[2] - previous.seconds;
    if elapsed < -20480.0 {
        elapsed += 40960.0;
    }
    (0.0..=2.0).contains(&elapsed)
}

fn halton(mut index: u32, base: u32) -> f32 {
    let mut result = 0.0;
    let mut fraction = 1.0;
    while index > 0 {
        fraction /= base as f32;
        result += fraction * (index % base) as f32;
        index /= base;
    }
    result
}

/// Sky background: atmosphere at full resolution, clouds either marched
/// inline (divisor 1) or into reduced-resolution targets that the
/// composite entry point upsamples. The two targets ping-pong so each
/// march can reproject and blend the previous frame (temporal
/// accumulation over a per-frame sub-texel jitter). The sky is drawn
/// first and scene geometry overwrites it, so no scene depth is
/// involved either way.
pub(super) struct Sky {
    direct: RenderPipeline,
    direct_env: RenderPipeline,
    march: RenderPipeline,
    composite: RenderPipeline,
    cloud_layout: wgpu::BindGroupLayout,
    divisor: u32,
    // Ping-pong colour/distance targets; absent at full resolution.
    clouds: Option<[CloudTarget; 2]>,
    current: usize,
    cloud_size: (u32, u32),
    previous: Option<PreviousFrame>,
    frame: u32,
    // 1x1 stand-in so geometry pipelines can always bind group 2.
    dummy_bind: wgpu::BindGroup,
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
        // Environment cubemap faces render single-sampled with
        // the direct path, which marches clouds inline along
        // the face ray instead of sampling the main camera's
        // reduced cloud target.
        let direct_env = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sky env"),
            layout: Some(&direct_layout),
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
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let composite = scene_pipeline("sky composite", "fs_composite", &composite_layout);
        let march = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cloud march"),
            layout: Some(&composite_layout),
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
        let dummy = |label, format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let dummy_colour = dummy("cloud dummy colour", TextureFormat::Rgba16Float);
        let dummy_distance = dummy("cloud dummy distance", TextureFormat::R16Float);
        let dummy_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cloud dummy"),
            layout: &cloud_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&dummy_colour),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&dummy_distance),
                },
            ],
        });
        let mut sky = Self {
            direct,
            direct_env,
            march,
            composite,
            cloud_layout,
            divisor: match divisor {
                1 | 4 => divisor,
                _ => 2,
            },
            clouds: None,
            current: 0,
            cloud_size: (1, 1),
            previous: None,
            frame: 0,
            dummy_bind,
        };
        sky.resize(device, width, height);
        sky
    }

    pub(super) fn cloud_layout(&self) -> &wgpu::BindGroupLayout {
        &self.cloud_layout
    }

    pub(super) fn camera_layout(&self) -> wgpu::BindGroupLayout {
        self.direct.get_bind_group_layout(0)
    }

    pub(super) fn resize(&mut self, device: &Device, width: u32, height: u32) {
        self.previous = None;
        self.frame = 0;
        self.current = 0;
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
        self.cloud_size = (size.width, size.height);
        let make_target = || {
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
            CloudTarget {
                colour,
                distance,
                bind,
            }
        };
        self.clouds = Some([make_target(), make_target()]);
    }

    /// Fill the temporal fields of this frame's uniform and advance
    /// the ping-pong. Call once per rendered frame, before uploading
    /// the uniform. History is dropped whenever reprojection would
    /// smear rather than accumulate: teleports, weather changes,
    /// sun jumps, clear frames and resizes.
    pub(super) fn prepare(&mut self, uniform: &mut CameraUniform, has_clouds: bool) {
        uniform.previous_view_projection = glam::Mat4::IDENTITY.to_cols_array_2d();
        uniform.previous_world = [0.0; 4];
        uniform.temporal = [0.0; 4];
        if self.divisor == 1 || !has_clouds || self.clouds.is_none() {
            self.previous = None;
            return;
        }
        uniform.temporal[3] = self.divisor as f32;
        // Sub-texel Halton jitter, plus/minus 0.3 texel at half
        // resolution and 0.225 at quarter: wider measured worse
        // against the full-resolution march at both, because the
        // accumulation box-filters the texel. Accumulation turns
        // it into edge supersampling instead of shimmer.
        let span = if self.divisor >= 4 { 0.9 } else { 1.2 };
        let index = self.frame % 8 + 1;
        uniform.temporal[0] = (halton(index, 2) - 0.5) * span / self.cloud_size.0 as f32;
        uniform.temporal[1] = (halton(index, 3) - 0.5) * span / self.cloud_size.1 as f32;
        if let Some(previous) = &self.previous {
            self.current = 1 - self.current;
            if history_compatible(previous, uniform) {
                uniform.previous_view_projection = previous.view_projection;
                uniform.previous_world = [
                    previous.position[0],
                    previous.position[1],
                    previous.position[2],
                    0.0,
                ];
                uniform.temporal[2] = 0.80;
            }
        }
        self.previous = Some(PreviousFrame {
            view_projection: uniform.view_projection,
            position: [uniform.world[0], uniform.world[1], uniform.sun[3]],
            sun: [uniform.sun[0], uniform.sun[1], uniform.sun[2]],
            clouds: uniform.clouds,
            seconds: uniform.world[2],
        });
        self.frame = self.frame.wrapping_add(1);
    }

    /// Bind group for the cloud target marched this frame, for
    /// geometry sampling; a dummy when clouds march inline.
    pub(super) fn cloud_bind(&self) -> &wgpu::BindGroup {
        match &self.clouds {
            Some(targets) => &targets[self.current].bind,
            None => &self.dummy_bind,
        }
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
        let Some(targets) = &self.clouds else {
            return;
        };
        if !has_clouds {
            return;
        }
        let target = &targets[self.current];
        let history = &targets[1 - self.current];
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
            color_attachments: &[attachment(&target.colour), attachment(&target.distance)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.march);
        pass.set_bind_group(0, camera_bind, &[]);
        pass.set_bind_group(1, &history.bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Draw sky and inline-marched clouds into an environment
    /// cubemap face. The caller has bound group 0.
    pub(super) fn draw_env(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.direct_env);
        pass.draw(0..3, 0..1);
    }

    /// Draw the sky into the scene pass. The caller has bound group 0.
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, has_clouds: bool) {
        match (&self.clouds, has_clouds) {
            (Some(targets), true) => {
                pass.set_pipeline(&self.composite);
                pass.set_bind_group(1, &targets[self.current].bind, &[]);
            }
            _ => pass.set_pipeline(&self.direct),
        }
        pass.draw(0..3, 0..1);
    }
}
