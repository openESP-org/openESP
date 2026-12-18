# Engine graphics: where openESP stands and the road to UE5/MSFS level

Written 2026-12-17 for the muse-engine2 pass. Sources are linked at
the end. This is about the renderer underneath the effects: light
units, the frame pipeline, geometry, shadows, indirect light and
temporal reconstruction. Effects tracks (rain, rainbow, spray,
bloom) sit on top of this and are not covered here.

## What "UE5 level" actually is

UE5 looks the way it does because several systems were designed as
one set [1][2]:

- **Nanite**: virtualized micropolygon geometry. Meshes are split
  into clusters of up to 128 triangles with a simplification DAG;
  a GPU compute pass picks a cut through the DAG each frame so
  drawn triangles track pixels, not source asset size. Draw-call
  and poly-count limits largely disappear for opaque geometry.
- **Lumen**: fully dynamic global illumination and reflections.
  Software ray tracing against signed distance fields of the scene
  (or hardware ray tracing against triangles), feeding a radiance
  cache, so bounce light responds to time of day and moving
  geometry with no lightmap bake.
- **Virtual Shadow Maps**: a 16k by 16k virtual shadow map per
  light, paged in 128x128 tiles only where visible surfaces need
  shadow, cached between frames. Consistent shadow detail from a
  brick to a mountain, no cascade seams.
- **TSR**: temporal super resolution. Render below native
  resolution, jitter the projection, reproject history with motion
  vectors, reconstruct. This is also the anti-aliasing.
- **World Partition, Niagara, Chaos, Substrate, MegaLights**:
  streaming cells, GPU particles, physics/destruction, layered
  materials, and many shadowed local lights. Supporting cast, not
  the look itself.

The lesson is not any single feature. It is that geometry,
shadows, indirect light and temporal reconstruction share data
(Nanite clusters feed VSM and Lumen) and everything is dynamic,
HDR and physically lit. A flight sim cannot copy the set
wholesale: view distances are 100 km, the sun and sky dominate
lighting, content is legacy P3D meshes with authored LODs, and
the cockpit is a small interior inside that huge exterior.

## What the flight sims do

**MSFS 2024** is the visual bar for the genre. Photometric
lighting (real intensities and colour temperatures from the sun to
a street light), reworked atmospheric lighting so cloud layers
take sun colour by altitude, ray-traced shadows in the virtual
cockpit only (not full ray-traced GI; community analysis is clear
that reflections are still screen-space with their artifacts),
streamed photogrammetry terrain with far more ground detail, and
a dedicated glass renderer for cockpit windows [3][4][5]. The
takeaway: most of the MSFS look is photometric HDR lighting,
atmosphere, terrain data and materials, not exotic ray tracing.

**X-Plane 12** rewrote lighting to be photometric and HDR end to
end: 16-bit float pipeline, light sources specified in real units
(candela per square metre), FAA-calibrated airport light
intensities, a computed sky from atmospheric scattering instead
of a painted texture so sky colour, aerial perspective tint and
scene lighting agree, plus a froxel cache for atmospheric
scattering over scenery [6][7]. This is the closest model for
openESP: same problem, same scale, no photogrammetry budget.

**Hillaire 2020** is the standard atmosphere technique both UE
and modern sims converge on: four small LUTs recomputed per frame
(transmittance 256x64, multiple scattering 32x32, sky-view
200x100, aerial perspective 32x32x32 froxels) instead of
Bruneton's 4D table, giving physical sky radiance and aerial
perspective for a few texture fetches per pixel. It assumes an
HDR pipeline with tonemapping; without HDR the LUT values clip
and the technique is pointless [8][9].

## Where openESP was before this pass

- LDR frame: scene rendered straight into the sRGB surface with
  MSAA resolve. Every fragment shader applied the AgX photo grade
  itself, so alpha blending, MSAA resolve and lamp sprites all
  happened in display space. Bright values clipped per fragment
  before they could blend. No post pass existed, so bloom, TAA
  and true refraction had nowhere to live.
- Lighting units were "linear-ish": white paint in noon sun near
  1.0, sun disc far above, ambient a flat grey constant times a
  daylight curve. Shadow sides had no sky colour, undersides no
  ground bounce. That flat ambient is a large part of the CG
  look in exterior shots.
- Sky, haze and fog were analytic approximations sharing a
  twilight curve, not a scattering integral. Height fog with
  forward scattering exists and works; aerial perspective over
  distant terrain is the same fog, not a froxel volume.
- No shadow maps at all (contact shadow ellipse only; shadow
  mapping is the muse-gfx2 track), no GI, no clustered lights
  (8 fixed spotlights in the camera uniform), no motion vectors,
  no temporal AA (clouds have their own temporal accumulation).
- Geometry: per-draw CPU submission, instancing for autogen,
  trees and grass, authored LODs from P3D content. No GPU
  culling, no cluster LOD. For legacy content this is less
  limiting than it sounds; the content itself is low-poly.

## What this pass implements

1. **HDR pipeline.** The scene renders into an RGBA16F target
   (MSAA resolve in linear HDR), then a post pass applies the
   AgX grade once, then the panel/menu overlay draws on top in
   display space. Fragment shaders write linear radiance;
   `photo_grade` is identity when the HDR flag
   (`camera.rain2.w`) is set, so offscreen test harnesses that
   render a shader straight to an LDR target keep their old
   behaviour. Blending, resolve and lamp sprites now happen in
   linear light, which is the precondition for bloom, TAA,
   refraction and any LUT atmosphere work.
2. **Sky irradiance probe (DDGI-lite, one probe).** The CPU
   integrates a hemispheric sky/ground irradiance from sun
   elevation, cloud coverage and visibility each frame and passes
   it in the camera uniform (`gi_sky`, `gi_ground`). Surface
   shaders replace the flat grey ambient with a hemisphere term:
   up-facing surfaces take blue sky irradiance, down-facing take
   warm ground bounce, scaled by cloud cover so overcast ambient
   goes grey and diffuse. This is the degenerate case of probe GI
   [10]: one probe at the aircraft, no occlusion. It fixes the
   flat shadow side and black underside without a probe grid.
3. **Temporal AA in the post pass.** Halton(2,3) sub-pixel
   projection jitter, history ping-pong in HDR, 3x3 neighbourhood
   clamping of history before blending [11][12]. No motion
   vectors yet, so history is screen-space and the clamp is what
   rejects stale history; weight is conservative and history
   resets on camera jumps, resize and screenshot frames are
   rendered with enough frames to converge. MSAA stays available;
   TAA plus 1x MSAA is the cheap path, TAA plus MSAA the quality
   path.

4. **Shadow cascades, clustered lights, atmosphere LUTs and
   froxel fog** (muse-shadow2 track). Three 2048 cascades at
   190 m, 650 m and 2 km in one depth array, texel snapped,
   border-faded, autogen buildings and trees cast and receive.
   Clustered forward lights replace the eight uniform
   spotlights: up to 512 lights, 16x9 tiles by 12 log-depth
   slices, CPU cluster assignment, specular response on
   aircraft, scenery and autogen; airfield lamps are generated
   from runway, taxiway and apron geometry at night. Hillaire
   LUTs regenerated by compute each frame: transmittance
   256x64, multiple scattering 32x32, sky-view 200x100 with a
   neutral grey overcast dome, and a 32x18x32 froxel volume
   carrying cumulative in-scatter and transmittance with
   height-fog density, patch noise, sun forward lobe and
   shadow visibility per froxel, so light shafts and aerial
   perspective share one medium. Sky, haze, env reflection
   and fog all read the LUTs; analytic paths remain as the
   fallback when the LUT flag is off. Limits: cluster
   assignment is CPU and conservative, froxel resolution is
   coarse, the sky probe still uses the analytic irradiance,
   and lamp positions come from airport geometry because
   scenery placements carry no light data.

## Priority order from here, for this sim specifically

Outdoor, sun/sky dominant, 100 km views, legacy content. In
order of visual payoff per unit of work:

1. **Shadow maps** (muse-gfx2 track). Nothing grounds an aircraft
   or a terminal like a real shadow. Cascaded maps with a tight
   near cascade for the aircraft and airfield, texel snapping,
   PCF. VSM-style paging is the upgrade path once cascades work;
   Nanite-fed VSM is out of reach without virtualized geometry.
2. **Hillaire atmosphere LUTs.** Replace analytic sky/haze with
   transmittance, multiple-scattering and sky-view LUTs, and the
   aerial-perspective froxel volume for terrain. One consistent
   scattering model for sky, horizon, distant mountains and
   cruise altitude. Now possible because the pipeline is HDR.
   The sky irradiance probe should then sample the sky-view LUT
   instead of the analytic approximation.
3. **Froxel volumetric fog** sharing the aerial-perspective
   volume: density, in-scatter and shadow visibility per froxel,
   so fog banks, low cloud and light shafts are one medium
   instead of height fog plus cloud slabs. Clustered light lists
   belong in the same froxel grid.
4. **Clustered forward lights.** Replace the 8 uniform spotlights
   with a storage buffer of lights and a frustum cluster grid
   (16x9x24 log-depth slices is the usual shape) culled in
   compute [13]. Airfields have hundreds of lamps that should
   light pavement, fog and fuselage, not just glow as sprites.
   Keep forward rendering: MSAA, alpha-tested foliage and legacy
   materials all prefer it over deferred.
5. **Probe GI grid (DDGI proper).** A small probe volume around
   the aircraft and airfield, updated by rasterizing or ray
   marching against SDFs of nearby geometry, gives cockpit bounce
   and hangar/interior indirect light. Full DDGI needs ray
   tracing [10]; wgpu ray tracing and mesh shading are still
   experimental extensions, not core WebGPU [14], so SDF tracing
   in compute (the Lumen software path) is the portable route.
6. **GPU-driven geometry.** Indirect draws with compute frustum
   and occlusion culling for autogen, trees, grass and scenery
   placements; cluster LOD for terrain and autogen buildings.
   True Nanite needs mesh shaders or a compute software rasterizer
   and content re-authored into clusters; legacy P3D meshes gain
   little. Terrain is the one place virtualized geometry would
   pay, because we generate it.
7. **Temporal upscaling (TSR-like).** Needs motion vectors from
   every draw (previous model matrices) and depth; then render
   at 0.66x and reconstruct. This is a performance feature more
   than a look feature, and it depends on the TAA foundation
   from this pass plus motion vectors.
8. **Screen-space reflections/GI, hybrid ray tracing.** Water and
   wet pavement reflections first (SSR with roughness, falling
   back to sky probe). Hardware ray tracing only when wgpu
   exposes it portably; cockpit ray-traced shadows (the MSFS
   2024 scope) are the realistic first use.

## Honest distance from UE5/MSFS

After this pass openESP has the same *shape* of pipeline as
X-Plane 12 (HDR, photometric-ish units, computed sky, temporal
reconstruction) at a fraction of the content and polish. The gap
that remains is, in order: shadows, atmosphere quality, terrain
and autogen data density, materials (legacy textures are diffuse
only in most P3D content), indirect light occlusion, and sheer
asset quality. UE5's gap is mostly geometry detail and GI, which
matter least at flight-sim distances; MSFS's gap is mostly data
(photogrammetry, streamed terrain) and atmosphere. Neither gap
closes with one technique; the list above is the order that
closes it fastest for this sim.

## Sources

1. Epic, Unreal Engine 5 overview (Nanite, Lumen, VSM, TSR):
   https://www.unrealengine.com/unreal-engine-5
2. Fortnite UE5.1 feature detail:
   https://www.fortnite.com/news/drop-into-the-next-generation-of-fortnite-battle-royale-powered-by-unreal-engine-5-1
3. MSFS 2024 weather and atmosphere:
   https://msfsaddons.com/2024/09/21/heres-everything-you-need-to-know-about-weather-in-microsoft-flight-simulator-2024/
4. MSFS 2024 technical deep dive (photometric lighting, terrain):
   https://msfsaddons.com/2024/09/19/microsoft-flight-simulator-2024-fully-detailed-a-comprehensive-look-at-the-next-gen-sim/
5. MSFS ray tracing scope discussion (cockpit shadows only, SSR):
   https://forums.flightsimulator.com/t/anyone-using-raytracing/662977
6. Laminar, photometric lighting developer blog:
   https://developer.x-plane.com/page/6/?article
7. X-Plane 12 lighting and sky summary:
   https://thresholdx.net/lrskle/
8. Hillaire 2020, A Scalable and Production Ready Sky and
   Atmosphere Rendering Technique (EGSR 2020), summary:
   https://www.magog.dk/blog/pbAtmosphere/
9. Hillaire LUT pipeline reference:
   https://sky.docs.pmnd.rs/api/luts
10. Majercik et al. 2019, Dynamic Diffuse Global Illumination
    with Ray-Traced Irradiance Fields:
    https://cim.mcgill.ca/~derek/files/publication-files/DDGI-lowres.pdf
11. Temporal anti-aliasing implementation notes:
    https://airliang.github.io/TAA.html
12. TAA explained (jitter, reprojection, neighbourhood clamp):
    https://www.mysimulator.uk/content/articles/temporal-anti-aliasing.html
13. Clustered shading and many lights:
    https://graphics.taosengine.com/32_many_lights.html
14. wgpu documentation (experimental ray tracing and mesh
    shading extensions): https://docs.rs/wgpu/29.0.4/wgpu/
