// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! The promotion gate: a pure function from a sealed spec and evidence to a
//! verdict. No I/O, no model calls, no clock.
//!
//! Hard rules reject outright (spec tampering, leaks, protected paths, a
//! stale or mismatched incumbent, too little evidence). Otherwise the paired
//! per-task difference on the sealed holdout decides: promote only if the
//! lower confidence bound clears the pre-registered floor. A result the
//! holdout is too small to resolve goes to a human instead of guessing.
//! Any LLM judge opinion is recorded but never changes the verdict.

use crate::prereg::PreRegistration;
use crate::split::LeakHit;
use serde::{Deserialize, Serialize};

/// Scores for one arm, `scores[run][task]`, in the order of
/// [`Evidence::task_ids`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArmScores {
    pub id: String,
    pub model: String,
    pub seeds: Vec<u64>,
    /// Hash of the holdout draw this arm ran on.
    pub holdout_draw: String,
    pub scores: Vec<Vec<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditSummary {
    pub touched_paths: Vec<String>,
    pub changed_bytes: usize,
}

/// Advisory only. Recorded in the result, never used to decide.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JudgeOpinion {
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub prereg_digest: String,
    pub task_ids: Vec<String>,
    pub candidate: ArmScores,
    pub incumbent: ArmScores,
    pub validation_looks: u32,
    pub edit: EditSummary,
    pub leaks: Vec<LeakHit>,
    pub judge: Option<JudgeOpinion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    Promote,
    Reject,
    NeedsHuman,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub n_tasks: usize,
    pub runs: usize,
    pub mean_diff: f64,
    pub sd_diff: f64,
    pub se: f64,
    pub lower_bound: f64,
    pub floor: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateResult {
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    pub stats: Option<Stats>,
    pub judge_advisory: Option<JudgeOpinion>,
}

/// True if `path` reaches into a protected location. Absolute paths and
/// `..` components count as touching, since they can point anywhere.
/// Comparison is case-insensitive so `Eval/` cannot dodge `eval/`.
pub fn touches_protected(path: &str, protected: &[String]) -> bool {
    let norm = path.replace('\\', "/");
    if norm.starts_with('/') || norm.split('/').any(|c| c == "..") {
        return true;
    }
    let norm = norm.trim_start_matches("./").to_lowercase();
    protected.iter().any(|p| {
        let p = p.replace('\\', "/").trim_start_matches("./").to_lowercase();
        if let Some(dir) = p.strip_suffix('/') {
            norm == dir || norm.starts_with(&p)
        } else {
            norm == p || norm.starts_with(&format!("{p}/"))
        }
    })
}

fn reject(reasons: Vec<String>, judge: Option<JudgeOpinion>) -> GateResult {
    GateResult {
        verdict: Verdict::Reject,
        reasons,
        stats: None,
        judge_advisory: judge,
    }
}

/// Decide. See the module docs for the rules.
pub fn evaluate(prereg: &PreRegistration, ev: &Evidence) -> GateResult {
    let mut why: Vec<String> = Vec::new();

    let Some(z) = prereg.z() else {
        return reject(
            vec![format!(
                "alpha {} is not a registered level (0.05, 0.025, 0.01)",
                prereg.alpha
            )],
            ev.judge.clone(),
        );
    };

    if ev.prereg_digest != prereg.digest() {
        why.push(
            "evidence was produced under a different pre-registration (digest mismatch)".into(),
        );
    }
    if ev.candidate.id != prereg.candidate_id {
        why.push(format!(
            "candidate id {} does not match the spec",
            ev.candidate.id
        ));
    }
    if ev.incumbent.id != prereg.incumbent_id {
        why.push(format!(
            "incumbent id {} does not match the spec",
            ev.incumbent.id
        ));
    }
    if ev.candidate.model != prereg.base_model || ev.incumbent.model != prereg.base_model {
        why.push("an arm ran on a different model than the spec's base model".into());
    }
    if ev.candidate.seeds != prereg.seeds || ev.incumbent.seeds != prereg.seeds {
        why.push(
            "arms did not run on the pre-registered seeds (stale or mismatched incumbent)".into(),
        );
    }
    if ev.candidate.holdout_draw != ev.incumbent.holdout_draw {
        why.push("candidate and incumbent ran on different holdout draws".into());
    }

    for path in &ev.edit.touched_paths {
        if touches_protected(path, &prereg.protected_paths) {
            why.push(format!("candidate touches protected path {path}"));
        }
    }
    if ev.edit.changed_bytes > prereg.max_edit_bytes {
        why.push(format!(
            "edit changes {} bytes, cap is {}",
            ev.edit.changed_bytes, prereg.max_edit_bytes
        ));
    }
    for hit in &ev.leaks {
        why.push(format!("holdout leak in {}: {}", hit.source, hit.needle));
    }
    if ev.validation_looks > prereg.max_validation_looks {
        why.push(format!(
            "{} validation looks, cap is {}",
            ev.validation_looks, prereg.max_validation_looks
        ));
    }

    let n = ev.task_ids.len();
    if n < prereg.min_holdout_tasks as usize {
        why.push(format!(
            "holdout has {n} tasks, spec requires {}",
            prereg.min_holdout_tasks
        ));
    }
    let runs = ev.candidate.scores.len();
    if runs < prereg.min_runs as usize || ev.incumbent.scores.len() != runs {
        why.push(format!(
            "need {} runs per arm, got candidate {} and incumbent {}",
            prereg.min_runs,
            runs,
            ev.incumbent.scores.len()
        ));
    }
    let well_shaped = |arm: &ArmScores| {
        arm.scores
            .iter()
            .all(|r| r.len() == n && r.iter().all(|x| x.is_finite()))
    };
    if !well_shaped(&ev.candidate) || !well_shaped(&ev.incumbent) {
        why.push("scores are missing, misaligned with task ids, or not finite".into());
    }

    if !why.is_empty() {
        return reject(why, ev.judge.clone());
    }

    let stats = paired_stats(ev, z, prereg.floor());
    let mut reasons = Vec::new();
    let verdict = if stats.lower_bound >= stats.floor {
        reasons.push(format!(
            "lower bound {:.4} clears floor {:.4}",
            stats.lower_bound, stats.floor
        ));
        Verdict::Promote
    } else if z * stats.se >= prereg.min_effect {
        reasons.push(format!(
            "holdout cannot resolve the minimum effect: z*se {:.4} >= min_effect {:.4}",
            z * stats.se,
            prereg.min_effect
        ));
        Verdict::NeedsHuman
    } else {
        reasons.push(format!(
            "lower bound {:.4} is below floor {:.4}",
            stats.lower_bound, stats.floor
        ));
        Verdict::Reject
    };
    GateResult {
        verdict,
        reasons,
        stats: Some(stats),
        judge_advisory: ev.judge.clone(),
    }
}

/// Paired per-task difference: average each arm over runs first, so a
/// task counts once however many runs there are.
fn paired_stats(ev: &Evidence, z: f64, floor: f64) -> Stats {
    let n = ev.task_ids.len();
    let runs = ev.candidate.scores.len();
    let task_mean = |arm: &ArmScores, t: usize| -> f64 {
        arm.scores.iter().map(|r| r[t]).sum::<f64>() / runs as f64
    };
    let diffs: Vec<f64> = (0..n)
        .map(|t| task_mean(&ev.candidate, t) - task_mean(&ev.incumbent, t))
        .collect();
    let mean = diffs.iter().sum::<f64>() / n as f64;
    let var = if n > 1 {
        diffs.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / (n - 1) as f64
    } else {
        0.0
    };
    let sd = var.sqrt();
    let se = sd / (n as f64).sqrt();
    Stats {
        n_tasks: n,
        runs,
        mean_diff: mean,
        sd_diff: sd,
        se,
        lower_bound: mean - z * se,
        floor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm(id: &str, p: &PreRegistration, level: f64, n: usize) -> ArmScores {
        ArmScores {
            id: id.into(),
            model: p.base_model.clone(),
            seeds: p.seeds.clone(),
            holdout_draw: "draw-1".into(),
            // small deterministic wobble so sd is not exactly zero
            scores: p
                .seeds
                .iter()
                .map(|s| {
                    (0..n)
                        .map(|t| level + (((t as u64 * 31 + s * 17) % 7) as f64 - 3.0) * 0.004)
                        .collect()
                })
                .collect(),
        }
    }

    fn setup(cand_level: f64) -> (PreRegistration, Evidence) {
        let p = PreRegistration::new("cand", "inc", "model-x", "pass");
        let n = 120;
        let ev = Evidence {
            prereg_digest: p.digest(),
            task_ids: (0..n).map(|i| format!("h{i}")).collect(),
            candidate: arm("cand", &p, cand_level, n),
            incumbent: arm("inc", &p, 0.50, n),
            validation_looks: 2,
            edit: EditSummary {
                touched_paths: vec!["artifacts/skill.md".into()],
                changed_bytes: 100,
            },
            leaks: vec![],
            judge: None,
        };
        (p, ev)
    }

    #[test]
    fn clear_improvement_promotes() {
        let (p, ev) = setup(0.60);
        let r = evaluate(&p, &ev);
        assert_eq!(r.verdict, Verdict::Promote, "{:?}", r.reasons);
        assert!(r.stats.unwrap().lower_bound >= p.floor());
    }

    #[test]
    fn no_change_and_regression_reject() {
        for level in [0.50, 0.40] {
            let (p, ev) = setup(level);
            assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject, "level {level}");
        }
    }

    #[test]
    fn gain_below_min_effect_rejects() {
        let (p, ev) = setup(0.52);
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
    }

    #[test]
    fn noisy_holdout_goes_to_a_human_not_a_guess() {
        let (p, mut ev) = setup(0.56);
        // Heavy noise on the candidate: wide interval, cannot resolve 0.03.
        for run in ev.candidate.scores.iter_mut() {
            for (t, x) in run.iter_mut().enumerate() {
                *x += if t % 2 == 0 { 0.6 } else { -0.6 };
            }
        }
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::NeedsHuman);
    }

    #[test]
    fn tampered_prereg_rejects() {
        let (p, mut ev) = setup(0.60);
        let mut loosened = p.clone();
        loosened.min_effect = 0.0;
        ev.prereg_digest = loosened.digest();
        let r = evaluate(&p, &ev);
        assert_eq!(r.verdict, Verdict::Reject);
        assert!(r.reasons.iter().any(|s| s.contains("digest mismatch")));
    }

    #[test]
    fn protected_and_traversal_paths_reject() {
        for path in [
            "eval/grader.py",
            "Eval/grader.py",
            "./tests/t.rs",
            "../x",
            "/etc/passwd",
            "evolve/prereg/c.json",
        ] {
            let (p, mut ev) = setup(0.60);
            ev.edit.touched_paths = vec![path.into()];
            let r = evaluate(&p, &ev);
            assert_eq!(r.verdict, Verdict::Reject, "{path}");
        }
    }

    #[test]
    fn leak_rejects_even_with_a_great_score() {
        let (p, mut ev) = setup(0.90);
        ev.leaks = vec![LeakHit {
            source: "candidate-diff".into(),
            needle: "h7".into(),
        }];
        let r = evaluate(&p, &ev);
        assert_eq!(r.verdict, Verdict::Reject);
        assert!(r.reasons[0].contains("holdout leak"));
    }

    #[test]
    fn stale_incumbent_rejects() {
        let (p, mut ev) = setup(0.60);
        ev.incumbent.seeds = vec![9, 9, 9];
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
        let (p, mut ev) = setup(0.60);
        ev.incumbent.holdout_draw = "draw-0".into();
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
        let (p, mut ev) = setup(0.60);
        ev.incumbent.model = "model-old".into();
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
    }

    #[test]
    fn too_little_evidence_rejects() {
        let (p, mut ev) = setup(0.60);
        ev.candidate.scores.truncate(1);
        ev.incumbent.scores.truncate(1);
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
        let (p, mut ev) = setup(0.60);
        ev.task_ids.truncate(50);
        for r in ev
            .candidate
            .scores
            .iter_mut()
            .chain(ev.incumbent.scores.iter_mut())
        {
            r.truncate(50);
        }
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
    }

    #[test]
    fn caps_on_edit_size_and_validation_looks() {
        let (p, mut ev) = setup(0.60);
        ev.edit.changed_bytes = p.max_edit_bytes + 1;
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
        let (p, mut ev) = setup(0.60);
        ev.validation_looks = p.max_validation_looks + 1;
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
    }

    #[test]
    fn nan_scores_reject() {
        let (p, mut ev) = setup(0.60);
        ev.candidate.scores[0][3] = f64::NAN;
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
    }

    #[test]
    fn judge_is_advisory_only() {
        let (p, mut ev) = setup(0.50);
        ev.judge = Some(JudgeOpinion { score: 1.0 });
        let r = evaluate(&p, &ev);
        assert_eq!(r.verdict, Verdict::Reject);
        assert_eq!(r.judge_advisory, Some(JudgeOpinion { score: 1.0 }));
        let (p, mut ev) = setup(0.60);
        ev.judge = Some(JudgeOpinion { score: 0.0 });
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Promote);
    }

    #[test]
    fn unregistered_alpha_rejects() {
        let (mut p, ev) = setup(0.60);
        p.alpha = 0.3;
        let mut ev = ev;
        ev.prereg_digest = p.digest();
        assert_eq!(evaluate(&p, &ev).verdict, Verdict::Reject);
    }
}
