//! Slice 7: SQLite-backed master state DB.
//!
//! The master daemon persists each incoming worker heartbeat into a
//! single `workers` table. `StateStore::open` (Task 6) is the daemon
//! entry point (RW + CREATE + migrate); `StateStore::open_read_only`
//! (Task 7) is the `overmind status` entry point (RO, no side effects,
//! typed `StoreError::Missing` for "DB file absent").
//!
//! WAL mode + `synchronous=NORMAL` + `busy_timeout=5000` are set on
//! every RW open. The mode of the DB file is forced to 0640 on open
//! (defence-in-depth alongside systemd `UMask=0027` — see spec D38).

use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::PathBuf;

/// Typed error for `StateStore::open_read_only`. The daemon-side
/// `StateStore::open` returns `anyhow::Result<...>` (errors are not
/// typed) because it's allowed to create the file; this enum exists
/// solely to let `overmind status` distinguish "DB file does not
/// exist" (exit 2 with a friendly diagnostic) from "DB present but
/// unreadable / corrupt" (exit 1).
///
/// Hand-rolled `Display` / `Error` / `From` to match the project's
/// existing `ConfigError` style — no `thiserror` dep.
#[derive(Debug)]
pub enum StoreError {
    Missing { path: PathBuf },
    Other(anyhow::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Missing { path } => write!(
                f,
                "state DB {} does not exist — has 'overmind master' run yet?",
                path.display()
            ),
            StoreError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Missing { .. } => None,
            StoreError::Other(e) => Some(e.as_ref()),
        }
    }
}

impl From<anyhow::Error> for StoreError {
    fn from(e: anyhow::Error) -> Self {
        StoreError::Other(e)
    }
}

/// Parse a `database_url` of the form `sqlite:///abs/path` or
/// `sqlite:relative-or-absolute/path`. Rejects schemes other than
/// `sqlite`. Used by both the daemon and `overmind status`.
pub fn resolve_sqlite_path(url: &str) -> Result<PathBuf> {
    let stripped = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "database_url must use sqlite:// or sqlite: scheme; got {url:?}"
            )
        })?;
    if stripped.is_empty() {
        anyhow::bail!("database_url {url:?} has empty path");
    }
    Ok(PathBuf::from(stripped))
}

/// Linear migration set. Each tuple is `(target_version, SQL)`. The
/// runner applies migrations whose `target_version > current`,
/// in array order, each in its own transaction together with the
/// `INSERT INTO schema_version` row that marks it applied.
///
/// v1: workers table only. Future slices append new entries; do not
/// renumber.
const MIGRATIONS: &[(i64, &str)] = &[(
    1,
    "CREATE TABLE workers (
         id            TEXT NOT NULL PRIMARY KEY,
         last_seen_at  TEXT NOT NULL,
         last_payload  TEXT NOT NULL,
         stale         INTEGER NOT NULL DEFAULT 0
     );",
)];

/// Apply any pending migrations against `conn`. Creates the
/// `schema_version` book-keeping table on first run. Idempotent:
/// subsequent runs are no-ops once `MAX(version)` matches the highest
/// entry in `MIGRATIONS`.
pub fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
             version INTEGER NOT NULL PRIMARY KEY
         );",
    )
    .context("creating schema_version table")?;
    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )
        .context("reading current schema version")?;
    for (v, sql) in MIGRATIONS {
        if *v > current {
            let batch = format!(
                "BEGIN; {sql} INSERT INTO schema_version(version) VALUES ({v}); COMMIT;"
            );
            conn.execute_batch(&batch)
                .with_context(|| format!("applying migration v{v}"))?;
        }
    }
    Ok(())
}
