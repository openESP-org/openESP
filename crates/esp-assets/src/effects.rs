//! Resolve aircraft light effects and their shared textures without altering content.
use std::{collections::HashMap, path::Path, sync::Arc};

use anyhow::{Context, Result};
use esp_formats::cfg::{self, effect::Particle, lights::Light};

/// Decoded light placements and effect definitions with original texture bytes.
pub struct LightEffects {
    pub lights: Vec<Light>,
    pub attachments: Vec<AttachedEffect>,
    pub datum_feet: [f64; 3],
    pub effects: HashMap<String, Vec<Particle>>,
    pub textures: HashMap<String, Arc<[u8]>>,
}

pub struct AttachedEffect {
    pub cockpit: bool,
    pub node: usize,
    pub filename: String,
}

impl LightEffects {
    /// Load what is available, preserving other lights if one add-on resource is missing.
    pub fn load(aircraft: &Path, simulator_root: &Path) -> Result<Self> {
        Self::load_for_models(aircraft, simulator_root, &[])
    }

    pub fn load_for_models(
        aircraft: &Path,
        simulator_root: &Path,
        models: &[(bool, &super::Model)],
    ) -> Result<Self> {
        let config = super::config(&super::aircraft_config_path(aircraft)?)?;
        let lights = cfg::lights::from_config(&config)?;
        let datum_feet = cfg::aircraft::ReferencePoints::from_config(&config)?
            .datum_feet
            .unwrap_or([0.0; 3]);
        // Without an FSX root the stock .fx files are absent;
        // lights still get fallback sprites below.
        let effect_dir = super::resolve_path(simulator_root, "Effects").ok();
        let texture_dir = effect_dir
            .as_deref()
            .and_then(|dir| super::resolve_path(dir, "texture").ok());
        let mut effects = HashMap::new();
        let mut textures = HashMap::new();
        let attachments = models
            .iter()
            .flat_map(|(cockpit, model)| {
                model.effects.iter().map(|effect| AttachedEffect {
                    cockpit: *cockpit,
                    node: effect.node,
                    filename: effect.filename.clone(),
                })
            })
            .collect::<Vec<_>>();
        for (name, kind, lateral) in lights
            .iter()
            .map(|light| (&light.effect, Some(light.kind), light.position_feet[1]))
            .chain(
                attachments
                    .iter()
                    .map(|effect| (&effect.filename, None, 0.0)),
            )
        {
            let key = name.to_ascii_lowercase();
            if effects.contains_key(&key) {
                continue;
            }
            let file = if key.ends_with(".fx") {
                name.clone()
            } else {
                format!("{name}.fx")
            };
            let loaded = (|| -> Result<Vec<Particle>> {
                let dir = effect_dir
                    .as_deref()
                    .context("no simulator Effects folder")?;
                let path = super::resolve_path(dir, &file)?;
                let config = super::config(&path)?;
                Ok(cfg::effect::particles(&config)?)
            })();
            let particles = match loaded {
                Ok(particles) => particles,
                Err(error) => {
                    eprintln!("effect {file}: {error:#}; using fallback light sprite");
                    textures
                        .entry("openesp_glow.png".into())
                        .or_insert_with(|| Arc::from(glow_png()));
                    vec![fallback_particle(kind, lateral)]
                }
            };
            if let Some(directory) = &texture_dir {
                for particle in &particles {
                    let Some(name) = &particle.texture else {
                        continue;
                    };
                    let texture_key = name.to_ascii_lowercase();
                    if textures.contains_key(&texture_key) {
                        continue;
                    }
                    let loaded = super::resolve_texture(directory, name).and_then(|path| {
                        std::fs::read(&path).with_context(|| format!("reading {}", path.display()))
                    });
                    match loaded {
                        Ok(bytes) => {
                            textures.insert(texture_key, Arc::from(bytes));
                        }
                        Err(error) => eprintln!("effect texture {name}: {error:#}"),
                    }
                }
            }
            effects.insert(key, particles);
        }
        Ok(Self {
            lights,
            attachments,
            datum_feet,
            effects,
            textures,
        })
    }
}

fn glow_png() -> Vec<u8> {
    let mut image = image::RgbaImage::new(64, 64);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let dx = (f64::from(x) - 31.5) / 31.5;
        let dy = (f64::from(y) - 31.5) / 31.5;
        let falloff = (1.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
        // Additive blending ignores texture alpha, so the
        // falloff lives in rgb as well.
        let glow = (falloff * falloff * 255.0) as u8;
        *pixel = image::Rgba([glow, glow, glow, glow]);
    }
    let mut bytes = Vec::new();
    let _ = image.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    );
    bytes
}

/// Sprite for a [LIGHTS] entry whose .fx file is unavailable
/// (stock effect without an FSX root). Colour and flash pattern
/// follow the FSX light kind: 1 beacon, 2 strobe, 3 nav,
/// 4 panel, 5 landing, 6 taxi, 7 recognition, 8 wing, 9 logo,
/// 10 cabin.
fn fallback_particle(kind: Option<u32>, lateral_feet: f64) -> Particle {
    let (color, rate, lifetime, size) = match kind {
        Some(1) => ([255.0, 32.0, 16.0, 255.0], 0.7, 0.3, 1.6),
        Some(2) => ([255.0, 255.0, 255.0, 255.0], 1.0, 0.08, 1.8),
        Some(3) if lateral_feet < 0.0 => ([255.0, 0.0, 0.0, 255.0], 0.0, 0.0, 1.0),
        Some(3) => ([0.0, 255.0, 64.0, 255.0], 0.0, 0.0, 1.0),
        Some(5 | 6) => ([255.0, 244.0, 214.0, 255.0], 0.0, 0.0, 2.4),
        _ => ([255.0, 255.0, 255.0, 255.0], 0.0, 0.0, 1.0),
    };
    Particle {
        index: 0,
        emitter_lifetime: [0.0, 0.0],
        delay: [0.0, 0.0],
        rate: [rate, rate],
        emitter_offset: [[0.0; 2]; 3],
        emitter_velocity: [[0.0; 2]; 3],
        particle_velocity: [[0.0; 2]; 3],
        lifetime: [lifetime, lifetime],
        kind: 19,
        scale: [[size, size], [size, size]],
        is_static: true,
        blend_mode: 2,
        texture: Some("openesp_glow.png".into()),
        color_start: color,
        color_end: color,
        uv1: [0.0, 0.0],
        uv2: [1.0, 1.0],
        falloff_exponent: 1.0,
        inner_cone_angle: 0.0,
        outer_cone_angle: 0.0,
        intensity_day: 0.0,
        intensity_night: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loads_available_effects_and_reuses_case_insensitive_textures() {
        let root = tempfile::tempdir().unwrap();
        let aircraft = root.path().join("aircraft");
        let effects = root.path().join("Effects");
        let textures = effects.join("texture");
        std::fs::create_dir_all(&aircraft).unwrap();
        std::fs::create_dir_all(&textures).unwrap();
        std::fs::write(aircraft.join("aircraft.cfg"), "[lights]\nlight.0=3,0,-10,0,FX_NAV\nlight.1=3,0,10,0,fx_nav\nlight.2=2,0,0,0,missing\n").unwrap();
        std::fs::write(effects.join("fx_nav.fx"), "[Emitter.0]\nRate=1,1\n[Particle.0]\nStatic=1\n[ParticleAttributes.0]\nTexture=FX_2.BMP\n").unwrap();
        std::fs::write(textures.join("fx_2.bmp"), b"texture").unwrap();
        let loaded = LightEffects::load(&aircraft, root.path()).unwrap();
        assert_eq!(loaded.lights.len(), 3);
        // The missing beacon effect falls back to a sprite.
        assert_eq!(loaded.effects.len(), 2);
        assert_eq!(loaded.textures.len(), 2);
        assert_eq!(&*loaded.textures["fx_2.bmp"], b"texture");
    }
}
