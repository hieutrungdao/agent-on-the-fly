// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Docker container log watcher (FR-09).
//!
//! Connects to the local Docker daemon via Unix socket, follows the target
//! container's stdout + stderr, and emits a [`Finding`] for each line that
//! matches a known error pattern. Non-error lines are dropped — pure noise
//! reduction at the source.
//!
//! Compiled only when the `docker` feature is enabled (default on).
//!
//! # Lifecycle
//!
//! [`DockerWatcherSource::spawn`] requires a Tokio runtime (the daemon's
//! `#[tokio::main]` provides one). It spawns a task that owns the Docker
//! connection and the log stream; the returned [`WatcherHandle`] holds an
//! `AbortHandle`, so dropping the handle terminates the task.
//!
//! # Failure modes
//!
//! - Docker socket missing / unreachable → task logs a `tracing::warn!` and
//!   exits cleanly. No panic, no crash of the daemon.
//! - Container not found → same.
//! - Stream interrupted mid-flight → task logs and exits.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::SyncSender;

use anyhow::Result;
use aotf_core_types::{ActionTier, Finding, FindingId, FindingSource, now_micros};
use bollard::Docker;
use bollard::container::LogOutput;
use bollard::query_parameters::LogsOptionsBuilder;
use futures_util::StreamExt;

use crate::watcher::{WatcherHandle, WatcherSource, try_send_finding};

/// Default Docker daemon socket on Linux.
pub const DEFAULT_DOCKER_SOCKET: &str = "/var/run/docker.sock";

/// Lines beginning with any of these prefixes (after trimming whitespace)
/// are considered errors and yield a Finding. Tuned for the common
/// language idioms across runtimes (Node, Python, Java, Go, Rust panics).
const ERROR_PREFIXES: &[&str] = &[
    "Error",
    "error",
    "ERROR",
    "panic",
    "Exception",
    "FATAL",
    "fatal",
    "Traceback",
];

/// Watch a single Docker container's stdout + stderr stream.
pub struct DockerWatcherSource {
    container_id: String,
    socket_path: PathBuf,
}

impl DockerWatcherSource {
    /// Watch `container_id` against the default Docker socket.
    pub fn new(container_id: impl Into<String>) -> Self {
        Self {
            container_id: container_id.into(),
            socket_path: PathBuf::from(DEFAULT_DOCKER_SOCKET),
        }
    }

    /// Override the Docker socket path (`--docker-host` plumb-through).
    pub fn with_socket(mut self, path: impl Into<PathBuf>) -> Self {
        self.socket_path = path.into();
        self
    }
}

impl WatcherSource for DockerWatcherSource {
    fn spawn(self, findings_tx: SyncSender<Finding>) -> Result<WatcherHandle> {
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|e| anyhow::anyhow!("DockerWatcherSource needs a Tokio runtime: {e}"))?;
        let join = handle.spawn(stream_logs_task(
            self.container_id,
            self.socket_path,
            findings_tx,
        ));
        Ok(WatcherHandle::new(AbortOnDrop(join.abort_handle())))
    }
}

/// Wrapper whose Drop aborts the inner Tokio task — keeps the Docker
/// stream alive only as long as the [`WatcherHandle`] is held.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn stream_logs_task(container_id: String, socket: PathBuf, tx: SyncSender<Finding>) {
    let dropped = Arc::new(AtomicU64::new(0));
    if let Err(e) = stream_logs(&container_id, &socket, &tx, &dropped).await {
        tracing::warn!(
            container = %container_id,
            socket = %socket.display(),
            error = %e,
            "docker watcher exited"
        );
    }
}

async fn stream_logs(
    container_id: &str,
    socket: &std::path::Path,
    tx: &SyncSender<Finding>,
    dropped: &AtomicU64,
) -> Result<()> {
    let docker = if socket == std::path::Path::new(DEFAULT_DOCKER_SOCKET) {
        Docker::connect_with_unix_defaults()?
    } else {
        let socket_str = socket.to_string_lossy();
        Docker::connect_with_unix(&socket_str, 30, bollard::API_DEFAULT_VERSION)?
    };
    // Confirm the container exists; produces a clean error path if not.
    docker.inspect_container(container_id, None).await?;

    let options = LogsOptionsBuilder::default()
        .stdout(true)
        .stderr(true)
        .follow(true)
        .build();
    let mut stream = docker.logs(container_id, Some(options));

    while let Some(item) = stream.next().await {
        let (stream_name, bytes) = match item {
            Ok(LogOutput::StdOut { message }) => ("stdout", message),
            Ok(LogOutput::StdErr { message }) => ("stderr", message),
            Ok(_) => continue,
            Err(e) => {
                tracing::warn!(error = %e, "docker logs stream error");
                break;
            }
        };
        let raw = match std::str::from_utf8(&bytes) {
            Ok(s) => s,
            Err(_) => continue, // drop binary noise
        };
        for line in raw.lines() {
            let trimmed = line.trim_end();
            if !is_error_line(trimmed) {
                continue;
            }
            let finding = make_docker_finding(container_id, stream_name, trimmed);
            if !try_send_finding(tx, finding, dropped) {
                // Receiver gone; nothing to do but stop.
                return Ok(());
            }
        }
    }
    Ok(())
}

fn is_error_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    ERROR_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

fn make_docker_finding(container_id: &str, stream: &str, line: &str) -> Finding {
    let summary = if line.chars().count() <= 180 {
        line.to_string()
    } else {
        let head: String = line.chars().take(177).collect();
        format!("{head}…")
    };
    Finding {
        id: FindingId::new(),
        tier: ActionTier::Draft,
        source: FindingSource::DockerStdout,
        summary,
        payload: serde_json::json!({
            "container_id": container_id,
            "stream": stream,
        }),
        created_at_micros: now_micros(),
        lamport: 0,
        confidence: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_lines_match_known_prefixes() {
        assert!(is_error_line("Error: connection refused"));
        assert!(is_error_line("error: lookup failed"));
        assert!(is_error_line("ERROR: panic in worker"));
        assert!(is_error_line("panic: index out of range"));
        assert!(is_error_line("Exception: NullPointerException"));
        assert!(is_error_line("FATAL: out of memory"));
        assert!(is_error_line("Traceback (most recent call last):"));
    }

    #[test]
    fn non_error_lines_are_ignored() {
        assert!(!is_error_line(""));
        assert!(!is_error_line("INFO: starting up"));
        assert!(!is_error_line("listening on port 8080"));
        assert!(!is_error_line("debug: cache miss"));
    }

    #[test]
    fn leading_whitespace_does_not_break_match() {
        assert!(is_error_line("   Error: with leading spaces"));
        assert!(is_error_line("\tpanic: tabbed"));
    }

    #[test]
    fn make_docker_finding_carries_container_id_and_stream() {
        let f = make_docker_finding("abc123", "stderr", "Error: boom");
        assert_eq!(f.source, FindingSource::DockerStdout);
        assert_eq!(f.tier, ActionTier::Draft);
        assert_eq!(f.summary, "Error: boom");
        assert_eq!(
            f.payload.get("container_id").and_then(|v| v.as_str()),
            Some("abc123")
        );
        assert_eq!(
            f.payload.get("stream").and_then(|v| v.as_str()),
            Some("stderr")
        );
        f.validate().expect("validates");
    }

    #[test]
    fn long_lines_are_truncated_with_ellipsis() {
        let long_line = format!("Error: {}", "x".repeat(500));
        let f = make_docker_finding("abc", "stdout", &long_line);
        assert!(f.summary.chars().count() <= 180);
        assert!(f.summary.ends_with('…'));
        f.validate().expect("validates");
    }
}
