// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Post-apply verification and auto-rollback (FR-33).
//!
//! After `git apply` succeeds, the orchestrator re-runs the project's
//! verification command. Default is `cargo build && cargo test`; tests
//! and dogfood scenarios override via `FixOptions::verify_command` so
//! they can pin success/failure deterministically.
//!
//! On verification failure the orchestrator calls [`rollback_to_tag`]
//! to `git reset --hard` the working tree back to the rollback tag
//! gate 4 created — the user's repo returns to its pre-apply state
//! before the verify error is propagated.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// FR-33 default verification command.
pub const DEFAULT_VERIFY_COMMAND: &str = "cargo build && cargo test";

/// Run the verify command via `sh -c` so it can chain with `&&`. Returns
/// `Ok(())` on exit code 0; otherwise surfaces the captured stderr.
pub fn verify_with_command(repo_dir: &Path, command: &str) -> Result<()> {
    let output = Command::new("sh")
        .args(["-c", command])
        .current_dir(repo_dir)
        .output()
        .with_context(|| format!("spawn verify in {repo_dir:?}: {command}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "verify command failed (exit={:?}): {}",
            output.status.code(),
            stderr.trim()
        );
    }
    Ok(())
}

/// `git reset --hard <tag>`. Returns the tag to its rollback target so
/// the working tree matches HEAD after auto-rollback.
pub fn rollback_to_tag(repo_dir: &Path, tag: &str) -> Result<()> {
    let output = Command::new("git")
        .args(["reset", "--hard", tag])
        .current_dir(repo_dir)
        .output()
        .with_context(|| format!("spawn `git reset --hard {tag}` in {repo_dir:?}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "git reset --hard {tag} failed (exit={:?}): {}",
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
        std::fs::write(dir.path().join("a.txt"), "before\n").unwrap();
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

    #[test]
    fn verify_returns_ok_when_command_exits_zero() {
        let repo = init_repo();
        verify_with_command(repo.path(), "true").expect("`true` must succeed");
    }

    #[test]
    fn verify_returns_error_when_command_exits_nonzero() {
        let repo = init_repo();
        let err = verify_with_command(repo.path(), "false").unwrap_err();
        assert!(err.to_string().contains("verify command failed"));
    }

    #[test]
    fn rollback_resets_working_tree_to_tag() {
        let repo = init_repo();
        // Tag the seeded commit.
        let out = StdCommand::new("git")
            .args(["tag", "save-point"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(out.status.success());

        // Modify and commit so HEAD moves past the tag.
        std::fs::write(repo.path().join("a.txt"), "after\n").unwrap();
        for args in [&["add", "a.txt"][..], &["commit", "-q", "-m", "later"][..]] {
            let out = StdCommand::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(out.status.success());
        }
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "after\n"
        );

        rollback_to_tag(repo.path(), "save-point").unwrap();

        // Working tree restored.
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "before\n"
        );
    }

    #[test]
    fn rollback_to_missing_tag_surfaces_git_error() {
        let repo = init_repo();
        let err = rollback_to_tag(repo.path(), "nope/never").unwrap_err();
        assert!(err.to_string().contains("git reset"));
    }
}
