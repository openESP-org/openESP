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
struct Grass {
    // Snapped centre (x, z), radius in metres, fade 0..1.
    centre: vec4<f32>,
    // Exact camera position (x, z, height above ground), unused.
    camera_position: vec4<f32>,
    exclusion_origin: array<vec4<f32>, 64>,
    exclusion_size: array<vec4<f32>, 64>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> grass: Grass;

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) shade: f32,
    @location(1) height: f32,
    @location(2) distance: f32,
    @location(3) ray: vec3<f32>,
    @location(4) seed: f32,
    @location(5) bend: f32,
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
    let grid = 128.0;
    let cell = vec2(f32(instance % 128u), f32(instance / 128u));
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
    // Wind in two travelling scales: broad gusts rolling across
    // the field with a smaller cross ripple, so the meadow moves
    // like water instead of every blade nodding together.
    let wind = clamp(camera.ground.w / 12.0, 0.0, 1.5);
    let gust = sin(camera.world.z * (0.9 + wind * 0.8) + base.x * 0.045 + base.y * 0.03)
        * 0.6
        + sin(camera.world.z * (2.3 + wind) + base.x * 0.21 - base.y * 0.13) * 0.4;
    let wind_dir = normalize(vec2(camera.rain.x, camera.rain.z) + vec2(0.001, 0.0));
    var bend = wind_dir * gust * (0.02 + 0.10 * wind) * height * height;
    var flatten = 0.0;
    // Aircraft interaction. Blades under the fuselage and wheels
    // flatten outward, the wake behind a moving aircraft stays
    // pressed down along its path, and prop or jet wash bends a
    // cone behind it. Strength fades as the aircraft climbs away,
    // so a glider settling onto grass visibly sits into it.
    if camera.interact.w > 0.0 {
        let aircraft = camera.interact.xy;
        let radius = max(camera.interact.z, 2.0);
        let height_above = max(camera.interact2.w, 0.0);
        let reach = 1.0 - smoothstep(2.0, 14.0, height_above);
        if reach > 0.001 {
            let offset = base - aircraft;
            let dist = length(offset);
            let body = 1.0 - smoothstep(radius * 0.35, radius * 1.15, dist);
            let outward = offset / max(dist, 0.001);
            bend += outward * body * 0.38 * height * reach;
            flatten = max(flatten, body * reach);
            // Wake segment trailing the velocity vector.
            let velocity = camera.interact2.xy;
            let speed = length(velocity);
            if speed > 1.0 {
                let trail = clamp(speed * 2.5, 4.0, 70.0);
                let back = -velocity / speed;
                let along = clamp(dot(offset, back), 0.0, trail);
                let wake_dist = length(offset - back * along);
                let wake_width = radius * (0.30 + 0.012 * along);
                let wake = (1.0 - smoothstep(wake_width * 0.4, wake_width, wake_dist))
                    * (1.0 - along / trail) * reach;
                bend += (velocity / speed) * wake * 0.30 * height;
                flatten = max(flatten, wake * 0.85);
                // Wash cone: air pushed backward and outward,
                // strongest at taxi power and takeoff roll.
                let wash = camera.interact2.z
                    * (1.0 - smoothstep(0.0, radius * 3.2, along))
                    * (1.0 - smoothstep(wake_width, wake_width * 3.0, wake_dist))
                    * reach;
                bend += back * wash * (0.25 + 0.35 * sin(camera.world.z * 14.0 + base.x)) * height;
                flatten = max(flatten, wash * 0.6);
            }
            // Ring of upright blades around the flattened patch:
            // the aircraft sits in the grass, not on a decal.
            let ring = smoothstep(radius * 0.9, radius * 1.25, dist)
                * (1.0 - smoothstep(radius * 1.25, radius * 1.8, dist));
            scale *= 1.0 + ring * reach * 0.35;
        }
    }
    let blade_height = height * 0.45 * scale * (1.0 - flatten * 0.82);
    // World placement, rendered camera-relative like all geometry.
    let local = vec3(
        base.x - grass.camera_position.x + direction.x * side * width + bend.x
            - slope.x * height * 0.10 * scale,
        field.r + blade_height - grass.camera_position.z,
        base.y - grass.camera_position.y + direction.y * side * width + bend.y
            - slope.y * height * 0.10 * scale,
    );
    var out: Output;
    out.position = camera.view_projection * vec4(local, 1.0);
    out.shade = 0.75 + 0.5 * grass_hash(world_cell + vec2(13.0, 2.0));
    out.seed = grass_hash(world_cell + vec2(29.0, 17.0));
    out.bend = flatten;
    out.height = height;
    out.distance = length(local);
    out.ray = normalize(local);
    return out;
}

@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let daylight = daylight_factor(camera.sun.y);
    let sun = normalize(camera.sun.xyz);
    // Root shadow to lit tip, with per-clump hue drift toward dry
    // straw so the field is never one flat green.
    let dry = smoothstep(0.55, 0.95, input.seed);
    var root = mix(vec3(0.030, 0.055, 0.018), vec3(0.07, 0.06, 0.025), dry);
    var tip = mix(vec3(0.13, 0.27, 0.07), vec3(0.30, 0.27, 0.11), dry);
    var colour = mix(root, tip, input.height) * input.shade;
    // Sun through the blade: backlit grass glows yellow-green,
    // the strongest single cue that it is alive and thin.
    let backlit = pow(max(dot(input.ray, sun), 0.0), 3.0);
    colour += vec3(0.20, 0.26, 0.06) * backlit * input.height * daylight
        * exp(-max(sun.y, 0.0) * 2.5);
    colour *= mix(0.006, 1.0, daylight) * (0.40 + 0.60 * daylight);
    // Wet grass darkens and saturates; flattened blades read
    // darker still where the aircraft pressed them.
    colour *= 1.0 - 0.35 * camera.rain.w;
    colour *= 1.0 - 0.25 * input.bend;
    // Dew and rain droplets on blades: sparse glints that only
    // fire backlit toward a low sun, like a field at dawn.
    let dew = camera.photo2.y + camera.rain.w * 0.6;
    if dew > 0.01 && input.height > 0.55 {
        let glint_seed = fract(input.seed * 91.7);
        let glint = smoothstep(0.965, 0.995, glint_seed)
            * pow(max(dot(input.ray, sun), 0.0), 6.0);
        colour += vec3(1.0, 0.95, 0.85) * glint * dew * daylight * 1.6;
    }
    if camera.moon.w > 0.01 {
        let night = night_factor(camera.sun.y);
        colour += colour * vec3(0.55, 0.65, 0.85) * camera.moon.w * night * 0.10;
    }
    let fade = grass.centre.w * (1.0 - smoothstep(grass.centre.z * 0.65, grass.centre.z, input.distance));
    if fade <= 0.01 { discard; }
    colour = froxel_fog(colour, input.ray * input.distance, input.position.xy);
    return vec4(photo_grade(precipitation(colour, input.position.xy)), fade);
}
