# Photographic look

The target is presence, not a postcard: what a captain sees from the
seat and what a spotter's long lens records, at real simulator camera
positions and natural field of view. No fisheye, no cinematic camera
tricks, no overvibrant grade and no colourless wash either.

## Principles

- Light first, grade last. Sky, fog, clouds and surfaces share one
  sun and one atmosphere, so distance, haze and sunset agree.
- Restrained colour. White liveries are the reference: they must not
  clip at noon and must not go grey at dusk. Saturated highlights
  desaturate toward white as they brighten, the way film and sensors
  behave, instead of staying neon.
- Exposure adapts like an eye or a camera meter: fast when the scene
  brightens, slower into darkness, bounded so night stays night and
  a bright sky over a dark panel still reads. Looking from the panel
  to the sky should feel like the same adaptation a GoPro on a
  captain's head makes, without its distortion.
- Fog is a medium, not transparency. It has height, patchiness,
  forward scattering toward the sun, and the colour of the sky it
  sits under. Runway lights bloom through it; terrain fades into the
  horizon colour, never into a flat grey card.
- Wet is a material change. Porous surfaces darken and smooth,
  puddles fill low spots and reflect sky and lights with ripple
  rings, fuselages bead and streak, grass darkens and carries
  droplets that sparkle backlit.
- Grass is physical. It bends in wind waves, flattens under wheels,
  fuselage, prop wash and jet blast, recovers after, and the
  aircraft sits in it. Rolling on grass costs real drag; a glider
  landing roll on grass is short for a reason.
- Contact grounds everything: shadow and ambient occlusion under
  the aircraft, glareshield reflections, windshield dust and smears
  catching low sun, display glass reflecting the sky.

## Method

- Atmosphere follows Hillaire 2020 (EGSR): physically based sky and
  aerial perspective, cheap LUT-style evaluation, dynamic sun and
  weather. The current single-scattering march is tuned toward that
  behaviour; a full LUT set is future work.
- Tonemapping is AgX-style: inset matrix, log encoding, sigmoid,
  outset. It rolls highlights off and desaturates them without the
  hue skew of per-channel ACES fits. Saturation, contrast, white
  balance, exposure compensation and gamma are user hooks
  (`--exposure`, `--saturation`, `--contrast`, `--white-balance`,
  `--gamma`) so a monitor calibration screen can drive them later.
- Wet surfaces follow Lagarde's porosity model: darken by porosity,
  smooth by filling micro-roughness, accumulate water in low spots
  for puddles with water Fresnel (F0 0.02) and flattened normals.
- Fog follows the exponential height fog model with directional
  inscattering, plus noise patchiness so density varies in space
  and drifts with wind. A froxel volumetric grid is future work.
- Grass interaction is a displacement field in the vertex shader:
  wind waves at two scales, plus bend away from aircraft contact
  points and wash, with height-weighted tips and locked roots.

## Budgets

Effects are measured offscreen on software rendering as ratios only;
no GPU frame-time claims come from the development VM. Volumetrics
march at half resolution by default. Grass and trees are instanced
with distance fade and caps. Every effect must degrade by quality
tier, never by disappearing at a hard edge.
