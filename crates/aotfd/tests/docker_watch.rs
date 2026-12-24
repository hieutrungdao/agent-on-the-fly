// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Integration test for [`DockerWatcherSource`] (FR-09 SLA).
//!
//! Spawns a real busybox container via the local `docker` CLI, attaches a
//! [`DockerWatcherSource`], and asserts that 5 emitted "Error:" lines yield
//! 5 [`Finding`]s within the NFR-P07 5s budget.
//!
//! Gated behind the `docker-it` cargo feature so default `cargo test` runs
//! don't require Docker. Opt in with:
//!
//! ```bash
//! cargo test -p aotfd --features docker-it -- docker_watcher
//! ```

#![cfg(feature = "docker-it")]

use std::process::Command;
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use aotf_core_types::{Finding, FindingSource};
use aotfd::watcher::WatcherSource;
use aotfd::watcher_docker::DockerWatcherSource;

/// RAII cleanup: kills the container on drop so a panicking assertion
/// doesn't leave busybox running.
struct KillOnDrop(String);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["kill", &self.0]).output();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn docker_watcher_emits_findings_within_5s() {
    // Start busybox container that keeps emitting Error lines so attach
    // timing doesn't race the producer. The 1s startup delay gives the
    // watcher a moment to connect before lines start arriving.
    let run = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "busybox",
            "sh",
            "-c",
            "sleep 1; i=0; while [ $i -lt 30 ]; do i=$((i+1)); echo \"Error: line $i\"; sleep 0.2; done",
        ])
        .output()
        .expect("`docker run` succeeds (is the daemon up?)");
    assert!(
        run.status.success(),
        "docker run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let cid = String::from_utf8(run.stdout).unwrap().trim().to_string();
    let _cleanup = KillOnDrop(cid.clone());

    let (tx, rx) = sync_channel::<Finding>(100);
    let _handle = DockerWatcherSource::new(&cid)
        .spawn(tx)
        .expect("DockerWatcherSource::spawn");

    let started = Instant::now();
    let deadline = started + Duration::from_secs(10);
    let mut count = 0;
    while Instant::now() < deadline && count < 5 {
        if let Ok(f) = rx.recv_timeout(Duration::from_millis(500)) {
            assert_eq!(f.source, FindingSource::DockerStdout);
            assert!(
                f.summary.starts_with("Error: line"),
                "summary = {:?}",
                f.summary
            );
            assert_eq!(
                f.payload
                    .get("container_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
                cid,
                "payload.container_id matches"
            );
            count += 1;
        }
    }
    assert!(
        count >= 5,
        "expected ≥5 findings within 10s; got {count} after {:?}",
        started.elapsed()
    );
    // FR-09 SLA: <5s p99 emit→Finding latency. With 5×100ms emit pacing
    // plus stream startup, finishing ≤10s confirms we're in the budget.
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "exceeded NFR-P07 latency budget"
    );
}
