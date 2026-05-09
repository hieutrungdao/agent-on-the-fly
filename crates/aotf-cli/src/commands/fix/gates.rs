// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Five-gate fix engine — gate functions.
//!
//! Each gate is a single, focused predicate: given the diagnosis (and a
//! few CLI options), either return `Ok(())` to advance the pipeline or
//! `Err(...)` to halt with a precise message.
//!
//! Gate ownership today:
//! - 1 (diff preview)       → `gate_diff_preview` (this task, 2.2)
//! - 2 (confidence floor)   → `gate_confidence_floor` (queued, 2.3)
//! - 3 (blast radius)       → `gate_blast_radius` (queued, 2.4)
//! - 4 (rollback ref)       → `gate_rollback_ref` (queued, 2.5)
//! - 5 (per-repo mutex)     → `gate_repo_mutex` (queued, 2.6)

use anyhow::{Result, bail};
use aotf_diagnose::DiagnosisOutput;

/// Gate 1 — diff preview (FR-23, FR-30, FR-31).
///
/// Render the diagnosis header and the unified-diff body to stdout so
/// the caller can see exactly what is about to be applied. Then require
/// explicit non-interactive consent before continuing — interactive
/// confirmation prompts are out of walking-skeleton scope; CI and
/// pre-push paths use `--non-interactive` (alias `--yes`).
///
/// Errors:
/// - `Err(...)` when no `suggested_diff` exists (nothing to apply).
/// - `Err(...)` when the caller hasn't passed `--non-interactive`.
pub fn gate_diff_preview(diagnosis: &DiagnosisOutput, non_interactive: bool) -> Result<()> {
    let Some(diff) = &diagnosis.suggested_diff else {
        bail!(
            "diagnose produced no suggested_diff for {} — nothing to apply",
            diagnosis.file.display()
        );
    };

    println!("--- diagnosis ---");
    println!("file:    {}", diagnosis.file.display());
    println!("line:    {}", diagnosis.line);
    println!("summary: {}", diagnosis.summary);
    println!();
    println!("--- suggested diff ---");
    print!("{diff}");
    if !diff.ends_with('\n') {
        println!();
    }
    println!();

    if !non_interactive {
        bail!("diff preview shown above; pass `--non-interactive` (alias `--yes`) to apply");
    }
    Ok(())
}

/// Gate 2 — confidence floor (FR-24).
///
/// Block applying a fix whose AOTF-computed confidence falls below the
/// configured floor. The override still proceeds but the audit trail
/// must reflect the bypass; that recording lives in the orchestrator
/// (task 2.10), not in this gate.
pub fn gate_confidence_floor(
    confidence: f64,
    min_confidence: f64,
    override_confidence: bool,
) -> Result<()> {
    if override_confidence {
        return Ok(());
    }
    if confidence < min_confidence {
        bail!(
            "confidence {confidence:.2} below configured floor {min_confidence:.2}; \
             pass `--override-confidence` to apply anyway"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn diagnosis_with_diff() -> DiagnosisOutput {
        DiagnosisOutput {
            file: PathBuf::from("src/x.rs"),
            line: 10,
            summary: "wrong-type let binding".into(),
            suggested_diff: Some(
                "@@ -10,1 +10,1 @@\n-let x: i32 = \"bad\";\n+let x: &str = \"bad\";\n".into(),
            ),
            reasoning: "compiler said expected i32, got &str".into(),
        }
    }

    fn diagnosis_without_diff() -> DiagnosisOutput {
        DiagnosisOutput {
            file: PathBuf::from("src/x.rs"),
            line: 10,
            summary: "no fix available".into(),
            suggested_diff: None,
            reasoning: "no obvious local edit applies".into(),
        }
    }

    #[test]
    fn diff_present_and_non_interactive_passes() {
        gate_diff_preview(&diagnosis_with_diff(), true).expect("gate should pass");
    }

    #[test]
    fn diff_present_but_interactive_fails_with_actionable_message() {
        let err = gate_diff_preview(&diagnosis_with_diff(), false).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("--non-interactive") && msg.contains("--yes"),
            "message must point at the resolution: {msg}"
        );
    }

    #[test]
    fn no_diff_fails_regardless_of_consent() {
        let err = gate_diff_preview(&diagnosis_without_diff(), true).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("no suggested_diff") || msg.contains("nothing to apply"),
            "message must explain the absence: {msg}"
        );
    }

    // ---- gate 2 (confidence floor) ----

    #[test]
    fn confidence_at_or_above_floor_passes() {
        gate_confidence_floor(0.7, 0.7, false).expect("at-floor should pass");
        gate_confidence_floor(0.95, 0.7, false).expect("above-floor should pass");
    }

    #[test]
    fn confidence_below_floor_blocks_with_actionable_message() {
        let err = gate_confidence_floor(0.5, 0.7, false).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("0.50") && msg.contains("0.70"), "got: {msg}");
        assert!(
            msg.contains("--override-confidence"),
            "must point at override flag: {msg}"
        );
    }

    #[test]
    fn override_bypasses_floor() {
        gate_confidence_floor(0.0, 0.7, true).expect("override must always pass");
        gate_confidence_floor(-1.0, 0.7, true).expect("override is unconditional");
    }
}
