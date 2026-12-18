//! World data sources with their licence terms attached. The cache
//! policy is part of the type, not a comment: stream-only sources
//! cannot enter the rolling cache, and every source carries the
//! attribution string the UI must show while it is on screen.

use crate::tile::TileId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachePolicy {
    /// Licence permits storing tiles locally for offline reuse.
    RollingCache,
    /// HTTP caching per response headers only. No prefetch, no
    /// offline store, no tile database.
    HttpCacheOnly,
}

#[derive(Clone, Copy, Debug)]
pub struct Source {
    pub id: &'static str,
    pub name: &'static str,
    pub attribution: &'static str,
    pub cache_policy: CachePolicy,
    pub key_required: bool,
    pub max_zoom: u8,
    pub extension: &'static str,
    /// URL template with {z}, {x}, {y}. Empty for session-based
    /// sources that are not fetched tile by tile here.
    pub url_template: &'static str,
}

impl Source {
    pub fn tile_url(&self, tile: TileId) -> Option<String> {
        if self.url_template.is_empty() || tile.zoom > self.max_zoom {
            return None;
        }
        Some(
            self.url_template
                .replace("{z}", &tile.zoom.to_string())
                .replace("{x}", &tile.x.to_string())
                .replace("{y}", &tile.y.to_string()),
        )
    }
}

pub const SOURCES: &[Source] = &[
    Source {
        id: "aws-terrarium",
        name: "AWS Terrain Tiles (Tilezen terrarium DEM)",
        attribution: "Terrain Tiles, Mapzen/Tilezen; SRTM courtesy of the U.S. Geological Survey; \
                      GMTED2010 and ETOPO1 courtesy of NOAA; see tilezen/joerd attribution",
        cache_policy: CachePolicy::RollingCache,
        key_required: false,
        max_zoom: 15,
        extension: "png",
        url_template: "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png",
    },
    Source {
        id: "eox-s2cloudless-2016",
        name: "EOX Sentinel-2 cloudless 2016 (10 m)",
        attribution: "Sentinel-2 cloudless - https://s2maps.eu by EOX IT Services GmbH \
                      (Contains modified Copernicus Sentinel data 2016 & 2017), CC BY 4.0",
        cache_policy: CachePolicy::RollingCache,
        key_required: false,
        max_zoom: 14,
        extension: "jpg",
        // WMTS REST order is z/y/x; the template keeps {y} before {x}.
        url_template: "https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless-2016_3857/default/g/{z}/{y}/{x}.jpg",
    },
    Source {
        id: "copernicus-glo30",
        name: "Copernicus DEM GLO-30 Public (1 degree COG tiles)",
        attribution: "Produced using Copernicus WorldDEM-30, DLR e.V. 2010-2014 and \
                      Airbus Defence and Space GmbH 2014-2018, provided under COPERNICUS \
                      by the European Union and ESA",
        cache_policy: CachePolicy::RollingCache,
        key_required: false,
        max_zoom: 0,
        extension: "tif",
        url_template: "",
    },
    Source {
        id: "overture-buildings",
        name: "Overture Maps buildings theme (GeoParquet)",
        attribution: "Overture Maps Foundation; OpenStreetMap contributors, ODbL 1.0",
        cache_policy: CachePolicy::RollingCache,
        key_required: false,
        max_zoom: 0,
        extension: "parquet",
        url_template: "",
    },
    Source {
        id: "google-photorealistic-3d-tiles",
        name: "Google Photorealistic 3D Tiles (Map Tiles API)",
        attribution: "Google; per-tile copyright from asset.copyright must be displayed",
        cache_policy: CachePolicy::HttpCacheOnly,
        key_required: true,
        max_zoom: 22,
        extension: "glb",
        url_template: "",
    },
    Source {
        id: "cesium-ion",
        name: "Cesium ion (World Terrain, OSM Buildings, imagery sessions)",
        attribution: "Cesium; OpenStreetMap contributors for OSM Buildings (ODbL); \
                      imagery provider attribution as served",
        cache_policy: CachePolicy::HttpCacheOnly,
        key_required: true,
        max_zoom: 18,
        extension: "terrain",
        url_template: "",
    },
];

pub fn by_id(id: &str) -> Option<&'static Source> {
    SOURCES.iter().find(|s| s.id == id)
}

/// Copernicus GLO-30 public COG URL for the 1x1 degree tile whose
/// south-west corner is at the given whole degrees. Ocean tiles and a
/// small set of withheld countries return 404; callers fall back to
/// GLO-90 or terrarium there.
pub fn copernicus_glo30_url(south_lat_deg: i32, west_lon_deg: i32) -> String {
    let ns = if south_lat_deg >= 0 { 'N' } else { 'S' };
    let ew = if west_lon_deg >= 0 { 'E' } else { 'W' };
    let name = format!(
        "Copernicus_DSM_COG_10_{ns}{:02}_00_{ew}{:03}_00_DEM",
        south_lat_deg.abs(),
        west_lon_deg.abs()
    );
    format!("https://copernicus-dem-30m.s3.amazonaws.com/{name}/{name}.tif")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_policy() {
        let dem = by_id("aws-terrarium").unwrap();
        let tile = TileId::new(12, 2378, 1539).unwrap();
        assert_eq!(
            dem.tile_url(tile).unwrap(),
            "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/12/2378/1539.png"
        );
        assert!(dem.tile_url(TileId::new(16, 1, 1).unwrap()).is_none());
        let s2 = by_id("eox-s2cloudless-2016").unwrap();
        assert!(s2.tile_url(tile).unwrap().ends_with("/12/1539/2378.jpg"));
        assert_eq!(
            copernicus_glo30_url(41, 28),
            "https://copernicus-dem-30m.s3.amazonaws.com/\
             Copernicus_DSM_COG_10_N41_00_E028_00_DEM/\
             Copernicus_DSM_COG_10_N41_00_E028_00_DEM.tif"
        );
        for source in SOURCES {
            assert!(!source.attribution.is_empty(), "{}", source.id);
            if source.key_required {
                assert_eq!(source.cache_policy, CachePolicy::HttpCacheOnly);
            }
        }
    }
}
