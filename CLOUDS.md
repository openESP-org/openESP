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

Fifth pass (muse-clouds6), after the fourth-pass CB was
rejected as a mushroom, and as too big and too alone. It was:
a flat pancake anvil about four times the width of a narrow
smooth translucent stem, sparkly flank, no turrets, no dark
base or rain shaft, over flat cumulus patches and uniform
teal ground, one monument in an empty scene.

Changes, own WGSL: the cell is smaller relative to the scene
and the tower is most of the storm mass, about 7 km across
against an 11 km anvil, cap to stem under 1.5 instead of 4.
Six updraft columns at offset positions with their own top
heights, lean and convergence merge into the tower; the shape
noise field forms the cauliflower surface (its threshold was
too high, which is why the old flank was translucent) and the
turret union only floors the deep interior so the body never
opens holes. The anvil is a lens, thick over the overshooting
dome, underside rising and top falling toward a fibre-warped
rim, turret tops poking into it, instead of a flat sheet with
a sharp horizontal underside. Cells carry a maturity from
their grid hash: young towers have no anvil, mature cells
spread one, decaying cells keep debris while the tower fades,
and anvil debris drifts between cells. Relief shading moved
after the sun term, where it can actually shade the flank;
multi-scatter octaves are stronger so the sunlit side is
white instead of ambient grey. The surface under the sky is
sea and land patches with cloud shadows, not flat teal, and
the showcase CB scenes embed the cell in congestus and high
debris layers. Thick cumulus cells scale with layer depth.

Measured, 1280x640 half resolution, six render loops: CB
airliner cap about 340 px over a 270 px tower (was about
1050 over 260), mean 137.7 to 138.0, p95 179 to 187, grain
1.71 to 2.21, no clipping; deck mean 152.1 to 157.6, p95 188
to 190; cumulus morning mean 136.1 to 135.3, p95 181 to 183.
Still short: the tower is whiter and sparklier than storm
photos and its base is not dark enough, the rain shaft reads
as grey columns, the anvil top is still flattish, congestus
from above is beige patches rather than domed tops with blue
valleys, a beige haze band sits on the horizon, and the
neighbouring decaying cell fragments at its top.

Sixth pass (muse-clouds7), after the fifth-pass CB was
rejected as still weird: glittery white tower, beige congestus
pancakes slicing across it, beige horizon band, rain as grey
barcode columns, neighbouring cell dissolving into confetti,
flat dark sea. No lone effects: everything in the frame now
takes its light from one system.

The biggest cause was not shading at all. The lightning flash
fired at t=0 in every dry convective scene, scaled by density,
so the tower was lit white from inside with sparkle wherever
density varied, whatever the sun was doing. Flash is now gated
on rain and bounded. The rest, own WGSL: one sun colour and one
sky colour shared by cloud, rain shaft, sea glint, veiling
glare and haze, direct sun near white at working elevations;
the multi-scatter octaves are fed by blue sky so shadowed
flanks and valleys go blue-grey while tops stay white, and
valley shading pulls toward sky colour instead of just darker.
Detail octaves fade to their mean once the march step outgrows
their physical scale, which was the glitter; turret walls are
sharp so the visible surface is solid cloud, not a bright thin
shell; the light-march offset is smooth noise, not 900 m hash
blocks. Layers composite back to front by mean cloud distance,
so congestus behind the tower no longer draws over it in
strips. Congestus keeps turret width in thick layers instead
of scaling into pancakes, with domed tops and blue valleys.
Rain is one dark slate curtain under the core, streaks only
modulating a smooth radial profile, lit by the same sky as the
base it hangs from. The horizon gets a multiple-scattering
fill toward sky blue, the sea lifts and takes a sun glint, and
cloud shadows soften.

Measured, 1280x640 half resolution, six render loops: CB
airliner flank luminance 168 to 117 with blue minus red 0 to
+29, base 131 to 105, anvil top 178 to 159; ground base 142
to 90, sea 55 to 107; deck top blue minus red -17 to +4, the
beige is gone; cumulus morning mean 135.3 to 148.6, p95 183
to 208, brighter than before. Target photos sit near top 210,
flank 120, base 95, so the flank and base now land and the
top is still dim. Still short: congestus tops read as white
pancakes from above, the horizon band is blue now but still a
straight strip, flank sparkle is reduced not gone, the anvil
top edge is flat, the sea is flat away from the glint, and the
neighbouring cell still frays at its top edge.

## Seventh pass: de-glitch

The CB still read as a software glitch: halftone dot patches
on the flank, horizontal strata, blocky upsample texels, a
straight layer-top strip at the horizon, pancake congestus,
frayed neighbour top, flat anvil edge, flat sea. Causes found
in code: march jitter hashed the continuous ray with a lattice
hash, so neighbouring texels got correlated jitter in patches;
extinction saturated alpha in one step, so the visible surface
was a quantised step shell; shape and erosion octaves survived
past the scale where the march step could sample them; the
light march sampled unfiltered density, so sun leaked through
noise gaps as white speckles on a dark flank; temporal history
was nearest-texel, keeping half-resolution blocks alive; the
bilateral upsample range cut hard enough to print nearest
texels; far layers ended at the march limit in a straight cut.

Fixes, own WGSL: jitter hashes a quantised ray cell and
rehashes every frame at lower amplitude; extinction lowered
and far steps finer so opacity accumulates over several steps;
every octave fades to its mean once the step outgrows its
physical scale; light-march density is heavily filtered;
history colour is bilinear with a tighter clamp; upsample
keeps a bilinear weight floor; far cloud melts into haze by
distance, convective less than stratiform so neighbouring
cells survive; debris and horizon fill softened; a soft
shoulder on cloud light stops near-sun cumulus blowing out.
Measured flank high-frequency residual fell about 4x on the
airliner view and isolated bright pixels about 30x, banding
about 2.5x, cumulus p95 209 to 180 with no clipping anywhere.
Still short: the tower is softer and greyer than storm
photos, top brightness under target, horizon strip reduced
not gone, neighbour cell ghostly, congestus tops still flat
from above. The glitch artifacts are mostly gone; what
remains is softness, not sparkle.
