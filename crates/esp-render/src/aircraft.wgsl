struct Camera {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    sun: vec4<f32>,
    lighting: vec4<f32>,
    clouds: array<vec4<f32>, 3>,
    world: vec4<f32>,
    previous_view_projection: mat4x4<f32>,
    previous_world: vec4<f32>,
    temporal: vec4<f32>,
    moon: vec4<f32>,
    rain: vec4<f32>,
    ground: vec4<f32>,
    spotlights: array<mat4x4<f32>, 8>,
    photo: vec4<f32>,
    photo2: vec4<f32>,
    interact: vec4<f32>,
    interact2: vec4<f32>,
    cloud_style: array<vec4<f32>, 3>,
    rain2: vec4<f32>,
    gi_sky: vec4<f32>,
    gi_ground: vec4<f32>,
    shadow_view_projection: mat4x4<f32>,
    shadow: vec4<f32>,
    effects: vec4<f32>,
    shadow_cascades: array<mat4x4<f32>, 2>,
    shadow_params: array<vec4<f32>, 2>,
    atmosphere: vec4<f32>,
    lights: vec4<f32>,
}
struct Draw {
    model: mat4x4<f32>,
    normal: mat4x4<f32>,
    diffuse: vec4<f32>,
    settings: vec4<f32>,
    pbr: vec4<f32>,
    normal_settings: vec4<f32>,
    specular: vec4<f32>,
    surface: vec4<f32>,
    surface2: vec4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
// Sun shadow map and dynamic environment cubemap, bound with
// the camera. shadow.wgsl declares the shadow pair; the cube
// is declared here where env_colour samples it.
@group(0) @binding(10) var env_cube: texture_cube<f32>;
@group(0) @binding(11) var env_sampler: sampler;
@group(1) @binding(0) var<uniform> draw: Draw;
@group(1) @binding(1) var diffuse_texture: texture_2d<f32>;
@group(1) @binding(2) var texture_sampler: sampler;
@group(1) @binding(3) var metallic_texture: texture_2d<f32>;
@group(1) @binding(4) var normal_texture: texture_2d<f32>;
@group(1) @binding(5) var emissive_texture: texture_2d<f32>;
@group(1) @binding(6) var specular_texture: texture_2d<f32>;
@group(1) @binding(7) var detail_texture: texture_2d<f32>;
@group(1) @binding(8) var reflection_texture: texture_2d<f32>;
@group(1) @binding(9) var fresnel_texture: texture_2d<f32>;
// Reduced cloud target marched this frame, sampled instead of
// marching per geometry pixel when camera.temporal.w says it exists.
@group(2) @binding(0) var cloud_colour: texture_2d<f32>;
@group(2) @binding(1) var cloud_distance: texture_2d<f32>;
struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) camera_relative_position: vec3<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) color: vec4<f32>,
}
// Night hemisphere ambient: faint blue sky from above, warm city
// bounce from below. Enough to read a fuselage silhouette against
// the apron, far too little to look lit. Apron floodlights and
// the aircraft's own lights do the actual lighting at night.
fn night_ambient(n: vec3<f32>, daylight: f32) -> vec3<f32> {
    let up = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
    return mix(vec3(0.004, 0.003, 0.002), vec3(0.010, 0.013, 0.020), up)
        * (1.0 - daylight);
}

fn weather_fog(lit: vec3<f32>, position: vec3<f32>, screen: vec2<f32>) -> vec3<f32> {
    return froxel_fog(lit, position, screen);
}
fn weather_volume(lit: vec3<f32>, position: vec3<f32>, screen: vec2<f32>) -> vec3<f32> {
    let distance = length(position);
    // The march fades the nearest 60 m, so cloud in front of cockpit
    // and near-wing geometry is negligible; skip it entirely.
    if distance < 25.0 { return lit; }
    if camera.temporal.w > 0.5 && distance > 1200.0 {
        // Sample the reduced cloud target instead of marching again
        // per geometry pixel. Nearer surfaces keep the inline march:
        // inside-cloud terrain within a kilometre is where the stored
        // whole-ray alpha approximates worst, and it covers little
        // screen area in flight. The stored alpha covers the whole ray,
        // so gate it by how much of the cloud sits in front of this
        // surface: full when the mean cloud distance is well inside
        // the surface distance, none when the deck is behind it.
        let dims = vec2<f32>(textureDimensions(cloud_colour));
        let stored = upsampled_clouds(screen / (dims * camera.temporal.w));
        if stored.colour.a <= 0.001 { return lit; }
        // Where does this ray enter and leave the cloud slabs? That
        // geometry, not the mean distance alone, decides how much of
        // the stored alpha sits in front of the surface: none before
        // entry (a peak over a deck), all after exit (ground under a
        // deck), and an optical-depth share in between (terrain
        // inside cloud, where alpha saturates within a kilometre).
        let ray = position / distance;
        var entry = 40000.0;
        var exit = 0.0;
        for (var i = 0; i < 3; i += 1) {
            let layer = camera.clouds[i];
            if layer.z <= 0.0 || layer.y <= 0.0 { continue; }
            if abs(ray.y) < 0.001 {
                if camera.sun.w >= layer.x && camera.sun.w <= layer.x + layer.y {
                    entry = 0.0;
                    exit = 40000.0;
                }
                continue;
            }
            let a = (layer.x - camera.sun.w) / ray.y;
            let b = (layer.x + layer.y - camera.sun.w) / ray.y;
            let start = max(min(a, b), 0.0);
            let end = min(max(a, b), 40000.0);
            if end > start {
                entry = min(entry, start);
                exit = max(exit, end);
            }
        }
        if distance <= entry || exit <= entry { return lit; }
        let mean_distance = stored.distance * 40000.0;
        let scale = clamp(mean_distance - entry, 300.0, 6000.0);
        let share = (distance - entry) / min(exit - entry, 3.0 * scale);
        let alpha = 1.0 - pow(1.0 - stored.colour.a, pow(clamp(share, 0.0, 1.0), 2.0));
        return lit * (1.0 - alpha) + stored.colour.rgb * (alpha / stored.colour.a);
    }
    let ray = position / distance;
    let sun = normalize(camera.sun.xyz);
    var result = lit;
    for (var i = 0; i < 3; i += 1) {
        let index = select(2 - i, i, ray.y < 0.0);
        let cloud = cloud_layer(ray, sun, camera.clouds[index], index, min(distance, 40000.0)).colour;
        result = result * (1.0 - cloud.a) + cloud.rgb;
    }
    return result;
}
fn ground_noise(p: vec2<f32>) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    let s = f * f * (vec2(3.0) - 2.0 * f);
    let a = precipitation_hash(cell);
    let b = precipitation_hash(cell + vec2(1.0, 0.0));
    let c = precipitation_hash(cell + vec2(0.0, 1.0));
    let d = precipitation_hash(cell + vec2(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

// Procedural detail for flat ground surfaces, anchored to world
// coordinates so it stays planted as the camera moves. Terrain
// colour is flat per 234 m mesh cell and its texture repeats
// every 1200 m, so near an airport the ground reads as smooth
// plastic without this. Each octave fades out once the pixel
// footprint approaches its cell size, which keeps it from
// aliasing at grazing angles or from altitude. The mean is
// preserved: the noise is centred before it scales the colour.
fn ground_detail(colour: vec3<f32>, position: vec3<f32>, amplitude: f32) -> vec3<f32> {
    let world_xz = position.xz + camera.ground.xy;
    let footprint = length(fwidth(world_xz));
    var detail = 0.0;
    var weight = 0.0;
    let cells = array(2.3, 9.0, 36.0);
    let weights = array(0.45, 0.35, 0.20);
    for (var i = 0; i < 3; i += 1) {
        let fade = 1.0 - smoothstep(cells[i] * 0.30, cells[i] * 0.85, footprint);
        if fade <= 0.001 { continue; }
        let offset = vec2(f32(i) * 17.0, f32(i) * 29.0);
        detail += weights[i] * fade
            * (ground_noise(world_xz / cells[i] + offset) - 0.5) * 2.0;
        weight += weights[i] * fade;
    }
    if weight <= 0.001 { return colour; }
    let d = detail / weight;
    // Coarse octave also shifts the tint warm to cool, so large
    // patches read as soil and vegetation variation, not just
    // brightness noise.
    let coarse = (ground_noise(world_xz / 36.0 + vec2(34.0, 58.0)) - 0.5) * 2.0;
    return colour * (1.0 + amplitude * d)
        * vec3(1.0 + 0.04 * coarse, 1.0, 1.0 - 0.04 * coarse);
}

// Macro patch variation at field and valley scale. The 36 m
// octave in ground_detail stops far short of the scale at which
// real ground changes: fields, soil moisture and vegetation
// density vary over hundreds of metres, and without that the
// midground is one repeating wash to the horizon.
fn terrain_macro(colour: vec3<f32>, position: vec3<f32>) -> vec3<f32> {
    let world_xz = position.xz + camera.ground.xy;
    let footprint = length(fwidth(world_xz));
    var result = colour;
    let field = ground_noise(world_xz / 280.0 + vec2(71.0, 19.0));
    let valley = ground_noise(world_xz / 1400.0 + vec2(13.0, 97.0));
    let fade = 1.0 - smoothstep(60.0, 220.0, footprint);
    let patchiness = (field - 0.5) * 0.34 + (valley - 0.5) * 0.22;
    result *= 1.0 + patchiness * fade;
    // Warm dry patches against cool damp ones.
    let warm = (field - 0.5) * fade;
    result *= vec3(1.0 + 0.07 * warm, 1.0 + 0.02 * warm, 1.0 - 0.08 * warm);
    return result;
}

// Procedural detail normal for terrain: two noise-gradient
// octaves so low sun rakes across ground texture instead of
// lighting a smooth sheet. Footprint faded like the albedo
// detail, strongest near the camera where P3D detail maps and
// MSFS detail layers do their work.
fn terrain_detail_normal(n: vec3<f32>, position: vec3<f32>) -> vec3<f32> {
    let world_xz = position.xz + camera.ground.xy;
    let footprint = length(fwidth(world_xz));
    var gradient = vec2(0.0);
    let cells = array(3.0, 14.0);
    let strengths = array(0.16, 0.10);
    for (var i = 0; i < 2; i += 1) {
        let fade = 1.0 - smoothstep(cells[i] * 0.25, cells[i] * 0.8, footprint);
        if fade <= 0.001 { continue; }
        let p = world_xz / cells[i] + vec2(f32(i) * 31.0, f32(i) * 47.0);
        let e = 0.35;
        gradient += vec2(
            ground_noise(p + vec2(e, 0.0)) - ground_noise(p - vec2(e, 0.0)),
            ground_noise(p + vec2(0.0, e)) - ground_noise(p - vec2(0.0, e)),
        ) * strengths[i] * fade;
    }
    if length(gradient) < 0.001 { return n; }
    return normalize(n + vec3(-gradient.x, 0.0, -gradient.y));
}

// Environment reflection. The dynamic cubemap at the aircraft
// carries the real world: terminal, apron, runway, terrain,
// clouds and sky, mip-blurred by roughness. The analytic probe
// underneath it is the fallback before the cube is ready and
// keeps the tight sun lobe the 128 pixel cube cannot hold.
// camera.gi_sky.w is the cube blend, gi_ground.w the mip count.
fn env_colour(reflected: vec3<f32>, roughness: f32) -> vec3<f32> {
    let analytic = env_analytic(reflected, roughness);
    let blend = camera.gi_sky.w;
    if blend <= 0.001 {
        return analytic;
    }
    let mip = roughness * roughness * camera.gi_ground.w;
    let cube = textureSampleLevel(env_cube, env_sampler, reflected, mip).rgb;
    // Keep the analytic sun glint: at low roughness the cube sun
    // is a few texels wide and mip blur spreads it into haze.
    let sun = normalize(camera.sun.xyz);
    let mu = max(dot(reflected, sun), 0.0);
    let glint = vec3(1.0, 0.95, 0.88)
        * pow(mu, mix(900.0, 24.0, roughness))
        * mix(2.6, 0.35, roughness) * daylight_factor(camera.sun.y);
    return mix(analytic, cube + glint, blend);
}

fn env_analytic(reflected: vec3<f32>, roughness: f32) -> vec3<f32> {
    let daylight = daylight_factor(camera.sun.y);
    let up = clamp(reflected.y * 0.5 + 0.5, 0.0, 1.0);
    var colour = mix(camera.gi_ground.rgb, camera.gi_sky.rgb, pow(up, 1.6));
    colour = mix(colour, sky_lut_colour(reflected),
        exp(-abs(reflected.y) * 5.0) * 0.65);
    let sun = normalize(camera.sun.xyz);
    let mu = max(dot(reflected, sun), 0.0);
    let sharp = mix(900.0, 24.0, roughness);
    colour += vec3(1.0, 0.95, 0.88) * pow(mu, sharp)
        * mix(2.6, 0.35, roughness) * daylight;
    colour += vec3(1.0, 0.9, 0.78) * pow(mu, 6.0) * 0.10 * daylight;
    if camera.moon.w > 0.01 {
        let moon_mu = max(dot(reflected, normalize(camera.moon.xyz)), 0.0);
        colour += vec3(0.55, 0.65, 0.85) * pow(moon_mu, sharp)
            * camera.moon.w * night_factor(camera.sun.y) * 0.25;
    }
    let average = mix(camera.gi_ground.rgb, camera.gi_sky.rgb, 0.62);
    return mix(colour, average, roughness * roughness * 0.55);
}

fn ggx_specular(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>,
    roughness: f32, f0: vec3<f32>) -> vec3<f32> {
    let h = normalize(l + v);
    let nl = max(dot(n, l), 0.0);
    let nv = max(dot(n, v), 0.001);
    let nh = max(dot(n, h), 0.0);
    let vh = max(dot(v, h), 0.0);
    let rough = clamp(roughness, 0.045, 1.0);
    let a2 = pow(rough, 4.0);
    let d = a2 / max(3.14159265 * pow(nh * nh * (a2 - 1.0) + 1.0, 2.0), 0.000001);
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    let g = (nl / (nl * (1.0 - k) + k)) * (nv / (nv * (1.0 - k) + k));
    let f = f0 + (vec3(1.0) - f0) * pow(1.0 - vh, 5.0);
    return d * g * f / max(4.0 * nl * nv, 0.001);
}

fn surface_flag(bit: f32) -> bool {
    return fract(floor(draw.surface.w / bit) * 0.5) > 0.25;
}
fn map_uv(uv: vec2<f32>, flip_bit: f32) -> vec2<f32> {
    let flip = fract(floor(draw.surface2.z / flip_bit) * 0.5) > 0.25;
    return vec2(uv.x, select(uv.y, 1.0 - uv.y, flip));
}

// Concrete breakup for apron, taxiway and runway polygons: slab
// joints at authored airfield scale, expansion lines, tire wear
// and aggregate grain, all world anchored and footprint faded.
// Returns albedo multiplier and a roughness offset so the sun
// specular breaks up instead of sheeting over a flat grey sheet.
// Low-frequency warp so slab joints wander like poured
// concrete instead of ruling a perfect graph-paper grid across
// the apron. Shared by both pavement paths so albedo and
// roughness joints line up.
fn slab_warp(world_xz: vec2<f32>) -> vec2<f32> {
    let warp = vec2(
        ground_noise(world_xz / 23.0 + vec2(3.0, 17.0)),
        ground_noise(world_xz / 27.0 + vec2(29.0, 5.0)),
    ) - 0.5;
    return world_xz + warp * 2.4;
}

fn pavement_breakup(position: vec3<f32>) -> vec2<f32> {
    let world_xz = slab_warp(position.xz + camera.ground.xy);
    let footprint = length(fwidth(world_xz));
    var albedo = 1.0;
    var rough_offset = 0.0;
    // Slab joints every 7.5 m with a darker sealed line.
    let slab = world_xz / 7.5;
    let edge = min(fract(slab), vec2(1.0) - fract(slab)) * 7.5;
    let joint = 1.0 - smoothstep(0.02, 0.02 + footprint * 1.5, min(edge.x, edge.y));
    let joint_fade = 1.0 - smoothstep(0.25, 0.9, footprint);
    albedo *= 1.0 - joint * joint_fade * 0.12;
    rough_offset += joint * joint_fade * 0.10;
    // Per-slab tone shift, so neighbouring slabs differ like
    // poured concrete sections do.
    let slab_tone = ground_noise(floor(slab) * 0.37 + vec2(11.0));
    albedo *= 0.945 + slab_tone * 0.11;
    // Tire wear and rubber deposits in broad streaks.
    let wear = ground_noise(world_xz / 13.0 + vec2(47.0, 3.0));
    albedo *= 1.0 - smoothstep(0.58, 0.85, wear) * 0.20;
    rough_offset -= smoothstep(0.58, 0.85, wear) * 0.14;
    // Aggregate grain at close range.
    let grain_fade = 1.0 - smoothstep(0.015, 0.06, footprint);
    if grain_fade > 0.001 {
        let grain = ground_noise(world_xz / 0.09)
            * 0.6 + ground_noise(world_xz / 0.35 + vec2(7.0)) * 0.4;
        albedo *= 1.0 + (grain - 0.5) * 0.22 * grain_fade;
        rough_offset += (grain - 0.5) * 0.16 * grain_fade;
    }
    return vec2(albedo, rough_offset);
}

// Procedural pavement for fallback apron, taxiway and runway
// polygons. Airport ground detail often lives in legacy FS9
// ground BGL this renderer skips, leaving the ADE polygons as
// flat grey plastic. Concrete slabs with expansion joints,
// per-slab tone, aggregate and oil staining read as pavement at
// stand distance and fade out with pixel footprint so they do
// not alias from altitude.
fn pavement_detail(colour: vec3<f32>, position: vec3<f32>) -> vec3<f32> {
    let raw_xz = position.xz + camera.ground.xy;
    let world_xz = slab_warp(raw_xz);
    let footprint = length(fwidth(world_xz));
    var result = colour;
    // Aggregate and staining, mean preserving.
    let aggregate = (ground_noise(world_xz / 0.35) - 0.5)
        + 0.6 * (ground_noise(world_xz / 1.4 + vec2(9.0, 3.0)) - 0.5);
    let aggregate_fade = 1.0 - smoothstep(0.10, 0.45, footprint);
    result *= 1.0 + 0.22 * aggregate * aggregate_fade;
    let stain = ground_noise(world_xz / 11.0 + vec2(47.0, 13.0));
    result *= 1.0 - 0.26 * smoothstep(0.55, 0.85, stain);
    // Tire arcs: dark curved bands where aircraft turn on the
    // stand, from a ring field in warped space. Straight noise
    // streaks read as dirt; arcs read as traffic.
    let arc_field = abs(ground_noise(raw_xz / 17.0 + vec2(19.0, 71.0)) - 0.5);
    let arc_fade = 1.0 - smoothstep(0.10, 0.6, footprint);
    result *= 1.0 - (1.0 - smoothstep(0.0, 0.045, arc_field)) * 0.20 * arc_fade;
    let oil = ground_noise(raw_xz / 3.1 + vec2(83.0, 7.0));
    result *= 1.0 - smoothstep(0.72, 0.92, oil) * 0.35 * arc_fade;
    // Large patch tone so the apron is not one pour to the horizon.
    let patch_tone = ground_noise(raw_xz / 55.0 + vec2(31.0, 53.0));
    result *= 0.95 + 0.10 * patch_tone;
    // Concrete slabs: tone per slab, dark expansion joints.
    let slab = vec2(7.5, 7.5);
    let cell = floor(world_xz / slab);
    let tone = precipitation_hash(cell);
    result *= 0.88 + 0.22 * tone;
    // Occasional replacement slab poured years later, darker
    // and cooler than its neighbours.
    if tone > 0.88 {
        result *= vec3(0.82, 0.84, 0.88);
    }
    // Hairline cracks wandering across slabs.
    let crack = abs(ground_noise(raw_xz / 5.3 + vec2(61.0)) - 0.5);
    let crack_fade = 1.0 - smoothstep(0.08, 0.5, footprint);
    result *= 1.0 - (1.0 - smoothstep(0.0, 0.012, crack)) * 0.18 * crack_fade;
    let local = abs(fract(world_xz / slab) - 0.5) * slab;
    let edge = 3.75 - max(local.x, local.y);
    let joint_width = max(0.02, footprint * 0.6);
    let joint = 1.0 - smoothstep(joint_width, joint_width + footprint + 0.02, edge);
    let joint_fade = 1.0 - smoothstep(0.25, 1.2, footprint);
    result *= 1.0 - 0.13 * joint * joint_fade;
    // Slight warm-cool variation between slabs, as poured
    // concrete batches differ.
    result *= vec3(1.0 + 0.03 * (tone - 0.5), 1.0, 1.0 - 0.03 * (tone - 0.5));
    return result;
}

@vertex fn vs_main(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) tangent: vec4<f32>, @location(4) color: vec4<f32>) -> Output {
    var output: Output;
    output.position = camera.view_projection * draw.model * vec4(position, 1.0);
    output.camera_relative_position = (draw.model * vec4(position, 1.0)).xyz;
    output.normal = (draw.normal * vec4(normal, 0.0)).xyz;
    let model3 = mat3x3(draw.model[0].xyz, draw.model[1].xyz, draw.model[2].xyz);
    let orientation = select(-1.0, 1.0, determinant(model3) >= 0.0);
    output.tangent = vec4(model3 * tangent.xyz, tangent.w * orientation);
    output.uv = vec2(uv.x, select(uv.y, 1.0-uv.y, draw.settings.x > 0.0));
    output.color = color;
    return output;
}
@fragment fn fs_main(input: Output, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    var colour = textureSample(diffuse_texture, texture_sampler, input.uv) * draw.diffuse;
    if draw.settings.y < 0.5 {
        // Authored vertex colour multiplies model surfaces. Ground
        // and effect modes repurpose tangent instead and stay white.
        colour *= input.color;
    }
    var metal_sample = vec4(1.0);
    if draw.pbr.w > 0.5 {
        // pbr.w 1/2 is the P3D metallic map, 3/4 the MSFS COMP
        // layout; even values flip V against the diffuse map.
        let flipped = u32(draw.pbr.w) % 2u == 0u;
        let metal_uv = vec2(input.uv.x, select(input.uv.y, 1.0 - input.uv.y, flipped));
        metal_sample = textureSample(metallic_texture, texture_sampler, metal_uv);
    }
    var normal_sample = vec4(0.5, 0.5, 1.0, 0.5);
    if draw.normal_settings.x > 0.5 {
        let normal_uv = vec2(input.uv.x, select(input.uv.y, 1.0 - input.uv.y, draw.normal_settings.y > 0.0)) * abs(draw.normal_settings.y);
        normal_sample = textureSample(normal_texture, texture_sampler, normal_uv);
    }
    var specular_sample = vec4(0.0);
    if surface_flag(1.0) {
        specular_sample = textureSample(specular_texture, texture_sampler,
            map_uv(input.uv, 1.0));
    }
    if surface_flag(2.0) {
        // Authored detail grain tiled by detail scale, faded once
        // the pixel footprint passes the tile so it never aliases.
        let scale = max(draw.surface.y, 1.0);
        let detail_uv = map_uv(input.uv, 2.0) * scale;
        let footprint = length(fwidth(detail_uv));
        let fade = 1.0 - smoothstep(0.35, 0.9, footprint);
        if fade > 0.001 {
            let detail = textureSample(detail_texture, texture_sampler, detail_uv);
            colour = vec4(colour.rgb * mix(vec3(1.0), detail.rgb * 2.0, 0.5 * fade),
                colour.a);
        }
    }
    var alpha = colour.a;
    let threshold = draw.settings.z;
    var passes = true;
    switch u32(draw.settings.w) {
        case 1u: { passes = false; }
        case 2u: { passes = alpha < threshold; }
        case 3u: { passes = alpha == threshold; }
        case 4u: { passes = alpha <= threshold; }
        case 5u: { passes = alpha > threshold; }
        case 6u: { passes = alpha != threshold; }
        case 7u: { passes = alpha >= threshold; }
        default: {}
    }
    if !passes { discard; }
    // Authored light-cone and glow planes: blended scenery
    // quads whose texture gradient does not reach zero at the
    // border, so the rectangle shows against sky and apron.
    // Fade the last tenth of the quad to nothing. Only single
    // quads in unit UV space qualify; tiled glass is untouched.
    var glow_quad = false;
    // Some cone textures carry the gradient in RGB with alpha
    // pinned at 1; bright near-greyscale blended unit quads are
    // cones or glass, not painted structure.
    let glow_luma = dot(colour.rgb, vec3(0.3333));
    let glow_grey = max(colour.r, max(colour.g, colour.b))
        - min(colour.r, min(colour.g, colour.b)) < 0.18;
    // Cone textures often live in an atlas region, so unit UV
    // cannot be required; the edge fade only applies when the
    // quad really is unit UV, the gradient squaring does the
    // rest.
    if surface_flag(2048.0) && (alpha < 0.98 || (glow_luma > 0.55 && glow_grey))
        && draw.settings.y < 5.5 {
        glow_quad = true;
        let unit_uv = all(input.uv > vec2(-0.01))
            && all(input.uv < vec2(1.01));
        let edge = min(min(input.uv.x, 1.0 - input.uv.x),
            min(input.uv.y, 1.0 - input.uv.y));
        let fade = select(1.0, smoothstep(0.0, 0.38, edge), unit_uv);
        // Square the authored gradient: cone and glow textures
        // carry a long pale tail that reads as a solid trapezoid
        // in daylight. Glass in unit UV gets the same treatment
        // and becomes mostly reflection, which is what glass is.
        // Opaque-gradient cones: keep only a whisper of the
        // card by day, a faint cone at night. The rectangle
        // must never read as geometry.
        let cone_night = 1.0 - smoothstep(-0.08, 0.12, camera.sun.y);
        // By day a lamp cone is invisible against sky; the old
        // 0.05 floor still painted white rectangles on the LOWK
        // masts. Keep a whisper at night only.
        alpha = select(alpha * alpha * mix(0.10, 1.0, cone_night),
            glow_luma * glow_luma * mix(0.004, 0.22, cone_night),
            alpha >= 0.98) * fade;
        colour = vec4(colour.rgb, alpha);
    } else if alpha < 0.9 && glow_luma > 0.5 && glow_grey
        && draw.settings.y < 5.5 {
        // Opaque-authored light cones: the material blends
        // ONE/ZERO but the texture is a bright gradient with
        // alpha below 1, so the rectangle renders as a white
        // trapezoid in daylight and a grey card at night. A
        // cone is not geometry; the lamp sprite and bloom carry
        // the light. Discard rather than paint the card.
        discard;
    }
    if draw.settings.y > 0.0 && draw.settings.y < 1.5 {
        // Fallback ground where no terrain or photo data covers:
        // airfield grassland, not a grey grid. The grid read as
        // graph paper to the horizon at MSFS fields whose ground
        // polygons we do not decode yet. Patch fields at three
        // scales, dry earth showing through worn areas, grain at
        // stand distance. Falls through to scene lighting.
        let world_xz = input.camera_relative_position.xz + camera.ground.xy;
        let field = ground_noise(world_xz / 310.0 + vec2(7.0, 3.0));
        let soil_patch = ground_noise(world_xz / 47.0 + vec2(19.0, 11.0));
        let worn = ground_noise(world_xz / 13.0 + vec2(41.0, 23.0));
        var grass = mix(vec3(0.16, 0.24, 0.09), vec3(0.28, 0.34, 0.13), field);
        grass = mix(grass, vec3(0.34, 0.33, 0.16),
            smoothstep(0.55, 0.85, soil_patch) * 0.55);
        grass = mix(grass, vec3(0.30, 0.25, 0.17),
            smoothstep(0.62, 0.92, worn) * 0.45);
        let footprint = length(fwidth(world_xz));
        let grain_fade = 1.0 - smoothstep(0.04, 0.35, footprint);
        if grain_fade > 0.001 {
            let grain = ground_noise(world_xz / 0.55)
                * 0.6 + ground_noise(world_xz / 2.1 + vec2(5.0)) * 0.4;
            grass *= 1.0 + (grain - 0.5) * 0.30 * grain_fade;
        }
        colour = vec4(grass, 1.0);
    }
    if draw.settings.y > 5.5 && draw.settings.y < 6.5 {
        // Unlit vertex colour for lamps and effect proxies; alpha is
        // the per-frame intensity the renderer writes into diffuse.
        let lamp = vec4(input.tangent.xyz, colour.a);
        let fogged = weather_fog(weather_volume(lamp.rgb, input.camera_relative_position, input.position.xy), input.camera_relative_position, input.position.xy);
        return vec4(photo_grade(precipitation(fogged, input.position.xy)), lamp.a);
    }
    if draw.settings.y > 2.5 && draw.settings.y < 3.5 {
        colour = vec4(input.tangent.xyz, 1.0);
    }
    if draw.settings.y > 4.5 && draw.settings.y < 5.5 {
        colour.a = clamp(input.tangent.w, 0.0, 1.0);
    }
    // Ground detail on flat surfaces: terrain modes strongest,
    // pavement and photo tiles weaker, water left to its glint.
    let surface_mode = draw.settings.y;
    if surface_mode > 1.5 && surface_mode < 5.5
        && abs(normalize(input.normal).y) > 0.6 {
        let water = select(0.0, 1.0, surface_mode > 2.5)
            * smoothstep(0.04, 0.12, input.tangent.b - input.tangent.r);
        let amplitude = select(0.10, 0.28, surface_mode > 2.5) * (1.0 - water);
        if amplitude > 0.001 {
            colour = vec4(
                ground_detail(colour.rgb, input.camera_relative_position, amplitude),
                colour.a,
            );
        }
        if surface_mode > 2.1 && surface_mode < 2.4 {
            colour = vec4(
                pavement_detail(colour.rgb, input.camera_relative_position),
                colour.a,
            );
        }
        if surface_mode > 2.5 {
            // Break the 1200 m terrain tile: a rotated, rescaled
            // second sample blended by macro noise, the classic
            // anti-repeat trick, plus field-scale patch colour.
            let rotated = vec2(
                input.uv.x * 0.80 - input.uv.y * 0.60,
                input.uv.x * 0.60 + input.uv.y * 0.80,
            ) * 0.37 + vec2(13.7, 7.3);
            let second = textureSample(diffuse_texture, texture_sampler, rotated);
            let world_xz = input.camera_relative_position.xz + camera.ground.xy;
            let blend = smoothstep(0.35, 0.65,
                ground_noise(world_xz / 420.0 + vec2(53.0, 29.0)));
            colour = vec4(mix(colour.rgb, second.rgb * draw.diffuse.rgb,
                blend * 0.45), colour.a);
            colour = vec4(terrain_macro(colour.rgb,
                input.camera_relative_position), colour.a);
            // Steep ground shows rock and scree, not stretched
            // grass texture: slope tint by face normal.
            let slope = 1.0 - smoothstep(0.55, 0.85,
                abs(normalize(input.normal).y));
            if slope > 0.01 {
                let rock = vec3(0.30, 0.27, 0.24)
                    * (0.8 + 0.4 * ground_noise(world_xz / 9.0));
                colour = vec4(mix(colour.rgb, rock, slope * 0.75), colour.a);
            }
        }
        if surface_mode > 1.9 && surface_mode < 2.1 {
            // Painted markings wear: rubber, chipping and dirt
            // break the flat decal colour at stand distance.
            let world_xz = input.camera_relative_position.xz + camera.ground.xy;
            let footprint = length(fwidth(world_xz));
            let fade = 1.0 - smoothstep(0.08, 0.5, footprint);
            let wear = ground_noise(world_xz / 1.7 + vec2(23.0, 41.0));
            let chip = ground_noise(world_xz / 0.23 + vec2(5.0, 67.0));
            colour = vec4(colour.rgb
                * (1.0 - fade * (smoothstep(0.55, 0.85, wear) * 0.35
                    + smoothstep(0.78, 0.95, chip) * 0.30)), colour.a);
        }
    }
    let daylight = daylight_factor(camera.sun.y);
    var emission = vec3(0.0);
    var emission_mode = 0u;
    var emission_enabled = false;
    if draw.normal_settings.w > 0.5 {
        let encoded = u32(draw.normal_settings.w - 1.0);
        emission_mode = (encoded / 2u) % 4u;
        emission_enabled = encoded < 8u || camera.lighting.x > 0.5;
        let emissive_uv = vec2(input.uv.x, select(input.uv.y, 1.0 - input.uv.y, encoded % 2u == 1u));
        emission = textureSample(emissive_texture, texture_sampler, emissive_uv).rgb;
        if draw.pbr.z > 0.5 {
            emission *= draw.specular.rgb;
        }
    }
    let sun_transmittance = sun_transmittance_lut();
    let cloud_light = cloud_sunlight(input.camera_relative_position, normalize(camera.sun.xyz));
    var lit = vec3(0.0);
    var n = normalize(input.normal);
    if draw.normal_settings.x > 0.5 {
        let t = normalize(input.tangent.xyz - n * dot(n, input.tangent.xyz));
        let b = cross(n, t) * input.tangent.w;
        let encoded = vec2(select(normal_sample.r, normal_sample.a, draw.normal_settings.z > 0.5 && draw.normal_settings.z < 1.5), normal_sample.g);
        let xy = select(encoded * 2.0 - vec2(1.0), encoded, draw.normal_settings.z > 1.5);
        let z = sqrt(max(0.0, 1.0 - dot(xy, xy)));
        n = normalize(t * xy.x + b * xy.y + n * z);
    }
    n *= select(-1.0, 1.0, front_facing);
    if draw.settings.y > 2.5 && draw.settings.y < 5.5 {
        n = terrain_detail_normal(n, input.camera_relative_position);
    }
    let sun_shadow = shadow_factor(input.camera_relative_position, n);
    // Unified surface response. Every solid surface gets specular,
    // fresnel and environment reflection, the X-Plane 12 rule: no
    // diffuse-only path. PV44 PBR materials feed metallic and
    // smoothness; legacy FSX/P3D materials feed specular colour,
    // power, maps and reflection scale; unauthored surfaces get a
    // physical default by kind so scenery and ground respond too.
    let view = normalize(-input.camera_relative_position);
    let sun_dir = normalize(camera.sun.xyz);
    let mode0 = draw.settings.y;
    let is_pavement = draw.surface2.w > 0.5 && n.y > 0.6;
    var pavement = vec2(1.0, 0.0);
    if is_pavement {
        pavement = pavement_breakup(input.camera_relative_position);
        // Fallback polygons (mode 2.25) already took the
        // pavement_detail albedo breakup above; applying this
        // albedo too would double the slab joints and tone.
        // The roughness offset still applies either way.
        if !(mode0 > 2.1 && mode0 < 2.4) {
            colour = vec4(colour.rgb * pavement.x, colour.a);
        }
    }
    var metal = 0.0;
    var roughness = 0.42;
    var f0 = vec3(0.04);
    var env_strength = 0.35;
    var ao = 1.0;
    var coat = 0.0;
    if draw.pbr.z > 0.5 {
        metal = draw.pbr.x;
        roughness = draw.pbr.y;
        if draw.pbr.w > 2.5 {
            // MSFS COMP texture: occlusion, roughness, metallic,
            // scaled by the glTF factors in pbr.x and pbr.y.
            ao = clamp(metal_sample.r, 0.05, 1.0);
            roughness = clamp(draw.pbr.y * metal_sample.g, 0.05, 1.0);
            metal = clamp(draw.pbr.x * metal_sample.b, 0.0, 1.0);
        } else if draw.pbr.w > 0.5 {
            metal = metal_sample.r;
            roughness = 1.0 - metal_sample.a;
            // P3D metallic map G channel is baked occlusion.
            ao = clamp(metal_sample.g, 0.05, 1.0);
        }
        f0 = mix(vec3(0.04), colour.rgb, metal);
        env_strength = mix(0.55, 1.0, metal);
        coat = select(0.0, 0.5, metal < 0.1 && roughness < 0.55);
    } else {
        // Legacy authored response.
        var spec_colour = draw.specular.rgb;
        var power = draw.specular.w;
        if surface_flag(1.0) {
            let authored = max(spec_colour, vec3(0.001));
            let scale = select(vec3(1.0), authored,
                max(spec_colour.r, max(spec_colour.g, spec_colour.b)) > 0.001);
            spec_colour = specular_sample.rgb * scale;
            let map_power = specular_sample.a
                * max(draw.surface2.x, 1.0);
            power = select(power, map_power,
                specular_sample.a > 0.001 && draw.surface2.x > 0.001);
        }
        let authored_spec = max(spec_colour.r,
            max(spec_colour.g, spec_colour.b)) > 0.001 || power > 0.5;
        if authored_spec {
            roughness = clamp(sqrt(2.0 / (max(power, 1.0) + 2.0)), 0.06, 0.92);
            f0 = clamp(spec_colour, vec3(0.0), vec3(1.0));
            if max(f0.r, max(f0.g, f0.b)) < 0.01 {
                f0 = vec3(0.04);
            }
        } else if mode0 > 0.5 && mode0 < 5.5 {
            // Ground, terrain, photo and pavement defaults.
            roughness = select(0.90, 0.84, is_pavement);
            f0 = vec3(0.02);
            env_strength = select(0.06, 0.10, is_pavement);
        } else {
            // Unauthored model surface: painted composite default.
            roughness = 0.40;
            f0 = vec3(0.04);
            env_strength = 0.38;
        }
        // Reflection scale is authored in percent: the SDK
        // airliner recipe is 30, so 30 means a 0.3 env blend.
        if draw.surface.x > 0.001 {
            env_strength = clamp(draw.surface.x / 100.0, 0.0, 1.0);
        }
        if surface_flag(64.0) || surface_flag(4.0) {
            env_strength = max(env_strength, 0.30);
        }
        if surface_flag(16.0) {
            env_strength *= 1.0 - alpha;
        }
        if surface_flag(32.0) {
            env_strength *= specular_sample.a;
        }
        coat = select(0.0, 0.55,
            mode0 < 0.5 && roughness < 0.60 && env_strength > 0.05);
        roughness = clamp(roughness + pavement.y, 0.05, 0.97);
        if mode0 > 1.5 && mode0 < 2.5 {
            env_strength = min(env_strength, 0.45);
        }
        if camera.world.w > 0.5 && mode0 < 0.5 {
            // Cockpit interior: env and coat would veil the panel
            // in sky colour; real glareshield sheen is local.
            env_strength *= 0.22;
            coat *= 0.25;
        }
    }
    let blended = surface_flag(2048.0);
    if blended {
        env_strength *= alpha;
        coat = 0.0;
    }
    if draw.pbr.z > 0.5 {
        ao = mix(1.0, ao, clamp(draw.surface.z, 0.0, 1.0));
    }
    let ambient_scale = select(1.0, draw.surface.z,
        draw.surface.z > 0.001 && draw.pbr.z < 0.5);
    // Contact and cavity darkening on ambient only: downward and
    // grazing surfaces gather less sky, which seats objects on
    // the ground instead of floating them.
    let cavity = mix(0.55, 1.0, clamp(n.y * 0.5 + 0.5, 0.0, 1.0));
    let ambient = (night_ambient(n, daylight)
        + hemisphere_ambient(n) * select(1.0, 0.57, draw.pbr.z > 0.5))
        * ambient_scale * ao * cavity;
    let nl = max(dot(n, sun_dir), 0.0);
    let nv = max(dot(n, view), 0.001);
    var fresnel = f0 + (vec3(1.0) - f0) * pow(1.0 - nv, 5.0);
    if surface_flag(8.0) && surface_flag(256.0) {
        // Authored fresnel ramp for reflection, sampled by ndotv.
        let ramp = textureSample(fresnel_texture, texture_sampler,
            vec2(nv, 0.5)).rgb;
        fresnel = clamp(ramp, vec3(0.0), vec3(1.0));
    }
    var sun_specular = ggx_specular(n, view, sun_dir, roughness, f0)
        + coat * ggx_specular(n, view, sun_dir, 0.12, vec3(0.04));
    if blended {
        sun_specular *= alpha;
    }
    let diffuse_brdf = (vec3(1.0) - fresnel) * (1.0 - metal)
        * colour.rgb / 3.14159265;
    // Direct sun keeps the calibrated diffuse level the grade was
    // tuned around; specular and env are added on top, which is
    // the missing top end in the old frame.
    let diffuse_level = 1.02;
    lit = colour.rgb * ambient
        + colour.rgb * diffuse_level * nl * daylight * cloud_light
            * sun_shadow * sun_transmittance * (1.0 - metal)
        + sun_specular * sun_transmittance * nl * 4.2 * daylight
            * cloud_light * sun_shadow;
    // Environment reflection, fresnel weighted, occluded by AO.
    let reflected = reflect(-view, n);
    var env = env_colour(reflected, roughness);
    if surface_flag(4.0) {
        // Authored reflection map sampled as an equirect probe.
        let equirect = vec2(
            atan2(reflected.z, reflected.x) / 6.2831853 + 0.5,
            acos(clamp(reflected.y, -1.0, 1.0)) / 3.14159265);
        env = mix(env, textureSample(reflection_texture, texture_sampler,
            equirect).rgb, 0.75);
    }
    lit += env * fresnel * env_strength * ao * cloud_light
        * (1.0 - roughness * 0.65);
    if coat > 0.001 {
        let coat_fresnel = 0.04 + 0.96 * pow(1.0 - nv, 5.0);
        lit += env_colour(reflected, 0.12) * coat_fresnel * coat
            * env_strength * ao;
    }
    if glow_quad {
        // A light cone is not a surface. Daylight kills it
        // almost entirely; at night it is a faint emissive
        // gradient over the lamp, never a lit white plane.
        let night = night_factor(camera.sun.y);
        // Additive-blended cones ignore alpha, so any daylight
        // remainder still paints the trapezoid. Zero by day.
        lit = lit * (0.10 * night)
            + colour.rgb * alpha * night * 0.30;
    }
    if camera.moon.w > 0.01 {
        let night = night_factor(camera.sun.y);
        lit += colour.rgb * vec3(0.55, 0.65, 0.85)
            * max(dot(n, normalize(camera.moon.xyz)), 0.0)
            * camera.moon.w * night * 0.05;
    }
    // Wet ground and water. Terrain vertex colour marks water by
    // its blue land class; pavement and terrain darken as they soak
    // and pick up a sun and sky reflection, so a wet runway shines
    // toward a low sun instead of staying matte grey.
    let mode = draw.settings.y;
    let ground_surface = select(0.0, 1.0, mode > 0.5 && mode < 5.5);
    let water = select(0.0, 1.0, mode > 2.5 && mode < 5.5)
        * smoothstep(0.04, 0.12, input.tangent.b - input.tangent.r);
    let wet = camera.rain.w * ground_surface * (1.0 - water);
    if ground_surface > 0.0 && (wet > 0.01 || water > 0.01) {
        lit *= 1.0 - 0.38 * wet;
        let world_xz = input.camera_relative_position.xz + camera.ground.xy;
        var surface_n = n;
        if water > 0.01 {
            // Two scrolling wave trains, faster and rougher as the
            // wind rises; the gradient perturbs the normal so the
            // glint breaks into sparkle instead of a smooth blob.
            let chop = 0.35 + clamp(camera.ground.w / 10.0, 0.0, 1.2);
            let t = camera.world.z;
            let phase_a = world_xz.x * 0.55 + world_xz.y * 0.21 + t * (1.1 + chop);
            let phase_b = world_xz.x * -0.34 + world_xz.y * 0.83 - t * (0.8 + chop * 0.7);
            let phase_c = (world_xz.x + world_xz.y) * 1.7 + t * 2.3;
            let gradient = vec2(
                cos(phase_a) * 0.55 + cos(phase_b) * -0.34 + cos(phase_c) * 0.6,
                cos(phase_a) * 0.21 + cos(phase_b) * 0.83 + cos(phase_c) * 0.6,
            ) * 0.055 * chop;
            surface_n = normalize(mix(n, normalize(vec3(gradient.x, 1.0, gradient.y)), water));
        }
        // Puddles fill the low spots as wetness builds: a noise
        // height field decides where water stands, the normal
        // flattens there, and rain rings ripple the reflection.
        // Porous pavement around them only darkens and smooths.
        var puddle = 0.0;
        if wet > 0.01 && n.y > 0.6 {
            let low = fog_noise(world_xz / 7.0) * 0.65
                + fog_noise(world_xz / 2.3 + vec2(40.0)) * 0.35;
            puddle = smoothstep(1.05 - wet * 0.75, 1.18 - wet * 0.75, low) * wet;
            if puddle > 0.01 {
                let ripple = vec2(
                    sin(world_xz.x * 22.0 + camera.world.z * 7.0),
                    cos(world_xz.y * 19.0 - camera.world.z * 6.0),
                ) * 0.012 * camera.lighting.z;
                surface_n = normalize(mix(
                    surface_n,
                    normalize(vec3(ripple.x, 1.0, ripple.y)),
                    puddle,
                ));
                lit *= 1.0 - 0.45 * puddle;
            }
        }
        let view = normalize(-input.camera_relative_position);
        let fresnel = 0.02 + 0.98 * pow(1.0 - max(dot(surface_n, view), 0.0), 5.0);
        let reflectivity = min(water + wet * 0.55 + puddle * 0.6, 0.95);
        let sun_half = normalize(normalize(camera.sun.xyz) + view);
        let shininess = mix(mix(48.0, 320.0, puddle), 260.0, water);
        let glint = pow(max(dot(surface_n, sun_half), 0.0), shininess);
        lit += sun_transmittance * glint * fresnel * reflectivity
            * daylight * cloud_light * mix(1.4, 3.2, water);
        if camera.moon.w > 0.01 {
            let night = night_factor(camera.sun.y);
            let moon_half = normalize(normalize(camera.moon.xyz) + view);
            let moon_glint = pow(max(dot(surface_n, moon_half), 0.0), shininess);
            lit += vec3(0.55, 0.65, 0.85) * moon_glint * fresnel * reflectivity
                * camera.moon.w * night * 0.45;
        }
        // Reflected world at grazing angles: the env cubemap
        // at the aircraft puts terminal, masts and sky into
        // puddles and wet pavement, the planar-reflection look
        // without a mirrored scene pass. Roughness follows
        // puddle coverage so standing water mirrors and damp
        // concrete only sheens.
        let reflected = reflect(-view, surface_n);
        lit += env_colour(reflected, mix(0.38, 0.05, max(puddle, water)))
            * fresnel * reflectivity * mix(0.30, 0.50, max(puddle, water));
        if water > 0.01 {
            // Shoreline foam where the land-class water factor
            // transitions, plus crest foam on wave tops. MSFS
            // and P3D both treat shore foam as its own system;
            // without it the coast is a hard colour edge.
            let margin = input.tangent.b - input.tangent.r;
            let shore = (1.0 - smoothstep(0.10, 0.30, margin))
                * smoothstep(0.0, 0.05, margin);
            let foam_noise = ground_noise(world_xz / 6.0
                + vec2(camera.world.z * 0.14, camera.world.z * 0.09))
                * 0.6 + ground_noise(world_xz / 1.8
                - vec2(camera.world.z * 0.22, 0.0)) * 0.4;
            let foam = shore * smoothstep(0.42, 0.72, foam_noise)
                + smoothstep(0.86, 0.98, foam_noise)
                    * clamp(camera.ground.w / 14.0, 0.0, 0.6) * water;
            let foam_colour = mix(vec3(0.05, 0.06, 0.07),
                vec3(0.85, 0.88, 0.90), daylight);
            lit = mix(lit, foam_colour, clamp(foam, 0.0, 0.85));
            // Shallow water near shore reads turquoise over sand,
            // deep water darkens toward the horizon colour.
            let shallow = (1.0 - smoothstep(0.12, 0.45, margin)) * water;
            lit += vec3(0.02, 0.10, 0.09) * shallow * daylight;
        }
        // Lamp streaks: rough wet asphalt smears a floodlight
        // toward the camera. Anisotropic specular with the
        // half-vector stretched along the view azimuth gives the
        // long vertical streak in every night apron photo,
        // without a planar reflection pass.
        let streak_cluster = light_clusters[cluster_index(
            input.position.xy, length(input.camera_relative_position))];
        for (var i = 0u; i < streak_cluster.y; i += 1u) {
            let light = clustered_lights[light_indices[streak_cluster.x + i]];
            if light[2].w <= 0.0 { continue; }
            let offset = light[0].xyz - input.camera_relative_position;
            let distance = length(offset);
            if distance < 1.0 || distance >= light[0].w { continue; }
            let direction = offset / distance;
            if direction.y < 0.02 { continue; }
            let cone = select(
                smoothstep(light[1].w, light[3].x, dot(-direction, light[1].xyz)),
                1.0, light[3].z > 0.5);
            let half_vector = normalize(direction + view);
            // Stretch: penalise sideways deviation far more than
            // elevation deviation, so the glint elongates toward
            // the viewer instead of staying a round spot.
            let side = normalize(cross(vec3(0.0, 1.0, 0.0), view));
            let along = dot(half_vector, view);
            let across = dot(half_vector, side);
            let streak = exp(-across * across * mix(900.0, 260.0, puddle))
                * pow(max(along, 0.0), mix(24.0, 90.0, puddle));
            let falloff = pow(max(1.0 - distance / light[0].w, 0.0), 2.0)
                / max(distance, 4.0);
            lit += light[2].rgb * light[2].w * streak * cone * falloff
                * fresnel * reflectivity * 24.0;
        }
    }
    // Contact shadow: the aircraft's shadow projected along the
    // sun onto flat ground, soft-edged and fading with height and
    // cloud. Without it the aircraft floats; with it, it sits.
    if ground_surface > 0.0 && n.y > 0.5 && camera.interact.w > 0.0 {
        let sun = normalize(camera.sun.xyz);
        if sun.y > 0.02 {
            let world_xz = input.camera_relative_position.xz + camera.ground.xy;
            let height_above = clamp(camera.interact2.w, 0.0, 60.0);
            let centre = camera.interact.xy - sun.xz / max(sun.y, 0.08) * height_above * 0.55;
            let radius = max(camera.interact.z, 2.0) * (0.62 + height_above * 0.012);
            let offset = (world_xz - centre) / radius;
            let ellipse = length(offset * vec2(1.0, 1.35));
            let soft = mix(0.25, 0.75, clamp(height_above / 30.0, 0.0, 1.0));
            var shadow = (1.0 - smoothstep(1.0 - soft, 1.0 + soft * 0.4, ellipse))
                * daylight * cloud_light
                * (1.0 - clamp(height_above / 55.0, 0.0, 1.0) * 0.75);
            // With a real shadow map the ellipse only darkens the
            // contact patch under the gear; at full strength it
            // double-shadows and stretches into a triangle at low
            // sun. Without the map it carries the whole shadow.
            let map_live = clamp(camera.shadow.x * 4.0, 0.0, 1.0);
            shadow *= mix(1.0, 0.30, map_live);
            lit *= 1.0 - shadow * 0.55;
        }
    }
    // Wet fuselage and glareshield. Rain beads on paint, runs
    // down the sides under gravity parked and streams back in
    // the airflow at speed, shedding off the wing on rotation;
    // in the cockpit the glareshield top catches a sky sheen.
    // Rivulets follow the texture v axis, which on fuselage and
    // wing skins runs chordwise or vertically on most models;
    // where a model maps differently the streaks still read as
    // water finding a path, just not the authored one.
    let body_wet = max(camera.rain.w, camera.effects.y * 0.8);
    if ground_surface < 0.5 && body_wet > 0.01 {
        let view = normalize(-input.camera_relative_position);
        let fresnel = 0.02 + 0.98 * pow(1.0 - max(dot(n, view), 0.0), 5.0);
        let reflected = reflect(-view, n);
        if camera.world.w > 0.5 {
            let top = smoothstep(0.35, 0.85, n.y);
            lit += sky_lut_colour(reflected) * fresnel * top * 0.35 * daylight;
        } else {
            lit *= 1.0 - 0.10 * body_wet;
            lit += sky_lut_colour(reflected) * fresnel * body_wet * 0.45;
            let flow = clamp(length(camera.rain.xz) / 45.0, 0.0, 1.0);
            // Rivulet columns: hashed lanes, each with a head
            // drop travelling along v. Parked they creep down;
            // at speed the airflow drives them fast and thin,
            // and rotation sheds the standing water in sheets.
            let lane = floor(input.uv.x * 260.0);
            let lane_seed = precipitation_hash(vec2(lane, 13.0));
            let lane_on = step(1.0 - body_wet * 0.75, lane_seed);
            let speed = mix(0.05, 1.6, flow) * (0.5 + lane_seed);
            let head = fract(input.uv.y * 3.0 - camera.world.z * speed
                + lane_seed * 7.0);
            let column = 1.0 - smoothstep(0.0, 0.30,
                abs(fract(input.uv.x * 260.0) - 0.5));
            let trail = smoothstep(0.0, 0.12, head)
                * (1.0 - smoothstep(0.25, 0.95, head));
            let rivulet = lane_on * column * trail;
            let side = 1.0 - abs(n.y);
            lit *= 1.0 - rivulet * body_wet * (0.10 + 0.16 * side);
            lit += sky_lut_colour(reflected) * rivulet * body_wet
                * fresnel * 0.9;
            // Beads that have not run yet catch the sun.
            let bead = precipitation_hash(floor(input.uv * vec2(420.0, 260.0)));
            let sparkle = smoothstep(0.985, 0.998, bead)
                * pow(max(dot(reflected, normalize(camera.sun.xyz)), 0.0), 3.0);
            lit += vec3(1.0, 0.97, 0.9) * sparkle * body_wet * daylight * 0.8;
            // Spray sheet off the wing and fuselage at speed in
            // rain: a pale mist hugging the surface, strongest
            // where the surface turns away.
            let spray = flow * flow * camera.lighting.z
                * pow(1.0 - max(dot(n, view), 0.0), 2.0);
            lit = mix(lit, sky_lut_colour(reflected) * 1.4,
                clamp(spray * 0.35, 0.0, 0.4));
        }
    }
    // Frost, icing and snow accumulation on upward surfaces:
    // white rime with crystalline breakup, sparkling at low
    // sun. De-ice sheen is the wet look above with icing gone.
    if ground_surface < 0.5 && camera.world.w < 0.5 {
        let accumulation = max(camera.effects.w,
            camera.lighting.w * 0.8);
        if accumulation > 0.01 {
            let top = smoothstep(0.25, 0.80, n.y);
            let breakup = 0.55 + 0.45 * fog_noise(input.uv * 90.0);
            let frost = clamp(accumulation * top * breakup, 0.0, 0.92);
            let frost_colour = mix(vec3(0.04, 0.05, 0.07),
                vec3(0.88, 0.91, 0.96), daylight);
            lit = mix(lit, frost_colour, frost);
            let glint = precipitation_hash(floor(input.uv * vec2(700.0, 500.0)));
            lit += vec3(1.0) * smoothstep(0.992, 0.999, glint)
                * frost * daylight * 0.6;
        }
    }
    // Snow settling on the ground: upward pavement and terrain
    // whiten as snow falls, blue in shadow, bright in sun.
    if ground_surface > 0.0 && camera.lighting.w > 0.01 && n.y > 0.5 {
        let settle = clamp(camera.lighting.w * 0.85, 0.0, 0.9)
            * smoothstep(0.5, 0.9, n.y);
        let snow_colour = mix(vec3(0.03, 0.04, 0.06),
            vec3(0.92, 0.94, 0.98), daylight);
        lit = mix(lit, snow_colour, settle);
    }
    // Rain splashes: expanding rings on flat ground near the
    // camera, anchored to world cells so they stay put.
    if camera.lighting.z > 0.0 && ground_surface > 0.0 && n.y > 0.6 {
        let distance = length(input.camera_relative_position);
        if distance < 80.0 {
            let world_xz = input.camera_relative_position.xz + camera.ground.xy;
            let cell_size = 0.45;
            let cell = floor(world_xz / cell_size);
            let seed = precipitation_hash(cell + vec2(9.0, 4.0));
            if seed < camera.lighting.z {
                let centre = vec2(
                    precipitation_hash(cell + vec2(1.0, 8.0)),
                    precipitation_hash(cell + vec2(6.0, 2.0)),
                );
                let phase = fract(camera.world.z * (1.4 + seed) + seed * 11.0);
                let radius = phase * 0.17;
                let d = length(fract(world_xz / cell_size) - centre) * cell_size;
                let ring = (1.0 - smoothstep(0.0, 0.035, abs(d - radius))) * (1.0 - phase);
                let fade = 1.0 - smoothstep(25.0, 80.0, distance);
                lit += sky_lut_colour(vec3(0.0, 1.0, 0.0)) * ring
                    * camera.lighting.z * fade * mix(0.03, 0.11, daylight);
            }
        }
    }
    // Baked lightmaps settle before dynamic floodlights add
    // on top. Multiply-mode lightmaps are mostly black, and
    // applying them after the floodlights turned lit apron
    // concrete strips pure black at night.
    if emission_enabled {
        let night = 1.0 - daylight;
        // Night textures are authored near full white on
        // facades, but ground lightmaps carry the actual dark
        // night appearance. Seating at a twentieth turned lit
        // apron concrete pure black; a third keeps windows
        // brightest without erasing the ground.
        let seated = emission * mix(1.0, 0.24, night);
        switch emission_mode {
            case 0u: { lit += seated; }
            case 1u: { lit += seated * night; }
            case 2u: { lit = mix(lit, seated, night * 0.5); }
            default: {
                // Multiply lightmaps are black away from lit
                // windows. At face value they erase night
                // ambient too, leaving black bands across lit
                // aprons, so keep a floor under the multiply.
                lit = mix(lit, lit * max(emission, vec3(0.32)), night);
            }
        }
    }
    let cluster = light_clusters[cluster_index(
        input.position.xy, length(input.camera_relative_position))];
    for (var i = 0u; i < cluster.y; i += 1u) {
        let light = clustered_lights[light_indices[cluster.x + i]];
        if light[2].w <= 0.0 { continue; }
        let offset = light[0].xyz - input.camera_relative_position;
        let distance = length(offset);
        if distance < 0.001 || distance >= light[0].w { continue; }
        let direction = offset / distance;
        let cone = select(smoothstep(light[1].w, light[3].x, dot(-direction, light[1].xyz)), 1.0, light[3].z > 0.5);
        // Pool shaping: a cubic edge and a softened near field
        // keep the pool bright at the stand and falling to
        // dark between masts, instead of one even sheet of
        // light across the whole apron.
        let edge = pow(max(1.0 - distance / light[0].w, 0.0), 3.0);
        let falloff = edge / pow(max(distance, 6.0), light[3].y);
        // Wrap term: floodlight scatter and bounce lift the
        // fuselage side facing away from the mast a little,
        // instead of a hard terminator to pure black.
        let wrap = clamp((dot(n, direction) + 0.55) / 1.55, 0.0, 1.0);
        let diffuse = pow(wrap, 1.5) * cone * falloff;
        // Every surface answers local lights with specular and
        // clearcoat too, so apron floodlights streak down a
        // fuselage instead of only pooling on the ground.
        let lamp_specular = ggx_specular(n, view, direction, roughness, f0)
            + coat * ggx_specular(n, view, direction, 0.12, vec3(0.04));
        var response = colour.rgb * (1.0 - metal)
            + lamp_specular * 3.14159265;
        if blended {
            response *= alpha;
        }
        lit += response * light[2].rgb * light[2].w * diffuse / 12.56637;
    }
    let fogged = weather_fog(weather_volume(lit, input.camera_relative_position, input.position.xy), input.camera_relative_position, input.position.xy);
    let in_cockpit = camera.world.w > 0.5 && draw.settings.y < 0.5;
    var result = fogged;
    if !in_cockpit { result = precipitation(result, input.position.xy); }
    // Scene alpha above 1 encodes the authored specular bloom
    // floor for the bloom extraction pass. Only near-opaque
    // pixels carry it, so blended materials keep real alpha.
    var out_alpha = colour.a;
    if colour.a > 0.99 && draw.surface2.y > 0.001 {
        out_alpha = 1.0 + clamp(draw.surface2.y, 0.0, 1.0);
    }
    return vec4(photo_grade(result), out_alpha);
}
