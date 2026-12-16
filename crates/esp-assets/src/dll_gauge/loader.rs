//! Mapping a gauge module into this process.
//!
//! Windows uses the operating system loader. Elsewhere the image
//! is mapped by hand at an anonymous allocation: headers and
//! sections copied, base relocations applied for the difference
//! from the preferred base, imports bound to the shim table or
//! to logging trap stubs, TLS callbacks called, then the entry
//! point with DLL_PROCESS_ATTACH. Page protections follow the
//! section flags after binding, so code is execute-read and data
//! is read-write, never writable and executable at once.

use super::{ModuleState, shim};
use anyhow::{Context, Result, bail};
use esp_formats::pe::{Architecture, Pe, RelocationKind};
use std::sync::{Arc, Mutex};

pub struct Image {
    base: usize,
    size: usize,
    exports: std::collections::HashMap<String, usize>,
    kind: ImageKind,
}

enum ImageKind {
    Manual,
    #[cfg(windows)]
    Native(usize),
}

impl Image {
    pub fn base(&self) -> usize {
        self.base
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn contains(&self, address: usize) -> bool {
        address >= self.base && address < self.base.saturating_add(self.size)
    }

    pub fn export(&self, name: &str) -> Option<usize> {
        self.exports.get(name).copied()
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        match self.kind {
            ImageKind::Manual => unsafe { unmap(self.base, self.size) },
            #[cfg(windows)]
            ImageKind::Native(handle) => unsafe {
                windows::free_library(handle);
            },
        }
    }
}

/// Executable page of trap stubs. Each stub loads its id into
/// rcx and jumps to a handler, so one handler serves every
/// missing import and PANELS slot by name.
pub struct TrapPage {
    base: usize,
    size: usize,
    count: usize,
}

impl TrapPage {
    pub fn new(count: usize) -> Result<Self> {
        let size = (count * 32).div_ceil(4096) * 4096;
        let base = unsafe { map(size, true, true) }.context("mapping trap stubs")?;
        Ok(Self { base, size, count })
    }

    pub fn stub(&self, id: usize, handler: usize) -> usize {
        if id >= self.count {
            return handler;
        }
        let at = self.base + id * 32;
        unsafe {
            let code = at as *mut u8;
            // mov rcx, id ; jmp [rip+0] ; handler address
            *code = 0x48;
            *code.add(1) = 0xb9;
            std::ptr::write_unaligned(code.add(2) as *mut u64, id as u64);
            *code.add(10) = 0xff;
            *code.add(11) = 0x25;
            std::ptr::write_unaligned(code.add(12) as *mut u32, 0);
            std::ptr::write_unaligned(code.add(16) as *mut u64, handler as u64);
        }
        at
    }
}

impl Drop for TrapPage {
    fn drop(&mut self) {
        unsafe { unmap(self.base, self.size) }
    }
}

pub fn load(state: &Arc<Mutex<ModuleState>>, pe: &Pe<'_>, bytes: &[u8]) -> Result<Image> {
    if pe.architecture != Architecture::X64 {
        bail!("only 64-bit gauge modules can execute in this process");
    }
    #[cfg(windows)]
    {
        let _ = bytes;
        let path = state.lock().unwrap().path.clone();
        windows::load(state, pe, &path)
    }
    #[cfg(not(windows))]
    {
        manual(state, pe, bytes)
    }
}

#[cfg(not(windows))]
fn manual(state: &Arc<Mutex<ModuleState>>, pe: &Pe<'_>, bytes: &[u8]) -> Result<Image> {
    let size = (pe.size_of_image as usize).clamp(4096, 512 * 1024 * 1024);
    let base = unsafe { map(size, true, true) }.context("mapping gauge image")?;
    let result = (|| -> Result<Image> {
        // Headers, then each section at its virtual address.
        let headers = pe
            .sections
            .iter()
            .map(|section| section.virtual_address)
            .min()
            .unwrap_or(0x1000) as usize;
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                base as *mut u8,
                headers.min(bytes.len()),
            );
            for section in &pe.sections {
                let raw = section.raw_size as usize;
                if raw == 0 {
                    continue;
                }
                let source = section.raw_offset as usize;
                let dest = base + section.virtual_address as usize;
                if dest + raw > base + size || source + raw > bytes.len() {
                    bail!("section {} is outside the image", section.name);
                }
                std::ptr::copy_nonoverlapping(bytes.as_ptr().add(source), dest as *mut u8, raw);
            }
        }
        // Relocations for the difference from the preferred base.
        let delta = base as i64 - pe.image_base as i64;
        if delta != 0 {
            if !pe.has_relocation_directory() {
                bail!("gauge module has no relocations and cannot load at a new base");
            }
            for relocation in pe.relocations()? {
                let at = base + relocation.rva as usize;
                unsafe {
                    match relocation.kind {
                        RelocationKind::Absolute => {}
                        RelocationKind::Dir64 => {
                            let value = std::ptr::read_unaligned(at as *const u64);
                            std::ptr::write_unaligned(
                                at as *mut u64,
                                (value as i64 + delta) as u64,
                            );
                        }
                        RelocationKind::HighLow => {
                            let value = std::ptr::read_unaligned(at as *const u32);
                            std::ptr::write_unaligned(
                                at as *mut u32,
                                (value as i64 + delta) as u32,
                            );
                        }
                        RelocationKind::High => {
                            let value = std::ptr::read_unaligned(at as *const u16);
                            let adjusted = ((u32::from(value) << 16) as i64 + delta) >> 16;
                            std::ptr::write_unaligned(at as *mut u16, adjusted as u16);
                        }
                        RelocationKind::Low => {
                            let value = std::ptr::read_unaligned(at as *const u16);
                            std::ptr::write_unaligned(
                                at as *mut u16,
                                (i64::from(value) + delta) as u16,
                            );
                        }
                        other => bail!("unsupported relocation kind {other:?}"),
                    }
                }
            }
        }
        // Bind imports to shims or named trap stubs.
        let mut missing: Vec<String> = Vec::new();
        for import in pe.imports() {
            for (index, function) in import.functions.iter().enumerate() {
                let address =
                    match shim::lookup(&import.dll, function.name.as_deref(), function.ordinal) {
                        Some(address) => address,
                        None => {
                            let label = format!(
                                "{}!{}",
                                import.dll,
                                function.name.clone().unwrap_or_else(|| format!(
                                    "#{}",
                                    function.ordinal.unwrap_or(0)
                                ))
                            );
                            let id = missing.len();
                            missing.push(label);
                            id
                        }
                    };
                let slot = base + import.first_thunk_rva as usize + index * 8;
                if slot + 8 > base + size {
                    bail!("import address table is outside the image");
                }
                unsafe { std::ptr::write_unaligned(slot as *mut usize, address) };
            }
        }
        if !missing.is_empty() {
            // Rebind the missing slots to trap stubs that know
            // their import name. Ids were parked in the slots
            // above as small integers.
            let traps = TrapPage::new(missing.len())?;
            let mut index = 0usize;
            for import in pe.imports() {
                for (slot_index, function) in import.functions.iter().enumerate() {
                    if shim::lookup(&import.dll, function.name.as_deref(), function.ordinal)
                        .is_none()
                    {
                        let slot = base + import.first_thunk_rva as usize + slot_index * 8;
                        let stub = traps.stub(index, shim::import_trap as *const () as usize);
                        unsafe { std::ptr::write_unaligned(slot as *mut usize, stub) };
                        index += 1;
                    }
                }
            }
            let mut state = state.lock().unwrap();
            state.missing_imports = missing.clone();
            state
                .log
                .push(format!("{} imports trap if called", missing.len()));
            // Keep the trap page alive with the module; names are
            // in missing_imports on the LoadedModule.
            state.import_traps = Some(traps);
            drop(state);
        }
        let mut exports = std::collections::HashMap::new();
        for export in pe.exports() {
            if let Some(name) = &export.name
                && !export.forwarded
            {
                exports.insert(name.clone(), base + export.rva as usize);
            }
        }
        {
            let mut state = state.lock().unwrap();
            state.image_base = base;
            state.exports = exports.clone();
        }
        // Page protections from section flags.
        for section in &pe.sections {
            let start = base + section.virtual_address as usize;
            let length =
                (section.virtual_size.max(section.raw_size) as usize).div_ceil(4096) * 4096;
            if length > 0 {
                unsafe {
                    protect(
                        start,
                        length.min(size - section.virtual_address as usize),
                        section.is_readable(),
                        section.is_writable(),
                        section.is_executable(),
                    );
                }
            }
        }
        // TLS callbacks, then the entry point.
        super::enter(state, None, None, || -> Result<()> {
            if let Some(tls) = pe.tls()? {
                if let Some(index_rva) = tls.index_rva {
                    unsafe {
                        std::ptr::write_unaligned((base + index_rva as usize) as *mut u32, 0);
                    }
                }
                for callback in tls.callbacks {
                    let rva = pe
                        .va_to_rva(callback)
                        .context("tls callback outside image")?;
                    unsafe {
                        let callback: unsafe extern "win64" fn(usize, u32, usize) =
                            std::mem::transmute(base + rva as usize);
                        callback(base, 1, 0);
                    }
                }
            }
            if pe.entry_rva != 0 {
                unsafe {
                    let entry: unsafe extern "win64" fn(usize, u32, usize) -> i32 =
                        std::mem::transmute(base + pe.entry_rva as usize);
                    if entry(base, 1, 0) == 0 {
                        bail!("gauge module entry point returned FALSE");
                    }
                }
            }
            Ok(())
        })?;
        Ok(Image {
            base,
            size,
            exports,
            kind: ImageKind::Manual,
        })
    })();
    if result.is_err() {
        unsafe { unmap(base, size) };
    }
    result
}

#[cfg(unix)]
unsafe fn map(size: usize, write: bool, execute: bool) -> Option<usize> {
    unsafe extern "C" {
        fn mmap(
            addr: *mut u8,
            length: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut u8;
    }
    let prot = 1 | if write { 2 } else { 0 } | if execute { 4 } else { 0 };
    let ptr = unsafe { mmap(std::ptr::null_mut(), size, prot, 0x22, -1, 0) };
    if ptr.is_null() || ptr as usize == usize::MAX {
        None
    } else {
        Some(ptr as usize)
    }
}

#[cfg(unix)]
unsafe fn protect(base: usize, size: usize, read: bool, write: bool, execute: bool) {
    unsafe extern "C" {
        fn mprotect(addr: *mut u8, length: usize, prot: i32) -> i32;
    }
    let prot = if read { 1 } else { 0 } | if write { 2 } else { 0 } | if execute { 4 } else { 0 };
    let page = base & !0xfff;
    unsafe { mprotect(page as *mut u8, size + (base - page), prot) };
}

#[cfg(unix)]
unsafe fn unmap(base: usize, size: usize) {
    unsafe extern "C" {
        fn munmap(addr: *mut u8, length: usize) -> i32;
    }
    unsafe { munmap(base as *mut u8, size) };
}

#[cfg(windows)]
unsafe fn map(size: usize, write: bool, execute: bool) -> Option<usize> {
    unsafe extern "system" {
        fn VirtualAlloc(addr: usize, size: usize, kind: u32, protect: u32) -> usize;
    }
    // MEM_COMMIT | MEM_RESERVE; PAGE_EXECUTE_READWRITE or
    // PAGE_READWRITE for trap stub pages.
    let protect = if execute {
        0x40
    } else if write {
        0x04
    } else {
        0x02
    };
    let ptr = unsafe { VirtualAlloc(0, size, 0x3000, protect) };
    (ptr != 0).then_some(ptr)
}

#[cfg(windows)]
unsafe fn protect(_base: usize, _size: usize, _read: bool, _write: bool, _execute: bool) {}

#[cfg(windows)]
unsafe fn unmap(base: usize, _size: usize) {
    unsafe extern "system" {
        fn VirtualFree(addr: usize, size: usize, kind: u32) -> i32;
    }
    // MEM_RELEASE; the size must be zero with it. Native images
    // never reach here, FreeLibrary handles those.
    unsafe { VirtualFree(base, 0, 0x8000) };
}

#[cfg(not(any(unix, windows)))]
unsafe fn map(_size: usize, _write: bool, _execute: bool) -> Option<usize> {
    None
}

#[cfg(not(any(unix, windows)))]
unsafe fn protect(_base: usize, _size: usize, _read: bool, _write: bool, _execute: bool) {}

#[cfg(not(any(unix, windows)))]
unsafe fn unmap(_base: usize, _size: usize) {}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::ffi::OsStrExt;

    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: usize, flags: u32) -> usize;
        fn GetProcAddress(module: usize, name: *const u8) -> usize;
        fn FreeLibrary(module: usize) -> i32;
        fn GetLastError() -> u32;
    }

    pub fn free_library(handle: usize) {
        unsafe { FreeLibrary(handle) };
    }

    pub fn load(
        state: &Arc<Mutex<ModuleState>>,
        pe: &Pe<'_>,
        path: &std::path::Path,
    ) -> Result<Image> {
        // LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32:
        // dependencies come from the gauge folder or System32,
        // never from the current directory or PATH.
        const FLAGS: u32 = 0x0000_0100 | 0x0000_0800;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { LoadLibraryExW(wide.as_ptr(), 0, FLAGS) };
        if handle == 0 {
            bail!(
                "LoadLibraryEx failed for {} with error {}",
                path.display(),
                unsafe { GetLastError() }
            );
        }
        let mut exports = std::collections::HashMap::new();
        for export in pe.exports() {
            if let Some(name) = &export.name {
                let c_name = std::ffi::CString::new(name.as_str()).unwrap_or_default();
                let address = unsafe { GetProcAddress(handle, c_name.as_ptr().cast()) };
                if address != 0 {
                    exports.insert(name.clone(), address);
                }
            }
        }
        {
            let mut state = state.lock().unwrap();
            state.image_base = handle;
            state.exports = exports.clone();
        }
        Ok(Image {
            base: handle,
            size: pe.size_of_image as usize,
            exports,
            kind: ImageKind::Native(handle),
        })
    }
}
