// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! AOTF storage: SQLite + WAL connection wrapper and append-only audit log.
//!
//! Public surface:
//! - [`Storage::open`] — open or create a SQLite DB at the given path; sets
//!   `journal_mode = WAL` and `synchronous = NORMAL`; runs the v1 migration.
//! - [`Storage::append`] / [`Storage::list`] — append-only audit log API
//!   (defined in [`audit`]).
//!
//! Append-only enforcement is at the Rust API level: there is no `update`,
//! `delete`, or "raw connection" escape hatch on `pub` surface. A v0.0.3
//! hardening pass adds storage-layer enforcement (revoke DELETE via views /
//! triggers).

mod audit;

pub use audit::{AuditDecision, AuditEntry, NewAuditEntry};

use rusqlite::Connection;
use std::path::Path;
use std::sync::Mutex;
use thiserror::Error;

/// SQL bootstrap for v1 schema. Idempotent (uses `CREATE TABLE IF NOT EXISTS`).
const MIGRATION_0001: &str = include_str!("migrations/0001_init.sql");

/// FR-66 IRREVERSIBLE-tier audit columns (approver, approver_reason,
/// consent_token_id, assertion_hash). Idempotency is enforced by the
/// `PRAGMA user_version` gate in [`migrate`].
const MIGRATION_0002: &str = include_str!("migrations/0002_audit_consent_fields.sql");

/// Slice B: drop the `decision` CHECK constraint so new variants
/// (SUPPRESSED, RATE_LIMITED) can land without per-variant migrations.
/// Decision validity is enforced at the Rust layer by
/// [`audit::AuditDecision::from_wire_str`].
const MIGRATION_0003: &str = include_str!("migrations/0003_audit_decision_open.sql");

/// Latest schema version this binary expects.
const SCHEMA_VERSION: i64 = 3;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("audit row corrupted: {0}")]
    CorruptedRow(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// SQLite-backed storage. Holds a single mutex-guarded connection.
///
/// Walking-skeleton single-writer model: one process, one connection. The
/// gatekeeper is the only writer; the CLI opens read-only via [`Storage::open_read_only`].
pub struct Storage {
    pub(crate) conn: Mutex<Connection>,
}

impl Storage {
    /// Open or create a SQLite DB at `path`. Sets WAL and runs migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path_ref = path.as_ref();
        if let Some(parent) = path_ref.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path_ref)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Open an existing DB read-only. Used by `aotf-cli` to inspect the audit
    /// log without writer contention. Errors if the path does not exist.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Schema version recorded in the SQLite `PRAGMA user_version` slot.
    /// After a successful `open` this equals [`SCHEMA_VERSION`].
    pub fn schema_version(&self) -> Result<i64, StorageError> {
        let conn = self.conn.lock().expect("storage mutex poisoned");
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok(v)
    }

    /// Return the active SQLite `journal_mode` (lowercased). Useful for tests
    /// to confirm WAL is in effect.
    pub fn journal_mode(&self) -> Result<String, StorageError> {
        let conn = self.conn.lock().expect("storage mutex poisoned");
        let mode: String =
            conn.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))?;
        Ok(mode)
    }
}

/// Apply pending migrations. Tracks progress via `PRAGMA user_version`; a
/// fresh DB starts at 0 and ends at [`SCHEMA_VERSION`]. Existing v1 DBs
/// (created before user_version was tracked) re-run 0001 idempotently
/// (`CREATE TABLE IF NOT EXISTS`) and then receive 0002.
///
/// Wrapped in `BEGIN IMMEDIATE` so two processes opening the same DB
/// concurrently (e.g. aotfd's diagnose-dispatch handle + the
/// aotf-gatekeeper child's handle) serialize on the migration: the
/// second waits for the first's COMMIT, re-reads `user_version`, and
/// skips already-applied steps. Without this, both would read v=0 and
/// both would attempt `ALTER TABLE ADD COLUMN approver`, with the
/// second failing as "duplicate column name".
fn migrate(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let result = (|| -> Result<(), StorageError> {
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v < 1 {
            conn.execute_batch(MIGRATION_0001)?;
        }
        if v < 2 {
            conn.execute_batch(MIGRATION_0002)?;
        }
        if v < 3 {
            conn.execute_batch(MIGRATION_0003)?;
        }
        // Stamp the user_version *after* every step succeeded; on partial
        // failure we roll back and leave the prior value so the next
        // open retries.
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK;");
        return result;
    }
    conn.execute_batch("COMMIT;")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn open_creates_db_and_enables_wal() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("aotf.db");
        let s = Storage::open(&path).unwrap();
        assert_eq!(s.journal_mode().unwrap().to_lowercase(), "wal");
    }

    #[test]
    fn open_creates_parent_dirs() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested/dir/aotf.db");
        let _ = Storage::open(&path).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn migration_is_idempotent() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("aotf.db");
        let _ = Storage::open(&path).unwrap();
        let _ = Storage::open(&path).unwrap(); // re-open, no-op migration
    }

    #[test]
    fn fresh_db_lands_on_latest_schema_version() {
        let dir = tempdir().unwrap();
        let s = Storage::open(dir.path().join("aotf.db")).unwrap();
        assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    }
}
