//! Hand-assembled synthetic x64 gauge module for tests. The C
//! equivalent is a DllMain, module_init registering a named
//! variable and running calculator code, a gauge callback that
//! counts updates, reads airspeed through execute_calculator_code,
//! triggers a key event, calls one deliberately missing import,
//! and draws a red rectangle with text through GDI in PRE_DRAW.
//! Building the bytes here keeps the test portable; no compiler
//! or third-party binary is involved.

const TEXT: u32 = 0x1000;
const RDATA: u32 = 0x2000;
const DATA: u32 = 0x3000;
const BASE: u64 = 0x1_8000_0000;

struct Asm {
    code: Vec<u8>,
    fixups: Vec<(usize, u32)>,
}

impl Asm {
    fn new() -> Self {
        Self {
            code: Vec::new(),
            fixups: Vec::new(),
        }
    }
    fn emit(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }
    /// Instruction ending in a rip-relative disp32 to an RVA.
    fn rip(&mut self, opcode: &[u8], target_rva: u32) {
        self.emit(opcode);
        self.fixups.push((self.code.len(), target_rva));
        self.emit(&[0, 0, 0, 0]);
    }
    fn finish(mut self) -> Vec<u8> {
        for (position, target) in self.fixups {
            let next = TEXT as i64 + position as i64 + 4;
            let disp = target as i64 - next;
            self.code[position..position + 4].copy_from_slice(&(disp as i32).to_le_bytes());
        }
        self.code
    }
}

// The callback dispatcher jumps to bodies assembled after it;
// distances are patched once both bodies exist.

fn panels_call(asm: &mut Asm, import_table: u32, slot: u32) {
    // mov rax, [rip + ImportTable + 4] (packed entry)
    asm.rip(&[0x48, 0x8b, 0x05], import_table + 4);
    // call qword ptr [rax + slot * 8]
    asm.emit(&[0xff, 0x90]);
    asm.emit(&(slot * 8).to_le_bytes());
}

pub fn synthetic_gauge() -> Vec<u8> {
    // .rdata layout, built first so code can reference strings.
    let mut rdata: Vec<u8> = Vec::new();
    let rva_of = |rdata: &mut Vec<u8>, bytes: &[u8]| -> u32 {
        let rva = RDATA + rdata.len() as u32;
        rdata.extend_from_slice(bytes);
        rva
    };
    let str_init = rva_of(&mut rdata, b"SYNTHETIC INIT\0");
    let str_calc = rva_of(&mut rdata, b"1 (>L:SYNTHETIC CALC)\0");
    let str_count = rva_of(&mut rdata, b"SYNTHETIC COUNT\0");
    let str_airspeed_code = rva_of(&mut rdata, b"(A:AIRSPEED INDICATED,knots)\0");
    let str_airspeed = rva_of(&mut rdata, b"SYNTHETIC AIRSPEED\0");
    let str_synth = rva_of(&mut rdata, b"SYNTH\0");
    let str_gauge_name = rva_of(&mut rdata, b"synthetic\0");
    let one = {
        while !rdata.len().is_multiple_of(8) {
            rdata.push(0);
        }
        rva_of(&mut rdata, &1.0f64.to_le_bytes())
    };

    // Imports: (dll, functions). IAT slots get RVAs in .rdata.
    let imports: [(&str, &[&str]); 4] = [
        (
            "KERNEL32.dll",
            &["GetTickCount", "DefinitelyMissingFunction"],
        ),
        ("USER32.dll", &["GetDC", "ReleaseDC"]),
        (
            "GDI32.dll",
            &[
                "CreateSolidBrush",
                "SelectObject",
                "Rectangle",
                "SetTextColor",
                "TextOutA",
                "DeleteObject",
            ],
        ),
        ("msvcrt.dll", &["atexit"]),
    ];
    let mut iat: std::collections::HashMap<&str, u32> = Default::default();
    let import_dir_rva = RDATA + rdata.len() as u32;
    // Reserve descriptors, then thunk arrays and names.
    let descriptor_bytes = (imports.len() + 1) * 20;
    rdata.resize(rdata.len() + descriptor_bytes, 0);
    let mut descriptors = Vec::new();
    for (dll, functions) in &imports {
        while !rdata.len().is_multiple_of(8) {
            rdata.push(0);
        }
        let ilt_rva = RDATA + rdata.len() as u32;
        rdata.resize(rdata.len() + (functions.len() + 1) * 8, 0);
        let iat_rva = RDATA + rdata.len() as u32;
        rdata.resize(rdata.len() + (functions.len() + 1) * 8, 0);
        let dll_name_rva = rva_of(&mut rdata, format!("{dll}\0").as_bytes());
        let mut name_rvas = Vec::new();
        for function in *functions {
            while !rdata.len().is_multiple_of(2) {
                rdata.push(0);
            }
            let mut entry = vec![0u8, 0];
            entry.extend_from_slice(function.as_bytes());
            entry.push(0);
            name_rvas.push(rva_of(&mut rdata, &entry));
            iat.insert(function, iat_rva + (name_rvas.len() as u32 - 1) * 8);
        }
        descriptors.push((ilt_rva, iat_rva, dll_name_rva, name_rvas));
    }
    for (index, (ilt, iat_rva, dll_name, names)) in descriptors.iter().enumerate() {
        let at = (import_dir_rva - RDATA) as usize + index * 20;
        rdata[at..at + 4].copy_from_slice(&ilt.to_le_bytes());
        rdata[at + 12..at + 16].copy_from_slice(&dll_name.to_le_bytes());
        rdata[at + 16..at + 20].copy_from_slice(&iat_rva.to_le_bytes());
        for (slot, name) in names.iter().enumerate() {
            let ilt_at = (ilt - RDATA) as usize + slot * 8;
            let iat_at = (iat_rva - RDATA) as usize + slot * 8;
            rdata[ilt_at..ilt_at + 8].copy_from_slice(&u64::from(*name).to_le_bytes());
            rdata[iat_at..iat_at + 8].copy_from_slice(&u64::from(*name).to_le_bytes());
        }
    }

    // .data layout: ImportTable, Linkage, gauge header, counters.
    let import_table = DATA;
    let linkage = DATA + 0x20;
    let gauge_header = DATA + 0x80;
    let counter_entry = DATA + 0x180;
    let counter_atexit = DATA + 0x184;

    // Code bodies. Dispatcher distances are patched by hand.
    let mut asm = Asm::new();
    // entry: inc dword [counter_entry]; mov eax, 1; ret
    let entry_rva = TEXT + asm.code.len() as u32;
    asm.rip(&[0xff, 0x05], counter_entry);
    asm.emit(&[0xb8, 1, 0, 0, 0, 0xc3]);

    // atexit handler: inc dword [counter_atexit]; ret
    let atexit_rva = TEXT + asm.code.len() as u32;
    asm.rip(&[0xff, 0x05], counter_atexit);
    asm.emit(&[0xc3]);

    // module_init
    let init_rva = TEXT + asm.code.len() as u32;
    asm.emit(&[0x48, 0x83, 0xec, 40]); // sub rsp, 40
    asm.rip(&[0x48, 0x8d, 0x0d], str_init); // lea rcx, "SYNTHETIC INIT"
    panels_call(&mut asm, import_table, 28); // register_named_variable
    asm.emit(&[0x89, 0xc1]); // mov ecx, eax
    asm.rip(&[0xf2, 0x0f, 0x10, 0x0d], one); // movsd xmm1, [one]
    asm.emit(&[0x4d, 0x31, 0xc0]); // xor r8, r8
    panels_call(&mut asm, import_table, 32); // set_named_variable_value
    asm.rip(&[0x48, 0x8d, 0x0d], str_calc);
    asm.emit(&[0x31, 0xd2, 0x4d, 0x31, 0xc0, 0x4d, 0x31, 0xc9]); // xor edx; xor r8; xor r9
    panels_call(&mut asm, import_table, 40); // execute_calculator_code
    asm.rip(&[0x48, 0x8d, 0x0d], atexit_rva); // lea rcx, handler
    asm.rip(&[0xff, 0x15], iat["atexit"]); // call atexit
    asm.emit(&[0x48, 0x83, 0xc4, 40, 0xc3]); // add rsp, 40; ret

    // module_deinit: ret (named-var proof happens in init/update)
    let deinit_rva = TEXT + asm.code.len() as u32;
    asm.emit(&[0xc3]);

    // callback dispatcher, bodies follow. cmp edx,10 / je update
    // cmp edx,12 / je draw / ret. Jump targets patched below.
    let callback_rva = TEXT + asm.code.len() as u32;
    asm.emit(&[0x83, 0xfa, 10, 0x0f, 0x84]);
    let je_update = asm.code.len();
    asm.emit(&[0, 0, 0, 0]);
    asm.emit(&[0x83, 0xfa, 12, 0x0f, 0x84]);
    let je_draw = asm.code.len();
    asm.emit(&[0, 0, 0, 0]);
    asm.emit(&[0xc3]);

    // update body
    let update_at = asm.code.len();
    asm.emit(&[0x48, 0x83, 0xec, 56]); // sub rsp, 56 (locals at +32)
    asm.rip(&[0x48, 0x8d, 0x0d], str_count);
    panels_call(&mut asm, import_table, 28);
    asm.emit(&[0x89, 0xc1, 0x31, 0xd2]); // mov ecx, eax; xor edx, edx
    panels_call(&mut asm, import_table, 29); // get_named_variable_value
    asm.rip(&[0xf2, 0x0f, 0x58, 0x05], one); // addsd xmm0, [one]
    asm.emit(&[0xf2, 0x0f, 0x11, 0x44, 0x24, 0x20]); // movsd [rsp+32], xmm0
    asm.rip(&[0x48, 0x8d, 0x0d], str_count);
    panels_call(&mut asm, import_table, 28);
    asm.emit(&[0x89, 0xc1]); // mov ecx, eax
    asm.emit(&[0xf2, 0x0f, 0x10, 0x4c, 0x24, 0x20]); // movsd xmm1, [rsp+32]
    asm.emit(&[0x4d, 0x31, 0xc0]);
    panels_call(&mut asm, import_table, 32);
    // airspeed through calculator code into [rsp+40]
    asm.rip(&[0x48, 0x8d, 0x0d], str_airspeed_code);
    asm.emit(&[0x48, 0x8d, 0x54, 0x24, 0x28]); // lea rdx, [rsp+40]
    asm.emit(&[0x4d, 0x31, 0xc0, 0x4d, 0x31, 0xc9]);
    panels_call(&mut asm, import_table, 40);
    asm.rip(&[0x48, 0x8d, 0x0d], str_airspeed);
    panels_call(&mut asm, import_table, 28);
    asm.emit(&[0x89, 0xc1]);
    asm.emit(&[0xf2, 0x0f, 0x10, 0x4c, 0x24, 0x28]); // movsd xmm1, [rsp+40]
    asm.emit(&[0x4d, 0x31, 0xc0]);
    panels_call(&mut asm, import_table, 32);
    // trigger_key_event(0x10022, 0)
    asm.emit(&[0xb9]);
    asm.emit(&0x0001_0022u32.to_le_bytes());
    asm.emit(&[0x31, 0xd2]);
    panels_call(&mut asm, import_table, 14);
    // missing import traps and returns zero
    asm.rip(&[0xff, 0x15], iat["DefinitelyMissingFunction"]);
    asm.emit(&[0x48, 0x83, 0xc4, 56, 0xc3]);

    // draw body
    let draw_at = asm.code.len();
    asm.emit(&[0x53, 0x56]); // push rbx; push rsi
    asm.emit(&[0x48, 0x83, 0xec, 40]); // sub rsp, 40
    asm.emit(&[0x31, 0xc9]); // xor ecx, ecx
    asm.rip(&[0xff, 0x15], iat["GetDC"]);
    asm.emit(&[0x48, 0x89, 0xc3]); // mov rbx, rax (dc)
    asm.emit(&[0xb9, 0xff, 0x00, 0x00, 0x00]); // mov ecx, 0x000000ff (red)
    asm.rip(&[0xff, 0x15], iat["CreateSolidBrush"]);
    asm.emit(&[0x48, 0x89, 0xc6]); // mov rsi, rax (brush)
    asm.emit(&[0x48, 0x89, 0xd9, 0x48, 0x89, 0xf2]); // mov rcx, rbx; mov rdx, rsi
    asm.rip(&[0xff, 0x15], iat["SelectObject"]);
    asm.emit(&[0x48, 0x89, 0xd9]); // mov rcx, rbx
    asm.emit(&[0xba, 10, 0, 0, 0]); // mov edx, 10
    asm.emit(&[0x41, 0xb8, 10, 0, 0, 0]); // mov r8d, 10
    asm.emit(&[0x41, 0xb9, 110, 0, 0, 0]); // mov r9d, 110
    asm.emit(&[0xc7, 0x44, 0x24, 0x20, 60, 0, 0, 0]); // mov [rsp+32], 60
    asm.rip(&[0xff, 0x15], iat["Rectangle"]);
    asm.emit(&[0x48, 0x89, 0xd9, 0xba, 0xff, 0xff, 0xff, 0x00]); // SetTextColor white
    asm.rip(&[0xff, 0x15], iat["SetTextColor"]);
    asm.emit(&[0x48, 0x89, 0xd9, 0xba, 14, 0, 0, 0]); // mov rcx, rbx; mov edx, 14
    asm.emit(&[0x41, 0xb8, 20, 0, 0, 0]); // mov r8d, 20
    asm.rip(&[0x4c, 0x8d, 0x0d], str_synth); // lea r9, "SYNTH"
    asm.emit(&[0xc7, 0x44, 0x24, 0x20, 5, 0, 0, 0]);
    asm.rip(&[0xff, 0x15], iat["TextOutA"]);
    asm.emit(&[0x48, 0x89, 0xf1]); // mov rcx, rsi
    asm.rip(&[0xff, 0x15], iat["DeleteObject"]);
    asm.emit(&[0x31, 0xc9, 0x48, 0x89, 0xda]); // xor ecx; mov rdx, rbx
    asm.rip(&[0xff, 0x15], iat["ReleaseDC"]);
    asm.emit(&[0x48, 0x83, 0xc4, 40, 0x5e, 0x5b, 0xc3]);

    let mut code = asm.finish();
    let patch_jump = |code: &mut Vec<u8>, at: usize, target: usize| {
        let disp = target as i64 - (at as i64 + 4);
        code[at..at + 4].copy_from_slice(&(disp as i32).to_le_bytes());
    };
    patch_jump(&mut code, je_update, update_at);
    patch_jump(&mut code, je_draw, draw_at);

    // Exports in .rdata: ImportTable, Linkage (alphabetical).
    while !rdata.len().is_multiple_of(4) {
        rdata.push(0);
    }
    let export_dir_rva = RDATA + rdata.len() as u32;
    rdata.resize(rdata.len() + 40, 0);
    let functions_rva = RDATA + rdata.len() as u32;
    rdata.extend_from_slice(&import_table.to_le_bytes());
    rdata.extend_from_slice(&linkage.to_le_bytes());
    let names_rva = RDATA + rdata.len() as u32;
    rdata.resize(rdata.len() + 8, 0);
    let ordinals_rva = RDATA + rdata.len() as u32;
    rdata.extend_from_slice(&0u16.to_le_bytes());
    rdata.extend_from_slice(&1u16.to_le_bytes());
    let export_name_import = rva_of(&mut rdata, b"ImportTable\0");
    let export_name_linkage = rva_of(&mut rdata, b"Linkage\0");
    let dll_export_name = rva_of(&mut rdata, b"synthetic.gau\0");
    let at = (export_dir_rva - RDATA) as usize;
    rdata[at + 12..at + 16].copy_from_slice(&dll_export_name.to_le_bytes());
    rdata[at + 16..at + 20].copy_from_slice(&1u32.to_le_bytes()); // base
    rdata[at + 20..at + 24].copy_from_slice(&2u32.to_le_bytes()); // functions
    rdata[at + 24..at + 28].copy_from_slice(&2u32.to_le_bytes()); // names
    rdata[at + 28..at + 32].copy_from_slice(&functions_rva.to_le_bytes());
    rdata[at + 32..at + 36].copy_from_slice(&names_rva.to_le_bytes());
    rdata[at + 36..at + 40].copy_from_slice(&ordinals_rva.to_le_bytes());
    let names_at = (names_rva - RDATA) as usize;
    rdata[names_at..names_at + 4].copy_from_slice(&export_name_import.to_le_bytes());
    rdata[names_at + 4..names_at + 8].copy_from_slice(&export_name_linkage.to_le_bytes());

    // Relocations for .data pointers.
    while !rdata.len().is_multiple_of(4) {
        rdata.push(0);
    }
    let reloc_rva = RDATA + rdata.len() as u32;
    let reloc_offsets: [u16; 5] = [
        (linkage - DATA + 4) as u16,
        (linkage - DATA + 12) as u16,
        (linkage - DATA + 32) as u16,
        (gauge_header - DATA + 4) as u16,
        (gauge_header - DATA + 132) as u16,
    ];
    rdata.extend_from_slice(&DATA.to_le_bytes());
    rdata.extend_from_slice(&((8 + reloc_offsets.len() * 2) as u32).to_le_bytes());
    for offset in reloc_offsets {
        rdata.extend_from_slice(&((10u16 << 12) | offset).to_le_bytes());
    }
    let reloc_size = RDATA + rdata.len() as u32 - reloc_rva;

    // .data contents with preferred-base pointers.
    let mut data = vec![0u8; 0x200];
    let put32 = |data: &mut Vec<u8>, rva: u32, value: u32| {
        let at = (rva - DATA) as usize;
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put64 = |data: &mut Vec<u8>, rva: u32, value: u64| {
        let at = (rva - DATA) as usize;
        data[at..at + 8].copy_from_slice(&value.to_le_bytes());
    };
    put32(&mut data, import_table, 0x0f);
    put32(&mut data, linkage, 0x13);
    // gauges.h packs to 4 bytes even in 64-bit modules.
    put64(&mut data, linkage + 4, BASE + u64::from(init_rva));
    put64(&mut data, linkage + 12, BASE + u64::from(deinit_rva));
    put32(&mut data, linkage + 28, 0x0000_0900); // FS9LINK_VERSION
    put64(&mut data, linkage + 32, BASE + u64::from(gauge_header));
    put32(&mut data, gauge_header, 700);
    put64(
        &mut data,
        gauge_header + 4,
        BASE + u64::from(str_gauge_name),
    );
    put32(&mut data, gauge_header + 80, 80);
    put64(
        &mut data,
        gauge_header + 132,
        BASE + u64::from(callback_rva),
    );

    assemble(
        code,
        rdata,
        data,
        entry_rva,
        import_dir_rva,
        export_dir_rva,
        reloc_rva,
        reloc_size,
    )
}

#[allow(clippy::too_many_arguments)]
fn assemble(
    code: Vec<u8>,
    rdata: Vec<u8>,
    data: Vec<u8>,
    entry_rva: u32,
    import_dir: u32,
    export_dir: u32,
    reloc_dir: u32,
    reloc_size: u32,
) -> Vec<u8> {
    let mut bytes = vec![0u8; 0x200];
    bytes[0] = b'M';
    bytes[1] = b'Z';
    bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    let coff = 0x84;
    bytes[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes());
    bytes[coff + 2..coff + 4].copy_from_slice(&3u16.to_le_bytes());
    bytes[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
    bytes[coff + 18..coff + 20].copy_from_slice(&0x2022u16.to_le_bytes());
    let optional = coff + 20;
    bytes[optional..optional + 2].copy_from_slice(&0x20bu16.to_le_bytes());
    bytes[optional + 16..optional + 20].copy_from_slice(&entry_rva.to_le_bytes());
    bytes[optional + 24..optional + 32].copy_from_slice(&BASE.to_le_bytes());
    bytes[optional + 32..optional + 36].copy_from_slice(&0x1000u32.to_le_bytes());
    bytes[optional + 36..optional + 40].copy_from_slice(&0x200u32.to_le_bytes());
    bytes[optional + 56..optional + 60].copy_from_slice(&0x4000u32.to_le_bytes());
    bytes[optional + 60..optional + 64].copy_from_slice(&0x200u32.to_le_bytes());
    bytes[optional + 108..optional + 112].copy_from_slice(&16u32.to_le_bytes());
    let directory = |bytes: &mut Vec<u8>, index: usize, rva: u32, size: u32| {
        let at = optional + 112 + index * 8;
        bytes[at..at + 4].copy_from_slice(&rva.to_le_bytes());
        bytes[at + 4..at + 8].copy_from_slice(&size.to_le_bytes());
    };
    directory(&mut bytes, 0, export_dir, 40);
    directory(&mut bytes, 1, import_dir, 5 * 20);
    directory(&mut bytes, 5, reloc_dir, reloc_size);
    let align = |size: usize| size.div_ceil(0x200) * 0x200;
    let text_raw = 0x200usize;
    let rdata_raw = text_raw + align(code.len());
    let data_raw = rdata_raw + align(rdata.len());
    let sections = [
        (".text", TEXT, code.len(), text_raw, 0x6000_0020u32),
        (".rdata", RDATA, rdata.len(), rdata_raw, 0x4000_0040),
        (".data", DATA, data.len(), data_raw, 0xc000_0040),
    ];
    for (index, (name, va, size, raw, flags)) in sections.iter().enumerate() {
        let at = optional + 240 + index * 40;
        bytes[at..at + name.len()].copy_from_slice(name.as_bytes());
        bytes[at + 8..at + 12].copy_from_slice(&(*size as u32).to_le_bytes());
        bytes[at + 12..at + 16].copy_from_slice(&va.to_le_bytes());
        bytes[at + 16..at + 20].copy_from_slice(&(align(*size) as u32).to_le_bytes());
        bytes[at + 20..at + 24].copy_from_slice(&(*raw as u32).to_le_bytes());
        bytes[at + 36..at + 40].copy_from_slice(&flags.to_le_bytes());
    }
    bytes.resize(data_raw + align(data.len()), 0);
    bytes[text_raw..text_raw + code.len()].copy_from_slice(&code);
    bytes[rdata_raw..rdata_raw + rdata.len()].copy_from_slice(&rdata);
    bytes[data_raw..data_raw + data.len()].copy_from_slice(&data);
    bytes
}

fn dib(width: i32, height: i32, pixel: impl Fn(i32, i32) -> [u8; 3]) -> Vec<u8> {
    let row = (width as usize * 3).div_ceil(4) * 4;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&24u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&((row * height as usize) as u32).to_le_bytes());
    bytes.extend_from_slice(&[0u8; 16]);
    for y in (0..height).rev() {
        let start = bytes.len();
        for x in 0..width {
            let [r, g, b] = pixel(x, y);
            bytes.extend_from_slice(&[b, g, r]);
        }
        bytes.resize(start + row, 0);
    }
    bytes
}

/// Element chain gauge: static background, needle driven by an
/// airspeed calculator callback with a nonlinearity table, a
/// string callback, an icon frame, and a mouse rect callback.
pub fn synthetic_element_gauge() -> Vec<u8> {
    let mut rdata: Vec<u8> = Vec::new();
    let rva_of = |rdata: &mut Vec<u8>, bytes: &[u8]| -> u32 {
        let rva = RDATA + rdata.len() as u32;
        rdata.extend_from_slice(bytes);
        rva
    };
    let str_name = rva_of(&mut rdata, b"elements\0");
    let str_code = rva_of(&mut rdata, b"(A:AIRSPEED INDICATED,knots)\0");
    while !rdata.len().is_multiple_of(8) {
        rdata.push(0);
    }
    let one = rva_of(&mut rdata, &1.0f64.to_le_bytes());

    // Bitmap resources 100 background, 101 needle, 102 icon strip.
    let bitmaps = [
        dib(8, 8, |_, _| [20, 30, 90]),
        dib(48, 8, |x, y| {
            if (3..5).contains(&y) && x > 2 {
                [255, 0, 0]
            } else {
                [0, 0, 0]
            }
        }),
        dib(
            24,
            12,
            |x, _| if x < 12 { [0, 200, 0] } else { [240, 220, 0] },
        ),
    ];
    while !rdata.len().is_multiple_of(4) {
        rdata.push(0);
    }
    let resource_dir = RDATA + rdata.len() as u32;
    // root(16+8) type dir(16+24) three lang dirs(16+8 each)
    // three data entries(16 each), then bitmap bytes.
    let root = rdata.len();
    rdata.resize(root + 24 + 40 + 3 * 24 + 3 * 16, 0);
    let mut bitmap_rvas = Vec::new();
    for bitmap in &bitmaps {
        bitmap_rvas.push((RDATA + rdata.len() as u32, bitmap.len() as u32));
        rdata.extend_from_slice(bitmap);
    }
    let put = |rdata: &mut Vec<u8>, at: usize, value: u32| {
        rdata[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put16 = |rdata: &mut Vec<u8>, at: usize, value: u16| {
        rdata[at..at + 2].copy_from_slice(&value.to_le_bytes());
    };
    put16(&mut rdata, root + 14, 1); // one id entry
    put(&mut rdata, root + 16, 2); // RT_BITMAP
    put(&mut rdata, root + 20, 0x8000_0000 | 24);
    put16(&mut rdata, root + 24 + 14, 3);
    for (index, bitmap) in bitmap_rvas.iter().enumerate() {
        let entry = root + 24 + 16 + index * 8;
        put(&mut rdata, entry, 100 + index as u32);
        put(
            &mut rdata,
            entry + 4,
            0x8000_0000 | (64 + index as u32 * 24),
        );
        let lang = root + 64 + index * 24;
        put16(&mut rdata, lang + 14, 1);
        put(&mut rdata, lang + 16, 0);
        put(&mut rdata, lang + 20, 136 + index as u32 * 16);
        let data_entry = root + 136 + index * 16;
        put(&mut rdata, data_entry, bitmap.0);
        put(&mut rdata, data_entry + 4, bitmap.1);
    }
    let resource_size = RDATA + rdata.len() as u32 - resource_dir;

    // Exports, same shape as the base fixture.
    while !rdata.len().is_multiple_of(4) {
        rdata.push(0);
    }
    let export_dir = RDATA + rdata.len() as u32;
    rdata.resize(rdata.len() + 40, 0);
    let import_table = DATA;
    let linkage = DATA + 0x20;
    let functions_rva = RDATA + rdata.len() as u32;
    rdata.extend_from_slice(&import_table.to_le_bytes());
    rdata.extend_from_slice(&linkage.to_le_bytes());
    let names_rva = RDATA + rdata.len() as u32;
    rdata.resize(rdata.len() + 8, 0);
    let ordinals_rva = RDATA + rdata.len() as u32;
    rdata.extend_from_slice(&0u16.to_le_bytes());
    rdata.extend_from_slice(&1u16.to_le_bytes());
    let name_import = rva_of(&mut rdata, b"ImportTable\0");
    let name_linkage = rva_of(&mut rdata, b"Linkage\0");
    let dll_name = rva_of(&mut rdata, b"elements.gau\0");
    let at = (export_dir - RDATA) as usize;
    rdata[at + 12..at + 16].copy_from_slice(&dll_name.to_le_bytes());
    rdata[at + 16..at + 20].copy_from_slice(&1u32.to_le_bytes());
    rdata[at + 20..at + 24].copy_from_slice(&2u32.to_le_bytes());
    rdata[at + 24..at + 28].copy_from_slice(&2u32.to_le_bytes());
    rdata[at + 28..at + 32].copy_from_slice(&functions_rva.to_le_bytes());
    rdata[at + 32..at + 36].copy_from_slice(&names_rva.to_le_bytes());
    rdata[at + 36..at + 40].copy_from_slice(&ordinals_rva.to_le_bytes());
    let names_at = (names_rva - RDATA) as usize;
    rdata[names_at..names_at + 4].copy_from_slice(&name_import.to_le_bytes());
    rdata[names_at + 4..names_at + 8].copy_from_slice(&name_linkage.to_le_bytes());

    // .data layout.
    let header = DATA + 0x80;
    let list_var = DATA + 0x180;
    let bg = DATA + 0x200;
    let needle = DATA + 0x400;
    let string = DATA + 0x600;
    let icon = DATA + 0x800;
    let next_bg = DATA + 0xa00;
    let nonlinearity = DATA + 0xb00;
    let mouse = DATA + 0xc00;

    // Code.
    let mut asm = Asm::new();
    let entry_rva = TEXT;
    asm.emit(&[0xb8, 1, 0, 0, 0, 0xc3]);
    let init_rva = TEXT + asm.code.len() as u32;
    asm.emit(&[0xc3]);
    let callback_rva = init_rva;
    // needle callback: calculator airspeed into local, return it
    let needle_cb = TEXT + asm.code.len() as u32;
    asm.emit(&[0x48, 0x83, 0xec, 56]);
    asm.rip(&[0x48, 0x8d, 0x0d], str_code);
    asm.emit(&[0x48, 0x8d, 0x54, 0x24, 0x20]);
    asm.emit(&[0x4d, 0x31, 0xc0, 0x4d, 0x31, 0xc9]);
    panels_call(&mut asm, import_table, 40);
    asm.emit(&[0xf2, 0x0f, 0x10, 0x44, 0x24, 0x20]);
    asm.emit(&[0x48, 0x83, 0xc4, 56, 0xc3]);
    // string callback: write "ELEM" into buffer at element+236
    let string_cb = TEXT + asm.code.len() as u32;
    asm.emit(&[0x48, 0x8b, 0x81]);
    asm.emit(&228u32.to_le_bytes()); // mov rax, [rcx+228]
    asm.emit(&[0xc7, 0x00]);
    asm.emit(b"ELEM");
    asm.emit(&[0xc6, 0x40, 0x04, 0x00]); // mov byte [rax+4], 0
    asm.emit(&[0x66, 0x0f, 0xef, 0xc0, 0xc3]); // pxor xmm0, xmm0; ret
    // icon callback: return 1.0
    let icon_cb = TEXT + asm.code.len() as u32;
    asm.rip(&[0xf2, 0x0f, 0x10, 0x05], one);
    asm.emit(&[0xc3]);
    // mouse callback: trigger_key_event(0x1234, 7), return 1
    let mouse_cb = TEXT + asm.code.len() as u32;
    asm.emit(&[0x48, 0x83, 0xec, 40]);
    asm.emit(&[0xb9]);
    asm.emit(&0x1234u32.to_le_bytes());
    asm.emit(&[0xba, 7, 0, 0, 0]);
    panels_call(&mut asm, import_table, 14);
    asm.emit(&[0xb8, 1, 0, 0, 0, 0x48, 0x83, 0xc4, 40, 0xc3]);
    let code = asm.finish();

    // Relocations for every .data pointer slot.
    let mut reloc_slots: Vec<u32> = vec![
        linkage + 4,
        linkage + 12,
        linkage + 32,
        header + 4,
        header + 12,
        header + 124,
        header + 132,
        list_var,
        bg + 48,
        next_bg,
        next_bg + 8,
        next_bg + 16,
        next_bg + 24,
        needle + 76 + 32,
        needle + 76 + 72,
        string + 76 + 144,
        icon + 76 + 32,
        mouse + 64 + 40,
    ];
    reloc_slots.sort_unstable();
    while !rdata.len().is_multiple_of(4) {
        rdata.push(0);
    }
    let reloc_rva = RDATA + rdata.len() as u32;
    rdata.extend_from_slice(&DATA.to_le_bytes());
    rdata.extend_from_slice(&((8 + reloc_slots.len() * 2) as u32).to_le_bytes());
    for slot in &reloc_slots {
        rdata.extend_from_slice(&((10u16 << 12) | (slot - DATA) as u16).to_le_bytes());
    }
    let reloc_size = RDATA + rdata.len() as u32 - reloc_rva;

    let mut data = vec![0u8; 0x1000];
    let put32 = |data: &mut Vec<u8>, rva: u32, value: u32| {
        let at = (rva - DATA) as usize;
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put64 = |data: &mut Vec<u8>, rva: u32, value: u64| {
        let at = (rva - DATA) as usize;
        data[at..at + 8].copy_from_slice(&value.to_le_bytes());
    };
    let ptr = |rva: u32| BASE + u64::from(rva);
    put32(&mut data, import_table, 0x0f);
    put32(&mut data, linkage, 0x13);
    put64(&mut data, linkage + 4, ptr(init_rva));
    put64(&mut data, linkage + 12, ptr(init_rva));
    put32(&mut data, linkage + 28, 0x0000_0900);
    put64(&mut data, linkage + 32, ptr(header));
    put32(&mut data, header, 700);
    put64(&mut data, header + 4, ptr(str_name));
    put64(&mut data, header + 12, ptr(list_var));
    put32(&mut data, header + 80, 80);
    put64(&mut data, header + 124, ptr(mouse));
    put64(&mut data, header + 132, ptr(callback_rva));
    put64(&mut data, list_var, ptr(bg));

    // Background static, next list holds needle, string, icon.
    put32(&mut data, bg, 0);
    put32(&mut data, bg + 4, 100);
    put64(&mut data, bg + 48, ptr(next_bg));
    put64(&mut data, next_bg, ptr(needle));
    put64(&mut data, next_bg + 8, ptr(string));
    put64(&mut data, next_bg + 16, ptr(icon));
    // Needle pivot 128,128, ofs 8,8, source MODULE_VAR_NONE.
    put32(&mut data, needle, 1);
    put32(&mut data, needle + 4, 101);
    put32(&mut data, needle + 8, 64);
    put32(&mut data, needle + 12, 64);
    put32(&mut data, needle + 24, 4);
    put32(&mut data, needle + 28, 4);
    put32(&mut data, needle + 64, 1);
    put32(&mut data, needle + 76, u32::MAX);
    put64(&mut data, needle + 76 + 32, ptr(needle_cb));
    put64(&mut data, needle + 76 + 72, ptr(nonlinearity));
    // Nonlinearity: 0 at top, 100 right, 200 bottom.
    for (index, (x, y, value)) in [(64, 14, 0.0f64), (114, 64, 100.0), (64, 114, 200.0)]
        .iter()
        .enumerate()
    {
        let at = nonlinearity + index as u32 * 24;
        put32(&mut data, at, *x as u32);
        put32(&mut data, at + 4, *y as u32);
        put64(&mut data, at + 8, value.to_bits());
    }
    // String at 10,220, size 100x24, white on black.
    put32(&mut data, string, 2);
    put32(&mut data, string + 8, 5);
    put32(&mut data, string + 12, 100);
    put32(&mut data, string + 76, u32::MAX);
    put32(&mut data, string + 76 + 168, 100);
    put32(&mut data, string + 76 + 172, 24);
    put32(&mut data, string + 76 + 192, 0x00ff_ffff);
    put32(&mut data, string + 76 + 196, 0);
    put64(&mut data, string + 76 + 144, ptr(string_cb));
    // Icon strip at 200,10, two frames.
    put32(&mut data, icon, 4);
    put32(&mut data, icon + 4, 102);
    put32(&mut data, icon + 8, 90);
    put32(&mut data, icon + 12, 5);
    put32(&mut data, icon + 76, u32::MAX);
    put64(&mut data, icon + 76 + 32, ptr(icon_cb));
    put32(&mut data, icon + 76 + 60, 2);
    // Mouse rect: header entry plus one child. Layout in
    // element::mouse_rect; child covers the whole gauge.
    put32(&mut data, mouse, 0);
    let child = mouse + 64;
    put32(&mut data, child, 1);
    put32(&mut data, child + 4, 0);
    put32(&mut data, child + 8, 0);
    put32(&mut data, child + 12, 128);
    put32(&mut data, child + 16, 128);
    put32(&mut data, child + 20, 0x2000_0000);
    put64(&mut data, child + 40, ptr(mouse_cb));
    put32(&mut data, mouse + 128, 3);

    let mut bytes = assemble(
        code, rdata, data, entry_rva, 0, export_dir, reloc_rva, reloc_size,
    );
    // Resource directory is data directory index 2.
    let optional = 0x84 + 20;
    let at = optional + 112 + 2 * 8;
    bytes[at..at + 4].copy_from_slice(&resource_dir.to_le_bytes());
    bytes[at + 4..at + 8].copy_from_slice(&resource_size.to_le_bytes());
    // No imports in this fixture.
    let at = optional + 112 + 8;
    bytes[at..at + 8].copy_from_slice(&[0u8; 8]);
    bytes
}
