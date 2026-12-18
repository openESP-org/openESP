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
- Behavior XML: counted, not executed. The calculator already speaks
  the RPN dialect, so animation, visibility and click spot wiring is
  the work, not expression parsing.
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
   Spike status: not started in code, design only. This is the
   highest value piece, study systems live here.
2. HTML/JS instruments. Needs an embedded web view rendering to a
   texture plus the SimVar bridge and Avionics Framework shims.
   Design: offscreen Chromium or WebKit per display, input events
   forwarded from click spots, frame budget per instrument.
   Packaging size and platform builds are the cost.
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
   placeholder mapping. Proprietary format work, lower priority.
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
