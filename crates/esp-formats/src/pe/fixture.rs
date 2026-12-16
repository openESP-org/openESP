//! Hand-assembled synthetic gauge DLLs for tests. Field offsets below are
//! written out from the SDK structure layouts, not shared with the parser,
//! so a layout mistake on either side shows up as a test failure.

pub(crate) struct GaugeSpec {
    pub name: &'static str,
    pub header_version: u32,
    pub size_x_mm: u32,
    pub elements: bool,
    pub mouse: bool,
    pub callback: bool,
    pub usage: Option<&'static str>,
}

impl GaugeSpec {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            header_version: 700,
            size_x_mm: 80,
            elements: true,
            mouse: true,
            callback: true,
            usage: None,
        }
    }
}

pub(crate) struct Fixture {
    pub bytes: Vec<u8>,
    pub image_base: u64,
    pub pe_offset: usize,
    pub linkage_rva: u32,
    pub linkage_offset: usize,
    pub terminator_offset: usize,
    pub import_table_rva: u32,
    pub gauge_header_rvas: Vec<u32>,
    pub export_directory_offset: usize,
    pub resource_directory_offset: usize,
    pub relocation_directory_offset: usize,
    pub tls_directory_offset: usize,
    pub bitmap_data: Vec<u8>,
}

const TEXT_VA: u32 = 0x1000;
const RDATA_VA: u32 = 0x2000;
const RSRC_VA: u32 = 0x3000;
const RDATA_RAW: usize = 0x400;

struct SectionBuilder {
    bytes: Vec<u8>,
    va: u32,
}

impl SectionBuilder {
    fn new(va: u32) -> Self {
        Self {
            bytes: Vec::new(),
            va,
        }
    }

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

fn align_up(value: usize, align: usize) -> usize {
    value.div_ceil(align) * align
}

pub(crate) fn build(is_64: bool, gauges: &[GaugeSpec], resources: bool) -> Fixture {
    let pointer_size = if is_64 { 8 } else { 4 };
    let image_base: u64 = if is_64 { 0x1_8000_0000 } else { 0x1000_0000 };
    let va = |rva: u32| image_base + u64::from(rva);

    let mut rdata = SectionBuilder::new(RDATA_VA);
    let dll_name = rdata.c_string("test.gau");
    let linkage_name = rdata.c_string("Linkage");
    let import_name = rdata.c_string("ImportTable");

    // GAUGEHDR offsets from the FS700 layout, per architecture.
    let (
        name_off,
        elements_off,
        routines_off,
        size_x_off,
        mouse_off,
        callback_off,
        usage_off,
        header_size,
    ) = if is_64 {
        (4, 12, 20, 80, 124, 132, 152, 176)
    } else {
        (4, 8, 12, 44, 88, 92, 104, 124)
    };
    let mut gauge_header_rvas = Vec::new();
    for gauge in gauges {
        let name_rva = rdata.c_string(gauge.name);
        let elements_rva = gauge
            .elements
            .then(|| rdata.alloc(2 * pointer_size, pointer_size).0);
        let mouse_rva = gauge.mouse.then(|| rdata.alloc(64, pointer_size).0);
        let usage_rva = gauge.usage.map(|usage| rdata.c_string(usage));
        let (header_rva, header) = rdata.alloc(header_size, pointer_size);
        rdata.put_u32(header, gauge.header_version);
        rdata.put_ptr(header + name_off, va(name_rva), is_64);
        if let Some(elements_rva) = elements_rva {
            rdata.put_ptr(header + elements_off, va(elements_rva), is_64);
        }
        for routine in 0..7 {
            let target = TEXT_VA + 0x20 + routine as u32 * 0x10;
            rdata.put_ptr(
                header + routines_off + routine * pointer_size,
                va(target),
                is_64,
            );
        }
        rdata.put_u32(header + size_x_off, gauge.size_x_mm);
        if let Some(mouse_rva) = mouse_rva {
            rdata.put_ptr(header + mouse_off, va(mouse_rva), is_64);
        }
        if gauge.callback {
            rdata.put_ptr(header + callback_off, va(TEXT_VA + 0x10), is_64);
        }
        if let Some(usage_rva) = usage_rva {
            rdata.put_ptr(header + usage_off, va(usage_rva), is_64);
        }
        gauge_header_rvas.push(header_rva);
    }

    // GAUGESIMPORT entries pack to 4 bytes too: id, then pointer.
    let import_entry_size = if is_64 { 12 } else { 8 };
    let (import_table_rva, import_table) = rdata.alloc(2 * import_entry_size, pointer_size);
    rdata.put_u32(import_table, 0x0f);

    let (export_directory_rva, export_directory) = rdata.alloc(40, 4);
    let (functions_rva, functions) = rdata.alloc(8, 4);
    let (names_rva, names) = rdata.alloc(8, 4);
    let (ordinals_rva, ordinals) = rdata.alloc(4, 2);
    rdata.put_u32(names, import_name);
    rdata.put_u32(names + 4, linkage_name);
    rdata.put_u16(ordinals, 1);
    rdata.put_u16(ordinals + 2, 0);
    rdata.put_u32(export_directory + 12, dll_name);
    rdata.put_u32(export_directory + 16, 1);
    rdata.put_u32(export_directory + 20, 2);
    rdata.put_u32(export_directory + 24, 2);
    rdata.put_u32(export_directory + 28, functions_rva);
    rdata.put_u32(export_directory + 32, names_rva);
    rdata.put_u32(export_directory + 36, ordinals_rva);
    let export_directory_size = ordinals_rva + 4 - export_directory_rva;

    // Import directory: GDI32 by name and ordinal, KERNEL32 by name.
    let gdi_name = rdata.c_string("GDI32.dll");
    let kernel_name = rdata.c_string("KERNEL32.dll");
    let hint_name = |rdata: &mut SectionBuilder, hint: u16, name: &str| {
        let (rva, offset) = rdata.alloc(2 + name.len() + 1, 2);
        rdata.put_u16(offset, hint);
        rdata.bytes[offset + 2..offset + 2 + name.len()].copy_from_slice(name.as_bytes());
        rva
    };
    let bitblt = hint_name(&mut rdata, 7, "BitBlt");
    let get_module = hint_name(&mut rdata, 3, "GetModuleHandleA");
    let ordinal_flag: u64 = if is_64 { 1 << 63 } else { 1 << 31 };
    let thunk_table = |rdata: &mut SectionBuilder, values: &[u64]| {
        let (rva, offset) = rdata.alloc((values.len() + 1) * pointer_size, pointer_size);
        for (index, value) in values.iter().enumerate() {
            rdata.put_ptr(offset + index * pointer_size, *value, is_64);
        }
        rva
    };
    let gdi_values = [u64::from(bitblt), ordinal_flag | 42];
    let kernel_values = [u64::from(get_module)];
    let gdi_lookup = thunk_table(&mut rdata, &gdi_values);
    let gdi_first = thunk_table(&mut rdata, &gdi_values);
    let kernel_lookup = thunk_table(&mut rdata, &kernel_values);
    let kernel_first = thunk_table(&mut rdata, &kernel_values);
    let (import_directory_rva, import_directory) = rdata.alloc(3 * 20, 4);
    for (index, (lookup, name, first)) in [
        (gdi_lookup, gdi_name, gdi_first),
        (kernel_lookup, kernel_name, kernel_first),
    ]
    .iter()
    .enumerate()
    {
        let at = import_directory + index * 20;
        rdata.put_u32(at, *lookup);
        rdata.put_u32(at + 12, *name);
        rdata.put_u32(at + 16, *first);
    }
    let import_directory_size = 3 * 20;

    // Base relocations: a pointer-sized fixup and a HIGH fixup in
    // .rdata with Absolute padding, then a LOW fixup in .text.
    let pointer_kind: u16 = if is_64 { 10 } else { 3 };
    let (relocation_directory_rva, relocation_directory) = rdata.alloc(8 + 3 * 2 + 8 + 2, 4);
    rdata.put_u32(relocation_directory, RDATA_VA);
    rdata.put_u32(relocation_directory + 4, 14);
    rdata.put_u16(relocation_directory + 8, (pointer_kind << 12) | 0x10);
    rdata.put_u16(relocation_directory + 10, (1 << 12) | 0x20);
    rdata.put_u16(relocation_directory + 12, 0);
    rdata.put_u32(relocation_directory + 14, TEXT_VA);
    rdata.put_u32(relocation_directory + 18, 10);
    rdata.put_u16(relocation_directory + 22, (2 << 12) | 4);
    let relocation_directory_size = 24u32;

    // TLS directory with two callbacks in .text.
    let (tls_raw_rva, _tls_raw) = rdata.alloc(16, pointer_size);
    let (tls_index_rva, _tls_index) = rdata.alloc(pointer_size, pointer_size);
    let (tls_callbacks_rva, tls_callbacks) = rdata.alloc(3 * pointer_size, pointer_size);
    rdata.put_ptr(tls_callbacks, va(TEXT_VA + 0x10), is_64);
    rdata.put_ptr(tls_callbacks + pointer_size, va(TEXT_VA + 0x20), is_64);
    let tls_directory_size = if is_64 { 40 } else { 24 };
    let (tls_directory_rva, tls_directory) = rdata.alloc(tls_directory_size, pointer_size);
    rdata.put_ptr(tls_directory, va(tls_raw_rva), is_64);
    rdata.put_ptr(tls_directory + pointer_size, va(tls_raw_rva + 16), is_64);
    rdata.put_ptr(tls_directory + 2 * pointer_size, va(tls_index_rva), is_64);
    rdata.put_ptr(
        tls_directory + 3 * pointer_size,
        va(tls_callbacks_rva),
        is_64,
    );
    rdata.put_u32(tls_directory + 4 * pointer_size, 8);
    rdata.put_u32(tls_directory + 4 * pointer_size + 4, 0x0030_0000);

    // Linkage last, so its null terminator is the final slot in .rdata.
    let (init_off, deinit_off, flags_off, fs9link_off, gauges_off) = if is_64 {
        (4, 12, 20, 28, 32)
    } else {
        (4, 8, 12, 20, 24)
    };
    let linkage_size = gauges_off + (gauges.len() + 1) * pointer_size;
    let (linkage_rva, linkage) = rdata.alloc(linkage_size, pointer_size);
    rdata.put_u32(linkage, 0x13);
    rdata.put_ptr(linkage + init_off, va(TEXT_VA), is_64);
    rdata.put_ptr(linkage + deinit_off, va(TEXT_VA + 0x10), is_64);
    rdata.put_u32(linkage + flags_off, 3);
    rdata.put_u32(linkage + flags_off + 4, 9);
    rdata.put_u32(linkage + fs9link_off, 7);
    for (index, header_rva) in gauge_header_rvas.iter().enumerate() {
        rdata.put_ptr(
            linkage + gauges_off + index * pointer_size,
            va(*header_rva),
            is_64,
        );
    }
    rdata.put_u32(functions, linkage_rva);
    rdata.put_u32(functions + 4, import_table_rva);

    let bitmap_data: Vec<u8> = (0..48).map(|index| (index * 7 % 251) as u8).collect();
    let mut rsrc = SectionBuilder::new(RSRC_VA);
    if resources {
        let (root_rva, root) = rsrc.alloc(16 + 2 * 8, 4);
        debug_assert_eq!(root_rva, RSRC_VA);
        let (_name_dir_rva, name_dir) = rsrc.alloc(16 + 3 * 8, 4);
        let mut language_dirs = Vec::new();
        for _ in 0..3 {
            language_dirs.push(rsrc.alloc(16 + 8, 4).1);
        }
        let mut data_entries = Vec::new();
        for _ in 0..3 {
            data_entries.push(rsrc.alloc(16, 4).1);
        }
        let mut bitmap_rvas = Vec::new();
        for _ in 0..3 {
            let (rva, offset) = rsrc.alloc(bitmap_data.len(), 4);
            rsrc.bytes[offset..offset + bitmap_data.len()].copy_from_slice(&bitmap_data);
            bitmap_rvas.push(rva);
        }
        let (named_rva, named) = rsrc.alloc(2 + 10 * 2, 2);
        rsrc.put_u16(named, 10);
        for (index, unit) in "BACKGROUND".encode_utf16().enumerate() {
            rsrc.put_u16(named + 2 + index * 2, unit);
        }
        // Root: an icon entry the bitmap walk must skip, then RT_BITMAP.
        rsrc.put_u16(root + 14, 2);
        rsrc.put_u32(root + 16, 3);
        rsrc.put_u32(root + 20, 0x8000_0000 | name_dir as u32);
        rsrc.put_u32(root + 24, 2);
        rsrc.put_u32(root + 28, 0x8000_0000 | name_dir as u32);
        rsrc.put_u16(name_dir + 12, 1);
        rsrc.put_u16(name_dir + 14, 2);
        let name_ids = [0x8000_0000 | (named_rva - RSRC_VA), 101, 102];
        for (index, id) in name_ids.iter().enumerate() {
            let entry = name_dir + 16 + index * 8;
            rsrc.put_u32(entry, *id);
            rsrc.put_u32(entry + 4, 0x8000_0000 | language_dirs[index] as u32);
            let language = language_dirs[index];
            rsrc.put_u16(language + 14, 1);
            rsrc.put_u32(language + 16, 0x409);
            rsrc.put_u32(language + 20, data_entries[index] as u32);
            rsrc.put_u32(data_entries[index], bitmap_rvas[index]);
            rsrc.put_u32(data_entries[index] + 4, bitmap_data.len() as u32);
        }
    }

    let rdata_raw_size = align_up(rdata.bytes.len(), 0x200);
    let rsrc_raw = RDATA_RAW + rdata_raw_size;
    let rsrc_raw_size = align_up(rsrc.bytes.len(), 0x200);
    let mut bytes = vec![0u8; rsrc_raw + rsrc_raw_size];
    bytes[..2].copy_from_slice(b"MZ");
    let pe_offset = 0x80usize;
    bytes[0x3c..0x40].copy_from_slice(&(pe_offset as u32).to_le_bytes());
    bytes[pe_offset..pe_offset + 4].copy_from_slice(b"PE\0\0");
    let coff = pe_offset + 4;
    let optional_size: u16 = if is_64 { 240 } else { 224 };
    let machine: u16 = if is_64 { 0x8664 } else { 0x014c };
    bytes[coff..coff + 2].copy_from_slice(&machine.to_le_bytes());
    bytes[coff + 2..coff + 4].copy_from_slice(&3u16.to_le_bytes());
    bytes[coff + 16..coff + 18].copy_from_slice(&optional_size.to_le_bytes());
    bytes[coff + 18..coff + 20].copy_from_slice(&0x2022u16.to_le_bytes());
    let optional = coff + 20;
    let magic: u16 = if is_64 { 0x20b } else { 0x10b };
    bytes[optional..optional + 2].copy_from_slice(&magic.to_le_bytes());
    if is_64 {
        bytes[optional + 24..optional + 32].copy_from_slice(&image_base.to_le_bytes());
    } else {
        bytes[optional + 28..optional + 32].copy_from_slice(&(image_base as u32).to_le_bytes());
    }
    bytes[optional + 16..optional + 20].copy_from_slice(&TEXT_VA.to_le_bytes());
    bytes[optional + 32..optional + 36].copy_from_slice(&0x1000u32.to_le_bytes());
    bytes[optional + 36..optional + 40].copy_from_slice(&0x200u32.to_le_bytes());
    bytes[optional + 56..optional + 60].copy_from_slice(&0x4000u32.to_le_bytes());
    bytes[optional + 60..optional + 64].copy_from_slice(&0x200u32.to_le_bytes());
    let directories = optional + if is_64 { 112 } else { 96 };
    bytes[directories - 4..directories].copy_from_slice(&16u32.to_le_bytes());
    bytes[directories..directories + 4].copy_from_slice(&export_directory_rva.to_le_bytes());
    bytes[directories + 4..directories + 8].copy_from_slice(&export_directory_size.to_le_bytes());
    bytes[directories + 8..directories + 12].copy_from_slice(&import_directory_rva.to_le_bytes());
    bytes[directories + 12..directories + 16]
        .copy_from_slice(&(import_directory_size as u32).to_le_bytes());
    bytes[directories + 40..directories + 44]
        .copy_from_slice(&relocation_directory_rva.to_le_bytes());
    bytes[directories + 44..directories + 48]
        .copy_from_slice(&relocation_directory_size.to_le_bytes());
    bytes[directories + 72..directories + 76].copy_from_slice(&tls_directory_rva.to_le_bytes());
    bytes[directories + 76..directories + 80]
        .copy_from_slice(&(tls_directory_size as u32).to_le_bytes());
    if resources {
        bytes[directories + 16..directories + 20].copy_from_slice(&RSRC_VA.to_le_bytes());
        bytes[directories + 20..directories + 24]
            .copy_from_slice(&(rsrc.bytes.len() as u32).to_le_bytes());
    }
    let section_table = optional + optional_size as usize;
    // IMAGE_SCN flags: .text code+execute+read, the rest data+read.
    let sections = [
        (
            ".text",
            0x100u32,
            TEXT_VA,
            0x200u32,
            0x200u32,
            0x6000_0020u32,
        ),
        (
            ".rdata",
            rdata.bytes.len() as u32,
            RDATA_VA,
            rdata_raw_size as u32,
            RDATA_RAW as u32,
            0x4000_0040,
        ),
        (
            ".rsrc",
            rsrc.bytes.len() as u32,
            RSRC_VA,
            rsrc_raw_size as u32,
            rsrc_raw as u32,
            0x4000_0040,
        ),
    ];
    for (index, (name, virtual_size, va, raw_size, raw_offset, flags)) in
        sections.iter().enumerate()
    {
        let offset = section_table + index * 40;
        bytes[offset..offset + name.len()].copy_from_slice(name.as_bytes());
        bytes[offset + 8..offset + 12].copy_from_slice(&virtual_size.to_le_bytes());
        bytes[offset + 12..offset + 16].copy_from_slice(&va.to_le_bytes());
        bytes[offset + 16..offset + 20].copy_from_slice(&raw_size.to_le_bytes());
        bytes[offset + 20..offset + 24].copy_from_slice(&raw_offset.to_le_bytes());
        bytes[offset + 36..offset + 40].copy_from_slice(&flags.to_le_bytes());
    }
    for index in 0..0x80 {
        bytes[0x200 + index] = 0x90;
    }
    bytes[RDATA_RAW..RDATA_RAW + rdata.bytes.len()].copy_from_slice(&rdata.bytes);
    bytes[rsrc_raw..rsrc_raw + rsrc.bytes.len()].copy_from_slice(&rsrc.bytes);

    Fixture {
        bytes,
        image_base,
        pe_offset,
        linkage_rva,
        linkage_offset: RDATA_RAW + (linkage_rva - RDATA_VA) as usize,
        terminator_offset: RDATA_RAW
            + (linkage_rva - RDATA_VA) as usize
            + gauges_off
            + gauges.len() * pointer_size,
        import_table_rva,
        gauge_header_rvas,
        export_directory_offset: RDATA_RAW + (export_directory_rva - RDATA_VA) as usize,
        resource_directory_offset: rsrc_raw,
        relocation_directory_offset: RDATA_RAW + (relocation_directory_rva - RDATA_VA) as usize,
        tls_directory_offset: RDATA_RAW + (tls_directory_rva - RDATA_VA) as usize,
        bitmap_data,
    }
}
