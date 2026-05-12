// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Pre-push risk assessment helpers (FR-14, partial).
//!
//! This module is consumed by `aotf diagnose --pre-push` which the git
//! `pre-push` hook calls. It classifies each staged file by the FR-105
//! action tier and lets the caller decide whether to block the push.
//!
//! Full FR-14 — Telegram bidirectional approval + FR-106 consent-token
//! unblock for IRREVERSIBLE — lands in Slice A. This slice only ships
//! the deny-by-default-for-IRREVERSIBLE half.

pub mod classifier;
