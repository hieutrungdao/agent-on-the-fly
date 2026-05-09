// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf diagnose` — risk assessment / per-finding diagnosis.
//!
//! Walking-skeleton stub. Phase 1 task 1.8 replaces the bodies below with a
//! subprocess wrapper around the configured AI backend (Claude Code /
//! Codex / Gemini). The shape of the CLI surface is fixed now so that:
//!
//! 1. The pre-push hook installed by `aotf init` (FR-05/FR-14) has a
//!    stable command to invoke today.
//! 2. Phase 3 dogfood scenarios B–E can call `aotf diagnose <id>` against
//!    the mock driver without further CLI shape churn.

use std::path::Path;

use anyhow::{Result, bail};

pub fn run(_runtime_dir: &Path, pre_push: bool, finding_id: Option<String>) -> Result<()> {
    if pre_push && finding_id.is_some() {
        bail!("--pre-push and a finding id are mutually exclusive");
    }
    if pre_push {
        // No-op for v0.0.2-alpha. Exit 0 so the pre-push hook always allows
        // the push until Phase 1 wires real risk assessment.
        return Ok(());
    }
    let Some(id) = finding_id else {
        bail!("either --pre-push or a finding id is required");
    };
    eprintln!("diagnose: not yet implemented for finding {id}");
    eprintln!("(walking-skeleton stub; Phase 1 task 1.8 implements this)");
    Ok(())
}
