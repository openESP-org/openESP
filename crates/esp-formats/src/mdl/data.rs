use super::{
    Chunk, Error, animation, attachment, geometry, material, mouse, parse_chunks, scene, visibility,
};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub struct ModelData<'a> {
    pub textures: Vec<&'a [u8]>,
    pub materials: Vec<material::Material>,
    pub pbr_materials: Vec<material::PbrMaterial>,
    pub material_extensions: Vec<u32>,
    pub indices: Vec<u32>,
    pub vertices: Vec<Vec<geometry::Vertex>>,
    pub tangents: Vec<geometry::VertexBufferData<geometry::Tangent>>,
    pub bone_maps: Vec<geometry::VertexBufferData<i32>>,
    pub skin_weights: Vec<geometry::VertexBufferData<geometry::SkinWeight>>,
    pub transforms: Vec<[f32; 16]>,
    pub nodes: Vec<scene::Node>,
    pub animation_map: Vec<scene::AnimationMap>,
    pub animation_links: Vec<i16>,
    pub animations: Option<animation::AnimationBlock<'a>>,
    pub visibility: Vec<visibility::Condition<'a>>,
    pub visibility_links: Vec<i16>,
    pub bone_references: Vec<i16>,
    pub lods: Vec<Lod<'a>>,
    pub platforms: Vec<attachment::Platform<'a>>,
    pub attachpoints: Vec<attachment::AttachPoint<'a>>,
    pub attached_objects: Vec<attachment::AttachedObject<'a>>,
    pub mouse_rectangles: Vec<mouse::Rectangle<'a>>,
    pub unknown_platform_sections: Vec<Chunk<'a>>,
    pub unknown_attachpoint_sections: Vec<Chunk<'a>>,
    pub unknown: Vec<Chunk<'a>>,
    pub unknown_vertex_sections: Vec<Chunk<'a>>,
    pub unknown_lod_sections: Vec<Chunk<'a>>,
    /// IND3 section present: 32-bit indices instead of FSX 16-bit.
    pub index32: bool,
    /// MAT3 section present: Prepar3D extended legacy materials.
    pub material3: bool,
}

#[derive(Debug)]
pub struct Lod<'a> {
    pub level: i32,
    pub parts: Vec<geometry::Part>,
    pub unknown: Vec<Chunk<'a>>,
}

#[derive(Debug)]
pub struct PartGeometry<'a> {
    pub vertices: &'a [geometry::Vertex],
    pub tangents: Option<&'a [geometry::Tangent]>,
    pub skin_weights: Option<&'a [geometry::SkinWeight]>,
    pub bone_map: Option<&'a [i32]>,
    pub indices: &'a [u32],
    pub material: PartMaterial<'a>,
    pub scene_node: &'a scene::Node,
}

#[derive(Debug)]
pub enum PartMaterial<'a> {
    Legacy(&'a material::Material),
    Pbr(&'a material::PbrMaterial),
}

#[derive(Debug)]
pub struct VertexAttributes<'a> {
    pub vertices: &'a [geometry::Vertex],
    pub tangents: Option<&'a [geometry::Tangent]>,
    pub skin_weights: Option<&'a [geometry::SkinWeight]>,
    pub bone_map: Option<&'a [i32]>,
}

impl<'a> ModelData<'a> {
    pub fn bone_nodes(&self, index: i32) -> Result<Option<Vec<usize>>, Error> {
        let attributes = self.vertex_attributes(index)?;
        let Some(bone_map) = attributes.bone_map else {
            return if attributes.skin_weights.is_some() {
                Err(Error::MissingSection(*b"BMAP"))
            } else {
                Ok(None)
            };
        };
        if self.bone_references.len() != self.nodes.len() {
            return Err(Error::AttributeCount {
                section: *b"SGBR",
                index: 0,
                expected: self.nodes.len(),
                actual: self.bone_references.len(),
            });
        }
        let mut identities = HashMap::new();
        for (node, &identity) in self.bone_references.iter().enumerate() {
            if identity == -1 {
                continue;
            }
            if identity < 0 {
                return Err(Error::InvalidReference {
                    field: "scene bone identity",
                    value: i64::from(identity),
                    available: self.nodes.len(),
                });
            }
            if identities.insert(i32::from(identity), node).is_some() {
                return Err(Error::AmbiguousBone {
                    identity: i32::from(identity),
                });
            }
        }
        let nodes = bone_map
            .iter()
            .map(|&identity| {
                identities
                    .get(&identity)
                    .copied()
                    .ok_or(Error::InvalidReference {
                        field: "bone identity",
                        value: i64::from(identity),
                        available: identities.len(),
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(weights) = attributes.skin_weights {
            for weight in weights {
                for (&bone, &amount) in weight.bones.iter().zip(&weight.weights) {
                    if amount != 0 {
                        reference(&nodes, i32::from(bone), "skin bone index")?;
                    }
                }
            }
        }
        Ok(Some(nodes))
    }

    pub fn vertex_attributes(&self, index: i32) -> Result<VertexAttributes<'_>, Error> {
        let vertices = reference(&self.vertices, index, "vertex buffer")?;
        let index = index as u32;
        let tangents = buffer(&self.tangents, index, *b"TANS")?;
        let skin_weights = buffer(&self.skin_weights, index, *b"SKIN")?;
        let bone_map = buffer(&self.bone_maps, index, *b"BMAP")?;
        for (section, actual) in [
            (*b"TANS", tangents.map(<[_]>::len)),
            (*b"SKIN", skin_weights.map(<[_]>::len)),
        ] {
            if let Some(actual) = actual.filter(|&actual| actual != vertices.len()) {
                return Err(Error::AttributeCount {
                    section,
                    index,
                    expected: vertices.len(),
                    actual,
                });
            }
        }
        Ok(VertexAttributes {
            vertices,
            tangents,
            skin_weights,
            bone_map,
        })
    }

    pub fn node_transform(&self, index: i32) -> Result<&[f32; 16], Error> {
        let node = reference(&self.nodes, index, "scene node")?;
        let offset = node.animation_map_offset;
        if offset < 0 || offset % 8 != 0 {
            return Err(Error::InvalidReference {
                field: "animation map byte offset",
                value: i64::from(offset),
                available: self.animation_map.len().saturating_mul(8),
            });
        }
        let map = reference(&self.animation_map, i32::from(offset / 8), "animation map")?;
        reference(&self.transforms, map.transform, "transform")
    }

    pub fn part_geometry(&self, part: &geometry::Part) -> Result<PartGeometry<'_>, Error> {
        let attributes = self.vertex_attributes(part.vertex_buffer)?;
        let vertices = range(
            attributes.vertices,
            part.vertex_offset,
            part.vertex_count,
            "vertices",
        )?;
        let tangents = attributes
            .tangents
            .map(|entries| range(entries, part.vertex_offset, part.vertex_count, "tangents"))
            .transpose()?;
        let skin_weights = attributes
            .skin_weights
            .map(|entries| {
                range(
                    entries,
                    part.vertex_offset,
                    part.vertex_count,
                    "skin weights",
                )
            })
            .transpose()?;
        let indices = range(
            &self.indices,
            part.index_offset,
            part.index_count,
            "indices",
        )?;
        for &index in indices {
            if index as usize >= vertices.len() {
                return Err(Error::InvalidReference {
                    field: "vertex index",
                    value: i64::from(index),
                    available: vertices.len(),
                });
            }
        }
        let index = usize::try_from(part.material).ok();
        let material = index
            .and_then(|index| {
                if index < self.materials.len() {
                    self.materials.get(index).map(PartMaterial::Legacy)
                } else {
                    self.pbr_materials
                        .get(index - self.materials.len())
                        .map(PartMaterial::Pbr)
                }
            })
            .ok_or(Error::InvalidReference {
                field: "material",
                value: i64::from(part.material),
                available: self.materials.len() + self.pbr_materials.len(),
            })?;
        let scene_node = reference(&self.nodes, part.scene_node, "scene node")?;
        Ok(PartGeometry {
            vertices,
            tangents,
            skin_weights,
            bone_map: attributes.bone_map,
            indices,
            material,
            scene_node,
        })
    }

    pub fn parse(chunk: &Chunk<'a>) -> Result<Self, Error> {
        if !matches!(&chunk.id, b"MDLD" | b"SHAM") {
            return Err(Error::UnexpectedSection(chunk.id));
        }
        let mut result = Self::default();
        let mut seen = HashSet::new();
        let mut mouse_data = None;
        let mut mouse_index = None;
        for child in parse_chunks(chunk.data)? {
            let known = matches!(
                &child.id,
                b"TEXT"
                    | b"MATE"
                    | b"MAT3"
                    | b"INDE"
                    | b"IND3"
                    | b"VERB"
                    | b"TRAN"
                    | b"SCEN"
                    | b"AMAP"
                    | b"SGAL"
                    | b"SGBR"
                    | b"LODT"
                    | b"PLAL"
                    | b"REFL"
                    | b"ANIB"
                    | b"VISL"
                    | b"SGVL"
                    | b"ATTO"
                    | b"MREC"
                    | b"MREI"
                    | b"PBRM"
            );
            let identity = match &child.id {
                b"MAT3" => *b"MATE",
                b"IND3" => *b"INDE",
                _ => child.id,
            };
            if known && !seen.insert(identity) {
                return Err(Error::DuplicateSection(child.id));
            }
            match &child.id {
                b"TEXT" => result.textures = material::textures(child.data)?,
                b"MATE" => result.materials = material::materials(child.data)?,
                b"MAT3" => {
                    result.material3 = true;
                    (result.materials, result.material_extensions) =
                        material::materials3(child.data)?;
                }
                b"PBRM" => result.pbr_materials = material::pbr_materials(child.data)?,
                b"INDE" => result.indices = geometry::indices(child.data)?,
                b"IND3" => {
                    result.index32 = true;
                    result.indices = geometry::indices32(child.data)?;
                }
                b"TRAN" => result.transforms = geometry::transforms(child.data)?,
                b"SCEN" => result.nodes = scene::nodes(child.data)?,
                b"AMAP" => result.animation_map = scene::animation_map(child.data)?,
                b"SGAL" => result.animation_links = scene::animation_links(child.data)?,
                b"SGBR" => result.bone_references = scene::bone_references(child.data)?,
                b"ANIB" => result.animations = Some(animation::AnimationBlock::parse(child.data)?),
                b"VISL" => result.visibility = visibility::conditions(child.data)?,
                b"SGVL" => result.visibility_links = scene::visibility_links(child.data)?,
                b"ATTO" => result.attached_objects = attachment::attached_objects(child.data)?,
                b"MREC" => mouse_data = Some(child.data),
                b"MREI" => mouse_index = Some(child.data),
                b"VERB" => {
                    for buffer in parse_chunks(child.data)? {
                        match &buffer.id {
                            b"VERT" => result.vertices.push(geometry::vertices(buffer.data)?),
                            b"TANS" => result.tangents.push(geometry::tangents(buffer.data)?),
                            b"BMAP" => result.bone_maps.push(geometry::bone_map(buffer.data)?),
                            b"SKIN" => result
                                .skin_weights
                                .push(geometry::skin_weights(buffer.data)?),
                            _ => result.unknown_vertex_sections.push(buffer),
                        }
                    }
                }
                b"LODT" => {
                    for entry in parse_chunks(child.data)? {
                        if &entry.id == b"LODE" {
                            result.lods.push(Lod::parse(&entry)?);
                        } else {
                            result.unknown_lod_sections.push(entry);
                        }
                    }
                }
                b"PLAL" => {
                    for entry in parse_chunks(child.data)? {
                        if &entry.id == b"PLAT" {
                            result
                                .platforms
                                .push(attachment::Platform::parse(entry.data)?);
                        } else {
                            result.unknown_platform_sections.push(entry);
                        }
                    }
                }
                b"REFL" => {
                    for entry in parse_chunks(child.data)? {
                        if &entry.id == b"REFP" {
                            result
                                .attachpoints
                                .push(attachment::AttachPoint::parse(entry.data)?);
                        } else {
                            result.unknown_attachpoint_sections.push(entry);
                        }
                    }
                }
                _ => result.unknown.push(child),
            }
        }
        result.mouse_rectangles = match (mouse_data, mouse_index) {
            (Some(data), Some(index)) => mouse::rectangles(data, index)?,
            (None, None) => Vec::new(),
            (Some(_), None) => return Err(Error::MissingSection(*b"MREI")),
            (None, Some(_)) => return Err(Error::MissingSection(*b"MREC")),
        };
        Ok(result)
    }
}

impl ModelData<'_> {
    /// Section ids the loader preserved but does not consume, in file
    /// order per group. Newer Prepar3D exports land here first, for
    /// example v6 vertex colours in an unknown vertex section.
    pub fn unknown_sections(&self) -> Vec<[u8; 4]> {
        let mut ids: Vec<[u8; 4]> = Vec::new();
        for chunk in self
            .unknown
            .iter()
            .chain(&self.unknown_vertex_sections)
            .chain(&self.unknown_lod_sections)
            .chain(&self.unknown_platform_sections)
            .chain(&self.unknown_attachpoint_sections)
        {
            if !ids.contains(&chunk.id) {
                ids.push(chunk.id);
            }
        }
        ids
    }
}

fn buffer<T>(
    buffers: &[geometry::VertexBufferData<T>],
    index: u32,
    section: [u8; 4],
) -> Result<Option<&[T]>, Error> {
    let mut matches = buffers.iter().filter(|buffer| buffer.buffer_index == index);
    let entries = matches.next().map(|buffer| buffer.entries.as_slice());
    if matches.next().is_some() {
        return Err(Error::DuplicateBuffer { section, index });
    }
    Ok(entries)
}

fn reference<'a, T>(entries: &'a [T], index: i32, field: &'static str) -> Result<&'a T, Error> {
    usize::try_from(index)
        .ok()
        .and_then(|index| entries.get(index))
        .ok_or(Error::InvalidReference {
            field,
            value: i64::from(index),
            available: entries.len(),
        })
}

fn range<'a, T>(
    entries: &'a [T],
    start: u32,
    count: u32,
    field: &'static str,
) -> Result<&'a [T], Error> {
    let end = u64::from(start) + u64::from(count);
    let bounds = usize::try_from(start).ok().zip(usize::try_from(end).ok());
    bounds
        .and_then(|(start, end)| entries.get(start..end))
        .ok_or(Error::InvalidRange {
            field,
            start,
            count,
            available: entries.len(),
        })
}

impl<'a> Lod<'a> {
    pub fn parse(chunk: &Chunk<'a>) -> Result<Self, Error> {
        let level = chunk.lod()?.ok_or(Error::UnexpectedSection(chunk.id))?;
        let mut parts = Vec::new();
        let mut unknown = Vec::new();
        for child in parse_chunks(&chunk.data[4..])? {
            if &child.id == b"PART" {
                parts.extend(geometry::parts(child.data)?);
            } else {
                unknown.push(child);
            }
        }
        Ok(Self {
            level,
            parts,
            unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mdl::Model;

    fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut bytes = id.to_vec();
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        bytes
    }

    #[test]
    fn decodes_geometry_through_the_file_hierarchy() {
        let mut body = chunk(b"VERB", &chunk(b"VERT", &[0; 96]));
        body.extend(chunk(b"INDE", &[0, 0, 1, 0, 2, 0]));
        body.extend(chunk(b"MATE", &[0; 120]));
        body.extend(chunk(b"SCEN", &[255, 255, 255, 255, 0, 0, 0, 0]));
        let mut lod = 100i32.to_le_bytes().to_vec();
        let part: Vec<_> = [1i32, 0, 0, 0, 0, 3, 0, 3, -1]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect();
        lod.extend(chunk(b"PART", &part));
        body.extend(chunk(b"LODT", &chunk(b"LODE", &lod)));
        body.extend(chunk(b"UNKN", &[42, 17]));
        body.extend(chunk(b"REFL", &chunk(b"REFP", b"\0\0\0\0\x05\0\0\0gear\0")));
        let mut payload = b"MDLX".to_vec();
        payload.extend(chunk(b"MDLD", &body));
        let file = chunk(b"RIFF", &payload);
        let model = Model::parse(&file).unwrap();
        let data = ModelData::parse(&model.chunks[0]).unwrap();
        assert_eq!(data.vertices[0].len(), 3);
        assert_eq!(data.indices, [0, 1, 2]);
        assert_eq!(data.lods[0].level, 100);
        assert_eq!(data.lods[0].parts[0].vertex_count, 3);
        let geometry = data.part_geometry(&data.lods[0].parts[0]).unwrap();
        assert_eq!(geometry.vertices.len(), 3);
        assert_eq!(geometry.indices, &[0, 1, 2]);
        assert_eq!(data.unknown[0].data, &[42, 17]);
        assert_eq!(data.attachpoints[0].name, b"gear");
        for end in 0..file.len() {
            assert!(Model::parse(&file[..end]).is_err());
        }
    }

    #[test]
    fn rejects_duplicate_and_truncated_known_sections() {
        let bytes = [chunk(b"INDE", &[]), chunk(b"INDE", &[])].concat();
        let data = Chunk {
            id: *b"MDLD",
            data: &bytes,
        };
        assert!(matches!(
            ModelData::parse(&data),
            Err(Error::DuplicateSection(_))
        ));
        let bytes = chunk(b"VERB", &chunk(b"VERT", &[0; 31]));
        assert!(
            ModelData::parse(&Chunk {
                id: *b"MDLD",
                data: &bytes
            })
            .is_err()
        );
    }

    #[test]
    fn requires_paired_mouse_sections_in_either_order() {
        for (first, second) in [(b"MREC", b"MREI"), (b"MREI", b"MREC")] {
            let bytes = chunk(first, &[]);
            assert!(
                matches!(ModelData::parse(&Chunk { id: *b"MDLD", data: &bytes }), Err(Error::MissingSection(id)) if id == *second)
            );
            let bytes = [chunk(first, &[]), chunk(second, &[])].concat();
            assert!(
                ModelData::parse(&Chunk {
                    id: *b"MDLD",
                    data: &bytes
                })
                .unwrap()
                .mouse_rectangles
                .is_empty()
            );
            let bytes = [bytes, chunk(first, &[])].concat();
            assert!(
                matches!(ModelData::parse(&Chunk { id: *b"MDLD", data: &bytes }), Err(Error::DuplicateSection(id)) if id == *first)
            );
        }
    }

    #[test]
    fn resolves_part_relative_indices_and_rejects_invalid_ranges() {
        let vertices = geometry::vertices(&[0; 128]).unwrap();
        let mut data = ModelData {
            vertices: vec![vertices],
            indices: vec![0, 1, 2],
            materials: material::materials(&[0; 120]).unwrap(),
            nodes: scene::nodes(&[255, 255, 255, 255, 0, 0, 0, 0]).unwrap(),
            ..ModelData::default()
        };
        let mut part = geometry::Part {
            primitive_type: 1,
            scene_node: 0,
            material: 0,
            vertex_buffer: 0,
            vertex_offset: 1,
            vertex_count: 3,
            index_offset: 0,
            index_count: 3,
            mouse_rectangle: -1,
        };
        assert_eq!(data.part_geometry(&part).unwrap().vertices.len(), 3);
        part.vertex_offset = u32::MAX;
        assert!(matches!(
            data.part_geometry(&part),
            Err(Error::InvalidRange { .. })
        ));
        part.vertex_offset = 1;
        part.vertex_buffer = -1;
        assert!(matches!(
            data.part_geometry(&part),
            Err(Error::InvalidReference { .. })
        ));
        part.vertex_buffer = 0;
        part.index_count = u32::MAX;
        assert!(matches!(
            data.part_geometry(&part),
            Err(Error::InvalidRange { .. })
        ));
        part.index_count = 3;
        data.indices[2] = 3;
        assert!(matches!(
            data.part_geometry(&part),
            Err(Error::InvalidReference {
                field: "vertex index",
                ..
            })
        ));
        data.indices[2] = 2;
        part.material = 1;
        assert!(matches!(
            data.part_geometry(&part),
            Err(Error::InvalidReference {
                field: "material",
                ..
            })
        ));
        data.pbr_materials = material::pbr_materials(&[0; 184]).unwrap();
        assert!(matches!(
            data.part_geometry(&part).unwrap().material,
            PartMaterial::Pbr(_)
        ));
    }

    #[test]
    fn resolves_indices_above_the_legacy_16_bit_limit() {
        let data = ModelData {
            vertices: vec![vec![
                geometry::Vertex {
                    position: [0.0; 3],
                    normal: [0.0; 3],
                    uv: [0.0; 2],
                };
                70_001
            ]],
            indices: vec![70_000],
            materials: material::materials(&[0; 120]).unwrap(),
            nodes: scene::nodes(&[255, 255, 255, 255, 0, 0, 0, 0]).unwrap(),
            ..ModelData::default()
        };
        let mut part = geometry::Part {
            primitive_type: 1,
            scene_node: 0,
            material: 0,
            vertex_buffer: 0,
            vertex_offset: 0,
            vertex_count: 70_001,
            index_offset: 0,
            index_count: 1,
            mouse_rectangle: -1,
        };
        assert_eq!(data.part_geometry(&part).unwrap().indices, &[70_000]);
        part.vertex_count = 70_000;
        assert!(matches!(
            data.part_geometry(&part),
            Err(Error::InvalidReference {
                field: "vertex index",
                ..
            })
        ));
    }

    #[test]
    fn resolves_animation_map_byte_offsets() {
        let mut data = ModelData {
            nodes: vec![scene::Node {
                child: -1,
                peer: -1,
                animation_map_offset: 8,
                unknown: 0,
            }],
            animation_map: vec![
                scene::AnimationMap {
                    transformation_type: 1,
                    transform: 0,
                },
                scene::AnimationMap {
                    transformation_type: 2,
                    transform: 1,
                },
            ],
            transforms: vec![[0.0; 16], [2.0; 16]],
            ..ModelData::default()
        };
        assert_eq!(data.node_transform(0).unwrap(), &[2.0; 16]);
        for offset in [-1, 1, 16] {
            data.nodes[0].animation_map_offset = offset;
            assert!(matches!(
                data.node_transform(0),
                Err(Error::InvalidReference { .. })
            ));
        }
        data.nodes[0].animation_map_offset = 8;
        data.animation_map[1].transform = 2;
        assert!(matches!(
            data.node_transform(0),
            Err(Error::InvalidReference {
                field: "transform",
                ..
            })
        ));
        assert!(data.node_transform(-1).is_err());
    }

    #[test]
    fn resolves_auxiliary_buffers_by_index_and_slices_part_attributes() {
        let mut verb = chunk(b"VERT", &[0; 64]);
        verb.extend(chunk(b"VERT", &[0; 96]));
        let tangents = [
            1u32.to_le_bytes().to_vec(),
            (1..=18)
                .flat_map(|value| (value as f32).to_le_bytes())
                .collect(),
        ]
        .concat();
        verb.extend(chunk(b"TANS", &tangents));
        let skin = [
            1u32.to_le_bytes().to_vec(),
            [0, 1, 255, 255, 128, 127, 0, 0].repeat(3),
        ]
        .concat();
        verb.extend(chunk(b"SKIN", &skin));
        verb.extend(chunk(
            b"BMAP",
            &[1i32, 10, 20]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>(),
        ));
        let body = [
            chunk(b"VERB", &verb),
            chunk(b"MATE", &[0; 120]),
            chunk(b"SCEN", &[255, 255, 255, 255, 0, 0, 0, 0]),
            chunk(b"INDE", &[0, 0, 1, 0]),
        ]
        .concat();
        let mut data = ModelData::parse(&Chunk {
            id: *b"MDLD",
            data: &body,
        })
        .unwrap();
        let first = data.vertex_attributes(0).unwrap();
        assert_eq!(first.vertices.len(), 2);
        assert!(first.tangents.is_none());
        assert!(first.skin_weights.is_none());
        assert!(first.bone_map.is_none());
        let part = geometry::Part {
            primitive_type: 1,
            scene_node: 0,
            material: 0,
            vertex_buffer: 1,
            vertex_offset: 1,
            vertex_count: 2,
            index_offset: 0,
            index_count: 2,
            mouse_rectangle: -1,
        };
        let geometry = data.part_geometry(&part).unwrap();
        assert_eq!(geometry.tangents.unwrap()[0].first, [7.0, 8.0, 9.0]);
        assert_eq!(geometry.tangents.unwrap().len(), 2);
        assert_eq!(geometry.skin_weights.unwrap().len(), 2);
        assert_eq!(geometry.skin_weights.unwrap()[1].bones, [0, 1, 255, 255]);
        assert_eq!(geometry.bone_map.unwrap(), [10, 20]);
        assert!(data.vertex_attributes(-1).is_err());
        assert!(data.vertex_attributes(2).is_err());
        data.skin_weights[0].entries.pop();
        assert!(matches!(
            data.vertex_attributes(1),
            Err(Error::AttributeCount {
                section: [b'S', b'K', b'I', b'N'],
                expected: 3,
                actual: 2,
                ..
            })
        ));
        data.skin_weights.clear();
        data.tangents[0].entries.pop();
        assert!(matches!(
            data.vertex_attributes(1),
            Err(Error::AttributeCount {
                section: [b'T', b'A', b'N', b'S'],
                ..
            })
        ));
    }

    #[test]
    fn rejects_duplicate_auxiliary_buffers() {
        let mut data = ModelData {
            vertices: vec![vec![]],
            ..ModelData::default()
        };
        for section in [*b"TANS", *b"SKIN", *b"BMAP"] {
            match &section {
                b"TANS" => {
                    data.tangents = vec![
                        geometry::VertexBufferData {
                            buffer_index: 0,
                            entries: vec![]
                        };
                        2
                    ]
                }
                b"SKIN" => {
                    data.skin_weights = vec![
                        geometry::VertexBufferData {
                            buffer_index: 0,
                            entries: vec![]
                        };
                        2
                    ]
                }
                b"BMAP" => {
                    data.bone_maps = vec![
                        geometry::VertexBufferData {
                            buffer_index: 0,
                            entries: vec![]
                        };
                        2
                    ]
                }
                _ => unreachable!(),
            }
            assert!(
                matches!(data.vertex_attributes(0), Err(Error::DuplicateBuffer { section: actual, index: 0 }) if actual == section)
            );
            data.tangents.clear();
            data.skin_weights.clear();
            data.bone_maps.clear();
        }
    }

    #[test]
    fn maps_bone_identities_to_nodes_and_ignores_unused_weight_slots() {
        let node = scene::Node {
            child: -1,
            peer: -1,
            animation_map_offset: 0,
            unknown: 0,
        };
        let mut data = ModelData {
            vertices: vec![geometry::vertices(&[0; 32]).unwrap()],
            bone_maps: vec![geometry::VertexBufferData {
                buffer_index: 0,
                entries: vec![20, 10],
            }],
            skin_weights: vec![geometry::VertexBufferData {
                buffer_index: 0,
                entries: vec![geometry::SkinWeight {
                    bones: [0, 1, 255, 255],
                    weights: [128, 127, 0, 0],
                }],
            }],
            nodes: vec![node; 4],
            bone_references: vec![-1, 10, -1, 20],
            ..ModelData::default()
        };
        assert_eq!(data.bone_nodes(0).unwrap(), Some(vec![3, 1]));
        data.skin_weights[0].entries[0].weights[2] = 1;
        assert!(matches!(
            data.bone_nodes(0),
            Err(Error::InvalidReference {
                field: "skin bone index",
                value: 255,
                ..
            })
        ));
        data.skin_weights[0].entries[0].weights[2] = 0;
        data.bone_references[2] = 10;
        assert!(matches!(
            data.bone_nodes(0),
            Err(Error::AmbiguousBone { identity: 10 })
        ));
        data.bone_references[2] = -2;
        assert!(matches!(
            data.bone_nodes(0),
            Err(Error::InvalidReference {
                field: "scene bone identity",
                value: -2,
                ..
            })
        ));
        data.bone_references[2] = -1;
        data.bone_maps[0].entries[0] = 2;
        assert!(matches!(
            data.bone_nodes(0),
            Err(Error::InvalidReference {
                field: "bone identity",
                value: 2,
                ..
            })
        ));
        data.bone_references.pop();
        assert!(matches!(
            data.bone_nodes(0),
            Err(Error::AttributeCount {
                section: [b'S', b'G', b'B', b'R'],
                ..
            })
        ));
        data.bone_maps.clear();
        assert!(matches!(
            data.bone_nodes(0),
            Err(Error::MissingSection([b'B', b'M', b'A', b'P']))
        ));
        data.skin_weights.clear();
        assert_eq!(data.bone_nodes(0).unwrap(), None);
    }

    #[test]
    fn inventories_extended_and_unknown_sections() {
        fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut out = id.to_vec();
            out.extend((data.len() as u32).to_le_bytes());
            out.extend(data);
            out
        }
        let mut body = chunk(b"MAT3", &[0; 124]);
        body.extend(chunk(b"IND3", &[0; 4]));
        let mut verb = chunk(b"VERT", &[0; 32]);
        verb.extend(chunk(b"VCOL", &[255; 16]));
        body.extend(chunk(b"VERB", &verb));
        body.extend(chunk(b"WHAT", &[1, 2]));
        let data = ModelData::parse(&Chunk {
            id: *b"MDLD",
            data: &body,
        })
        .unwrap();
        assert!(data.material3 && data.index32);
        assert_eq!(data.unknown_sections(), [*b"WHAT", *b"VCOL"]);
    }
}
