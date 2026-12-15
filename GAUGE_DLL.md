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
initialize, update (about 18 Hz in FSX), draw, kill.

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

## What does not

- Element chains. Gauges that draw through ELEMENT_STATIC_IMAGE
  and friends (most classic gauges) get callbacks and variables
  but draw nothing; the element layouts are the next step.
- Mouse rects are reported, not walked, so DLL gauge clicks do
  not land yet.
- Token variables by gauges.h id (`initialize_var` without a
  name) and `aircraft_varget` by enum are not mapped; named
  variables and calculator code cover the common paths.
- 32-bit gauges (FSX, Prepar3D v3) need a 32-bit helper process.
- On non-Windows, SEH/C++ exceptions, DirectSound, sockets,
  registry and timers trap by name. Sound and network gauges
  need those host services or the Windows loader path.
- printf formatting in the CRT shim is minimal (%d %u %x %f %g
  %s %c), and CreateDIBSection pixels are RGBA where a gauge may
  write BGRA.

Verified by a hand-assembled synthetic gauge in the esp-assets
tests: load, init, update counting through named variables,
airspeed read through calculator code, key event queue, missing
import trap, GDI rectangle and text pixels, unload.
