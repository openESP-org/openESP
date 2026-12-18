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
struct Sprite {
    position: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    colour: vec4<f32>,
    uv: vec4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> sprite: Sprite;
@group(1) @binding(1) var image: texture_2d<f32>;
@group(1) @binding(2) var image_sampler: sampler;
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}
@vertex fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    let corners = array(vec2(-1.0,-1.0), vec2(1.0,-1.0), vec2(1.0,1.0),
                        vec2(-1.0,-1.0), vec2(1.0,1.0), vec2(-1.0,1.0));
    let corner = corners[index];
    var out: VertexOutput;
    out.position = camera.view_projection * vec4(sprite.position.xyz + corner.x * sprite.right.xyz + corner.y * sprite.up.xyz, 1.0);
    let uv = mix(sprite.uv.xy, sprite.uv.zw, vec2((corner.x + 1.0) * 0.5, (1.0 - corner.y) * 0.5));
    out.uv = vec2(uv.x, select(uv.y, 1.0 - uv.y, sprite.position.w > 0.5));
    return out;
}
@fragment fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(image, image_sampler, input.uv);
    let alpha = select(texel.a * sprite.colour.a, sprite.colour.a, sprite.right.w > 0.5);
    var colour = texel.rgb * sprite.colour.rgb;
    // Lamp core glow. The HDR bloom pyramid does the wide
    // skirt now; this only lifts the sprite centre, windowed
    // to zero at the quad edge so the billboard rectangle
    // never shows as a grey card against the night sky.
    let night = 1.0 - smoothstep(-0.10, 0.18, camera.sun.y);
    var out_alpha = alpha;
    if night > 0.01 {
        let d = length(input.uv - vec2(0.5)) * 2.0;
        let window = pow(clamp(1.0 - d * d, 0.0, 1.0), 2.0);
        let halo = (exp(-d * d * 5.5) * 0.30 + exp(-d * d * 1.6) * 0.07)
            * window;
        colour += sprite.colour.rgb * halo * night * sprite.colour.a;
        out_alpha = clamp(alpha + halo * night * sprite.colour.a, 0.0, 1.0);
    }
    return vec4(colour, out_alpha);
}
