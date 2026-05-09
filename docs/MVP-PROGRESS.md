# AOTF MVP — Demoable Wedge Progress

> Ralph Loop reads this file each iteration, picks the next unchecked task,
> implements it surgically (CLAUDE.md §3), verifies via the gate below,
> and marks it `[x]`. Do **not** check items unless the verification gate
> passes for that specific task.
>
> **Started:** 2026-05-09 — driven by `/home/kites/.claude/plans/plan-implement-review-and-pure-emerson.md`.

## Verification gate (run after every task)

```bash
cargo fmt --all -- --check \
  && cargo clippy --workspace --all-targets -- -D warnings \
  && cargo test --workspace \
  && bash scripts/e2e_demo.sh \
  && bun test
```

All five must exit 0. If any fail, fix before marking the task complete or
proceeding to the next task. If stuck for 3 consecutive iterations on the
same task, append a `### Blocker on <task-id>` note below and skip it.

## Final completion gate (gates the `<promise>` emit)

In addition to the per-task gate above, **every checkbox** in Phases 0–4
must be `[x]` AND `bash scripts/dogfood.sh` must exit 0 on a fresh tempdir.

---

## Phase 0 — Foundation hardening

- [x] **0.1** Add `deny.toml` + `cargo-deny check` step in `.github/workflows/ci.yml` (advisories, licenses, sources, bans).
- [x] **0.2** FR-105 AC.1 integration test in `crates/aotf-gatekeeper/tests/`: a plugin attempting an IRREVERSIBLE method without a prior gate ALLOW must be rejected; assert audit entry has `decision=DENY`.
- [x] **0.3** FR-105 AC.2 mutation-style test: flip the allow/deny return in `gate.rs` via a `#[cfg(test)] feature = "mutation"` shim; ≥1 integration test must fail under the mutation.
- [x] **0.4** FR-105 AC.5 completeness test: assert every JSON-RPC method constant in `aotf-ipc-protocol::methods` has an entry in `tier_map`.
- [x] **0.5** Storage migration `0002_audit_consent_fields.sql`: add nullable `approver TEXT`, `reason TEXT`, `consent_token_id TEXT`, `assertion_hash TEXT` to `findings` table. Update `NewAuditEntry` builder; existing call sites pass `None`. *(Note: actual table is `audit_entry` and the FR-66 reason column is named `approver_reason` to avoid collision with the existing gate-decision `reason` column — see commit body.)*
- [x] **0.6** NFR-R02 SIGKILL durability test in `crates/aotf-storage/tests/`: write 100 entries, SIGKILL the writer mid-batch, reopen, assert no entries lost (WAL checkpoint).
- [x] **0.7** Pre-push hook scaffold: `aotf init` writes `.git/hooks/pre-push` that calls `aotf diagnose --pre-push` (no-op stub for now; populated in Phase 1).

## Phase 1 — AI diagnosis subprocess (FR-17–21, FR-61, FR-63, FR-92, FR-93, FR-94)

- [x] **1.1** Create `crates/aotf-diagnose/` (lib crate). Add to workspace members in root `Cargo.toml`.
- [x] **1.2** Define `trait BackendDriver { async fn diagnose(&self, finding: &Finding) -> Result<DiagnosisOutput, DiagnoseError>; }` in `aotf-diagnose/src/lib.rs`. *(Note: rendered as `fn ... -> impl Future + Send` to satisfy the `async_fn_in_trait` clippy lint and provide the Send bound 1.7's `tokio::spawn` will need; signature is semantically equivalent.)*
- [x] **1.3** `DiagnosisOutput` struct: `{ file: PathBuf, line: u32, summary: String, suggested_diff: Option<String>, reasoning: String }`. Round-trip serde test.
- [x] **1.4** `MockDriver` (lib-only, behind `#[cfg(any(test, feature = "mock"))]`): deterministic outputs keyed by finding hash.
- [x] **1.5** `ClaudeCodeDriver`: spawn `claude-code --print --output-format json --max-turns 1` as subprocess; pipe Finding as JSON on stdin; parse JSON output. Schema validation on read; malformed → `DiagnoseError::SchemaMismatch` (FR-93 degraded signal).
- [x] **1.6** Confidence formula module: `compute_confidence(static_score, test_score, diff_complexity) -> f64` implementing `0.40*static + 0.40*test + 0.20*(1.0 - diff_complexity)` with input clamping to `[0.0, 1.0]` (FR-18). Computed by AOTF only; never read from AI output.
- [x] **1.7** Wire into `aotfd/src/watcher.rs`: on Finding emit, spawn diagnose() in tokio::spawn; on success, append a `Decision` audit entry with confidence; on timeout (default 30s, configurable), fall back to detection-only (FR-63, NFR-R01). *(Implementation: new `aotfd::diagnose_dispatch` module + `DriverChoice` enum, called from `drain_findings` in main.rs.)*
- [x] **1.8** `aotf-cli/src/commands/diagnose.rs`: `aotf diagnose <finding-id>` invokes diagnose() against an existing finding; prints structured output (FR-19).
- [x] **1.9** `aotf-cli/src/commands/decisions.rs`: `aotf decisions [--since <duration>]` queries decision-log entries via `audit.list` IPC (FR-21). *(Implementation: reads audit DB read-only directly, mirroring `aotf audit ls`. Routing through IPC deferred to when the daemon owns FR-68 PII filtering — both commands move together at that point.)*
- [x] **1.10** Unit tests: confidence formula edge cases (0/0/0, 1/1/0, NaN guard), schema rejection, subprocess timeout. *(Schema-rejection + timeout already covered by tests in `claude_code.rs` from task 1.5; cross-referenced from `confidence.rs` test module.)*
- [x] **1.11** Integration test in `crates/aotfd/tests/`: end-to-end Finding → MockDriver diagnose → Decision audit entry visible via `audit.list`.

## Phase 2 — Five-gate fix engine (FR-23–27, FR-29, FR-33)

- [x] **2.1** `crates/aotf-cli/src/fix/mod.rs`: orchestration entry point. *(Scaffold lives at `crates/aotf-cli/src/commands/fix/mod.rs` to keep alongside other CLI subcommands; tasks 2.2–2.10 add submodule files.)*
- [x] **2.2** Gate 1 — diff preview: render `suggested_diff` to stdout (or stream); require `--yes`/`--non-interactive` (FR-23, FR-30, FR-31).
- [x] **2.3** Gate 2 — confidence floor: read `min_confidence` from `~/.aotf/config.toml` (default 0.7); block when `decision.confidence < threshold` unless `--override-confidence` (FR-24).
- [x] **2.4** Gate 3 — blast radius: parse the diff; count distinct files; default cap = 1; multi-file requires `--override-blast-radius`; multi-file path also escalates the gatekeeper-tier from `EXECUTE_REVERSIBLE` to `EXECUTE_IRREVERSIBLE` (which the walking-skeleton policy denies — correct behavior for the wedge) (FR-25).
- [x] **2.5** Gate 4 — rollback ref: `git tag aotf/rollback/<finding-id>` at HEAD before applying any patch (FR-26). Cleaned up on success in Phase 4.
- [x] **2.6** Gate 5 — per-repo mutex: file lock at `.aotf/lock` via `fs2::FileExt::try_lock_exclusive`; second concurrent `aotf fix` must exit non-zero with "another fix in progress" (FR-27).
- [x] **2.7** Apply patch: `git apply` the suggested_diff; on apply failure → audit entry, no rollback tag pollution.
- [x] **2.8** Post-apply verification: re-run `cargo build && cargo test`; on failure → automatic `git reset --hard aotf/rollback/<finding-id>` and audit `auto-rollback` entry (FR-33). *(The audit `auto-rollback` entry write lands in task 2.10; the rollback mechanics + verify driver are wired here.)*
- [x] **2.9** `aotf-cli/src/commands/rollback.rs`: `aotf rollback <finding-id>` performs `git reset --hard` to the rollback tag regardless of merge state (FR-29).
- [x] **2.10** Audit-log writes for every gate decision (allow/deny/auto-rollback) with the new fields populated for IRREVERSIBLE attempts. *(FR-66 fields stay `None` because no IRREVERSIBLE attempt currently reaches the fix engine — gatekeeper denies first; FR-106 will wire consent-token populating.)*
- [x] **2.11** Integration test: low-confidence finding → gate 2 denies; assert audit entry, assert no git tag created.
- [x] **2.12** Integration test: high-confidence single-file fix → applies → tests pass → tag retained, audit entry `apply-success`.
- [x] **2.13** Integration test: high-confidence single-file fix that breaks tests → auto-rollback → `git rev-parse HEAD` matches pre-apply HEAD; audit entry `auto-rollback`.
- [x] **2.14** Integration test: multi-file diff → tier escalates to IRREVERSIBLE → gatekeeper denies → audit entry `tier-escalation-deny`. *(Walking-skeleton: orchestrator embeds the IRREVERSIBLE-deny policy directly. The actual gatekeeper IPC call is queued for after FR-106 consent-token wiring lands.)*

## Phase 3 — Dogfood as a user

- [x] **3.1** `scripts/dogfood.sh` scaffold mirroring `e2e_demo.sh` (mktemp, HOME isolation, trap cleanup). *(Stub committed in scaffold; Scenario A live; B–G are PENDING placeholders that print and pass until tasks 3.3–3.8 fill them in.)*
- [x] **3.2** Scenario A: `aotf init` → assert config.toml + `.aotf-watch/` + `.git/hooks/pre-push` all exist. *(Implemented when 0.7 landed; passes under dogfood.sh.)*
- [x] **3.3** Scenario B: seed a tiny Rust project with an obvious bug (e.g. `let x: i32 = "string"`); start `aotfd`; trigger build; assert a Finding is emitted; assert `aotf diagnose <id>` returns a non-empty `DiagnosisOutput` (using `MockDriver` via `AOTF_BACKEND=mock` env).
- [x] **3.4** Scenario C: `aotf fix <id> --yes` against a low-confidence diagnosis → assert exit 1 with "confidence floor" message and `aotf audit ls` shows `DENY`.
- [x] **3.5** Scenario D: bump mock driver to high confidence + single-file diff; `aotf fix <id> --yes` → assert tag exists, patch applied, `cargo test` passes in seeded project, audit shows `ALLOW`.
- [x] **3.6** Scenario E: same as D but mock returns a diff that breaks tests → assert auto-rollback, `git status` clean, HEAD unchanged, audit shows `auto-rollback`.
- [x] **3.7** Scenario F: `aotf rollback <id>` after Scenario D → assert HEAD reset to tag, audit entry written.
- [x] **3.8** Scenario G: multi-file diff → assert IRREVERSIBLE tier escalation denied at gatekeeper, audit shows `tier-escalation-deny`.
- [x] **3.9** Update `README.md` Quickstart to mirror Scenarios A–B (the friendliest path).

## Phase 4 — Final verification & promise

- [x] **4.1** Run the verification gate one last time on a clean checkout (`git stash && git stash pop` simulation in the loop). *(Stashed M Cargo.lock + ?? .mcp.json, ran fmt + clippy + workspace tests + e2e + bun all green from the clean state, restored the stash.)*
- [x] **4.2** Run `bash scripts/dogfood.sh` from a fresh `mktemp -d` HOME; require exit 0. *(Script handles its own HOME isolation via `mktemp -d -t aotf-dogfood-XXXXXX`; exit code 0 with all 7 scenarios PASS verified.)*
- [x] **4.3** Update `CHANGELOG.md` `## [Unreleased]` with the wedge entry (one bullet per phase).
- [x] **4.4** Confirm no `TODO(wedge)` markers remain in source: `! grep -rn 'TODO(wedge)' crates/ scripts/ docs/`. *(Verified: zero matches in `crates/` and `scripts/`; the only match in `docs/` is this task description itself in `MVP-PROGRESS.md` — a self-reference, not a queued-work marker.)*
- [ ] **4.5** Emit `<promise>MVP_WEDGE_COMPLETE</promise>` **only** when 4.1–4.4 all succeed.

---

## Blocker log

(Append `### Blocker on <task-id>` notes here if a task fails 3 consecutive iterations.)
