# Living effects

Atmospheric optics and moisture effects. Angles and thresholds
are physics; the approximations are stated where they are made.

## Rainbow, fogbow, glory

The primary bow is the caustic at minimum deviation for one
internal reflection in a spherical drop: red (refractive index
1.331) at 42.4 degrees from the antisolar point, violet (1.344)
at 40.6, red outside. The secondary, two internal reflections,
runs 50.4 degrees red inside to 53.4 violet outside, about
twice as wide and roughly a third as bright. Between them no
once- or twice-reflected light returns, which is Alexander's
dark band; inside the primary cone the same rays brighten the
sky. Supernumerary arcs are Airy interference fringes inside
the violet edge, pink and green, spacing set by drop size, so
they show in fine drizzle and smear out in heavy rain. Fog
droplets are small enough that the colours overlap into a white
fogbow near 39 degrees. The glory is coloured rings within a
few degrees of the antisolar point over cloud below, around
the aircraft shadow.

Spectral integration is approximated by seven wavelength bands,
each a gaussian in angle around its caustic angle, in
`optics.wgsl`. That reproduces colour order, band width and
pastel overlap without a per-wavelength march. It does not
reproduce polarisation (real bow light is over 90 percent
tangentially polarised) or exact Airy intensities.

Strength is automatic: sun elevation under 42 degrees or the
primary cone is under the horizon, rain falling or a shower
just passed (wet ground, clearing sky), fading as the sun
climbs and under solid overcast. `A:OPENESP RAINBOW,number`
overrides 0..1 for testing and scripted weather.

The bow is drawn in the sky pass, so terrain and the aircraft
occlude it. A real bow also overlays ground where rain falls
between observer and ground; that part is missing.

## Halo, sun dogs, crepuscular rays

Hexagonal ice prisms in cirrus deviate light by a minimum of
21.8 degrees through 60 degree faces: the 22 degree halo, red
on the inside, sharp inner edge, darker interior. Plate
crystals falling flat give sun dogs level with the sun about
22 degrees away in azimuth, farther as the sun climbs.
Strength is automatic from high cloud coverage;
`A:OPENESP HALO,number` overrides. Crepuscular rays are faint
angular shafts when a low sun sits behind broken cover.

## In-cloud moisture, icing, St Elmo's fire

Flying through cloud or fog deposits droplets on the
windshield and the exterior camera even with no rain reported.
Deposit rate follows in-cloud density (the same layer model
the flight model uses for turbulence and icing) and airspeed;
the slipstream clears the glass after exit, faster at speed.
Wipers clear deposited moisture the same as rain.

Icing comes from the simulation icing model
(`A:OPENESP ICING,number`): frost feathers in from the
windshield corners, rime accumulates on upward airframe
surfaces with crystalline breakup and low-sun glint, and the
flight model already carries the performance effect. St
Elmo's fire crawls the windshield edges as a faint violet
corona discharge in charged convective cloud with moisture
deposit present.

## Native wipers

If the aircraft provides its own wiper switch variable
(`L:XML_WIPER_SWITCH` and common aliases), it drives the
clearing mode, so the cockpit switch works. The sweep phase is
written back to the common model animation variables
(`L:XML_WIPER`, `L:WIPER_LEFT`, and aliases, 0..100) in sync
with the clearing arc, so authored blades move with the
clearing. Aircraft using other variable names fall back to
`A:OPENESP WIPER,number` modes 0..3. The generic blades are
opposed, parked vertical at the centre pillar and sweeping
outward; they no longer cross at full travel.

## Body rain, spray, snow, heat haze, contrails

Rain beads on paint, rivulets run down the fuselage sides
parked and stream back in the airflow at speed, shedding
faster on rotation, with a spray mist hugging the surface in
heavy rain at speed. Rivulets follow texture v, which is
chordwise or vertical on most fuselage and wing skins; models
mapped differently still read as water finding a path.
Snow settles on upward ground and airframe surfaces. Heat
haze shimmers low in the frame on still bright days. Contrails
form twin spreading ice trails behind the aircraft above
7500 m in humid air.

Lightning in a convective layer flashes the cockpit and cloud
with the same double pulse; `A:OPENESP LIGHTNING FLASH,number`
exposes the phase for thunder audio with distance delay.

## Not done

Bird flocks, wake vortex condensation spirals, true
polarisation, rainbow over ground in falling rain, per-drop
body simulation, thunder audio itself. The moisture deposit
is a single glass state, not per-pane.

## Sources

- Optical phenomena in clouds, cloud physics chapter:
  https://www.clouds-online.com/glossary/cloud-physics/optics
- Met Office, optical effects:
  https://weather.metoffice.gov.uk/learn-about/weather/optical-effects
- Atmospheric optics notes (halo and glory geometry):
  https://csirnetnotes.com/earth-sciences/physical-meteorology/atmospheric-optics/
