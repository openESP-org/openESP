//! exe.xml external application launch, opt-in only.
//!
//! MSFS launches external add-on programs from exe.xml
//! Launch.Addon entries (Name, Disabled, ManualLoad, Path,
//! CommandLine). Study-level aircraft such as Fenix run their
//! systems in such an external program and talk to the sim over
//! SimConnect. openESP never bundles or redistributes those
//! programs; the user installs their own, and openESP launches
//! only entries the user explicitly allowlisted by name, from
//! an absolute path that exists, with the command line split
//! without a shell. Children are killed when the launcher is
//! dropped, unless the user asked to leave them running.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalApp {
    pub name: String,
    pub disabled: bool,
    pub manual_load: bool,
    pub path: String,
    pub command_line: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitPolicy {
    KillOnExit,
    LeaveRunning,
}

/// Split a Windows-style command line without a shell: double
/// quotes group, backslash escapes a quote inside quotes.
pub fn split_command_line(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => quoted = !quoted,
            '\\' if quoted && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            ch if ch.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            ch => current.push(ch),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Validate one entry for launch: allowlisted by name, not
/// disabled, absolute path, file exists, .exe on Windows.
pub fn validate(app: &ExternalApp, allowlist: &[String]) -> Result<PathBuf, String> {
    if app.disabled {
        return Err(format!("{} is disabled in exe.xml", app.name));
    }
    if app.manual_load {
        return Err(format!("{} is ManualLoad in exe.xml", app.name));
    }
    if !allowlist
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(&app.name))
    {
        return Err(format!(
            "{} is not allowlisted; pass --allow-external {:?} to launch it",
            app.name, app.name
        ));
    }
    let path = PathBuf::from(&app.path);
    if !path.is_absolute() {
        return Err(format!(
            "{} path {:?} is not absolute; refusing to search PATH for it",
            app.name, app.path
        ));
    }
    if !path.is_file() {
        return Err(format!("{} path {:?} does not exist", app.name, app.path));
    }
    #[cfg(windows)]
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(format!("{} path {:?} is not an .exe", app.name, app.path));
    }
    Ok(path)
}

pub struct Launcher {
    children: Vec<(String, Child)>,
    policy: ExitPolicy,
}

impl Launcher {
    pub fn new(policy: ExitPolicy) -> Self {
        Self {
            children: Vec::new(),
            policy,
        }
    }

    /// Launch every allowlisted entry. Entries that fail
    /// validation or spawn are reported, never silently run.
    pub fn launch_all(
        &mut self,
        apps: &[ExternalApp],
        allowlist: &[String],
    ) -> Vec<(String, Result<(), String>)> {
        let mut results = Vec::new();
        for app in apps {
            let result = validate(app, allowlist).and_then(|path| self.launch(app, &path));
            results.push((app.name.clone(), result));
        }
        results
    }

    fn launch(&mut self, app: &ExternalApp, path: &Path) -> Result<(), String> {
        let args = app
            .command_line
            .as_deref()
            .map(split_command_line)
            .unwrap_or_default();
        let mut command = Command::new(path);
        command.args(&args);
        if let Some(parent) = path.parent() {
            command.current_dir(parent);
        }
        let child = command
            .spawn()
            .map_err(|error| format!("{} failed to start: {error}", app.name))?;
        eprintln!(
            "simconnect: launched external app {:?} from {:?}",
            app.name, path
        );
        self.children.push((app.name.clone(), child));
        Ok(())
    }

    pub fn running(&mut self) -> Vec<String> {
        let mut running = Vec::new();
        for (name, child) in &mut self.children {
            if matches!(child.try_wait(), Ok(None)) {
                running.push(name.clone());
            }
        }
        running
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        if self.policy == ExitPolicy::KillOnExit {
            for (name, child) in &mut self.children {
                if matches!(child.try_wait(), Ok(None)) {
                    let _ = child.kill();
                    let _ = child.wait();
                    eprintln!("simconnect: stopped external app {name:?}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, path: &str) -> ExternalApp {
        ExternalApp {
            name: name.into(),
            disabled: false,
            manual_load: false,
            path: path.into(),
            command_line: None,
        }
    }

    #[test]
    fn command_line_splits_without_a_shell() {
        assert_eq!(
            split_command_line(r#"-silent --profile "My Plane" plain"#),
            ["-silent", "--profile", "My Plane", "plain"]
        );
        assert!(split_command_line("").is_empty());
        assert_eq!(split_command_line(r#""a\"b" c"#), [r#"a"b"#, "c"]);
    }

    #[test]
    fn validation_requires_allowlist_and_absolute_existing_path() {
        let exe = std::env::current_exe().unwrap();
        let entry = app("Study App", &exe.to_string_lossy());
        assert!(validate(&entry, &[]).is_err());
        assert!(validate(&entry, &["study app".into()]).is_ok());
        let relative = app("Study App", "relative/app.exe");
        assert!(validate(&relative, &["Study App".into()]).is_err());
        let missing = app("Study App", "/definitely/not/here/app.exe");
        assert!(validate(&missing, &["Study App".into()]).is_err());
        let mut disabled = entry.clone();
        disabled.disabled = true;
        assert!(validate(&disabled, &["Study App".into()]).is_err());
    }
}
