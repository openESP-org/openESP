//! On-disk cache for raw weather responses. Offline fallback is
//! honest: cached data is used with its age shown, never silently
//! presented as live.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn file_for(dir: &Path, key: &str) -> PathBuf {
    let safe: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    dir.join(format!("{safe}.txt"))
}

/// Store a raw response with its fetch time as the first line.
pub fn store(dir: &Path, key: &str, body: &str) -> Result<()> {
    std::fs::create_dir_all(dir).context("creating weather cache")?;
    std::fs::write(file_for(dir, key), format!("{}\n{body}", now_unix()))
        .context("writing weather cache")
}

/// Load a cached response and its age in seconds.
pub fn load(dir: &Path, key: &str) -> Option<(String, i64)> {
    let text = std::fs::read_to_string(file_for(dir, key)).ok()?;
    let (stamp, body) = text.split_once('\n')?;
    let fetched: i64 = stamp.trim().parse().ok()?;
    Some((body.to_string(), (now_unix() - fetched).max(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_with_age() {
        let dir =
            std::env::temp_dir().join(format!("openesp-weather-cache-{}", std::process::id()));
        store(&dir, "metar/LTFG", "METAR LTFG test").unwrap();
        let (body, age) = load(&dir, "metar/LTFG").unwrap();
        assert_eq!(body, "METAR LTFG test");
        assert!(age < 60);
        assert!(load(&dir, "missing").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
