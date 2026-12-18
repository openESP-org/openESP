// Autogen shadow casters: same instancing as autogen.wgsl,
// depth only, cascade matrix at group 0 binding 1.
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
struct Cascade { matrix: mat4x4<f32> }
struct AutogenUniform { camera_position: vec4<f32> }
@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<uniform> cascade: Cascade;
@group(1) @binding(0) var<uniform> autogen: AutogenUniform;

struct Instance {
    @location(2) centre: vec3<f32>,
    @location(3) size: vec3<f32>,
    @location(4) axis: vec2<f32>,
    @location(5) colour: vec3<f32>,
}

fn rotate(axis: vec2<f32>, local: vec2<f32>) -> vec2<f32> {
    let across = vec2(-axis.y, axis.x);
    return axis * local.x + across * local.y;
}

@vertex fn vs_building_shadow(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    instance: Instance,
) -> @builtin(position) vec4<f32> {
    let scaled = position * instance.size;
    let ground = rotate(instance.axis, scaled.xz);
    let world = instance.centre + vec3(ground.x, scaled.y, ground.y);
    let local = world - autogen.camera_position.xyz;
    return cascade.matrix * vec4(local, 1.0);
}

@vertex fn vs_tree_shadow(
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    instance: Instance,
) -> @builtin(position) vec4<f32> {
    let scaled = vec3(position.x * instance.size.x,
        position.y * instance.size.y, position.z * instance.size.z);
    let ground = rotate(instance.axis, scaled.xz);
    let world = instance.centre + vec3(ground.x, scaled.y, ground.y);
    let local = world - autogen.camera_position.xyz;
    return cascade.matrix * vec4(local, 1.0);
}

@fragment fn fs_shadow() {}
