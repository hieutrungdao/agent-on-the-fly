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

pub mod gates;

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use aotf_diagnose::DiagnosisOutput;
use aotf_storage::Storage;

use crate::paths;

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
}

/// Orchestration entry point. Loads the most recent diagnosis for the
/// finding and runs gate 1; gates 2–5 + apply + verify + audit land
/// incrementally per MVP-PROGRESS.md tasks 2.3–2.10.
pub fn run(runtime_dir: &Path, finding_id: &str, opts: FixOptions) -> Result<()> {
    let diagnosis = load_latest_diagnosis(runtime_dir, finding_id)?;

    gates::gate_diff_preview(&diagnosis, opts.non_interactive)?;

    bail!(
        "fix gates 2–5 + apply + verify queued in MVP-PROGRESS.md tasks 2.3–2.10 \
         (finding={finding_id} override_confidence={oc} override_blast_radius={obr})",
        oc = opts.override_confidence,
        obr = opts.override_blast_radius,
    )
}

/// Look up the most recent decision-log row for `finding_id` and decode
/// its embedded [`DiagnosisOutput`] payload. Mirrors the structure
/// `dispatch_diagnose` writes: `payload.diagnosis = DiagnosisOutput`,
/// `reason` starts with `"diagnose:"`.
fn load_latest_diagnosis(runtime_dir: &Path, finding_id: &str) -> Result<DiagnosisOutput> {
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

    let value = entry
        .payload
        .get("diagnosis")
        .ok_or_else(|| anyhow!("audit row {} has no payload.diagnosis", entry.id))?;
    serde_json::from_value(value.clone())
        .with_context(|| format!("decode payload.diagnosis on audit row {}", entry.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    use aotf_core_types::ActionTier;
    use aotf_storage::{AuditDecision, NewAuditEntry, Storage};
    use serde_json::json;
    use tempfile::tempdir;

    fn seed_diagnose_row(runtime_dir: &Path, finding_id: &str, with_diff: bool) {
        let storage = Storage::open(paths::audit_db(runtime_dir)).unwrap();
        let diagnosis = if with_diff {
            json!({
                "file": "src/x.rs",
                "line": 7,
                "summary": "wrong type",
                "suggestedDiff": "@@ -1 +1 @@\n-a\n+b\n",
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
                payload: json!({"diagnosis": diagnosis, "confidence": 0.5}),
                approver: None,
                approver_reason: None,
                consent_token_id: None,
                assertion_hash: None,
            })
            .unwrap();
    }

    #[test]
    fn run_bails_when_no_audit_db_exists() {
        let dir = tempdir().unwrap();
        let err = run(dir.path(), "019e-test", FixOptions::default()).unwrap_err();
        assert!(err.to_string().contains("no audit db"));
    }

    #[test]
    fn run_bails_when_no_diagnose_row_for_finding() {
        let dir = tempdir().unwrap();
        // Create the DB but seed a row for a different finding id.
        seed_diagnose_row(dir.path(), "other-id", true);
        let err = run(dir.path(), "missing-id", FixOptions::default()).unwrap_err();
        assert!(err.to_string().contains("no diagnose audit row"));
    }

    #[test]
    fn run_with_diff_and_non_interactive_advances_past_gate_one() {
        let dir = tempdir().unwrap();
        seed_diagnose_row(dir.path(), "fix-me", true);
        let err = run(
            dir.path(),
            "fix-me",
            FixOptions {
                non_interactive: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        // Gate 1 passes; we hit the "gates 2-5 queued" bail.
        let msg = err.to_string();
        assert!(
            msg.contains("queued") && msg.contains("2.3"),
            "should reach the 'queued' bail after gate 1: {msg}"
        );
    }

    #[test]
    fn run_with_diff_but_interactive_blocks_at_gate_one() {
        let dir = tempdir().unwrap();
        seed_diagnose_row(dir.path(), "fix-me", true);
        let err = run(
            dir.path(),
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
}
