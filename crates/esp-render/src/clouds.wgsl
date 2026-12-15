// Extinction per metre at density 1, shared by every march through the
// volume so cloud shadows match the visible clouds.
const CLOUD_EXTINCTION: f32 = 0.0028;

fn cloud_hash(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}

fn cloud_noise(p: vec3<f32>) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    let s = f * f * (vec3(3.0) - 2.0 * f);
    let a = mix(cloud_hash(cell), cloud_hash(cell + vec3(1.0, 0.0, 0.0)), s.x);
    let b = mix(cloud_hash(cell + vec3(0.0, 1.0, 0.0)), cloud_hash(cell + vec3(1.0, 1.0, 0.0)), s.x);
    let c = mix(cloud_hash(cell + vec3(0.0, 0.0, 1.0)), cloud_hash(cell + vec3(1.0, 0.0, 1.0)), s.x);
    let d = mix(cloud_hash(cell + vec3(0.0, 1.0, 1.0)), cloud_hash(cell + vec3(1.0, 1.0, 1.0)), s.x);
    return mix(mix(a, b, s.y), mix(c, d, s.y), s.z);
}

// Density at a point, filtered for a march step of filter_m metres.
// Octaves finer than the step fade to their mean instead of aliasing:
// at grazing angles the far steps are kilometres long, and point
// samples there saturate into hard horizon streaks. The mean blend
// keeps the expected opacity while the variance goes away, and faded
// octaves are not evaluated at all.
fn cloud_density(position: vec3<f32>, layer: vec4<f32>, filter_m: f32) -> f32 {
    let local = (position.y - layer.x) / layer.y;
    if local <= 0.0 || local >= 1.0 { return 0.0; }
    // Layers reported above roughly 6 km are cirrus: thin, fibrous and
    // stretched along x, not another cumulus slab. Low layers take the
    // cirrus = 0 path unchanged.
    let cirrus = smoothstep(5500.0, 7500.0, layer.x);
    // Scattered and broken low layers tower; overcast decks do not.
    let cumulus = (1.0 - cirrus) * (1.0 - smoothstep(0.80, 0.98, layer.z));
    // A thicker layer is taller, not proportionally more opaque.
    let density_scale = mix(clamp(sqrt(600.0 / layer.y), 0.6, 1.0), 0.32, cirrus);
    let top_start = mix(0.45, 0.25, cirrus);
    let top_end = mix(1.0, 0.75, cirrus);
    let mean_weight = smoothstep(400.0, 1300.0, filter_m);
    var mean = 0.0;
    if mean_weight > 0.0 {
        // The mean envelope tops out at the average tower height, so
        // far-field opacity matches the towers seen up close.
        let envelope = smoothstep(0.0, 0.10, local)
            * (1.0 - smoothstep(
                mix(top_start, 0.27, cumulus),
                mix(top_end, 0.65, cumulus),
                local,
            ));
        mean = envelope * 0.95 * layer.z * (0.55 + 0.45 * layer.z) * density_scale;
        if mean_weight >= 0.999 { return mean; }
    }
    let scale = mix(
        vec3(0.00065, 0.0014, 0.00065),
        vec3(0.00016, 0.0026, 0.0011),
        cirrus,
    );
    let p = position * scale + vec3(17.3, 11.7, 29.1);
    // Three shape octaves; the offsets keep the octaves from aligning.
    var shape_noise = 0.50 * cloud_noise(p);
    let w2 = 1.0 - smoothstep(500.0, 1500.0, filter_m);
    if w2 > 0.001 {
        shape_noise += 0.30 * mix(0.5, cloud_noise(p * 2.13 + vec3(5.2, 1.3, 2.8)), w2);
    } else {
        shape_noise += 0.15;
    }
    let w3 = 1.0 - smoothstep(200.0, 650.0, filter_m);
    if w3 > 0.001 {
        shape_noise += 0.20 * mix(0.5, cloud_noise(p * 4.71 + vec3(1.7, 9.2, 4.1)), w3);
    } else {
        shape_noise += 0.10;
    }
    let threshold = 0.69 - layer.z * 0.44 + cirrus * 0.10;
    var shape = smoothstep(threshold, threshold + 0.14, shape_noise);
    // Overcast keeps a floor so the layer never fully opens.
    shape = max(shape, max((layer.z - 0.9) * 3.0, 0.0));
    if shape <= 0.0 { return mean * mean_weight; }
    // Flat-ish base. Cumulus tops follow a coarse per-cell tower height
    // so scattered layers silhouette as towers instead of a slab, while
    // overcast decks keep a flatter top. Coarse march steps (far field
    // and sun rays) use the mean tower height instead of sampling cells
    // they cannot resolve.
    let base = smoothstep(0.0, 0.10, local + (shape_noise - 0.5) * 0.08);
    var top_height = 0.78 + (shape_noise - 0.5) * 0.18;
    if cumulus > 0.001 {
        let detail_weight = 1.0 - smoothstep(500.0, 900.0, filter_m);
        if detail_weight > 0.001 {
            let cell = cloud_noise(vec3(
                position.x * 0.00042 + layer.x * 0.013,
                3.7,
                position.z * 0.00042 - layer.x * 0.007,
            ));
            let tower = 0.34 + 0.62 * smoothstep(0.32, 0.72, cell)
                + (shape_noise - 0.5) * 0.22;
            top_height = mix(top_height, tower, cumulus * detail_weight);
        }
        top_height = mix(top_height, 0.66, cumulus * (1.0 - detail_weight));
    }
    var top = 1.0 - smoothstep(top_height - 0.38, top_height, local);
    top = mix(
        top,
        1.0 - smoothstep(top_start, top_end, local - (shape_noise - 0.5) * 0.55),
        cirrus,
    );
    if base * top <= 0.001 { return mean * mean_weight; }
    // Two detail octaves erode edges far more than cores.
    var detail = 0.5;
    let wd = 1.0 - smoothstep(120.0, 400.0, filter_m);
    // Dense cores barely erode, so the mean detail is enough there.
    if wd > 0.001 && shape < 0.9 {
        let sampled = 0.65 * cloud_noise(p * 7.1 + vec3(3.1, 7.7, 1.9))
            + 0.35 * cloud_noise(p * 15.3 + vec3(8.4, 2.2, 6.6));
        detail = mix(0.5, sampled, wd);
    }
    let erosion = detail * (0.42 * (1.0 - shape) + 0.08 * shape) * mix(1.0, 1.6, cirrus);
    let eroded = clamp(shape - erosion, 0.0, 1.0);
    return mix(eroded * base * top * density_scale, mean, mean_weight);
}

// Integrate the same density used by visible clouds along a short solar ray.
// The 950 m floor on the filter keeps this to the two coarse shape
// octaves; detail erosion averages out over a shadow integral anyway.
fn cloud_sunlight(position: vec3<f32>, sun: vec3<f32>) -> f32 {
    if sun.y <= 0.02 { return 1.0; }
    let origin = vec3(camera.world.x + position.x, camera.sun.w + position.y, camera.world.y + position.z);
    var optical_depth = 0.0;
    for (var i = 0; i < 3; i += 1) {
        let layer = camera.clouds[i];
        if layer.z <= 0.0 || layer.y <= 0.0 || origin.y >= layer.x + layer.y { continue; }
        let start = max((layer.x - origin.y) / sun.y, 0.0);
        let end = (layer.x + layer.y - origin.y) / sun.y;
        let step = (end - start) / 4.0;
        for (var j = 0; j < 4; j += 1) {
            let p = origin + sun * (start + (f32(j) + 0.5) * step);
            optical_depth += cloud_density(p, layer, max(step, 950.0)) * step * CLOUD_EXTINCTION;
            if optical_depth > 4.0 { return exp(-optical_depth); }
        }
    }
    return exp(-optical_depth);
}

// Henyey-Greenstein phase, scaled so isotropic scattering is 1.
fn cloud_phase(mu: f32, g: f32) -> f32 {
    let denom = 1.0 + g * g - 2.0 * g * mu;
    return (1.0 - g * g) / (denom * sqrt(max(denom, 0.001)));
}

// Optical depth from a sample toward the sun: three steps through its
// own layer, then two through each other layer the ray crosses, so an
// upper deck shadows the clouds below it. Other layers use the cheap
// filtered density and are skipped once the sample is already dark.
fn cloud_light_depth(position: vec3<f32>, sun: vec3<f32>, layer: vec4<f32>, index: i32) -> f32 {
    // At twilight the sun is below the horizon but clouds are still lit;
    // march toward where the light comes from, not down into the layer.
    let dir = normalize(vec3(sun.x, max(sun.y, 0.04), sun.z));
    let to_top = (layer.x + layer.y - position.y) / dir.y;
    let reach = clamp(to_top, 80.0, 1400.0);
    let step = reach / 3.0;
    var depth = 0.0;
    for (var j = 0; j < 3; j += 1) {
        let p = position + dir * ((f32(j) + 0.5) * step);
        depth += cloud_density(p, layer, max(step, 950.0)) * step * CLOUD_EXTINCTION;
        if depth > 4.0 { return depth; }
    }
    for (var k = 0; k < 3; k += 1) {
        if k == index { continue; }
        let other = camera.clouds[k];
        if other.z <= 0.0 || other.y <= 0.0 { continue; }
        let start = max((other.x - position.y) / dir.y, 0.0);
        let end = (other.x + other.y - position.y) / dir.y;
        if end <= start { continue; }
        let other_step = (end - start) / 2.0;
        for (var j = 0; j < 2; j += 1) {
            let p = position + dir * (start + (f32(j) + 0.5) * other_step);
            depth += cloud_density(p, other, max(other_step, 950.0)) * other_step * CLOUD_EXTINCTION;
            if depth > 4.0 { return depth; }
        }
    }
    return depth;
}

struct CloudSample {
    // Premultiplied colour and coverage.
    colour: vec4<f32>,
    // Coverage-weighted mean distance of the contributing samples.
    distance: f32,
}

// A bounded ray march through a procedural volume for each reported cloud layer.
fn cloud_layer(ray: vec3<f32>, sun: vec3<f32>, layer: vec4<f32>, index: i32, max_distance: f32) -> CloudSample {
    if layer.z <= 0.0 || layer.y <= 0.0 { return CloudSample(vec4(0.0), max_distance); }
    var start = 0.0;
    var end = max_distance;
    if abs(ray.y) < 0.001 {
        if camera.sun.w < layer.x || camera.sun.w > layer.x + layer.y { return CloudSample(vec4(0.0), max_distance); }
    } else {
        let a = (layer.x - camera.sun.w) / ray.y;
        let b = (layer.x + layer.y - camera.sun.w) / ray.y;
        start = max(min(a, b), 0.0);
        end = min(max(a, b), max_distance);
    }
    // Clouds past this range are horizon haze, not volume worth marching.
    end = min(end, start + 32000.0);
    if end <= start { return CloudSample(vec4(0.0), max_distance); }
    let span = end - start;
    // Adaptive count, geometric spacing: fine steps near the camera where
    // detail is visible, coarse steps far away where the density filter
    // has already averaged the detail out.
    let steps = clamp(i32(span / 160.0), 10, 20);
    let daylight = smoothstep(-0.105, 0.087, sun.y);
    let mu = dot(ray, sun);
    // Forward lobe for the silver lining, weak back lobe for lit tops.
    let phase = min(mix(cloud_phase(mu, -0.25), cloud_phase(mu, 0.65), 0.7), 4.0);
    let air_mass = 1.0 / max(sun.y + 0.08, 0.08);
    let sun_colour = exp(-vec3(0.0512, 0.1128, 0.2696) * air_mass)
        * smoothstep(-0.08, 0.02, sun.y) * 0.62;
    // Moonlight lifts the night ambient and, below, lights cloud
    // tops toward the moon the way the sun term lights them by day.
    let moonlight = camera.moon.w * smoothstep(-0.02, 0.15, camera.moon.y)
        * (1.0 - daylight);
    let sky_ambient = mix(vec3(0.012, 0.016, 0.028), vec3(0.17, 0.22, 0.31), daylight)
        + vec3(0.030, 0.040, 0.060) * moonlight;
    let ground_ambient = mix(vec3(0.008, 0.009, 0.013), vec3(0.10, 0.10, 0.11), daylight)
        + vec3(0.012, 0.015, 0.022) * moonlight;
    // Per-direction jitter breaks up step banding without a noise texture.
    let jitter = fract(sin(dot(ray, vec3(12.9898, 78.233, 37.719)) + layer.x * 0.01) * 43758.5453);
    // On long grazing spans the jitter itself decorrelates neighbouring
    // rows into streaks; the density filter handles banding there.
    let jitter_amp = 1.0 - smoothstep(1500.0, 8000.0, span);
    var transmittance = 1.0;
    var colour = vec3(0.0);
    var weighted_distance = 0.0;
    for (var i = 0; i < 20; i += 1) {
        if i >= steps { break; }
        let t0 = f32(i) / f32(steps);
        let t1 = f32(i + 1) / f32(steps);
        let near = start + span * pow(t0, 1.5);
        let far = start + span * pow(t1, 1.5);
        let distance = mix(near, far, 0.5 + (jitter - 0.5) * jitter_amp);
        let step = far - near;
        let height = camera.sun.w + ray.y * distance;
        let local = clamp((height - layer.x) / layer.y, 0.0, 1.0);
        let position = vec3(camera.world.x + ray.x * distance, height, camera.world.y + ray.z * distance);
        let density = cloud_density(position, layer, step);
        if density <= 0.001 { continue; }
        // Fade the nearest metres so entering a cloud is not a hard wall,
        // and thin the far field into haze instead of a solid horizon band.
        let fade = smoothstep(0.0, 60.0, distance) * exp(-distance / 30000.0);
        let alpha = 1.0 - exp(-density * step * CLOUD_EXTINCTION * fade);
        var light = mix(ground_ambient, sky_ambient, 0.10 + 0.90 * local);
        // Samples that contribute under a percent of the pixel keep the
        // ambient term only; the sun march is the expensive part.
        if transmittance * alpha > 0.01 && (daylight > 0.001 || moonlight > 0.01) {
            // One light march per sample: the sun by day, the moon
            // on a moonlit night, never both.
            let light_dir = select(normalize(camera.moon.xyz), sun, daylight > 0.001);
            let depth = cloud_light_depth(position, light_dir, layer, index);
            // Softened Beer term stands in for multiple scattering.
            let light_transmittance = exp(-depth * 0.9) + 0.15 * exp(-depth * 0.2);
            // Powder: thin edges facing the light darken, so rims stay bright
            // against a darker core instead of the whole puff glowing.
            let powder = mix(1.0, 1.0 - exp(-density * 2.2), smoothstep(0.1, 0.85, mu));
            if daylight > 0.001 {
                light += sun_colour * phase * light_transmittance * powder;
            } else {
                let moon_mu = dot(ray, light_dir);
                let moon_phase = min(
                    mix(cloud_phase(moon_mu, -0.25), cloud_phase(moon_mu, 0.65), 0.7),
                    4.0,
                );
                light += vec3(0.55, 0.65, 0.85) * 0.16 * moonlight
                    * moon_phase * light_transmittance * powder;
            }
        }
        colour += transmittance * alpha * light;
        weighted_distance += transmittance * alpha * distance;
        transmittance *= 1.0 - alpha;
        if transmittance < 0.03 { break; }
    }
    let coverage = 1.0 - transmittance;
    return CloudSample(
        vec4(colour, coverage),
        select(max_distance, weighted_distance / max(coverage, 0.001), coverage > 0.001),
    );
}

struct StoredCloud {
    colour: vec4<f32>,
    // Mean cloud distance as a fraction of the 40 km march range.
    distance: f32,
}

// Upsample of the reduced cloud target. Colour uses a
// Catmull-Rom cubic over the 4x4 neighbourhood, clamped to the
// tap range so the negative lobes sharpen edges without ringing
// past them: bilinear blur was most of the quarter-resolution
// error against the full-resolution march, and cutting taps by
// cloud-distance disagreement made it worse, because the
// accumulated texel alpha is edge coverage and rejecting the
// sky-side taps throws that coverage away. Distance stays
// bilinear over the central taps, since the geometry gate that
// reads it wants a mean, not a sharpened value. Reads the
// cloud_colour and cloud_distance globals each including
// shader declares.
fn cubic_weight(d: f32) -> f32 {
    if d < 1.0 { return 1.5 * d * d * d - 2.5 * d * d + 1.0; }
    if d < 2.0 { return -0.5 * d * d * d + 2.5 * d * d - 4.0 * d + 2.0; }
    return 0.0;
}

fn upsampled_clouds(uv: vec2<f32>) -> StoredCloud {
    let dims = vec2<f32>(textureDimensions(cloud_colour));
    let texel = uv * dims - 0.5;
    let base = floor(texel);
    let frac = texel - base;
    var sum = vec4(0.0);
    var lo = vec4(1e9);
    var hi = vec4(-1e9);
    var distance_sum = 0.0;
    var weight_sum = 0.0;
    for (var y = -1; y < 3; y += 1) {
        for (var x = -1; x < 3; x += 1) {
            let offset = vec2(f32(x), f32(y));
            let coord = clamp(vec2<i32>(base + offset), vec2(0), vec2<i32>(dims) - 1);
            let tap = textureLoad(cloud_colour, coord, 0);
            sum += cubic_weight(abs(frac.x - offset.x))
                * cubic_weight(abs(frac.y - offset.y)) * tap;
            lo = min(lo, tap);
            hi = max(hi, tap);
            if x >= 0 && x < 2 && y >= 0 && y < 2 {
                let bilinear = (1.0 - abs(frac.x - offset.x))
                    * (1.0 - abs(frac.y - offset.y));
                distance_sum += bilinear * textureLoad(cloud_distance, coord, 0).r;
                weight_sum += bilinear;
            }
        }
    }
    return StoredCloud(
        clamp(sum, lo, hi),
        distance_sum / max(weight_sum, 0.0001),
    );
}
