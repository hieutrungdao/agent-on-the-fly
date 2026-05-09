// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf-diagnose` — AI diagnosis subprocess wrapper.
//!
//! Defines the [`BackendDriver`] abstraction (FR-61): one trait, one async
//! method, swappable backends. Concrete drivers land in tasks 1.4
//! (`MockDriver`) and 1.5 (`ClaudeCodeDriver`); the [`DiagnosisOutput`]
//! struct fields land in task 1.3.

use std::future::Future;
use std::time::Duration;

use aotf_core_types::Finding;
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

/// Output of a single diagnosis. Task 1.3 fills in the fields
/// (`file`, `line`, `summary`, `suggested_diff`, `reasoning`) and adds
/// the round-trip serde test; today this is a placeholder that lets the
/// trait signature compile.
#[derive(Debug, Clone, Default)]
pub struct DiagnosisOutput;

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
}
