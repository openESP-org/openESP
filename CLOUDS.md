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

Second pass (muse-clouds3), tuned against real cloud photos
(cumulus from airliner windows, CB anvils, stratocumulus decks,
sunset cumulus, virga, mammatus; reference notes with sources in
the showcase folder, no photos in the repo):

- The first pass was soft because detail octaves were filtered
  out by march step length, which is far longer than a pixel
  footprint. Octaves now survive to kilometre steps, the march
  is 24 to 64 exponentially spaced steps, and edge hardness is
  per type: cumulus turns over in a few percent of a billow
  width, cirrus over half.
- Shape is three octaves (billow, lobe, tuft) carved by two
  cellular scales at physical sizes, with a two-octave weather
  field plus open lanes so coverage forms streets, clusters
  and clear slots instead of one uniform field.
- Lighting contrast follows photo ratios: sunlit tops near
  white without clipping, blue-grey shadow that never takes
  the sun tint, dark flat cumulus bases, pink sunset tops
  after bases go grey, narrow silver lining only near the sun.
- Types: fair cumulus, convective towers with anvil, virga and
  mammatus pouches under deck and anvil bases, stratocumulus
  cellular seams that thin but do not open at high coverage,
  altocumulus lens cells, cirrus fibres. Lightning flashes
  inside convective layers as a double pulse every few seconds.
- Quality tiers already exist as the cloud divisor: full
  resolution (1) for screenshots and strong GPUs, half (2,
  default) and quarter (4) with bilateral upsample and
  temporal reprojection. Measured offscreen on llvmpipe in
  the showcase notes; no GPU frame-time claim.

Still missing: authored weather map, time-sliced light volume,
froxel fog, condensation over the wing, windshield droplets
in cloud. Cloud shadows remain a per-fragment solar integral.

Third pass (muse-clouds4), after the CB silhouette render was
rejected as concerning. It was: the convective layer was a
broken coverage field around the camera, no tower, no anvil,
crunchy dithered edges. Deeper structure study of the supplied
files (config hierarchy and changelog only, no values or code
copied) mapped the pipeline logic worth borrowing:

- Layers overlap by role. Convective cloud sits on its own
  layer over the main layer, and a storm is split into core
  and top types, each with its own altitude band. One type
  cannot be both tower and anvil.
- Every type carries two altitude curves: a coverage curve
  (footprint width over height) and a density curve (how
  opaque the body is over height). Shape comes from the
  curves first, noise second.
- Weather maps and painter tiles decide where formations are;
  base noise shapes the body, detail noise only erodes it.
  Erosion depth and edge hardness are per type: deep and
  hard for convective walls, shallow and soft for decks and
  anvil rims.
- Lighting separates single scattering (two phase terms) from
  multiple scattering (two more, plus a per-type brightness
  cap so thin cloud does not glow), with a light march of
  bounded distance and a shared light volume, updated in
  time slices, feeding cloud shadow, ambient and particles
  from one occlusion field.
- Stepping is adaptive (base step, max step, growth factor)
  with signed-distance empty-space skipping, blue-noise
  jitter, temporal accumulation whose strength grows with
  distance, and upscaling that rejects pixelation when thin
  cloud crosses thick cloud.
- Effects hang off coverage thresholds: particle fields,
  droplets, lightning and wet surfaces all key on the same
  coverage field the density uses, so rain, spray and
  puddles agree with the cloud overhead. Flow maps and curl
  noise advect detail; upward scroll makes towers boil.

Our implementation of the missing pieces, own WGSL and noise:
convective cells on a coarse jittered grid with a coverage
curve (wide base, narrow tower, downwind anvil shelf),
density curve (denser aloft, thinner anvil), overshooting
dome, mammatus under the shelf, rain core and virga gated by
the cell, and the cell gate as empty-space skip. Grain fixes
are shared, not CB-only: detail octaves filter by pixel
footprint as well as march step, march jitter decorrelates
per frame so temporal accumulation averages it instead of
baking dither into edges, light-march start offset is
quantised coarsely, the bilateral upsample range widened,
temporal weight raised with a tighter history clamp, and
the multi-scatter floor lowered so flanks shade blue-grey
instead of flat white. Ambient dims under heavy cover.

Still missing: authored weather map and painter tiles, a
real time-sliced light volume (shadow and ambient still
integrate per fragment), froxel fog, coverage-gated
particles and droplets in cloud.

Fourth pass (muse-clouds5), after the CB at airliner altitude
render was rejected as a mess. It was: camera above a 7.7 km
top looking down on a shadow-side flank, alpha distance fade
letting the ground show through the tower, no lower deck for
scale, a circular disc anvil on the horizon, white mottling
where erosion holes let the bright interior through, tops
dimmer than reference (p95 167 against 179-212) and grain far
below reference (0.45 against 3.2-4.4), so over-soft as well
as dim.

Changes, own WGSL: aerial perspective is now colour haze
toward horizon blue instead of transparency; the cell profile
is a narrower lobed tower (radius modulated by angle and
height noise) under a wider anvil elongated downwind with a
fibrous shelf; convective density is higher with a
shape-modulated core floor and erosion concentrated at the
anvil rim so the flank stays solid; turret valleys self-shadow
from density sampled sunward; per-type brightness lifts ice
anvil and deck tops while the convective base darkens; virga
depth is in metres below base, not layer fraction; deck top
relief and seam contrast are deeper and the march reaches
42 km so relief runs to the horizon. The showcase scenes now
frame the airliner view at flight level beside a full-depth
cell over broken cumulus, and the deck view pitched so the
horizon is in frame.

Measured, 1280x640 half resolution: CB airliner p95 167 to
179, grain 0.45 to 1.71, no clipping; deck above p95 146 to
188 with relief to the horizon; cumulus morning unchanged
(mean 135.7 to 136.2, p95 181 both). Still short of the
reference images: tower turrets read smoother than
cauliflower, the anvil top is a smooth shelf from above, the
base is brighter than storm photos, and fine sparkle remains
on the flank at half resolution.
