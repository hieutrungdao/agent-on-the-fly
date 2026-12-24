// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! File-system watcher: emits a [`Finding`] per `Create` / `Modify` event in
//! the watched directory.
//!
//! Walking-skeleton scope: file-tail / Docker-stdout sources only (FR-09).
//! The producer here is the file-tail flavor; Docker stdout watcher arrives
//! in Slice B Phase 1.
//!
//! All sources implement [`WatcherSource`]; ownership of the returned
//! [`WatcherHandle`] keeps the watcher alive (drop to stop).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};

use anyhow::Result;
use aotf_core_types::{ActionTier, Finding, FindingId, FindingSource, now_micros};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// A producer of [`Finding`]s. Each impl owns its background machinery and
/// returns a [`WatcherHandle`] whose drop terminates that machinery.
///
/// Required to be `Send + 'static` so the daemon can move multiple sources
/// across thread / task boundaries when wiring `findings_tx` fan-in.
///
/// `findings_tx` is a bounded sync sender (FR-09 backpressure, NFR-P07);
/// implementations must use [`try_send_finding`] (or otherwise treat
/// `Full` as drop-the-finding) rather than blocking the producer.
pub trait WatcherSource: Send + 'static {
    /// Start the source, sending one [`Finding`] per relevant event to
    /// `findings_tx`. The returned handle's drop stops the source.
    fn spawn(self, findings_tx: SyncSender<Finding>) -> Result<WatcherHandle>;
}

/// Type-erased keep-alive for an active watcher. Dropping the handle runs
/// the source's destructor (e.g. drops a [`RecommendedWatcher`] or aborts a
/// tokio task), which is what stops the source.
pub struct WatcherHandle {
    _keepalive: Box<dyn std::any::Any + Send>,
}

impl WatcherHandle {
    /// Wrap any owning value as a watcher keep-alive.
    pub fn new<T: Send + 'static>(value: T) -> Self {
        Self {
            _keepalive: Box::new(value),
        }
    }
}

/// Try to send a finding; on `Full`, increment the dropped counter and log
/// a warn. Returns `false` if the receiver is gone (caller should stop).
///
/// Centralized so all watcher sources get identical NFR-P07 behavior.
pub fn try_send_finding(tx: &SyncSender<Finding>, finding: Finding, dropped: &AtomicU64) -> bool {
    match tx.try_send(finding) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            let n = dropped.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(
                dropped_count = n,
                "watcher channel full; dropping finding (NFR-P07)"
            );
            true
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

/// File-tail watcher source: emits one [`Finding`] per `Create` / `Modify`
/// event in `dir` (recursive).
pub struct FileWatcherSource {
    dir: PathBuf,
}

impl FileWatcherSource {
    /// Watch `dir` recursively.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
}

impl WatcherSource for FileWatcherSource {
    fn spawn(self, findings_tx: SyncSender<Finding>) -> Result<WatcherHandle> {
        let watcher = spawn_file_watcher(&self.dir, findings_tx)?;
        Ok(WatcherHandle::new(watcher))
    }
}

/// Build a [`Finding`] for a file-system event at `path`.
pub fn make_finding(path: &Path) -> Finding {
    let display = path.display().to_string();
    let summary = if display.len() <= 180 {
        format!("file event: {display}")
    } else {
        let head: String = display.chars().take(120).collect();
        format!("file event: {head}…")
    };
    Finding {
        id: FindingId::new(),
        tier: ActionTier::Draft,
        source: FindingSource::FileTail,
        summary,
        payload: serde_json::json!({"path": display}),
        created_at_micros: now_micros(),
        lamport: 0,
        confidence: 0.0,
    }
}

/// Spawn a recommended-platform watcher on `dir`, sending one [`Finding`]
/// per relevant file-system event to `findings_tx`.
///
/// The returned [`RecommendedWatcher`] **must be kept alive by the caller**
/// — dropping it stops the watch.
///
/// `findings_tx` must be a bounded [`SyncSender`]; on `Full`, findings are
/// dropped with a warn log per NFR-P07.
pub fn spawn_watcher(dir: &Path, findings_tx: SyncSender<Finding>) -> Result<RecommendedWatcher> {
    spawn_file_watcher(dir, findings_tx)
}

fn spawn_file_watcher(dir: &Path, findings_tx: SyncSender<Finding>) -> Result<RecommendedWatcher> {
    let dir_owned: PathBuf = dir.to_path_buf();
    let dropped = Arc::new(AtomicU64::new(0));
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| match res {
        Ok(ev) => {
            if !is_relevant_kind(&ev.kind) {
                return;
            }
            for p in ev.paths {
                // Filter out events that are not children of the watched dir
                // (some platforms emit on the dir itself).
                if p == dir_owned {
                    continue;
                }
                let finding = make_finding(&p);
                if !try_send_finding(&findings_tx, finding, &dropped) {
                    // Receiver gone; nothing else to do, the watcher will be
                    // dropped by its owner shortly.
                    return;
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "watcher error"),
    })?;
    watcher.watch(dir, RecursiveMode::Recursive)?;
    Ok(watcher)
}

fn is_relevant_kind(k: &EventKind) -> bool {
    matches!(k, EventKind::Create(_) | EventKind::Modify(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;
    use std::time::{Duration, Instant};
    use tempfile::tempdir;

    #[test]
    fn make_finding_truncates_long_paths() {
        let long = "a".repeat(500);
        let f = make_finding(Path::new(&long));
        f.validate().expect("validates");
        assert_eq!(f.tier, ActionTier::Draft);
        assert_eq!(f.source, FindingSource::FileTail);
    }

    #[test]
    fn make_finding_short_path_keeps_full_display() {
        let f = make_finding(Path::new("short.txt"));
        assert!(f.summary.contains("short.txt"));
    }

    #[test]
    fn file_watcher_source_emits_via_trait() {
        let dir = tempdir().unwrap();
        let (tx, rx) = sync_channel::<Finding>(100);
        let _handle = FileWatcherSource::new(dir.path())
            .spawn(tx)
            .expect("spawn FileWatcherSource");
        std::thread::sleep(Duration::from_millis(100));

        let target = dir.path().join("trait_emit.txt");
        std::fs::write(&target, b"hi").unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw = false;
        while Instant::now() < deadline {
            if let Ok(f) = rx.recv_timeout(Duration::from_millis(200)) {
                if f.summary.contains("trait_emit.txt") {
                    saw = true;
                    break;
                }
            }
        }
        assert!(saw, "FileWatcherSource via trait should emit a Finding");
    }

    #[test]
    fn watcher_handle_drops_keepalive() {
        // The handle is just a keep-alive wrapper; constructing & dropping
        // it must not panic.
        let h = WatcherHandle::new(String::from("test"));
        drop(h);
    }

    #[test]
    fn try_send_drops_when_full_and_counts() {
        let (tx, _rx) = sync_channel::<Finding>(1);
        let dropped = AtomicU64::new(0);
        // Fill the channel.
        let f1 = make_finding(Path::new("a"));
        assert!(try_send_finding(&tx, f1, &dropped));
        // Next try_send is dropped.
        let f2 = make_finding(Path::new("b"));
        assert!(try_send_finding(&tx, f2, &dropped));
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        // And again.
        let f3 = make_finding(Path::new("c"));
        assert!(try_send_finding(&tx, f3, &dropped));
        assert_eq!(dropped.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn try_send_returns_false_when_disconnected() {
        let (tx, rx) = sync_channel::<Finding>(1);
        drop(rx);
        let dropped = AtomicU64::new(0);
        let f = make_finding(Path::new("x"));
        assert!(!try_send_finding(&tx, f, &dropped));
    }
}
