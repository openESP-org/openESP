//! VOR/ILS, NDB and waypoint records in FSX and Prepar3D BGL
//! sections 0x13, 0x17 and 0x22. Layouts follow the documented
//! record formats: a 40-byte fixed part for VOR/ILS and NDB (the
//! ILS localizer, glide slope and DME follow as subrecords), and a
//! 28-byte fixed part for waypoints, whose route entries after it
//! are not decoded. Waypoints also appear as airport subrecords.

use super::{
    Bgl, Directory, Error,
    airport::{ident, position, region},
    range,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Vor {
    pub ident: String,
    pub region: String,
    pub latitude: f64,
    pub longitude: f64,
    pub elevation_m: f64,
    pub frequency_hz: u32,
    pub range_m: f32,
    pub mag_var_deg: f32,
    /// 1 terminal, 2 low, 3 high, 4 ILS, 5 VOT.
    pub kind: u8,
    pub flags: u8,
    pub localizer: Option<Localizer>,
    pub glide_slope: Option<GlideSlope>,
    pub dme: Option<Dme>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Localizer {
    pub runway_number: u8,
    pub runway_designator: u8,
    pub heading_deg: f32,
    pub beam_width_deg: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GlideSlope {
    pub latitude: f64,
    pub longitude: f64,
    pub elevation_m: f64,
    pub range_m: f32,
    pub pitch_deg: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dme {
    pub latitude: f64,
    pub longitude: f64,
    pub elevation_m: f64,
    pub range_m: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ndb {
    pub ident: String,
    pub region: String,
    pub latitude: f64,
    pub longitude: f64,
    pub elevation_m: f64,
    pub frequency_hz: u32,
    pub range_m: f32,
    pub mag_var_deg: f32,
    /// 0 compass point, 1 MH, 2 H, 3 HH.
    pub kind: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Waypoint {
    pub ident: String,
    pub region: String,
    pub latitude: f64,
    pub longitude: f64,
    pub mag_var_deg: f32,
    /// 1 named, 2 unnamed, 3 VOR, 4 NDB, 5 off route, 6 IAF, 7 FAF.
    pub kind: u8,
}

fn u16_at(data: &[u8], offset: usize) -> Result<u16, Error> {
    Ok(u16::from_le_bytes(
        range(data, offset as u64, 2)?.try_into().unwrap(),
    ))
}
fn u32_at(data: &[u8], offset: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        range(data, offset as u64, 4)?.try_into().unwrap(),
    ))
}
fn f32_at(data: &[u8], offset: usize) -> Result<f32, Error> {
    Ok(f32::from_bits(u32_at(data, offset)?))
}

/// Consecutive records in one subsection, as (kind, record) pairs.
fn records(data: &[u8]) -> Result<Vec<(u16, &[u8])>, Error> {
    let mut records = Vec::new();
    let mut offset = 0;
    while offset < data.len() {
        let kind = u16_at(data, offset)?;
        let size = u32_at(data, offset + 2)? as usize;
        if size < 6 {
            return Err(Error::RecordSize {
                offset,
                size: size as u32,
            });
        }
        records.push((kind, range(data, offset as u64, size as u64)?));
        offset += size;
    }
    Ok(records)
}

fn vor(record: &[u8]) -> Result<Vor, Error> {
    range(record, 0, 40)?;
    let (latitude, longitude, elevation_m) = position(record, 8)?;
    let mut station = Vor {
        ident: ident(u32_at(record, 32)?),
        region: region(u32_at(record, 36)? & 0x7ff),
        latitude,
        longitude,
        elevation_m,
        frequency_hz: u32_at(record, 20)?,
        range_m: f32_at(record, 24)?,
        mag_var_deg: f32_at(record, 28)?,
        kind: record[6],
        flags: record[7],
        localizer: None,
        glide_slope: None,
        dme: None,
    };
    for (kind, child) in records(&record[40..])? {
        match kind {
            0x0014 => {
                range(child, 0, 16)?;
                station.localizer = Some(Localizer {
                    runway_number: child[6],
                    runway_designator: child[7],
                    heading_deg: f32_at(child, 8)?,
                    beam_width_deg: f32_at(child, 12)?,
                });
            }
            0x0015 => {
                range(child, 0, 28)?;
                let (latitude, longitude, elevation_m) = position(child, 8)?;
                station.glide_slope = Some(GlideSlope {
                    latitude,
                    longitude,
                    elevation_m,
                    range_m: f32_at(child, 20)?,
                    pitch_deg: f32_at(child, 24)?,
                });
            }
            0x0016 => {
                range(child, 0, 24)?;
                let (latitude, longitude, elevation_m) = position(child, 8)?;
                station.dme = Some(Dme {
                    latitude,
                    longitude,
                    elevation_m,
                    range_m: f32_at(child, 20)?,
                });
            }
            _ => {}
        }
    }
    Ok(station)
}

fn ndb(record: &[u8]) -> Result<Ndb, Error> {
    range(record, 0, 40)?;
    let (latitude, longitude, elevation_m) = position(record, 12)?;
    Ok(Ndb {
        ident: ident(u32_at(record, 32)?),
        region: region(u32_at(record, 36)? & 0x7ff),
        latitude,
        longitude,
        elevation_m,
        frequency_hz: u32_at(record, 8)?,
        range_m: f32_at(record, 24)?,
        mag_var_deg: f32_at(record, 28)?,
        kind: u16_at(record, 6)?,
    })
}

pub(super) fn waypoint(record: &[u8]) -> Result<Waypoint, Error> {
    range(record, 0, 28)?;
    let longitude = f64::from(u32_at(record, 8)?) * (360.0 / 805_306_368.0) - 180.0;
    let latitude = 90.0 - f64::from(u32_at(record, 12)?) * (180.0 / 536_870_912.0);
    Ok(Waypoint {
        ident: ident(u32_at(record, 20)?),
        region: region(u32_at(record, 24)? & 0x7ff),
        latitude,
        longitude,
        mag_var_deg: f32_at(record, 16)?,
        kind: record[6],
    })
}

impl Bgl<'_> {
    fn section_records<T>(
        &self,
        section_kind: u32,
        record_kind: u16,
        parse: fn(&[u8]) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let mut found = Vec::new();
        for section in self
            .sections
            .iter()
            .filter(|section| section.kind == section_kind)
        {
            let chunks: Vec<&[u8]> = match &section.directory {
                Directory::Direct(subsections) => {
                    subsections.iter().map(|s| s.records.data).collect()
                }
                Directory::Indirect { records, .. } => {
                    records.iter().map(|record| record.data).collect()
                }
                Directory::Unknown => Vec::new(),
            };
            for chunk in chunks {
                for (kind, record) in records(chunk)? {
                    if kind == record_kind {
                        found.push(parse(record)?);
                    }
                }
            }
        }
        Ok(found)
    }

    pub fn vors(&self) -> Result<Vec<Vor>, Error> {
        self.section_records(0x13, 0x0013, vor)
    }

    pub fn ndbs(&self) -> Result<Vec<Ndb>, Error> {
        self.section_records(0x17, 0x0017, ndb)
    }

    /// Enroute waypoints from waypoint sections. Terminal
    /// waypoints ride inside airport records; see
    /// `Airport::waypoints`.
    pub fn waypoints(&self) -> Result<Vec<Waypoint>, Error> {
        self.section_records(0x22, 0x0022, waypoint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(text: &str) -> u32 {
        text.bytes().fold(0, |value, byte| {
            value * 38
                + match byte {
                    b'0'..=b'9' => u32::from(byte - b'0') + 2,
                    _ => u32::from(byte - b'A') + 12,
                }
        })
    }
    fn lon(lat_lon: f64) -> u32 {
        ((lat_lon + 180.0) * (805_306_368.0 / 360.0)) as u32
    }
    fn lat(latitude: f64) -> u32 {
        ((90.0 - latitude) * (536_870_912.0 / 180.0)) as u32
    }
    fn record(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut bytes = kind.to_le_bytes().to_vec();
        bytes.extend(((body.len() + 6) as u32).to_le_bytes());
        bytes.extend(body);
        bytes
    }
    fn put32(body: &mut [u8], offset: usize, value: u32) {
        body[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn vor_record() -> Vec<u8> {
        let mut body = vec![0u8; 34];
        body[0] = 4; // ILS
        body[1] = 0x1d;
        put32(&mut body, 2, lon(28.75));
        put32(&mut body, 6, lat(41.25));
        put32(&mut body, 10, 100_000);
        put32(&mut body, 14, 110_300_000);
        put32(&mut body, 18, 40_000f32.to_bits());
        put32(&mut body, 22, 5.5f32.to_bits());
        put32(&mut body, 26, encode("ILTF") << 5 | 2);
        put32(&mut body, 30, encode("LT"));
        let mut bytes = record(0x13, &body);
        let mut localizer = vec![0u8; 10];
        localizer[0] = 34;
        localizer[1] = 1;
        put32(&mut localizer, 2, 344.0f32.to_bits());
        put32(&mut localizer, 6, 3.0f32.to_bits());
        bytes.extend(record(0x14, &localizer));
        let mut glide = vec![0u8; 22];
        put32(&mut glide, 2, lon(28.76));
        put32(&mut glide, 6, lat(41.26));
        put32(&mut glide, 10, 90_000);
        put32(&mut glide, 14, 18_000f32.to_bits());
        put32(&mut glide, 18, 3.0f32.to_bits());
        bytes.extend(record(0x15, &glide));
        let mut dme = vec![0u8; 18];
        put32(&mut dme, 2, lon(28.77));
        put32(&mut dme, 6, lat(41.27));
        put32(&mut dme, 10, 95_000);
        put32(&mut dme, 14, 40_000f32.to_bits());
        bytes.extend(record(0x16, &dme));
        let name = record(0x19, b"ISTANBUL\0\0\0\0");
        bytes.extend(name);
        // The outer size covers the subrecords.
        let size = bytes.len() as u32;
        bytes[2..6].copy_from_slice(&size.to_le_bytes());
        bytes
    }

    fn ndb_record() -> Vec<u8> {
        let mut body = vec![0u8; 34];
        body[..2].copy_from_slice(&2u16.to_le_bytes());
        put32(&mut body, 2, 362_000);
        put32(&mut body, 6, lon(29.0));
        put32(&mut body, 10, lat(41.0));
        put32(&mut body, 14, 50_000);
        put32(&mut body, 18, 50_000f32.to_bits());
        put32(&mut body, 22, (-4.0f32).to_bits());
        put32(&mut body, 26, encode("BK") << 5 | 3);
        put32(&mut body, 30, encode("LT"));
        record(0x17, &body)
    }

    fn waypoint_record() -> Vec<u8> {
        let mut body = vec![0u8; 22];
        body[0] = 1;
        put32(&mut body, 2, lon(29.5));
        put32(&mut body, 6, lat(41.5));
        put32(&mut body, 10, 4.25f32.to_bits());
        put32(&mut body, 14, encode("MARNR") << 5 | 5);
        put32(&mut body, 18, encode("LT"));
        record(0x22, &body)
    }

    /// One direct subsection per section, payloads after the tables.
    fn file(sections: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let header = 56 + sections.len() * 20;
        let mut bytes = vec![0u8; header];
        let put = |bytes: &mut [u8], offset: usize, value: u32| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        put(&mut bytes, 0, 0x19920201);
        put(&mut bytes, 4, 56);
        put(&mut bytes, 16, 0x08051803);
        put(&mut bytes, 20, sections.len() as u32);
        let mut directory = header;
        for (index, (kind, _)) in sections.iter().enumerate() {
            let entry = 56 + index * 20;
            put(&mut bytes, entry, *kind);
            put(&mut bytes, entry + 4, 1);
            put(&mut bytes, entry + 8, 1);
            put(&mut bytes, entry + 12, directory as u32);
            put(&mut bytes, entry + 16, 16);
            directory += 16;
        }
        let mut offset = header + sections.len() * 16;
        for (_, data) in sections {
            let mut subsection = vec![0u8; 16];
            put(&mut subsection, 4, 1);
            put(&mut subsection, 8, offset as u32);
            put(&mut subsection, 12, data.len() as u32);
            bytes.extend(subsection);
            offset += data.len();
        }
        for (_, data) in sections {
            bytes.extend(data);
        }
        bytes
    }

    #[test]
    fn reads_vor_ndb_and_waypoint_sections() {
        let bytes = file(&[
            (0x13, vor_record()),
            (0x17, ndb_record()),
            (0x22, waypoint_record()),
        ]);
        let bgl = Bgl::parse(&bytes).unwrap();
        let vors = bgl.vors().unwrap();
        assert_eq!(vors.len(), 1);
        let station = &vors[0];
        assert_eq!(station.ident, "ILTF");
        assert_eq!(station.region, "LT");
        assert!((station.latitude - 41.25).abs() < 0.001);
        assert!((station.longitude - 28.75).abs() < 0.001);
        assert_eq!(station.elevation_m, 100.0);
        assert_eq!(station.frequency_hz, 110_300_000);
        assert_eq!(station.kind, 4);
        assert_eq!(station.localizer.as_ref().unwrap().heading_deg, 344.0);
        assert_eq!(station.localizer.as_ref().unwrap().runway_number, 34);
        let glide = station.glide_slope.as_ref().unwrap();
        assert_eq!(glide.pitch_deg, 3.0);
        assert_eq!(glide.elevation_m, 90.0);
        assert!(station.dme.is_some());

        let ndbs = bgl.ndbs().unwrap();
        assert_eq!(ndbs.len(), 1);
        assert_eq!(ndbs[0].ident, "BK");
        assert_eq!(ndbs[0].region, "LT");
        assert_eq!(ndbs[0].frequency_hz, 362_000);
        assert_eq!(ndbs[0].kind, 2);
        assert_eq!(ndbs[0].mag_var_deg, -4.0);

        let waypoints = bgl.waypoints().unwrap();
        assert_eq!(waypoints.len(), 1);
        assert_eq!(waypoints[0].ident, "MARNR");
        assert_eq!(waypoints[0].region, "LT");
        assert_eq!(waypoints[0].mag_var_deg, 4.25);
        assert!((waypoints[0].latitude - 41.5).abs() < 0.001);
    }

    #[test]
    fn rejects_truncated_and_undersized_nav_records() {
        let mut short = vor_record();
        short.truncate(30);
        short[2..6].copy_from_slice(&30u32.to_le_bytes());
        assert!(vor(&short).is_err());
        let mut bad_child = vor_record();
        let size = bad_child.len() as u32;
        bad_child[42..46].copy_from_slice(&5u32.to_le_bytes());
        bad_child[2..6].copy_from_slice(&size.to_le_bytes());
        assert!(vor(&bad_child).is_err());
        assert!(ndb(&ndb_record()[..20]).is_err());
        assert!(waypoint(&waypoint_record()[..20]).is_err());
        // Unknown records in a section are skipped, not fatal.
        let bytes = file(&[(0x17, record(0x99, &[1, 2, 3, 4]))]);
        assert!(Bgl::parse(&bytes).unwrap().ndbs().unwrap().is_empty());
    }
}
