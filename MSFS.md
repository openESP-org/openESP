# MSFS Community add-on support

openESP reads unencrypted MSFS 2020/2024 Community packages from the
user's own folders at runtime. Nothing is bundled, converted for
redistribution, or decrypted. Marketplace .fsarchive content is
reported as unreadable. Official streamed content, the rolling cache
and photogrammetry streaming are out of scope: private authenticated
services and licensed world data, not user files. Our world streaming
is built on licensed and open data instead.

Built from public SDK documentation only. No SDK sample content, no
SDK tools, no MSFS assets in this repo. Test fixtures are synthetic
packages invented for the tests.

## What works now

- `esp-check --msfs <path>` where path is a package folder, a
  Community or Community2024 folder, an installed packages root, or
  a UserCfg.opt file resolved through InstalledPackagesPath.
- manifest.json and layout.json parsing, missing file reporting,
  subsystem inventory: models, textures, BGL, cfg, XML, WASM, JS,
  Wwise, encrypted files flagged.
- VFS mount order with last mounted package winning, case-insensitive
  relative paths, override reporting.
- glTF 2.0 and GLB loader: triangle primitives, POSITION, NORMAL,
  TEXCOORD_0, indices including u16, PBR metallic-roughness
  materials, MSFS extension names recorded, MSFT_texture_dds source
  resolution, node TRS and matrix transforms, animation channels
  with linear, step and cubic spline sampling, slerp rotation.
- glTF to engine Model conversion in esp-assets, sharing the PBR
  renderer path with P3D content. Coordinate flip and winding
  reversal applied.
- KTX2 header parsing: dimensions, levels, Vulkan format, Basis
  detection. Basis transcoding is not implemented yet, so Basis
  textures inventory correctly but do not render yet. BC7 and other
  block formats are identified for the existing DDS/BC decoder path.
- Modular aircraft cfg merge: common, attachments, presets in order,
  later keys winning per section.
- Behavior XML inventory: components, animations, visibility, mouse
  rects, input events, SimVar and L var reference counts.
- MSFS BGL inventory through the existing BGL parser: section kinds,
  airport and placement section counts, unknown MSFS extension
  sections reported by kind.

## What is partial

- BGL scenery: FSX-descended sections parse, MSFS extension sections
  are inventoried not decoded. Airport data mapping and glTF library
  placement rendering are next.
- Behavior XML: executed for the common vocabulary. Templates,
  includes, conditions, switches and parameter substitution expand;
  visibility, animation, update, mouse and input-event bindings run
  through the RPN calculator with L, A, B, H and O variables. Stock
  Asobo templates are absent from Community packages, so the common
  ones are implemented from their call sites. Long-tail stock
  templates and emissive sequencing still degrade to off, and
  interior animation binding is partial on study aircraft.
- Aircraft cfg: merged and readable, physics mapping is approximate
  by nature, same honesty rule as P3D content.
- Textures: DDS path exists, KTX2 Basis transcode missing, PNG
  source textures inventory only.

## Fenix-class study aircraft: honest gap list

A Fenix-class A320 is not one format. It is several programs
cooperating, and each needs a host:

1. WASM systems modules. Needs a wasmtime host implementing the
   documented MSFS WASM API: Vars, Events, Gauge, NanoVG, MapView,
   IO sandbox, Network policy, Planned Route, Charts. Sandboxed and
   cross platform, the direct analogue of our DLL gauge loader.
   Design: one Store per module, fuel and memory limits, host
   functions bound to our SimVar and event system, trap by name for
   unimplemented calls, same honest degradation as DLL gauges.
   Status: host implemented in esp-instruments, see
   INSTRUMENTS.md. FBW fbw.wasm runs and writes L vars;
   systems.wasm traps in its dispatch callback.
2. HTML/JS instruments. Needs an embedded web view rendering to a
   texture plus the SimVar bridge and Avionics Framework shims.
   Design: offscreen Chromium or WebKit per display, input events
   forwarded from click spots, frame budget per instrument.
   Packaging size and platform builds are the cost. Status:
   QuickJS subset host implemented, simple instruments light,
   Avionics Framework displays dark. See INSTRUMENTS.md.
3. External process. Fenix-class products run an external app that
   talks to the sim over SimConnect and its own channels, with its
   own navdata, performance model and licensing checks. openESP can
   serve SimConnect, but the external app decides whether it will
   talk to a sim that is not MSFS. That is the vendor's call, not a
   format we can implement around. Expect it to refuse or need
   vendor cooperation.
4. Navdata. Base navdata is licensed and streamed. Ours comes from
   open sources or user supplied Navigraph-style data. An aircraft
   expecting its bundled database format needs that format read from
   the user's package, which is fine when unencrypted.
5. DRM and encryption. Marketplace builds encrypt systems cfg,
   flight model, LOD0 model and scenery BGL into .fsarchive.
   Unreadable, never decrypted. Community and direct-sale
   unencrypted builds are the only target.
6. Sound. Wwise banks need a Wwise-compatible player or honest
   placeholder mapping. Placeholder mapping implemented in
   esp-instruments; bank playback is not claimed.
7. Flight model. Modern MSFS aero tables and CFD-adjacent data map
   approximately onto our physics. Systems depth does not fix
   handling feel, and we will not claim parity.

Realistic order: Community scenery airports first (visible win),
aircraft exterior and cfg second, behavior XML third, WASM host
fourth, JS instruments fifth. A Fenix working end to end additionally
needs the vendor's external app to cooperate, which no amount of
format work guarantees.

## Content organisation

One VFS idea across sims: FSX/P3D ESP packages, MSFS Community
packages, and later X-Plane packages mount as content providers over
the same engine, each with its own inventory tool path in esp-check.
Aircraft, scenery and world data stay separate layers, so a P3D
airport, an MSFS aircraft and our streamed world can coexist.

## Real Community packages, first render

Tested 2026-12-18 with two GPL-3.0 GitHub releases, personal
testing only, nothing bundled: Delta Simulations UH-60M V5.2.6
(MSFS 2020 package that also runs in 2024, 770k triangle exterior,
986k interior) at Julysfire F45 North Palm Beach County 1.4.1
(MSFS 2020 scenery). Both render in engine: aircraft exterior and
interior glTF with PBR DDS textures, airport runway, aprons and
parking stands, and the placed hangar models.

What the real files taught the loaders:

- MSFS optimized glTF stores normals as i8 and UVs as i16 without
  the normalized flag. Integer attributes scale by their range.
- Scenery model libraries embed RIFF GLTF containers (GXML plus a
  GLBD chunk wrapping a GLB), not MDL. The GLB JSON chunk pads
  with NUL bytes.
- MSFS airport records are kind 0x56 with a 68 byte header. Child
  records: 0xce pavement strips (runways carry both numbers in
  range, heading points at the secondary end), 0xd9 parking
  stands, 0x31 apron outlines with no index list, 0x1a taxi
  points in the FSX layout.
- Community scenery nests BGLs under scenery/global and
  scenery/world, and library textures sit beside the BGL.
- The MSFS COMP texture layout is occlusion, roughness, metallic.
  The P3D metallic map layout is different; materials carry a
  layout flag through to the shader.
- Aircraft load through SimObjects, model.cfg [models] entries
  and ModelInfo XML LOD files. Panel, behavior XML, WASM, JS
  instruments, Wwise and the flight model degrade to absent; the
  aircraft renders parked in a static pose, rotor blur hidden.

Still broken or missing: stock MSFS library GUIDs (trees, lights,
ground equipment) do not resolve without a base install; ground
polygon and painted-line records are not decoded, so aprons come
from the outline records only; KTX2/Basis transcoding is still
open. Behavior execution and the optimized glTF fixes below
landed after this first render.

## Real Community packages, second suite

Tested 2026-12-18, personal testing only, assets outside the repo:
FlyByWire A32NX stable 2024.1.0 (GPLv3 code, CC BY-NC 4.0 assets,
4.4 GB, 13 glTF models, 15.9M triangles across LODs, 5 WASM
modules, 43 JS/HTML instrument files), Bagolu Cessna 172M 1.2.0
freeware (1.0 GB, 5 models, 2.5M triangles), and CaptainVtol
KCRQ freeware scenery (132 KB, 1 airport, 2 BGLs). esp-check
passes all three with 0 failures and 0 warnings. EPKK was not
obtained: its only free source is login-walled, and no direct
legal KTX2 livery package was found, so neither is claimed
tested. Downloaded packages contain DDS only, zero KTX2 files.

Both aircraft render parked: the A32NX at F45 and the 172M at
KCRQ, whose runway and markings draw. The dark, floating A32NX
and washed-out 172M from the first pass traced to optimized glTF
decoding, not the materials: 16-bit UVs and vertex colours are
float16 bit patterns, each material group is a slice of one
shared index buffer (ASOBO_primitive StartIndex, PrimitiveCount,
BaseVertexIndex), and optimized indices are wound opposite the
vertex normals, so backface culling kept the inside of every
shell. With those fixed plus behavior execution, apron state,
datum eyepoint and static ground pose, the A32NX, 172M and UH-60
render parked with gear down, variant parts hidden, still
propellers and rotors, and correct cockpit framing. The
instrument hosts now run in the live sim: every panel WASM
module and HTML gauge loads into its VCockpit panel texture,
so displays are black with the instrument canvas bound instead
of blank white. Framework displays still do not light in the
QuickJS subset host, and systems.wasm still traps in its
SimConnect dispatch callback in the live sim, so electrical
L vars do not flow yet. The A32NX flight model synthesizes
from the modular cfg files: engines idle at N1 19.7 and
N2 68.5, full throttle reaches N1 85 and 118 knots on the
runway with the parking brake on, rotation not yet proven.
esp-check: Bagolu and UH-60 pass variant 0; the A32NX fails on
six stock COMP textures the package does not ship.

Fixes this suite forced: model.cfg [models] normal= is accepted
as the exterior entry (FlyByWire spelling); one unreadable
texture degrades its material instead of killing the render;
the interior loads a lower LOD and resident texture mips cap at
2048, because exterior plus interior LOD00 with 8K panel
textures OOM-killed the A32NX render three times on this
machine; aero particles use the HDR scene format, not the
surface format, which was a wgpu validation error on every
MSFS aircraft render.
