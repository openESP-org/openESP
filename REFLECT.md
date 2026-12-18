# Reflections, occlusion and bloom

Track A of the P3D-level push, base muse at acd4aa3. The surface
response work in SURFACES.md gave every material specular, fresnel
and an analytic sky gradient to reflect. This track replaces the
gradient with the actual world, adds screen-space occlusion, and
gives bright things somewhere to bloom into.

## Dynamic environment cubemap

`env.rs` holds a 128 pixel RGBA16F cube at the aircraft with a
full mip chain. One face refreshes per frame, so a full update
takes six frames and reflections lag reality by at most that,
the same amortization P3D uses for dynamic reflections. Faces
render the sky with clouds marched inline along the face ray,
plus terrain, runway, apron, buildings and traffic. The aircraft
itself, transparent geometry, effects, grass, trees, autogen and
photo tiles stay out: a 128 pixel reflection cannot resolve them
and they cost the most draws. Screenshot captures render all six
faces in the capture frame, submitting and waiting per face so a
software rasterizer does not hold six scene renders of command
state at once.

Draw uniforms are camera-relative, so a face camera is the main
camera translated to the probe position two metres above the
aircraft origin. Geometry does not move, only the view-projection
carries the offset. Each face has its own uniform buffer, because
queue writes land before the encoder submits and faces sharing a
buffer would all render with the last matrix written.

The material shader samples the cube at a mip from roughness
squared once every face exists, and falls back to the analytic
sky probe before that and for the sun lobe the cube is too coarse
to hold. Faces bind a dummy cube, since binding the real cube
while rendering into it is a feedback loop, and the face uniform
zeroes the cube blend anyway.

Wet pavement reflects the same cube. Puddles sample it sharp,
damp concrete rough, which puts terminal, masts and sky into
standing water without a mirrored planar pass. It is a probe
approximation, not true planar reflection: the reflection is
correct at the aircraft and approximate across the apron, and the
aircraft itself never appears in it. Spawning into rain now
starts with soaked ground instead of drying in over twenty
seconds.

## SSAO

The HDR post pass reads the scene depth, reverse-Z, and computes
half-resolution ambient occlusion from sixteen hemisphere taps
with a per-pixel rotation that advances per frame. Radius scales
with distance, clamped between 0.12 and 2.2 metres. Sky and
anything past four kilometres occlude nothing. The composite
applies occlusion gated by luminance, so bright sky and sunlit
paint keep their light and contact areas under wings, gear and
buildings darken. Occlusion applies to the display image only,
never to the TAA history, so it cannot smear.

Depth plumbing: the scene depth target gained TEXTURE_BINDING,
and the SSAO shader has an MSAA variant selected by sample count.

## HDR bloom

Five-level pyramid over the linear HDR scene, half resolution
down to a thirty-second. The first level extracts highlights
above a soft threshold of 1.0 with Karis weighting so single
bright pixels do not shimmer; the rest blur and add back up with
a tent filter. Strength 0.32, added before the AgX grade in the
display composite only, not into TAA history.

Legacy specular bloom floor is honoured: opaque surfaces encode
the authored floor into scene alpha above 1, and the extraction
threshold drops by up to 55 percent where the floor is high, so
materials the author marked as blooming bloom first. The old
analytic lamp halo in effects.wgsl is reduced to a windowed core
lift that reaches zero at the sprite quad edge; the pyramid does
the wide skirt now.

## Night and apron fixes

Blended materials no longer answer floodlights, env and coat
like solid paint. Their response scales by alpha, which is what
turned authored light-cone planes at LOWK into grey quads with
hard edges. Blended unit-UV quads also fade the outer fifth to
nothing, since the authored gradient does not reach zero at the
border. Tiled glass is untouched.

Floodlight pools are shaped instead of even: cubic pool edge,
softened near field, distance exponent 1.65 over a 130 metre
range. The pool stays bright at the stand and falls to dark
between masts.

Slab joints wander. Both pavement paths share a low-frequency
warp so albedo and roughness joints line up but no longer rule a
graph-paper grid, per-slab tone varies wider, occasional darker
replacement slabs appear, and hairline cracks cross slabs.

## Honest gaps

No true planar reflection or SSR, so wet apron reflections are
probe-correct only near the aircraft. One probe at the aircraft,
not per-object probes, so distant scenery reflects the stand.
Cube faces exclude autogen, trees and the aircraft. SSAO is
half-resolution with no bilateral blur, and normals come from
depth derivatives, so thin geometry can halo. Bloom threshold
and strength are fixed, not exposure-adaptive. The black
concrete strip east of the LOWK stand is still near-black at
night; it is scenery content outside every pool. Rainbow still
appears in the overcast rain test scene, which is the effects
track's gating, not this one.
