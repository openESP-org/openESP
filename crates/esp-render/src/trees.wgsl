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
struct Trees {
    // Snapped centre (x, z), radius in metres, fade 0..1.
    centre: vec4<f32>,
    // Exact camera position (x, z, height), season -1..1.
    camera_position: vec4<f32>,
    exclusion_origin: array<vec4<f32>, 64>,
    exclusion_size: array<vec4<f32>, 64>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> trees: Trees;

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // 0 trunk, 1 canopy, 2 ground shadow.
    @location(1) kind: f32,
    @location(2) shade: f32,
    @location(3) distance: f32,
    @location(4) ray: vec3<f32>,
    // 0 broadleaf, 1 conifer, 2 pale birch-like.
    @location(5) species: f32,
}

fn tree_hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3(p.xyx) * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}

// One instanced tree per grid cell: crossed trunk quads, crossed
// canopy quads and a sun-projected ground shadow quad, placed by
// the ground field so forest land classes grow dense, water and
// aprons stay clear, and canopies sit on the terrain height
// instead of the airport plane. Species follows density: dense
// forest grows mostly conifers, open ground mostly broadleaf.
@vertex fn vs_main(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) instance: u32,
) -> Output {
    let grid = 192.0;
    let cell = vec2(f32(instance % 192u), f32(instance / 192u));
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
    if tree_hash(world_cell + vec2(7.0, 31.0)) > min(density * (0.65 + 1.05 * clump), 1.0) {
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

    let species_roll = tree_hash(world_cell + vec2(41.0, 3.0));
    var species = 0.0;
    if species_roll < 0.25 + 0.55 * density {
        species = 1.0;
    } else if species_roll > 0.92 {
        species = 2.0;
    }
    let conifer = select(0.0, 1.0, species > 0.5 && species < 1.5);
    let height = (7.5 + 9.0 * tree_hash(world_cell + vec2(3.0, 17.0)))
        * (0.7 + 0.55 * density) * mix(1.0, 1.3, conifer) * scale;
    // Five quads, six vertices each: trunk, trunk, canopy, canopy,
    // shadow.
    let quad = vertex / 6u;
    let corner = vertex % 6u;
    let side = array(-1.0, 1.0, -1.0, -1.0, 1.0, 1.0)[corner];
    let up = array(0.0, 0.0, 1.0, 1.0, 0.0, 1.0)[corner];
    let canopy = select(0.0, 1.0, quad >= 2u && quad < 4u);
    let angle = tree_hash(world_cell + vec2(13.0, 5.0)) * 3.14159265
        + f32(quad % 2u) * 1.5707963;
    let direction = vec2(cos(angle), sin(angle));
    let canopy_width = height * mix(0.44, 0.24, conifer);
    let width = mix(0.16, canopy_width, canopy);
    let base_height = mix(0.0, height * mix(0.22, 0.08, conifer), canopy);
    let quad_height = mix(height * 0.42, height * mix(0.78, 0.92, conifer), canopy);
    let y = base_height + up * quad_height;
    // Canopy sway in wind, growing with height.
    let wind = clamp(camera.ground.w / 12.0, 0.0, 1.5);
    let gust = 0.6 + 0.4 * sin(camera.world.z * 0.37 + base.x * 0.008 - base.y * 0.006);
    let sway = sin(camera.world.z * (0.9 + wind * 0.6) + base.x * 0.03 + base.y * 0.021)
        * (0.05 + 0.24 * wind) * gust * canopy * up;
    var local = vec3(
        base.x - trees.camera_position.x + direction.x * side * width + sway,
        field.r + y - trees.camera_position.z,
        base.y - trees.camera_position.y + direction.y * side * width + sway * 0.6,
    );
    var kind = canopy;
    var uv = vec2(side, up);
    if quad >= 4u {
        // Ground shadow: an ellipse stretched away from the sun by
        // the canopy height, capped so low sun does not smear it
        // across the whole field. This is a blob shadow, not a
        // shadow map; it grounds the tree at low altitude.
        kind = 2.0;
        let sun_horizontal = vec2(camera.sun.x, camera.sun.z);
        let sun_length = max(length(sun_horizontal), 0.001);
        let away = -sun_horizontal / sun_length;
        let stretch = clamp(height * 0.55 / max(camera.sun.y, 0.08), 0.0, height * 2.2);
        let centre = base + away * stretch * 0.5;
        let along = away * (canopy_width + stretch * 0.5);
        let across = vec2(-away.y, away.x) * canopy_width;
        let point = centre + along * (up * 2.0 - 1.0) + across * side;
        local = vec3(
            point.x - trees.camera_position.x,
            field.r + 0.07 - trees.camera_position.z,
            point.y - trees.camera_position.y,
        );
        uv = vec2(side, up * 2.0 - 1.0);
    }
    var out: Output;
    out.position = camera.view_projection * vec4(local, 1.0);
    out.uv = uv;
    out.kind = kind;
    out.shade = 0.7 + 0.55 * tree_hash(world_cell + vec2(29.0, 2.0));
    out.distance = length(local);
    out.ray = normalize(local);
    out.species = species;
    return out;
}

@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let daylight = daylight_factor(camera.sun.y);
    let fade = trees.centre.w
        * (1.0 - smoothstep(trees.centre.z * 0.72, trees.centre.z, input.distance));
    if fade <= 0.01 { discard; }
    if input.kind > 1.5 {
        if length(input.uv) > 1.0 { discard; }
        let strength = 0.38 * daylight
            * smoothstep(0.02, 0.25, camera.sun.y)
            * (1.0 - length(input.uv) * 0.45);
        if strength <= 0.01 { discard; }
        return vec4(photo_grade(vec3(0.02, 0.03, 0.04)), fade * strength);
    }
    let season = trees.camera_position.w;
    var colour: vec3<f32>;
    if input.kind > 0.5 {
        // Procedural canopy silhouette: an ellipse eroded by cell
        // noise, so edges read as foliage instead of a card.
        // Conifers taper to a point; broadleaf canopies are round.
        let taper = select(1.0, 1.0 - input.uv.y * 0.72,
            input.species > 0.5 && input.species < 1.5);
        let p = vec2(input.uv.x / max(taper, 0.2), (input.uv.y - 0.52) * 1.75);
        let noise = tree_hash(floor(vec2(input.uv.x * 13.0, input.uv.y * 20.0))
            + vec2(input.shade * 37.0, input.shade * 11.0));
        // Bare broadleaf branches in winter: the silhouette thins
        // out instead of staying a green card.
        let bare = select(0.0, (1.0 - smoothstep(-0.85, -0.25, season)),
            input.species < 0.5 || input.species > 1.5);
        if length(p) + (noise - 0.5) * 0.30 + bare * noise * 0.85 > 1.0 { discard; }
        let leaf = 0.75 + 0.5 * noise;
        var low = vec3(0.018, 0.052, 0.015);
        var high = vec3(0.045, 0.125, 0.032);
        if input.species > 0.5 && input.species < 1.5 {
            low = vec3(0.010, 0.038, 0.017);
            high = vec3(0.032, 0.105, 0.040);
            // Snow dusting on conifer tops in winter.
            high = mix(high, vec3(0.55, 0.60, 0.65),
                (1.0 - smoothstep(-0.95, -0.4, season)) * input.uv.y * 0.55);
        } else if input.species > 1.5 {
            low = vec3(0.055, 0.095, 0.028);
            high = vec3(0.10, 0.19, 0.05);
        }
        // Autumn colour on the way into winter, spring green on
        // the way out; summer is the base palette.
        let autumn = (1.0 - smoothstep(-0.15, 0.25, season)) * smoothstep(-0.95, -0.45, season);
        let spring = smoothstep(-0.45, 0.15, season) * (1.0 - smoothstep(0.35, 0.85, season));
        if input.species < 0.5 || input.species > 1.5 {
            low = mix(low, vec3(0.22, 0.09, 0.02), autumn * 0.8);
            high = mix(high, vec3(0.48, 0.22, 0.04), autumn * 0.8);
            high = mix(high, vec3(0.28, 0.45, 0.13), spring * 0.55);
            low = mix(low, vec3(0.16, 0.13, 0.10), bare * 0.75);
            high = mix(high, vec3(0.24, 0.20, 0.16), bare * 0.75);
        }
        colour = mix(low, high, input.uv.y) * input.shade * leaf;
    } else {
        // Birch trunks are pale; the rest are brown.
        colour = select(vec3(0.16, 0.11, 0.07), vec3(0.62, 0.60, 0.55),
            input.species > 1.5) * input.shade;
    }
    // Leaf translucency, the X-Plane 12 vegetation term: sun
    // through the canopy toward the camera glows yellow-green,
    // strongest at low sun and in broadleaf crowns. Without it
    // backlit forest is a black silhouette wall.
    if input.kind > 0.5 {
        let sun = normalize(camera.sun.xyz);
        let through = pow(max(dot(input.ray, sun), 0.0), 4.0);
        let leafiness = select(1.0, 0.45,
            input.species > 0.5 && input.species < 1.5);
        colour += vec3(0.08, 0.13, 0.03) * through * leafiness
            * daylight * exp(-max(sun.y, 0.0) * 1.8) * input.uv.y;
        // Sunlit crown top against shaded underside.
        colour *= 0.78 + 0.34 * input.uv.y
            * clamp(sun.y * 2.0, 0.15, 1.0);
    }
    colour *= mix(0.005, 1.0, daylight);
    if camera.moon.w > 0.01 {
        let night = night_factor(camera.sun.y);
        colour += colour * vec3(0.55, 0.65, 0.85) * camera.moon.w * night * 0.2;
    }
    colour = froxel_fog(colour, input.ray * input.distance, input.position.xy);
    return vec4(photo_grade(precipitation(colour, input.position.xy)), fade);
}
