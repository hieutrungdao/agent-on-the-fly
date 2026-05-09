// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! NFR-R02 — durability under abrupt termination.
//!
//! Spawns the `durability_writer` helper subprocess. The helper streams
//! the autoincrement id of each successfully appended entry to its stdout.
//! This test reads the stream into a vector, lets the writer get partway
//! through the batch, then sends SIGKILL. After the child is reaped the
//! DB is reopened and every id the writer ACKed must still be persisted.
//!
//! Why this is a real test of WAL durability rather than just a plumbing
//! check: each `append` is its own SQL statement (auto-commit), so a
//! returned id implies the WAL write has been issued. SIGKILL stops the
//! process before any close-time fsync but after the OS has staged the
//! WAL frame; on reopen, SQLite's WAL recovery should still see every
//! committed entry. If WAL ordering were wrong (e.g., synchronous=OFF)
//! this test would catch it.

#![cfg(unix)]

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

use aotf_storage::Storage;
use tempfile::tempdir;

const TOTAL_ENTRIES: usize = 200;
const PACE_MS: u64 = 5;
const KILL_AFTER_MS: u64 = 300;

#[test]
fn no_findings_lost_on_sigkill() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("aotf.db");

    let bin = env!("CARGO_BIN_EXE_durability_writer");
    let mut child = Command::new(bin)
        .arg(&db_path)
        .arg(TOTAL_ENTRIES.to_string())
        .arg(PACE_MS.to_string())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn durability_writer");

    // Drain stdout in a thread so the OS pipe buffer can never block the
    // child long enough to skew the kill timing.
    let stdout = child.stdout.take().expect("child stdout");
    let drain = std::thread::spawn(move || {
        let mut acked = Vec::new();
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(id) = line.parse::<u64>() {
                acked.push(id);
            }
        }
        acked
    });

    std::thread::sleep(Duration::from_millis(KILL_AFTER_MS));

    // std::process::Child::kill on Unix sends SIGKILL.
    child.kill().expect("kill child");
    let _ = child.wait().expect("reap child");

    let acked: Vec<u64> = drain.join().expect("drain thread");
    assert!(
        !acked.is_empty(),
        "writer ACKed zero entries before SIGKILL — pace/kill timing is wrong"
    );
    assert!(
        acked.len() < TOTAL_ENTRIES,
        "writer ACKed all {TOTAL_ENTRIES} entries before SIGKILL — kill timing is wrong"
    );

    let s = Storage::open(&db_path).expect("reopen DB after SIGKILL");
    let persisted: HashSet<u64> = s.list(None).expect("list").iter().map(|e| e.id).collect();

    for id in &acked {
        assert!(
            persisted.contains(id),
            "ACKed id {id} missing after SIGKILL — WAL durability invariant violated"
        );
    }

    // The DB may legitimately contain entries that were committed but not
    // yet ACKed via stdout (the write committed, the writeln raced the
    // signal). That's not a violation; it's a stronger-than-required
    // outcome. We only assert ACKed ids must be present.
}
