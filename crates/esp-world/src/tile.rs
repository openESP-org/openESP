//! Slippy-map tile addressing (Web Mercator, EPSG:3857) plus the
//! screen-space-error zoom choice a streaming client makes each frame.

use anyhow::{Result, ensure};

pub const MAX_MERCATOR_LAT: f64 = 85.051_128_78;
const EARTH_CIRCUMFERENCE_M: f64 = 40_075_016.686;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub zoom: u8,
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl TileId {
    pub fn new(zoom: u8, x: u32, y: u32) -> Result<Self> {
        ensure!(zoom <= 24, "zoom {zoom} out of range");
        let n = 1u32 << zoom;
        ensure!(x < n && y < n, "tile {zoom}/{x}/{y} out of range");
        Ok(Self { zoom, x, y })
    }

    pub fn from_lat_lon(latitude: f64, longitude: f64, zoom: u8) -> Result<Self> {
        ensure!(
            latitude.is_finite() && longitude.is_finite() && zoom <= 24,
            "invalid tile origin"
        );
        let n = f64::from(1u32 << zoom);
        let lon = (longitude + 180.0).rem_euclid(360.0) - 180.0;
        let lat = latitude.clamp(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT);
        let x = ((lon + 180.0) / 360.0 * n).floor();
        let lat_rad = lat.to_radians();
        let y = ((1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI) / 2.0
            * n)
            .floor();
        let max = (1u32 << zoom) - 1;
        Ok(Self {
            zoom,
            x: (x as u32).min(max),
            y: (y as u32).min(max),
        })
    }

    pub fn bounds(&self) -> Bounds {
        let n = f64::from(1u32 << self.zoom);
        let lon = |x: u32| f64::from(x) / n * 360.0 - 180.0;
        let lat = |y: u32| {
            let t = std::f64::consts::PI * (1.0 - 2.0 * f64::from(y) / n);
            t.sinh().atan().to_degrees()
        };
        Bounds {
            west: lon(self.x),
            east: lon(self.x + 1),
            north: lat(self.y),
            south: lat(self.y + 1),
        }
    }

    pub fn centre(&self) -> (f64, f64) {
        let b = self.bounds();
        ((b.north + b.south) / 2.0, (b.west + b.east) / 2.0)
    }

    /// Bing-style quadkey, the addressing several footprint datasets use.
    pub fn quadkey(&self) -> String {
        let mut key = String::with_capacity(usize::from(self.zoom));
        for i in (0..self.zoom).rev() {
            let mask = 1u32 << i;
            let mut digit = 0u8;
            if self.x & mask != 0 {
                digit += 1;
            }
            if self.y & mask != 0 {
                digit += 2;
            }
            key.push(char::from(b'0' + digit));
        }
        key
    }

    pub fn parent(&self) -> Option<Self> {
        (self.zoom > 0).then(|| Self {
            zoom: self.zoom - 1,
            x: self.x / 2,
            y: self.y / 2,
        })
    }

    pub fn children(&self) -> [Self; 4] {
        let (x, y, zoom) = (self.x * 2, self.y * 2, self.zoom + 1);
        [
            Self { zoom, x, y },
            Self { zoom, x: x + 1, y },
            Self { zoom, x, y: y + 1 },
            Self {
                zoom,
                x: x + 1,
                y: y + 1,
            },
        ]
    }

    /// Neighbour offset by dx, dy tiles. X wraps at the antimeridian,
    /// Y clamps at the poles, matching how a globe client pages tiles.
    pub fn offset(&self, dx: i64, dy: i64) -> Option<Self> {
        let n = i64::from(1u32 << self.zoom);
        let y = i64::from(self.y) + dy;
        if !(0..n).contains(&y) {
            return None;
        }
        Some(Self {
            zoom: self.zoom,
            x: (i64::from(self.x) + dx).rem_euclid(n) as u32,
            y: y as u32,
        })
    }

    /// Ground size of one tile edge at its centre latitude, metres.
    pub fn ground_size_m(&self) -> f64 {
        let (lat, _) = self.centre();
        EARTH_CIRCUMFERENCE_M * lat.to_radians().cos() / f64::from(1u32 << self.zoom)
    }

    /// Metres per pixel for a 256 px tile at this zoom and latitude.
    pub fn ground_resolution_m(latitude: f64, zoom: u8) -> f64 {
        EARTH_CIRCUMFERENCE_M * latitude.to_radians().cos() / (256.0 * f64::from(1u32 << zoom))
    }
}

/// Pick the finest zoom whose texel still covers at most `target_sse_px`
/// screen pixels from `height_above_ground_m`. This is the raster
/// equivalent of the 3D Tiles geometric-error test: refine while the
/// projected error exceeds the pixel budget, stop when it fits.
pub fn choose_zoom(
    latitude: f64,
    height_above_ground_m: f64,
    vertical_fov_deg: f64,
    screen_height_px: f64,
    target_sse_px: f64,
    max_zoom: u8,
) -> u8 {
    if height_above_ground_m <= 0.0 || screen_height_px <= 0.0 {
        return max_zoom;
    }
    // World metres covered by one screen pixel at nadir distance.
    let metres_per_px = 2.0 * height_above_ground_m * (vertical_fov_deg.to_radians() / 2.0).tan()
        / screen_height_px;
    let mut zoom = 0;
    while zoom < max_zoom
        && TileId::ground_resolution_m(latitude, zoom + 1)
            >= metres_per_px / target_sse_px.max(0.25)
    {
        zoom += 1;
    }
    zoom
}

/// Tiles in a square ring of `radius` tiles around a centre tile.
pub fn ring(centre: TileId, radius: u32) -> Vec<TileId> {
    let r = i64::from(radius);
    let mut tiles = Vec::new();
    for dy in -r..=r {
        for dx in -r..=r {
            if let Some(tile) = centre.offset(dx, dy) {
                tiles.push(tile);
            }
        }
    }
    tiles.sort();
    tiles.dedup();
    tiles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn istanbul_tile_round_trips() {
        // LTFM area, 41.275, 28.752.
        let tile = TileId::from_lat_lon(41.275, 28.752, 12).unwrap();
        let b = tile.bounds();
        assert!(b.west <= 28.752 && 28.752 < b.east);
        assert!(b.south <= 41.275 && 41.275 < b.north);
        assert!(tile.parent().unwrap().children().contains(&tile));
    }

    #[test]
    fn quadkey_matches_bing_example() {
        // Bing documentation example: tile x=3, y=5, zoom=3 is "213".
        assert_eq!(TileId::new(3, 3, 5).unwrap().quadkey(), "213");
    }

    #[test]
    fn antimeridian_wraps_and_poles_clamp() {
        let edge = TileId::new(4, 15, 0).unwrap();
        assert_eq!(edge.offset(1, 0).unwrap().x, 0);
        assert!(edge.offset(0, -1).is_none());
        let wrapped = TileId::from_lat_lon(0.0, 540.0, 4).unwrap();
        assert_eq!(wrapped, TileId::from_lat_lon(0.0, 180.0, 4).unwrap());
    }

    #[test]
    fn zoom_choice_tracks_altitude() {
        let low = choose_zoom(41.0, 300.0, 60.0, 1080.0, 1.0, 18);
        let cruise = choose_zoom(41.0, 11_000.0, 60.0, 1080.0, 1.0, 18);
        let high = choose_zoom(41.0, 100_000.0, 60.0, 1080.0, 1.0, 18);
        assert!(low > cruise && cruise > high, "{low} {cruise} {high}");
        assert_eq!(low, 18);
        assert!((12..=15).contains(&cruise), "cruise {cruise}");
    }

    #[test]
    fn ground_resolution_halves_each_zoom() {
        let a = TileId::ground_resolution_m(0.0, 10);
        let b = TileId::ground_resolution_m(0.0, 11);
        assert!((a / b - 2.0).abs() < 1e-9);
        assert!((a - 152.87).abs() < 0.1);
    }
}
