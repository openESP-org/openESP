use crate::report::Report;
use esp_assets::{Aircraft, Model, gauge, sound::SoundSet, texture::Texture};
use esp_formats::cfg::{self, panel::WindowKind};
use std::{collections::BTreeMap, path::Path};

pub fn check(report: &mut Report, root: &Path, fsx_root: Option<&Path>) {
    report.line("", &format!("aircraft: {}", root.display()));
    let config_path = match esp_assets::aircraft_config_path(root) {
        Ok(path) => path,
        Err(error) => {
            report.failure("  ", &format!("{error:#}"));
            return;
        }
    };
    let variants = match read_variants(&config_path) {
        Ok(variants) => variants,
        Err(error) => {
            report.failure("  ", &format!("{}: {error:#}", config_path.display()));
            return;
        }
    };
    report.line(
        "  ",
        &format!(
            "config: {} ({} variant(s))",
            config_path.display(),
            variants.len()
        ),
    );
    if variants.is_empty() {
        report.failure(
            "  ",
            &format!("{}: no [fltsim.N] variants found", config_path.display()),
        );
        return;
    }
    for variant in &variants {
        check_variant(report, root, fsx_root, variant);
    }
}

struct Variant {
    index: u32,
    title: Option<String>,
    model: Option<String>,
    panel: Option<String>,
    sound: Option<String>,
    texture: Option<String>,
}

fn read_variants(path: &Path) -> anyhow::Result<Vec<Variant>> {
    let bytes = std::fs::read(path)?;
    let config = cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252)?;
    Ok(cfg::aircraft::configurations(&config)?
        .into_iter()
        .map(|variant| Variant {
            index: variant.index,
            title: variant.title.map(str::to_owned),
            model: variant.model.map(str::to_owned),
            panel: variant.panel.map(str::to_owned),
            sound: variant.sound.map(str::to_owned),
            texture: variant.texture.map(str::to_owned),
        })
        .collect())
}

fn suffix(value: &Option<String>) -> &str {
    match value.as_deref() {
        Some(value) if !value.is_empty() => value,
        _ => "default",
    }
}

fn check_variant(report: &mut Report, root: &Path, fsx_root: Option<&Path>, variant: &Variant) {
    report.line(
        "  ",
        &format!(
            "variant {}: {} (model={}, panel={}, sound={}, texture={})",
            variant.index,
            variant.title.as_deref().unwrap_or("(no title)"),
            suffix(&variant.model),
            suffix(&variant.panel),
            suffix(&variant.sound),
            suffix(&variant.texture),
        ),
    );
    let aircraft = match Aircraft::load_with_root(root, variant.index, fsx_root) {
        Ok(aircraft) => aircraft,
        Err(error) => {
            report.failure(
                "    ",
                &format!("variant {} failed to load: {error:#}", variant.index),
            );
            return;
        }
    };
    report.line("    ", &format!("loaded: {}", aircraft.title));
    model_line(report, "exterior model", &aircraft.exterior);
    match &aircraft.interior {
        Some(interior) => model_line(report, "interior model", interior),
        None => report.line("    ", "interior model: none"),
    }
    check_textures(report, &aircraft);
    check_panel(report, &aircraft);
    match SoundSet::load(root, variant.index, fsx_root) {
        Ok(sound) => report.line(
            "    ",
            &format!("sound: present ({})", sound.directory.display()),
        ),
        Err(error) => report.warning("    ", &format!("sound: not loaded: {error:#}")),
    }
}

fn model_line(report: &mut Report, name: &str, model: &Model) {
    let meshes: usize = model.lods.iter().map(|lod| lod.meshes.len()).sum();
    report.line(
        "    ",
        &format!(
            "{name}: {} node(s), {} mesh(es) in {} LOD(s), {} material(s), {} animation(s), {} visibility track(s)",
            model.nodes.len(),
            meshes,
            model.lods.len(),
            model.materials.len(),
            model.animations.len(),
            model.visibility.len(),
        ),
    );
}

fn check_textures(report: &mut Report, aircraft: &Aircraft) {
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for model in std::iter::once(&aircraft.exterior).chain(aircraft.interior.iter()) {
        for material in &model.materials {
            for name in [
                &material.diffuse_texture,
                &material.metallic_texture,
                &material.normal_texture,
                &material.emissive_texture,
            ]
            .into_iter()
            .flatten()
            {
                names
                    .entry(name.to_ascii_uppercase())
                    .or_insert_with(|| name.clone());
            }
        }
    }
    let panel_textures = names.keys().filter(|name| name.starts_with('$')).count();
    let mut decoded = 0usize;
    for name in names.values().filter(|name| !name.starts_with('$')) {
        match aircraft.texture_path(name) {
            Ok(Some(path)) => match Texture::load(&path, true) {
                Ok(_) => decoded += 1,
                Err(error) => report.failure(
                    "    ",
                    &format!("texture {name} ({}): {error:#}", path.display()),
                ),
            },
            Ok(None) => report.warning("    ", &format!("texture {name}: not resolved")),
            Err(_) => report.failure("    ", &format!("missing texture {name}")),
        }
    }
    report.line(
        "    ",
        &format!(
            "textures: {decoded} decoded, {panel_textures} panel texture(s), texture directories searched: {}",
            aircraft.texture_directories.len()
        ),
    );
}

fn check_panel(report: &mut Report, aircraft: &Aircraft) {
    let Some(panel) = &aircraft.panel else {
        report.warning("    ", "panel: none found");
        return;
    };
    let layout = match panel.layout() {
        Ok(layout) => layout,
        Err(error) => {
            report.failure("    ", &format!("panel layout: {error}"));
            return;
        }
    };
    let gauges: usize = layout
        .windows
        .iter()
        .map(|window| window.gauges.len())
        .sum();
    let cockpit = layout
        .windows
        .iter()
        .filter(|window| window.kind == WindowKind::VirtualCockpit)
        .count();
    report.line(
        "    ",
        &format!(
            "panel: {} ({} window(s), {cockpit} virtual cockpit, {gauges} gauge(s), {} panel image(s) loaded with the interior model)",
            panel.directory.display(),
            layout.windows.len(),
            aircraft.panel_images.len(),
        ),
    );
    for window in &layout.windows {
        let kind = match window.kind {
            WindowKind::Window => "window",
            WindowKind::VirtualCockpit => "vcockpit",
        };
        let source = window
            .texture
            .or(window.file)
            .map(|name| format!(", {name}"))
            .unwrap_or_default();
        report.line(
            "      ",
            &format!(
                "[{}] {kind} {}: {} gauge(s){source}",
                window.section,
                window.index,
                window.gauges.len()
            ),
        );
    }
    let mut textures: Vec<&str> = Vec::new();
    for window in layout
        .windows
        .iter()
        .filter(|window| window.kind == WindowKind::VirtualCockpit)
    {
        if let Some(texture) = window.texture
            && !textures
                .iter()
                .any(|seen| seen.eq_ignore_ascii_case(texture))
        {
            textures.push(texture);
        }
    }
    for texture in textures {
        match gauge::load_panel(panel, texture) {
            Ok(Some(image)) => {
                report.line(
                    "      ",
                    &format!(
                        "panel texture {texture}: {} omitted gauge(s), {} omitted element(s)",
                        image.omitted_gauges, image.omitted_elements
                    ),
                );
                if image.omitted_gauges > 0 {
                    report.warning(
                        "      ",
                        &format!(
                            "panel texture {texture}: {} gauge(s) omitted (missing or unsupported gauge XML; the loader exposes the count only)",
                            image.omitted_gauges
                        ),
                    );
                }
                if image.omitted_elements > 0 {
                    report.warning(
                        "      ",
                        &format!(
                            "panel texture {texture}: {} element(s) omitted (unsupported or unreadable gauge elements; the loader exposes the count only)",
                            image.omitted_elements
                        ),
                    );
                }
            }
            Ok(None) => report.warning(
                "      ",
                &format!("panel texture {texture}: no matching virtual cockpit window"),
            ),
            Err(error) => report.failure("      ", &format!("panel texture {texture}: {error:#}")),
        }
    }
}
