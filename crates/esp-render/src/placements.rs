//! Geometry for placed windsocks, airport beacons and the static subset
//! of placed effects. Sock, beacon lens and effect proxy draws are
//! updated per frame from wind, sun and simulation time; poles and
//! beacon housings are static. Vertex colour rides in the tangent
//! attribute, which the material shader already treats as colour for
//! terrain (settings mode 3, lit) and mode 6 (unlit, for lamps).

use super::*;
use anyhow::ensure;

#[derive(Clone, Copy, Debug)]
pub struct Windsock {
    pub position: DVec3,
    pub pole_height: f32,
    pub sock_length: f32,
    pub pole_color: [u8; 4],
    pub sock_color: [u8; 4],
    pub lighted: bool,
    /// Authored heading, radians clockwise from north. Only orients the
    /// sock in calm air, when the wind gives no direction.
    pub heading: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Beacon {
    pub position: DVec3,
    /// BGL beacon type byte: 0xf5 civilian airport, 0xf6 civilian
    /// heliport, 0xf7 civilian sea base, 0xf8 to 0xfa the military
    /// equivalents. Unknown values render as a civilian airport beacon.
    pub kind: u8,
    pub heading: f64,
}

/// One static particle of a placed effect, already filtered to the
/// subset this renderer draws honestly: a coloured glow proxy at the
/// emitter offset, sized and timed from the effect definition. Moving
/// particles and spotlights are not represented here.
#[derive(Clone, Copy, Debug)]
pub struct EffectParticle {
    pub offset: Vec3,
    pub size: [f32; 2],
    pub colour: [f32; 4],
    pub additive: bool,
    pub delay: f64,
    pub rate: f64,
    pub lifetime: f64,
}

#[derive(Clone, Debug)]
pub struct EffectPlacement {
    pub position: DVec3,
    pub heading: f64,
    /// DAY, NIGHT, DAWN and DUSK gates from the placement parameters.
    /// All false means the parameters named no phase, so it always runs.
    pub gates: [bool; 4],
    pub particles: Vec<EffectParticle>,
}

#[derive(Clone, Debug, Default)]
pub struct Placements {
    pub windsocks: Vec<Windsock>,
    pub beacons: Vec<Beacon>,
    pub effects: Vec<EffectPlacement>,
}

impl Placements {
    pub fn is_empty(&self) -> bool {
        self.windsocks.is_empty() && self.beacons.is_empty() && self.effects.is_empty()
    }
}

pub(super) enum DynamicKind {
    Sock(Windsock),
    SockLamp,
    BeaconLens {
        beacon: Beacon,
        angle: f32,
    },
    Effect {
        particle: EffectParticle,
        gates: [bool; 4],
        position: DVec3,
        heading: f64,
    },
}

pub(super) struct Dynamic {
    pub draw: Draw,
    pub kind: DynamicKind,
}

fn colour(bytes: [u8; 4]) -> [f32; 4] {
    bytes.map(|value| f32::from(value) / 255.0)
}

struct Mesh {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

impl Mesh {
    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
        }
    }

    fn push(&mut self, position: Vec3, normal: Vec3, colour: [f32; 3]) -> u32 {
        let index = self.vertices.len() as u32;
        self.vertices.push(Vertex {
            position: position.to_array(),
            normal: normal.to_array(),
            uv: [0.0, 0.0],
            tangent: [colour[0], colour[1], colour[2], 1.0],
            color: [1.0; 4],
        });
        index
    }

    fn quad(&mut self, corners: [(Vec3, Vec3); 4], colour: [f32; 3]) {
        let base: Vec<u32> = corners
            .iter()
            .map(|&(position, normal)| self.push(position, normal, colour))
            .collect();
        self.indices
            .extend([base[0], base[1], base[2], base[0], base[2], base[3]]);
    }

    /// Open-ended tapered tube along an axis from `start` to `end`.
    fn tube(
        &mut self,
        start: Vec3,
        end: Vec3,
        radius_start: f32,
        radius_end: f32,
        sides: usize,
        colour: [f32; 3],
    ) {
        let axis = (end - start).normalize_or_zero();
        let side = axis.any_orthonormal_vector();
        let other = axis.cross(side);
        let ring = |centre: Vec3, radius: f32| {
            (0..sides).map(move |index| {
                let angle = index as f32 / sides as f32 * std::f32::consts::TAU;
                let direction = side * angle.cos() + other * angle.sin();
                (centre + direction * radius, direction)
            })
        };
        let start_ring: Vec<_> = ring(start, radius_start).collect();
        let end_ring: Vec<_> = ring(end, radius_end).collect();
        for index in 0..sides {
            let next = (index + 1) % sides;
            self.quad(
                [
                    start_ring[index],
                    end_ring[index],
                    end_ring[next],
                    start_ring[next],
                ],
                colour,
            );
        }
    }

    fn disc(&mut self, centre: Vec3, axis: Vec3, radius: f32, colour: [f32; 3]) {
        let side = axis.any_orthonormal_vector();
        let other = axis.cross(side);
        let middle = self.push(centre, axis, colour);
        let sides = 10;
        let ring: Vec<u32> = (0..sides)
            .map(|index| {
                let angle = index as f32 / sides as f32 * std::f32::consts::TAU;
                self.push(
                    centre + (side * angle.cos() + other * angle.sin()) * radius,
                    axis,
                    colour,
                )
            })
            .collect();
        for index in 0..sides {
            self.indices
                .extend([middle, ring[index], ring[(index + 1) % sides]]);
        }
    }

    fn octahedron(&mut self, centre: Vec3, radii: Vec3, colour: [f32; 3]) {
        let points = [
            centre + Vec3::X * radii.x,
            centre - Vec3::X * radii.x,
            centre + Vec3::Y * radii.y,
            centre - Vec3::Y * radii.y,
            centre + Vec3::Z * radii.z,
            centre - Vec3::Z * radii.z,
        ];
        for (a, b, c) in [
            (2, 4, 0),
            (2, 0, 5),
            (2, 5, 1),
            (2, 1, 4),
            (3, 0, 4),
            (3, 5, 0),
            (3, 1, 5),
            (3, 4, 1),
        ] {
            let normal = (points[b] - points[a])
                .cross(points[c] - points[a])
                .normalize_or_zero();
            for point in [points[a], points[b], points[c]] {
                let index = self.push(point, normal, colour);
                self.indices.push(index);
            }
        }
    }
}

fn pole_mesh(sock: &Windsock) -> Mesh {
    let mut mesh = Mesh::new();
    let radius = (sock.pole_height * 0.02).clamp(0.04, 0.12);
    let pole = colour(sock.pole_color);
    mesh.tube(
        Vec3::ZERO,
        Vec3::Y * sock.pole_height,
        radius,
        radius * 0.7,
        8,
        [pole[0], pole[1], pole[2]],
    );
    // Support ring the sock mouth hangs from.
    let mouth = mouth_radius(sock);
    mesh.tube(
        Vec3::Y * (sock.pole_height - 0.03),
        Vec3::Y * (sock.pole_height + 0.03),
        radius * 1.6,
        radius * 1.6,
        8,
        [0.25, 0.25, 0.25],
    );
    let _ = mouth;
    mesh
}

fn mouth_radius(sock: &Windsock) -> f32 {
    (sock.sock_length * 0.16).clamp(0.18, 0.6)
}

/// Sock cone along +Z from the mouth, alternating authored colour and
/// white bands, tip capped and mouth dark inside.
fn sock_mesh(sock: &Windsock) -> Mesh {
    let mut mesh = Mesh::new();
    let bands = 5;
    let mouth = mouth_radius(sock);
    let tip = mouth * 0.45;
    let authored = colour(sock.sock_color);
    for band in 0..bands {
        let start = band as f32 / bands as f32;
        let end = (band + 1) as f32 / bands as f32;
        let band_colour = if band % 2 == 0 {
            [authored[0], authored[1], authored[2]]
        } else {
            [0.92, 0.92, 0.92]
        };
        mesh.tube(
            Vec3::Z * (start * sock.sock_length),
            Vec3::Z * (end * sock.sock_length),
            mouth + (tip - mouth) * start,
            mouth + (tip - mouth) * end,
            10,
            band_colour,
        );
    }
    mesh.disc(
        Vec3::Z * sock.sock_length,
        Vec3::Z,
        tip,
        [authored[0], authored[1], authored[2]],
    );
    mesh.disc(Vec3::Z * 0.02, -Vec3::Z, mouth * 0.92, [0.05, 0.05, 0.05]);
    mesh
}

/// Sock orientation: downwind, drooping in light air and horizontal at
/// about 15 knots, with a small flutter that grows with wind speed.
pub(super) fn sock_transform(sock: &Windsock, wind: [f64; 2], time: f64) -> Mat4 {
    let speed = wind[0].hypot(wind[1]);
    let yaw = if speed > 0.1 {
        wind[0].atan2(wind[1])
    } else {
        sock.heading
    };
    let extension = (speed / 7.7).clamp(0.0, 1.0);
    let flutter = (time * 2.3).sin() * 0.03 * extension + (time * 5.1).sin() * 0.012 * extension;
    let droop = (1.0 - extension) * 1.15 + flutter;
    let top = sock.position + DVec3::Y * f64::from(sock.pole_height);
    Mat4::from_translation(top.as_vec3())
        * Mat4::from_rotation_y(yaw as f32)
        * Mat4::from_rotation_x(droop as f32)
}

const WHITE: [f32; 3] = [1.0, 0.98, 0.92];
const GREEN: [f32; 3] = [0.1, 1.0, 0.35];
const YELLOW: [f32; 3] = [1.0, 0.8, 0.15];

/// Lens colours and their angles around the beacon, in radians.
pub(super) fn beacon_lenses(kind: u8) -> Vec<(f32, [f32; 3])> {
    use std::f32::consts::{PI, TAU};
    match kind {
        // Heliport: green, yellow and white in sequence.
        0xf6 | 0xf9 => vec![(0.0, GREEN), (TAU / 3.0, YELLOW), (2.0 * TAU / 3.0, WHITE)],
        // Sea base: yellow and white.
        0xf7 | 0xfa => vec![(0.0, YELLOW), (PI, WHITE)],
        // Military airport: double white flash, then green.
        0xf8 => vec![(0.0, WHITE), (0.7, WHITE), (PI, GREEN)],
        _ => vec![(0.0, WHITE), (PI, GREEN)],
    }
}

/// How strongly a lens at beam angle `beam` (radians clockwise from
/// north, the direction it shines) shows to a viewer in direction
/// `to_viewer`, scaled by darkness and poor visibility. Airport
/// beacons run from sunset to sunrise and in low visibility by day.
pub(super) fn beacon_intensity(beam: f32, to_viewer: Vec3, sun_y: f32, visibility_m: f64) -> f32 {
    let daylight = super::sky::daylight_factor(sun_y);
    let low_visibility = if visibility_m.is_finite() && visibility_m < 5000.0 {
        1.0
    } else {
        0.0
    };
    let running = (1.0 - daylight).max(low_visibility);
    if running <= 0.0 {
        return 0.0;
    }
    let direction = Vec3::new(beam.sin(), 0.0, beam.cos());
    let facing = direction.dot(to_viewer.normalize_or_zero()).max(0.0);
    running * (0.04 + 0.96 * facing.powi(24))
}

/// Whether an effect placement runs at this sun position. Dawn and
/// dusk share the twilight band and split on the sun being in the east
/// or the west.
pub(super) fn effect_runs(gates: [bool; 4], sun: Vec3) -> bool {
    if !gates.iter().any(|gate| *gate) {
        return true;
    }
    let [day, night, dawn, dusk] = gates;
    if sun.y > 0.087 {
        day
    } else if sun.y < -0.105 {
        night
    } else if sun.x >= 0.0 {
        dawn
    } else {
        dusk
    }
}

fn effect_active(time: f64, particle: &EffectParticle) -> bool {
    if particle.lifetime <= 0.0 {
        return true;
    }
    if particle.rate <= 0.0 || time < particle.delay {
        return false;
    }
    let period = 1.0 / particle.rate;
    (time - particle.delay).rem_euclid(period) < particle.lifetime.max(1.0 / 30.0).min(period)
}

fn uniform(mode: f32, alpha: f32) -> DrawUniform {
    DrawUniform {
        model: Mat4::IDENTITY.to_cols_array_2d(),
        normal: Mat4::IDENTITY.to_cols_array_2d(),
        diffuse: [1.0, 1.0, 1.0, alpha],
        settings: [0.0, mode, 0.0, 0.0],
        pbr: [0.0; 4],
        normal_settings: [0.0; 4],
        specular: [0.0; 4],
        surface: [0.0; 4],
        surface2: [0.0; 4],
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    white: &wgpu::TextureView,
    opaque_pipeline: usize,
    alpha_pipeline: usize,
    additive_pipeline: usize,
    placements: &Placements,
) -> Result<(Vec<Draw>, Vec<Dynamic>)> {
    let mut statics = Vec::new();
    let mut dynamics = Vec::new();
    let make = |mesh: &Mesh, transform: Mat4, mode: f32, pipeline: usize, blended: bool| {
        make_draw(
            device,
            layout,
            sampler,
            white,
            DrawData {
                vertices: &mesh.vertices,
                indices: &mesh.indices,
                transform,
                uniform: uniform(mode, 1.0),
                blended,
                draw_order: 0,
                cast_shadow: true,
                node: None,
                transform_node: None,
                pipeline,
                metallic_map: None,
                normal_map: None,
                emissive_map: None,
                specular_map: None,
                detail_map: None,
                reflection_map: None,
                fresnel_map: None,
            },
        )
    };
    for sock in &placements.windsocks {
        ensure!(
            sock.position.is_finite()
                && sock.pole_height.is_finite()
                && (0.1..=30.0).contains(&sock.pole_height)
                && sock.sock_length.is_finite()
                && (0.1..=20.0).contains(&sock.sock_length),
            "invalid windsock placement"
        );
        statics.push(make(
            &pole_mesh(sock),
            Mat4::from_translation(sock.position.as_vec3()),
            3.0,
            opaque_pipeline,
            false,
        ));
        dynamics.push(Dynamic {
            draw: make(
                &sock_mesh(sock),
                sock_transform(sock, [0.0, 0.0], 0.0),
                3.0,
                opaque_pipeline,
                false,
            ),
            kind: DynamicKind::Sock(*sock),
        });
        if sock.lighted {
            let mut mesh = Mesh::new();
            mesh.octahedron(Vec3::ZERO, Vec3::splat(0.16), [1.0, 0.9, 0.6]);
            dynamics.push(Dynamic {
                draw: make(
                    &mesh,
                    Mat4::from_translation(
                        (sock.position + DVec3::Y * f64::from(sock.pole_height + 0.25)).as_vec3(),
                    ),
                    6.0,
                    alpha_pipeline,
                    true,
                ),
                kind: DynamicKind::SockLamp,
            });
        }
    }
    for beacon in &placements.beacons {
        ensure!(beacon.position.is_finite(), "invalid beacon placement");
        let mut housing = Mesh::new();
        housing.tube(
            Vec3::new(0.0, -0.35, 0.0),
            Vec3::new(0.0, 0.1, 0.0),
            0.32,
            0.26,
            8,
            [0.16, 0.17, 0.18],
        );
        housing.disc(Vec3::new(0.0, 0.1, 0.0), Vec3::Y, 0.26, [0.1, 0.1, 0.11]);
        statics.push(make(
            &housing,
            Mat4::from_translation(beacon.position.as_vec3()),
            3.0,
            opaque_pipeline,
            false,
        ));
        for (angle, colour) in beacon_lenses(beacon.kind) {
            let mut mesh = Mesh::new();
            mesh.octahedron(Vec3::new(0.0, 0.0, 0.3), Vec3::new(0.2, 0.22, 0.34), colour);
            dynamics.push(Dynamic {
                draw: make(
                    &mesh,
                    Mat4::from_translation(beacon.position.as_vec3()),
                    6.0,
                    alpha_pipeline,
                    true,
                ),
                kind: DynamicKind::BeaconLens {
                    beacon: *beacon,
                    angle,
                },
            });
        }
    }
    for effect in &placements.effects {
        ensure!(effect.position.is_finite(), "invalid effect placement");
        for particle in &effect.particles {
            ensure!(
                particle.offset.is_finite()
                    && particle
                        .size
                        .iter()
                        .all(|size| size.is_finite() && *size > 0.0),
                "invalid effect particle"
            );
            let mut mesh = Mesh::new();
            mesh.octahedron(
                Vec3::ZERO,
                Vec3::new(
                    particle.size[0] * 0.5,
                    particle.size[1] * 0.5,
                    particle.size[0] * 0.5,
                ),
                [particle.colour[0], particle.colour[1], particle.colour[2]],
            );
            dynamics.push(Dynamic {
                draw: make(
                    &mesh,
                    Mat4::from_translation(effect.position.as_vec3()),
                    6.0,
                    if particle.additive {
                        additive_pipeline
                    } else {
                        alpha_pipeline
                    },
                    true,
                ),
                kind: DynamicKind::Effect {
                    particle: *particle,
                    gates: effect.gates,
                    position: effect.position,
                    heading: effect.heading,
                },
            });
        }
    }
    Ok((statics, dynamics))
}

/// One revolution every five seconds, matching the usual rotating
/// airport beacon rate closely enough that flashes read correctly.
const BEACON_PERIOD_SECONDS: f64 = 5.0;

pub(super) fn update(
    dynamics: &mut [Dynamic],
    camera_position: DVec3,
    sun: Vec3,
    weather: Weather,
) {
    let time = weather.simulation_seconds;
    for dynamic in dynamics {
        match &dynamic.kind {
            DynamicKind::Sock(sock) => {
                dynamic.draw.transform = sock_transform(sock, weather.wind, time);
                dynamic.draw.visible = true;
            }
            DynamicKind::SockLamp => {
                let intensity = beacon_intensity(0.0, Vec3::Z, sun.y, weather.visibility_m);
                dynamic.draw.uniform.diffuse[3] = intensity;
                dynamic.draw.visible = intensity > 0.01;
            }
            DynamicKind::BeaconLens { beacon, angle } => {
                let rotation = beacon.heading as f32
                    + (time.rem_euclid(BEACON_PERIOD_SECONDS) / BEACON_PERIOD_SECONDS
                        * std::f64::consts::TAU) as f32;
                let beam = rotation + angle;
                dynamic.draw.transform =
                    Mat4::from_translation(beacon.position.as_vec3()) * Mat4::from_rotation_y(beam);
                let to_viewer = (camera_position - beacon.position).as_vec3();
                let intensity = beacon_intensity(beam, to_viewer, sun.y, weather.visibility_m);
                dynamic.draw.uniform.diffuse[3] = intensity;
                dynamic.draw.visible = intensity > 0.01;
            }
            DynamicKind::Effect {
                particle,
                gates,
                position,
                heading,
                ..
            } => {
                let offset =
                    Mat4::from_rotation_y(*heading as f32).transform_vector3(particle.offset);
                dynamic.draw.transform =
                    Mat4::from_translation((*position + offset.as_dvec3()).as_vec3())
                        * Mat4::from_rotation_y(*heading as f32);
                let running = effect_runs(*gates, sun) && effect_active(time, particle);
                dynamic.draw.uniform.diffuse[3] = if running {
                    particle.colour[3].clamp(0.0, 1.0)
                } else {
                    0.0
                };
                dynamic.draw.visible = running && particle.colour[3] > 0.01;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sock() -> Windsock {
        Windsock {
            position: DVec3::new(10.0, 0.0, 20.0),
            pole_height: 4.0,
            sock_length: 3.6,
            pole_color: [200, 200, 200, 255],
            sock_color: [255, 110, 0, 255],
            lighted: true,
            heading: 0.0,
        }
    }

    #[test]
    fn sock_points_downwind_and_extends_with_wind_speed() {
        let sock = sock();
        // Wind blowing toward the east at 15 knots: horizontal, +X.
        let transform = sock_transform(&sock, [7.7, 0.0], 0.0);
        let tip = transform.transform_point3(Vec3::Z * sock.sock_length);
        assert!((tip.x - (10.0 + sock.sock_length)).abs() < 0.05, "{tip}");
        assert!((tip.y - sock.pole_height).abs() < 0.05, "{tip}");
        assert!((tip.z - 20.0).abs() < 0.05, "{tip}");
        // Calm: droops well below the pole top toward the heading.
        let calm =
            sock_transform(&sock, [0.0, 0.0], 0.0).transform_point3(Vec3::Z * sock.sock_length);
        assert!(calm.y < sock.pole_height - 2.5, "{calm}");
        assert!(calm.z > 20.0, "{calm}");
        // Light air sits between the two.
        let light =
            sock_transform(&sock, [0.0, 2.0], 0.0).transform_point3(Vec3::Z * sock.sock_length);
        assert!(light.y > calm.y && light.y < sock.pole_height, "{light}");
        assert!(light.z > 20.0 + sock.sock_length * 0.5, "{light}");
    }

    #[test]
    fn sock_mesh_alternates_authored_and_white_bands_at_authored_scale() {
        let sock = sock();
        let mesh = sock_mesh(&sock);
        assert!(
            mesh.indices
                .iter()
                .all(|index| (*index as usize) < mesh.vertices.len())
        );
        let max_z = mesh
            .vertices
            .iter()
            .map(|vertex| vertex.position[2])
            .fold(0.0f32, f32::max);
        assert!((max_z - sock.sock_length).abs() < 1e-6);
        let orange = mesh
            .vertices
            .iter()
            .filter(|vertex| vertex.tangent[0] > 0.9 && vertex.tangent[1] < 0.6)
            .count();
        let white = mesh
            .vertices
            .iter()
            .filter(|vertex| vertex.tangent[..3] == [0.92, 0.92, 0.92])
            .count();
        assert!(orange > 0 && white > 0, "orange {orange} white {white}");
        let pole = pole_mesh(&sock);
        let top = pole
            .vertices
            .iter()
            .map(|vertex| vertex.position[1])
            .fold(0.0f32, f32::max);
        assert!((top - sock.pole_height).abs() < 0.1);
    }

    #[test]
    fn beacon_lenses_and_intensity_follow_kind_and_daylight() {
        assert_eq!(beacon_lenses(0xf5).len(), 2);
        assert_eq!(beacon_lenses(0xf5)[1].1, GREEN);
        assert_eq!(beacon_lenses(0xf6).len(), 3);
        assert_eq!(beacon_lenses(0xf7)[0].1, YELLOW);
        assert_eq!(beacon_lenses(0xf8).len(), 3);
        assert_eq!(beacon_lenses(0x00), beacon_lenses(0xf5));
        // Night, beam toward the viewer: full. Beam away: faint.
        let toward = beacon_intensity(0.0, Vec3::Z, -1.0, 100_000.0);
        let away = beacon_intensity(0.0, -Vec3::Z, -1.0, 100_000.0);
        assert!(toward > 0.95 && away < 0.1, "{toward} {away}");
        // Clear day: off. Low visibility day: on.
        assert_eq!(beacon_intensity(0.0, Vec3::Z, 1.0, 100_000.0), 0.0);
        assert!(beacon_intensity(0.0, Vec3::Z, 1.0, 2_000.0) > 0.95);
    }

    #[test]
    fn effect_gates_follow_sun_phase() {
        let day = [true, false, false, false];
        assert!(effect_runs(day, Vec3::Y));
        assert!(!effect_runs(day, -Vec3::Y));
        let night = [false, true, false, false];
        assert!(effect_runs(night, -Vec3::Y));
        assert!(!effect_runs(night, Vec3::Y));
        // Twilight splits dawn (sun in the east) from dusk (west).
        let dawn = [false, false, true, false];
        assert!(effect_runs(dawn, Vec3::new(1.0, 0.0, 0.0)));
        assert!(!effect_runs(dawn, Vec3::new(-1.0, 0.0, 0.0)));
        assert!(effect_runs([false; 4], -Vec3::Y));
        assert!(effect_runs([true; 4], Vec3::Y));
    }
}
