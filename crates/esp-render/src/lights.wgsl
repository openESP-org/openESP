// Clustered forward lights, bound with the camera at group 0.
// Lights keep the old spotlight packing (position/range,
// direction/outer cone, colour/intensity, inner cone/falloff/
// point flag) so effect and floodlight producers did not change;
// only the count and the culling did. The CPU assigns each light
// to the frustum clusters its range sphere overlaps (16x9 tiles
// by 12 log-depth slices to 4 km) and the fragment walks only
// its own cluster, so an airfield can carry hundreds of lamps
// with specular response instead of eight uniform slots.
@group(0) @binding(3) var<storage, read> clustered_lights: array<mat4x4<f32>>;
@group(0) @binding(4) var<storage, read> light_clusters: array<vec2<u32>>;
@group(0) @binding(5) var<storage, read> light_indices: array<u32>;

fn cluster_index(screen: vec2<f32>, distance: f32) -> u32 {
    let tile = clamp(
        vec2<u32>(screen / max(camera.photo2.zw, vec2(1.0)) * vec2(16.0, 9.0)),
        vec2(0u), vec2(15u, 8u));
    let slice = u32(clamp(
        log(max(distance, 1.0) / 2.0) / log(4000.0 / 2.0) * 12.0,
        0.0, 11.0));
    return (slice * 9u + tile.y) * 16u + tile.x;
}
