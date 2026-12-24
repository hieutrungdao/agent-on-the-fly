// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Append-only audit log.
//!
//! The public surface is intentionally narrow: callers can [`Storage::append`]
//! a new entry and [`Storage::list`] entries since a given id. No update, no
//! delete — the type system is the append-only enforcement.

use crate::{Storage, StorageError};
use aotf_core_types::ActionTier;
use rusqlite::params;
use serde::{Deserialize, Serialize};

/// Verdict recorded in the audit log. Beyond the basic ALLOW / DENY pair,
/// `Suppressed` (FR-10 dedup) and `RateLimited` (FR-11) record findings
/// that never reached the diagnose path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AuditDecision {
    Allow,
    Deny,
    /// Suppressed by the dedup gate (FR-10) — same `(source, summary)` was
    /// seen recently within the configured window.
    Suppressed,
    /// Dropped by the per-source rate limiter (FR-11) — bucket empty.
    RateLimited,
}

impl AuditDecision {
    pub fn as_wire_str(&self) -> &'static str {
        match self {
            Self::Allow => "ALLOW",
            Self::Deny => "DENY",
            Self::Suppressed => "SUPPRESSED",
            Self::RateLimited => "RATE_LIMITED",
        }
    }

    fn from_wire_str(s: &str) -> Result<Self, StorageError> {
        match s {
            "ALLOW" => Ok(Self::Allow),
            "DENY" => Ok(Self::Deny),
            "SUPPRESSED" => Ok(Self::Suppressed),
            "RATE_LIMITED" => Ok(Self::RateLimited),
            other => Err(StorageError::CorruptedRow(format!(
                "unknown decision: {other}"
            ))),
        }
    }
}

/// A new audit entry — no id yet, [`Storage::append`] assigns one.
///
/// The four `*_consent_*` / `approver*` / `assertion_hash` fields are the
/// FR-66 IRREVERSIBLE-tier columns. Non-IRREVERSIBLE callers leave them
/// `None`. The full set is populated only when an FR-106 consent-token
/// flow has gated an IRREVERSIBLE action; see
/// [`NewAuditEntry::with_irreversible_consent`].
#[derive(Debug, Clone)]
pub struct NewAuditEntry {
    pub finding_id: String,
    pub tier: ActionTier,
    pub decision: AuditDecision,
    pub reason: String,
    pub created_micros: i64,
    pub payload: serde_json::Value,
    /// FR-66: identity of the human who authorized the IRREVERSIBLE action.
    pub approver: Option<String>,
    /// FR-66: free-form approval rationale (target ≥20 chars when populated).
    pub approver_reason: Option<String>,
    /// FR-66: opaque consent-token id (FR-106 issuance system).
    pub consent_token_id: Option<String>,
    /// FR-66: SHA-256 of the WebAuthn assertion that produced the token.
    pub assertion_hash: Option<String>,
}

impl NewAuditEntry {
    /// Build a non-IRREVERSIBLE audit entry. The four FR-66 consent
    /// fields default to `None`; callers crossing the IRREVERSIBLE
    /// boundary chain [`Self::with_irreversible_consent`] to populate
    /// them once the FR-106 consent-token flow succeeds.
    pub fn new(
        finding_id: impl Into<String>,
        tier: ActionTier,
        decision: AuditDecision,
        reason: impl Into<String>,
        created_micros: i64,
        payload: serde_json::Value,
    ) -> Self {
        Self {
            finding_id: finding_id.into(),
            tier,
            decision,
            reason: reason.into(),
            created_micros,
            payload,
            approver: None,
            approver_reason: None,
            consent_token_id: None,
            assertion_hash: None,
        }
    }

    /// Attach the four FR-66 IRREVERSIBLE-tier consent fields. The base
    /// entry is built normally with the consent fields left at `None`;
    /// callers entering an IRREVERSIBLE action chain `with_irreversible_consent`
    /// to fill them in once the FR-106 consent-token issuance succeeds.
    pub fn with_irreversible_consent(
        mut self,
        approver: impl Into<String>,
        approver_reason: impl Into<String>,
        consent_token_id: impl Into<String>,
        assertion_hash: impl Into<String>,
    ) -> Self {
        self.approver = Some(approver.into());
        self.approver_reason = Some(approver_reason.into());
        self.consent_token_id = Some(consent_token_id.into());
        self.assertion_hash = Some(assertion_hash.into());
        self
    }
}

/// A persisted audit entry, with the autoincrement id assigned by SQLite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub id: u64,
    pub finding_id: String,
    pub tier: ActionTier,
    pub decision: AuditDecision,
    pub reason: String,
    pub created_micros: i64,
    pub payload: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent_token_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assertion_hash: Option<String>,
}

fn parse_tier(s: &str) -> Result<ActionTier, StorageError> {
    match s {
        "READ" => Ok(ActionTier::Read),
        "DRAFT" => Ok(ActionTier::Draft),
        "PROPOSE" => Ok(ActionTier::Propose),
        "EXECUTE_REVERSIBLE" => Ok(ActionTier::ExecuteReversible),
        "EXECUTE_IRREVERSIBLE" => Ok(ActionTier::ExecuteIrreversible),
        other => Err(StorageError::CorruptedRow(format!("unknown tier: {other}"))),
    }
}

impl Storage {
    /// Append an entry. Returns the assigned id (autoincrement; total order
    /// per single-writer invariant).
    pub fn append(&self, entry: NewAuditEntry) -> Result<u64, StorageError> {
        let conn = self.conn.lock().expect("audit mutex poisoned");
        let payload_json = serde_json::to_string(&entry.payload)?;
        conn.execute(
            "INSERT INTO audit_entry \
             (finding_id, tier, decision, reason, created_micros, payload_json, \
              approver, approver_reason, consent_token_id, assertion_hash) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                entry.finding_id,
                entry.tier.as_wire_str(),
                entry.decision.as_wire_str(),
                entry.reason,
                entry.created_micros,
                payload_json,
                entry.approver,
                entry.approver_reason,
                entry.consent_token_id,
                entry.assertion_hash,
            ],
        )?;
        Ok(conn.last_insert_rowid() as u64)
    }

    /// Return entries with id strictly greater than `since_id` (or all if
    /// `since_id` is `None`), in ascending id order.
    pub fn list(&self, since_id: Option<u64>) -> Result<Vec<AuditEntry>, StorageError> {
        let conn = self.conn.lock().expect("audit mutex poisoned");
        let since: i64 = since_id.unwrap_or(0) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, finding_id, tier, decision, reason, created_micros, payload_json, \
                    approver, approver_reason, consent_token_id, assertion_hash \
             FROM audit_entry \
             WHERE id > ?1 \
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![since], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
            ))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (
                id,
                finding_id,
                tier_s,
                decision_s,
                reason,
                created_micros,
                payload_json,
                approver,
                approver_reason,
                consent_token_id,
                assertion_hash,
            ) = row?;
            let tier = parse_tier(&tier_s)?;
            let decision = AuditDecision::from_wire_str(&decision_s)?;
            let payload: serde_json::Value = serde_json::from_str(&payload_json)?;
            out.push(AuditEntry {
                id: id as u64,
                finding_id,
                tier,
                decision,
                reason,
                created_micros,
                payload,
                approver,
                approver_reason,
                consent_token_id,
                assertion_hash,
            });
        }
        Ok(out)
    }
}
