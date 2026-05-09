// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf diagnose` — risk assessment / per-finding diagnosis.
//!
//! Two shapes:
//!
//! - `aotf diagnose --pre-push` is the pre-push hook entry point. It is a
//!   no-op exit-0 in v0.0.2-alpha; Phase 1 follow-ups will replace the
//!   body with real risk assessment.
//! - `aotf diagnose <finding-id>` looks up the audit entry whose
//!   `finding_id` matches `<finding-id>`, reconstructs a [`Finding`] from
//!   it, runs the configured `BackendDriver` (env-selected), and prints
//!   the resulting [`DiagnosisOutput`] as pretty JSON.
//!
//! Driver selection:
//! - `AOTF_BACKEND=mock` ⇒ in-process [`MockDriver`] (deterministic).
//! - anything else ⇒ default [`ClaudeCodeDriver`] (subprocess).

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use aotf_core_types::{Finding, FindingId, FindingSource};
use aotf_diagnose::claude_code::ClaudeCodeDriver;
use aotf_diagnose::mock::MockDriver;
use aotf_diagnose::{BackendDriver, DiagnosisOutput};
use aotf_storage::{AuditEntry, Storage};

use crate::paths;

pub fn run(runtime_dir: &Path, pre_push: bool, finding_id: Option<String>) -> Result<()> {
    if pre_push && finding_id.is_some() {
        bail!("--pre-push and a finding id are mutually exclusive");
    }
    if pre_push {
        // FR-05/FR-14 walking-skeleton stub. Hook always allows the push.
        return Ok(());
    }
    let Some(id) = finding_id else {
        bail!("either --pre-push or a finding id is required");
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("build tokio runtime")?;
    rt.block_on(diagnose_finding(runtime_dir, &id))
}

async fn diagnose_finding(runtime_dir: &Path, finding_id: &str) -> Result<()> {
    let audit_db = paths::audit_db(runtime_dir);
    let storage = Storage::open_read_only(&audit_db)
        .with_context(|| format!("open audit db {audit_db:?} read-only"))?;
    let entries = storage.list(None).context("list audit entries")?;
    let entry = entries
        .iter()
        .find(|e| e.finding_id == finding_id)
        .ok_or_else(|| anyhow!("no audit entry found for finding id {finding_id}"))?;

    let finding = reconstruct_finding(entry);
    let output = run_driver(&finding).await?;
    let json = serde_json::to_string_pretty(&output).context("render output as JSON")?;
    println!("{json}");
    Ok(())
}

/// Build a [`Finding`] from a stored audit entry. The audit row carries
/// most of what the trait needs; the few missing fields (`source`,
/// `lamport`, `confidence`) are reconstructed defensively. Phase 2 will
/// extend the audit row schema if the diagnose CLI needs more fidelity.
fn reconstruct_finding(entry: &AuditEntry) -> Finding {
    let summary = if entry.reason.is_empty() {
        format!("audit entry id {}", entry.id)
    } else {
        entry.reason.clone()
    };
    Finding {
        id: FindingId(entry.finding_id.clone()),
        tier: entry.tier,
        // The audit row doesn't track the source; the CLI surface reports
        // Manual since the user is asking for a re-diagnose.
        source: FindingSource::Manual,
        summary: truncate_for_finding(summary),
        payload: entry.payload.clone(),
        created_at_micros: entry.created_micros,
        lamport: 0,
        confidence: 0.0,
    }
}

/// FR-105 cap: Finding::summary must be ≤ FINDING_SUMMARY_MAX chars. The
/// audit row's `reason` may be longer (no such cap there); truncate here.
fn truncate_for_finding(s: String) -> String {
    use aotf_core_types::FINDING_SUMMARY_MAX;
    if s.chars().count() <= FINDING_SUMMARY_MAX {
        return s;
    }
    let head: String = s.chars().take(FINDING_SUMMARY_MAX - 1).collect();
    format!("{head}…")
}

async fn run_driver(finding: &Finding) -> Result<DiagnosisOutput> {
    match std::env::var("AOTF_BACKEND").as_deref() {
        Ok("mock") => {
            let driver = MockDriver::deterministic();
            Ok(driver.diagnose(finding).await?)
        }
        _ => {
            let driver = ClaudeCodeDriver::new();
            Ok(driver.diagnose(finding).await?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aotf_core_types::ActionTier;
    use aotf_storage::{AuditDecision, NewAuditEntry};
    use serde_json::json;
    use tempfile::tempdir;

    fn seed(storage: &Storage, finding_id: &str, summary: &str) -> u64 {
        storage
            .append(NewAuditEntry {
                finding_id: finding_id.into(),
                tier: ActionTier::Draft,
                decision: AuditDecision::Allow,
                reason: summary.into(),
                created_micros: 12345,
                payload: json!({"hint": "from-test"}),
                approver: None,
                approver_reason: None,
                consent_token_id: None,
                assertion_hash: None,
            })
            .unwrap()
    }

    #[test]
    fn reconstruct_finding_carries_id_tier_payload() {
        let dir = tempdir().unwrap();
        let s = Storage::open(dir.path().join("audit.db")).unwrap();
        seed(&s, "019e1111-2222", "summary text");
        let entries = s.list(None).unwrap();
        let f = reconstruct_finding(&entries[0]);
        assert_eq!(f.id.0, "019e1111-2222");
        assert_eq!(f.tier, ActionTier::Draft);
        assert_eq!(f.summary, "summary text");
        assert_eq!(f.payload, json!({"hint": "from-test"}));
    }

    #[test]
    fn truncate_keeps_short_summary_unchanged() {
        let s = "short".to_string();
        assert_eq!(truncate_for_finding(s.clone()), s);
    }

    #[test]
    fn truncate_appends_ellipsis_to_long_summary() {
        use aotf_core_types::FINDING_SUMMARY_MAX;
        let long = "a".repeat(FINDING_SUMMARY_MAX + 50);
        let truncated = truncate_for_finding(long);
        // chars().count() because the ellipsis is multi-byte.
        assert_eq!(truncated.chars().count(), FINDING_SUMMARY_MAX);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn diagnose_finding_rejects_unknown_id() {
        let dir = tempdir().unwrap();
        // Open the storage to create the schema, then drop so the CLI
        // fn opens it read-only.
        let _ = Storage::open(dir.path().join("audit.db")).unwrap();

        let runtime_dir = dir.path();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(diagnose_finding(runtime_dir, "no-such-id"))
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("no audit entry"), "got: {msg}");
        assert!(msg.contains("no-such-id"), "got: {msg}");
    }

    #[test]
    fn diagnose_finding_runs_mock_driver_and_prints() {
        // AOTF_BACKEND=mock takes the in-process path; we just need to
        // confirm the function returns Ok for a known finding id when the
        // mock driver is selected. Captured stdout isn't asserted here —
        // that's covered end-to-end by Phase 3 dogfood scenario B.
        let dir = tempdir().unwrap();
        let s = Storage::open(dir.path().join("audit.db")).unwrap();
        seed(&s, "019e2222-3333", "for diagnose test");
        drop(s);

        // Set env for this test. AOTF_BACKEND is process-global; we
        // restore it after the call.
        let prior = std::env::var("AOTF_BACKEND").ok();
        // SAFETY: this test is single-threaded under cargo test for this
        // file (#[cfg(test)] tests in lib runs serially per binary).
        unsafe { std::env::set_var("AOTF_BACKEND", "mock") };

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = rt.block_on(diagnose_finding(dir.path(), "019e2222-3333"));

        // Restore env regardless of test result.
        unsafe {
            match prior {
                Some(v) => std::env::set_var("AOTF_BACKEND", v),
                None => std::env::remove_var("AOTF_BACKEND"),
            }
        }

        result.expect("diagnose with mock driver should succeed");
    }
}
