// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf-gatekeeper` library surface.
//!
//! Exposes the JSON-RPC line dispatcher (`process_line`) plus the gate and
//! tier-map modules so integration tests in `tests/` can drive the wire-level
//! flow without spawning a subprocess. The binary in `src/main.rs` is a thin
//! tokio orchestrator over this surface.

pub mod gate;
pub mod tier_map;

use aotf_core_types::ActionTier;
use aotf_ipc_protocol::{JsonRpcError, JsonRpcRequest, JsonRpcResponse, error_codes, methods};
use aotf_storage::{AuditDecision, NewAuditEntry, Storage};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateParams {
    pub tier: ActionTier,
    #[serde(default)]
    pub finding_id: Option<String>,
    #[serde(default)]
    pub reason_hint: Option<String>,
}

/// Parse a single line of JSON-RPC, dispatch to the gate, write an audit
/// entry, and return the response. Public so `tests/` can drive it.
pub fn process_line(line: &str, storage: &Storage) -> JsonRpcResponse {
    let req: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            return JsonRpcResponse::failure(
                JsonRpcError::new(error_codes::PARSE_ERROR, format!("parse: {e}")),
                Value::Null,
            );
        }
    };

    // FR-105 invariant: unknown methods never reach a tier branch. The
    // tier-map is the authoritative method-namespace whitelist.
    if tier_map::classify(&req.method).is_none() {
        return JsonRpcResponse::failure(
            JsonRpcError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("unknown method: {}", req.method),
            ),
            req.id,
        );
    }

    if req.method == methods::GATE_EVALUATE {
        let params: EvaluateParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                return JsonRpcResponse::failure(
                    JsonRpcError::new(error_codes::INVALID_PARAMS, format!("params: {e}")),
                    req.id,
                );
            }
        };
        let decision = gate::evaluate(params.tier);
        let audit_decision = if decision.allow {
            AuditDecision::Allow
        } else {
            AuditDecision::Deny
        };
        let payload = json!({
            "method": methods::GATE_EVALUATE,
            "reasonHint": params.reason_hint,
        });
        let entry = NewAuditEntry {
            finding_id: params.finding_id.unwrap_or_else(|| "-".into()),
            tier: decision.tier,
            decision: audit_decision,
            reason: decision.reason.clone(),
            created_micros: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros() as i64)
                .unwrap_or(0),
            payload,
            // FR-66 IRREVERSIBLE-tier consent fields. The walking-skeleton
            // gatekeeper denies IRREVERSIBLE before reaching here, so these
            // are always None on the path that audits a denied attempt.
            // FR-106 wiring will populate them when an IRREVERSIBLE action
            // is allowed.
            approver: None,
            approver_reason: None,
            consent_token_id: None,
            assertion_hash: None,
        };
        if let Err(e) = storage.append(entry) {
            return JsonRpcResponse::failure(
                JsonRpcError::new(error_codes::INTERNAL_ERROR, format!("audit append: {e}")),
                req.id,
            );
        }
        let result = serde_json::to_value(&decision).unwrap_or(Value::Null);
        return JsonRpcResponse::success(result, req.id);
    }

    if req.method == methods::DAEMON_PING {
        return JsonRpcResponse::success(json!({"pong": true}), req.id);
    }

    // Method is in the tier-map but the gatekeeper doesn't dispatch it here.
    // (E.g. `audit.append` / `audit.list` — those route through the daemon.)
    JsonRpcResponse::failure(
        JsonRpcError::new(
            error_codes::METHOD_NOT_FOUND,
            format!("not served by gatekeeper: {}", req.method),
        ),
        req.id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn fresh_storage() -> (tempfile::TempDir, Storage) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("aotf.db");
        let s = Storage::open(&path).unwrap();
        (dir, s)
    }

    #[test]
    fn process_line_allows_draft_and_audits() {
        let (_dir, storage) = fresh_storage();
        let req = JsonRpcRequest::new(
            methods::GATE_EVALUATE,
            json!({"tier": "DRAFT", "findingId": "abc"}),
            json!(1),
        );
        let line = serde_json::to_string(&req).unwrap();
        let resp = process_line(&line, &storage);
        assert!(resp.error.is_none(), "unexpected error: {:?}", resp.error);
        let entries = storage.list(None).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].decision, AuditDecision::Allow);
        assert_eq!(entries[0].tier, ActionTier::Draft);
    }

    #[test]
    fn process_line_denies_irreversible_and_audits() {
        let (_dir, storage) = fresh_storage();
        let req = JsonRpcRequest::new(
            methods::GATE_EVALUATE,
            json!({"tier": "EXECUTE_IRREVERSIBLE", "findingId": "xyz"}),
            json!(2),
        );
        let line = serde_json::to_string(&req).unwrap();
        let resp = process_line(&line, &storage);
        assert!(resp.error.is_none());
        let result = resp.result.unwrap();
        assert_eq!(result.get("allow"), Some(&json!(false)));
        let entries = storage.list(None).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].decision, AuditDecision::Deny);
    }

    #[test]
    fn process_line_method_not_found() {
        let (_dir, storage) = fresh_storage();
        let req = JsonRpcRequest::new("nope", json!({}), json!(3));
        let line = serde_json::to_string(&req).unwrap();
        let resp = process_line(&line, &storage);
        assert_eq!(
            resp.error.unwrap().code,
            error_codes::METHOD_NOT_FOUND,
            "expected METHOD_NOT_FOUND"
        );
    }

    #[test]
    fn process_line_parse_error_returns_null_id() {
        let (_dir, storage) = fresh_storage();
        let resp = process_line("{not json", &storage);
        assert_eq!(resp.error.unwrap().code, error_codes::PARSE_ERROR);
        assert_eq!(resp.id, Value::Null);
    }
}
