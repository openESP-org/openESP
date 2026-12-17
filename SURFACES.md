# Surface response

Why openESP looked FS9-like on real content, and what changed.
Base audit: antiflat research, 2026-12-17, muse at aeeba14.

## Diagnosis

The renderer had a real PBR shader, but only Prepar3D PV44 PBR
materials reached it. Legacy FSX/P3D v3/v4 materials, which is
almost all aircraft and scenery content in the wild, had their
specular, detail, reflection and fresnel maps parsed in
esp-formats and then dropped in esp-assets. Scenery placements,
ground, terrain and photo tiles submitted no material response
at all. Everything shaded as Lambert diffuse plus hemisphere
ambient: no specular, no environment reflection, no fresnel, no
view dependence. That is the FS9 shading model with a modern sky
around it, and the eye reads the surface first.

Measured on the integrated exterior render: mean luminance
116.2, p95 162, p99 177, zero clipped pixels. Nothing in a noon
shot was brighter than matte white paint, and nothing occluded
at contact areas. Missing top end plus missing bottom end is
the flatness. Tonemapping and exposure were not the problem.

## What landed

One unified surface response in aircraft.wgsl. Every solid
surface gets specular, fresnel and environment reflection, the
X-Plane 12 rule: no diffuse-only path.

- Legacy materials: specular, detail, reflection and fresnel
  maps carried through esp-assets, uploaded in dynamic.rs,
  packed into the draw uniform by material::legacy_surface.
  Specular colour and power, specular map RGB and alpha power
  scale, reflection scale in percent (the SDK airliner recipe
  is 30), blend environment by inverse diffuse alpha (0x2000)
  or specular map alpha (0x4000), global environment flag
  (0x40), fresnel ramp sampled by ndotv when authored for
  reflection (0x100), ambient light scale, detail scale and
  specular bloom floor all reach the shader. Roughness derives
  from specular power; F0 from specular colour.
- PV44 PBR materials: metallic map G channel now read as baked
  ambient occlusion, env reflection added (the PBR branch had
  hemisphere ambient only before, so even PBR content reflected
  nothing), clearcoat lobe on smooth dielectrics.
- Unauthored surfaces: physical defaults by kind. Model
  surfaces get painted-composite response, ground and terrain
  rough dielectric, pavement concrete. Scenery buildings and
  the apron respond instead of sitting flat.
- Environment probe: analytic sky gradient, horizon haze,
  ground bounce and sun lobe, blurred toward the hemisphere
  average as roughness rises. Authored reflection maps sample
  as an equirect probe over it. A rendered cubemap can replace
  the probe later without changing material code.
- Clearcoat: second GGX lobe, roughness 0.12, F0 0.04, on
  smooth model surfaces, for sun, env and local lights. This
  is the MSFS ClearCoat idea at fixed parameters.
- Detail maps: authored detail texture tiled by detail scale,
  footprint faded so it never aliases.
- Pavement breakup: apron, taxiway and runway polygons get
  world-anchored slab joints at 7.5 m, per-slab tone, tire
  wear streaks and aggregate grain, with matching roughness
  variation so specular breaks up. This stands in until the
  FS9 ground BGL decodes; authored ground polygons still win
  where they exist.
- Ambient occlusion: baked metallic G channel, cavity
  darkening on ambient by normal direction, contact ellipse
  under the aircraft, autogen building base gradient. SSAO is
  not in: the HDR post pass has no depth texture yet, and
  P3D looked dimensional for years before v6 added it.
- Local lights: apron floodlights now produce specular and
  clearcoat streaks on every surface, not only PBR. The night
  fuselage catches the lamps instead of staying a silhouette
  inside a lit pool.
- Anisotropic filtering 16x on material, terrain and photo
  samplers. Runway markings, apron texture and livery titles
  at grazing angles sharpen.
- Autogen buildings: fresnel sky reflection, broad sun
  specular and base contact darkening in autogen.wgsl.

## OpenOMSI and OMSI 2

OMSI 2 (2013) is a DirectX 9 engine with no PBR: diffuse
textures, simple specular and envmap pictures on paint and
glass, shadow maps, baked-looking light. openOMSI looks
dimensional because it is a new wgpu renderer under the same
content: four graphics modes from Vanilla (OMSI 2 look) to
Enhanced+ with physically based lighting, ray-traced shadows
and reflections, PBR material support for modders (normal,
roughness, metalness, occlusion), more lights, SSAO, puddle
planar reflections and paint reflections of the street. The
lesson transfers directly and it is the same one P3D teaches:
old content looks new when the engine honours material data,
reflects an environment in paint and glass, occludes contact
areas and lets local lights streak on surfaces. Content did
not change in either case. The surface response did.

Sources: openOMSI repository and releases,
https://github.com/openOMSI-org/openOMSI ; OMSI 2 DirectX 9
engine notes in the DXVK guide,
https://steamcommunity.com/sharedfiles/filedetails/?id=2461019058

## Still missing, in payoff order

1. Dynamic environment cubemap at the aircraft, amortized,
   replacing the analytic probe. Terrain, runway and clouds
   reflecting in paint is P3D dynamic reflections and the
   biggest remaining realism step.
2. HDR pyramid bloom honouring the specular bloom floor.
3. Shadow cascades to about 2 km, autogen cast and receive.
4. SSAO in the HDR post pass once depth is plumbed through.
5. Clustered local lights at scenery lamp positions.
6. Midground density: autogen texture, vegetation
   translucency, terrain detail.

## Honest verdict

This closes the FS9 surface gap: legacy content now shades
with the response its authors specified, plus env, coat and
occlusion P3D v4.5 would give it. It does not yet compete
with P3D v5/v6 overall: no dynamic reflection cubemap, no
bloom pyramid, one shadow cascade, empty midground, and
content bugs (livery overlap, magenta tower banner, FS9
ground BGL) still show. Surfaces first was the right order;
the cubemap is next.

## Render verification (real A320 at LOWK, llvmpipe, 1280x800)

Four loops. Loop 1: specular top end appeared (max 193 to 255) but
apron env lifted the frame and slab joints read as tiles. Loop 2:
night fuselage still pure black, VC veiled grey by env and coat.
Loop 3: interior env/coat restrained, VC contrast back (meanL 106.5
to 81.5, p5 78 to 28); night apron blew out and fuselage stayed
black. Root cause found: FSX emissive blend modes 2 and 3 multiplied
lit colour by the near-black night texture, zeroing floodlights.
Loop 4: emissive is additive; fuselage side sample went from
(0,0,0) to about (144,144,145) under the masts.

Exterior day before: meanL 116.2, p95 162, p99 177, max 193.
Exterior day after: meanL 117.7, p95 165, p99 177, max 255,
clip 0.001 percent. The top end now exists; p99 barely moved, so
the specular is still narrow at noon.
Night before: meanL 33.3, p95 94, p99 108, black 36.78 percent.
Night after: meanL 66.5, p95 140, p99 153, black 31.45 percent.
Remaining artifacts: slab grid still regular, apron too uniformly
bright at night, grey volumetric cone quads in the sky, black band
right of frame, livery overlap and magenta tower banner unchanged
(content bugs, not surfaces).
