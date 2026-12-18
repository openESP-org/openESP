//! MSFS 2020/2024 Community package support: discovery, inventory,
//! VFS mount order, modular config merge, behavior XML inventory and
//! KTX2 header parsing.
//!
//! Scope is unencrypted user installed packages read at runtime from
//! the user's own folders. Marketplace .fsarchive files are reported
//! as unreadable and never decrypted. No MSFS assets are bundled.

use crate::{bgl, cfg, gltf};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

fn message(text: impl Into<String>) -> Error {
    Error::Message(text.into())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub title: String,
    pub creator: String,
    pub manufacturer: String,
    pub content_type: String,
    pub package_version: String,
    pub minimum_game_version: String,
    pub builder: String,
    pub total_package_size: u64,
    pub dependencies: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutEntry {
    pub path: String,
    pub size: u64,
    pub date: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub manifest: Manifest,
    pub layout_entries: usize,
    pub files_present: usize,
    pub files_missing: Vec<String>,
    pub total_bytes: u64,
    pub counts: BTreeMap<String, usize>,
    pub encrypted_files: Vec<String>,
    pub gltf_models: Vec<String>,
    pub gltf_triangles: usize,
    pub gltf_animations: usize,
    pub gltf_errors: Vec<String>,
    pub ktx2_textures: usize,
    pub ktx2_basis: usize,
    pub ktx2_errors: Vec<String>,
    pub bgl_files: usize,
    pub bgl_sections: BTreeMap<u32, usize>,
    pub bgl_airports: usize,
    pub bgl_placements: usize,
    pub bgl_errors: Vec<String>,
    pub behavior: BehaviorInventory,
    pub html_gauges: usize,
    pub wasm_modules: Vec<String>,
    pub wasm_valid: usize,
    pub js_instruments: usize,
    pub wwise_banks: usize,
    pub cfg_files: Vec<String>,
    pub modular_layers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BehaviorInventory {
    pub files: usize,
    pub components: usize,
    pub animations: usize,
    pub visibility: usize,
    pub mouse_rects: usize,
    pub input_events: usize,
    pub simvar_refs: usize,
    pub lvar_refs: usize,
}

#[derive(Clone, Debug)]
pub struct Package {
    pub root: PathBuf,
    pub manifest: Manifest,
    pub layout: Vec<LayoutEntry>,
}

fn read_json(path: &Path) -> Result<Value, Error> {
    let bytes = std::fs::read(path)?;
    // Some packages carry a UTF-8 BOM.
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    serde_json::from_slice(bytes)
        .map_err(|e| message(format!("{}: invalid JSON: {e}", path.display())))
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

pub fn parse_manifest(value: &Value) -> Manifest {
    let dependencies = value
        .get("dependencies")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .or_else(|| item.get("name").and_then(Value::as_str).map(str::to_owned))
                })
                .collect()
        })
        .unwrap_or_default();
    Manifest {
        title: text(value, "title"),
        creator: text(value, "creator"),
        manufacturer: text(value, "manufacturer"),
        content_type: text(value, "content_type"),
        package_version: text(value, "package_version"),
        minimum_game_version: text(value, "minimum_game_version"),
        builder: text(value, "builder"),
        total_package_size: value
            .get("total_package_size")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0),
        dependencies,
    }
}

pub fn parse_layout(value: &Value) -> Vec<LayoutEntry> {
    value
        .get("content")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(LayoutEntry {
                        path: item.get("path")?.as_str()?.replace('\\', "/"),
                        size: item.get("size").and_then(Value::as_u64).unwrap_or(0),
                        date: item.get("date").and_then(Value::as_u64).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn is_package(path: &Path) -> bool {
    path.join("manifest.json").is_file() && path.join("layout.json").is_file()
}

pub fn load_package(root: &Path) -> Result<Package, Error> {
    if !is_package(root) {
        return Err(message(format!(
            "{} is not an MSFS package (manifest.json and layout.json required)",
            root.display()
        )));
    }
    Ok(Package {
        root: root.to_path_buf(),
        manifest: parse_manifest(&read_json(&root.join("manifest.json"))?),
        layout: parse_layout(&read_json(&root.join("layout.json"))?),
    })
}

/// InstalledPackagesPath from a UserCfg.opt file, if present.
pub fn installed_packages_path(user_cfg: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(user_cfg).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("InstalledPackagesPath") {
            let value = rest.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(PathBuf::from(value.replace('\\', "/")));
            }
        }
    }
    None
}

fn packages_in(folder: &Path, out: &mut Vec<PathBuf>) {
    if is_package(folder) {
        out.push(folder.to_path_buf());
        return;
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    children.sort();
    for child in children {
        if is_package(&child) {
            out.push(child);
        }
    }
}

/// Resolve a user supplied path to package folders. Accepts a package
/// folder, a Community folder, an installed packages root holding
/// Community and Community2024, or a UserCfg.opt file.
pub fn discover(path: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut out = Vec::new();
    if path.is_file() {
        let root = installed_packages_path(path)
            .ok_or_else(|| message(format!("no InstalledPackagesPath in {}", path.display())))?;
        return discover(&root);
    }
    if is_package(path) {
        return Ok(vec![path.to_path_buf()]);
    }
    for name in ["Community2024", "Community"] {
        let folder = path.join(name);
        if folder.is_dir() {
            packages_in(&folder, &mut out);
        }
    }
    if out.is_empty() {
        // Maybe the path is itself a Community folder, or an install
        // root holding UserCfg.opt somewhere shallow.
        packages_in(path, &mut out);
    }
    if out.is_empty() {
        for candidate in [
            path.join("UserCfg.opt"),
            path.join("LocalCache/UserCfg.opt"),
        ] {
            if candidate.is_file()
                && let Some(root) = installed_packages_path(&candidate)
            {
                return discover(&root);
            }
        }
    }
    if out.is_empty() {
        return Err(message(format!(
            "no MSFS packages found at {} (expected a package, Community folder, or UserCfg.opt)",
            path.display()
        )));
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Virtual file system over mounted packages. Later mounts win,
/// matching MSFS override order. Paths compare case-insensitively
/// with forward slashes.
#[derive(Default)]
pub struct Vfs {
    mounts: Vec<Package>,
    index: BTreeMap<String, usize>,
    pub overrides: Vec<String>,
}

impl Vfs {
    pub fn mount(&mut self, package: Package) {
        let slot = self.mounts.len();
        for entry in &package.layout {
            let key = entry.path.to_ascii_lowercase();
            if self.index.insert(key.clone(), slot).is_some() {
                self.overrides.push(entry.path.clone());
            }
        }
        self.mounts.push(package);
    }

    pub fn packages(&self) -> &[Package] {
        &self.mounts
    }

    /// Resolve a VFS relative path to the winning package file.
    pub fn resolve(&self, relative: &str) -> Option<PathBuf> {
        let key = relative.replace('\\', "/").to_ascii_lowercase();
        let slot = *self.index.get(&key)?;
        let package = &self.mounts[slot];
        let entry = package
            .layout
            .iter()
            .find(|entry| entry.path.eq_ignore_ascii_case(&key))?;
        Some(package.root.join(&entry.path))
    }

    pub fn read(&self, relative: &str) -> Result<Vec<u8>, Error> {
        let path = self
            .resolve(relative)
            .ok_or_else(|| message(format!("{relative} not in VFS")))?;
        Ok(std::fs::read(path)?)
    }
}

fn classify(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    if lower.ends_with(".fsarchive") {
        return "encrypted";
    }
    match ext {
        "gltf" | "glb" => "model",
        "ktx2" | "dds" | "png" | "jpg" | "jpeg" => "texture",
        "bgl" => "scenery-bgl",
        "cfg" => "config",
        "xml" => "xml",
        "wasm" => "wasm",
        "js" | "html" | "css" => "instrument-js",
        "pck" => "wwise-bank",
        "wav" | "ogg" => "sound",
        "json" => "json",
        "bin" => "model-buffer",
        _ => "other",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ktx2Header {
    pub vk_format: u32,
    pub type_size: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub layers: u32,
    pub faces: u32,
    pub levels: u32,
    pub supercompression: u32,
}

impl Ktx2Header {
    pub fn is_basis(&self) -> bool {
        self.vk_format == 0
    }

    pub fn format_name(&self) -> &'static str {
        match self.vk_format {
            0 => "BasisLZ/ETC1S or UASTC (transcode required)",
            37 => "R8G8B8A8_SRGB",
            44 => "B8G8R8A8_SRGB",
            131 => "BC1_RGB_SRGB",
            133 => "BC2_SRGB",
            135 => "BC3_SRGB",
            139 => "BC5_UNORM",
            141 => "BC6H_UFLOAT",
            145 => "BC7_SRGB",
            _ => "other Vulkan format",
        }
    }
}

pub fn parse_ktx2_header(bytes: &[u8]) -> Result<Ktx2Header, Error> {
    const MAGIC: &[u8] = b"\xabKTX 20\xbb\r\n\x1a\n";
    if bytes.len() < 80 || &bytes[..12] != MAGIC {
        return Err(message("not a KTX2 file"));
    }
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    Ok(Ktx2Header {
        vk_format: word(12),
        type_size: word(16),
        width: word(20),
        height: word(24),
        depth: word(28),
        layers: word(32),
        faces: word(36),
        levels: word(40),
        supercompression: word(44),
    })
}

pub fn behavior_inventory(xml: &str) -> BehaviorInventory {
    let mut out = BehaviorInventory {
        files: 1,
        ..BehaviorInventory::default()
    };
    if let Ok(doc) = roxmltree::Document::parse(xml) {
        for node in doc.descendants().filter(|node| node.is_element()) {
            match node.tag_name().name() {
                "Component" => out.components += 1,
                "Animation" => out.animations += 1,
                "Visibility" => out.visibility += 1,
                "MouseRect" => out.mouse_rects += 1,
                "InputEvent" | "InputEvents" => out.input_events += 1,
                _ => {}
            }
        }
    }
    out.simvar_refs = xml.matches("(A:").count() + xml.matches("SimVar").count();
    out.lvar_refs = xml.matches("(L:").count();
    out
}

fn merge_behavior(total: &mut BehaviorInventory, one: BehaviorInventory) {
    total.files += one.files;
    total.components += one.components;
    total.animations += one.animations;
    total.visibility += one.visibility;
    total.mouse_rects += one.mouse_rects;
    total.input_events += one.input_events;
    total.simvar_refs += one.simvar_refs;
    total.lvar_refs += one.lvar_refs;
}

/// Inventory one package from its layout, reading headers and small
/// files only. Model and BGL parsing is best effort: failures are
/// recorded, never fatal to the inventory.
pub fn inventory(package: &Package) -> Inventory {
    let mut out = Inventory {
        manifest: package.manifest.clone(),
        layout_entries: package.layout.len(),
        ..Inventory::default()
    };
    for entry in &package.layout {
        *out.counts
            .entry(classify(&entry.path).to_owned())
            .or_default() += 1;
        let file = package.root.join(&entry.path);
        if !file.is_file() {
            out.files_missing.push(entry.path.clone());
            continue;
        }
        out.files_present += 1;
        out.total_bytes += entry.size;
        let lower = entry.path.to_ascii_lowercase();
        if lower.ends_with(".fsarchive") {
            out.encrypted_files.push(entry.path.clone());
            continue;
        }
        if lower.ends_with(".cfg") {
            out.cfg_files.push(entry.path.clone());
            if let Ok(text) = std::fs::read_to_string(&file) {
                out.html_gauges += text.to_ascii_lowercase().matches("htmlgauge").count();
            }
        }
        for layer in ["common", "attachments", "presets"] {
            if lower.contains(&format!("/{layer}/"))
                && !out.modular_layers.iter().any(|seen| seen == layer)
            {
                out.modular_layers.push(layer.to_owned());
            }
        }
        if lower.ends_with(".gltf") || lower.ends_with(".glb") {
            out.gltf_models.push(entry.path.clone());
            match std::fs::read(&file) {
                Ok(bytes) => {
                    let parent = file.parent().unwrap_or(&package.root).to_path_buf();
                    match gltf::parse(&bytes, &|uri| {
                        std::fs::read(parent.join(uri.replace('\\', "/")))
                            .map_err(|e| e.to_string())
                    }) {
                        Ok(model) => {
                            out.gltf_triangles += model.triangle_count();
                            out.gltf_animations += model.animations.len();
                        }
                        Err(e) => out.gltf_errors.push(format!("{}: {e}", entry.path)),
                    }
                }
                Err(e) => out.gltf_errors.push(format!("{}: {e}", entry.path)),
            }
        }
        if lower.ends_with(".ktx2") {
            out.ktx2_textures += 1;
            match std::fs::read(&file) {
                Ok(bytes) => match parse_ktx2_header(&bytes) {
                    Ok(header) => {
                        if header.is_basis() {
                            out.ktx2_basis += 1;
                        }
                    }
                    Err(e) => out.ktx2_errors.push(format!("{}: {e}", entry.path)),
                },
                Err(e) => out.ktx2_errors.push(format!("{}: {e}", entry.path)),
            }
        }
        if lower.ends_with(".bgl") {
            out.bgl_files += 1;
            match std::fs::read(&file) {
                Ok(bytes) => match bgl::Bgl::parse(&bytes) {
                    Ok(parsed) => {
                        for section in &parsed.sections {
                            *out.bgl_sections.entry(section.kind).or_default() += 1;
                            if section.kind == 3 {
                                out.bgl_airports += 1;
                            }
                            if section.kind == 0x25 {
                                out.bgl_placements += 1;
                            }
                        }
                    }
                    Err(e) => out.bgl_errors.push(format!("{}: {e}", entry.path)),
                },
                Err(e) => out.bgl_errors.push(format!("{}: {e}", entry.path)),
            }
        }
        if lower.ends_with(".xml")
            && (lower.contains("model") || lower.contains("behavior"))
            && let Ok(text) = std::fs::read_to_string(&file)
        {
            merge_behavior(&mut out.behavior, behavior_inventory(&text));
        }
        if lower.ends_with(".wasm") {
            out.wasm_modules.push(entry.path.clone());
            if let Ok(bytes) = std::fs::read(&file)
                && bytes.starts_with(b"\0asm")
            {
                out.wasm_valid += 1;
            }
        }
        if lower.ends_with(".js") || lower.ends_with(".html") {
            out.js_instruments += 1;
        }
        if lower.ends_with(".pck") {
            out.wwise_banks += 1;
        }
    }
    out
}

/// Merged modular aircraft config: common, then attachments, then
/// presets, later keys winning per section. Returns section to key
/// to value, all case-insensitive on section and key names.
pub fn merge_modular_cfg(
    layers: &[(&str, &str)],
) -> Result<BTreeMap<String, BTreeMap<String, String>>, Error> {
    let order = |name: &str| match name {
        "common" => 0,
        "attachments" => 1,
        "presets" => 2,
        _ => 3,
    };
    let mut sorted: Vec<(&str, &str)> = layers.to_vec();
    sorted.sort_by_key(|(name, _)| order(name));
    let mut merged: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (_, text) in sorted {
        let config = cfg::Config::parse(text).map_err(|e| message(format!("config parse: {e}")))?;
        for (section, properties) in config.sections.iter() {
            let Some(section) = section else { continue };
            let slot = merged.entry(section.to_ascii_lowercase()).or_default();
            for (key, value) in properties.iter() {
                slot.insert(key.to_ascii_lowercase(), value.to_owned());
            }
        }
    }
    Ok(merged)
}

/// Collect modular cfg layers for one aircraft folder inside a
/// package: config files under common, attachments and presets.
pub fn modular_cfg_layers(package: &Package, aircraft_prefix: &str) -> Vec<(String, String)> {
    let mut layers = Vec::new();
    for entry in &package.layout {
        let lower = entry.path.to_ascii_lowercase();
        if !lower.starts_with(&aircraft_prefix.to_ascii_lowercase()) || !lower.ends_with(".cfg") {
            continue;
        }
        for layer in ["common", "attachments", "presets"] {
            if lower.contains(&format!("/{layer}/"))
                && let Ok(text) = std::fs::read_to_string(package.root.join(&entry.path))
            {
                layers.push((layer.to_owned(), text));
            }
        }
    }
    layers
}

pub fn bgl_section_name(kind: u32) -> &'static str {
    match kind {
        3 => "airport",
        0x25 => "scenery placements",
        0x2b => "library objects",
        0x2e => "exclusions",
        0x65 | 0x67..=0x6a | 0x6c | 0x6e..=0x6f | 0x78..=0x83 | 0x8c..=0x98 => "terrain",
        _ => "other (MSFS extension or unknown)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn synthetic_package(root: &Path, title: &str, extra: &[(&str, &[u8])]) {
        fs::create_dir_all(root).unwrap();
        let mut content = Vec::new();
        for (path, bytes) in extra {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, bytes).unwrap();
            content.push(serde_json::json!({
                "path": path, "size": bytes.len(), "date": 133000000000000000u64
            }));
        }
        fs::write(
            root.join("manifest.json"),
            serde_json::json!({
                "title": title, "creator": "openESP tests",
                "content_type": "AIRCRAFT", "package_version": "1.0.0",
                "minimum_game_version": "1.0.0", "builder": "synthetic"
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            root.join("layout.json"),
            serde_json::json!({"content": content}).to_string(),
        )
        .unwrap();
    }

    fn ktx2(vk_format: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(b"\xabKTX 20\xbb\r\n\x1a\n");
        for word in [vk_format, 1, 64, 64, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0] {
            bytes.extend(word.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn inventories_synthetic_package_and_flags_encrypted() {
        let dir = std::env::temp_dir().join(format!("esp-msfs-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("Community2024/synthetic-aircraft");
        synthetic_package(
            &root,
            "Synthetic",
            &[
                (
                    "SimObjects/Airplanes/Synthetic/common/config/aircraft.cfg",
                    b"[GENERAL]\nCategory=airplane\n",
                ),
                (
                    "SimObjects/Airplanes/Synthetic/presets/config/aircraft.cfg",
                    b"[GENERAL]\nCategory=airplane\nicao_type_designator=SYN\n",
                ),
                (
                    "SimObjects/Airplanes/Synthetic/model/model.xml",
                    b"<ModelInfo><Component ID=\"gear\"><Animation name=\"gear\"/><Visibility><Parameter><Code>(A:GEAR POSITION:0,percent)</Code></Parameter></Visibility><MouseRect><CallbackCode>(L:gear, bool)</CallbackCode></MouseRect></Component></ModelInfo>",
                ),
                (
                    "SimObjects/Airplanes/Synthetic/panel/panel.cfg",
                    b"[VCockpit01]\ngauge00=htmlgauge, 0,0,1024,1024\n",
                ),
                ("modules/systems.wasm", b"\0asm\x01\0\0\0"),
                ("html_ui/Pages/VCockpit/Instruments/syn.js", b"// syn"),
                ("texture/paint.ktx2", &ktx2(0)),
                ("texture/detail.ktx2", &ktx2(145)),
                ("scenery/airport.bgl.fsarchive", b"encrypted"),
                ("sound/PC.PCK", b"AKPK"),
            ],
        );
        let packages = discover(&dir).unwrap();
        assert_eq!(packages.len(), 1);
        let package = load_package(&packages[0]).unwrap();
        let report = inventory(&package);
        assert_eq!(report.manifest.title, "Synthetic");
        assert_eq!(report.files_missing.len(), 0);
        assert_eq!(report.encrypted_files.len(), 1);
        assert_eq!(report.ktx2_textures, 2);
        assert_eq!(report.ktx2_basis, 1);
        assert_eq!(report.html_gauges, 1);
        assert_eq!(report.wasm_valid, 1);
        assert_eq!(report.js_instruments, 1);
        assert_eq!(report.wwise_banks, 1);
        assert_eq!(report.behavior.components, 1);
        assert_eq!(report.behavior.animations, 1);
        assert_eq!(report.behavior.simvar_refs, 1);
        assert!(report.modular_layers.contains(&"common".to_owned()));
        let layers = modular_cfg_layers(&package, "SimObjects/Airplanes/Synthetic");
        let merged = merge_modular_cfg(
            &layers
                .iter()
                .map(|(name, text)| (name.as_str(), text.as_str()))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(merged["general"]["icao_type_designator"], "SYN");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vfs_last_mount_wins() {
        let dir = std::env::temp_dir().join(format!("esp-msfs-vfs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        synthetic_package(
            &dir.join("a"),
            "A",
            &[("SimObjects/Airplanes/X/model.cfg", b"a")],
        );
        synthetic_package(
            &dir.join("b"),
            "B",
            &[("SimObjects/Airplanes/X/model.cfg", b"b")],
        );
        let mut vfs = Vfs::default();
        vfs.mount(load_package(&dir.join("a")).unwrap());
        vfs.mount(load_package(&dir.join("b")).unwrap());
        assert_eq!(vfs.read("simobjects/airplanes/x/model.cfg").unwrap(), b"b");
        assert_eq!(vfs.overrides.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_user_cfg_and_ktx2() {
        let dir = std::env::temp_dir().join(format!("esp-msfs-cfg-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("UserCfg.opt");
        fs::write(
            &cfg,
            "Version 66\nInstalledPackagesPath \"C:\\\\MSFS2024\\\\Packages\"\n",
        )
        .unwrap();
        assert_eq!(
            installed_packages_path(&cfg).unwrap(),
            PathBuf::from("C:/MSFS2024/Packages")
        );
        let header = parse_ktx2_header(&ktx2(145)).unwrap();
        assert_eq!(header.format_name(), "BC7_SRGB");
        assert!(!header.is_basis());
        let _ = fs::remove_dir_all(&dir);
    }
}
