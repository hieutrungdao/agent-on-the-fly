// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Integration test for the Phase 1 diagnose flow.
//!
//! Exercises the full end-to-end path the daemon takes for each Finding:
//!
//!   Finding → dispatch_diagnose → MockDriver → audit_entry row
//!
//! and then re-reads the row through the same `Storage::list` API that
//! `audit.list` (and `aotf audit ls`) calls into. The unit tests inside
//! `diagnose_dispatch.rs` cover the same code paths; this one runs across
//! the integration-test boundary so a future split of dispatch_diagnose
//! into multiple modules can't accidentally drop a behavior on the floor.

use aotf_core_types::{ActionTier, Finding, FindingId, FindingSource};
use aotf_diagnose::DiagnosisOutput;
use aotf_diagnose::mock::MockDriver;
use aotf_storage::{AuditDecision, Storage};
use aotfd::diagnose_dispatch::dispatch_diagnose;
use serde_json::json;
use std::path::PathBuf;
use tempfile::tempdir;

fn finding(id: &str) -> Finding {
    Finding {
        id: FindingId(id.into()),
        tier: ActionTier::Draft,
        source: FindingSource::FileTail,
        summary: format!("integration test {id}"),
        payload: json!({"path": "/tmp/example.rs"}),
        created_at_micros: 1_111_111,
        lamport: 0,
        confidence: 0.0,
    }
}

#[tokio::test]
async fn finding_to_decision_round_trip_through_audit_list() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).expect("open storage");

    // Stage a deterministic mock that emits a single-file diff so the
    // confidence path actually exercises the `suggested_diff = Some(...)`
    // branch in dispatch_diagnose's walking-skeleton confidence helper.
    let driver = MockDriver::fixed(DiagnosisOutput {
        file: PathBuf::from("src/feature.rs"),
        line: 42,
        summary: "wrong-type let binding".into(),
        suggested_diff: Some(
            "@@ -10,1 +10,1 @@\n-let x: i32 = \"bad\";\n+let x: &str = \"bad\";\n".into(),
        ),
        reasoning: "compiler reported type mismatch".into(),
    });

    let f = finding("019e1111-aaaa-7000-8000-000000000001");
    dispatch_diagnose(&driver, &storage, &f).await;

    // Audit-side: read back through the same API audit.list IPC routes
    // through, then verify every promised field is present.
    let entries = storage.list(None).expect("audit list");
    assert_eq!(entries.len(), 1, "exactly one Decision row written");

    let row = &entries[0];
    assert_eq!(row.finding_id, f.id.0);
    assert_eq!(row.tier, ActionTier::Draft);
    assert_eq!(row.decision, AuditDecision::Allow);
    assert!(
        row.reason.starts_with("diagnose: "),
        "reason missing decision-log prefix: {:?}",
        row.reason
    );

    // Payload must carry both the structured DiagnosisOutput and the
    // AOTF-computed confidence value (FR-18). With static=1, test=0,
    // diff_complexity=0.5 the walking-skeleton helper emits 0.5.
    let confidence = row
        .payload
        .get("confidence")
        .and_then(|v| v.as_f64())
        .expect("confidence numeric");
    assert!((confidence - 0.5).abs() < 1e-9, "got {confidence}");

    let diagnosis = row.payload.get("diagnosis").expect("diagnosis present");
    assert_eq!(
        diagnosis.get("file").and_then(|v| v.as_str()),
        Some("src/feature.rs")
    );
    assert_eq!(diagnosis.get("line").and_then(|v| v.as_u64()), Some(42));
    assert!(
        diagnosis.get("suggestedDiff").is_some(),
        "diff carried through"
    );

    // Confidence-trail audit: an FR-66 IRREVERSIBLE attempt would have
    // populated approver / consent_token_id; a DRAFT-tier diagnose row
    // must not.
    assert!(row.approver.is_none());
    assert!(row.approver_reason.is_none());
    assert!(row.consent_token_id.is_none());
    assert!(row.assertion_hash.is_none());
}

#[tokio::test]
async fn diagnose_failure_does_not_write_audit_row() {
    // FR-93 degraded: if the mock returns SchemaMismatch, the daemon must
    // not fabricate a Decision entry. The audit log stays clean of the
    // failure (apart from the gate's own row, which this test isn't
    // exercising — only the diagnose path).
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).expect("open storage");
    let driver = MockDriver::schema_mismatch("missing field `summary`");

    dispatch_diagnose(
        &driver,
        &storage,
        &finding("019e1111-aaaa-7000-8000-000000000002"),
    )
    .await;

    let entries = storage.list(None).expect("audit list");
    assert!(
        entries.is_empty(),
        "no Decision row on diagnose error: got {entries:?}"
    );
}
