use super::{
    LoadedModule, analyze,
    fixture::{synthetic_element_gauge, synthetic_gauge},
};
use esp_script::{Error, Host, Reference, Value};
use std::{collections::HashMap, path::Path};

#[derive(Default)]
struct TestHost {
    vars: HashMap<String, f64>,
    airspeed: f64,
}

impl Host for TestHost {
    fn read(&mut self, reference: &Reference) -> Result<Value, Error> {
        match reference.category {
            'A' if reference.name.eq_ignore_ascii_case("AIRSPEED INDICATED") => {
                Ok(Value::Number(if self.airspeed == 0.0 {
                    120.0
                } else {
                    self.airspeed
                }))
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

#[test]
fn element_chain_draws_and_needle_moves() {
    let bytes = synthetic_element_gauge();
    let mut module =
        LoadedModule::load_bytes(Path::new("elements.gau").to_path_buf(), &bytes).expect("load");
    assert!(module.has_gauge("elements"), "{:?}", module.log());
    let mut host = TestHost::default();
    module.set_canvas_size("elements", 128, 128);
    module.update_gauge("elements", &mut host);
    let image = module.canvas("elements").expect("canvas");
    // Static background.
    assert_eq!(image.get_pixel(5, 5).0, [20, 30, 90, 255]);
    // Icon frame 1 is the yellow half of the strip.
    assert_eq!(image.get_pixel(95, 10).0, [240, 220, 0, 255]);
    // String callback text on black box.
    let white = image
        .pixels()
        .filter(|pixel| pixel.0 == [255, 255, 255, 255])
        .count();
    assert!(white > 10, "string pixels: {white}");
    // Needle at 120 knots sits past horizontal, red below axis.
    let red = |image: &image::RgbaImage| {
        image
            .enumerate_pixels()
            .filter(|(_, _, pixel)| pixel.0 == [255, 0, 0, 255])
            .map(|(x, y, _)| (x as i32, y as i32))
            .collect::<Vec<_>>()
    };
    let before = red(&image);
    assert!(before.len() > 50, "needle pixels: {}", before.len());
    let tip_before = before.iter().max_by_key(|(x, y)| x + y).copied();

    // Slower airspeed swings the needle up.
    host.airspeed = 20.0;
    module.update_gauge("elements", &mut host);
    let image = module.canvas("elements").expect("canvas");
    let after = red(&image);
    assert!(after.len() > 50, "needle pixels: {}", after.len());
    let tip_after = after.iter().min_by_key(|(_, y)| *y).copied();
    assert_ne!(tip_before, tip_after, "needle did not move");

    // Mouse rect callback queues its key event.
    assert!(module.mouse("elements", 50, 50, 0x2000_0000, &mut host));
    assert_eq!(module.take_key_events(), [(0x1234, 7)]);
    // Outside the rect and wrong flags do not hit.
    assert!(!module.mouse("elements", 200, 50, 0x2000_0000, &mut host));
    assert!(!module.mouse("elements", 50, 50, 0x8000_0000, &mut host));
}

#[test]
fn pre_update_gates_to_18hz() {
    let bytes = synthetic_gauge();
    let mut module =
        LoadedModule::load_bytes(Path::new("synthetic.gau").to_path_buf(), &bytes).expect("load");
    let mut host = TestHost::default();
    module.set_canvas_size("synthetic", 256, 256);
    module.update_gauge_due("synthetic", &mut host, true);
    module.update_gauge_due("synthetic", &mut host, false);
    module.update_gauge_due("synthetic", &mut host, false);
    assert_eq!(host.vars.get("SYNTHETIC COUNT"), Some(&1.0));
    module.update_gauge_due("synthetic", &mut host, true);
    assert_eq!(host.vars.get("SYNTHETIC COUNT"), Some(&2.0));
}
