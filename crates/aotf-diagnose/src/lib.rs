// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf-diagnose` — AI diagnosis subprocess wrapper.
//!
//! Walking-skeleton scaffold. Phase 1 of MVP-PROGRESS.md fills in:
//!
//! - task 1.2: `trait BackendDriver` (async `diagnose(&Finding) -> DiagnosisOutput`)
//! - task 1.3: `struct DiagnosisOutput` + serde round-trip test
//! - task 1.4: `MockDriver` for tests (deterministic by finding hash)
//! - task 1.5: `ClaudeCodeDriver` (subprocess wrapper)
//! - task 1.6: `compute_confidence` (FR-18 formula, AOTF-computed)
//!
//! Until 1.2 lands this file is empty so the workspace stays buildable
//! with the new member registered.
