//! esp-check validates aircraft and scenery packages with the same loaders
//! the simulator uses, and reports every failure it finds.

mod aircraft;
mod compat;
mod msfs;
mod report;
mod scenery;

use report::Report;
use std::{io::Write, path::PathBuf};

const USAGE: &str = "\
usage: esp-check [--fsx-root <path>] [--msfs] [--variant <n>] <path>...

Check aircraft folders, scenery folders, Prepar3D add-on.xml packages,
and BGL files. A folder
with aircraft.cfg or sim.cfg is checked as an aircraft (every variant);
any other folder is checked as scenery, using its Scenery directory when
present, matching the simulator's discovery.

options:
  --fsx-root <path>  simulator root for shared gauges, sounds and aliases
  --msfs             check MSFS Community packages (package, Community
                     folder, installed packages root, or UserCfg.opt)
  --variant <n>      check only aircraft variant n
  -h, --help         show this help

exit codes: 0 clean, 1 failures reported, 2 usage error.
Each package ends with a compatibility matrix: what it uses, and how
FSX, Prepar3D v3, v4.5, v5 and v6 and openESP handle it.
Warnings (omitted gauges, unresolved library GUIDs, missing panel or
sound) do not change the exit code.";

struct Options {
    paths: Vec<PathBuf>,
    fsx_root: Option<PathBuf>,
    msfs: bool,
    variant: Option<u32>,
}

fn parse_args(args: &[String]) -> Result<Option<Options>, String> {
    let mut paths = Vec::new();
    let mut fsx_root = None;
    let mut msfs = false;
    let mut variant = None;
    let mut only_paths = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if only_paths {
            paths.push(PathBuf::from(arg));
        } else if arg == "--" {
            only_paths = true;
        } else if arg == "-h" || arg == "--help" {
            return Ok(None);
        } else if arg == "--msfs" {
            msfs = true;
        } else if arg == "--variant" {
            let value = iter
                .next()
                .ok_or_else(|| "--variant needs a number".to_owned())?;
            variant = Some(
                value
                    .parse()
                    .map_err(|_| format!("--variant {value} is not a number"))?,
            );
        } else if let Some(value) = arg.strip_prefix("--variant=") {
            variant = Some(
                value
                    .parse()
                    .map_err(|_| format!("--variant {value} is not a number"))?,
            );
        } else if arg == "--fsx-root" {
            let value = iter
                .next()
                .ok_or_else(|| "--fsx-root needs a path".to_owned())?;
            if fsx_root.replace(PathBuf::from(value)).is_some() {
                return Err("--fsx-root given twice".to_owned());
            }
        } else if let Some(value) = arg.strip_prefix("--fsx-root=") {
            if value.is_empty() {
                return Err("--fsx-root needs a path".to_owned());
            }
            if fsx_root.replace(PathBuf::from(value)).is_some() {
                return Err("--fsx-root given twice".to_owned());
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(format!("unknown option {arg}"));
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    if paths.is_empty() {
        return Err("no paths given".to_owned());
    }
    if let Some(root) = &fsx_root
        && !root.is_dir()
    {
        return Err(format!("--fsx-root {} is not a directory", root.display()));
    }
    Ok(Some(Options {
        paths,
        fsx_root,
        msfs,
        variant,
    }))
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let options = match parse_args(args) {
        Ok(Some(options)) => options,
        Ok(None) => {
            let _ = writeln!(out, "{USAGE}");
            return 0;
        }
        Err(message) => {
            let _ = writeln!(err, "esp-check: {message}\n{USAGE}");
            return 2;
        }
    };
    let mut report = Report::new(out);
    for path in &options.paths {
        if options.msfs {
            msfs::check(&mut report, path);
        } else {
            check_path(
                &mut report,
                path,
                options.fsx_root.as_deref(),
                options.variant,
            );
        }
        report.print_matrix();
    }
    report.line(
        "",
        &format!(
            "summary: {} path(s) checked, {} failure(s), {} warning(s)",
            options.paths.len(),
            report.failures,
            report.warnings
        ),
    );
    if report.failures > 0 {
        report.line("", "result: failed");
        1
    } else {
        report.line("", "result: ok");
        0
    }
}

fn check_path(
    report: &mut Report,
    path: &std::path::Path,
    fsx_root: Option<&std::path::Path>,
    variant: Option<u32>,
) {
    if path.is_dir() {
        if esp_assets::aircraft_config_path(path).is_ok() {
            aircraft::check(report, path, fsx_root, variant);
        } else if esp_assets::resolve_path(path, "add-on.xml").is_ok_and(|xml| xml.is_file()) {
            scenery::check_addon(report, path, fsx_root);
        } else {
            scenery::check_folder(report, path, fsx_root);
        }
    } else if path.is_file() {
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("add-on.xml"))
        {
            scenery::check_addon(report, path, fsx_root);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bgl"))
        {
            scenery::check_file(report, path, fsx_root);
        } else {
            report.line("", &format!("path: {}", path.display()));
            report.failure("  ", "not an aircraft folder, scenery folder, or BGL file");
        }
    } else {
        report.line("", &format!("path: {}", path.display()));
        report.failure("  ", "path does not exist");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn parses_paths_and_fsx_root() {
        let options = parse_args(&args(&["--fsx-root=.", "a", "--", "-odd"]))
            .unwrap()
            .unwrap();
        assert_eq!(options.fsx_root.as_deref(), Some(std::path::Path::new(".")));
        assert_eq!(options.paths.len(), 2);
        assert!(parse_args(&args(&["--help"])).unwrap().is_none());
    }

    #[test]
    fn rejects_usage_errors() {
        for values in [
            vec![],
            vec!["--nope", "a"],
            vec!["--fsx-root"],
            vec!["--fsx-root="],
            vec!["--fsx-root", "/no/such/dir", "a"],
        ] {
            assert!(parse_args(&args(&values)).is_err(), "{values:?}");
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&args(&["--nope"]), &mut out, &mut err), 2);
        assert!(String::from_utf8(err).unwrap().contains("usage: esp-check"));
    }
}
