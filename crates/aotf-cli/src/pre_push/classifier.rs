// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Path-to-tier classifier for the pre-push hook.
//!
//! Pure function: takes a repo-relative path plus an optional list of
//! user-supplied "prod" substrings, returns the FR-105 [`ActionTier`].
//!
//! Default rules (highest tier wins on ambiguity):
//!
//! - `migrations/*.sql`, anything under a `migrations/` directory → `ExecuteIrreversible`
//! - any prod-pattern matches the path → `ExecuteIrreversible`
//! - `*.rs`, `*.py`, `*.ts`, `*.tsx`, `*.go`, `*.js`, `*.jsx`, `*.java`, `*.rb`, `*.c`, `*.cc`, `*.cpp`, `*.h`, `*.hpp` → `ExecuteReversible`
//! - `*.md`, `tests/`, `*_test.*`, `*.test.*` → `Draft`
//! - everything else → `Draft`

use std::path::Path;

use aotf_core_types::ActionTier;

/// Source-code file extensions. Hits → `ExecuteReversible` (code change,
/// rollbackable via git revert).
const SOURCE_EXTS: &[&str] = &[
    "rs", "py", "ts", "tsx", "go", "js", "jsx", "java", "rb", "c", "cc", "cpp", "h", "hpp",
];

/// Built-in path substrings that always classify as IRREVERSIBLE
/// regardless of caller-supplied prod patterns.
const IRREVERSIBLE_DIRS: &[&str] = &["migrations/", "/migrations/"];

/// Doc/test extensions and directories. Hits → `Draft` (advisory only).
const DRAFT_EXTS: &[&str] = &["md", "rst", "txt"];
const DRAFT_DIR_HINTS: &[&str] = &["tests/", "test/", "/tests/", "/test/"];

/// Classify a staged path by FR-105 action tier.
///
/// `prod_patterns` are case-sensitive substrings; any match lifts the
/// tier to `ExecuteIrreversible` (e.g. `["prod/", "production/"]`).
pub fn classify(path: &Path, prod_patterns: &[&str]) -> ActionTier {
    let s = path.to_string_lossy();
    let lower = s.to_lowercase();

    // Highest tier first — once we hit IRREVERSIBLE, no lower rule overrides.
    if IRREVERSIBLE_DIRS.iter().any(|d| lower.contains(d)) {
        return ActionTier::ExecuteIrreversible;
    }
    if prod_patterns.iter().any(|p| s.contains(p)) {
        return ActionTier::ExecuteIrreversible;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase);

    // Tests / docs → Draft. Check before SOURCE_EXTS so `foo_test.rs`
    // doesn't get coded as ExecuteReversible.
    if let Some(e) = ext.as_deref()
        && DRAFT_EXTS.contains(&e)
    {
        return ActionTier::Draft;
    }
    if DRAFT_DIR_HINTS.iter().any(|d| lower.contains(d)) {
        return ActionTier::Draft;
    }
    if lower.contains("_test.") || lower.contains(".test.") {
        return ActionTier::Draft;
    }

    if let Some(e) = ext.as_deref()
        && SOURCE_EXTS.contains(&e)
    {
        return ActionTier::ExecuteReversible;
    }

    // Default: unknown file types are advisory only.
    ActionTier::Draft
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(path: &str) -> ActionTier {
        classify(Path::new(path), &[])
    }

    #[test]
    fn migration_sql_is_irreversible() {
        assert_eq!(
            t("migrations/0099_add_column.sql"),
            ActionTier::ExecuteIrreversible
        );
        assert_eq!(
            t("db/migrations/0010_seed.sql"),
            ActionTier::ExecuteIrreversible
        );
    }

    #[test]
    fn prod_pattern_lifts_to_irreversible() {
        let p = Path::new("config/prod/app.yaml");
        assert_eq!(classify(p, &["prod/"]), ActionTier::ExecuteIrreversible);
    }

    #[test]
    fn source_code_is_reversible() {
        assert_eq!(t("src/foo.rs"), ActionTier::ExecuteReversible);
        assert_eq!(t("app/handler.py"), ActionTier::ExecuteReversible);
        assert_eq!(t("ui/Button.tsx"), ActionTier::ExecuteReversible);
    }

    #[test]
    fn docs_are_draft() {
        assert_eq!(t("README.md"), ActionTier::Draft);
        assert_eq!(t("docs/architecture.rst"), ActionTier::Draft);
    }

    #[test]
    fn tests_are_draft_even_with_source_ext() {
        assert_eq!(t("tests/foo.rs"), ActionTier::Draft);
        assert_eq!(t("src/handler_test.go"), ActionTier::Draft);
        assert_eq!(t("packages/x/foo.test.ts"), ActionTier::Draft);
    }

    #[test]
    fn unknown_extension_defaults_to_draft() {
        assert_eq!(t("LICENSE"), ActionTier::Draft);
        assert_eq!(t("data/sample.csv"), ActionTier::Draft);
    }

    #[test]
    fn migrations_win_over_prod_pattern() {
        // If both rules fire, IRREVERSIBLE still wins — the order of
        // checks ensures both produce the same tier.
        let p = Path::new("prod/migrations/0099.sql");
        assert_eq!(classify(p, &["prod/"]), ActionTier::ExecuteIrreversible);
    }
}
