use super::{LoadedModule, analyze, fixture::synthetic_gauge};
use esp_script::{Error, Host, Reference, Value};
use std::{collections::HashMap, path::Path};

#[derive(Default)]
struct TestHost {
    vars: HashMap<String, f64>,
}

impl Host for TestHost {
    fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
        match reference.category {
            'A' if reference.name.eq_ignore_ascii_case("AIRSPEED INDICATED") => {
                Ok(Value::Number(120.0))
            }
            'L' => Ok(Value::Number(
                self.vars
                    .get(&reference.name.to_ascii_uppercase())
                    .copied()
                    .unwrap_or(0.0),
            )),
            _ => Err(Error::Variable(reference.name.clone())),
        }
    }

    fn write(&mut self, reference: &Reference, value: Value) -> Result<(), Error> {
        match reference.category {
            'L' => {
                self.vars
                    .insert(reference.name.to_ascii_uppercase(), value.number()?);
                Ok(())
            }
            'K' => Ok(()),
            _ => Err(Error::Variable(reference.name.clone())),
        }
    }
}

#[test]
fn analyze_reports_missing_imports() {
    let report = analyze(&synthetic_gauge()).unwrap();
    assert!(report.executable, "{report:?}");
    assert_eq!(report.gauge_names, ["synthetic"]);
    assert!(
        report
            .missing_imports
            .iter()
            .any(|name| name.contains("DefinitelyMissingFunction")),
        "{report:?}"
    );
    assert!(report.resolved_imports > 5, "{report:?}");
}

#[test]
fn analyze_rejects_32_bit_modules() {
    let mut bytes = synthetic_gauge();
    // COFF machine to i386, optional magic to PE32.
    bytes[0x84..0x86].copy_from_slice(&0x014cu16.to_le_bytes());
    bytes[0x98..0x9a].copy_from_slice(&0x010bu16.to_le_bytes());
    // PE32 data directories start 16 bytes earlier than PE32+.
    let optional = 0x98;
    bytes.copy_within(optional + 112..optional + 112 + 16 * 8, optional + 96);
    bytes[optional + 92..optional + 96].copy_from_slice(&16u32.to_le_bytes());
    let report = analyze(&bytes).unwrap();
    assert!(!report.executable, "{report:?}");
}

#[test]
fn synthetic_gauge_loads_updates_and_draws() {
    let bytes = synthetic_gauge();
    let mut module =
        LoadedModule::load_bytes(Path::new("synthetic.gau").to_path_buf(), &bytes).expect("load");
    assert!(module.has_gauge("synthetic"));
    assert_eq!(module.missing_imports.len(), 1);

    let mut host = TestHost::default();
    module.set_canvas_size("synthetic", 256, 256);
    module.update_gauge("synthetic", &mut host);
    module.update_gauge("synthetic", &mut host);

    // module_init named variable and calculator code.
    assert_eq!(
        host.vars.get("SYNTHETIC INIT"),
        Some(&1.0),
        "{:?}",
        host.vars
    );
    assert_eq!(
        host.vars.get("SYNTHETIC CALC"),
        Some(&1.0),
        "{:?}",
        host.vars
    );
    // PRE_UPDATE counted twice and read airspeed via calculator.
    assert_eq!(
        host.vars.get("SYNTHETIC COUNT"),
        Some(&2.0),
        "{:?}",
        host.vars
    );
    assert_eq!(
        host.vars.get("SYNTHETIC AIRSPEED"),
        Some(&120.0),
        "{:?}",
        host.vars
    );
    // trigger_key_event queued for the app to dispatch.
    assert_eq!(
        module.take_key_events(),
        [(0x0001_0022, 0), (0x0001_0022, 0)]
    );
    // The missing import trapped by name instead of crashing.
    assert!(
        module
            .log()
            .iter()
            .any(|line| line.contains("DefinitelyMissingFunction")),
        "{:?}",
        module.log()
    );

    // PRE_DRAW painted the red rectangle and white text.
    let image = module.canvas("synthetic").expect("canvas");
    assert_eq!(image.get_pixel(50, 50).0, [255, 0, 0, 255]);
    let white = image
        .pixels()
        .filter(|pixel| pixel.0 == [255, 255, 255, 255])
        .count();
    assert!(white > 10, "text pixels: {white}");

    // Mouse rect is absent in the fixture; reported honestly.
    assert!(!module.mouse("synthetic", 10, 10, 1, &mut host));

    // Drop runs PRE_KILL, module_deinit and atexit handlers.
    drop(module);
}

/// Manual check against a real module, parse only:
/// OPENESP_TEST_GAUGE=/path/to/module.gau cargo test -p esp-assets analyze_real -- --ignored --nocapture
#[test]
#[ignore]
fn analyze_real_module() {
    let path = std::env::var("OPENESP_TEST_GAUGE").expect("set OPENESP_TEST_GAUGE");
    let bytes = std::fs::read(&path).unwrap();
    let report = analyze(&bytes).unwrap();
    println!("{path}: {report:#?}");
}
