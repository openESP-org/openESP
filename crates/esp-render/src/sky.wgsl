struct Camera {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    sun: vec4<f32>,
    lighting: vec4<f32>,
    clouds: array<vec4<f32>, 3>,
    world: vec4<f32>,
    spotlights: array<mat4x4<f32>, 8>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
// Reduced-resolution cloud colour (premultiplied) and mean cloud
// distance as a fraction of the 40 km march range. Only the composite
// entry point reads these; the direct and march entry points do not.
@group(1) @binding(0) var cloud_colour: texture_2d<f32>;
@group(1) @binding(1) var cloud_distance: texture_2d<f32>;

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
    @location(1) uv: vec2<f32>,
}
@vertex fn vs_main(@builtin(vertex_index) index: u32) -> Output {
    let p = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0))[index];
    var out: Output;
    out.position = vec4(p, 0.0, 1.0);
    out.ndc = p;
    out.uv = vec2(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn view_ray(ndc: vec2<f32>) -> vec3<f32> {
    let projected = camera.inverse_view_projection * vec4(ndc, 1.0, 1.0);
    return normalize(projected.xyz / projected.w);
}

// Single scattering in a spherical atmosphere. Distances and coefficients are
// in metres; the secondary optical depth uses a local exponential approximation.
fn atmosphere(ray: vec3<f32>, sun: vec3<f32>) -> vec3<f32> {
    let earth = 6360000.0;
    let atmosphere = 6460000.0;
    let origin = vec3(0.0, earth + max(camera.sun.w, 1.0), 0.0);
    let b = dot(origin, ray);
    let distance = max(-b + sqrt(max(b*b - dot(origin, origin) + atmosphere*atmosphere, 0.0)), 0.0);
    let ground_disc = b*b - dot(origin, origin) + earth*earth;
    var limit = distance;
    if ground_disc >= 0.0 && -b - sqrt(ground_disc) > 0.0 {
        limit = min(limit, -b - sqrt(ground_disc));
    }
    let beta_r = vec3(5.8e-6, 13.5e-6, 33.1e-6);
    let beta_m = vec3(4e-6);
    var depth_r = 0.0;
    var depth_m = 0.0;
    var scatter_r = vec3(0.0);
    var scatter_m = vec3(0.0);
    for (var i = 0; i < 12; i += 1) {
        let t0 = f32(i) / 12.0;
        let t1 = f32(i + 1) / 12.0;
        let start = t0 * t0 * limit;
        let end = t1 * t1 * limit;
        let step = end - start;
        let p = origin + ray * ((start + end) * 0.5);
        let height = max(length(p) - earth, 0.0);
        let local_up = p / length(p);
        let density_r = exp(-height / 8000.0);
        let density_m = exp(-height / 1200.0);
        depth_r += density_r * step;
        depth_m += density_m * step;
        let sun_cos = dot(local_up, sun);
        let sun_ground = dot(p, sun) * dot(p, sun) - dot(p, p) + earth * earth;
        if sun_ground > 0.0 && dot(p, sun) < 0.0 { continue; }
        let air_mass = 1.0 / max(sun_cos + 0.08, 0.08);
        let sun_r = density_r * 8000.0 * air_mass;
        let sun_m = density_m * 1200.0 * air_mass;
        let attenuation = exp(-beta_r * (depth_r + sun_r) - beta_m * (depth_m + sun_m));
        scatter_r += attenuation * density_r * step;
        scatter_m += attenuation * density_m * step;
    }
    let mu = dot(ray, sun);
    let rayleigh_phase = 3.0 / (16.0 * 3.14159265) * (1.0 + mu * mu);
    let g = 0.76;
    let mie_phase = 3.0 / (8.0 * 3.14159265) * (1.0 - g*g) * (1.0 + mu*mu)
        / ((2.0 + g*g) * pow(max(1.0 + g*g - 2.0*g*mu, 0.001), 1.5));
    let radiance = 20.0 * (scatter_r * beta_r * rayleigh_phase + scatter_m * beta_m * mie_phase);
    let sun_disc = smoothstep(0.99990, 0.99996, mu) * smoothstep(-0.02, 0.01, sun.y);
    return vec3(1.0) - exp(-radiance - vec3(sun_disc * 6.0));
}

fn finish(color_in: vec3<f32>, ray: vec3<f32>, sun: vec3<f32>, screen: vec2<f32>) -> vec4<f32> {
    var color = color_in;
    if camera.lighting.y > 0.0 {
        let daylight = smoothstep(-0.105, 0.087, sun.y);
        let haze = (1.0 - exp(-5000.0 / max(camera.lighting.y, 1.0))) * exp(-max(ray.y, 0.0) * 6.0);
        color = mix(color, mix(vec3(0.015, 0.02, 0.03), vec3(0.57, 0.64, 0.70), daylight), haze);
    }
    return vec4(precipitation(color, screen), 1.0);
}

// Full-resolution path: march inline, as before the reduced pass existed.
@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let ray = view_ray(input.ndc);
    let sun = normalize(camera.sun.xyz);
    var color = atmosphere(ray, sun);
    for (var i = 0; i < 3; i += 1) {
        let index = select(2 - i, i, ray.y < 0.0);
        let cloud = cloud_layer(ray, sun, camera.clouds[index], index, 40000.0).colour;
        color = color * (1.0 - cloud.a) + cloud.rgb;
    }
    return finish(color, ray, sun, input.position.xy);
}

struct CloudOutput {
    @location(0) colour: vec4<f32>,
    @location(1) distance: f32,
}

// Reduced-resolution march. Layers composite back to front into one
// premultiplied colour, so the full-resolution sky only blends once.
@fragment fn fs_clouds(input: Output) -> CloudOutput {
    let ray = view_ray(input.ndc);
    let sun = normalize(camera.sun.xyz);
    var colour = vec3(0.0);
    var alpha = 0.0;
    var weighted_distance = 0.0;
    for (var i = 0; i < 3; i += 1) {
        let index = select(2 - i, i, ray.y < 0.0);
        let cloud = cloud_layer(ray, sun, camera.clouds[index], index, 40000.0);
        colour = colour * (1.0 - cloud.colour.a) + cloud.colour.rgb;
        weighted_distance = weighted_distance * (1.0 - cloud.colour.a)
            + cloud.colour.a * cloud.distance;
        alpha = alpha * (1.0 - cloud.colour.a) + cloud.colour.a;
    }
    var out: CloudOutput;
    out.colour = vec4(colour, alpha);
    // Empty sky reports the far plane so edge taps read as background.
    out.distance = select(1.0, weighted_distance / max(alpha, 0.001) / 40000.0, alpha > 0.001);
    return out;
}

// Bilateral upsample: bilinear weights cut by cloud-distance
// disagreement with the nearest tap, so a near cloud edge does not
// bleed over sky (or a far deck) while smooth regions stay bilinear.
fn upsampled_clouds(uv: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(cloud_colour));
    let texel = uv * dims - 0.5;
    let base = floor(texel);
    let frac = texel - base;
    let nearest = clamp(vec2<i32>(round(texel)), vec2(0), vec2<i32>(dims) - 1);
    let reference = textureLoad(cloud_distance, nearest, 0).r;
    var sum = vec4(0.0);
    var weight_sum = 0.0;
    for (var y = 0; y < 2; y += 1) {
        for (var x = 0; x < 2; x += 1) {
            let offset = vec2(f32(x), f32(y));
            let coord = clamp(vec2<i32>(base + offset), vec2(0), vec2<i32>(dims) - 1);
            let spatial = (1.0 - abs(frac.x - offset.x)) * (1.0 - abs(frac.y - offset.y));
            let distance = textureLoad(cloud_distance, coord, 0).r;
            let scale = 0.15 * reference + 0.005;
            let range = exp(-pow((distance - reference) / scale, 2.0));
            let weight = spatial * range;
            sum += weight * textureLoad(cloud_colour, coord, 0);
            weight_sum += weight;
        }
    }
    return sum / max(weight_sum, 0.0001);
}

@fragment fn fs_composite(input: Output) -> @location(0) vec4<f32> {
    let ray = view_ray(input.ndc);
    let sun = normalize(camera.sun.xyz);
    let cloud = upsampled_clouds(input.uv);
    let color = atmosphere(ray, sun) * (1.0 - cloud.a) + cloud.rgb;
    return finish(color, ray, sun, input.position.xy);
}
