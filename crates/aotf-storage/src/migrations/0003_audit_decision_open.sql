-- Slice B: drop the `decision IN ('ALLOW','DENY')` CHECK constraint so new
-- variants (SUPPRESSED for FR-10 dedup, RATE_LIMITED for FR-11) can land
-- without a migration each. Decision validity is now enforced at the Rust
-- layer via `AuditDecision::from_wire_str`.
--
-- SQLite has no DROP CONSTRAINT, so we recreate the table without the
-- CHECK and copy existing rows over. Indexes are recreated too.

PRAGMA foreign_keys = OFF;

CREATE TABLE audit_entry_new (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    finding_id       TEXT    NOT NULL,
    tier             TEXT    NOT NULL,
    decision         TEXT    NOT NULL,
    reason           TEXT    NOT NULL,
    created_micros   INTEGER NOT NULL,
    payload_json     TEXT    NOT NULL,
    approver         TEXT,
    approver_reason  TEXT,
    consent_token_id TEXT,
    assertion_hash   TEXT
);

INSERT INTO audit_entry_new (
    id, finding_id, tier, decision, reason, created_micros, payload_json,
    approver, approver_reason, consent_token_id, assertion_hash
)
SELECT
    id, finding_id, tier, decision, reason, created_micros, payload_json,
    approver, approver_reason, consent_token_id, assertion_hash
FROM audit_entry;

DROP TABLE audit_entry;
ALTER TABLE audit_entry_new RENAME TO audit_entry;

CREATE INDEX IF NOT EXISTS idx_audit_finding ON audit_entry(finding_id);
CREATE INDEX IF NOT EXISTS idx_audit_created ON audit_entry(created_micros);
