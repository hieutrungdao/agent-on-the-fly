// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf rollback <finding-id>` — restore the working tree to the
//! rollback ref tag created by gate 4 of `aotf fix`.
//!
//! Per FR-29 the rollback runs *regardless of merge status* — it is the
//! escape hatch for a fix the user no longer wants, even after the fix
//! has been merged elsewhere. Internally it is a `git reset --hard
//! aotf/rollback/<finding-id>`; the heavy lifting lives in
//! [`crate::commands::fix::verify::rollback_to_tag`] and the tag name
//! comes from [`crate::commands::fix::gates::rollback_tag_name`] so the
//! `aotf fix` and `aotf rollback` paths share a single source of truth.

use std::path::Path;

use anyhow::{Context, Result};

use crate::commands::fix::gates::rollback_tag_name;
use crate::commands::fix::verify::rollback_to_tag;

/// Public CLI entry point — resolves the working tree from the process
/// CWD and delegates to [`run_in`].
pub fn run(finding_id: &str) -> Result<()> {
    let cwd = std::env::current_dir().context("get current_dir for rollback")?;
    run_in(&cwd, finding_id)
}

/// Body parameterized on the working tree so tests can isolate the
/// `git reset --hard` to a tempdir.
pub fn run_in(repo_dir: &Path, finding_id: &str) -> Result<()> {
    let tag = rollback_tag_name(finding_id);
    rollback_to_tag(repo_dir, &tag).with_context(|| format!("rollback finding {finding_id}"))?;
    println!("rolled back to {tag}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;
    use tempfile::tempdir;

    fn init_repo_with_tag(finding_id: &str) -> tempfile::TempDir {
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
        // Tag HEAD as the rollback target for `finding_id`.
        let tag = rollback_tag_name(finding_id);
        let out = StdCommand::new("git")
            .args(["tag", &tag, "HEAD"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "git tag {tag}");
        // Now move HEAD past the tag with a fresh commit so rollback
        // has somewhere to come back from.
        std::fs::write(dir.path().join("a.txt"), "after\n").unwrap();
        for args in [&["add", "a.txt"][..], &["commit", "-q", "-m", "later"][..]] {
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
    fn rollback_restores_working_tree_to_tag() {
        let repo = init_repo_with_tag("fid-1");
        // HEAD is "after"; rollback should restore to "before".
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "after\n"
        );

        run_in(repo.path(), "fid-1").expect("rollback should succeed");

        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "before\n",
            "working tree must be restored to pre-fix contents"
        );
    }

    #[test]
    fn rollback_unknown_finding_returns_error() {
        let repo = init_repo_with_tag("fid-2");
        let err = run_in(repo.path(), "no-such-finding").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("rollback finding no-such-finding"),
            "must mention the finding id: {msg}"
        );
    }

    #[test]
    fn rollback_outside_a_git_repo_returns_error() {
        let dir = tempdir().unwrap();
        let err = run_in(dir.path(), "anything").unwrap_err();
        assert!(err.to_string().contains("rollback"));
    }
}
