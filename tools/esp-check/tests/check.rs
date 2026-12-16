use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn run(paths: &[&Path]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_esp-check"))
        .args(paths)
        .output()
        .unwrap();
    let mut text = String::from_utf8(output.stdout).unwrap();
    text.push_str(&String::from_utf8(output.stderr).unwrap());
    (output.status.code().unwrap(), text)
}

fn write(path: &Path, contents: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// Smallest MDL the model loader accepts: an empty MDLD section.
fn minimal_mdl() -> Vec<u8> {
    let mut body = b"MDLX".to_vec();
    body.extend(b"MDLD");
    body.extend(0u32.to_le_bytes());
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((body.len() as u32).to_le_bytes());
    bytes.extend(body);
    bytes
}

fn aircraft(root: &Path, config: &str) {
    write(&root.join("aircraft.cfg"), config);
    write(&root.join("model/model.cfg"), "[models]\nnormal=test\n");
    write(&root.join("model/test.mdl"), minimal_mdl());
    write(
        &root.join("panel/panel.cfg"),
        "[VCockpit01]\nsize_mm=2,2\npixel_size=2,2\ntexture=$panel\ngauge00=pack!dial,0,0,2,2\n",
    );
    write(
        &root.join("panel/pack/dial.xml"),
        "<Gauge><Size X=\"2\" Y=\"2\"/></Gauge>",
    );
    write(&root.join("sound/sound.cfg"), "[fltsim]\n");
    std::fs::create_dir_all(root.join("texture")).unwrap();
}

const GOOD_CONFIG: &str = "\
[fltsim.0]
title=Test Plane
model=
panel=
sound=
texture=
[fltsim.1]
title=Test Plane Red
texture=red
";

fn good_aircraft(parent: &Path) -> PathBuf {
    let root = parent.join("plane");
    aircraft(&root, GOOD_CONFIG);
    std::fs::create_dir_all(root.join("texture.red")).unwrap();
    root
}

#[test]
fn clean_aircraft_exits_zero_and_reports_variants() {
    let temp = tempfile::tempdir().unwrap();
    let root = good_aircraft(temp.path());
    let (code, text) = run(&[&root]);
    assert_eq!(code, 0, "{text}");
    for expected in [
        "2 variant(s)",
        "variant 0: Test Plane",
        "variant 1: Test Plane Red",
        "exterior model: 0 node(s), 0 mesh(es)",
        "interior model: none",
        "panel:",
        "1 gauge(s)",
        "0 omitted gauge(s), 0 omitted element(s)",
        "sound: present",
        "result: ok",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
}

#[test]
fn broken_variant_is_reported_and_checking_continues() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("plane");
    aircraft(
        &root,
        "[fltsim.0]\ntitle=Broken\nmodel=missing\n[fltsim.1]\ntitle=Working\n",
    );
    let (code, text) = run(&[&root]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("variant 0 failed to load"), "{text}");
    assert!(text.contains("model.missing"), "{text}");
    assert!(text.contains("loaded: Working"), "{text}");
    assert!(text.contains("result: failed"), "{text}");
}

#[test]
fn malformed_aircraft_config_is_reported_and_next_path_checked() {
    let temp = tempfile::tempdir().unwrap();
    let broken = temp.path().join("broken");
    write(&broken.join("aircraft.cfg"), "[fltsim.0\ntitle=Broken\n");
    let good = good_aircraft(temp.path());
    let (code, text) = run(&[&broken, &good]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("aircraft.cfg"), "{text}");
    assert!(text.contains("loaded: Test Plane"), "{text}");
    assert!(text.contains("2 path(s) checked"), "{text}");
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn ident(value: &str) -> u32 {
    let mut encoded = 0u32;
    for byte in value.bytes() {
        let digit = match byte {
            b'0'..=b'9' => u32::from(byte - b'0') + 2,
            b'A'..=b'Z' => u32::from(byte - b'A') + 12,
            _ => panic!("unsupported ident character"),
        };
        encoded = encoded * 38 + digit;
    }
    encoded << 5
}

fn airport_payload() -> Vec<u8> {
    // Airport record with one runway and one parking stand.
    let mut record = vec![0u8; 56 + 44 + 44];
    put_u16(&mut record, 0, 0x003c);
    let size = record.len() as u32;
    put_u32(&mut record, 2, size);
    put_u32(&mut record, 12, 402_653_184); // longitude 0
    put_u32(&mut record, 16, 268_435_456); // latitude 0
    put_u32(&mut record, 40, ident("TEST"));
    let runway = 56;
    put_u16(&mut record, runway, 0x0004);
    put_u32(&mut record, runway + 2, 44);
    record[runway + 8] = 9;
    record[runway + 10] = 27;
    put_u32(&mut record, runway + 20, 402_653_184);
    put_u32(&mut record, runway + 24, 268_435_456);
    put_u32(&mut record, runway + 32, 2000f32.to_bits());
    put_u32(&mut record, runway + 36, 45f32.to_bits());
    let parking = runway + 44;
    put_u16(&mut record, parking, 0x003d);
    put_u32(&mut record, parking + 2, 44);
    put_u16(&mut record, parking + 6, 1);
    put_u32(&mut record, parking + 8 + 28, 402_653_184);
    put_u32(&mut record, parking + 8 + 32, 268_435_456);
    record
}

fn placed_payload(guid: [u8; 16]) -> Vec<u8> {
    let mut record = vec![0u8; 64];
    put_u16(&mut record, 0, 0x000b);
    put_u16(&mut record, 2, 64);
    put_u32(&mut record, 4, 402_653_184);
    put_u32(&mut record, 8, 268_435_456);
    record[44..60].copy_from_slice(&guid);
    put_u32(&mut record, 60, 1f32.to_bits());
    record
}

fn library_payload(guid: [u8; 16]) -> Vec<u8> {
    let model = minimal_mdl();
    let mut payload = guid.to_vec();
    payload.extend(24u32.to_le_bytes());
    payload.extend((model.len() as u32).to_le_bytes());
    payload.extend(model);
    payload
}

/// BGL with one subsection per section: (kind, class, record count, payload).
fn bgl(sections: &[(u32, u16, u32, Vec<u8>)]) -> Vec<u8> {
    let header = 56;
    let directories = header + sections.len() * 20;
    let mut payload_offset = directories + sections.len() * 16;
    let mut bytes = vec![0u8; payload_offset];
    put_u32(&mut bytes, 0, 0x19920201);
    put_u32(&mut bytes, 4, 56);
    put_u32(&mut bytes, 16, 0x08051803);
    put_u32(&mut bytes, 20, sections.len() as u32);
    for (index, (kind, class, count, payload)) in sections.iter().enumerate() {
        let section = header + index * 20;
        put_u32(&mut bytes, section, *kind);
        put_u16(&mut bytes, section + 4, *class);
        put_u32(&mut bytes, section + 8, 1);
        put_u32(&mut bytes, section + 12, (directories + index * 16) as u32);
        put_u32(&mut bytes, section + 16, 16);
        let directory = directories + index * 16;
        put_u32(&mut bytes, directory + 4, *count);
        put_u32(&mut bytes, directory + 8, payload_offset as u32);
        put_u32(&mut bytes, directory + 12, payload.len() as u32);
        payload_offset += payload.len();
        bytes.extend(payload);
    }
    bytes
}

fn good_bgl() -> Vec<u8> {
    let guid = [7u8; 16];
    bgl(&[
        (3, 1, 1, airport_payload()),
        (0x25, 1, 1, placed_payload(guid)),
        (0x2b, 5, 1, library_payload(guid)),
        (0x2e, 1, 1, vec![0u8; 20]),
    ])
}

#[test]
fn clean_scenery_folder_and_bgl_file_exit_zero() {
    let temp = tempfile::tempdir().unwrap();
    let addon = temp.path().join("addon");
    write(&addon.join("Scenery/airport.bgl"), good_bgl());
    std::fs::create_dir_all(addon.join("Texture")).unwrap();
    let (code, text) = run(&[&addon]);
    assert_eq!(code, 0, "{text}");
    for expected in [
        "1 BGL file(s)",
        "airports: 1 (1 runway(s), 1 parking stand(s), 0 helipad(s))",
        "TEST: 1 runway(s), 1 parking stand(s)",
        "exclusion rectangles: 1",
        "placed objects: 1 (1 library,",
        "model library: 1 model(s)",
        "result: ok",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
    let file = addon.join("Scenery/airport.bgl");
    let (code, text) = run(&[&file]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("scenery file:"), "{text}");
}

#[test]
fn malformed_bgl_is_reported_and_other_files_still_checked() {
    let temp = tempfile::tempdir().unwrap();
    let addon = temp.path().join("addon");
    write(&addon.join("Scenery/a_broken.bgl"), b"not a bgl".as_slice());
    write(&addon.join("Scenery/b_good.bgl"), good_bgl());
    let (code, text) = run(&[&addon]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("a_broken.bgl"), "{text}");
    assert!(text.contains("error:"), "{text}");
    assert!(text.contains("airports: 1"), "{text}");
    assert!(text.contains("result: failed"), "{text}");
}

#[test]
fn unsupported_bgl_header_warns_and_exits_zero() {
    let temp = tempfile::tempdir().unwrap();
    let addon = temp.path().join("addon");
    // FS9 ground BGL header, as in LOWK-APRON_GROUND.bgl.
    let mut legacy = vec![0x01, 0x00, 0xe0, 0x1b];
    legacy.resize(256, 0);
    write(&addon.join("Scenery/LOWK-APRON_GROUND.bgl"), legacy);
    write(&addon.join("Scenery/airport.bgl"), good_bgl());
    let (code, text) = run(&[&addon]);
    assert_eq!(code, 0, "{text}");
    for expected in [
        "skipping",
        "LOWK-APRON_GROUND.bgl: unsupported BGL header",
        "airports: 1",
        "BGL file with unsupported header (skipped)",
        "0 failure(s)",
        "result: ok",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
    assert!(!text.contains("error:"), "{text}");
}

#[test]
fn usage_errors_and_missing_paths() {
    let output = Command::new(env!("CARGO_BIN_EXE_esp-check"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("usage: esp-check")
    );
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    let (code, text) = run(&[&missing]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("path does not exist"), "{text}");
}

#[test]
fn addon_package_reports_components_and_checks_scenery() {
    let temp = tempfile::tempdir().unwrap();
    let package = temp.path().join("package");
    write(
        &package.join("Content/Airport/Scenery/airport.bgl"),
        good_bgl(),
    );
    std::fs::create_dir_all(package.join("Content/Airport/Texture")).unwrap();
    write(&package.join("Content/Effects/fx_test.fx"), "[Emitter.0]\n");
    write(
        &package.join("add-on.xml"),
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<SimBase.Document Type=\"AddOnXml\" version=\"5,0\" id=\"add-on\">\n  <AddOn.Name>Example</AddOn.Name>\n  <AddOn.Component><Category>Scenery</Category><Path>Content\\Airport</Path></AddOn.Component>\n  <AddOn.Component><Category>Effects</Category><Path>Content\\Effects</Path></AddOn.Component>\n  <AddOn.Component><Category>DLL</Category><Path>Content\\module.dll</Path></AddOn.Component>\n  <AddOn.Component><Category>Banana</Category><Path>Content\\Banana</Path></AddOn.Component>\n</SimBase.Document>\n",
    );
    write(&package.join("Content/module.dll"), b"MZ".as_slice());
    let (code, text) = run(&[&package]);
    assert_eq!(code, 0, "{text}");
    for expected in [
        "add-on package:",
        "name: Example, document version: 5,0, 4 component(s)",
        "component Scenery:",
        "airports: 1",
        "1 effect file(s)",
        "native module components are not loaded in-process",
        "unknown add-on component category Banana",
        "result: ok",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
}

fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

/// PV44 model with one PBR material carrying dropped trailing data, an
/// unknown section, and a BC7 diffuse texture.
fn pbr_mdl() -> Vec<u8> {
    pbr_mdl_textures([Some("diff.dds"), None, None, None])
}

fn pbr_mdl_textures(names: [Option<&str>; 4]) -> Vec<u8> {
    let mut text = vec![0u8; 64 * names.iter().flatten().count().max(1)];
    for (index, name) in names.iter().flatten().enumerate() {
        text[index * 64..index * 64 + name.len()].copy_from_slice(name.as_bytes());
    }
    let mut pbrm = vec![0u8; 184];
    for (word, value) in [
        (1, 1.0f32.to_bits()),
        (2, 1.0f32.to_bits()),
        (3, 1.0f32.to_bits()),
        (4, 1.0f32.to_bits()),
        (5, 0.5f32.to_bits()),
        (6, 0.5f32.to_bits()),
        (11, 0),
        (15, u32::MAX),
        (16, 7),
    ] {
        pbrm[word * 4..word * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut index = 0u32;
    for (slot, name) in names.iter().enumerate() {
        let value = if name.is_some() {
            let value = index;
            index += 1;
            value
        } else {
            u32::MAX
        };
        let word = 11 + slot;
        pbrm[word * 4..word * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut body = chunk(b"TEXT", &text);
    body.extend(chunk(b"PBRM", &pbrm));
    body.extend(chunk(b"WHAT", &[1, 2, 3]));
    let mut riff_body = b"PV44".to_vec();
    riff_body.extend(chunk(b"MDLD", &body));
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((riff_body.len() as u32).to_le_bytes());
    bytes.extend(riff_body);
    bytes
}

fn bc7_dds() -> Vec<u8> {
    dx10_dds(98, 16)
}

fn dx10_dds(format: u32, block: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; 128 + 20 + block];
    bytes[..4].copy_from_slice(b"DDS ");
    put_u32(&mut bytes, 4, 124);
    put_u32(&mut bytes, 8, 0x000a1007);
    put_u32(&mut bytes, 12, 4);
    put_u32(&mut bytes, 16, 4);
    put_u32(&mut bytes, 28, 1);
    put_u32(&mut bytes, 76, 32);
    put_u32(&mut bytes, 80, 4);
    bytes[84..88].copy_from_slice(b"DX10");
    put_u32(&mut bytes, 108, 0x401008);
    put_u32(&mut bytes, 128, format);
    put_u32(&mut bytes, 132, 3);
    put_u32(&mut bytes, 140, 1);
    bytes
}

#[test]
fn matrix_reports_pbr_bc7_and_dropped_v6_data() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("plane");
    aircraft(&root, "[fltsim.0]\ntitle=PBR Plane\n");
    write(&root.join("model/test.mdl"), pbr_mdl());
    write(&root.join("texture/diff.dds"), bc7_dds());
    let (code, text) = run(&[&root]);
    assert_eq!(code, 0, "{text}");
    for expected in [
        "compatibility matrix",
        "MDL form PV44",
        "PBR materials (PBRM)",
        "BC7 textures",
        "unknown MDL section WHAT",
        "warning: PBR materials carry data this loader drops",
        "warning: MDL section WHAT is preserved but not consumed",
        "result: ok",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
}

#[test]
fn matrix_reports_speedtree_and_unknown_bgl_sections() {
    let temp = tempfile::tempdir().unwrap();
    let addon = temp.path().join("addon");
    let bytes = bgl(&[
        (0x25, 1, 1, placed_payload([7u8; 16])),
        (0x99, 1, 1, vec![0u8; 4]),
    ]);
    write(&addon.join("Scenery/objects.bgl"), bytes);
    write(&addon.join("Scenery/oak.srt"), b"tree".as_slice());
    write(
        &addon.join("Texture/001332223121112an.agn"),
        b"autogen".as_slice(),
    );
    write(&addon.join("Texture/001b2su1.agn"), b"autogen".as_slice());
    write(
        &addon.join("Texture/RoofDescriptions.spb"),
        b"spb".as_slice(),
    );
    let (code, text) = run(&[&addon]);
    assert_eq!(code, 0, "{text}");
    for expected in [
        "compatibility matrix",
        "SpeedTree vegetation (.srt)",
        "autogen annotations (LOD13 .agn)",
        "land-class autogen annotations (.agn)",
        "autogen descriptions (.spb)",
        "warning: autogen annotations (.agn) place buildings",
        "BGL section kind 0x99",
        "warning: SpeedTree .srt vegetation is not rendered here",
        "warning: BGL section kind 0x99 is not decoded",
        "result: ok",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
}

#[test]
fn matrix_reports_png_signed_bc_and_bc6h_textures() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("plane");
    aircraft(&root, "[fltsim.0]\ntitle=PBR Plane\n");
    write(
        &root.join("model/test.mdl"),
        pbr_mdl_textures([
            Some("diff.png"),
            Some("metal.dds"),
            Some("normal.dds"),
            Some("emis.dds"),
        ]),
    );
    // 1x1 RGBA PNG.
    write(
        &root.join("texture/diff.png"),
        [
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207,
            192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
            96, 130,
        ],
    );
    write(&root.join("texture/metal.dds"), dx10_dds(95, 16));
    write(&root.join("texture/normal.dds"), dx10_dds(84, 16));
    write(&root.join("texture/emis.dds"), dx10_dds(81, 8));
    let (code, text) = run(&[&root]);
    assert_eq!(code, 0, "{text}");
    for expected in [
        "textures: 4 decoded",
        "PNG textures",
        "BC6H UF16 textures",
        "BC5 SNORM textures",
        "BC4 SNORM textures",
        "result: ok",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
}
