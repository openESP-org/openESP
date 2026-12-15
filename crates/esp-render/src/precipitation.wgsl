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
    return (1.0 - smoothstep(0.012, 0.045, x)) * (1.0 - smoothstep(length * 0.5, length, y));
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

// Droplets clinging to the windshield, sliding slowly downward.
// Only the sky seen through the glass carries them; the panel is
// drawn by geometry that skips precipitation entirely.
fn windshield_drops(screen: vec2<f32>) -> f32 {
    let cell_size = vec2(84.0, 96.0);
    let p = screen / cell_size;
    let cell = floor(p);
    let seed = precipitation_hash(cell + vec2(21.0, 5.0));
    if seed >= camera.lighting.z * 0.9 { return 0.0; }
    // Airflow over the glass drags drops with it: at speed they
    // run upward fast and stretch into streaks instead of
    // creeping down.
    let flow = clamp(length(camera.rain.xz) / 45.0, 0.0, 1.0);
    let slide = fract(camera.world.z * (0.008 + 0.02 * seed) * (1.0 - 7.0 * flow) + seed * 7.0);
    let centre = vec2(
        0.2 + 0.6 * precipitation_hash(cell + vec2(2.0, 8.0)),
        slide,
    );
    let distance = length((fract(p) - centre) * vec2(1.0, mix(1.6, 0.55, flow)));
    let radius = 0.05 + 0.10 * precipitation_hash(cell + vec2(4.0, 4.0));
    let body = 1.0 - smoothstep(radius * 0.6, radius, distance);
    let rim = smoothstep(radius * 0.55, radius * 0.85, distance)
        * (1.0 - smoothstep(radius * 0.85, radius * 1.15, distance));
    return body * 0.35 + rim * 0.8;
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
            let drops = windshield_drops(screen) * height_factor;
            let drop_colour = mix(vec3(0.10, 0.12, 0.16), vec3(0.75, 0.82, 0.90), daylight);
            result = mix(result, drop_colour, drops * 0.55);
        } else {
            // Near layers are larger and faster than far ones,
            // which reads as depth instead of a curtain. Slant and
            // speed come from the apparent drop velocity, so a
            // crosswind or the takeoff roll leans the rain over.
            let motion = drop_screen_velocity(9.0);
            let slant = clamp(-motion.x / max(motion.y, 2.5), -1.6, 1.6);
            let pace = clamp(length(motion) / 9.0, 0.55, 4.5);
            let stretch = clamp(pace, 0.8, 2.2);
            let mask = rain_layer(screen, vec2(17.0, 44.0), 5.0 * pace, slant, stretch, vec2(0.0, 0.0)) * 0.42
                + rain_layer(screen, vec2(26.0, 62.0), 3.4 * pace, slant * 0.88, stretch, vec2(31.0, 7.0)) * 0.28
                + rain_layer(screen, vec2(40.0, 88.0), 2.2 * pace, slant * 0.76, stretch, vec2(57.0, 13.0)) * 0.18;
            let rain_colour = mix(vec3(0.030, 0.035, 0.050), vec3(0.52, 0.60, 0.68), daylight);
            result = mix(result, rain_colour, clamp(mask, 0.0, 1.0) * height_factor * mix(0.4, 1.0, daylight));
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
