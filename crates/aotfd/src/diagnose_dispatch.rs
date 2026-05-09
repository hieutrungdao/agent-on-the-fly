// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Diagnose-on-Finding dispatch.
//!
//! Bridges the file-watcher fan-out (`drain_findings` in main.rs) and the
//! `aotf-diagnose` crate. For each emitted Finding the daemon spawns a
//! diagnose task; on success it appends a Decision audit entry carrying
//! both the structured `DiagnosisOutput` and the AOTF-computed FR-18
//! confidence value. Timeouts fall back to detection-only (FR-63 /
//! NFR-R01): the Finding still reaches the audit log via the gatekeeper
//! but no Decision row is written.
//!
//! Driver selection is env-driven (`AOTF_BACKEND=mock` flips to the
//! in-process MockDriver, anything else picks ClaudeCodeDriver) so the
//! Phase 3 dogfood scenarios can exercise the full daemon path without a
//! real `claude-code` binary on PATH.

use std::time::{SystemTime, UNIX_EPOCH};

use aotf_core_types::{ActionTier, Finding};
use aotf_diagnose::claude_code::ClaudeCodeDriver;
use aotf_diagnose::mock::MockDriver;
use aotf_diagnose::{BackendDriver, DiagnoseError, DiagnosisOutput, compute_confidence};
use aotf_storage::{AuditDecision, NewAuditEntry, Storage};
use serde_json::json;

/// The two backends aotfd knows about. Concrete enum (not `dyn`) because
/// `BackendDriver`'s `impl Future + Send` return type isn't dyn-compatible
/// on stable Rust.
pub enum DriverChoice {
    ClaudeCode(ClaudeCodeDriver),
    Mock(MockDriver),
}

impl DriverChoice {
    /// Pick a backend from the `AOTF_BACKEND` env var.
    /// `mock` ⇒ deterministic [`MockDriver`]; anything else ⇒ default
    /// [`ClaudeCodeDriver`].
    pub fn from_env() -> Self {
        match std::env::var("AOTF_BACKEND").as_deref() {
            Ok("mock") => Self::Mock(MockDriver::deterministic()),
            _ => Self::ClaudeCode(ClaudeCodeDriver::new()),
        }
    }
}

impl BackendDriver for DriverChoice {
    // `async fn` is permitted in the trait *impl* (the async-fn-in-trait
    // lint targets the trait *def*, where it would erase the +Send bound).
    // Implementing as async fn here keeps the body readable and dodges
    // clippy::manual_async_fn that would fire on `async move { ... }`.
    async fn diagnose(&self, finding: &Finding) -> Result<DiagnosisOutput, DiagnoseError> {
        match self {
            Self::ClaudeCode(d) => d.diagnose(finding).await,
            Self::Mock(d) => d.diagnose(finding).await,
        }
    }
}

/// Run one diagnose-and-audit pass for a single Finding.
///
/// On Ok: append one [`NewAuditEntry`] with `decision = ALLOW`, tier =
/// `Draft`, payload = `{diagnosis, confidence}`. On Timeout: log and
/// return (FR-63 fallback to detection-only). On other errors: log and
/// return.
///
/// Generic over the driver so tests can substitute a `MockDriver`
/// directly without going through `DriverChoice`.
pub async fn dispatch_diagnose<D: BackendDriver>(driver: &D, storage: &Storage, finding: &Finding) {
    match driver.diagnose(finding).await {
        Ok(output) => {
            let confidence = walking_skeleton_confidence(&output);
            let payload = json!({
                "diagnosis": output,
                "confidence": confidence,
            });
            let entry = NewAuditEntry {
                finding_id: finding.id.0.clone(),
                tier: ActionTier::Draft,
                decision: AuditDecision::Allow,
                reason: format!("diagnose: {}", output.summary),
                created_micros: now_micros(),
                payload,
                approver: None,
                approver_reason: None,
                consent_token_id: None,
                assertion_hash: None,
            };
            if let Err(e) = storage.append(entry) {
                tracing::warn!(error = %e, finding = %finding.id, "audit append (diagnose) failed");
            }
        }
        Err(DiagnoseError::Timeout(d)) => {
            tracing::warn!(
                timeout = ?d,
                finding = %finding.id,
                "diagnose timed out — fallback to detection-only (FR-63)"
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, finding = %finding.id, "diagnose failed");
        }
    }
}

/// Walking-skeleton confidence: we don't have static-analysis or test
/// signals yet, so we set static = 1.0 (we did get a diagnosis at all),
/// test = 0.0 (no signal), and let the diff-complexity contribution
/// distinguish "no diff proposed" from "single-file diff".
///
/// Phase 2 replaces this with real signals from the static-analysis and
/// test-runner subsystems.
fn walking_skeleton_confidence(output: &DiagnosisOutput) -> f64 {
    let diff_complexity = if output.suggested_diff.is_some() {
        0.5
    } else {
        0.0
    };
    compute_confidence(1.0, 0.0, diff_complexity)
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
    use aotf_core_types::{FindingId, FindingSource};
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn finding(id: &str) -> Finding {
        Finding {
            id: FindingId(id.into()),
            tier: ActionTier::Draft,
            source: FindingSource::Manual,
            summary: format!("seed for {id}"),
            payload: json!({}),
            created_at_micros: 0,
            lamport: 0,
            confidence: 0.0,
        }
    }

    #[tokio::test]
    async fn success_path_appends_one_audit_entry_with_confidence() {
        let dir = tempdir().unwrap();
        let storage = Storage::open(dir.path().join("audit.db")).unwrap();
        let driver = MockDriver::fixed(DiagnosisOutput {
            file: PathBuf::from("src/x.rs"),
            line: 10,
            summary: "trouble".into(),
            suggested_diff: Some("@@ -1,1 +1,1 @@\n-bad\n+good\n".into()),
            reasoning: "because".into(),
        });

        dispatch_diagnose(&driver, &storage, &finding("019e0001")).await;

        let entries = storage.list(None).unwrap();
        assert_eq!(entries.len(), 1, "exactly one audit row written");
        let e = &entries[0];
        assert_eq!(e.finding_id, "019e0001");
        assert_eq!(e.tier, ActionTier::Draft);
        assert_eq!(e.decision, AuditDecision::Allow);
        assert!(e.reason.starts_with("diagnose: "));

        let payload = &e.payload;
        let confidence = payload
            .get("confidence")
            .and_then(|v| v.as_f64())
            .expect("confidence numeric");
        // walking-skeleton: static=1, test=0, diff=0.5 -> 0.4 + 0 + 0.1 = 0.5
        assert!((confidence - 0.5).abs() < 1e-9, "got {confidence}");
        assert!(payload.get("diagnosis").is_some());
    }

    #[tokio::test]
    async fn schema_mismatch_skips_audit() {
        let dir = tempdir().unwrap();
        let storage = Storage::open(dir.path().join("audit.db")).unwrap();
        let driver = MockDriver::schema_mismatch("missing field");

        dispatch_diagnose(&driver, &storage, &finding("019e0002")).await;

        let entries = storage.list(None).unwrap();
        assert!(
            entries.is_empty(),
            "no audit entry on diagnose error: got {entries:?}"
        );
    }

    #[tokio::test]
    async fn no_diff_yields_higher_confidence() {
        // Same backbone signals (static=1, test=0); diff_complexity=0
        // when no diff -> 0.4 + 0 + 0.2 = 0.6, which exceeds the 0.5
        // produced by the with-diff sample above. Pin this so a future
        // confidence-formula tweak that flips the relationship fires here.
        let dir = tempdir().unwrap();
        let storage = Storage::open(dir.path().join("audit.db")).unwrap();
        let driver = MockDriver::fixed(DiagnosisOutput {
            file: PathBuf::from("src/x.rs"),
            line: 10,
            summary: "no diff".into(),
            suggested_diff: None,
            reasoning: "static-only".into(),
        });

        dispatch_diagnose(&driver, &storage, &finding("019e0003")).await;

        let entries = storage.list(None).unwrap();
        assert_eq!(entries.len(), 1);
        let confidence = entries[0]
            .payload
            .get("confidence")
            .and_then(|v| v.as_f64())
            .unwrap();
        assert!((confidence - 0.6).abs() < 1e-9, "got {confidence}");
    }
}
