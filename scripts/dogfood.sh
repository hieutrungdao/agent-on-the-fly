#!/usr/bin/env bash
# Copyright 2026 Hieu Trung Dao
# SPDX-License-Identifier: Apache-2.0
#
# AOTF Dogfood walkthrough — exercises the binary as a user would.
#
# This script is filled out task-by-task during Phase 3 of MVP-PROGRESS.md.
# Iteration 1 of Ralph should leave Phases 0–2 done before scenarios B–G
# can be implemented; this scaffold provides only the trap/cleanup plumbing
# and Scenario A (`aotf init`).
#
# Each scenario is a function. The dispatcher at the bottom runs them in
# order; any non-zero exit aborts the script with a diagnostic.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

# ---------------------------------------------------------------------------
# Setup & teardown
# ---------------------------------------------------------------------------

DAEMON_PID=""
TMPDIR_PATH=""

log()  { printf '\033[1;34m[dogfood] %s\033[0m\n' "$*"; }
fail() { printf '\033[1;31m[dogfood] FAIL: %s\033[0m\n' "$*" >&2; exit 1; }

cleanup() {
  local code=$?
  if [[ -n "$DAEMON_PID" ]] && kill -0 "$DAEMON_PID" 2>/dev/null; then
    kill -TERM "$DAEMON_PID" 2>/dev/null || true
    for _ in $(seq 1 20); do
      kill -0 "$DAEMON_PID" 2>/dev/null || break
      sleep 0.1
    done
    kill -KILL "$DAEMON_PID" 2>/dev/null || true
  fi
  if [[ -n "$TMPDIR_PATH" && -d "$TMPDIR_PATH" ]]; then
    rm -rf "$TMPDIR_PATH"
  fi
  exit "$code"
}
trap cleanup EXIT INT TERM

# ---------------------------------------------------------------------------
# Build release binaries once at start so scenarios run against artifacts
# that match what a user would install.
# ---------------------------------------------------------------------------

log "building release binaries"
cargo build --release --workspace >/dev/null

AOTF="$REPO_ROOT/target/release/aotf"
[[ -x "$AOTF" ]] || fail "release binary $AOTF missing"

# ---------------------------------------------------------------------------
# Tempdir HOME isolation — every scenario runs in its own clean HOME so
# the user's real ~/.aotf/ is never touched.
# ---------------------------------------------------------------------------

TMPDIR_PATH="$(mktemp -d -t aotf-dogfood-XXXXXX)"
export HOME="$TMPDIR_PATH"
log "tmp HOME=$TMPDIR_PATH"

# ---------------------------------------------------------------------------
# Scenario A — `aotf init` lays down config + watch dir + pre-push hook
# (Phase 3 task 3.2)
# ---------------------------------------------------------------------------

scenario_a() {
  log "Scenario A: aotf init"
  cd "$TMPDIR_PATH"
  git init -q .
  "$AOTF" init >/dev/null

  [[ -f "$TMPDIR_PATH/.aotf/config.toml" ]] || fail "config.toml not created"
  [[ -d "$TMPDIR_PATH/.aotf-watch" ]]        || fail ".aotf-watch dir not created"
  # The pre-push hook is wired in Phase 0 task 0.7. Until that lands the
  # check below should be skipped — uncomment once 0.7 is `[x]`.
  # [[ -x "$TMPDIR_PATH/.git/hooks/pre-push" ]] || fail "pre-push hook missing"

  log "Scenario A: PASS"
}

# ---------------------------------------------------------------------------
# Scenarios B–G — STUBS. Implemented in Phase 3 tasks 3.3–3.8.
# Each stub prints a "pending" message and exits 0 so the script can run
# end-to-end during early phases. Replace each function body with the real
# scenario when its checkbox is up.
# ---------------------------------------------------------------------------

scenario_b() { log "Scenario B: PENDING (Phase 3 task 3.3)"; }
scenario_c() { log "Scenario C: PENDING (Phase 3 task 3.4)"; }
scenario_d() { log "Scenario D: PENDING (Phase 3 task 3.5)"; }
scenario_e() { log "Scenario E: PENDING (Phase 3 task 3.6)"; }
scenario_f() { log "Scenario F: PENDING (Phase 3 task 3.7)"; }
scenario_g() { log "Scenario G: PENDING (Phase 3 task 3.8)"; }

# ---------------------------------------------------------------------------
# Run every scenario in order. Bail on first failure.
# ---------------------------------------------------------------------------

scenario_a
scenario_b
scenario_c
scenario_d
scenario_e
scenario_f
scenario_g

log "all scenarios PASS"
