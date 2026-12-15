use super::{Error, geometry::records};
use binrw::BinRead;

#[derive(Debug, Clone, PartialEq, BinRead)]
#[br(little)]
pub struct Material {
    pub flags: u32,
    pub flags2: u32,
    pub diffuse_texture: i32,
    pub detail_texture: i32,
    pub bump_texture: i32,
    pub specular_texture: i32,
    pub emissive_texture: i32,
    pub reflection_texture: i32,
    pub fresnel_texture: i32,
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub specular_power: f32,
    pub detail_scale: f32,
    pub bump_scale: f32,
    pub reflection_scale: f32,
    pub precipitation_offset: f32,
    pub specular_map_power_scale: f32,
    pub specular_bloom_floor: f32,
    pub ambient_light_scale: f32,
    pub source_blend: u32,
    pub destination_blend: u32,
    pub alpha_test_function: u32,
    pub alpha_test_threshold: f32,
    pub final_alpha_multiply: f32,
}

/// Prepar3D PV44 material. Unknown trailing words are retained for later use.
#[derive(Debug, Clone, PartialEq, BinRead)]
#[br(little)]
pub struct PbrMaterial {
    pub flags: u32,
    pub albedo: [f32; 4],
    pub metallic: f32,
    pub smoothness: f32,
    pub render_mode: u32,
    pub unknown_blend: [u32; 2],
    pub masked_threshold: f32,
    pub albedo_texture: i32,
    pub metallic_texture: i32,
    pub normal_texture: i32,
    pub emissive_texture: i32,
    pub detail_texture: i32,
    pub extra: [u32; 30],
}

impl PbrMaterial {
    /// Trailing words this loader does not interpret are set. Prepar3D
    /// v6 writes its extra PBR options (precipitation texture and
    /// flags) into this area, so nonzero words mean material data is
    /// being dropped, not that the model is broken.
    pub fn extra_nonzero(&self) -> bool {
        self.extra.iter().any(|word| *word != 0)
    }
}

pub fn pbr_materials(data: &[u8]) -> Result<Vec<PbrMaterial>, Error> {
    if data == [0, 0, 0, 0] {
        return Ok(Vec::new());
    }
    records(data, 184)
}

#[derive(Debug, PartialEq, Eq)]
pub struct TextureMaps<'a> {
    pub diffuse: Option<&'a [u8]>,
    pub detail: Option<&'a [u8]>,
    pub bump: Option<&'a [u8]>,
    pub specular: Option<&'a [u8]>,
    pub emissive: Option<&'a [u8]>,
    pub reflection: Option<&'a [u8]>,
    pub fresnel: Option<&'a [u8]>,
}

impl Material {
    pub fn texture_maps<'a>(&self, textures: &[&'a [u8]]) -> Result<TextureMaps<'a>, Error> {
        let resolve = |flag, index, field| {
            if self.flags & flag == 0 {
                return Ok(None);
            }
            usize::try_from(index)
                .ok()
                .and_then(|index| textures.get(index).copied())
                .map(Some)
                .ok_or(Error::InvalidReference {
                    field,
                    value: i64::from(index),
                    available: textures.len(),
                })
        };
        Ok(TextureMaps {
            diffuse: resolve(0x02, self.diffuse_texture, "diffuse texture")?,
            detail: resolve(0x10, self.detail_texture, "detail texture")?,
            bump: resolve(0x04, self.bump_texture, "bump texture")?,
            specular: resolve(0x08, self.specular_texture, "specular texture")?,
            emissive: resolve(0x80, self.emissive_texture, "emissive texture")?,
            reflection: resolve(0x20, self.reflection_texture, "reflection texture")?,
            fresnel: resolve(0x700, self.fresnel_texture, "fresnel texture")?,
        })
    }
}

pub fn materials(data: &[u8]) -> Result<Vec<Material>, Error> {
    records(data, 120)
}

/// Prepar3D's MAT3 extends the legacy material record by one 32-bit word.
pub fn materials3(data: &[u8]) -> Result<(Vec<Material>, Vec<u32>), Error> {
    if !data.len().is_multiple_of(124) {
        return Err(Error::InvalidSize);
    }
    let mut materials = Vec::new();
    let mut extensions = Vec::new();
    for entry in data.as_chunks::<124>().0 {
        materials.extend(records::<Material>(&entry[..120], 120)?);
        extensions.push(u32::from_le_bytes(entry[120..124].try_into().unwrap()));
    }
    Ok((materials, extensions))
}

pub fn textures(data: &[u8]) -> Result<Vec<&[u8]>, Error> {
    if !data.len().is_multiple_of(64) {
        return Err(Error::InvalidSize);
    }
    Ok(data
        .as_chunks::<64>()
        .0
        .iter()
        .map(|name| {
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            &name[..end]
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pbr_material_fields_and_rejects_truncation() {
        let mut bytes = [0u8; 184];
        for (index, word) in [
            (1, 1.0f32.to_bits()),
            (5, 0.6f32.to_bits()),
            (6, 0.5f32.to_bits()),
            (7, 1),
            (10, 0.4f32.to_bits()),
            (11, 3),
            (12, u32::MAX),
        ] {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        let material = pbr_materials(&bytes).unwrap().remove(0);
        assert_eq!(material.albedo[0], 1.0);
        assert_eq!((material.metallic, material.smoothness), (0.6, 0.5));
        assert_eq!((material.render_mode, material.masked_threshold), (1, 0.4));
        assert_eq!(
            (material.albedo_texture, material.metallic_texture),
            (3, -1)
        );
        assert_eq!(pbr_materials(&bytes[..183]), Err(Error::InvalidSize));
    }

    #[test]
    fn reads_all_material_fields() {
        let mut bytes = Vec::new();
        for value in [i32::MIN, 42, -1, 1, 2, 3, 4, 5, 6] {
            bytes.extend(value.to_le_bytes());
        }
        for value in 0..16 {
            bytes.extend((value as f32 + 0.5).to_le_bytes());
        }
        for value in [99u32, 2, 8] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend(0.75f32.to_le_bytes());
        bytes.extend(1.0f32.to_le_bytes());
        assert_eq!(bytes.len(), 120);
        let material = materials(&bytes).unwrap().remove(0);
        assert_eq!(material.flags, 0x80000000);
        assert_eq!(material.diffuse_texture, -1);
        assert_eq!(material.fresnel_texture, 6);
        assert_eq!(material.specular, [4.5, 5.5, 6.5, 7.5]);
        assert_eq!(material.ambient_light_scale, 15.5);
        assert_eq!(material.source_blend, 99);
        assert_eq!(material.alpha_test_threshold, 0.75);
        assert_eq!(material.final_alpha_multiply, 1.0);
        for end in 1..120 {
            assert_eq!(materials(&bytes[..end]), Err(Error::InvalidSize));
        }
    }

    #[test]
    fn reads_prepar3d_material_extensions() {
        let mut data = vec![0; 248];
        data[120..124].copy_from_slice(&42u32.to_le_bytes());
        data[244..248].copy_from_slice(&99u32.to_le_bytes());
        let (materials, extensions) = materials3(&data).unwrap();
        assert_eq!(materials.len(), 2);
        assert_eq!(extensions, [42, 99]);
        assert_eq!(materials3(&data[..247]), Err(Error::InvalidSize));
    }

    #[test]
    fn preserves_texture_bytes() {
        let mut bytes = [0u8; 192];
        bytes[..9].copy_from_slice(b"Cabin.dds");
        bytes[64..128].fill(0xff);
        let names = textures(&bytes).unwrap();
        assert_eq!(names[0], b"Cabin.dds");
        assert_eq!(names[1], &[0xff; 64]);
        assert!(names[2].is_empty());
        assert_eq!(textures(&bytes[..191]), Err(Error::InvalidSize));
        assert!(textures(&[]).unwrap().is_empty());
    }

    #[test]
    fn resolves_only_enabled_texture_maps() {
        let mut material = materials(&[0; 120]).unwrap().remove(0);
        let names: &[&[u8]] = &[
            b"diffuse.dds",
            b"detail.dds",
            b"bump.dds",
            b"specular.dds",
            b"emissive.dds",
            b"reflection.dds",
            b"fresnel.dds",
        ];
        material.diffuse_texture = 0;
        material.detail_texture = 1;
        material.bump_texture = 2;
        material.specular_texture = 3;
        material.emissive_texture = 4;
        material.reflection_texture = 5;
        material.fresnel_texture = 6;
        material.flags = 0x7be;
        assert_eq!(
            material.texture_maps(names).unwrap(),
            TextureMaps {
                diffuse: Some(names[0]),
                detail: Some(names[1]),
                bump: Some(names[2]),
                specular: Some(names[3]),
                emissive: Some(names[4]),
                reflection: Some(names[5]),
                fresnel: Some(names[6]),
            }
        );
        for flag in [0x02, 0x10, 0x04, 0x08, 0x80, 0x20, 0x100, 0x200, 0x400] {
            material.flags = flag;
            assert!(matches!(
                material.texture_maps(&[]),
                Err(Error::InvalidReference { .. })
            ));
        }
        for index in [-1, i32::MIN, 7, i32::MAX] {
            material.flags = 0x02;
            material.diffuse_texture = index;
            assert!(matches!(
                material.texture_maps(names),
                Err(Error::InvalidReference {
                    field: "diffuse texture",
                    ..
                })
            ));
        }
        material.flags = 0x02000040;
        let maps = material.texture_maps(&[]).unwrap();
        assert_eq!(maps.diffuse, None);
        assert_eq!(maps.reflection, None);
        assert_eq!(maps.fresnel, None);
        assert_eq!(material.flags, 0x02000040);
    }
}
