//! Exclusion rectangles (section 0x2e): areas where scenery objects from
//! lower-priority scenery are removed.
use super::{Bgl, Directory, Error, range};

#[derive(Debug, Clone, PartialEq)]
pub struct Exclusion {
    pub flags: u16,
    pub north: f64,
    pub south: f64,
    pub west: f64,
    pub east: f64,
}

impl Exclusion {
    fn excludes(&self, bit: u16) -> bool {
        self.flags & 0x0008 != 0 || self.flags & (1 << bit) != 0
    }

    pub fn excludes_beacon(&self) -> bool {
        self.excludes(4)
    }

    pub fn excludes_effect(&self) -> bool {
        self.excludes(5)
    }

    pub fn excludes_library(&self) -> bool {
        self.excludes(7)
    }

    pub fn excludes_windsock(&self) -> bool {
        self.excludes(10)
    }

    pub fn contains(&self, latitude: f64, longitude: f64) -> bool {
        if !(self.south..=self.north).contains(&latitude) {
            return false;
        }
        if self.west <= self.east {
            (self.west..=self.east).contains(&longitude)
        } else {
            // The rectangle crosses the antimeridian.
            longitude >= self.west || longitude <= self.east
        }
    }
}

fn longitude(data: &[u8], offset: usize) -> Result<f64, Error> {
    let raw = u32::from_le_bytes(range(data, offset as u64, 4)?.try_into().unwrap());
    Ok(f64::from(raw) * (360.0 / 805_306_368.0) - 180.0)
}

fn latitude(data: &[u8], offset: usize) -> Result<f64, Error> {
    let raw = u32::from_le_bytes(range(data, offset as u64, 4)?.try_into().unwrap());
    Ok(90.0 - f64::from(raw) * (180.0 / 536_870_912.0))
}

/// Parse consecutive 20-byte exclusion records in one BGL subsection.
pub fn parse(data: &[u8]) -> Result<Vec<Exclusion>, Error> {
    if !data.len().is_multiple_of(20) {
        return Err(Error::RecordSize {
            offset: data.len() - data.len() % 20,
            size: (data.len() % 20) as u32,
        });
    }
    data.as_chunks::<20>()
        .0
        .iter()
        .map(|record| {
            let north = latitude(record, 8)?;
            let south = latitude(record, 16)?;
            Ok(Exclusion {
                flags: u16::from_le_bytes(record[..2].try_into().unwrap()),
                north: north.max(south),
                south: north.min(south),
                west: longitude(record, 4)?,
                east: longitude(record, 12)?,
            })
        })
        .collect()
}

impl Bgl<'_> {
    pub fn exclusions(&self) -> Result<Vec<Exclusion>, Error> {
        let mut exclusions = Vec::new();
        for section in self.sections.iter().filter(|section| section.kind == 0x2e) {
            match &section.directory {
                Directory::Direct(subsections) => {
                    for subsection in subsections {
                        exclusions.extend(parse(subsection.records.data)?);
                    }
                }
                Directory::Indirect { records, .. } => {
                    for record in records {
                        exclusions.extend(parse(record.data)?);
                    }
                }
                Directory::Unknown => {}
            }
        }
        Ok(exclusions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(flags: u16, west: f64, north: f64, east: f64, south: f64) -> Vec<u8> {
        let lon = |value: f64| ((value + 180.0) / 360.0 * 805_306_368.0) as u32;
        let lat = |value: f64| ((90.0 - value) / 180.0 * 536_870_912.0) as u32;
        let mut bytes = flags.to_le_bytes().to_vec();
        bytes.extend([0, 0]);
        bytes.extend(lon(west).to_le_bytes());
        bytes.extend(lat(north).to_le_bytes());
        bytes.extend(lon(east).to_le_bytes());
        bytes.extend(lat(south).to_le_bytes());
        bytes
    }

    #[test]
    fn decodes_flags_and_bounds() {
        let mut bytes = record(0x0008, 20.0, 10.0, 21.0, 9.0);
        bytes.extend(record(1 << 7, -1.0, 1.0, 1.0, -1.0));
        let exclusions = parse(&bytes).unwrap();
        assert_eq!(exclusions.len(), 2);
        let all = &exclusions[0];
        assert!(all.excludes_library() && all.excludes_windsock());
        assert!(all.excludes_beacon() && all.excludes_effect());
        assert!((all.west - 20.0).abs() < 1e-6 && (all.east - 21.0).abs() < 1e-6);
        assert!((all.north - 10.0).abs() < 1e-6 && (all.south - 9.0).abs() < 1e-6);
        assert!(all.contains(9.5, 20.5));
        assert!(!all.contains(10.5, 20.5));
        assert!(!all.contains(9.5, 21.5));
        let library = &exclusions[1];
        assert!(library.excludes_library());
        assert!(!library.excludes_windsock() && !library.excludes_beacon());
        assert!(parse(&bytes[..21]).is_err());
        assert!(parse(&[]).unwrap().is_empty());
    }

    #[test]
    fn contains_across_the_antimeridian() {
        let exclusions = parse(&record(0x0008, 179.0, 1.0, -179.0, -1.0)).unwrap();
        assert!(exclusions[0].contains(0.0, 179.5));
        assert!(exclusions[0].contains(0.0, -179.5));
        assert!(!exclusions[0].contains(0.0, 0.0));
    }
}
