// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Microbenchmark for the dedup gate (FR-10 / NFR-P07).
//!
//! Plan target: `should_dispatch` adds <100µs per Finding at cache size 10K.
//! Two scenarios are benched:
//!
//! - `hit_in_10k`: the key is already present in a 10K-entry cache; the gate
//!   returns `Suppressed` after a hashmap lookup. This is the suppression
//!   fast-path that NFR-P07 cares about most.
//! - `miss_in_10k`: the key is new; the gate inserts and returns `Fresh`.
//!
//! Run with: `cargo bench -p aotfd --bench dedup_bench`.

use std::time::{Duration, Instant};

use aotf_core_types::{ActionTier, Finding, FindingId, FindingSource};
use aotfd::dedup::{DedupCache, should_dispatch};
use criterion::{Criterion, criterion_group, criterion_main};

fn finding(summary: &str) -> Finding {
    Finding {
        id: FindingId::new(),
        tier: ActionTier::Draft,
        source: FindingSource::FileTail,
        summary: summary.into(),
        payload: serde_json::json!({}),
        created_at_micros: 0,
        lamport: 0,
        confidence: 0.0,
    }
}

fn seeded_cache(n: usize) -> (DedupCache, Instant) {
    let mut cache = DedupCache::new(Duration::from_secs(3600));
    let t0 = Instant::now();
    for i in 0..n {
        let f = finding(&format!("seed-{i}"));
        let _ = should_dispatch(&f, &mut cache, t0);
    }
    (cache, t0)
}

fn bench_dedup_hit(c: &mut Criterion) {
    let (mut cache, t0) = seeded_cache(10_000);
    let hot = finding("seed-5000");
    // Warm: one call so `hot` is now a hit on subsequent calls.
    let _ = should_dispatch(&hot, &mut cache, t0);

    c.bench_function("should_dispatch hit in 10K cache", |b| {
        b.iter(|| should_dispatch(&hot, &mut cache, t0));
    });
}

fn bench_dedup_miss(c: &mut Criterion) {
    let (mut cache, t0) = seeded_cache(10_000);
    let mut i: u64 = 0;

    c.bench_function("should_dispatch miss in 10K cache", |b| {
        b.iter(|| {
            i = i.wrapping_add(1);
            let f = finding(&format!("miss-{i}"));
            should_dispatch(&f, &mut cache, t0)
        });
    });
}

criterion_group!(benches, bench_dedup_hit, bench_dedup_miss);
criterion_main!(benches);
