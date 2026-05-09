// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! FR-105 AC.2 mutation tripwire.
//!
//! Default build: the assertions below must hold (allow == true for READ,
//! allow == false for EXECUTE_IRREVERSIBLE).
//!
//! Under `cargo test -p aotf-gatekeeper --features mutation`: the gate's
//! `apply_mutation` shim flips every verdict, so both assertions fail. This
//! is a *required* outcome — it proves the tests exercise the policy
//! behavior end-to-end through the JSON-RPC dispatcher, not just the pure
//! `gate_*` functions in isolation.
//!
//! To run the mutation check locally:
//!   cargo test -p aotf-gatekeeper --features mutation 2>&1 | grep FAILED
//! At least one FAILED line must appear; if zero appear, the test suite is
//! not actually covering the gate behavior and the mutation feature has no
//! tripwire to trip.

use aotf_gatekeeper::process_line;
use aotf_ipc_protocol::{JsonRpcRequest, methods};
use aotf_storage::Storage;
use serde_json::json;
use tempfile::tempdir;

fn evaluate_through_dispatcher(tier: &str, storage: &Storage) -> serde_json::Value {
    let req = JsonRpcRequest::new(
        methods::GATE_EVALUATE,
        json!({"tier": tier, "findingId": "tripwire"}),
        json!(1),
    );
    let line = serde_json::to_string(&req).unwrap();
    let resp = process_line(&line, storage);
    resp.result.expect("dispatcher should return a result")
}

#[test]
fn read_through_dispatcher_is_allowed() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).unwrap();
    let result = evaluate_through_dispatcher("READ", &storage);
    assert_eq!(
        result.get("allow"),
        Some(&json!(true)),
        "READ must be allowed under default build (mutation tripwire)"
    );
}

#[test]
fn execute_irreversible_through_dispatcher_is_denied() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("audit.db")).unwrap();
    let result = evaluate_through_dispatcher("EXECUTE_IRREVERSIBLE", &storage);
    assert_eq!(
        result.get("allow"),
        Some(&json!(false)),
        "EXECUTE_IRREVERSIBLE must be denied under default build (mutation tripwire)"
    );
}
