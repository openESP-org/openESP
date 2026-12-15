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
struct Trees {
    // Snapped centre (x, z), radius in metres, fade 0..1.
    centre: vec4<f32>,
    // Exact camera position (x, z, height), unused.
    camera_position: vec4<f32>,
    exclusion_origin: array<vec4<f32>, 16>,
    exclusion_size: array<vec4<f32>, 16>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> trees: Trees;

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) kind: f32,
    @location(2) shade: f32,
    @location(3) distance: f32,
    @location(4) ray: vec3<f32>,
}

fn tree_hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3(p.xyx) * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}

// One instanced tree per grid cell: crossed trunk quads and crossed
// canopy quads, placed by the ground field so forest land classes
// grow dense, water and aprons stay clear, and canopies sit on the
// terrain height instead of the airport plane.
@vertex fn vs_main(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) instance: u32,
) -> Output {
    let grid = 112.0;
    let cell = vec2(f32(instance % 112u), f32(instance / 112u));
    let spacing = trees.centre.z * 2.0 / grid;
    let world_cell = floor(trees.centre.xy / spacing) + cell - grid * 0.5;
    let jitter = vec2(
        tree_hash(world_cell),
        tree_hash(world_cell + vec2(23.0, 9.0)),
    );
    let base = (world_cell + 0.1 + 0.8 * jitter) * spacing;
    let field = field_sample(base);
    let density = field.g;
    var scale = 1.0;
    // Density decides presence; clumping noise breaks up the grid
    // into woods and clearings at a larger scale.
    let clump = tree_hash(floor(base / 110.0));
    if tree_hash(world_cell + vec2(7.0, 31.0)) > density * (0.45 + 0.75 * clump) {
        scale = 0.0;
    }
    if field.b > 0.5 { scale = 0.0; }
    if excluded(base, trees.exclusion_origin, trees.exclusion_size) {
        scale = 0.0;
    }
    let slope = vec2(
        field_sample(base + vec2(14.0, 0.0)).r - field.r,
        field_sample(base + vec2(0.0, 14.0)).r - field.r,
    ) / 14.0;
    if length(slope) > 0.85 { scale = 0.0; }

    let height = (7.5 + 9.0 * tree_hash(world_cell + vec2(3.0, 17.0)))
        * (0.7 + 0.55 * density) * scale;
    // Four crossed quads, six vertices each: trunk, trunk, canopy,
    // canopy.
    let quad = vertex / 6u;
    let corner = vertex % 6u;
    let side = array(-1.0, 1.0, -1.0, -1.0, 1.0, 1.0)[corner];
    let up = array(0.0, 0.0, 1.0, 1.0, 0.0, 1.0)[corner];
    let canopy = select(0.0, 1.0, quad >= 2u);
    let angle = tree_hash(world_cell + vec2(13.0, 5.0)) * 3.14159265
        + f32(quad % 2u) * 1.5707963;
    let direction = vec2(cos(angle), sin(angle));
    let width = mix(0.16, height * 0.34, canopy);
    let base_height = mix(0.0, height * 0.22, canopy);
    let quad_height = mix(height * 0.42, height * 0.78, canopy);
    let y = base_height + up * quad_height;
    // Canopy sway in wind, growing with height.
    let wind = clamp(camera.ground.w / 12.0, 0.0, 1.5);
    let sway = sin(camera.world.z * (0.9 + wind * 0.6) + base.x * 0.03 + base.y * 0.021)
        * (0.04 + 0.16 * wind) * canopy * up;
    let local = vec3(
        base.x - trees.camera_position.x + direction.x * side * width + sway,
        field.r + y - trees.camera_position.z,
        base.y - trees.camera_position.y + direction.y * side * width + sway * 0.6,
    );
    var out: Output;
    out.position = camera.view_projection * vec4(local, 1.0);
    out.uv = vec2(side, up);
    out.kind = canopy;
    out.shade = 0.7 + 0.55 * tree_hash(world_cell + vec2(29.0, 2.0));
    out.distance = length(local);
    out.ray = normalize(local);
    return out;
}

@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let daylight = smoothstep(-0.105, 0.087, camera.sun.y);
    var colour: vec3<f32>;
    if input.kind > 0.5 {
        // Procedural canopy silhouette: an ellipse eroded by cell
        // noise, so edges read as foliage instead of a card.
        let p = vec2(input.uv.x, (input.uv.y - 0.52) * 1.75);
        let noise = tree_hash(floor(vec2(input.uv.x * 13.0, input.uv.y * 20.0))
            + vec2(input.shade * 37.0, input.shade * 11.0));
        if length(p) + (noise - 0.5) * 0.30 > 1.0 { discard; }
        let leaf = 0.75 + 0.5 * noise;
        colour = mix(vec3(0.035, 0.085, 0.028), vec3(0.15, 0.29, 0.095), input.uv.y)
            * input.shade * leaf;
    } else {
        colour = vec3(0.16, 0.11, 0.07) * input.shade;
    }
    colour *= mix(0.05, 1.0, daylight);
    if camera.moon.w > 0.01 {
        let night = 1.0 - smoothstep(-0.12, 0.02, camera.sun.y);
        colour += colour * vec3(0.55, 0.65, 0.85) * camera.moon.w * night * 0.6;
    }
    let fade = trees.centre.w
        * (1.0 - smoothstep(trees.centre.z * 0.72, trees.centre.z, input.distance));
    if fade <= 0.01 { discard; }
    if camera.lighting.y > 0.0 {
        let fog = 1.0 - exp(-3.912 * input.distance / max(camera.lighting.y, 1.0));
        colour = mix(colour, haze_colour(input.ray), fog);
    }
    return vec4(precipitation(colour, input.position.xy), fade);
}
