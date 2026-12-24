// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! The trust core of AOTF's self-evolution loop.
//!
//! The agent being evolved must not be able to grade or promote itself, so
//! everything that decides promotion lives here, in Rust, outside the
//! evolved agent's reach:
//!
//! - [`prereg`] — the pre-registered gate spec, sealed by digest before a run.
//! - [`split`] — evolve / validation / sealed-holdout splits and leak scanning.
//! - [`gate`] — the pure promote / reject / needs-human decision.
//! - [`store`] — the git-backed artifact store (promotion is a commit,
//!   rollback is a revert).
//! - [`evolve`] — one pass of the loop, recording every step in the audit
//!   ledger under an [`aotf_core_types::ActionTier`].
//!
//! Experiments (editors, eval adapters) live outside this crate and only
//! return candidates or scores through the [`evolve::Proposer`] and
//! [`evolve::Evaluator`] traits.

pub mod evolve;
pub mod gate;
pub mod prereg;
pub mod split;
pub mod store;

use sha2::{Digest, Sha256};

/// Lowercase hex SHA-256 of the concatenation of `parts`, each prefixed with
/// its length so that `["ab", "c"]` and `["a", "bc"]` hash differently.
pub(crate) fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
