//! DEM tile decoding and terrain patch meshing. Terrarium PNGs pack
//! elevation as (R*256 + G + B/256) - 32768 metres.

use anyhow::{Context, Result, ensure};

use crate::tile::TileId;

#[derive(Clone, Debug)]
pub struct DemTile {
    pub tile: TileId,
    pub side: usize,
    /// Row-major heights in metres, north row first.
    pub heights: Vec<f32>,
}

pub fn terrarium_height(r: u8, g: u8, b: u8) -> f32 {
    f32::from(r) * 256.0 + f32::from(g) + f32::from(b) / 256.0 - 32768.0
}

impl DemTile {
    pub fn decode_terrarium(tile: TileId, png: &[u8]) -> Result<Self> {
        let image = image::load_from_memory(png)
            .context("decoding terrarium PNG")?
            .to_rgb8();
        let (width, height) = image.dimensions();
        ensure!(width == height && width >= 2, "DEM tile is not square");
        let heights = image
            .pixels()
            .map(|p| terrarium_height(p[0], p[1], p[2]))
            .collect();
        Ok(Self {
            tile,
            side: width as usize,
            heights,
        })
    }

    /// Bilinear height at fractional tile coordinates, u east and
    /// v south, both 0..1. Edge samples clamp, so neighbouring
    /// tiles stitched with a skirt hide the seam.
    pub fn sample(&self, u: f64, v: f64) -> f32 {
        let max = (self.side - 1) as f64;
        let x = (u.clamp(0.0, 1.0) * max).clamp(0.0, max);
        let y = (v.clamp(0.0, 1.0) * max).clamp(0.0, max);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.side - 1), (y0 + 1).min(self.side - 1));
        let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
        let h = |xx: usize, yy: usize| self.heights[yy * self.side + xx];
        let top = h(x0, y0) * (1.0 - fx) + h(x1, y0) * fx;
        let bottom = h(x0, y1) * (1.0 - fx) + h(x1, y1) * fx;
        top * (1.0 - fy) + bottom * fy
    }

    pub fn height_range(&self) -> (f32, f32) {
        self.heights
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), h| (lo.min(*h), hi.max(*h)))
    }

    /// Fraction of samples at or below sea level, the water mask a
    /// renderer uses to flatten lakes and shade ocean.
    pub fn water_fraction(&self) -> f32 {
        let wet = self.heights.iter().filter(|h| **h <= 0.0).count();
        wet as f32 / self.heights.len() as f32
    }
}

/// A renderable terrain patch in local east/up/north metres relative
/// to the tile centre, with a dropped skirt around the edge so LOD
/// neighbours at a coarser zoom do not show cracks.
pub struct TerrainPatch {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

pub fn build_patch(dem: &DemTile, cells: usize, skirt_depth_m: f32) -> Result<TerrainPatch> {
    ensure!((2..=256).contains(&cells), "patch cells out of range");
    let size = dem.tile.ground_size_m() as f32;
    let side = cells + 1;
    let mut positions = Vec::with_capacity(side * side + side * 4);
    let mut uvs = Vec::with_capacity(side * side + side * 4);
    for row in 0..side {
        for col in 0..side {
            let u = col as f64 / cells as f64;
            let v = row as f64 / cells as f64;
            positions.push([
                (u as f32 - 0.5) * size,
                dem.sample(u, v),
                (v as f32 - 0.5) * size,
            ]);
            uvs.push([u as f32, v as f32]);
        }
    }
    // Normals from central differences on the heightfield.
    let step = size / cells as f32;
    let mut normals = vec![[0.0f32, 1.0, 0.0]; side * side];
    for row in 0..side {
        for col in 0..side {
            let west = positions[row * side + col.saturating_sub(1)][1];
            let east = positions[row * side + (col + 1).min(cells)][1];
            let north = positions[row.saturating_sub(1) * side + col][1];
            let south = positions[(row + 1).min(cells) * side + col][1];
            let n = [west - east, 2.0 * step, north - south];
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
            normals[row * side + col] = [n[0] / len, n[1] / len, n[2] / len];
        }
    }
    let mut indices = Vec::with_capacity(cells * cells * 6 + cells * 24);
    for row in 0..cells {
        for col in 0..cells {
            let a = (row * side + col) as u32;
            let b = a + 1;
            let c = a + side as u32;
            let d = c + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    // Skirt: duplicate each border vertex dropped by skirt_depth_m.
    let border: Vec<usize> = (0..side)
        .chain((1..side).map(|r| r * side + cells))
        .chain((0..cells).rev().map(|c| cells * side + c))
        .chain((1..cells).rev().map(|r| r * side))
        .collect();
    let skirt_start = positions.len() as u32;
    for &index in &border {
        let mut p = positions[index];
        p[1] -= skirt_depth_m;
        positions.push(p);
        uvs.push(uvs[index]);
        normals.push(normals[index]);
    }
    for i in 0..border.len() {
        let j = (i + 1) % border.len();
        let a = border[i] as u32;
        let b = border[j] as u32;
        let c = skirt_start + i as u32;
        let d = skirt_start + j as u32;
        indices.extend_from_slice(&[a, c, b, b, c, d]);
    }
    Ok(TerrainPatch {
        positions,
        normals,
        uvs,
        indices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic() -> DemTile {
        // 4x4 ramp rising to the east, sea in the west column.
        let mut heights = Vec::new();
        for _row in 0..4 {
            heights.extend_from_slice(&[-5.0, 10.0, 50.0, 120.0]);
        }
        DemTile {
            tile: TileId::new(12, 2378, 1539).unwrap(),
            side: 4,
            heights,
        }
    }

    #[test]
    fn terrarium_formula() {
        assert_eq!(terrarium_height(128, 0, 0), 0.0);
        assert!((terrarium_height(128, 100, 128) - 100.5).abs() < 1e-4);
    }

    #[test]
    fn sample_and_water() {
        let dem = synthetic();
        assert_eq!(dem.sample(0.0, 0.5), -5.0);
        assert_eq!(dem.sample(1.0, 0.5), 120.0);
        assert!((dem.water_fraction() - 0.25).abs() < 1e-6);
        assert_eq!(dem.height_range(), (-5.0, 120.0));
    }

    #[test]
    fn patch_has_skirt_and_unit_normals() {
        let patch = build_patch(&synthetic(), 8, 40.0).unwrap();
        assert_eq!(patch.positions.len(), 81 + 32);
        assert_eq!(patch.indices.len(), 8 * 8 * 6 + 32 * 6);
        for n in &patch.normals {
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-4);
        }
        // East-facing slope tilts normals west.
        assert!(patch.normals[40][0] < 0.0);
    }
}
