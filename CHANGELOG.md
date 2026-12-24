# Changelog

All notable changes to AOTF are documented in this file. Format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); pre-alpha versions
are allowed to break wire and storage formats freely (per architecture line
545).

## [Unreleased] — MVP Demoable Wedge

Turns AOTF from "infrastructure that audits file events" into
"infrastructure that diagnoses an error and proposes a gated fix."
50 tasks across 5 phases tracked in [`docs/MVP-PROGRESS.md`](./docs/archive/MVP-PROGRESS.md).

### Added

- **Self-evolution trust core (`aotf-evolve`):** pre-registered gate spec sealed by SHA-256 digest; evolve / validation / sealed-holdout splits with whole-token leak scanning and a proposer view that cannot carry holdout ids; pure promotion gate (hard rejects, paired lower-bound promotion, needs-human when the holdout cannot resolve the effect, judge advisory only); git-backed artifact store (promotion is a commit, rollback is a revert, promotion refused without a committed spec); one-pass loop recording each step in the audit ledger under an `ActionTier`. E1 tests drive it with a deterministic toy task: no-op, random and harmful edits rejected, leaks and protected-path edits stopped before evaluation, false-promotion rate and interval calibration checked empirically.
- **Docs:** old four-pillar docs moved to `docs/archive/`; new `docs/spec.md`; README and CLAUDE.md rewritten for the rebuild.

- **Phase 0 — Foundation hardening:** `cargo-deny` config + CI step;
  FR-105 invariant tests (AC.1 IRREVERSIBLE-without-consent denial,
  AC.2 mutation tripwire via `--features mutation`, AC.5 source-scan
  method-coverage); audit-log migration `0002` adds FR-66 IRREVERSIBLE
  consent columns (`approver`, `approver_reason`, `consent_token_id`,
  `assertion_hash`); NFR-R02 SIGKILL durability test (200 entries
  paced 5ms each, killed mid-batch, every ACKed id persists); pre-push
  hook scaffold installed by `aotf init`.
- **Phase 1 — AI diagnosis subprocess (FR-17–21, FR-61, FR-63):** new
  `aotf-diagnose` crate with `BackendDriver` trait, `DiagnosisOutput`
  wire struct, `MockDriver` (gated on `cfg(test)` / `feature = "mock"`),
  `ClaudeCodeDriver` subprocess wrapper, FR-18 `compute_confidence`
  formula. Wired into `aotfd::diagnose_dispatch` so each emitted
  Finding spawns a diagnose task that records a Decision audit row.
  New CLI commands `aotf diagnose <id>` and
  `aotf decisions [--since <duration>]`.
- **Phase 2 — Five-gate fix engine (FR-23–27, FR-29, FR-33):**
  `aotf fix <finding-id>` with diff preview / confidence floor /
  blast radius / rollback-ref tag / per-repo mutex gates;
  `git apply` patch application with rollback-tag cleanup on apply
  failure; post-apply `cargo build && cargo test` verify with
  auto-rollback to the rollback tag on failure (FR-33); IRREVERSIBLE
  tier escalation explicitly denied at the orchestrator until FR-106
  consent-token wiring lands. New CLI command
  `aotf rollback <finding-id>` (FR-29). Every fix outcome
  (allow / deny / auto-rollback / manual-rollback) writes one
  audit_entry row tagged with a category prefix
  (`fix:` / `rollback:`).
- **Phase 3 — Dogfood scenarios:** `scripts/dogfood.sh` exercises the
  full user loop end-to-end against the release binaries — Scenario A
  (`aotf init`), B (watcher emits Finding → mock diagnose), C (fix
  blocked at gate 2), D (high-confidence fix applies, real
  `cargo build && cargo test` passes), E (verify failure →
  auto-rollback restores HEAD + working tree), F (manual rollback +
  audit row), G (multi-file fix denied at IRREVERSIBLE escalation).
  README Quickstart updated to mirror Scenarios A and B.
- **Phase 4 — Final verification:** clean-checkout
  `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace && bash scripts/e2e_demo.sh && bun test`
  all green; `bash scripts/dogfood.sh` exits 0 with all 7 scenarios PASS;
  no stray `TODO(wedge)` markers in source.
- **Slice B Phase 0 — Watcher abstraction & primitives:** `WatcherSource`
  trait + `FileWatcherSource` impl behind it (no behavior change),
  `DockerStdout` payload convention spec'd in rustdoc + `valid_docker.json`
  round-trip fixture, `DedupCache` (BTreeMap-backed, lazy eviction) and
  `RateLimiter` (token-bucket) primitives added to `aotfd` with no callers
  yet — Phases 2 & 3 will wire them in.
- **Slice B Phase 1 — Docker container log watcher (FR-09 completion):**
  `bollard` 0.21 added behind a default-on `docker` feature;
  `DockerWatcherSource` follows stdout/stderr from `/var/run/docker.sock`,
  filters by error-prefix table, and emits one `Finding` per matching line.
  Daemon takes repeated `--watch-docker-container <id>` flags (also
  surfaced via `aotf watch`); each spawns an isolated tokio task whose
  `WatcherHandle` aborts on drop. Findings channel is now bounded
  (`sync_channel(100)`); on `Full` watchers drop with a `tracing::warn!`
  carrying a running `dropped_count`. New `docker-it` feature gates a
  real-Docker integration test (busybox-based) measured at 2.91s
  end-to-end — well under the FR-09 5s SLA.
- **Slice B Phase 2 — Deduplication (FR-10):** new `aotfd::dedup` module
  with `DedupCache` (BTreeMap-backed, inline window check, amortized
  eviction every 1024 calls) and `should_dispatch` gate hashing
  `(source, summary)` via `DefaultHasher`. Wired into the daemon's
  drain loop: suppressed findings get a single `Suppressed` audit row
  (reason `dedup-window-90s`) and never reach diagnose or the
  gatekeeper. Window configurable via `[dedup] window_secs` in
  `~/.aotf/config.toml`; missing/corrupt config falls back silently to
  90s. Storage migration 0003 drops the `decision` CHECK constraint so
  new variants (Suppressed, RateLimited) land without per-variant
  migrations. Criterion bench: hit path 70ns, miss 18µs at 10K cache —
  comfortably under the 100µs NFR target.
- **Slice B Phase 3 — Rate-limit (FR-11):** per-source token bucket in
  `aotfd::rate_limit`. `DEFAULT_LIMITS` table: `FileTail` /
  `DockerStdout` at cap=30 refill=10/s, `Manual` at cap=10 refill=5/s.
  Daemon's drain loop runs rate-limit *after* dedup so flapping sources
  can't burn their budget on repeats. Findings that fail
  `try_acquire` land `RATE_LIMITED` (reason `rate-limit:<Source>`) and
  skip diagnose + gate. Overrides via `[rate_limit.<source>]
  capacity / refill_per_sec` in `~/.aotf/config.toml`. README section
  documents both knobs. Integration tests cover the canonical burst
  case (10..=13 ALLOW + ≥37 RATE_LIMITED at cap=10 / 50 emits) and
  per-source isolation (FileTail flood doesn't starve DockerStdout).
- **Slice B Phase 4 — Real pre-push hook (FR-14 partial):** new
  `aotf-cli/src/pre_push/classifier.rs` maps each staged path to an
  FR-105 `ActionTier` via simple substring rules (migrations →
  IRREVERSIBLE; source extensions → REVERSIBLE; tests/docs → DRAFT).
  `aotf diagnose --pre-push` now reads `git diff --cached --name-only`,
  classifies, blocks on any IRREVERSIBLE (exit 1, stderr lists offending
  paths and points at Slice A's FR-106 consent unblock), and audits
  one row per push (decision Allow/Deny, tier Read, payload carries
  paths). Config knobs under `[pre_push]`: `enabled`,
  `non_irreversible_action` (warn/block), `prod_patterns`. Hook body
  flipped to `exec aotf diagnose --pre-push` so the hook's exit code
  IS the command's. 4 process-level integration tests + 2 hook-body
  unit tests cover the contract.

## v0.0.2-alpha.1 — Walking Skeleton (2026-05-08)

First runnable release. Proves the full Rust workspace + Bun agent compiles,
the 5-tier `ActionTier` enum is a real type with mutation-targetable per-tier
gate functions, and the file-watch → finding → gate → audit-log demo path
works end-to-end.

### Added

- **8-crate Cargo workspace** (`aotf-core-types`, `aotf-ipc-protocol`,
  `aotf-storage`, `aotf-gatekeeper`, `aotfd`, `aotf-cli`, `aotf-mcp-server`,
  `aotf-plugin-api`) + **Bun TypeScript agent** package (`@aotf/agent`).
- **`ActionTier`** enum (FR-105): `READ` / `DRAFT` / `PROPOSE` /
  `EXECUTE_REVERSIBLE` / `EXECUTE_IRREVERSIBLE`. Each tier has its own named
  `gate_*` function so future `cargo-mutants` runs can target each
  allow/deny branch.
- **Wire-frozen `Finding` v1 struct** with golden round-trip fixtures.
- **JSON-RPC 2.0 IPC** (`aotf-ipc-protocol`) with stable method namespace
  (`daemon.ping`, `finding.emit`, `audit.append`, `audit.list`,
  `gate.evaluate`) and AOTF-specific error codes (`GATE_DENY`,
  `AUTH_TYPE_MISMATCH`, `INCOMPLETE_IRREVERSIBLE_RECORD`).
- **TypeScript bindings auto-generated** from Rust via `ts-rs` +
  `gen_ts_types` binary; CI gates on `git diff --exit-code` to prevent
  drift.
- **SQLite WAL audit log** (`aotf-storage`) with append-only Rust API
  (`Storage::append` / `Storage::list` only — no `delete` on the public
  surface) and a read-only `Storage::open_read_only` for the CLI.
- **Gatekeeper subprocess** (`aotf-gatekeeper`) speaks JSON-RPC over a Unix
  domain socket, classifies every method via the FR-105 tier-map, and
  audits every gate evaluation.
- **Daemon** (`aotfd`) spawns the gatekeeper, watches a directory via
  `notify`, drains file events into `gate.evaluate` calls, and serves
  `daemon.ping` + `audit.list` to the CLI.
- **CLI** (`aotf`) with `init`, `watch`, `audit ls`, and `doctor`.
- **Bun agent** (`@aotf/agent`) one-shot JSON-RPC client + `daemon.ping`
  shorthand, using the auto-generated TS wire types.
- **End-to-end demo** (`scripts/e2e_demo.sh`) — runs `aotf init`, spawns the
  daemon, touches a file, asserts a `DRAFT` + `ALLOW` audit row appears
  within 5s, then SIGTERMs cleanly.
- **CI** (Linux + macOS, Rust stable + 1.85, Bun latest) plus a Linux-only
  e2e job that runs `scripts/e2e_demo.sh`.
- **Release pipeline** (`.github/workflows/release.yml`) — tag-triggered
  Linux x86_64 build that publishes the binaries and `install.sh` to the
  GitHub Release.
- **Install script** (`scripts/install.sh`) — `curl | sh`-friendly
  Linux x86_64 installer that drops `aotf` into `~/.local/bin`. macOS and
  aarch64 are not yet supported; the script exits with an error on those
  platforms.

### Walking-skeleton policy

The walking skeleton ships these *deliberate* gaps. Each is logged in the
plan's Decision Log with a v0.0.3+ remediation note.

- **`EXECUTE_IRREVERSIBLE` always denies** — the FR-106 consent-token /
  WebAuthn system is not implemented; irreversible actions wait until
  v0.0.3.
- **`EXECUTE_REVERSIBLE` always allows** — caller is responsible for
  rollback; FR-29 programmatic rollback is deferred.
- **Append-only enforced at Rust API only**, not via SQLite triggers /
  views. The `read_only_handle_can_list_but_not_append` integration test
  confirms read-only handles can't write, but a `BEFORE DELETE` trigger
  hardening pass is on the v0.0.3 list.
- **No notification adapters** — Telegram, GitHub Actions, claude-bridge
  integrations are post-walking-skeleton.
- **No plugin loading** — `aotf-plugin-api` is a library stub; `seccomp-bpf`
  isolation lands when plugins do.
- **No MCP server** — `aotf-mcp-server` exits 0; the v1.0 4-tool read-only
  surface lands in v0.0.3.
- **Goal Loop, AI QA Agent, ML/LLM Lifecycle Manager, AI Agent Operations**
  — none implemented. Walking skeleton scopes to the Pillar-1 (Proactive
  DevOps Loop) trust surface only, and within that, to the watch → gate →
  audit core.
- **Cross-crate `cargo-mutants`** — `mutants.toml` ships as a marker; the
  weekly run is wired in v0.0.3 along with cargo-deny dependency-direction
  gates.

### Architecture

- **MSRV bumped 1.80 → 1.85** because edition 2024 (architecture-mandated)
  requires it. CI matrix updated accordingly.
- **`TS_RS_EXPORT_DIR`** is set workspace-wide via `.cargo/config.toml` so
  generated TS bindings land in `packages/aotf-agent/src/generated/` from
  every crate's perspective.

### Verified

- 58 Rust tests pass across the workspace (`cargo test --workspace`).
- 3 Bun unit tests + 1 skipped live-daemon test (`bun test --cwd
  packages/aotf-agent`).
- `cargo install --path crates/aotf-cli --locked --force` produces a
  working `aotf --version` / `aotf doctor`.
- `bash scripts/e2e_demo.sh` passes 3/3 deterministic local runs.

### Known issues

- Live integration tests in Bun (`test/ping.test.ts`) are gated on
  `AOTF_TEST_SOCKET`; no CI runner sets this yet.
- `aotf watch` is foreground-blocking; detached mode (with pidfile + `aotf
  stop`) is on the v0.0.3 list.
- Linux x86_64 release artifact only. macOS / Linux aarch64 binaries land
  when CI minutes / SLSA signing are set up.
