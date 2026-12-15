//! FSX/P3D autogen annotation (.agn) files.
//!
//! RIFF container with form type AGNX. Coordinates in footprint
//! records are fractions of the LOD13 cell relative to its centre,
//! x east and y south, so the north-west corner is (-0.5, -0.5).
//! Polygon records use fractions from the north-west corner, so
//! (0, 0) is north-west and (1, 1) is south-east. The cell itself
//! is encoded in the file name for photo scenery annotations;
//! land-class texture annotations are named after their texture
//! and carry no cell.

use crate::bgl::qmid::Qmid;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not an AGNX autogen file")]
    Signature,
    #[error("autogen section {section} at offset {offset} exceeds the file")]
    Range { section: String, offset: usize },
    #[error("autogen section {section} has invalid size {size}")]
    Size { section: String, size: usize },
    #[error("autogen record has a non-finite or out-of-range value")]
    Value,
    #[error("autogen texture name is not valid text")]
    Text,
    #[error("autogen file declares too many records")]
    Count,
}

/// One oriented rectangle: a corner, the vector along one edge to
/// the next corner, and the offset from the first corner to the
/// opposite corner. All in cell fractions, centre-relative.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Footprint {
    pub position: [f32; 2],
    pub direction: [f32; 2],
    pub offset: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Building {
    /// Roof type GUID, nil for the default roofs.
    pub roof: Uuid,
    pub footprint: Footprint,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolyBuilding {
    pub kind: Uuid,
    pub extrusion_width: f32,
    /// Closed footprint, first vertex repeated at the end.
    pub vertices: Vec<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectVegetation {
    /// Vegetation type GUID; None for FS2004 style rectangles,
    /// whose type comes from the FS9 definition.
    pub kind: Option<Uuid>,
    pub position: [f32; 2],
    pub offset: [f32; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolyVegetation {
    pub kind: Uuid,
    /// Closed polygon, first vertex repeated at the end.
    pub vertices: Vec<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LibraryObject {
    pub guid: Uuid,
    pub position: [f32; 2],
    pub direction: [f32; 2],
    /// Offset to the opposite corner; the object sits at the
    /// centre of the box these three points describe.
    pub offset: Option<[f32; 2]>,
}

/// FS2004 vegetation definition for rectangular regions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fs9Vegetation {
    pub classes: [i32; 2],
    pub percent_class1: i32,
    pub max_density: i32,
    /// Minimum and maximum tree height per class, metres.
    pub heights: [[f32; 2]; 2],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Annotation {
    pub version: Option<i32>,
    /// Share of generic buildings per floor band (1-2, 3-5, 6-8,
    /// 9-12 floors), each 0..=20 where 20 is 100 percent.
    pub building_heights: Option<[i32; 4]>,
    pub building_texture: Option<String>,
    pub row_house_texture: Option<String>,
    pub buildings: Vec<Building>,
    pub row_houses: Vec<Footprint>,
    pub poly_buildings: Vec<PolyBuilding>,
    pub vegetation_rects: Vec<RectVegetation>,
    pub vegetation_polys: Vec<PolyVegetation>,
    pub fs9_vegetation: Option<Fs9Vegetation>,
    pub library_objects: Vec<LibraryObject>,
    /// Section labels this parser does not interpret.
    pub unknown_sections: Vec<[u8; 4]>,
}

const MAX_RECORDS: usize = 1_000_000;
const MAX_VERTICES: usize = 100_000;

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
    section: &'static str,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = self.offset.checked_add(count).ok_or(Error::Count)?;
        let slice = self.bytes.get(self.offset..end).ok_or(Error::Range {
            section: self.section.to_string(),
            offset: self.offset,
        })?;
        self.offset = end;
        Ok(slice)
    }

    fn i32(&mut self) -> Result<i32, Error> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn f32(&mut self) -> Result<f32, Error> {
        let value = f32::from_le_bytes(self.take(4)?.try_into().unwrap());
        value.is_finite().then_some(value).ok_or(Error::Value)
    }

    fn pair(&mut self) -> Result<[f32; 2], Error> {
        let pair = [self.f32()?, self.f32()?];
        // Cell fractions, with slack for footprints crossing the
        // cell edge; anything further out is corrupt data.
        if pair.iter().any(|value| !(-2.0..=2.0).contains(value)) {
            return Err(Error::Value);
        }
        Ok(pair)
    }

    fn guid(&mut self) -> Result<Uuid, Error> {
        Ok(Uuid::from_bytes_le(self.take(16)?.try_into().unwrap()))
    }

    fn footprint(&mut self) -> Result<Footprint, Error> {
        Ok(Footprint {
            position: self.pair()?,
            direction: self.pair()?,
            offset: self.pair()?,
        })
    }

    fn polygon(&mut self) -> Result<Vec<[f32; 2]>, Error> {
        let count = self.i32()?;
        if !(3..=MAX_VERTICES as i32).contains(&count) {
            return Err(Error::Count);
        }
        let mut vertices = Vec::with_capacity(count as usize);
        for _ in 0..count {
            vertices.push(self.pair()?);
        }
        Ok(vertices)
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }
}

type Chunk<'a> = ([u8; 4], &'a [u8]);

fn chunks<'a>(bytes: &'a [u8], parent: &'static str) -> Result<Vec<Chunk<'a>>, Error> {
    let mut result = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        if bytes.len() - offset < 8 {
            return Err(Error::Range {
                section: parent.to_string(),
                offset,
            });
        }
        let label: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let start = offset + 8;
        let end = start.checked_add(size).ok_or(Error::Count)?;
        let body = bytes.get(start..end).ok_or(Error::Range {
            section: String::from_utf8_lossy(&label).into_owned(),
            offset,
        })?;
        result.push((label, body));
        // RIFF chunks are word aligned.
        offset = end + (size & 1);
        if offset > bytes.len() {
            // A final odd chunk may omit its pad byte.
            if end == bytes.len() {
                break;
            }
            return Err(Error::Range {
                section: parent.to_string(),
                offset: end,
            });
        }
    }
    Ok(result)
}

fn texture_name(bytes: &[u8]) -> Result<String, Error> {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    let name = std::str::from_utf8(&bytes[..end]).map_err(|_| Error::Text)?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_graphic()) {
        return Err(Error::Text);
    }
    Ok(name.to_string())
}

impl Annotation {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"AGNX" {
            return Err(Error::Signature);
        }
        let declared = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let end = declared.checked_add(8).ok_or(Error::Count)?;
        let body = bytes.get(12..end).ok_or(Error::Range {
            section: "RIFF".to_string(),
            offset: 0,
        })?;
        let mut annotation = Self::default();
        let mut records = 0usize;
        let mut count = |added: usize| -> Result<(), Error> {
            records = records.checked_add(added).ok_or(Error::Count)?;
            if records > MAX_RECORDS {
                return Err(Error::Count);
            }
            Ok(())
        };
        for (label, section) in chunks(body, "AGNX")? {
            match &label {
                b"VERS" => {
                    let mut reader = Reader {
                        bytes: section,
                        offset: 0,
                        section: "VERS",
                    };
                    annotation.version = Some(reader.i32()?);
                }
                b"GBDD" => {
                    let mut reader = Reader {
                        bytes: section,
                        offset: 0,
                        section: "GBDD",
                    };
                    let mut heights = [0; 4];
                    for height in &mut heights {
                        *height = reader.i32()?.clamp(0, 20);
                    }
                    annotation.building_heights = Some(heights);
                }
                b"GBTE" => annotation.building_texture = Some(texture_name(section)?),
                b"RHTE" => annotation.row_house_texture = Some(texture_name(section)?),
                b"GBLD" => {
                    for (label, group) in chunks(section, "GBLD")? {
                        if &label != b"GBLR" {
                            annotation.unknown_sections.push(label);
                            continue;
                        }
                        let mut reader = Reader {
                            bytes: group,
                            offset: 0,
                            section: "GBLR",
                        };
                        let roof = reader.guid()?;
                        if !reader.remaining().is_multiple_of(24) {
                            return Err(Error::Size {
                                section: "GBLR".to_string(),
                                size: group.len(),
                            });
                        }
                        count(reader.remaining() / 24)?;
                        while reader.remaining() > 0 {
                            annotation.buildings.push(Building {
                                roof,
                                footprint: reader.footprint()?,
                            });
                        }
                    }
                }
                b"ROWH" => {
                    if !section.len().is_multiple_of(24) {
                        return Err(Error::Size {
                            section: "ROWH".to_string(),
                            size: section.len(),
                        });
                    }
                    count(section.len() / 24)?;
                    let mut reader = Reader {
                        bytes: section,
                        offset: 0,
                        section: "ROWH",
                    };
                    while reader.remaining() > 0 {
                        annotation.row_houses.push(reader.footprint()?);
                    }
                }
                b"PBLD" => {
                    for (label, group) in chunks(section, "PBLD")? {
                        if &label != b"PBDE" {
                            annotation.unknown_sections.push(label);
                            continue;
                        }
                        let mut reader = Reader {
                            bytes: group,
                            offset: 0,
                            section: "PBDE",
                        };
                        let kind = reader.guid()?;
                        while reader.remaining() > 0 {
                            let _marker = reader.i32()?;
                            let extrusion_width = reader.f32()?;
                            if !(0.0..=1_000.0).contains(&extrusion_width) {
                                return Err(Error::Value);
                            }
                            let vertices = reader.polygon()?;
                            count(1)?;
                            annotation.poly_buildings.push(PolyBuilding {
                                kind,
                                extrusion_width,
                                vertices,
                            });
                        }
                    }
                }
                b"PREG" => {
                    for (label, group) in chunks(section, "PREG")? {
                        if &label != b"PRDE" {
                            annotation.unknown_sections.push(label);
                            continue;
                        }
                        let mut reader = Reader {
                            bytes: group,
                            offset: 0,
                            section: "PRDE",
                        };
                        let kind = reader.guid()?;
                        while reader.remaining() > 0 {
                            let vertices = reader.polygon()?;
                            count(1)?;
                            annotation
                                .vegetation_polys
                                .push(PolyVegetation { kind, vertices });
                        }
                    }
                }
                b"VGRG" => {
                    for (label, group) in chunks(section, "VGRG")? {
                        if &label != b"VGRE" {
                            annotation.unknown_sections.push(label);
                            continue;
                        }
                        let mut reader = Reader {
                            bytes: group,
                            offset: 0,
                            section: "VGRE",
                        };
                        let kind = reader.guid()?;
                        if !reader.remaining().is_multiple_of(16) {
                            return Err(Error::Size {
                                section: "VGRE".to_string(),
                                size: group.len(),
                            });
                        }
                        count(reader.remaining() / 16)?;
                        while reader.remaining() > 0 {
                            annotation.vegetation_rects.push(RectVegetation {
                                kind: Some(kind),
                                position: reader.pair()?,
                                offset: reader.pair()?,
                            });
                        }
                    }
                }
                b"VGRD" => {
                    let mut reader = Reader {
                        bytes: section,
                        offset: 0,
                        section: "VGRD",
                    };
                    let classes = [reader.i32()?, reader.i32()?];
                    let percent_class1 = reader.i32()?;
                    let max_density = reader.i32()?;
                    let mut heights = [[0.0; 2]; 2];
                    for class in &mut heights {
                        for height in class {
                            *height = reader.f32()?;
                            if !(0.0..=200.0).contains(height) {
                                return Err(Error::Value);
                            }
                        }
                    }
                    annotation.fs9_vegetation = Some(Fs9Vegetation {
                        classes,
                        percent_class1: percent_class1.clamp(0, 100),
                        max_density: max_density.clamp(0, 100),
                        heights,
                    });
                }
                b"VGRO" => {
                    if !section.len().is_multiple_of(16) {
                        return Err(Error::Size {
                            section: "VGRO".to_string(),
                            size: section.len(),
                        });
                    }
                    count(section.len() / 16)?;
                    let mut reader = Reader {
                        bytes: section,
                        offset: 0,
                        section: "VGRO",
                    };
                    while reader.remaining() > 0 {
                        annotation.vegetation_rects.push(RectVegetation {
                            kind: None,
                            position: reader.pair()?,
                            offset: reader.pair()?,
                        });
                    }
                }
                b"AGN2" => {
                    for (label, group) in chunks(section, "AGN2")? {
                        if &label != b"A2GE" {
                            annotation.unknown_sections.push(label);
                            continue;
                        }
                        let mut reader = Reader {
                            bytes: group,
                            offset: 0,
                            section: "A2GE",
                        };
                        let guid = reader.guid()?;
                        // Records carry an optional third point; a
                        // length divisible by both sizes is read as
                        // the longer record, which is what the
                        // annotator writes.
                        let record = if reader.remaining().is_multiple_of(24) {
                            24
                        } else if reader.remaining().is_multiple_of(16) {
                            16
                        } else {
                            return Err(Error::Size {
                                section: "A2GE".to_string(),
                                size: group.len(),
                            });
                        };
                        count(reader.remaining() / record)?;
                        while reader.remaining() > 0 {
                            let position = reader.pair()?;
                            let direction = reader.pair()?;
                            let offset = (record == 24).then(|| reader.pair()).transpose()?;
                            annotation.library_objects.push(LibraryObject {
                                guid,
                                position,
                                direction,
                                offset,
                            });
                        }
                    }
                }
                _ => annotation.unknown_sections.push(label),
            }
        }
        Ok(annotation)
    }

    pub fn is_empty(&self) -> bool {
        self.buildings.is_empty()
            && self.row_houses.is_empty()
            && self.poly_buildings.is_empty()
            && self.vegetation_rects.is_empty()
            && self.vegetation_polys.is_empty()
            && self.library_objects.is_empty()
    }
}

/// A land-class texture annotation, from its file name. The
/// terrain texture naming convention is a three digit texture
/// number, a region letter (A through X), a reserved 2, a season
/// code and a variation digit; the autogen annotation for a
/// texture replaces the season code with AN, so 001b2an1.agn
/// annotates texture 001b2su1.bmp and its seasonal siblings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureAnnotation {
    pub number: u16,
    /// Zero based, matching the region in a land-class lookup.
    pub region: u8,
    pub variant: u8,
}

pub fn texture_annotation_from_filename(name: &str) -> Option<TextureAnnotation> {
    let stem = name
        .strip_suffix(".agn")
        .or_else(|| name.strip_suffix(".AGN"))?;
    let bytes = stem.as_bytes();
    if bytes.len() != 8 || !bytes[..3].iter().all(u8::is_ascii_digit) || bytes[4] != b'2' {
        return None;
    }
    let region = bytes[3].to_ascii_lowercase().checked_sub(b'a')?;
    if region >= 24 || !bytes[5..7].eq_ignore_ascii_case(b"an") {
        return None;
    }
    let variant = bytes[7].checked_sub(b'0').filter(|digit| *digit > 0)?;
    let number = stem[..3].parse().ok()?;
    Some(TextureAnnotation {
        number,
        region,
        variant,
    })
}

/// The LOD13 cell (QMID level 15) a photo scenery annotation file
/// applies to, from its name: fifteen base-4 digits interleaving
/// the cell column and row, then "an.agn". Land-class texture
/// annotations have other names and return None.
pub fn cell_from_filename(name: &str) -> Option<Qmid> {
    let stem = name
        .strip_suffix(".agn")
        .or_else(|| name.strip_suffix(".AGN"))?;
    let digits = stem
        .strip_suffix("an")
        .or_else(|| stem.strip_suffix("AN"))?;
    if digits.len() != 15 || !digits.bytes().all(|byte| (b'0'..=b'3').contains(&byte)) {
        return None;
    }
    let (mut u, mut v) = (0u32, 0u32);
    for byte in digits.bytes() {
        let digit = u32::from(byte - b'0');
        u = (u << 1) | (digit & 1);
        v = (v << 1) | (digit >> 1);
    }
    Qmid::new(15, u, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(label: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = label.to_vec();
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn file(sections: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = sections.concat();
        let mut out = b"RIFF".to_vec();
        out.extend(((body.len() + 4) as u32).to_le_bytes());
        out.extend(b"AGNX");
        out.extend(body);
        out
    }

    fn sample() -> Vec<u8> {
        let roof = Uuid::parse_str("5ae04eb6-934c-4f63-bb48-5e7dee601212").unwrap();
        let mut gblr = roof.to_bytes_le().to_vec();
        gblr.extend(floats(&[-0.25, -0.25, 0.1, 0.0, 0.1, 0.05]));
        gblr.extend(floats(&[0.0, 0.1, 0.0, 0.08, -0.06, 0.08]));
        let veg = Uuid::parse_str("e8b937fd-a1f2-4bd5-8548-2c80d30102af").unwrap();
        let mut prde = veg.to_bytes_le().to_vec();
        prde.extend(5i32.to_le_bytes());
        prde.extend(floats(&[0.1, 0.1, 0.4, 0.1, 0.4, 0.4, 0.1, 0.4, 0.1, 0.1]));
        let mut vgre = veg.to_bytes_le().to_vec();
        vgre.extend(floats(&[-0.5, 0.2, 0.3, 0.25]));
        let mut a2ge = roof.to_bytes_le().to_vec();
        a2ge.extend(floats(&[0.1, 0.1, 0.05, 0.0, 0.05, 0.05]));
        let mut pbde = roof.to_bytes_le().to_vec();
        pbde.extend(1i32.to_le_bytes());
        pbde.extend(12.0f32.to_le_bytes());
        pbde.extend(4i32.to_le_bytes());
        pbde.extend(floats(&[0.6, 0.6, 0.8, 0.6, 0.8, 0.8, 0.6, 0.6]));
        file(&[
            chunk(b"VERS", &1091777331i32.to_le_bytes()),
            chunk(
                b"GBDD",
                &[20i32, 10, 0, 0]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>(),
            ),
            chunk(b"GBTE", b"BLDG2\0\0\0"),
            chunk(b"GBLD", &chunk(b"GBLR", &gblr)),
            chunk(b"ROWH", &floats(&[-0.4, 0.3, 0.2, 0.0, 0.2, 0.04])),
            chunk(b"PREG", &chunk(b"PRDE", &prde)),
            chunk(b"VGRG", &chunk(b"VGRE", &vgre)),
            chunk(b"AGN2", &chunk(b"A2GE", &a2ge)),
            chunk(b"PBLD", &chunk(b"PBDE", &pbde)),
            chunk(b"XTRA", &[1, 2, 3]),
        ])
    }

    #[test]
    fn parses_all_documented_sections() {
        let annotation = Annotation::parse(&sample()).unwrap();
        assert_eq!(annotation.version, Some(1091777331));
        assert_eq!(annotation.building_heights, Some([20, 10, 0, 0]));
        assert_eq!(annotation.building_texture.as_deref(), Some("BLDG2"));
        assert_eq!(annotation.buildings.len(), 2);
        assert_eq!(annotation.buildings[0].footprint.position, [-0.25, -0.25]);
        assert_eq!(annotation.buildings[0].footprint.offset, [0.1, 0.05]);
        assert_eq!(annotation.row_houses.len(), 1);
        assert_eq!(annotation.vegetation_polys[0].vertices.len(), 5);
        assert_eq!(annotation.vegetation_rects.len(), 1);
        assert!(annotation.vegetation_rects[0].kind.is_some());
        assert_eq!(annotation.library_objects.len(), 1);
        assert_eq!(annotation.library_objects[0].offset, Some([0.05, 0.05]));
        assert_eq!(annotation.poly_buildings[0].extrusion_width, 12.0);
        assert_eq!(annotation.unknown_sections, [*b"XTRA"]);
        assert!(!annotation.is_empty());
    }

    #[test]
    fn parses_fs9_vegetation_and_short_library_records() {
        let mut vgrd = Vec::new();
        for value in [3i32, 5, 70, 60] {
            vgrd.extend(value.to_le_bytes());
        }
        vgrd.extend(floats(&[6.0, 12.0, 4.0, 9.0]));
        let mut a2ge = Uuid::nil().to_bytes_le().to_vec();
        a2ge.extend(floats(&[0.0, 0.0, 0.1, 0.0]));
        let bytes = file(&[
            chunk(b"VGRD", &vgrd),
            chunk(b"VGRO", &floats(&[-0.5, -0.5, 1.0, 1.0])),
            chunk(b"AGN2", &chunk(b"A2GE", &a2ge)),
        ]);
        let annotation = Annotation::parse(&bytes).unwrap();
        let fs9 = annotation.fs9_vegetation.unwrap();
        assert_eq!(fs9.classes, [3, 5]);
        assert_eq!(fs9.max_density, 60);
        assert_eq!(fs9.heights, [[6.0, 12.0], [4.0, 9.0]]);
        assert_eq!(annotation.vegetation_rects[0].kind, None);
        assert_eq!(annotation.library_objects[0].offset, None);
    }

    #[test]
    fn malformed_input_errors_instead_of_panicking() {
        let bytes = sample();
        for end in 0..bytes.len() {
            // Every strict prefix is truncated somewhere; the RIFF
            // size check or a section range must reject it.
            assert!(Annotation::parse(&bytes[..end]).is_err(), "prefix {end}");
        }
        assert!(matches!(
            Annotation::parse(b"RIFF\x04\0\0\0MDLX"),
            Err(Error::Signature)
        ));
        // NaN coordinate.
        let mut gblr = Uuid::nil().to_bytes_le().to_vec();
        gblr.extend(floats(&[f32::NAN, 0.0, 0.1, 0.0, 0.1, 0.1]));
        let bytes = file(&[chunk(b"GBLD", &chunk(b"GBLR", &gblr))]);
        assert!(matches!(Annotation::parse(&bytes), Err(Error::Value)));
        // Absurd polygon vertex count.
        let mut prde = Uuid::nil().to_bytes_le().to_vec();
        prde.extend(i32::MAX.to_le_bytes());
        let bytes = file(&[chunk(b"PREG", &chunk(b"PRDE", &prde))]);
        assert!(matches!(Annotation::parse(&bytes), Err(Error::Count)));
        // Record size that does not divide the section.
        let bytes = file(&[chunk(b"ROWH", &floats(&[0.0, 0.0, 0.1]))]);
        assert!(matches!(Annotation::parse(&bytes), Err(Error::Size { .. })));
        // Corrupt chunk size.
        let mut bytes = sample();
        bytes[16] = 0xff;
        bytes[17] = 0xff;
        assert!(Annotation::parse(&bytes).is_err());
    }

    #[test]
    fn decodes_lod13_filename_cells() {
        // Documented example: U=7278, V=4049 at level 15.
        let cell = cell_from_filename("001332223121112an.agn").unwrap();
        assert_eq!((cell.level(), cell.u(), cell.v()), (15, 7278, 4049));
        let bounds = cell.bounds();
        assert!((bounds.west - (7278.0 * 0.0146484375 - 180.0)).abs() < 1e-9);
        assert!((bounds.north - (90.0 - 4049.0 * 0.010986328125)).abs() < 1e-9);
        assert!(cell_from_filename("001332223121112AN.AGN").is_some());
        // Land-class texture annotation names carry no cell.
        assert_eq!(cell_from_filename("001b2an1.agn"), None);
        assert_eq!(
            cell_from_filename("003110300100212an.agn").map(|c| c.level()),
            Some(15)
        );
        assert_eq!(cell_from_filename("999332223121112an.agn"), None);
        assert_eq!(cell_from_filename("001332223121112an.bmp"), None);
        // Column beyond the level 15 grid.
        assert_eq!(cell_from_filename("111111111111111an.agn"), None);
    }

    #[test]
    fn decodes_land_class_texture_annotation_names() {
        assert_eq!(
            texture_annotation_from_filename("001b2an1.agn"),
            Some(TextureAnnotation {
                number: 1,
                region: 1,
                variant: 1,
            })
        );
        assert_eq!(
            texture_annotation_from_filename("123X2AN7.AGN"),
            Some(TextureAnnotation {
                number: 123,
                region: 23,
                variant: 7,
            })
        );
        for name in [
            // A seasonal texture name, not an annotation.
            "001b2su1.agn",
            // Regions stop at X, the reserved digit is 2, and
            // variations start at 1.
            "001y2an1.agn",
            "001b3an1.agn",
            "001b2an0.agn",
            "01b2an1.agn",
            "001b2an12.agn",
            "001332223121112an.agn",
        ] {
            assert_eq!(texture_annotation_from_filename(name), None, "{name}");
        }
    }
}
