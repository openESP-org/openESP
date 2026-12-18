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
struct Cascade { matrix: mat4x4<f32> }
@group(0) @binding(1) var<uniform> cascade: Cascade;
@group(1) @binding(0) var<uniform> draw: Draw;
@group(1) @binding(1) var diffuse_texture: texture_2d<f32>;
@group(1) @binding(2) var texture_sampler: sampler;

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex fn vs_main(
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
) -> Output {
    var out: Output;
    out.position = cascade.matrix * draw.model * vec4(position, 1.0);
    out.uv = vec2(uv.x, select(uv.y, 1.0 - uv.y, draw.settings.x > 0.0));
    return out;
}

// Depth only, but alpha-tested materials (fences, antennae,
// tree cards in scenery) must not cast solid rectangles.
@fragment fn fs_main(input: Output) {
    let alpha = textureSample(diffuse_texture, texture_sampler, input.uv).a
        * draw.diffuse.a;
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
}
