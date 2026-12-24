// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Five-gate fix engine — gate functions.
//!
//! Each gate is a single, focused predicate: given the diagnosis (and a
//! few CLI options), either return `Ok(())` to advance the pipeline or
//! `Err(...)` to halt with a precise message.
//!
//! Gate ownership today:
//! - 1 (diff preview)       → `gate_diff_preview` (this task, 2.2)
//! - 2 (confidence floor)   → `gate_confidence_floor` (queued, 2.3)
//! - 3 (blast radius)       → `gate_blast_radius` (queued, 2.4)
//! - 4 (rollback ref)       → `gate_rollback_ref` (queued, 2.5)
//! - 5 (per-repo mutex)     → `gate_repo_mutex` (queued, 2.6)

use std::fs::File;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use aotf_core_types::ActionTier;
use aotf_diagnose::DiagnosisOutput;
use fs2::FileExt;

/// Gate 1 — diff preview (FR-23, FR-30, FR-31).
///
/// Render the diagnosis header and the unified-diff body to stdout so
/// the caller can see exactly what is about to be applied. Then require
/// explicit non-interactive consent before continuing — interactive
/// confirmation prompts are out of walking-skeleton scope; CI and
/// pre-push paths use `--non-interactive` (alias `--yes`).
///
/// Errors:
/// - `Err(...)` when no `suggested_diff` exists (nothing to apply).
/// - `Err(...)` when the caller hasn't passed `--non-interactive`.
pub fn gate_diff_preview(diagnosis: &DiagnosisOutput, non_interactive: bool) -> Result<()> {
    let Some(diff) = &diagnosis.suggested_diff else {
        bail!(
            "diagnose produced no suggested_diff for {} — nothing to apply",
            diagnosis.file.display()
        );
    };

    println!("--- diagnosis ---");
    println!("file:    {}", diagnosis.file.display());
    println!("line:    {}", diagnosis.line);
    println!("summary: {}", diagnosis.summary);
    println!();
    println!("--- suggested diff ---");
    print!("{diff}");
    if !diff.ends_with('\n') {
        println!();
    }
    println!();

    if !non_interactive {
        bail!("diff preview shown above; pass `--non-interactive` (alias `--yes`) to apply");
    }
    Ok(())
}

/// Gate 2 — confidence floor (FR-24).
///
/// Block applying a fix whose AOTF-computed confidence falls below the
/// configured floor. The override still proceeds but the audit trail
/// must reflect the bypass; that recording lives in the orchestrator
/// (task 2.10), not in this gate.
pub fn gate_confidence_floor(
    confidence: f64,
    min_confidence: f64,
    override_confidence: bool,
) -> Result<()> {
    if override_confidence {
        return Ok(());
    }
    if confidence < min_confidence {
        bail!(
            "confidence {confidence:.2} below configured floor {min_confidence:.2}; \
             pass `--override-confidence` to apply anyway"
        );
    }
    Ok(())
}

/// Count the distinct files touched by a unified diff.
///
/// Recognizes `diff --git a/X b/Y` (git format) — each such header marks
/// one file. Falls back to counting `+++ ` lines (skipping `/dev/null`,
/// which marks a deletion-half) for plain `diff -u` output. A diff with
/// neither form returns `0`.
pub fn count_files_in_diff(diff: &str) -> usize {
    let git_count = diff
        .lines()
        .filter(|l| l.starts_with("diff --git "))
        .count();
    if git_count > 0 {
        return git_count;
    }
    diff.lines()
        .filter(|l| l.starts_with("+++ ") && !l.contains("/dev/null"))
        .count()
}

/// Gate 3 — blast radius (FR-25).
///
/// Single-file diffs pass. Multi-file diffs require
/// `--override-blast-radius` AND escalate the gatekeeper tier to
/// `EXECUTE_IRREVERSIBLE` — see [`tier_for_blast_radius`]. Empty diffs
/// (parser found zero files) bail.
pub fn gate_blast_radius(file_count: usize, override_blast_radius: bool) -> Result<()> {
    if file_count == 0 {
        bail!("diff parsed to zero files; cannot determine blast radius");
    }
    if file_count > 1 && !override_blast_radius {
        bail!(
            "multi-file diff touches {file_count} files; \
             pass `--override-blast-radius` to apply (this also escalates \
             the gatekeeper tier from EXECUTE_REVERSIBLE to EXECUTE_IRREVERSIBLE)"
        );
    }
    Ok(())
}

/// Map blast radius to the gatekeeper [`ActionTier`].
///
/// - `1` file ⇒ `EXECUTE_REVERSIBLE` (single-file fix; rollback ref tag in
///   gate 4 makes this safe).
/// - `> 1` files ⇒ `EXECUTE_IRREVERSIBLE` (the walking-skeleton policy
///   denies; FR-106 consent token is needed to unlock).
/// - `0` files is a programmer error reachable only if `gate_blast_radius`
///   was bypassed; we still return REVERSIBLE rather than panicking so
///   the audit trail captures the wrong-shape input gracefully.
pub fn tier_for_blast_radius(file_count: usize) -> ActionTier {
    if file_count > 1 {
        ActionTier::ExecuteIrreversible
    } else {
        ActionTier::ExecuteReversible
    }
}

/// Compose the rollback tag name for a finding. Centralized so the
/// `aotf rollback` command (task 2.9) and the audit log payload share
/// exactly the same string.
pub fn rollback_tag_name(finding_id: &str) -> String {
    format!("aotf/rollback/{finding_id}")
}

/// Gate 5 — per-repo mutex (FR-27).
///
/// Acquires an exclusive `flock` on `<repo_dir>/.aotf/lock`. The
/// returned [`File`] is the lock guard; the caller must hold it for the
/// whole apply/verify span — dropping the file releases the lock.
///
/// Why a real OS file lock instead of a marker file: a crashed `aotf
/// fix` would leave a marker file behind and block every subsequent
/// run; advisory `flock` releases automatically on process exit even
/// after SIGKILL.
pub fn gate_repo_mutex(repo_dir: &Path) -> Result<File> {
    let aotf_dir = repo_dir.join(".aotf");
    std::fs::create_dir_all(&aotf_dir)
        .with_context(|| format!("create {aotf_dir:?} for fix lock"))?;
    let lock_path = aotf_dir.join("lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("open {lock_path:?} for fix lock"))?;
    file.try_lock_exclusive().map_err(|_| {
        anyhow::anyhow!(
            "another `aotf fix` is in progress in {} (lock at {})",
            repo_dir.display(),
            lock_path.display()
        )
    })?;
    Ok(file)
}

/// Gate 4 — rollback ref (FR-26).
///
/// Creates a git tag at HEAD named [`rollback_tag_name`]. The tag is the
/// hard restore point `git reset --hard <tag>` will use in
/// `aotf rollback` (task 2.9) and in the auto-rollback path (task 2.8).
///
/// Failure modes:
/// - `repo_dir` is not a git working tree → bail.
/// - The tag already exists (a previous fix attempt for the same finding
///   left it behind) → bail; the user can `git tag -d` to clean up
///   manually. We deliberately don't `-f` overwrite — the prior tag is
///   the safer rollback target, and silently moving it would corrupt
///   that.
pub fn gate_rollback_ref(repo_dir: &Path, finding_id: &str) -> Result<String> {
    let tag_name = rollback_tag_name(finding_id);
    let output = Command::new("git")
        .arg("tag")
        .arg(&tag_name)
        .arg("HEAD")
        .current_dir(repo_dir)
        .output()
        .with_context(|| format!("spawn `git tag` in {repo_dir:?}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "git tag {tag_name} failed (exit={:?}): {}",
            output.status.code(),
            stderr.trim()
        );
    }
    Ok(tag_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn diagnosis_with_diff() -> DiagnosisOutput {
        DiagnosisOutput {
            file: PathBuf::from("src/x.rs"),
            line: 10,
            summary: "wrong-type let binding".into(),
            suggested_diff: Some(
                "@@ -10,1 +10,1 @@\n-let x: i32 = \"bad\";\n+let x: &str = \"bad\";\n".into(),
            ),
            reasoning: "compiler said expected i32, got &str".into(),
        }
    }

    fn diagnosis_without_diff() -> DiagnosisOutput {
        DiagnosisOutput {
            file: PathBuf::from("src/x.rs"),
            line: 10,
            summary: "no fix available".into(),
            suggested_diff: None,
            reasoning: "no obvious local edit applies".into(),
        }
    }

    #[test]
    fn diff_present_and_non_interactive_passes() {
        gate_diff_preview(&diagnosis_with_diff(), true).expect("gate should pass");
    }

    #[test]
    fn diff_present_but_interactive_fails_with_actionable_message() {
        let err = gate_diff_preview(&diagnosis_with_diff(), false).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("--non-interactive") && msg.contains("--yes"),
            "message must point at the resolution: {msg}"
        );
    }

    #[test]
    fn no_diff_fails_regardless_of_consent() {
        let err = gate_diff_preview(&diagnosis_without_diff(), true).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("no suggested_diff") || msg.contains("nothing to apply"),
            "message must explain the absence: {msg}"
        );
    }

    // ---- gate 2 (confidence floor) ----

    #[test]
    fn confidence_at_or_above_floor_passes() {
        gate_confidence_floor(0.7, 0.7, false).expect("at-floor should pass");
        gate_confidence_floor(0.95, 0.7, false).expect("above-floor should pass");
    }

    #[test]
    fn confidence_below_floor_blocks_with_actionable_message() {
        let err = gate_confidence_floor(0.5, 0.7, false).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("0.50") && msg.contains("0.70"), "got: {msg}");
        assert!(
            msg.contains("--override-confidence"),
            "must point at override flag: {msg}"
        );
    }

    #[test]
    fn override_bypasses_floor() {
        gate_confidence_floor(0.0, 0.7, true).expect("override must always pass");
        gate_confidence_floor(-1.0, 0.7, true).expect("override is unconditional");
    }

    // ---- gate 3 (blast radius) ----

    const SINGLE_FILE_GIT_DIFF: &str =
        "diff --git a/src/x.rs b/src/x.rs\n--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
    const TWO_FILE_GIT_DIFF: &str = "diff --git a/src/x.rs b/src/x.rs\n--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/src/y.rs b/src/y.rs\n--- a/src/y.rs\n+++ b/src/y.rs\n@@ -1 +1 @@\n-c\n+d\n";
    const SINGLE_FILE_PLAIN_DIFF: &str = "--- src/x.rs\n+++ src/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
    const ADDED_FILE_PLAIN_DIFF: &str = "--- /dev/null\n+++ src/new.rs\n@@ -0,0 +1 @@\n+hello\n";

    #[test]
    fn count_files_in_git_diff_per_header() {
        assert_eq!(count_files_in_diff(SINGLE_FILE_GIT_DIFF), 1);
        assert_eq!(count_files_in_diff(TWO_FILE_GIT_DIFF), 2);
    }

    #[test]
    fn count_files_falls_back_to_plus_plus_plus_lines() {
        assert_eq!(count_files_in_diff(SINGLE_FILE_PLAIN_DIFF), 1);
        // `--- /dev/null` is not counted; only the `+++ src/new.rs` line.
        assert_eq!(count_files_in_diff(ADDED_FILE_PLAIN_DIFF), 1);
    }

    #[test]
    fn count_files_in_empty_or_useless_diff_is_zero() {
        assert_eq!(count_files_in_diff(""), 0);
        assert_eq!(count_files_in_diff("just some text\nno diff markers"), 0);
    }

    #[test]
    fn single_file_diff_passes_blast_radius_gate() {
        gate_blast_radius(1, false).expect("single-file diff must pass without override");
    }

    #[test]
    fn multi_file_diff_blocks_without_override() {
        let err = gate_blast_radius(3, false).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("3 files"), "got: {msg}");
        assert!(
            msg.contains("--override-blast-radius") && msg.contains("EXECUTE_IRREVERSIBLE"),
            "must explain the consequence: {msg}"
        );
    }

    #[test]
    fn multi_file_diff_passes_with_override() {
        gate_blast_radius(2, true).expect("override must let multi-file pass");
        gate_blast_radius(50, true).expect("override is unconditional regardless of count");
    }

    #[test]
    fn zero_file_diff_always_bails() {
        let err = gate_blast_radius(0, true).unwrap_err();
        assert!(err.to_string().contains("zero files"));
    }

    #[test]
    fn tier_escalates_only_when_multi_file() {
        assert_eq!(tier_for_blast_radius(0), ActionTier::ExecuteReversible);
        assert_eq!(tier_for_blast_radius(1), ActionTier::ExecuteReversible);
        assert_eq!(tier_for_blast_radius(2), ActionTier::ExecuteIrreversible);
        assert_eq!(tier_for_blast_radius(99), ActionTier::ExecuteIrreversible);
    }

    // ---- gate 4 (rollback ref) ----

    use std::process::Command as StdCommand;
    use tempfile::tempdir;

    /// Initialize a tiny git repo with a single committed file. Returns
    /// the repo path. Tests that need an HEAD to tag against use this.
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
                .expect("git");
            assert!(out.status.success(), "git {args:?} failed");
        }
        std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
        for args in [&["add", "a.txt"][..], &["commit", "-q", "-m", "seed"][..]] {
            let out = StdCommand::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?} failed");
        }
        dir
    }

    fn tag_exists(repo: &Path, name: &str) -> bool {
        let out = StdCommand::new("git")
            .args(["rev-parse", "--verify", "--quiet", name])
            .current_dir(repo)
            .output()
            .unwrap();
        out.status.success()
    }

    #[test]
    fn rollback_tag_name_uses_finding_id_under_aotf_namespace() {
        assert_eq!(rollback_tag_name("019e0001"), "aotf/rollback/019e0001");
    }

    #[test]
    fn gate_creates_tag_in_aotf_rollback_namespace() {
        let repo = init_repo();
        let tag = gate_rollback_ref(repo.path(), "019e0001").unwrap();
        assert_eq!(tag, "aotf/rollback/019e0001");
        assert!(tag_exists(repo.path(), &tag), "tag must exist on HEAD");
    }

    #[test]
    fn gate_fails_when_tag_already_exists() {
        let repo = init_repo();
        gate_rollback_ref(repo.path(), "dup").unwrap();
        let err = gate_rollback_ref(repo.path(), "dup").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("aotf/rollback/dup") && msg.contains("failed"),
            "got: {msg}"
        );
    }

    #[test]
    fn gate_fails_outside_a_git_repo() {
        let dir = tempdir().unwrap();
        let err = gate_rollback_ref(dir.path(), "no-repo").unwrap_err();
        assert!(err.to_string().contains("git tag"));
    }

    // ---- gate 5 (per-repo mutex) ----

    #[test]
    fn first_lock_succeeds_second_attempt_fails_while_held() {
        let dir = tempdir().unwrap();
        let _held = gate_repo_mutex(dir.path()).expect("first lock should succeed");
        let err = gate_repo_mutex(dir.path()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("another `aotf fix` is in progress"),
            "second attempt must surface a precise message: {msg}"
        );
        // The lock file path must be in the message so users can find it.
        assert!(msg.contains(".aotf/lock"), "got: {msg}");
    }

    #[test]
    fn lock_release_allows_subsequent_acquire() {
        let dir = tempdir().unwrap();
        {
            let _held = gate_repo_mutex(dir.path()).expect("first lock");
        } // drop releases the lock
        gate_repo_mutex(dir.path()).expect("re-lock after release should succeed");
    }

    #[test]
    fn gate_creates_aotf_dir_if_missing() {
        let dir = tempdir().unwrap();
        assert!(!dir.path().join(".aotf").exists());
        let _held = gate_repo_mutex(dir.path()).unwrap();
        assert!(dir.path().join(".aotf").is_dir(), ".aotf must be created");
        assert!(
            dir.path().join(".aotf/lock").is_file(),
            "lock file must exist"
        );
    }
}
