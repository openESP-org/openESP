# Clouds

Target look: trueSKY in P3D and Blackrack's True Volumetric
Clouds for KSP (Release 5, EVE Redux/TVC 3.2.2.0, latest found
2026-12-15; v5 is the paid early-access line, v3 the free one).
Techniques reimplemented in our own WGSL from the published
literature (Schneider's Nubis work, Frostbite/Hillaire, Unreal
multi-scatter octaves), no code, textures or configs from either
product.

What those systems do that the old shader did not:

- Density is Perlin-Worley: billowy noise carved by cellular
  distance, domain-warped, eroded by high-frequency cellular
  noise at edges and tops. Value noise alone reads as smears.
- Cloud type shapes the height gradient: cumulus towers with
  flat bases, stratocumulus deck with cellular top and sagging
  dark base, convective tower with spreading anvil and virga
  shafts below, cirrus as stretched fibres. One slab for every
  METAR layer reads flat, which is exactly what Blackrack v5
  advertised fixing over v4.
- Lighting is a multi-scatter octave ladder over a cone light
  march, not one softened Beer term over a 950 m-filtered depth.
  Thick cloud stays bright on top, bases go dark not black,
  silver lining from the forward phase lobe, powder darkening
  on thin sun-facing edges, crepuscular forward glow.
- Fly-through is density, not a fade: near-field erosion detail
  streams past, the core whites out by extinction, and the
  nearest metres only fade enough to avoid a hard wall.
- Cost is controlled by filtering octaves finer than the march
  step to their mean, half/quarter resolution targets with
  bilateral upsample, and temporal reprojection. Ratios are
  measured offscreen on llvmpipe; no GPU frame-time claim.

Known gaps: no froxel fog grid, no authored weather map (layers
come from METAR coverage and type only), no lightning, cloud
shadows are a per-fragment solar integral not a shadow map,
godrays are the analytic forward-scatter term not screen-space
occlusion shafts.

Blackrack files supplied by the user were inspected at structure
level only (EVE Redux 3.2.2.0, Release 5 line): weather-map
coverage and type textures with painter tiles for cumulus fields,
open cells and pressure systems, a time-sliced light volume,
separate base and detail noise with erosion depth and edge
hardness, detail advection, single and multiple scattering terms,
adaptive step size, blue-noise jitter, coverage-gated particle
fields, droplets, lightning and wet surfaces. No code, textures
or config values were copied. Our equivalents are the regional
formation mask, boiling detail, octave scattering ladder and
adaptive march above; a real authored weather map, light volume
and lightning remain future work.
