# Instrument hosts: WASM, HTML/JS, Wwise placeholder

Crate `esp-instruments`. One variable bank and one RGBA panel
canvas shared by both hosts, so a WASM systems module and an
HTML display in the same aircraft talk through the same L vars
and events the XML and DLL gauges use.

## WASM host

wasmtime 36, sandboxed: fuel per call, 512 MB memory cap, WASI
preview1 with the package directory preopened read-only, no
network. Lifecycle covers both documented shapes:

- Gauge modules: `NAME_gauge_callback` with the legacy service
  ids (install, initialize, update, draw, kill), plus the 2024
  split callbacks `NAME_gauge_init/update/draw/kill` and mouse
  handlers when exported. Gauge name comes from panel.cfg
  `wasm_gauge=` or is auto-detected from exports.
- Standalone modules: `module_init`, `module_update` and the
  physics/systems/late update variants, `module_deinit`.

`env` imports bound to the bank: named L vars, aircraft vars by
enum, calculator code through the same RPN dialect as XML
gauges, key events, CommBus register/call, and a SimConnect
subset (open, data definitions, request/set data on sim object
with dispatch delivery through the module callback, client data
areas, client events, system events). NanoVG subset draws rect,
circle and text into the panel canvas. fsRender calls are
recorded, not rasterized. Anything else traps by name, so the
log says exactly which call a module needed.

Verified: synthetic WAT gauge lifecycle, calculator write,
canvas draw, unknown-import trap by name, all in unit tests.
Real FlyByWire A32NX modules all run: `systems.wasm` writes
730 L vars in the probe (electrical buses, battery potentials
and currents, APU, hydraulics, fuel), `fbw.wasm` 43,
`fadec-a32nx.wasm` 41, `extra-backend-a32nx.wasm` 10 and
`terronnd.wasm` creates its EGPWC client data area. The live
trap was host-side, in layers: draw sent PANEL_SERVICE 12/13,
which is kill, so systems unregistered its CommBus listener,
closed SimConnect and trapped in its executor on the next
dispatch while a probe drawing once stayed clean; the guest
clock never ticked and SIMULATION TIME read as an A variable
gave a constant zero, so changed-only dispatch delivered
once with a zero step; CommBus register returned false and
dropped the callback context; polling modules never got
dispatch payloads because delivery gated on a CallDispatch
callback; client data areas were per-module instead of shared
by name and the RECV_CLIENT_DATA header shifted data by one
word; bank sync dropped units and echoed stale values back
over fresh registry state; fadec and extra-backend loaded
under their file stems instead of the panel.cfg gauge names
and never installed. Banks are now seeded before install
(apron start state, ambient inputs), units convert on read,
only guest writes sync back, CommBus routes between modules
and from HTML gauges with an empty FBW_FAILURE_UPDATE default,
and large frame steps substep at 30 Hz.
UH-60 `StandaloneModule.wasm` (281 imports, 4099 memory pages)
loads, runs module_init and updates without trapping.

Probe: `cargo run -p esp-instruments --example probe -- <module.wasm>`
prints imports, callbacks, L vars, events, traps and lit pixels.
`-- synthetic <out.png>` renders the synthetic WASM and HTML
displays side by side.

## HTML/CSS/JS host

QuickJS (rquickjs) with a minimal DOM, CSS subset and canvas 2D
rasterizer, rendering to the same panel canvas. Template HTML,
linked CSS and `import-script` files resolve in the package VFS
(html_ui for absolute paths). SimVar bridge covers get/set,
game and global vars; BaseInstrument and registerInstrument
lifecycle, timers, Include(), Coherent stubs and mouse click
dispatch into element handlers all work.

Base-sim globals are provided by the host, reimplemented from
documented SDK behaviour, because packages import them by
absolute VFS path and do not ship them: `dataStorage.js`
(Get/Set/DeleteStoredData, localStorage), RunwayDesignator,
Vec2/Vec3/LatLong, Avionics.Utils, GameState,
RegisterGenericDataListener, Include.addScript, and the
SimVar registered-id fast path (`GetRegisteredId`,
`GetSimVarValueFastReg`, lowercase `simvar.getValueReg`)
that Avionics Framework publishers use.

The DOM is a real JS tree: createElement/createElementNS,
appendChild/insertBefore/insertAdjacentHTML, classList,
dataset, text nodes with nodeValue binding, querySelector.
Each frame the tree serializes to the host, which rasterizes
div text and SVG (viewBox, transforms, path/circle/rect/
line/polyline/polygon/text, CSS class and descendant
selectors, opacity, svg background). That is the shape
FSComponent framework displays render in.

Verified: synthetic instrument reads airspeed through SimVar,
draws text and a canvas tape, and a click increments an L var,
all in unit tests and the synthetic screenshot. Real FBW Clock
script loads, registers, powers up and binds its SVG text
(chronometer and UTC) through the framework publisher; the
probe renders it to PNG. UH-60 misc script loads and updates
(Include.addScript, Vec3 and xyz game vars were its blockers).
Full Avionics Framework displays (PFD, ND, EWD, MCDU) still
need a real web engine for CSS layout, canvas and WebGL;
options with sizes and licences are in WEB-ENGINE.md, Servo
spike recommended, CEF fallback. Displays that need it stay
dark and are reported as such, never faked.

## Wwise

Banks are proprietary and unreadable here. `SoundMap` scans the
package, lists bank files, and maps sound event names to loose
wav files when the author shipped them. No bank playback is
claimed.

## Live sim wiring

The app loads every `.wasm` in the base container panel folder
and every HTML gauge panel.cfg names, into the panel texture
the interior model material names. Banks sync with the
simulator registry each frame: A, L, B, H and E variables in,
L, B and H writes and key events back out. Panel textures
re-upload only when the canvas hash changes. Verified live on
the FlyByWire A32NX at F45: five WASM modules and nineteen
HTML gauges load, the VC displays bind black instead of blank
white, and the Clock canvas is the same one the probe lights.
Framework PFD, ND, EWD and MCDU still do not light in the
subset host; that needs the web engine decision. Live at F45
the five WASM modules load under their panel.cfg gauge names,
FBW_FAILURE_UPDATE delivers to systems and fbw, and electrical
L vars reach the registry (DC HOT 1 powered, battery
potentials about 28 V cold and dark). Wwise
banks remain unreadable: the A32NX sound folder has no
sound.cfg and no loose wav files to map.
