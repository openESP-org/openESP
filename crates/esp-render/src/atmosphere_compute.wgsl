// Compute generation for the atmosphere LUTs and froxel volume.
// One scattering model: Rayleigh plus Mie with exponential
// density, Hillaire 2020 LUT shapes. The sky-view integral uses
// the transmittance and multiple-scattering LUTs written by the
// earlier dispatches in the same encoder.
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
@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var transmittance_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var multiscatter_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(3) var sky_view_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var froxel_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(5) var transmittance_in: texture_2d<f32>;
@group(0) @binding(6) var multiscatter_in: texture_2d<f32>;
@group(0) @binding(7) var shadow_map: texture_depth_2d_array;
@group(0) @binding(8) var lut_sampler: sampler;
@group(0) @binding(9) var sky_view_in: texture_2d<f32>;

const BETA_R: vec3<f32> = vec3(5.8e-6, 13.5e-6, 33.1e-6);

fn beta_m() -> vec3<f32> {
    // Turbidity from visibility: murk is Mie scattering.
    let murk = clamp(12000.0 / max(camera.lighting.y, 200.0), 0.35, 14.0);
    return vec3(3.9e-6) * murk * camera.atmosphere.z;
}

fn optical_depth(height: f32, sun_cos: f32) -> vec3<f32> {
    // Chapman-like air mass with earth curvature softening.
    let air_mass = 1.0 / max(sun_cos + 0.12 * exp(-max(sun_cos, 0.0) * 4.0), 0.045);
    let rayleigh = 8000.0 * exp(-height / 8000.0) * air_mass;
    let mie = 1200.0 * exp(-height / 1200.0) * air_mass;
    return BETA_R * rayleigh + beta_m() * mie;
}

@compute @workgroup_size(8, 8)
fn transmittance_main(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= 256u || id.y >= 64u { return; }
    let sun_cos = f32(id.x) / 255.0 * 2.0 - 1.0;
    let height = f32(id.y) / 63.0 * 20000.0;
    let transmittance = exp(-optical_depth(height, sun_cos));
    textureStore(transmittance_out, vec2<i32>(id.xy),
        vec4(transmittance, 1.0));
}

@compute @workgroup_size(8, 8)
fn multiscatter_main(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= 32u || id.y >= 32u { return; }
    let sun_cos = f32(id.x) / 31.0 * 2.0 - 1.0;
    let height = f32(id.y) / 31.0 * 20000.0;
    // Isotropic multiple scattering approximation: the fraction
    // of sun light the atmosphere returns as ambient, blue in
    // clear air, grey and brighter under murk and overcast.
    let depth = optical_depth(height, sun_cos);
    let returned = (vec3(1.0) - exp(-depth * 2.2)) * exp(-depth * 0.35);
    let cover = camera.atmosphere.y;
    let colour = mix(returned * vec3(0.55, 0.68, 0.95),
        vec3(dot(returned, vec3(0.33))) * vec3(0.92, 0.95, 1.0), cover);
    textureStore(multiscatter_out, vec2<i32>(id.xy), vec4(colour, 1.0));
}

fn transmittance_at(height: f32, sun_cos: f32) -> vec3<f32> {
    let uv = vec2(clamp(sun_cos * 0.5 + 0.5, 0.0, 1.0),
        clamp(height / 20000.0, 0.0, 1.0));
    return textureSampleLevel(transmittance_in, lut_sampler, uv, 0.0).rgb;
}

fn multiscatter_at(height: f32, sun_cos: f32) -> vec3<f32> {
    let uv = vec2(clamp(sun_cos * 0.5 + 0.5, 0.0, 1.0),
        clamp(height / 20000.0, 0.0, 1.0));
    return textureSampleLevel(multiscatter_in, lut_sampler, uv, 0.0).rgb;
}

@compute @workgroup_size(8, 8)
fn sky_view_main(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= 200u || id.y >= 100u { return; }
    let sun = normalize(camera.sun.xyz);
    let azimuth = (f32(id.x) / 199.0 - 0.5) * 6.2831853;
    let v = 1.0 - f32(id.y) / 99.0;
    let signed = v * 2.0 - 1.0;
    let elevation = sign(signed) * signed * signed;
    let horizontal = sqrt(max(1.0 - elevation * elevation, 0.0));
    let sun_flat = normalize(vec3(sun.x, 0.0, sun.z) + vec3(0.0001, 0.0, 0.0));
    let side = cross(vec3(0.0, 1.0, 0.0), sun_flat);
    let ray = normalize(sun_flat * (cos(azimuth) * horizontal)
        + side * (sin(azimuth) * horizontal)
        + vec3(0.0, elevation, 0.0));
    let height0 = max(camera.sun.w, 1.0);
    // View path integral, quadratic step distribution toward
    // the horizon where the optical depth lives.
    let limit = select(120000.0, 25000.0, ray.y < 0.0);
    var depth = vec3(0.0);
    var scatter = vec3(0.0);
    let mu = dot(ray, sun);
    let rayleigh_phase = 3.0 / (16.0 * 3.14159265) * (1.0 + mu * mu);
    let g = 0.76;
    let mie_phase = 3.0 / (8.0 * 3.14159265) * (1.0 - g * g)
        * (1.0 + mu * mu)
        / ((2.0 + g * g) * pow(max(1.0 + g * g - 2.0 * g * mu, 0.001), 1.5));
    for (var i = 0; i < 24; i += 1) {
        let t0 = f32(i) / 24.0;
        let t1 = f32(i + 1) / 24.0;
        let start = t0 * t0 * limit;
        let end = t1 * t1 * limit;
        let step = end - start;
        let mid = (start + end) * 0.5;
        let height = max(height0 + ray.y * mid, 0.0);
        let density_r = exp(-height / 8000.0);
        let density_m = exp(-height / 1200.0);
        depth += (BETA_R * density_r + beta_m() * density_m) * step;
        let sun_t = transmittance_at(height, sun.y);
        let multi = multiscatter_at(height, sun.y);
        let attenuation = exp(-depth) * sun_t;
        scatter += attenuation
            * (BETA_R * density_r * rayleigh_phase
                + beta_m() * density_m * mie_phase) * step
            + exp(-depth) * multi
                * (BETA_R * density_r + beta_m() * density_m) * step * 0.6;
    }
    var colour = scatter * 8.0;
    if sun.y < 0.0 {
        colour *= clamp(exp(sun.y * 13.0), 0.008, 1.0);
    }
    // Overcast: cloud deck replaces the scattering sky with a
    // grey dome, brighter overhead, darker at the horizon, with
    // a soft sun glow through thin spots. This is what stops
    // overcast reading brown-grey: the dome stays neutral blue
    // grey and the horizon does not keep clear-sky warmth.
    let cover = camera.atmosphere.y;
    if cover > 0.01 {
        let daylight = daylight_factor(sun.y);
        let dome = mix(vec3(0.30, 0.34, 0.40), vec3(0.52, 0.56, 0.62),
            clamp(ray.y, 0.0, 1.0));
        var overcast = dome * daylight;
        overcast += vec3(0.55, 0.52, 0.46)
            * pow(max(mu, 0.0), 6.0) * daylight * (1.0 - cover * 0.7);
        overcast += vec3(0.006, 0.004, 0.002)
            * night_factor(sun.y) * exp(-max(ray.y, 0.0) * 5.0);
        colour = mix(colour, overcast, cover * 0.92);
    }
    let night = night_factor(sun.y);
    colour += vec3(0.0035, 0.0024, 0.0014) * night
        * exp(-abs(ray.y) * 7.0);
    textureStore(sky_view_out, vec2<i32>(id.xy), vec4(colour, 1.0));
}

fn shadow_visibility(position: vec3<f32>) -> f32 {
    // One tap per cascade, finest first; froxels are soft
    // enough that PCF would only cost bandwidth.
    let matrices = array<mat4x4<f32>, 3>(
        camera.shadow_view_projection,
        camera.shadow_cascades[0],
        camera.shadow_cascades[1]);
    let strengths = array<f32, 3>(
        camera.shadow.x, camera.shadow_params[0].w,
        camera.shadow_params[1].w);
    for (var layer = 0; layer < 3; layer += 1) {
        if strengths[layer] <= 0.001 { continue; }
        let clip = matrices[layer] * vec4(position, 1.0);
        let uv = clip.xy * vec2(0.5, -0.5) + vec2(0.5);
        if clip.z < 0.0 || clip.z > 1.0
            || uv.x < 0.02 || uv.x > 0.98 || uv.y < 0.02 || uv.y > 0.98 {
            continue;
        }
        let texel = vec2<i32>(uv * 2048.0);
        let stored = textureLoad(shadow_map, texel, layer, 0);
        let lit = select(0.0, 1.0, clip.z - 0.0015 <= stored);
        return 1.0 - strengths[layer] * (1.0 - lit);
    }
    return 1.0;
}

fn froxel_hash(p: vec2<f32>) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = precipitation_hash(cell);
    let b = precipitation_hash(cell + vec2(1.0, 0.0));
    let c = precipitation_hash(cell + vec2(0.0, 1.0));
    let d = precipitation_hash(cell + vec2(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

@compute @workgroup_size(4, 4, 4)
fn froxel_main(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= 32u || id.y >= 18u || id.z >= 32u { return; }
    let ndc = vec2(
        (f32(id.x) + 0.5) / 32.0 * 2.0 - 1.0,
        1.0 - (f32(id.y) + 0.5) / 18.0 * 2.0);
    let projected = camera.inverse_view_projection * vec4(ndc, 1.0, 1.0);
    let ray = normalize(projected.xyz / projected.w);
    let sun = normalize(camera.sun.xyz);
    let visibility = max(camera.lighting.y, 30.0);
    // Aerial perspective floor: even a clear day has enough
    // aerosol that terrain kilometres away blue-shifts toward
    // the horizon colour. Without the floor the distant tree
    // line stayed a hard grey strip under a blue sky.
    let sigma0 = 3.912 / min(visibility, 40000.0);
    let scale = clamp(visibility * 0.06, 45.0, 1400.0);
    let mu = dot(ray, sun);
    let g = 0.65;
    let phase = (1.0 - g * g)
        / pow(max(1.0 + g * g - 2.0 * g * mu, 0.02), 1.5);
    let daylight = daylight_factor(sun.y);
    let cover = camera.atmosphere.y;
    // Cumulative integration from the camera to this slice.
    var transmittance = 1.0;
    var inscatter = vec3(0.0);
    for (var slice = 0u; slice <= id.z; slice += 1u) {
        let s0 = f32(slice) / 32.0;
        let s1 = f32(slice + 1u) / 32.0;
        let start = 2.0 * pow(3000.0, s0);
        let end = 2.0 * pow(3000.0, s1);
        let mid = (start + end) * 0.5;
        let position = ray * mid;
        let height = max(camera.sun.w + position.y, 0.0);
        let world_xz = position.xz + camera.ground.xy;
        let drift = vec2(camera.rain.x, camera.rain.z)
            * camera.world.z * 0.02;
        let patchiness = froxel_hash(world_xz / 900.0 + drift) * 0.65
            + froxel_hash(world_xz / 260.0 - drift * 1.7) * 0.35;
        let patch_strength = clamp(6000.0 / visibility, 0.12, 0.85);
        let density = mix(1.0, 0.35 + 1.3 * patchiness, patch_strength);
        let sigma = sigma0 * exp(-height / scale) * density;
        let segment = 1.0 - exp(-sigma * (end - start));
        // In-scatter: sky ambient plus sun forward lobe gated
        // by the shadow map, which is the light shaft term.
        // Fog in-scatter takes the sky-view LUT colour along
        // this ray, so distant terrain melts into the same
        // horizon the sky pass draws instead of a grey strip.
        let sun_flat = normalize(vec3(sun.x, 0.0, sun.z) + vec3(0.0001, 0.0, 0.0));
        let ray_flat = normalize(vec3(ray.x, 0.0, ray.z) + vec3(0.0001, 0.0, 0.0));
        let azimuth = atan2(
            dot(cross(sun_flat, ray_flat), vec3(0.0, 1.0, 0.0)),
            dot(sun_flat, ray_flat));
        let elevation = 0.5 + 0.5 * sign(ray.y) * sqrt(abs(ray.y));
        let sky = textureSampleLevel(sky_view_in, lut_sampler,
            vec2(azimuth / 6.2831853 + 0.5, 1.0 - elevation), 0.0).rgb;
        let shaft = shadow_visibility(position);
        let sun_colour = exp(-vec3(0.016, 0.042, 0.105)
            / max(sun.y + 0.08, 0.08));
        var source = sky * 1.15
            + sun_colour * phase * 0.16 * daylight
                * (1.0 - cover * 0.85) * shaft;
        source += vec3(0.008, 0.005, 0.0025) * night_factor(sun.y);
        inscatter += transmittance * segment * source;
        transmittance *= 1.0 - segment;
        if transmittance < 0.002 { break; }
    }
    textureStore(froxel_out, vec3<i32>(id), vec4(inscatter, transmittance));
}
