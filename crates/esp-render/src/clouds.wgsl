// Volumetric cloud density and lighting, reimplemented from the
// published techniques behind modern cloud renderers (Nubis and
// Frostbite style Perlin-Worley shaping, multi-scatter octave
// lighting): a weather layer gives base, thickness, coverage and
// a convective flag, and everything else is procedural. No assets.
//
// layer = (base m MSL, thickness m, coverage 0..1, convective 0/1)

// Extinction per metre at density 1, shared by every march through
// the volume so cloud shadows match the visible clouds.
// Low enough that one march step is not opaque by itself: at the
// old value a 500 m step saturated alpha, so the visible surface
// was whichever step shell first hit dense cloud, quantised into
// strata and halftone dot patches wherever jitter shifted it.
const CLOUD_EXTINCTION: f32 = 0.0030;

// One light system for the whole scene: cloud, rain shaft, sea
// and haze all take their sun and sky colours from these two, so
// no element sits in the frame with its own tint. Direct sun is
// near white at working elevations and only goes orange when the
// air mass is genuinely long; shadowed cloud is lit by blue sky.
fn sun_light_colour(sun_y: f32) -> vec3<f32> {
    let air_mass = 1.0 / max(sun_y + 0.08, 0.08);
    return exp(-vec3(0.016, 0.042, 0.105) * air_mass)
        * smoothstep(-0.08, 0.02, sun_y) * 1.16;
}

fn sky_light_colour(daylight: f32) -> vec3<f32> {
    return mix(vec3(0.0007, 0.0010, 0.0018),
        vec3(0.105, 0.145, 0.215), daylight);
}

// Valley shading pulls toward sky colour, not just darker: a
// shadowed turret saddle is blue-grey, never beige or black.
fn valley_shade(light: vec3<f32>, factor: f32, sky: vec3<f32>) -> vec3<f32> {
    return mix(light * factor, sky * 3.0 * factor,
        clamp((0.98 - factor) * 0.95, 0.0, 0.50));
}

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

struct CloudCell {
    // Footprint gate 0..1, also the empty-space skip.
    gate: f32,
    // Elongation-scaled distance to the cell axis, metres.
    dist: f32,
    // Footprint radius at this height, metres.
    radius: f32,
    centre: vec2<f32>,
    size: f32,
    // 0 young tower, 1 decaying: anvil grows with maturity, the
    // tower fades again at the end of the life cycle.
    maturity: f32,
    // Distance to the axis in anvil radii, for the ice sheet.
    anvil_ratio: f32,
}

// Convective organisation: storms are cells on a coarse jittered
// grid inside a wider cloud field, not a coverage field and not
// monuments. The tower is most of the storm mass, roughly as
// wide as it is tall; the anvil spreads downwind at maybe twice
// the tower width. A narrow stem under a wide flat cap reads as
// a mushroom, which is what the old profile produced.
fn cloud_cell(position: vec3<f32>, local: f32, coverage: f32) -> CloudCell {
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
    // clear air between them. The 0.78 keeps one cell a chunk of
    // a larger scene instead of filling the frame alone.
    let size = clamp(sqrt(coverage / 0.35), 0.55, 1.45) * 0.78;
    let maturity = cloud_hash(vec3(centre.x * 0.001, 8.9, centre.y * 0.001));
    // Height profile of the footprint: wide base and tower, then
    // the anvil spreading downwind (+x) near the top. Tower
    // diameter about 7 km against a 10 km layer, anvil about
    // 11 km across: cap to stem under 2, not 4.
    var radius = mix(4900.0, 4300.0, smoothstep(0.0, 0.60, local));
    let anvil = smoothstep(0.68, 0.94, local);
    radius = mix(radius, 5300.0, anvil) * size;
    let axis = centre + vec2(1400.0 * anvil * size, 0.0);
    let rel = position.xz - axis;
    let ang = atan2(rel.y, rel.x);
    let lobe = cloud_noise(vec3(
        cos(ang) * 1.6 + 3.7, local * 4.5, sin(ang) * 1.6 - 1.9));
    radius *= mix(0.86 + 0.30 * lobe, 1.0, anvil * 0.6);
    var scaled = rel;
    scaled.x /= mix(1.0, 1.18, anvil);
    let dist = length(scaled);
    // The tower wall stays solid almost to the footprint edge;
    // only the anvil rim feathers out over a wide band.
    let gate = 1.0 - smoothstep(mix(0.78, 0.40, anvil), mix(1.12, 1.22, anvil), dist / radius);
    var anvil_scaled = position.xz - (centre + vec2(1400.0 * size, 0.0));
    anvil_scaled.x /= 1.18;
    let anvil_ratio = length(anvil_scaled) / (5300.0 * size);
    return CloudCell(gate, dist, radius, centre, size, maturity, anvil_ratio);
}

// Density at a point, filtered for a march step of filter_m metres.
// Octaves finer than the step fade to their mean instead of
// aliasing: at grazing angles the far steps are kilometres long,
// and point samples there saturate into hard horizon streaks.
// style = (density, edge width, detail, brightness) multipliers
// from an imported cloud config; all 1 for built-in clouds.
fn cloud_density(position: vec3<f32>, layer: vec4<f32>, style: vec4<f32>, filter_m: f32) -> f32 {
    let local = (position.y - layer.x) / layer.y;
    let convective = layer.w;
    // Precipitation shafts hang below a convective base; every
    // other type ends at its base.
    if local <= -0.30 || local >= 1.0 { return 0.0; }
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
    let cumulus = clamp(1.0 - cirrus - deck - alto, 0.0, 1.0) * (1.0 - convective);
    // A thicker layer is taller, not proportionally more opaque,
    // but a convective core is genuinely denser than fair weather.
    var density_scale = mix(clamp(sqrt(700.0 / layer.y), 0.55, 1.05), 0.30, cirrus);
    density_scale = mix(density_scale, 2.70, convective);
    density_scale = mix(density_scale, 1.10, deck);
    density_scale *= style.x;
    // Convective cells gate everything below, including the far
    // mean field, so a distant storm stays one tower on the
    // horizon instead of a uniform grey band.
    var cell = CloudCell(1.0, 0.0, 1.0, vec2(0.0), 1.0, 0.65, 0.0);
    if convective > 0.5 {
        cell = cloud_cell(position, clamp(local, 0.0, 1.0), layer.z);
        // Above the tower, anvil debris drifts between cells, so
        // the empty-space skip only applies below anvil level.
        if cell.gate <= 0.002 && local >= 0.0 && local < 0.78 { return 0.0; }
    }
    let mean_weight = smoothstep(1900.0, 4600.0, filter_m);
    var mean = 0.0;
    if mean_weight > 0.0 {
        let envelope = smoothstep(0.0, 0.10, local)
            * (1.0 - smoothstep(mix(0.32, 0.72, deck), mix(0.68, 0.98, deck), local));
        mean = envelope * layer.z * (0.45 + 0.55 * layer.z) * density_scale * 0.82
            * mix(1.0, 0.55, cirrus)
            * mix(1.0, cell.gate, convective);
        if mean_weight >= 0.999 { return mean; }
    }
    if local < 0.0 {
        // Rain shaft as one dark curtain under the core, not a
        // barcode: a smooth radial profile carries the density
        // and fall streaks only modulate it, so the shaft merges
        // into the base above and thins toward its edges and the
        // ground instead of detaching into grey columns.
        let streak = cloud_noise(vec3(
            position.x * 0.00115 + 4.7,
            position.y * 0.00010,
            position.z * 0.00115 - 2.9,
        ));
        let streak2 = cloud_noise(vec3(
            position.x * 0.0026 - 1.8,
            position.y * 0.00016,
            position.z * 0.0026 + 6.3,
        ));
        let ratio = cell.dist / max(cell.radius, 1.0);
        let curtain = 1.0 - smoothstep(0.28, 0.78, ratio);
        let core = 1.0 - smoothstep(0.05, 0.55, ratio);
        let below_m = -local * layer.y;
        let fall = exp(-below_m / 1700.0)
            * (1.0 - smoothstep(2200.0, 3200.0, below_m));
        let shaft = curtain * fall * (0.08 + 0.15 * core * core)
            * (0.78 + 0.34 * streak + 0.18 * streak2);
        return mix(shaft, mean, mean_weight);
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
    if cumulus > 0.5 {
        // Thick congestus keeps turret width near a kilometre or
        // two; scaling cells with layer depth made flat pancakes.
        let cell_scale = clamp(2300.0 / layer.y, 0.55, 1.0);
        scale.x *= cell_scale;
        scale.z *= cell_scale;
        scale.y = mix(scale.y, 0.00095, smoothstep(1800.0, 4200.0, layer.y));
    }
    var p = position * scale * style.z + vec3(17.3, 11.7, 29.1);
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
    // Each octave fades to its mean once the march step outgrows
    // its physical scale. Keeping sub-step octaves alive was the
    // glitter: every step sampled a random phase of detail finer
    // than the step itself, on the flank and the neighbour cell.
    var shape_noise = 0.46 * cloud_noise(p);
    let w2 = 1.0 - smoothstep(260.0, 800.0, filter_m);
    shape_noise += 0.34 * mix(0.5, cloud_noise(p * 2.31 + vec3(5.2, 1.3, 2.8)), w2);
    let w3 = 1.0 - smoothstep(80.0, 280.0, filter_m);
    shape_noise += 0.20 * mix(0.5, cloud_noise(p * 5.13 + vec3(9.4, 3.9, 7.1)), w3);
    let w_worley = 1.0 - smoothstep(400.0, 1200.0, filter_m);
    if w_worley > 0.001 {
        let cells = cloud_worley(p * 1.35 + vec3(8.1, 2.6, 5.4));
        shape_noise = mix(shape_noise, cloud_remap(shape_noise, cells * mix(0.42, 0.58, convective), 1.0), w_worley);
        let lobes = cloud_worley(p * 2.85 + vec3(4.4, 8.9, 1.2));
        let w_lobes = 1.0 - smoothstep(170.0, 550.0, filter_m);
        shape_noise = mix(shape_noise, cloud_remap(shape_noise, lobes * mix(0.20, 0.32, convective), 1.0), w_worley * w_lobes);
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
    threshold += convective * (1.0 - cell.gate) * 0.42;
    threshold -= convective * cell.gate * 0.50;
    threshold += convective * 0.08 * (1.0 - 0.4 * local);
    threshold -= deck * 0.16;
    threshold += cumulus * smoothstep(1800.0, 4200.0, layer.y) * 0.02;
    // Edge hardness per type: cumulus edges turn over in a few
    // percent of a billow width in photos, cirrus over half.
    var edge_width = mix(0.17, 0.16, convective)
        + convective * smoothstep(0.72, 0.92, local) * 0.16;
    edge_width = mix(edge_width, 0.16, deck);
    edge_width = mix(edge_width, 0.17, alto);
    edge_width = mix(edge_width, 0.34, cirrus) * style.y;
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
                position.x * 0.00055 + layer.x * 0.013,
                3.7,
                position.z * 0.00055 - layer.x * 0.007,
            ));
            let tower = 0.34 + 0.58 * smoothstep(0.30, 0.74, cell)
                + (shape_noise - 0.5) * 0.50;
            top_height = mix(top_height, tower, cumulus * detail_weight);
        } else {
            top_height = mix(top_height, 0.68, cumulus);
        }
    }
    var top = 1.0 - smoothstep(top_height - 0.16, top_height, local);
    top = mix(top, 1.0 - smoothstep(0.40, 0.95, local - (shape_noise - 0.5) * 1.30), deck);
    top = mix(top, 1.0 - smoothstep(0.30, 0.85, local - (shape_noise - 0.5) * 0.70), alto);
    // Overshooting dome above the anvil near the cell axis, and
    // mammatus lobes sagging from the anvil underside: both are
    // height-curve features of the convective type, not noise.
    let dome = convective * 0.14 * exp(-pow(cell.dist / 2200.0, 2.0));
    top = mix(top, 1.0 - smoothstep(0.86, 1.0,
        local - dome - (shape_noise - 0.5) * 0.18), convective);
    top = mix(top, 1.0 - smoothstep(0.25, 0.80, local - (shape_noise - 0.5) * 0.55), cirrus);
    if base * top <= 0.001 && convective < 0.5 { return mean * mean_weight; }
    // Detail erosion: high-frequency cellular noise eats the edges
    // and the tops into cauliflower, cores stay solid. Near the
    // camera this is also the wisp detail you fly through.
    var detail = 0.5;
    let wd = 1.0 - smoothstep(60.0, 210.0, filter_m);
    if wd > 0.001 && shape < 0.97 {
        // Detail advects and boils slowly inside the shape, so a
        // cloud you sit beside is alive, not a frozen sculpture.
        // Detail in world space, isotropic: shape-space detail
        // inherits the type anisotropy and strata into stripes.
        let boil = vec3(camera.world.z * 1.7, camera.world.z * 1.1, 0.0);
        // Convective detail is coarser: at storm range the fine
        // scale aliases into sparkle on the flank.
        let fine = cloud_worley((position + boil) * mix(0.0045, 0.0026, convective)
            + vec3(3.1, 7.7, 1.9));
        let finer = cloud_noise((position - boil) * mix(0.0105, 0.0060, convective)
            + vec3(8.4, 2.2, 6.6));
        let wd_finer = 1.0 - smoothstep(35.0, 120.0, filter_m);
        detail = clamp(mix(0.55, fine, wd) * 0.72
            + mix(0.5, finer, wd_finer) * 0.34, 0.0, 1.0);
    }
    let edge = 1.0 - shape;
    // Erosion depth: detail carves only within a shell of the
    // surface. Deep erosion on convective edges, shallow on the
    // deck, so cores stay solid and silhouettes stay readable.
    let depth = mix(0.55, 0.62, convective) * mix(1.0, 0.55, deck);
    let shell = 1.0 - smoothstep(depth, 1.0, shape);
    let erosion = detail * shell * (0.34 * edge + 0.10 * shape)
        * (1.0 - 0.65 * smoothstep(220.0, 650.0, filter_m))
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
        // Multi-turret tower: several updraft columns at offset
        // positions with their own top heights, merging into one
        // wide mass. Radius modulation of a single cylinder gave
        // a smooth stem; separate columns give cauliflower
        // turrets with shadow valleys between them, and the union
        // is opaque so the flank never shows ground through it.
        let billow = clamp(shape_noise * 2.4, 0.0, 1.0);
        let billow_coarse = cloud_noise(p * 0.62 + vec3(1.7, 4.9, 8.3));
        let top_scale = mix(0.68, 1.0, smoothstep(0.15, 0.60, cell.maturity));
        let tower_strength = mix(0.80, 1.0, smoothstep(0.20, 0.60, cell.maturity))
            * (1.0 - 0.12 * smoothstep(0.88, 1.0, cell.maturity));
        var turret = 0.0;
        for (var i = 0; i < 6; i += 1) {
            let seed = cell.centre * 0.001
                + vec2(f32(i) * 17.31, f32(i) * 9.17);
            let h1 = cloud_hash(vec3(seed, 3.3));
            let h2 = cloud_hash(vec3(seed, 7.9));
            let h3 = cloud_hash(vec3(seed, 12.1));
            let ang = f32(i) * 2.399 + h1 * 1.4;
            let off = select(2200.0 * (0.35 + 0.65 * h2), 500.0, i == 0)
                * cell.size;
            let lean = vec2(sin(local * 3.1 + h1 * 6.28),
                cos(local * 2.6 + h2 * 6.28)) * 520.0 * cell.size * local;
            let converge = mix(1.0, 0.70, smoothstep(0.40, 0.90, local));
            let centre = cell.centre
                + vec2(cos(ang), sin(ang)) * off * converge + lean;
            let radius = (1500.0 + 950.0 * h3) * cell.size;
            var d = length(position.xz - centre) / radius;
            // Columns widen toward the base where they merge and
            // lean slightly downwind as they rise.
            d /= mix(1.16, 0.94, smoothstep(0.0, 0.55, local));
            let wall = 1.0 - smoothstep(0.88, 1.05, d + (0.5 - billow_coarse) * 0.44);
            let top_i = select(0.64 + 0.28 * h1, 0.96, i == 0) * top_scale;
            let dome_top = 1.0 - smoothstep(top_i - 0.10, top_i,
                local + d * d * 0.08);
            turret = max(turret, wall * dome_top);
        }
        let interior = 1.0 - smoothstep(0.50, 0.95,
            cell.dist / max(cell.radius, 1.0));
        let carved = turret * interior
            * clamp(1.0 - erosion * 1.05, 0.48, 1.0);
        density = max(density,
            carved * base * (0.75 + 0.55 * billow_coarse) * tower_strength);
        // Anvil as a lens, not a pancake: thick over the dome,
        // underside rising and top falling toward the rim, ice
        // fibres streaming downwind. A flat sheet with a sharp
        // horizontal underside is the mushroom cap.
        var fibre = cloud_noise(vec3(
            position.x * 0.00042 + 6.1,
            position.y * 0.0011,
            position.z * 0.0011 - 3.4,
        ));
        fibre = mix(0.5, fibre, 1.0 - smoothstep(280.0, 850.0, filter_m));
        var fibre2 = cloud_noise(vec3(
            position.x * 0.0013 - 2.2,
            position.y * 0.0026,
            position.z * 0.0026 + 5.9,
        ));
        fibre2 = mix(0.5, fibre2, 1.0 - smoothstep(120.0, 420.0, filter_m));
        let ar = cell.anvil_ratio + (fibre - 0.5) * 0.55;
        let lobe = 1.0 - smoothstep(0.05, 0.60, pouch);
        let top_l = 0.985 - 0.14 * smoothstep(0.20, 1.0, ar)
            + (fibre - 0.5) * 0.20 + (fibre2 - 0.5) * 0.16;
        let bot_l = 0.58 + 0.30 * pow(clamp(ar, 0.0, 1.0), 1.6)
            - 0.05 * lobe * (1.0 - clamp(ar, 0.0, 1.0))
            + (fibre2 - 0.5) * 0.13;
        let sheet = smoothstep(bot_l - 0.05, bot_l + 0.06, local)
            * (1.0 - smoothstep(top_l - 0.07, top_l, local));
        let rim = 1.0 - smoothstep(0.38, 1.22, ar + (0.5 - fibre2) * 0.45);
        let anvil_strength = smoothstep(0.35, 0.65, cell.maturity);
        density = max(density, sheet * rim * anvil_strength * base
            * (0.16 + 1.05 * smoothstep(0.28, 0.78, fibre * 0.65 + fibre2 * 0.35))
            * (0.55 + 0.65 * billow) * 1.75);
        // Overshooting dome poking through the anvil top.
        let dome = exp(-pow(cell.dist / (1750.0 * cell.size), 2.0))
            * smoothstep(0.86, 0.95, local)
            * (1.0 - smoothstep(0.985, 1.0, local));
        density = max(density, dome * 0.85 * anvil_strength * base);
        // Anvil debris between cells at anvil level, so the storm
        // sits in a system instead of empty sky.
        let debris_range = smoothstep(7000.0, 15000.0,
            length(position.xz - vec2(camera.world.x, camera.world.y)));
        let debris = smoothstep(0.76, 0.90, local)
            * (1.0 - smoothstep(0.88, 1.0, local))
            * smoothstep(0.58, 0.88, field * 0.6 + region * 0.4)
            * (1.0 - cell.gate) * debris_range;
        density = max(density, debris * 0.020
            * smoothstep(0.20, 0.80, fibre));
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
        let step = (end - start) / 4.0;
        for (var j = 0; j < 4; j += 1) {
            let p = origin + sun * (start + (f32(j) + 0.5) * step);
            optical_depth += cloud_density(p, layer, camera.cloud_style[i], max(step * 1.1, 550.0)) * step * CLOUD_EXTINCTION;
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
    var travelled = reach * 0.03 * cloud_noise(position * 0.00045 + vec3(4.7, 1.3, 8.9));
    for (var j = 0; j < 7; j += 1) {
        let step = reach * (0.07 + 0.055 * f32(j));
        let p = position + dir * (travelled + step * 0.5);
        depth += cloud_density(p, layer, camera.cloud_style[index], max(step * 1.6, 850.0)) * step * CLOUD_EXTINCTION;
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
            depth += cloud_density(p, other, camera.cloud_style[k], max(other_step * 1.6, 850.0)) * other_step * CLOUD_EXTINCTION;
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
    total += 0.38 * exp(-depth * 0.55) * mix(back, cloud_phase(mu, 0.38), 0.52);
    total += 0.17 * exp(-depth * 0.22) * mix(back, cloud_phase(mu, 0.05), 0.38);
    return total / 1.58;
}

// The direct octave carries the sun colour; the multi-scatter
// octaves are fed as much by blue sky as by sun, which is why a
// shadowed flank reads blue-grey while the top stays white. One
// tint for every octave made the whole tower beige or white.
fn cloud_scatter_light(mu: f32, depth: f32, sun_col: vec3<f32>,
    sky_col: vec3<f32>) -> vec3<f32> {
    let back = cloud_phase(mu, -0.28);
    let direct = 2.65 * exp(-depth * 1.12)
        * mix(back, cloud_phase(mu, 0.84), 0.74);
    let mid = 0.48 * exp(-depth * 0.55)
        * mix(back, cloud_phase(mu, 0.38), 0.52);
    let deep = 0.20 * exp(-depth * 0.20)
        * mix(back, cloud_phase(mu, 0.05), 0.38);
    let sky_feed = sky_col * 3.2;
    return (sun_col * direct
        + mix(sun_col, sky_feed, 0.55) * mid
        + mix(sun_col, sky_feed, 0.80) * deep) / 1.58;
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
        if camera.sun.w < layer.x - layer.y * 0.30 || camera.sun.w > layer.x + layer.y {
            return CloudSample(vec4(0.0), max_distance);
        }
    } else {
        let low = layer.x - layer.y * 0.30 * layer.w;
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
    let steps = clamp(i32(span / 40.0), 28, 112);
    let daylight = daylight_factor(sun.y);
    let night = night_factor(sun.y);
    let mu = dot(ray, sun);
    // Direct sun on cloud tops ends a few degrees below the
    // horizon, when the terminator has climbed past the layer.
    let sun_colour = sun_light_colour(sun.y)
        * smoothstep(-0.045, 0.01, sun.y)
        / max(smoothstep(-0.08, 0.02, sun.y), 0.001);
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
    // under the same sun. Night floors sit near 0.001 linear,
    // which the grade seats at a few counts: a silhouette, not
    // grey. A full moon lifts tops to roughly 0.006.
    let cover_dim = 1.0 - 0.25 * smoothstep(0.55, 1.0, layer.z)
        - 0.22 * layer.w;
    let sky_ambient = sky_light_colour(daylight) * cover_dim
        + vec3(0.004, 0.0055, 0.009) * moonlight;
    let ground_ambient = mix(vec3(0.0004, 0.0005, 0.0007), vec3(0.045, 0.048, 0.055), daylight)
        + vec3(0.003, 0.004, 0.006) * moonlight;
    let city_glow = vec3(0.006, 0.0035, 0.0015) * night;
    // Per-direction jitter breaks up step banding without a noise
    // texture; on long grazing spans it decorrelates neighbouring
    // rows into streaks, so it fades there.
    // Jitter decorrelates per frame (quantised time) so temporal
    // accumulation averages it away; a static per-ray hash bakes
    // crunchy dither into every edge instead.
    let frame = floor(camera.world.z * 60.0);
    // Hash a quantised ray cell, not the continuous ray: the
    // lattice hash of a slowly varying input is correlated in
    // patches, and patchy jitter printed as halftone dots and
    // strata on the flank. One cell per cloud texel, rehashed
    // every frame so temporal accumulation averages it.
    let cell = floor(ray * 6144.0);
    let jitter = cloud_hash(cell + vec3(frame * 17.0, layer.x * 0.01, frame * 29.0));
    let jitter_amp = 0.38 - smoothstep(6000.0, 20000.0, span) * 0.10;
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
        flash = gate * (exp(-phase * 26.0) + 0.65 * exp(-abs(phase - 0.05) * 44.0))
            * smoothstep(0.05, 0.30, camera.lighting.z);
    }
    for (var i = 0; i < 112; i += 1) {
        if i >= steps { break; }
        let t0 = f32(i) / f32(steps);
        let t1 = f32(i + 1) / f32(steps);
        // Exponential spacing: metre-scale steps in the wisps
        // beside the cockpit, kilometre steps at the horizon.
        let near = start + span * (exp(1.35 * t0) - 1.0) / 2.86;
        let far = start + span * (exp(1.35 * t1) - 1.0) / 2.86;
        let distance = mix(near, far, 0.5 + (jitter - 0.5) * jitter_amp);
        let step = far - near;
        let height = camera.sun.w + ray.y * distance;
        let local = clamp((height - layer.x) / layer.y, 0.0, 1.0);
        let position = vec3(camera.world.x + ray.x * distance, height, camera.world.y + ray.z * distance);
        // Filter by pixel footprint as well as step length: fine
        // erosion octaves finer than a texel at this range only
        // alias into speckle, whatever the step size is.
        let footprint = distance * 0.0026 * max(camera.temporal.w, 1.0);
        let filter_m = max(step * 0.65, footprint);
        let density = cloud_density(position, layer, camera.cloud_style[index], filter_m);
        if density <= 0.001 { continue; }
        // Only the nearest metres fade, so wisps stream past the
        // cockpit and the core whites out instead of a hard wall
        // at arm's length or a hollow tunnel through the middle.
        let fade = smoothstep(0.0, 22.0, distance);
        let far_melt = 1.0 - 0.92 * smoothstep(20000.0, 40000.0, distance)
            * mix(1.0, 0.45, layer.w);
        let alpha = 1.0 - exp(-density * step * CLOUD_EXTINCTION * fade * far_melt);
        // Ambient by height: sky from above, ground bounce and city
        // glow from below, darker at the base than the top.
        // Convective bases are the darkest surface in the scene;
        // fair-weather bases keep more sky fill.
        let base_fill = mix(0.22, 0.07, layer.w);
        var light = mix(ground_ambient, sky_ambient, pow(local, 1.4))
            * (base_fill + (1.0 - base_fill) * pow(local, 1.6))
            + city_glow * (1.0 - local) * (1.0 - local);
        if height >= layer.x && transmittance * alpha > 0.008 && (daylight > 0.001 || moonlight > 0.01) {
            let light_dir = select(normalize(camera.moon.xyz), sun, daylight > 0.001);
            let depth = cloud_light_depth(position, light_dir, layer, index)
                * mix(2.2, 2.6, layer.w);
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
                    * mix(1.0, 0.10 + 0.90 * smoothstep(0.08, 0.70, local), layer.w)
                    * (1.0 + 0.10 * smoothstep(0.82, 0.96, layer.z)
                        * (1.0 - layer.w) * smoothstep(0.40, 0.85, local));
                var turret = 1.0;
                if layer.w > 0.5 {
                    // Wide, heavily filtered sample: a narrow one
                    // sparkles as the noise crosses the flank.
                    let ahead = cloud_density(
                        position + sun * 1100.0, layer, camera.cloud_style[index], 1400.0);
                    turret = exp(-ahead * 1.10);
                }
                light += cloud_scatter_light(mu, depth, tint, sky_ambient)
                    * powder * type_boost * turret;
                // Silver lining: a narrow bright rim only near
                // the sun, wider and warmer at sunset.
                light += tint * pow(max(mu, 0.0), mix(28.0, 10.0, sunset))
                    * exp(-depth * 0.65) * mix(0.50, 0.80, sunset);
                // Crepuscular shaft: forward-scattered glow through
                // the thin parts when looking toward the sun.
                light += sun_colour * pow(max(mu, 0.0), 7.0)
                    * exp(-depth * 0.38) * 0.10;
            } else {
                let moon_mu = dot(ray, light_dir);
                light += vec3(0.55, 0.65, 0.85) * 0.018 * moonlight
                    * cloud_sun_scatter(moon_mu, depth) * powder;
            }
        }
        if layer.w > 0.5 {
            // Turret relief: once the tower is opaque, density
            // stops shading it and the flank goes uniform grey.
            // Coarse billow noise stands in for the surface
            // normal variation between turrets and valleys.
            let relief = cloud_noise(position * 0.00105
                + vec3(2.9, 7.1, 4.4));
            let relief2 = cloud_noise(position * 0.0027
                + vec3(8.8, 1.2, 6.1));
            let fine_weight = 1.0 - smoothstep(40.0, 150.0, filter_m);
            let factor = 0.55 + 0.68 * smoothstep(0.26, 0.74, relief)
                + 0.16 * relief2 * fine_weight;
            light = valley_shade(light, factor, sky_ambient);
        } else if (layer.z > 0.82 || layer.y > 2500.0) && local > 0.30 {
            // Deck and congestus cell shading: domed tops catch
            // the sun, valleys between them go blue. The noise
            // runs through y as well; xz-only shading striped
            // the congestus into vertical columns.
            let cell = cloud_noise(position * vec3(0.00060, 0.00045, 0.00090)
                + vec3(6.2, 2.4, 3.8));
            let cell2 = cloud_noise(position * vec3(0.0021, 0.0014, 0.0030)
                + vec3(1.4, 5.1, 9.7));
            let fine_weight = 1.0 - smoothstep(40.0, 150.0, filter_m);
            let factor = min(0.24 + 1.08 * smoothstep(0.26, 0.74, cell)
                + 0.20 * cell2 * fine_weight, 1.05);
            light = valley_shade(light, factor, sky_ambient);
        }
        if flash > 0.003 {
            light += vec3(0.72, 0.80, 1.0) * flash * 0.9
                * (0.25 + 0.75 * (1.0 - local)) * min(density, 1.4);
        }
        if height < layer.x {
            // Rain is lit by the same sky as the cloud base it
            // hangs from, with a little forward scatter toward
            // the sun: a dark slate curtain, not grey columns
            // pasted under a white tower.
            light = mix(ground_ambient, sky_ambient, 0.55) * 0.85
                + sun_colour * pow(max(mu, 0.0), 7.0) * 0.03 * daylight;
        } else if layer.w > 0.5 {
            // Storm base and lower tower are the darkest cloud in
            // the scene; the old fill made the whole stem pale.
            light *= mix(0.30, 1.0, smoothstep(0.02, 0.58, local));
        }
        light *= camera.cloud_style[index].w;
        // Soft shoulder on cloud light: a near-sun cumulus core
        // used to blow to a featureless white blob while the
        // storm top stayed dim; compress only the excess.
        light *= 1.0 / (1.0 + max(dot(light, vec3(0.333)) - 0.85, 0.0) * 0.45);
        // Aerial perspective toward the same haze colour the sky
        // and sea fade into, so distant cloud melts into the
        // horizon instead of ending at a straight beige band.
        let haze = (1.0 - exp(-distance / 42000.0)) * daylight;
        light = mix(light, haze_colour(ray) * 0.85, haze * 0.65);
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

// Upsample of the reduced cloud target. Colour uses a
// Catmull-Rom cubic over the 4x4 neighbourhood, clamped to the
// tap range so the negative lobes sharpen edges without ringing
// past them: bilinear blur was most of the quarter-resolution
// error against the full-resolution march. Each tap also gets
// a soft cloud-distance range factor with a high floor, so a
// near edge does not bleed over sky or a far deck, while the
// floor keeps smoothing alive at distance edges where a hard
// cut printed blocky nearest texels. The colour weights are
// renormalised after the range factor. Distance stays bilinear
// over the central taps, range weighted, since the geometry
// gate that reads it wants a mean, not a sharpened value.
// Reads the cloud_colour and cloud_distance globals each
// including shader declares.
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
    let nearest = clamp(vec2<i32>(round(texel)), vec2(0), vec2<i32>(dims) - 1);
    let reference = textureLoad(cloud_distance, nearest, 0).r;
    var sum = vec4(0.0);
    var colour_weight = 0.0;
    var lo = vec4(1e9);
    var hi = vec4(-1e9);
    var distance_sum = 0.0;
    var weight_sum = 0.0;
    for (var y = -1; y < 3; y += 1) {
        for (var x = -1; x < 3; x += 1) {
            let offset = vec2(f32(x), f32(y));
            let coord = clamp(vec2<i32>(base + offset), vec2(0), vec2<i32>(dims) - 1);
            let tap = textureLoad(cloud_colour, coord, 0);
            let distance = textureLoad(cloud_distance, coord, 0).r;
            let scale = 0.85 * reference + 0.08;
            let range = exp(-pow((distance - reference) / scale, 2.0));
            let weight = cubic_weight(abs(frac.x - offset.x))
                * cubic_weight(abs(frac.y - offset.y))
                * (0.18 + 0.82 * range);
            sum += weight * tap;
            colour_weight += weight;
            lo = min(lo, tap);
            hi = max(hi, tap);
            if x >= 0 && x < 2 && y >= 0 && y < 2 {
                let bilinear = (1.0 - abs(frac.x - offset.x))
                    * (1.0 - abs(frac.y - offset.y))
                    * (0.18 + 0.82 * range);
                distance_sum += bilinear * distance;
                weight_sum += bilinear;
            }
        }
    }
    let colour = select(sum, sum / colour_weight, abs(colour_weight) > 0.0001);
    return StoredCloud(
        clamp(colour, lo, hi),
        distance_sum / max(weight_sum, 0.0001),
    );
}
