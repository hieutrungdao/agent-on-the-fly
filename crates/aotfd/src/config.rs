// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Daemon-side config loader.
//!
//! Reads `~/.aotf/config.toml` lazily on demand. Any I/O or parse error
//! falls back to the documented default — a corrupt config must not make
//! the daemon fail to start. CLI-side validation lives elsewhere.

use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

/// Default dedup window: 90 seconds (FR-10 plan).
pub const DEFAULT_DEDUP_WINDOW_SECS: u64 = 90;

#[derive(Deserialize, Default)]
struct ConfigFile {
    #[serde(default)]
    dedup: DedupSection,
}

#[derive(Deserialize, Default)]
struct DedupSection {
    /// FR-10 dedup window in seconds. Optional; falls back to
    /// [`DEFAULT_DEDUP_WINDOW_SECS`].
    window_secs: Option<u64>,
}

/// Path of the user-level config file. Honors `$HOME`; falls back to
/// `./.aotf/config.toml` when `HOME` is unset (CI sandboxes do this).
pub fn default_config_path() -> PathBuf {
    match std::env::var("HOME") {
        Ok(home) => PathBuf::from(home).join(".aotf").join("config.toml"),
        Err(_) => PathBuf::from(".aotf").join("config.toml"),
    }
}

/// Read `[dedup].window_secs` or fall back to [`DEFAULT_DEDUP_WINDOW_SECS`].
pub fn load_dedup_window() -> Duration {
    let secs = load_dedup_window_from(&default_config_path());
    Duration::from_secs(secs)
}

fn load_dedup_window_from(path: &std::path::Path) -> u64 {
    let Ok(content) = std::fs::read_to_string(path) else {
        return DEFAULT_DEDUP_WINDOW_SECS;
    };
    let parsed: ConfigFile = match toml::from_str(&content) {
        Ok(c) => c,
        Err(_) => return DEFAULT_DEDUP_WINDOW_SECS,
    };
    parsed
        .dedup
        .window_secs
        .unwrap_or(DEFAULT_DEDUP_WINDOW_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn missing_file_returns_default() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("does-not-exist.toml");
        assert_eq!(load_dedup_window_from(&p), DEFAULT_DEDUP_WINDOW_SECS);
    }

    #[test]
    fn empty_file_returns_default() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, "").unwrap();
        assert_eq!(load_dedup_window_from(&p), DEFAULT_DEDUP_WINDOW_SECS);
    }

    #[test]
    fn corrupt_file_returns_default() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, "= this is not toml =").unwrap();
        assert_eq!(load_dedup_window_from(&p), DEFAULT_DEDUP_WINDOW_SECS);
    }

    #[test]
    fn missing_section_returns_default() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, "[notifications]\nenabled = false\n").unwrap();
        assert_eq!(load_dedup_window_from(&p), DEFAULT_DEDUP_WINDOW_SECS);
    }

    #[test]
    fn explicit_value_overrides_default() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, "[dedup]\nwindow_secs = 30\n").unwrap();
        assert_eq!(load_dedup_window_from(&p), 30);
    }
}
