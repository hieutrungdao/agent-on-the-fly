// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! FR-105 AC.5 completeness — methods side.
//!
//! `methods::ALL` is the canonical list of v1 JSON-RPC method names. The
//! gatekeeper's `tier_map::classify` walks `ALL` and asserts every entry has
//! a tier; that already lives in `crates/aotf-gatekeeper/src/tier_map.rs`.
//!
//! The remaining drift to defend against: someone adds
//!     pub const NEW_THING: &str = "new.thing";
//! to methods.rs but forgets to extend `ALL`. The tier_map test wouldn't
//! catch that — `NEW_THING` simply isn't iterated.
//!
//! This test scans the methods.rs source itself and asserts every
//! `pub const X: &str = "...";` value appears in `methods::ALL`.

use aotf_ipc_protocol::methods;

const METHODS_SRC: &str = include_str!("../src/methods.rs");

/// Extract every `"..."` value declared via a single-line
/// `pub const NAME: &str = "VALUE";`. Multi-line declarations are out of
/// scope; if you add one, also add a single-line const that delegates to it
/// or update this test.
fn extract_pub_const_str_values(src: &str) -> Vec<String> {
    let mut values = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("pub const ") {
            continue;
        }
        // Filter to `: &str` consts only; skips `: &[&str]` slice consts
        // such as ALL itself.
        if !trimmed.contains(": &str") {
            continue;
        }
        let Some(eq_idx) = trimmed.find("= \"") else {
            continue;
        };
        let after_eq = &trimmed[eq_idx + 3..];
        if let Some(end_quote) = after_eq.find('"') {
            values.push(after_eq[..end_quote].to_string());
        }
    }
    values
}

#[test]
fn scanner_finds_at_least_one_method() {
    // Sanity: if the regex/scan logic breaks (e.g., file rename, format change)
    // the rest of this test would silently pass. Catch that explicitly.
    let values = extract_pub_const_str_values(METHODS_SRC);
    assert!(
        !values.is_empty(),
        "scanner extracted zero method values from methods.rs — \
         the parsing logic is broken; please update this test"
    );
}

#[test]
fn every_pub_const_str_appears_in_all() {
    let declared = extract_pub_const_str_values(METHODS_SRC);
    for value in &declared {
        assert!(
            methods::ALL.contains(&value.as_str()),
            "method {value:?} is declared as a pub const but is missing from \
             methods::ALL — extend the ALL slice when adding a new method"
        );
    }
}

#[test]
fn methods_all_has_no_extras() {
    // Reverse direction: anything in `ALL` must correspond to a declared
    // pub const &str. Otherwise someone added a string literal to ALL
    // without backing it with a typed constant — callers can't reach it
    // by name.
    let declared = extract_pub_const_str_values(METHODS_SRC);
    for entry in methods::ALL {
        assert!(
            declared.iter().any(|v| v == entry),
            "methods::ALL contains {entry:?} but no `pub const X: &str = {entry:?};` \
             declaration was found in methods.rs"
        );
    }
}

#[test]
fn declared_count_matches_all_count() {
    // Catches the case where someone adds a new const AND removes a different
    // one from ALL, leaving the per-element checks above silently happy.
    let declared = extract_pub_const_str_values(METHODS_SRC);
    assert_eq!(
        declared.len(),
        methods::ALL.len(),
        "methods.rs declares {} pub `&str` consts but methods::ALL has {} entries",
        declared.len(),
        methods::ALL.len(),
    );
}
