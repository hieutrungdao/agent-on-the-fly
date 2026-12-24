// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf init` — create the config file, default watch directory, and
//! (when run inside a git repo) the pre-push hook scaffold.

use std::path::Path;

use anyhow::{Context, Result};

use crate::paths;

/// Pre-push hook body. Walking-skeleton stub that delegates to
/// `aotf diagnose --pre-push` when `aotf` is on PATH and is otherwise a
/// silent pass-through. Phase 1 task 1.7 wires real risk assessment into
/// the diagnose command; the hook itself stays this thin.
pub const PRE_PUSH_HOOK: &str = r#"#!/bin/sh
# AOTF pre-push hook (FR-05 / FR-14 partial).
# Delegates to `aotf diagnose --pre-push`, which classifies staged
# files by FR-105 tier and blocks on IRREVERSIBLE. Full FR-14
# (Telegram approval + FR-106 consent unblock) lands in Slice A.

if ! command -v aotf >/dev/null 2>&1; then
    # aotf is not on PATH — allow the push without diagnosis.
    exit 0
fi

exec aotf diagnose --pre-push "$@"
"#;

/// Default `config.toml` body. Walking-skeleton minimal config.
pub const DEFAULT_CONFIG: &str = r#"# AOTF configuration (v0.0.2-alpha)
# This file is read by the CLI and the daemon.

[watch]
# Directory to monitor for file events. Relative paths resolve against the
# directory that runs `aotf watch`.
dir = ".aotf-watch"

[notifications]
# Walking skeleton ships without notification adapters. Telegram + GitHub
# Actions adapters land in v0.0.3.
enabled = false

[dedup]
# FR-10 dedup window in seconds. Repeat (source, summary) findings within
# this window are recorded as SUPPRESSED and skip diagnose. Default 90.
window_secs = 90

# FR-11 per-source rate limit (token bucket). Each source gets its own
# bucket; on `Full` the finding is recorded as RATE_LIMITED and skipped.
# Uncomment to override the built-in defaults.
# [rate_limit.file_tail]
# capacity = 30
# refill_per_sec = 10
# [rate_limit.docker_stdout]
# capacity = 30
# refill_per_sec = 10
# [rate_limit.manual]
# capacity = 10
# refill_per_sec = 5
"#;

pub fn run(runtime_dir: &Path) -> Result<()> {
    // Ensure runtime + parent directories.
    std::fs::create_dir_all(runtime_dir)
        .with_context(|| format!("create runtime dir {runtime_dir:?}"))?;

    let config_path = paths::default_config_path();
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create config dir {parent:?}"))?;
    }
    if !config_path.exists() {
        std::fs::write(&config_path, DEFAULT_CONFIG)
            .with_context(|| format!("write {config_path:?}"))?;
        println!("wrote {}", config_path.display());
    } else {
        println!("kept existing {}", config_path.display());
    }

    // Watch dir in CWD.
    let watch_dir = std::env::current_dir()
        .context("get current_dir")?
        .join(".aotf-watch");
    std::fs::create_dir_all(&watch_dir)
        .with_context(|| format!("create watch dir {watch_dir:?}"))?;
    // Drop a README so users know what the directory is for.
    let readme = watch_dir.join("README.md");
    if !readme.exists() {
        std::fs::write(
            &readme,
            "This directory is monitored by aotfd. \
             Files dropped here generate audit entries via the gatekeeper.\n",
        )
        .with_context(|| format!("write {readme:?}"))?;
    }
    println!("watch dir ready: {}", watch_dir.display());

    let cwd = std::env::current_dir().context("get current_dir")?;
    install_pre_push_hook_in(&cwd)?;

    println!("runtime dir: {}", runtime_dir.display());
    println!("\nnext: run `aotf watch` to start the daemon.");
    Ok(())
}

/// Install the pre-push hook in `cwd/.git/hooks/`. Skips silently when
/// `cwd` is not a git working tree. Preserves any existing pre-push hook
/// (the user may have customized it; we never clobber).
pub fn install_pre_push_hook_in(cwd: &Path) -> Result<()> {
    let git_dir = cwd.join(".git");
    if !git_dir.is_dir() {
        // Plain dir: no .git, or .git is a file (worktree) — both
        // out of walking-skeleton scope. Skip without erroring so
        // `aotf init` is still useful in non-git workspaces.
        println!("skipped pre-push hook: not a git repository");
        return Ok(());
    }
    let hooks_dir = git_dir.join("hooks");
    std::fs::create_dir_all(&hooks_dir)
        .with_context(|| format!("create hooks dir {hooks_dir:?}"))?;
    let hook_path = hooks_dir.join("pre-push");
    if hook_path.exists() {
        println!("kept existing pre-push hook: {}", hook_path.display());
        return Ok(());
    }
    std::fs::write(&hook_path, PRE_PUSH_HOOK).with_context(|| format!("write {hook_path:?}"))?;
    #[cfg(unix)]
    set_executable(&hook_path)?;
    println!("installed pre-push hook: {}", hook_path.display());
    Ok(())
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)
        .with_context(|| format!("stat {path:?}"))?
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).with_context(|| format!("chmod {path:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn install_skips_when_not_a_git_repo() {
        let dir = tempdir().unwrap();
        install_pre_push_hook_in(dir.path()).unwrap();
        assert!(!dir.path().join(".git/hooks/pre-push").exists());
    }

    #[test]
    fn install_writes_executable_pre_push_hook() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
        install_pre_push_hook_in(dir.path()).unwrap();
        let hook = dir.path().join(".git/hooks/pre-push");
        assert!(hook.exists(), "hook must be created");
        let body = std::fs::read_to_string(&hook).unwrap();
        assert!(body.contains("aotf diagnose --pre-push"));
        assert!(body.starts_with("#!/bin/sh"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&hook).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "hook must be executable");
        }
    }

    #[test]
    fn install_preserves_existing_hook() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
        let hook = dir.path().join(".git/hooks/pre-push");
        std::fs::write(&hook, "# user customization\n").unwrap();
        install_pre_push_hook_in(dir.path()).unwrap();
        let body = std::fs::read_to_string(&hook).unwrap();
        assert_eq!(body, "# user customization\n");
    }

    #[test]
    fn hook_body_invokes_diagnose_pre_push() {
        assert!(PRE_PUSH_HOOK.contains("aotf diagnose --pre-push"));
        assert!(PRE_PUSH_HOOK.contains("exec "));
    }

    #[cfg(unix)]
    #[test]
    fn hook_exits_zero_when_aotf_missing() {
        // Run the hook body with PATH cleared so `command -v aotf`
        // fails; the early-exit guard must let the push through.
        use std::process::Command;
        let dir = tempdir().unwrap();
        let path = dir.path().join("pre-push");
        std::fs::write(&path, PRE_PUSH_HOOK).unwrap();
        set_executable(&path).unwrap();
        let out = Command::new("/bin/sh")
            .arg(&path)
            .env_clear()
            .env("PATH", "/nonexistent")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "hook must exit 0 when aotf is not on PATH; got {:?}, stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr),
        );
    }
}
