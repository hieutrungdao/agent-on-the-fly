// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf fix` — five-gate autonomous fix engine.
//!
//! Walking-skeleton scaffold. The orchestration shape is fixed here so the
//! incremental tasks 2.2–2.10 each land one piece without touching the
//! shell:
//!
//!   gate_diff_preview      (task 2.2 — FR-23, FR-30, FR-31)
//!   gate_confidence_floor  (task 2.3 — FR-24)
//!   gate_blast_radius      (task 2.4 — FR-25)
//!   gate_rollback_ref      (task 2.5 — FR-26)
//!   gate_repo_mutex        (task 2.6 — FR-27)
//!   apply_patch            (task 2.7)
//!   verify_after_apply     (task 2.8 — FR-33 auto-rollback)
//!   audit_decision         (task 2.10)
//!
//! `aotf rollback <finding-id>` (task 2.9) lives next door at
//! `crates/aotf-cli/src/commands/rollback.rs`.
//!
//! Today this entry point bails with a clear "not yet wired" message so
//! anyone discovering the command via `aotf --help` learns what to expect
//! and where the work is queued.

pub mod apply;
pub mod audit;
pub mod gates;
pub mod verify;

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use aotf_core_types::ActionTier;
use aotf_diagnose::DiagnosisOutput;
use aotf_storage::{AuditDecision, Storage};
use serde::Deserialize;
use serde_json::json;

use crate::paths;

/// FR-24 confidence floor when no config file overrides it.
const DEFAULT_MIN_CONFIDENCE: f64 = 0.7;

/// CLI-side options for `aotf fix`. Each `--override-*` flag corresponds
/// to a specific gate; gate functions interpret these once they land.
#[derive(Debug, Clone, Default)]
pub struct FixOptions {
    /// Non-interactive mode (`--yes`). Required for CI and pre-push paths;
    /// interactive runs always require a human ack at gate 1.
    pub non_interactive: bool,
    /// Permit applying a fix whose AOTF-computed confidence falls below
    /// the configured floor (gate 2). The override still produces an
    /// audit entry distinguishable from a regular allow.
    pub override_confidence: bool,
    /// Permit a multi-file diff (gate 3). Multi-file fixes also escalate
    /// the gatekeeper tier from REVERSIBLE to IRREVERSIBLE — under the
    /// walking-skeleton policy that always denies, so the override only
    /// matters once FR-106 lands.
    pub override_blast_radius: bool,
    /// Override the post-apply verify command. `None` means use
    /// `verify::DEFAULT_VERIFY_COMMAND` (`cargo build && cargo test`).
    /// Tests pass `Some("true")` / `Some("false")` to pin verify
    /// outcome deterministically without spawning real cargo.
    pub verify_command: Option<String>,
}

/// Public CLI entry point: discover the working git repo from the
/// process CWD, then delegate to [`run_in`].
pub fn run(runtime_dir: &Path, finding_id: &str, opts: FixOptions) -> Result<()> {
    let cwd = std::env::current_dir().context("get current_dir for git tag")?;
    run_in(runtime_dir, &cwd, finding_id, opts)
}

/// Orchestration body, parameterized on the git working tree
/// (`repo_dir`) so tests can isolate gate 4's `git tag` to a tempdir.
/// Loads the most recent decision for the finding and runs gates 1–4;
/// gate 5 + apply + verify + audit land incrementally per MVP-PROGRESS.md
/// tasks 2.6–2.10.
pub fn run_in(
    runtime_dir: &Path,
    repo_dir: &Path,
    finding_id: &str,
    opts: FixOptions,
) -> Result<()> {
    let decision = load_latest_decision(runtime_dir, finding_id)?;

    // Open the audit DB up front so gate-fail audits have somewhere
    // to write. (gatekeeper holds its own writer for diagnose rows;
    // SQLite WAL handles concurrent appenders.)
    let audit_db = paths::audit_db(runtime_dir);
    let storage = Storage::open(&audit_db)
        .with_context(|| format!("open audit db {audit_db:?} for fix outcome"))?;

    gates::gate_diff_preview(&decision.diagnosis, opts.non_interactive).inspect_err(|e| {
        audit::record_gate_failure(
            &storage,
            finding_id,
            ActionTier::ExecuteReversible,
            "gate 1: diff preview",
            e,
        );
    })?;

    let min_confidence = load_min_confidence();
    gates::gate_confidence_floor(
        decision.confidence,
        min_confidence,
        opts.override_confidence,
    )
    .inspect_err(|e| {
        audit::record_gate_failure(
            &storage,
            finding_id,
            ActionTier::ExecuteReversible,
            "gate 2: confidence floor",
            e,
        );
    })?;

    let diff = decision.diagnosis.suggested_diff.as_deref().unwrap_or("");
    let file_count = gates::count_files_in_diff(diff);
    gates::gate_blast_radius(file_count, opts.override_blast_radius).inspect_err(|e| {
        audit::record_gate_failure(
            &storage,
            finding_id,
            gates::tier_for_blast_radius(file_count),
            "gate 3: blast radius",
            e,
        );
    })?;
    let escalated_tier = gates::tier_for_blast_radius(file_count);

    // Walking-skeleton tier-escalation enforcement (FR-25 + FR-105).
    // The actual gatekeeper IPC call belongs in a follow-up that wires
    // gate.evaluate from inside `aotf fix`; until then the orchestrator
    // mirrors the gatekeeper's IRREVERSIBLE policy directly so the
    // multi-file path actually does deny rather than silently apply.
    if escalated_tier == ActionTier::ExecuteIrreversible {
        let err = anyhow!(
            "tier-escalation-deny: multi-file fix ({file_count} files) escalates to \
             EXECUTE_IRREVERSIBLE; walking-skeleton policy denies (FR-106 consent token \
             will unlock this path)"
        );
        audit::record_gate_failure(
            &storage,
            finding_id,
            escalated_tier,
            "tier-escalation-deny",
            &err,
        );
        return Err(err);
    }

    let rollback_tag = gates::gate_rollback_ref(repo_dir, finding_id).inspect_err(|e| {
        audit::record_gate_failure(
            &storage,
            finding_id,
            escalated_tier,
            "gate 4: rollback ref",
            e,
        );
    })?;

    // Held until run_in returns; dropping the file releases the flock.
    // Acquire AFTER the rollback tag so a same-finding-id retry can't
    // race past gate 4's "tag exists" guard while the previous attempt
    // is mid-apply.
    let _lock_guard = gates::gate_repo_mutex(repo_dir).inspect_err(|e| {
        audit::record_gate_failure(
            &storage,
            finding_id,
            escalated_tier,
            "gate 5: repo mutex",
            e,
        );
    })?;

    // Apply the patch. On failure, audit DENY, clean up the rollback
    // tag, and propagate.
    if let Err(e) = apply::apply_patch(repo_dir, diff) {
        audit::record(
            &storage,
            finding_id,
            escalated_tier,
            AuditDecision::Deny,
            "apply failed",
            json!({
                "phase": "apply",
                "files": file_count,
                "rollback_tag": rollback_tag,
                "error": e.to_string(),
            }),
        );
        let _ = apply::delete_rollback_tag(repo_dir, &rollback_tag);
        return Err(e);
    }

    // Post-apply verification (FR-33). On failure, audit auto-rollback
    // and reset the working tree.
    let verify_command = opts
        .verify_command
        .as_deref()
        .unwrap_or(verify::DEFAULT_VERIFY_COMMAND);
    if let Err(verify_err) = verify::verify_with_command(repo_dir, verify_command) {
        if let Err(rollback_err) = verify::rollback_to_tag(repo_dir, &rollback_tag) {
            audit::record(
                &storage,
                finding_id,
                escalated_tier,
                AuditDecision::Deny,
                "verify+rollback compound failure",
                json!({
                    "phase": "compound",
                    "verify_err": verify_err.to_string(),
                    "rollback_err": rollback_err.to_string(),
                    "rollback_tag": rollback_tag,
                }),
            );
            bail!(
                "verify failed AND auto-rollback failed; manual intervention required: \
                 verify={verify_err}; rollback={rollback_err}"
            );
        }
        audit::record(
            &storage,
            finding_id,
            escalated_tier,
            AuditDecision::Deny,
            "auto-rollback after verify failure",
            json!({
                "phase": "auto-rollback",
                "files": file_count,
                "rollback_tag": rollback_tag,
                "verify_err": verify_err.to_string(),
            }),
        );
        return Err(verify_err.context("auto-rolled back to pre-apply state"));
    }

    audit::record(
        &storage,
        finding_id,
        escalated_tier,
        AuditDecision::Allow,
        "fix applied",
        json!({
            "phase": "applied",
            "files": file_count,
            "rollback_tag": rollback_tag,
        }),
    );
    println!(
        "fix applied (finding={finding_id}, files={file_count}, \
         tier={tier}, rollback_tag={rollback_tag})",
        tier = escalated_tier.as_wire_str(),
    );
    Ok(())
}

/// The pieces of the most recent decision-log row gates need: the
/// diagnosis itself plus the AOTF-computed confidence value.
pub struct LoadedDecision {
    pub diagnosis: DiagnosisOutput,
    pub confidence: f64,
}

/// Look up the most recent decision-log row for `finding_id` and pull
/// out both the embedded [`DiagnosisOutput`] and the confidence value.
/// Mirrors the structure `dispatch_diagnose` writes: reason prefix
/// `"diagnose:"`, payload `{diagnosis, confidence}`.
fn load_latest_decision(runtime_dir: &Path, finding_id: &str) -> Result<LoadedDecision> {
    let db_path = paths::audit_db(runtime_dir);
    if !db_path.exists() {
        bail!(
            "no audit db at {} — run `aotf watch` to produce findings first",
            db_path.display()
        );
    }
    let storage = Storage::open_read_only(&db_path)
        .with_context(|| format!("open audit db {db_path:?} read-only"))?;
    let entries = storage.list(None).context("list audit entries")?;

    let entry = entries
        .iter()
        .rev() // newest-first lookup; Storage::list returns ascending id
        .find(|e| e.finding_id == finding_id && e.reason.starts_with("diagnose:"))
        .ok_or_else(|| {
            anyhow!(
                "no diagnose audit row found for finding {finding_id}; \
                 run `aotf diagnose {finding_id}` first"
            )
        })?;

    let diagnosis_value = entry
        .payload
        .get("diagnosis")
        .ok_or_else(|| anyhow!("audit row {} has no payload.diagnosis", entry.id))?;
    let diagnosis: DiagnosisOutput = serde_json::from_value(diagnosis_value.clone())
        .with_context(|| format!("decode payload.diagnosis on audit row {}", entry.id))?;

    let confidence = entry
        .payload
        .get("confidence")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    Ok(LoadedDecision {
        diagnosis,
        confidence,
    })
}

#[derive(Deserialize, Default)]
struct ConfigFile {
    #[serde(default)]
    fix: FixSection,
}

#[derive(Deserialize, Default)]
struct FixSection {
    /// FR-24 confidence floor. Optional; falls back to `DEFAULT_MIN_CONFIDENCE`.
    min_confidence: Option<f64>,
}

/// Read `~/.aotf/config.toml` and pull out `[fix].min_confidence`. Any
/// missing field, missing file, or unparsable TOML falls back to
/// [`DEFAULT_MIN_CONFIDENCE`] silently — the gate's only job is to find
/// a number to compare against, and a corrupt config shouldn't make
/// `aotf fix` impossible to invoke.
fn load_min_confidence() -> f64 {
    let path = paths::default_config_path();
    let Ok(content) = std::fs::read_to_string(&path) else {
        return DEFAULT_MIN_CONFIDENCE;
    };
    let parsed: ConfigFile = match toml::from_str(&content) {
        Ok(c) => c,
        Err(_) => return DEFAULT_MIN_CONFIDENCE,
    };
    parsed.fix.min_confidence.unwrap_or(DEFAULT_MIN_CONFIDENCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    use aotf_core_types::ActionTier;
    use aotf_storage::{AuditDecision, NewAuditEntry, Storage};
    use serde_json::json;
    use std::process::Command as StdCommand;
    use tempfile::tempdir;

    /// Initialize a tiny git repo with a single committed file. Returns
    /// the repo path. Tests that need an HEAD for gate 4's git tag use this.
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
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/x.rs"), "a\n").unwrap();
        for args in [
            &["add", "src/x.rs"][..],
            &["commit", "-q", "-m", "seed"][..],
        ] {
            let out = StdCommand::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?} failed");
        }
        dir
    }

    fn seed_diagnose_row(runtime_dir: &Path, finding_id: &str, with_diff: bool, confidence: f64) {
        let storage = Storage::open(paths::audit_db(runtime_dir)).unwrap();
        // Single-file diff in standard `diff -u` form so gate 3's
        // file counter sees exactly one file. Multi-file fixtures and
        // `+++ /dev/null` cases live in the gates::tests module.
        let diagnosis = if with_diff {
            json!({
                "file": "src/x.rs",
                "line": 7,
                "summary": "wrong type",
                "suggestedDiff": "--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1 +1 @@\n-a\n+b\n",
                "reasoning": "compiler said so",
            })
        } else {
            json!({
                "file": "src/x.rs",
                "line": 7,
                "summary": "wrong type",
                "reasoning": "compiler said so",
            })
        };
        storage
            .append(NewAuditEntry {
                finding_id: finding_id.into(),
                tier: ActionTier::Draft,
                decision: AuditDecision::Allow,
                reason: "diagnose: seeded".into(),
                created_micros: 1,
                payload: json!({"diagnosis": diagnosis, "confidence": confidence}),
                approver: None,
                approver_reason: None,
                consent_token_id: None,
                assertion_hash: None,
            })
            .unwrap();
    }

    #[test]
    fn run_bails_when_no_audit_db_exists() {
        let runtime = tempdir().unwrap();
        let repo = init_repo();
        let err = run_in(
            runtime.path(),
            repo.path(),
            "019e-test",
            FixOptions::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("no audit db"));
    }

    #[test]
    fn run_bails_when_no_diagnose_row_for_finding() {
        let runtime = tempdir().unwrap();
        let repo = init_repo();
        // Create the DB but seed a row for a different finding id.
        seed_diagnose_row(runtime.path(), "other-id", true, 0.8);
        let err = run_in(
            runtime.path(),
            repo.path(),
            "missing-id",
            FixOptions::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("no diagnose audit row"));
    }

    #[test]
    fn run_high_confidence_non_interactive_returns_ok_and_writes_allow_audit() {
        let runtime = tempdir().unwrap();
        let repo = init_repo();
        seed_diagnose_row(runtime.path(), "fix-me", true, 0.85);
        run_in(
            runtime.path(),
            repo.path(),
            "fix-me",
            FixOptions {
                non_interactive: true,
                verify_command: Some("true".into()),
                ..Default::default()
            },
        )
        .expect("end-to-end fix run should succeed");

        // Working tree got the patch.
        let body = std::fs::read_to_string(repo.path().join("src/x.rs")).unwrap();
        assert_eq!(body, "b\n", "patch should have been applied");

        // Audit log has one ALLOW row with the fix prefix.
        let s = aotf_storage::Storage::open_read_only(paths::audit_db(runtime.path())).unwrap();
        let rows = s.list(None).unwrap();
        let fix_rows: Vec<_> = rows
            .iter()
            .filter(|e| e.reason.starts_with("fix:"))
            .collect();
        assert_eq!(fix_rows.len(), 1, "exactly one fix outcome audited");
        assert_eq!(fix_rows[0].decision, AuditDecision::Allow);
        assert!(
            fix_rows[0].reason.contains("applied"),
            "audit reason must contain 'applied': {:?}",
            fix_rows[0].reason
        );

        // Task 2.12: tag retained on success. `aotf rollback fix-me` must
        // remain a valid escape hatch even after the fix succeeds.
        let tag_check = StdCommand::new("git")
            .args(["rev-parse", "--verify", "--quiet", "aotf/rollback/fix-me"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            tag_check.status.success(),
            "rollback tag must be retained after a successful fix"
        );
    }

    #[test]
    fn run_blocks_at_gate_2_when_confidence_below_floor() {
        let runtime = tempdir().unwrap();
        let repo = init_repo();
        seed_diagnose_row(runtime.path(), "low-conf", true, 0.4);
        let err = run_in(
            runtime.path(),
            repo.path(),
            "low-conf",
            FixOptions {
                non_interactive: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("0.40") && msg.contains("0.70"),
            "must show actual + floor: {msg}"
        );
        assert!(
            msg.contains("--override-confidence"),
            "must point at the override flag: {msg}"
        );

        // Task 2.11: gate-2 denial must produce one DENY audit row.
        let s = aotf_storage::Storage::open_read_only(paths::audit_db(runtime.path())).unwrap();
        let rows = s.list(None).unwrap();
        let fix_rows: Vec<_> = rows
            .iter()
            .filter(|e| e.reason.starts_with("fix:"))
            .collect();
        assert_eq!(fix_rows.len(), 1, "exactly one fix DENY row");
        assert_eq!(fix_rows[0].decision, AuditDecision::Deny);
        assert!(
            fix_rows[0].reason.contains("gate 2"),
            "reason must name the gate: {:?}",
            fix_rows[0].reason
        );

        // Task 2.11: the rollback ref tag must NOT exist — gate 4 is past
        // gate 2, so it never ran.
        let tag_check = StdCommand::new("git")
            .args(["rev-parse", "--verify", "--quiet", "aotf/rollback/low-conf"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            !tag_check.status.success(),
            "rollback tag must NOT exist when gate 2 blocks (gate 4 never ran)"
        );
    }

    #[test]
    fn run_advances_past_gate_2_when_override_confidence_is_set() {
        let runtime = tempdir().unwrap();
        let repo = init_repo();
        seed_diagnose_row(runtime.path(), "low-conf", true, 0.0);
        run_in(
            runtime.path(),
            repo.path(),
            "low-conf",
            FixOptions {
                non_interactive: true,
                override_confidence: true,
                verify_command: Some("true".into()),
                ..Default::default()
            },
        )
        .expect("override must let the run reach Ok");
    }

    /// Helper: read `git rev-parse HEAD` from a repo as a string.
    fn git_head_sha(repo: &Path) -> String {
        let out = StdCommand::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git rev-parse HEAD failed");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn verify_failure_auto_rolls_back_and_propagates_error() {
        // Apply succeeds (the diff matches the seeded src/x.rs); verify
        // is forced to fail; auto-rollback resets the working tree to
        // pre-apply state and the verify error is propagated.
        let runtime = tempdir().unwrap();
        let repo = init_repo();
        seed_diagnose_row(runtime.path(), "verify-fails", true, 0.85);

        // Task 2.13: capture HEAD before the run; we'll compare it to
        // the post-rollback HEAD to assert the rollback restored the
        // exact same commit (not just a content match).
        let pre_apply_head = git_head_sha(repo.path());

        let err = run_in(
            runtime.path(),
            repo.path(),
            "verify-fails",
            FixOptions {
                non_interactive: true,
                verify_command: Some("false".into()),
                ..Default::default()
            },
        )
        .unwrap_err();

        let msg = err.to_string();
        assert!(
            msg.contains("auto-rolled back") || msg.contains("verify"),
            "must surface verify failure: {msg}"
        );

        // FR-33: working tree restored to pre-apply state.
        let body = std::fs::read_to_string(repo.path().join("src/x.rs")).unwrap();
        assert_eq!(body, "a\n", "auto-rollback must restore src/x.rs to `a`");

        // Task 2.13: HEAD must match the pre-apply HEAD exactly.
        let post_rollback_head = git_head_sha(repo.path());
        assert_eq!(
            post_rollback_head, pre_apply_head,
            "auto-rollback must leave HEAD at the pre-apply commit"
        );

        // FR-66 audit: one DENY row with reason mentioning auto-rollback.
        let s = aotf_storage::Storage::open_read_only(paths::audit_db(runtime.path())).unwrap();
        let rows = s.list(None).unwrap();
        let fix_rows: Vec<_> = rows
            .iter()
            .filter(|e| e.reason.starts_with("fix:"))
            .collect();
        assert_eq!(fix_rows.len(), 1);
        assert_eq!(fix_rows[0].decision, AuditDecision::Deny);
        assert!(fix_rows[0].reason.contains("auto-rollback"));
    }

    #[test]
    fn run_with_diff_but_interactive_blocks_at_gate_one() {
        let runtime = tempdir().unwrap();
        let repo = init_repo();
        seed_diagnose_row(runtime.path(), "fix-me", true, 0.85);
        let err = run_in(
            runtime.path(),
            repo.path(),
            "fix-me",
            FixOptions {
                non_interactive: false,
                ..Default::default()
            },
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("--non-interactive"),
            "gate 1 should ask for --non-interactive: {msg}"
        );
    }

    #[test]
    fn run_denies_multi_file_with_tier_escalation_audit() {
        // Task 2.14: multi-file diff with --override-blast-radius lets
        // gate 3 pass; tier escalates to EXECUTE_IRREVERSIBLE which the
        // walking-skeleton policy denies. Asserts:
        //   - run_in returns Err with a tier-escalation message
        //   - one DENY audit row tagged with tier=EXECUTE_IRREVERSIBLE
        //   - no rollback tag is created (gate 4 never ran)
        let runtime = tempdir().unwrap();
        let repo = init_repo();

        // Seed a 2-file git-diff so count_files_in_diff returns 2.
        let multi_file_diff = "diff --git a/src/x.rs b/src/x.rs\n\
             --- a/src/x.rs\n+++ b/src/x.rs\n@@ -1 +1 @@\n-a\n+b\n\
             diff --git a/src/y.rs b/src/y.rs\n\
             new file mode 100644\n--- /dev/null\n+++ b/src/y.rs\n@@ -0,0 +1 @@\n+c\n";
        let storage = Storage::open(paths::audit_db(runtime.path())).unwrap();
        storage
            .append(NewAuditEntry {
                finding_id: "multi".into(),
                tier: ActionTier::Draft,
                decision: AuditDecision::Allow,
                reason: "diagnose: multi-file".into(),
                created_micros: 1,
                payload: json!({
                    "diagnosis": {
                        "file": "src/x.rs",
                        "line": 1,
                        "summary": "multi-file fix",
                        "suggestedDiff": multi_file_diff,
                        "reasoning": "two files",
                    },
                    "confidence": 0.95,
                }),
                approver: None,
                approver_reason: None,
                consent_token_id: None,
                assertion_hash: None,
            })
            .unwrap();
        drop(storage);

        let err = run_in(
            runtime.path(),
            repo.path(),
            "multi",
            FixOptions {
                non_interactive: true,
                override_blast_radius: true,
                verify_command: Some("true".into()),
                ..Default::default()
            },
        )
        .unwrap_err();

        let msg = err.to_string();
        assert!(
            msg.contains("EXECUTE_IRREVERSIBLE") && msg.contains("tier-escalation-deny"),
            "must surface tier escalation: {msg}"
        );

        // Audit: one DENY row, tier=ExecuteIrreversible, reason names the deny.
        let s = aotf_storage::Storage::open_read_only(paths::audit_db(runtime.path())).unwrap();
        let rows = s.list(None).unwrap();
        let fix_rows: Vec<_> = rows
            .iter()
            .filter(|e| e.reason.starts_with("fix:"))
            .collect();
        assert_eq!(fix_rows.len(), 1, "exactly one fix DENY row");
        assert_eq!(fix_rows[0].tier, ActionTier::ExecuteIrreversible);
        assert_eq!(fix_rows[0].decision, AuditDecision::Deny);
        assert!(
            fix_rows[0].reason.contains("tier-escalation-deny"),
            "reason must name the deny: {:?}",
            fix_rows[0].reason
        );

        // No rollback tag — gate 4 never ran.
        let tag_check = StdCommand::new("git")
            .args(["rev-parse", "--verify", "--quiet", "aotf/rollback/multi"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            !tag_check.status.success(),
            "no rollback tag for tier-escalated IRREVERSIBLE deny"
        );
    }

    #[test]
    fn apply_failure_cleans_up_rollback_tag() {
        let runtime = tempdir().unwrap();
        let repo = init_repo();
        // Seed a diff whose context line `WRONG` doesn't match the
        // committed `a\n` in src/x.rs — `git apply` will reject it.
        let storage = Storage::open(paths::audit_db(runtime.path())).unwrap();
        storage
            .append(NewAuditEntry {
                finding_id: "fail-fix".into(),
                tier: ActionTier::Draft,
                decision: AuditDecision::Allow,
                reason: "diagnose: bad fix".into(),
                created_micros: 1,
                payload: json!({
                    "diagnosis": {
                        "file": "src/x.rs",
                        "line": 1,
                        "summary": "wrong context",
                        "suggestedDiff": "--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1 +1 @@\n-WRONG\n+corrected\n",
                        "reasoning": "intentional mismatch",
                    },
                    "confidence": 0.9,
                }),
                approver: None,
                approver_reason: None,
                consent_token_id: None,
                assertion_hash: None,
            })
            .unwrap();

        let err = run_in(
            runtime.path(),
            repo.path(),
            "fail-fix",
            FixOptions {
                non_interactive: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("git apply failed"),
            "apply must fail: {err}"
        );

        // FR-26 "no rollback tag pollution": the tag created in gate 4
        // must be deleted before run_in returns the apply error.
        let tag_check = StdCommand::new("git")
            .args(["rev-parse", "--verify", "--quiet", "aotf/rollback/fail-fix"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            !tag_check.status.success(),
            "rollback tag must be cleaned up after apply failure"
        );

        // FR-66 audit: one DENY row with reason mentioning apply failure.
        let s = aotf_storage::Storage::open_read_only(paths::audit_db(runtime.path())).unwrap();
        let rows = s.list(None).unwrap();
        let fix_rows: Vec<_> = rows
            .iter()
            .filter(|e| e.reason.starts_with("fix:"))
            .collect();
        assert_eq!(fix_rows.len(), 1, "exactly one fix DENY row");
        assert_eq!(fix_rows[0].decision, AuditDecision::Deny);
        assert!(fix_rows[0].reason.contains("apply failed"));
    }
}
