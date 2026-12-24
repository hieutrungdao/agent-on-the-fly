// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Patch application + rollback-tag cleanup for the fix engine.
//!
//! Walking-skeleton scope (task 2.7):
//! - [`apply_patch`] feeds a unified diff to `git apply` from stdin and
//!   surfaces failure with the actual stderr.
//! - [`delete_rollback_tag`] removes the tag created in gate 4. Called
//!   from the orchestrator on apply failure so a failed attempt doesn't
//!   leave a stale `aotf/rollback/<finding-id>` tag behind.
//!
//! Phase 2 task 2.8 adds the post-apply verification + auto-rollback
//! loop on top of these primitives.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

/// Apply a unified diff via `git apply` (with `--whitespace=nowarn` so a
/// stray trailing-space line doesn't fail the apply on otherwise-clean
/// diffs). Returns `Ok(())` on a successful apply; on any non-zero exit
/// surfaces the captured stderr verbatim.
pub fn apply_patch(repo_dir: &Path, diff: &str) -> Result<()> {
    let mut child = Command::new("git")
        .args(["apply", "--whitespace=nowarn"])
        .current_dir(repo_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawn `git apply` in {repo_dir:?}"))?;

    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("git apply: stdin pipe missing"))?;
        stdin
            .write_all(diff.as_bytes())
            .context("write diff to `git apply` stdin")?;
        // Drop closes stdin so git sees EOF.
    }

    let output = child.wait_with_output().context("wait for `git apply`")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "git apply failed (exit={:?}): {}",
            output.status.code(),
            stderr.trim()
        );
    }
    Ok(())
}

/// Delete a git tag created by gate 4. Called when `apply_patch` fails so
/// the rollback tag doesn't pollute the user's repo for a fix that
/// never actually committed anything.
pub fn delete_rollback_tag(repo_dir: &Path, tag: &str) -> Result<()> {
    let output = Command::new("git")
        .args(["tag", "-d", tag])
        .current_dir(repo_dir)
        .output()
        .with_context(|| format!("spawn `git tag -d {tag}` in {repo_dir:?}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "git tag -d {tag} failed (exit={:?}): {}",
            output.status.code(),
            stderr.trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;
    use tempfile::tempdir;

    fn init_repo() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        for args in [
            &["init", "-q", "--initial-branch=main"][..],
            &["config", "user.email", "t@example.com"][..],
            &["config", "user.name", "T"][..],
        ] {
            let out = StdCommand::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
        }
        std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
        for args in [&["add", "a.txt"][..], &["commit", "-q", "-m", "seed"][..]] {
            let out = StdCommand::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
        }
        dir
    }

    fn tag_exists(repo: &Path, tag: &str) -> bool {
        StdCommand::new("git")
            .args(["rev-parse", "--verify", "--quiet", tag])
            .current_dir(repo)
            .output()
            .unwrap()
            .status
            .success()
    }

    #[test]
    fn clean_diff_applies_and_modifies_file() {
        let repo = init_repo();
        let diff = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-hello\n+goodbye\n";
        apply_patch(repo.path(), diff).unwrap();
        let body = std::fs::read_to_string(repo.path().join("a.txt")).unwrap();
        assert_eq!(body, "goodbye\n");
    }

    #[test]
    fn diff_with_wrong_context_fails_with_stderr() {
        let repo = init_repo();
        // Context line `WRONG` doesn't match the seeded `hello`.
        let diff = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-WRONG\n+goodbye\n";
        let err = apply_patch(repo.path(), diff).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("git apply failed"), "got: {msg}");
    }

    #[test]
    fn delete_existing_tag_succeeds() {
        let repo = init_repo();
        // Seed a tag manually.
        let out = StdCommand::new("git")
            .args(["tag", "aotf/rollback/x", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(tag_exists(repo.path(), "aotf/rollback/x"));

        delete_rollback_tag(repo.path(), "aotf/rollback/x").unwrap();
        assert!(!tag_exists(repo.path(), "aotf/rollback/x"));
    }

    #[test]
    fn delete_missing_tag_surfaces_git_error() {
        let repo = init_repo();
        let err = delete_rollback_tag(repo.path(), "aotf/rollback/never").unwrap_err();
        assert!(err.to_string().contains("failed"));
    }
}
