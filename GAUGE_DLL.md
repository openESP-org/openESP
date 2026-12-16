# DLL gauges

64-bit `.gau` / `.dll` gauges (Prepar3D v4 and later) can execute
with the explicit `--dll-gauges` opt-in. Without it they are
inspected and reported only, as before.

## How a gauge module talks to the host

A gauge DLL exports `Linkage` (module init/deinit plus the gauge
header array) and `ImportTable`. The host writes a pointer to its
PANELS function table into the ImportTable entry with id `0x0f`
before calling module init. PANELS is not a PE import; the gauge
calls through that table for named variables, calculator code,
key events and the element/mouse list routines. Each gauge header
carries a callback that receives panel service ids: install,
initialize, update (18 Hz), draw, kill. One module instance is
shared per DLL file across every panel reference, as in FSX/P3D,
so subgauges share globals. PRE_UPDATE runs at 18 Hz, draw runs
per frame.

## Loading

Windows uses the operating system loader with the dependency
search restricted to the gauge folder and System32, so the full
Win32 and CRT surface a study-level module expects is present.

Other platforms map the image by hand: sections copied,
relocations applied, imports bound to a shim table (KERNEL32 core,
CRT memory/strings/math, USER32 and GDI32 drawing into the panel
canvas), TLS callbacks called, then the entry point. Imports with
no shim bind to a trap stub that logs the function name and
returns zero, so one missing side function does not stop the
gauge. `esp-check` reports per gauge whether it is loadable and
which imports would trap.

Modules only resolve from the aircraft panel folder or the
simulator Gauges folder, the same places panel gauge references
already resolve. File creation and LoadLibrary are denied in the
shim. None of this sandboxes native code: a loaded gauge runs in
process with the user's privileges, which is why execution is
opt-in per run and a crashing gauge can crash the sim.

## What works

- Entry point, TLS callbacks, module init/deinit, atexit handlers.
- Gauge callback services: install, initialize, update, draw, kill.
- Named variables (`register_named_variable` and friends) backed
  by L: variables, `execute_calculator_code` and
  `format_calculator_string` on the XML gauge calculator,
  `trigger_key_event` / `send_key_event` dispatched to the sim.
- GDI into the gauge canvas: compatible DCs and bitmaps, BitBlt
  and StretchBlt, rectangles, ellipses, lines, pixels, text with
  a system font, DIB blits, bitmap resources from the module.
  `GetDC` returns the gauge canvas while a callback runs.
- Element chains. The host walks the header element list and
  draws static images, needles (nonlinearity table, pivot
  rotation), strings (callback buffer or formatted source),
  icons (frame strip), sliders, moving images and sprites into
  the canvas, from module bitmap resources. Element callbacks
  run unlocked between update and draw and their return value
  is the value drawn with. Gauges may also drive this through
  the PANELS element_list routines; if a gauge never calls
  element_list_plot, the host plots the chain after PRE_DRAW.
  Layouts follow the documented SDK field order with gauges.h
  4-byte packing. The IMAGE_HIDDEN bit value is unverified, so
  elements always draw rather than risk hiding luminous gauges.
- Mouse rects. Clicks from the cockpit are forwarded to DLL
  gauges first, with MOUSE_* flags, a filled MOUSECALLBACK
  (relative point, rect pointer, screen point), and event
  rects queue their key event. The MOUSERECT field order is
  not in public SDK docs; the walker uses the layout the
  synthetic fixture implies (64-byte entries, type, box, flags,
  event id, callback) and a real gauge with a different layout
  simply will not hit. Confirming this against a real P3D
  gauge binary is the top remaining mouse item.
- Token variables. `initialize_var` / `lookup_var` resolve the
  common flight, engine, autopilot and gear/flap token ids
  (counted from MODULE_VAR_NONE in SDK declaration order) to
  simvars, with unit scales where token units differ (flap and
  gear positions 0..16383, vertical speed, Mach). Unknown ids
  log once and keep the gauge-set value.
  `get_aircraft_var_enum` / `get_units_enum` register names and
  `aircraft_varget` reads them back by enum and index.
- Timers. `SetTimer` callbacks fire from the gauge update loop.
- DirectSound binds to a silent COM stub: create, buffer, play
  and volume calls succeed, no audio plays. Sockets fail
  cleanly: WSAStartup succeeds, socket calls return errors.

## What does not

- 32-bit gauges (FSX, Prepar3D v3) are not executed. The helper
  design is a separate 32-bit process per module speaking
  length-prefixed frames (load, update, draw, canvas, mouse,
  key events, named variables, calculator). The wire codec is
  implemented and round-trip tested in
  `crates/esp-assets/src/dll_gauge/helper.rs`. The blocker is
  the helper binary: it needs an i686 Windows target and a
  PE32 loader with stdcall PANELS marshaling, neither of which
  exists in this workspace yet.
- On non-Windows, SEH/C++ exceptions and registry access trap
  by name. DirectSound is silent and sockets do not connect;
  sound and network gauges need the Windows loader path for
  the real services.
- Token coverage is the common set, not all 1032 ids, and fuel
  level/quantity units are not mapped until verified.
- Duplicate panel instances of one subgauge share its canvas,
  because canvas identity is keyed by gauge name.
- printf formatting in the CRT shim is minimal (%d %u %x %f %g
  %s %c), and CreateDIBSection pixels are RGBA where a gauge may
  write BGRA.

Verified by hand-assembled synthetic gauges in the esp-assets
tests: load, init, update counting through named variables,
airspeed read through calculator code, key event queue, missing
import trap, GDI rectangle and text pixels, element chain with
static background, needle moving with airspeed, string callback
text, icon frame, mouse rect callback queuing its key event,
PRE_UPDATE 18 Hz gating, helper frame round trips, unload.
Real third-party modules are parse-only in tests.
