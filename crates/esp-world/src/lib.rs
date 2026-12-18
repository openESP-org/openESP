//! esp-world owns openESP's own world streaming: tile addressing,
//! licensed data sources with their terms attached, the rolling
//! cache, DEM decoding and terrain patch meshing. Design and cost
//! model live in WORLD.md at the repo root.

pub mod cache;
pub mod dem;
pub mod scene;
pub mod source;
pub mod tile;

use anyhow::{Context, Result, ensure};

use cache::{RollingCache, TileKey};
use source::{CachePolicy, Source};
use tile::TileId;

/// Fetch one tile through the rolling cache. Cache hits never touch
/// the network, which is what makes offline flight along a prefetched
/// route work. Stream-only sources are refused here as well as in
/// the cache, so there is no path that stores them.
pub fn fetch_tile(cache: &mut RollingCache, source: &Source, tile: TileId) -> Result<Vec<u8>> {
    ensure!(
        source.cache_policy == CachePolicy::RollingCache,
        "source {} is stream-only and cannot be fetched into the rolling cache",
        source.id
    );
    let key = TileKey::new(source, tile);
    if let Some(bytes) = cache.get(&key, source.extension) {
        return Ok(bytes);
    }
    let url = source
        .tile_url(tile)
        .with_context(|| format!("no tile URL for {} at zoom {}", source.id, tile.zoom))?;
    let mut response = ureq::get(&url)
        .header(
            "User-Agent",
            "openESP world streaming (open source flight simulator)",
        )
        .call()
        .with_context(|| format!("fetching {url}"))?;
    let bytes = response
        .body_mut()
        .read_to_vec()
        .with_context(|| format!("reading {url}"))?;
    cache.put(source, tile, &bytes)?;
    Ok(bytes)
}

/// Attribution lines for every source currently feeding the scene.
/// The UI shows these while the layer is visible; hiding them is a
/// licence breach for most sources, so they travel with the data.
pub fn attribution_lines(sources: &[&Source]) -> Vec<&'static str> {
    let mut lines: Vec<&'static str> = sources.iter().map(|s| s.attribution).collect();
    lines.sort();
    lines.dedup();
    lines
}
