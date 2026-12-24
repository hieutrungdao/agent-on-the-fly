// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Time-windowed deduplication primitive (FR-10).
//!
//! Phase 0 skeleton — no callers yet. Phase 2 wires this between the
//! watcher channel and `dispatch_diagnose` so a flapping error doesn't
//! flood the audit log.
//!
//! The cache stores `(key, last_seen)` pairs and suppresses keys seen
//! within `window`. Eviction is lazy: each `check_and_insert` removes
//! entries older than `window` before checking, so cache size stays
//! bounded by the burst-rate × window product.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use aotf_core_types::Finding;

/// Whether a key was suppressed by the dedup cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupVerdict {
    /// Key has not been seen within the window — caller should dispatch.
    Fresh,
    /// Key was seen within the window — caller should suppress.
    Suppressed,
}

/// Time-windowed dedup cache keyed by `u64`.
///
/// Callers compute the key (typically a hash of `(source, summary)`) and
/// pass the current time. Keeping the time external makes the cache
/// testable without a wall clock.
pub struct DedupCache {
    window: Duration,
    entries: BTreeMap<u64, Instant>,
    /// Calls since the last eviction sweep. Amortizes the O(n) `retain`
    /// scan: with `EVICT_EVERY = 1024`, the per-call cost is roughly
    /// `O(1) + (n / 1024)`, comfortably under the NFR-P07 target at
    /// 10K entries.
    calls_since_evict: u32,
}

const EVICT_EVERY: u32 = 1024;

impl DedupCache {
    /// Create a new cache with the given suppression `window`.
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            entries: BTreeMap::new(),
            calls_since_evict: 0,
        }
    }

    /// The window duration this cache was constructed with.
    pub fn window(&self) -> Duration {
        self.window
    }

    /// Number of currently-cached entries (after lazy eviction would have
    /// run; this method does NOT evict).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True if no entries are cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Check whether `key` was seen at any point in the last `window`,
    /// inclusive of `at`. If not, record it and return `Fresh`. If it was,
    /// return `Suppressed` without updating `last_seen` (the key keeps its
    /// original timestamp until the window naturally expires).
    ///
    /// Hot path is O(log n): the BTreeMap lookup, an inline window check,
    /// and an insert. Expired entries are evicted only every
    /// [`EVICT_EVERY`] calls to bound memory; freshness is enforced
    /// inline on the Occupied branch.
    pub fn check_and_insert(&mut self, key: u64, at: Instant) -> DedupVerdict {
        use std::collections::btree_map::Entry;
        self.calls_since_evict = self.calls_since_evict.saturating_add(1);
        if self.calls_since_evict >= EVICT_EVERY {
            self.evict_expired(at);
            self.calls_since_evict = 0;
        }
        match self.entries.entry(key) {
            Entry::Vacant(e) => {
                e.insert(at);
                DedupVerdict::Fresh
            }
            Entry::Occupied(mut e) => {
                let seen = *e.get();
                if at.duration_since(seen) <= self.window {
                    DedupVerdict::Suppressed
                } else {
                    // Expired in place — treat as fresh and refresh stamp
                    // so the next periodic eviction can still find it
                    // when it ages out.
                    *e.get_mut() = at;
                    DedupVerdict::Fresh
                }
            }
        }
    }

    fn evict_expired(&mut self, at: Instant) {
        self.entries
            .retain(|_, &mut seen| at.duration_since(seen) <= self.window);
    }
}

/// Dedup gate: hash `(source, summary)` of `finding`, ask the `cache`
/// whether that key was seen within its window, and return `true` to
/// dispatch (fresh) or `false` to suppress.
///
/// `id`, `created_at_micros`, `lamport`, and `payload` are deliberately
/// excluded from the key — two `Findings` describing "the same problem"
/// must collapse even if they carry different ids and timestamps.
pub fn should_dispatch(finding: &Finding, cache: &mut DedupCache, at: Instant) -> bool {
    let key = finding_dedup_key(finding);
    matches!(cache.check_and_insert(key, at), DedupVerdict::Fresh)
}

fn finding_dedup_key(finding: &Finding) -> u64 {
    let mut h = DefaultHasher::new();
    finding.source.hash(&mut h);
    finding.summary.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(window_secs: u64) -> DedupCache {
        DedupCache::new(Duration::from_secs(window_secs))
    }

    #[test]
    fn fresh_key_is_inserted() {
        let mut c = cache(90);
        let now = Instant::now();
        assert_eq!(c.check_and_insert(42, now), DedupVerdict::Fresh);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn repeat_within_window_is_suppressed() {
        let mut c = cache(90);
        let t0 = Instant::now();
        assert_eq!(c.check_and_insert(42, t0), DedupVerdict::Fresh);
        let t1 = t0 + Duration::from_secs(30);
        assert_eq!(c.check_and_insert(42, t1), DedupVerdict::Suppressed);
        let t2 = t0 + Duration::from_secs(89);
        assert_eq!(c.check_and_insert(42, t2), DedupVerdict::Suppressed);
        assert_eq!(c.len(), 1, "suppression should not grow the cache");
    }

    #[test]
    fn repeat_after_window_is_fresh_again() {
        let mut c = cache(90);
        let t0 = Instant::now();
        assert_eq!(c.check_and_insert(42, t0), DedupVerdict::Fresh);
        let t1 = t0 + Duration::from_secs(91);
        assert_eq!(c.check_and_insert(42, t1), DedupVerdict::Fresh);
    }

    #[test]
    fn distinct_keys_do_not_collide() {
        let mut c = cache(90);
        let now = Instant::now();
        assert_eq!(c.check_and_insert(1, now), DedupVerdict::Fresh);
        assert_eq!(c.check_and_insert(2, now), DedupVerdict::Fresh);
        assert_eq!(c.check_and_insert(3, now), DedupVerdict::Fresh);
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn expired_entries_return_fresh_inline() {
        // Eviction is amortized (runs every EVICT_EVERY calls), so the
        // size-bound invariant is delayed; what matters for correctness
        // is that a stale entry returns Fresh on the next call, not
        // Suppressed. Verified inline on the Occupied branch.
        let mut c = cache(10);
        let t0 = Instant::now();
        for k in 0..100 {
            c.check_and_insert(k, t0);
        }
        let t_after = t0 + Duration::from_secs(11);
        // Re-insert one of the seeded keys past the window. It's still
        // in `entries`, but the inline freshness check must return Fresh.
        assert_eq!(c.check_and_insert(42, t_after), DedupVerdict::Fresh);
    }

    #[test]
    fn amortized_eviction_runs_at_threshold() {
        let mut c = cache(10);
        let t0 = Instant::now();
        for k in 0..100 {
            c.check_and_insert(k, t0);
        }
        assert_eq!(c.len(), 100);
        let t_after = t0 + Duration::from_secs(11);
        // Pump past EVICT_EVERY to force an eviction sweep. All seeded
        // entries are past `window`, so the sweep clears them.
        for k in 0..EVICT_EVERY {
            c.check_and_insert(u64::from(k) + 1_000_000, t_after);
        }
        // Cache now holds only the post-sweep batch; the original 100
        // are gone.
        assert!(c.len() <= EVICT_EVERY as usize, "got {}", c.len());
    }

    fn make_finding(source: aotf_core_types::FindingSource, summary: &str) -> Finding {
        use aotf_core_types::{ActionTier, FindingId};
        Finding {
            id: FindingId::new(),
            tier: ActionTier::Draft,
            source,
            summary: summary.to_string(),
            payload: serde_json::json!({}),
            created_at_micros: 0,
            lamport: 0,
            confidence: 0.0,
        }
    }

    #[test]
    fn should_dispatch_fresh_then_suppress_within_window() {
        use aotf_core_types::FindingSource;
        let mut c = cache(60);
        let t0 = Instant::now();
        let f1 = make_finding(FindingSource::FileTail, "Error: boom");
        let f2 = make_finding(FindingSource::FileTail, "Error: boom");
        // Different ids — but should_dispatch keys on (source, summary).
        assert_ne!(f1.id.0, f2.id.0);
        assert!(should_dispatch(&f1, &mut c, t0));
        assert!(!should_dispatch(&f2, &mut c, t0 + Duration::from_secs(10)));
    }

    #[test]
    fn should_dispatch_distinct_summaries_are_independent() {
        use aotf_core_types::FindingSource;
        let mut c = cache(60);
        let t0 = Instant::now();
        let f1 = make_finding(FindingSource::FileTail, "Error: A");
        let f2 = make_finding(FindingSource::FileTail, "Error: B");
        assert!(should_dispatch(&f1, &mut c, t0));
        assert!(should_dispatch(&f2, &mut c, t0));
    }

    #[test]
    fn should_dispatch_distinguishes_source_with_same_summary() {
        use aotf_core_types::FindingSource;
        let mut c = cache(60);
        let t0 = Instant::now();
        let f1 = make_finding(FindingSource::FileTail, "Error: same");
        let f2 = make_finding(FindingSource::DockerStdout, "Error: same");
        assert!(should_dispatch(&f1, &mut c, t0));
        assert!(should_dispatch(&f2, &mut c, t0));
    }

    #[test]
    fn suppressed_does_not_renew_timestamp() {
        // Original timestamp wins so the window expires at a deterministic
        // moment, regardless of how many times the key repeats.
        let mut c = cache(10);
        let t0 = Instant::now();
        c.check_and_insert(42, t0);
        // Repeat at t0+5: still suppressed, doesn't push the window.
        c.check_and_insert(42, t0 + Duration::from_secs(5));
        // At t0+11: original window has expired, so this is fresh.
        assert_eq!(
            c.check_and_insert(42, t0 + Duration::from_secs(11)),
            DedupVerdict::Fresh
        );
    }
}
