# Real web engine for HTML instruments: options

MSFS runs HTML instruments in Coherent GT, a full web engine.
The QuickJS host in `esp-instruments` covers the instrument
surface at subset scale: SimVar bridge, BaseInstrument
lifecycle, base-sim globals, canvas 2D, and a JS-built DOM/SVG
tree rasterizer. That lights simple instruments and framework
displays built from SVG, but full Avionics Framework displays
(PFD, ND, EWD, MCDU) use real CSS layout, canvas, WebGL and
DOM behaviour that a subset host will keep chasing. A real
engine is the durable answer. Checked options, December 2026:

## Servo (recommended spike)

- Rust crate `servo` on crates.io since v0.1.0 (April 2026),
  monthly releases, v0.8.0 November 2026. MPL-2.0, file-level
  copyleft, embeddable in a differently licensed app with
  notices; bundles FreeType (acknowledge or GPL option).
- Embedding API: `ServoBuilder` to `Servo` to `WebView` with
  delegates, embedder supplies a GL rendering context
  (surfman), receives frame-ready callbacks, paints into its
  own surface, and can take screenshots. That maps directly
  onto a panel texture: one WebView per display, offscreen GL
  context, readback or GPU texture graft into wgpu.
- Real HTML/CSS/JS/SVG/canvas, WebGL default since 0.7,
  WebGL2 and WebGPU partial behind prefs. SpiderMonkey JS.
- Costs: large dependency tree and build time (SpiderMonkey,
  WebRender, Stylo), native deps (GStreamer for media, GL),
  API breaks between monthly releases, LTS line exists.
  Binary impact medium, tens of MB, not hundreds.
- Risk: web platform coverage still incomplete versus
  Chromium; FBW framework displays are the test that decides.
  Spike: render the FBW Clock and one framework display
  (PFD) offscreen to PNG before committing.

## CEF (Chromium Embedded Framework)

- Most compatible: same Blink/V8 family Coherent GT derives
  from, off-screen rendering into a host buffer or shared
  texture is a first-class mode, Rust bindings exist
  (`cef` crate from tauri-apps).
- BSD licensed CEF, Chromium third-party notices ship with it.
- Costs: ships Chromium. Minimal binary distribution is
  about 164 MiB download, 431 MB on disk; runtime bundle
  hundreds of MB per platform, multi-process memory per
  display, C++ wrapper build, sandbox and subprocess
  packaging on Windows/Linux/macOS.
- This is the compatibility ceiling and the packaging floor.
  Choose it if Servo fails the FBW PFD spike and download
  size is acceptable.

## wry / system webview

- MIT/Apache, tiny: WebView2 on Windows, WKWebView on macOS,
  WebKitGTK on Linux.
- Fatal for panel textures: the webview is a native child
  window that always renders on top of the scene. It cannot
  be occluded by cockpit geometry or composited into a 3D
  panel texture without platform-specific frame capture
  hacks that are not a cross-platform guarantee.
- Fine for a 2D pop-out display window, not for VC panels.

## Blitz / Dioxus Native

- Rust HTML/CSS renderer, beta, renders many no-JS pages.
- No JavaScript engine by design. Instruments are JS
  programs, so this cannot host them alone. Could pair with
  QuickJS later, which is what the current host already does
  at subset scale.

## Decision needed

Servo spike first (one display, offscreen PNG, measure build
time, binary size, FBW PFD result), CEF as fallback if Servo
coverage fails. Either way the QuickJS host stays as the
lightweight path for simple instruments and as the fallback
when no engine is packaged.
