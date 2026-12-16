use std::sync::Arc;

use esp_physics::ground::Surface;
use esp_terrain::mesh::Mesh;

use super::TEST_SURFACE;

/// Runtime ground heights and flat airport surfaces in local east/north metres.
pub struct Ground {
    terrain: Arc<Mesh>,
    segments: Vec<Segment>,
    triangles: Vec<([[f64; 2]; 3], Option<u16>)>,
}

struct Segment {
    start: [f64; 2],
    end: [f64; 2],
    half_width: f64,
    surface: Option<u16>,
}

impl Ground {
    pub fn new(terrain: Arc<Mesh>) -> Self {
        Self {
            terrain,
            segments: Vec::new(),
            triangles: Vec::new(),
        }
    }

    /// Swap terrain while retaining the airport's surface footprints.
    pub fn set_terrain(&mut self, terrain: Arc<Mesh>) {
        self.terrain = terrain;
    }

    pub fn reference_msl(&self) -> f64 {
        self.terrain.reference_msl()
    }

    pub fn add_segment(&mut self, start: [f64; 2], end: [f64; 2], width: f64) {
        self.add_surface_segment(start, end, width, None);
    }

    pub fn add_surface_segment(
        &mut self,
        start: [f64; 2],
        end: [f64; 2],
        width: f64,
        surface: Option<u16>,
    ) {
        if start.iter().chain(&end).all(|value| value.is_finite())
            && width.is_finite()
            && width > 0.0
        {
            self.segments.push(Segment {
                start,
                end,
                half_width: width * 0.5,
                surface,
            });
        }
    }

    pub fn add_triangle(&mut self, vertices: [[f64; 2]; 3]) {
        self.add_surface_triangle(vertices, None);
    }

    pub fn add_surface_triangle(&mut self, vertices: [[f64; 2]; 3], surface: Option<u16>) {
        if vertices.iter().flatten().all(|value| value.is_finite()) {
            self.triangles.push((vertices, surface));
        }
    }

    /// BGL airport surface type at the aircraft position, if known.
    pub fn surface_type(&self, north: f64, east: f64) -> Option<u16> {
        let point = [east, north];
        self.segments
            .iter()
            .find(|segment| segment.contains(point))
            .and_then(|segment| segment.surface)
            .or_else(|| {
                self.triangles
                    .iter()
                    .find(|(triangle, _)| contains(*triangle, point))
                    .and_then(|(_, surface)| *surface)
            })
    }

    pub fn surface(&self, north: f64, east: f64) -> Surface {
        let point = [east, north];
        let airport = self.segments.iter().any(|segment| segment.contains(point))
            || self
                .triangles
                .iter()
                .any(|(triangle, _)| contains(*triangle, point));
        if airport {
            Surface {
                elevation: 0.0,
                ..TEST_SURFACE
            }
        } else {
            // Off the airport pavement the ground is grass or
            // field: rolling resistance several times pavement
            // and less tyre grip, which is why a glider landing
            // roll on grass is short and a soft field can bog a
            // nosewheel. Wet grass drags more again through
            // SurfaceCondition.
            Surface {
                elevation: self.terrain.height(east, north).unwrap_or(0.0),
                rolling_resistance: 0.085,
                tyre_friction: 0.55,
            }
        }
    }
}

impl Segment {
    fn contains(&self, p: [f64; 2]) -> bool {
        let dx = self.end[0] - self.start[0];
        let dy = self.end[1] - self.start[1];
        let length = dx * dx + dy * dy;
        if length <= 1e-12 {
            return false;
        }
        let t = ((p[0] - self.start[0]) * dx + (p[1] - self.start[1]) * dy) / length;
        if !(0.0..=1.0).contains(&t) {
            return false;
        }
        let x = p[0] - (self.start[0] + t * dx);
        let y = p[1] - (self.start[1] + t * dy);
        x * x + y * y <= self.half_width * self.half_width
    }
}

fn contains([a, b, c]: [[f64; 2]; 3], p: [f64; 2]) -> bool {
    let cross = |x: [f64; 2], y: [f64; 2], z: [f64; 2]| {
        (y[0] - x[0]) * (z[1] - x[1]) - (y[1] - x[1]) * (z[0] - x[0])
    };
    let area = cross(a, b, c);
    if area.abs() < 1e-9 {
        return false;
    }
    let sides = [cross(a, b, p), cross(b, c, p), cross(c, a, p)];
    sides.iter().all(|side| *side >= -1e-9) || sides.iter().all(|side| *side <= 1e-9)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn airport_surfaces_have_bounded_footprints() {
        let segment = Segment {
            start: [0.0, 0.0],
            end: [0.0, 100.0],
            half_width: 10.0,
            surface: None,
        };
        assert!(segment.contains([9.0, 50.0]));
        assert!(!segment.contains([11.0, 50.0]));
        assert!(!segment.contains([0.0, 101.0]));
        let tri = [[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]];
        assert!(contains(tri, [2.0, 2.0]));
        assert!(!contains(tri, [9.0, 9.0]));
        assert!(!contains([[0.0, 0.0]; 3], [0.0, 0.0]));
    }

    #[test]
    fn grass_drags_harder_than_pavement() {
        // A glider at 25 m/s on grass stops in a fraction of the
        // pavement roll: deceleration is rolling resistance times g.
        let grass = 0.085;
        let pavement = 0.02;
        let roll = |mu: f64| 25.0_f64.powi(2) / (2.0 * mu * 9.80665);
        assert!(roll(grass) < roll(pavement) / 3.0);
        assert!(roll(grass) > 300.0 && roll(grass) < 450.0);
    }

    #[test]
    #[ignore = "requires installed Prepar3D root in OPENESP_P3D_ROOT"]
    fn real_terrain_height_and_airport_override_share_coordinates() {
        let root = std::env::var_os("OPENESP_P3D_ROOT").unwrap();
        let terrain = esp_terrain::elevation::Terrain::load(
            std::path::Path::new(&root),
            41.17574,
            40.84646,
            35_000.0,
        )
        .unwrap();
        let reference = terrain.height(41.17574, 40.84646).unwrap();
        let mesh =
            Arc::new(Mesh::build(&terrain, 41.17574, 40.84646, 30_000.0, 128, reference).unwrap());
        let vertex = mesh
            .vertices
            .iter()
            .find(|v| v[1] > 100.0 && mesh.height(v[0], v[2]).is_some())
            .unwrap();
        let (east, north) = (vertex[0], vertex[2]);
        let expected = mesh.height(east, north).unwrap();
        let mut ground = Ground::new(Arc::clone(&mesh));
        assert!((ground.surface(north, east).elevation - expected).abs() < 1e-6);
        ground.add_segment([east - 10.0, north], [east + 10.0, north], 10.0);
        assert_eq!(ground.surface(north, east).elevation, 0.0);
        assert!(
            (ground.surface(north + 6.0, east).elevation - mesh.height(east, north + 6.0).unwrap())
                .abs()
                < 1e-6
        );
        ground.add_surface_segment(
            [east - 10.0, north + 20.0],
            [east + 10.0, north + 20.0],
            10.0,
            Some(4),
        );
        assert_eq!(ground.surface_type(north + 20.0, east), Some(4));
        assert_eq!(ground.surface_type(north + 26.0, east), None);
    }
}
