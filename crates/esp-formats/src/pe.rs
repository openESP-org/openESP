//! Minimal PE reader for inspecting gauge DLLs. Nothing here loads or
//! executes the image; it only reads headers, exports and resources from
//! the file bytes, with every read bounded by the section table.

use std::collections::HashSet;

#[cfg(test)]
pub(crate) mod fixture;

const MAX_SECTIONS: usize = 96;
const MAX_EXPORTS: u32 = 65_536;
const MAX_IMPORTS: usize = 1024;
const MAX_IMPORTED_FUNCTIONS: usize = 65_536;
const MAX_RESOURCE_ENTRIES: usize = 65_536;
const MAX_RESOURCE_DEPTH: usize = 8;
const MAX_STRING: usize = 1024;
const MAX_RELOCATIONS: usize = 1_048_576;
const MAX_TLS_CALLBACKS: usize = 1024;
const RT_BITMAP: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("not a PE file: {0}")]
    Invalid(&'static str),
    #[error(
        "truncated PE file: {what} at offset {offset} needs {needed} bytes, file has {available}"
    )]
    Truncated {
        what: &'static str,
        offset: usize,
        needed: usize,
        available: usize,
    },
    #[error("PE RVA {rva:#010x} ({len} bytes) is outside every section")]
    RvaOutOfRange { rva: u32, len: usize },
    #[error("PE {what} count {count} exceeds the limit of {limit}")]
    Count {
        what: &'static str,
        count: u64,
        limit: u64,
    },
    #[error("invalid PE string: {0}")]
    InvalidString(&'static str),
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Architecture {
    X86,
    X64,
    Other(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub raw_offset: u32,
    pub raw_size: u32,
    /// IMAGE_SCN_* flags: code, initialized data, read, write, execute.
    /// A loader maps page protections from these.
    pub characteristics: u32,
}

impl Section {
    pub fn is_executable(&self) -> bool {
        self.characteristics & 0x2000_0000 != 0
    }

    pub fn is_writable(&self) -> bool {
        self.characteristics & 0x8000_0000 != 0
    }

    pub fn is_readable(&self) -> bool {
        self.characteristics & 0x4000_0000 != 0
    }
}

impl Section {
    fn readable_size(&self) -> u32 {
        if self.virtual_size == 0 {
            self.raw_size
        } else {
            self.virtual_size.min(self.raw_size)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub name: Option<String>,
    pub ordinal: u32,
    pub rva: u32,
    pub forwarded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedFunction {
    pub name: Option<String>,
    pub ordinal: Option<u16>,
    pub hint: u16,
}

/// One imported DLL and the functions this image needs from it. For a
/// gauge module this is the host surface execution would have to provide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub dll: String,
    pub functions: Vec<ImportedFunction>,
    /// RVA of the import address table a loader writes resolved
    /// addresses into, one pointer per function in order.
    pub first_thunk_rva: u32,
}

/// One RT_BITMAP resource. The data is a DIB: a BITMAPINFOHEADER followed
/// by colour table and pixels, with no BITMAPFILEHEADER in front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitmapResource<'a> {
    pub id: Option<u32>,
    pub name: Option<String>,
    pub language: Option<u32>,
    pub data: &'a [u8],
}

impl BitmapResource<'_> {
    pub fn dib(
        &self,
    ) -> std::result::Result<crate::texture::bmp::Dib<'_>, crate::texture::bmp::Error> {
        crate::texture::bmp::Dib::parse(self.data)
    }
}

/// Base relocation type from a `.reloc` block entry. The loader that
/// eventually maps a gauge DLL at a different base has to apply the
/// kinds its architecture uses and reject the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocationKind {
    Absolute,
    High,
    Low,
    HighLow,
    HighAdj,
    MachineSpecific,
    Reserved,
    ThumbMov32,
    RiscvHi20,
    MipsJmpAddr,
    Dir64,
    High3Adj,
    Other(u8),
}

impl RelocationKind {
    fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Absolute,
            1 => Self::High,
            2 => Self::Low,
            3 => Self::HighLow,
            4 => Self::HighAdj,
            5 => Self::MachineSpecific,
            6 => Self::Reserved,
            7 => Self::ThumbMov32,
            8 => Self::RiscvHi20,
            9 => Self::MipsJmpAddr,
            10 => Self::Dir64,
            11 => Self::High3Adj,
            other => Self::Other(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relocation {
    /// RVA of the field the loader patches. Absolute entries are
    /// padding and patch nothing.
    pub rva: u32,
    pub kind: RelocationKind,
}

/// Thread local storage directory. Addresses are RVAs where they point
/// into this image; callback addresses stay as stored virtual
/// addresses so a loader can check them against its own mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsDirectory {
    pub raw_data: Option<(u32, u32)>,
    pub index_rva: Option<u32>,
    pub callbacks: Vec<u64>,
    pub zero_fill: u32,
    pub characteristics: u32,
}

pub struct Pe<'a> {
    data: &'a [u8],
    pub architecture: Architecture,
    pub image_base: u64,
    /// AddressOfEntryPoint RVA, zero when the image has none.
    pub entry_rva: u32,
    /// SizeOfImage: bytes a loader reserves for the mapped image.
    pub size_of_image: u32,
    pub sections: Vec<Section>,
    exports: Vec<Export>,
    imports: Vec<Import>,
    size_of_headers: u32,
    pointer_size: usize,
    resource_directory: Option<(u32, u32)>,
    relocation_directory: Option<(u32, u32)>,
    tls_directory: Option<(u32, u32)>,
}

fn truncated(what: &'static str, offset: usize, needed: usize, available: usize) -> Error {
    Error::Truncated {
        what,
        offset,
        needed,
        available,
    }
}

fn bytes_at<'a>(data: &'a [u8], what: &'static str, offset: usize, len: usize) -> Result<&'a [u8]> {
    let end = offset
        .checked_add(len)
        .ok_or_else(|| truncated(what, offset, len, data.len()))?;
    data.get(offset..end)
        .ok_or_else(|| truncated(what, offset, len, data.len()))
}

fn u16_at(data: &[u8], what: &'static str, offset: usize) -> Result<u16> {
    let bytes = bytes_at(data, what, offset, 2)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn u32_at(data: &[u8], what: &'static str, offset: usize) -> Result<u32> {
    let bytes = bytes_at(data, what, offset, 4)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn u64_at(data: &[u8], what: &'static str, offset: usize) -> Result<u64> {
    let bytes = bytes_at(data, what, offset, 8)?;
    Ok(u64::from_le_bytes(bytes.try_into().expect("8 bytes")))
}

impl<'a> Pe<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if bytes_at(data, "DOS header", 0, 64)?[..2] != *b"MZ" {
            return Err(Error::Invalid("missing MZ signature"));
        }
        let pe_offset = u32_at(data, "DOS header", 0x3c)? as usize;
        if bytes_at(data, "PE signature", pe_offset, 4)? != b"PE\0\0" {
            return Err(Error::Invalid("missing PE signature"));
        }
        let coff = pe_offset + 4;
        let machine = u16_at(data, "COFF header", coff)?;
        let section_count = u16_at(data, "COFF header", coff + 2)? as usize;
        if section_count > MAX_SECTIONS {
            return Err(Error::Count {
                what: "section",
                count: section_count as u64,
                limit: MAX_SECTIONS as u64,
            });
        }
        let optional_size = u16_at(data, "COFF header", coff + 16)? as usize;
        let optional = coff + 20;
        let magic = u16_at(data, "optional header", optional)?;
        let (is_64, directories_offset) = match magic {
            0x10b => (false, 96usize),
            0x20b => (true, 112usize),
            _ => return Err(Error::Invalid("unknown optional header magic")),
        };
        let architecture = match machine {
            0x014c => Architecture::X86,
            0x8664 => Architecture::X64,
            other => Architecture::Other(other),
        };
        if matches!(architecture, Architecture::X86) && is_64
            || matches!(architecture, Architecture::X64) && !is_64
        {
            return Err(Error::Invalid("machine type does not match PE format"));
        }
        if optional_size < directories_offset {
            return Err(Error::Invalid("optional header is too small"));
        }
        bytes_at(data, "optional header", optional, optional_size)?;
        let image_base = if is_64 {
            u64_at(data, "optional header", optional + 24)?
        } else {
            u64::from(u32_at(data, "optional header", optional + 28)?)
        };
        let entry_rva = u32_at(data, "optional header", optional + 16)?;
        let size_of_image = u32_at(data, "optional header", optional + 56)?;
        let size_of_headers = u32_at(data, "optional header", optional + 60)?;
        let directory_count = u32_at(data, "optional header", optional + directories_offset - 4)?;
        let directory = |index: u32| -> Result<Option<(u32, u32)>> {
            if index >= directory_count {
                return Ok(None);
            }
            let offset = directories_offset + index as usize * 8;
            if offset + 8 > optional_size {
                return Ok(None);
            }
            let rva = u32_at(data, "data directory", optional + offset)?;
            let size = u32_at(data, "data directory", optional + offset + 4)?;
            Ok((rva != 0).then_some((rva, size)))
        };
        let export_directory = directory(0)?;
        let import_directory = directory(1)?;
        let resource_directory = directory(2)?;
        let relocation_directory = directory(5)?;
        let tls_directory = directory(9)?;

        let section_table = optional + optional_size;
        let mut sections = Vec::with_capacity(section_count);
        for index in 0..section_count {
            let offset = section_table + index * 40;
            let raw = bytes_at(data, "section header", offset, 40)?;
            let name_bytes = &raw[..8];
            let name_end = name_bytes.iter().position(|&b| b == 0).unwrap_or(8);
            let section = Section {
                name: String::from_utf8_lossy(&name_bytes[..name_end]).into_owned(),
                virtual_size: u32::from_le_bytes(raw[8..12].try_into().expect("4 bytes")),
                virtual_address: u32::from_le_bytes(raw[12..16].try_into().expect("4 bytes")),
                raw_size: u32::from_le_bytes(raw[16..20].try_into().expect("4 bytes")),
                raw_offset: u32::from_le_bytes(raw[20..24].try_into().expect("4 bytes")),
                characteristics: u32::from_le_bytes(raw[36..40].try_into().expect("4 bytes")),
            };
            if section.raw_size > 0 {
                bytes_at(
                    data,
                    "section data",
                    section.raw_offset as usize,
                    section.raw_size as usize,
                )?;
            }
            sections.push(section);
        }

        let mut pe = Self {
            data,
            architecture,
            image_base,
            entry_rva,
            size_of_image,
            sections,
            exports: Vec::new(),
            imports: Vec::new(),
            size_of_headers,
            pointer_size: if is_64 { 8 } else { 4 },
            resource_directory,
            relocation_directory,
            tls_directory,
        };
        if let Some((rva, size)) = export_directory {
            pe.exports = pe.parse_exports(rva, size)?;
        }
        if let Some((rva, size)) = import_directory {
            pe.imports = pe.parse_imports(rva, size)?;
        }
        Ok(pe)
    }

    pub fn is_64_bit(&self) -> bool {
        self.pointer_size == 8
    }

    pub fn pointer_size(&self) -> usize {
        self.pointer_size
    }

    pub fn exports(&self) -> &[Export] {
        &self.exports
    }

    pub fn imports(&self) -> &[Import] {
        &self.imports
    }

    /// Base relocations from the `.reloc` directory, in file order,
    /// including Absolute padding entries. Empty when the image has
    /// no relocation directory, which also means it can only load at
    /// its preferred base.
    pub fn has_relocation_directory(&self) -> bool {
        self.relocation_directory.is_some()
    }

    pub fn relocations(&self) -> Result<Vec<Relocation>> {
        let Some((base_rva, size)) = self.relocation_directory else {
            return Ok(Vec::new());
        };
        let data = self.read_rva(base_rva, size as usize)?;
        let mut relocations = Vec::new();
        let mut offset = 0usize;
        while offset < data.len() {
            if data[offset..].iter().all(|byte| *byte == 0) {
                break;
            }
            let header = bytes_at(data, "relocation block", offset, 8)?;
            let block_rva = u32::from_le_bytes(header[..4].try_into().expect("4 bytes"));
            let block_size = u32::from_le_bytes(header[4..8].try_into().expect("4 bytes")) as usize;
            if block_size < 8 || !block_size.is_multiple_of(2) || offset + block_size > data.len() {
                return Err(Error::Invalid("relocation block size is out of range"));
            }
            let entries = (block_size - 8) / 2;
            if relocations.len() + entries > MAX_RELOCATIONS {
                return Err(Error::Count {
                    what: "relocation",
                    count: (relocations.len() + entries) as u64,
                    limit: MAX_RELOCATIONS as u64,
                });
            }
            for index in 0..entries {
                let at = offset + 8 + index * 2;
                let entry = u16::from_le_bytes(data[at..at + 2].try_into().expect("2 bytes"));
                let rva = block_rva
                    .checked_add(u32::from(entry & 0x0fff))
                    .ok_or(Error::Invalid("relocation rva overflows"))?;
                relocations.push(Relocation {
                    rva,
                    kind: RelocationKind::from_code((entry >> 12) as u8),
                });
            }
            offset += block_size;
        }
        Ok(relocations)
    }

    /// TLS directory, or None when the image has none. Callback
    /// addresses are validated to point into a section, since a
    /// loader would call them before any gauge code runs.
    pub fn tls(&self) -> Result<Option<TlsDirectory>> {
        let Some((rva, size)) = self.tls_directory else {
            return Ok(None);
        };
        let directory_size = if self.pointer_size == 8 { 40 } else { 24 };
        if (size as usize) < directory_size {
            return Err(Error::Invalid("tls directory is too small"));
        }
        let data = self.read_rva(rva, directory_size)?;
        let pointer = |index: usize| -> u64 {
            let at = index * self.pointer_size;
            if self.pointer_size == 8 {
                u64::from_le_bytes(data[at..at + 8].try_into().expect("8 bytes"))
            } else {
                u64::from(u32::from_le_bytes(
                    data[at..at + 4].try_into().expect("4 bytes"),
                ))
            }
        };
        let tail = 4 * self.pointer_size;
        let zero_fill = u32::from_le_bytes(data[tail..tail + 4].try_into().expect("4 bytes"));
        let characteristics =
            u32::from_le_bytes(data[tail + 4..tail + 8].try_into().expect("4 bytes"));
        let raw_data = match (pointer(0), pointer(1)) {
            (0, 0) => None,
            (start, end) => {
                let start = self
                    .va_to_rva(start)
                    .ok_or(Error::Invalid("tls raw data start is outside the image"))?;
                let end = self
                    .va_to_rva(end)
                    .ok_or(Error::Invalid("tls raw data end is outside the image"))?;
                if end < start {
                    return Err(Error::Invalid("tls raw data range is reversed"));
                }
                Some((start, end))
            }
        };
        let index_rva = match pointer(2) {
            0 => None,
            value => Some(
                self.va_to_rva(value)
                    .ok_or(Error::Invalid("tls index is outside the image"))?,
            ),
        };
        let mut callbacks = Vec::new();
        if pointer(3) != 0 {
            let table = self
                .va_to_rva(pointer(3))
                .ok_or(Error::Invalid("tls callback table is outside the image"))?;
            for index in 0..=MAX_TLS_CALLBACKS {
                if index == MAX_TLS_CALLBACKS {
                    return Err(Error::Count {
                        what: "tls callback",
                        count: index as u64 + 1,
                        limit: MAX_TLS_CALLBACKS as u64,
                    });
                }
                let at = table
                    .checked_add((index * self.pointer_size) as u32)
                    .ok_or(Error::Invalid("tls callback table overflows"))?;
                let callback = self.pointer_rva(at)?;
                if callback == 0 {
                    break;
                }
                let valid = self
                    .va_to_rva(callback)
                    .is_some_and(|rva| self.section_contains(rva, 1));
                if !valid {
                    return Err(Error::Invalid("tls callback is outside the image"));
                }
                callbacks.push(callback);
            }
        }
        Ok(Some(TlsDirectory {
            raw_data,
            index_rva,
            callbacks,
            zero_fill,
            characteristics,
        }))
    }

    pub fn export(&self, name: &str) -> Option<&Export> {
        self.exports
            .iter()
            .find(|export| export.name.as_deref() == Some(name))
    }

    /// Convert a stored virtual address to an RVA. Pointer fields in the
    /// file image are based on the preferred image base, whether or not
    /// relocations were ever applied to this copy.
    pub fn va_to_rva(&self, va: u64) -> Option<u32> {
        va.checked_sub(self.image_base)
            .and_then(|rva| u32::try_from(rva).ok())
    }

    pub fn section_contains(&self, rva: u32, len: usize) -> bool {
        self.sections.iter().any(|section| {
            let start = u64::from(section.virtual_address);
            let end = start + u64::from(section.readable_size());
            u64::from(rva) >= start && u64::from(rva) + len as u64 <= end
        })
    }

    pub fn read_rva(&self, rva: u32, len: usize) -> Result<&'a [u8]> {
        if len == 0 {
            return Ok(&[]);
        }
        let offset = self.rva_offset(rva, len)?;
        self.data
            .get(offset..offset + len)
            .ok_or(Error::RvaOutOfRange { rva, len })
    }

    fn rva_offset(&self, rva: u32, len: usize) -> Result<usize> {
        let start = u64::from(rva);
        let end = start + len as u64;
        if end <= u64::from(self.size_of_headers) && end <= self.data.len() as u64 {
            return Ok(rva as usize);
        }
        for section in &self.sections {
            let section_start = u64::from(section.virtual_address);
            let section_end = section_start + u64::from(section.readable_size());
            if start >= section_start && end <= section_end {
                return Ok(section.raw_offset as usize + (rva - section.virtual_address) as usize);
            }
        }
        Err(Error::RvaOutOfRange { rva, len })
    }

    fn slice_from_rva(&self, rva: u32) -> Result<&'a [u8]> {
        let start = u64::from(rva);
        if start < u64::from(self.size_of_headers) && start < self.data.len() as u64 {
            let end = u64::from(self.size_of_headers).min(self.data.len() as u64);
            return Ok(&self.data[rva as usize..end as usize]);
        }
        for section in &self.sections {
            let section_start = u64::from(section.virtual_address);
            let section_end = section_start + u64::from(section.readable_size());
            if start >= section_start && start < section_end {
                let offset = section.raw_offset as usize + (rva - section.virtual_address) as usize;
                let len = (section_end - start) as usize;
                return self
                    .data
                    .get(offset..offset + len)
                    .ok_or(Error::RvaOutOfRange { rva, len });
            }
        }
        Err(Error::RvaOutOfRange { rva, len: 1 })
    }

    pub fn u32_rva(&self, rva: u32) -> Result<u32> {
        let bytes = self.read_rva(rva, 4)?;
        Ok(u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
    }

    /// Read a pointer-sized value stored at `rva`.
    pub fn pointer_rva(&self, rva: u32) -> Result<u64> {
        let bytes = self.read_rva(rva, self.pointer_size)?;
        Ok(if self.pointer_size == 8 {
            u64::from_le_bytes(bytes.try_into().expect("8 bytes"))
        } else {
            u64::from(u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
        })
    }

    /// Read a NUL-terminated printable ASCII string at `rva`, bounded by
    /// the containing section and a fixed length limit.
    pub fn c_string_rva(&self, rva: u32) -> Result<String> {
        let bytes = self.slice_from_rva(rva)?;
        let end = bytes
            .iter()
            .take(MAX_STRING + 1)
            .position(|&byte| byte == 0)
            .ok_or(Error::InvalidString("unterminated or overlong string"))?;
        let text = &bytes[..end];
        if !text.iter().all(|byte| (0x20..=0x7e).contains(byte)) {
            return Err(Error::InvalidString("non-printable string"));
        }
        Ok(String::from_utf8_lossy(text).into_owned())
    }

    fn parse_exports(&self, rva: u32, size: u32) -> Result<Vec<Export>> {
        if size < 40 {
            return Err(Error::Invalid("export directory is too small"));
        }
        let directory = self.read_rva(rva, 40)?;
        let field = |offset: usize| {
            u32::from_le_bytes(directory[offset..offset + 4].try_into().expect("4 bytes"))
        };
        let base = field(16);
        let function_count = field(20);
        let name_count = field(24);
        let functions_rva = field(28);
        let names_rva = field(32);
        let ordinals_rva = field(36);
        for (what, count) in [
            ("export function", function_count),
            ("export name", name_count),
        ] {
            if count > MAX_EXPORTS {
                return Err(Error::Count {
                    what,
                    count: u64::from(count),
                    limit: u64::from(MAX_EXPORTS),
                });
            }
        }
        if name_count > function_count {
            return Err(Error::Invalid("more export names than functions"));
        }
        let functions = self.read_rva(functions_rva, function_count as usize * 4)?;
        let names = self.read_rva(names_rva, name_count as usize * 4)?;
        let ordinals = self.read_rva(ordinals_rva, name_count as usize * 2)?;
        let mut exports: Vec<Export> = (0..function_count)
            .map(|index| {
                let offset = index as usize * 4;
                let function_rva =
                    u32::from_le_bytes(functions[offset..offset + 4].try_into().expect("4 bytes"));
                Export {
                    name: None,
                    ordinal: base.wrapping_add(index),
                    rva: function_rva,
                    forwarded: function_rva >= rva
                        && u64::from(function_rva) < u64::from(rva) + u64::from(size),
                }
            })
            .collect();
        for index in 0..name_count as usize {
            let name_rva =
                u32::from_le_bytes(names[index * 4..index * 4 + 4].try_into().expect("4 bytes"));
            let ordinal = u16::from_le_bytes(
                ordinals[index * 2..index * 2 + 2]
                    .try_into()
                    .expect("2 bytes"),
            ) as usize;
            let export = exports
                .get_mut(ordinal)
                .ok_or(Error::Invalid("export name ordinal out of range"))?;
            if export.name.is_some() {
                return Err(Error::Invalid("duplicate export name"));
            }
            let name = self.c_string_rva(name_rva)?;
            if name.is_empty() {
                return Err(Error::InvalidString("empty export name"));
            }
            export.name = Some(name);
        }
        Ok(exports)
    }

    fn parse_imports(&self, rva: u32, size: u32) -> Result<Vec<Import>> {
        let descriptors = (size as usize) / 20;
        if descriptors > MAX_IMPORTS + 1 {
            return Err(Error::Count {
                what: "import",
                count: descriptors as u64,
                limit: MAX_IMPORTS as u64,
            });
        }
        let ordinal_flag = 1u64 << (self.pointer_size * 8 - 1);
        let mut imports = Vec::new();
        for index in 0..descriptors {
            let offset = rva
                .checked_add((index * 20) as u32)
                .ok_or(Error::Invalid("import directory overflows"))?;
            let raw = self.read_rva(offset, 20)?;
            let field =
                |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().expect("4 bytes"));
            let (lookup, name_rva, first_thunk) = (field(0), field(12), field(16));
            if lookup == 0 && name_rva == 0 && first_thunk == 0 {
                return Ok(imports);
            }
            if imports.len() >= MAX_IMPORTS {
                return Err(Error::Count {
                    what: "import",
                    count: imports.len() as u64 + 1,
                    limit: MAX_IMPORTS as u64,
                });
            }
            let dll = self.c_string_rva(name_rva)?;
            if dll.is_empty() {
                return Err(Error::InvalidString("empty import dll name"));
            }
            let thunks = if lookup != 0 { lookup } else { first_thunk };
            let mut functions = Vec::new();
            if thunks != 0 {
                for entry in 0..=MAX_IMPORTED_FUNCTIONS {
                    if entry == MAX_IMPORTED_FUNCTIONS {
                        return Err(Error::Count {
                            what: "imported function",
                            count: entry as u64 + 1,
                            limit: MAX_IMPORTED_FUNCTIONS as u64,
                        });
                    }
                    let at = thunks
                        .checked_add((entry * self.pointer_size) as u32)
                        .ok_or(Error::Invalid("import thunk table overflows"))?;
                    let value = self.pointer_rva(at)?;
                    if value == 0 {
                        break;
                    }
                    if value & ordinal_flag != 0 {
                        functions.push(ImportedFunction {
                            name: None,
                            ordinal: Some(value as u16),
                            hint: 0,
                        });
                    } else {
                        let hint_name = u32::try_from(value)
                            .map_err(|_| Error::Invalid("import hint/name rva overflows"))?;
                        let hint_bytes = self.read_rva(hint_name, 2)?;
                        let hint = u16::from_le_bytes(hint_bytes.try_into().expect("2 bytes"));
                        let name = self.c_string_rva(
                            hint_name
                                .checked_add(2)
                                .ok_or(Error::Invalid("import name overflows"))?,
                        )?;
                        if name.is_empty() {
                            return Err(Error::InvalidString("empty imported function name"));
                        }
                        functions.push(ImportedFunction {
                            name: Some(name),
                            ordinal: None,
                            hint,
                        });
                    }
                }
            }
            imports.push(Import {
                dll,
                functions,
                first_thunk_rva: first_thunk,
            });
        }
        Err(Error::Invalid("import directory has no null descriptor"))
    }

    pub fn bitmap_resources(&self) -> Result<Vec<BitmapResource<'a>>> {
        let Some((base_rva, _size)) = self.resource_directory else {
            return Ok(Vec::new());
        };
        #[derive(Clone)]
        enum Id {
            Number(u32),
            Name(String),
        }
        let mut bitmaps = Vec::new();
        let mut visited = HashSet::new();
        let mut entries_seen = 0usize;
        let mut stack: Vec<(u32, Vec<Id>)> = vec![(0, Vec::new())];
        while let Some((directory_offset, path)) = stack.pop() {
            if path.len() > MAX_RESOURCE_DEPTH {
                return Err(Error::Invalid("resource directory is nested too deeply"));
            }
            if !visited.insert(directory_offset) {
                return Err(Error::Invalid("resource directory contains a cycle"));
            }
            let directory_rva = base_rva
                .checked_add(directory_offset)
                .ok_or(Error::Invalid("resource directory offset overflow"))?;
            let header = self.read_rva(directory_rva, 16)?;
            let named = u16::from_le_bytes(header[12..14].try_into().expect("2 bytes")) as usize;
            let ids = u16::from_le_bytes(header[14..16].try_into().expect("2 bytes")) as usize;
            let count = named + ids;
            entries_seen += count;
            if entries_seen > MAX_RESOURCE_ENTRIES {
                return Err(Error::Count {
                    what: "resource entry",
                    count: entries_seen as u64,
                    limit: MAX_RESOURCE_ENTRIES as u64,
                });
            }
            let entries_rva = directory_rva
                .checked_add(16)
                .ok_or(Error::Invalid("resource directory offset overflow"))?;
            let entries = self.read_rva(entries_rva, count * 8)?;
            for index in 0..count {
                let entry = &entries[index * 8..index * 8 + 8];
                let name_field = u32::from_le_bytes(entry[..4].try_into().expect("4 bytes"));
                let target_field = u32::from_le_bytes(entry[4..].try_into().expect("4 bytes"));
                let id = if name_field & 0x8000_0000 != 0 {
                    Id::Name(self.resource_name(base_rva, name_field & 0x7fff_ffff)?)
                } else {
                    Id::Number(name_field & 0xffff)
                };
                if path.is_empty() && !matches!(id, Id::Number(RT_BITMAP)) {
                    continue;
                }
                let mut child_path = path.clone();
                child_path.push(id);
                if target_field & 0x8000_0000 != 0 {
                    stack.push((target_field & 0x7fff_ffff, child_path));
                    continue;
                }
                let data_entry_rva = base_rva
                    .checked_add(target_field)
                    .ok_or(Error::Invalid("resource data entry offset overflow"))?;
                let data_entry = self.read_rva(data_entry_rva, 16)?;
                let data_rva = u32::from_le_bytes(data_entry[..4].try_into().expect("4 bytes"));
                let data_size =
                    u32::from_le_bytes(data_entry[4..8].try_into().expect("4 bytes")) as usize;
                let (mut id, mut name, mut language) = (None, None, None);
                if let Some(second) = child_path.get(1) {
                    match second {
                        Id::Number(number) => id = Some(*number),
                        Id::Name(text) => name = Some(text.clone()),
                    }
                }
                if let Some(Id::Number(number)) = child_path.get(2) {
                    language = Some(*number);
                }
                bitmaps.push(BitmapResource {
                    id,
                    name,
                    language,
                    data: self.read_rva(data_rva, data_size)?,
                });
            }
        }
        bitmaps.sort_by_key(|bitmap| (bitmap.id.unwrap_or(u32::MAX), bitmap.language));
        Ok(bitmaps)
    }

    fn resource_name(&self, base_rva: u32, offset: u32) -> Result<String> {
        let rva = base_rva
            .checked_add(offset)
            .ok_or(Error::Invalid("resource name offset overflow"))?;
        let length = {
            let bytes = self.read_rva(rva, 2)?;
            u16::from_le_bytes(bytes.try_into().expect("2 bytes")) as usize
        };
        if length > MAX_STRING {
            return Err(Error::Count {
                what: "resource name length",
                count: length as u64,
                limit: MAX_STRING as u64,
            });
        }
        let bytes = self.read_rva(rva + 2, length * 2)?;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16(&units).map_err(|_| Error::InvalidString("invalid UTF-16 name"))
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{GaugeSpec, build};
    use super::*;

    #[test]
    fn parses_pe32_exports_and_bitmaps() {
        let fixture = build(false, &[GaugeSpec::new("Attitude")], true);
        let pe = Pe::parse(&fixture.bytes).unwrap();
        assert_eq!(pe.architecture, Architecture::X86);
        assert!(!pe.is_64_bit());
        assert_eq!(pe.image_base, fixture.image_base);
        assert_eq!(
            pe.sections
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            [".text", ".rdata", ".rsrc"]
        );
        let linkage = pe.export("Linkage").unwrap();
        assert_eq!(linkage.rva, fixture.linkage_rva);
        assert!(!linkage.forwarded);
        assert_eq!(
            pe.export("ImportTable").unwrap().rva,
            fixture.import_table_rva
        );
        assert!(pe.export("Missing").is_none());
        let bitmaps = pe.bitmap_resources().unwrap();
        assert_eq!(bitmaps.len(), 3);
        assert_eq!(bitmaps[0].id, Some(101));
        assert_eq!(bitmaps[0].language, Some(0x409));
        assert_eq!(bitmaps[0].data, fixture.bitmap_data.as_slice());
        assert_eq!(bitmaps[1].id, Some(102));
        assert_eq!(bitmaps[2].name.as_deref(), Some("BACKGROUND"));
    }

    #[test]
    fn parses_pe32_plus_exports_and_bitmaps() {
        let fixture = build(true, &[GaugeSpec::new("Attitude")], true);
        let pe = Pe::parse(&fixture.bytes).unwrap();
        assert_eq!(pe.architecture, Architecture::X64);
        assert!(pe.is_64_bit());
        assert_eq!(pe.pointer_size(), 8);
        assert_eq!(pe.export("Linkage").unwrap().rva, fixture.linkage_rva);
        assert_eq!(pe.bitmap_resources().unwrap().len(), 3);
    }

    #[test]
    fn rejects_truncated_and_non_pe_files() {
        let fixture = build(false, &[GaugeSpec::new("Attitude")], true);
        for end in [0, 2, 63, 64, 0x80, 0x90, 0x100, 0x1ff] {
            assert!(Pe::parse(&fixture.bytes[..end]).is_err(), "end {end}");
        }
        assert!(Pe::parse(b"not a pe file at all, just some text padding......").is_err());
        let mut bad_magic = fixture.bytes.clone();
        bad_magic[0] = b'X';
        assert!(Pe::parse(&bad_magic).is_err());
        let mut bad_signature = fixture.bytes.clone();
        bad_signature[fixture.pe_offset] = b'X';
        assert!(Pe::parse(&bad_signature).is_err());
    }

    #[test]
    fn rejects_huge_export_counts() {
        let fixture = build(false, &[GaugeSpec::new("Attitude")], false);
        let mut bytes = fixture.bytes.clone();
        let count_offset = fixture.export_directory_offset + 20;
        bytes[count_offset..count_offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            Pe::parse(&bytes),
            Err(Error::Count {
                what: "export function",
                ..
            })
        ));
        let mut bytes = fixture.bytes.clone();
        let names_offset = fixture.export_directory_offset + 24;
        bytes[names_offset..names_offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Pe::parse(&bytes).is_err());
    }

    #[test]
    fn rejects_export_tables_outside_sections() {
        let fixture = build(false, &[GaugeSpec::new("Attitude")], false);
        let mut bytes = fixture.bytes.clone();
        let names_offset = fixture.export_directory_offset + 32;
        bytes[names_offset..names_offset + 4].copy_from_slice(&0x7fff_0000u32.to_le_bytes());
        assert!(matches!(
            Pe::parse(&bytes),
            Err(Error::RvaOutOfRange { .. })
        ));
    }

    #[test]
    fn rejects_resource_directory_cycle() {
        let fixture = build(false, &[GaugeSpec::new("Attitude")], true);
        let mut bytes = fixture.bytes.clone();
        // Point the RT_BITMAP subdirectory back at the root directory.
        let entry_offset = fixture.resource_directory_offset + 28;
        bytes[entry_offset..entry_offset + 4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        let pe = Pe::parse(&bytes).unwrap();
        assert!(pe.bitmap_resources().is_err());
    }

    #[test]
    fn parses_relocations_and_tls_for_both_pointer_sizes() {
        for is_64 in [false, true] {
            let fixture = build(is_64, &[GaugeSpec::new("Attitude")], false);
            let pe = Pe::parse(&fixture.bytes).unwrap();
            let relocations = pe.relocations().unwrap();
            assert_eq!(relocations.len(), 4, "is_64 {is_64}");
            assert_eq!(relocations[0].rva, 0x2010);
            assert_eq!(
                relocations[0].kind,
                if is_64 {
                    RelocationKind::Dir64
                } else {
                    RelocationKind::HighLow
                }
            );
            assert_eq!(relocations[1].kind, RelocationKind::High);
            assert_eq!(relocations[2].kind, RelocationKind::Absolute);
            assert_eq!(
                relocations[3],
                Relocation {
                    rva: 0x1004,
                    kind: RelocationKind::Low
                }
            );
            let tls = pe.tls().unwrap().expect("tls directory");
            let (start, end) = tls.raw_data.expect("tls raw data");
            assert_eq!(end - start, 16);
            assert!(tls.index_rva.is_some());
            assert_eq!(
                tls.callbacks,
                [fixture.image_base + 0x1010, fixture.image_base + 0x1020]
            );
            assert_eq!(tls.zero_fill, 8);
            assert_eq!(tls.characteristics, 0x0030_0000);
        }
    }

    #[test]
    fn rejects_corrupt_relocation_block_and_tls_callback() {
        let fixture = build(false, &[GaugeSpec::new("Attitude")], false);
        let mut bytes = fixture.bytes.clone();
        let size = fixture.relocation_directory_offset + 4;
        bytes[size..size + 4].copy_from_slice(&0xffffu32.to_le_bytes());
        let pe = Pe::parse(&bytes).unwrap();
        assert!(pe.relocations().is_err());
        // Point the callback table outside the image.
        let mut bytes = fixture.bytes.clone();
        let table = fixture.tls_directory_offset + 12;
        bytes[table..table + 4].copy_from_slice(&0x7fff_0000u32.to_le_bytes());
        let pe = Pe::parse(&bytes).unwrap();
        assert!(pe.tls().is_err());
        // Zeroing both directories reads as no relocations and no TLS,
        // not as an error: a fixed-base image is still inspectable.
        let mut bytes = fixture.bytes.clone();
        let directories = fixture.pe_offset + 4 + 20 + 96;
        bytes[directories + 40..directories + 48].fill(0);
        bytes[directories + 72..directories + 80].fill(0);
        let pe = Pe::parse(&bytes).unwrap();
        assert!(pe.relocations().unwrap().is_empty());
        assert!(pe.tls().unwrap().is_none());
    }

    #[test]
    fn converts_virtual_addresses_to_rvas() {
        let fixture = build(true, &[GaugeSpec::new("Attitude")], false);
        let pe = Pe::parse(&fixture.bytes).unwrap();
        assert_eq!(
            pe.va_to_rva(fixture.image_base + u64::from(fixture.linkage_rva)),
            Some(fixture.linkage_rva)
        );
        assert_eq!(pe.va_to_rva(0), None);
        assert_eq!(pe.va_to_rva(fixture.image_base - 1), None);
        assert!(pe.section_contains(fixture.linkage_rva, 8));
        assert!(!pe.section_contains(0x7fff_0000, 8));
    }
}
