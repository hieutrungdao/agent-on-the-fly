// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Audit-log writes for the fix engine outcomes (FR-26 / FR-33 / FR-66).
//!
//! Three terminal kinds:
//!
//! - `Allow` — gates passed, patch applied, verify succeeded.
//! - `Deny` — apply failed (or future per-gate audit calls).
//! - `AutoRollback` — verify failed; the working tree was reset to the
//!   rollback tag.
//!
//! All three reuse the same `audit_entry` row shape; `reason` carries a
//! "fix:" prefix so [`crate::commands::decisions`] keeps showing only
//! the diagnose-prefixed rows and a future `aotf fix-history` command
//! can filter on its own prefix.
//!
//! IRREVERSIBLE-tier attempts that *ever* reach this module would
//! populate the FR-66 consent fields (approver, approver_reason,
//! consent_token_id, assertion_hash). Today the walking-skeleton
//! gatekeeper denies IRREVERSIBLE actions before they reach the
//! aotf-cli fix engine, so [`record`] always passes `None` — FR-106
//! wires the populating side.

use std::time::{SystemTime, UNIX_EPOCH};

use aotf_core_types::ActionTier;
use aotf_storage::{AuditDecision, NewAuditEntry, Storage};

/// `reason` prefix that distinguishes fix-engine rows from diagnose rows.
pub const FIX_REASON_PREFIX: &str = "fix:";

/// Append one fix-outcome audit row. Failures are logged via tracing
/// rather than propagated — the fix flow's correctness must not depend
/// on audit-write success (and a verify-then-rollback in flight should
/// still complete cleanly even if the audit DB is read-only).
pub fn record(
    storage: &Storage,
    finding_id: &str,
    tier: ActionTier,
    decision: AuditDecision,
    reason: &str,
    payload: serde_json::Value,
) {
    let entry = NewAuditEntry {
        finding_id: finding_id.into(),
        tier,
        decision,
        reason: format!("{FIX_REASON_PREFIX} {reason}"),
        created_micros: now_micros(),
        payload,
        // FR-66 IRREVERSIBLE consent fields. Walking-skeleton: always
        // None because no IRREVERSIBLE attempt currently reaches here
        // (gatekeeper policy denies first). FR-106 will route consent
        // tokens through and populate these.
        approver: None,
        approver_reason: None,
        consent_token_id: None,
        assertion_hash: None,
    };
    if let Err(e) = storage.append(entry) {
        tracing::warn!(error = %e, finding_id = %finding_id, "fix audit write failed");
    }
}

fn now_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// Convenience for the gate-fail path: record one DENY row tagged with
/// the gate name and the underlying error message. Used inside
/// `.map_err(|e| { audit::record_gate_failure(...); e })?` chains so
/// each gate's denial leaves a precise audit trail.
pub fn record_gate_failure(
    storage: &Storage,
    finding_id: &str,
    tier: ActionTier,
    gate_name: &str,
    err: &anyhow::Error,
) {
    record(
        storage,
        finding_id,
        tier,
        AuditDecision::Deny,
        gate_name,
        serde_json::json!({"phase": gate_name, "error": err.to_string()}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn record_appends_one_row_with_fix_prefix() {
        let dir = tempdir().unwrap();
        let s = Storage::open(dir.path().join("a.db")).unwrap();
        record(
            &s,
            "fid-1",
            ActionTier::ExecuteReversible,
            AuditDecision::Allow,
            "applied",
            json!({"phase": "applied"}),
        );
        let rows = s.list(None).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].reason.starts_with(FIX_REASON_PREFIX));
        assert!(rows[0].reason.contains("applied"));
    }

    #[test]
    fn record_writes_deny_with_tier_irreversible() {
        let dir = tempdir().unwrap();
        let s = Storage::open(dir.path().join("a.db")).unwrap();
        record(
            &s,
            "fid-2",
            ActionTier::ExecuteIrreversible,
            AuditDecision::Deny,
            "tier escalation",
            json!({"phase": "blast-radius"}),
        );
        let rows = s.list(None).unwrap();
        assert_eq!(rows[0].tier, ActionTier::ExecuteIrreversible);
        assert_eq!(rows[0].decision, AuditDecision::Deny);
        // FR-66 fields stay None until FR-106 lands.
        assert!(rows[0].approver.is_none());
        assert!(rows[0].consent_token_id.is_none());
    }

    #[test]
    fn record_swallows_storage_errors_silently() {
        // Open RW, drop the writable handle, reopen RO — append should fail
        // but record() must not panic or propagate.
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.db");
        let _ = Storage::open(&path).unwrap();
        let ro = Storage::open_read_only(&path).unwrap();
        record(
            &ro,
            "fid-3",
            ActionTier::ExecuteReversible,
            AuditDecision::Allow,
            "won't write",
            json!({}),
        );
        // Reaching this line means record() didn't propagate the SQLite
        // read-only error — exactly the contract.
    }
}
