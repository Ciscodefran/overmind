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

use overmind::state::StateStore;
use tempfile::TempDir;

fn tmp_db_url() -> (TempDir, String) {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (tmp, url)
}

#[tokio::test]
async fn open_creates_file_and_v1_schema() {
    let (_tmp, url) = tmp_db_url();
    let store = StateStore::open(&url).await.expect("open");
    let path = store.path().to_path_buf();
    assert!(path.exists(), "DB file created");
    // workers table exists (will be empty)
    let workers = store.list_workers().await.expect("list");
    assert!(workers.is_empty(), "fresh DB is empty");
}

#[tokio::test]
async fn open_creates_parent_directory_if_missing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let nested = tmp.path().join("a/b/c/state.db");
    let url = format!("sqlite://{}", nested.display());
    let store = StateStore::open(&url).await.expect("open with mkdir");
    assert!(nested.exists());
    drop(store);
}

#[tokio::test]
async fn open_enables_wal_mode() {
    let (_tmp, url) = tmp_db_url();
    let store = StateStore::open(&url).await.expect("open");
    let mode = store.journal_mode_for_test().await.expect("pragma read");
    assert_eq!(mode.to_lowercase(), "wal");
}

#[cfg(unix)]
#[tokio::test]
async fn open_sets_mode_0640() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, url) = tmp_db_url();
    let store = StateStore::open(&url).await.expect("open");
    let meta = std::fs::metadata(store.path()).unwrap();
    let mode = meta.permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o640,
        "Slice 7 D38 requires state.db at 0640 (got 0{:o})",
        mode
    );
}

#[tokio::test]
async fn open_is_idempotent_across_reopens() {
    let (_tmp, url) = tmp_db_url();
    {
        let _s = StateStore::open(&url).await.expect("first open");
    } // drop closes the connection
    let s2 = StateStore::open(&url).await.expect("second open");
    let rows = s2.list_workers().await.unwrap();
    assert!(rows.is_empty());
}

#[tokio::test]
async fn open_read_only_returns_missing_when_file_absent() {
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("does-not-exist.db");
    let url = format!("sqlite://{}", path.display());
    let err = overmind::state::StateStore::open_read_only(&url)
        .await
        .unwrap_err();
    match err {
        overmind::state::StoreError::Missing { path: p } => {
            assert_eq!(p, path, "Missing carries the resolved path");
        }
        other => panic!("expected Missing, got {other:?}"),
    }
    assert!(!path.exists(), "open_read_only MUST NOT create the file");
}

#[tokio::test]
async fn open_read_only_against_existing_db_lists_rows() {
    // First create a real DB via the daemon entry point so there's
    // something to read.
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    {
        let _s = overmind::state::StateStore::open(&url).await.unwrap();
    }
    let ro = overmind::state::StateStore::open_read_only(&url)
        .await
        .expect("RO open of existing DB");
    let rows = ro.list_workers().await.expect("list rows");
    assert!(rows.is_empty(), "freshly-created DB has no rows");
}

#[tokio::test]
async fn open_read_only_does_not_create_parent_dir() {
    let tmp = tempfile::TempDir::new().unwrap();
    let nested = tmp.path().join("nowhere/state.db");
    let url = format!("sqlite://{}", nested.display());
    let err = overmind::state::StateStore::open_read_only(&url)
        .await
        .unwrap_err();
    assert!(matches!(err, overmind::state::StoreError::Missing { .. }));
    assert!(
        !nested.parent().unwrap().exists(),
        "open_read_only MUST NOT create directories"
    );
}
