// Volumetric cloud density and lighting, reimplemented from the
// published techniques behind modern cloud renderers (Nubis and
// Frostbite style Perlin-Worley shaping, multi-scatter octave
// lighting): a weather layer gives base, thickness, coverage and
// a convective flag, and everything else is procedural. No assets.
//
// layer = (base m MSL, thickness m, coverage 0..1, convective 0/1)

// Extinction per metre at density 1, shared by every march through
// the volume so cloud shadows match the visible clouds.
const CLOUD_EXTINCTION: f32 = 0.0042;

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

// Convective organisation: storms are isolated cells on a coarse
// jittered grid, not a coverage field. Each cell is a tower core
// that narrows with height, then flares into a downwind anvil.
// Returns (gate 0..1, distance to cell axis m, local radius m).
// The gate is also the empty-space skip: outside every cell the
// density field is zero before any noise is evaluated.
fn cloud_cell(position: vec3<f32>, local: f32, coverage: f32) -> vec3<f32> {
    let spacing = 26000.0;
    let grid = floor(position.xz / spacing);
    var nearest = 1e9;
    var centre = vec2(0.0);
    for (var z = -1; z <= 1; z += 1) {
        for (var x = -1; x <= 1; x += 1) {
            let cell = grid + vec2(f32(x), f32(z));
            let jitter = vec2(
                cloud_hash(vec3(cell.x, 7.7, cell.y)),
                cloud_hash(vec3(cell.x, 3.1, cell.y + 19.19)),
            );
            let point = (cell + 0.15 + 0.7 * jitter) * spacing;
            let delta = position.xz - point;
            let dist = dot(delta, delta);
            if dist < nearest {
                nearest = dist;
                centre = point;
            }
        }
    }
    // Coverage sets cell size, not cell count: a reported storm
    // area is bigger cells, a scattered report is small ones with
    // clear air between them.
    let size = clamp(sqrt(coverage / 0.35), 0.55, 1.45);
    // Height profile of the footprint: wide flat base, narrower
    // tower, then the anvil shelf spreading downwind (+x) near
    // the top. This is the coverage curve of the type.
    var radius = mix(3800.0, 3000.0, smoothstep(0.0, 0.55, local));
    let anvil = smoothstep(0.74, 0.92, local);
    radius = mix(radius, 5800.0, anvil) * size;
    let axis = centre + vec2(2600.0 * anvil * size, 0.0);
    let rel = position.xz - axis;
    let ang = atan2(rel.y, rel.x);
    let lobe = cloud_noise(vec3(
        cos(ang) * 1.6 + 3.7, local * 4.5, sin(ang) * 1.6 - 1.9));
    radius *= mix(0.80 + 0.42 * lobe, 1.0, anvil * 0.6);
    var scaled = rel;
    scaled.x /= mix(1.0, 1.45, anvil);
    let dist = length(scaled);
    // Soft rim: the gate falls over the outer third of the
    // footprint so noise erosion, not the mask, draws the edge.
    let gate = 1.0 - smoothstep(mix(0.78, 0.45, anvil), mix(1.08, 1.15, anvil), dist / radius);
    return vec3(gate, dist, radius);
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
    // Thin mid-level layers are altocumulus: small lens cells in
    // rows, not a cumulus slab lifted to 4 km.
    let alto = (1.0 - cirrus) * (1.0 - deck) * (1.0 - convective)
        * smoothstep(2400.0, 3200.0, layer.x)
        * (1.0 - smoothstep(5200.0, 6200.0, layer.x))
        * (1.0 - smoothstep(450.0, 900.0, layer.y));
    let cumulus = clamp(1.0 - cirrus - deck - alto, 0.0, 1.0);
    // A thicker layer is taller, not proportionally more opaque,
    // but a convective core is genuinely denser than fair weather.
    var density_scale = mix(clamp(sqrt(700.0 / layer.y), 0.55, 1.05), 0.30, cirrus);
    density_scale = mix(density_scale, 2.30, convective);
    density_scale = mix(density_scale, 1.10, deck);
    // Convective cells gate everything below, including the far
    // mean field, so a distant storm stays one tower on the
    // horizon instead of a uniform grey band.
    var cell = vec3(1.0, 0.0, 1.0);
    if convective > 0.5 {
        cell = cloud_cell(position, clamp(local, 0.0, 1.0), layer.z);
        if cell.x <= 0.002 && local >= 0.0 { return 0.0; }
    }
    let mean_weight = smoothstep(1900.0, 4600.0, filter_m);
    var mean = 0.0;
    if mean_weight > 0.0 {
        let envelope = smoothstep(0.0, 0.08, local)
            * (1.0 - smoothstep(mix(0.35, 0.72, deck), mix(0.72, 0.98, deck), local));
        mean = envelope * layer.z * (0.45 + 0.55 * layer.z) * density_scale
            * mix(1.0, cell.x, convective);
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
        // Rain core under the cell axis, virga fringe around it:
        // densest at the centre, streaked and translucent outside.
        let core = 1.0 - smoothstep(0.25, 0.85, cell.y / max(cell.z, 1.0));
        let below_m = -local * layer.y;
        let shaft = smoothstep(0.42, 0.72, streak)
            * (1.0 - smoothstep(250.0, 1500.0, below_m));
        return mix(shaft * (0.38 + 0.95 * core) * cell.x, mean, mean_weight);
    }
    // Shape space. Cumulus cells are roughly as wide as the layer
    // is deep; cirrus stretches along x and compresses vertically;
    // a convective tower is narrower than its height.
    // Physical billow scales: cumulus lobes a few hundred metres,
    // deck rolls elongated along x, altocumulus cells smaller and
    // flatter, convective towers narrower than they are tall.
    var scale = vec3(0.00088, 0.00165, 0.00088);
    scale = mix(scale, vec3(0.00082, 0.00072, 0.00082), convective);
    scale = mix(scale, vec3(0.00072, 0.0026, 0.00110), deck);
    scale = mix(scale, vec3(0.00165, 0.0042, 0.00165), alto);
    scale = mix(scale, vec3(0.00014, 0.0028, 0.00105), cirrus);
    var p = position * scale + vec3(17.3, 11.7, 29.1);
    // Detail advects upward through a convective tower so it
    // boils and grows; other types drift with the layer only.
    p.y -= convective * camera.world.z * 0.004;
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
    // Three shape octaves at billow, lobe and tuft scale. The
    // filter is the march step, which is far longer than a pixel
    // footprint, so octaves survive to kilometre steps and only
    // the horizon average takes over beyond that.
    var shape_noise = 0.46 * cloud_noise(p);
    let w2 = 1.0 - smoothstep(1000.0, 3400.0, filter_m);
    shape_noise += 0.34 * mix(0.5, cloud_noise(p * 2.31 + vec3(5.2, 1.3, 2.8)), w2);
    let w3 = 1.0 - smoothstep(420.0, 1700.0, filter_m);
    shape_noise += 0.20 * mix(0.5, cloud_noise(p * 5.13 + vec3(9.4, 3.9, 7.1)), w3);
    let w_worley = 1.0 - smoothstep(750.0, 2800.0, filter_m);
    if w_worley > 0.001 {
        let cells = cloud_worley(p * 1.35 + vec3(8.1, 2.6, 5.4));
        shape_noise = mix(shape_noise, cloud_remap(shape_noise, cells * mix(0.42, 0.58, convective), 1.0), w_worley);
        let lobes = cloud_worley(p * 2.85 + vec3(4.4, 8.9, 1.2));
        shape_noise = mix(shape_noise, cloud_remap(shape_noise, lobes * mix(0.20, 0.32, convective), 1.0), w_worley * w3);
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
    // Second weather-map octave plus open lanes: formation variety
    // at 6 km and 25 km scale, like painter tiles, so fields have
    // streets, clusters and clear slots instead of uniform cover.
    let field = cloud_noise(vec3(
        position.x * 0.00016 - layer.x * 0.017,
        4.1,
        position.z * 0.00016 + layer.x * 0.009,
    ));
    let lane = abs(cloud_noise(vec3(
        position.x * 0.00007 + 31.0,
        12.9,
        position.z * 0.00007 - 17.0,
    )) - 0.5) * 2.0;
    var threshold = 0.63 - layer.z * 0.50 + cirrus * 0.06
        + ((region - 0.5) * 0.24 + (field - 0.5) * 0.13
            + (1.0 - smoothstep(0.0, 0.35, lane)) * 0.07) * (1.0 - cirrus);
    threshold -= convective * smoothstep(0.78, 0.95, local) * 0.15;
    // Cell mask as threshold shift: solid core, eroded rim, clear
    // air outside. The anvil rim gets a wider, fibrous edge than
    // the hard tower wall below it.
    threshold += convective * (1.0 - cell.x) * 0.55;
    threshold -= convective * cell.x * 0.24;
    threshold += convective * 0.08 * (1.0 - 0.4 * local);
    threshold -= deck * 0.16;
    // Edge hardness per type: cumulus edges turn over in a few
    // percent of a billow width in photos, cirrus over half.
    var edge_width = mix(0.15, 0.13, convective)
        + convective * smoothstep(0.72, 0.92, local) * 0.16;
    edge_width = mix(edge_width, 0.20, deck);
    edge_width = mix(edge_width, 0.17, alto);
    edge_width = mix(edge_width, 0.34, cirrus);
    var shape = cloud_remap(shape_noise, threshold, threshold + edge_width);
    shape = shape * shape * (3.0 - 2.0 * shape);
    shape = pow(shape, mix(1.30, 0.85, cirrus));
    if deck > 0.001 {
        // Cellular seams in the deck: closed cells stay solid,
        // the saddles between them thin toward the sky.
        let cell = cloud_worley(vec3(p.x * 0.55, 3.3, p.z * 0.55));
        shape *= mix(1.0, 0.30 + 0.88 * smoothstep(0.03, 0.55, cell), deck);
    }
    if deck > 0.001 {
        // A deck never fully opens; holes are thin, not clear.
        shape = max(shape, deck * 0.55);
    }
    if shape <= 0.001 && convective < 0.5 { return mean * mean_weight; }
    // Height gradient per type. Cumulus: flat base, tower tops from
    // a coarse cell field. Deck: cellular bumps on top, sagging
    // base. Convective: full-depth tower, flat anvil top. Cirrus:
    // a thin lens.
    // Mammatus pouches sag below deck and anvil bases at a
    // uniform pouch scale; cumulus bases stay one flat plane.
    let pouch = cloud_worley(vec3(p.x * 1.15, 7.7, p.z * 1.15));
    let mammatus = max(deck, convective * smoothstep(0.55, 0.85, layer.z));
    let base_sag = deck * (cloud_noise(p * 0.8 + vec3(1.9, 6.1, 3.3)) - 0.5) * 0.16
        - mammatus * (1.0 - smoothstep(0.05, 0.62, pouch)) * 0.09;
    let base = smoothstep(0.0, mix(0.045, 0.20, cirrus), local + base_sag
        + (shape_noise - 0.5) * 0.03 * (1.0 - cumulus));
    var top_height = 0.80 + (shape_noise - 0.5) * 0.20;
    if cumulus > 0.001 {
        let detail_weight = 1.0 - smoothstep(1300.0, 3200.0, filter_m);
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
    var top = 1.0 - smoothstep(top_height - 0.22, top_height, local);
    top = mix(top, 1.0 - smoothstep(0.40, 0.95, local - (shape_noise - 0.5) * 1.30), deck);
    top = mix(top, 1.0 - smoothstep(0.30, 0.85, local - (shape_noise - 0.5) * 0.70), alto);
    // Overshooting dome above the anvil near the cell axis, and
    // mammatus lobes sagging from the anvil underside: both are
    // height-curve features of the convective type, not noise.
    let dome = convective * 0.14 * exp(-pow(cell.y / 2200.0, 2.0));
    top = mix(top, 1.0 - smoothstep(0.86, 1.0,
        local - dome - (shape_noise - 0.5) * 0.18), convective);
    top = mix(top, 1.0 - smoothstep(0.25, 0.80, local - (shape_noise - 0.5) * 0.55), cirrus);
    if base * top <= 0.001 && convective < 0.5 { return mean * mean_weight; }
    // Detail erosion: high-frequency cellular noise eats the edges
    // and the tops into cauliflower, cores stay solid. Near the
    // camera this is also the wisp detail you fly through.
    var detail = 0.5;
    let wd = 1.0 - smoothstep(380.0, 1900.0, filter_m);
    if wd > 0.001 && shape < 0.97 {
        // Detail advects and boils slowly inside the shape, so a
        // cloud you sit beside is alive, not a frozen sculpture.
        // Detail in world space, isotropic: shape-space detail
        // inherits the type anisotropy and strata into stripes.
        let boil = vec3(camera.world.z * 1.7, camera.world.z * 1.1, 0.0);
        let fine = cloud_worley((position + boil) * 0.0045 + vec3(3.1, 7.7, 1.9));
        let finer = cloud_noise((position - boil) * 0.0105 + vec3(8.4, 2.2, 6.6));
        detail = mix(0.5, clamp(fine * 0.72 + finer * 0.34, 0.0, 1.0), wd);
    }
    let edge = 1.0 - shape;
    // Erosion depth: detail carves only within a shell of the
    // surface. Deep erosion on convective edges, shallow on the
    // deck, so cores stay solid and silhouettes stay readable.
    let depth = mix(0.55, 0.62, convective) * mix(1.0, 0.55, deck);
    let shell = 1.0 - smoothstep(depth, 1.0, shape);
    let erosion = detail * shell * (0.42 * edge + 0.13 * shape)
        * mix(1.0, 0.35 + 0.75 * smoothstep(0.68, 0.95, local), convective)
        * (0.65 + 0.75 * smoothstep(0.45, 0.95, local))
        * mix(1.0, 1.7, cirrus) * mix(1.0, 0.45, mammatus);
    let eroded = clamp(shape - erosion, 0.0, 1.0);
    var density = eroded * base * top;
    if deck > 0.001 {
        // A closed deck thins at the seams, it does not open
        // holes to the ground at 97 percent coverage.
        density = max(density,
            deck * 0.34 * base * (1.0 - smoothstep(0.55, 0.95, local)));
    }
    if convective > 0.5 {
        // Anvil shelf: a continuous fibrous sheet at the top,
        // mammatus lobes sagging from its underside. Without the
        // shelf floor the anvil breaks into disconnected wisps.
        let shelf = smoothstep(0.80, 0.88, local)
            * (1.0 - smoothstep(0.95, 1.0, local));
        // Anvil ice streams downwind in fibres, it is not a disc:
        // streak noise stretched along x breaks the shelf rim.
        let fibre = cloud_noise(vec3(
            position.x * 0.00050 + 6.1,
            position.y * 0.0012,
            position.z * 0.0012 - 3.4,
        ));
        let lobe = 1.0 - smoothstep(0.05, 0.60, pouch);
        let underside = smoothstep(0.68, 0.78, local)
            * (1.0 - smoothstep(0.80, 0.88, local));
        // Solid core floor: noise shapes the rim, the body of
        // the tower never opens holes to the sky.
        let core = smoothstep(0.25, 0.65, cell.x)
            * (1.0 - smoothstep(0.72, 0.88, local));
        density = max(density, 0.55 * core * base * (0.45 + 0.75 * shape_noise));
        density = max(density, cell.x * (0.45 * shelf
                * (0.12 + 0.88 * smoothstep(0.25, 0.75, fibre))
            + 0.15 * underside * lobe) * base
            * (0.35 + 0.95 * shape_noise));
    }
    // Density curve over height: a convective core gets denser
    // aloft, the anvil shelf itself is thinner than the tower.
    let gradient = mix(1.0,
        (0.95 + 0.40 * smoothstep(0.0, 0.65, local))
            * (1.0 - 0.38 * smoothstep(0.82, 0.98, local)),
        convective);
    return mix(density * density_scale * gradient, mean, mean_weight);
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
    var travelled = reach * 0.05 * cloud_hash(floor(position / 900.0));
    for (var j = 0; j < 7; j += 1) {
        let step = reach * (0.07 + 0.055 * f32(j));
        let p = position + dir * (travelled + step * 0.5);
        depth += cloud_density(p, layer, max(step * 0.8, 200.0)) * step * CLOUD_EXTINCTION;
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
    total += 1.58 * exp(-depth) * mix(back, cloud_phase(mu, 0.84), 0.74);
    total += 0.22 * exp(-depth * 0.55) * mix(back, cloud_phase(mu, 0.38), 0.52);
    total += 0.08 * exp(-depth * 0.22) * mix(back, cloud_phase(mu, 0.05), 0.38);
    return total / 1.58;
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
    end = min(end, start + 42000.0);
    if end <= start { return CloudSample(vec4(0.0), max_distance); }
    let span = end - start;
    // Adaptive count, geometric spacing: fine steps near the camera
    // where wisps stream past, coarse steps far away where the
    // density filter has averaged the detail out.
    let steps = clamp(i32(span / 48.0), 24, 80);
    let daylight = smoothstep(-0.105, 0.087, sun.y);
    let night = 1.0 - smoothstep(-0.14, -0.02, sun.y);
    let mu = dot(ray, sun);
    let air_mass = 1.0 / max(sun.y + 0.08, 0.08);
    let sun_colour = exp(-vec3(0.045, 0.115, 0.30) * air_mass)
        * smoothstep(-0.08, 0.02, sun.y) * 1.14;
    // Moonlight lifts the night ambient and lights cloud tops
    // toward the moon the way the sun term lights them by day.
    let moonlight = camera.moon.w * smoothstep(-0.02, 0.15, camera.moon.y)
        * (1.0 - daylight);
    // Night ambient is near black: unlit cloud is a silhouette
    // against the sky, lit only by moon and city glow from below.
    // Shadowed cloud is blue-grey sky light, never sun tinted;
    // ambient stays low so the sun term carries the contrast
    // between lit tops and dark bases seen in photos.
    // Ambient volume: heavy cover eats its own skylight, so an
    // overcast or storm base is darker than a fair-weather base
    // under the same sun.
    let cover_dim = 1.0 - 0.25 * smoothstep(0.55, 1.0, layer.z)
        - 0.22 * layer.w;
    let sky_ambient = mix(vec3(0.0022, 0.0030, 0.0052), vec3(0.055, 0.075, 0.120), daylight)
        * cover_dim
        + vec3(0.010, 0.014, 0.022) * moonlight;
    let ground_ambient = mix(vec3(0.0012, 0.0014, 0.0020), vec3(0.030, 0.033, 0.040), daylight)
        + vec3(0.008, 0.010, 0.016) * moonlight;
    let city_glow = vec3(0.018, 0.010, 0.004) * night;
    // Per-direction jitter breaks up step banding without a noise
    // texture; on long grazing spans it decorrelates neighbouring
    // rows into streaks, so it fades there.
    // Jitter decorrelates per frame (quantised time) so temporal
    // accumulation averages it away; a static per-ray hash bakes
    // crunchy dither into every edge instead.
    let frame = floor(camera.world.z * 60.0);
    let jitter = cloud_hash(ray * 91.7 + vec3(layer.x * 0.01, 3.1, frame * 0.37));
    let jitter_amp = 0.85 - smoothstep(6000.0, 20000.0, span) * 0.30;
    var transmittance = 1.0;
    var colour = vec3(0.0);
    var weighted_distance = 0.0;
    // Lightning: a double pulse every few seconds inside a
    // convective layer, lighting the cloud from within. The
    // hash gate skips some cycles so it is not a metronome.
    var flash = 0.0;
    if layer.w > 0.5 {
        let cycle = camera.world.z / 2.7;
        let gate = 0.45 + 0.55 * cloud_hash(vec3(floor(cycle), layer.x, 7.0));
        let phase = fract(cycle);
        flash = gate * (exp(-phase * 26.0) + 0.65 * exp(-abs(phase - 0.05) * 44.0));
    }
    for (var i = 0; i < 80; i += 1) {
        if i >= steps { break; }
        let t0 = f32(i) / f32(steps);
        let t1 = f32(i + 1) / f32(steps);
        // Exponential spacing: metre-scale steps in the wisps
        // beside the cockpit, kilometre steps at the horizon.
        let near = start + span * (exp(2.3 * t0) - 1.0) / 8.97;
        let far = start + span * (exp(2.3 * t1) - 1.0) / 8.97;
        let distance = mix(near, far, 0.5 + (jitter - 0.5) * jitter_amp);
        let step = far - near;
        let height = camera.sun.w + ray.y * distance;
        let local = clamp((height - layer.x) / layer.y, 0.0, 1.0);
        let position = vec3(camera.world.x + ray.x * distance, height, camera.world.y + ray.z * distance);
        // Filter by pixel footprint as well as step length: fine
        // erosion octaves finer than a texel at this range only
        // alias into speckle, whatever the step size is.
        let footprint = distance * 0.0026 * max(camera.temporal.w, 1.0);
        let density = cloud_density(position, layer, max(step * 0.65, footprint));
        if density <= 0.001 { continue; }
        // Only the nearest metres fade, so wisps stream past the
        // cockpit and the core whites out instead of a hard wall
        // at arm's length or a hollow tunnel through the middle.
        let fade = smoothstep(0.0, 22.0, distance) * exp(-distance / 65000.0);
        let alpha = 1.0 - exp(-density * step * CLOUD_EXTINCTION * fade);
        // Ambient by height: sky from above, ground bounce and city
        // glow from below, darker at the base than the top.
        // Convective bases are the darkest surface in the scene;
        // fair-weather bases keep more sky fill.
        let base_fill = mix(0.26, 0.10, layer.w);
        var light = mix(ground_ambient, sky_ambient, pow(local, 1.4))
            * (base_fill + (1.0 - base_fill) * pow(local, 1.6))
            + city_glow * (1.0 - local) * (1.0 - local);
        if layer.z > 0.82 && local > 0.45 {
            // Deck cell shading: raking light picks out the
            // cellular top relief the density field already has.
            let cell = cloud_noise(position * vec3(0.00085, 0.0, 0.00125)
                + vec3(6.2, 0.0, 3.8));
            light *= 0.68 + 0.66 * cell;
        }
        if flash > 0.003 {
            light += vec3(0.72, 0.80, 1.0) * flash * 2.1
                * (0.25 + 0.75 * (1.0 - local)) * density;
        }
        if transmittance * alpha > 0.008 && (daylight > 0.001 || moonlight > 0.01) {
            let light_dir = select(normalize(camera.moon.xyz), sun, daylight > 0.001);
            let depth = cloud_light_depth(position, light_dir, layer, index)
                * mix(1.4, 2.6, layer.w);
            // Powder: thin edges facing the light darken, so rims
            // stay bright against a darker core.
            let powder = mix(1.0, 1.0 - exp(-density * 2.4), smoothstep(0.05, 0.85, mu));
            if daylight > 0.001 {
                // At sunset the tops keep pink light after the
                // bases have gone blue-grey.
                let sunset = (1.0 - smoothstep(0.02, 0.30, sun.y)) * daylight;
                let tint = mix(sun_colour,
                    sun_colour * vec3(1.25, 0.72, 0.62),
                    sunset * pow(local, 2.0));
                let type_boost = (1.0 + 0.55 * layer.w * smoothstep(0.50, 0.90, local))
                    * mix(1.0, 0.18 + 0.82 * smoothstep(0.10, 0.75, local), layer.w)
                    * (1.0 + 0.38 * smoothstep(0.82, 0.96, layer.z)
                        * (1.0 - layer.w) * smoothstep(0.40, 0.85, local));
                var turret = 1.0;
                if layer.w > 0.5 {
                    let ahead = cloud_density(
                        position + sun * 380.0, layer, 300.0);
                    turret = exp(-ahead * 0.55);
                }
                light += tint * cloud_sun_scatter(mu, depth) * powder
                    * type_boost * turret;
                // Silver lining: a narrow bright rim only near
                // the sun, wider and warmer at sunset.
                light += tint * pow(max(mu, 0.0), mix(28.0, 10.0, sunset))
                    * exp(-depth * 0.65) * mix(0.85, 0.95, sunset);
                // Crepuscular shaft: forward-scattered glow through
                // the thin parts when looking toward the sun.
                light += sun_colour * pow(max(mu, 0.0), 7.0)
                    * exp(-depth * 0.38) * 0.17;
            } else {
                let moon_mu = dot(ray, light_dir);
                light += vec3(0.55, 0.65, 0.85) * 0.05 * moonlight
                    * cloud_sun_scatter(moon_mu, depth) * powder;
            }
        }
        if height < layer.x { light *= 0.30; }
        // Distance haze lifts shadow valleys toward horizon blue
        // instead of letting the ground show through the cloud.
        let haze = (1.0 - exp(-distance / 42000.0)) * daylight;
        light = mix(light, vec3(0.24, 0.33, 0.45), haze * 0.35);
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
            let scale = 0.38 * reference + 0.020;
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
