// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! FR-18 confidence formula. Computed by AOTF only; never read from
//! AI output.
//!
//! ```text
//!     confidence = 0.40 * static_score
//!                + 0.40 * test_score
//!                + 0.20 * (1.0 - diff_complexity)
//! ```
//!
//! All three inputs are scores in `[0.0, 1.0]`. Inputs outside the unit
//! range are clamped before the formula runs; NaN is treated as `0.0`
//! (defensive — a producer that emits NaN is buggy, not "very uncertain").
//!
//! The result lies in `[0.0, 1.0]` for all real inputs because the
//! weights sum to 1 and the three contributing terms each lie in
//! `[0.0, weight]`. The bound is asserted at compile-time-equivalent in
//! `weights_sum_to_one` so a future weight tweak that breaks the
//! invariant fails loudly here rather than confusing the gate engine.

const W_STATIC: f64 = 0.40;
const W_TEST: f64 = 0.40;
const W_DIFF: f64 = 0.20;

/// Clamp `v` to `[0.0, 1.0]`. NaN ⇒ 0.0.
fn clamp_unit(v: f64) -> f64 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

/// Compute the FR-18 confidence value.
///
/// - `static_score`: confidence from static-analysis signals (compiler,
///   type-checker, lints).
/// - `test_score`: confidence from test signals (run/pass rate, coverage).
/// - `diff_complexity`: 0.0 = trivial single-line diff; 1.0 = wholesale
///   rewrite.
///
/// The 5-gate fix engine in Phase 2 reads this value only — it never
/// trusts a confidence number that came from the AI output (FR-18).
pub fn compute_confidence(static_score: f64, test_score: f64, diff_complexity: f64) -> f64 {
    let s = clamp_unit(static_score);
    let t = clamp_unit(test_score);
    let d = clamp_unit(diff_complexity);
    W_STATIC * s + W_TEST * t + W_DIFF * (1.0 - d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_sum_to_one() {
        // Correctness anchor: the result range only fits [0.0, 1.0] for
        // unit-clamped inputs while the weights sum to 1. A future weight
        // tweak that breaks this invariant must fail at compile-test time
        // here, not at the next gate-engine integration.
        assert!((W_STATIC + W_TEST + W_DIFF - 1.0).abs() < 1e-12);
    }

    #[test]
    fn midpoint_inputs_produce_midpoint_output() {
        // 0.4*0.5 + 0.4*0.5 + 0.2*(1-0.5) = 0.5
        let c = compute_confidence(0.5, 0.5, 0.5);
        assert!((c - 0.5).abs() < 1e-12, "got {c}");
    }

    #[test]
    fn output_is_within_unit_interval_for_unit_inputs() {
        // Sweep a small grid; every result must stay in [0.0, 1.0].
        for s in [0.0, 0.25, 0.5, 0.75, 1.0] {
            for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                for d in [0.0, 0.25, 0.5, 0.75, 1.0] {
                    let c = compute_confidence(s, t, d);
                    assert!(
                        (0.0..=1.0).contains(&c),
                        "out of range for ({s},{t},{d}) -> {c}"
                    );
                }
            }
        }
    }

    // ---- task 1.10 explicit edge cases ----

    #[test]
    fn zero_zero_zero_yields_diff_only_contribution() {
        // 0.4*0 + 0.4*0 + 0.2*(1-0) = 0.2 — the diff-complexity term still
        // carries weight even when both static and test are zero.
        let c = compute_confidence(0.0, 0.0, 0.0);
        assert!((c - 0.2).abs() < 1e-12, "got {c}");
    }

    #[test]
    fn one_one_zero_saturates_at_unity() {
        // 0.4*1 + 0.4*1 + 0.2*(1-0) = 1.0 — the upper bound is reachable
        // for static=1, test=1, diff_complexity=0.
        let c = compute_confidence(1.0, 1.0, 0.0);
        assert!((c - 1.0).abs() < 1e-12, "got {c}");
    }

    #[test]
    fn one_one_one_subtracts_diff_complexity_penalty() {
        // 0.4 + 0.4 + 0.2*(1-1) = 0.8 — diff-complexity 1.0 zeros out
        // the diff term but doesn't pull down static/test.
        let c = compute_confidence(1.0, 1.0, 1.0);
        assert!((c - 0.8).abs() < 1e-12, "got {c}");
    }

    #[test]
    fn zero_zero_one_is_the_floor() {
        // 0 + 0 + 0.2*(1-1) = 0.0 — minimum-confidence input combination.
        let c = compute_confidence(0.0, 0.0, 1.0);
        assert!(c.abs() < 1e-12, "got {c}");
    }

    #[test]
    fn nan_inputs_are_clamped_to_zero() {
        // A producer that emits NaN is buggy, not "very uncertain". Treat
        // every NaN like 0 so a single misbehaving signal can't blow up
        // the gate engine downstream.
        let c1 = compute_confidence(f64::NAN, 0.0, 0.0);
        // Equivalent to (0, 0, 0) -> 0.2.
        assert!((c1 - 0.2).abs() < 1e-12, "static NaN: {c1}");

        let c2 = compute_confidence(1.0, f64::NAN, 0.0);
        // Equivalent to (1, 0, 0) -> 0.4 + 0.2 = 0.6.
        assert!((c2 - 0.6).abs() < 1e-12, "test NaN: {c2}");

        let c3 = compute_confidence(1.0, 1.0, f64::NAN);
        // Equivalent to (1, 1, 0) -> 1.0.
        assert!((c3 - 1.0).abs() < 1e-12, "diff NaN: {c3}");

        let c4 = compute_confidence(f64::NAN, f64::NAN, f64::NAN);
        // All-NaN equivalent to (0, 0, 0) -> 0.2.
        assert!((c4 - 0.2).abs() < 1e-12, "all NaN: {c4}");
    }

    #[test]
    fn out_of_range_inputs_are_clamped() {
        // Inputs > 1 clamp down to 1; inputs < 0 clamp up to 0. Negatives
        // and overshoots both reach the "(1, 1, 0) -> 1.0" extreme.
        let above = compute_confidence(2.5, 17.0, -3.0);
        assert!((above - 1.0).abs() < 1e-12, "got {above}");

        // (-x, -y, +z) → (0, 0, 1) → 0.0
        let below = compute_confidence(-1.0, -2.0, 5.0);
        assert!(below.abs() < 1e-12, "got {below}");
    }

    // ---- task 1.10 cross-references ----
    //
    // Schema rejection (FR-93) is exercised in
    //   crates/aotf-diagnose/src/claude_code.rs::tests::malformed_stdout_yields_schema_mismatch
    //   crates/aotf-diagnose/src/claude_code.rs::tests::missing_required_field_yields_schema_mismatch
    //
    // Subprocess timeout (FR-63) is exercised in
    //   crates/aotf-diagnose/src/claude_code.rs::tests::slow_subprocess_yields_timeout
    //
    // Both already pass under the verification gate; task 1.10 explicitly
    // calls them out as part of its scope.
}
