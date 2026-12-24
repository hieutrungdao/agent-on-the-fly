// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Integration test for the Phase 3 rate-limit wire-up (FR-11).
//!
//! Mirrors `dedup_integration.rs` shape: drives the same sequence
//! `drain_findings` runs — dedup gate → rate-limit gate → dispatch /
//! audit — across the integration-test boundary so the wiring can't
//! silently drop the rate-limit behavior.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use aotf_core_types::{ActionTier, Finding, FindingId, FindingSource, now_micros};
use aotf_diagnose::DiagnosisOutput;
use aotf_diagnose::mock::MockDriver;
use aotf_storage::{AuditDecision, NewAuditEntry, Storage};
use aotfd::dedup::{DedupCache, should_dispatch};
use aotfd::diagnose_dispatch::dispatch_diagnose;
use aotfd::rate_limit::RateLimiter;
use serde_json::json;
use tempfile::tempdir;

fn finding(id_seq: u32, summary: &str, source: FindingSource) -> Finding {
    Finding {
        id: FindingId(format!("019e3333-aaaa-7000-8000-{:012}", id_seq)),
        tier: ActionTier::Draft,
        source,
        summary: summary.into(),
        payload: json!({}),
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
        suggested_diff: None,
        reasoning: "because".into(),
    })
}

/// Mirror of the drain_findings dedup → rate-limit → dispatch sequence
/// with explicit-time hooks so tests stay deterministic.
async fn drain_one(
    finding: &Finding,
    dedup: &mut DedupCache,
    dedup_at: Instant,
    limiters: &mut HashMap<FindingSource, RateLimiter>,
    rate_at: Instant,
    driver: &MockDriver,
    storage: &Storage,
) {
    if !should_dispatch(finding, dedup, dedup_at) {
        let entry = NewAuditEntry::new(
            finding.id.0.clone(),
            finding.tier,
            AuditDecision::Suppressed,
            "dedup-window-90s",
            now_micros(),
            finding.payload.clone(),
        );
        storage.append(entry).unwrap();
        return;
    }
    let limiter = limiters
        .entry(finding.source)
        .or_insert_with(|| RateLimiter::new_at(10, 10, rate_at));
    if !limiter.try_acquire_at(rate_at) {
        let entry = NewAuditEntry::new(
            finding.id.0.clone(),
            finding.tier,
            AuditDecision::RateLimited,
            format!("rate-limit:{:?}", finding.source),
            now_micros(),
            finding.payload.clone(),
        );
        storage.append(entry).unwrap();
        return;
    }
    dispatch_diagnose(driver, storage, finding).await;
}

#[tokio::test]
async fn burst_drains_capacity_then_rate_limits() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).unwrap();
    let driver = fixed_driver();
    // Dedup window deliberately tiny so distinct summaries never collapse.
    let mut dedup = DedupCache::new(Duration::from_secs(1));
    let mut limiters = HashMap::new();
    let t0 = Instant::now();

    // 50 distinct (so dedup never fires) FileTail findings within 1µs of
    // each other → bucket holds 10, expect ≤13 ALLOW (clock-jitter
    // tolerance), rest RATE_LIMITED.
    for i in 0..50 {
        let f = finding(i, &format!("Error: line {i}"), FindingSource::FileTail);
        drain_one(
            &f,
            &mut dedup,
            t0 + Duration::from_micros(u64::from(i)),
            &mut limiters,
            t0 + Duration::from_micros(u64::from(i)),
            &driver,
            &storage,
        )
        .await;
    }

    let entries = storage.list(None).unwrap();
    assert_eq!(entries.len(), 50, "every finding lands an audit row");
    let allowed = entries
        .iter()
        .filter(|e| e.decision == AuditDecision::Allow)
        .count();
    let limited = entries
        .iter()
        .filter(|e| e.decision == AuditDecision::RateLimited)
        .count();
    assert!(
        (10..=13).contains(&allowed),
        "expected 10..=13 ALLOW; got {allowed}"
    );
    assert!(limited >= 37, "expected ≥37 RATE_LIMITED; got {limited}");
    assert_eq!(allowed + limited, 50);
}

#[tokio::test]
async fn per_source_isolation() {
    // FileTail flooding past capacity must NOT starve DockerStdout.
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).unwrap();
    let driver = fixed_driver();
    let mut dedup = DedupCache::new(Duration::from_secs(1));
    let mut limiters = HashMap::new();
    let t0 = Instant::now();

    // Spam FileTail past capacity.
    for i in 0..50 {
        let f = finding(i, &format!("ft-{i}"), FindingSource::FileTail);
        drain_one(
            &f,
            &mut dedup,
            t0 + Duration::from_micros(u64::from(i)),
            &mut limiters,
            t0 + Duration::from_micros(u64::from(i)),
            &driver,
            &storage,
        )
        .await;
    }
    // DockerStdout finding comes in afterward — its bucket starts full.
    let d = finding(999, "ds-1", FindingSource::DockerStdout);
    drain_one(
        &d,
        &mut dedup,
        t0 + Duration::from_millis(1),
        &mut limiters,
        t0 + Duration::from_millis(1),
        &driver,
        &storage,
    )
    .await;

    // The DockerStdout row exists and is NOT rate-limited.
    let entries = storage.list(None).unwrap();
    let docker_row = entries
        .iter()
        .find(|e| e.finding_id == d.id.0)
        .expect("docker row present");
    assert_eq!(docker_row.decision, AuditDecision::Allow);
}
