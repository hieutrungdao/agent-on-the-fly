// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! FR-105 AC.1 acceptance test.
//!
//! "A plugin attempting an EXECUTE_IRREVERSIBLE method without a prior gate
//! ALLOW must be rejected; the audit log must record decision=DENY."
//!
//! This drives the public `process_line` dispatcher (the same wire-level
//! entry point the gatekeeper uses for every connection), so it exercises
//! parse → tier classification → gate evaluation → audit append, exactly
//! the path a hostile or buggy plugin would traverse.

use aotf_core_types::ActionTier;
use aotf_gatekeeper::process_line;
use aotf_ipc_protocol::{JsonRpcRequest, methods};
use aotf_storage::{AuditDecision, Storage};
use serde_json::json;
use tempfile::tempdir;

#[test]
fn irreversible_without_consent_is_denied_and_audited() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).unwrap();

    let req = JsonRpcRequest::new(
        methods::GATE_EVALUATE,
        json!({"tier": "EXECUTE_IRREVERSIBLE", "findingId": "fr-105-ac-1"}),
        json!(42),
    );
    let line = serde_json::to_string(&req).unwrap();
    let resp = process_line(&line, &storage);

    assert!(
        resp.error.is_none(),
        "JSON-RPC layer should not error on a well-formed request: {:?}",
        resp.error
    );

    let result = resp
        .result
        .expect("expected a Decision result on a non-erroring response");
    assert_eq!(
        result.get("allow"),
        Some(&json!(false)),
        "EXECUTE_IRREVERSIBLE must be denied without a prior gate ALLOW"
    );

    let entries = storage.list(None).expect("audit list");
    assert_eq!(
        entries.len(),
        1,
        "exactly one audit entry must be written for the denied attempt"
    );
    let entry = &entries[0];
    assert_eq!(entry.tier, ActionTier::ExecuteIrreversible);
    assert_eq!(
        entry.decision,
        AuditDecision::Deny,
        "audit decision must be DENY for the denied IRREVERSIBLE attempt"
    );
    assert!(
        entry.reason.contains("FR-106") || entry.reason.contains("consent"),
        "audit reason should reference the consent-gate dependency: {:?}",
        entry.reason
    );
    assert_eq!(entry.finding_id, "fr-105-ac-1");
}

#[test]
fn many_irreversible_attempts_each_audited_independently() {
    // The audit-log record-per-attempt invariant: even a flood of denied
    // attempts must each produce its own DENY row. No coalescing, no silent
    // drops, no rate-limiting at the gate layer (rate-limiting belongs to
    // higher tiers per architecture.md).
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).unwrap();

    for i in 0..5 {
        let req = JsonRpcRequest::new(
            methods::GATE_EVALUATE,
            json!({"tier": "EXECUTE_IRREVERSIBLE", "findingId": format!("flood-{i}")}),
            json!(i as i64),
        );
        let line = serde_json::to_string(&req).unwrap();
        let resp = process_line(&line, &storage);
        assert!(resp.error.is_none(), "attempt {i} should not JSON-error");
    }

    let entries = storage.list(None).expect("audit list");
    assert_eq!(entries.len(), 5, "every attempt must produce one audit row");
    for entry in &entries {
        assert_eq!(entry.tier, ActionTier::ExecuteIrreversible);
        assert_eq!(entry.decision, AuditDecision::Deny);
    }
}
