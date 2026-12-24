// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! In-process `BackendDriver` for tests and dogfood scenarios.
//!
//! Compiled only when the `mock` feature is on or under `cfg(test)` (gated
//! by the parent module). Three behaviors:
//!
//! - `MockDriver::deterministic()` — output is a pure function of the
//!   finding id, so the same finding always yields the same output. Useful
//!   for asserting wire stability.
//! - `MockDriver::fixed(out)` — every call returns the supplied output;
//!   used by Phase 3 dogfood scenarios to inject high/low confidence and
//!   single-file vs multi-file diffs.
//! - `MockDriver::schema_mismatch(msg)` — every call returns
//!   [`DiagnoseError::SchemaMismatch`] for FR-93 degraded-signal tests.

use std::collections::hash_map::DefaultHasher;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use aotf_core_types::Finding;

use crate::{BackendDriver, DiagnoseError, DiagnosisOutput};

pub struct MockDriver {
    behavior: Behavior,
}

enum Behavior {
    Deterministic { with_diff: bool },
    Fixed(DiagnosisOutput),
    SchemaMismatch(String),
}

impl MockDriver {
    /// Output is a pure function of the finding id; no diff proposed.
    pub fn deterministic() -> Self {
        Self {
            behavior: Behavior::Deterministic { with_diff: false },
        }
    }

    /// Same as `deterministic()` but emits a synthetic single-file diff.
    pub fn deterministic_with_diff() -> Self {
        Self {
            behavior: Behavior::Deterministic { with_diff: true },
        }
    }

    /// Returns `output` for every call. Cloning happens per-call.
    pub fn fixed(output: DiagnosisOutput) -> Self {
        Self {
            behavior: Behavior::Fixed(output),
        }
    }

    /// Returns `DiagnoseError::SchemaMismatch(msg)` for every call. Used to
    /// drive FR-93 degraded-signal paths in tests.
    pub fn schema_mismatch(msg: impl Into<String>) -> Self {
        Self {
            behavior: Behavior::SchemaMismatch(msg.into()),
        }
    }
}

impl BackendDriver for MockDriver {
    fn diagnose(
        &self,
        finding: &Finding,
    ) -> impl Future<Output = Result<DiagnosisOutput, DiagnoseError>> + Send {
        let result = match &self.behavior {
            Behavior::Deterministic { with_diff } => Ok(deterministic_output(finding, *with_diff)),
            Behavior::Fixed(out) => Ok(out.clone()),
            Behavior::SchemaMismatch(msg) => Err(DiagnoseError::SchemaMismatch(msg.clone())),
        };
        async move { result }
    }
}

/// Pure function from `Finding` to `DiagnosisOutput`. Same id ⇒ same output.
fn deterministic_output(finding: &Finding, with_diff: bool) -> DiagnosisOutput {
    let mut hasher = DefaultHasher::new();
    finding.id.0.hash(&mut hasher);
    let h = hasher.finish();

    let prefix: String = finding.id.0.chars().take(8).collect();
    DiagnosisOutput {
        file: PathBuf::from(format!("mock/finding-{prefix}.rs")),
        line: ((h >> 16) % 1000) as u32 + 1,
        summary: format!("mock: {}", finding.summary),
        suggested_diff: with_diff.then(|| {
            format!(
                "@@ -1,1 +1,1 @@\n-bug at synthetic line\n+fix at synthetic line\n# id={}\n",
                finding.id
            )
        }),
        reasoning: format!("deterministic mock keyed by finding id {}", finding.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aotf_core_types::{ActionTier, FindingId, FindingSource};
    use serde_json::json;

    fn finding(id: &str, summary: &str) -> Finding {
        Finding {
            id: FindingId(id.into()),
            tier: ActionTier::Draft,
            source: FindingSource::Manual,
            summary: summary.into(),
            payload: json!({}),
            created_at_micros: 0,
            lamport: 0,
            confidence: 0.0,
        }
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn deterministic_is_a_pure_function_of_id() {
        let d = MockDriver::deterministic();
        let f = finding("019e0000-0000-7000-8000-000000000001", "first");
        let a = block_on(d.diagnose(&f)).unwrap();
        let b = block_on(d.diagnose(&f)).unwrap();
        assert_eq!(a, b, "same finding must produce identical output");
    }

    #[test]
    fn deterministic_differs_across_findings() {
        let d = MockDriver::deterministic();
        let f1 = finding("019e0000-0000-7000-8000-000000000001", "x");
        let f2 = finding("019e0000-0000-7000-8000-000000000002", "x");
        let a = block_on(d.diagnose(&f1)).unwrap();
        let b = block_on(d.diagnose(&f2)).unwrap();
        assert_ne!(a, b, "different finding ids must diverge");
    }

    #[test]
    fn deterministic_with_diff_emits_diff() {
        let d = MockDriver::deterministic_with_diff();
        let f = finding("019e0000-0000-7000-8000-000000000003", "y");
        let out = block_on(d.diagnose(&f)).unwrap();
        let diff = out.suggested_diff.expect("diff present");
        assert!(diff.starts_with("@@"));
        assert!(diff.contains(&f.id.0));
    }

    #[test]
    fn fixed_returns_supplied_output() {
        let target = DiagnosisOutput {
            file: PathBuf::from("a/b.rs"),
            line: 7,
            summary: "fixed".into(),
            suggested_diff: None,
            reasoning: "test".into(),
        };
        let d = MockDriver::fixed(target.clone());
        let out = block_on(d.diagnose(&finding("any", "any"))).unwrap();
        assert_eq!(out, target);
    }

    #[test]
    fn schema_mismatch_surfaces_as_error() {
        let d = MockDriver::schema_mismatch("missing field `summary`");
        let err = block_on(d.diagnose(&finding("z", "z"))).unwrap_err();
        match err {
            DiagnoseError::SchemaMismatch(m) => assert!(m.contains("summary")),
            other => panic!("expected SchemaMismatch, got {other:?}"),
        }
    }
}
