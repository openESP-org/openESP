//! glTF 2.0 and GLB loader for MSFS Community models.
//!
//! Covers the documented subset MSFS compiles: triangle primitives,
//! POSITION/NORMAL/TEXCOORD_0, PBR metallic-roughness materials with
//! MSFS extension names recorded, node TRS or matrix transforms, and
//! animation channels with linear, step and cubic spline samplers.
//! External buffers resolve through a caller supplied reader so the
//! MSFS VFS decides which package wins. Textures are inventoried by
//! URI; KTX2 decoding lives in the msfs module header parser for now.

use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid glTF: {0}")]
    Invalid(String),
    #[error("glTF buffer {0} could not be read: {1}")]
    Buffer(String, String),
}

fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    pub base_color_texture: Option<String>,
    pub metallic_roughness_texture: Option<String>,
    pub normal_texture: Option<String>,
    pub emissive_texture: Option<String>,
    pub alpha_mode: String,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub extensions: Vec<String>,
    pub draw_order: i32,
    pub detail_texture: Option<String>,
    pub detail_scale: f32,
    pub cast_shadow: bool,
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    /// ASOBO_material_blend_gbuffer factors; None when absent.
    pub blend_factors: Option<[f32; 5]>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Primitive {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 4]>,
    pub colors: Vec<[f32; 4]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub material: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub name: String,
    pub primitives: Vec<Primitive>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub children: Vec<usize>,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub matrix: Option<[f32; 16]>,
}

impl Default for Node {
    fn default() -> Self {
        Self {
            name: String::new(),
            children: Vec::new(),
            mesh: None,
            skin: None,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            matrix: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub node: usize,
    pub path: String,
    pub times: Vec<f32>,
    pub values: Vec<Vec<f32>>,
    pub interpolation: String,
}

impl Channel {
    /// Sample at a time in seconds, clamped to the key range.
    /// Cubic spline keys hold in-tangent, value, out-tangent triples;
    /// this returns the value part with Hermite blending.
    pub fn sample(&self, time: f32) -> Vec<f32> {
        if self.times.is_empty() || self.values.is_empty() {
            return Vec::new();
        }
        let cubic = self.interpolation == "CUBICSPLINE";
        let value_at = |key: usize| -> Vec<f32> {
            if cubic {
                self.values.get(key * 3 + 1).cloned().unwrap_or_default()
            } else {
                self.values.get(key).cloned().unwrap_or_default()
            }
        };
        if time <= self.times[0] {
            return value_at(0);
        }
        let last = self.times.len() - 1;
        if time >= self.times[last] {
            return value_at(last);
        }
        let mut key = 0;
        while key < last && self.times[key + 1] < time {
            key += 1;
        }
        if self.interpolation == "STEP" {
            return value_at(key);
        }
        let span = (self.times[key + 1] - self.times[key]).max(f32::EPSILON);
        let t = (time - self.times[key]) / span;
        let a = value_at(key);
        let b = value_at(key + 1);
        if cubic {
            let out_tangent = self.values.get(key * 3 + 2).cloned().unwrap_or_default();
            let in_tangent = self.values.get((key + 1) * 3).cloned().unwrap_or_default();
            let (t2, t3) = (t * t, t * t * t);
            let (h00, h10, h01, h11) = (
                2.0 * t3 - 3.0 * t2 + 1.0,
                t3 - 2.0 * t2 + t,
                -2.0 * t3 + 3.0 * t2,
                t3 - t2,
            );
            return a
                .iter()
                .enumerate()
                .map(|(i, av)| {
                    h00 * av
                        + h10 * span * out_tangent.get(i).copied().unwrap_or(0.0)
                        + h01 * b.get(i).copied().unwrap_or(0.0)
                        + h11 * span * in_tangent.get(i).copied().unwrap_or(0.0)
                })
                .collect();
        }
        if self.path == "rotation" && a.len() == 4 && b.len() == 4 {
            return slerp(a, b, t);
        }
        a.iter()
            .enumerate()
            .map(|(i, av)| av + (b.get(i).copied().unwrap_or(*av) - av) * t)
            .collect()
    }
}

fn slerp(a: Vec<f32>, b: Vec<f32>, t: f32) -> Vec<f32> {
    let dot: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let (b, dot) = if dot < 0.0 {
        (b.iter().map(|v| -v).collect::<Vec<_>>(), -dot)
    } else {
        (b, dot)
    };
    if dot > 0.9995 {
        let out: Vec<f32> = a.iter().zip(&b).map(|(x, y)| x + (y - x) * t).collect();
        let len = out.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
        return out.iter().map(|v| v / len).collect();
    }
    let theta = dot.clamp(-1.0, 1.0).acos();
    let sin = theta.sin().max(1e-6);
    let wa = ((1.0 - t) * theta).sin() / sin;
    let wb = (t * theta).sin() / sin;
    a.iter().zip(&b).map(|(x, y)| wa * x + wb * y).collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Animation {
    pub name: String,
    pub channels: Vec<Channel>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skin {
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Vec<[f32; 16]>,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    pub materials: Vec<Material>,
    pub skins: Vec<Skin>,
    pub meshes: Vec<Mesh>,
    pub nodes: Vec<Node>,
    pub roots: Vec<usize>,
    pub animations: Vec<Animation>,
    pub extensions_used: Vec<String>,
    pub image_uris: Vec<String>,
}

impl Model {
    pub fn triangle_count(&self) -> usize {
        self.meshes
            .iter()
            .flat_map(|mesh| &mesh.primitives)
            .map(|prim| prim.indices.len() / 3)
            .sum()
    }

    pub fn vertex_count(&self) -> usize {
        self.meshes
            .iter()
            .flat_map(|mesh| &mesh.primitives)
            .map(|prim| prim.positions.len())
            .sum()
    }
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn numbers(value: Option<&Value>, fallback: &[f32]) -> Vec<f32> {
    match value.and_then(Value::as_array) {
        Some(items) => items
            .iter()
            .map(|item| item.as_f64().unwrap_or(0.0) as f32)
            .collect(),
        None => fallback.to_vec(),
    }
}

fn fixed<const N: usize>(value: Option<&Value>, fallback: [f32; N]) -> [f32; N] {
    let values = numbers(value, &fallback);
    let mut out = fallback;
    for (slot, value) in out.iter_mut().zip(values) {
        *slot = value;
    }
    out
}

fn half_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exponent = ((bits >> 10) & 0x1f) as i32;
    let fraction = (bits & 0x3ff) as u32;
    let value = match exponent {
        0 => (fraction as f32) * (1.0 / 16777216.0),
        31 => {
            if fraction == 0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => {
            let mantissa = 1.0 + fraction as f32 / 1024.0;
            mantissa * 2.0f32.powi(exponent - 15)
        }
    };
    if sign == 1 { -value } else { value }
}

struct Accessors<'a> {
    root: &'a Value,
    buffers: Vec<Vec<u8>>,
}

impl Accessors<'_> {
    fn read(&self, index: usize) -> Result<Vec<Vec<f32>>, Error> {
        self.read_attribute(index, "")
    }

    /// MSFS optimized models (ASOBO_asset_optimized) store normals
    /// and tangents as i8, UVs and colours as float16 bit patterns
    /// in 16-bit integers, and colours sometimes as unsigned bytes
    /// in signed accessors, all without the glTF normalized flag.
    /// Positions stay float.
    fn read_attribute(&self, index: usize, attribute: &str) -> Result<Vec<Vec<f32>>, Error> {
        let accessor = array(self.root, "accessors")
            .get(index)
            .ok_or_else(|| invalid(format!("accessor {index} missing")))?;
        let view_index = accessor
            .get("bufferView")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid("sparse or viewless accessor unsupported"))?
            as usize;
        let view = array(self.root, "bufferViews")
            .get(view_index)
            .ok_or_else(|| invalid(format!("bufferView {view_index} missing")))?;
        let buffer_index = view.get("buffer").and_then(Value::as_u64).unwrap_or(0) as usize;
        let buffer = self
            .buffers
            .get(buffer_index)
            .ok_or_else(|| invalid(format!("buffer {buffer_index} missing")))?;
        let component = accessor
            .get("componentType")
            .and_then(Value::as_u64)
            .unwrap_or(5126);
        let kind = accessor
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("SCALAR");
        let components = match kind {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            "MAT4" => 16,
            other => return Err(invalid(format!("accessor type {other} unsupported"))),
        };
        let count = accessor.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
        let component_size = match component {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            other => return Err(invalid(format!("componentType {other} unsupported"))),
        };
        let stride = view
            .get("byteStride")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(components * component_size);
        let start = view.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize
            + accessor
                .get("byteOffset")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
        let optimized_model = array(self.root, "extensionsUsed")
            .iter()
            .filter_map(Value::as_str)
            .any(|name| name == "ASOBO_asset_optimized");
        let half_float = optimized_model
            && matches!(attribute, "TEXCOORD_0" | "TEXCOORD_1" | "COLOR_0")
            && matches!(component, 5122 | 5123);
        let optimized = optimized_model
            && matches!(
                attribute,
                "NORMAL" | "TANGENT" | "TEXCOORD_0" | "TEXCOORD_1" | "COLOR_0"
            )
            && component != 5126;
        let normalized = (optimized && !half_float)
            || accessor
                .get("normalized")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let mut out = Vec::with_capacity(count);
        for item in 0..count {
            let base = start + item * stride;
            let mut row = Vec::with_capacity(components);
            for part in 0..components {
                let at = base + part * component_size;
                let bytes = buffer
                    .get(at..at + component_size)
                    .ok_or_else(|| invalid("accessor reads past buffer"))?;
                let value = match component {
                    5120 if optimized && attribute == "COLOR_0" => bytes[0] as f32 / 255.0,
                    5120 => (bytes[0] as i8) as f32 / if normalized { 127.0 } else { 1.0 },
                    5121 => bytes[0] as f32 / if normalized { 255.0 } else { 1.0 },
                    5122 if half_float => {
                        half_to_f32(u16::from_le_bytes(bytes.try_into().unwrap()))
                    }
                    5122 => {
                        i16::from_le_bytes(bytes.try_into().unwrap()) as f32
                            / if normalized { 32767.0 } else { 1.0 }
                    }
                    5123 if half_float => {
                        half_to_f32(u16::from_le_bytes(bytes.try_into().unwrap()))
                    }
                    5123 => {
                        u16::from_le_bytes(bytes.try_into().unwrap()) as f32
                            / if normalized { 65535.0 } else { 1.0 }
                    }
                    5125 => u32::from_le_bytes(bytes.try_into().unwrap()) as f32,
                    _ => f32::from_le_bytes(bytes.try_into().unwrap()),
                };
                row.push(if normalized {
                    value.clamp(-1.0, 1.0)
                } else {
                    value
                });
            }
            out.push(row);
        }
        Ok(out)
    }
}

fn texture_uri(root: &Value, holder: Option<&Value>) -> Option<String> {
    let index = holder?.get("index")?.as_u64()? as usize;
    let texture = array(root, "textures").get(index)?;
    if let Some(dds) = texture
        .get("extensions")
        .and_then(|ext| ext.get("MSFT_texture_dds"))
        .and_then(|dds| dds.get("source"))
        .and_then(Value::as_u64)
    {
        return array(root, "images")
            .get(dds as usize)
            .and_then(|image| image.get("uri"))
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
    let source = texture.get("source")?.as_u64()? as usize;
    array(root, "images")
        .get(source)?
        .get("uri")?
        .as_str()
        .map(str::to_owned)
}

/// MSFS scenery model libraries embed each model as a RIFF GLTF
/// container: a GXML chunk with the ModelInfo XML and a GLBD chunk
/// holding a GLB behind an 8 byte tag and length. Returns the GLB
/// slice, or None when the bytes are not that container.
pub fn riff_gltf_glb(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"GLTF" {
        return None;
    }
    let riff_size = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    let end = (8 + riff_size).min(bytes.len());
    let mut offset = 12;
    while offset + 8 <= end {
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let chunk = bytes.get(offset + 8..offset + 8 + size)?;
        if &bytes[offset..offset + 4] == b"GLBD" {
            let glb = chunk.get(8..)?;
            return (glb.len() >= 12 && &glb[..4] == b"glTF").then_some(glb);
        }
        offset += 8 + size + (size & 1);
    }
    None
}

/// Parse glTF JSON or GLB bytes. `read_external` fetches a buffer URI
/// relative to the model, through the package VFS in real use.
/// RIFF GLTF containers from scenery model libraries unwrap first.
pub fn parse(
    bytes: &[u8],
    read_external: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<Model, Error> {
    let bytes = riff_gltf_glb(bytes).unwrap_or(bytes);
    let (root, binary): (Value, Option<Vec<u8>>) = if bytes.len() >= 12 && &bytes[..4] == b"glTF" {
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if version != 2 {
            return Err(invalid(format!("GLB version {version} unsupported")));
        }
        let mut offset = 12usize;
        let mut json = None;
        let mut bin = None;
        while offset + 8 <= bytes.len() {
            let length = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            let kind = &bytes[offset + 4..offset + 8];
            let chunk = bytes
                .get(offset + 8..offset + 8 + length)
                .ok_or_else(|| invalid("GLB chunk past end"))?;
            match kind {
                b"JSON" => {
                    // MSFS pads the JSON chunk with NUL bytes where
                    // the spec asks for spaces.
                    let chunk = match chunk.iter().rposition(|byte| *byte != 0) {
                        Some(last) => &chunk[..=last],
                        None => chunk,
                    };
                    json = Some(
                        serde_json::from_slice(chunk)
                            .map_err(|e| invalid(format!("GLB JSON: {e}")))?,
                    )
                }
                b"BIN\0" => bin = Some(chunk.to_vec()),
                _ => {}
            }
            offset += 8 + length;
        }
        (json.ok_or_else(|| invalid("GLB has no JSON chunk"))?, bin)
    } else {
        (
            serde_json::from_slice(bytes).map_err(|e| invalid(format!("JSON: {e}")))?,
            None,
        )
    };
    if root
        .get("asset")
        .and_then(|asset| asset.get("version"))
        .and_then(Value::as_str)
        .is_some_and(|version| !version.starts_with('2'))
    {
        return Err(invalid("only glTF 2.0 is supported"));
    }
    let mut buffers = Vec::new();
    for (index, buffer) in array(&root, "buffers").iter().enumerate() {
        match buffer.get("uri").and_then(Value::as_str) {
            None => buffers.push(
                binary
                    .clone()
                    .ok_or_else(|| invalid("buffer without URI outside GLB"))?,
            ),
            Some(uri) if uri.starts_with("data:") => {
                let payload = uri
                    .split_once(',')
                    .map(|(_, data)| data)
                    .ok_or_else(|| invalid("malformed data URI buffer"))?;
                buffers.push(decode_base64(payload)?);
            }
            Some(uri) => {
                buffers.push(read_external(uri).map_err(|e| Error::Buffer(uri.to_owned(), e))?)
            }
        }
        let _ = index;
    }
    let accessors = Accessors {
        root: &root,
        buffers,
    };
    let mut model = Model {
        extensions_used: array(&root, "extensionsUsed")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        image_uris: array(&root, "images")
            .iter()
            .filter_map(|image| image.get("uri").and_then(Value::as_str))
            .map(str::to_owned)
            .collect(),
        ..Model::default()
    };
    for material in array(&root, "materials") {
        let pbr = material.get("pbrMetallicRoughness");
        let extensions = material
            .get("extensions")
            .and_then(Value::as_object)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        model.materials.push(Material {
            name: material
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            base_color: fixed(
                pbr.and_then(|p| p.get("baseColorFactor")),
                [1.0, 1.0, 1.0, 1.0],
            ),
            metallic: pbr
                .and_then(|p| p.get("metallicFactor"))
                .and_then(Value::as_f64)
                .unwrap_or(1.0) as f32,
            roughness: pbr
                .and_then(|p| p.get("roughnessFactor"))
                .and_then(Value::as_f64)
                .unwrap_or(1.0) as f32,
            emissive: fixed(material.get("emissiveFactor"), [0.0; 3]),
            base_color_texture: texture_uri(&root, pbr.and_then(|p| p.get("baseColorTexture"))),
            metallic_roughness_texture: texture_uri(
                &root,
                pbr.and_then(|p| p.get("metallicRoughnessTexture")),
            ),
            normal_texture: texture_uri(&root, material.get("normalTexture")),
            emissive_texture: texture_uri(&root, material.get("emissiveTexture")),
            alpha_mode: material
                .get("alphaMode")
                .and_then(Value::as_str)
                .unwrap_or("OPAQUE")
                .to_owned(),
            alpha_cutoff: material
                .get("alphaCutoff")
                .and_then(Value::as_f64)
                .unwrap_or(0.5) as f32,
            double_sided: material
                .get("doubleSided")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            extensions,
            draw_order: material
                .get("extensions")
                .and_then(|ext| ext.get("ASOBO_material_draw_order"))
                .and_then(|ext| ext.get("drawOrderOffset"))
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32,
            detail_texture: texture_uri(
                &root,
                material
                    .get("extensions")
                    .and_then(|ext| ext.get("ASOBO_material_detail_map"))
                    .and_then(|ext| {
                        ext.get("detailColorTexture")
                            .or_else(|| ext.get("detailNormalTexture"))
                    }),
            ),
            detail_scale: material
                .get("extensions")
                .and_then(|ext| ext.get("ASOBO_material_detail_map"))
                .and_then(|ext| ext.get("UVScale"))
                .and_then(Value::as_f64)
                .unwrap_or(1.0) as f32,
            cast_shadow: !material
                .get("extensions")
                .and_then(|ext| ext.get("ASOBO_material_shadow_options"))
                .and_then(|ext| ext.get("noCastShadow"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            normal_scale: material
                .get("normalTexture")
                .and_then(|tex| tex.get("scale"))
                .and_then(Value::as_f64)
                .unwrap_or(1.0) as f32,
            occlusion_strength: material
                .get("occlusionTexture")
                .and_then(|tex| tex.get("strength"))
                .and_then(Value::as_f64)
                .unwrap_or(1.0) as f32,
            blend_factors: material
                .get("extensions")
                .and_then(|ext| ext.get("ASOBO_material_blend_gbuffer"))
                .map(|ext| {
                    let factor =
                        |name: &str| ext.get(name).and_then(Value::as_f64).unwrap_or(1.0) as f32;
                    [
                        factor("baseColorBlendFactor"),
                        factor("emissiveBlendFactor"),
                        factor("metallicBlendFactor"),
                        factor("normalBlendFactor"),
                        factor("occlusionBlendFactor"),
                    ]
                }),
        });
    }
    for mesh in array(&root, "meshes") {
        let mut out = Mesh {
            name: mesh
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            primitives: Vec::new(),
        };
        for primitive in array(mesh, "primitives") {
            let mode = primitive.get("mode").and_then(Value::as_u64).unwrap_or(4);
            if mode != 4 {
                continue;
            }
            let attributes = primitive.get("attributes").cloned().unwrap_or(Value::Null);
            let read_attr = |name: &str| -> Result<Vec<Vec<f32>>, Error> {
                match attributes.get(name).and_then(Value::as_u64) {
                    Some(index) => accessors.read_attribute(index as usize, name),
                    None => Ok(Vec::new()),
                }
            };
            let positions = read_attr("POSITION")?
                .into_iter()
                .map(|row| fixed(Some(&Value::from(row)), [0.0; 3]))
                .collect::<Vec<_>>();
            let normals = read_attr("NORMAL")?
                .into_iter()
                .map(|row| {
                    let mut v = [0.0, 1.0, 0.0];
                    for (slot, value) in v.iter_mut().zip(row) {
                        *slot = value;
                    }
                    v
                })
                .collect();
            let tangents = read_attr("TANGENT")?
                .into_iter()
                .map(|row| {
                    let mut v = [0.0, 0.0, 0.0, 1.0];
                    for (slot, value) in v.iter_mut().zip(row) {
                        *slot = value;
                    }
                    v
                })
                .collect();
            let colors = read_attr("COLOR_0")?
                .into_iter()
                .map(|row| {
                    let mut v = [1.0; 4];
                    for (slot, value) in v.iter_mut().zip(row) {
                        *slot = value;
                    }
                    v
                })
                .collect();
            let joints = read_attr("JOINTS_0")?
                .into_iter()
                .map(|row| {
                    let mut v = [0u16; 4];
                    for (slot, value) in v.iter_mut().zip(row) {
                        *slot = value.max(0.0) as u16;
                    }
                    v
                })
                .collect();
            let weights = read_attr("WEIGHTS_0")?
                .into_iter()
                .map(|row| {
                    // Optimized MSFS weights are one scalar: the
                    // vertex belongs to its first joint.
                    let mut v = [0.0; 4];
                    for (slot, value) in v.iter_mut().zip(row) {
                        *slot = value;
                    }
                    v
                })
                .collect();
            let uvs = read_attr("TEXCOORD_0")?
                .into_iter()
                .map(|row| {
                    let mut v = [0.0; 2];
                    for (slot, value) in v.iter_mut().zip(row) {
                        *slot = value;
                    }
                    v
                })
                .collect();
            let indices = match primitive.get("indices").and_then(Value::as_u64) {
                Some(index) => {
                    let raw: Vec<u32> = accessors
                        .read(index as usize)?
                        .into_iter()
                        .map(|row| row.first().copied().unwrap_or(0.0) as u32)
                        .collect();
                    // ASOBO optimized primitives share one index
                    // buffer per mesh; each material group is a
                    // slice of it, with indices relative to a base
                    // vertex. Ignoring this draws the whole mesh
                    // once per material.
                    let extras = primitive
                        .get("extras")
                        .and_then(|extras| extras.get("ASOBO_primitive"));
                    let start = extras
                        .and_then(|extras| extras.get("StartIndex"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                    let count = extras
                        .and_then(|extras| extras.get("PrimitiveCount"))
                        .and_then(Value::as_u64)
                        .map(|count| count as usize * 3)
                        .unwrap_or(raw.len());
                    let base = extras
                        .and_then(|extras| extras.get("BaseVertexIndex"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32;
                    let mut indices: Vec<u32> = raw
                        .into_iter()
                        .skip(start)
                        .take(count)
                        .map(|index| index + base)
                        .collect();
                    if extras.is_some() {
                        // Optimized indices are wound for the
                        // simulator's left-handed space, opposite
                        // the vertex normals and glTF convention.
                        // Measured on the FBW A320: winding agrees
                        // with vertex normals on 0.1% of exterior
                        // triangles. Left as-is, backface culling
                        // keeps the inside of every shell: the
                        // fuselage renders see-through and the
                        // cockpit panel disappears.
                        for triangle in indices.as_chunks_mut::<3>().0 {
                            triangle.swap(1, 2);
                        }
                    }
                    indices
                }
                None => (0..positions.len() as u32).collect(),
            };
            out.primitives.push(Primitive {
                positions,
                normals,
                tangents,
                colors,
                joints,
                weights,
                uvs,
                indices,
                material: primitive
                    .get("material")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize),
            });
        }
        model.meshes.push(out);
    }
    for node in array(&root, "nodes") {
        model.nodes.push(Node {
            name: node
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            children: array(node, "children")
                .iter()
                .filter_map(Value::as_u64)
                .map(|v| v as usize)
                .collect(),
            mesh: node.get("mesh").and_then(Value::as_u64).map(|v| v as usize),
            skin: node.get("skin").and_then(Value::as_u64).map(|v| v as usize),
            translation: fixed(node.get("translation"), [0.0; 3]),
            rotation: fixed(node.get("rotation"), [0.0, 0.0, 0.0, 1.0]),
            scale: fixed(node.get("scale"), [1.0; 3]),
            matrix: node
                .get("matrix")
                .map(|value| fixed(Some(value), [0.0; 16])),
        });
    }
    for skin in array(&root, "skins") {
        let inverse_bind_matrices = match skin.get("inverseBindMatrices").and_then(Value::as_u64) {
            Some(index) => accessors
                .read(index as usize)?
                .into_iter()
                .map(|row| {
                    let mut matrix = [0.0; 16];
                    for (slot, value) in matrix.iter_mut().zip(row) {
                        *slot = value;
                    }
                    matrix
                })
                .collect(),
            None => Vec::new(),
        };
        model.skins.push(Skin {
            joints: array(skin, "joints")
                .iter()
                .filter_map(Value::as_u64)
                .map(|v| v as usize)
                .collect(),
            inverse_bind_matrices,
        });
    }
    let scene = root.get("scene").and_then(Value::as_u64).unwrap_or(0) as usize;
    if let Some(scene) = array(&root, "scenes").get(scene) {
        model.roots = array(scene, "nodes")
            .iter()
            .filter_map(Value::as_u64)
            .map(|v| v as usize)
            .collect();
    }
    for animation in array(&root, "animations") {
        let samplers = array(animation, "samplers");
        let mut channels = Vec::new();
        for channel in array(animation, "channels") {
            let Some(sampler) = channel
                .get("sampler")
                .and_then(Value::as_u64)
                .and_then(|index| samplers.get(index as usize))
            else {
                continue;
            };
            let target = channel.get("target").cloned().unwrap_or(Value::Null);
            let times = match sampler.get("input").and_then(Value::as_u64) {
                Some(index) => accessors
                    .read(index as usize)?
                    .into_iter()
                    .map(|row| row.first().copied().unwrap_or(0.0))
                    .collect(),
                None => Vec::new(),
            };
            let values = match sampler.get("output").and_then(Value::as_u64) {
                Some(index) => accessors.read(index as usize)?,
                None => Vec::new(),
            };
            channels.push(Channel {
                node: target.get("node").and_then(Value::as_u64).unwrap_or(0) as usize,
                path: target
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                times,
                values,
                interpolation: sampler
                    .get("interpolation")
                    .and_then(Value::as_str)
                    .unwrap_or("LINEAR")
                    .to_owned(),
            });
        }
        model.animations.push(Animation {
            name: animation
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            channels,
        });
    }
    Ok(model)
}

fn decode_base64(payload: &str) -> Result<Vec<u8>, Error> {
    let mut table = BTreeMap::new();
    for (index, byte) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        .iter()
        .enumerate()
    {
        table.insert(*byte, index as u32);
    }
    let clean: Vec<u8> = payload
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            return Err(invalid("short base64 buffer"));
        }
        let mut acc = 0u32;
        let mut pad = 0;
        for byte in chunk {
            acc <<= 6;
            if *byte == b'=' {
                pad += 1;
            } else {
                acc |= table
                    .get(byte)
                    .copied()
                    .ok_or_else(|| invalid("bad base64 buffer"))?;
            }
        }
        acc <<= 6 * (4 - chunk.len());
        out.push((acc >> 16) as u8);
        if pad < 2 && chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if pad < 1 && chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_glb() -> Vec<u8> {
        // One triangle, one PBR material, one animated node.
        let mut bin = Vec::new();
        for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend(value.to_le_bytes());
        }
        for value in [0.0f32, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0] {
            bin.extend(value.to_le_bytes());
        }
        for value in [0.0f32, 0.0, 1.0, 0.0, 0.0, 1.0] {
            bin.extend(value.to_le_bytes());
        }
        for value in [2u16, 0, 1, 0, 1, 2] {
            bin.extend(value.to_le_bytes());
        }
        for value in [0.0f32, 1.0] {
            bin.extend(value.to_le_bytes());
        }
        for value in [0.0f32, 0.0, 0.0, 0.0, 2.0, 0.0] {
            bin.extend(value.to_le_bytes());
        }
        let json = serde_json::json!({
            "asset": {"version": "2.0"},
            "extensionsUsed": ["MSFT_texture_dds"],
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "gear", "mesh": 0}],
            "meshes": [{"name": "tri", "primitives": [{
                "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
                "indices": 3, "material": 0,
                "extras": {"ASOBO_primitive": {"StartIndex": 3, "PrimitiveCount": 1}}
            }]}],
            "materials": [{"name": "paint",
                "pbrMetallicRoughness": {"baseColorFactor": [0.8, 0.1, 0.1, 1.0],
                    "metallicFactor": 0.2, "roughnessFactor": 0.4},
                "extensions": {"MSFS_material": {}}}],
            "animations": [{"name": "gear_anim",
                "samplers": [{"input": 4, "output": 5, "interpolation": "LINEAR"}],
                "channels": [{"sampler": 0, "target": {"node": 0, "path": "translation"}}]}],
            "buffers": [{"byteLength": bin.len()}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": 36, "byteLength": 36},
                {"buffer": 0, "byteOffset": 72, "byteLength": 24},
                {"buffer": 0, "byteOffset": 96, "byteLength": 12},
                {"buffer": 0, "byteOffset": 108, "byteLength": 8},
                {"buffer": 0, "byteOffset": 116, "byteLength": 24}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"},
                {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"},
                {"bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2"},
                {"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"},
                {"bufferView": 4, "componentType": 5126, "count": 2, "type": "SCALAR"},
                {"bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC3"}
            ]
        });
        let mut json_bytes = serde_json::to_vec(&json).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::new();
        glb.extend(b"glTF");
        glb.extend(2u32.to_le_bytes());
        glb.extend((total as u32).to_le_bytes());
        glb.extend((json_bytes.len() as u32).to_le_bytes());
        glb.extend(b"JSON");
        glb.extend(json_bytes);
        glb.extend((bin.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(bin);
        glb
    }

    #[test]
    fn parses_synthetic_glb_pbr_and_animation() {
        let model = parse(&synthetic_glb(), &|_| Err("none".into())).unwrap();
        assert_eq!(model.triangle_count(), 1);
        // Optimized slice, winding flipped back to glTF order.
        assert_eq!(model.meshes[0].primitives[0].indices, [0, 2, 1]);
        assert_eq!(model.vertex_count(), 3);
        assert_eq!(model.materials[0].roughness, 0.4);
        assert_eq!(model.materials[0].extensions, ["MSFS_material"]);
        assert_eq!(model.nodes[0].name, "gear");
        let sampled = model.animations[0].channels[0].sample(0.5);
        assert_eq!(sampled, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn unwraps_riff_gltf_library_container() {
        let glb = synthetic_glb();
        let xml = b"<ModelInfo name=\"hangar\" />";
        let mut riff = Vec::new();
        riff.extend(b"RIFF");
        riff.extend(0u32.to_le_bytes());
        riff.extend(b"GLTF");
        riff.extend(b"GXML");
        riff.extend((xml.len() as u32).to_le_bytes());
        riff.extend(xml);
        if xml.len() % 2 == 1 {
            riff.push(0);
        }
        riff.extend(b"GLBD");
        riff.extend(((glb.len() + 8) as u32).to_le_bytes());
        riff.extend(b"GLB\0");
        riff.extend((glb.len() as u32).to_le_bytes());
        riff.extend(&glb);
        let size = (riff.len() - 8) as u32;
        riff[4..8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(riff_gltf_glb(&riff), Some(glb.as_slice()));
        let model = parse(&riff, &|_| Err("none".into())).unwrap();
        assert_eq!(model.triangle_count(), 1);
        assert_eq!(riff_gltf_glb(b"RIFFxxxxWAVE"), None);
    }

    #[test]
    fn scales_optimized_integer_attributes() {
        // MSFS optimized layout: i8 normals, float16 UVs in i16
        // accessors, no normalized flag.
        let mut bin = Vec::new();
        for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend(value.to_le_bytes());
        }
        bin.extend([0i8, 0, 127, 127].map(|v| v as u8).repeat(3));
        for value in [0i16, 0, 0x3c00, 0, 0, 0x3800] {
            bin.extend(value.to_le_bytes());
        }
        for value in [0u16, 1, 2] {
            bin.extend(value.to_le_bytes());
        }
        let json = serde_json::json!({
            "asset": {"version": "2.0"},
            "extensionsUsed": ["ASOBO_asset_optimized"],
            "scenes": [{"nodes": [0]}],
            "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [{
                "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
                "indices": 3
            }]}],
            "buffers": [{"byteLength": bin.len()}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": 36, "byteLength": 12},
                {"buffer": 0, "byteOffset": 48, "byteLength": 12},
                {"buffer": 0, "byteOffset": 60, "byteLength": 6}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"},
                {"bufferView": 1, "componentType": 5120, "count": 3, "type": "VEC4"},
                {"bufferView": 2, "componentType": 5122, "count": 3, "type": "VEC2"},
                {"bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR"}
            ]
        });
        let mut json_bytes = serde_json::to_vec(&json).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::new();
        glb.extend(b"glTF");
        glb.extend(2u32.to_le_bytes());
        glb.extend((total as u32).to_le_bytes());
        glb.extend((json_bytes.len() as u32).to_le_bytes());
        glb.extend(b"JSON");
        glb.extend(json_bytes);
        glb.extend((bin.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(bin);
        let model = parse(&glb, &|_| Err("none".into())).unwrap();
        let primitive = &model.meshes[0].primitives[0];
        assert_eq!(primitive.normals[0], [0.0, 0.0, 1.0]);
        assert_eq!(primitive.uvs[1], [1.0, 0.0]);
        assert!((primitive.uvs[2][1] - 0.5).abs() < 0.001);
    }

    #[test]
    fn rejects_bad_glb() {
        assert!(parse(b"glTFxxxx", &|_| Err("none".into())).is_err());
        assert!(parse(b"not json", &|_| Err("none".into())).is_err());
    }
}
