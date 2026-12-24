// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `ClaudeCodeDriver` — spawn the `claude-code` CLI as a subprocess, pipe
//! the [`Finding`] in as JSON on stdin, and parse the structured JSON
//! output as a [`DiagnosisOutput`].
//!
//! Wire contract for the subprocess (v0.0.2-alpha):
//! - **stdin**: a single `Finding` serialized via `serde_json` (camelCase
//!   per the v1 wire format).
//! - **stdout**: a single `DiagnosisOutput` serialized via `serde_json`
//!   (camelCase). Anything else triggers
//!   [`DiagnoseError::SchemaMismatch`] (FR-93 degraded signal).
//! - **exit code**: 0 on success; non-zero is reported as
//!   [`DiagnoseError::Subprocess`].
//!
//! Phase 1 follow-ups will craft the prompt template that produces the
//! DiagnosisOutput-shaped JSON from `claude-code`'s default envelope; this
//! driver layer just enforces the I/O contract.

use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use aotf_core_types::Finding;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::{BackendDriver, DiagnoseError, DiagnosisOutput};

/// Default subprocess timeout. Aligned with NFR-R01 (<30s end-to-end).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Default executable name. Resolved against `$PATH` at spawn time.
pub const DEFAULT_PROGRAM: &str = "claude-code";

/// Default args for `claude-code` invocation per task 1.5.
pub const DEFAULT_ARGS: &[&str] = &["--print", "--output-format", "json", "--max-turns", "1"];

pub struct ClaudeCodeDriver {
    program: OsString,
    args: Vec<OsString>,
    timeout: Duration,
}

impl Default for ClaudeCodeDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeCodeDriver {
    /// Build a driver with the production defaults: spawn `claude-code` with
    /// the standard one-shot JSON args and a 30s timeout.
    pub fn new() -> Self {
        Self {
            program: DEFAULT_PROGRAM.into(),
            args: DEFAULT_ARGS.iter().map(OsString::from).collect(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Replace the program name (default: `claude-code`). Tests use this to
    /// substitute `sh -c '...'` and stage canned subprocess output.
    pub fn program(mut self, program: impl Into<OsString>) -> Self {
        self.program = program.into();
        self
    }

    /// Replace the argv tail (default: `DEFAULT_ARGS`).
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args = args
            .into_iter()
            .map(|a| a.as_ref().to_os_string())
            .collect();
        self
    }

    /// Override the per-diagnose timeout (default: 30s).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    async fn run_one(&self, finding: &Finding) -> Result<DiagnosisOutput, DiagnoseError> {
        let payload = serde_json::to_vec(finding)
            .map_err(|e| DiagnoseError::Subprocess(format!("serialize finding: {e}")))?;

        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;

        // Stream the Finding into stdin and close so the subprocess sees EOF.
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&payload).await?;
            stdin.shutdown().await?;
        }

        let output = match tokio::time::timeout(self.timeout, child.wait_with_output()).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return Err(DiagnoseError::Io(e)),
            Err(_) => return Err(DiagnoseError::Timeout(self.timeout)),
        };

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(DiagnoseError::Subprocess(format!(
                "exit={:?} stderr={}",
                output.status.code(),
                stderr.trim()
            )));
        }

        serde_json::from_slice::<DiagnosisOutput>(&output.stdout).map_err(|e| {
            let preview = String::from_utf8_lossy(&output.stdout);
            let preview = preview.chars().take(200).collect::<String>();
            DiagnoseError::SchemaMismatch(format!("{e}; stdout preview: {preview}"))
        })
    }
}

impl BackendDriver for ClaudeCodeDriver {
    fn diagnose(
        &self,
        finding: &Finding,
    ) -> impl Future<Output = Result<DiagnosisOutput, DiagnoseError>> + Send {
        // `run_one` is `async fn`, which already returns `impl Future + Send`
        // when its captured state is Send (it is). Calling it directly avoids
        // the clippy::manual_async_fn lint that an `async move { ... }`
        // wrapper would trigger here.
        self.run_one(finding)
    }
}

#[cfg(all(test, unix))]
mod tests {
    //! All tests substitute `sh -c '<script>'` for `claude-code` and stage
    //! canned subprocess outputs. They cover the four contract paths:
    //! valid JSON ⇒ Ok, invalid JSON ⇒ SchemaMismatch, non-zero exit ⇒
    //! Subprocess, and slow subprocess ⇒ Timeout.

    use super::*;
    use aotf_core_types::{ActionTier, FindingId, FindingSource};
    use serde_json::json;
    use std::path::PathBuf;

    fn finding() -> Finding {
        Finding {
            id: FindingId("019e0000-0000-7000-8000-aaaaaaaaaaaa".into()),
            tier: ActionTier::Draft,
            source: FindingSource::Manual,
            summary: "test".into(),
            payload: json!({}),
            created_at_micros: 0,
            lamport: 0,
            confidence: 0.0,
        }
    }

    fn driver_running(script: &str) -> ClaudeCodeDriver {
        ClaudeCodeDriver::new()
            .program("sh")
            .args(["-c", script])
            .timeout(Duration::from_secs(2))
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn valid_json_round_trips_through_subprocess() {
        // The canned stdout is a real DiagnosisOutput-shaped JSON object.
        let script = r#"cat >/dev/null; printf '%s' '{"file":"src/x.rs","line":12,"summary":"oops","reasoning":"because"}'"#;
        let out = block_on(driver_running(script).run_one(&finding())).unwrap();
        assert_eq!(out.file, PathBuf::from("src/x.rs"));
        assert_eq!(out.line, 12);
        assert_eq!(out.summary, "oops");
        assert!(out.suggested_diff.is_none());
    }

    #[test]
    fn malformed_stdout_yields_schema_mismatch() {
        // Subprocess prints something that isn't a valid DiagnosisOutput.
        let script = r#"cat >/dev/null; printf '%s' 'not json at all'"#;
        let err = block_on(driver_running(script).run_one(&finding())).unwrap_err();
        match err {
            DiagnoseError::SchemaMismatch(msg) => {
                assert!(msg.contains("not json"), "preview missing: {msg}");
            }
            other => panic!("expected SchemaMismatch, got {other:?}"),
        }
    }

    #[test]
    fn missing_required_field_yields_schema_mismatch() {
        // Valid JSON but missing required `file`.
        let script = r#"cat >/dev/null; printf '%s' '{"line":1,"summary":"x","reasoning":"y"}'"#;
        let err = block_on(driver_running(script).run_one(&finding())).unwrap_err();
        match err {
            DiagnoseError::SchemaMismatch(_) => {}
            other => panic!("expected SchemaMismatch, got {other:?}"),
        }
    }

    #[test]
    fn nonzero_exit_yields_subprocess_error() {
        let script = r#"cat >/dev/null; echo 'whoops' >&2; exit 7"#;
        let err = block_on(driver_running(script).run_one(&finding())).unwrap_err();
        match err {
            DiagnoseError::Subprocess(msg) => {
                assert!(msg.contains("exit=Some(7)"), "missing exit: {msg}");
                assert!(msg.contains("whoops"), "missing stderr: {msg}");
            }
            other => panic!("expected Subprocess, got {other:?}"),
        }
    }

    #[test]
    fn slow_subprocess_yields_timeout() {
        // sleep longer than the driver's timeout.
        let script = r#"sleep 2; printf '%s' '{}'"#;
        let driver = ClaudeCodeDriver::new()
            .program("sh")
            .args(["-c", script])
            .timeout(Duration::from_millis(100));
        let err = block_on(driver.run_one(&finding())).unwrap_err();
        match err {
            DiagnoseError::Timeout(d) => assert_eq!(d, Duration::from_millis(100)),
            other => panic!("expected Timeout, got {other:?}"),
        }
    }
}
