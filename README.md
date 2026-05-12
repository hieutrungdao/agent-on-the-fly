# Agent on the Fly (AOTF)

> A proactive, self-improving multi-agent SDLC companion. Prevents failures instead of reacting to them — and gets smarter the longer it runs.

[![License: Apache 2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](./LICENSE)
[![Status: Pre-Alpha](https://img.shields.io/badge/status-pre--alpha-orange.svg)](#project-status)

---

## Project Status

**Pre-alpha — walking-skeleton MVP is landing in stages.** The PRD,
architecture, and epics live in [`docs/`](./docs); a demoable wedge of
the Proactive DevOps pillar (file watcher → AI diagnosis → 5-gate fix
engine with auto-rollback) is being built out per
[`docs/MVP-PROGRESS.md`](./docs/MVP-PROGRESS.md). If you're interested
in shaping the design, feedback on the docs is extremely welcome.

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

See [`docs/MVP-PROGRESS.md`](./docs/MVP-PROGRESS.md) for the full task
list, [`docs/`](./docs) for the canonical PRD + architecture, and
[`CHANGELOG.md`](./CHANGELOG.md) for what shipped.

## What It Is

AOTF applies software engineering rigor to both code *and* ML/LLM artifacts across the full SDLC. Instead of a chatbot that answers questions, it's a background orchestrator that spawns specialized sub-agents to catch problems before they ship.

### Three Core Pillars

1. **Proactive DevOps Loop** — Pre-push simulation, risk scoring, auto-fix PRs, smart CI that focuses test effort where risk is highest.
2. **AI QA Agent** — LLM + Playwright + Chrome DevTools for autonomous exploration, bug narration, self-healing tests, and automated bug tracing.
3. **ML/LLM Lifecycle Manager** — Git-native model versioning (Git LFS + DVC), drift detection, closed-loop retraining, and prompt-engineering rigor (versioning, A/B testing, injection firewall).

### Why This, Why Now

Existing tooling treats code, ML models, and LLM prompts as separate worlds — each with its own disconnected observability, versioning, and quality story. AOTF unifies them behind one agent that reads your logs, traces your bugs, runs your tests, and learns your codebase's failure patterns over time. The moat is compounding: every interaction makes AOTF smarter about *your* project specifically.

## Architecture (Summary)

- **Deployment model:** Hybrid — local agent (your data stays in your org) + optional hosted intelligence layer (anonymized cross-org patterns).
- **Agent framework:** [Claude Agent SDK](https://docs.anthropic.com/en/api/agent-sdk) — AOTF is the orchestrator; specialized sub-agents spawn on demand.
- **Open core:** The local agent is Apache-2.0. Hosted intelligence is a separate subscription tier.

Full architecture lives in [`docs/architecture.md`](./docs/architecture.md). PRD in [`docs/PRD.md`](./docs/PRD.md). Epics in [`docs/epics.md`](./docs/epics.md).

## Planned Tech Stack

| Area | Tooling |
|---|---|
| Agent framework | Claude Agent SDK |
| Browser / QA | Playwright, Chrome DevTools MCP |
| Observability | Vector → ClickHouse, OpenTelemetry → Jaeger, Prometheus → Grafana |
| ML tracking | Git LFS + DVC, W&B / MLflow (abstracted) |
| LLM monitoring | LangSmith + custom prompt registry |
| Data | ClickHouse (time-series), Qdrant / Weaviate (vector), PostgreSQL |
| Interfaces | VS Code extension, GitHub / GitLab app, Slack bot, CLI, Next.js dashboard |

## MVP (v0.1) Scope

1. Git hook integration — pre-push analysis
2. Risk scoring engine — LLM + historical-data driven
3. Playwright + Chrome AI QA test runner with LLM evaluation
4. Basic dashboard (errors, risk scores, test results)

Tracking in [`docs/epics.md`](./docs/epics.md).

## Getting Involved

The walking-skeleton wedge is now runnable end-to-end (see Quickstart).
High-leverage contributions:

- **Try the wedge.** Run `scripts/dogfood.sh` against a fresh tempdir
  and report anything that surprises you — UX gaps, error messages
  that don't help, missing flags. The Quickstart's "Known
  limitations" list is the current honest accounting; finding more is
  useful.
- **Feedback on the planning docs.** PRD, architecture, and epic
  scope all welcome critical reads. Open an issue with comments.
- **Challenge the three-pillar framing.** Anything missing, or
  over-scoped for v0.1?
- **Share related prior art.** Tools that tried this, tools that
  failed, research papers — all useful inputs for the design pass on
  the next wedge (FR-106 consent token, real `claude-code` driver,
  Telegram adapter).

A proper `CONTRIBUTING.md` lands once the v0.0.3 release pass closes.

## License

Apache License 2.0 — see [`LICENSE`](./LICENSE).

Copyright © 2026 Hieu Trung Dao.
