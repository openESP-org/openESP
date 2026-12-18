# Graphics push, December 18

Provenance: built-in renderer, real Project Airbus A320 at real
LOWK scenery, llvmpipe 1280x800. Not Blackrack, no imported
configuration. Judged against JetPhotos daylight apron photos,
P3D v5, X-Plane 12 and MSFS apron scenes in similar light.

## Why it looked nowhere good

Utku is right. The integrated frame fails on sight before any
metric: white glow trapezoids hanging in daylight sky, an apron
like graph paper, a washed white terminal, mint trees on a grey
strip, a matte fuselage with a diffuse blob shadow, and at night
a green horizon over a foreground apron lit like day with a black
diagonal band. Architecture landed; the image did not.

Top visible causes, ranked:

1. Ambient to sun ratio. Sky irradiance was 0.28 to 0.53 against
   a 0.65 diffuse sun term, so shadow sides sat at roughly 60
   percent of lit sides. Real noon direct sun is near 100,000
   lux and sky diffuse near 10,000 to 15,000, a ratio near 0.12.
   X-Plane 12 photometric lighting is built on exactly this:
   real light levels, HDR end to end, camera exposure on top
   (developer.x-plane.com, Photometric Lighting). With ambient
   that high nothing can have a shadow side, which is the
   flatness in every frame.
2. Authored light-cone planes lit as solid surfaces. Blended
   unit-UV quads took sun, ambient, env and lamp light and
   showed their rectangle in daylight. A cone is not a surface.
3. Apron breakup too weak and too regular: 7.5 m slabs, even
   tone, faint stains, no tire arcs, joints ruling the frame.
4. Night horizon green: twilight radiance floor held at 10
   percent with a green-leaning arch and pollution term, so
   20:00 UTC read as teal dusk, not night.
5. Tree palette too pale and yellow-green; aerial perspective
   washed it to mint at the horizon strip.
6. Building env reflection too strong at grazing angles,
   washing facades and the hangar glass white-blue.
7. No deterministic weather preset, so wet and overcast scenes
   could not be rendered on demand for tuning.

P3D v5 reference points: dynamic reflections replace the static
env map with a camera env map at 128 to 1024, HDR exposure and
bloom scalars are tuned as a system, PBR metallic map packs
metallic, occlusion, reflectance and smoothness
(prepar3d.us SDK lighting, prepar3d.org PBR materials). MSFS
glass is alpha near 0.01, roughness near 0, reflection driven,
not a lit translucent solid (docs.flightsimulator.com,
Windshield And Windows). That is the model for the glow-quad
and glass fix: mostly reflection, almost no diffuse.

## Changes

- Sky irradiance cut to a physical ratio, direct sun diffuse
  raised to compensate, specular top end raised. Lit surfaces
  keep their level, shadow sides drop.
- Glow and glass quads: gradient squared, wider edge fade,
  diffuse suppressed, faint emissive only at night.
- Apron: stronger aggregate, stains, oil, tire arcs, patch
  tone, wider slab tone, lighter joints.
- Night sky floors lowered, arch and pollution cooled and
  dimmed.
- Tree palette darkened and saturated.
- Autogen env wash cut, sun specular raised.
- `--weather-preset clear|overcast|rain|cb|fog` for
  deterministic render scenes.

## Still not P3D

After four render loops on the A320 at LOWK (day, night, rain
preset, VC), measured against the integrated frame:

- Exterior day mean luminance 118.9 to 114.1, p5 76 to 50,
  p95 193 to 201. Shadow sides and the aircraft shadow now
  read; the frame has a lit side and a shadow side.
- Night mean 69.8 to about 56, black share 4.2 to 16.6
  percent. The olive horizon is pulled to blue-black.
- Rain preset renders deterministic wet overcast with streaks
  and a darker soaked apron, but no true puddle mirror.

Still visible, honestly:

- Light-cone cards at the floodlight masts. The opaque
  authored planes are now discarded in shader when bright,
  greyscale and alpha below 0.9; verified in the final loop.
- Terminal facade still flat white; the texture has no
  breakup and procedural facade AO is not there yet.
- Apron slabs still regular; breakup helps, markings and
  edge blending do not exist yet.
- Foreground night apron still too even; floodlight pools
  need real mast positions from scenery placements.
- Black lightmap blotch left of the terminal at night and
  the dark diagonal concrete strip remain, softened only.
- Horizon strip and grey fallback ground beyond the photo
  tiles, mint-leaning distant trees.
- Hangar glass washed white-blue from the VC.
- Frankenstein livery is content, not code.
- MSFS models: UH-60 wears variant parts, FBW fuselage dark,
  Bagolu translucent white. Those are loader and material
  gaps, judged in the acceptance matrix, not fixed here.
- No GPU frame-time claim from llvmpipe renders.
