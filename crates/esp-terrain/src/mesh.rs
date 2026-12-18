use anyhow::{Result, ensure};
use esp_nav::navigation::Origin;

use crate::elevation::Terrain;

/// Regular local east/up/north terrain mesh with heights relative to airport MSL.
pub struct Mesh {
    pub vertices: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub indices: Vec<u32>,
    pub land_classes: Vec<Option<u8>>,
    pub texture_sets: Vec<Option<esp_formats::bgl::land_lookup::TextureSet>>,
    pub seasons: Vec<Option<u8>>,
    valid: Vec<bool>,
    side: usize,
    radius: f64,
    centre: [f64; 2],
    reference_msl: f64,
}

impl Mesh {
    pub fn cell_size(&self) -> f64 {
        2.0 * self.radius / (self.side - 1) as f64
    }
    pub fn reference_msl(&self) -> f64 {
        self.reference_msl
    }
    pub fn build(
        terrain: &Terrain,
        latitude: f64,
        longitude: f64,
        radius: f64,
        cells: usize,
        reference_msl: f64,
    ) -> Result<Self> {
        Self::build_at(
            terrain,
            latitude,
            longitude,
            [0.0, 0.0],
            radius,
            cells,
            reference_msl,
        )
    }

    /// Build around an east/north offset while retaining the original local frame.
    pub fn build_at(
        terrain: &Terrain,
        latitude: f64,
        longitude: f64,
        centre: [f64; 2],
        radius: f64,
        cells: usize,
        reference_msl: f64,
    ) -> Result<Self> {
        ensure!(
            radius.is_finite()
                && radius > 0.0
                && radius <= 100_000.0
                && (1..=1024).contains(&cells)
                && centre.iter().all(|value| value.is_finite())
                && reference_msl.is_finite(),
            "invalid terrain mesh parameters"
        );
        let origin = Origin::new(latitude, longitude)?;
        let side = cells + 1;
        let step = 2.0 * radius / cells as f64;
        let mut vertices = Vec::with_capacity(side * side);
        let mut valid = Vec::with_capacity(side * side);
        for row in 0..side {
            let north = centre[1] - radius + row as f64 * step;
            for col in 0..side {
                let east = centre[0] - radius + col as f64 * step;
                let (lat, lon) = origin.position(north, east)?;
                let height = terrain.height(lat, lon);
                valid.push(height.is_some());
                vertices.push([east, height.unwrap_or(reference_msl) - reference_msl, north]);
            }
        }
        let mut normals = Vec::with_capacity(vertices.len());
        for row in 0..side {
            for col in 0..side {
                let i = row * side + col;
                let height = vertices[i][1];
                let neighbour = |x: usize, z: usize| {
                    let index = z * side + x;
                    if valid[index] {
                        vertices[index][1]
                    } else {
                        height
                    }
                };
                let dx =
                    neighbour((col + 1).min(cells), row) - neighbour(col.saturating_sub(1), row);
                let dz =
                    neighbour(col, (row + 1).min(cells)) - neighbour(col, row.saturating_sub(1));
                let n = [-dx, 2.0 * step, -dz];
                let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                normals.push(n.map(|value| value / length));
            }
        }
        let mut indices = Vec::with_capacity(cells * cells * 6);
        for row in 0..cells {
            for col in 0..cells {
                let a = row * side + col;
                let b = a + 1;
                let c = a + side;
                let d = c + 1;
                if [a, b, c, d].into_iter().all(|i| valid[i]) {
                    indices.extend([a as u32, c as u32, d as u32, a as u32, d as u32, b as u32]);
                }
            }
        }
        Ok(Self {
            land_classes: vec![None; vertices.len()],
            texture_sets: vec![None; vertices.len()],
            seasons: vec![None; vertices.len()],
            vertices,
            normals,
            indices,
            valid,
            side,
            radius,
            centre,
            reference_msl,
        })
    }

    /// Build from an external height grid (world streaming DEM),
    /// vertices south to north, heights relative to reference.
    pub fn from_grid(
        vertices: Vec<[f64; 3]>,
        normals: Vec<[f64; 3]>,
        indices: Vec<u32>,
        land_classes: Vec<Option<u8>>,
        side: usize,
        radius: f64,
        reference_msl: f64,
    ) -> Result<Self> {
        ensure!(
            side >= 2
                && vertices.len() == side * side
                && normals.len() == vertices.len()
                && land_classes.len() == vertices.len()
                && radius.is_finite()
                && radius > 0.0,
            "invalid external terrain grid"
        );
        Ok(Self {
            texture_sets: vec![None; vertices.len()],
            seasons: vec![None; vertices.len()],
            valid: vec![true; vertices.len()],
            land_classes,
            vertices,
            normals,
            indices,
            side,
            radius,
            centre: [0.0, 0.0],
            reference_msl,
        })
    }

    pub fn classify(
        &mut self,
        land: &crate::landclass::LandClass,
        textures: Option<(
            &crate::landclass::LandClass,
            &esp_formats::bgl::land_lookup::Lookup,
        )>,
        seasons: Option<&crate::landclass::LandClass>,
        latitude: f64,
        longitude: f64,
    ) -> Result<()> {
        let origin = Origin::new(latitude, longitude)?;
        for (((vertex, class), texture), season) in self
            .vertices
            .iter()
            .zip(&mut self.land_classes)
            .zip(&mut self.texture_sets)
            .zip(&mut self.seasons)
        {
            let (lat, lon) = origin.position(vertex[2], vertex[0])?;
            *class = land.class(lat, lon);
            *season = seasons.and_then(|seasons| seasons.class(lat, lon));
            *texture = textures.and_then(|(regions, lookup)| {
                lookup.texture_set(regions.class(lat, lon)?, (*class)?)
            });
        }
        Ok(())
    }

    /// Land-class texture set at the nearest mesh vertex, used to
    /// pick the annotation that belongs on a terrain cell. None
    /// outside the mesh or where classification found no texture.
    pub fn texture_set(
        &self,
        east: f64,
        north: f64,
    ) -> Option<esp_formats::bgl::land_lookup::TextureSet> {
        let east = east - self.centre[0];
        let north = north - self.centre[1];
        if !east.is_finite()
            || !north.is_finite()
            || east.abs() > self.radius
            || north.abs() > self.radius
        {
            return None;
        }
        let cells = self.side - 1;
        let x = ((east + self.radius) / (2.0 * self.radius) * cells as f64)
            .round()
            .clamp(0.0, cells as f64) as usize;
        let z = ((north + self.radius) / (2.0 * self.radius) * cells as f64)
            .round()
            .clamp(0.0, cells as f64) as usize;
        self.texture_sets.get(z * self.side + x).copied().flatten()
    }

    /// Height of the generated mesh at an east/north offset, if all samples exist.
    pub fn height(&self, east: f64, north: f64) -> Option<f64> {
        let east = east - self.centre[0];
        let north = north - self.centre[1];
        if !east.is_finite()
            || !north.is_finite()
            || east.abs() > self.radius
            || north.abs() > self.radius
        {
            return None;
        }
        let cells = self.side - 1;
        let x =
            ((east + self.radius) / (2.0 * self.radius) * cells as f64).clamp(0.0, cells as f64);
        let z =
            ((north + self.radius) / (2.0 * self.radius) * cells as f64).clamp(0.0, cells as f64);
        let x0 = (x.floor() as usize).min(cells - 1);
        let z0 = (z.floor() as usize).min(cells - 1);
        let [a, b, c, d] = [
            z0 * self.side + x0,
            z0 * self.side + x0 + 1,
            (z0 + 1) * self.side + x0,
            (z0 + 1) * self.side + x0 + 1,
        ];
        if ![a, b, c, d].into_iter().all(|i| self.valid[i]) {
            return None;
        }
        let fx = x - x0 as f64;
        let fz = z - z0 as f64;
        // Match the two triangles used by the renderer rather than bilinear interpolation.
        let [a, b, c, d] = [a, b, c, d].map(|i| self.vertices[i][1]);
        Some(if fz >= fx {
            a + (d - c) * fx + (c - a) * fz
        } else {
            a + (b - a) * fx + (d - b) * fz
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_the_same_triangles_that_are_rendered() {
        let mut mesh = Mesh {
            vertices: vec![
                [-1.0, 0.0, -1.0],
                [1.0, 10.0, -1.0],
                [-1.0, 20.0, 1.0],
                [1.0, 100.0, 1.0],
            ],
            normals: vec![],
            indices: vec![0, 2, 3, 0, 3, 1],
            land_classes: vec![None; 4],
            texture_sets: vec![None; 4],
            seasons: vec![None; 4],
            valid: vec![true; 4],
            side: 2,
            radius: 1.0,
            centre: [0.0, 0.0],
            reference_msl: 0.0,
        };
        assert_eq!(mesh.height(-0.5, 0.5), Some(35.0));
        assert_eq!(mesh.height(0.5, -0.5), Some(30.0));
        assert_eq!(mesh.height(0.0, 0.0), Some(50.0));
        assert_eq!(mesh.height(2.0, 0.0), None);
        mesh.centre = [100.0, -200.0];
        assert_eq!(mesh.height(99.5, -199.5), Some(35.0));
        assert_eq!(mesh.height(0.0, 0.0), None);
        mesh.valid[3] = false;
        assert_eq!(mesh.height(100.0, -200.0), None);
    }

    #[test]
    fn samples_texture_sets_at_the_nearest_vertex() {
        use esp_formats::bgl::land_lookup::TextureSet;
        let set = |number| Some(TextureSet { number, region: 1 });
        let mesh = Mesh {
            vertices: vec![[0.0; 3]; 4],
            normals: vec![],
            indices: vec![],
            land_classes: vec![None; 4],
            texture_sets: vec![set(1), set(2), set(3), None],
            seasons: vec![None; 4],
            valid: vec![true; 4],
            side: 2,
            radius: 1.0,
            centre: [10.0, 20.0],
            reference_msl: 0.0,
        };
        assert_eq!(mesh.texture_set(9.2, 19.2), set(1));
        assert_eq!(mesh.texture_set(10.8, 19.2), set(2));
        assert_eq!(mesh.texture_set(9.2, 20.8), set(3));
        assert_eq!(mesh.texture_set(10.8, 20.8), None);
        assert_eq!(mesh.texture_set(12.0, 20.0), None);
        assert_eq!(mesh.texture_set(f64::NAN, 20.0), None);
    }
}
