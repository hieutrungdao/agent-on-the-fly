// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf fix` — five-gate autonomous fix engine.
//!
//! Walking-skeleton scaffold. The orchestration shape is fixed here so the
//! incremental tasks 2.2–2.10 each land one piece without touching the
//! shell:
//!
//!   gate_diff_preview      (task 2.2 — FR-23, FR-30, FR-31)
//!   gate_confidence_floor  (task 2.3 — FR-24)
//!   gate_blast_radius      (task 2.4 — FR-25)
//!   gate_rollback_ref      (task 2.5 — FR-26)
//!   gate_repo_mutex        (task 2.6 — FR-27)
//!   apply_patch            (task 2.7)
//!   verify_after_apply     (task 2.8 — FR-33 auto-rollback)
//!   audit_decision         (task 2.10)
//!
//! `aotf rollback <finding-id>` (task 2.9) lives next door at
//! `crates/aotf-cli/src/commands/rollback.rs`.
//!
//! Today this entry point bails with a clear "not yet wired" message so
//! anyone discovering the command via `aotf --help` learns what to expect
//! and where the work is queued.

use std::path::Path;

use anyhow::{Result, bail};

/// CLI-side options for `aotf fix`. Each `--override-*` flag corresponds
/// to a specific gate; gate functions interpret these once they land.
#[derive(Debug, Clone, Default)]
pub struct FixOptions {
    /// Non-interactive mode (`--yes`). Required for CI and pre-push paths;
    /// interactive runs always require a human ack at gate 1.
    pub non_interactive: bool,
    /// Permit applying a fix whose AOTF-computed confidence falls below
    /// the configured floor (gate 2). The override still produces an
    /// audit entry distinguishable from a regular allow.
    pub override_confidence: bool,
    /// Permit a multi-file diff (gate 3). Multi-file fixes also escalate
    /// the gatekeeper tier from REVERSIBLE to IRREVERSIBLE — under the
    /// walking-skeleton policy that always denies, so the override only
    /// matters once FR-106 lands.
    pub override_blast_radius: bool,
}

/// Orchestration entry point. Tasks 2.2–2.10 fill in the body; today this
/// bails with the parsed options echoed back so callers get precise
/// feedback rather than a silent no-op (and so the FixOptions fields
/// are load-bearing under -D dead_code while the gates are still queued).
pub fn run(_runtime_dir: &Path, finding_id: &str, opts: FixOptions) -> Result<()> {
    bail!(
        "aotf fix is scaffolded but not yet wired \
         (finding={finding_id} non_interactive={ni} override_confidence={oc} override_blast_radius={obr}); \
         the five gates land incrementally per MVP-PROGRESS.md tasks 2.2–2.10",
        ni = opts.non_interactive,
        oc = opts.override_confidence,
        obr = opts.override_blast_radius,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn run_bails_with_finding_id_in_message() {
        let err = run(&PathBuf::from("/tmp"), "019e-test", FixOptions::default()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("019e-test"),
            "finding id should be echoed: {msg}"
        );
        assert!(
            msg.contains("2.2") && msg.contains("2.10"),
            "message should point at the queued tasks: {msg}"
        );
    }
}
