//! Executing .gau and DLL gauges.
//!
//! A gauge module exports two tables: `Linkage` (module init and
//! deinit plus the GAUGEHDR list) and `ImportTable`, through which
//! the host hands the module a PANELS function table. The gauge
//! callback then receives panel service ids, reads and writes
//! variables through PANELS, and draws with GDI.
//!
//! Two load paths share that host surface:
//!
//! - On Windows the module is loaded with the operating system
//!   loader, so its CRT, DirectSound, socket and registry imports
//!   resolve against real system DLLs, exactly as in Prepar3D.
//!   Search is restricted to the gauge folder and System32.
//! - Elsewhere an x86-64 module is mapped by hand: sections,
//!   relocations, TLS callbacks and imports bound to the shim
//!   table in this module. Imports with no shim get a logging
//!   trap stub that returns zero, and are reported by name.
//!
//! Native gauge code runs in process. There is no sandbox that
//! can contain it, so loading is opt-in (`--dll-gauges`), modules
//! only resolve from the panel folder or the simulator Gauges
//! folder, and a module whose imports cannot be bound at all
//! fails before its entry point runs. 32-bit FSX gauges cannot
//! run in a 64-bit process; they need a 32-bit helper, which does
//! not exist yet, and are reported as such.

mod element;
mod gdi;
pub mod helper;
mod host;
mod loader;
mod shim;

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, bail};
use esp_formats::{
    gau::GaugeModule,
    pe::{Architecture, Pe},
};
use esp_script::Host;
use image::RgbaImage;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub use host::service;

/// What loading this module would need, without executing it.
/// esp-check reports this; the loader enforces the same rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loadability {
    pub architecture: Architecture,
    /// True when this process could execute the module.
    pub executable: bool,
    pub reason: String,
    pub resolved_imports: usize,
    /// `DLL!Function` names with no shim, sorted, deduplicated.
    /// On Windows these resolve against system DLLs instead, so
    /// the list is the manual-loader gap, not a Windows blocker.
    pub missing_imports: Vec<String>,
    pub gauge_names: Vec<String>,
}

pub fn analyze(bytes: &[u8]) -> Result<Loadability> {
    let pe = Pe::parse(bytes)?;
    // A module that cannot execute here still gets a report even
    // when its gauge tables do not parse; a 64-bit module with
    // broken tables is an error the caller should see.
    let module = match GaugeModule::from_pe(&pe) {
        Ok(module) => Some(module),
        Err(error) if pe.architecture == Architecture::X64 => return Err(error.into()),
        Err(_) => None,
    };
    let mut resolved = 0usize;
    let mut missing = Vec::new();
    for import in pe.imports() {
        for function in &import.functions {
            let name = match &function.name {
                Some(name) => name.clone(),
                None => format!("#{}", function.ordinal.unwrap_or(0)),
            };
            if shim::lookup(&import.dll, function.name.as_deref(), function.ordinal).is_some() {
                resolved += 1;
            } else {
                missing.push(format!("{}!{}", import.dll, name));
            }
        }
    }
    missing.sort();
    missing.dedup();
    let (executable, reason) = match pe.architecture {
        Architecture::X64 if cfg!(target_arch = "x86_64") => {
            if cfg!(windows) {
                (true, "64-bit gauge, loaded by the Windows loader".into())
            } else {
                (true, "64-bit gauge, mapped by the manual loader".into())
            }
        }
        Architecture::X86 => (
            false,
            "32-bit gauge cannot run in a 64-bit process; needs a 32-bit helper".into(),
        ),
        Architecture::X64 => (false, "64-bit gauge on a non x86-64 host".into()),
        Architecture::Other(machine) => (false, format!("unknown machine type {machine:#x}")),
    };
    let loader_error = module
        .as_ref()
        .and_then(|module| module.loader_error.clone());
    let executable = executable && loader_error.is_none();
    let reason = match &loader_error {
        Some(error) => format!("loader data unreadable: {error}"),
        None => reason,
    };
    Ok(Loadability {
        architecture: pe.architecture,
        executable,
        reason,
        resolved_imports: resolved,
        missing_imports: missing,
        gauge_names: module
            .map(|module| module.gauges.iter().map(|g| g.name.clone()).collect())
            .unwrap_or_default(),
    })
}

/// Shared state one loaded module's shims and PANELS table act on.
/// Gauge code runs on the thread that calls into it; the current
/// module is published in thread local storage for shim calls.
/// Lifetime-erased host pointer, set only around gauge calls on
/// the calling thread and cleared before the host can die.
#[derive(Clone, Copy)]
pub(crate) struct HostPtr(pub *mut dyn Host);

// SAFETY: the pointer is only dereferenced on the thread running
// the gauge callback, while the host borrow is live.
unsafe impl Send for HostPtr {}

pub(crate) struct ModuleState {
    pub path: PathBuf,
    pub image_base: usize,
    pub image_size: usize,
    pub element_bitmaps: HashMap<i32, RgbaImage>,
    pub element_buffers: Vec<Box<[u8]>>,
    pub elements_drawn: bool,
    pub current_gauge_header: usize,
    pub aircraft_vars: Vec<String>,
    pub mouse_rects: Vec<(usize, usize)>,
    pub timers: Vec<(usize, u32, usize, std::time::Instant)>,
    pub units: Vec<String>,
    pub exports: HashMap<String, usize>,
    pub bitmaps: Vec<(Option<u32>, Option<String>, Vec<u8>)>,
    pub named_vars: Vec<(String, f64)>,
    pub named_ids: HashMap<String, i32>,
    pub registered_vars: HashMap<String, (usize, i32)>,
    pub module_var_names: HashMap<usize, String>,
    pub key_events: Vec<(u32, u32)>,
    pub key_handlers: Vec<(usize, usize)>,
    pub gauge_flags: HashMap<String, u32>,
    pub missing_called: HashSet<String>,
    /// Missing imports in trap-id order, set by the loader.
    pub missing_imports: Vec<String>,
    pub log: Vec<String>,
    pub gdi: gdi::GdiState,
    /// Canvas of the gauge currently inside a callback, so GetDC
    /// and the element routines draw into the right image.
    pub current_canvas: Option<Arc<Mutex<RgbaImage>>>,
    /// Host for the callback currently running, lifetime erased.
    /// Set only around gauge calls, cleared before returning.
    pub host: Option<HostPtr>,
    pub last_error: u32,
    pub tls_slots: HashMap<u32, usize>,
    pub next_tls: u32,
    pub heap: HashMap<usize, std::alloc::Layout>,
    pub atexit: Vec<usize>,
    pub panels: Box<[usize; host::PANELS_SLOTS]>,
    pub traps: Option<loader::TrapPage>,
    pub import_traps: Option<loader::TrapPage>,
}

impl ModuleState {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            image_base: 0,
            image_size: 0,
            element_bitmaps: HashMap::new(),
            element_buffers: Vec::new(),
            elements_drawn: false,
            current_gauge_header: 0,
            aircraft_vars: Vec::new(),
            mouse_rects: Vec::new(),
            timers: Vec::new(),
            units: Vec::new(),
            exports: HashMap::new(),
            bitmaps: Vec::new(),
            named_vars: Vec::new(),
            named_ids: HashMap::new(),
            registered_vars: HashMap::new(),
            module_var_names: HashMap::new(),
            key_events: Vec::new(),
            key_handlers: Vec::new(),
            gauge_flags: HashMap::new(),
            missing_called: HashSet::new(),
            missing_imports: Vec::new(),
            log: Vec::new(),
            gdi: gdi::GdiState::default(),
            current_canvas: None,
            host: None,
            last_error: 0,
            tls_slots: HashMap::new(),
            next_tls: 0,
            heap: HashMap::new(),
            atexit: Vec::new(),
            panels: Box::new([0; host::PANELS_SLOTS]),
            traps: None,
            import_traps: None,
        }
    }

    pub fn note(&mut self, message: String) {
        if self.log.len() < 256 {
            self.log.push(message.clone());
        }
        eprintln!("dll gauge {}: {message}", self.path.display());
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Mutex<ModuleState>>>> = const { RefCell::new(None) };
}

pub(crate) fn with_state<R>(f: impl FnOnce(&mut ModuleState) -> R) -> Option<R> {
    CURRENT.with(|current| {
        let state = current.borrow().clone()?;
        let mut state = state.lock().unwrap();
        Some(f(&mut state))
    })
}

/// Run gauge code with this module published for shim calls and
/// `host` available to PANELS variable and calculator functions.
fn enter<R>(
    state: &Arc<Mutex<ModuleState>>,
    host: Option<&mut dyn Host>,
    canvas: Option<Arc<Mutex<RgbaImage>>>,
    f: impl FnOnce() -> R,
) -> R {
    let previous = CURRENT.with(|current| current.borrow_mut().replace(state.clone()));
    {
        let mut state = state.lock().unwrap();
        state.host = host.map(|host| {
            let ptr: *mut (dyn Host + '_) = host;
            // Erase the lifetime; cleared below before host dies.
            HostPtr(unsafe { std::mem::transmute::<*mut (dyn Host + '_), *mut dyn Host>(ptr) })
        });
        if canvas.is_some() {
            state.current_canvas = canvas;
        }
    }
    let result = f();
    {
        let mut state = state.lock().unwrap();
        state.host = None;
        state.current_canvas = None;
    }
    CURRENT.with(|current| *current.borrow_mut() = previous);
    result
}

struct GaugeEntry {
    name: String,
    header: usize,
    elements: usize,
    callback: usize,
    mouse_rect: usize,
    canvas: Arc<Mutex<RgbaImage>>,
    installed: bool,
}

/// A loaded gauge module: mapped, entry point run, PANELS handed
/// over. module_init and the install services run on the first
/// update, when a variable host exists.
pub struct LoadedModule {
    state: Arc<Mutex<ModuleState>>,
    image: loader::Image,
    module_init: usize,
    module_deinit: usize,
    gauges: Vec<GaugeEntry>,
    initialized: bool,
    pub missing_imports: Vec<String>,
}

impl LoadedModule {
    /// Load the module at `path`. Only call this for files the
    /// panel resolution already confined to the panel or Gauges
    /// folder, and only under the user's opt-in.
    pub fn load(path: &Path) -> Result<Self> {
        const LIMIT: u64 = 128 * 1024 * 1024;
        let metadata = std::fs::metadata(path)
            .with_context(|| format!("reading gauge module {}", path.display()))?;
        anyhow::ensure!(metadata.len() <= LIMIT, "gauge DLL exceeds size limit");
        let bytes = std::fs::read(path)?;
        Self::load_bytes(path.to_path_buf(), &bytes)
    }

    pub fn load_bytes(path: PathBuf, bytes: &[u8]) -> Result<Self> {
        let analysis = analyze(bytes)?;
        if !analysis.executable {
            bail!("{}: {}", path.display(), analysis.reason);
        }
        let pe = Pe::parse(bytes)?;
        let state = Arc::new(Mutex::new(ModuleState::new(path.clone())));
        {
            let mut state = state.lock().unwrap();
            state.bitmaps = pe
                .bitmap_resources()
                .unwrap_or_default()
                .into_iter()
                .map(|bitmap| (bitmap.id, bitmap.name.clone(), bitmap.data.to_vec()))
                .collect();
            host::fill_panels(&mut state);
        }
        let image = loader::load(&state, &pe, bytes)
            .with_context(|| format!("loading gauge module {}", path.display()))?;
        {
            let mut state = state.lock().unwrap();
            state.image_base = image.base();
            state.image_size = image.size();
        }
        // Hand PANELS to the module through its ImportTable before
        // any gauge code beyond the entry point runs.
        host::publish_panels(&state, &image)?;
        let linkage = image
            .export("Linkage")
            .context("gauge module has no Linkage export")?;
        let (module_init, module_deinit, gauges) = read_linkage(&image, linkage)?;
        let missing_imports = analysis.missing_imports;
        if !missing_imports.is_empty() && !cfg!(windows) {
            eprintln!(
                "dll gauge {}: {} imports have no shim and will trap if called: {}",
                path.display(),
                missing_imports.len(),
                missing_imports.join(", ")
            );
        }
        Ok(Self {
            state,
            image,
            module_init,
            module_deinit,
            gauges,
            initialized: false,
            missing_imports,
        })
    }

    pub fn path(&self) -> PathBuf {
        self.state.lock().unwrap().path.clone()
    }

    pub fn gauge_names(&self) -> Vec<String> {
        self.gauges.iter().map(|gauge| gauge.name.clone()).collect()
    }

    pub fn has_gauge(&self, name: &str) -> bool {
        self.gauges
            .iter()
            .any(|gauge| gauge.name.eq_ignore_ascii_case(name))
    }

    /// Size the gauge canvas and run module_init plus the install
    /// services once, with a host for variable access.
    pub fn initialize(&mut self, host: &mut dyn Host) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        let init = self.module_init;
        if init != 0 {
            enter(&self.state, Some(host), None, || unsafe {
                let init: unsafe extern "win64" fn() = std::mem::transmute(init);
                init();
            });
        }
        for index in 0..self.gauges.len() {
            let (elements, header, canvas) = {
                let entry = &self.gauges[index];
                (entry.elements, entry.header, entry.canvas.clone())
            };
            if elements != 0 {
                let mut state = self.state.lock().unwrap();
                state.current_canvas = Some(canvas);
                state.current_gauge_header = header;
                element::install_chain(&mut state, elements, header);
                element::write_previous(&state, elements);
                state.current_canvas = None;
            }
            self.call_service(index, service::PRE_INSTALL, host);
            self.call_service(index, service::POST_INSTALL, host);
            self.call_service(index, service::PRE_INITIALIZE, host);
            self.call_service(index, service::POST_INITIALIZE, host);
            self.gauges[index].installed = true;
        }
    }

    pub fn set_canvas_size(&mut self, gauge: &str, width: u32, height: u32) {
        for entry in &mut self.gauges {
            if entry.name.eq_ignore_ascii_case(gauge) {
                let mut canvas = entry.canvas.lock().unwrap();
                if canvas.width() != width || canvas.height() != height {
                    *canvas = RgbaImage::new(width.max(1), height.max(1));
                }
            }
        }
    }

    pub fn canvas(&self, gauge: &str) -> Option<RgbaImage> {
        self.gauges
            .iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(gauge))
            .map(|entry| entry.canvas.lock().unwrap().clone())
    }

    /// PRE_UPDATE then PRE_DRAW for one gauge, as the panel system
    /// drives them at 18 Hz and per frame.
    pub fn update_gauge(&mut self, gauge: &str, host: &mut dyn Host) -> bool {
        self.update_gauge_due(gauge, host, true)
    }

    /// PRE_UPDATE runs at the FSX 18 Hz cadence; PRE_DRAW runs
    /// every panel frame. `update_due` gates the update services.
    pub fn update_gauge_due(&mut self, gauge: &str, host: &mut dyn Host, update_due: bool) -> bool {
        self.initialize(host);
        let Some(index) = self
            .gauges
            .iter()
            .position(|entry| entry.name.eq_ignore_ascii_case(gauge))
        else {
            return false;
        };
        self.fire_timers(host);
        if update_due {
            self.call_service(index, service::PRE_UPDATE, host);
            self.call_service(index, service::POST_UPDATE, host);
        }
        self.run_element_callbacks(index, host);
        {
            let mut state = self.state.lock().unwrap();
            state.elements_drawn = false;
            state.current_gauge_header = self.gauges[index].header;
        }
        self.call_service(index, service::PRE_DRAW, host);
        // Classic gauges that never call element_list_plot still
        // draw: plot the chain once if the callback did not.
        let elements = self.gauges[index].elements;
        if elements != 0 {
            let canvas = self.gauges[index].canvas.clone();
            let mut state = self.state.lock().unwrap();
            if !state.elements_drawn {
                state.current_canvas = Some(canvas);
                element::draw_chain(&mut state, elements);
                state.current_canvas = None;
            }
        }
        self.call_service(index, service::POST_DRAW, host);
        true
    }

    fn fire_timers(&mut self, host: &mut dyn Host) {
        let due: Vec<(usize, usize)> = {
            let mut state = self.state.lock().unwrap();
            let now = std::time::Instant::now();
            let mut due = Vec::new();
            for timer in &mut state.timers {
                if now.duration_since(timer.3).as_millis() >= u128::from(timer.1) {
                    timer.3 = now;
                    if timer.2 != 0 {
                        due.push((timer.0, timer.2));
                    }
                }
            }
            due
        };
        for (id, callback) in due {
            enter(&self.state, Some(&mut *host), None, || unsafe {
                let callback: unsafe extern "win64" fn(usize, u32, usize, u32) =
                    std::mem::transmute(callback);
                callback(0, 0x0113, id, 0);
            });
        }
    }

    /// Element source callbacks return the value to draw with.
    /// They may call PANELS, so they run unlocked through enter.
    fn run_element_callbacks(&mut self, index: usize, host: &mut dyn Host) {
        let elements = self.gauges[index].elements;
        if elements == 0 {
            return;
        }
        let canvas = self.gauges[index].canvas.clone();
        let jobs = {
            let mut state = self.state.lock().unwrap();
            state.current_canvas = Some(canvas.clone());
            state.current_gauge_header = self.gauges[index].header;
            let jobs = element::callback_jobs(&mut state, elements);
            state.current_canvas = None;
            jobs
        };
        for (callback, element, var_at) in jobs {
            let value = enter(
                &self.state,
                Some(&mut *host),
                Some(canvas.clone()),
                || unsafe {
                    let callback: unsafe extern "win64" fn(usize) -> f64 =
                        std::mem::transmute(callback);
                    callback(element)
                },
            );
            if var_at != 0 && value.is_finite() {
                unsafe {
                    std::ptr::write_unaligned((var_at + 16) as *mut f64, value);
                }
            }
        }
    }

    /// Forward a mouse event over the gauge. MOUSERECT layout is
    /// not public enough to walk safely, so this reaches the
    /// gauge through its callback only when the module registered
    /// a key event handler style mouse function; element and
    /// mouse rect handling is the next step. Returns false when
    /// nothing handled it.
    pub fn mouse(&mut self, gauge: &str, x: i32, y: i32, flags: u32, host: &mut dyn Host) -> bool {
        self.initialize(host);
        let Some(index) = self
            .gauges
            .iter()
            .position(|entry| entry.name.eq_ignore_ascii_case(gauge))
        else {
            return false;
        };
        if self.gauges[index].mouse_rect == 0 {
            return false;
        }
        let rects = self.gauges[index].mouse_rect;
        let hit = {
            let mut state = self.state.lock().unwrap();
            element::mouse_hit(&mut state, rects, x, y, flags)
        };
        let Some(hit) = hit else {
            return false;
        };
        if hit.event_id != 0 {
            self.state
                .lock()
                .unwrap()
                .key_events
                .push((hit.event_id, 0));
            return true;
        }
        if hit.callback == 0 {
            return false;
        }
        // MOUSECALLBACK: relative_point, user_data, mouse,
        // screen_point, reserved. Packed offsets 0/8/16/24/32.
        let mut callback_data = [0u8; 40];
        callback_data[0..4].copy_from_slice(&x.to_le_bytes());
        callback_data[4..8].copy_from_slice(&y.to_le_bytes());
        callback_data[16..24].copy_from_slice(&(hit.rect as u64).to_le_bytes());
        callback_data[24..28].copy_from_slice(&x.to_le_bytes());
        callback_data[28..32].copy_from_slice(&y.to_le_bytes());
        let canvas = self.gauges[index].canvas.clone();
        enter(&self.state, Some(host), Some(canvas), || unsafe {
            let callback: unsafe extern "win64" fn(usize, u32) -> i32 =
                std::mem::transmute(hit.callback);
            callback(callback_data.as_ptr() as usize, flags) != 0
        })
    }

    pub fn take_key_events(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.state.lock().unwrap().key_events)
    }

    pub fn log(&self) -> Vec<String> {
        self.state.lock().unwrap().log.clone()
    }

    fn call_service(&mut self, index: usize, service_id: i32, host: &mut dyn Host) {
        let entry = &self.gauges[index];
        if entry.callback == 0 {
            return;
        }
        let (callback, header, canvas) = (entry.callback, entry.header, entry.canvas.clone());
        let extra = self.image.base();
        enter(&self.state, Some(host), Some(canvas), || unsafe {
            let callback: unsafe extern "win64" fn(usize, i32, usize) =
                std::mem::transmute(callback);
            callback(header, service_id, extra);
        });
    }
}

impl Drop for LoadedModule {
    fn drop(&mut self) {
        if self.initialized {
            for index in 0..self.gauges.len() {
                if self.gauges[index].installed && self.gauges[index].callback != 0 {
                    let entry = &self.gauges[index];
                    let (callback, header) = (entry.callback, entry.header);
                    enter(&self.state, None, None, || unsafe {
                        let callback: unsafe extern "win64" fn(usize, i32, usize) =
                            std::mem::transmute(callback);
                        callback(header, service::PRE_KILL, 0);
                    });
                }
            }
            if self.module_deinit != 0 {
                let deinit = self.module_deinit;
                enter(&self.state, None, None, || unsafe {
                    let deinit: unsafe extern "win64" fn() = std::mem::transmute(deinit);
                    deinit();
                });
            }
        }
        // Registered atexit handlers run before unmapping.
        let handlers = std::mem::take(&mut self.state.lock().unwrap().atexit);
        for handler in handlers.into_iter().rev() {
            enter(&self.state, None, None, || unsafe {
                let handler: unsafe extern "win64" fn() = std::mem::transmute(handler);
                handler();
            });
        }
    }
}

/// Read GAUGESLINKAGE and its GAUGEHDR list from the mapped image.
/// Layouts match esp-formats gau.rs, pointer sized for x86-64.
fn read_linkage(image: &loader::Image, linkage: usize) -> Result<(usize, usize, Vec<GaugeEntry>)> {
    unsafe {
        let read_u32 = |at: usize| std::ptr::read_unaligned(at as *const u32);
        let read_ptr = |at: usize| std::ptr::read_unaligned(at as *const usize);
        if read_u32(linkage) != 0x13 {
            bail!("unsupported gauge module version {:#x}", read_u32(linkage));
        }
        // gauges.h packs to 4 bytes: pointers are unaligned.
        let module_init = read_ptr(linkage + 4);
        let module_deinit = read_ptr(linkage + 12);
        let mut gauges = Vec::new();
        for index in 0..1024 {
            let header = read_ptr(linkage + 32 + index * 8);
            if header == 0 {
                return Ok((module_init, module_deinit, gauges));
            }
            if !image.contains(header) {
                bail!("gauge header pointer {header:#x} is outside the module");
            }
            let name_ptr = read_ptr(header + 4);
            let name = read_c_string(image, name_ptr).unwrap_or_default();
            let elements_list = read_ptr(header + 12);
            let elements = if elements_list != 0 && image.contains(elements_list) {
                read_ptr(elements_list)
            } else {
                0
            };
            gauges.push(GaugeEntry {
                name,
                header,
                elements,
                callback: read_ptr(header + 132),
                mouse_rect: read_ptr(header + 124),
                canvas: Arc::new(Mutex::new(RgbaImage::new(256, 256))),
                installed: false,
            });
        }
        bail!("gauge table has no null terminator")
    }
}

pub(crate) unsafe fn read_c_string(image: &loader::Image, ptr: usize) -> Option<String> {
    if ptr == 0 || !image.contains(ptr) {
        return None;
    }
    let mut bytes = Vec::new();
    let mut at = ptr;
    while image.contains(at) && bytes.len() <= 1024 {
        let byte = unsafe { *(at as *const u8) };
        if byte == 0 {
            return Some(String::from_utf8_lossy(&bytes).into_owned());
        }
        bytes.push(byte);
        at += 1;
    }
    None
}

/// Read a NUL terminated string gauge code passed to a shim.
/// Bounded and lossy; pointers are the gauge's responsibility.
pub(crate) unsafe fn shim_string(ptr: *const u8) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut bytes = Vec::new();
    while bytes.len() <= 8192 {
        let byte = unsafe { *ptr.add(bytes.len()) };
        if byte == 0 {
            return Some(String::from_utf8_lossy(&bytes).into_owned());
        }
        bytes.push(byte);
    }
    None
}

pub(crate) unsafe fn shim_wide_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut units = Vec::new();
    while units.len() <= 8192 {
        let unit = unsafe { *ptr.add(units.len()) };
        if unit == 0 {
            return Some(String::from_utf16_lossy(&units));
        }
        units.push(unit);
    }
    None
}

pub(crate) fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}
