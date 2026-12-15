//! Persistent index of scanned scenery BGL files, so startup does not
//! re-probe every folder and re-parse every airport file. An entry is
//! reused only while the file size and modification time are unchanged.
//! A missing, corrupt or outdated index is ignored and rebuilt; the
//! index is a cache, never a source of truth.
use esp_formats::bgl::{
    airport::{
        Airport, Apron, DeleteAirport, DeletedRunway, Helipad, Runway, TaxiParking, TaxiPath,
        TaxiPoint,
    },
    qmid::Bounds,
};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"ESPIDX01";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    size: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
}

impl Stamp {
    pub(super) fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        let modified = metadata.modified().ok()?;
        let (mtime_secs, mtime_nanos) = match modified.duration_since(std::time::UNIX_EPOCH) {
            Ok(duration) => (
                i64::try_from(duration.as_secs()).ok()?,
                duration.subsec_nanos(),
            ),
            Err(error) => {
                let duration = error.duration();
                let secs = i64::try_from(duration.as_secs()).ok()?;
                if duration.subsec_nanos() == 0 {
                    (-secs, 0)
                } else {
                    (-secs - 1, 1_000_000_000 - duration.subsec_nanos())
                }
            }
        };
        Some(Self {
            size: metadata.len(),
            mtime_secs,
            mtime_nanos,
        })
    }
}

#[derive(Clone)]
pub(super) struct ObjectEntry {
    pub(super) bounds: Option<Vec<Bounds>>,
    pub(super) library: bool,
}

#[derive(Clone)]
struct Entry {
    stamp: Stamp,
    airports: Vec<Airport>,
    object: Option<ObjectEntry>,
}

pub(super) struct Index {
    path: Option<PathBuf>,
    entries: HashMap<String, Entry>,
    dirty: bool,
    pub(super) hits: usize,
    pub(super) misses: usize,
}

impl Index {
    pub(super) fn disabled() -> Self {
        Self {
            path: None,
            entries: HashMap::new(),
            dirty: false,
            hits: 0,
            misses: 0,
        }
    }

    /// The index at the default cache location, unless
    /// `OPENESP_SCENERY_CACHE` names another file or is `off`.
    pub(super) fn open_default() -> Self {
        match std::env::var_os("OPENESP_SCENERY_CACHE") {
            Some(value) if value == "off" || value == "0" || value == "none" => Self::disabled(),
            Some(value) => Self::open_at(PathBuf::from(value)),
            // Unit tests must not read or write the developer's real cache.
            None if cfg!(test) => Self::disabled(),
            None => match default_path(std::env::consts::OS, |name| std::env::var_os(name)) {
                Some(path) => Self::open_at(path),
                None => Self::disabled(),
            },
        }
    }

    pub(super) fn open_at(path: PathBuf) -> Self {
        let mut index = Self {
            path: Some(path),
            entries: HashMap::new(),
            dirty: false,
            hits: 0,
            misses: 0,
        };
        let path = index.path.as_deref().unwrap();
        match std::fs::read(path) {
            Ok(bytes) => match decode(&bytes) {
                Ok(entries) => index.entries = entries,
                Err(error) => {
                    eprintln!(
                        "scenery: ignoring unreadable scenery index {}: {error}",
                        path.display()
                    );
                    index.dirty = true;
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!(
                    "scenery: ignoring unreadable scenery index {}: {error}",
                    path.display()
                );
            }
        }
        index
    }

    pub(super) fn enabled(&self) -> bool {
        self.path.is_some()
    }

    pub(super) fn key(path: &Path) -> String {
        std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .into_owned()
    }

    /// Cached scan result for a file whose stamp still matches.
    pub(super) fn lookup(
        &mut self,
        key: &str,
        stamp: Option<Stamp>,
    ) -> Option<(Vec<Airport>, Option<ObjectEntry>)> {
        let entry =
            stamp.and_then(|stamp| self.entries.get(key).filter(|entry| entry.stamp == stamp));
        match entry {
            Some(entry) => {
                self.hits += 1;
                Some((entry.airports.clone(), entry.object.clone()))
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    pub(super) fn insert(
        &mut self,
        key: String,
        stamp: Option<Stamp>,
        airports: Vec<Airport>,
        object: Option<ObjectEntry>,
    ) {
        let Some(stamp) = stamp else {
            return;
        };
        self.entries.insert(
            key,
            Entry {
                stamp,
                airports,
                object,
            },
        );
        self.dirty = true;
    }

    /// Drop entries for files that vanished from a scanned directory.
    /// Entries for other directories stay: they may be scanned later.
    pub(super) fn retain_directory(&mut self, directory: &Path, seen: &HashSet<String>) {
        let directory = Self::key(directory);
        let before = self.entries.len();
        self.entries.retain(|key, _| {
            seen.contains(key)
                || Path::new(key)
                    .parent()
                    .is_none_or(|parent| parent.to_string_lossy() != directory.as_str())
        });
        self.dirty |= self.entries.len() != before;
    }

    pub(super) fn report(&self) {
        if self.enabled() && self.hits + self.misses > 0 {
            eprintln!(
                "scenery: index {} cached file(s), {} scanned",
                self.hits, self.misses
            );
        }
    }

    /// Write the index back if it changed. Failure only costs the next
    /// startup a full scan, so it is reported, never fatal.
    pub(super) fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if let Err(error) = write_atomic(&path, &encode(&self.entries)) {
            eprintln!(
                "scenery: could not write scenery index {}: {error}",
                path.display()
            );
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temporary, bytes)?;
    match std::fs::rename(&temporary, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(error)
        }
    }
}

fn default_path(os: &str, get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let base = match os {
        "windows" => get("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| get("USERPROFILE").map(|home| PathBuf::from(home).join("AppData/Local")))?
            .join("openESP"),
        "macos" => PathBuf::from(get("HOME")?).join("Library/Caches/openesp"),
        _ => match get("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
            Some(cache) => PathBuf::from(cache).join("openesp"),
            None => PathBuf::from(get("HOME")?).join(".cache/openesp"),
        },
    };
    Some(base.join("scenery-index.bin"))
}

fn checksum(bytes: &[u8]) -> u64 {
    // FNV-1a; catches truncation and corruption, not tampering.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }
    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }
    fn u16(&mut self, value: u16) {
        self.0.extend(value.to_le_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.0.extend(value.to_le_bytes());
    }
    fn u64(&mut self, value: u64) {
        self.0.extend(value.to_le_bytes());
    }
    fn i64(&mut self, value: i64) {
        self.0.extend(value.to_le_bytes());
    }
    fn f32(&mut self, value: f32) {
        self.u32(value.to_bits());
    }
    fn f64(&mut self, value: f64) {
        self.u64(value.to_bits());
    }
    fn text(&mut self, value: &str) {
        self.u32(value.len() as u32);
        self.0.extend(value.as_bytes());
    }
    fn count<T>(&mut self, values: &[T]) {
        self.u32(values.len() as u32);
    }
}

fn encode(entries: &HashMap<String, Entry>) -> Vec<u8> {
    let mut writer = Writer(Vec::new());
    writer.0.extend(MAGIC);
    writer.u32(VERSION);
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort();
    writer.u32(keys.len() as u32);
    for key in keys {
        let entry = &entries[key];
        writer.text(key);
        writer.u64(entry.stamp.size);
        writer.i64(entry.stamp.mtime_secs);
        writer.u32(entry.stamp.mtime_nanos);
        match &entry.object {
            None => writer.bool(false),
            Some(object) => {
                writer.bool(true);
                writer.bool(object.library);
                match &object.bounds {
                    None => writer.bool(false),
                    Some(bounds) => {
                        writer.bool(true);
                        writer.count(bounds);
                        for bounds in bounds {
                            writer.f64(bounds.north);
                            writer.f64(bounds.south);
                            writer.f64(bounds.west);
                            writer.f64(bounds.east);
                        }
                    }
                }
            }
        }
        writer.count(&entry.airports);
        for airport in &entry.airports {
            encode_airport(&mut writer, airport);
        }
    }
    let sum = checksum(&writer.0);
    writer.u64(sum);
    writer.0
}

fn encode_airport(writer: &mut Writer, airport: &Airport) {
    writer.text(&airport.ident);
    writer.f64(airport.latitude);
    writer.f64(airport.longitude);
    writer.f64(airport.elevation_m);
    writer.count(&airport.runways);
    for runway in &airport.runways {
        writer.u8(runway.primary_number);
        writer.u8(runway.primary_designator);
        writer.u8(runway.secondary_number);
        writer.u8(runway.secondary_designator);
        writer.u16(runway.surface);
        writer.f64(runway.latitude);
        writer.f64(runway.longitude);
        writer.f64(runway.elevation_m);
        writer.f32(runway.length_m);
        writer.f32(runway.width_m);
        writer.f32(runway.heading_deg);
    }
    writer.count(&airport.helipads);
    for pad in &airport.helipads {
        writer.u8(pad.surface);
        writer.u8(pad.kind);
        writer.bool(pad.transparent);
        writer.bool(pad.closed);
        writer.f64(pad.latitude);
        writer.f64(pad.longitude);
        writer.f64(pad.elevation_m);
        writer.f32(pad.length_m);
        writer.f32(pad.width_m);
        writer.f32(pad.heading_deg);
    }
    writer.count(&airport.taxi_points);
    for point in &airport.taxi_points {
        writer.f64(point.latitude);
        writer.f64(point.longitude);
        writer.u8(point.kind);
    }
    writer.count(&airport.taxi_parkings);
    for parking in &airport.taxi_parkings {
        writer.f64(parking.latitude);
        writer.f64(parking.longitude);
        writer.f32(parking.heading_deg);
    }
    writer.count(&airport.taxi_paths);
    for path in &airport.taxi_paths {
        writer.u16(path.start);
        writer.u16(path.end);
        writer.u8(path.kind);
        writer.u8(path.surface);
        writer.f32(path.width_m);
        writer.bool(path.draw_surface);
        writer.bool(path.centerline);
    }
    writer.count(&airport.aprons);
    for apron in &airport.aprons {
        writer.u8(apron.surface);
        writer.bool(apron.draw_surface);
        writer.count(&apron.vertices);
        for (latitude, longitude) in &apron.vertices {
            writer.f64(*latitude);
            writer.f64(*longitude);
        }
        writer.count(&apron.indices);
        for index in &apron.indices {
            writer.u16(*index);
        }
    }
    match &airport.delete {
        None => writer.bool(false),
        Some(delete) => {
            writer.bool(true);
            writer.u16(delete.flags);
            writer.count(&delete.runways);
            for runway in &delete.runways {
                writer.u8(runway.surface);
                writer.u8(runway.primary_number);
                writer.u8(runway.secondary_number);
                writer.u8(runway.primary_designator);
                writer.u8(runway.secondary_designator);
            }
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self
            .offset
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or("index is truncated")?;
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, String> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("index holds an invalid flag".into()),
        }
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_bits(self.u64()?))
    }
    fn text(&mut self) -> Result<String, String> {
        let len = self.count(65_536)?;
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| "index holds invalid text".into())
    }
    /// A list length, capped so a corrupt count cannot force a huge
    /// allocation before the truncation check catches it.
    fn count(&mut self, cap: usize) -> Result<usize, String> {
        let count = self.u32()? as usize;
        if count > cap {
            return Err("index holds an implausible count".into());
        }
        Ok(count)
    }
    fn list<T>(
        &mut self,
        cap: usize,
        mut item: impl FnMut(&mut Self) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        let count = self.count(cap)?;
        let mut values = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            values.push(item(self)?);
        }
        Ok(values)
    }
}

fn decode(bytes: &[u8]) -> Result<HashMap<String, Entry>, String> {
    let (body, sum) = bytes.split_last_chunk::<8>().ok_or("index is truncated")?;
    if checksum(body) != u64::from_le_bytes(*sum) {
        return Err("index checksum does not match".into());
    }
    let mut reader = Reader {
        bytes: body,
        offset: 0,
    };
    if reader.take(8)? != MAGIC {
        return Err("index has an unknown format".into());
    }
    if reader.u32()? != VERSION {
        return Err("index was written by another version".into());
    }
    let count = reader.count(1_000_000)?;
    let mut entries = HashMap::with_capacity(count.min(1024));
    for _ in 0..count {
        let key = reader.text()?;
        let stamp = Stamp {
            size: reader.u64()?,
            mtime_secs: reader.i64()?,
            mtime_nanos: reader.u32()?,
        };
        let object = if reader.bool()? {
            let library = reader.bool()?;
            let bounds = if reader.bool()? {
                Some(reader.list(64, |reader| {
                    Ok(Bounds {
                        north: reader.f64()?,
                        south: reader.f64()?,
                        west: reader.f64()?,
                        east: reader.f64()?,
                    })
                })?)
            } else {
                None
            };
            Some(ObjectEntry { bounds, library })
        } else {
            None
        };
        let airports = reader.list(100_000, decode_airport)?;
        entries.insert(
            key,
            Entry {
                stamp,
                airports,
                object,
            },
        );
    }
    if reader.offset != body.len() {
        return Err("index has trailing data".into());
    }
    Ok(entries)
}

fn decode_airport(reader: &mut Reader<'_>) -> Result<Airport, String> {
    Ok(Airport {
        ident: reader.text()?,
        latitude: reader.f64()?,
        longitude: reader.f64()?,
        elevation_m: reader.f64()?,
        runways: reader.list(10_000, |reader| {
            Ok(Runway {
                primary_number: reader.u8()?,
                primary_designator: reader.u8()?,
                secondary_number: reader.u8()?,
                secondary_designator: reader.u8()?,
                surface: reader.u16()?,
                latitude: reader.f64()?,
                longitude: reader.f64()?,
                elevation_m: reader.f64()?,
                length_m: reader.f32()?,
                width_m: reader.f32()?,
                heading_deg: reader.f32()?,
            })
        })?,
        helipads: reader.list(10_000, |reader| {
            Ok(Helipad {
                surface: reader.u8()?,
                kind: reader.u8()?,
                transparent: reader.bool()?,
                closed: reader.bool()?,
                latitude: reader.f64()?,
                longitude: reader.f64()?,
                elevation_m: reader.f64()?,
                length_m: reader.f32()?,
                width_m: reader.f32()?,
                heading_deg: reader.f32()?,
            })
        })?,
        taxi_points: reader.list(1_000_000, |reader| {
            Ok(TaxiPoint {
                latitude: reader.f64()?,
                longitude: reader.f64()?,
                kind: reader.u8()?,
            })
        })?,
        taxi_parkings: reader.list(1_000_000, |reader| {
            Ok(TaxiParking {
                latitude: reader.f64()?,
                longitude: reader.f64()?,
                heading_deg: reader.f32()?,
            })
        })?,
        taxi_paths: reader.list(1_000_000, |reader| {
            Ok(TaxiPath {
                start: reader.u16()?,
                end: reader.u16()?,
                kind: reader.u8()?,
                surface: reader.u8()?,
                width_m: reader.f32()?,
                draw_surface: reader.bool()?,
                centerline: reader.bool()?,
            })
        })?,
        aprons: reader.list(100_000, |reader| {
            Ok(Apron {
                surface: reader.u8()?,
                draw_surface: reader.bool()?,
                vertices: reader.list(1_000_000, |reader| Ok((reader.f64()?, reader.f64()?)))?,
                indices: reader.list(1_000_000, |reader| reader.u16())?,
            })
        })?,
        delete: if reader.bool()? {
            Some(DeleteAirport {
                flags: reader.u16()?,
                runways: reader.list(10_000, |reader| {
                    Ok(DeletedRunway {
                        surface: reader.u8()?,
                        primary_number: reader.u8()?,
                        secondary_number: reader.u8()?,
                        primary_designator: reader.u8()?,
                        secondary_designator: reader.u8()?,
                    })
                })?,
            })
        } else {
            None
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn airport() -> Airport {
        Airport {
            ident: "LTFO".into(),
            latitude: 41.168,
            longitude: 40.835,
            elevation_m: 12.5,
            runways: vec![Runway {
                primary_number: 6,
                primary_designator: 0,
                secondary_number: 24,
                secondary_designator: 0,
                surface: 1,
                latitude: 41.168,
                longitude: 40.835,
                elevation_m: 12.5,
                length_m: 3000.0,
                width_m: 45.0,
                heading_deg: 60.0,
            }],
            helipads: vec![Helipad {
                surface: 1,
                kind: 1,
                transparent: true,
                closed: false,
                latitude: 41.17,
                longitude: 40.84,
                elevation_m: 12.5,
                length_m: 30.0,
                width_m: 20.0,
                heading_deg: 0.0,
            }],
            taxi_points: vec![TaxiPoint {
                latitude: 41.168,
                longitude: 40.835,
                kind: 1,
            }],
            taxi_parkings: vec![TaxiParking {
                latitude: 41.169,
                longitude: 40.836,
                heading_deg: 90.0,
            }],
            taxi_paths: vec![TaxiPath {
                start: 0,
                end: 0,
                kind: 3,
                surface: 1,
                width_m: 20.0,
                draw_surface: true,
                centerline: true,
            }],
            aprons: vec![Apron {
                surface: 1,
                draw_surface: true,
                vertices: vec![(41.168, 40.835), (41.169, 40.836)],
                indices: vec![0, 1, 0],
            }],
            delete: Some(DeleteAirport {
                flags: 1 << 2,
                runways: vec![DeletedRunway {
                    surface: 1,
                    primary_number: 18,
                    secondary_number: 36,
                    primary_designator: 0,
                    secondary_designator: 0,
                }],
            }),
        }
    }

    #[test]
    fn index_round_trips_airports_bounds_and_stamps() {
        let stamp = Stamp {
            size: 1234,
            mtime_secs: 1_700_000_000,
            mtime_nanos: 42,
        };
        let mut entries = HashMap::new();
        entries.insert(
            "/scenery/airport.bgl".to_owned(),
            Entry {
                stamp,
                airports: vec![airport()],
                object: Some(ObjectEntry {
                    bounds: Some(vec![Bounds {
                        north: 42.0,
                        south: 41.0,
                        west: 40.0,
                        east: 41.0,
                    }]),
                    library: true,
                }),
            },
        );
        entries.insert(
            "/scenery/terrain.bgl".to_owned(),
            Entry {
                stamp,
                airports: vec![],
                object: None,
            },
        );
        let decoded = decode(&encode(&entries)).unwrap();
        assert_eq!(decoded.len(), 2);
        let entry = &decoded["/scenery/airport.bgl"];
        assert_eq!(entry.stamp, stamp);
        assert_eq!(entry.airports, [airport()]);
        let object = entry.object.as_ref().unwrap();
        assert!(object.library);
        assert_eq!(object.bounds.as_ref().unwrap()[0].north, 42.0);
        assert!(decoded["/scenery/terrain.bgl"].object.is_none());
    }

    #[test]
    fn corrupt_indexes_are_rejected() {
        let mut entries = HashMap::new();
        entries.insert(
            "/a.bgl".to_owned(),
            Entry {
                stamp: Stamp {
                    size: 1,
                    mtime_secs: 2,
                    mtime_nanos: 3,
                },
                airports: vec![airport()],
                object: None,
            },
        );
        let bytes = encode(&entries);
        assert!(decode(&[]).is_err());
        assert!(decode(b"not an index at all").is_err());
        assert!(decode(&bytes[..bytes.len() / 2]).is_err());
        let mut flipped = bytes.clone();
        flipped[20] ^= 0xff;
        assert!(decode(&flipped).is_err());
        // A future version with a valid checksum is still not read.
        let mut future = bytes[..bytes.len() - 8].to_vec();
        future[8..12].copy_from_slice(&99u32.to_le_bytes());
        let sum = checksum(&future);
        future.extend(sum.to_le_bytes());
        assert!(decode(&future).is_err());
    }

    #[test]
    fn lookup_requires_size_and_mtime_to_match() {
        let mut index = Index::disabled();
        let stamp = Stamp {
            size: 10,
            mtime_secs: 20,
            mtime_nanos: 30,
        };
        index.insert("a.bgl".into(), Some(stamp), vec![airport()], None);
        assert!(index.lookup("a.bgl", Some(stamp)).is_some());
        assert!(
            index
                .lookup("a.bgl", Some(Stamp { size: 11, ..stamp }))
                .is_none()
        );
        assert!(
            index
                .lookup(
                    "a.bgl",
                    Some(Stamp {
                        mtime_secs: 21,
                        ..stamp
                    })
                )
                .is_none()
        );
        assert!(
            index
                .lookup(
                    "a.bgl",
                    Some(Stamp {
                        mtime_nanos: 31,
                        ..stamp
                    })
                )
                .is_none()
        );
        assert!(index.lookup("a.bgl", None).is_none());
        assert!(index.lookup("missing.bgl", Some(stamp)).is_none());
        assert_eq!((index.hits, index.misses), (1, 5));
    }

    #[test]
    fn default_path_follows_platform_cache_dirs() {
        let env = |pairs: &[(&str, &str)]| {
            let pairs: Vec<(String, OsString)> = pairs
                .iter()
                .map(|(name, value)| (name.to_string(), OsString::from(value)))
                .collect();
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.clone())
            }
        };
        assert_eq!(
            default_path(
                "windows",
                env(&[("LOCALAPPDATA", "C:\\Users\\u\\AppData\\Local")])
            ),
            Some(PathBuf::from(
                "C:\\Users\\u\\AppData\\Local/openESP/scenery-index.bin"
            ))
        );
        assert_eq!(
            default_path("macos", env(&[("HOME", "/Users/u")])),
            Some(PathBuf::from(
                "/Users/u/Library/Caches/openesp/scenery-index.bin"
            ))
        );
        assert_eq!(
            default_path(
                "linux",
                env(&[("XDG_CACHE_HOME", "/tmp/cache"), ("HOME", "/home/u")])
            ),
            Some(PathBuf::from("/tmp/cache/openesp/scenery-index.bin"))
        );
        assert_eq!(
            default_path("linux", env(&[("HOME", "/home/u")])),
            Some(PathBuf::from("/home/u/.cache/openesp/scenery-index.bin"))
        );
        assert_eq!(default_path("linux", env(&[])), None);
        assert_eq!(default_path("windows", env(&[])), None);
    }
}
