# Agent on the Fly: spec

Status: draft, December 2026. Replaces the four-pillar PRD (now in [`archive/`](./archive)).

## 1. Goal

AOTF is a multi-agent SDLC companion whose agents improve their own text-space artifacts (skills, prompts, tool descriptions) from their own runs, with improvement that is measured, gated and reversible.

**The one claim to defend:** a self-edit is promoted only if it beats the incumbent on a holdout the editor never saw, under a gate fixed before the run.

Why: earlier local work found that teacher-vs-self skill editing on τ-bench did not replicate and the evolved skills overfit, while pre-registered gates held up. A survey of 261 sources (October 2026) found no headline self-evolving method independently replicated, and independent audits find most self-improving-agent papers fail basic validity controls. The gate is the product, not a side feature.

## 2. The loop

1. **Run** the agent with its artifacts pinned to a git version.
2. **Trace** every run (inputs, tool calls, outcome, cost) to an append-only ledger.
3. **Propose** a bounded edit (add, delete, replace) as a diff. One lineage and a strong model first; no population or archive search until the gate shows the single lineage plateaus on the holdout. The editor is self or a stronger teacher, a switch and not a fork.
4. **Evaluate** candidate and a fresh re-run of the incumbent on three disjoint splits: *evolve* (the proposer reads traces), *validation* (accept or reject only, looks counted and capped), *sealed holdout* (unreachable by the proposer, its tools and its logs).
5. **Gate** by a rule pre-registered before the run.
6. **Promote or roll back.** Promotion is a git commit, rollback is a revert.

Out of scope until the gate is proven: self-modification of code or weights.

## 3. The gate

A pre-registration fixes, before any run: candidate and incumbent ids, base model, metric, minimum effect, noise margin, alpha (0.05, 0.025 or 0.01), runs per arm, minimum holdout size, validation-look cap, edit-size cap, protected paths and seeds. It is sealed by a SHA-256 digest and committed to git; the gate rejects evidence carrying a different digest, and the store refuses to promote without it.

The gate (`aotf_evolve::gate::evaluate`) is a pure function:

- **Reject outright** on: digest mismatch, wrong ids, different model, seeds not the registered ones, different holdout draws, any protected path touched (evaluators, graders, tests, logs, splits, the spec itself, including traversal and case tricks), an oversize edit, any holdout leak, too many validation looks, too few runs or tasks, non-finite scores.
- **Otherwise** compare per-task means across runs, paired. **Promote** only if the lower confidence bound of the mean difference reaches `min_effect + noise_floor`.
- **Needs human** if the holdout is too small to resolve the minimum effect, instead of guessing.
- An LLM judge opinion is recorded but never changes the verdict. Executable verifiers gate.

## 4. Safety rail: ActionTier

| Step | Tier |
|---|---|
| Pre-register, write candidate | `DRAFT` |
| Run candidate and incumbent | `EXECUTE_REVERSIBLE` |
| Promote (gate result attached) | `PROPOSE` |
| Touch the gate, an evaluator or the holdout | `EXECUTE_IRREVERSIBLE`, denied by default |

Every step writes an audit row with its tier, decision, reason and, for promotion, the undo command.

## 5. Architecture

**Rust core (trust surface, small and boring):** `aotf-evolve` (pre-registration, splits and leak scan, gate, artifact store, loop), `aotf-gatekeeper` (tier policy), `aotf-storage` (append-only SQLite ledger), `aotf-core-types`, `aotfd`, `aotf-cli`, plus `aotf-diagnose` and the fix engine.

**Python scripts, on demand:** editors, eval adapters (τ-bench, SDLC labels from git and CI history), analysis. They return a candidate or a score. They never write the ledger or promote.

The thing being evolved cannot be trusted to grade or promote itself, so the judge lives in Rust and the experiments live in Python.

## 6. SDLC stages

The first stage to evolve is **fix**: the existing five-gate fix engine already has an exact verifier (`cargo build && cargo test`) and a reversible apply path. Pre-push risk scoring comes later, after outcome labels are mined from git and CI history and their noise is measured; today `aotf diagnose --pre-push` is only a path-to-tier classifier. Review, QA and agent ops follow.

## 7. Milestones

- **M0** Archive old docs, new README and spec. *Done.*
- **M1** Ledger, artifact store and tier gate on a toy task. *Done* (`aotf-evolve`).
- **M2** Sealed-holdout split manager and pre-registered gate, with the E1 false-promotion tests. *Done.*
- **M3** τ-bench adapter, teacher-vs-self switch, baseline ladder (no-skill, one-shot rewrite, trajectory retrieval, in-context learning, majority vote), first full evolve run. Spends model budget.
- **M4** Reproduce the τ-bench overfit on purpose and show the gate rejects it.
- **M5** Fix-stage loop on this repository's own history: one promotion and one rejection in the ledger.

## 8. Known gaps

- The loop has no validation-look accounting yet (the proposer interface has no validation query), so the cap is enforced but always sees zero.
- Confidence bounds use a normal approximation, adequate for the holdout sizes the gate requires (100 tasks or more) and checked by the calibration test; revisit if smaller holdouts are allowed.
- Whether any acceptance gate survives repeated reuse of the same set is unknown. The loop reuses one sealed holdout across candidates, so selecting among many candidates can still overfit it. Rotate or refresh the holdout, and count how many candidates have faced it.
- No CLI yet for `aotf evolve` and `aotf gate`.
