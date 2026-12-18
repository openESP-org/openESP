use esp_instruments::html::HtmlInstrument;
use esp_instruments::wasm::WasmModule;
use std::path::Path;

const SYNTH_WAT: &str = include_str!("synth.wat");

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("synthetic") {
        return synthetic(args.get(1).map(String::as_str).unwrap_or("lit-display.png"));
    }
    if args.first().map(String::as_str) == Some("html") {
        let package = Path::new(&args[1]);
        let html = Path::new(&args[2]);
        let mut instrument = HtmlInstrument::load(package, html, 512, 512)?;
        {
            let mut bank = instrument.bank.borrow_mut();
            bank.set_number('A', "AIRSPEED INDICATED", 250.0);
            bank.set_number('L', "A32NX_ELEC_DC_ESS_BUS_IS_POWERED", 1.0);
            bank.set_number('L', "A32NX_ELEC_DC_HOT_1_BUS_IS_POWERED", 1.0);
            bank.set_number('L', "A32NX_ELEC_DC_2_BUS_IS_POWERED", 1.0);
            bank.set_number('E', "ABSOLUTE TIME", 3600.0);
            bank.set_number('E', "ZULU TIME", 12.0 * 3600.0 + 34.0 * 60.0);
            bank.set_number('E', "TIME OF DAY", 1.0);
            bank.set_number('L', "A32NX_OVHD_INTLT_ANN", 1.0);
        }
        for _ in 0..30 {
            if let Err(error) = instrument.update(0.016) {
                println!("update error: {error:#}");
                break;
            }
        }
        println!("lit pixels: {}", instrument.canvas.lit_pixels());
        if let Some(out) = args.get(3) {
            let mut image = image::RgbaImage::new(512, 512);
            for y in 0..512 {
                for x in 0..512 {
                    image.put_pixel(x, y, image::Rgba(instrument.canvas.pixel(x, y)));
                }
            }
            image.save(out)?;
            println!("wrote {out}");
        }
        for line in instrument.log() {
            println!("{line}");
        }
        return Ok(());
    }
    for arg in &args {
        let path = Path::new(arg);
        let bytes = std::fs::read(path)?;
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let package = path.parent().unwrap();
        println!("== {name} {} bytes", bytes.len());
        match WasmModule::load(&bytes, &name, package, None, 512, 512) {
            Ok((mut module, report)) => {
                println!(
                    "imports {} callbacks {:?} module_init {}",
                    report.imports.len(),
                    report.gauge_callbacks,
                    report.exports.iter().any(|e| e == "module_init")
                );
                module
                    .state()
                    .bank
                    .set_number('A', "AIRSPEED INDICATED", 250.0);
                for cycle in 0..30 {
                    if let Err(error) = module.update(0.016) {
                        println!("update {cycle} error: {error:#}");
                        break;
                    }
                }
                match module.draw() {
                    Ok(()) => {
                        println!("draw ok, lit pixels {}", module.state().canvas.lit_pixels())
                    }
                    Err(error) => println!("draw error: {error:#}"),
                }
                let state = module.state();
                println!(
                    "L vars {} events {} commbus calls {}",
                    state.bank.entries('L').len(),
                    state.bank.events.len(),
                    state.commbus_calls.len()
                );
                for (name, value) in state.bank.entries('L').iter().take(20) {
                    println!("  L:{name} = {value:?}");
                }
                for line in &state.log {
                    println!("  {line}");
                }
                for trap in &state.traps {
                    println!("  trap: {trap}");
                }
            }
            Err(error) => println!("load failed: {error:#}"),
        }
    }
    Ok(())
}

fn synthetic(out: &str) -> anyhow::Result<()> {
    let dir = std::env::temp_dir();
    let (mut module, _) = WasmModule::load(
        SYNTH_WAT.as_bytes(),
        "synth.wasm",
        &dir,
        Some("synth"),
        256,
        256,
    )?;
    module
        .state()
        .bank
        .set_number('A', "AIRSPEED INDICATED", 250.0);
    for _ in 0..10 {
        module.update(0.016)?;
    }
    module.draw()?;

    let html = r#"<script type="text/html" id="Synth_Template">
        <div id="root">
          <div id="speed">--- KT</div>
          <canvas id="tape" width="256" height="60"></canvas>
          <div id="btn">PUSH</div>
        </div>
      </script>
      <link rel="stylesheet" href="synth.css" />
      <script type="text/html" import-script="synth.js"></script>"#;
    let package = std::env::temp_dir().join("openesp-synth-instrument");
    std::fs::create_dir_all(&package)?;
    std::fs::write(
        package.join("synth.css"),
        "#root { background-color: #001133; width: 256px; height: 256px; }
         #speed { color: #00ff88; font-size: 42px; text-align: center; }
         #btn { background-color: #224466; color: white; font-size: 20px; height: 40px; }",
    )?;
    std::fs::write(
        package.join("synth.js"),
        "class SynthGauge extends BaseInstrument {
           Update() {
             const speed = SimVar.GetSimVarValue('AIRSPEED INDICATED', 'knots');
             document.getElementById('speed').textContent = Math.round(speed) + ' KT';
             const ctx = document.getElementById('tape').getContext('2d');
             ctx.clearRect(0,0,256,60);
             ctx.fillStyle = '#ffcc00';
             ctx.fillRect(10, 10, speed / 2, 20);
             ctx.fillStyle = '#ffffff';
             ctx.font = '18px sans-serif';
             ctx.fillText('HTML PFD', 10, 38);
           }
         }
         registerInstrument('synth-gauge', SynthGauge);",
    )?;
    let mut instrument =
        HtmlInstrument::from_html(&package, &package.join("synth.html"), html, 256, 256)?;
    instrument
        .bank
        .borrow_mut()
        .set_number('A', "AIRSPEED INDICATED", 250.0);
    instrument.update(0.016)?;

    let mut image = image::RgbaImage::new(512, 256);
    for y in 0..256 {
        for x in 0..256 {
            image.put_pixel(x, y, image::Rgba(module.state().canvas.pixel(x, y)));
            image.put_pixel(x + 256, y, image::Rgba(instrument.canvas.pixel(x, y)));
        }
    }
    image.save(out)?;
    println!(
        "wrote {out}: wasm lit {} html lit {}",
        module.state().canvas.lit_pixels(),
        instrument.canvas.lit_pixels()
    );
    Ok(())
}
