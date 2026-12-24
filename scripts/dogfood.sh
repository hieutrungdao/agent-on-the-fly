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
AOTFD="$REPO_ROOT/target/release/aotfd"
[[ -x "$AOTF" ]]  || fail "release binary $AOTF missing"
[[ -x "$AOTFD" ]] || fail "release binary $AOTFD missing"

# ---------------------------------------------------------------------------
# Tempdir HOME isolation — every scenario runs in its own clean HOME so
# the user's real ~/.aotf/ is never touched.
#
# Capture the original RUSTUP_HOME / CARGO_HOME paths *before* swapping
# HOME so cargo (the fix engine's default verify command) can still find
# the installed toolchain. Without this, cargo under HOME=$TMPDIR_PATH
# can't locate a default toolchain and `cargo build && cargo test` fails
# inside the dogfood verify step.
# ---------------------------------------------------------------------------

ORIGINAL_HOME="$HOME"
export RUSTUP_HOME="${RUSTUP_HOME:-$ORIGINAL_HOME/.rustup}"
export CARGO_HOME="${CARGO_HOME:-$ORIGINAL_HOME/.cargo}"

TMPDIR_PATH="$(mktemp -d -t aotf-dogfood-XXXXXX)"
export HOME="$TMPDIR_PATH"
log "tmp HOME=$TMPDIR_PATH (RUSTUP_HOME=$RUSTUP_HOME CARGO_HOME=$CARGO_HOME)"

# ---------------------------------------------------------------------------
# Scenario A — `aotf init` lays down config + watch dir + pre-push hook
# (Phase 3 task 3.2)
# ---------------------------------------------------------------------------

scenario_a() {
  log "Scenario A: aotf init"
  cd "$TMPDIR_PATH"
  git init -q .
  "$AOTF" init >/dev/null

  [[ -f "$TMPDIR_PATH/.aotf/config.toml" ]]    || fail "config.toml not created"
  [[ -d "$TMPDIR_PATH/.aotf-watch" ]]          || fail ".aotf-watch dir not created"
  [[ -x "$TMPDIR_PATH/.git/hooks/pre-push" ]]  || fail "pre-push hook missing"

  log "Scenario A: PASS"
}

# ---------------------------------------------------------------------------
# Scenarios B–G — STUBS. Implemented in Phase 3 tasks 3.3–3.8.
# Each stub prints a "pending" message and exits 0 so the script can run
# end-to-end during early phases. Replace each function body with the real
# scenario when its checkbox is up.
# ---------------------------------------------------------------------------

scenario_b() {
  log "Scenario B: aotfd watcher → aotf diagnose (mock)"
  cd "$TMPDIR_PATH"

  # Spawn aotfd watching .aotf-watch. AOTF_BACKEND=mock makes the
  # diagnose-dispatch path inside aotfd use MockDriver so this scenario
  # doesn't depend on a real claude-code binary on PATH.
  AOTF_BACKEND=mock "$AOTFD" \
      --watch-dir "$TMPDIR_PATH/.aotf-watch" \
      >"$TMPDIR_PATH/aotfd.log" 2>&1 &
  DAEMON_PID=$!

  # Wait for the audit DB to appear (daemon-up signal).
  for _ in $(seq 1 50); do
    [[ -f "$TMPDIR_PATH/.aotf/run/audit.db" ]] && break
    sleep 0.1
  done
  [[ -f "$TMPDIR_PATH/.aotf/run/audit.db" ]] || fail "audit db not created within 5s"

  # Seed a tiny "Rust file with an obvious bug" inside the watched dir.
  # The notify watcher fires on the create + modify events and emits a
  # Finding regardless of the file's contents — we use real-looking
  # source so a human reading the dogfood transcript sees what aotf is
  # for, not what the test is for.
  cat >"$TMPDIR_PATH/.aotf-watch/main.rs" <<'RS'
fn main() {
    let x: i32 = "this won't compile";
    println!("{x}");
}
RS

  # Wait for the watcher's gate.evaluate row to land (DRAFT/ALLOW from
  # the gatekeeper). Use sqlite3 to read the full finding_id; `aotf
  # audit ls` truncates to 24 chars for display.
  finding_id=""
  for _ in $(seq 1 50); do
    finding_id="$(sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
        "SELECT finding_id FROM audit_entry WHERE tier='DRAFT' AND decision='ALLOW' ORDER BY id ASC LIMIT 1" \
        2>/dev/null || true)"
    [[ -n "$finding_id" && "$finding_id" != "-" ]] && break
    sleep 0.1
  done
  [[ -n "$finding_id" && "$finding_id" != "-" ]] || fail "no finding emitted within 5s"

  # Stop aotfd so the audit DB is closed cleanly before `aotf diagnose`
  # opens it read-only.
  kill -TERM "$DAEMON_PID" 2>/dev/null || true
  wait "$DAEMON_PID" 2>/dev/null || true
  DAEMON_PID=""

  # Run aotf diagnose with the mock backend; output is pretty JSON.
  output="$(AOTF_BACKEND=mock "$AOTF" diagnose "$finding_id" 2>&1)" \
    || fail "aotf diagnose exited non-zero: $output"
  printf '%s\n' "$output" | grep -q '"file"' \
    || fail "diagnose output missing 'file' field: $output"
  printf '%s\n' "$output" | grep -q '"summary"' \
    || fail "diagnose output missing 'summary' field: $output"

  log "Scenario B: PASS (finding=$finding_id)"
}
scenario_c() {
  log "Scenario C: aotf fix --yes blocks at gate 2 (low confidence)"
  cd "$TMPDIR_PATH"

  # Git identity for commits (idempotent — scenario A only `git init`s,
  # later commits + tags need user.email/name set).
  git config user.email "dogfood@aotf.local"
  git config user.name "dogfood"

  # Seed src/x.rs and commit so HEAD exists (gate 4's `git tag` and
  # gate 5's `.aotf/lock` both expect a working tree).
  mkdir -p src
  echo "a" > src/x.rs
  git add src/x.rs >/dev/null
  git commit -q -m "seed src/x.rs"

  # Seed a "diagnose:" audit row with confidence 0.4 (below the 0.7
  # default floor) and a diff that *would* apply cleanly. The fix
  # engine must block at gate 2 before reaching apply.
  local finding_id_c="019e0c00-0000-7000-8000-c0000000000c"
  local payload_c
  payload_c="$(cat <<'JSON'
{"diagnosis":{"file":"src/x.rs","line":1,"summary":"low conf seed","suggestedDiff":"--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1 +1 @@\n-a\n+fixed\n","reasoning":"shaky"},"confidence":0.4}
JSON
)"
  sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "INSERT INTO audit_entry(finding_id, tier, decision, reason, created_micros, payload_json) \
     VALUES('$finding_id_c', 'DRAFT', 'ALLOW', 'diagnose: low-conf seed', 100, '$payload_c')"

  # Run aotf fix --yes; expect non-zero exit, gate-2 message in stderr.
  set +e
  output="$("$AOTF" fix "$finding_id_c" --yes 2>&1)"
  exit_code=$?
  set -e

  [[ "$exit_code" -ne 0 ]] \
    || fail "aotf fix should have exited non-zero (output: $output)"
  printf '%s\n' "$output" | grep -qi "confidence" \
    || fail "missing 'confidence' message: $output"
  printf '%s\n' "$output" | grep -q "0.40" \
    || fail "missing actual confidence (0.40): $output"
  printf '%s\n' "$output" | grep -q "override-confidence" \
    || fail "missing override hint: $output"

  # Audit log: exactly one fix DENY row for this finding_id.
  local deny_count
  deny_count="$(sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "SELECT COUNT(*) FROM audit_entry \
     WHERE reason LIKE 'fix:%' AND decision='DENY' AND finding_id='$finding_id_c'")"
  [[ "$deny_count" == "1" ]] \
    || fail "expected 1 fix DENY row for $finding_id_c, got $deny_count"

  log "Scenario C: PASS"
}
scenario_d() {
  log "Scenario D: aotf fix --yes high-confidence single-file diff (success)"
  cd "$TMPDIR_PATH"

  # Seed a minimal Rust crate so the fix engine's default verify step
  # (`cargo build && cargo test`) actually has a project to run on.
  # Empty lib.rs means cargo test passes with 0 tests; src/feature_d.rs
  # is the fix target — its content doesn't need to be valid Rust
  # because lib.rs doesn't reference it.
  cat > Cargo.toml <<'TOML'
[package]
name = "dogfood-d"
version = "0.0.1"
edition = "2021"

[lib]
path = "src/lib.rs"
TOML
  : > src/lib.rs
  echo "a" > src/feature_d.rs
  git add Cargo.toml src/lib.rs src/feature_d.rs >/dev/null
  git commit -q -m "seed dogfood-d crate"

  # Seed a diagnose row: confidence 0.9, single-file diff that turns
  # `a` into `fixed` in src/feature_d.rs.
  local finding_id_d="019e0d00-0000-7000-8000-d0000000000d"
  local payload_d
  payload_d="$(cat <<'JSON'
{"diagnosis":{"file":"src/feature_d.rs","line":1,"summary":"high conf seed","suggestedDiff":"--- a/src/feature_d.rs\n+++ b/src/feature_d.rs\n@@ -1 +1 @@\n-a\n+fixed\n","reasoning":"good"},"confidence":0.9}
JSON
)"
  sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "INSERT INTO audit_entry(finding_id, tier, decision, reason, created_micros, payload_json) \
     VALUES('$finding_id_d', 'DRAFT', 'ALLOW', 'diagnose: high-conf seed', 200, '$payload_d')"

  # Run aotf fix --yes; expect zero exit, file modified, tag retained,
  # audit ALLOW row written. The default verify command runs cargo
  # build + cargo test against the seeded crate above.
  local output
  output="$("$AOTF" fix "$finding_id_d" --yes 2>&1)" \
    || fail "aotf fix should have succeeded; output: $output"

  local body
  body="$(cat src/feature_d.rs)"
  [[ "$body" == "fixed" ]] \
    || fail "expected src/feature_d.rs == 'fixed', got: $body"

  git rev-parse --verify --quiet "aotf/rollback/$finding_id_d" >/dev/null \
    || fail "rollback tag must be retained on success"

  local allow_count
  allow_count="$(sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "SELECT COUNT(*) FROM audit_entry \
     WHERE reason LIKE 'fix:%' AND decision='ALLOW' AND finding_id='$finding_id_d'")"
  [[ "$allow_count" == "1" ]] \
    || fail "expected 1 fix ALLOW row for $finding_id_d, got $allow_count"

  log "Scenario D: PASS"
}
scenario_e() {
  log "Scenario E: aotf fix --yes auto-rollback (verify fails)"
  cd "$TMPDIR_PATH"

  # Replace the empty lib.rs (from D's seed) with a real public function
  # so the diff has something concrete to break. Commit so HEAD moves
  # and gate 4 has a fresh anchor for this scenario.
  echo "pub fn ok() {}" > src/lib.rs
  git add src/lib.rs >/dev/null
  git commit -q -m "seed lib.rs for scenario E"

  # Capture pre-apply HEAD — task 3.6 asserts the SHA is unchanged
  # after auto-rollback, not just the file contents.
  local pre_apply_head
  pre_apply_head="$(git rev-parse HEAD)"

  # Seed a diagnose row: high confidence + a diff that *would* apply
  # cleanly but produces invalid Rust, so `cargo build` fails inside
  # the verify step.
  local finding_id_e="019e0e00-0000-7000-8000-e0000000000e"
  local payload_e
  payload_e="$(cat <<'JSON'
{"diagnosis":{"file":"src/lib.rs","line":1,"summary":"breaks the build","suggestedDiff":"--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-pub fn ok() {}\n+pub fn broken( {\n","reasoning":"deliberately bad"},"confidence":0.95}
JSON
)"
  sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "INSERT INTO audit_entry(finding_id, tier, decision, reason, created_micros, payload_json) \
     VALUES('$finding_id_e', 'DRAFT', 'ALLOW', 'diagnose: breaks-build seed', 300, '$payload_e')"

  # Run aotf fix --yes; expect non-zero exit and "auto-rolled back" message.
  set +e
  local output
  output="$("$AOTF" fix "$finding_id_e" --yes 2>&1)"
  local exit_code=$?
  set -e

  [[ "$exit_code" -ne 0 ]] \
    || fail "aotf fix should have exited non-zero (output: $output)"
  printf '%s\n' "$output" | grep -qi "auto-rolled back" \
    || fail "missing 'auto-rolled back' message: $output"

  # Working tree restored: lib.rs back to pre-apply contents.
  local body
  body="$(cat src/lib.rs)"
  [[ "$body" == "pub fn ok() {}" ]] \
    || fail "auto-rollback didn't restore lib.rs; got: $body"

  # No tracked-file changes after auto-rollback. (Untracked build
  # artifacts like target/, Cargo.lock, .aotf/, aotfd.log are expected
  # and ignored — `git diff --quiet` only inspects tracked content.)
  git diff --quiet \
    || fail "tracked files dirty after auto-rollback: $(git diff --name-only)"

  # HEAD matches pre-apply HEAD (apply doesn't move HEAD; this asserts
  # nothing snuck a commit in mid-apply).
  local post_rollback_head
  post_rollback_head="$(git rev-parse HEAD)"
  [[ "$post_rollback_head" == "$pre_apply_head" ]] \
    || fail "HEAD moved after auto-rollback: $pre_apply_head -> $post_rollback_head"

  # Audit log: one fix DENY row with reason mentioning auto-rollback.
  local rb_count
  rb_count="$(sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "SELECT COUNT(*) FROM audit_entry \
     WHERE reason LIKE 'fix:%auto-rollback%' AND decision='DENY' AND finding_id='$finding_id_e'")"
  [[ "$rb_count" == "1" ]] \
    || fail "expected 1 fix auto-rollback row for $finding_id_e, got $rb_count"

  log "Scenario E: PASS"
}
scenario_f() {
  log "Scenario F: aotf rollback after Scenario D"
  cd "$TMPDIR_PATH"

  # Scenario D's tag points at the commit *before* D's apply (i.e., the
  # commit that contained Cargo.toml + empty lib.rs + src/feature_d.rs="a").
  # Scenario E moved HEAD past it (lib.rs commit), so rollback to D's
  # tag is a real reset.
  local finding_id_d="019e0d00-0000-7000-8000-d0000000000d"
  local d_tag="aotf/rollback/$finding_id_d"
  local d_target_sha
  d_target_sha="$(git rev-parse "$d_tag")" \
    || fail "$d_tag must exist (created in scenario D)"

  # Run aotf rollback
  local output
  output="$("$AOTF" rollback "$finding_id_d" 2>&1)" \
    || fail "aotf rollback exited non-zero: $output"
  printf '%s\n' "$output" | grep -q "rolled back" \
    || fail "rollback didn't print 'rolled back': $output"

  # HEAD must equal D's tag target.
  local post_head
  post_head="$(git rev-parse HEAD)"
  [[ "$post_head" == "$d_target_sha" ]] \
    || fail "HEAD not reset to D's tag: expected $d_target_sha, got $post_head"

  # src/feature_d.rs back to "a" (D-commit content).
  local body
  body="$(cat src/feature_d.rs)"
  [[ "$body" == "a" ]] \
    || fail "src/feature_d.rs not reset; got: $body"

  # Audit log: one rollback row for D's finding id.
  local rb_count
  rb_count="$(sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "SELECT COUNT(*) FROM audit_entry \
     WHERE reason LIKE 'rollback:%' AND finding_id='$finding_id_d'")"
  [[ "$rb_count" == "1" ]] \
    || fail "expected 1 rollback audit row for $finding_id_d, got $rb_count"

  log "Scenario F: PASS"
}
scenario_g() {
  log "Scenario G: aotf fix multi-file → tier escalation deny"
  cd "$TMPDIR_PATH"

  # Multi-file git-diff (two new files). count_files_in_diff returns 2,
  # which makes tier_for_blast_radius escalate REVERSIBLE → IRREVERSIBLE.
  local finding_id_g="019e0f00-0000-7000-8000-f00000000fff"
  local payload_g
  payload_g="$(cat <<'JSON'
{"diagnosis":{"file":"src/feature_g_one.rs","line":1,"summary":"multi-file seed","suggestedDiff":"diff --git a/src/feature_g_one.rs b/src/feature_g_one.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/feature_g_one.rs\n@@ -0,0 +1 @@\n+one\ndiff --git a/src/feature_g_two.rs b/src/feature_g_two.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/feature_g_two.rs\n@@ -0,0 +1 @@\n+two\n","reasoning":"two files"},"confidence":0.95}
JSON
)"
  sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "INSERT INTO audit_entry(finding_id, tier, decision, reason, created_micros, payload_json) \
     VALUES('$finding_id_g', 'DRAFT', 'ALLOW', 'diagnose: multi-file seed', 400, '$payload_g')"

  # Run aotf fix --yes --override-blast-radius. Gate 3 passes (override),
  # tier escalates to EXECUTE_IRREVERSIBLE, orchestrator denies before
  # gate 4 ever creates a rollback tag.
  set +e
  local output
  output="$("$AOTF" fix "$finding_id_g" --yes --override-blast-radius 2>&1)"
  local exit_code=$?
  set -e

  [[ "$exit_code" -ne 0 ]] \
    || fail "expected non-zero exit (output: $output)"
  printf '%s\n' "$output" | grep -q "tier-escalation-deny" \
    || fail "missing 'tier-escalation-deny' in output: $output"
  printf '%s\n' "$output" | grep -q "EXECUTE_IRREVERSIBLE" \
    || fail "missing tier name in output: $output"

  # Audit log: one fix DENY row tagged with tier=EXECUTE_IRREVERSIBLE.
  local deny_count
  deny_count="$(sqlite3 "$TMPDIR_PATH/.aotf/run/audit.db" \
    "SELECT COUNT(*) FROM audit_entry \
     WHERE reason LIKE 'fix:%tier-escalation-deny%' \
       AND decision='DENY' \
       AND tier='EXECUTE_IRREVERSIBLE' \
       AND finding_id='$finding_id_g'")"
  [[ "$deny_count" == "1" ]] \
    || fail "expected 1 IRREVERSIBLE DENY row for $finding_id_g, got $deny_count"

  # No rollback tag — gate 4 never ran.
  if git rev-parse --verify --quiet "aotf/rollback/$finding_id_g" >/dev/null 2>&1; then
    fail "rollback tag must NOT exist for tier-escalated deny"
  fi

  log "Scenario G: PASS"
}

# ---------------------------------------------------------------------------
# Run every scenario in order. Bail on first failure.
# ---------------------------------------------------------------------------

# ---------------------------------------------------------------------------
# Scenario H — Docker watcher emits Findings for stderr error lines
# (Slice B Phase 5 task 5.1, FR-09 completion)
# ---------------------------------------------------------------------------

scenario_h() {
  log "Scenario H: docker watcher → audit (skip if no docker)"
  if ! command -v docker >/dev/null 2>&1; then
    log "Scenario H: SKIP (docker not on PATH)"
    return 0
  fi
  if ! docker ps >/dev/null 2>&1; then
    log "Scenario H: SKIP (docker daemon unreachable)"
    return 0
  fi

  local h_dir="$TMPDIR_PATH/h-docker"
  mkdir -p "$h_dir"
  cd "$h_dir"
  git init -q .
  HOME="$h_dir" "$AOTF" init >/dev/null

  local cid
  cid="$(docker run -d --rm busybox sh -c \
    'sleep 1; i=0; while [ $i -lt 30 ]; do i=$((i+1)); echo "Error: scenario H line $i"; sleep 0.2; done')"
  trap "docker kill $cid >/dev/null 2>&1 || true" RETURN

  AOTF_BACKEND=mock HOME="$h_dir" "$AOTFD" \
    --watch-docker-container "$cid" \
    --watch-dir "$h_dir/.aotf-watch" \
    --runtime-dir "$h_dir/.aotf/run" \
    >"$h_dir/aotfd.log" 2>&1 &
  local pid=$!

  local deadline=$(( $(date +%s) + 10 ))
  local count=0
  while [[ $(date +%s) -lt $deadline ]]; do
    count="$(HOME="$h_dir" "$AOTF" audit ls 2>/dev/null | grep -c 'scenario H' || true)"
    [[ "$count" -ge 3 ]] && break
    sleep 0.5
  done

  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true

  [[ "$count" -ge 3 ]] \
    || fail "Scenario H: expected ≥3 audit rows mentioning 'scenario H', got $count"

  cd "$TMPDIR_PATH"
  log "Scenario H: PASS (count=$count)"
}

# ---------------------------------------------------------------------------
# Scenario I — Dedup: 5 identical file-mod events collapse to 1 ALLOW
# (Slice B Phase 5 task 5.2, FR-10)
# ---------------------------------------------------------------------------

scenario_i() {
  log "Scenario I: dedup collapses repeat findings"
  local i_dir="$TMPDIR_PATH/i-dedup"
  mkdir -p "$i_dir/.aotf-watch"
  cd "$i_dir"
  git init -q .
  HOME="$i_dir" "$AOTF" init >/dev/null

  AOTF_BACKEND=mock HOME="$i_dir" "$AOTFD" \
    --watch-dir "$i_dir/.aotf-watch" \
    --runtime-dir "$i_dir/.aotf/run" \
    >"$i_dir/aotfd.log" 2>&1 &
  local pid=$!
  sleep 0.5

  # Same path, 5 modifications — same (source, summary) hash, dedup fires.
  for _ in 1 2 3 4 5; do
    date +%N > "$i_dir/.aotf-watch/repeat.txt"
    sleep 0.05
  done
  sleep 1

  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true

  local supp_count
  supp_count="$(HOME="$i_dir" "$AOTF" audit ls 2>/dev/null | grep -c SUPPRESSED || true)"
  [[ "$supp_count" -ge 1 ]] \
    || fail "Scenario I: expected ≥1 SUPPRESSED row, got $supp_count"

  cd "$TMPDIR_PATH"
  log "Scenario I: PASS (suppressed=$supp_count)"
}

# ---------------------------------------------------------------------------
# Scenario J — Rate-limit drops findings past per-source capacity
# (Slice B Phase 5 task 5.3, FR-11)
# ---------------------------------------------------------------------------

scenario_j() {
  log "Scenario J: rate-limit drops past-capacity findings"
  local j_dir="$TMPDIR_PATH/j-rate"
  mkdir -p "$j_dir/.aotf-watch"
  cd "$j_dir"
  git init -q .
  HOME="$j_dir" "$AOTF" init >/dev/null

  # Drop FileTail cap to 5 / refill 1 so we can fit the test in <2s.
  cat >>"$j_dir/.aotf/config.toml" <<'EOF'
[rate_limit.file_tail]
capacity = 5
refill_per_sec = 1
EOF

  AOTF_BACKEND=mock HOME="$j_dir" "$AOTFD" \
    --watch-dir "$j_dir/.aotf-watch" \
    --runtime-dir "$j_dir/.aotf/run" \
    >"$j_dir/aotfd.log" 2>&1 &
  local pid=$!
  sleep 0.5

  # 50 *distinct* files so dedup doesn't fire — only rate-limit.
  for n in $(seq 1 50); do
    echo "$n" > "$j_dir/.aotf-watch/rl_$n.txt"
  done
  sleep 2

  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true

  local limited
  limited="$(HOME="$j_dir" "$AOTF" audit ls 2>/dev/null | grep -c RATE_LIMITED || true)"
  [[ "$limited" -ge 10 ]] \
    || fail "Scenario J: expected ≥10 RATE_LIMITED rows, got $limited"

  cd "$TMPDIR_PATH"
  log "Scenario J: PASS (rate_limited=$limited)"
}

# ---------------------------------------------------------------------------
# Scenario K — Pre-push hook blocks IRREVERSIBLE migrations
# (Slice B Phase 5 task 5.4, FR-14 partial)
# ---------------------------------------------------------------------------

scenario_k() {
  log "Scenario K: pre-push blocks IRREVERSIBLE migrations"
  local k_dir="$TMPDIR_PATH/k-prepush"
  mkdir -p "$k_dir"
  cd "$k_dir"
  git init -q --initial-branch=main .
  git config user.email t@example.com
  git config user.name t
  git commit --allow-empty -q -m init
  HOME="$k_dir" "$AOTF" init >/dev/null

  mkdir -p migrations
  echo "ALTER TABLE x ADD COLUMN y INT;" > migrations/0099_demo.sql
  git add migrations/0099_demo.sql

  local exit_code=0
  local stderr_out
  stderr_out="$(HOME="$k_dir" "$AOTF" diagnose --pre-push 2>&1)" || exit_code=$?

  [[ "$exit_code" -ne 0 ]] \
    || fail "Scenario K: expected non-zero exit, got 0 (stderr=$stderr_out)"
  echo "$stderr_out" | grep -q IRREVERSIBLE \
    || fail "Scenario K: stderr must mention IRREVERSIBLE; got: $stderr_out"

  cd "$TMPDIR_PATH"
  log "Scenario K: PASS"
}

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
scenario_h
scenario_i
scenario_j
scenario_k

log "all scenarios PASS"
