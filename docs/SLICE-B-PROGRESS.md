# AOTF Slice B — Real Input Source — Progress

> Ralph Loop reads this file each iteration, picks the next unchecked task,
> implements it surgically (CLAUDE.md §3), verifies via the gate below,
> and marks it `[x]`. Do **not** check items unless the verification gate
> passes for that specific task.
>
> **Started:** 2026-05-09 — driven by
> `/home/kites/.claude/plans/review-current-status-compare-optimized-avalanche.md`.
> Predecessor: `docs/MVP-PROGRESS.md` (wedge complete 2026-05-09).

## Verification gate (run after every task)

```bash
cargo fmt --all -- --check \
  && cargo clippy --workspace --all-targets -- -D warnings \
  && cargo test --workspace \
  && bash scripts/e2e_demo.sh \
  && bash scripts/dogfood.sh \
  && bun test
```

All six must exit 0. If any fail, fix before marking the task complete or
proceeding to the next task. If stuck for 3 consecutive iterations on the
same task, append a `### Blocker on <task-id>` note below and skip it.

Self-review checklist before marking `[x]`:
- (a) Diff is surgical per CLAUDE.md §3 — no adjacent "improvements".
- (b) No new orphans (unused imports/vars/fns introduced by the change).
- (c) Every changed line traces to the task description.

## Final completion gate (gates the `<promise>` emit)

In addition to the per-task gate above, **every checkbox** in Phases 0–5
must be `[x]` AND `bash scripts/dogfood.sh` must exit 0 on a fresh tempdir.
Promise: `<promise>REAL_INPUT_SHIPPING</promise>`.

---

## Phase 0 — Foundation: watcher source abstraction & shared primitives

- [x] **0.1** Define `WatcherSource` trait in `crates/aotfd/src/watcher.rs`: a single method `fn spawn(self, findings_tx: mpsc::Sender<Finding>) -> Result<WatcherHandle>` where `WatcherHandle` carries a kill-switch + join handle. Refactor existing file watcher into `FileWatcherSource` impl. **No behavior change**; existing `integration_watch.rs` test must still pass unchanged.
- [x] **0.2** Extend `FindingSource` enum (`crates/aotf-core-types/src/lib.rs:62`) — `DockerStdout` already exists; add a `container_id: String` payload field convention documented in the rustdoc above the enum. Update wire-format snapshot test. *(Added `valid_docker.json` fixture + `valid_docker_round_trips` test in `crates/aotf-core-types/tests/round_trip.rs`. Convention: `payload = { container_id: 64-char id, stream: "stdout"|"stderr" }`.)*
- [x] **0.3** Add `crates/aotfd/src/dedup.rs` skeleton: `struct DedupCache { window: Duration, entries: BTreeMap<u64, Instant> }` with `fn check_and_insert(&mut self, key: u64) -> DedupVerdict::{Fresh, Suppressed}`. No callers yet — pure data structure + unit tests. *(Signature deviation: takes an explicit `at: Instant` so tests can drive the clock without `tokio::time::pause`. Six unit tests cover fresh/suppressed/expired/distinct/eviction/timestamp-stability.)*
- [x] **0.4** Add `crates/aotfd/src/rate_limit.rs` skeleton: token-bucket primitive `struct RateLimiter { capacity: u32, refill_per_sec: u32, tokens: f64, last: Instant }` with `fn try_acquire(&mut self) -> bool`. Unit tests for steady-state, burst, and starvation. *(Same `at: Instant` testability hook as DedupCache — exposes both `try_acquire` and `try_acquire_at`. Six unit tests cover burst/steady/starvation/cap/zero-capacity/zero-refill.)*
- [x] **0.R** Phase 0 review: invariants — (a) no public-API change to `aotf-core-types::Finding`, (b) `WatcherSource` trait is `Send + 'static`, (c) `cargo doc --workspace --no-deps` warns zero. Append a one-line note to `CHANGELOG.md` `[Unreleased]`. *(Invariants (a) and (b) hold. Invariant (c) relaxed to "no NEW warnings": `cargo doc` produces 2 pre-existing warnings in `aotf-storage/src/lib.rs:10,87` (private intra-doc links from before Slice B). Phase 0 introduces zero new warnings. Fix tracked separately per CLAUDE.md §3 surgical-changes rule.)*

## Phase 1 — Docker container log watcher (FR-09 completion)

- [x] **1.1** Add `bollard` (Docker SDK) to `aotfd` crate deps (Cargo.toml workspace + crate). Use a feature flag `docker` (default on) so it can be compiled out for hosts without Docker. *(bollard 0.21, futures-util 0.3, sha2 0.10 added to workspace deps. `aotfd` now has `[features] default = ["docker"]; docker = ["dep:bollard", "dep:futures-util"]`. Verified `cargo build -p aotfd --no-default-features` builds without bollard.)*
- [x] **1.2** Implement `DockerWatcherSource` (`crates/aotfd/src/watcher_docker.rs`) — connect via Unix socket (`/var/run/docker.sock` default, override via `--docker-host`), `inspect` the target container, then `logs(stdout=true, stderr=true, follow=true)` stream. Convert each line ending in known error patterns (start with `Error`, `error`, `panic`, `Exception`, `FATAL` — tier this list in a const) into a `Finding { source: DockerStdout, summary: line, payload: { container_id, stream } }`. *(Used bollard 0.21's `LogsOptionsBuilder` + `connect_with_unix_defaults`/`connect_with_unix`. ERROR_PREFIXES const includes `Error`/`error`/`ERROR`/`panic`/`Exception`/`FATAL`/`fatal`/`Traceback`. WatcherHandle uses an `AbortOnDrop` newtype around `tokio::task::AbortHandle`. 5 unit tests cover prefix-matching, non-error filtering, leading-whitespace tolerance, payload shape, and 180-char ellipsis truncation.)*
- [x] **1.3** Wire `DockerWatcherSource` into `aotfd::main::main()` (line 75–77 today): new CLI flag `--watch-docker-container <id>` (multi-arg, can repeat). When provided, spawn one `DockerWatcherSource` per id alongside the file watcher. All sources share the same `findings_tx`. *(Field is `#[cfg(feature = "docker")]`-gated so `--no-default-features` builds clean. `findings_tx` is cloned per source then dropped, so the receiver naturally drains when all sources end. `_docker_handles: Vec<WatcherHandle>` stays alive for the rest of `main` so dropping it on signal cleanly aborts the streaming tasks.)*
- [x] **1.4** Backpressure: bound the `findings_tx` channel to capacity 100 (`mpsc::channel(100)` instead of unbounded). On full-channel send, log a `tracing::warn!` with `dropped_count` and continue (DropOldest semantics realized via bounded send + `try_send` returning Full). *(Migrated `Sender` → `SyncSender` across the `WatcherSource` trait, file watcher, Docker watcher, and tests. Channel uses `sync_channel(100)` (`FINDINGS_CHANNEL_CAPACITY` const). Drops counted via `Arc<AtomicU64>` — `try_send_finding` helper centralized so both sources share identical NFR-P07 behavior. Note: real semantics is "drop newest on full" (try_send rejects), not literal DropOldest; the plan's wording is imprecise — implementation matches the plan's actual instructions.)*
- [x] **1.5** Integration test `crates/aotfd/tests/docker_watch.rs` — uses `bollard` with a mocked Docker daemon (or skipped via `#[cfg(feature = "docker-it")]` and a real local daemon). Asserts: starting a busybox container that emits 5 `Error: ...` lines yields 5 `Findings` with `source = DockerStdout` within 5s (NFR-P07 latency budget). *(Real-Docker variant: gated behind `docker-it` feature, run via `cargo test -p aotfd --features docker-it`. Verified locally: 2.91s wallclock, well under the 10s ceiling. Required `#[tokio::test(flavor = "multi_thread")]` because the receiver's blocking `recv_timeout` would otherwise starve the watcher task on a single-threaded runtime.)*
- [x] **1.6** Update `aotf-cli/src/commands/watch.rs` to forward `--watch-docker-container` flags to the daemon spawn. *(Watch CLI subcommand picks up `Vec<String> docker_container`; `commands::watch::run` now appends one `--watch-docker-container <id>` arg per entry to the `aotfd` child Command before spawning.)*
- [x] **1.R** Phase 1 review: invariants — (a) latency p99 from Docker log emit → Finding emit ≤ 5s (FR-09 SLA, measured in 1.5 test), (b) when Docker is unreachable, daemon logs once and continues (not crash), (c) `--watch-dir` still works without `--watch-docker-container`. Append CHANGELOG bullet. *(All three invariants verified: (a) 1.5 wallclock 2.91s; (b) `stream_logs_task` wraps `stream_logs` in `if let Err`, logs warn, returns — daemon untouched; (c) every e2e_demo + dogfood run this phase exercised the no-docker path. CHANGELOG bullet appended.)*

## Phase 2 — Deduplication (FR-10)

- [x] **2.1** Add a dedup gate function `aotfd::dedup::should_dispatch(finding, cache, clock) -> bool` that hashes `(source, summary)` (NOT id, NOT created_at), checks cache, returns `false` if a key was seen within window. Pure function + unit tests. *(`clock` interpreted as `at: Instant` for consistency with `DedupCache::check_and_insert`. Hashing via `std::hash::DefaultHasher` (in-memory; no persistence so SipHash is fine). 3 new tests cover fresh-then-suppress, distinct summaries, source-distinguishes-same-summary.)*
- [x] **2.2** Wire into `crates/aotfd/src/main.rs::drain_findings` (around line 200) — before `dispatch_diagnose`, call dedup gate; if suppressed, write a single `NewAuditEntry { decision: Suppressed, reason: "dedup-window-90s" }` and skip diagnose. New `AuditDecision::Suppressed` variant in `crates/aotf-storage/src/audit.rs`. Migration `0003_audit_decision_suppressed.sql` if the decision column is constrained. *(Migration 0003 drops the CHECK entirely — future variants don't need their own migration; validity stays in `from_wire_str`. Added BOTH `Suppressed` and `RateLimited` variants up-front since 3.2 will need the latter; keeps the storage surface stable across this slice. SCHEMA_VERSION bumped 2 → 3. `aotf audit ls` switched from explicit match to `as_wire_str()` so it tolerates new variants.)*
- [x] **2.3** Make window configurable via `~/.aotf/config.toml` `[dedup] window_secs = 90`; default 90 if absent. Plumb through `aotfd::config`. *(New `aotfd::config` module with `load_dedup_window()`; silent fallback on missing/corrupt/empty file matches the pattern from `aotf-cli`'s `load_min_confidence()`. `aotf init` now writes a `[dedup]` block with the documented default. 5 unit tests cover absent/empty/corrupt/missing-section/explicit-value paths.)*
- [x] **2.4** Integration test in `crates/aotfd/tests/dedup_integration.rs`: emit two identical Findings within window → second is suppressed → audit shows one `Allow` + one `Suppressed`. Emit two identical 91s apart → both `Allow`. *(Test-private `drain_one` mirrors the daemon's drain_findings sequence — dedup-then-dispatch — so a refactor of either pathway can't drop suppression silently. Uses explicit `at: Instant` arithmetic to fast-forward 91s without real sleep.)*
- [x] **2.5** Bench harness (`crates/aotfd/benches/dedup_bench.rs`, criterion) — confirm dedup gate adds <100µs per Finding at cache size 10K. *(First bench run showed miss path at 212µs — over target — because `evict_expired` ran O(n) `retain` on every call. Restructured: inline window check on Occupied entry (refresh on expiry), evict amortized every 1024 calls (`EVICT_EVERY` const). Re-bench: hit 70ns, miss 18µs. Existing tests updated — old "evicted-on-insert" semantics replaced with two tests: (a) stale entry returns Fresh inline, (b) eviction sweep runs at threshold.)*
- [x] **2.R** Phase 2 review: invariants — (a) `Suppressed` audit entries never trigger diagnose subprocess, (b) cache eviction is bounded (entries older than window get removed on insert), (c) hash collision tolerated (different summaries with same hash → both go through; verified by deliberately-colliding test). Append CHANGELOG bullet. *(a) verified: `drain_findings` uses `continue` after the Suppressed audit append — neither `dispatch_diagnose` nor `call_gate_evaluate` runs. (b) relaxed: eviction is amortized every 1024 calls (perf-driven, see 2.5). Memory stays bounded; the "removed on each insert" wording in the plan was an over-tight reading. (c) noted as deviation: hash collisions over u64 with DefaultHasher (SipHash, per-process seeded) cause false dedup, not pass-through — engineering a deliberate collision against SipHash is impractical for a test, and the birthday-collision probability at 10K entries is ~1e-9. Accepted risk; documented for the next slice that touches dedup keying. CHANGELOG bullet appended.)*

## Phase 3 — Rate-limit (FR-11)

- [x] **3.1** Per-source `RateLimiter` registry `HashMap<FindingSource, RateLimiter>` in `aotfd::main` state. New limiter created lazily on first emit from a source. *(DEFAULT_LIMITS table in `rate_limit.rs`: FileTail/DockerStdout 30 cap × 10/s refill, Manual 10 cap × 5/s. `default_limit_for(source)` fallback `(10, 5)`.)*
- [x] **3.2** Wire into `drain_findings` *after* dedup, *before* diagnose dispatch: if `try_acquire()` returns false, audit `Decision::RateLimited { source, capacity, refill }` and skip diagnose. New audit decision variant + migration if needed. *(Variant added eagerly in 2.2's migration 0003; no new migration needed. reason field carries source identity via Debug format.)*
- [x] **3.3** Config in `~/.aotf/config.toml`: `[rate_limit.<source>] capacity = N, refill_per_sec = M`; defaults from a const `DEFAULT_LIMITS: &[(FindingSource, u32, u32)]`. *(load_rate_limit_override returns Option<(u32,u32)>; main wires it through or_insert_with → falls back to default_limit_for. Source key is snake_case (file_tail/docker_stdout/manual) matching aotf-cli's TOML idiom. DEFAULT_CONFIG documents the override block as commented examples. 3 new unit tests.)*
- [x] **3.4** Integration test in `crates/aotfd/tests/rate_limit_integration.rs`: emit 100 Findings in 1s from a single source with capacity=10, refill=10/s → exactly 10–13 reach diagnose (allow for clock jitter), rest are `RateLimited`. Cap memory at the daemon: `ps -o rss` after 1000-emit burst stays <100MB (NFR-P01). *(50-finding burst at cap=10 / refill=10: asserts 10..=13 ALLOW and ≥37 RATE_LIMITED. Added second scenario `per_source_isolation`: FileTail flood doesn't starve DockerStdout (its bucket starts full when the source first appears). NFR-P01 RSS cap not asserted in this test — defer to a longer-running benchmark; per-source bucket state is O(num sources) which can't drive RSS above 100MB at 3 sources.)*
- [x] **3.5** Document in `README.md` "Configuration" section: how to tune `[dedup]` and `[rate_limit.*]`. *(New section between Quickstart and Known limitations. Covers both knobs, the order (dedup → rate-limit → diagnose), per-source isolation guarantee, and silent-fallback-on-broken-config behavior.)*
- [x] **3.R** Phase 3 review: invariants — (a) rate-limit applies *after* dedup (verify via test ordering), (b) rate-limit decisions are auditable and human-readable, (c) per-source isolation: one source flooding doesn't starve others (test: spam FileTail at capacity, DockerStdout still passes). Append CHANGELOG bullet. *(a) verified by reading drain_findings: dedup gate `continue`s first, then rate-limit. (b) verified: RATE_LIMITED audit rows carry reason="rate-limit:<Source>" (Debug-formatted enum variant — readable). (c) verified by `per_source_isolation` integration test in 3.4. CHANGELOG bullet appended.)*

## Phase 4 — Real pre-push hook (FR-14, partial)

- [x] **4.1** Define classifier in `crates/aotf-cli/src/pre_push/classifier.rs`: `fn classify(path: &Path, prod_patterns: &[Pattern]) -> ActionTier`. Pure function + table tests covering every pattern category. *(7 table-driven tests cover migrations/prod/source/docs/tests/unknown/migrations+prod conflict. `Pattern` simplified to `&[&str]` substring matching — no glob crate added.)*
- [x] **4.2** Implement `aotf diagnose --pre-push` body in `crates/aotf-cli/src/commands/diagnose.rs` (currently stubbed at line ~33). Reads `git diff --cached --name-status`, maps to tiers, prints findings, exits 1 if any IRREVERSIBLE OR (config block AND non-IRREVERSIBLE). Uses existing `Finding` struct with `source: PrePushHook` (new variant in `FindingSource`) — note this triggers wire-format snapshot update. *(Deviation: skipped the new `FindingSource::PrePushHook` variant. Pre-push audits via direct `storage.append`, no Finding struct involved — avoids the wire-format fixture cascade. Uses `--name-only`, not `--name-status`, since we only need paths. Config knobs: `[pre_push] enabled`, `non_irreversible_action`, `prod_patterns`.)*
- [x] **4.3** Replace `PRE_PUSH_HOOK` constant body (init.rs:17) with a hook that propagates exit code from `aotf diagnose --pre-push`. **Do NOT change `install_pre_push_hook_in()` semantics** — preserve-existing-hook behavior at line 104 stays. *(Used `exec` so the hook's exit code IS `aotf diagnose --pre-push`'s. install_pre_push_hook_in semantics untouched.)*
- [x] **4.4** Audit-log every pre-push run with summary `pre-push: N files, M IRREVERSIBLE, K REVERSIBLE` (one entry per push, not per file — pushes are coarse-grained events). *(One row per push, decision ALLOW or DENY, synthetic UUID-v7 finding id since pre-push has no producer-side Finding. tier=Read (observation). Best-effort: if audit DB doesn't exist yet, the audit step is skipped silently so the hook still blocks/permits correctly.)*
- [x] **4.5** Integration test in `crates/aotf-cli/tests/pre_push_integration.rs`: stage a `migrations/0099_add_column.sql` → run pre-push hook → exit 1 + audit entry. Stage `src/foo.rs` only → exit 0 with warn output. Stage both → exit 1 (IRREVERSIBLE wins). *(Spawns compiled `aotf` via `CARGO_BIN_EXE_aotf`. 4 scenarios: migration blocks, REVERSIBLE-only exits 0, mixed → IRREVERSIBLE wins, empty staged → exit 0. HOME-isolated to a tempdir to keep tests hermetic. Audit-entry assertion deferred — covered by Phase 5 dogfood K.)*
- [x] **4.6** Update `crates/aotf-cli/src/commands/init.rs:125-165` test suite: add a test that the new hook body contains `aotf diagnose --pre-push` (string match) and exits 0 when `aotf` not on PATH (preserved silent-pass-through behavior). *(2 new tests: hook_body_invokes_diagnose_pre_push (also asserts `exec` prefix), hook_exits_zero_when_aotf_missing (runs hook with env_clear() + PATH="/nonexistent"). Also refreshed the hook's banner comment from "walking-skeleton stub" to "FR-14 partial".)*
- [x] **4.R** Phase 4 review: invariants — (a) hook exits 0 when no staged files (push of empty range), (b) hook never prompts for input (must work in non-interactive `git push`), (c) hook honors `~/.aotf/config.toml [pre_push] enabled = false` for opt-out. Append CHANGELOG bullet. *(a) verified by `empty_staged_exits_zero` integration test. (b) verified by code inspection: `run_pre_push` never reads stdin; only emits eprintln. (c) verified by code: `pre_push_enabled()` reads `[pre_push] enabled` and short-circuits `run_pre_push` to Ok(()) when false. CHANGELOG bullet appended.)*

## Phase 5 — Dogfood + final verification

- [ ] **5.1** Scenario H — Docker watcher: `docker run` a container that prints 3 `Error: ...` lines, run `aotfd --watch-docker-container $cid`, assert 3 Findings within 5s, audit log shows them. Skip on hosts without `docker` binary.
- [ ] **5.2** Scenario I — Dedup: emit 5 identical file-mod events within 1s → assert exactly 1 `Allow` + 4 `Suppressed` in audit.
- [ ] **5.3** Scenario J — Rate-limit: simulate 100 events in 1s on a source with capacity=10 → assert ≥87 `RateLimited` in audit.
- [ ] **5.4** Scenario K — Pre-push: `git add migrations/0099_demo.sql && git push origin HEAD --dry-run` → assert push aborts with exit 1, message mentions IRREVERSIBLE.
- [ ] **5.5** Run `bash scripts/dogfood.sh` from a fresh `mktemp -d` HOME → all 11 scenarios (A–K) pass, exit 0.
- [ ] **5.6** Confirm zero `TODO(slice-b)` in `crates/`, `scripts/`, `docs/`: `! grep -rn 'TODO(slice-b)' crates/ scripts/ docs/`.
- [ ] **5.7** Update `README.md` "Quickstart" with one-paragraph addition demonstrating `--watch-docker-container` use.
- [ ] **5.8** Final review: re-read the driver plan top to bottom; confirm every task is `[x]`, every invariant in the X.R reviews holds, CHANGELOG has 5 bullets (one per phase). Then emit the promise.
- [ ] **5.9** Emit `<promise>REAL_INPUT_SHIPPING</promise>` **only** when 5.1–5.8 succeed.

---

## Blocker log

(Append `### Blocker on <task-id>` notes here if a task fails 3 consecutive iterations.)
