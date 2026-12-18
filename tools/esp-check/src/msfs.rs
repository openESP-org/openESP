//! esp-check --msfs: inventory MSFS Community packages.

use crate::report::Report;
use esp_formats::msfs;
use std::path::Path;

pub fn check(report: &mut Report, path: &Path) {
    report.line("", &format!("msfs: {}", path.display()));
    let roots = match msfs::discover(path) {
        Ok(roots) => roots,
        Err(e) => {
            report.failure("  ", &e.to_string());
            return;
        }
    };
    let mut vfs = msfs::Vfs::default();
    for root in &roots {
        match msfs::load_package(root) {
            Ok(package) => vfs.mount(package),
            Err(e) => report.failure("  ", &e.to_string()),
        }
    }
    for package in vfs.packages() {
        let inv = msfs::inventory(package);
        report.line(
            "  ",
            &format!(
                "package: {} ({}) by {} version {}",
                inv.manifest.title,
                if inv.manifest.content_type.is_empty() {
                    "unknown type"
                } else {
                    &inv.manifest.content_type
                },
                inv.manifest.creator,
                inv.manifest.package_version
            ),
        );
        report.line(
            "    ",
            &format!(
                "layout {} entries, {} present, {} missing, {} bytes",
                inv.layout_entries,
                inv.files_present,
                inv.files_missing.len(),
                inv.total_bytes
            ),
        );
        for missing in inv.files_missing.iter().take(10) {
            report.warning("    ", &format!("missing {missing}"));
        }
        let counts: Vec<String> = inv
            .counts
            .iter()
            .map(|(kind, count)| format!("{kind}={count}"))
            .collect();
        report.line("    ", &format!("files: {}", counts.join(" ")));
        if !inv.gltf_models.is_empty() {
            report.line(
                "    ",
                &format!(
                    "glTF: {} models, {} triangles, {} animations",
                    inv.gltf_models.len(),
                    inv.gltf_triangles,
                    inv.gltf_animations
                ),
            );
        }
        for error in &inv.gltf_errors {
            report.warning("    ", &format!("glTF {error}"));
        }
        if inv.ktx2_textures > 0 {
            report.line(
                "    ",
                &format!(
                    "KTX2: {} textures, {} Basis (transcode required, not decoded yet)",
                    inv.ktx2_textures, inv.ktx2_basis
                ),
            );
        }
        for error in &inv.ktx2_errors {
            report.warning("    ", &format!("KTX2 {error}"));
        }
        if inv.bgl_files > 0 {
            let sections: Vec<String> = inv
                .bgl_sections
                .iter()
                .map(|(kind, count)| {
                    format!("{kind:#x} {} x{count}", msfs::bgl_section_name(*kind))
                })
                .collect();
            report.line(
                "    ",
                &format!(
                    "BGL: {} files, {} airport sections, {} placement sections [{}]",
                    inv.bgl_files,
                    inv.bgl_airports,
                    inv.bgl_placements,
                    sections.join(", ")
                ),
            );
        }
        for error in &inv.bgl_errors {
            report.warning("    ", &format!("BGL {error}"));
        }
        if inv.behavior.files > 0 {
            report.line(
                "    ",
                &format!(
                    "behavior XML: {} files, {} components, {} animations, {} visibility, {} mouse rects, {} SimVar refs, {} L var refs",
                    inv.behavior.files,
                    inv.behavior.components,
                    inv.behavior.animations,
                    inv.behavior.visibility,
                    inv.behavior.mouse_rects,
                    inv.behavior.simvar_refs,
                    inv.behavior.lvar_refs
                ),
            );
        }
        if !inv.modular_layers.is_empty() {
            report.line(
                "    ",
                &format!("modular layers: {}", inv.modular_layers.join(", ")),
            );
        }
        if inv.html_gauges > 0 || inv.js_instruments > 0 {
            report.line(
                "    ",
                &format!(
                    "instruments: {} htmlgauge entries, {} JS/HTML files (QuickJS host: simple instruments light, Avionics Framework dark)",
                    inv.html_gauges, inv.js_instruments
                ),
            );
        }
        if !inv.wasm_modules.is_empty() {
            report.line(
                "    ",
                &format!(
                    "WASM: {} modules, {} valid headers (wasmtime host in esp-instruments, see INSTRUMENTS.md)",
                    inv.wasm_modules.len(),
                    inv.wasm_valid
                ),
            );
        }
        if inv.wwise_banks > 0 {
            report.line(
                "    ",
                &format!(
                    "Wwise: {} banks (unreadable, loose-wav placeholder mapping only)",
                    inv.wwise_banks
                ),
            );
        }
        for encrypted in &inv.encrypted_files {
            report.warning(
                "    ",
                &format!("encrypted, unreadable, not decrypted: {encrypted}"),
            );
        }
        report.line(
            "    ",
            "matrix: package/VFS ok, glTF ok, KTX2 part, BGL part, cfg ok, behavior part, WASM part, JS part, Wwise placeholder",
        );
    }
    if !vfs.overrides.is_empty() {
        report.line(
            "  ",
            &format!(
                "vfs: {} overridden paths, last mounted package wins",
                vfs.overrides.len()
            ),
        );
    }
}
