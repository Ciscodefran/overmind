//! Unit tests for the StateStore — Slice 7.
//!
//! Hermetic. No broker, no Docker, no /etc. Every test uses a
//! `tempfile::NamedTempFile` (or `:memory:` for the migration tests).

use overmind::state::{resolve_sqlite_path, StoreError};
use std::path::PathBuf;

#[test]
fn resolve_sqlite_path_accepts_triple_slash_form() {
    let p = resolve_sqlite_path("sqlite:///var/lib/overmind/state.db").unwrap();
    assert_eq!(p, PathBuf::from("/var/lib/overmind/state.db"));
}

#[test]
fn resolve_sqlite_path_accepts_single_colon_form() {
    let p = resolve_sqlite_path("sqlite:relative/path.db").unwrap();
    assert_eq!(p, PathBuf::from("relative/path.db"));
}

#[test]
fn resolve_sqlite_path_rejects_other_schemes() {
    let err = resolve_sqlite_path("postgres://x").unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("sqlite"), "got: {msg}");
}

#[test]
fn resolve_sqlite_path_rejects_empty_path() {
    let err = resolve_sqlite_path("sqlite://").unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("empty"), "got: {msg}");
}

#[test]
fn store_error_missing_displays_human_message() {
    let err = StoreError::Missing { path: PathBuf::from("/tmp/nope.db") };
    let msg = format!("{err}");
    assert!(msg.contains("/tmp/nope.db"), "got: {msg}");
    assert!(msg.contains("overmind master"), "got: {msg}");
}

#[test]
fn run_migrations_creates_v1_schema_and_records_version() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    overmind::state::run_migrations(&conn).unwrap();
    let version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, 1);
    // workers table exists with expected columns
    let mut cols = conn
        .prepare("SELECT name FROM pragma_table_info('workers') ORDER BY cid")
        .unwrap();
    let names: Vec<String> = cols
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(names, vec!["id", "last_seen_at", "last_payload", "stale"]);
}

#[test]
fn run_migrations_is_idempotent() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    overmind::state::run_migrations(&conn).unwrap();
    overmind::state::run_migrations(&conn).unwrap();
    let version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, 1, "second run did NOT bump version");
}
