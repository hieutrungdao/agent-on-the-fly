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
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use aotf_core_types::ActionTier;
use aotf_storage::{AuditDecision, NewAuditEntry, Storage};
use serde_json::json;

use crate::commands::fix::gates::rollback_tag_name;
use crate::commands::fix::verify::rollback_to_tag;
use crate::paths;

/// Reason prefix for rollback audit rows; distinguishes them from
/// "fix:" and "diagnose:" prefixes elsewhere in the same audit_entry
/// table. (See `commands::fix::audit::FIX_REASON_PREFIX` for the same
/// pattern.)
const ROLLBACK_REASON_PREFIX: &str = "rollback:";

/// Public CLI entry point — resolves the working tree from the process
/// CWD and delegates to [`run_in`].
pub fn run(runtime_dir: &Path, finding_id: &str) -> Result<()> {
    let cwd = std::env::current_dir().context("get current_dir for rollback")?;
    run_in(runtime_dir, &cwd, finding_id)
}

/// Body parameterized on the working tree so tests can isolate the
/// `git reset --hard` to a tempdir. On success, appends one audit
/// row tagged "rollback:" with decision=ALLOW so the user has a
/// trail of every manual rollback they've performed.
pub fn run_in(runtime_dir: &Path, repo_dir: &Path, finding_id: &str) -> Result<()> {
    let tag = rollback_tag_name(finding_id);
    rollback_to_tag(repo_dir, &tag).with_context(|| format!("rollback finding {finding_id}"))?;

    // Audit-trail write. Failures are logged but not propagated: a
    // successful rollback must not be reported as failed because the
    // audit DB happened to be unwritable.
    if let Err(e) = write_audit_row(runtime_dir, finding_id, &tag) {
        tracing::warn!(error = %e, finding_id, "rollback audit write failed");
    }

    println!("rolled back to {tag}");
    Ok(())
}

fn write_audit_row(runtime_dir: &Path, finding_id: &str, tag: &str) -> Result<()> {
    let db_path = paths::audit_db(runtime_dir);
    let storage = Storage::open(&db_path)
        .with_context(|| format!("open audit db {db_path:?} for rollback row"))?;
    storage.append(NewAuditEntry {
        finding_id: finding_id.into(),
        tier: ActionTier::ExecuteReversible,
        decision: AuditDecision::Allow,
        reason: format!("{ROLLBACK_REASON_PREFIX} reset to {tag}"),
        created_micros: now_micros(),
        payload: json!({"phase": "manual-rollback", "rollback_tag": tag}),
        approver: None,
        approver_reason: None,
        consent_token_id: None,
        assertion_hash: None,
    })?;
    Ok(())
}

fn now_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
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

    fn fresh_runtime_dir() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        // Pre-create the audit DB so write_audit_row has somewhere to land.
        let _ = Storage::open(paths::audit_db(dir.path())).unwrap();
        dir
    }

    #[test]
    fn rollback_restores_working_tree_to_tag_and_writes_audit() {
        let repo = init_repo_with_tag("fid-1");
        let runtime = fresh_runtime_dir();
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "after\n"
        );

        run_in(runtime.path(), repo.path(), "fid-1").expect("rollback should succeed");

        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "before\n",
            "working tree must be restored to pre-fix contents"
        );

        // Audit row written.
        let s = Storage::open_read_only(paths::audit_db(runtime.path())).unwrap();
        let rows = s.list(None).unwrap();
        let rb_rows: Vec<_> = rows
            .iter()
            .filter(|e| e.reason.starts_with(ROLLBACK_REASON_PREFIX))
            .collect();
        assert_eq!(rb_rows.len(), 1);
        assert_eq!(rb_rows[0].finding_id, "fid-1");
        assert_eq!(rb_rows[0].decision, AuditDecision::Allow);
    }

    #[test]
    fn rollback_unknown_finding_returns_error() {
        let repo = init_repo_with_tag("fid-2");
        let runtime = fresh_runtime_dir();
        let err = run_in(runtime.path(), repo.path(), "no-such-finding").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("rollback finding no-such-finding"),
            "must mention the finding id: {msg}"
        );

        // No audit row on failure (rollback never succeeded).
        let s = Storage::open_read_only(paths::audit_db(runtime.path())).unwrap();
        let rows = s.list(None).unwrap();
        assert!(
            rows.iter()
                .all(|e| !e.reason.starts_with(ROLLBACK_REASON_PREFIX)),
            "no rollback audit row should be written on failure"
        );
    }

    #[test]
    fn rollback_outside_a_git_repo_returns_error() {
        let dir = tempdir().unwrap();
        let runtime = fresh_runtime_dir();
        let err = run_in(runtime.path(), dir.path(), "anything").unwrap_err();
        assert!(err.to_string().contains("rollback"));
    }
}
