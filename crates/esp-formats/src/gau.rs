//! Inspection of .gau and DLL gauge modules: the exported Linkage table
//! and its GAUGEHDR entries. This describes a module, it does not run it.
//! Executing a gauge would need a PE loader, the PANELS interface the DLL
//! imports through ImportTable, and the element drawing services behind
//! the gauge routines, none of which exist here yet.

use crate::pe::{Architecture, Import, Pe, RelocationKind};

const MODULE_VERSION: u32 = 0x13;
const MAX_GAUGES: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Pe(#[from] crate::pe::Error),
    #[error("gauge module has no Linkage export")]
    MissingLinkage,
    #[error("Linkage export is forwarded to another DLL")]
    ForwardedLinkage,
    #[error("unsupported gauge module version {0:#x}")]
    ModuleVersion(u32),
    #[error("gauge table has no null terminator within {MAX_GAUGES} entries")]
    UnterminatedTable,
    #[error("invalid {what} pointer {value:#x}")]
    InvalidPointer { what: &'static str, value: u64 },
    #[error("gauge header has no name")]
    MissingName,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GaugeHeader {
    pub name: String,
    pub header_version: u32,
    pub size_x_mm: u32,
    pub has_elements: bool,
    pub has_mouse_rect: bool,
    pub has_callback: bool,
    pub usage: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GaugeModule {
    pub architecture: Architecture,
    pub module_version: u32,
    pub flags: u32,
    pub priority: u32,
    pub fs9link_version: u32,
    pub has_import_table: bool,
    pub imports: Vec<Import>,
    /// Non-padding base relocations a loader would apply, or None
    /// when the image has no relocation directory and can only load
    /// at its preferred base.
    pub relocation_count: Option<usize>,
    /// TLS callbacks a loader would call, or None with no TLS
    /// directory.
    pub tls_callback_count: Option<usize>,
    /// Why relocation or TLS parsing failed, when it did. The gauge
    /// table above still parsed; a loader could not map this image
    /// until the failure is understood.
    pub loader_error: Option<String>,
    pub gauges: Vec<GaugeHeader>,
}

impl GaugeModule {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::from_pe(&Pe::parse(bytes)?)
    }

    pub fn from_pe(pe: &Pe<'_>) -> Result<Self> {
        let linkage = pe.export("Linkage").ok_or(Error::MissingLinkage)?;
        if linkage.forwarded {
            return Err(Error::ForwardedLinkage);
        }
        let layout = Layout::new(pe.pointer_size());
        let base = linkage.rva;
        if !pe.section_contains(base, layout.gauges) {
            return Err(Error::InvalidPointer {
                what: "Linkage",
                value: u64::from(base),
            });
        }
        let module_version = pe.u32_rva(base)?;
        if module_version != MODULE_VERSION {
            return Err(Error::ModuleVersion(module_version));
        }
        for (what, offset) in [
            ("module_init", layout.module_init),
            ("module_deinit", layout.module_deinit),
        ] {
            let value = pe.pointer_rva(base + offset as u32)?;
            check_pointer(pe, what, value)?;
        }
        let (relocation_count, tls_callback_count, loader_error) = loader_info(pe);
        let flags = pe.u32_rva(base + layout.flags as u32)?;
        let priority = pe.u32_rva(base + layout.priority as u32)?;
        let fs9link_version = pe.u32_rva(base + layout.fs9link_version as u32)?;
        let mut gauges = Vec::new();
        for index in 0..MAX_GAUGES {
            let slot = base as usize + layout.gauges + index * pe.pointer_size();
            let slot = u32::try_from(slot).map_err(|_| Error::UnterminatedTable)?;
            let value = pe.pointer_rva(slot).map_err(|_| Error::UnterminatedTable)?;
            if value == 0 {
                return Ok(Self {
                    architecture: pe.architecture,
                    module_version,
                    flags,
                    priority,
                    fs9link_version,
                    has_import_table: pe.export("ImportTable").is_some(),
                    imports: pe.imports().to_vec(),
                    relocation_count,
                    tls_callback_count,
                    loader_error,
                    gauges,
                });
            }
            gauges.push(parse_gauge_header(pe, &layout, value)?);
        }
        Err(Error::UnterminatedTable)
    }

    pub fn gauge(&self, name: &str) -> Option<&GaugeHeader> {
        self.gauges
            .iter()
            .find(|gauge| gauge.name.eq_ignore_ascii_case(name))
    }
}

/// Field offsets for GAUGESLINKAGE and the FS700 GAUGEHDR layout.
/// gauges.h packs these structs to 4-byte alignment even in 64-bit
/// modules, so pointers sit at unaligned offsets; verified against
/// a real Prepar3D v4 gauge module.
struct Layout {
    module_init: usize,
    module_deinit: usize,
    flags: usize,
    priority: usize,
    fs9link_version: usize,
    gauges: usize,
    name: usize,
    elements: usize,
    routines: usize,
    size_x_mm: usize,
    mouse_rect: usize,
    callback: usize,
    usage: usize,
    header_size: usize,
}

impl Layout {
    fn new(pointer: usize) -> Self {
        fn align(offset: usize, alignment: usize) -> usize {
            offset.div_ceil(alignment) * alignment
        }
        // GAUGESLINKAGE: UINT32 version, init, deinit, UINT32 flags,
        // UINT32 priority, UINT32 fs9link_version, then the gauge array.
        let module_init = align(4, 4);
        let module_deinit = module_init + pointer;
        let flags = module_deinit + pointer;
        let priority = flags + 4;
        let fs9link_version = flags + 8;
        let gauges = align(fs9link_version + 4, 4);
        // GAUGEHDR: UINT32 version, name, elements, seven routines,
        // reserved_1, size_x_mm, reserved_2[40], mouse_rect, callback,
        // UINT32 user_data, parameters, usage, reserved_3[16].
        let name = align(4, 4);
        let elements = name + pointer;
        let routines = elements + pointer;
        let reserved_1 = routines + 7 * pointer;
        let size_x_mm = reserved_1 + 4;
        let mouse_rect = align(size_x_mm + 4 + 40, 4);
        let callback = mouse_rect + pointer;
        let user_data = callback + pointer;
        let parameters = align(user_data + 4, 4);
        let usage = parameters + pointer;
        let header_size = usage + pointer + 16;
        Self {
            module_init,
            module_deinit,
            flags,
            priority,
            fs9link_version,
            gauges,
            name,
            elements,
            routines,
            size_x_mm,
            mouse_rect,
            callback,
            usage,
            header_size,
        }
    }
}

fn loader_info(pe: &Pe<'_>) -> (Option<usize>, Option<usize>, Option<String>) {
    let mut errors = Vec::new();
    let relocations = match pe.relocations() {
        Ok(relocations) if !pe.has_relocation_directory() => {
            let _ = relocations;
            None
        }
        Ok(relocations) => Some(
            relocations
                .iter()
                .filter(|relocation| relocation.kind != RelocationKind::Absolute)
                .count(),
        ),
        Err(error) => {
            errors.push(error.to_string());
            None
        }
    };
    let tls = match pe.tls() {
        Ok(tls) => tls.map(|tls| tls.callbacks.len()),
        Err(error) => {
            errors.push(error.to_string());
            None
        }
    };
    let error = (!errors.is_empty()).then(|| errors.join("; "));
    (relocations, tls, error)
}

fn check_pointer(pe: &Pe<'_>, what: &'static str, value: u64) -> Result<Option<u32>> {
    if value == 0 {
        return Ok(None);
    }
    let rva = pe
        .va_to_rva(value)
        .filter(|&rva| pe.section_contains(rva, 1))
        .ok_or(Error::InvalidPointer { what, value })?;
    Ok(Some(rva))
}

fn parse_gauge_header(pe: &Pe<'_>, layout: &Layout, value: u64) -> Result<GaugeHeader> {
    let base = pe
        .va_to_rva(value)
        .filter(|&rva| pe.section_contains(rva, layout.header_size))
        .ok_or(Error::InvalidPointer {
            what: "gauge header",
            value,
        })?;
    let field = |offset: usize| base + offset as u32;
    let header_version = pe.u32_rva(base)?;
    let name_value = pe.pointer_rva(field(layout.name))?;
    let name_rva = check_pointer(pe, "gauge name", name_value)?.ok_or(Error::MissingName)?;
    let name = pe.c_string_rva(name_rva)?;
    if name.is_empty() {
        return Err(Error::MissingName);
    }
    let has_elements =
        check_pointer(pe, "elements list", pe.pointer_rva(field(layout.elements))?)?.is_some();
    for routine in 0..7 {
        let offset = layout.routines + routine * pe.pointer_size();
        check_pointer(pe, "gauge routine", pe.pointer_rva(field(offset))?)?;
    }
    let size_x_mm = pe.u32_rva(field(layout.size_x_mm))?;
    let has_mouse_rect =
        check_pointer(pe, "mouse rect", pe.pointer_rva(field(layout.mouse_rect))?)?.is_some();
    let has_callback = check_pointer(
        pe,
        "gauge callback",
        pe.pointer_rva(field(layout.callback))?,
    )?
    .is_some();
    // Usage is a free-form string some gauges leave as junk; report it only
    // when it cleanly resolves, unlike the structural pointers above.
    let usage_value = pe.pointer_rva(field(layout.usage))?;
    let usage = pe
        .va_to_rva(usage_value)
        .filter(|&rva| pe.section_contains(rva, 1))
        .and_then(|rva| pe.c_string_rva(rva).ok())
        .filter(|text| !text.is_empty());
    Ok(GaugeHeader {
        name,
        header_version,
        size_x_mm,
        has_elements,
        has_mouse_rect,
        has_callback,
        usage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pe::fixture::{GaugeSpec, build};

    fn specs() -> Vec<GaugeSpec> {
        let mut bare = GaugeSpec::new("Clock");
        bare.header_version = 1000;
        bare.size_x_mm = 50;
        bare.mouse = false;
        bare.callback = false;
        bare.usage = Some("shows the time");
        vec![GaugeSpec::new("Attitude"), bare]
    }

    #[test]
    fn parses_linkage_and_gauge_headers_pe32() {
        let fixture = build(false, &specs(), true);
        let module = GaugeModule::parse(&fixture.bytes).unwrap();
        assert_eq!(module.architecture, Architecture::X86);
        assert_eq!(module.module_version, 0x13);
        assert_eq!(module.flags, 3);
        assert_eq!(module.priority, 9);
        assert_eq!(module.fs9link_version, 7);
        assert!(module.has_import_table);
        assert_eq!(module.imports.len(), 2);
        assert_eq!(module.imports[0].dll, "GDI32.dll");
        assert_eq!(module.imports[0].functions.len(), 2);
        assert_eq!(
            module.imports[0].functions[0].name.as_deref(),
            Some("BitBlt")
        );
        assert_eq!(module.imports[0].functions[0].hint, 7);
        assert_eq!(module.imports[0].functions[1].ordinal, Some(42));
        assert_eq!(module.imports[1].dll, "KERNEL32.dll");
        assert_eq!(
            module.imports[1].functions[0].name.as_deref(),
            Some("GetModuleHandleA")
        );
        assert_eq!(module.relocation_count, Some(3));
        assert_eq!(module.tls_callback_count, Some(2));
        assert_eq!(module.loader_error, None);
        assert_eq!(module.gauges.len(), 2);
        let attitude = &module.gauges[0];
        assert_eq!(attitude.name, "Attitude");
        assert_eq!(attitude.header_version, 700);
        assert_eq!(attitude.size_x_mm, 80);
        assert!(attitude.has_elements && attitude.has_mouse_rect && attitude.has_callback);
        assert_eq!(attitude.usage, None);
        let clock = module.gauge("clock").unwrap();
        assert_eq!(clock.header_version, 1000);
        assert_eq!(clock.size_x_mm, 50);
        assert!(clock.has_elements && !clock.has_mouse_rect && !clock.has_callback);
        assert_eq!(clock.usage.as_deref(), Some("shows the time"));
        assert!(module.gauge("Missing").is_none());
    }

    #[test]
    fn parses_linkage_and_gauge_headers_pe32_plus() {
        let fixture = build(true, &specs(), true);
        let module = GaugeModule::parse(&fixture.bytes).unwrap();
        assert_eq!(module.architecture, Architecture::X64);
        assert_eq!((module.flags, module.priority), (3, 9));
        assert_eq!(module.gauges.len(), 2);
        assert_eq!(module.gauges[0].name, "Attitude");
        assert_eq!(module.gauges[1].size_x_mm, 50);
        assert!(module.gauges[0].has_callback);
        assert!(!module.gauges[1].has_mouse_rect);
    }

    #[test]
    fn rejects_corrupt_import_table() {
        let fixture = build(false, &specs(), false);
        let mut bytes = fixture.bytes.clone();
        let position = bytes
            .windows(9)
            .position(|window| window == b"GDI32.dll")
            .unwrap();
        bytes[position] = 0xff;
        assert!(GaugeModule::parse(&bytes).is_err());
    }

    #[test]
    fn corrupt_relocations_report_loader_error_without_hiding_gauges() {
        let fixture = build(false, &specs(), false);
        let mut bytes = fixture.bytes.clone();
        let size = fixture.relocation_directory_offset + 4;
        bytes[size..size + 4].copy_from_slice(&0xffffu32.to_le_bytes());
        let module = GaugeModule::parse(&bytes).unwrap();
        assert_eq!(module.gauges.len(), 2);
        assert_eq!(module.relocation_count, None);
        assert_eq!(module.tls_callback_count, Some(2));
        assert!(module.loader_error.is_some());
    }

    #[test]
    fn rejects_missing_linkage_export() {
        let fixture = build(false, &specs(), false);
        let mut bytes = fixture.bytes.clone();
        let position = bytes
            .windows(8)
            .position(|window| window == b"Linkage\0")
            .unwrap();
        bytes[position] = b'X';
        assert!(matches!(
            GaugeModule::parse(&bytes),
            Err(Error::MissingLinkage)
        ));
    }

    #[test]
    fn rejects_bad_gauge_header_pointer() {
        let fixture = build(false, &specs(), false);
        let mut bytes = fixture.bytes.clone();
        let slot = fixture.terminator_offset - 2 * 4;
        let bad = (fixture.image_base + 0x7fff_0000) as u32;
        bytes[slot..slot + 4].copy_from_slice(&bad.to_le_bytes());
        assert!(matches!(
            GaugeModule::parse(&bytes),
            Err(Error::InvalidPointer {
                what: "gauge header",
                ..
            })
        ));
    }

    #[test]
    fn rejects_unterminated_gauge_table() {
        for is_64 in [false, true] {
            let fixture = build(is_64, &specs(), false);
            let mut bytes = fixture.bytes.clone();
            let pointer_size = if is_64 { 8 } else { 4 };
            let first = fixture.image_base + u64::from(fixture.gauge_header_rvas[0]);
            let slot = fixture.terminator_offset;
            bytes[slot..slot + pointer_size].copy_from_slice(&first.to_le_bytes()[..pointer_size]);
            assert!(
                matches!(GaugeModule::parse(&bytes), Err(Error::UnterminatedTable)),
                "is_64 {is_64}"
            );
        }
    }

    #[test]
    fn rejects_unknown_module_version() {
        let fixture = build(false, &specs(), false);
        let mut bytes = fixture.bytes.clone();
        bytes[fixture.linkage_offset..fixture.linkage_offset + 4]
            .copy_from_slice(&0x99u32.to_le_bytes());
        assert!(matches!(
            GaugeModule::parse(&bytes),
            Err(Error::ModuleVersion(0x99))
        ));
    }

    #[test]
    fn rejects_truncated_gauge_dll() {
        let fixture = build(true, &specs(), true);
        for end in [0, 100, 0x200, 0x400, fixture.bytes.len() - 1] {
            assert!(
                GaugeModule::parse(&fixture.bytes[..end]).is_err(),
                "end {end}"
            );
        }
    }
}
