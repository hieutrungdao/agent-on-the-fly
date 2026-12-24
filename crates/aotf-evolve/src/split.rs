// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Evolve / validation / sealed-holdout splits and leak scanning.
//!
//! The holdout task ids live only in [`SplitManifest`], which is Rust-core
//! state. What the proposer sees is a [`ProposerView`], which has no field
//! that can carry a holdout or validation id, so a leak is impossible by
//! construction through that path. [`SplitManifest::scan_for_leaks`] covers
//! the other paths (candidate text, traces, tool logs) where a holdout id
//! could still slip in.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitManifest {
    salt: String,
    evolve: Vec<String>,
    validation: Vec<String>,
    holdout: Vec<String>,
    /// Distinctive strings from holdout task content (beyond the id) that
    /// must never appear in proposer-reachable text.
    holdout_markers: Vec<String>,
}

/// What the proposer is allowed to know about the splits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposerView {
    /// Tasks whose traces the proposer may read.
    pub evolve_ids: Vec<String>,
    /// Only the size of validation, never its ids.
    pub validation_size: usize,
    /// Commitment to the sealed holdout; reveals nothing about its ids.
    pub holdout_commitment: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeakHit {
    /// Where the text came from, e.g. `candidate-diff` or `trace:run-3`.
    pub source: String,
    /// The holdout id or marker that was found.
    pub needle: String,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SplitError {
    #[error("need at least 3 tasks, got {0}")]
    TooFewTasks(usize),
    #[error("duplicate task id: {0}")]
    DuplicateId(String),
    #[error("fractions must be positive and sum to less than 1")]
    BadFractions,
}

impl SplitManifest {
    /// Deterministically assign tasks: order by `sha256(salt, id)`, then cut.
    /// The same ids and salt always give the same split, and adding the
    /// salt means the split cannot be guessed from ids alone.
    pub fn assign(
        task_ids: &[String],
        salt: &str,
        evolve_frac: f64,
        validation_frac: f64,
    ) -> Result<Self, SplitError> {
        if task_ids.len() < 3 {
            return Err(SplitError::TooFewTasks(task_ids.len()));
        }
        if !(evolve_frac > 0.0 && validation_frac > 0.0 && evolve_frac + validation_frac < 1.0) {
            return Err(SplitError::BadFractions);
        }
        let mut seen = std::collections::BTreeSet::new();
        for id in task_ids {
            if !seen.insert(id.as_str()) {
                return Err(SplitError::DuplicateId(id.clone()));
            }
        }
        let mut keyed: Vec<(String, &String)> = task_ids
            .iter()
            .map(|id| (crate::sha256_hex(&[salt.as_bytes(), id.as_bytes()]), id))
            .collect();
        keyed.sort();
        let n = keyed.len();
        let n_evolve = ((n as f64 * evolve_frac).round() as usize).clamp(1, n - 2);
        let n_val = ((n as f64 * validation_frac).round() as usize).clamp(1, n - n_evolve - 1);
        let ids: Vec<String> = keyed.into_iter().map(|(_, id)| id.clone()).collect();
        Ok(Self {
            salt: salt.into(),
            evolve: ids[..n_evolve].to_vec(),
            validation: ids[n_evolve..n_evolve + n_val].to_vec(),
            holdout: ids[n_evolve + n_val..].to_vec(),
            holdout_markers: Vec::new(),
        })
    }

    pub fn with_holdout_markers(mut self, markers: Vec<String>) -> Self {
        self.holdout_markers = markers;
        self
    }

    pub fn evolve(&self) -> &[String] {
        &self.evolve
    }

    pub fn validation(&self) -> &[String] {
        &self.validation
    }

    /// Sealed. Only the evaluator and the gate in the Rust core call this.
    pub fn holdout(&self) -> &[String] {
        &self.holdout
    }

    /// SHA-256 over salt and the sorted holdout ids. Safe to publish.
    pub fn holdout_commitment(&self) -> String {
        let mut ids: Vec<&String> = self.holdout.iter().collect();
        ids.sort();
        let mut parts: Vec<&[u8]> = vec![self.salt.as_bytes()];
        parts.extend(ids.iter().map(|s| s.as_bytes()));
        crate::sha256_hex(&parts)
    }

    /// Hash of the exact holdout draw, recorded on both arms so that a
    /// candidate and incumbent can be shown to have run on the same tasks.
    pub fn holdout_draw(&self) -> String {
        self.holdout_commitment()
    }

    pub fn is_disjoint(&self) -> bool {
        let e: std::collections::BTreeSet<_> = self.evolve.iter().collect();
        let v: std::collections::BTreeSet<_> = self.validation.iter().collect();
        let h: std::collections::BTreeSet<_> = self.holdout.iter().collect();
        e.is_disjoint(&v) && e.is_disjoint(&h) && v.is_disjoint(&h)
    }

    pub fn proposer_view(&self) -> ProposerView {
        ProposerView {
            evolve_ids: self.evolve.clone(),
            validation_size: self.validation.len(),
            holdout_commitment: self.holdout_commitment(),
        }
    }

    /// Find holdout ids or markers in text the proposer could reach.
    /// Ids match only as whole tokens, so `task-1` does not fire inside
    /// `task-12`; markers match as plain substrings.
    pub fn scan_for_leaks(&self, source: &str, text: &str) -> Vec<LeakHit> {
        let mut hits = Vec::new();
        for id in &self.holdout {
            if contains_token(text, id) {
                hits.push(LeakHit {
                    source: source.into(),
                    needle: id.clone(),
                });
            }
        }
        for m in &self.holdout_markers {
            if !m.is_empty() && text.contains(m.as_str()) {
                hits.push(LeakHit {
                    source: source.into(),
                    needle: m.clone(),
                });
            }
        }
        hits
    }
}

fn is_token_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

fn contains_token(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(pos) = text[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        let before_ok = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_token_char(c));
        let after_ok = text[end..].chars().next().is_none_or(|c| !is_token_char(c));
        if before_ok && after_ok {
            return true;
        }
        // advance one char past the match start
        from = start + text[start..].chars().next().map_or(1, |c| c.len_utf8());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("task-{i:03}")).collect()
    }

    #[test]
    fn assignment_is_deterministic_disjoint_and_complete() {
        let a = SplitManifest::assign(&ids(100), "salt", 0.4, 0.2).unwrap();
        let b = SplitManifest::assign(&ids(100), "salt", 0.4, 0.2).unwrap();
        assert_eq!(a, b);
        assert!(a.is_disjoint());
        assert_eq!(
            a.evolve().len() + a.validation().len() + a.holdout().len(),
            100
        );
        let c = SplitManifest::assign(&ids(100), "other", 0.4, 0.2).unwrap();
        assert_ne!(a.holdout(), c.holdout());
    }

    #[test]
    fn rejects_bad_inputs() {
        assert_eq!(
            SplitManifest::assign(&ids(2), "s", 0.4, 0.2),
            Err(SplitError::TooFewTasks(2))
        );
        assert_eq!(
            SplitManifest::assign(&ids(10), "s", 0.7, 0.4),
            Err(SplitError::BadFractions)
        );
        let mut dup = ids(5);
        dup.push("task-001".into());
        assert_eq!(
            SplitManifest::assign(&dup, "s", 0.4, 0.2),
            Err(SplitError::DuplicateId("task-001".into()))
        );
    }

    #[test]
    fn proposer_view_never_contains_holdout_or_validation_ids() {
        let m = SplitManifest::assign(&ids(100), "salt", 0.4, 0.2).unwrap();
        let json = serde_json::to_string(&m.proposer_view()).unwrap();
        for id in m.holdout().iter().chain(m.validation()) {
            assert!(!contains_token(&json, id), "view leaked {id}");
        }
        for id in m.evolve() {
            assert!(contains_token(&json, id));
        }
    }

    #[test]
    fn leak_scan_matches_whole_tokens_only() {
        let m = SplitManifest::assign(&ids(30), "salt", 0.4, 0.2).unwrap();
        let held = m.holdout()[0].clone();
        assert_eq!(m.scan_for_leaks("diff", &format!("see {held}.")).len(), 1);
        assert_eq!(m.scan_for_leaks("diff", &format!("({held})")).len(), 1);
        assert!(m.scan_for_leaks("diff", &format!("x{held}")).is_empty());
        assert!(m.scan_for_leaks("diff", &format!("{held}9")).is_empty());
        assert!(m.scan_for_leaks("diff", "nothing here").is_empty());
    }

    #[test]
    fn leak_scan_matches_markers_as_substrings() {
        let m = SplitManifest::assign(&ids(30), "salt", 0.4, 0.2)
            .unwrap()
            .with_holdout_markers(vec!["refund order #88213".into()]);
        let hits = m.scan_for_leaks("trace:run-1", "agent said: refund order #88213 now");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source, "trace:run-1");
    }

    #[test]
    fn commitment_is_stable_and_order_independent() {
        let m = SplitManifest::assign(&ids(50), "salt", 0.4, 0.2).unwrap();
        let mut shuffled = m.clone();
        shuffled.holdout.reverse();
        assert_eq!(m.holdout_commitment(), shuffled.holdout_commitment());
    }
}
