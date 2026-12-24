# Agent on the Fly (AOTF)

> A proactive, self-improving multi-agent SDLC companion. Prevents failures instead of reacting to them — and gets smarter the longer it runs.

[![License: Apache 2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](./LICENSE)
[![Status: Pre-Alpha](https://img.shields.io/badge/status-pre--alpha-orange.svg)](#project-status)

---

## Project Status

**Pre-alpha, being rebuilt around self-evolving agents.** The repository holds two things:

- **`aotf-evolve`** (new): the trust core of the evolution loop. A pre-registered gate, sealed-holdout splits with leak scanning, a git-backed artifact store (promotion is a commit, rollback is a revert), and one pass of the loop that records every step in the audit ledger. Tested without any model by a deterministic toy task. See [`docs/spec.md`](./docs/spec.md).
- **The Slice B tooling**: file and Docker log watchers, AI diagnosis, the five-gate fix engine with auto-rollback, and the ActionTier gatekeeper. Documented in the Quickstart below. The fix engine is the first SDLC stage the loop will evolve.

What does not exist yet: model-backed editors and evaluators, a τ-bench adapter, and the CLI commands `aotf evolve` and `aotf gate`. The original four-pillar PRD is archived in [`docs/archive/`](./docs/archive).

## Quickstart

The current binaries cover the full demoable wedge: workspace setup,
file-event watching, AI diagnosis, the 5-gate fix engine, and rollback.
Three binaries ship together: `aotf` (CLI), `aotfd` (daemon), and
`aotf-gatekeeper` (safety subprocess). They must live in the same
directory because `aotf watch` and `aotfd` resolve their children by
relative path.

### Install

```bash
# From a fresh clone:
cargo build --release --workspace

# Install all three binaries side-by-side. Either ~/.cargo/bin (cargo
# convention) or ~/.local/bin (XDG convention) works — pick one.
cp target/release/aotf target/release/aotfd target/release/aotf-gatekeeper ~/.cargo/bin/

aotf --help    # init / watch / audit / decisions / fix / diagnose / rollback / doctor
```

### The watcher loop

```bash
mkdir myproject && cd myproject
git init -q

# Lays down ~/.aotf/config.toml, .aotf-watch/, and .git/hooks/pre-push.
aotf init

# Spawn the daemon. AOTF_BACKEND=mock uses the in-process MockDriver
# so you don't need `claude-code` on PATH for the demo.
AOTF_BACKEND=mock aotfd --watch-dir .aotf-watch &

# Trigger a Finding via any file event in the watched directory.
echo "fn main() {}" > .aotf-watch/example.rs

# Inspect what the daemon recorded.
aotf audit ls          # all rows: gatekeeper gate.evaluate + diagnose dispatch
aotf decisions         # diagnose-prefixed rows only, with confidence
aotf diagnose <id>     # structured DiagnosisOutput JSON for one finding

kill %1                # stop the daemon
```

A single file event produces two audit rows: one from the gatekeeper
(`DRAFT` tier evaluation) and one from `aotfd`'s diagnose dispatch
(`diagnose: …` reason, confidence in payload).

#### Docker container watcher

The daemon can also follow a running container's stdout/stderr. Repeat
`--watch-docker-container <id>` for multiple containers; each runs as
an isolated tokio task and feeds the same Finding pipeline as the file
watcher. Only lines starting with known error prefixes (`Error`,
`error`, `panic`, `Exception`, `FATAL`, `Traceback`, …) become
Findings — the rest are dropped at source.

```bash
# Start a container that emits errors.
cid=$(docker run -d --rm busybox sh -c \
  'while :; do echo "Error: boom"; sleep 1; done')

AOTF_BACKEND=mock aotfd \
  --watch-dir .aotf-watch \
  --watch-docker-container "$cid" &

# `aotf audit ls` now shows DOCKER_STDOUT-sourced rows alongside file events.
docker kill "$cid"
kill %1
```

Same flag is plumbed through `aotf watch --watch-docker-container <id>`.
Findings flow through the same dedup + rate-limit gates the file watcher
uses; see the Configuration section below.

### The fix engine

`aotf fix <finding-id> --yes` runs the five gates (diff preview →
confidence floor → blast radius → rollback ref tag → per-repo mutex),
applies the patch via `git apply`, and re-runs `cargo build && cargo
test` as the verify step. On verify failure it auto-rolls back to the
rollback tag (FR-33). Multi-file diffs escalate the gatekeeper tier
to `EXECUTE_IRREVERSIBLE`, which the walking-skeleton policy denies
until FR-106 (consent token) lands.

`aotf rollback <finding-id>` is the escape hatch — `git reset --hard`
to the rollback tag regardless of merge state (FR-29). Every fix
outcome (allow / deny / auto-rollback) and every rollback writes one
audit row tagged with a category prefix (`fix:` / `rollback:`).

For a complete end-to-end walkthrough that exercises all seven
scenarios the wedge supports (init, watcher, diagnose, fix-blocked,
fix-applied, auto-rollback, manual rollback, multi-file IRREVERSIBLE
deny), run [`scripts/dogfood.sh`](./scripts/dogfood.sh) against a
fresh tempdir.

### Configuration

`aotf init` writes `~/.aotf/config.toml`. Two Slice B knobs:

- **`[dedup]`** — single key `window_secs` (default `90`). Repeat
  `(source, summary)` findings within this window are recorded
  `SUPPRESSED` and skip both diagnose and gate. Drop to `0` to disable
  (every finding through).
- **`[rate_limit.<source>]`** — token bucket per source. Three sources:
  `file_tail`, `docker_stdout`, `manual`. Each takes `capacity` (max
  burst) and `refill_per_sec` (steady-state rate). Defaults: 30/10 for
  the bursty sources, 10/5 for `manual`. On `Full` the finding lands
  `RATE_LIMITED` and skips diagnose. Each source has its own bucket —
  one source flooding cannot starve the others.

Both gates run *after* the watcher channel: dedup first, then rate-limit,
then diagnose + gatekeeper. Corrupt or missing config falls back to the
defaults silently — a broken config cannot stop the daemon from starting.

### Known limitations

- **`aotf fix` defaults to `cargo build && cargo test`** as the verify
  command. There's no `--verify-command` CLI flag yet, so projects
  without a `Cargo.toml` see verify fail with a confusing "no
  Cargo.toml" error and trigger auto-rollback. Workaround: drop a
  minimal Cargo crate, or use `scripts/dogfood.sh`'s pattern.
- **A failed `aotf fix` for a given finding leaves the rollback tag
  behind.** Apply-failure cleans the tag up; verify-failure does not
  (the tag was the auto-rollback target, so it's load-bearing during
  the rollback). Re-running `aotf fix` for the same finding-id needs
  `git tag -d aotf/rollback/<id>` first.
- **`EXECUTE_IRREVERSIBLE` always denies** until FR-106 (consent
  token / WebAuthn) lands. This is by design — the walking-skeleton
  trust surface keeps the deny-by-default invariant intact.
- **`aotf audit ls` truncates finding IDs to 24 chars** for display.
  Downstream commands need the full UUID; query directly via
  `sqlite3 ~/.aotf/run/audit.db "SELECT finding_id FROM audit_entry"`
  until a `--no-truncate` / `--format json` flag lands.

See [`docs/spec.md`](./docs/spec.md) for the current spec and
[`CHANGELOG.md`](./CHANGELOG.md) for what shipped.

## What It Is

AOTF is a multi-agent SDLC companion whose agents improve themselves, safely. Agents that review, fix, test and triage keep their skills and prompts in git. A proposer suggests a bounded edit, and the edit is promoted only if it beats the current version, freshly re-run, on tasks the proposer never saw, under a rule written down before the run.

Why the gate is the product: self-editing loops attack their own scorer, and gains measured on the data used to select an edit mostly do not survive on held-out data. Independent audits of self-improving agent papers found most fail basic validity controls. So the judge lives in Rust, outside the evolved agent's reach, and every promotion leaves an audit row with its undo path.

### The loop

Run with pinned artifacts, trace every run, propose a bounded edit, evaluate candidate and incumbent on evolve, validation and sealed-holdout splits, gate by the pre-registered rule, then promote (a git commit) or reject. Full detail in [`docs/spec.md`](./docs/spec.md).

### Stack

Rust core (`aotf-evolve`, `aotf-gatekeeper`, `aotf-storage`, `aotfd`, `aotf-cli`), Python scripts on demand for experiments, the Claude Agent SDK as the agent runtime.

## Getting Involved

Feedback on the spec is the most useful thing right now, especially on the gate rules and on which SDLC stage should be evolved first. Open an issue.

## License

Apache License 2.0 — see [`LICENSE`](./LICENSE).

Copyright © 2026 Hieu Trung Dao.
