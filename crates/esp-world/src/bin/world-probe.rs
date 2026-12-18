//! Fetch one DEM and one imagery tile through the rolling cache and
//! write a hillshade render of the terrain patch, so the streaming
//! path can be checked end to end without the full simulator.
//!
//! Usage: world-probe <lat> <lon> <zoom> <cache-dir> <out.ppm>

use anyhow::{Context, Result};
use esp_world::cache::RollingCache;
use esp_world::dem::{DemTile, build_patch};
use esp_world::source;
use esp_world::tile::TileId;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(
        args.len() == 6,
        "usage: world-probe <lat> <lon> <zoom> <cache-dir> <out.ppm>"
    );
    let lat: f64 = args[1].parse().context("latitude")?;
    let lon: f64 = args[2].parse().context("longitude")?;
    let zoom: u8 = args[3].parse().context("zoom")?;
    let mut cache = RollingCache::open(std::path::Path::new(&args[4]), 512 * 1024 * 1024)?;

    let dem_source = source::by_id("aws-terrarium").unwrap();
    let imagery_source = source::by_id("eox-s2cloudless-2016").unwrap();
    let tile = TileId::from_lat_lon(lat, lon, zoom)?;
    let dem_bytes = esp_world::fetch_tile(&mut cache, dem_source, tile)?;
    let imagery_bytes = esp_world::fetch_tile(&mut cache, imagery_source, tile)?;
    let dem = DemTile::decode_terrarium(tile, &dem_bytes)?;
    let (lo, hi) = dem.height_range();
    let patch = build_patch(&dem, 128, 40.0)?;
    let stats = cache.stats();
    println!(
        "tile {}/{}/{} quadkey {} bounds {:?}",
        tile.zoom,
        tile.x,
        tile.y,
        tile.quadkey(),
        tile.bounds()
    );
    println!(
        "dem {} bytes, heights {lo:.1}..{hi:.1} m, water {:.1}%",
        dem_bytes.len(),
        dem.water_fraction() * 100.0
    );
    println!(
        "imagery {} bytes, patch {} verts {} tris",
        imagery_bytes.len(),
        patch.positions.len(),
        patch.indices.len() / 3
    );
    println!(
        "cache {} tiles {} bytes, hits {} misses {} evictions {}",
        stats.tiles, stats.bytes, stats.hits, stats.misses, stats.evictions
    );
    for line in esp_world::attribution_lines(&[dem_source, imagery_source]) {
        println!("attribution: {line}");
    }

    // Hillshade from the patch normals, north-west sun, water blue.
    let side = 129usize;
    let mut ppm = format!("P6\n{side} {side}\n255\n").into_bytes();
    for row in 0..side {
        for col in 0..side {
            let index = row * side + col;
            let height = patch.positions[index][1];
            let n = patch.normals[index];
            let shade = (0.35 + 0.65 * (-n[0] * 0.5 + n[1] * 0.8 - n[2] * 0.3)).clamp(0.0, 1.0);
            let rgb = if height <= 0.0 {
                [40, 80, 140]
            } else {
                let base = 90.0 + 140.0 * shade;
                [base as u8, (base * 0.95) as u8, (base * 0.8) as u8]
            };
            ppm.extend_from_slice(&rgb);
        }
    }
    std::fs::write(&args[5], ppm).context("writing hillshade")?;
    Ok(())
}
