// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf-diagnose` — AI diagnosis subprocess wrapper.
//!
//! Defines the [`BackendDriver`] abstraction (FR-61): one trait, one async
//! method, swappable backends. Concrete drivers land in tasks 1.4
//! (`MockDriver`) and 1.5 (`ClaudeCodeDriver`); the [`DiagnosisOutput`]
//! struct fields land in task 1.3.

pub mod claude_code;
pub mod confidence;

#[cfg(any(test, feature = "mock"))]
pub mod mock;

pub use confidence::compute_confidence;

use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use aotf_core_types::Finding;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors a backend driver may surface. Each variant maps to a specific
/// degraded-signal contract from the PRD so the daemon can route by class:
///
/// - [`DiagnoseError::SchemaMismatch`] → FR-93 degraded (backend produced
///   output that didn't parse against the schema; surface to operator).
/// - [`DiagnoseError::Timeout`] → FR-63 fallback to detection-only (backend
///   is too slow; emit the Finding without a Decision).
/// - [`DiagnoseError::Subprocess`] / [`DiagnoseError::Io`] → infrastructure
///   error, surfaced upward without retry.
#[derive(Debug, Error)]
pub enum DiagnoseError {
    #[error("backend subprocess error: {0}")]
    Subprocess(String),
    #[error("schema mismatch: {0}")]
    SchemaMismatch(String),
    #[error("timeout after {0:?}")]
    Timeout(Duration),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Output of a single diagnosis.
///
/// Wire format is camelCase (matching the rest of AOTF's JSON-RPC
/// surface). `suggested_diff` is omitted from the JSON when `None` so a
/// diagnosis that found a problem but couldn't propose a patch is
/// distinguishable from a diagnosis that hasn't been parsed yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosisOutput {
    /// File path the diagnosis applies to (relative to repo root).
    pub file: PathBuf,
    /// 1-indexed line number.
    pub line: u32,
    /// One-line human-readable summary.
    pub summary: String,
    /// Optional unified-diff body the gate engine may apply (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_diff: Option<String>,
    /// Free-form reasoning chain. Surfaces in the decision log (FR-20)
    /// and the structured action-point reasoning (FR-92).
    pub reasoning: String,
}

/// AI backend abstraction (FR-61).
///
/// One async method, no other surface. Concrete drivers:
/// - `MockDriver` (task 1.4) — deterministic, in-process, for tests.
/// - `ClaudeCodeDriver` (task 1.5) — subprocess wrapper around the
///   `claude-code` CLI.
///
/// Implementers must be `Send + Sync` so a single driver instance can be
/// shared across the aotfd watcher's tokio tasks (task 1.7).
pub trait BackendDriver: Send + Sync {
    /// Diagnose a single finding. Returns a structured output, or a typed
    /// error whose variant communicates the degraded-signal class.
    ///
    /// Returned future is `+ Send` so callers can `tokio::spawn` it from
    /// the watcher (task 1.7). The desugared `impl Future` form is used
    /// instead of bare `async fn` because async-fn-in-trait does not let
    /// us state that bound today.
    fn diagnose(
        &self,
        finding: &Finding,
    ) -> impl Future<Output = Result<DiagnosisOutput, DiagnoseError>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time-only signature check: anything implementing
    /// `BackendDriver` is usable behind a generic bound. Catches drift in
    /// the trait shape (extra params, wrong return type) at the trait def
    /// rather than waiting for the first concrete driver in 1.4.
    #[allow(dead_code)]
    async fn use_driver<D: BackendDriver>(driver: &D, finding: &Finding) {
        let _ = driver.diagnose(finding).await;
    }

    fn sample(with_diff: bool) -> DiagnosisOutput {
        DiagnosisOutput {
            file: PathBuf::from("src/parse.rs"),
            line: 42,
            summary: "let-binding type does not match annotation".into(),
            suggested_diff: with_diff.then(|| {
                "@@ -10,1 +10,1 @@\n-let x: i32 = \"abc\";\n+let x: &str = \"abc\";\n".into()
            }),
            reasoning: "compiler said expected i32, found &str at line 42".into(),
        }
    }

    #[test]
    fn round_trips_with_suggested_diff() {
        let original = sample(true);
        let json = serde_json::to_string(&original).expect("serialize");
        let back: DiagnosisOutput = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(original, back);
    }

    #[test]
    fn round_trips_without_suggested_diff() {
        let original = sample(false);
        let json = serde_json::to_string(&original).expect("serialize");
        // None must be elided from the wire so consumers can distinguish
        // "no diff proposed" from "field absent because of a parser bug".
        assert!(
            !json.contains("suggestedDiff"),
            "None suggested_diff must be omitted from wire JSON: {json}"
        );
        let back: DiagnosisOutput = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(original, back);
    }

    #[test]
    fn wire_format_is_camel_case() {
        let json = serde_json::to_string(&sample(true)).unwrap();
        assert!(
            json.contains("\"suggestedDiff\""),
            "snake_case leaked to wire: {json}"
        );
        assert!(!json.contains("\"suggested_diff\""));
    }
}
