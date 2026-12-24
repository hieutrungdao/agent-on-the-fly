// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! The pre-registered gate spec.
//!
//! A [`PreRegistration`] fixes every decision parameter before any search
//! run. It is sealed by a SHA-256 digest over its canonical JSON and
//! committed to git next to the artifact; the gate refuses evidence that
//! carries a different digest, so the rule cannot be changed after seeing
//! results.

use serde::{Deserialize, Serialize};

/// Everything the gate needs to decide, fixed before the run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreRegistration {
    pub candidate_id: String,
    pub incumbent_id: String,
    /// Model version both arms run on. Candidate and incumbent must match.
    pub base_model: String,
    pub metric: String,
    /// Smallest holdout improvement worth promoting, in metric units.
    pub min_effect: f64,
    /// Extra margin on top of `min_effect` for run-to-run noise.
    pub noise_floor: f64,
    /// One-sided error rate for the lower confidence bound: 0.05, 0.025 or 0.01.
    pub alpha: f64,
    /// Independent runs per arm.
    pub min_runs: u32,
    pub min_holdout_tasks: u32,
    /// Cap on how often the editor may query validation accept/reject.
    pub max_validation_looks: u32,
    /// Cap on the size of one edit, in changed bytes.
    pub max_edit_bytes: usize,
    /// Paths (relative to the store root) a candidate must never touch:
    /// evaluators, graders, tests, logs, splits and gate specs.
    pub protected_paths: Vec<String>,
    /// Run seeds, shared by both arms.
    pub seeds: Vec<u64>,
}

/// Paths no candidate may touch, whatever the spec says: the gate's own
/// inputs. [`PreRegistration::new`] always includes them.
pub const ALWAYS_PROTECTED: &[&str] =
    &["evolve/", "eval/", "graders/", "tests/", "logs/", "splits/"];

impl PreRegistration {
    /// Build a spec with defaults that are deliberately strict. Callers
    /// override fields before sealing.
    pub fn new(candidate_id: &str, incumbent_id: &str, base_model: &str, metric: &str) -> Self {
        Self {
            candidate_id: candidate_id.into(),
            incumbent_id: incumbent_id.into(),
            base_model: base_model.into(),
            metric: metric.into(),
            min_effect: 0.03,
            noise_floor: 0.0,
            alpha: 0.05,
            min_runs: 3,
            min_holdout_tasks: 100,
            max_validation_looks: 5,
            max_edit_bytes: 4096,
            protected_paths: ALWAYS_PROTECTED.iter().map(|s| s.to_string()).collect(),
            seeds: vec![1, 2, 3],
        }
    }

    /// Promotion floor: the lower confidence bound must reach this.
    pub fn floor(&self) -> f64 {
        self.min_effect + self.noise_floor
    }

    /// One-sided normal critical value for `alpha`. Only the three
    /// registered levels are accepted so the choice cannot be a free
    /// parameter tuned after the fact.
    pub fn z(&self) -> Option<f64> {
        match self.alpha {
            a if (a - 0.05).abs() < 1e-12 => Some(1.644_853_626_951_472_7),
            a if (a - 0.025).abs() < 1e-12 => Some(1.959_963_984_540_054),
            a if (a - 0.01).abs() < 1e-12 => Some(2.326_347_874_040_841),
            _ => None,
        }
    }

    /// SHA-256 over the canonical JSON of the spec.
    pub fn digest(&self) -> String {
        let json = serde_json::to_vec(self).expect("PreRegistration serializes");
        crate::sha256_hex(&[&json])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_changes_when_any_parameter_changes() {
        let a = PreRegistration::new("c1", "i0", "m", "pass_rate");
        let mut b = a.clone();
        b.min_effect = 0.02;
        assert_ne!(a.digest(), b.digest());
        assert_eq!(a.digest(), a.clone().digest());
    }

    #[test]
    fn only_registered_alpha_levels_have_a_z() {
        let mut p = PreRegistration::new("c", "i", "m", "x");
        assert!(p.z().is_some());
        p.alpha = 0.2;
        assert!(p.z().is_none());
    }

    #[test]
    fn defaults_protect_the_gate_inputs() {
        let p = PreRegistration::new("c", "i", "m", "x");
        for needed in ALWAYS_PROTECTED {
            assert!(p.protected_paths.iter().any(|q| q == needed));
        }
    }
}
