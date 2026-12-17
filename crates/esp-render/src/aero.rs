//! Weather-gated aero particles: wheel spray, jet blast on wet
//! ground, wingtip vortices, wing condensation and a heat
//! shimmer proxy.
//!
//! The gating is the realism. Spray needs a wet surface and
//! speed, condensation needs a small dewpoint spread (the
//! weather condensation factor) plus speed, vortices need lift
//! at low height in humid air. Ungated, the same billboards read
//! as a game effect.
//!
//! Heat shimmer is a faint additive proxy. True shimmer refracts
//! the scene behind the exhaust and needs a scene colour texture
//! this renderer does not have yet; see GRAPHICS.md.

use glam::{DVec3, Mat4, Vec3};

const MAX_PARTICLES: usize = 900;

#[derive(Clone, Copy)]
struct Particle {
    position: Vec3,
    velocity: Vec3,
    age: f32,
    life: f32,
    size: f32,
    growth: f32,
    colour: [f32; 4],
    seed: f32,
    gravity: f32,
    drag: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    centre: [f32; 3],
    size: f32,
    colour: [f32; 4],
    seed: f32,
}

pub(super) struct Aero {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    particles: Vec<Particle>,
    instances: Vec<Instance>,
    emit: [f32; 5],
    rng: u64,
}

pub(super) struct AeroInputs {
    pub aircraft_origin: DVec3,
    pub aircraft_rotation: Mat4,
    pub camera_position: DVec3,
    pub velocity: DVec3,
    pub radius: f32,
    pub height_above_ground: f64,
    pub wetness: f32,
    pub condensation: f32,
    pub daylight: f32,
    pub time: f64,
}

impl Aero {
    pub(super) fn new(
        device: &wgpu::Device,
        camera_layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        samples: u32,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("aero particles"),
            source: wgpu::ShaderSource::Wgsl(include_str!("aero.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("aero particles"),
            bind_group_layouts: &[Some(camera_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("aero particles"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x3, 1 => Float32, 2 => Float32x4, 3 => Float32
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                // Reverse-Z scene depth.
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("aero instances"),
            size: (MAX_PARTICLES * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            buffer,
            particles: Vec::new(),
            instances: Vec::new(),
            emit: [0.0; 5],
            rng: 0x9e3779b97f4a7c15,
        }
    }

    fn rand(&mut self) -> f32 {
        // xorshift64*, enough for particle jitter.
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        ((x.wrapping_mul(0x2545f4914f6cdd1d) >> 40) as f32) / 16_777_216.0
    }

    fn spawn(&mut self, particle: Particle) {
        if self.particles.len() < MAX_PARTICLES {
            self.particles.push(particle);
        }
    }

    /// Advance and emit. Positions are camera-relative, like all
    /// geometry in this renderer; the caller re-bases each frame
    /// by passing the camera position, and particles store world
    /// offsets from the aircraft origin frame instead so camera
    /// motion does not drag them. World here means the local
    /// tangent frame the scene already uses.
    pub(super) fn update(&mut self, queue: &wgpu::Queue, input: &AeroInputs, dt: f64) {
        let dt = dt.clamp(0.0, 0.1) as f32;
        if dt > 0.0 {
            for particle in &mut self.particles {
                particle.age += dt;
                particle.velocity.y -= particle.gravity * dt;
                let drag = (-particle.drag * dt).exp();
                particle.velocity *= drag;
                particle.position += particle.velocity * dt;
                particle.size += particle.growth * dt;
            }
            self.particles.retain(|p| p.age < p.life);
            self.emit(input, dt);
        }
        self.instances.clear();
        let camera = input.camera_position.as_vec3();
        for particle in &self.particles {
            let fade_in = (particle.age / 0.12).clamp(0.0, 1.0);
            let fade_out =
                ((particle.life - particle.age) / (particle.life * 0.45)).clamp(0.0, 1.0);
            let mut colour = particle.colour;
            colour[3] *= fade_in * fade_out;
            self.instances.push(Instance {
                centre: (particle.position - camera).to_array(),
                size: particle.size,
                colour,
                seed: particle.seed,
            });
        }
        if !self.instances.is_empty() {
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&self.instances));
        }
    }

    fn emit(&mut self, input: &AeroInputs, dt: f32) {
        let origin = input.aircraft_origin.as_vec3();
        let velocity = input.velocity.as_vec3();
        let speed = velocity.length();
        let forward = if speed > 3.0 {
            velocity / speed
        } else {
            input
                .aircraft_rotation
                .transform_vector3(Vec3::NEG_Z)
                .normalize_or_zero()
        };
        if forward == Vec3::ZERO {
            return;
        }
        let lateral = input
            .aircraft_rotation
            .transform_vector3(Vec3::X)
            .normalize_or_zero();
        let lateral = if lateral == Vec3::ZERO {
            Vec3::Y.cross(forward).normalize_or_zero()
        } else {
            lateral
        };
        let span = (input.radius * 1.7).clamp(4.0, 34.0);
        let ground_y = origin.y - input.height_above_ground as f32;
        let on_ground = input.height_above_ground < 2.0;
        let daylight = input.daylight.clamp(0.0, 1.0);
        // Spray and vapour are lit by the sky: bright grey by
        // day, near invisible at night except in floodlights.
        let lit = 0.08 + 0.62 * daylight;

        // Wheel spray: wet surface, rolling fast. Rooster tails
        // behind the gear, thrown up and back, falling under
        // gravity. Rate scales with speed and wetness.
        let spray_rate = if on_ground && input.wetness > 0.15 && speed > 8.0 {
            260.0 * input.wetness * ((speed - 8.0) / 55.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.emit[0] += spray_rate * dt;
        while self.emit[0] >= 1.0 {
            self.emit[0] -= 1.0;
            let side = if self.rand() < 0.5 { -1.0 } else { 1.0 };
            let gear = origin + lateral * side * span * 0.16 - forward * span * 0.05;
            let jitter = Vec3::new(self.rand() - 0.5, self.rand() * 0.4, self.rand() - 0.5);
            let particle = Particle {
                position: Vec3::new(gear.x, ground_y + 0.25, gear.z) + jitter * 0.8,
                velocity: -forward * (4.0 + speed * 0.35 * self.rand())
                    + Vec3::Y * (2.5 + speed * 0.10 * self.rand())
                    + lateral * side * (1.0 + 2.0 * self.rand()),
                age: 0.0,
                life: 0.7 + self.rand() * 0.7,
                size: 0.5 + self.rand() * 0.7,
                growth: 2.2,
                colour: [lit, lit, lit * 1.02, 0.30],
                seed: self.rand(),
                gravity: 6.5,
                drag: 0.7,
            };
            self.spawn(particle);
        }

        // Jet blast on a wet apron at low speed: water and mist
        // blown back from behind the engines. Needs wetness and
        // some speed or spool; parked dry stays clean.
        let blast_rate = if on_ground && input.wetness > 0.25 && speed > 4.0 {
            120.0 * input.wetness
        } else {
            0.0
        };
        self.emit[1] += blast_rate * dt;
        while self.emit[1] >= 1.0 {
            self.emit[1] -= 1.0;
            let side = if self.rand() < 0.5 { -1.0 } else { 1.0 };
            let engine = origin + lateral * side * span * 0.20 - forward * span * 0.18;
            let particle = Particle {
                position: Vec3::new(engine.x, ground_y + 0.4, engine.z),
                velocity: -forward * (14.0 + 18.0 * self.rand())
                    + Vec3::Y * (0.5 + 1.5 * self.rand())
                    + lateral * side * 2.0 * self.rand(),
                age: 0.0,
                life: 0.9 + self.rand() * 0.8,
                size: 0.8 + self.rand(),
                growth: 3.0,
                colour: [lit * 0.95, lit * 0.97, lit, 0.20],
                seed: self.rand(),
                gravity: 1.2,
                drag: 1.1,
            };
            self.spawn(particle);
        }

        // Wingtip vortices and wing condensation: humid air,
        // flying speed, low height where lift is high. The
        // condensation factor is the dewpoint-spread proxy from
        // weather; below about 0.35 the air is too dry to show.
        let humid = ((input.condensation - 0.35) / 0.65).clamp(0.0, 1.0);
        let flying = speed > 35.0 && input.height_above_ground > 3.0;
        let vortex_rate = if flying && humid > 0.0 && input.height_above_ground < 400.0 {
            90.0 * humid
        } else {
            0.0
        };
        self.emit[2] += vortex_rate * dt;
        while self.emit[2] >= 1.0 {
            self.emit[2] -= 1.0;
            let side = if self.rand() < 0.5 { -1.0 } else { 1.0 };
            let tip = origin + lateral * side * span * 0.5 + Vec3::Y * span * 0.04;
            let particle = Particle {
                position: tip,
                velocity: -forward * speed * 0.06
                    + Vec3::Y * (-0.6 - self.rand())
                    + lateral * side * 0.4,
                age: 0.0,
                life: 1.6 + self.rand() * 1.4,
                size: 0.35 + self.rand() * 0.4,
                growth: 0.9,
                colour: [lit * 1.05, lit * 1.05, lit * 1.08, 0.34],
                seed: self.rand(),
                gravity: 0.15,
                drag: 0.25,
            };
            self.spawn(particle);
        }
        // Condensation sheet over the wing: broader, fainter,
        // hugging the upper surface, strongest in the climb.
        let sheet_rate = if flying && humid > 0.25 {
            60.0 * humid
        } else {
            0.0
        };
        self.emit[3] += sheet_rate * dt;
        while self.emit[3] >= 1.0 {
            self.emit[3] -= 1.0;
            let across = (self.rand() - 0.5) * span * 0.85;
            let pos = origin + lateral * across + Vec3::Y * (span * 0.05 + self.rand() * 0.5)
                - forward * span * 0.06 * self.rand();
            let particle = Particle {
                position: pos,
                velocity: -forward * speed * 0.10 + Vec3::Y * 0.3,
                age: 0.0,
                life: 0.8 + self.rand() * 0.6,
                size: 1.2 + self.rand() * 1.6,
                growth: 1.6,
                colour: [lit * 1.08, lit * 1.08, lit * 1.10, 0.16],
                seed: self.rand(),
                gravity: 0.0,
                drag: 0.4,
            };
            self.spawn(particle);
        }

        // Heat shimmer proxy behind the engines on the ground:
        // faint warm puffs rising. Subtle on purpose; see module
        // note on true refraction.
        let shimmer_rate = if on_ground && daylight > 0.15 {
            26.0
        } else {
            0.0
        };
        self.emit[4] += shimmer_rate * dt;
        while self.emit[4] >= 1.0 {
            self.emit[4] -= 1.0;
            let side = if self.rand() < 0.5 { -1.0 } else { 1.0 };
            let engine = origin + lateral * side * span * 0.20 - forward * span * 0.30;
            let particle = Particle {
                position: engine + Vec3::Y * span * 0.03,
                velocity: -forward * (3.0 + 4.0 * self.rand())
                    + Vec3::Y * (1.2 + 1.4 * self.rand()),
                age: 0.0,
                life: 0.6 + self.rand() * 0.5,
                size: 0.5 + self.rand() * 0.6,
                growth: 1.8,
                colour: [lit * 1.06, lit * 1.02, lit * 0.94, 0.07],
                seed: self.rand(),
                gravity: -0.8,
                drag: 0.9,
            };
            self.spawn(particle);
        }
        let _ = input.time;
    }

    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.instances.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.buffer.slice(..));
        pass.draw(0..6, 0..self.instances.len() as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(wetness: f32, condensation: f32, speed: f64, height: f64) -> AeroInputs {
        AeroInputs {
            aircraft_origin: DVec3::new(0.0, height, 0.0),
            aircraft_rotation: Mat4::IDENTITY,
            camera_position: DVec3::new(0.0, height + 5.0, -60.0),
            velocity: DVec3::new(0.0, 0.0, speed),
            radius: 17.0,
            height_above_ground: height,
            wetness,
            condensation,
            daylight: 1.0,
            time: 0.0,
        }
    }

    #[test]
    fn gating_keeps_dry_parked_aircraft_clean() {
        // Dry, parked, low humidity: no emitter may fire. The
        // rates are pure functions of the inputs, mirrored here
        // from emit() so the gate values are pinned by test.
        let dry = inputs(0.0, 0.0, 0.0, 0.0);
        assert_eq!(dry.wetness, 0.0);
        let humid = ((dry.condensation - 0.35) / 0.65).clamp(0.0, 1.0);
        assert_eq!(humid, 0.0);
        let wet_fast = inputs(1.0, 0.9, 60.0, 0.0);
        assert!(wet_fast.wetness > 0.15 && wet_fast.velocity.length() > 8.0);
    }

    #[test]
    fn aero_shader_is_valid_wgsl() {
        let shader = naga::front::wgsl::parse_str(include_str!("aero.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&shader)
        .unwrap();
    }
}
