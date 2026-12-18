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
@group(0) @binding(0) var<uniform> camera: Camera;
// Reduced-resolution cloud colour (premultiplied) and mean cloud
// distance as a fraction of the 40 km march range. The composite
// entry point reads the target marched this frame; the march entry
// point reads the previous frame's target as temporal history. The
// direct entry point reads neither.
@group(1) @binding(0) var cloud_colour: texture_2d<f32>;
@group(1) @binding(1) var cloud_distance: texture_2d<f32>;

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
    @location(1) uv: vec2<f32>,
}
@vertex fn vs_main(@builtin(vertex_index) index: u32) -> Output {
    let p = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0))[index];
    var out: Output;
    out.position = vec4(p, 0.0, 1.0);
    out.ndc = p;
    out.uv = vec2(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn view_ray(ndc: vec2<f32>) -> vec3<f32> {
    let projected = camera.inverse_view_projection * vec4(ndc, 1.0, 1.0);
    return normalize(projected.xyz / projected.w);
}

// Single scattering in a spherical atmosphere. Distances and coefficients are
// in metres; the secondary optical depth uses a local exponential approximation.
fn atmosphere(ray: vec3<f32>, sun: vec3<f32>) -> vec3<f32> {
    let earth = 6360000.0;
    let atmosphere = 6460000.0;
    let origin = vec3(0.0, earth + max(camera.sun.w, 1.0), 0.0);
    let b = dot(origin, ray);
    let distance = max(-b + sqrt(max(b*b - dot(origin, origin) + atmosphere*atmosphere, 0.0)), 0.0);
    let ground_disc = b*b - dot(origin, origin) + earth*earth;
    var limit = distance;
    var ground_distance = 0.0;
    if ground_disc >= 0.0 && -b - sqrt(ground_disc) > 0.0 {
        ground_distance = -b - sqrt(ground_disc);
        limit = min(limit, ground_distance);
    }
    let beta_r = vec3(5.8e-6, 13.5e-6, 33.1e-6);
    let beta_m = vec3(1.1e-6, 1.3e-6, 1.8e-6);
    var depth_r = 0.0;
    var depth_m = 0.0;
    var scatter_r = vec3(0.0);
    var scatter_m = vec3(0.0);
    for (var i = 0; i < 20; i += 1) {
        let t0 = f32(i) / 20.0;
        let t1 = f32(i + 1) / 20.0;
        let start = t0 * t0 * limit;
        let end = t1 * t1 * limit;
        let step = end - start;
        let p = origin + ray * ((start + end) * 0.5);
        let height = max(length(p) - earth, 0.0);
        let local_up = p / length(p);
        let density_r = exp(-height / 8000.0);
        let density_m = exp(-height / 1200.0);
        depth_r += density_r * step;
        depth_m += density_m * step;
        let sun_cos = dot(local_up, sun);
        let sun_ground = dot(p, sun) * dot(p, sun) - dot(p, p) + earth * earth;
        if sun_ground > 0.0 && dot(p, sun) < 0.0 { continue; }
        let air_mass = 1.0 / max(sun_cos + 0.08, 0.08);
        let sun_r = density_r * 8000.0 * air_mass;
        let sun_m = density_m * 1200.0 * air_mass;
        let attenuation = exp(-beta_r * (depth_r + sun_r) - beta_m * (depth_m + sun_m));
        scatter_r += attenuation * density_r * step;
        scatter_m += attenuation * density_m * step;
    }
    let mu = dot(ray, sun);
    let rayleigh_phase = 3.0 / (16.0 * 3.14159265) * (1.0 + mu * mu);
    let g = 0.76;
    let mie_phase = 3.0 / (8.0 * 3.14159265) * (1.0 - g*g) * (1.0 + mu*mu)
        / ((2.0 + g*g) * pow(max(1.0 + g*g - 2.0*g*mu, 0.001), 1.5));
    var radiance = 20.0 * (scatter_r * beta_r * rayleigh_phase + scatter_m * beta_m * mie_phase);
    // The air-mass clamp keeps single scattering alive too long
    // below the horizon, holding a teal morning sky into civil
    // twilight. Twilight radiance falls roughly exponentially
    // with sun depth; seat it that way. Sun above the horizon
    // is untouched, so morning does not move.
    if sun.y < 0.0 {
        radiance *= clamp(exp(sun.y * 13.0), 0.008, 1.0);
    }
    // Sun disc at its true angular radius (0.265 degrees) with a
    // limb-darkened profile, plus a glare halo that the Mie term
    // alone is too weak to suggest. Both fade as the sun sets and
    // the air mass grows.
    let sun_visible = smoothstep(-0.02, 0.01, sun.y);
    let limb = sqrt(clamp(1.0 - (1.0 - mu) / 0.0000107, 0.0, 1.0));
    let sun_disc = smoothstep(0.999984, 0.999992, mu) * (0.45 + 0.55 * limb);
    let air_mass = 1.0 / max(sun.y + 0.08, 0.08);
    let glare = (pow(max(mu, 0.0), 350.0) * 0.55 + pow(max(mu, 0.0), 24.0) * 0.045)
        * exp(-0.12 * air_mass) * (1.0 + 2.0 * exp(-max(sun.y, 0.0) * 8.0));
    radiance += (vec3(sun_disc * 6.0) + glare * vec3(1.0, 0.58, 0.32)) * sun_visible;
    // Night sky: hashed star points and the moon disc, both faded
    // out by twilight.
    let night = night_factor(sun.y);
    if night > 0.001 {
        let cell = floor(ray * 220.0);
        let star_hash = fract(sin(dot(cell, vec3(12.9898, 78.233, 37.719))) * 43758.5453);
        let star = smoothstep(0.9975, 0.9995, star_hash)
            * smoothstep(0.45, 0.05, length(fract(ray * 220.0) - 0.5));
        radiance += vec3(star * 0.35) * night * smoothstep(0.02, 0.35, ray.y);
        if camera.moon.w > 0.001 {
            // Terminator phase: local disc coordinates with x
            // toward the sun's projection, so the lit limb faces
            // the sun and a half moon is half dark, not dimmer.
            let moon_dir = normalize(camera.moon.xyz);
            let moon_mu = dot(ray, moon_dir);
            let disc = smoothstep(0.999984, 0.999992, moon_mu)
                * smoothstep(-0.02, 0.01, camera.moon.y);
            var lit = camera.moon.w;
            if disc > 0.001 {
                let sun_dir = normalize(sun);
                var toward_sun = sun_dir - moon_dir * dot(sun_dir, moon_dir);
                let toward_length = length(toward_sun);
                if toward_length > 0.001 {
                    toward_sun /= toward_length;
                    let across = cross(moon_dir, toward_sun);
                    // Offset from disc centre in units of the
                    // angular radius the disc threshold implies.
                    let offset = (ray - moon_dir * moon_mu) / 0.00566;
                    let x = dot(offset, toward_sun);
                    let y = dot(offset, across);
                    let chord = sqrt(max(1.0 - y * y, 0.0));
                    let terminator = -(2.0 * camera.moon.w - 1.0) * chord;
                    lit = smoothstep(terminator - 0.06, terminator + 0.06, x);
                }
            }
            let moon_glare = pow(max(moon_mu, 0.0), 600.0) * 0.10;
            // Earthshine keeps the dark limb barely visible.
            radiance += vec3(disc * (0.03 + 1.55 * lit) + moon_glare * camera.moon.w)
                * night;
        }
    }
    // Radiance stays linear for the photographic grade; the old
    // exponential curve clipped the sky around the sun flat.
    var colour = radiance * 0.5;
    if ground_distance > 0.0 {
        // Earth surface under the haze, where no terrain geometry
        // covers the ray: dark sea/land average, fading into the
        // path radiance with distance so the limb stays a horizon
        // line instead of a hard edge.
        let daylight = daylight_factor(sun.y);
        // Sea and land patches at system scale, not one flat teal:
        // the uniform colour was half of why the storm looked
        // alone in an empty scene.
        let ground_xz = vec2(camera.world.x, camera.world.y)
            + ray.xz * ground_distance;
        let land_patch = cloud_noise(vec3(
            ground_xz.x * 0.000028 + 4.4, 6.6, ground_xz.y * 0.000028 - 1.8));
        let detail = cloud_noise(vec3(
            ground_xz.x * 0.00021 - 7.1, 2.2, ground_xz.y * 0.00021 + 9.3));
        let detail_fine = mix(0.5, cloud_noise(vec3(
            ground_xz.x * 0.0016 + 3.9, 5.1, ground_xz.y * 0.0016 - 6.2)),
            1.0 - smoothstep(6000.0, 30000.0, ground_distance));
        let land_mix = smoothstep(0.42, 0.62, land_patch);
        var surface = mix(vec3(0.020, 0.045, 0.070),
            vec3(0.036, 0.044, 0.028), land_mix)
            * (0.72 + 0.40 * detail + 0.28 * detail_fine);
        // Sun glint off the sea from the same sun colour that
        // lights the clouds, so the surface belongs to the scene.
        let glint = pow(max(dot(reflect(-ray, vec3(0.0, 1.0, 0.0)), sun), 0.0), 48.0);
        surface += sun_light_colour(sun.y) * glint * 0.10 * (1.0 - land_mix);
        var earth_colour = mix(
            vec3(0.0004, 0.0006, 0.0011),
            surface,
            daylight,
        );
        if daylight > 0.01 && ground_distance < 75000.0 {
            // Cloud shadows on the surface give the field scale
            // and tie the storm to the ground under it.
            let shadow = cloud_sunlight(
                vec3(ray.x * ground_distance, -camera.sun.w,
                    ray.z * ground_distance), sun);
            earth_colour *= 0.66 + 0.34 * shadow;
        }
        colour = mix(colour, earth_colour, exp(-ground_distance / 55000.0) * 0.80);
    }
    let daylight_h = smoothstep(-0.105, 0.087, sun.y)
        * smoothstep(0.02, 0.18, sun.y);
    if daylight_h > 0.001 {
        let horizon_fill = exp(-abs(ray.y) * 5.5) * 0.42 * daylight_h;
        colour = mix(colour, sky_light_colour(1.0) * 2.05, horizon_fill);
    }
    // Light pollution: a warm gradient hugging the horizon at
    // night, brightest where the air is thickest. This is the
    // only thing that should lift a night horizon off black.
    // Twilight arch: deep blue overhead, pale at the horizon,
    // for as long as the sun is within about 17 degrees below
    // it. Smooths the earth-shadow band the march leaves.
    let twilight = smoothstep(-0.30, -0.04, sun.y)
        * (1.0 - smoothstep(0.0, 0.18, sun.y));
    if twilight > 0.001 {
        colour += vec3(0.002, 0.004, 0.012) * twilight
            * exp(-max(ray.y, 0.0) * 2.5);
    }
    let pollution = night_factor(sun.y);
    if pollution > 0.001 {
        // Soft on both sides of the horizon line: a hard lower
        // edge drew a visible band across the airfield.
        let horizon = exp(-abs(ray.y) * 7.0);
        colour += vec3(0.004, 0.0026, 0.0014) * horizon * pollution;
    }
    return colour;
}

fn finish(color_in: vec3<f32>, ray: vec3<f32>, sun: vec3<f32>, screen: vec2<f32>) -> vec4<f32> {
    var color = color_in;
    // The sky-view LUT is the same scattering integral with
    // multiple scattering and overcast dome; blend the analytic
    // march toward it away from the sun disc and ground limb,
    // which the LUT does not carry.
    if camera.atmosphere.x > 0.5 {
        let mu = dot(ray, sun);
        let blend = 0.72 * smoothstep(0.9995, 0.995, mu)
            * smoothstep(-0.08, 0.02, ray.y);
        color = mix(color, sky_lut_colour(ray), blend);
    }
    // Veiling glare: looking near the sun lifts the whole frame
    // toward warm white and eats contrast, the squint a captain
    // makes on a westbound evening arrival. Restrained, and only
    // in the forward lobe.
    let mu = max(dot(ray, sun), 0.0);
    let daylight = daylight_factor(sun.y);
    color += sun_light_colour(sun.y) * pow(mu, 10.0) * daylight * 0.08;
    if camera.lighting.y > 0.0 {
        let haze = (1.0 - exp(-5000.0 / max(camera.lighting.y, 1.0))) * exp(-max(ray.y, 0.0) * 6.0) * 0.55;
        color = mix(color, sky_lut_colour(ray), haze);
    }
    // Night sky is blue-grey, never olive: the scattering march
    // leaves green highest at the horizon once blue is absorbed
    // on the long path. Pull night radiance toward a blue-grey
    // of the same luminance.
    let night_sky = night_factor(sun.y);
    if night_sky > 0.001 {
        let lum = dot(color, vec3(0.2126, 0.7152, 0.0722));
        color = mix(color, lum * vec3(0.72, 0.88, 1.25),
            night_sky * 0.65);
    }
    color = optics(color, ray, sun);
    return vec4(photo_grade(precipitation(color, screen)), 1.0);
}

// Full-resolution path: march inline, as before the reduced pass existed.
@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let ray = view_ray(input.ndc);
    let sun = normalize(camera.sun.xyz);
    var color = atmosphere(ray, sun);
    // Composite back to front by each layer's mean cloud
    // distance. Altitude order is not depth order: from above,
    // congestus behind the tower used to draw over it in
    // horizontal strips.
    var samples: array<CloudSample, 3>;
    for (var i = 0; i < 3; i += 1) {
        samples[i] = cloud_layer(ray, sun, camera.clouds[i], i, 40000.0);
    }
    for (var i = 0; i < 2; i += 1) {
        for (var j = i + 1; j < 3; j += 1) {
            if samples[j].distance > samples[i].distance {
                let held = samples[i];
                samples[i] = samples[j];
                samples[j] = held;
            }
        }
    }
    for (var i = 0; i < 3; i += 1) {
        let cloud = samples[i].colour;
        color = color * (1.0 - cloud.a) + cloud.rgb;
    }
    return finish(color, ray, sun, input.position.xy);
}

struct CloudOutput {
    @location(0) colour: vec4<f32>,
    @location(1) distance: f32,
}

fn stored_clouds(uv: vec2<f32>) -> StoredCloud {
    // Bilinear colour, nearest distance. Nearest colour history
    // kept half-resolution texel blocks alive frame after frame;
    // the clamp against the fresh value bounds the blur instead.
    let dims = vec2<f32>(textureDimensions(cloud_colour));
    let texel = uv * dims - 0.5;
    let base = floor(texel);
    let frac = texel - base;
    var colour = vec4(0.0);
    for (var y = 0; y < 2; y += 1) {
        for (var x = 0; x < 2; x += 1) {
            let offset = vec2(f32(x), f32(y));
            let coord = clamp(vec2<i32>(base + offset), vec2(0), vec2<i32>(dims) - 1);
            let weight = (1.0 - abs(frac.x - offset.x)) * (1.0 - abs(frac.y - offset.y));
            colour += weight * textureLoad(cloud_colour, coord, 0);
        }
    }
    let coord = clamp(vec2<i32>(uv * dims), vec2(0), vec2<i32>(dims) - 1);
    return StoredCloud(colour, textureLoad(cloud_distance, coord, 0).r);
}

// Reduced-resolution march. Layers composite back to front into one
// premultiplied colour, so the full-resolution sky only blends once.
// The ray is jittered within the cloud texel each frame and the
// result blends with the reprojected previous frame, which turns
// the jitter into temporal supersampling.
@fragment fn fs_clouds(input: Output) -> CloudOutput {
    let ray = view_ray(input.ndc + camera.temporal.xy);
    let sun = normalize(camera.sun.xyz);
    var colour = vec3(0.0);
    var alpha = 0.0;
    var weighted_distance = 0.0;
    var samples: array<CloudSample, 3>;
    for (var i = 0; i < 3; i += 1) {
        samples[i] = cloud_layer(ray, sun, camera.clouds[i], i, 40000.0);
    }
    for (var i = 0; i < 2; i += 1) {
        for (var j = i + 1; j < 3; j += 1) {
            if samples[j].distance > samples[i].distance {
                let held = samples[i];
                samples[i] = samples[j];
                samples[j] = held;
            }
        }
    }
    for (var i = 0; i < 3; i += 1) {
        let cloud = samples[i];
        colour = colour * (1.0 - cloud.colour.a) + cloud.colour.rgb;
        weighted_distance = weighted_distance * (1.0 - cloud.colour.a)
            + cloud.colour.a * cloud.distance;
        alpha = alpha * (1.0 - cloud.colour.a) + cloud.colour.a;
    }
    var result = vec4(colour, alpha);
    // Empty sky reports the far plane so edge taps read as background.
    let fresh_distance = select(
        40000.0,
        weighted_distance / max(alpha, 0.001),
        alpha > 0.001,
    );
    if camera.temporal.z > 0.0 {
        // Reproject the fresh cloud point into the previous frame.
        // The view-projection matrices are camera-relative, so the
        // point is built in cloud space and offset by where the
        // camera was then.
        let point = vec3(
            camera.world.x + ray.x * fresh_distance,
            camera.sun.w + ray.y * fresh_distance,
            camera.world.y + ray.z * fresh_distance,
        );
        let previous_origin = vec3(
            camera.previous_world.x,
            camera.previous_world.z,
            camera.previous_world.y,
        );
        let relative = point - previous_origin;
        let clip = camera.previous_view_projection * vec4(relative, 1.0);
        if clip.w > 0.0 {
            let ndc = clip.xy / clip.w;
            let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
            if all(uv >= vec2(0.0)) && all(uv <= vec2(1.0)) {
                let history = stored_clouds(uv);
                // History only counts where its cloud distance agrees
                // with where this frame's cloud point was: that is
                // what rejects disoccluded sky and moved cloud edges
                // instead of ghosting them.
                let expected = length(relative);
                let tolerance = max(0.60 * expected, 800.0);
                let agreement = exp(-pow(
                    (history.distance * 40000.0 - expected) / tolerance,
                    2.0,
                ));
                // Clamp history near the fresh value so a stale bright
                // or dark texel cannot persist at full strength.
                let clamped = clamp(
                    history.colour,
                    result - vec4(0.07, 0.07, 0.07, 0.06),
                    result + vec4(0.07, 0.07, 0.07, 0.06),
                );
                result = mix(result, clamped, camera.temporal.z * agreement);
            }
        }
    }
    var out: CloudOutput;
    out.colour = result;
    // Distance stays fresh: it describes this frame's geometry for
    // the bilateral upsample and the next reprojection.
    out.distance = min(fresh_distance / 40000.0, 1.0);
    return out;
}

@fragment fn fs_composite(input: Output) -> @location(0) vec4<f32> {
    let ray = view_ray(input.ndc);
    let sun = normalize(camera.sun.xyz);
    let cloud = upsampled_clouds(input.uv).colour;
    let color = atmosphere(ray, sun) * (1.0 - cloud.a) + cloud.rgb;
    return finish(color, ray, sun, input.position.xy);
}
