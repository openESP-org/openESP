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

// Windshield rain v3. Research summary in RAIN.md. A drop on
// glass is a lens: it inverts the scene behind it. There is no
// scene texture here (precipitation runs inside each scene
// shader, and the frame is MSAA with no sampled depth mask for
// the panel), so refraction uses the screen-space colour
// gradient: sampling the background at an offset inside the drop
// is approximated by colour + gradient * offset, which bends
// real edges (runway lines, light poles, terminal edges) inside
// drops instead of painting a fake gradient over them. The
// offset points opposite the drop-local position, the inverted
// image a real drop shows, with a slight per-channel split.
//
// DropSample.shading is vec4(darken, brighten, specular,
// coverage); offset is the refraction sample offset in pixels.
struct DropSample {
    shading: vec4<f32>,
    offset: vec2<f32>,
}

fn drop_shading(local: vec2<f32>, radius_px: f32, sun_screen: vec2<f32>) -> DropSample {
    let dist = length(local);
    if dist > 1.08 { return DropSample(vec4(0.0), vec2(0.0)); }
    let coverage = 1.0 - smoothstep(0.80, 1.0, dist);
    // Inverted lens gradient: dark up top, bright down low.
    let lens = clamp(-local.y, -1.0, 1.0);
    var darken = coverage * (0.10 + 0.22 * max(lens, 0.0));
    var brighten = coverage * 0.14 * max(-lens, 0.0);
    // Meniscus rim: dark where it faces up and sideways, a bright
    // crescent where it faces down toward the sky reflection.
    let rim = smoothstep(0.62, 0.92, dist) * (1.0 - smoothstep(0.94, 1.06, dist));
    darken += rim * 0.34 * (1.0 - smoothstep(0.05, 0.65, local.y));
    brighten += rim * 0.48 * smoothstep(0.25, 0.85, local.y);
    // One small specular toward the sun, not a glowing ring.
    let spec_centre = sun_screen * 0.42;
    let spec = pow(clamp(1.0 - length(local - spec_centre) / 0.38, 0.0, 1.0), 3.0)
        * coverage;
    // Lens offset grows toward the rim, where the surface slope
    // is steepest, and vanishes at the centre.
    let offset = -local * radius_px * (0.50 + 1.10 * dist) * coverage;
    return DropSample(
        vec4(clamp(darken, 0.0, 0.85), brighten, spec, coverage), offset);
}

fn merge_drop(a: DropSample, b: DropSample) -> DropSample {
    if b.shading.w > a.shading.w { return b; }
    return a;
}

// One layer of drops on a jittered grid. Sizes follow a skewed
// distribution (many small, few large) so there is no polka-dot
// regularity. Runners grow by merging, break loose and slide;
// sitters swell as they accumulate. Airflow drags drops up the
// glass, stretches them, vibrates them, and at speed the
// slipstream strips most sitters off entirely. Rain repellent
// beads smaller and rounder and runs off sooner; untreated glass
// sheets flatter and holds a film.
fn drop_layer(
    screen: vec2<f32>,
    cell_px: f32,
    radius_min: f32,
    radius_max: f32,
    density: f32,
    seed_offset: vec2<f32>,
    flow: f32,
    sun_screen: vec2<f32>,
) -> DropSample {
    let p = screen / cell_px;
    let cell = floor(p);
    let seed = precipitation_hash(cell + seed_offset);
    if seed >= density { return DropSample(vec4(0.0), vec2(0.0)); }
    let h1 = precipitation_hash(cell + seed_offset + vec2(2.0, 8.0));
    let h2 = precipitation_hash(cell + seed_offset + vec2(4.0, 4.0));
    let h3 = precipitation_hash(cell + seed_offset + vec2(7.0, 1.0));
    let repellent = clamp(camera.rain2.y, 0.0, 1.0);
    var radius = mix(radius_min, radius_max, pow(h2, 2.4))
        * mix(1.12, 0.78, repellent);
    let runner = step(mix(0.78, 0.58, repellent), h3);
    let time = camera.world.z;
    // Runners cycle: creep, break loose, slide out. Parked they
    // run down; in airflow they are blown up and outward.
    let cycle = fract(time * (0.05 + 0.10 * h1) * mix(0.8, 1.5, repellent)
        + seed * 13.0);
    let slide = smoothstep(0.55, 1.0, cycle);
    let travel = mix(0.45, -0.85, flow) * runner * slide;
    // Airflow vibration: drops shiver before they let go.
    let shiver = sin(time * 37.0 + seed * 90.0) * flow * 0.012;
    let centre = vec2(
        0.28 + 0.44 * h1 + travel * flow * 0.35 * sign(h1 - 0.5) + shiver,
        0.30 + 0.35 * h3 + travel,
    );
    // Sitters grow by merging neighbours, then either run or
    // settle; runners fade in growing and out leaving.
    let swell = 0.5 + 0.5 * sin(time * 0.23 + seed * 40.0);
    radius *= mix(0.72 + 0.45 * swell, 0.75 + 0.45 * smoothstep(0.0, 0.55, cycle), runner);
    let grow = mix(
        0.55 + 0.45 * swell,
        smoothstep(0.0, 0.35, cycle) * (1.0 - smoothstep(0.92, 1.0, cycle)),
        runner,
    );
    let local_px = (fract(p) - centre) * cell_px;
    // Stretch along the flow direction (up the glass at speed,
    // slight vertical elongation parked, like a hanging drop).
    // Repellent keeps drops round against the stretch.
    let stretch = vec2(
        mix(1.0, 0.72, flow * (1.0 - 0.5 * repellent)),
        mix(mix(0.82, 0.95, repellent), 0.40, flow * (1.0 - 0.4 * repellent)),
    );
    let local = local_px * stretch / radius;
    var sample = drop_shading(local, radius, sun_screen);
    sample.shading *= grow;
    sample.offset *= grow;
    // A runner leaves a faint wet trail behind its head, thinner
    // and shorter on repellent glass.
    if runner > 0.5 && slide > 0.02 {
        let trail_y = local_px.y + radius * 1.4;
        let trail = (1.0 - smoothstep(0.0, radius * 0.85, abs(local_px.x)))
            * smoothstep(0.0, radius * 2.0, trail_y)
            * (1.0 - smoothstep(radius * 3.0, cell_px * 0.55, trail_y))
            * slide * grow * mix(1.0, 0.45, repellent);
        sample.shading.x += trail * 0.10;
        sample.shading.y += trail * 0.02;
        sample.shading.w = max(sample.shading.w, trail * 0.5);
    }
    return sample;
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
) -> DropSample {
    let cell = vec2(64.0, 300.0) * scale;
    let p = screen / cell;
    let id = floor(p);
    let seed = precipitation_hash(id + vec2(31.0, 17.0));
    if seed >= density { return DropSample(vec4(0.0), vec2(0.0)); }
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
    var sample = DropSample(
        vec4(stream * 0.14, stream * 0.03, 0.0, stream * 0.5) * fade,
        vec2(-dx, 0.0) * stream * fade * 0.6);
    // Head drop at the front of the stream.
    let head = vec2(dx, (fract(p).y - head_y) * cell.y);
    var head_sample = drop_shading(head / (width * 1.9), width * 1.9, sun_screen);
    head_sample.shading *= fade;
    head_sample.offset *= fade;
    sample = merge_drop(sample, head_sample);
    return sample;
}

// Wiper sweep position 0 parked to 1 full travel, and whether
// the blade is moving. Mode 0 off: parked. 1 intermittent: one
// sweep, long park. 2 low and 3 high: continuous, high faster.
// The blade eases at both ends of travel like a real linkage.
// Mirrors wiper_sweep in sky.rs, which drives native model
// wiper animations from the same phase.
fn wiper_sweep(time: f32, mode: f32) -> vec2<f32> {
    if mode < 0.5 { return vec2(0.0, 0.0); }
    var period = 1.6;
    var duty = 1.0;
    if mode < 1.5 { period = 7.0; duty = 0.20; }
    if mode > 2.5 { period = 0.9; }
    let phase = fract(time / period + 0.31);
    if phase > duty { return vec2(0.0, 0.0); }
    let swing = phase / duty;
    let triangle = 1.0 - abs(swing * 2.0 - 1.0);
    let eased = triangle * triangle * (3.0 - 2.0 * triangle);
    return vec2(eased, 1.0);
}

// Wiper clearing and blade: two opposed arcs swept from pivots
// below the glass, parked vertical at the centre pillar. Inside a swept arc most drops are gone; what remains is
// a faint smeared film and the arc boundary line where water
// piles up. The blade itself is drawn as a dark band with a wet
// edge highlight, parked at rest when off. Clearing decays as
// rain re-accumulates behind the blade; intermittent leaves the
// glass wet again before the next sweep, which is the point of
// intermittent. Returns vec3(cleared, boundary, blade).
fn wiper_clearing(screen: vec2<f32>, resolution: vec2<f32>) -> vec3<f32> {
    let aspect = resolution.x / max(resolution.y, 1.0);
    let p = vec2(screen.x / resolution.y, screen.y / resolution.y);
    let time = camera.world.z;
    let mode = clamp(camera.rain2.x, 0.0, 3.0);
    let sweep = wiper_sweep(time, mode);
    // Re-accumulation: with wipers off nothing is cleared; on
    // intermittent the cleared arc fades during the park.
    var freshness = 1.0;
    if mode < 0.5 { freshness = 0.0; }
    if mode > 0.5 && mode < 1.5 && sweep.y < 0.5 {
        freshness = 0.35;
    }
    var cleared = 0.0;
    var boundary = 0.0;
    var blade_mask = 0.0;
    for (var i = 0; i < 2; i += 1) {
        let pivot_x = select(0.30, 0.72, i == 1) * aspect;
        let rel = p - vec2(pivot_x, 1.06);
        let radius = length(rel);
        let angle = atan2(rel.x, -rel.y);
        // Opposed wipers, A320 style: parked vertical against
        // the centre pillar, sweeping outward. The old mapping
        // drove both blades across the centre at full travel,
        // which drew a crossed X on the glass.
        let side = select(-1.0, 1.0, i == 1);
        let blade = side * sweep.x * 0.85;
        let outward = side * angle;
        let in_arc = smoothstep(0.86, 0.78, radius)
            * smoothstep(0.18, 0.30, radius)
            * smoothstep(-0.16, -0.02, outward)
            * (1.0 - smoothstep(0.78, 0.94, outward));
        // Recency: strongest where the blade just passed, fading
        // as rain re-accumulates behind it.
        let behind = clamp((sweep.x * 0.85 - outward), -1.0, 1.0);
        let recency = mix(0.55, 0.45 + 0.55 * smoothstep(-0.25, 0.35, behind), sweep.y);
        cleared = max(cleared, in_arc * recency * freshness);
        boundary = max(boundary,
            (1.0 - smoothstep(0.0, 0.010, abs(radius - 0.82)))
                * smoothstep(-0.16, -0.02, outward)
                * (1.0 - smoothstep(0.78, 0.94, outward))
                * freshness);
        // Blade band along the current blade angle, tapering at
        // the tip, with the arm thinner than the rubber.
        let angular = abs(angle - blade);
        let band = (1.0 - smoothstep(0.0025, 0.0075, angular))
            * smoothstep(0.16, 0.24, radius)
            * (1.0 - smoothstep(0.70, 0.76, radius));
        blade_mask = max(blade_mask, band);
    }
    return vec3(clamp(cleared, 0.0, 1.0), boundary, blade_mask);
}

fn windshield_rain(
    colour: vec3<f32>,
    screen: vec2<f32>,
    daylight: f32,
    grad_x: vec3<f32>,
    grad_y: vec3<f32>,
    with_wiper: bool,
) -> vec3<f32> {
    var resolution = camera.photo2.zw;
    if resolution.x < 16.0 || resolution.y < 16.0 {
        resolution = vec2(1280.0, 800.0);
    }
    let scale = resolution.y / 800.0;
    // Glass wets from falling rain and from cloud moisture
    // deposit alike: fly through cloud with no rain reported
    // and the windshield still beads up.
    let intensity = clamp(max(camera.lighting.z, camera.effects.y), 0.0, 1.0);
    let flow = clamp(length(camera.rain.xz) / 45.0, 0.0, 1.0);
    let repellent = clamp(camera.rain2.y, 0.0, 1.0);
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

    let wiper = select(vec3(0.0), wiper_clearing(screen, resolution), with_wiper);
    let keep = 1.0 - wiper.x * 0.86;
    // Slipstream strips sitting drops at speed; runners and
    // runnels remain as streaks racing up the glass.
    let sitter_keep = 1.0 - flow * flow * 0.62;

    // Three scales: fine mist beads, sitting drops, big drops.
    // Density follows rain rate; even light rain wets the glass.
    var sample = drop_layer(screen, 17.0 * scale, 0.8 * scale, 2.4 * scale,
        (0.25 + 0.65 * intensity) * sitter_keep, vec2(11.0, 3.0), flow, sun_screen);
    sample.shading *= 0.55;
    sample.offset *= 0.55;
    sample = merge_drop(sample, drop_layer(screen, 38.0 * scale, 1.6 * scale, 5.2 * scale,
        (0.28 + 0.66 * intensity) * mix(1.0, 0.55, flow), vec2(21.0, 5.0), flow, sun_screen));
    sample = merge_drop(sample, drop_layer(screen, 92.0 * scale, 3.6 * scale, 10.5 * scale,
        0.16 + 0.52 * intensity, vec2(41.0, 9.0), flow, sun_screen));
    sample = merge_drop(sample, runnel_layer(screen, scale,
        (0.14 + 0.48 * intensity) * mix(1.0, 0.5, repellent), flow, sun_screen));
    sample.shading *= keep;
    sample.offset *= keep;
    let shading = sample.shading;

    // Refraction: sample the background at the lens offset via
    // its screen gradient, per channel with a small split for
    // the chromatic edge real drops show against bright lines.
    // Offset is clamped so a hard edge cannot explode.
    let offset = clamp(sample.offset, vec2(-14.0 * scale), vec2(14.0 * scale));
    var refracted = colour;
    refracted.r += grad_x.r * offset.x * 1.07 + grad_y.r * offset.y * 1.07;
    refracted.g += grad_x.g * offset.x + grad_y.g * offset.y;
    refracted.b += grad_x.b * offset.x * 0.93 + grad_y.b * offset.y * 0.93;
    refracted = clamp(refracted, vec3(0.0), vec3(1.6));
    var result = mix(colour, refracted, clamp(shading.w, 0.0, 1.0) * 0.88);
    result *= 1.0 - clamp(shading.x, 0.0, 0.80);
    let sky_tint = mix(vec3(0.020, 0.026, 0.038), vec3(0.42, 0.47, 0.53), daylight);
    result += sky_tint * shading.y * (0.35 + 0.65 * daylight);
    result += vec3(1.0, 0.96, 0.88) * shading.z * sun_strength * 0.55;
    // Night: a drop over an airfield light collects it and glows
    // with the light's own colour; over dark ground it stays
    // dark. No invented white bubbles.
    let luminance = dot(colour, vec3(0.299, 0.587, 0.114));
    let night_glint = smoothstep(0.22, 0.85, luminance) * (1.0 - daylight);
    result += colour * shading.w * night_glint * 0.85;
    result += sky_tint * shading.z * (1.0 - daylight) * 0.35;
    // Smeared film inside the swept arc and the pile-up line at
    // its edge: a faint veil, not a hard graphic arc. Repellent
    // glass smears far less.
    let film = fog_noise(screen / (46.0 * scale)) * 0.5
        + fog_noise(screen / (13.0 * scale) + vec2(7.0)) * 0.5;
    result = mix(result, result * 0.97 + sky_tint * 0.015,
        wiper.x * film * intensity * 0.35 * mix(1.0, 0.3, repellent));
    result += sky_tint * wiper.y * intensity * 0.025;
    // Fine accumulation veil between drops in heavier rain,
    // sheeting on untreated glass, beading off repellent glass.
    let veil = fog_noise(screen / (90.0 * scale) + vec2(3.0));
    result = mix(result, result * 0.96 + sky_tint * 0.03,
        veil * intensity * keep * 0.35 * mix(1.0, 0.25, repellent));
    // Interior condensation: fogs from the edges and corners
    // inward, cleared where the wiper arc and demist reach.
    let condensation = clamp(camera.rain2.z, 0.0, 1.0);
    if condensation > 0.01 {
        let centred = abs(screen / resolution - vec2(0.5)) * 2.0;
        let edge_fog = smoothstep(0.25, 1.15, max(centred.x, centred.y));
        let fog_amount = condensation * edge_fog * (1.0 - wiper.x * 0.7)
            * (0.55 + 0.45 * fog_noise(screen / (60.0 * scale) + vec2(5.0)));
        result = mix(result, sky_tint * mix(0.35, 1.0, daylight) + result * 0.35,
            clamp(fog_amount, 0.0, 0.75));
    }
    // Icing: frost feathers in from the corners and edges where
    // the heated centre pane does not reach, crystalline noise,
    // not smooth fog. The wiper arc stays clearer.
    let icing = clamp(camera.effects.w, 0.0, 1.0);
    if icing > 0.01 {
        let centred = abs(screen / resolution - vec2(0.5)) * 2.0;
        let edge = smoothstep(0.15, 1.05, max(centred.x, centred.y));
        let crystal = fog_noise(screen / (7.0 * scale))
            * fog_noise(screen / (23.0 * scale) + vec2(4.0));
        let frost = icing * edge * (0.45 + 0.85 * crystal)
            * (1.0 - wiper.x * 0.55);
        result = mix(result,
            mix(vec3(0.05, 0.06, 0.08), vec3(0.82, 0.87, 0.94), daylight),
            clamp(frost, 0.0, 0.85));
    }
    // St Elmo's fire: corona discharge crawls the windshield
    // edges in charged convective cloud, faint violet-blue and
    // flickering. Only with moisture deposit and a convective
    // layer present.
    var convective = 0.0;
    for (var i = 0; i < 3; i += 1) {
        convective = max(convective, camera.clouds[i].w);
    }
    if convective > 0.5 && camera.effects.y > 0.25 {
        let centred = abs(screen / resolution - vec2(0.5)) * 2.0;
        let edge = smoothstep(0.55, 1.0, max(centred.x, centred.y));
        let flicker = 0.6 + 0.4 * sin(camera.world.z * 23.0
            + fog_noise(screen / (31.0 * scale)) * 20.0);
        result += vec3(0.35, 0.30, 0.95) * edge * flicker
            * camera.effects.y * 0.05;
    }
    // The blade itself: near-black rubber with a wet top edge.
    result = mix(result, vec3(0.008, 0.009, 0.011), wiper.z * 0.94);
    result += sky_tint * wiper.z * wiper.z * (0.02 + 0.05 * daylight);
    return result;
}

fn precipitation(colour: vec3<f32>, screen: vec2<f32>) -> vec3<f32> {
    // Background gradient for droplet refraction, taken before
    // any branching on view type.
    let grad_x = dpdx(colour);
    let grad_y = dpdy(colour);
    var result = colour;
    var height_factor = 1.0;
    var cloud_base = 1000000.0;
    for (var i = 0; i < 3; i += 1) {
        if camera.clouds[i].z > 0.0 { cloud_base = min(cloud_base, camera.clouds[i].x); }
    }
    if cloud_base < 1000000.0 { height_factor = 1.0 - smoothstep(cloud_base, cloud_base + 600.0, camera.sun.w); }
    let daylight = daylight_factor(camera.sun.y);
    // Lightning inside a convective layer lights the cockpit and
    // the cloud around it with the same double pulse the cloud
    // march uses (2.7 s cycle), so flash and cloud agree.
    var convective = 0.0;
    for (var i = 0; i < 3; i += 1) {
        convective = max(convective, camera.clouds[i].w);
    }
    if convective > 0.5 && camera.lighting.z > 0.02 {
        let cycle = camera.world.z / 2.7;
        let gate = 0.45 + 0.55 * precipitation_hash(vec2(floor(cycle), 7.0));
        let phase = fract(cycle);
        let flash = gate * (exp(-phase * 26.0)
            + 0.65 * exp(-abs(phase - 0.05) * 44.0))
            * smoothstep(0.05, 0.30, camera.lighting.z);
        let cockpit_boost = select(0.35, 1.0, camera.world.w > 0.5);
        result += vec3(0.72, 0.80, 1.0) * flash * 0.16 * cockpit_boost
            * (1.0 - daylight * 0.55);
    }
    if height_factor <= 0.0 && camera.effects.y <= 0.01 { return result; }
    if camera.lighting.z > 0.0 || camera.effects.y > 0.01 {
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
            result = mix(result, windshield_rain(result, screen, daylight, grad_x, grad_y, true),
                max(height_factor, clamp(camera.effects.y, 0.0, 1.0)));
        } else {
            // Near layers are larger and faster than far ones,
            // which reads as depth instead of a curtain. Slant and
            // speed come from the apparent drop velocity, so a
            // crosswind or the takeoff roll leans the rain over.
            let motion = drop_screen_velocity(9.0);
            let slant = clamp(-motion.x / max(motion.y, 2.5), -1.6, 1.6);
            let pace = clamp(length(motion) / 9.0, 0.55, 4.5);
            let stretch = clamp(pace, 0.8, 2.2);
            let mask = rain_layer(screen, vec2(15.0, 34.0), 7.0 * pace, slant, stretch, vec2(71.0, 19.0)) * 0.10
                + rain_layer(screen, vec2(23.0, 52.0), 5.0 * pace, slant, stretch, vec2(0.0, 0.0)) * 0.22
                + rain_layer(screen, vec2(36.0, 74.0), 3.4 * pace, slant * 0.88, stretch, vec2(31.0, 7.0)) * 0.20
                + rain_layer(screen, vec2(58.0, 104.0), 2.2 * pace, slant * 0.76, stretch, vec2(57.0, 13.0)) * 0.13;
            let rain_colour = mix(vec3(0.006, 0.007, 0.010), vec3(0.34, 0.39, 0.45), daylight);
            result = mix(result, rain_colour, clamp(mask, 0.0, 1.0) * height_factor * mix(0.14, 0.30, daylight));
            // Exterior camera in cloud: droplets bead on the
            // lens and streak with the airflow, lighter than the
            // windshield because there is no glass to hold them.
            if camera.effects.y > 0.03 {
                let lens = windshield_rain(result, screen, daylight, grad_x, grad_y, true);
                result = mix(result, lens, camera.effects.y * 0.40);
            }
        }
    }
    // Heat haze: hot tarmac shimmers on a still bright day. The
    // background gradient is offset by rising thermal noise,
    // strongest low in the frame near the ground.
    if camera.lighting.z < 0.01 && daylight > 0.7 && camera.sun.w < 2500.0 {
        var resolution = camera.photo2.zw;
        if resolution.x < 16.0 { resolution = vec2(1280.0, 800.0); }
        let low = smoothstep(0.45, 0.95, screen.y / resolution.y);
        let thermal = fog_noise(vec2(screen.x / 26.0,
            screen.y / 9.0 - camera.world.z * 1.7)) - 0.5;
        let shimmer = thermal * low * daylight * 3.2;
        result += grad_x * shimmer + grad_y * shimmer * 0.4;
    }
    if camera.lighting.w > 0.0 && camera.world.w <= 0.5 {
        // Snow falls slowly, so even a light wind drifts it well
        // off vertical; the drift is the same projection as rain.
        let motion = drop_screen_velocity(1.2);
        let pace = clamp(motion.y / 1.2, 0.5, 3.0);
        let drift = clamp(motion.x / 1.2, -3.0, 3.0);
        let mask = snow_layer(screen, 26.0, 0.55 * pace, 0.55 * drift, vec2(13.0, 17.0)) * 0.75
            + snow_layer(screen, 44.0, 0.35 * pace, 0.35 * drift, vec2(41.0, 3.0)) * 0.5;
        let snow_colour = mix(vec3(0.008, 0.009, 0.012), vec3(0.95, 0.97, 1.0), daylight);
        result = mix(result, snow_colour, clamp(mask, 0.0, 1.0) * height_factor * mix(0.4, 1.0, daylight));
    }
    return result;
}
