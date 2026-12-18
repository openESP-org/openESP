# Terrain, autogen, vegetation, water: gap to P3D and plan

Base audited: muse acd4aa3, worktree openesp-terrain2.

## What the competition does

Prepar3D v5: DirectX 12, trueSKY, NVIDIA WaveWorks 2.0 dynamic
ocean, updated global terrain, landclass, mesh, water and
shoreline data, 4k PBR runway textures, updated landclass,
road, shoreline and wake textures, SpeedTree types with seasonal
variants [1]. v6.1: high detail 3D tree models with wind and
precipitation effects, two-sided thin shading for trees, rotor
wash on vegetation, autogen vegetation LOD, additional terrain
detail textures [2]. P3D world options: mesh resolution to 1 m,
ground texture 7 cm to 2 m, 3D dynamic water reacting to wind
and weather, autogen draw distance plus separate vegetation and
building density sliders [3].

X-Plane 12: 3D trees with camera-facing billboard LOD, wind
animation from stiffness weights, and a dedicated translucent
vegetation shader where the normal map blue channel is
translucency, white for leaves, black for trunk [4]. That
backlit leaf glow is a large part of why XP12 forests read alive
at low sun.

MSFS 2024: terrain detail maps as a first-class layer over the
base surface [5], shore waves and foam as a wind-driven system
[6], displacement and fine ground detail at airport scale.

## Audit of ours at acd4aa3

- Terrain texture repeats every 1200 m (ground.rs uv = pos/1200)
  with no anti-repeat blend, no detail normal, colour flat per
  mesh cell softened only by ground_detail albedo noise at
  2.3/9/36 m. No slope rock tint, no macro patch variation past
  36 m, so midground is one repeating wash. That is the empty
  midground in the integrated renders.
- Trees: 112x112 grid over 850 m radius, fade out 350 to 700 m
  AGL. Past 850 m or above 700 m there is no vegetation at all,
  which is exactly the hard horizon tree strip: a ring of trees
  ending in bare terrain. P3D autogen draw distance is
  kilometres.
- Tree and autogen canopy shading: flat colour times height
  gradient, no translucency, no sun-direction term. Grass
  already has backlit glow; trees do not.
- Autogen buildings: one wall colour, roof fixed dark brown mix,
  window grid, base contact gradient from surfaces track. No
  roof variation, no wall texture breakup, no per-building hue
  drift beyond instance colour, no eaves or parapet AO.
- Water: wave normal perturbation plus sun glint and sky sheen
  exist. No depth colour, no shoreline foam, no crest foam, no
  shallow tint. Coastline is a hard colour edge.
- Airport markings: runway edge, centreline dashes, threshold
  stripes; taxiway centreline only. No touchdown zone, aiming
  point, taxiway edge lines, hold-short bars, blast pad
  chevrons, painted wear. Markings are flat colour with no
  breakup, so they read as decals.
- Grass: good wind, interaction, backlit. Radius and density
  are near-field only, fine.

## Plan, biggest wins first

1. Terrain anti-repeat plus detail normal in aircraft.wgsl:
   rotated second diffuse sample blended by macro noise breaks
   the 1200 m tile; procedural detail normal from noise
   gradient at 3 m and 14 m perturbs lighting; macro patch
   variation at 280 m and 1400 m; slope rock tint; all
   footprint faded.
2. Vegetation reach: tree radius 850 m to 2400 m with grid
   160, altitude fade 350/700 to 900/1800 m, distance fade
   shaped so the ring dissolves into haze instead of ending.
   Translucency term in trees.wgsl and autogen.wgsl canopy:
   sun through leaves toward camera, species weighted.
3. Autogen: roof colour palette by seed, wall breakup noise,
   parapet and eaves AO band, per-building hue drift, window
   variation. Contact gradient already there, strengthen.
4. Water: depth tint by land-class blue margin, shoreline foam
   band where water factor transitions, animated foam noise,
   crest foam by wave height, stronger env reflection.
5. Markings: touchdown and aiming point bars, taxiway edge
   lines, hold-short double bars at taxiway ends, chevrons,
   paint wear breakup in shader for marking mode.

## Sources

[1] https://www.prepar3d.com/SDKv5/prepar3d/what_is_new/new_v50.html
[2] https://www.prepar3d.com/SDKv6/prepar3d/what_is_new/new_v61.html
[3] https://www.prepar3d.org/SDKv6/prepar3d/options/graphics/world.html
[4] https://developer.x-plane.com/article/building-custom-3-d-trees/
[5] https://docs.flightsimulator.com/msfs2024/retail/devmode/menus/options/
[6] https://www.flightsimulator.com/release-notes-1-2-7-0-available-now-msfs-2024/
