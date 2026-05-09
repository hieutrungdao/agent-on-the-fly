// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Test helper for the NFR-R02 SIGKILL durability integration test.
//!
//! Args: `<db-path> <count> <pace-millis>`
//!
//! Opens the DB, writes `<count>` audit entries, sleeping `<pace-millis>`
//! between each. After every successful `append`, prints the assigned id
//! to stdout and flushes. The integration test parent reads the streamed
//! ids, sends SIGKILL mid-batch, then reopens the DB and asserts every
//! id printed here is still present.
//!
//! Not user-facing; lives next to the lib so `CARGO_BIN_EXE_durability_writer`
//! is set when the integration test binary is built.

use aotf_core_types::ActionTier;
use aotf_storage::{AuditDecision, NewAuditEntry, Storage};
use serde_json::json;
use std::io::Write;
use std::time::Duration;

fn main() {
    let mut args = std::env::args().skip(1);
    let db_path = args.next().expect("db_path arg");
    let count: usize = args
        .next()
        .expect("count arg")
        .parse()
        .expect("parse count");
    let pace_ms: u64 = args
        .next()
        .expect("pace_ms arg")
        .parse()
        .expect("parse pace_ms");

    let storage = Storage::open(&db_path).expect("open storage");
    let stdout = std::io::stdout();
    let mut handle = stdout.lock();

    for i in 0..count {
        let id = storage
            .append(NewAuditEntry {
                finding_id: format!("durability-{i:04}"),
                tier: ActionTier::Draft,
                decision: AuditDecision::Allow,
                reason: "durability writer".into(),
                created_micros: i as i64,
                payload: json!({"i": i}),
                approver: None,
                approver_reason: None,
                consent_token_id: None,
                assertion_hash: None,
            })
            .expect("append");
        writeln!(handle, "{id}").expect("write stdout");
        handle.flush().expect("flush stdout");
        std::thread::sleep(Duration::from_millis(pace_ms));
    }
}
