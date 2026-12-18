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

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) colour: vec4<f32>,
    @location(2) seed: f32,
}

// One instanced billboard per particle. Camera right and up come
// from the view-projection rotation rows, exact enough for soft
// sprites and free.
@vertex fn vs_main(
    @builtin(vertex_index) index: u32,
    @location(0) centre: vec3<f32>,
    @location(1) size: f32,
    @location(2) colour: vec4<f32>,
    @location(3) seed: f32,
) -> Output {
    let corners = array(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
        vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0),
    );
    let corner = corners[index];
    let right = normalize(vec3(
        camera.view_projection[0][0],
        camera.view_projection[1][0],
        camera.view_projection[2][0],
    ));
    let up = normalize(vec3(
        camera.view_projection[0][1],
        camera.view_projection[1][1],
        camera.view_projection[2][1],
    ));
    var out: Output;
    out.position = camera.view_projection
        * vec4(centre + (right * corner.x + up * corner.y) * size, 1.0);
    out.uv = corner;
    out.colour = colour;
    out.seed = seed;
    return out;
}

fn aero_hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453);
}

fn aero_noise(p: vec2<f32>) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(aero_hash(cell), aero_hash(cell + vec2(1.0, 0.0)), u.x),
        mix(aero_hash(cell + vec2(0.0, 1.0)), aero_hash(cell + vec2(1.0, 1.0)), u.x),
        u.y,
    );
}

// Soft broken disc: noise eats the edge so a particle reads as a
// puff of spray or vapour, never a circle sprite.
@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let d = length(input.uv);
    if d > 1.0 { discard; }
    let breakup = aero_noise(input.uv * 2.6 + input.seed * 37.0) * 0.55
        + aero_noise(input.uv * 5.5 - input.seed * 17.0) * 0.45;
    let body = smoothstep(1.0, 0.15, d + (breakup - 0.5) * 0.55);
    let alpha = body * input.colour.a;
    if alpha < 0.003 { discard; }
    return vec4(input.colour.rgb, alpha);
}
