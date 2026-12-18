//! The rolling cache: a byte-budgeted on-disk tile store with LRU
//! eviction, pinning for the tiles under the aircraft, and a route
//! prefetch planner. Only sources whose licence permits local storage
//! may enter it; the source registry carries that policy and `put`
//! enforces it, so a stream-only source cannot be cached by accident.

use anyhow::{Context, Result, ensure};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::source::{CachePolicy, Source};
use crate::tile::TileId;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileKey {
    pub source: String,
    pub tile: TileId,
}

impl TileKey {
    pub fn new(source: &Source, tile: TileId) -> Self {
        Self {
            source: source.id.to_string(),
            tile,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CacheStats {
    pub tiles: usize,
    pub bytes: u64,
    pub budget_bytes: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

struct Entry {
    bytes: u64,
    last_access: u64,
    pinned: bool,
}

pub struct RollingCache {
    dir: PathBuf,
    budget_bytes: u64,
    entries: HashMap<TileKey, Entry>,
    clock: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl RollingCache {
    /// Open (or create) a cache directory and rebuild the index from
    /// the tile files already there, so a restart keeps the cache.
    pub fn open(dir: &Path, budget_bytes: u64) -> Result<Self> {
        std::fs::create_dir_all(dir).context("creating rolling cache")?;
        let mut cache = Self {
            dir: dir.to_path_buf(),
            budget_bytes,
            entries: HashMap::new(),
            clock: now_unix(),
            hits: 0,
            misses: 0,
            evictions: 0,
        };
        cache.scan()?;
        cache.evict_to_budget()?;
        Ok(cache)
    }

    fn scan(&mut self) -> Result<()> {
        for source_dir in read_dirs(&self.dir)? {
            let source = source_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            for zoom_dir in read_dirs(&source_dir)? {
                let Some(zoom) = zoom_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.parse::<u8>().ok())
                else {
                    continue;
                };
                for x_dir in read_dirs(&zoom_dir)? {
                    let Some(x) = x_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .and_then(|n| n.parse::<u32>().ok())
                    else {
                        continue;
                    };
                    for file in std::fs::read_dir(&x_dir).into_iter().flatten().flatten() {
                        let path = file.path();
                        let Some(y) = path
                            .file_stem()
                            .and_then(|n| n.to_str())
                            .and_then(|n| n.parse::<u32>().ok())
                        else {
                            continue;
                        };
                        let Ok(tile) = TileId::new(zoom, x, y) else {
                            continue;
                        };
                        let meta = file.metadata().ok();
                        let bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                        let accessed = meta
                            .and_then(|m| m.modified().ok())
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        self.entries.insert(
                            TileKey {
                                source: source.clone(),
                                tile,
                            },
                            Entry {
                                bytes,
                                last_access: accessed,
                                pinned: false,
                            },
                        );
                    }
                }
            }
        }
        Ok(())
    }

    fn path_for(&self, key: &TileKey, extension: &str) -> PathBuf {
        self.dir
            .join(&key.source)
            .join(key.tile.zoom.to_string())
            .join(key.tile.x.to_string())
            .join(format!("{}.{}", key.tile.y, extension))
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.max(now_unix()) + 1;
        self.clock
    }

    pub fn contains(&self, key: &TileKey) -> bool {
        self.entries.contains_key(key)
    }

    pub fn get(&mut self, key: &TileKey, extension: &str) -> Option<Vec<u8>> {
        if !self.entries.contains_key(key) {
            self.misses += 1;
            return None;
        }
        match std::fs::read(self.path_for(key, extension)) {
            Ok(bytes) => {
                self.hits += 1;
                let tick = self.tick();
                if let Some(entry) = self.entries.get_mut(key) {
                    entry.last_access = tick;
                }
                Some(bytes)
            }
            Err(_) => {
                self.entries.remove(key);
                self.misses += 1;
                None
            }
        }
    }

    /// Store a tile, then evict least-recently-used unpinned tiles
    /// until the budget fits. Refuses sources whose terms do not
    /// permit a rolling cache.
    pub fn put(&mut self, source: &Source, tile: TileId, bytes: &[u8]) -> Result<()> {
        ensure!(
            source.cache_policy == CachePolicy::RollingCache,
            "source {} does not permit rolling-cache storage",
            source.id
        );
        ensure!(
            (bytes.len() as u64) <= self.budget_bytes,
            "tile larger than whole cache budget"
        );
        let key = TileKey::new(source, tile);
        let path = self.path_for(&key, source.extension);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).context("creating cache tile directory")?;
        }
        // Write beside then rename, so a crash never leaves a torn tile.
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, bytes).context("writing cache tile")?;
        std::fs::rename(&tmp, &path).context("publishing cache tile")?;
        let tick = self.tick();
        let pinned = self.entries.get(&key).is_some_and(|e| e.pinned);
        self.entries.insert(
            key,
            Entry {
                bytes: bytes.len() as u64,
                last_access: tick,
                pinned,
            },
        );
        self.evict_to_budget()
    }

    pub fn pin(&mut self, keys: &HashSet<TileKey>) {
        for (key, entry) in &mut self.entries {
            entry.pinned = keys.contains(key);
        }
    }

    fn total_bytes(&self) -> u64 {
        self.entries.values().map(|e| e.bytes).sum()
    }

    fn evict_to_budget(&mut self) -> Result<()> {
        while self.total_bytes() > self.budget_bytes {
            let victim = self
                .entries
                .iter()
                .filter(|(_, e)| !e.pinned)
                .min_by_key(|(_, e)| e.last_access)
                .map(|(k, _)| k.clone());
            let Some(victim) = victim else {
                // Everything left is pinned; the cache stays over
                // budget rather than dropping tiles under the aircraft.
                break;
            };
            let extension = crate::source::by_id(&victim.source)
                .map(|s| s.extension)
                .unwrap_or("bin");
            let _ = std::fs::remove_file(self.path_for(&victim, extension));
            self.entries.remove(&victim);
            self.evictions += 1;
        }
        Ok(())
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            tiles: self.entries.len(),
            bytes: self.total_bytes(),
            budget_bytes: self.budget_bytes,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }

    /// Tiles along a route that are not cached yet, nearest to the
    /// route start first, so a prefetch fills the corridor ahead of
    /// the aircraft before the far end. Each waypoint contributes a
    /// ring at every zoom in `zooms`; rings widen at coarse zooms
    /// because those tiles cover the horizon.
    pub fn prefetch_plan(
        &self,
        source: &Source,
        waypoints: &[(f64, f64)],
        zooms: &[u8],
    ) -> Result<Vec<TileId>> {
        ensure!(
            source.cache_policy == CachePolicy::RollingCache,
            "source {} does not permit prefetch into a rolling cache",
            source.id
        );
        let mut wanted: Vec<(usize, TileId)> = Vec::new();
        let mut seen = HashSet::new();
        for (index, &(lat, lon)) in waypoints.iter().enumerate() {
            for &zoom in zooms {
                if zoom > source.max_zoom {
                    continue;
                }
                let centre = TileId::from_lat_lon(lat, lon, zoom)?;
                let radius = if zoom >= 13 { 1 } else { 2 };
                for tile in crate::tile::ring(centre, radius) {
                    if seen.insert(tile) && !self.contains(&TileKey::new(source, tile)) {
                        wanted.push((index, tile));
                    }
                }
            }
        }
        wanted.sort_by_key(|(index, tile)| (*index, std::cmp::Reverse(tile.zoom)));
        Ok(wanted.into_iter().map(|(_, tile)| tile).collect())
    }
}

fn read_dirs(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    Ok(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("esp-world-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn evicts_lru_and_keeps_pinned() {
        let dir = temp_dir("evict");
        let dem = source::by_id("aws-terrarium").unwrap();
        let mut cache = RollingCache::open(&dir, 300).unwrap();
        let tiles: Vec<TileId> = (0..4).map(|x| TileId::new(4, x, 5).unwrap()).collect();
        for tile in &tiles[..3] {
            cache.put(dem, *tile, &[7u8; 100]).unwrap();
        }
        // Touch tile 0 so tile 1 is now least recently used.
        assert!(cache.get(&TileKey::new(dem, tiles[0]), "png").is_some());
        cache.put(dem, tiles[3], &[7u8; 100]).unwrap();
        assert!(cache.contains(&TileKey::new(dem, tiles[0])));
        assert!(!cache.contains(&TileKey::new(dem, tiles[1])));
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.stats().bytes <= 300);

        // Pin everything present; a further put cannot evict pinned
        // tiles, so the new tile itself is the only victim candidate
        // after older unpinned ones are gone.
        let pinned: HashSet<TileKey> = tiles.iter().map(|t| TileKey::new(dem, *t)).collect();
        cache.pin(&pinned);
        cache
            .put(dem, TileId::new(4, 9, 5).unwrap(), &[7u8; 100])
            .unwrap();
        assert!(cache.contains(&TileKey::new(dem, tiles[0])));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_stream_only_sources() {
        let dir = temp_dir("policy");
        let mut cache = RollingCache::open(&dir, 1_000_000).unwrap();
        let google = source::by_id("google-photorealistic-3d-tiles").unwrap();
        let tile = TileId::new(10, 1, 1).unwrap();
        assert!(cache.put(google, tile, &[0u8; 10]).is_err());
        assert!(cache.prefetch_plan(google, &[(41.0, 29.0)], &[10]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopen_keeps_tiles_and_prefetch_skips_cached() {
        let dir = temp_dir("reopen");
        let dem = source::by_id("aws-terrarium").unwrap();
        let centre = TileId::from_lat_lon(41.275, 28.752, 12).unwrap();
        {
            let mut cache = RollingCache::open(&dir, 1_000_000).unwrap();
            cache.put(dem, centre, &[1u8; 50]).unwrap();
        }
        let cache = RollingCache::open(&dir, 1_000_000).unwrap();
        assert!(cache.contains(&TileKey::new(dem, centre)));
        let plan = cache
            .prefetch_plan(dem, &[(41.275, 28.752), (39.9, 32.8)], &[12])
            .unwrap();
        assert!(!plan.contains(&centre));
        assert!(plan.len() > 10);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
