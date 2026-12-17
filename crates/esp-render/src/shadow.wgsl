// Sun shadow map, bound with the camera uniform at group 0 so
// receivers need no extra bind group. The including shader
// declares the camera uniform; this file adds the map and lookup.
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

// Fraction of direct sunlight reaching a camera-relative point:
// 1 in full sun, lower in shadow. Ambient stays the caller's
// business; this only gates the direct term, like cloud shadow.
fn shadow_factor(position: vec3<f32>, normal: vec3<f32>) -> f32 {
    let strength = camera.shadow.x;
    if strength <= 0.001 { return 1.0; }
    // Offset along the normal by about a texel and a half so a
    // surface does not shadow itself at grazing sun angles.
    let texel_world = camera.shadow.y;
    let clip = camera.shadow_view_projection
        * vec4(position + normal * texel_world * 1.5, 1.0);
    let uv = clip.xy * vec2(0.5, -0.5) + vec2(0.5);
    if clip.z < 0.0 || clip.z > 1.0 { return 1.0; }
    // Fade at the map border instead of a hard shadow edge where
    // the frustum ends.
    let edge = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    let fade = smoothstep(0.0, 0.04, edge);
    if fade <= 0.001 { return 1.0; }
    let ndotl = clamp(dot(normal, normalize(camera.sun.xyz)), 0.0, 1.0);
    let bias = texel_world * (1.0 + 2.0 * (1.0 - ndotl)) / camera.shadow.z;
    let texel_uv = 1.0 / f32(textureDimensions(shadow_map).x);
    var lit = 0.0;
    for (var y = -1; y <= 1; y += 1) {
        for (var x = -1; x <= 1; x += 1) {
            lit += textureSampleCompare(
                shadow_map,
                shadow_sampler,
                uv + vec2(f32(x), f32(y)) * texel_uv,
                clip.z - bias,
            );
        }
    }
    lit /= 9.0;
    return 1.0 - strength * fade * (1.0 - lit);
}
