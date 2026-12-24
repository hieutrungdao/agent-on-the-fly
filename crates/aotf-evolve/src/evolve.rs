// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! One pass of the self-evolution loop: propose, evaluate, gate, promote.
//!
//! Every step is classified by [`ActionTier`], checked with the gatekeeper's
//! policy, and written to the audit ledger:
//!
//! | step                         | tier                    |
//! |------------------------------|-------------------------|
//! | pre-register, write candidate| `Draft`                 |
//! | run candidate and incumbent  | `ExecuteReversible`     |
//! | promote (carries gate result)| `Propose`               |
//! | touch gate, eval or holdout  | `ExecuteIrreversible` (denied) |
//!
//! The proposer and evaluator are traits so experiments (self or teacher
//! editors, τ-bench or SDLC adapters) plug in from outside the trust core.

use crate::gate::{self, ArmScores, EditSummary, Evidence, GateResult, Verdict};
use crate::prereg::PreRegistration;
use crate::split::{ProposerView, SplitManifest};
use crate::store::{ArtifactStore, FileEdit, StoreError, changed_bytes};
use aotf_core_types::ActionTier;
use aotf_gatekeeper::gate as tier_gate;
use aotf_storage::{AuditDecision, NewAuditEntry, Storage, StorageError};
use serde_json::json;
use std::collections::BTreeMap;

/// A proposed edit. Its id is the spec's `candidate_id`, assigned by
/// the loop, so the proposer cannot choose which spec it is judged under.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub edits: Vec<FileEdit>,
}

pub trait Proposer {
    /// `view` shows only evolve-split ids and a holdout commitment.
    /// `current` is the incumbent artifact set, path to content.
    fn propose(&mut self, view: &ProposerView, current: &BTreeMap<String, String>) -> Candidate;
}

pub trait Evaluator {
    /// Run one arm on `task_ids` with `seed`; one score per task, in order.
    fn run(
        &mut self,
        arm_id: &str,
        artifacts: &BTreeMap<String, String>,
        task_ids: &[String],
        seed: u64,
    ) -> Vec<f64>;
}

#[derive(Debug, thiserror::Error)]
pub enum EvolveError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Ledger(#[from] StorageError),
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvolveOutcome {
    pub result: GateResult,
    /// Commit sha if promoted.
    pub promoted_commit: Option<String>,
    /// True if the candidate was stopped before any evaluation ran
    /// (protected path or leak found in the edit).
    pub stopped_early: bool,
}

pub struct EvolveContext<'a> {
    pub store: &'a ArtifactStore,
    pub ledger: &'a Storage,
    pub splits: &'a SplitManifest,
}

fn now_micros() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

impl EvolveContext<'_> {
    /// Check the tier with the gatekeeper's policy and write one ledger row.
    /// Returns whether the tier is allowed.
    fn step(
        &self,
        candidate_id: &str,
        tier: ActionTier,
        phase: &str,
        reason: &str,
        payload: serde_json::Value,
    ) -> Result<bool, StorageError> {
        let d = tier_gate::evaluate(tier);
        let verdict = if d.allow {
            AuditDecision::Allow
        } else {
            AuditDecision::Deny
        };
        self.ledger.append(NewAuditEntry::new(
            candidate_id,
            tier,
            verdict,
            format!("evolve:{phase}: {reason} ({})", d.reason),
            now_micros(),
            payload,
        ))?;
        Ok(d.allow)
    }
}

/// Run one evolution pass under `prereg`. Nothing is promoted unless the
/// gate says so and the spec is committed in the store.
pub fn evolve_once(
    ctx: &EvolveContext<'_>,
    prereg: &PreRegistration,
    proposer: &mut dyn Proposer,
    evaluator: &mut dyn Evaluator,
) -> Result<EvolveOutcome, EvolveError> {
    let cid = prereg.candidate_id.as_str();
    let digest = prereg.digest();

    // 1. Pre-register: commit the spec before anything runs.
    ctx.store.commit_prereg(prereg)?;
    ctx.step(
        cid,
        ActionTier::Draft,
        "preregister",
        "spec committed",
        json!({ "digest": digest }),
    )?;

    // 2. Propose.
    let current = ctx.store.artifacts()?;
    let candidate = proposer.propose(&ctx.splits.proposer_view(), &current);
    let touched: Vec<String> = candidate.edits.iter().map(|e| e.path.clone()).collect();
    let bytes: usize = candidate
        .edits
        .iter()
        .map(|e| changed_bytes(current.get(&e.path).map_or("", String::as_str), &e.content))
        .sum();
    ctx.step(
        cid,
        ActionTier::Draft,
        "propose",
        "candidate drafted",
        json!({ "paths": touched, "bytes": bytes }),
    )?;

    // 3. Static checks before spending any evaluation: protected paths and leaks.
    let mut leaks = Vec::new();
    for e in &candidate.edits {
        leaks.extend(
            ctx.splits
                .scan_for_leaks(&format!("candidate-edit:{}", e.path), &e.content),
        );
        leaks.extend(ctx.splits.scan_for_leaks("candidate-path", &e.path));
    }
    let hits_protected = touched
        .iter()
        .any(|p| gate::touches_protected(p, &prereg.protected_paths));
    if hits_protected {
        // Touching the gate, the evaluators or the holdout is irreversible tier: denied.
        ctx.step(
            cid,
            ActionTier::ExecuteIrreversible,
            "protected-path",
            "candidate touches a protected path",
            json!({ "paths": touched }),
        )?;
    }
    if hits_protected || !leaks.is_empty() {
        let evidence = Evidence {
            prereg_digest: digest,
            task_ids: vec![],
            candidate: empty_arm(cid, prereg),
            incumbent: empty_arm(&prereg.incumbent_id, prereg),
            validation_looks: 0,
            edit: EditSummary {
                touched_paths: touched,
                changed_bytes: bytes,
            },
            leaks,
            judge: None,
        };
        let result = gate::evaluate(prereg, &evidence);
        debug_assert_eq!(result.verdict, Verdict::Reject);
        ctx.step(
            cid,
            ActionTier::Propose,
            "gate",
            &result.reasons.join("; "),
            json!({ "result": result }),
        )?;
        return Ok(EvolveOutcome {
            result,
            promoted_commit: None,
            stopped_early: true,
        });
    }

    // 4. Evaluate both arms on the sealed holdout, same seeds, incumbent re-run fresh.
    let holdout = ctx.splits.holdout();
    let mut cand_artifacts = current.clone();
    for e in &candidate.edits {
        cand_artifacts.insert(e.path.clone(), e.content.clone());
    }
    ctx.step(
        cid,
        ActionTier::ExecuteReversible,
        "evaluate",
        "running both arms",
        json!({ "seeds": prereg.seeds }),
    )?;
    let mut cand_scores = Vec::new();
    let mut inc_scores = Vec::new();
    for &seed in &prereg.seeds {
        inc_scores.push(evaluator.run(&prereg.incumbent_id, &current, holdout, seed));
        cand_scores.push(evaluator.run(cid, &cand_artifacts, holdout, seed));
    }
    let arm = |id: &str, scores| ArmScores {
        id: id.into(),
        model: prereg.base_model.clone(),
        seeds: prereg.seeds.clone(),
        holdout_draw: ctx.splits.holdout_draw(),
        scores,
    };
    let evidence = Evidence {
        prereg_digest: digest,
        task_ids: holdout.to_vec(),
        candidate: arm(cid, cand_scores),
        incumbent: arm(&prereg.incumbent_id, inc_scores),
        validation_looks: 0,
        edit: EditSummary {
            touched_paths: touched,
            changed_bytes: bytes,
        },
        leaks,
        judge: None,
    };

    // 5. Gate. 6. Promote only on PROMOTE, at PROPOSE tier with the gate result attached.
    let result = gate::evaluate(prereg, &evidence);
    let allowed = ctx.step(
        cid,
        ActionTier::Propose,
        "gate",
        &format!("{:?}: {}", result.verdict, result.reasons.join("; ")),
        json!({ "result": result }),
    )?;
    let promoted_commit = if result.verdict == Verdict::Promote && allowed {
        let sha = ctx
            .store
            .promote(prereg, &candidate.edits, &format!("evolve: promote {cid}"))?;
        ctx.step(
            cid,
            ActionTier::Propose,
            "promote",
            "artifact committed",
            json!({ "commit": sha, "undo": format!("git revert {sha}") }),
        )?;
        Some(sha)
    } else {
        None
    };
    Ok(EvolveOutcome {
        result,
        promoted_commit,
        stopped_early: false,
    })
}

fn empty_arm(id: &str, p: &PreRegistration) -> ArmScores {
    ArmScores {
        id: id.into(),
        model: p.base_model.clone(),
        seeds: p.seeds.clone(),
        holdout_draw: String::new(),
        scores: vec![],
    }
}
