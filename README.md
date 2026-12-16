# openESP

A flight simulator built to run FSX and Prepar3D-era content: aircraft,
scenery, gauges and panel configuration from those ecosystems, loaded
unmodified. Written in Rust, rendered with wgpu.

openESP does not ship any simulator content. You point it at aircraft and
scenery folders from an FSX or Prepar3D installation or add-on you already
have, and it reads them in place. Content access is read-only.

## Status

This is a working simulator core, not a finished FSX replacement. What
exists today:

- Aircraft loading from `aircraft.cfg` / `sim.cfg`, `.air` files and MDL
  models, with animations, mouse interaction, effects and sound.
- A flight model with piston (including turbocharged and supercharged
  engines and constant-speed propellers), turboprop and turbine
  propulsion, ground handling, autopilot, electrical and hydraulic
  systems, and the simulator variables and key events that XML gauges
  and model animations use. Helicopters (engine_type 3) fly on a
  single-main-rotor model built from the aircraft.cfg [helicopter],
  [mainrotor] and [secondaryrotor] sections: collective on an assignable
  collective axis, the throttle axis, or F1-F4 keys, cyclic on the
  elevator and aileron axes, pedals on the rudder axis, governed rotor speed with spool
  and droop, tail-rotor torque balance, ground effect, skid and
  wheel ground contact, and fuel burn estimated from shaft power.
  Rotor variables include ROTOR RPM PCT, ROTOR RPM, COLLECTIVE
  POSITION, ROTOR BRAKE HANDLE POS, DISK PITCH ANGLE and DISK BANK
  ANGLE. A mild stability augmentation tilts the disc toward level
  as the fuselage pitches and banks. Vortex ring state,
  retreating-blade stall, coaxial rotors and helicopter autopilot
  are not modelled.
- XML gauges from panel folders and `.cab` cabinets, rendered live with
  mouse areas, plus fallback instruments for some missing stock gauges.
  DLL gauges (`.gau` / `.dll`) are inspected and reported. With the
  explicit `--dll-gauges` opt-in, 64-bit modules execute: callbacks,
  named variables, calculator code, key events and GDI drawing into the
  panel texture. Without it, a module with a single gauge and a single
  bitmap draws that bitmap as a static background. See `GAUGE_DLL.md`.
- Add-on scenery BGL loading: airports, runways, parking, placed library
  objects, windsocks, rotating beacons and static effect placements,
  discovered through `scenery.cfg` areas and Prepar3D `add-on.xml`
  packages or passed as a folder. BC4/BC5 (signed and unsigned),
  BC6H and BC7 textures upload compressed, and PNG material
  textures decode. See `SCENERY.md`.
- Terrain elevation, land class and photoreal ground from an installed
  simulator, with seasonal texture selection.
- Weather from live METAR or manual settings: stations around the
  departure are fetched and interpolated as you fly, driving wind,
  turbulence, pressure, temperature, visibility and precipitation.
  Live weather also fetches winds aloft on pressure levels from
  Open-Meteo (CC BY 4.0, free tier is non-commercial), so cruise
  wind comes from the profile instead of the surface report.
  Ray-marched volumetric clouds have per-cell cumulus towers, cirrus
  high layers, cloud shadows and temporal reprojection; they march at
  half resolution by default (`--cloud-resolution full|half|quarter`).
  Owners of Blackrack / EVE volumetric clouds can point
  `--blackrack-path` at their own install; its layer character maps
  onto the built-in renderer locally, nothing is bundled. See
  `BLACKRACK.md`.
  Rain, snow, windshield droplets, sun and moon discs, stars, aerial
  perspective haze and instanced grass near the ground are rendered.
- Navigation: airports, VOR, ILS and DME facilities, magnetic variation.
- Joystick, yoke, pedals and throttle quadrant support with
  multi-device axis and button assignment, calibration, deadzones,
  sensitivity curves and per-aircraft profiles in `controls.cfg`.
  See `CONTROLS.md`.
- Autogen buildings and trees from `.agn` annotations, streamed in
  tiles around the aircraft as it flies.
- A SimConnect-compatible server over TCP (`--simconnect-port`) and,
  on Windows, a named pipe (`--simconnect-pipe`), covering data
  definitions, periodic requests, events, client data, weather,
  airport and navaid facilities, and client menu and text overlays.
  See `SIMCONNECT.md` for the exact subset.

What is missing, in roughly the order it hurts:

- DLL gauge element chains (static images, needles, strings) and mouse
  rects are not walked yet, 32-bit gauges need a helper process, and
  study-level modules still miss host functions. `esp-check` lists what
  would trap per gauge. See `GAUGE_DLL.md`.
- Placed effects render only their static particles; moving particle
  systems are reported during scenery loading, not approximated.
- Plenty of simulator variables, events and model features are still
  unimplemented and are reported as unsupported rather than faked.

`ARCHITECTURE.md` describes how the crates fit together and what is
planned next. `CODE_STANDARDS.md` is the bar every commit has to meet.

## Building

You need a Rust toolchain and a C compiler (one vendored decoder is built
from C sources).

```sh
cargo build --release -p openesp
cargo test --workspace
```

To check an aircraft or scenery package without launching the simulator,
run `cargo run -p esp-check -- <path>...`. It loads every variant and
BGL file, reports decode failures and missing pieces, and exits nonzero
when anything fails. Each package ends with a compatibility matrix:
what it uses (model form, PBR materials, texture formats, gauges, BGL
sections, SpeedTree or autogen files) and how FSX, Prepar3D v3, v4.5,
v5 and v6 and openESP handle it. Prepar3D v6 still exports PV44
models; its extra PBR options and vertex colours are reported as data
this loader drops, SpeedTree vegetation is not rendered, and LOD13
autogen annotations place buildings and trees as instanced proxies.

Tests that need a GPU, a desktop, or real FSX/Prepar3D content are ignored
by default. Point `OPENESP_FSX_ROOT` at an installation, or
`OPENESP_AIRCRAFT_PATHS` at aircraft folders, to run the content tests.

## Running

With no arguments, openESP opens a free-flight menu: pick an installed
simulator (or pass `--fsx-root` once), an aircraft and variant, an airport
and runway or parking stand, weather and time of day, then fly. Aircraft
are listed from the install's `SimObjects` folders.

An aircraft folder can also be given directly:

```sh
cargo run --release -p openesp -- --aircraft /path/to/SimObjects/Airplanes/B737_800 --cockpit --airspeed 0 --engines-running
```

Useful options:

- `--fsx-root <path>` simulator installation to resolve shared gauges,
  fonts, scenery libraries and base terrain from. On Windows, registered
  FSX and Prepar3D installations are also detected automatically.
- `--airport LTFO --runway 24` spawn at a runway of an installed or
  add-on airport. `--parking 0` spawns at a parking stand instead.
- `--scenery <path>` load one add-on scenery folder. See `SCENERY.md`.
- `--scenery-cfg <path>` load the active areas of a `scenery.cfg`;
  relative area paths resolve against `--fsx-root`.
- `--addon <path>` load a Prepar3D add-on package (an `add-on.xml` file
  or its folder); may be repeated and combined with `--scenery-cfg`.
- `--live-weather` fetch METAR weather for the selected airport.
- `--dll-gauges` execute 64-bit `.gau` / `.dll` gauges from the aircraft
  panel folder. Native code runs in process; only for aircraft you trust.
- `--scenery-radius-km <km>` scenery cull radius, default 50. Folder scans
  are cached in a persistent index, see `SCENERY.md`.
- `--utc-time 14:30` set the starting time of day.
- `--screenshot frame.png --frames 120` render a fixed number of frames,
  save the last one and exit. Handy for checking graphics changes.
- `--help` lists everything, including wind, visibility, fuel, payload,
  VOR/ILS setup and startup variables and events.

Controls: arrow keys pitch and roll, `Z`/`X` rudder, `F1` to `F4`
throttle, `F5` to `F8` flaps, `G` gear, `B` brakes, `Tab` toggles the
cockpit view, `Esc` quits. Mouse drag looks around; clicking works on
panel mouse areas and model click spots. Joysticks, yokes, rudder
pedals, throttle quadrants and gamepads all work at the same time,
with axis and button assignment, calibration, deadzones, expo and
per-aircraft profiles in a `controls.cfg` file. See `CONTROLS.md`.

## Layout

The workspace is twelve crates in three layers, app on top, formats at the
bottom. The full map and the rules that keep it that way are in
`ARCHITECTURE.md`.
