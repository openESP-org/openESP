//! esp-assets owns aircraft, gauge and model loading.
use anyhow::{Context, Result, bail};
use esp_formats::{cfg, mdl};
use glam::{Mat4, Vec3};
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
};

pub mod animation;
pub mod behavior;
pub mod dll_gauge;
pub mod effects;
pub mod flight;
pub mod gauge;
pub mod msfs;
pub mod panel;
mod pbr;
pub mod sound;
pub mod texture;

/// One `[fltsim.N]` variant found by container title, as AI
/// traffic creation names it. The category is the SimObjects
/// folder the container sits in (`Airplanes`, `Rotorcraft`, ...),
/// or the parent folder name for a container passed directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerTitle {
    pub title: String,
    pub path: PathBuf,
    pub variant: u32,
    pub category: String,
}

/// An exterior model loaded on its own, for a dynamic object
/// that needs no panel, flight model or sound.
pub struct Exterior {
    pub title: String,
    pub model: Model,
    pub texture_directories: Vec<PathBuf>,
    /// Height of the model origin above its lowest geometry, so
    /// an object placed on the ground sits on its gear.
    pub ground_offset_m: f32,
}

/// Where an aircraft came from, so the app can find its panel,
/// sound and instrument programs after the model loads. For MSFS
/// packages container is the variation folder and base is the
/// base_container it overlays; both are the same folder for a
/// plain package, and for FSX/P3D all three are the aircraft root.
#[derive(Debug, Clone)]
pub struct AircraftPaths {
    pub package: PathBuf,
    pub container: PathBuf,
    pub base: PathBuf,
}

pub struct Aircraft {
    pub title: String,
    pub paths: Option<AircraftPaths>,
    pub flaps: Vec<cfg::aircraft::FlapSet>,
    pub electrical: cfg::electrical::Electrical,
    pub exterior: Model,
    pub interior: Option<Model>,
    pub panel: Option<panel::Panel>,
    pub panel_images: HashMap<String, gauge::PanelImage>,
    pub eyepoint: Option<Vec3>,
    pub texture_directories: Vec<PathBuf>,
    /// Height of the model origin above the ground in the parked
    /// pose, from contact points and static CG. None keeps the
    /// lowest-geometry placement.
    pub ground_offset_m: Option<f32>,
    pub static_pitch_deg: Option<f32>,
    /// Initial variables from the package apron state, applied
    /// before the first behavior update.
    pub initial_variables: Vec<(char, String, Option<String>, esp_script::Value)>,
}

pub struct Model {
    pub compat: ModelCompat,
    pub nodes: Vec<Node>,
    pub materials: Vec<Material>,
    pub lods: Vec<Lod>,
    pub animations: Vec<animation::Animation>,
    pub visibility: Vec<animation::Visibility>,
    pub mouse_rectangles: Vec<ModelMouseRectangle>,
    pub effects: Vec<ModelEffect>,
    pub updates: Vec<animation::Update>,
    pub input_events: Vec<animation::InputEvent>,
    /// Behavior constructs that degraded at load, for esp-check
    /// and one-time logging.
    pub behavior_diagnostics: Vec<String>,
}

/// What a model file uses that decides which simulator versions it
/// belongs to. Recorded at load so tools can report it without
/// re-reading the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelCompat {
    /// RIFF form: MDLX, PV20 or PV44. Zeroed for synthetic models.
    pub form: [u8; 4],
    pub pbr_materials: usize,
    /// A PBR material carries trailing data this loader drops, as
    /// Prepar3D v6 extra PBR options do.
    pub pbr_extra_data: bool,
    pub material3: bool,
    pub index32: bool,
    /// Section ids preserved by the parser but not consumed.
    pub unknown_sections: Vec<[u8; 4]>,
}

pub struct ModelEffect {
    pub node: usize,
    pub filename: String,
    pub parameters: String,
}

pub struct ModelMouseRectangle {
    pub flags: u32,
    pub key_event: Option<u32>,
    /// Node the rectangle is bound to, for behavior mouse areas.
    pub node: Option<usize>,
    /// RPN callbacks by mouse event name (LEFT_SINGLE,
    /// CLOCKWISE, CALLBACK, ...).
    pub callbacks: Vec<(String, String)>,
}

pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub transform: Mat4,
    pub animation: Option<usize>,
    pub visibility: Option<usize>,
    /// Extra visibility conditions, all of which must hold.
    /// Behavior XML can bind several conditions to one node.
    pub visibility_all: Vec<usize>,
}

pub struct Material {
    /// Authored material name, empty for MDL materials. MSFS
    /// panel textures are materials named after the VCockpit
    /// texture they display.
    pub name: String,
    pub source: mdl::material::Material,
    pub diffuse_texture: Option<String>,
    pub metallic_texture: Option<String>,
    pub normal_texture: Option<String>,
    pub emissive_texture: Option<String>,
    pub specular_texture: Option<String>,
    pub detail_texture: Option<String>,
    pub reflection_texture: Option<String>,
    pub fresnel_texture: Option<String>,
    pub pbr: Option<mdl::material::PbrMaterial>,
    /// MSFS drawOrderOffset for blended overlays; 0 elsewhere.
    pub draw_order: i32,
    pub cast_shadow: bool,
    pub normal_scale: f32,
    pub emissive_factor: [f32; 3],
    pub occlusion_strength: f32,
    pub blend_factors: Option<[f32; 5]>,
}

pub struct Lod {
    pub level: i32,
    pub meshes: Vec<Mesh>,
}

pub struct Mesh {
    pub vertices: Vec<mdl::geometry::Vertex>,
    pub tangents: Option<Vec<mdl::geometry::Tangent>>,
    pub colors: Option<Vec<[f32; 4]>>,
    pub indices: Vec<u32>,
    pub node: usize,
    /// Node whose animated transform positions this mesh, when it
    /// differs from the visibility node. Skinned MSFS meshes split
    /// by joint and follow the joint; visibility stays on `node`.
    pub transform_node: Option<usize>,
    pub material: usize,
    pub mouse_rectangle: i32,
    pub skin_weights: Option<Vec<mdl::geometry::SkinWeight>>,
    pub bones: Option<Vec<usize>>,
}

/// Directory listings cached across lookups. Resolving many textures
/// from one folder otherwise re-reads the whole directory per name.
/// Listings are a snapshot: files added after the first lookup in a
/// directory are not seen.
#[derive(Default)]
pub struct PathCache {
    listings: HashMap<PathBuf, Vec<(String, PathBuf)>>,
}

impl PathCache {
    fn listing(&mut self, directory: &Path) -> Result<&[(String, PathBuf)]> {
        if !self.listings.contains_key(directory) {
            let mut entries = Vec::new();
            for entry in std::fs::read_dir(directory)
                .with_context(|| format!("reading {}", directory.display()))?
            {
                let entry = entry?;
                entries.push((
                    entry.file_name().to_string_lossy().into_owned(),
                    entry.path(),
                ));
            }
            self.listings.insert(directory.to_path_buf(), entries);
        }
        Ok(&self.listings[directory])
    }
}

pub fn resolve_path(base: &Path, name: &str) -> Result<PathBuf> {
    resolve_path_with(base, name, &mut PathCache::default())
}

pub fn resolve_path_with(base: &Path, name: &str, cache: &mut PathCache) -> Result<PathBuf> {
    let normalized = name.replace('\\', "/");
    let mut path = base.to_path_buf();
    for component in Path::new(&normalized).components() {
        match component {
            Component::Normal(name) => {
                let wanted = name.to_string_lossy();
                let mut found = None;
                for (entry_name, entry_path) in cache.listing(&path)? {
                    if entry_name.eq_ignore_ascii_case(&wanted) {
                        if found.is_some() {
                            bail!("ambiguous path {} in {}", name.display(), path.display());
                        }
                        found = Some(entry_path.clone());
                    }
                }
                if found.is_none() {
                    found = short_name_match(cache.listing(&path)?, &wanted);
                }
                path = found
                    .with_context(|| format!("missing {} in {}", name.display(), path.display()))?;
            }
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => path.push(component.as_os_str()),
        }
    }
    Ok(path)
}

/// The DOS 8.3 alias Windows generates for a long name: uppercase,
/// spaces and extra dots dropped, other illegal characters become
/// underscores, stem truncated to six characters plus `~index`, and
/// the extension truncated to three. Names that already fit keep
/// their cleaned form. Models authored on Windows sometimes carry
/// only this alias (LOWK-H~1.DDS), so resolution matches it back to
/// the long name in the texture directory.
fn dos_short_alias(name: &str, index: usize) -> String {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension)),
        _ => (name, None),
    };
    let clean = |part: &str| {
        part.chars()
            .filter(|c| *c != ' ' && *c != '.')
            .map(|c| {
                let c = c.to_ascii_uppercase();
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '$' | '~') {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
    };
    let stem = clean(stem);
    let extension = extension.map(clean).filter(|ext| !ext.is_empty());
    let needs_alias = stem.len() > 8
        || extension.as_ref().is_some_and(|ext| ext.len() > 3)
        || stem
            != name
                .rsplit_once('.')
                .map_or(name, |(stem, _)| stem)
                .to_ascii_uppercase();
    let stem = if needs_alias {
        let suffix = format!("~{index}");
        let keep = 8usize.saturating_sub(suffix.len()).min(6);
        format!("{}{suffix}", &stem[..keep.min(stem.len())])
    } else {
        stem
    };
    match extension {
        Some(extension) => format!("{stem}.{}", &extension[..3.min(extension.len())]),
        None => stem,
    }
}

/// Checksum Windows embeds in a hashed 8.3 alias once four plain
/// aliases collide: the alias keeps the first two characters of
/// the long name, then four hex digits of this value, then `~1`
/// (CHRISTOPHERUS-TOR1_LM.dds becomes CHD843~1.DDS). The input is
/// the long name exactly as stored, case included, as UTF-16 code
/// units. Reverse engineered from RtlGenerate8dot3Name; the
/// constants are a pi-digit multiplier, a reciprocal for the
/// modulo, and the prime 1000000007.
fn short_name_checksum(name: &str) -> u16 {
    let mut checksum: u16 = 0;
    for unit in name.encode_utf16() {
        checksum = checksum.wrapping_mul(0x25).wrapping_add(unit);
    }
    let mut temp = (checksum as i32).wrapping_mul(314_159_269);
    if temp < 0 {
        temp = temp.wrapping_neg();
    }
    temp -= (((temp as i64 * 1_152_921_497) >> 60) as i32) * 1_000_000_007;
    let checksum = temp as u16;
    ((checksum & 0xf000) >> 12)
        | ((checksum & 0x0f00) >> 4)
        | ((checksum & 0x00f0) << 4)
        | ((checksum & 0x000f) << 12)
}

/// Match a wanted hashed 8.3 name such as CHD843~1.DDS against
/// directory entries by recomputing the checksum for each long
/// name. The tilde number only disambiguates identical hashes,
/// which sorted order approximates.
fn hashed_short_name_match(entries: &[(String, PathBuf)], wanted: &str) -> Option<PathBuf> {
    let (stem, extension) = wanted.rsplit_once('.').unwrap_or((wanted, ""));
    let (prefix, index) = stem.rsplit_once('~')?;
    let index: usize = index.parse().ok()?;
    if index == 0 || prefix.len() < 5 || prefix.len() > 6 {
        return None;
    }
    let (head, hash) = prefix.split_at(prefix.len() - 4);
    if !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut candidates: Vec<&(String, PathBuf)> = entries
        .iter()
        .filter(|(entry_name, _)| {
            entry_name
                .chars()
                .take(head.len())
                .collect::<String>()
                .to_ascii_uppercase()
                == head
                && format!("{:04X}", short_name_checksum(entry_name)) == hash
                && (extension.is_empty()
                    || entry_name
                        .rsplit_once('.')
                        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(extension)))
        })
        .collect();
    candidates.sort_by_key(|a| a.0.to_ascii_uppercase());
    candidates.get(index - 1).map(|(_, path)| path.clone())
}

/// Match a wanted 8.3 name such as LOWK-H~1.DDS against directory
/// entries. Candidates share the alias prefix and extension; the
/// tilde number picks among them in sorted order, which is the
/// order Windows assigns when files are created alphabetically and
/// is deterministic here either way. Hashed aliases from crowded
/// folders match by checksum instead.
fn short_name_match(entries: &[(String, PathBuf)], wanted: &str) -> Option<PathBuf> {
    if let Some(path) = hashed_short_name_match(entries, &wanted.to_ascii_uppercase()) {
        return Some(path);
    }
    let wanted = wanted.to_ascii_uppercase();
    let (stem, _) = wanted.rsplit_once('.').unwrap_or((&wanted, ""));
    let (prefix, index) = stem.rsplit_once('~')?;
    let index: usize = index.parse().ok()?;
    if prefix.is_empty() || prefix.len() > 6 || index == 0 {
        return None;
    }
    let mut candidates: Vec<&(String, PathBuf)> = entries
        .iter()
        .filter(|(entry_name, _)| {
            let alias = dos_short_alias(entry_name, 1);
            alias
                .rsplit_once('~')
                .is_some_and(|(alias_prefix, _)| alias_prefix == prefix)
                && wanted
                    .rsplit_once('.')
                    .is_none_or(|(_, ext)| alias.rsplit_once('.').map(|(_, e)| e) == Some(ext))
        })
        .collect();
    candidates.sort_by_key(|a| a.0.to_ascii_uppercase());
    let (entry_name, entry_path) = candidates.get(index - 1)?;
    let alias = dos_short_alias(entry_name, index);
    (alias == wanted
        || alias
            .rsplit_once('.')
            .map_or(alias.as_str(), |(stem, _)| stem)
            == wanted)
        .then(|| entry_path.clone())
}

/// Alternate file names for a material texture, in preference
/// order. Materials name BMP where the file is DDS and the other
/// way round, and Prepar3D v5/v6 packages may ship PNG where a
/// material names DDS or BMP (or name PNG directly, which resolves
/// exactly first). The historical BMP/DDS preference comes before
/// PNG so existing packages resolve as before.
fn texture_alternatives(name: &str) -> Vec<String> {
    let path = Path::new(name);
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    let alternatives: &[&str] = match extension.as_deref() {
        Some("bmp") => &["dds", "png"],
        Some("dds") => &["bmp", "png"],
        Some("png") => &["dds", "bmp"],
        None => &["dds", "bmp", "png"],
        _ => &[],
    };
    alternatives
        .iter()
        .map(|alternative| {
            path.with_extension(alternative)
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

/// Nearest sibling variant for a texture the package does not
/// ship. Scenery packages carry numbered variant sets (seasonal
/// or atlas pages such as ROOF_12.dds, LOGO1.dds) and lightmap
/// twins (FACADE8_LM.dds), and incomplete packages reference
/// members that are absent. The closest numbered sibling, or
/// the lightmap twin, reads far better than a flat fallback
/// colour, and the exact name always wins when present.
fn sibling_texture(base: &Path, name: &str) -> Option<PathBuf> {
    let normalized = name.replace('\\', "/");
    let (directory, file) = match normalized.rsplit_once('/') {
        Some((directory, file)) => (resolve_path(base, directory).ok()?, file.to_owned()),
        None => (base.to_path_buf(), normalized),
    };
    let (stem, _) = file.rsplit_once('.').unwrap_or((&file, ""));
    let entries: Vec<(String, PathBuf)> = std::fs::read_dir(&directory)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .filter(|(entry_name, path)| {
            path.is_file()
                && entry_name.rsplit_once('.').is_some_and(|(_, ext)| {
                    ["dds", "bmp", "png"]
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                })
        })
        .collect();
    // Numbered sibling: same stem with the last digit run changed
    // to the nearest shipped number, suffix such as _LM kept.
    let bytes = stem.as_bytes();
    if let Some(end) = bytes.iter().rposition(|b| b.is_ascii_digit()) {
        let mut start = end;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        if let Ok(wanted) = stem[start..=end].parse::<i64>() {
            let (prefix, suffix) = (&stem[..start], &stem[end + 1..]);
            let mut best: Option<(i64, PathBuf)> = None;
            for (entry_name, path) in &entries {
                let Some((entry_stem, _)) = entry_name.rsplit_once('.') else {
                    continue;
                };
                let Some(rest) = entry_stem.get(prefix.len()..).filter(|_| {
                    entry_stem
                        .get(..prefix.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
                }) else {
                    continue;
                };
                let digits: usize = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                if digits == 0 || !rest[digits..].eq_ignore_ascii_case(suffix) {
                    continue;
                }
                let Ok(number) = rest[..digits].parse::<i64>() else {
                    continue;
                };
                let distance = (number - wanted).abs();
                if best.as_ref().is_none_or(|(known, _)| distance < *known) {
                    best = Some((distance, path.clone()));
                }
            }
            if let Some((_, path)) = best {
                return Some(path);
            }
        }
    }
    // Lightmap twin, or the day texture for a missing lightmap.
    for candidate in [
        format!("{stem}_LM"),
        stem.strip_suffix("_LM")
            .or_else(|| stem.strip_suffix("_lm"))
            .unwrap_or(stem)
            .to_owned(),
    ] {
        if candidate.eq_ignore_ascii_case(stem) {
            continue;
        }
        if let Some((_, path)) = entries.iter().find(|(entry_name, _)| {
            entry_name
                .rsplit_once('.')
                .is_some_and(|(entry_stem, _)| entry_stem.eq_ignore_ascii_case(&candidate))
        }) {
            return Some(path.clone());
        }
    }
    None
}

fn resolve_texture_exact(base: &Path, name: &str) -> Result<PathBuf> {
    resolve_path(base, name).or_else(|original| {
        for alternative in texture_alternatives(name) {
            if let Ok(path) = resolve_path(base, &alternative) {
                return Ok(path);
            }
        }
        Err(original)
    })
}

/// Resolve a texture name, accepting alternate texture extensions
/// and, for textures a package does not ship, the nearest sibling
/// variant in the same folder.
pub fn resolve_texture(base: &Path, name: &str) -> Result<PathBuf> {
    resolve_texture_exact(base, name)
        .or_else(|original| sibling_texture(base, name).ok_or(original))
}

/// Resolve across texture roots in order. An exact texture in a
/// fallback folder beats a sibling variant in the primary folder,
/// so sibling substitution only runs after every root misses.
pub fn resolve_texture_in(roots: &[PathBuf], name: &str) -> Option<PathBuf> {
    roots
        .iter()
        .find_map(|root| resolve_texture_exact(root, name).ok())
        .or_else(|| roots.iter().find_map(|root| sibling_texture(root, name)))
}

/// FSX and Prepar3D SimObjects can use either aircraft.cfg or sim.cfg.
/// Prefer aircraft.cfg when a container supplies both.
pub fn aircraft_config_path(root: &Path) -> Result<PathBuf> {
    let mut aircraft = None;
    let mut sim = None;
    for entry in std::fs::read_dir(root).with_context(|| format!("reading {}", root.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let slot = if name.eq_ignore_ascii_case("aircraft.cfg") {
            &mut aircraft
        } else if name.eq_ignore_ascii_case("sim.cfg") {
            &mut sim
        } else {
            continue;
        };
        if entry.path().is_file() {
            anyhow::ensure!(slot.is_none(), "ambiguous {name} in {}", root.display());
            *slot = Some(entry.path());
        }
    }
    aircraft
        .or(sim)
        .with_context(|| format!("missing aircraft.cfg or sim.cfg in {}", root.display()))
}

fn config(path: &Path) -> Result<cfg::Config> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252)
        .with_context(|| format!("parsing {}", path.display()))
}

fn variant_directory(root: &Path, kind: &str, suffix: Option<&str>) -> Result<PathBuf> {
    let name = match suffix.filter(|s| !s.is_empty()) {
        Some(suffix) => format!("{kind}.{suffix}"),
        None => kind.into(),
    };
    resolve_path(root, &name)
}

/// Follow FSX/P3D container aliases, searching the current object category
/// before the simulator root, as described in the Prepar3D SDK.
fn resolve_container_alias(
    directory: &Path,
    filename: &str,
    simulator_root: Option<&Path>,
) -> Result<(PathBuf, cfg::Config)> {
    let mut directory = directory.to_path_buf();
    let mut visited = HashSet::new();
    loop {
        let canonical = directory
            .canonicalize()
            .with_context(|| format!("resolving {}", directory.display()))?;
        anyhow::ensure!(
            visited.insert(canonical),
            "cyclic {filename} alias at {}",
            directory.display()
        );
        anyhow::ensure!(visited.len() <= 64, "too many {filename} aliases");
        let path = resolve_path(&directory, filename)?;
        let data = config(&path)?;
        let Some(alias) = data.value("fltsim", "alias")? else {
            return Ok((directory, data));
        };
        let alias = alias.trim();
        anyhow::ensure!(!alias.is_empty(), "empty alias in {}", path.display());
        let category = directory
            .parent()
            .and_then(Path::parent)
            .context("aliasing directory has no object type directory")?;
        let target = std::iter::once(category)
            .chain(simulator_root)
            .filter_map(|base| resolve_path(base, alias).ok())
            .find(|target| target.is_dir() && resolve_path(target, filename).is_ok())
            .with_context(|| {
                format!(
                    "cannot resolve {filename} alias {alias:?} from {}",
                    path.display()
                )
            })?;
        directory = target;
    }
}

fn container_titles(path: &Path, category: &str) -> Vec<ContainerTitle> {
    let Ok(config_path) = aircraft_config_path(path) else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(&config_path) else {
        return Vec::new();
    };
    let Ok(config) = cfg::Config::from_bytes(&bytes, encoding_rs::WINDOWS_1252) else {
        return Vec::new();
    };
    let Ok(variants) = cfg::aircraft::configurations(&config) else {
        return Vec::new();
    };
    variants
        .into_iter()
        .filter_map(|variant| {
            let title = variant.title.map(str::trim).filter(|t| !t.is_empty())?;
            Some(ContainerTitle {
                title: title.to_owned(),
                path: path.to_path_buf(),
                variant: variant.index,
                category: category.to_owned(),
            })
        })
        .collect()
}

fn sorted_dirs(path: &Path) -> Vec<PathBuf> {
    let Ok(children) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = children
        .filter_map(|child| child.ok().map(|child| child.path()))
        .filter(|path| path.is_dir())
        .collect();
    paths.sort();
    paths
}

/// Every container title under `SimObjects` in an install root,
/// in category and folder order. Containers without a readable
/// config or a titled variant are skipped, as in the simulator's
/// own list. A root that is itself a container (it holds an
/// aircraft.cfg or sim.cfg) yields just its own titles.
pub fn discover_titles(root: &Path) -> Vec<ContainerTitle> {
    if aircraft_config_path(root).is_ok() {
        let category = root
            .parent()
            .and_then(Path::file_name)
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        return container_titles(root, &category);
    }
    let Ok(simobjects) = resolve_path(root, "SimObjects") else {
        return Vec::new();
    };
    let mut titles = Vec::new();
    for category_path in sorted_dirs(&simobjects) {
        let category = category_path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        for container in sorted_dirs(&category_path) {
            titles.extend(container_titles(&container, &category));
        }
    }
    titles
}

/// Resolve a container title across install roots, first match
/// wins. Matching is exact apart from case and surrounding
/// whitespace, as the simulator matches titles.
pub fn find_title(roots: &[PathBuf], title: &str) -> Option<ContainerTitle> {
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    roots.iter().find_map(|root| {
        discover_titles(root)
            .into_iter()
            .find(|found| found.title.eq_ignore_ascii_case(title))
    })
}

fn texture_directories(root: &Path, suffix: Option<&str>) -> Result<Vec<PathBuf>> {
    let texture_directory = variant_directory(root, "texture", suffix)?;
    let mut directories = vec![texture_directory.clone()];
    if let Ok(path) = resolve_path(&texture_directory, "texture.cfg") {
        for fallback in cfg::texture::fallbacks(&config(&path)?)? {
            // Missing installed-simulator resources stay unresolved until requested.
            if let Ok(path) = resolve_path(&texture_directory, fallback.path)
                && !directories.contains(&path)
            {
                directories.push(path);
            }
        }
    }
    Ok(directories)
}

impl Aircraft {
    pub fn load(root: &Path, variant: u32) -> Result<Self> {
        Self::load_with_root(root, variant, None)
    }

    pub fn load_with_root(root: &Path, variant: u32, fsx_root: Option<&Path>) -> Result<Self> {
        Self::load_with_options(root, variant, fsx_root, false)
    }

    /// execute_dll_gauges runs 64-bit .gau/.dll gauge code from
    /// the aircraft panel folder in process. Opt-in only.
    pub fn load_with_options(
        root: &Path,
        variant: u32,
        fsx_root: Option<&Path>,
        execute_dll_gauges: bool,
    ) -> Result<Self> {
        if msfs::is_msfs_aircraft(root) {
            return msfs::load_aircraft(root, variant);
        }
        let aircraft = config(&aircraft_config_path(root)?)?;
        let variants = cfg::aircraft::configurations(&aircraft)?;
        let variant = variants
            .iter()
            .find(|v| v.index == variant)
            .with_context(|| format!("aircraft variant {variant} is absent"))?;
        let directory = variant_directory(root, "model", variant.model)?;
        let (directory, models) = resolve_container_alias(&directory, "model.cfg", fsx_root)?;
        let models = cfg::model::Models::from_config(&models)?;
        let load = |name: &str| Model::load(&resolve_path(&directory, &format!("{name}.mdl"))?);
        let exterior = load(models.normal.context("model.cfg has no exterior model")?)?;
        let interior = models.interior.map(load).transpose()?;
        let panel = panel::Panel::load_with_root(root, variant.panel, fsx_root)?;
        let mut panel_images = HashMap::new();
        if let (Some(panel), Some(interior)) = (&panel, &interior) {
            for name in interior
                .materials
                .iter()
                .filter_map(|material| material.diffuse_texture.as_ref())
                .filter(|name| name.starts_with('$'))
            {
                let key = name.to_ascii_uppercase();
                if let std::collections::hash_map::Entry::Vacant(entry) = panel_images.entry(key) {
                    match gauge::load_panel_with(panel, name, execute_dll_gauges) {
                        Ok(Some(image)) => {
                            entry.insert(image);
                        }
                        Ok(None) => {}
                        Err(error) => eprintln!("panel {name}: {error:#}"),
                    }
                }
            }
        }
        let texture_directories = texture_directories(root, variant.texture)?;
        let reference = cfg::aircraft::ReferencePoints::from_config(&aircraft)?;
        let datum = reference.datum_feet.unwrap_or([0.0; 3]);
        let empty_cg = reference.empty_cg_feet.unwrap_or([0.0; 3]);
        let contacts = cfg::contact::ContactPoints::from_config(&aircraft).ok();
        let ground_offset_m = contacts
            .as_ref()
            .and_then(|contacts| contacts.static_cg_height_feet)
            .map(|height| height - (datum[2] + empty_cg[2]))
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| (value * 0.3048) as f32);
        let static_pitch_deg = contacts
            .as_ref()
            .and_then(|contacts| contacts.static_pitch_degrees)
            .map(|value| value as f32);
        let eyepoint = cfg::camera::Views::from_config(&aircraft)?
            .eyepoint_feet
            .map(|[longitudinal, lateral, vertical]| {
                Vec3::new(
                    (lateral + datum[1]) as f32,
                    (vertical + datum[2]) as f32,
                    (longitudinal + datum[0]) as f32,
                ) * 0.3048
            });
        Ok(Self {
            title: variant.title.unwrap_or("Aircraft").into(),
            paths: Some(AircraftPaths {
                package: root.to_path_buf(),
                container: root.to_path_buf(),
                base: root.to_path_buf(),
            }),
            flaps: cfg::aircraft::flaps(&aircraft)?,
            electrical: cfg::electrical::Electrical::from_config(&aircraft)?,
            exterior,
            interior,
            panel,
            panel_images,
            eyepoint,
            texture_directories,
            ground_offset_m,
            static_pitch_deg,
            initial_variables: Vec::new(),
        })
    }

    /// Load only the exterior model and its textures. Fails when
    /// the variant, model file or geometry is missing, so a
    /// caller creating a dynamic object can fail honestly
    /// instead of placing an invisible one. A missing texture
    /// folder is not fatal: the model still renders, untextured
    /// where its materials name textures.
    pub fn load_exterior(root: &Path, variant: u32, fsx_root: Option<&Path>) -> Result<Exterior> {
        if msfs::is_msfs_aircraft(root) {
            let aircraft = msfs::load_aircraft(root, variant)?;
            return Ok(Exterior {
                title: aircraft.title,
                model: aircraft.exterior,
                texture_directories: aircraft.texture_directories,
                ground_offset_m: aircraft.ground_offset_m.unwrap_or(0.0),
            });
        }
        let aircraft = config(&aircraft_config_path(root)?)?;
        let variants = cfg::aircraft::configurations(&aircraft)?;
        let variant = variants
            .iter()
            .find(|v| v.index == variant)
            .with_context(|| format!("aircraft variant {variant} is absent"))?;
        let directory = variant_directory(root, "model", variant.model)?;
        let (directory, models) = resolve_container_alias(&directory, "model.cfg", fsx_root)?;
        let models = cfg::model::Models::from_config(&models)?;
        let name = models.normal.context("model.cfg has no exterior model")?;
        let model = Model::load(&resolve_path(&directory, &format!("{name}.mdl"))?)?;
        let transforms = model.transforms()?;
        let lod = model.lods.first().context("model has no LODs")?;
        anyhow::ensure!(
            lod.meshes.iter().any(|mesh| !mesh.indices.is_empty()),
            "model has no geometry"
        );
        let mut lowest = f32::INFINITY;
        for mesh in &lod.meshes {
            for vertex in &mesh.vertices {
                let point =
                    transforms[mesh.node].transform_point3(Vec3::from_array(vertex.position));
                lowest = lowest.min(point.y);
            }
        }
        anyhow::ensure!(lowest.is_finite(), "model has no finite geometry bounds");
        Ok(Exterior {
            title: variant.title.unwrap_or("Aircraft").into(),
            model,
            texture_directories: texture_directories(root, variant.texture).unwrap_or_default(),
            ground_offset_m: -lowest,
        })
    }

    pub fn texture_path(&self, name: &str) -> Result<Option<PathBuf>> {
        self.texture_path_with(name, &mut PathCache::default())
    }

    pub fn texture_path_with(&self, name: &str, cache: &mut PathCache) -> Result<Option<PathBuf>> {
        if name.starts_with('$') {
            return Ok(None);
        }
        for directory in &self.texture_directories {
            if let Ok(path) = resolve_path_with(directory, name, cache) {
                return Ok(Some(path));
            }
            for alternative in texture_alternatives(name) {
                if let Ok(path) = resolve_path_with(directory, &alternative, cache) {
                    return Ok(Some(path));
                }
            }
        }
        bail!("missing aircraft texture {name}")
    }
}

impl Model {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Self::from_bytes(&bytes).with_context(|| format!("loading {}", path.display()))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let decoded = mdl::Model::parse(bytes)?.decode()?;
        let form = decoded.form;
        let mut unknown_sections: Vec<[u8; 4]> = Vec::new();
        for chunk in &decoded.unknown {
            if !unknown_sections.contains(&chunk.id) {
                unknown_sections.push(chunk.id);
            }
        }
        let data = decoded.exterior.context("model has no MDLD data")?;
        for id in data.unknown_sections() {
            if !unknown_sections.contains(&id) {
                unknown_sections.push(id);
            }
        }
        if let Some(shadow) = &decoded.shadow {
            for id in shadow.unknown_sections() {
                if !unknown_sections.contains(&id) {
                    unknown_sections.push(id);
                }
            }
        }
        let compat = ModelCompat {
            form,
            pbr_materials: data.pbr_materials.len(),
            pbr_extra_data: data.pbr_materials.iter().any(|m| m.extra_nonzero()),
            material3: data.material3,
            index32: data.index32,
            unknown_sections,
        };
        let parents = mdl::scene::parents(&data.nodes)?;
        let animations = animation::animations(&data)?;
        let visibility = animation::visibility(&data)?;
        let mouse_rectangles = data
            .mouse_rectangles
            .iter()
            .map(|rectangle| ModelMouseRectangle {
                flags: rectangle.header.flags,
                key_event: rectangle.key_event(),
                node: None,
                callbacks: Vec::new(),
            })
            .collect::<Vec<_>>();
        let effects = data
            .attached_objects
            .iter()
            .filter_map(|object| {
                let definition = object.definition.as_ref()?;
                let mdl::attachment::ObjectValue::Effect {
                    filename,
                    parameters,
                } = &definition.value
                else {
                    return None;
                };
                let point = data
                    .attachpoints
                    .iter()
                    .find(|point| point.name.eq_ignore_ascii_case(definition.attachpoint))?;
                let node = usize::try_from(point.scene_node)
                    .ok()
                    .filter(|node| *node < data.nodes.len())?;
                Some(ModelEffect {
                    node,
                    filename: String::from_utf8_lossy(filename).into_owned(),
                    parameters: String::from_utf8_lossy(parameters).into_owned(),
                })
            })
            .collect();
        let track_ids = animations
            .iter()
            .flat_map(|a| &a.tracks)
            .map(|t| t.id as usize)
            .collect::<HashSet<_>>();
        let links = |entries: &[i16], available: &HashSet<usize>| -> Result<Vec<Option<usize>>> {
            if entries.is_empty() {
                return Ok(vec![None; data.nodes.len()]);
            }
            anyhow::ensure!(
                entries.len() == data.nodes.len(),
                "node linkage count mismatch"
            );
            entries
                .iter()
                .map(|&entry| match entry {
                    -1 => Ok(None),
                    entry if entry >= 0 && available.contains(&(entry as usize)) => {
                        Ok(Some(entry as usize))
                    }
                    _ => bail!("invalid node linkage {entry}"),
                })
                .collect()
        };
        let animation_links = links(&data.animation_links, &track_ids)?;
        let visibility_links = links(&data.visibility_links, &(0..visibility.len()).collect())?;
        let nodes = parents
            .into_iter()
            .enumerate()
            .map(|(i, parent)| {
                let transform = Mat4::from_cols_array(data.node_transform(i as i32)?);
                if !transform.is_finite() || transform.determinant().abs() < 1e-12 {
                    bail!("invalid node transform {i}");
                }
                Ok(Node {
                    name: String::new(),
                    parent,
                    transform,
                    animation: animation_links[i],
                    visibility: visibility_links[i],
                    visibility_all: vec![],
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut materials = data
            .materials
            .iter()
            .map(|material| {
                let maps = material.texture_maps(&data.textures)?;
                Ok(Material {
                    name: String::new(),
                    source: material.clone(),
                    diffuse_texture: maps
                        .diffuse
                        .map(|name| std::str::from_utf8(name).map(str::to_owned))
                        .transpose()?,
                    metallic_texture: None,
                    normal_texture: maps
                        .bump
                        .map(|name| std::str::from_utf8(name).map(str::to_owned))
                        .transpose()?,
                    emissive_texture: maps
                        .emissive
                        .map(|name| std::str::from_utf8(name).map(str::to_owned))
                        .transpose()?,
                    specular_texture: maps
                        .specular
                        .map(|name| std::str::from_utf8(name).map(str::to_owned))
                        .transpose()?,
                    detail_texture: maps
                        .detail
                        .map(|name| std::str::from_utf8(name).map(str::to_owned))
                        .transpose()?,
                    reflection_texture: maps
                        .reflection
                        .map(|name| std::str::from_utf8(name).map(str::to_owned))
                        .transpose()?,
                    fresnel_texture: maps
                        .fresnel
                        .map(|name| std::str::from_utf8(name).map(str::to_owned))
                        .transpose()?,
                    pbr: None,
                    draw_order: 0,
                    cast_shadow: true,
                    normal_scale: 1.0,
                    emissive_factor: [0.0; 3],
                    occlusion_strength: 1.0,
                    blend_factors: None,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        for material in &data.pbr_materials {
            materials.push(pbr::load(material, &data.textures)?);
        }
        let mut lods = Vec::new();
        // Parts sharing a vertex buffer share its bone map. Rebuilding
        // it per part revalidates every skin weight in the buffer.
        let mut bone_cache: HashMap<i32, Option<Vec<usize>>> = HashMap::new();
        for lod in &data.lods {
            let mut meshes = Vec::new();
            for part in &lod.parts {
                if part.primitive_type != 1 {
                    bail!("unsupported mesh primitive {}", part.primitive_type);
                }
                let geometry = data.part_geometry(part)?;
                anyhow::ensure!(
                    part.mouse_rectangle == -1
                        || usize::try_from(part.mouse_rectangle)
                            .ok()
                            .is_some_and(|index| index < mouse_rectangles.len()),
                    "invalid mouse rectangle reference {}",
                    part.mouse_rectangle
                );
                if !geometry.indices.len().is_multiple_of(3) {
                    bail!("incomplete triangle list");
                }
                if geometry.vertices.iter().any(|v| {
                    v.position
                        .iter()
                        .chain(&v.normal)
                        .chain(&v.uv)
                        .any(|v| !v.is_finite())
                }) {
                    bail!("non-finite vertex");
                }
                meshes.push(Mesh {
                    vertices: geometry.vertices.to_vec(),
                    tangents: geometry.tangents.map(<[_]>::to_vec),
                    colors: None,
                    indices: geometry.indices.to_vec(),
                    node: part.scene_node as usize,
                    transform_node: None,
                    material: part.material as usize,
                    mouse_rectangle: part.mouse_rectangle,
                    skin_weights: geometry.skin_weights.map(<[_]>::to_vec),
                    bones: match bone_cache.get(&part.vertex_buffer) {
                        Some(bones) => bones.clone(),
                        None => {
                            let bones = data.bone_nodes(part.vertex_buffer)?;
                            bone_cache.insert(part.vertex_buffer, bones.clone());
                            bones
                        }
                    },
                });
            }
            lods.push(Lod {
                level: lod.level,
                meshes,
            });
        }
        lods.sort_by_key(|lod| std::cmp::Reverse(lod.level));
        Ok(Self {
            compat,
            nodes,
            materials,
            lods,
            animations,
            visibility,
            mouse_rectangles,
            effects,
            updates: Vec::new(),
            input_events: Vec::new(),
            behavior_diagnostics: Vec::new(),
        })
    }

    pub fn transforms(&self) -> Result<Vec<Mat4>> {
        let mut result = vec![Mat4::IDENTITY; self.nodes.len()];
        let mut ready = vec![false; self.nodes.len()];
        let mut chain = Vec::new();
        for index in 0..self.nodes.len() {
            let mut current = Some(index);
            while let Some(i) = current {
                let node = self.nodes.get(i).context("invalid parent node")?;
                if ready[i] {
                    break;
                }
                if chain.len() >= self.nodes.len() {
                    bail!("cyclic node hierarchy");
                }
                chain.push(i);
                current = node.parent;
            }
            while let Some(i) = chain.pop() {
                result[i] = self.nodes[i].parent.map_or(Mat4::IDENTITY, |p| result[p])
                    * self.nodes[i].transform;
                ready[i] = true;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_alternate_texture_extensions_case_insensitively() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("sign.dds"), []).unwrap();
        std::fs::write(temp.path().join("water.bmp"), []).unwrap();
        std::fs::write(temp.path().join("panel.png"), []).unwrap();
        assert!(resolve_texture(temp.path(), "SIGN.BMP").unwrap().is_file());
        assert!(resolve_texture(temp.path(), "WATER.DDS").unwrap().is_file());
        // PNG names resolve exactly, and fall back to DDS/BMP;
        // DDS/BMP names fall back to a shipped PNG.
        assert_eq!(
            resolve_texture(temp.path(), "PANEL.PNG").unwrap(),
            temp.path().join("panel.png")
        );
        assert_eq!(
            resolve_texture(temp.path(), "panel.dds").unwrap(),
            temp.path().join("panel.png")
        );
        assert_eq!(
            resolve_texture(temp.path(), "sign.png").unwrap(),
            temp.path().join("sign.dds")
        );
        assert!(resolve_texture(temp.path(), "missing.png").is_err());
    }

    #[test]
    fn resolves_dos_short_texture_names() {
        assert_eq!(dos_short_alias("LOWK-HANGER1.dds", 1), "LOWK-H~1.DDS");
        assert_eq!(
            dos_short_alias("Flughafen Bus Seite.bmp", 2),
            "FLUGHA~2.BMP"
        );
        assert_eq!(dos_short_alias("a.testing.file.jpeg", 1), "ATESTI~1.JPE");
        assert_eq!(dos_short_alias("sign.dds", 1), "SIGN.DDS");
        let temp = tempfile::tempdir().unwrap();
        for name in [
            "LOWK-HANGER1.dds",
            "LOWK-HANGER3-SEITE.dds",
            "LOWK-HAUPTGEBAEUDE.dds",
            "Flughafenbus-LOWK-Seite1.dds",
            "sign.dds",
        ] {
            std::fs::write(temp.path().join(name), []).unwrap();
        }
        // Sorted candidates: HANGER1, HANGER3-SEITE, HAUPTGEBAEUDE.
        assert_eq!(
            resolve_texture(temp.path(), "LOWK-H~1.DDS").unwrap(),
            temp.path().join("LOWK-HANGER1.dds")
        );
        assert_eq!(
            resolve_path(temp.path(), "lowk-h~2.dds").unwrap(),
            temp.path().join("LOWK-HANGER3-SEITE.dds")
        );
        assert_eq!(
            resolve_texture(temp.path(), "FLUGHA~1.DDS").unwrap(),
            temp.path().join("Flughafenbus-LOWK-Seite1.dds")
        );
        assert!(resolve_path(temp.path(), "LOWK-H~9.DDS").is_err());
        assert!(resolve_path(temp.path(), "SIGN~1.DDS").is_err());
        assert!(resolve_path(temp.path(), "MISSING~1.DDS").is_err());
    }

    #[test]
    fn resolves_hashed_dos_short_texture_names() {
        // Crowded texture folders push Windows past ~4 into hashed
        // aliases; models authored there carry only the hash form.
        assert_eq!(short_name_checksum("a.txt3"), 0xee90);
        assert_eq!(short_name_checksum("CHRISTOPHERUS-TOR1_LM.dds"), 0xd843);
        let temp = tempfile::tempdir().unwrap();
        for name in [
            "CHRISTOPHERUS-TOR1_LM.dds",
            "CHRISTOPHERUS-TOR2_LM.dds",
            "FOLLOW-ME-SEITE1_LM.dds",
        ] {
            std::fs::write(temp.path().join(name), []).unwrap();
        }
        assert_eq!(
            resolve_texture(temp.path(), "CHD843~1.DDS").unwrap(),
            temp.path().join("CHRISTOPHERUS-TOR1_LM.dds")
        );
        assert_eq!(
            resolve_texture(temp.path(), "FO1F09~1.DDS").unwrap(),
            temp.path().join("FOLLOW-ME-SEITE1_LM.dds")
        );
        assert!(resolve_path(temp.path(), "CH0000~1.DDS").is_err());
    }

    #[test]
    fn resolves_nearest_sibling_for_missing_texture_variants() {
        let temp = tempfile::tempdir().unwrap();
        for name in [
            "LOWK-TOWER-LOGO1.dds",
            "LOWK-TOWER-LOGO2_LM.dds",
            "ROOF_256X512_12.dds",
            "ROOF_256X512_15.dds",
            "FACADE8_LM.dds",
            "GRAS5_1.dds",
        ] {
            std::fs::write(temp.path().join(name), []).unwrap();
        }
        // Numbered sibling beats the lightmap twin of the missing
        // member; nearest number wins for atlas pages.
        assert_eq!(
            resolve_texture(temp.path(), "LOWK-TOWER-LOGO2.DDS").unwrap(),
            temp.path().join("LOWK-TOWER-LOGO1.dds")
        );
        assert_eq!(
            resolve_texture(temp.path(), "ROOF_256X512_13.DDS").unwrap(),
            temp.path().join("ROOF_256X512_12.dds")
        );
        assert_eq!(
            resolve_texture(temp.path(), "GRAS5_0.DDS").unwrap(),
            temp.path().join("GRAS5_1.dds")
        );
        assert_eq!(
            resolve_texture(temp.path(), "FACADE8.DDS").unwrap(),
            temp.path().join("FACADE8_LM.dds")
        );
        assert!(resolve_texture(temp.path(), "ABSENT.DDS").is_err());
    }

    #[test]
    fn resolves_windows_paths_case_insensitively() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("Texture")).unwrap();
        std::fs::write(temp.path().join("Texture/Test.DDS"), []).unwrap();
        assert!(
            resolve_path(temp.path(), "texture\\TEST.dds")
                .unwrap()
                .is_file()
        );
        assert!(resolve_path(temp.path(), "texture\\missing.dds").is_err());
    }

    #[test]
    fn cached_resolution_matches_uncached_and_snapshots_listings() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("Texture")).unwrap();
        std::fs::write(temp.path().join("Texture/a.dds"), []).unwrap();
        std::fs::write(temp.path().join("Texture/b.dds"), []).unwrap();
        let mut cache = PathCache::default();
        for name in ["texture\\A.DDS", "texture\\b.dds"] {
            assert_eq!(
                resolve_path_with(temp.path(), name, &mut cache).unwrap(),
                resolve_path(temp.path(), name).unwrap()
            );
        }
        assert!(resolve_path_with(temp.path(), "texture\\missing.dds", &mut cache).is_err());
        // A file added after the listing was cached is not seen until
        // a fresh cache is used.
        std::fs::write(temp.path().join("Texture/c.dds"), []).unwrap();
        assert!(resolve_path_with(temp.path(), "texture\\c.dds", &mut cache).is_err());
        assert!(resolve_path(temp.path(), "texture\\c.dds").is_ok());
    }

    #[test]
    fn resolves_model_aliases_across_objects_and_simulator_root() {
        let temp = tempfile::tempdir().unwrap();
        let category = temp.path().join("SimObjects/Airplanes");
        let source = category.join("Source/model");
        let local = category.join("Shared/model");
        let remote = temp.path().join("Other/Shared/model");
        for path in [&source, &local, &remote] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(source.join("model.cfg"), "[fltsim]\nalias=shared\\MODEL").unwrap();
        std::fs::write(local.join("model.cfg"), "[models]\nnormal=local").unwrap();
        std::fs::write(remote.join("model.cfg"), "[models]\nnormal=remote").unwrap();
        let (path, cfg) = resolve_container_alias(&source, "model.cfg", Some(temp.path())).unwrap();
        assert_eq!(path, local);
        assert_eq!(cfg.value("models", "normal").unwrap(), Some("local"));
        std::fs::write(
            source.join("model.cfg"),
            "[fltsim]\nalias=Other\\Shared\\model",
        )
        .unwrap();
        let (path, _) = resolve_container_alias(&source, "model.cfg", Some(temp.path())).unwrap();
        assert_eq!(path, remote);
        std::fs::write(local.join("model.cfg"), "[fltsim]\nalias=Source\\model").unwrap();
        std::fs::write(source.join("model.cfg"), "[fltsim]\nalias=Shared\\model").unwrap();
        assert!(
            resolve_container_alias(&source, "model.cfg", Some(temp.path()))
                .unwrap_err()
                .to_string()
                .contains("cyclic")
        );
        std::fs::write(source.join("model.cfg"), "[fltsim]\nalias=missing\\model").unwrap();
        assert!(resolve_container_alias(&source, "model.cfg", Some(temp.path())).is_err());
    }

    #[test]
    fn composes_out_of_order_node_hierarchy() {
        let mut model = Model {
            compat: ModelCompat::default(),
            nodes: vec![
                Node {
                    name: String::new(),
                    parent: Some(1),
                    transform: Mat4::from_translation(Vec3::X),
                    animation: None,
                    visibility: None,
                    visibility_all: vec![],
                },
                Node {
                    name: String::new(),
                    parent: None,
                    transform: Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2),
                    animation: None,
                    visibility: None,
                    visibility_all: vec![],
                },
            ],
            materials: vec![],
            lods: vec![],
            animations: vec![],
            visibility: vec![],
            mouse_rectangles: vec![],
            effects: vec![],
            updates: vec![],
            input_events: vec![],
            behavior_diagnostics: vec![],
        };
        assert!(
            model.transforms().unwrap()[0]
                .transform_point3(Vec3::ZERO)
                .abs_diff_eq(-Vec3::Z, 1e-6)
        );
        assert!(Model::from_bytes(b"invalid").is_err());
        model.nodes[1].parent = Some(0);
        assert!(model.transforms().is_err());
        model.nodes[1].parent = Some(2);
        assert!(model.transforms().is_err());
    }

    fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut bytes = id.to_vec();
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        bytes
    }

    /// One triangle, lowest point 1.5 m below the origin, one
    /// untextured opaque material.
    fn synthetic_mdl() -> Vec<u8> {
        let mut vertices = Vec::new();
        for position in [[-5.0f32, -1.5, 0.0], [5.0, -1.5, 0.0], [0.0, 1.0, 4.0]] {
            for value in position
                .into_iter()
                .chain([0.0, 1.0, 0.0])
                .chain([0.0, 0.0])
            {
                vertices.extend(value.to_le_bytes());
            }
        }
        let mut material = vec![0u8; 120];
        for (offset, value) in [(36, 1.0f32), (40, 1.0), (44, 1.0), (48, 1.0)] {
            material[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        material[100..104].copy_from_slice(&2u32.to_le_bytes());
        material[104..108].copy_from_slice(&1u32.to_le_bytes());
        let mut body = chunk(b"VERB", &chunk(b"VERT", &vertices));
        body.extend(chunk(b"INDE", &[0, 0, 1, 0, 2, 0]));
        body.extend(chunk(b"MATE", &material));
        body.extend(chunk(b"SCEN", &[255, 255, 255, 255, 0, 0, 0, 0]));
        body.extend(chunk(b"AMAP", &[0; 8]));
        let identity: Vec<u8> = Mat4::IDENTITY
            .to_cols_array()
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        body.extend(chunk(b"TRAN", &identity));
        let mut lod = 100i32.to_le_bytes().to_vec();
        let part: Vec<u8> = [1i32, 0, 0, 0, 0, 3, 0, 3, -1]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect();
        lod.extend(chunk(b"PART", &part));
        body.extend(chunk(b"LODT", &chunk(b"LODE", &lod)));
        let mut payload = b"MDLX".to_vec();
        payload.extend(chunk(b"MDLD", &body));
        chunk(b"RIFF", &payload)
    }

    fn synthetic_install() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let cessna = temp.path().join("SimObjects/Airplanes/Cessna");
        std::fs::create_dir_all(cessna.join("model")).unwrap();
        std::fs::create_dir_all(cessna.join("texture.blue")).unwrap();
        std::fs::write(
            cessna.join("aircraft.cfg"),
            "[fltsim.0]\ntitle=Cessna Skyhawk\ntexture=blue\n[fltsim.1]\ntitle=Cessna Skyhawk IFR\n[General]\ncategory=airplane\n",
        )
        .unwrap();
        std::fs::write(cessna.join("model/model.cfg"), "[models]\nnormal=cessna\n").unwrap();
        std::fs::write(cessna.join("model/cessna.mdl"), synthetic_mdl()).unwrap();
        let heli = temp.path().join("SimObjects/Rotorcraft/R22");
        std::fs::create_dir_all(heli.join("model")).unwrap();
        std::fs::write(heli.join("sim.cfg"), "[fltsim.0]\ntitle=Robinson R22\n").unwrap();
        std::fs::write(heli.join("model/model.cfg"), "[models]\nnormal=r22\n").unwrap();
        std::fs::write(heli.join("model/r22.mdl"), b"not a model").unwrap();
        std::fs::create_dir_all(temp.path().join("SimObjects/Airplanes/Broken")).unwrap();
        temp
    }

    #[test]
    fn finds_container_titles_across_simobjects() {
        let temp = synthetic_install();
        let titles = discover_titles(temp.path());
        let names: Vec<_> = titles.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            names,
            ["Cessna Skyhawk", "Cessna Skyhawk IFR", "Robinson R22"]
        );
        let found = find_title(&[temp.path().to_path_buf()], " cessna skyhawk ifr ").unwrap();
        assert_eq!(found.variant, 1);
        assert_eq!(found.category, "Airplanes");
        let heli = find_title(&[temp.path().to_path_buf()], "Robinson R22").unwrap();
        assert_eq!(heli.category, "Rotorcraft");
        assert!(find_title(&[temp.path().to_path_buf()], "Boeing 737").is_none());
        assert!(find_title(&[temp.path().to_path_buf()], "  ").is_none());
        // A container passed directly yields its own titles.
        let direct = discover_titles(&temp.path().join("SimObjects/Airplanes/Cessna"));
        assert_eq!(direct.len(), 2);
        assert_eq!(direct[0].category, "Airplanes");
        assert!(discover_titles(&temp.path().join("missing")).is_empty());
    }

    #[test]
    fn loads_exterior_model_by_title_and_fails_on_bad_model() {
        let temp = synthetic_install();
        let found = find_title(&[temp.path().to_path_buf()], "Cessna Skyhawk").unwrap();
        let exterior =
            Aircraft::load_exterior(&found.path, found.variant, Some(temp.path())).unwrap();
        assert_eq!(exterior.title, "Cessna Skyhawk");
        assert_eq!(exterior.model.lods[0].meshes.len(), 1);
        assert_eq!(exterior.ground_offset_m, 1.5);
        assert_eq!(exterior.texture_directories.len(), 1);
        // The IFR variant has no texture folder; the model still loads.
        let ifr = Aircraft::load_exterior(&found.path, 1, Some(temp.path())).unwrap();
        assert!(ifr.texture_directories.is_empty());
        // A corrupt MDL and an absent variant fail, never a
        // geometry-less exterior.
        let heli = find_title(&[temp.path().to_path_buf()], "Robinson R22").unwrap();
        assert!(Aircraft::load_exterior(&heli.path, heli.variant, Some(temp.path())).is_err());
        assert!(Aircraft::load_exterior(&found.path, 9, Some(temp.path())).is_err());
    }
}
