//! Hand-assembled synthetic gauge DLL for panel tests: one .text and one
//! .rdata section, a Linkage export, and the named gauges.

const TEXT_VA: u32 = 0x1000;
const RDATA_VA: u32 = 0x2000;
const RSRC_VA: u32 = 0x3000;
const RDATA_RAW: usize = 0x400;

struct Builder {
    bytes: Vec<u8>,
    va: u32,
}

impl Builder {
    fn alloc(&mut self, size: usize, align: usize) -> (u32, usize) {
        while !self.bytes.len().is_multiple_of(align) {
            self.bytes.push(0);
        }
        let offset = self.bytes.len();
        self.bytes.resize(offset + size, 0);
        (self.va + offset as u32, offset)
    }

    fn put_u16(&mut self, offset: usize, value: u16) {
        self.bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_ptr(&mut self, offset: usize, value: u64, is_64: bool) {
        if is_64 {
            self.bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        } else {
            self.put_u32(offset, value as u32);
        }
    }

    fn c_string(&mut self, text: &str) -> u32 {
        let (rva, offset) = self.alloc(text.len() + 1, 1);
        self.bytes[offset..offset + text.len()].copy_from_slice(text.as_bytes());
        rva
    }
}

/// A 2x2 24-bit DIB, red/green over blue/white, as an RT_BITMAP resource
/// would store it.
pub(crate) fn background_dib() -> Vec<u8> {
    let mut bytes = vec![0u8; 40];
    bytes[..4].copy_from_slice(&40u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&2i32.to_le_bytes());
    bytes[8..12].copy_from_slice(&2i32.to_le_bytes());
    bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
    bytes[14..16].copy_from_slice(&24u16.to_le_bytes());
    bytes[20..24].copy_from_slice(&16u32.to_le_bytes());
    // Bottom row first, BGR with row padding.
    bytes.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
    bytes.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
    bytes
}

pub(crate) fn build(is_64: bool, gauge_names: &[&str]) -> Vec<u8> {
    build_with_bitmaps(is_64, gauge_names, &[])
}

pub(crate) fn build_with_bitmaps(is_64: bool, gauge_names: &[&str], bitmaps: &[&[u8]]) -> Vec<u8> {
    let pointer_size = if is_64 { 8 } else { 4 };
    let image_base: u64 = if is_64 { 0x1_8000_0000 } else { 0x1000_0000 };
    let va = |rva: u32| image_base + u64::from(rva);
    let mut rdata = Builder {
        bytes: Vec::new(),
        va: RDATA_VA,
    };
    let dll_name = rdata.c_string("example.gau");
    let linkage_name = rdata.c_string("Linkage");
    let (name_off, elements_off, size_x_off, mouse_off, callback_off, header_size) = if is_64 {
        (8, 16, 84, 128, 136, 184)
    } else {
        (4, 8, 44, 88, 92, 124)
    };
    let mut headers = Vec::new();
    for name in gauge_names {
        let name_rva = rdata.c_string(name);
        let (elements_rva, _) = rdata.alloc(2 * pointer_size, pointer_size);
        let (mouse_rva, _) = rdata.alloc(64, pointer_size);
        let (header_rva, header) = rdata.alloc(header_size, pointer_size);
        rdata.put_u32(header, 700);
        rdata.put_ptr(header + name_off, va(name_rva), is_64);
        rdata.put_ptr(header + elements_off, va(elements_rva), is_64);
        rdata.put_u32(header + size_x_off, 80);
        rdata.put_ptr(header + mouse_off, va(mouse_rva), is_64);
        rdata.put_ptr(header + callback_off, va(TEXT_VA + 0x10), is_64);
        headers.push(header_rva);
    }
    let (export_directory_rva, export_directory) = rdata.alloc(40, 4);
    let (functions_rva, functions) = rdata.alloc(4, 4);
    let (names_rva, names) = rdata.alloc(4, 4);
    let (ordinals_rva, ordinals) = rdata.alloc(2, 2);
    rdata.put_u32(export_directory + 12, dll_name);
    rdata.put_u32(export_directory + 16, 1);
    rdata.put_u32(export_directory + 20, 1);
    rdata.put_u32(export_directory + 24, 1);
    rdata.put_u32(export_directory + 28, functions_rva);
    rdata.put_u32(export_directory + 32, names_rva);
    rdata.put_u32(export_directory + 36, ordinals_rva);
    rdata.put_u32(names, linkage_name);
    rdata.put_u16(ordinals, 0);
    let export_size = ordinals_rva + 2 - export_directory_rva;

    let (init_off, deinit_off, fs9link_off, gauges_off) = if is_64 {
        (8, 16, 32, 40)
    } else {
        (4, 8, 20, 24)
    };
    let (linkage_rva, linkage) = rdata.alloc(
        gauges_off + (headers.len() + 1) * pointer_size,
        pointer_size,
    );
    rdata.put_u32(linkage, 0x13);
    rdata.put_ptr(linkage + init_off, va(TEXT_VA), is_64);
    rdata.put_ptr(linkage + deinit_off, va(TEXT_VA + 0x10), is_64);
    rdata.put_u32(linkage + fs9link_off, 0);
    for (index, header_rva) in headers.iter().enumerate() {
        rdata.put_ptr(
            linkage + gauges_off + index * pointer_size,
            va(*header_rva),
            is_64,
        );
    }
    rdata.put_u32(functions, linkage_rva);

    let mut rsrc = Builder {
        bytes: Vec::new(),
        va: RSRC_VA,
    };
    if !bitmaps.is_empty() {
        let (_, root) = rsrc.alloc(16 + 8, 4);
        let (_, name_dir) = rsrc.alloc(16 + bitmaps.len() * 8, 4);
        let mut language_dirs = Vec::new();
        let mut data_entries = Vec::new();
        let mut data_rvas = Vec::new();
        for bitmap in bitmaps {
            language_dirs.push(rsrc.alloc(16 + 8, 4).1);
            data_entries.push(rsrc.alloc(16, 4).1);
            let (rva, offset) = rsrc.alloc(bitmap.len(), 4);
            rsrc.bytes[offset..offset + bitmap.len()].copy_from_slice(bitmap);
            data_rvas.push(rva);
        }
        rsrc.put_u16(root + 14, 1);
        rsrc.put_u32(root + 16, 2);
        rsrc.put_u32(root + 20, 0x8000_0000 | name_dir as u32);
        rsrc.put_u16(name_dir + 14, bitmaps.len() as u16);
        for (index, bitmap) in bitmaps.iter().enumerate() {
            let entry = name_dir + 16 + index * 8;
            rsrc.put_u32(entry, 101 + index as u32);
            rsrc.put_u32(entry + 4, 0x8000_0000 | language_dirs[index] as u32);
            let language = language_dirs[index];
            rsrc.put_u16(language + 14, 1);
            rsrc.put_u32(language + 16, 0x409);
            rsrc.put_u32(language + 20, data_entries[index] as u32);
            rsrc.put_u32(data_entries[index], data_rvas[index]);
            rsrc.put_u32(data_entries[index] + 4, bitmap.len() as u32);
        }
    }

    let rdata_raw_size = rdata.bytes.len().div_ceil(0x200) * 0x200;
    let rsrc_raw = RDATA_RAW + rdata_raw_size;
    let rsrc_raw_size = rsrc.bytes.len().div_ceil(0x200) * 0x200;
    let mut bytes = vec![0u8; rsrc_raw + rsrc_raw_size];
    bytes[..2].copy_from_slice(b"MZ");
    let pe_offset = 0x80usize;
    bytes[0x3c..0x40].copy_from_slice(&(pe_offset as u32).to_le_bytes());
    bytes[pe_offset..pe_offset + 4].copy_from_slice(b"PE\0\0");
    let coff = pe_offset + 4;
    let optional_size: u16 = if is_64 { 240 } else { 224 };
    let machine: u16 = if is_64 { 0x8664 } else { 0x014c };
    bytes[coff..coff + 2].copy_from_slice(&machine.to_le_bytes());
    let section_count: u16 = if bitmaps.is_empty() { 2 } else { 3 };
    bytes[coff + 2..coff + 4].copy_from_slice(&section_count.to_le_bytes());
    bytes[coff + 16..coff + 18].copy_from_slice(&optional_size.to_le_bytes());
    let optional = coff + 20;
    let magic: u16 = if is_64 { 0x20b } else { 0x10b };
    bytes[optional..optional + 2].copy_from_slice(&magic.to_le_bytes());
    if is_64 {
        bytes[optional + 24..optional + 32].copy_from_slice(&image_base.to_le_bytes());
    } else {
        bytes[optional + 28..optional + 32].copy_from_slice(&(image_base as u32).to_le_bytes());
    }
    bytes[optional + 60..optional + 64].copy_from_slice(&0x200u32.to_le_bytes());
    let directories = optional + if is_64 { 112 } else { 96 };
    bytes[directories - 4..directories].copy_from_slice(&16u32.to_le_bytes());
    bytes[directories..directories + 4].copy_from_slice(&export_directory_rva.to_le_bytes());
    bytes[directories + 4..directories + 8].copy_from_slice(&export_size.to_le_bytes());
    if !bitmaps.is_empty() {
        bytes[directories + 16..directories + 20].copy_from_slice(&RSRC_VA.to_le_bytes());
        bytes[directories + 20..directories + 24]
            .copy_from_slice(&(rsrc.bytes.len() as u32).to_le_bytes());
    }
    let section_table = optional + optional_size as usize;
    let mut sections = vec![
        (".text", 0x100u32, TEXT_VA, 0x200u32, 0x200u32),
        (
            ".rdata",
            rdata.bytes.len() as u32,
            RDATA_VA,
            rdata_raw_size as u32,
            RDATA_RAW as u32,
        ),
    ];
    if !bitmaps.is_empty() {
        sections.push((
            ".rsrc",
            rsrc.bytes.len() as u32,
            RSRC_VA,
            rsrc_raw_size as u32,
            rsrc_raw as u32,
        ));
    }
    for (index, (name, virtual_size, va, raw_size, raw_offset)) in sections.iter().enumerate() {
        let offset = section_table + index * 40;
        bytes[offset..offset + name.len()].copy_from_slice(name.as_bytes());
        bytes[offset + 8..offset + 12].copy_from_slice(&virtual_size.to_le_bytes());
        bytes[offset + 12..offset + 16].copy_from_slice(&va.to_le_bytes());
        bytes[offset + 16..offset + 20].copy_from_slice(&raw_size.to_le_bytes());
        bytes[offset + 20..offset + 24].copy_from_slice(&raw_offset.to_le_bytes());
    }
    bytes[RDATA_RAW..RDATA_RAW + rdata.bytes.len()].copy_from_slice(&rdata.bytes);
    bytes[rsrc_raw..rsrc_raw + rsrc.bytes.len()].copy_from_slice(&rsrc.bytes);
    bytes
}
