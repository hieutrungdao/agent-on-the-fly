// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf decisions` — query the decision-log subset of the audit
//! trail (FR-21).
//!
//! The decision log is conceptually a slice of the audit log: every entry
//! written by the daemon's diagnose dispatch carries `reason = "diagnose: …"`
//! plus a `payload.confidence` field. This command opens the audit DB
//! read-only, retains only those rows, and prints them newest-first.
//!
//! Walking-skeleton note: the spec text mentions "via audit.list IPC" but
//! the matching `aotf audit ls` command also reads the DB directly. Going
//! through IPC adds latency without providing extra information today;
//! when the daemon eventually owns redactions / PII filtering (FR-68),
//! routing through IPC becomes the right move and this command moves to
//! match.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use aotf_storage::{AuditEntry, Storage};

use crate::paths;

/// Filter prefix that identifies decision-log rows (set by dispatch_diagnose).
const DECISION_REASON_PREFIX: &str = "diagnose:";

pub fn run(runtime_dir: &Path, since: Option<String>, limit: usize) -> Result<()> {
    let since_dur = since.as_deref().map(parse_duration).transpose()?;

    let db_path = paths::audit_db(runtime_dir);
    if !db_path.exists() {
        bail!(
            "no audit db at {} — run `aotf watch` first",
            db_path.display()
        );
    }
    let storage = Storage::open_read_only(&db_path)
        .with_context(|| format!("open audit db {db_path:?} read-only"))?;

    let entries = storage.list(None).context("list audit entries")?;
    let now_us = now_micros();
    let mut filtered = filter_decisions(entries, since_dur, now_us);

    // Newest-first, then limit.
    filtered.reverse();
    filtered.truncate(limit);

    if filtered.is_empty() {
        println!("(no decision-log entries)");
        return Ok(());
    }

    println!("{:>6}  {:<24}  {:>5}  summary", "id", "finding", "conf");
    for e in &filtered {
        let conf = e
            .payload
            .get("confidence")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let summary = e
            .reason
            .strip_prefix(DECISION_REASON_PREFIX)
            .map(str::trim_start)
            .unwrap_or(&e.reason);
        let summary = ellipsize(summary, 80);
        let finding = ellipsize(&e.finding_id, 24);
        println!("{:>6}  {:<24}  {:>5.2}  {}", e.id, finding, conf, summary);
    }
    Ok(())
}

fn filter_decisions(
    entries: Vec<AuditEntry>,
    since: Option<Duration>,
    now_us: i64,
) -> Vec<AuditEntry> {
    let cutoff = since.map(|d| now_us.saturating_sub(d.as_micros() as i64));
    entries
        .into_iter()
        .filter(|e| e.reason.starts_with(DECISION_REASON_PREFIX))
        .filter(|e| cutoff.is_none_or(|c| e.created_micros >= c))
        .collect()
}

/// Parse `Ns`, `Nm`, `Nh`, `Nd` into a [`Duration`]. Trailing suffix only;
/// no humantime dep needed for this single-letter grammar.
fn parse_duration(s: &str) -> Result<Duration> {
    let s = s.trim();
    if s.is_empty() {
        bail!("empty duration");
    }
    let (num_part, mult) = if let Some(n) = s.strip_suffix('s') {
        (n, 1u64)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86400)
    } else {
        bail!("duration {s:?} missing suffix (use Ns / Nm / Nh / Nd)");
    };
    let n: u64 = num_part
        .parse()
        .with_context(|| format!("parse duration prefix {num_part:?}"))?;
    Ok(Duration::from_secs(n.saturating_mul(mult)))
}

fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max - 1).collect();
    format!("{head}…")
}

fn now_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aotf_core_types::ActionTier;
    use aotf_storage::{AuditDecision, NewAuditEntry};
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn parse_duration_accepts_canonical_forms() {
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("5m").unwrap(), Duration::from_secs(300));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse_duration("1d").unwrap(), Duration::from_secs(86400));
    }

    #[test]
    fn parse_duration_rejects_bad_forms() {
        assert!(parse_duration("").is_err());
        assert!(parse_duration("30").is_err()); // no suffix
        assert!(parse_duration("xs").is_err()); // not a number
        assert!(parse_duration("3y").is_err()); // unknown suffix
    }

    fn seed(s: &Storage, finding_id: &str, reason: &str, micros: i64, conf: f64) {
        s.append(NewAuditEntry {
            finding_id: finding_id.into(),
            tier: ActionTier::Draft,
            decision: AuditDecision::Allow,
            reason: reason.into(),
            created_micros: micros,
            payload: json!({"confidence": conf}),
            approver: None,
            approver_reason: None,
            consent_token_id: None,
            assertion_hash: None,
        })
        .unwrap();
    }

    fn list_all(s: &Storage) -> Vec<AuditEntry> {
        s.list(None).unwrap()
    }

    #[test]
    fn filter_keeps_only_diagnose_prefix_rows() {
        let dir = tempdir().unwrap();
        let s = Storage::open(dir.path().join("audit.db")).unwrap();
        seed(&s, "f1", "diagnose: bad type", 100, 0.6);
        seed(&s, "f2", "DRAFT tier rolls back via local-only", 200, 0.0);
        seed(&s, "f3", "diagnose: missing await", 300, 0.5);

        let kept = filter_decisions(list_all(&s), None, 1_000);
        let ids: Vec<_> = kept.iter().map(|e| e.finding_id.as_str()).collect();
        assert_eq!(ids, ["f1", "f3"]);
    }

    #[test]
    fn filter_since_drops_old_rows() {
        let dir = tempdir().unwrap();
        let s = Storage::open(dir.path().join("audit.db")).unwrap();
        // Times in micros. now=1_000_000.
        seed(&s, "old", "diagnose: ancient", 100, 0.1);
        seed(&s, "new", "diagnose: fresh", 950_000, 0.9);

        let kept = filter_decisions(
            list_all(&s),
            Some(Duration::from_micros(100_000)), // 0.1s window
            1_000_000,
        );
        let ids: Vec<_> = kept.iter().map(|e| e.finding_id.as_str()).collect();
        assert_eq!(ids, ["new"], "only entries inside the window survive");
    }

    #[test]
    fn ellipsize_short_passthrough() {
        assert_eq!(ellipsize("hello", 10), "hello");
    }

    #[test]
    fn ellipsize_long_truncates_with_marker() {
        let out = ellipsize("aaaaaaaaaa", 5);
        assert_eq!(out.chars().count(), 5);
        assert!(out.ends_with('…'));
    }
}
