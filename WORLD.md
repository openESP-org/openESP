# World streaming: our own photogrammetry, terrain and rolling cache

Goal: MSFS-class world without Microsoft data. Photogrammetry cities,
real terrain and imagery everywhere, a rolling cache that prefetches
along the route and flies offline, all on data whose licence we can
actually comply with. Researched 2026-12-18. Prototype in
`crates/esp-world`.

## The hard constraint first

The best-looking source cannot be cached. Google Photorealistic 3D
Tiles terms forbid prefetching, storing or caching content beyond
HTTP response headers, and offline use is a prohibited use case [1].
Cesium ion third-party content (Bing, Google, Azure imagery) is
token-gated SaaS content with attribution that must not be removed
[2]. Bing Maps terms forbid copying, caching or retaining maps and
images, and Bing Maps for Enterprise is being retired into Azure
Maps, whose caching is capped and purpose-limited [3][4].

So the architecture splits in two, and the split is enforced in code,
not policy prose:

- **Stream-only layer** (`CachePolicy::HttpCacheOnly`): Google
  Photorealistic 3D Tiles and Cesium ion content, rendered live with
  attribution on screen, HTTP cache headers honoured, nothing
  written to the rolling cache, no prefetch, no offline. The cache
  `put` and the fetch path both refuse these sources.
- **Rolling-cache layer** (`CachePolicy::RollingCache`): open data
  whose licence permits local storage. This is the layer that
  prefetches along a route, survives offline, and ships as the
  default world. It must look good on its own, because it is the
  only layer guaranteed present.

## Sources

### Photogrammetry

| Source | Look | Terms | Cost |
| --- | --- | --- | --- |
| Google Photorealistic 3D Tiles | Best available. Global photogrammetry mesh, streamed as OGC 3D Tiles with glTF payloads | API key, billing enabled, attribution incl. per-tile `asset.copyright`, no caching/prefetch/offline [1] | 1,000 root tileset requests/month free, then $6.00 per 1,000 to 100k, tiering to $2.40 above 5M. One root request is a session up to 3 hours [5] |
| Cesium ion bundle | Same Google tiles plus World Terrain, OSM Buildings, Bing/Google/Azure imagery sessions | Token SaaS, attribution must stay, integrator licensing for products used outside your organisation [2][6] | Community free (15 GB streaming/month, 1,000 Google root tiles), Commercial $1,788/yr (150 GB, 5,000), Premium $5,988/yr (500 GB, 10,000) [6] |
| Own photogrammetry | Only where we or users capture it | Ours | Capture and tiling cost, not per-user |

Cost model for Google tiles: a flight is one root request per
session, so a user flying 30 sessions a month costs about $0.18 at
the first paid tier, and the free cap covers roughly 33 such users.
The bill is not the problem. The problem is that every user needs
their own API key with billing enabled, or we pay centrally and
become the integrator Cesium and Google both price separately.
Design decision: bring-your-own-key, optional layer, off by
default. The sim must be complete without it.

### Terrain

- **AWS Terrain Tiles (terrarium)**: global DEM as 256 px PNG tiles
  to zoom 15, elevation packed `(R*256 + G + B/256) - 32768` m,
  merged from SRTM, GMTED2010, ETOPO1, USGS 3DEP and national
  models. Free, no key. Per-source attribution required [7][8].
  This is the prototype source and the default DEM.
- **Copernicus DEM GLO-30 Public**: 30 m DSM, 1x1 degree cloud
  optimised GeoTIFFs on AWS Open Data, no account needed, free
  worldwide licence with attribution, commercial use included.
  Ocean has no tiles and a small set of countries is withheld at
  30 m (GLO-90 covers them) [9][10]. Better vertical quality than
  terrarium in mountains; heavier to fetch (whole degree tiles),
  so it is a prefetch/offline-pack source, not a per-frame one.
  Note it is a surface model: roofs and canopy are in the height.
- **Cesium World Terrain**: quantised-mesh, good quality, but ion
  SaaS terms, so stream-only in our split.

### Imagery

- **EOX Sentinel-2 cloudless**: 10 m global cloudless mosaic.
  The 2016 version is CC BY 4.0, cacheable with attribution. The
  2018-2024 versions are CC BY-NC-SA 4.0 for non-commercial use,
  commercial use needs an EOX licence [11]. Default to 2016 for
  the rolling cache; offer newer years only under their terms.
  10 m is honest satellite imagery: fields, coastlines and city
  texture read well from altitude, individual buildings do not.
  That gap is what autogen and the stream-only photogrammetry
  layer fill.
- Bing/Azure/Google imagery: stream-only per above, never cached.

### Buildings and autogen

- **Overture Maps buildings**: global footprints conflated from OSM,
  Microsoft ML footprints, Google Open Buildings and Esri, with
  height and floor count where a source has them, GeoParquet on
  S3/Azure. Theme licence ODbL 1.0, attribution to Overture and
  OpenStreetMap contributors [12]. ODbL share-alike applies to
  derivative databases: our processed building tiles derived from
  it must be offered under ODbL. That is compatible with an open
  sim, but it is a real obligation to design around, not a footnote.
- **Microsoft Global ML Building Footprints** alone are CDLA
  Permissive 2.0 (attribution only), 1.4 billion buildings with
  height where measured [12]. Where ODbL is a problem, this is
  the fallback with weaker conflation.
- **Cesium OSM Buildings**: extruded LOD1 from OSM via ion,
  stream-only in our split, ODbL data under ion terms [2].

Autogen plan: extrude footprints to height (or floors x 3 m, or a
class-based default), roof shape from Overture roof fields where
present, facade texture from a small authored atlas keyed by
building class, window emissive at night. Vegetation from OSM
landuse plus imagery green detection, instanced like current
autogen. Water from OSM/Overture water polygons plus DEM water
mask, flattened to local level.

## Streaming design

### Tile addressing and LOD

Slippy-map tiles (Web Mercator) for DEM and imagery, quadkeys where
footprint datasets use them, OGC 3D Tiles for photogrammetry and
building tilesets. 3D Tiles selection is screen-space error: each
tile declares geometric error in metres, the client projects it and
refines while it exceeds a pixel budget (CesiumJS defaults to
16 px) [13][14]. The prototype applies the same test to raster
tiles: `choose_zoom` picks the finest zoom whose texel covers at
most the target screen pixels at current height above ground.
Rings widen at coarse zooms for the horizon; fine zooms stay tight
around the aircraft and the route corridor.

Terrain patches are regular grids meshed from the DEM with central
-difference normals, imagery draped by UV, and a dropped skirt so
coarser neighbours do not crack. Water samples flatten to sea or
lake level and take the water shader. Airport flattening polygons
from scenery override DEM height inside their boundary, as now.

### Rolling cache

`crates/esp-world/src/cache.rs`, implemented and tested:

- On-disk store `cache/<source>/<zoom>/<x>/<y>.<ext>`, index
  rebuilt by scanning on open, so restarts keep the cache.
- Byte budget (user setting, default 512 MB in the probe; MSFS
  defaults are far larger and ours should offer 10-100 GB).
- LRU eviction by last access; pinned tiles (under and ahead of
  the aircraft) are never evicted, cache may sit over budget
  rather than drop them.
- Atomic publish: write `.part`, rename. A crash cannot leave a
  torn tile.
- Licence enforcement: `put` and `fetch_tile` refuse
  `HttpCacheOnly` sources. Google tiles physically cannot enter
  the rolling cache through this API.
- Prefetch planner: given route waypoints and zooms, returns
  missing tiles nearest-first, rings around each waypoint, wider
  at coarse zooms. Download before departure or stream ahead in
  flight; either way the corridor is cached before arrival.
- Offline: cache hits never touch the network. A prefetched route
  flies with no connection, with attribution still shown.

Still to build: concurrent fetch queue with bandwidth cap,
per-source zoom pyramids in one plan (DEM and imagery zooms
differ), cache size UI, integrity check on scan, and tile
transcoding to a compact local format (BC7 imagery, quantised
DEM) to cut disk and upload cost.

### Attribution

Every source in the registry carries its attribution string, and
`attribution_lines` returns the set for layers on screen. The UI
shows it in a corner credit line, like every map product does.
Hiding it breaches most of these licences.

## Quality vs MSFS, honestly

MSFS wins today on data, not renderer: Bing aerial imagery at
centimetre-to-decimetre resolution in cities, photogrammetry
everywhere it matters, and a decade of hand-placed scenery. Our
open stack is 10 m imagery, 30 m DEM, extruded footprints. From
cruise altitude that reads close: real coastline, real fields,
real city shape, real mountains. On short final into a city it
does not: no photogrammetry texture on buildings, no individual
rooftops in imagery.

The two paths that close the gap, in order:

1. Google Photorealistic 3D Tiles as an optional bring-your-own
   -key stream-only layer. Instant MSFS-class cities where Google
   has coverage, at the cost of no cache and an attribution bar.
   Needs a 3D Tiles client: tileset traversal, glTF loading,
   geometric-error selection, session token handling.
2. Better open data over time: Copernicus DEM packs, newer
   Sentinel-2 under EOX commercial licence if the project ever
   has revenue, Overture heights improving, user-contributed
   photogrammetry tiled with open tools.

What we will not do: scrape Bing/Google tiles into a cache, reuse
MSFS streamed data or rolling cache, or ship keys. Those are the
exact things the terms prohibit, and the open stack is good
enough to not need them.

## Prototype status

Implemented in `crates/esp-world` (branch `muse-world`):

- Tile math: lat/lon to tile, bounds, quadkey, parent/children,
  antimeridian wrap, ground resolution, screen-space zoom choice.
- Source registry with licence, attribution, cache policy, key
  requirement, URL templates; Copernicus COG URL builder.
- Rolling cache: budget, LRU eviction, pinning, atomic writes,
  reopen scan, prefetch planner, stream-only refusal. Tested.
- Terrarium DEM decode, bilinear sampling, water fraction,
  terrain patch meshing with normals, UVs and skirt. Tested.
- `world-probe` binary: fetches DEM plus imagery through the
  cache for a lat/lon/zoom, prints tile, height range, water
  fraction, cache stats and attribution, writes a hillshade PPM.

Not yet: renderer integration (patch into esp-render terrain),
imagery draping in the sim, 3D Tiles client, Overture building
ingest, fetch queue. Those are the next tracks, in that order.

## Sources

[1] Google Map Tiles API policies, caching and offline restrictions:
https://developers.google.com/maps/documentation/tile/policies
[2] Cesium third-party terms, OSM Buildings ODbL, Bing/Google terms:
https://cesium.com/legal/third-party-terms/
[3] Bing Maps end user terms, no copy/cache/retain:
https://www.bingmapsportal.com/terms/EndUserTerms
[4] Azure Maps migration and caching limits:
https://docs.microsoft.com/en-us/azure/azure-maps/migrate-from-google-maps
[5] Google Maps Platform pricing, Photorealistic 3D Tiles SKU:
https://developers.google.com/maps/billing-and-pricing/pricing
[6] Cesium ion pricing plans and quotas:
https://cesium.com/platform/cesium-ion/pricing/
[7] AWS Terrain Tiles terrarium endpoint and encoding:
https://maplibre.org/flutter-maplibre-gl/layers/color-relief/
[8] Terrarium formula and attribution:
https://ts-maps.stacksjs.com/concepts/terrain
[9] Copernicus DEM on AWS Open Data:
https://aws.amazon.com/marketplace/pp/prodview-yl3hc4awgb5pu
[10] Copernicus DEM licence and coverage notes:
https://docs.digitalearthafrica.org/en/latest/data_specs/COP_DEM_specs.html
[11] EOX Sentinel-2 cloudless licences by year:
https://eox.at/2025/03/sentinel-2-cloudless-2024
[12] Building footprint datasets, licences and heights:
https://galerigis.com/en/blog/building-footprint-data
[13] OGC 3D Tiles specification:
https://docs.ogc.org/cs/18-053r2/18-053r2.html
[14] 3D Tiles geometric error and screen-space selection:
https://www.spatialworkflow.io/three-d-tiles-explained/

## Renderer integration (world2)

`--world` streams open data around the airport into the renderer:
DEM terrain grid (30 km radius, airport flatten polygon from
runways/aprons blended over 1.2 km, water mask at sea level),
Sentinel-2 imagery draped as photo tiles over the grid, and
footprint buildings from `--world-buildings <geojson>` extruded as
autogen, excluded inside the airport flatten. Tiles go through a
nearest-first fetch queue into the rolling cache
(`--world-cache <dir>`, default temp dir); `--world-offline`
restricts to cache and labelled synthetic relief for missing
tiles. Attribution lines print at startup and must stay visible
in the UI while the layer is shown. Where simulator elevation
exists it wins for terrain; world imagery and buildings still
layer in. Synthetic fallback is always labelled in the log.
