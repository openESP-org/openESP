// Sun shadow cascades, bound with the camera uniform at
// group 0 so receivers need no extra bind group. The including
// shader declares the camera uniform; this file adds the map
// array and lookup. Three cascades, 190 m, 650 m and 2 km
// radii, blended at their borders.
@group(0) @binding(1) var shadow_map: texture_depth_2d_array;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

fn cascade_factor(
    layer: i32,
    matrix: mat4x4<f32>,
    strength: f32,
    texel_world: f32,
    depth_range: f32,
    position: vec3<f32>,
    normal: vec3<f32>,
) -> vec2<f32> {
    // Returns (lit fraction, border fade). Offset along the
    // normal by about a texel and a half so a surface does not
    // shadow itself at grazing sun angles.
    let clip = matrix * vec4(position + normal * texel_world * 1.5, 1.0);
    let uv = clip.xy * vec2(0.5, -0.5) + vec2(0.5);
    if clip.z < 0.0 || clip.z > 1.0 { return vec2(1.0, 0.0); }
    let edge = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    let fade = smoothstep(0.0, 0.05, edge);
    if fade <= 0.001 { return vec2(1.0, 0.0); }
    let ndotl = clamp(dot(normal, normalize(camera.sun.xyz)), 0.0, 1.0);
    let bias = texel_world * (1.0 + 2.0 * (1.0 - ndotl)) / depth_range;
    let texel_uv = 1.0 / f32(textureDimensions(shadow_map).x);
    // Wider PCF on far cascades, where one texel is metres.
    let radius = select(1, 2, layer > 0);
    var lit = 0.0;
    var taps = 0.0;
    for (var y = -2; y <= 2; y += 1) {
        for (var x = -2; x <= 2; x += 1) {
            if abs(x) > radius || abs(y) > radius { continue; }
            lit += textureSampleCompare(
                shadow_map,
                shadow_sampler,
                uv + vec2(f32(x), f32(y)) * texel_uv,
                layer,
                clip.z - bias,
            );
            taps += 1.0;
        }
    }
    lit /= taps;
    return vec2(1.0 - strength * (1.0 - lit), fade);
}

// Fraction of direct sunlight reaching a camera-relative point:
// 1 in full sun, lower in shadow. Ambient stays the caller's
// business; this only gates the direct term, like cloud shadow.
fn shadow_factor(position: vec3<f32>, normal: vec3<f32>) -> f32 {
    if camera.shadow.x <= 0.001 { return 1.0; }
    let near = cascade_factor(0, camera.shadow_view_projection,
        camera.shadow.x, camera.shadow.y, camera.shadow.z,
        position, normal);
    if near.y > 0.99 { return near.x; }
    let mid_params = camera.shadow_params[0];
    let mid = cascade_factor(1, camera.shadow_cascades[0],
        mid_params.w, mid_params.x, mid_params.y, position, normal);
    var result = mix(mid.x, near.x, near.y);
    if mid.y <= 0.99 {
        let far_params = camera.shadow_params[1];
        let far = cascade_factor(2, camera.shadow_cascades[1],
            far_params.w, far_params.x, far_params.y, position, normal);
        result = mix(mix(far.x, mid.x, mid.y), near.x, near.y);
    }
    return result;
}
