# Blackrack / EVE support

openESP can read a user's own Blackrack Volumetric Clouds /
EVE install at runtime and map its cloud layer character onto
the built-in renderer:

```
openesp --blackrack-path <KSP root, GameData, or StockVolumetricClouds folder>
openesp --blackrack-path <...> --blackrack-report   # print mapping, exit
```

Licensing boundary, as implemented: Blackrack is paid
early-access work. Nothing of it is bundled, copied, or
redistributed in openESP: no shader code, no textures, no noise
assets, no config values, no derived presets. The importer
(`crates/esp-render/src/blackrack.rs`) parses the config files
of an install the user already owns, on their own machine, and
translates parameter roles onto our own WGSL cloud renderer.
Their textures are never loaded, not even locally: weather maps
and painter tiles are planet-scale artwork for another
simulator, and local reuse is still reuse of the artwork.
Their roles map onto our procedural noise instead. If no
install is found, the sim falls back to built-in clouds and
says why.

## Structure of an install (logic map)

From the config hierarchy, key names, and file roles only.

- `EVE_CLOUDS` holds `OBJECT` layers. A layer names a body, an
  altitude, drift speed, and optionally a 2D macro layer and a
  raymarched volume (`layerRaymarchedVolumeV5`). Layers overlap
  by role: a convective layer sits over the main layer, a storm
  splits into core and top types, each with its own altitude
  band. One type is never both tower and anvil.
- The volume node carries the renderer contract:
  `raymarchingSettings` (base step, adaptive step growth, max
  step, light march distance and steps, continuous accumulation
  distance), `noise` (erosion depth, optional Worley and curl
  sub-nodes), `lightVolumeSettings` (shared time-sliced light
  volume feeding cloud shadow, ambient, and particles from one
  occlusion field), `phaseFunctions` (two single-scattering and
  two multiple-scattering terms), coverage and cloud type maps,
  painter tiles and masks, flow map, and hooks for droplets,
  lightning, particle fields, wet surfaces, and ambient sound.
- `cloudTypes` holds `Item` types. Every type carries two
  altitude curves: `coverageCurve` (footprint width over
  height) and `densityCurve` (body opacity over height), as
  Unity-style keyframes. Shape comes from curves first, noise
  second. A type also carries its altitude band, base noise
  tiling, density, edge hardness, detail strength, coverage and
  type remaps for painter tiles, and effect densities
  (droplets, lightning frequency, particle field, wet
  surfaces) keyed to the same coverage field as the density,
  so rain and puddles agree with the cloud overhead.
- Weather maps are planet textures in roles: coverage, cloud
  type, normals, scaled colour, flow, plus signed distance
  fields for empty-space skipping. Painter tiles are formation
  stamps (cumulus fields and lines, open cells, pressure
  systems, stratocumulus cells) with coverage and type halves,
  placed by the weather map. Base noise shapes the body, detail
  noise only erodes it; erosion depth and edge hardness are per
  type, deep and hard for convective walls, shallow and soft
  for decks and anvil rims.
- Quality is separate (`raymarchedClouds.cfg`): light volume
  resolution and direct-light time slicing. Effects have their
  own configs: droplets (streak ratios, drying, specular),
  lightning (bolt sheets, spawn chance, sound ranges), particle
  fields (coverage threshold, fall speed, splashes), wet
  surfaces (accumulation and drying rates, puddle scale,
  coverage thresholds), shadows, and a planet-scale fallback.

## Mapping onto openESP

Our renderer marches three layers, each base, thickness,
coverage, convective flag, plus a style vector (density, edge
width, detail, brightness multipliers). The importer picks the
Earth-analogue layers and the roles that matter: deepest
convective, lowest ordinary, highest ordinary.

| EVE role | openESP |
|---|---|
| layer altitude | layer base |
| type altitude band | layer thickness, clamped to Earth weather |
| type density (extinction-like) | density multiplier, square-root normalised |
| noise edge hardness | edge turnover width multiplier |
| base noise tiling, erosion depth | detail scale and erosion multiplier |
| painter coverage remap midpoint | layer coverage (weather-map driven in EVE, no scalar exists) |
| skylight multiplier | brightness multiplier, bounded |
| convective type names | convective flag |
| coverage/type maps, painter tiles | procedural region, field, and lane noise (roles only, artwork not loaded) |
| flow map, curl noise | layer drift and domain warp (own implementation) |
| light volume, phase functions | own light march and multi-scatter ladder |
| droplets, lightning, particles, wet | own effects, coverage-keyed the same way |

In flight, weather still decides base and coverage when live
weather is on; the import decides layer character. With no
weather layers, the mapped layers are the sky.

## What this does not do

Mapped parameters cannot reproduce their look on their own.
The remaining difference is the shader and the light volume:
their time-sliced occlusion field, authored weather maps with
painter formations, and per-type curve shaping are the parts
that make their sky read the way it does. The next own-WGSL
steps, in order: a time-sliced light volume shared by cloud
shadow, ambient, and precipitation; coverage and density
curves per type instead of fixed height gradients; an authored
weather-map field (from live weather data, not their artwork)
driving formation placement; signed-distance empty-space
skipping for step budget. See CLOUDS.md for the current state.
