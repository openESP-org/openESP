//! esp-assets owns aircraft, gauge and model loading.
use anyhow::{Context, Result, bail};
use esp_formats::{cfg, mdl};
use glam::{Mat4, Vec3};
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
};

pub mod animation;
pub mod effects;
pub mod flight;
pub mod gauge;
pub mod panel;
mod pbr;
pub mod sound;
pub mod texture;

pub struct Aircraft {
    pub title: String,
    pub flaps: Vec<cfg::aircraft::FlapSet>,
    pub electrical: cfg::electrical::Electrical,
    pub exterior: Model,
    pub interior: Option<Model>,
    pub panel: Option<panel::Panel>,
    pub panel_images: HashMap<String, gauge::PanelImage>,
    pub eyepoint: Option<Vec3>,
    pub texture_directories: Vec<PathBuf>,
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
}

pub struct Node {
    pub parent: Option<usize>,
    pub transform: Mat4,
    pub animation: Option<usize>,
    pub visibility: Option<usize>,
}

pub struct Material {
    pub source: mdl::material::Material,
    pub diffuse_texture: Option<String>,
    pub metallic_texture: Option<String>,
    pub normal_texture: Option<String>,
    pub emissive_texture: Option<String>,
    pub pbr: Option<mdl::material::PbrMaterial>,
}

pub struct Lod {
    pub level: i32,
    pub meshes: Vec<Mesh>,
}

pub struct Mesh {
    pub vertices: Vec<mdl::geometry::Vertex>,
    pub tangents: Option<Vec<mdl::geometry::Tangent>>,
    pub indices: Vec<u32>,
    pub node: usize,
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

/// Match a wanted 8.3 name such as LOWK-H~1.DDS against directory
/// entries. Candidates share the alias prefix and extension; the
/// tilde number picks among them in sorted order, which is the
/// order Windows assigns when files are created alphabetically and
/// is deterministic here either way.
fn short_name_match(entries: &[(String, PathBuf)], wanted: &str) -> Option<PathBuf> {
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
    candidates.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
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

/// Resolve a texture name, accepting alternate texture extensions.
pub fn resolve_texture(base: &Path, name: &str) -> Result<PathBuf> {
    resolve_path(base, name).or_else(|original| {
        for alternative in texture_alternatives(name) {
            if let Ok(path) = resolve_path(base, &alternative) {
                return Ok(path);
            }
        }
        Err(original)
    })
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

impl Aircraft {
    pub fn load(root: &Path, variant: u32) -> Result<Self> {
        Self::load_with_root(root, variant, None)
    }

    pub fn load_with_root(root: &Path, variant: u32, fsx_root: Option<&Path>) -> Result<Self> {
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
                    match gauge::load_panel(panel, name) {
                        Ok(Some(image)) => {
                            entry.insert(image);
                        }
                        Ok(None) => {}
                        Err(error) => eprintln!("panel {name}: {error:#}"),
                    }
                }
            }
        }
        let texture_directory = variant_directory(root, "texture", variant.texture)?;
        let mut texture_directories = vec![texture_directory.clone()];
        if let Ok(path) = resolve_path(&texture_directory, "texture.cfg") {
            for fallback in cfg::texture::fallbacks(&config(&path)?)? {
                // Missing installed-simulator resources stay unresolved until requested.
                if let Ok(path) = resolve_path(&texture_directory, fallback.path)
                    && !texture_directories.contains(&path)
                {
                    texture_directories.push(path);
                }
            }
        }
        let datum = cfg::aircraft::ReferencePoints::from_config(&aircraft)?
            .datum_feet
            .unwrap_or([0.0; 3]);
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
            flaps: cfg::aircraft::flaps(&aircraft)?,
            electrical: cfg::electrical::Electrical::from_config(&aircraft)?,
            exterior,
            interior,
            panel,
            panel_images,
            eyepoint,
            texture_directories,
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
                    parent,
                    transform,
                    animation: animation_links[i],
                    visibility: visibility_links[i],
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut materials = data
            .materials
            .iter()
            .map(|material| {
                let maps = material.texture_maps(&data.textures)?;
                Ok(Material {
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
                    pbr: None,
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
                    indices: geometry.indices.to_vec(),
                    node: part.scene_node as usize,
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
                    parent: Some(1),
                    transform: Mat4::from_translation(Vec3::X),
                    animation: None,
                    visibility: None,
                },
                Node {
                    parent: None,
                    transform: Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2),
                    animation: None,
                    visibility: None,
                },
            ],
            materials: vec![],
            lods: vec![],
            animations: vec![],
            visibility: vec![],
            mouse_rectangles: vec![],
            effects: vec![],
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
}
