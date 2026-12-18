use crate::{compat::Feature, report::Report};
use esp_assets::{
    Aircraft, Model, PathCache, gauge,
    sound::SoundSet,
    texture::{Format, Texture},
};
use esp_formats::cfg::{self, panel::WindowKind};
use std::{collections::BTreeMap, path::Path};

pub fn check(report: &mut Report, root: &Path, fsx_root: Option<&Path>, only_variant: Option<u32>) {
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
    check_helicopter(report, &config_path);
    let mut cache = PathCache::default();
    for variant in &variants {
        if only_variant.is_some_and(|only| only != variant.index) {
            continue;
        }
        check_variant(report, root, fsx_root, variant, &mut cache);
    }
}

/// A helicopter (engine_type 3) flies on the rotor model; name the
/// authored rotor geometry, or warn when the sections the flight
/// model needs are absent.
fn check_helicopter(report: &mut Report, config_path: &Path) {
    let Ok(bytes) = std::fs::read(config_path) else {
        return;
    };
    let Ok(config) = cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252) else {
        return;
    };
    if config
        .number("GeneralEngineData", "engine_type")
        .ok()
        .flatten()
        != Some(3.0)
    {
        return;
    }
    report.record(Feature::Helicopter);
    match cfg::helicopter::MainRotor::from_config(&config) {
        Ok(main) => match (main.radius_feet, main.rated_rpm) {
            (Some(radius), Some(rpm)) => report.line(
                "  ",
                &format!(
                    "helicopter: engine_type 3, main rotor radius {radius} ft at {rpm} rpm; \
                     collective, cyclic and pedals fly, see the matrix warning for limits"
                ),
            ),
            _ => report.warning(
                "  ",
                "helicopter: engine_type 3 but [mainrotor] radius or ratedrpm is missing; \
                 the flight model will refuse this aircraft",
            ),
        },
        Err(error) => report.warning(
            "  ",
            &format!("helicopter: [mainrotor] does not parse: {error}"),
        ),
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

fn check_variant(
    report: &mut Report,
    root: &Path,
    fsx_root: Option<&Path>,
    variant: &Variant,
    cache: &mut PathCache,
) {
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
    report.line(
        "    ",
        &format!(
            "pose: eyepoint ({:.3}, {:.3}, {:.3}) m, ground offset {}, static pitch {}, initial variables {}",
            aircraft.eyepoint.map_or(0.0, |eye| eye.x),
            aircraft.eyepoint.map_or(0.0, |eye| eye.y),
            aircraft.eyepoint.map_or(0.0, |eye| eye.z),
            aircraft
                .ground_offset_m
                .map(|value| format!("{value:.3} m"))
                .unwrap_or_else(|| "geometry".into()),
            aircraft
                .static_pitch_deg
                .map(|value| format!("{value:.3} deg"))
                .unwrap_or_else(|| "level".into()),
            aircraft.initial_variables.len()
        ),
    );
    model_line(report, "exterior model", &aircraft.exterior);
    match &aircraft.interior {
        Some(interior) => model_line(report, "interior model", interior),
        None => report.line("    ", "interior model: none"),
    }
    check_textures(report, &aircraft, cache);
    check_panel(report, &aircraft);
    match SoundSet::load(root, variant.index, fsx_root) {
        Ok(sound) => {
            report.record(Feature::Sound);
            report.line(
                "    ",
                &format!("sound: present ({})", sound.directory.display()),
            );
        }
        Err(error) => report.warning("    ", &format!("sound: not loaded: {error:#}")),
    }
}

fn model_line(report: &mut Report, name: &str, model: &Model) {
    record_model(report, model);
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
    let bound = model
        .animations
        .iter()
        .filter(|animation| {
            matches!(
                animation.source,
                Some(
                    esp_assets::animation::Source::Sim(_)
                        | esp_assets::animation::Source::Code { .. }
                )
            )
        })
        .count();
    if bound > 0
        || !model.updates.is_empty()
        || !model.input_events.is_empty()
        || !model.behavior_diagnostics.is_empty()
    {
        report.line(
            "    ",
            &format!(
                "{name} behavior: {bound}/{} animation(s) bound, {} update(s), {} input event(s), {} mouse rectangle(s), {} diagnostic(s)",
                model.animations.len(),
                model.updates.len(),
                model.input_events.len(),
                model.mouse_rectangles.len(),
                model.behavior_diagnostics.len()
            ),
        );
        let unbound: Vec<&str> = model
            .animations
            .iter()
            .filter(|animation| animation.source.is_none() && !animation.name.is_empty())
            .map(|animation| animation.name.as_str())
            .collect();
        if !unbound.is_empty() {
            report.line(
                "      ",
                &format!(
                    "unbound animation(s): {}{}",
                    unbound[..unbound.len().min(24)].join(", "),
                    if unbound.len() > 24 { ", ..." } else { "" }
                ),
            );
        }
        for diagnostic in model.behavior_diagnostics.iter().take(40) {
            report.warning("      ", diagnostic);
        }
    }
}

pub fn record_model(report: &mut Report, model: &Model) {
    let compat = &model.compat;
    if compat.form != [0; 4] {
        report.record(Feature::MdlForm(
            String::from_utf8_lossy(&compat.form).into_owned(),
        ));
    }
    if compat.pbr_materials > 0 {
        report.record(Feature::PbrMaterials);
    }
    if compat.pbr_extra_data {
        report.record(Feature::PbrExtraData);
    }
    if compat.material3 {
        report.record(Feature::Material3);
    }
    if compat.index32 {
        report.record(Feature::Index32);
    }
    for id in &compat.unknown_sections {
        report.record(Feature::UnknownMdlSection(
            String::from_utf8_lossy(id).into_owned(),
        ));
    }
    if !model.animations.is_empty() {
        report.record(Feature::Animations);
    }
    if !model.mouse_rectangles.is_empty() {
        report.record(Feature::MouseRectangles);
    }
    if !model.effects.is_empty() {
        report.record(Feature::AttachedEffects);
    }
}

fn check_textures(report: &mut Report, aircraft: &Aircraft, cache: &mut PathCache) {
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
        match aircraft.texture_path_with(name, cache) {
            Ok(Some(path)) => match Texture::load(&path, true) {
                Ok(texture) => {
                    decoded += 1;
                    report.record(Feature::Texture(
                        match texture.format {
                            Format::Rgba8 => "uncompressed/BMP",
                            Format::Png => "PNG",
                            Format::Bc1 => "BC1",
                            Format::Bc2 => "BC2",
                            Format::Bc3 => "BC3",
                            Format::Bc4 => "BC4",
                            Format::Bc4Snorm => "BC4 SNORM",
                            Format::Bc5 => "BC5",
                            Format::Bc5Snorm => "BC5 SNORM",
                            Format::Bc6hUf16 => "BC6H UF16",
                            Format::Bc6hSf16 => "BC6H SF16",
                            Format::Bc7 => "BC7",
                        }
                        .into(),
                    ));
                }
                Err(error) => report.failure(
                    "    ",
                    &format!("texture {name} ({}): {error:#}", path.display()),
                ),
            },
            Ok(None) => {
                report.record(Feature::TextureMissing);
                report.warning("    ", &format!("texture {name}: not resolved"));
            }
            Err(_) => {
                report.record(Feature::TextureMissing);
                report.failure("    ", &format!("missing texture {name}"));
            }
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
    if gauges > 0 {
        report.record(Feature::XmlGauges);
    }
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
        // The aircraft load already built panel images for the interior
        // model's $ textures; rebuilding them doubles the gauge work.
        let owned;
        let loaded = match aircraft.panel_images.get(&texture.to_ascii_uppercase()) {
            Some(image) => Ok(Some(image)),
            None => match gauge::load_panel(panel, texture) {
                Ok(Some(image)) => {
                    owned = image;
                    Ok(Some(&owned))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            },
        };
        match loaded {
            Ok(Some(image)) => {
                report.line(
                    "      ",
                    &format!(
                        "panel texture {texture}: {} omitted gauge(s), {} omitted element(s)",
                        image.omitted_gauges, image.omitted_elements
                    ),
                );
                if image.omitted_gauges > 0 || image.omitted_elements > 0 {
                    report.record(Feature::GaugesOmitted);
                }
                if image.omitted_gauges > 0 {
                    report.warning(
                        "      ",
                        &format!(
                            "panel texture {texture}: {} gauge(s) omitted (missing or unsupported gauge XML; placeholders shown, panel still loads)",
                            image.omitted_gauges
                        ),
                    );
                }
                if !image.missing_gauges.is_empty() {
                    report.warning(
                        "      ",
                        &format!(
                            "panel texture {texture}: {} missing gauge(s) with no XML, DLL or built-in fallback (stock gauges need an FSX root): {}",
                            image.missing_gauges.len(),
                            image.missing_gauges.join(", ")
                        ),
                    );
                }
                for dll in &image.dll_gauges {
                    report.record(match dll.architecture {
                        Some(esp_formats::pe::Architecture::X86) => Feature::DllGaugeX86,
                        Some(esp_formats::pe::Architecture::X64) => Feature::DllGaugeX64,
                        _ => Feature::DllGaugeOther,
                    });
                    report.line("        ", &dll_gauge_line(dll));
                    if let Some(error) = &dll.loader_error {
                        report.warning(
                            "        ",
                            &format!(
                                "dll gauge {}: loader data unreadable: {error}",
                                dll.reference
                            ),
                        );
                    }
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

/// One line naming a DLL gauge, what execution would need from the
/// host (its imported DLLs and functions), and the loader data a PE
/// host would have to honour. Nothing here runs the module.
fn dll_gauge_line(dll: &gauge::DllGaugeReport) -> String {
    let outcome = match &dll.outcome {
        gauge::DllGaugeOutcome::PresentNotExecuted { background, .. } => {
            if background.is_some() {
                "present, not executed, static bitmap background drawn"
            } else {
                "present, not executed"
            }
        }
        gauge::DllGaugeOutcome::Executing { .. } => "executing",
        gauge::DllGaugeOutcome::GaugeMissing { .. } => "gauge missing from module",
        gauge::DllGaugeOutcome::Unreadable { .. } => "module unreadable",
    };
    let mut line = format!("dll gauge {}: {outcome}", dll.reference);
    if !dll.module_file.is_empty() {
        line.push_str(&format!(" in {}", dll.module_file));
    }
    if let Some(architecture) = dll.architecture {
        line.push_str(&format!(" ({architecture:?})"));
    }
    if !dll.imports.is_empty() {
        let imports: Vec<String> = dll
            .imports
            .iter()
            .map(|import| {
                let mut names: Vec<String> = import
                    .functions
                    .iter()
                    .take(8)
                    .map(|function| match (&function.name, function.ordinal) {
                        (Some(name), _) => name.clone(),
                        (None, Some(ordinal)) => format!("#{ordinal}"),
                        (None, None) => "?".into(),
                    })
                    .collect();
                if import.functions.len() > names.len() {
                    names.push(format!("+{} more", import.functions.len() - names.len()));
                }
                format!("{} ({})", import.dll, names.join(", "))
            })
            .collect();
        line.push_str(&format!("; imports {}", imports.join(", ")));
    }
    match dll.relocation_count {
        Some(count) => line.push_str(&format!("; {count} relocation(s)")),
        None if dll.architecture.is_some() && dll.loader_error.is_none() => {
            line.push_str("; no relocations, fixed base only")
        }
        None => {}
    }
    match dll.tls_callback_count {
        Some(count) => line.push_str(&format!(", {count} TLS callback(s)")),
        None if dll.architecture.is_some() && dll.loader_error.is_none() => {
            line.push_str(", no TLS")
        }
        None => {}
    }
    if let Some(loadability) = &dll.loadability {
        if loadability.executable {
            line.push_str(&format!(
                "; loadable with --dll-gauges ({} imports resolved",
                loadability.resolved_imports
            ));
            if loadability.missing_imports.is_empty() {
                line.push(')');
            } else {
                let shown: Vec<&str> = loadability
                    .missing_imports
                    .iter()
                    .take(8)
                    .map(String::as_str)
                    .collect();
                line.push_str(&format!("; traps if called: {}", shown.join(", ")));
                if loadability.missing_imports.len() > shown.len() {
                    line.push_str(&format!(
                        ", +{} more",
                        loadability.missing_imports.len() - shown.len()
                    ));
                }
                line.push(')');
            }
        } else {
            line.push_str(&format!("; not loadable: {}", loadability.reason));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_formats::pe::{Architecture, Import, ImportedFunction};

    #[test]
    fn dll_gauge_line_names_host_surface_and_loader_data() {
        let dll = gauge::DllGaugeReport {
            reference: "pack!dial".into(),
            module_file: "pack.gau".into(),
            architecture: Some(Architecture::X86),
            imports: vec![
                Import {
                    dll: "GDI32.dll".into(),
                    first_thunk_rva: 0,
                    functions: vec![
                        ImportedFunction {
                            name: Some("BitBlt".into()),
                            ordinal: None,
                            hint: 7,
                        },
                        ImportedFunction {
                            name: None,
                            ordinal: Some(42),
                            hint: 0,
                        },
                    ],
                },
                Import {
                    dll: "KERNEL32.dll".into(),
                    first_thunk_rva: 0,
                    functions: (0..10)
                        .map(|index| ImportedFunction {
                            name: Some(format!("Fn{index}")),
                            ordinal: None,
                            hint: 0,
                        })
                        .collect(),
                },
            ],
            relocation_count: Some(3),
            tls_callback_count: Some(2),
            loader_error: None,
            loadability: Some(esp_assets::dll_gauge::Loadability {
                architecture: Architecture::X86,
                gauge_names: vec!["dial".into()],
                executable: false,
                reason: "32-bit gauge module needs a 32-bit helper process".into(),
                resolved_imports: 3,
                missing_imports: vec!["DSOUND.dll!#1".into()],
            }),
            outcome: gauge::DllGaugeOutcome::GaugeMissing {
                available: vec!["other".into()],
            },
        };
        let line = dll_gauge_line(&dll);
        assert!(
            line.contains("gauge missing from module in pack.gau (X86)"),
            "{line}"
        );
        assert!(line.contains("GDI32.dll (BitBlt, #42)"), "{line}");
        assert!(line.contains("+2 more"), "{line}");
        assert!(
            line.contains("3 relocation(s), 2 TLS callback(s)"),
            "{line}"
        );
        assert!(line.contains("not loadable: 32-bit"), "{line}");
    }
}
