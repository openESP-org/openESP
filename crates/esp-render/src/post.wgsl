// HDR post pass: temporal resolve, then the photographic grade
// once, on the whole frame. The scene renders into RGBA16F linear
// radiance; this pass blends it with reprojected history (screen
// space for now, neighbourhood-clamped), writes the blended HDR
// frame back as next frame's history, and writes the graded
// display colour to the surface. Panel and menu overlay draw
// after this, in display space, so gauges are never tonemapped.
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
@group(1) @binding(0) var scene_texture: texture_2d<f32>;
@group(1) @binding(1) var history_texture: texture_2d<f32>;
@group(1) @binding(2) var post_sampler: sampler;
// History weight, texel width, texel height, bloom strength.
@group(1) @binding(3) var<uniform> post_params: vec4<f32>;
// Half-resolution SSAO factor, 1 is unoccluded.
@group(1) @binding(4) var ao_texture: texture_2d<f32>;
// Half-resolution bloom pyramid result, linear HDR.
@group(1) @binding(5) var bloom_texture: texture_2d<f32>;
// SSAO strength, unused, unused, unused.
@group(1) @binding(6) var<uniform> post_params2: vec4<f32>;

// grade.wgsl expects this hash for fog patchiness; the post pass
// only needs the grade itself.
fn precipitation_hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3(p.xyx) * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}
