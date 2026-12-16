//! Local support for a user's own Blackrack / EVE volumetric
//! cloud install.
//!
//! Blackrack is paid early-access work. Nothing of it is bundled,
//! copied, or redistributed here: no shader code, no textures, no
//! noise assets, no config values. This module only reads, at
//! runtime on the user's own machine, the config files of an
//! install the user already owns, and maps the parameter roles
//! (layer altitude, type density, edge hardness, erosion, noise
//! tiling, coverage remap, skylight) onto openESP's own cloud
//! renderer. Their weather-map and painter textures are not
//! loaded: they are planet-scale artwork for another simulator,
//! and reusing them locally would still be reusing the artwork.
//! Their roles (coverage field, type field, painter formation
//! tiles) map onto our procedural region/field/lane noise.
//! See BLACKRACK.md for the structure map and mapping table.

use crate::sky::{CloudLayer, CloudStyle};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One parsed EVE-style config node: a name, `key = value` pairs,
/// and child nodes. Values stay strings; callers parse numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub name: String,
    pub values: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.get(key)?.trim().parse().ok()
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |child| child.name == name)
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|child| child.name == name)
    }
}

/// Parse the KSP/EVE config format: nested named nodes in braces,
/// `key = value` lines, `//` comments. Tolerant by design: a
/// malformed line is skipped, never fatal, because these files
/// are user-edited in the wild.
pub fn parse_config(text: &str) -> Node {
    let mut stack = vec![Node {
        name: String::new(),
        ..Node::default()
    }];
    let mut pending: Option<String> = None;
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line == "{" {
            stack.push(Node {
                name: pending.take().unwrap_or_default(),
                ..Node::default()
            });
            continue;
        }
        if line == "}" {
            if stack.len() > 1 {
                let node = stack.pop().expect("stack checked");
                stack.last_mut().expect("root").children.push(node);
            }
            pending = None;
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                stack
                    .last_mut()
                    .expect("root")
                    .values
                    .push((key.to_string(), value.trim().to_string()));
            }
            pending = None;
            continue;
        }
        // A bare word names the next node; the brace may also be
        // on the same line in some hand-edited files.
        if let Some(name) = line.strip_suffix('{') {
            stack.push(Node {
                name: name.trim().to_string(),
                ..Node::default()
            });
            pending = None;
        } else {
            pending = Some(line.to_string());
        }
    }
    while stack.len() > 1 {
        let node = stack.pop().expect("stack checked");
        stack.last_mut().expect("root").children.push(node);
    }
    stack.pop().expect("root")
}

/// What was found in the install, by role. Counts only; no file
/// contents or values are kept beyond the mapped parameters.
#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub config_files: Vec<String>,
    pub layers: usize,
    pub cloud_types: usize,
    pub painter_tiles: usize,
    pub texture_roles: BTreeMap<String, usize>,
    pub effect_configs: Vec<String>,
}

/// The result of importing an install: up to three mapped cloud
/// layers for our renderer, plus a human-readable report.
#[derive(Clone, Debug)]
pub struct BlackrackImport {
    pub layers: [Option<CloudLayer>; 3],
    pub inventory: Inventory,
    pub report: String,
}

/// Find the StockVolumetricClouds folder under whatever the user
/// pointed at: a KSP root, a GameData folder, the mod folder
/// itself, or its Clouds subfolder.
fn discover(path: &Path) -> Option<PathBuf> {
    let candidates = [
        path.to_path_buf(),
        path.join("StockVolumetricClouds"),
        path.join("GameData/StockVolumetricClouds"),
        path.join("GameData"),
    ];
    for candidate in candidates {
        if candidate.join("Clouds/clouds.cfg").is_file() {
            return Some(candidate);
        }
        if candidate.join("clouds.cfg").is_file() {
            // Pointed at the Clouds folder itself.
            return candidate.parent().map(Path::to_path_buf);
        }
    }
    None
}

fn texture_role(file_name: &str) -> &'static str {
    let lower = file_name.to_ascii_lowercase();
    if lower.contains("coverage") {
        "coverage map"
    } else if lower.contains("type") {
        "cloud type map"
    } else if lower.contains("normal") {
        "normals"
    } else if lower.contains("scaled") {
        "scaled colour"
    } else if lower.contains("flow") {
        "flow map"
    } else if lower.contains("detail") {
        "detail noise"
    } else if lower.ends_with(".sdf") {
        "signed distance field"
    } else if lower.contains("cumulus")
        || lower.contains("stratocumulus")
        || lower.contains("pressure")
        || lower.contains("cells")
        || lower.contains("mask")
    {
        "painter tile"
    } else {
        "other texture"
    }
}

fn inventory(root: &Path, clouds: &Node) -> Inventory {
    let mut inventory = Inventory::default();
    for name in [
        "Clouds/clouds.cfg",
        "Clouds/droplets.cfg",
        "Clouds/lightning.cfg",
        "Clouds/particleFields.cfg",
        "Clouds/wetSurfaces.cfg",
        "raymarchedClouds.cfg",
        "shadows.cfg",
        "pqs.cfg",
    ] {
        if root.join(name).is_file() {
            inventory.config_files.push(name.to_string());
            if name != "Clouds/clouds.cfg" {
                inventory.effect_configs.push(name.to_string());
            }
        }
    }
    fn walk(node: &Node, inventory: &mut Inventory) {
        for child in &node.children {
            match child.name.as_str() {
                "OBJECT" => inventory.layers += 1,
                "cloudTypes" => {
                    inventory.cloud_types += child.children_named("Item").count();
                }
                "painterTiles" => {
                    inventory.painter_tiles += child.children_named("Item").count();
                }
                _ => {}
            }
            walk(child, inventory);
        }
    }
    walk(clouds, &mut inventory);
    // Texture roles by file name only; contents are never read.
    fn scan(dir: &Path, inventory: &mut Inventory, depth: usize) {
        if depth > 4 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                scan(&path, inventory, depth + 1);
            } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                let lower = name.to_ascii_lowercase();
                if [".dds", ".png", ".sdf", ".truecolor"]
                    .iter()
                    .any(|ext| lower.ends_with(ext))
                {
                    *inventory
                        .texture_roles
                        .entry(texture_role(name).to_string())
                        .or_default() += 1;
                }
            }
        }
    }
    scan(root, &mut inventory, 0);
    inventory
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.retain(|value| value.is_finite());
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some(values[values.len() / 2])
}

/// One EVE layer reduced to the roles our renderer understands.
struct MappedLayer {
    base_msl: f64,
    coverage: f64,
    convective: bool,
    style: CloudStyle,
    type_count: usize,
}

fn map_layer(object: &Node) -> Option<MappedLayer> {
    let volume = object.child("layerRaymarchedVolumeV5")?;
    let types: Vec<&Node> = volume
        .child("cloudTypes")
        .map(|node| node.children_named("Item").collect())
        .unwrap_or_default();
    let base_msl = object
        .number("altitude")
        .unwrap_or(1500.0)
        .clamp(0.0, 12000.0);

    let convective = types.iter().any(|item| {
        item.get("typeName").is_some_and(|name| {
            let lower = name.to_ascii_lowercase();
            lower.contains("cumulonimbus")
                || lower.contains("storm")
                || lower.contains("convective")
                || lower.contains("thunder")
        })
    });

    // Thickness from the type altitude band, when the types carry
    // one. Bands can be planet-scale for other bodies; clamp to
    // Earth weather.
    let thickness = median(
        types
            .iter()
            .filter_map(|item| {
                let low = item.number("minAltitude")?;
                let high = item.number("maxAltitude")?;
                (high > low).then_some(high - low)
            })
            .collect(),
    )
    .map(|band| band.clamp(300.0, 11000.0) as f32)
    .unwrap_or(0.0);
    // A storm is split into core and top sub-layers in EVE, so a
    // convective band understates the tower our cell model needs.
    // A high layer band can be planet-scale; Earth cirrus is thin.
    let thickness = if convective {
        thickness.max(4200.0)
    } else if base_msl > 6000.0 {
        thickness.min(1500.0)
    } else {
        thickness
    };

    // Type density is an extinction-like coefficient. Our shader
    // density is unitless around 1, so map by square root against
    // a reference extinction, which keeps the ordering and the
    // rough ratios without importing their scale wholesale.
    let density = median(
        types
            .iter()
            .filter_map(|item| item.number("density"))
            .filter(|value| *value > 0.0)
            .collect(),
    )
    .map(|value| ((value / 0.003).sqrt()).clamp(0.4, 1.6) as f32)
    .unwrap_or(1.0);

    // Edge hardness 0..1: hard edges turn over in a narrow band.
    let edge = median(
        types
            .iter()
            .filter_map(|item| item.number("noiseEdgeHardness"))
            .collect(),
    )
    .map(|hardness| (1.6 - 1.15 * hardness.clamp(0.0, 1.0)) as f32)
    .unwrap_or(1.0);

    // Base noise tiling is metres per tile: smaller tiles are
    // finer billows. Erosion depth folds into the same detail
    // strength, since our erosion is the Worley carve depth.
    let detail_scale = median(
        types
            .iter()
            .filter_map(|item| item.number("baseNoiseTiling"))
            .filter(|value| *value > 0.0)
            .collect(),
    )
    .map(|tiling| (8000.0 / tiling).clamp(0.35, 2.8) as f32)
    .unwrap_or(1.0);
    let erosion = volume
        .child("noise")
        .and_then(|noise| noise.number("erosionDepth"))
        .map(|depth| (0.6 + 0.8 * depth.clamp(0.0, 1.0)) as f32)
        .unwrap_or(1.0);

    // Coverage in EVE is weather-map driven; there is no scalar
    // to import. The painter remap range, when present, is the
    // closest role: its midpoint is the typical coverage the
    // author painted for. Without it, fall back by kind.
    let coverage = median(
        types
            .iter()
            .filter_map(|item| item.get("remapCoverage"))
            .filter_map(|remap| {
                let parts: Vec<f64> = remap
                    .split(',')
                    .filter_map(|part| part.trim().parse().ok())
                    .collect();
                (parts.len() == 2).then_some((parts[0] + parts[1]) / 2.0)
            })
            .collect(),
    )
    .map(|value| value.clamp(0.05, 0.98))
    .unwrap_or(if convective { 0.35 } else { 0.38 });

    // Skylight and multi-scatter brightness roles map onto our
    // per-layer brightness trim, bounded so a foreign scale
    // cannot blow out or black out the sky.
    let brightness = volume
        .number("skylightMultiplier")
        .map(|value| (0.75 + 0.5 * value.clamp(0.0, 1.5)) as f32)
        .unwrap_or(1.0)
        .clamp(0.6, 1.15);

    Some(MappedLayer {
        base_msl,
        coverage,
        convective,
        style: CloudStyle {
            thickness_m: thickness,
            density,
            edge,
            // Their detail is texture-filtered; ours is procedural
            // and aliases past a point, so the detail multiplier
            // is capped well below the raw tiling ratio.
            detail: (detail_scale * erosion).clamp(0.3, 1.25),
            brightness,
        },
        type_count: types.len(),
    })
}

/// Import a user's own install. Returns `None` with a reason in
/// the report slot when nothing usable is found, so the caller
/// falls back to built-in clouds and can say why.
pub fn import(path: &Path) -> Result<BlackrackImport, String> {
    let root = discover(path).ok_or_else(|| {
        format!(
            "no Blackrack/EVE volumetric cloud install found under {} \
             (looked for StockVolumetricClouds/Clouds/clouds.cfg)",
            path.display()
        )
    })?;
    let text = std::fs::read_to_string(root.join("Clouds/clouds.cfg"))
        .map_err(|error| format!("cannot read clouds.cfg: {error}"))?;
    let parsed = parse_config(&text);
    let inventory = inventory(&root, &parsed);

    let objects: Vec<&Node> = parsed
        .child("EVE_CLOUDS")
        .map(|node| node.children_named("OBJECT").collect())
        .unwrap_or_default();
    // Kerbin is their Earth analogue; other bodies are other
    // planets and their layers do not belong in an Earth sky.
    let earth: Vec<&Node> = objects
        .iter()
        .copied()
        .filter(|object| object.get("body") == Some("Kerbin"))
        .collect();
    let chosen = if earth.is_empty() { &objects } else { &earth };

    let mut mapped: Vec<MappedLayer> = chosen.iter().filter_map(|o| map_layer(o)).collect();
    mapped.sort_by(|a, b| a.base_msl.total_cmp(&b.base_msl));

    // Our renderer marches three layers. Pick the roles that
    // matter for an Earth sky: the deepest convective layer, the
    // lowest ordinary layer, and the highest ordinary layer.
    let mut picked: Vec<MappedLayer> = Vec::new();
    if let Some(index) = mapped
        .iter()
        .enumerate()
        .filter(|(_, layer)| layer.convective)
        .max_by(|(_, a), (_, b)| a.style.thickness_m.total_cmp(&b.style.thickness_m))
        .map(|(index, _)| index)
    {
        picked.push(mapped.remove(index));
    }
    if !mapped.is_empty() {
        picked.push(mapped.remove(0));
    }
    if !mapped.is_empty() {
        picked.push(mapped.remove(mapped.len() - 1));
    }
    picked.sort_by(|a, b| a.base_msl.total_cmp(&b.base_msl));

    let mut layers: [Option<CloudLayer>; 3] = [None, None, None];
    let mut lines = vec![
        format!("Blackrack/EVE install: {}", root.display()),
        format!(
            "found: {} layers, {} cloud types, {} painter tiles, configs {}",
            inventory.layers,
            inventory.cloud_types,
            inventory.painter_tiles,
            inventory.config_files.join(", ")
        ),
    ];
    if !inventory.texture_roles.is_empty() {
        let roles: Vec<String> = inventory
            .texture_roles
            .iter()
            .map(|(role, count)| format!("{role} x{count}"))
            .collect();
        lines.push(format!(
            "textures by role (not loaded, roles mapped to procedural noise): {}",
            roles.join(", ")
        ));
    }
    for (slot, layer) in picked.into_iter().enumerate() {
        lines.push(format!(
            "mapped layer {}: base {:.0} m, coverage {:.2}, {}, {} types, \
             thickness {:.0} m, density x{:.2}, edge x{:.2}, detail x{:.2}, brightness x{:.2}",
            slot + 1,
            layer.base_msl,
            layer.coverage,
            if layer.convective {
                "convective"
            } else {
                "ordinary"
            },
            layer.type_count,
            layer.style.thickness_m,
            layer.style.density,
            layer.style.edge,
            layer.style.detail,
            layer.style.brightness,
        ));
        layers[slot] = Some(CloudLayer {
            base_msl: layer.base_msl,
            coverage: layer.coverage,
            convective: layer.convective,
            style: layer.style,
        });
    }
    lines.push(
        "unmapped: weather-map and painter textures (artwork, roles only), \
         light volume and phase functions (our own lighting), droplets, \
         lightning, particle fields and wet surfaces (own effects, \
         coverage thresholds noted), 2D macro layers, other bodies"
            .to_string(),
    );

    Ok(BlackrackImport {
        layers,
        inventory,
        report: lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic fixture with invented values, shaped like the
    // real format but containing nothing from any install.
    const FIXTURE: &str = "\
EVE_CLOUDS
{
    OBJECT
    {
        name = Test-low
        body = Kerbin
        altitude = 1400
        layerRaymarchedVolumeV5
        {
            skylightMultiplier = 0.4
            noise
            {
                erosionDepth = 0.5
            }
            cloudTypes
            {
                Item
                {
                    typeName = fairCumulus
                    minAltitude = 1200
                    maxAltitude = 3200
                    baseNoiseTiling = 6000
                    density = 0.004
                    noiseEdgeHardness = 0.8
                    remapCoverage = 0.2, 0.6
                    coverageCurve
                    {
                        key = 0 0.1 0 0
                        key = 1 0.9 0 0
                    }
                    densityCurve
                    {
                        key = 0 0.2 0 0
                    }
                }
                Item
                {
                    typeName = cumulonimbusTower
                    minAltitude = 900
                    maxAltitude = 10900
                    baseNoiseTiling = 12000
                    density = 0.012
                    noiseEdgeHardness = 0.9
                }
            }
            painterTiles
            {
                Item
                {
                    tileName = inventedTile
                }
            }
        }
    }
    OBJECT
    {
        name = Test-other-planet
        body = Elsewhere
        altitude = 3000
        layerRaymarchedVolumeV5
        {
            cloudTypes
            {
                Item
                {
                    typeName = dust
                    density = 0.001
                }
            }
        }
    }
}
";

    #[test]
    fn parses_nested_nodes_and_values() {
        let parsed = parse_config(FIXTURE);
        let clouds = parsed.child("EVE_CLOUDS").expect("root node");
        assert_eq!(clouds.children_named("OBJECT").count(), 2);
        let first = clouds.children_named("OBJECT").next().expect("object");
        assert_eq!(first.get("body"), Some("Kerbin"));
        assert_eq!(first.number("altitude"), Some(1400.0));
    }

    #[test]
    fn maps_roles_onto_our_layers() {
        let dir =
            std::env::temp_dir().join(format!("openesp-blackrack-test-{}", std::process::id()));
        let clouds_dir = dir.join("GameData/StockVolumetricClouds/Clouds");
        std::fs::create_dir_all(&clouds_dir).expect("fixture dir");
        std::fs::write(clouds_dir.join("clouds.cfg"), FIXTURE).expect("fixture cfg");
        let imported = import(&dir).expect("import");
        std::fs::remove_dir_all(&dir).ok();

        assert_eq!(imported.inventory.layers, 2);
        assert_eq!(imported.inventory.cloud_types, 3);
        assert_eq!(imported.inventory.painter_tiles, 1);
        let layer = imported.layers[0].expect("mapped layer");
        // The other planet is excluded, the Kerbin layer maps.
        assert_eq!(layer.base_msl, 1400.0);
        assert!(layer.convective);
        assert!(layer.style.thickness_m > 1000.0);
        assert!(layer.style.density > 1.0);
        assert!(layer.style.edge < 1.0);
        assert!(imported.report.contains("unmapped:"));
    }

    #[test]
    fn missing_install_is_an_error_not_a_panic() {
        let missing = import(Path::new("/nonexistent-openesp-blackrack"));
        assert!(missing.is_err());
    }

    #[test]
    fn malformed_config_is_tolerated() {
        let parsed = parse_config("A\n{\n x = 1\n B { y = 2 }\n}\n}\norphan");
        assert!(parsed.child("A").is_some());
    }
}
