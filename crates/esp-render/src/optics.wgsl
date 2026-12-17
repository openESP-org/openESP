// Atmospheric optics: rainbow, fogbow, glory, halo, sun dogs,
// crepuscular rays, contrails. Angles are physics, not art
// direction; see EFFECTS.md for sources. The primary bow is the
// caustic at minimum deviation for one internal reflection:
// red (n 1.331) at 42.4 degrees from the antisolar point,
// violet (n 1.344) at 40.6. The secondary, two reflections, is
// 50.4 red inside to 53.4 violet outside, about twice as wide
// and a third as bright. Between them no once- or twice-
// reflected light returns: Alexander's dark band. Inside the
// primary the sky is brightened by the same rays. Spectral
// integration is approximated by seven wavelength bands, each a
// gaussian in angle around its caustic, which reproduces the
// colour order, band width and pastel overlap of real bows
// without a per-wavelength march. Supernumeraries are the Airy
// interference fringes inside the primary, pink and green,
// spacing set by drop size; fine drizzle shows them, big drops
// smear them out, so they fade as rain rate rises.

fn spectral_band(theta_deg: f32, centre_deg: f32, width_deg: f32) -> f32 {
    let d = (theta_deg - centre_deg) / width_deg;
    return exp(-d * d);
}

fn rainbow_colour(theta_deg: f32, strength: f32) -> vec3<f32> {
    // Band centres from red to violet, primary caustic angles.
    var colour = vec3(0.0);
    colour += vec3(1.00, 0.08, 0.02) * spectral_band(theta_deg, 42.35, 0.42);
    colour += vec3(1.00, 0.42, 0.03) * spectral_band(theta_deg, 42.05, 0.40);
    colour += vec3(1.00, 0.85, 0.10) * spectral_band(theta_deg, 41.75, 0.38);
    colour += vec3(0.15, 0.95, 0.25) * spectral_band(theta_deg, 41.45, 0.38);
    colour += vec3(0.05, 0.55, 1.00) * spectral_band(theta_deg, 41.10, 0.38);
    colour += vec3(0.25, 0.20, 1.00) * spectral_band(theta_deg, 40.85, 0.38);
    colour += vec3(0.55, 0.15, 0.95) * spectral_band(theta_deg, 40.60, 0.40);
    // Caustic edge: sharp outside the red, soft falloff inside
    // where the ray density drops as the square root.
    let edge = smoothstep(43.1, 42.55, theta_deg);
    colour *= edge;
    // Supernumerary fringes inside the violet, alternating
    // green and pink, strongest in fine rain.
    let fringe_zone = smoothstep(40.7, 40.1, theta_deg)
        * smoothstep(37.6, 39.2, theta_deg);
    let fringe = 0.5 + 0.5 * sin((theta_deg - 37.6) * 5.2);
    let fine = 1.0 - clamp(camera.lighting.z, 0.0, 1.0) * 0.75;
    colour += mix(vec3(0.10, 0.55, 0.30), vec3(0.75, 0.30, 0.45), fringe)
        * fringe_zone * fringe * 0.16 * fine;
    // Brightened interior: once-reflected light floods inside
    // the primary cone.
    let interior = smoothstep(42.6, 38.0, theta_deg) * 0.10;
    colour += vec3(0.95, 0.97, 1.0) * interior;
    return colour * strength;
}

fn secondary_colour(theta_deg: f32, strength: f32) -> vec3<f32> {
    // Reversed order, red inside at 50.4, violet outside 53.4,
    // wider and fainter: each extra reflection loses light.
    var colour = vec3(0.0);
    colour += vec3(1.00, 0.10, 0.03) * spectral_band(theta_deg, 50.5, 0.65);
    colour += vec3(1.00, 0.50, 0.05) * spectral_band(theta_deg, 51.1, 0.65);
    colour += vec3(0.95, 0.85, 0.15) * spectral_band(theta_deg, 51.7, 0.65);
    colour += vec3(0.20, 0.90, 0.30) * spectral_band(theta_deg, 52.3, 0.65);
    colour += vec3(0.10, 0.50, 1.00) * spectral_band(theta_deg, 52.9, 0.65);
    colour += vec3(0.45, 0.20, 0.95) * spectral_band(theta_deg, 53.4, 0.70);
    let edge = smoothstep(49.6, 50.3, theta_deg);
    return colour * edge * strength * 0.20;
}

fn optics(colour_in: vec3<f32>, ray: vec3<f32>, sun: vec3<f32>) -> vec3<f32> {
    var colour = colour_in;
    let daylight = daylight_factor(sun.y);
    if daylight < 0.01 {
        return colour;
    }
    let sun_colour = sun_light_colour(sun.y);
    // Angle from the antisolar point drives every bow.
    let antisolar = clamp(dot(ray, -sun), -1.0, 1.0);
    let theta = degrees(acos(antisolar));
    let bow = clamp(camera.effects.x, 0.0, 1.0);
    if bow > 0.003 && theta < 58.0 {
        // Fog droplets are so small the colours overlap into a
        // white bow near 39 degrees. Low visibility mixes the
        // spectral bow toward the fogbow.
        let fog = 1.0 - smoothstep(400.0, 3500.0, camera.lighting.y);
        var bow_colour = rainbow_colour(theta, 1.0)
            + secondary_colour(theta, 1.0);
        let fogbow = spectral_band(theta, 39.0, 2.6) * 0.55
            + spectral_band(theta, 51.0, 3.4) * 0.12;
        bow_colour = mix(bow_colour, vec3(0.92, 0.95, 1.0) * fogbow, fog * 0.85);
        // Alexander's dark band between the bows.
        let dark_band = smoothstep(42.7, 44.5, theta)
            * smoothstep(50.0, 48.2, theta);
        colour *= 1.0 - dark_band * bow * 0.16 * (1.0 - fog);
        // The bow is scattered sunlight: it takes the sun colour
        // and dims toward the horizon through the longer path.
        let path = exp(-max(0.06 - ray.y, 0.0) * 2.2);
        // Pastel, not neon: real bows are spectral light mixed
        // with white sky scatter along the same path.
        let bow_luma = dot(bow_colour, vec3(0.299, 0.587, 0.114));
        bow_colour = mix(bow_colour, vec3(bow_luma), 0.28);
        colour += bow_colour * sun_colour * bow * daylight * path * 0.38;
    }
    // Glory: coloured rings within a few degrees of the
    // antisolar point, seen looking down on cloud. Ring spacing
    // is set by droplet size; uniform cloud drops give two or
    // three pastel rings around the aircraft shadow.
    if theta < 7.0 && ray.y < -0.08 {
        var cover = 0.0;
        var below_top = false;
        for (var i = 0; i < 3; i += 1) {
            cover = max(cover, camera.clouds[i].z);
            if camera.clouds[i].z > 0.25
                && camera.sun.w > camera.clouds[i].x + camera.clouds[i].y {
                below_top = true;
            }
        }
        if cover > 0.25 && below_top {
            let rings = 0.5 + 0.5 * sin(theta * 2.6 - 0.6);
            let falloff = exp(-theta * theta / 14.0);
            let tint = mix(vec3(0.15, 0.45, 0.95), vec3(0.95, 0.35, 0.20),
                0.5 + 0.5 * sin(theta * 2.6 + 1.2));
            colour += mix(tint, vec3(0.85), 0.62) * rings * falloff * cover * daylight * 0.085;
        }
    }
    // 22 degree halo and sun dogs from hexagonal ice prisms in
    // cirrus. Minimum deviation 21.8 degrees, red on the inside,
    // sharp inner edge and a darker interior because no light is
    // deviated less. Sun dogs sit at the sun's elevation about
    // 22 degrees away in azimuth, farther as the sun climbs.
    let halo = clamp(camera.effects.z, 0.0, 1.0);
    if halo > 0.003 {
        let sun_angle = degrees(acos(clamp(dot(ray, sun), -1.0, 1.0)));
        if sun_angle < 34.0 {
            var ring = vec3(0.0);
            ring += vec3(1.00, 0.25, 0.08) * spectral_band(sun_angle, 21.9, 0.55);
            ring += vec3(1.00, 0.65, 0.15) * spectral_band(sun_angle, 22.35, 0.55);
            ring += vec3(0.55, 0.75, 1.00) * spectral_band(sun_angle, 22.9, 0.70);
            ring *= smoothstep(21.2, 21.75, sun_angle);
            let interior_dark = smoothstep(21.8, 19.5, sun_angle) * 0.05;
            colour *= 1.0 - interior_dark * halo;
            colour += ring * sun_colour * halo * daylight * 0.16;
            // Sun dogs: plate crystals, bright spots level with
            // the sun. Azimuth separation grows with sun height.
            let ray_az = atan2(ray.x, ray.z);
            let sun_az = atan2(sun.x, sun.z);
            var az_diff = abs(ray_az - sun_az);
            az_diff = min(az_diff, 6.2831853 - az_diff);
            let dog_az = radians(22.0 + 14.0 * clamp(sun.y, 0.0, 0.7));
            let dog = exp(-pow((az_diff - dog_az) / 0.055, 2.0))
                * exp(-pow((ray.y - sun.y) / 0.045, 2.0));
            let dog_tint = mix(vec3(1.0, 0.35, 0.10), vec3(0.45, 0.65, 1.0),
                clamp((az_diff - dog_az) / 0.10 + 0.5, 0.0, 1.0));
            colour += dog_tint * dog * halo * daylight * 0.30
                * smoothstep(0.55, 0.18, sun.y);
        }
    }
    // Crepuscular rays: cloud shadows fan from the sun when it
    // is low behind broken cover. Angular noise around the sun
    // azimuth, only in the forward lobe, kept faint so it reads
    // as light shafts and not stripes.
    if sun.y > -0.02 && sun.y < 0.30 {
        var cover = 0.0;
        for (var i = 0; i < 3; i += 1) {
            cover = max(cover, camera.clouds[i].z);
        }
        let broken = cover * (1.0 - cover) * 4.0;
        if broken > 0.05 {
            let az = atan2(ray.x, ray.z);
            let sun_az = atan2(sun.x, sun.z);
            var az_diff = az - sun_az;
            az_diff = az_diff - 6.2831853 * round(az_diff / 6.2831853);
            let shafts = fog_noise(vec2(az_diff * 14.0, camera.world.z * 0.002));
            let lobe = pow(max(dot(ray, sun), 0.0), 3.0);
            colour += sun_colour * shafts * lobe * broken * daylight * 0.018;
        }
    }
    // Contrails: twin ice trails behind the aircraft at cruise
    // altitude in humid air, spreading and fading with age. The
    // segment runs backward from the aircraft along its velocity;
    // distance from the view ray to the segment gives a soft
    // tube. Humidity proxy is condensation plus high cloud.
    let altitude = camera.sun.w;
    if altitude > 7500.0 && camera.world.w < 0.5 {
        let velocity = camera.interact2.xy;
        let speed = length(velocity);
        let humidity = clamp(camera.rain2.z + camera.effects.z * 0.6, 0.0, 1.0);
        if speed > 60.0 && humidity > 0.15 {
            let origin = vec3(
                camera.interact.x - camera.ground.x,
                camera.interact2.w - camera.ground.z,
                camera.interact.y - camera.ground.y,
            );
            let back = vec3(-velocity.x, 0.0, -velocity.y) / speed;
            // Analytic closest approach between the view ray and
            // each twin trail segment; sampling beads the trail.
            var trail = 0.0;
            let side = vec3(back.z, 0.0, -back.x);
            for (var twin = -1; twin <= 1; twin += 2) {
                let p0 = origin + back * 60.0 + side * f32(twin) * 7.0;
                let p1 = origin + back * 4260.0 + side * f32(twin) * 33.0
                    + vec3(0.0, -55.0, 0.0);
                let d2 = p1 - p0;
                let b = dot(ray, d2);
                let c = dot(d2, d2);
                let d = dot(ray, -p0);
                let e = dot(d2, -p0);
                let denom = c - b * b;
                var t = 0.0;
                if denom > 0.001 {
                    t = clamp((e - b * d) / denom, 0.0, 1.0);
                }
                let centre = p0 + d2 * t;
                let along_ray = max(dot(ray, centre), 0.0);
                let dist = length(ray * along_ray - centre);
                let radius = 4.0 + t * 52.0;
                let fade = (1.0 - t * 0.85) * smoothstep(0.0, 0.04, t);
                trail = max(trail,
                    exp(-dist * dist / (radius * radius)) * fade);
            }
            let lit = mix(vec3(0.55, 0.60, 0.70), vec3(1.05, 1.02, 0.98), daylight);
            colour = mix(colour, lit, trail * humidity * 0.52);
        }
    }
    return colour;
}
