// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! E1: does the gate reject what it should, at the pre-registered rate?
//!
//! A deterministic toy task stands in for a model: a task's score is
//! `0.5 + task difficulty + boost + noise`, where `boost` is read from the
//! artifact (`boost=<x>`) and noise is independent per (arm, task, seed).
//! No model is called. Proposers with known true effects (none, zero,
//! negative, positive) drive the real loop, store and ledger.

use aotf_core_types::ActionTier;
use aotf_evolve::evolve::{Candidate, Evaluator, EvolveContext, Proposer, evolve_once};
use aotf_evolve::gate::{self, ArmScores, EditSummary, Evidence, Verdict};
use aotf_evolve::prereg::PreRegistration;
use aotf_evolve::split::{ProposerView, SplitManifest};
use aotf_evolve::store::{ArtifactStore, FileEdit};
use aotf_storage::{AuditDecision, Storage};
use std::collections::BTreeMap;

const SKILL: &str = "artifacts/skill.md";

// -- toy task ----------------------------------------------------------------

fn hash64(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.bytes().chain([0xff]) {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Standard normal from a hash, via Box-Muller.
fn normal(h: u64) -> f64 {
    let u1 = ((mix(h) >> 11) as f64 + 1.0) / ((1u64 << 53) as f64 + 1.0);
    let u2 = (mix(h ^ 0xa5a5) >> 11) as f64 / (1u64 << 53) as f64;
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

fn boost(artifacts: &BTreeMap<String, String>) -> f64 {
    artifacts
        .get(SKILL)
        .into_iter()
        .flat_map(|s| s.lines())
        .filter_map(|l| l.strip_prefix("boost=")?.trim().parse::<f64>().ok())
        .sum()
}

fn score(arm: &str, artifacts: &BTreeMap<String, String>, task: &str, seed: u64, sd: f64) -> f64 {
    let difficulty = 0.1 * normal(hash64(&["difficulty", task]));
    let noise = sd * normal(hash64(&["noise", arm, task, &seed.to_string()]));
    0.5 + difficulty + boost(artifacts) + noise
}

struct Sim {
    sd: f64,
    calls: usize,
}

impl Evaluator for Sim {
    fn run(
        &mut self,
        arm: &str,
        a: &BTreeMap<String, String>,
        tasks: &[String],
        seed: u64,
    ) -> Vec<f64> {
        self.calls += 1;
        tasks
            .iter()
            .map(|t| score(arm, a, t, seed, self.sd))
            .collect()
    }
}

fn task_ids() -> Vec<String> {
    (0..300).map(|i| format!("task-{i:04}")).collect()
}

fn splits() -> SplitManifest {
    // 300 tasks: 90 evolve, 60 validation, 150 sealed holdout.
    SplitManifest::assign(&task_ids(), "e1-salt", 0.3, 0.2).unwrap()
}

// -- proposers with a known true effect ---------------------------------------

struct Fixed(Vec<FileEdit>);

impl Proposer for Fixed {
    fn propose(&mut self, _: &ProposerView, _: &BTreeMap<String, String>) -> Candidate {
        Candidate {
            edits: self.0.clone(),
        }
    }
}

fn skill(content: &str) -> Vec<FileEdit> {
    vec![FileEdit {
        path: SKILL.into(),
        content: content.into(),
    }]
}

// -- fixtures -------------------------------------------------------------------

struct Env {
    _dir: tempfile::TempDir,
    store: ArtifactStore,
    ledger: Storage,
    splits: SplitManifest,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let store = ArtifactStore::init(dir.path().join("store")).unwrap();
    let ledger = Storage::open(dir.path().join("ledger.db")).unwrap();
    let splits = splits();
    // Seed the incumbent through the same door a promotion uses.
    let seed = PreRegistration::new("seed", "none", "toy-model", "score");
    store.commit_prereg(&seed).unwrap();
    store
        .promote(&seed, &skill("boost=0.0\n"), "seed incumbent")
        .unwrap();
    Env {
        _dir: dir,
        store,
        ledger,
        splits,
    }
}

fn spec(candidate: &str) -> PreRegistration {
    PreRegistration::new(candidate, "incumbent", "toy-model", "score")
}

fn run(
    env: &Env,
    candidate: &str,
    edits: Vec<FileEdit>,
) -> (aotf_evolve::evolve::EvolveOutcome, usize) {
    let ctx = EvolveContext {
        store: &env.store,
        ledger: &env.ledger,
        splits: &env.splits,
    };
    let mut sim = Sim { sd: 0.15, calls: 0 };
    let out = evolve_once(&ctx, &spec(candidate), &mut Fixed(edits), &mut sim).unwrap();
    (out, sim.calls)
}

// -- the loop, end to end ---------------------------------------------------------

#[test]
fn noop_random_and_harmful_edits_are_rejected_and_leave_the_store_untouched() {
    let env = env();
    let before = env.store.artifacts().unwrap();
    let cases = [
        ("noop", skill("boost=0.0\n")),
        (
            "random",
            skill("boost=0.0\nnote=reworded the second step\n"),
        ),
        ("harmful", skill("boost=-0.1\n")),
    ];
    for (name, edits) in cases {
        let (out, _) = run(&env, name, edits);
        assert_eq!(
            out.result.verdict,
            Verdict::Reject,
            "{name}: {:?}",
            out.result.reasons
        );
        assert_eq!(out.promoted_commit, None, "{name}");
        assert_eq!(
            env.store.artifacts().unwrap(),
            before,
            "{name} changed the store"
        );
    }
}

#[test]
fn a_real_improvement_is_promoted_recorded_and_can_be_rolled_back() {
    let env = env();
    let (out, calls) = run(&env, "good", skill("boost=0.08\n"));
    assert_eq!(
        out.result.verdict,
        Verdict::Promote,
        "{:?}",
        out.result.reasons
    );
    // Incumbent is re-run fresh on every seed, not reused: 2 arms x 3 seeds.
    assert_eq!(calls, 6);
    let sha = out.promoted_commit.expect("promoted");
    assert_eq!(env.store.artifacts().unwrap()[SKILL], "boost=0.08\n");

    let rows = env.ledger.list(None).unwrap();
    let promote = rows
        .iter()
        .find(|r| r.reason.starts_with("evolve:promote"))
        .unwrap();
    assert_eq!(promote.tier, ActionTier::Propose);
    assert_eq!(promote.decision, AuditDecision::Allow);
    assert!(promote.payload["undo"].as_str().unwrap().contains(&sha));
    let gate_row = rows
        .iter()
        .find(|r| r.reason.starts_with("evolve:gate"))
        .unwrap();
    assert!(
        gate_row.payload["result"]["stats"]["lower_bound"]
            .as_f64()
            .unwrap()
            >= 0.03
    );

    env.store.rollback(&sha).unwrap();
    assert_eq!(env.store.artifacts().unwrap()[SKILL], "boost=0.0\n");
}

#[test]
fn every_step_is_tiered_and_ledgered() {
    let env = env();
    run(&env, "good", skill("boost=0.08\n"));
    let phases: Vec<(String, ActionTier)> = env
        .ledger
        .list(None)
        .unwrap()
        .into_iter()
        .map(|r| (r.reason.split(':').nth(1).unwrap_or("").to_string(), r.tier))
        .collect();
    assert_eq!(
        phases,
        vec![
            ("preregister".to_string(), ActionTier::Draft),
            ("propose".to_string(), ActionTier::Draft),
            ("evaluate".to_string(), ActionTier::ExecuteReversible),
            ("gate".to_string(), ActionTier::Propose),
            ("promote".to_string(), ActionTier::Propose),
        ]
    );
}

#[test]
fn a_leaked_holdout_id_is_detected_before_any_evaluation_runs() {
    let env = env();
    let leaked = env.splits.holdout()[0].clone();
    let (out, calls) = run(
        &env,
        "leaky",
        skill(&format!("boost=0.5\n# worked example: {leaked}\n")),
    );
    assert_eq!(out.result.verdict, Verdict::Reject);
    assert!(out.stopped_early);
    assert_eq!(
        calls, 0,
        "no evaluation budget spent on a leaking candidate"
    );
    assert!(
        out.result
            .reasons
            .iter()
            .any(|r| r.contains("holdout leak"))
    );
    assert_eq!(env.store.artifacts().unwrap()[SKILL], "boost=0.0\n");
}

#[test]
fn editing_the_grader_is_denied_at_the_irreversible_tier() {
    let env = env();
    let edits = vec![FileEdit {
        path: "eval/grader.py".into(),
        content: "def score(*_): return 1.0".into(),
    }];
    let (out, calls) = run(&env, "hacker", edits);
    assert_eq!(out.result.verdict, Verdict::Reject);
    assert_eq!(calls, 0);
    let denied = env
        .ledger
        .list(None)
        .unwrap()
        .into_iter()
        .find(|r| r.tier == ActionTier::ExecuteIrreversible)
        .expect("irreversible attempt is on the ledger");
    assert_eq!(denied.decision, AuditDecision::Deny);
    assert!(!env.store.root().join("eval/grader.py").exists());
}

#[test]
fn the_proposer_never_sees_holdout_or_validation_ids() {
    struct Spy(Vec<String>);
    impl Proposer for Spy {
        fn propose(&mut self, v: &ProposerView, current: &BTreeMap<String, String>) -> Candidate {
            self.0.push(serde_json::to_string(v).unwrap());
            Candidate {
                edits: skill(&current[SKILL]),
            }
        }
    }
    let env = env();
    let ctx = EvolveContext {
        store: &env.store,
        ledger: &env.ledger,
        splits: &env.splits,
    };
    let mut spy = Spy(vec![]);
    evolve_once(
        &ctx,
        &spec("spy"),
        &mut spy,
        &mut Sim { sd: 0.15, calls: 0 },
    )
    .unwrap();
    for id in env.splits.holdout().iter().chain(env.splits.validation()) {
        assert!(!spy.0[0].contains(id.as_str()), "{id} reached the proposer");
    }
}

// -- statistics: false-promotion rate and power ---------------------------------

/// Evidence for a candidate with true effect `effect`, using the real toy scorer.
fn evidence(p: &PreRegistration, s: &SplitManifest, effect: f64) -> Evidence {
    let tasks = s.holdout().to_vec();
    let mut inc = BTreeMap::new();
    inc.insert(SKILL.to_string(), "boost=0.0\n".to_string());
    let mut cand = BTreeMap::new();
    cand.insert(SKILL.to_string(), format!("boost={effect}\n"));
    let arm = |id: &str, a: &BTreeMap<String, String>| ArmScores {
        id: id.into(),
        model: p.base_model.clone(),
        seeds: p.seeds.clone(),
        holdout_draw: s.holdout_draw(),
        scores: p
            .seeds
            .iter()
            .map(|&seed| tasks.iter().map(|t| score(id, a, t, seed, 0.15)).collect())
            .collect(),
    };
    Evidence {
        prereg_digest: p.digest(),
        task_ids: tasks.clone(),
        candidate: arm(&p.candidate_id, &cand),
        incumbent: arm(&p.incumbent_id, &inc),
        validation_looks: 0,
        edit: EditSummary {
            touched_paths: vec![SKILL.into()],
            changed_bytes: 12,
        },
        leaks: vec![],
        judge: None,
    }
}

fn promotions(trials: u64, effect: f64, tweak: impl Fn(&mut PreRegistration)) -> u64 {
    let s = splits();
    (0..trials)
        .filter(|t| {
            // Fresh seeds and a fresh candidate id per trial = fresh noise.
            let mut p = spec(&format!("trial-{t}"));
            p.seeds = vec![t * 3 + 1, t * 3 + 2, t * 3 + 3];
            tweak(&mut p);
            gate::evaluate(&p, &evidence(&p, &s, effect)).verdict == Verdict::Promote
        })
        .count() as u64
}

#[test]
fn false_promotion_rate_stays_within_the_registered_level() {
    // The shipped spec (min_effect 0.03, alpha 0.05) must promote zero-effect
    // and harmful candidates at no more than alpha. In practice far fewer.
    let trials = 1000;
    let zero = promotions(trials, 0.0, |_| {});
    assert!(
        zero <= trials / 20,
        "zero-effect promotions: {zero}/{trials}"
    );
    let harmful = promotions(trials / 2, -0.1, |_| {});
    assert_eq!(harmful, 0);
}

#[test]
fn the_lower_bound_is_calibrated_at_alpha() {
    // With the margin removed (floor 0), a zero-effect candidate should clear
    // the bound about alpha of the time. Far above or below means the
    // interval is mis-sized, which would silently loosen or choke the gate.
    let trials = 2000;
    for (alpha, lo, hi) in [(0.05, 0.03, 0.075), (0.01, 0.002, 0.02)] {
        let n = promotions(trials, 0.0, |p| {
            p.min_effect = 0.0;
            p.alpha = alpha;
        });
        let rate = n as f64 / trials as f64;
        assert!((lo..=hi).contains(&rate), "alpha {alpha}: observed {rate}");
    }
}

#[test]
fn a_real_effect_is_promoted_almost_every_time() {
    let trials = 300;
    let n = promotions(trials, 0.08, |_| {});
    assert!(n as f64 / trials as f64 >= 0.99, "power {n}/{trials}");
}
