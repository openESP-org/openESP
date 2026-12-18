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
struct AutogenUniform {
    // Camera position in the local frame, unused w.
    camera_position: vec4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> autogen: AutogenUniform;

struct Instance {
    @location(2) centre: vec3<f32>,
    @location(3) size: vec3<f32>,
    @location(4) axis: vec2<f32>,
    @location(5) colour: vec3<f32>,
}

fn rotate(axis: vec2<f32>, local: vec2<f32>) -> vec2<f32> {
    // Local x along axis, local z across it.
    let across = vec2(-axis.y, axis.x);
    return axis * local.x + across * local.y;
}

fn shade(colour: vec3<f32>, normal: vec3<f32>, distance: f32, ray: vec3<f32>,
    screen: vec2<f32>) -> vec3<f32> {
    let daylight = daylight_factor(camera.sun.y);
    let diffuse = max(dot(normal, normalize(camera.sun.xyz)), 0.0);
    // Autogen receives the cascades like scenery does; without
    // it buildings past the stand floated shadowless and flat.
    let sun_shadow = shadow_factor(ray * distance, normal);
    var lit = colour * (hemisphere_ambient(normal)
        + vec3(1.02 * diffuse * daylight * sun_shadow)
        + vec3(0.006 * (1.0 - daylight)));
    // View-dependent response like every other surface: fresnel
    // sky reflection at grazing angles and a broad sun specular,
    // so walls and roofs stop reading as flat cardboard.
    let view = -ray;
    let nv = max(dot(normal, view), 0.0);
    let fresnel = 0.03 + 0.97 * pow(1.0 - nv, 5.0);
        lit += sky_lut_colour(reflect(-view, normal)) * fresnel * 0.16;
    let half_vector = normalize(normalize(camera.sun.xyz) + view);
    lit += vec3(1.0, 0.96, 0.9)
        * pow(max(dot(normal, half_vector), 0.0), 36.0)
        * 0.24 * daylight * sun_shadow;
    // Clustered local lights with specular, so streets and
    // aprons light the buildings at night instead of only
    // glowing as sprites.
    let position = ray * distance;
    let cluster = light_clusters[cluster_index(screen, distance)];
    for (var i = 0u; i < cluster.y; i += 1u) {
        let light = clustered_lights[light_indices[cluster.x + i]];
        if light[2].w <= 0.0 { continue; }
        let offset = light[0].xyz - position;
        let light_distance = length(offset);
        if light_distance < 0.001 || light_distance >= light[0].w { continue; }
        let direction = offset / light_distance;
        let cone = select(
            smoothstep(light[1].w, light[3].x, dot(-direction, light[1].xyz)),
            1.0, light[3].z > 0.5);
        let edge = pow(max(1.0 - light_distance / light[0].w, 0.0), 2.0);
        let falloff = edge / pow(max(light_distance, 1.0), light[3].y);
        let wrap = clamp((dot(normal, direction) + 0.4) / 1.4, 0.0, 1.0);
        let lamp_half = normalize(direction + view);
        let specular = pow(max(dot(normal, lamp_half), 0.0), 42.0) * 0.35;
        lit += (colour * wrap + vec3(specular)) * light[2].rgb
            * light[2].w * cone * falloff / 12.56637;
    }
    if camera.moon.w > 0.01 {
        let night = night_factor(camera.sun.y);
        lit += colour * vec3(0.55, 0.65, 0.85) * camera.moon.w * night * 0.06;
    }
    lit = froxel_fog(lit, ray * distance, screen);
    return lit;
}

fn hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3(p.xyx) * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}

struct BuildingOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) colour: vec3<f32>,
    @location(2) local: vec3<f32>,
    @location(3) size: vec3<f32>,
    @location(4) distance: f32,
    @location(5) ray: vec3<f32>,
    @location(6) seed: f32,
}

@vertex fn vs_building(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    instance: Instance,
) -> BuildingOutput {
    let scaled = position * instance.size;
    let ground = rotate(instance.axis, scaled.xz);
    let world = instance.centre + vec3(ground.x, scaled.y, ground.y);
    let local = world - autogen.camera_position.xyz;
    let rotated_normal = rotate(instance.axis, normal.xz);
    var out: BuildingOutput;
    out.position = camera.view_projection * vec4(local, 1.0);
    out.normal = vec3(rotated_normal.x, normal.y, rotated_normal.y);
    out.colour = instance.colour;
    out.local = position;
    out.size = instance.size;
    out.distance = length(local);
    out.ray = normalize(local);
    out.seed = hash(instance.centre.xz);
    return out;
}

@fragment fn fs_building(input: BuildingOutput) -> @location(0) vec4<f32> {
    let normal = normalize(input.normal);
    var colour = input.colour;
    // Per-building hue drift so a street is not one paint batch.
    colour *= vec3(0.92 + 0.16 * hash(vec2(input.seed * 71.0, 3.0)),
        0.94 + 0.12 * hash(vec2(input.seed * 37.0, 9.0)),
        0.92 + 0.16 * hash(vec2(input.seed * 53.0, 17.0)));
    if normal.y > 0.5 {
        // Roof palette by seed: tile red, slate, bitumen, pale
        // concrete, weathered metal. One fixed brown roof on
        // every building is the autogen tell from altitude.
        let pick = hash(vec2(input.seed * 131.0, 7.0));
        var roof = vec3(0.30, 0.13, 0.09);
        if pick > 0.80 { roof = vec3(0.16, 0.17, 0.19); }
        else if pick > 0.62 { roof = vec3(0.10, 0.10, 0.11); }
        else if pick > 0.45 { roof = vec3(0.42, 0.40, 0.36); }
        else if pick > 0.30 { roof = vec3(0.28, 0.30, 0.32); }
        // Roof texture breakup: tile rows and weathering.
        let rows = 0.92 + 0.08 * sin(input.local.x * input.size.x * 4.2);
        let weather = 0.85 + 0.30 * hash(floor(input.local.xz
            * input.size.xz / 2.5) + vec2(input.seed * 43.0));
        colour = mix(colour, roof * rows * weather, 0.82);
        // Parapet AO: darkened rim where roof meets wall.
        let rim = max(abs(input.local.x), abs(input.local.z));
        colour *= 1.0 - smoothstep(0.38, 0.5, rim) * 0.35;
    } else {
        // Wall breakup: render noise, floor banding, grime
        // streaks under the eaves.
        let wall_noise = hash(floor(vec2(
            (input.local.x + input.local.z) * input.size.x / 1.8,
            input.local.y * input.size.y / 1.8))
            + vec2(input.seed * 61.0, 0.0));
        colour *= 0.90 + 0.20 * wall_noise;
        let floor_band = 0.96 + 0.04 * sin(input.local.y
            * input.size.y * 2.03);
        colour *= floor_band;
        let eaves = smoothstep(0.82, 1.0, input.local.y);
        colour *= 1.0 - eaves * 0.22;
        // Window grid on the walls, a few lit after dark.
        let along = select(input.local.z, input.local.x, abs(normal.x) < abs(normal.z))
            * select(input.size.z, input.size.x, abs(normal.x) < abs(normal.z));
        let cell = vec2(floor(along / 3.0), floor(input.local.y * input.size.y / 3.1));
        let uv = vec2(fract(along / 3.0), fract(input.local.y * input.size.y / 3.1));
        if uv.x > 0.25 && uv.x < 0.75 && uv.y > 0.3 && uv.y < 0.8
            && input.distance < 2500.0 {
            let lit = hash(cell + vec2(input.seed * 91.0, input.seed * 57.0));
            let night = night_factor(camera.sun.y);
            colour = mix(vec3(0.10, 0.13, 0.16),
                vec3(0.34, 0.24, 0.13) * step(0.45, lit), night);
            if night > 0.5 && lit > 0.45 {
                return vec4(photo_grade(precipitation(colour, input.position.xy)), 1.0);
            }
        }
    }
    var lit = shade(colour, normal, input.distance, input.ray, input.position.xy);
    // Contact darkening at the building base.
    let base = smoothstep(0.0, 0.18, input.local.y + 0.5);
    lit *= mix(0.42, 1.0, base);
    return vec4(photo_grade(precipitation(lit, input.position.xy)), 1.0);
}

struct TreeOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) kind: f32,
    @location(2) colour: vec3<f32>,
    @location(3) distance: f32,
    @location(4) ray: vec3<f32>,
    @location(5) seed: f32,
}

@vertex fn vs_tree(
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    instance: Instance,
) -> TreeOutput {
    let scaled = vec3(position.x * instance.size.x, position.y * instance.size.y,
        position.z * instance.size.z);
    let ground = rotate(instance.axis, scaled.xz);
    var world = instance.centre + vec3(ground.x, scaled.y, ground.y);
    // Wind sway growing with height, phase per tree.
    let wind = clamp(camera.ground.w / 12.0, 0.0, 1.5);
    let sway = sin(camera.world.z * (0.9 + wind * 0.6)
        + instance.centre.x * 0.03 + instance.centre.z * 0.021)
        * (0.04 + 0.20 * wind) * position.y;
    world.x += sway;
    world.z += sway * 0.6;
    let local = world - autogen.camera_position.xyz;
    var out: TreeOutput;
    out.position = camera.view_projection * vec4(local, 1.0);
    out.uv = uv;
    out.kind = position.y;
    out.colour = instance.colour;
    out.distance = length(local);
    out.ray = normalize(local);
    out.seed = hash(instance.centre.xz);
    return out;
}

@fragment fn fs_tree(input: TreeOutput) -> @location(0) vec4<f32> {
    let fade = 1.0 - smoothstep(6000.0, 9000.0, input.distance);
    if fade <= 0.01 { discard; }
    var colour: vec3<f32>;
    if input.uv.y < 0.0 {
        colour = vec3(0.16, 0.11, 0.07);
    } else {
        let p = vec2(input.uv.x, (input.uv.y - 0.52) * 1.75);
        let noise = hash(floor(vec2(input.uv.x * 13.0, input.uv.y * 20.0))
            + vec2(input.seed * 37.0, input.seed * 11.0));
        if length(p) + (noise - 0.5) * 0.30 > 1.0 { discard; }
        colour = input.colour * (0.7 + 0.6 * input.uv.y) * (0.75 + 0.5 * noise) * 1.6;
    }
    if input.uv.y >= 0.0 {
        // Leaf translucency like the instanced forest: backlit
        // crowns glow instead of silhouetting black.
        let sun = normalize(camera.sun.xyz);
        let through = pow(max(dot(input.ray, sun), 0.0), 4.0);
        colour += vec3(0.15, 0.23, 0.05) * through
            * daylight_factor(camera.sun.y)
            * exp(-max(sun.y, 0.0) * 1.8) * input.uv.y;
    }
    let lit = shade(colour, vec3(0.0, 1.0, 0.0), input.distance, input.ray, input.position.xy);
    return vec4(photo_grade(precipitation(lit, input.position.xy)), fade);
}

