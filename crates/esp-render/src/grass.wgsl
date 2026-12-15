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
}
struct Grass {
    // Snapped centre (x, z), radius in metres, fade 0..1.
    centre: vec4<f32>,
    // Exact camera position (x, z, height above ground), unused.
    camera_position: vec4<f32>,
    exclusion_origin: array<vec4<f32>, 16>,
    exclusion_size: array<vec4<f32>, 16>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> grass: Grass;

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) shade: f32,
    @location(1) height: f32,
    @location(2) distance: f32,
    @location(3) ray: vec3<f32>,
}

fn grass_hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3(p.xyx) * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}

// One instanced cross quad per clump. Placement is a jittered grid
// snapped to world cells around the camera, so clumps stay planted
// as the camera moves and no instance buffer ever updates.
@vertex fn vs_main(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) instance: u32,
) -> Output {
    let grid = 96.0;
    let cell = vec2(f32(instance % 96u), f32(instance / 96u));
    let spacing = grass.centre.z * 2.0 / grid;
    let world_cell = floor(grass.centre.xy / spacing) + cell - grid * 0.5;
    let jitter = vec2(
        grass_hash(world_cell),
        grass_hash(world_cell + vec2(19.0, 7.0)),
    );
    let base = (world_cell + 0.15 + 0.7 * jitter) * spacing;
    // Patchiness: bare earth between grass patches, thinner where
    // the land class grows little and absent on water, pavement
    // and steep slopes. Blades sit on the terrain height.
    let field = field_sample(base);
    let patchiness = grass_hash(floor(base / 23.0));
    var scale = select(0.0, 0.55 + 0.7 * grass_hash(world_cell + vec2(3.0, 11.0)), patchiness > 0.32);
    scale *= smoothstep(0.02, 0.30, field.g) * (1.0 - field.b);
    if excluded(base, grass.exclusion_origin, grass.exclusion_size) {
        scale = 0.0;
    }
    let slope = vec2(
        field_sample(base + vec2(6.0, 0.0)).r - field.r,
        field_sample(base + vec2(0.0, 6.0)).r - field.r,
    ) / 6.0;
    scale *= 1.0 - smoothstep(0.55, 1.1, length(slope));
    // Two crossed quads, six vertices each.
    let quad = vertex / 6u;
    let corner = vertex % 6u;
    let side = array(-1.0, 1.0, -1.0, -1.0, 1.0, 1.0)[corner];
    let height = array(0.0, 0.0, 1.0, 1.0, 0.0, 1.0)[corner];
    let angle = grass_hash(world_cell + vec2(5.0, 23.0)) * 3.14159265
        + f32(quad) * 1.5707963;
    let direction = vec2(cos(angle), sin(angle));
    let width = 0.055 * scale * (1.0 - height * 0.75);
    // Wind sway grows toward the tip and travels in patches;
    // stronger wind bends blades further and gusts faster.
    let wind = clamp(camera.ground.w / 12.0, 0.0, 1.5);
    let sway = sin(camera.world.z * (1.7 + wind) + base.x * 0.08 + base.y * 0.05)
        * (0.03 + 0.07 * wind) * height * height;
    // World placement, rendered camera-relative like all geometry.
    let local = vec3(
        base.x - grass.camera_position.x + direction.x * side * width + sway
            - slope.x * height * 0.10 * scale,
        field.r + height * 0.45 * scale - grass.camera_position.z,
        base.y - grass.camera_position.y + direction.y * side * width + sway * 0.6
            - slope.y * height * 0.10 * scale,
    );
    var out: Output;
    out.position = camera.view_projection * vec4(local, 1.0);
    out.shade = 0.75 + 0.5 * grass_hash(world_cell + vec2(13.0, 2.0));
    out.height = height;
    out.distance = length(local);
    out.ray = normalize(local);
    return out;
}

@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let daylight = smoothstep(-0.105, 0.087, camera.sun.y);
    let base_colour = mix(vec3(0.05, 0.09, 0.03), vec3(0.16, 0.30, 0.09), input.height);
    var colour = base_colour * input.shade * mix(0.06, 1.0, daylight);
    // Cloud shadow and moonlight, matching the terrain lighting.
    colour *= 0.35 + 0.65 * daylight;
    if camera.moon.w > 0.01 {
        let night = 1.0 - smoothstep(-0.12, 0.02, camera.sun.y);
        colour += colour * vec3(0.55, 0.65, 0.85) * camera.moon.w * night * 0.6;
    }
    let fade = grass.centre.w * (1.0 - smoothstep(grass.centre.z * 0.65, grass.centre.z, input.distance));
    if fade <= 0.01 { discard; }
    if camera.lighting.y > 0.0 {
        let fog = 1.0 - exp(-3.912 * input.distance / max(camera.lighting.y, 1.0));
        colour = mix(colour, haze_colour(input.ray), fog);
    }
    return vec4(precipitation(colour, input.position.xy), fade);
}
