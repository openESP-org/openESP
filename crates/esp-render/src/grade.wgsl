// Photographic grade and fog, shared by every scene shader. The
// scene is lit in a linear-ish range where white paint in noon sun
// sits near 1.0 and the sun disc far above it; photo_grade seats
// that range the way a camera does instead of clipping it.
//
// camera.photo: exposure compensation in stops (adapted on the CPU,
// plus the user offset), saturation, contrast, white balance
// (-1 cool to 1 warm). camera.photo2: gamma trim, dew 0..1,
// surface width and height in pixels.

// Twilight light level, 1 in full day and 0 at nautical night.
// Illuminance falls about a hundredfold from sunset (400 lux) to
// the end of civil twilight (3.4 lux at sun -6 degrees) and to
// starlight by -18 degrees, so the ambient scale has to fall
// steeply below the horizon, not linearly across it. The old
// smoothstep still read 57 percent daylight at sunset and 31
// percent at sun -2 degrees, which is why night looked like
// morning. This curve reads about 0.48 at sunset, 0.20 at -3
// degrees, 0.03 at civil end and 0 by -12 degrees, while staying
// within a few percent of the old curve once the sun is up, so
// morning and day do not move.
fn daylight_factor(sun_y: f32) -> f32 {
    let t = clamp((sun_y + 0.21) / 0.30, 0.0, 1.0);
    let s = t * t * (3.0 - 2.0 * t);
    return pow(s, 2.8);
}

// Full night for stars and city glow: nothing before civil
// twilight is well under way, complete by nautical night.
fn night_factor(sun_y: f32) -> f32 {
    return 1.0 - smoothstep(-0.21, -0.07, sun_y);
}

fn agx_sigmoid(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4
        - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}

// Hemisphere irradiance from the sky probe the CPU integrates
// each frame (camera.gi_sky up, camera.gi_ground down). This
// replaces flat grey ambient: shadow sides take sky blue,
// undersides take warm ground bounce, overcast goes grey. One
// probe at the aircraft, no occlusion, the degenerate DDGI case.
fn hemisphere_ambient(n: vec3<f32>) -> vec3<f32> {
    let up = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
    return mix(camera.gi_ground.rgb, camera.gi_sky.rgb, up * up);
}

// Scene shaders call photo_grade; in the HDR pipeline
// (camera.rain2.w set) it is identity and the post pass grades
// the whole frame once via photo_grade_apply. Offscreen harnesses
// rendering a shader straight to an LDR target keep grading here.
fn photo_grade(colour_in: vec3<f32>) -> vec3<f32> {
    if camera.rain2.w > 0.5 { return colour_in; }
    return photo_grade_apply(colour_in);
}

fn photo_grade_apply(colour_in: vec3<f32>) -> vec3<f32> {
    var colour = max(colour_in, vec3(0.0)) * exp2(camera.photo.x);
    // White balance before the curve, like a camera: warm keeps the
    // golden hour gold, cool keeps overcast honest. The adapted
    // exposure already accounts for sun elevation, so this only
    // trims the cast, it does not neutralise the scene.
    let warm = camera.photo.w;
    colour *= vec3(1.0 + 0.10 * warm, 1.0 + 0.02 * warm, 1.0 - 0.12 * warm);
    // AgX: inset matrix mixes channels so bright saturated colours
    // desaturate toward white through the sigmoid instead of
    // clipping neon, then the outset restores midtone chroma.
    let inset = mat3x3(
        vec3(0.842479, 0.042328, 0.042375),
        vec3(0.078434, 0.878468, 0.078434),
        vec3(0.079192, 0.079166, 0.879142),
    );
    let outset = mat3x3(
        vec3(1.196879, -0.052897, -0.052971),
        vec3(-0.098020, 1.151904, -0.098043),
        vec3(-0.099029, -0.098961, 1.151073),
    );
    var encoded = inset * colour;
    encoded = clamp(log2(max(encoded, vec3(1e-10))), vec3(-12.47393), vec3(4.026069));
    encoded = (encoded + 12.47393) / 16.5;
    colour = outset * agx_sigmoid(encoded);
    // User trims, restrained by default: saturation 1 and contrast
    // 1 are the calibrated look, the hooks exist for monitors.
    let luma = dot(colour, vec3(0.2126, 0.7152, 0.0722));
    colour = mix(vec3(luma), colour, camera.photo.y);
    colour = (colour - 0.45) * camera.photo.z + 0.45;
    colour = pow(clamp(colour, vec3(0.0), vec3(1.0)), vec3(1.0 / max(camera.photo2.x, 0.2)));
    // The surface is sRGB, so hand back the linear form of the
    // display colour and let the hardware encode it.
    return pow(clamp(colour, vec3(0.0), vec3(1.0)), vec3(2.2));
}

// Haze colour for a view ray: the sky the fog sits under, with a
// forward-scattering lobe toward the sun. Looking toward a low sun
// through haze glows warm and bright; looking away it stays blue
// grey. That asymmetry is most of what makes fog read as air.
fn haze_colour(ray: vec3<f32>) -> vec3<f32> {
    let sun = normalize(camera.sun.xyz);
    let daylight = daylight_factor(sun.y);
    // Fog colour tracks horizon sky radiance, which falls faster
    // than surface ambient through twilight; the extra power is
    // what stops the white band behind the tree line at dusk.
    var colour = mix(vec3(0.0008, 0.0011, 0.0019), vec3(0.50, 0.58, 0.66),
        pow(daylight, 1.6));
    let night = night_factor(sun.y);
    colour += vec3(0.005, 0.0032, 0.0016) * night * exp(-max(ray.y, 0.0) * 6.0);
    let mu = dot(ray, sun);
    // Henyey-Greenstein forward lobe, g 0.65, scaled to a glow
    // rather than a second sun.
    let g = 0.65;
    let phase = (1.0 - g * g) / pow(max(1.0 + g * g - 2.0 * g * mu, 0.02), 1.5);
    let air_mass = 1.0 / max(sun.y + 0.08, 0.08);
    let sun_tint = exp(-vec3(0.016, 0.042, 0.105) * air_mass);
    colour += sun_tint * phase * 0.16 * daylight
        * (0.35 + 0.65 * exp(-max(sun.y, 0.0) * 5.0));
    if camera.moon.w > 0.01 {
        let night = night_factor(sun.y);
        let moon_mu = max(dot(ray, normalize(camera.moon.xyz)), 0.0);
        colour += vec3(0.55, 0.65, 0.85) * pow(moon_mu, 8.0)
            * camera.moon.w * night * 0.02;
    }
    return colour;
}

fn fog_noise(p: vec2<f32>) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = precipitation_hash(cell);
    let b = precipitation_hash(cell + vec2(1.0, 0.0));
    let c = precipitation_hash(cell + vec2(0.0, 1.0));
    let d = precipitation_hash(cell + vec2(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// Exponential height fog with patchiness. Density is set by the
// reported visibility at the surface and thins with altitude, so
// valleys fill, ridges clear, and cruise sees through the layer
// that closed the airport. Two noise octaves drift with the wind
// so banks of fog have edges that move; the integral along the ray
// is the closed form for an exponential layer.
fn height_fog(lit: vec3<f32>, position: vec3<f32>) -> vec3<f32> {
    let visibility = camera.lighting.y;
    if visibility <= 0.0 { return lit; }
    let distance = length(position);
    if distance < 1.0 { return lit; }
    let ray = position / distance;
    let sigma = 3.912 / max(visibility, 30.0);
    // Layer scale height: shallow radiation fog in low visibility,
    // deep haze when it is merely murky.
    let scale = clamp(visibility * 0.06, 45.0, 1400.0);
    let h0 = max(camera.sun.w, 0.0);
    let h1 = max(camera.sun.w + position.y, 0.0);
    var integral: f32;
    if abs(h1 - h0) < 1.0 {
        integral = distance * exp(-h0 / scale);
    } else {
        integral = distance * scale / (h1 - h0)
            * (exp(-h0 / scale) - exp(-h1 / scale));
    }
    // Patchiness along the path midpoint, stronger as visibility
    // drops. Clear days keep a whisper of it so distance never
    // looks like a flat card.
    let world_xz = position.xz * 0.5 + camera.ground.xy;
    let drift = vec2(camera.rain.x, camera.rain.z) * camera.world.z * 0.02;
    let patchiness_noise = fog_noise(world_xz / 900.0 + drift) * 0.65
        + fog_noise(world_xz / 260.0 - drift * 1.7) * 0.35;
    let patch_strength = clamp(6000.0 / max(visibility, 1.0), 0.12, 0.85);
    let density = mix(1.0, 0.35 + 1.3 * patchiness_noise, patch_strength);
    let fog = 1.0 - exp(-sigma * integral * density);
    return mix(lit, haze_colour(ray), clamp(fog, 0.0, 1.0));
}
