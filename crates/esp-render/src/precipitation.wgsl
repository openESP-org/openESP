// Screen-space precipitation: three parallax rain layers and two
// snow layers, brightness scaled by daylight so night rain is not
// glowing. Cockpit surfaces are excluded by the caller so
// instruments remain readable; in cockpit view the sky pass adds
// windshield droplets instead.
fn precipitation_hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3(p.xyx) * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}

// Screen basis in world space, from the inverse projection, so a
// world-space drop velocity can be projected onto the screen.
fn screen_right() -> vec3<f32> {
    let a = camera.inverse_view_projection * vec4(-1.0, 0.0, 1.0, 1.0);
    let b = camera.inverse_view_projection * vec4(1.0, 0.0, 1.0, 1.0);
    return normalize(b.xyz / b.w - a.xyz / a.w);
}

fn screen_up() -> vec3<f32> {
    let a = camera.inverse_view_projection * vec4(0.0, -1.0, 1.0, 1.0);
    let b = camera.inverse_view_projection * vec4(0.0, 1.0, 1.0, 1.0);
    return normalize(b.xyz / b.w - a.xyz / a.w);
}

// Apparent drop velocity projected to the screen: x right, y down,
// both m/s. Rain slants and speeds up with the crosswind and with
// the aircraft's own motion; calm air at a standstill is vertical.
fn drop_screen_velocity(fall_speed: f32) -> vec2<f32> {
    var v = camera.rain.xyz;
    if length(v) < 0.01 { v = vec3(0.0, -9.0, 0.0); }
    v.y += 9.0 - fall_speed;
    return vec2(dot(v, screen_right()), -dot(v, screen_up()));
}

fn rain_layer(screen: vec2<f32>, cell_size: vec2<f32>, speed: f32, slant: f32, stretch: f32, seed_offset: vec2<f32>) -> f32 {
    let p = vec2(
        (screen.x + screen.y * slant) / cell_size.x,
        screen.y / cell_size.y - camera.world.z * speed,
    );
    let cell = floor(p);
    let seed = precipitation_hash(cell + seed_offset);
    if seed >= camera.lighting.z * 0.85 { return 0.0; }
    let x = abs(fract(p.x) - precipitation_hash(cell + seed_offset + vec2(7.1, 3.7)));
    let length = (0.25 + 0.45 * precipitation_hash(cell + seed_offset + vec2(1.3, 9.2))) * stretch;
    let y = abs(fract(p.y) - 0.5);
    return (1.0 - smoothstep(0.006, 0.028, x)) * (1.0 - smoothstep(length * 0.5, length, y));
}

fn snow_layer(screen: vec2<f32>, cell_size: f32, speed: f32, drift_speed: f32, seed_offset: vec2<f32>) -> f32 {
    let sway = sin(camera.world.z * 0.9 + screen.y * 0.01 + seed_offset.x) * 6.0;
    let p = vec2(
        (screen.x + sway) / cell_size - camera.world.z * drift_speed,
        screen.y / cell_size - camera.world.z * speed,
    );
    let cell = floor(p);
    let seed = precipitation_hash(cell + seed_offset);
    if seed >= camera.lighting.w * 0.85 { return 0.0; }
    let centre = vec2(
        precipitation_hash(cell + seed_offset),
        precipitation_hash(cell + seed_offset + vec2(3.0, 7.0)),
    );
    let radius = 0.05 + 0.07 * precipitation_hash(cell + seed_offset + vec2(5.0, 1.0));
    return 1.0 - smoothstep(radius * 0.5, radius, length(fract(p) - centre));
}

// Windshield rain. A drop on glass is a small lens, not a white
// disc: mostly transparent, it inverts the scene behind it, so the
// top of the drop shows the darker ground and the bottom shows the
// brighter sky, with a dark outline where the meniscus turns away
// and a bright crescent low on the drop where it catches the sky.
// There is no scene texture to refract here (precipitation runs
// inside each scene shader), so the lens shading is derived from
// the background colour itself: darken, brighten and a small
// specular, never a flat pale fill. That flat fill was the old
// look: big uniform rings mixed toward pale blue-grey.
//
// Returns vec4(darken, brighten, specular, coverage), each 0..1,
// composited by the caller against the background colour.
fn drop_shading(local: vec2<f32>, sun_screen: vec2<f32>) -> vec4<f32> {
    let dist = length(local);
    if dist > 1.08 { return vec4(0.0); }
    let coverage = 1.0 - smoothstep(0.80, 1.0, dist);
    // Inverted lens gradient: dark up top, bright down low.
    let lens = clamp(-local.y, -1.0, 1.0);
    var darken = coverage * (0.16 + 0.30 * max(lens, 0.0));
    var brighten = coverage * 0.20 * max(-lens, 0.0);
    // Meniscus rim: dark where it faces up and sideways, a bright
    // crescent where it faces down toward the sky reflection.
    let rim = smoothstep(0.62, 0.92, dist) * (1.0 - smoothstep(0.94, 1.06, dist));
    darken += rim * 0.38 * (1.0 - smoothstep(0.05, 0.65, local.y));
    brighten += rim * 0.55 * smoothstep(0.25, 0.85, local.y);
    // One small specular toward the sun, not a glowing ring.
    let spec_centre = sun_screen * 0.42;
    let spec = pow(clamp(1.0 - length(local - spec_centre) / 0.38, 0.0, 1.0), 3.0)
        * coverage;
    return vec4(clamp(darken, 0.0, 0.85), brighten, spec, coverage);
}

// One layer of drops on a jittered grid. Sizes follow a skewed
// distribution (many small, few large) so there is no polka-dot
// regularity. A fraction of drops are runners: they grow, break
// loose and slide, leaving the cell; the rest sit and breathe in
// alpha as they accumulate and merge. At airflow speed every drop
// is dragged up the glass and stretched along the flow instead.
fn drop_layer(
    screen: vec2<f32>,
    cell_px: f32,
    radius_min: f32,
    radius_max: f32,
    density: f32,
    seed_offset: vec2<f32>,
    flow: f32,
    sun_screen: vec2<f32>,
) -> vec4<f32> {
    let p = screen / cell_px;
    let cell = floor(p);
    let seed = precipitation_hash(cell + seed_offset);
    if seed >= density { return vec4(0.0); }
    let h1 = precipitation_hash(cell + seed_offset + vec2(2.0, 8.0));
    let h2 = precipitation_hash(cell + seed_offset + vec2(4.0, 4.0));
    let h3 = precipitation_hash(cell + seed_offset + vec2(7.0, 1.0));
    let radius = mix(radius_min, radius_max, pow(h2, 2.4));
    let runner = step(0.72, h3);
    let time = camera.world.z;
    // Runners cycle: creep, break loose, slide out. Parked they
    // run down; in airflow they are blown up and outward.
    let cycle = fract(time * (0.05 + 0.10 * h1) + seed * 13.0);
    let slide = smoothstep(0.55, 1.0, cycle);
    let travel = mix(0.45, -0.85, flow) * runner * slide;
    let centre = vec2(
        0.28 + 0.44 * h1 + travel * flow * 0.35 * sign(h1 - 0.5),
        0.30 + 0.35 * h3 + travel,
    );
    // Fade runners in as they grow and out as they leave; sitters
    // swell slowly as they accumulate water.
    let grow = mix(
        0.55 + 0.45 * sin(time * 0.23 + seed * 40.0),
        smoothstep(0.0, 0.35, cycle) * (1.0 - smoothstep(0.92, 1.0, cycle)),
        runner,
    );
    let local_px = (fract(p) - centre) * cell_px;
    // Stretch along the flow direction (up the glass at speed,
    // slight vertical elongation parked, like a hanging drop).
    let stretch = vec2(mix(1.0, 0.72, flow), mix(0.88, 0.42, flow));
    let local = local_px * stretch / radius;
    var shading = drop_shading(local, sun_screen);
    shading *= grow;
    // A runner leaves a faint wet trail behind its head.
    if runner > 0.5 && slide > 0.02 {
        let trail_y = local_px.y + radius * 1.4;
        let trail = (1.0 - smoothstep(0.0, radius * 0.85, abs(local_px.x)))
            * smoothstep(0.0, radius * 2.0, trail_y)
            * (1.0 - smoothstep(radius * 3.0, cell_px * 0.55, trail_y))
            * slide * grow;
        shading.x += trail * 0.10;
        shading.y += trail * 0.02;
        shading.w = max(shading.w, trail * 0.5);
    }
    return shading;
}

// Runnels: the long merged streams that carry most of the water
// down a parked windshield, wobbling as they find a path, with a
// fatter head drop. In airflow they slant and run upward.
fn runnel_layer(
    screen: vec2<f32>,
    scale: f32,
    density: f32,
    flow: f32,
    sun_screen: vec2<f32>,
) -> vec4<f32> {
    let cell = vec2(64.0, 300.0) * scale;
    let p = screen / cell;
    let id = floor(p);
    let seed = precipitation_hash(id + vec2(31.0, 17.0));
    if seed >= density { return vec4(0.0); }
    let h1 = precipitation_hash(id + vec2(3.0, 9.0));
    let h2 = precipitation_hash(id + vec2(6.0, 2.0));
    let time = camera.world.z;
    let cycle = fract(time * (0.030 + 0.035 * h1) + seed * 17.0);
    let head_y = mix(-0.05, 1.05, smoothstep(0.0, 0.85, cycle));
    let width = (1.6 + 2.6 * h2) * scale;
    // Path wobbles; airflow shears the whole stream sideways.
    let wobble = sin(p.y * 9.0 + seed * 60.0) * 3.0 * scale
        + sin(p.y * 23.0 + seed * 31.0) * 1.2 * scale;
    let shear = (fract(p).y - head_y) * cell.y * flow * 0.55;
    let centre_x = (0.30 + 0.40 * h1) * cell.x + wobble + shear;
    let dx = fract(p).x * cell.x - centre_x;
    let behind = (head_y - fract(p).y) * cell.y;
    let stream = (1.0 - smoothstep(width * 0.35, width, abs(dx)))
        * smoothstep(-2.0 * scale, 6.0 * scale, behind)
        * (1.0 - smoothstep(cell.y * 0.45, cell.y * 0.95, behind));
    let fade = smoothstep(0.0, 0.08, cycle) * (1.0 - smoothstep(0.88, 1.0, cycle));
    var shading = vec4(stream * 0.16, stream * 0.035, 0.0, stream * 0.55) * fade;
    // Head drop at the front of the stream.
    let head = vec2(dx, (fract(p).y - head_y) * cell.y);
    let head_shading = drop_shading(head / (width * 1.9), sun_screen) * fade;
    shading = max(shading, head_shading);
    return shading;
}

// Wiper clearing: two arcs swept from pivots below the glass.
// Inside a swept arc most drops are gone; what remains is a faint
// smeared film and the arc boundary line where water piles up.
// The blade angle oscillates; clearing is strongest just behind
// the blade and decays as rain re-accumulates. No blade geometry
// exists in the model, so only the clearing is drawn.
fn wiper_clearing(screen: vec2<f32>, resolution: vec2<f32>) -> vec2<f32> {
    let aspect = resolution.x / max(resolution.y, 1.0);
    let p = vec2(screen.x / resolution.y, screen.y / resolution.y);
    let time = camera.world.z;
    // Slow intermittent sweep, offset so a fresh start already
    // shows a cleared arc instead of a parked blade.
    let sweep = sin(time * 0.55 + 1.2);
    var cleared = 0.0;
    var boundary = 0.0;
    for (var i = 0; i < 2; i += 1) {
        let pivot_x = select(0.30, 0.72, i == 1) * aspect;
        let rel = p - vec2(pivot_x, 1.06);
        let radius = length(rel);
        let angle = atan2(rel.x, -rel.y);
        let blade = sweep * 0.85 * select(1.0, -1.0, i == 1);
        let outward = select(angle, -angle, i == 1);
        let in_arc = smoothstep(0.86, 0.78, radius)
            * smoothstep(0.18, 0.30, radius)
            * smoothstep(-0.95, -0.80, outward)
            * (1.0 - smoothstep(0.18, 0.34, outward));
        // Recency: strongest on the side the blade just left.
        let behind = clamp((blade - angle) * sign(cos(time * 0.55 + 1.2)), -1.0, 1.0);
        let recency = 0.45 + 0.55 * smoothstep(-0.9, 0.15, behind);
        cleared = max(cleared, in_arc * recency);
        boundary = max(boundary,
            (1.0 - smoothstep(0.0, 0.010, abs(radius - 0.82)))
                * smoothstep(-0.95, -0.80, outward)
                * (1.0 - smoothstep(0.18, 0.34, outward)));
    }
    return vec2(clamp(cleared, 0.0, 1.0), boundary);
}

fn windshield_rain(colour: vec3<f32>, screen: vec2<f32>, daylight: f32) -> vec3<f32> {
    var resolution = camera.photo2.zw;
    if resolution.x < 16.0 || resolution.y < 16.0 {
        resolution = vec2(1280.0, 800.0);
    }
    let scale = resolution.y / 800.0;
    let intensity = clamp(camera.lighting.z, 0.0, 1.0);
    let flow = clamp(length(camera.rain.xz) / 45.0, 0.0, 1.0);
    // Sun direction on screen, for the specular offset. Under a
    // solid overcast there is no sun disc to catch, only sky.
    var cover = 0.0;
    for (var i = 0; i < 3; i += 1) {
        cover = max(cover, camera.clouds[i].z);
    }
    let sun_screen = normalize(vec2(
        dot(normalize(camera.sun.xyz), screen_right()),
        -dot(normalize(camera.sun.xyz), screen_up()),
    ) + vec2(0.0001, -0.0001));
    let sun_strength = daylight * (1.0 - 0.80 * cover)
        * smoothstep(-0.02, 0.25, camera.sun.y);

    let wiper = wiper_clearing(screen, resolution);
    let keep = 1.0 - wiper.x * 0.82;

    // Three scales: fine mist beads, sitting drops, big drops.
    // Density follows rain rate; even light rain wets the glass.
    var shading = drop_layer(screen, 17.0 * scale, 0.8 * scale, 2.4 * scale,
        0.25 + 0.65 * intensity, vec2(11.0, 3.0), flow, sun_screen) * 0.55;
    shading = max(shading, drop_layer(screen, 38.0 * scale, 1.6 * scale, 5.2 * scale,
        0.28 + 0.66 * intensity, vec2(21.0, 5.0), flow, sun_screen));
    shading = max(shading, drop_layer(screen, 92.0 * scale, 3.6 * scale, 10.5 * scale,
        0.16 + 0.52 * intensity, vec2(41.0, 9.0), flow, sun_screen));
    shading = max(shading, runnel_layer(screen, scale,
        0.14 + 0.48 * intensity, flow, sun_screen));
    shading *= keep;

    // Composite against the background: the drop mostly shows the
    // scene, shifted in brightness by the lens, plus sky crescent
    // and sun specular. Nothing here invents a colour of its own,
    // so drops over a teal hangar stay teal, only darker on top.
    var result = colour * (1.0 - clamp(shading.x, 0.0, 0.80));
    let sky_tint = mix(vec3(0.020, 0.026, 0.038), vec3(0.42, 0.47, 0.53), daylight);
    result += sky_tint * shading.y * (0.35 + 0.65 * daylight);
    result += vec3(1.0, 0.96, 0.88) * shading.z * sun_strength * 0.55;
    // Smeared film inside the swept arc and the pile-up line at
    // its edge: a faint veil, not a hard graphic arc.
    let film = fog_noise(screen / (46.0 * scale)) * 0.5
        + fog_noise(screen / (13.0 * scale) + vec2(7.0)) * 0.5;
    result = mix(result, result * 0.97 + sky_tint * 0.015,
        wiper.x * film * intensity * 0.35);
    result += sky_tint * wiper.y * intensity * 0.025;
    // Fine accumulation veil between drops in heavier rain.
    let veil = fog_noise(screen / (90.0 * scale) + vec2(3.0));
    result = mix(result, result * 0.96 + sky_tint * 0.03,
        veil * intensity * keep * 0.35);
    return result;
}

fn precipitation(colour: vec3<f32>, screen: vec2<f32>) -> vec3<f32> {
    var result = colour;
    var height_factor = 1.0;
    var cloud_base = 1000000.0;
    for (var i = 0; i < 3; i += 1) {
        if camera.clouds[i].z > 0.0 { cloud_base = min(cloud_base, camera.clouds[i].x); }
    }
    if cloud_base < 1000000.0 { height_factor = 1.0 - smoothstep(cloud_base, cloud_base + 600.0, camera.sun.w); }
    if height_factor <= 0.0 { return result; }
    let daylight = smoothstep(-0.105, 0.087, camera.sun.y);
    if camera.lighting.z > 0.0 {
        if camera.world.w > 0.5 {
            // Dust and wipe smears on the glass catch low sun and
            // scatter it, the milky patch every real windshield
            // has. Only toward the sun, only in the cockpit.
            let forward = normalize((camera.inverse_view_projection
                * vec4(0.0, 0.0, 1.0, 1.0)).xyz);
            let toward_sun = pow(max(dot(forward, normalize(camera.sun.xyz)), 0.0), 3.0);
            let smear = fog_noise(screen / 130.0) * 0.6
                + fog_noise(screen / 34.0 + vec2(9.0)) * 0.4;
            result += vec3(1.0, 0.88, 0.72) * smear * toward_sun
                * daylight * 0.10 * height_factor;
            result = mix(result, windshield_rain(result, screen, daylight),
                height_factor);
        } else {
            // Near layers are larger and faster than far ones,
            // which reads as depth instead of a curtain. Slant and
            // speed come from the apparent drop velocity, so a
            // crosswind or the takeoff roll leans the rain over.
            let motion = drop_screen_velocity(9.0);
            let slant = clamp(-motion.x / max(motion.y, 2.5), -1.6, 1.6);
            let pace = clamp(length(motion) / 9.0, 0.55, 4.5);
            let stretch = clamp(pace, 0.8, 2.2);
            let mask = rain_layer(screen, vec2(23.0, 52.0), 5.0 * pace, slant, stretch, vec2(0.0, 0.0)) * 0.30
                + rain_layer(screen, vec2(36.0, 74.0), 3.4 * pace, slant * 0.88, stretch, vec2(31.0, 7.0)) * 0.20
                + rain_layer(screen, vec2(58.0, 104.0), 2.2 * pace, slant * 0.76, stretch, vec2(57.0, 13.0)) * 0.13;
            let rain_colour = mix(vec3(0.030, 0.035, 0.050), vec3(0.34, 0.39, 0.45), daylight);
            result = mix(result, rain_colour, clamp(mask, 0.0, 1.0) * height_factor * mix(0.18, 0.42, daylight));
        }
    }
    if camera.lighting.w > 0.0 && camera.world.w <= 0.5 {
        // Snow falls slowly, so even a light wind drifts it well
        // off vertical; the drift is the same projection as rain.
        let motion = drop_screen_velocity(1.2);
        let pace = clamp(motion.y / 1.2, 0.5, 3.0);
        let drift = clamp(motion.x / 1.2, -3.0, 3.0);
        let mask = snow_layer(screen, 26.0, 0.55 * pace, 0.55 * drift, vec2(13.0, 17.0)) * 0.75
            + snow_layer(screen, 44.0, 0.35 * pace, 0.35 * drift, vec2(41.0, 3.0)) * 0.5;
        let snow_colour = mix(vec3(0.035, 0.040, 0.055), vec3(0.95, 0.97, 1.0), daylight);
        result = mix(result, snow_colour, clamp(mask, 0.0, 1.0) * height_factor * mix(0.4, 1.0, daylight));
    }
    return result;
}
