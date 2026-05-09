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
use std::time::{Duration, Instant};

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
}

impl DedupCache {
    /// Create a new cache with the given suppression `window`.
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            entries: BTreeMap::new(),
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
    /// Evicts expired entries before checking, keeping cache size bounded
    /// at burst-rate × window.
    pub fn check_and_insert(&mut self, key: u64, at: Instant) -> DedupVerdict {
        use std::collections::btree_map::Entry;
        self.evict_expired(at);
        match self.entries.entry(key) {
            Entry::Vacant(e) => {
                e.insert(at);
                DedupVerdict::Fresh
            }
            Entry::Occupied(_) => DedupVerdict::Suppressed,
        }
    }

    fn evict_expired(&mut self, at: Instant) {
        // O(n) scan; cache size is bounded by burst-rate × window so this
        // stays cheap for realistic loads. If a future workload requires
        // it, swap in a min-heap keyed by `last_seen`.
        self.entries
            .retain(|_, &mut seen| at.duration_since(seen) <= self.window);
    }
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
    fn expired_entries_are_evicted_on_insert() {
        let mut c = cache(10);
        let t0 = Instant::now();
        for k in 0..100 {
            c.check_and_insert(k, t0);
        }
        assert_eq!(c.len(), 100);
        // Move past the window — next insert should evict everything older.
        let t_after = t0 + Duration::from_secs(11);
        assert_eq!(c.check_and_insert(999, t_after), DedupVerdict::Fresh);
        assert_eq!(c.len(), 1, "all expired entries should be evicted");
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
