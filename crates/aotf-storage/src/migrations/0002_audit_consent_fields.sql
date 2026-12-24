-- AOTF audit log schema, v2.
-- Adds the four FR-66 IRREVERSIBLE-tier consent-trail columns. All four are
-- NULL for non-IRREVERSIBLE entries; they are populated only when the
-- FR-106 consent-token flow has gated an IRREVERSIBLE action.
--
-- Naming note: PRD §FR-66 lists "reason ≥ 20 chars" among the IRREVERSIBLE
-- audit fields. The audit_entry table already has a NOT NULL `reason`
-- column carrying the gate decision rationale; that column is preserved
-- and the FR-66 approval reason is stored separately as `approver_reason`.

ALTER TABLE audit_entry ADD COLUMN approver         TEXT;
ALTER TABLE audit_entry ADD COLUMN approver_reason  TEXT;
ALTER TABLE audit_entry ADD COLUMN consent_token_id TEXT;
ALTER TABLE audit_entry ADD COLUMN assertion_hash   TEXT;
