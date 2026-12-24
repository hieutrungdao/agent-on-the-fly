// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Daemon-side config loader.
//!
//! Reads `~/.aotf/config.toml` lazily on demand. Any I/O or parse error
//! falls back to the documented default — a corrupt config must not make
//! the daemon fail to start. CLI-side validation lives elsewhere.

use std::path::PathBuf;
use std::time::Duration;

use aotf_core_types::FindingSource;
use serde::Deserialize;

/// Default dedup window: 90 seconds (FR-10 plan).
pub const DEFAULT_DEDUP_WINDOW_SECS: u64 = 90;

#[derive(Deserialize, Default)]
struct ConfigFile {
    #[serde(default)]
    dedup: DedupSection,
    #[serde(default)]
    rate_limit: RateLimitSection,
}

#[derive(Deserialize, Default)]
struct DedupSection {
    /// FR-10 dedup window in seconds. Optional; falls back to
    /// [`DEFAULT_DEDUP_WINDOW_SECS`].
    window_secs: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RateLimitSection {
    #[serde(default)]
    file_tail: Option<BucketCfg>,
    #[serde(default)]
    docker_stdout: Option<BucketCfg>,
    #[serde(default)]
    manual: Option<BucketCfg>,
}

#[derive(Deserialize, Clone, Copy)]
struct BucketCfg {
    capacity: u32,
    refill_per_sec: u32,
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

/// Read `[rate_limit.<source>]` override or `None` if absent / corrupt.
/// Callers fall back to [`crate::rate_limit::default_limit_for`].
pub fn load_rate_limit_override(source: FindingSource) -> Option<(u32, u32)> {
    load_rate_limit_override_from(&default_config_path(), source)
}

fn load_rate_limit_override_from(
    path: &std::path::Path,
    source: FindingSource,
) -> Option<(u32, u32)> {
    let content = std::fs::read_to_string(path).ok()?;
    let parsed: ConfigFile = toml::from_str(&content).ok()?;
    let bucket = match source {
        FindingSource::FileTail => parsed.rate_limit.file_tail,
        FindingSource::DockerStdout => parsed.rate_limit.docker_stdout,
        FindingSource::Manual => parsed.rate_limit.manual,
    }?;
    Some((bucket.capacity, bucket.refill_per_sec))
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

    #[test]
    fn rate_limit_override_absent_returns_none() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, "[dedup]\nwindow_secs = 30\n").unwrap();
        assert_eq!(
            load_rate_limit_override_from(&p, FindingSource::FileTail),
            None
        );
    }

    #[test]
    fn rate_limit_override_present_returns_pair() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(
            &p,
            "[rate_limit.file_tail]\ncapacity = 50\nrefill_per_sec = 25\n",
        )
        .unwrap();
        assert_eq!(
            load_rate_limit_override_from(&p, FindingSource::FileTail),
            Some((50, 25))
        );
        // Other sources still None.
        assert_eq!(
            load_rate_limit_override_from(&p, FindingSource::DockerStdout),
            None
        );
    }

    #[test]
    fn rate_limit_override_corrupt_returns_none() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, "= not toml =").unwrap();
        assert_eq!(
            load_rate_limit_override_from(&p, FindingSource::FileTail),
            None
        );
    }
}
