# Integration case study: xMainframe Forge ops dashboard

**Date:** 2026-07-17 · **Consumer:** `xmainframe-forge` (private monorepo — COBOL/JCL
modernization agent platform) · **AOTF version referenced:** v0.0.2-alpha.1

First real-world adoption of AOTF's domain model outside this repo. The
`infra/cicd` orchestrator service in xmainframe-forge (FastAPI + Mongo + HTMX)
grew an ops dashboard — changelog, issue/warning tracker, live agent-operations
view — built directly on three AOTF concepts:

1. **Finding v1** wire contract (`id`, `tier`, `source`, `summary` ≤ 200 chars,
   `payload`, `confidence`) as the shape of every tracked issue.
2. **ActionTier** 5-tier reversibility taxonomy backing an audit log of every
   dashboard action (`READ` for scans, `EXECUTE_REVERSIBLE` for status flips).
3. **Pillar 4 (AI Agent Operations)** as the framing for the agent-monitoring
   page: conversation/message/workflow-event activity, agent container health,
   nightly benchmark-gate trend.

This doc records what transferred cleanly and what the consumer had to invent —
the invented parts are field feedback for a Finding **v2** envelope.

## What transferred cleanly

- **The contract is small enough to port in an afternoon.** Finding v1 +
  ActionTier re-implemented in ~200 lines of Python/Mongo with no impedance
  mismatch. Freezing 8 fields was the right call.
- **The tier taxonomy forces good decisions at write-time.** Having to name a
  tier for every dashboard action ("is resolving a finding reversible?" — yes,
  there's a Reopen button, so `EXECUTE_REVERSIBLE`) caught two endpoints that
  would otherwise have shipped without an undo path.
- **The 200-char summary cap** kept the findings table legible; long context
  went to `payload` where it belongs.

## Gaps a real consumer had to fill (v2 proposals)

### 1. Stable identity across recurrences (dedup fingerprint)

v1's `id` is a fresh UUID per emission. A log-watchdog producer emits the
*same* error hundreds of times; without a recurrence identity the findings
store is just a second log feed — exactly what it was supposed to replace.

The consumer added a `fingerprint = hash(source | origin | normalized_summary)`
where normalization replaces timestamps, UUIDs, hex ids ≥ 7 chars, and bare
integers with placeholders before hashing. One trap worth encoding in the
spec: producers that embed a *changing measurement* in the summary ("develop is
**12** commits ahead of main") silently defeat naive dedup — number
normalization has to happen before hashing, not after.

**Proposal:** optional `fingerprint` field in v2 + a normative appendix on
summary normalization, so independent producers of the same signal dedup
identically.

### 2. Severity, orthogonal to tier

`tier` classifies the reversibility of an *action*; it says nothing about how
bad a finding is. The dashboard needed `severity ∈ {critical, error, warning,
info}` for triage ordering on day one. **Proposal:** add `severity` to v2 —
it is not derivable from any v1 field.

### 3. Status lifecycle with auto-reopen

`open → acknowledged → resolved`, plus: a recurrence of a *resolved* finding
reopens it with a `reopened` flag. Without auto-reopen, "resolve" becomes
"mute forever" and regressions vanish. Recurrence bookkeeping that proved
right in practice: `count`, `first_seen`, `last_seen`, latest-wording-wins on
`summary`. **Proposal:** v2 can keep the wire struct immutable-per-emission
and specify lifecycle as recommended *store* semantics — but it should specify
them, or every consumer reinvents subtly-incompatible ones.

### 4. Producer-inventory freshness (a scanner integrity lesson)

The first scan filed "container unhealthy" findings for **41 containers that
no longer existed** — the scanner read a service-health cache that was
upsert-only and never pruned entries for removed containers. The findings were
well-formed, confidently scored, and wrong. Lesson for the gatekeeper/producer
spec: a producer's *inventory source* is part of its trust boundary; producers
should be able to declare (and gates to check) the freshness of the data they
scanned. This is the same failure class FR-68's payload redaction guards
against — trusting producer-side state that nobody re-validates.

### 5. Retention

Nothing in v1 speaks to aging. The consumer settled on a 90-day TTL keyed on
`last_seen` (an open finding that keeps recurring never expires; a stale one
ages out). A one-line recommendation in the spec would prevent unbounded
stores.

## Pointer

Consumer implementation (private repo): `xmainframe-forge` →
`infra/cicd/app/tracking/{findings,audit,changelog,agent_ops}.py` + 26 unit
tests covering normalization stability, dedup, lifecycle, and tier validation.
Happy to extract any of it into AOTF proper if the v2 direction matches.
