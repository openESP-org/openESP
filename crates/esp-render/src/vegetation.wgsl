// Shared ground field: terrain height, vegetation density and
// water flag rasterised from the terrain mesh, sampled bilinearly
// by hand because float textures are not filterable everywhere.
struct GroundField {
    // Minimum x, minimum z, square extent in metres, texels per side.
    bounds: vec4<f32>,
}
@group(2) @binding(0) var<uniform> ground_field: GroundField;
@group(2) @binding(1) var ground_texture: texture_2d<f32>;

fn field_sample(world_xz: vec2<f32>) -> vec4<f32> {
    let texels = ground_field.bounds.w;
    let uv = (world_xz - ground_field.bounds.xy) / ground_field.bounds.z;
    let texel = clamp(uv * texels - 0.5, vec2(0.0), vec2(texels - 1.0));
    let base = floor(texel);
    let frac = texel - base;
    let limit = vec2<i32>(i32(texels) - 1);
    let a = textureLoad(ground_texture, clamp(vec2<i32>(base), vec2(0), limit), 0);
    let b = textureLoad(ground_texture, clamp(vec2<i32>(base) + vec2(1, 0), vec2(0), limit), 0);
    let c = textureLoad(ground_texture, clamp(vec2<i32>(base) + vec2(0, 1), vec2(0), limit), 0);
    let d = textureLoad(ground_texture, clamp(vec2<i32>(base) + vec2(1, 1), vec2(0), limit), 0);
    return mix(mix(a, b, frac.x), mix(c, d, frac.x), frac.y);
}

// True when a point falls in any exclusion rectangle: runways,
// taxiways and aprons, each with its own margins. Origin is
// threshold x, z and heading sin, cos; size is length, half width,
// margin along and margin across.
fn excluded(
    base: vec2<f32>,
    origins: array<vec4<f32>, 16>,
    sizes: array<vec4<f32>, 16>,
) -> bool {
    for (var i = 0; i < 16; i += 1) {
        let size = sizes[i];
        if size.x <= 0.0 { continue; }
        let origin = origins[i];
        let offset = base - origin.xy;
        let along = offset.x * origin.z + offset.y * origin.w;
        let across = -offset.x * origin.w + offset.y * origin.z;
        if along > -size.z && along < size.x + size.z
            && abs(across) < size.y + size.w {
            return true;
        }
    }
    return false;
}
