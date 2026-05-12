// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Integration tests for `aotf diagnose --pre-push` (FR-14 partial).
//!
//! Spawns the compiled `aotf` binary against a temp git repo. Three
//! scenarios from the plan:
//!
//! 1. Stage `migrations/0099_add_column.sql` → exit 1.
//! 2. Stage `src/foo.rs` only → exit 0 (advisory).
//! 3. Stage both → exit 1 (IRREVERSIBLE wins).

use std::path::PathBuf;
use std::process::Command;

fn aotf_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_aotf"))
}

fn init_repo(dir: &std::path::Path) {
    for args in [
        &["init", "-q", "--initial-branch=main"][..],
        &["config", "user.email", "t@example.com"][..],
        &["config", "user.name", "t"][..],
        // Need a HEAD so `git diff --cached` works against the empty
        // tree on the first push.
        &["commit", "--allow-empty", "-q", "-m", "init"][..],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
}

fn run_pre_push(dir: &std::path::Path) -> std::process::Output {
    Command::new(aotf_bin())
        .args(["diagnose", "--pre-push"])
        .current_dir(dir)
        .env("HOME", dir) // isolate ~/.aotf
        .output()
        .unwrap()
}

fn stage(dir: &std::path::Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, body).unwrap();
    let s = Command::new("git")
        .args(["add", rel])
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(s.success());
}

#[test]
fn migration_blocks_with_exit_1() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    stage(
        dir.path(),
        "migrations/0099_add_column.sql",
        "ALTER TABLE x;",
    );

    let out = run_pre_push(dir.path());
    assert!(!out.status.success(), "expected non-zero exit");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("IRREVERSIBLE"),
        "stderr should mention IRREVERSIBLE; got: {stderr}"
    );
}

#[test]
fn reversible_only_exits_zero_advisory() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    stage(dir.path(), "src/foo.rs", "fn main() {}");

    let out = run_pre_push(dir.path());
    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn irreversible_wins_when_mixed() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    stage(dir.path(), "src/foo.rs", "fn main() {}");
    stage(dir.path(), "migrations/0099.sql", "DROP TABLE x;");

    let out = run_pre_push(dir.path());
    assert!(
        !out.status.success(),
        "IRREVERSIBLE must block over REVERSIBLE"
    );
}

#[test]
fn empty_staged_exits_zero() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    // No `git add`.

    let out = run_pre_push(dir.path());
    assert!(
        out.status.success(),
        "empty staged set must permit push; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}
