// Volumetric cloud density and lighting, reimplemented from the
// published techniques behind modern cloud renderers (Nubis and
// Frostbite style Perlin-Worley shaping, multi-scatter octave
// lighting): a weather layer gives base, thickness, coverage and
// a convective flag, and everything else is procedural. No assets.
//
// layer = (base m MSL, thickness m, coverage 0..1, convective 0/1)

// Extinction per metre at density 1, shared by every march through
// the volume so cloud shadows match the visible clouds.
const CLOUD_EXTINCTION: f32 = 0.0028;

fn cloud_hash(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}

fn cloud_hash3(p: vec3<f32>) -> vec3<f32> {
    return vec3(
        cloud_hash(p),
        cloud_hash(p + vec3(19.19, 7.31, 3.97)),
        cloud_hash(p + vec3(5.73, 23.17, 11.41)),
    );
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

// Cellular distance to the nearest feature point. Subtracting this
// from billowy value noise is what turns puffs into cauliflower:
// round lobes with carved saddles between them.
fn cloud_worley(p: vec3<f32>) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    var nearest = 8.0;
    for (var z = -1; z <= 1; z += 1) {
        for (var y = -1; y <= 1; y += 1) {
            for (var x = -1; x <= 1; x += 1) {
                let offset = vec3(f32(x), f32(y), f32(z));
                let point = offset + cloud_hash3(cell + offset);
                let delta = point - f;
                nearest = min(nearest, dot(delta, delta));
            }
        }
    }
    return sqrt(nearest);
}

fn cloud_remap(value: f32, low: f32, high: f32) -> f32 {
    return clamp((value - low) / max(high - low, 0.001), 0.0, 1.0);
}

// Density at a point, filtered for a march step of filter_m metres.
// Octaves finer than the step fade to their mean instead of
// aliasing: at grazing angles the far steps are kilometres long,
// and point samples there saturate into hard horizon streaks.
fn cloud_density(position: vec3<f32>, layer: vec4<f32>, filter_m: f32) -> f32 {
    let local = (position.y - layer.x) / layer.y;
    let convective = layer.w;
    // Precipitation shafts hang below a convective base; every
    // other type ends at its base.
    if local <= -0.20 || local >= 1.0 { return 0.0; }
    if local < 0.0 && convective < 0.5 { return 0.0; }
    // Layers reported above roughly 6 km are cirrus: thin, fibrous
    // and stretched, not another cumulus slab.
    let cirrus = smoothstep(5500.0, 7500.0, layer.x) * (1.0 - convective);
    // Overcast non-convective layers are a stratocumulus deck:
    // cellular top, undulating dark base, no towers.
    let deck = (1.0 - cirrus) * (1.0 - convective)
        * smoothstep(0.82, 0.96, layer.z);
    let cumulus = clamp(1.0 - cirrus - deck, 0.0, 1.0);
    // A thicker layer is taller, not proportionally more opaque,
    // but a convective core is genuinely denser than fair weather.
    var density_scale = mix(clamp(sqrt(700.0 / layer.y), 0.55, 1.05), 0.30, cirrus);
    density_scale = mix(density_scale, 1.55, convective);
    density_scale = mix(density_scale, 1.10, deck);
    let mean_weight = smoothstep(500.0, 1600.0, filter_m);
    var mean = 0.0;
    if mean_weight > 0.0 {
        let envelope = smoothstep(0.0, 0.08, local)
            * (1.0 - smoothstep(mix(0.35, 0.72, deck), mix(0.72, 0.98, deck), local));
        mean = envelope * layer.z * (0.45 + 0.55 * layer.z) * density_scale;
        if mean_weight >= 0.999 { return mean; }
    }
    if local < 0.0 {
        // Virga: fall streaks under the convective core, stretched
        // vertically, fading before they reach the ground.
        let streak = cloud_noise(vec3(
            position.x * 0.0016 + 4.7,
            position.y * 0.00012,
            position.z * 0.0016 - 2.9,
        ));
        let shaft = smoothstep(0.52, 0.78, streak)
            * smoothstep(-0.20, -0.04, local) * (1.0 - smoothstep(-0.03, 0.0, local) * 0.4);
        return mix(shaft * 0.16 * layer.z, mean, mean_weight);
    }
    // Shape space. Cumulus cells are roughly as wide as the layer
    // is deep; cirrus stretches along x and compresses vertically;
    // a convective tower is narrower than its height.
    var scale = vec3(0.00062, 0.00115, 0.00062);
    scale = mix(scale, vec3(0.00042, 0.00062, 0.00042), convective);
    scale = mix(scale, vec3(0.00085, 0.0019, 0.00085), deck);
    scale = mix(scale, vec3(0.00014, 0.0028, 0.00105), cirrus);
    var p = position * scale + vec3(17.3, 11.7, 29.1);
    // Domain warp bends the field into billows and leaning towers
    // instead of axis-aligned blobs. Cirrus warps along its fibres.
    let warp_amp = mix(0.55, 1.4, cirrus);
    let warp = vec3(
        cloud_noise(p * 0.55 + vec3(3.1, 0.0, 7.7)),
        cloud_noise(p * 0.55 + vec3(9.2, 4.4, 1.3)),
        cloud_noise(p * 0.55 + vec3(5.6, 8.8, 2.2)),
    ) - 0.5;
    p += warp * warp_amp * vec3(1.0, 0.45, 1.0);
    // Perlin-Worley shape: billowy value noise carved by cellular
    // distance. The cellular term fades with the march filter like
    // every other octave.
    var shape_noise = 0.55 * cloud_noise(p);
    let w2 = 1.0 - smoothstep(600.0, 1800.0, filter_m);
    shape_noise += 0.45 * mix(0.5, cloud_noise(p * 2.17 + vec3(5.2, 1.3, 2.8)), w2);
    let w_worley = 1.0 - smoothstep(350.0, 1100.0, filter_m);
    if w_worley > 0.001 {
        let cells = cloud_worley(p * 1.35 + vec3(8.1, 2.6, 5.4));
        shape_noise = mix(shape_noise, cloud_remap(shape_noise, cells * 0.30, 1.0), w_worley);
    }
    // Coverage sets the threshold; the anvil of a convective cell
    // spreads near the top, so its threshold drops with height.
    // Regional formation mask, the procedural stand-in for a
    // weather map: coverage gathers into systems and open lanes
    // over tens of kilometres instead of one uniform field.
    let region = cloud_noise(vec3(
        position.x * 0.000045 + layer.x * 0.021,
        8.3,
        position.z * 0.000045 - layer.x * 0.013,
    ));
    var threshold = 0.56 - layer.z * 0.40 + cirrus * 0.06
        + (region - 0.5) * 0.16 * (1.0 - cirrus);
    threshold -= convective * smoothstep(0.62, 0.92, local) * 0.22;
    threshold -= deck * 0.16;
    var shape = cloud_remap(shape_noise, threshold, threshold + 0.30);
    shape = shape * shape * (3.0 - 2.0 * shape);
    if deck > 0.001 {
        // A deck never fully opens; holes are thin, not clear.
        shape = max(shape, deck * 0.55);
    }
    if shape <= 0.001 { return mean * mean_weight; }
    // Height gradient per type. Cumulus: flat base, tower tops from
    // a coarse cell field. Deck: cellular bumps on top, sagging
    // base. Convective: full-depth tower, flat anvil top. Cirrus:
    // a thin lens.
    let base_sag = deck * (cloud_noise(p * 0.8 + vec3(1.9, 6.1, 3.3)) - 0.5) * 0.16;
    let base = smoothstep(0.0, mix(0.07, 0.20, cirrus), local + base_sag
        + (shape_noise - 0.5) * 0.05);
    var top_height = 0.80 + (shape_noise - 0.5) * 0.20;
    if cumulus > 0.001 {
        let detail_weight = 1.0 - smoothstep(600.0, 1200.0, filter_m);
        if detail_weight > 0.001 {
            let cell = cloud_noise(vec3(
                position.x * 0.00040 + layer.x * 0.013,
                3.7,
                position.z * 0.00040 - layer.x * 0.007,
            ));
            let tower = 0.36 + 0.60 * smoothstep(0.30, 0.74, cell)
                + (shape_noise - 0.5) * 0.24;
            top_height = mix(top_height, tower, cumulus * detail_weight);
        } else {
            top_height = mix(top_height, 0.68, cumulus);
        }
    }
    var top = 1.0 - smoothstep(top_height - 0.34, top_height, local);
    top = mix(top, 1.0 - smoothstep(0.48, 0.96, local - (shape_noise - 0.5) * 0.55), deck);
    top = mix(top, 1.0 - smoothstep(0.86, 1.0, local - (shape_noise - 0.5) * 0.10), convective);
    top = mix(top, 1.0 - smoothstep(0.25, 0.80, local - (shape_noise - 0.5) * 0.55), cirrus);
    if base * top <= 0.001 { return mean * mean_weight; }
    // Detail erosion: high-frequency cellular noise eats the edges
    // and the tops into cauliflower, cores stay solid. Near the
    // camera this is also the wisp detail you fly through.
    var detail = 0.5;
    let wd = 1.0 - smoothstep(90.0, 420.0, filter_m);
    if wd > 0.001 && shape < 0.92 {
        // Detail advects and boils slowly inside the shape, so a
        // cloud you sit beside is alive, not a frozen sculpture.
        let boil = vec3(camera.world.z * 0.004, camera.world.z * 0.0025, 0.0);
        let fine = cloud_worley(p * 5.3 + vec3(3.1, 7.7, 1.9) + boil);
        let finer = cloud_noise(p * 11.7 + vec3(8.4, 2.2, 6.6) - boil);
        detail = mix(0.5, clamp(fine * 0.75 + finer * 0.45, 0.0, 1.0), wd);
    }
    let edge = 1.0 - shape;
    let erosion = detail * (0.38 * edge + 0.10 * shape)
        * (0.7 + 0.6 * smoothstep(0.45, 0.95, local))
        * mix(1.0, 1.7, cirrus);
    let eroded = clamp(shape - erosion, 0.0, 1.0);
    return mix(eroded * base * top * density_scale, mean, mean_weight);
}

// Integrate the same density used by visible clouds along a short
// solar ray, for cloud shadows on geometry. Enough steps that the
// shadow edge is soft and cellular, not a uniform dimming.
fn cloud_sunlight(position: vec3<f32>, sun: vec3<f32>) -> f32 {
    if sun.y <= 0.02 { return 1.0; }
    let origin = vec3(camera.world.x + position.x, camera.sun.w + position.y, camera.world.y + position.z);
    var optical_depth = 0.0;
    for (var i = 0; i < 3; i += 1) {
        let layer = camera.clouds[i];
        if layer.z <= 0.0 || layer.y <= 0.0 || origin.y >= layer.x + layer.y { continue; }
        let start = max((layer.x - origin.y) / sun.y, 0.0);
        let end = (layer.x + layer.y - origin.y) / sun.y;
        let step = (end - start) / 6.0;
        for (var j = 0; j < 6; j += 1) {
            let p = origin + sun * (start + (f32(j) + 0.5) * step);
            optical_depth += cloud_density(p, layer, max(step * 0.8, 220.0)) * step * CLOUD_EXTINCTION;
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

// Optical depth from a sample toward the sun: five widening steps
// through its own layer (a cone, so the shadow integral matches
// the solid angle the light actually arrives through), then two
// through each other layer the ray crosses, so an upper deck
// shadows the clouds below it.
fn cloud_light_depth(position: vec3<f32>, sun: vec3<f32>, layer: vec4<f32>, index: i32) -> f32 {
    // At twilight the sun is below the horizon but clouds are still
    // lit; march toward where the light comes from.
    let dir = normalize(vec3(sun.x, max(sun.y, 0.04), sun.z));
    let to_top = (layer.x + layer.y - position.y) / dir.y;
    let reach = clamp(to_top, 100.0, 2200.0);
    var depth = 0.0;
    var travelled = 0.0;
    for (var j = 0; j < 5; j += 1) {
        let step = reach * (0.10 + 0.09 * f32(j));
        let p = position + dir * (travelled + step * 0.5);
        depth += cloud_density(p, layer, max(step * 0.75, 160.0)) * step * CLOUD_EXTINCTION;
        travelled += step;
        if depth > 5.0 { return depth; }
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
            depth += cloud_density(p, other, max(other_step * 0.8, 300.0)) * other_step * CLOUD_EXTINCTION;
            if depth > 5.0 { return depth; }
        }
    }
    return depth;
}

// Multi-scatter approximation as an octave ladder: each successive
// octave sees less extinction, contributes less, and scatters more
// isotropically. This is what keeps thick cloud bright at the top
// and merely dark, not black, at the base.
fn cloud_sun_scatter(mu: f32, depth: f32) -> f32 {
    let back = cloud_phase(mu, -0.28);
    var total = 0.0;
    total += exp(-depth) * mix(back, cloud_phase(mu, 0.78), 0.72);
    total += 0.55 * exp(-depth * 0.42) * mix(back, cloud_phase(mu, 0.38), 0.55);
    total += 0.30 * exp(-depth * 0.16) * mix(back, cloud_phase(mu, 0.05), 0.40);
    return total / 1.85;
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
        if camera.sun.w < layer.x - layer.y * 0.20 || camera.sun.w > layer.x + layer.y {
            return CloudSample(vec4(0.0), max_distance);
        }
    } else {
        let low = layer.x - layer.y * 0.20 * layer.w;
        let a = (low - camera.sun.w) / ray.y;
        let b = (layer.x + layer.y - camera.sun.w) / ray.y;
        start = max(min(a, b), 0.0);
        end = min(max(a, b), max_distance);
    }
    // Clouds past this range are horizon haze, not volume worth marching.
    end = min(end, start + 36000.0);
    if end <= start { return CloudSample(vec4(0.0), max_distance); }
    let span = end - start;
    // Adaptive count, geometric spacing: fine steps near the camera
    // where wisps stream past, coarse steps far away where the
    // density filter has averaged the detail out.
    let steps = clamp(i32(span / 95.0), 16, 36);
    let daylight = smoothstep(-0.105, 0.087, sun.y);
    let night = 1.0 - smoothstep(-0.14, -0.02, sun.y);
    let mu = dot(ray, sun);
    let air_mass = 1.0 / max(sun.y + 0.08, 0.08);
    let sun_colour = exp(-vec3(0.0512, 0.1128, 0.2696) * air_mass)
        * smoothstep(-0.08, 0.02, sun.y) * 0.85;
    // Moonlight lifts the night ambient and lights cloud tops
    // toward the moon the way the sun term lights them by day.
    let moonlight = camera.moon.w * smoothstep(-0.02, 0.15, camera.moon.y)
        * (1.0 - daylight);
    // Night ambient is near black: unlit cloud is a silhouette
    // against the sky, lit only by moon and city glow from below.
    let sky_ambient = mix(vec3(0.0022, 0.0030, 0.0052), vec3(0.16, 0.21, 0.30), daylight)
        + vec3(0.010, 0.014, 0.022) * moonlight;
    let ground_ambient = mix(vec3(0.0012, 0.0014, 0.0020), vec3(0.085, 0.085, 0.09), daylight)
        + vec3(0.008, 0.010, 0.016) * moonlight;
    let city_glow = vec3(0.018, 0.010, 0.004) * night;
    // Per-direction jitter breaks up step banding without a noise
    // texture; on long grazing spans it decorrelates neighbouring
    // rows into streaks, so it fades there.
    let jitter = fract(sin(dot(ray, vec3(12.9898, 78.233, 37.719)) + layer.x * 0.01) * 43758.5453);
    let jitter_amp = 1.0 - smoothstep(1500.0, 8000.0, span);
    var transmittance = 1.0;
    var colour = vec3(0.0);
    var weighted_distance = 0.0;
    for (var i = 0; i < 36; i += 1) {
        if i >= steps { break; }
        let t0 = f32(i) / f32(steps);
        let t1 = f32(i + 1) / f32(steps);
        let near = start + span * pow(t0, 1.35);
        let far = start + span * pow(t1, 1.35);
        let distance = mix(near, far, 0.5 + (jitter - 0.5) * jitter_amp);
        let step = far - near;
        let height = camera.sun.w + ray.y * distance;
        let local = clamp((height - layer.x) / layer.y, 0.0, 1.0);
        let position = vec3(camera.world.x + ray.x * distance, height, camera.world.y + ray.z * distance);
        let density = cloud_density(position, layer, step);
        if density <= 0.001 { continue; }
        // Only the nearest metres fade, so wisps stream past the
        // cockpit and the core whites out instead of a hard wall
        // at arm's length or a hollow tunnel through the middle.
        let fade = smoothstep(0.0, 22.0, distance) * exp(-distance / 34000.0);
        let alpha = 1.0 - exp(-density * step * CLOUD_EXTINCTION * fade);
        // Ambient by height: sky from above, ground bounce and city
        // glow from below, darker at the base than the top.
        var light = mix(ground_ambient, sky_ambient, pow(local, 1.4))
            * (0.45 + 0.55 * local)
            + city_glow * (1.0 - local) * (1.0 - local);
        if transmittance * alpha > 0.008 && (daylight > 0.001 || moonlight > 0.01) {
            let light_dir = select(normalize(camera.moon.xyz), sun, daylight > 0.001);
            let depth = cloud_light_depth(position, light_dir, layer, index);
            // Powder: thin edges facing the light darken, so rims
            // stay bright against a darker core.
            let powder = mix(1.0, 1.0 - exp(-density * 2.4), smoothstep(0.05, 0.85, mu));
            if daylight > 0.001 {
                light += sun_colour * cloud_sun_scatter(mu, depth) * powder;
                // Crepuscular shaft: forward-scattered glow through
                // the thin parts when looking toward the sun.
                light += sun_colour * pow(max(mu, 0.0), 7.0)
                    * exp(-depth * 0.38) * 0.30;
            } else {
                let moon_mu = dot(ray, light_dir);
                light += vec3(0.55, 0.65, 0.85) * 0.05 * moonlight
                    * cloud_sun_scatter(moon_mu, depth) * powder;
            }
        }
        colour += transmittance * alpha * light;
        weighted_distance += transmittance * alpha * distance;
        transmittance *= 1.0 - alpha;
        if transmittance < 0.02 { break; }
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

// Bilateral upsample of the reduced cloud target: bilinear weights
// cut by cloud-distance disagreement with the nearest tap, so a
// near cloud edge does not bleed over sky (or a far deck) while
// smooth regions stay bilinear.
fn upsampled_clouds(uv: vec2<f32>) -> StoredCloud {
    let dims = vec2<f32>(textureDimensions(cloud_colour));
    let texel = uv * dims - 0.5;
    let base = floor(texel);
    let frac = texel - base;
    let nearest = clamp(vec2<i32>(round(texel)), vec2(0), vec2<i32>(dims) - 1);
    let reference = textureLoad(cloud_distance, nearest, 0).r;
    var sum = vec4(0.0);
    var distance_sum = 0.0;
    var weight_sum = 0.0;
    for (var y = 0; y < 2; y += 1) {
        for (var x = 0; x < 2; x += 1) {
            let offset = vec2(f32(x), f32(y));
            let coord = clamp(vec2<i32>(base + offset), vec2(0), vec2<i32>(dims) - 1);
            let spatial = (1.0 - abs(frac.x - offset.x)) * (1.0 - abs(frac.y - offset.y));
            let distance = textureLoad(cloud_distance, coord, 0).r;
            let scale = 0.15 * reference + 0.005;
            let range = exp(-pow((distance - reference) / scale, 2.0));
            let weight = spatial * range;
            sum += weight * textureLoad(cloud_colour, coord, 0);
            distance_sum += weight * distance;
            weight_sum += weight;
        }
    }
    let inv = 1.0 / max(weight_sum, 0.0001);
    return StoredCloud(sum * inv, distance_sum * inv);
}
