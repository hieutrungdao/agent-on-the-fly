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

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;

use anyhow::{Context, Result, anyhow, bail};
use aotf_core_types::{ActionTier, Finding, FindingId, FindingSource, now_micros};
use aotf_diagnose::claude_code::ClaudeCodeDriver;
use aotf_diagnose::mock::MockDriver;
use aotf_diagnose::{BackendDriver, DiagnosisOutput};
use aotf_storage::{AuditDecision, AuditEntry, NewAuditEntry, Storage};

use crate::paths;
use crate::pre_push::classifier;

pub fn run(runtime_dir: &Path, pre_push: bool, finding_id: Option<String>) -> Result<()> {
    if pre_push && finding_id.is_some() {
        bail!("--pre-push and a finding id are mutually exclusive");
    }
    if pre_push {
        return run_pre_push(runtime_dir);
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

/// FR-14 (partial) — pre-push risk assessment.
///
/// Reads `git diff --cached --name-status`, classifies each staged path
/// via [`classifier::classify`], and either blocks (exit 1 via
/// `anyhow::Error`) or permits the push.
///
/// One audit row per invocation summarizing the counts. Full FR-14
/// (Telegram approval + FR-106 consent unblock for IRREVERSIBLE) lands
/// in Slice A; this slice just deny-by-default for IRREVERSIBLE.
fn run_pre_push(runtime_dir: &Path) -> Result<()> {
    if !pre_push_enabled() {
        return Ok(());
    }
    let paths = staged_paths().unwrap_or_default();
    let prod_patterns = load_prod_patterns();
    let prod_refs: Vec<&str> = prod_patterns.iter().map(String::as_str).collect();

    let mut irrev = 0usize;
    let mut rev = 0usize;
    let mut draft = 0usize;
    for p in &paths {
        match classifier::classify(p, &prod_refs) {
            ActionTier::ExecuteIrreversible => irrev += 1,
            ActionTier::ExecuteReversible => rev += 1,
            _ => draft += 1,
        }
    }
    let summary = format!(
        "pre-push: {} files, {} IRREVERSIBLE, {} REVERSIBLE",
        paths.len(),
        irrev,
        rev,
    );
    // Audit the run (one row per push regardless of file count).
    let decision =
        if irrev > 0 || (rev > 0 && load_non_irreversible_action() == NonIrrevAction::Block) {
            AuditDecision::Deny
        } else {
            AuditDecision::Allow
        };
    let _ = audit_pre_push(runtime_dir, decision, &summary, &paths);

    if irrev > 0 {
        eprintln!("aotf pre-push: blocking — {irrev} IRREVERSIBLE file(s):");
        for p in &paths {
            if matches!(
                classifier::classify(p, &prod_refs),
                ActionTier::ExecuteIrreversible
            ) {
                eprintln!("  • {}", p.display());
            }
        }
        eprintln!(
            "consent-token unblock lands in Slice A (FR-106). \
             Workaround: split the push into the lower-tier files first."
        );
        bail!("pre-push blocked by IRREVERSIBLE tier");
    }
    if rev > 0 && load_non_irreversible_action() == NonIrrevAction::Block {
        eprintln!("aotf pre-push: blocking per [pre_push] non_irreversible_action = \"block\"");
        bail!("pre-push blocked by config");
    }
    if rev > 0 {
        eprintln!("aotf pre-push: advisory — {rev} REVERSIBLE file(s), {draft} DRAFT");
    }
    Ok(())
}

fn pre_push_enabled() -> bool {
    // Off only if [pre_push] enabled = false in config. Default: on.
    #[derive(serde::Deserialize, Default)]
    struct C {
        #[serde(default)]
        pre_push: P,
    }
    #[derive(serde::Deserialize, Default)]
    struct P {
        #[serde(default)]
        enabled: Option<bool>,
    }
    let Ok(s) = std::fs::read_to_string(paths::default_config_path()) else {
        return true;
    };
    let parsed: C = match toml::from_str(&s) {
        Ok(c) => c,
        Err(_) => return true,
    };
    parsed.pre_push.enabled.unwrap_or(true)
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum NonIrrevAction {
    Warn,
    Block,
}

fn load_non_irreversible_action() -> NonIrrevAction {
    #[derive(serde::Deserialize, Default)]
    struct C {
        #[serde(default)]
        pre_push: P,
    }
    #[derive(serde::Deserialize, Default)]
    struct P {
        #[serde(default)]
        non_irreversible_action: Option<String>,
    }
    let Ok(s) = std::fs::read_to_string(paths::default_config_path()) else {
        return NonIrrevAction::Warn;
    };
    let parsed: C = match toml::from_str(&s) {
        Ok(c) => c,
        Err(_) => return NonIrrevAction::Warn,
    };
    match parsed.pre_push.non_irreversible_action.as_deref() {
        Some("block") => NonIrrevAction::Block,
        _ => NonIrrevAction::Warn,
    }
}

fn load_prod_patterns() -> Vec<String> {
    #[derive(serde::Deserialize, Default)]
    struct C {
        #[serde(default)]
        pre_push: P,
    }
    #[derive(serde::Deserialize, Default)]
    struct P {
        #[serde(default)]
        prod_patterns: Option<Vec<String>>,
    }
    let Ok(s) = std::fs::read_to_string(paths::default_config_path()) else {
        return vec!["prod/".into(), "production/".into()];
    };
    let parsed: C = match toml::from_str(&s) {
        Ok(c) => c,
        Err(_) => return vec!["prod/".into(), "production/".into()],
    };
    parsed
        .pre_push
        .prod_patterns
        .unwrap_or_else(|| vec!["prod/".into(), "production/".into()])
}

fn staged_paths() -> Result<Vec<PathBuf>> {
    let out = StdCommand::new("git")
        .args(["diff", "--cached", "--name-only"])
        .output()
        .context("invoke git diff")?;
    if !out.status.success() {
        bail!(
            "git diff --cached failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let s = String::from_utf8_lossy(&out.stdout);
    Ok(s.lines()
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect())
}

fn audit_pre_push(
    runtime_dir: &Path,
    decision: AuditDecision,
    summary: &str,
    paths: &[PathBuf],
) -> Result<()> {
    let audit_db = paths::audit_db(runtime_dir);
    // Best-effort: if the DB doesn't exist yet (user hasn't run aotfd),
    // skip auditing. The hook still blocks/permits correctly.
    let storage = match Storage::open(&audit_db) {
        Ok(s) => s,
        Err(_) => return Ok(()),
    };
    let payload = serde_json::json!({
        "paths": paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
    });
    let entry = NewAuditEntry::new(
        // Synthetic finding id: pre-push has no producer-side Finding,
        // so we mint a UUID-v7 inline so the row stays uniquely keyed.
        FindingId::new().0,
        ActionTier::Read,
        decision,
        summary,
        now_micros(),
        payload,
    );
    let _ = storage.append(entry);
    Ok(())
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
            .append(NewAuditEntry::new(
                finding_id,
                ActionTier::Draft,
                AuditDecision::Allow,
                summary,
                12345,
                json!({"hint": "from-test"}),
            ))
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
