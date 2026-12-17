# Graphics and effects research

How the reference simulators do it, and what is worth copying into
this renderer, ranked by visual payoff per unit of risk. Sources
checked 2026-12-17.

## What the references do

### Shadows

MSFS uses four shadow cascades (MaxSliceCount 4) at 768 to 2048
texels by quality tier, a separate heightfield terrain shadow map,
and screen-space raytraced contact shadows for the small occlusion
where tyres, gear and cockpit parts meet surfaces. Contact shadows
are what stop objects looking like they float. X-Plane 12 divides
the view into shadow regions with more texels near the camera and
exposes one shadow quality slider; long sunrise shadows are where
its map resolution shows. Prepar3D exposes cascade counts and log
partitioning per quality tier in Prepar3D.cfg, plus separate ground
and cloud shadow texture sizes.

Takeaway: one well-fitted cascade around the aircraft beats a
badly fitted set of four. Cascades matter when the camera is at
altitude looking at terrain kilometres away; at a stand, texel
density near the aircraft is everything. Contact darkening under
the gear stays even with a real map, because a 2048 map over
hundreds of metres cannot resolve a tyre contact patch.

### Bloom and glare

P3D v6 improved its bloom and exposes threshold, magnitude and
blend scale; MSFS has bloom and lens flare toggles. The modern
technique (Jimenez, Call of Duty: Advanced Warfare, SIGGRAPH 2014;
LearnOpenGL physically based bloom) is a downsample/upsample
pyramid over the HDR buffer with Karis-average firefly reduction on
the first downsample and a low blend weight, no hard threshold.
That needs an HDR scene target. This renderer grades per fragment
straight to the sRGB surface, so a true pyramid bloom is an
architecture change, not an effect. Analytic halos on light
sprites and a veiling glare term get most of the night look until
the HDR target lands.

### Wet surfaces and reflections

P3D v6 added planar reflections on wet surfaces, precipitation
accumulation and evaporation, pooling and ripples; puddles reflect
objects around them. X-Plane 12 has global wet ground with puddles
that form and evaporate, plus a photometric lighting model so
airport lights have real intensities. MSFS reflects through its
reflection quality tiers. Planar reflection is a second scene
render mirrored about the ground plane, masked by puddle coverage.
Cheaper and nearly as convincing at night: anisotropic streak
reflections of the known light sources (floodlights, runway and
taxiway lamps) in the wet ground shader, elongated toward the
camera the way rough wet asphalt smears a lamp.

### Spray, blast, condensation, vortices

Stock MSFS ships VFX templates for heat blur (FX_Heat_Engine_Jet),
wet tarmac blast and vortex, landing dust, snow and grass effects
and wing vapour. Third-party packages (Parallel 42 SimFX,
TriTriSim GFX) show where the bar is: heat blur, engine blast
displacing water and dirt, wing wash vortices on wet surfaces,
water spray and reverser spray on wet runways, tyre smoke,
contrails, and physics-gated condensation: intake condensation,
wing surface condensation and flap/wingtip vortices driven by
humidity, pressure, air density, speed and angle of attack, shown
only when conditions would really produce them. X-Plane 12 models
soaked runways with engine blowback, mist, tyre spray and inlet
fogging under reversers.

Takeaway: the gating is the realism. Condensation at low humidity
or spray on a dry runway reads as a game effect; the same particles
switched by dewpoint spread, wetness and speed read as weather.

### Atmosphere and fog

Hillaire 2020 (EGSR, shipped in Unreal) splits atmosphere into
four small per-frame LUTs: transmittance 256x64, multiple
scattering 32x32, sky-view 200x100 with horizon-packed latitude,
and a 32x32x32 froxel aerial-perspective volume. Wronski's froxel
fog unifies fog, god rays and light shafts in one frustum-aligned
volume. P3D v6 replaced trueSKY with its own atmospherics based on
Unreal algorithms, multi-station weather blending and dynamically
lit clouds. Our analytic sky plus height fog is the pre-Hillaire
generation; the froxel volume is the single biggest atmosphere
upgrade available, and it also gives light shafts through cloud
gaps for free.

### Anti-aliasing and upscaling

P3D v6 added TAA and SSAO. MSFS offers TAA and DLSS; X-Plane 12
uses FXAA plus MSAA. We run MSAA up to 8x and temporal accumulation
only for clouds. Full TAA needs motion vectors or depth reprojection
for the whole scene; our cloud history shows the pattern works.

## Ranked for this renderer

1. Shadow mapping. Nothing grounds an aircraft like its real
   shadow; the projected ellipse is the weakest thing in exterior
   shots and can stretch into a triangle. One 2048 cascade fitted
   to the aircraft, PCF, normal bias, cloud and daylight gated.
2. Wet light streak reflections plus light halos. Night and dusk
   aprons are where JetPhotos realism is won; lamps currently have
   no glow and wet pavement reflects only sky and sun.
3. Weather-gated aero particles: wheel spray, jet blast on wet
   ground, wingtip and flap vortices, wing and intake condensation,
   heat shimmer. Cheap billboards, gated by wetness, speed and
   dewpoint spread.
4. HDR scene target, then pyramid bloom and true heat-shimmer
   refraction. Unlocks several effects at once, touches every
   pipeline, do it as its own track.
5. Froxel fog and aerial perspective (Hillaire). Big atmosphere
   win, needs the HDR target first to be worth it.
6. Planar wet reflections. Second scene render; streak
   reflections cover most of the night case until then.
7. Cascades beyond the first, TAA, SSAO. Polish after the above.

## This track

Items 1 to 3. Shadow map with the aircraft, scenery objects and
placement statics as casters and every aircraft-shader surface as
receiver; the ellipse contact shadow shrinks to a gear contact
patch when the map is live. Light sprites gain a halo pass and wet
ground gains anisotropic streak reflections of the spotlight set.
Aero particles cover spray, blast, vortices, condensation and a
shimmer proxy, all gated so they only appear when the weather
would make them.

Honest limits: heat shimmer is a faint additive proxy, not
refraction, because there is no scene colour texture to distort.
Autogen buildings and trees do not cast or receive yet. Bloom is
analytic halos, not a pyramid over HDR.

Sources:
- https://forums.flightsimulator.com/t/ground-textures-now-blurry-way-smaller-lod-radius-buildings-suddenly-totally-unrealistic-after-update/293366?page=3
- https://docs.flightsimulator.com/msfs2024/retail/content-configuration/models/modelbehaviors/usingbehaviours/vfx/visual-effects-templates/
- https://fselite.net/content/lockheed-martin-releases-prepar3d-v6/?reload=1&status=failed
- https://fselite.net/content/interview-lockheed-martin-on-prepar3d-v6/?_jetstream=ivao-events
- https://www.prepar3d.us/SDKv5/prepar3d/options/graphics/lighting.html
- https://flyawaysimulation.com/ask/answers/fix-shadows-x-plane-12/
- https://www.flyingmag.com/weather-wonders-of-x-plane-12/
- https://fsnews.eu/p42-release-simfx/
- https://fselite.net/content/tritrisim-gfx-now-available/
- https://learnopengl.com/Guest-articles/2022/Phys.-Based-Bloom
- https://blog.selfshadow.com/publications/s2020-shading-course/hillaire/s2020_pbs_hillaire_slides.pdf
