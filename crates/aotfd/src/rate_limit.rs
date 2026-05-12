// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Token-bucket rate limit primitive (FR-11).
//!
//! Phase 0 skeleton — no callers yet. Phase 3 wires this per-source so a
//! single source flooding doesn't starve the diagnose subprocess (NFR-P07:
//! 1000 errors/min absorbed, NFR-P01: <100MB RSS under 10 sources).
//!
//! The bucket holds up to `capacity` tokens and refills continuously at
//! `refill_per_sec` tokens per second. `try_acquire` consumes one token;
//! when the bucket is empty the call returns `false` and the caller
//! should drop / suppress.
//!
//! Refill is computed lazily on each `try_acquire` based on elapsed time
//! since the last call, so there's no background timer to manage.

use std::time::Instant;

use aotf_core_types::FindingSource;

/// Default per-source (capacity, refill_per_sec) pairs.
///
/// Tuning rationale:
/// - `FileTail`: small bursts (a save can fire many notify events at
///   once); steady-state low.
/// - `DockerStdout`: high-cardinality producer (one bad container can
///   gush logs), so capacity matches the bursty case.
/// - `Manual`: human-driven; small numbers.
pub const DEFAULT_LIMITS: &[(FindingSource, u32, u32)] = &[
    (FindingSource::FileTail, 30, 10),
    (FindingSource::DockerStdout, 30, 10),
    (FindingSource::Manual, 10, 5),
];

/// Lookup a default for `source`. Falls back to `(10, 5)` if a future
/// `FindingSource` variant is added without updating [`DEFAULT_LIMITS`].
pub fn default_limit_for(source: FindingSource) -> (u32, u32) {
    DEFAULT_LIMITS
        .iter()
        .find(|(s, _, _)| *s == source)
        .map(|(_, c, r)| (*c, *r))
        .unwrap_or((10, 5))
}

/// Token-bucket rate limiter.
pub struct RateLimiter {
    capacity: u32,
    refill_per_sec: u32,
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    /// Create a bucket starting full at `capacity` and refilling at
    /// `refill_per_sec` tokens/sec.
    pub fn new(capacity: u32, refill_per_sec: u32) -> Self {
        Self::new_at(capacity, refill_per_sec, Instant::now())
    }

    /// Like [`Self::new`] but with explicit start time, for tests.
    pub fn new_at(capacity: u32, refill_per_sec: u32, at: Instant) -> Self {
        Self {
            capacity,
            refill_per_sec,
            tokens: f64::from(capacity),
            last: at,
        }
    }

    /// Capacity (max tokens the bucket can hold).
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Refill rate in tokens per second.
    pub fn refill_per_sec(&self) -> u32 {
        self.refill_per_sec
    }

    /// Try to consume one token. Returns `true` on success, `false` if the
    /// bucket is empty.
    pub fn try_acquire(&mut self) -> bool {
        self.try_acquire_at(Instant::now())
    }

    /// Like [`Self::try_acquire`] but with explicit current time, for tests.
    pub fn try_acquire_at(&mut self, at: Instant) -> bool {
        self.refill(at);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    fn refill(&mut self, at: Instant) {
        let elapsed = at.saturating_duration_since(self.last).as_secs_f64();
        let added = elapsed * f64::from(self.refill_per_sec);
        self.tokens = (self.tokens + added).min(f64::from(self.capacity));
        self.last = at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn starts_full_and_burst_drains_capacity() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new_at(10, 5, t0);
        // Capacity-many immediate acquires must succeed.
        for i in 0..10 {
            assert!(rl.try_acquire_at(t0), "burst acquire {i} should succeed");
        }
        // 11th must fail — bucket is empty, no time has passed.
        assert!(
            !rl.try_acquire_at(t0),
            "post-burst acquire should fail (bucket empty)"
        );
    }

    #[test]
    fn steady_state_at_refill_rate_succeeds() {
        let t0 = Instant::now();
        // Capacity 1 forces strict pacing — anything faster than refill fails.
        let mut rl = RateLimiter::new_at(1, 10, t0);
        // First acquire drains it.
        assert!(rl.try_acquire_at(t0));
        // 100ms later, exactly 1 token has refilled.
        let t1 = t0 + Duration::from_millis(100);
        assert!(rl.try_acquire_at(t1));
        // Another 100ms — 1 more token.
        let t2 = t1 + Duration::from_millis(100);
        assert!(rl.try_acquire_at(t2));
    }

    #[test]
    fn starvation_until_refill_then_recovers() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new_at(2, 1, t0);
        // Drain.
        assert!(rl.try_acquire_at(t0));
        assert!(rl.try_acquire_at(t0));
        // Starve: many attempts at t0 all fail.
        for _ in 0..50 {
            assert!(!rl.try_acquire_at(t0));
        }
        // After 1.5s, 1 full token has refilled (1.5 capped at 2 effectively
        // means 1.5 stored, so the next try_acquire takes one and leaves 0.5).
        let t_recover = t0 + Duration::from_millis(1500);
        assert!(rl.try_acquire_at(t_recover));
        // Immediate next attempt fails (only 0.5 remaining).
        assert!(!rl.try_acquire_at(t_recover));
    }

    #[test]
    fn refill_caps_at_capacity() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new_at(5, 1000, t0);
        // Drain.
        for _ in 0..5 {
            assert!(rl.try_acquire_at(t0));
        }
        // After a long pause refill would put us way over capacity, but
        // capacity caps it. So we should get exactly 5 successes, no more.
        let t_late = t0 + Duration::from_secs(60);
        for _ in 0..5 {
            assert!(rl.try_acquire_at(t_late));
        }
        assert!(!rl.try_acquire_at(t_late), "6th post-cap acquire must fail");
    }

    #[test]
    fn zero_capacity_always_denies() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new_at(0, 100, t0);
        assert!(!rl.try_acquire_at(t0));
        assert!(!rl.try_acquire_at(t0 + Duration::from_secs(1)));
    }

    #[test]
    fn zero_refill_drains_once_then_denies() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new_at(3, 0, t0);
        assert!(rl.try_acquire_at(t0));
        assert!(rl.try_acquire_at(t0));
        assert!(rl.try_acquire_at(t0));
        assert!(!rl.try_acquire_at(t0));
        // Time elapses, but refill rate is 0 — still denied.
        assert!(!rl.try_acquire_at(t0 + Duration::from_secs(3600)));
    }
}
