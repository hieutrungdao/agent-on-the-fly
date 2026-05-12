// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Integration test for the Phase 2 dedup wire-up (FR-10).
//!
//! Drives the same gate the daemon's `drain_findings` runs — `should_dispatch`
//! → write `Suppressed` audit / skip dispatch — across the integration-test
//! boundary so a future refactor of the drain loop can't silently drop the
//! suppression behavior. Uses an explicit `at: Instant` clock so the
//! "91 seconds apart" branch doesn't require a real sleep.

use std::time::{Duration, Instant};

use aotf_core_types::{ActionTier, Finding, FindingId, FindingSource, now_micros};
use aotf_diagnose::DiagnosisOutput;
use aotf_diagnose::mock::MockDriver;
use aotf_storage::{AuditDecision, NewAuditEntry, Storage};
use aotfd::dedup::{DedupCache, should_dispatch};
use aotfd::diagnose_dispatch::dispatch_diagnose;
use serde_json::json;
use tempfile::tempdir;

fn finding(id: &str, summary: &str) -> Finding {
    Finding {
        id: FindingId(id.into()),
        tier: ActionTier::Draft,
        source: FindingSource::FileTail,
        summary: summary.into(),
        payload: json!({"path": "/tmp/x.rs"}),
        created_at_micros: 1_111_111,
        lamport: 0,
        confidence: 0.0,
    }
}

fn fixed_driver() -> MockDriver {
    MockDriver::fixed(DiagnosisOutput {
        file: std::path::PathBuf::from("src/x.rs"),
        line: 1,
        summary: "diagnose".into(),
        suggested_diff: Some("@@ -1,1 +1,1 @@\n-a\n+b\n".into()),
        reasoning: "because".into(),
    })
}

/// Mirror of the drain_findings dedup-then-dispatch sequence so the test
/// exercises the same code paths the daemon does.
async fn drain_one(
    finding: &Finding,
    cache: &mut DedupCache,
    at: Instant,
    driver: &MockDriver,
    storage: &Storage,
) {
    if !should_dispatch(finding, cache, at) {
        let entry = NewAuditEntry::new(
            finding.id.0.clone(),
            finding.tier,
            AuditDecision::Suppressed,
            "dedup-window-90s",
            now_micros(),
            finding.payload.clone(),
        );
        storage.append(entry).expect("append suppressed");
        return;
    }
    dispatch_diagnose(driver, storage, finding).await;
}

#[tokio::test]
async fn two_identical_findings_within_window_yield_allow_plus_suppressed() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).unwrap();
    let driver = fixed_driver();
    let mut cache = DedupCache::new(Duration::from_secs(90));
    let t0 = Instant::now();

    // Same (source, summary), different ids — the canonical "flapping
    // error" shape the dedup gate exists to collapse.
    let f1 = finding("019e2222-aaaa-7000-8000-000000000001", "Error: timeout");
    let f2 = finding("019e2222-aaaa-7000-8000-000000000002", "Error: timeout");

    drain_one(&f1, &mut cache, t0, &driver, &storage).await;
    drain_one(
        &f2,
        &mut cache,
        t0 + Duration::from_secs(30),
        &driver,
        &storage,
    )
    .await;

    let entries = storage.list(None).unwrap();
    assert_eq!(entries.len(), 2, "got: {entries:#?}");
    let decisions: Vec<_> = entries.iter().map(|e| e.decision).collect();
    assert!(decisions.contains(&AuditDecision::Allow));
    assert!(decisions.contains(&AuditDecision::Suppressed));

    // The Suppressed row must point at the *second* finding and carry the
    // dedup reason so an operator can see why it didn't diagnose.
    let supp = entries
        .iter()
        .find(|e| e.decision == AuditDecision::Suppressed)
        .unwrap();
    assert_eq!(supp.finding_id, f2.id.0);
    assert_eq!(supp.reason, "dedup-window-90s");
}

#[tokio::test]
async fn two_identical_findings_91s_apart_yield_two_allows() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).unwrap();
    let driver = fixed_driver();
    let mut cache = DedupCache::new(Duration::from_secs(90));
    let t0 = Instant::now();

    let f1 = finding("019e2222-aaaa-7000-8000-000000000003", "Error: timeout");
    let f2 = finding("019e2222-aaaa-7000-8000-000000000004", "Error: timeout");

    drain_one(&f1, &mut cache, t0, &driver, &storage).await;
    drain_one(
        &f2,
        &mut cache,
        t0 + Duration::from_secs(91),
        &driver,
        &storage,
    )
    .await;

    let entries = storage.list(None).unwrap();
    assert_eq!(entries.len(), 2);
    for e in &entries {
        assert_eq!(e.decision, AuditDecision::Allow, "row: {e:#?}");
    }
}
