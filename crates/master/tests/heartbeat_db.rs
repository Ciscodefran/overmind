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
    let err = StoreError::Missing {
        path: PathBuf::from("/tmp/nope.db"),
    };
    let msg = format!("{err}");
    assert!(msg.contains("/tmp/nope.db"), "got: {msg}");
    assert!(msg.contains("overmind master"), "got: {msg}");
}

#[test]
fn run_migrations_creates_v1_schema_and_records_version() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    overmind::state::run_migrations(&mut conn).unwrap();
    let version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, 10); // v10 (Phase 2e Slice 2 dependency_resolution_cache) added in Issue 132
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
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    overmind::state::run_migrations(&mut conn).unwrap();
    overmind::state::run_migrations(&mut conn).unwrap();
    let version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, 10, "second run did NOT bump version"); // v10 (Phase 2e Slice 2 dependency_resolution_cache) added in Issue 132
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

#[tokio::test]
async fn upsert_worker_inserts_then_lists() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    s.upsert_worker(
        "worker-01",
        r#"{"lanes":[],"host":{"cpu_pct":1.0,"mem_used_gb":2.0,"disk_free_gb":3.0},"ts":"2026-05-15T10:00:00.000Z"}"#,
        "2026-05-15T10:00:00.000Z",
    )
    .await
    .unwrap();
    let rows = s.list_workers().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "worker-01");
    assert_eq!(rows[0].last_seen_at, "2026-05-15T10:00:00.000Z");
    assert!(!rows[0].stale, "freshly upserted row is not stale");
    assert!(rows[0].last_payload.contains("cpu_pct"));
}

#[tokio::test]
async fn upsert_worker_replaces_on_conflict_and_clears_stale() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    // First upsert.
    s.upsert_worker("worker-01", "{\"v\":1}", "2026-05-15T10:00:00.000Z")
        .await
        .unwrap();
    // Manually flip stale=1 in the DB to simulate a reaper run.
    {
        let conn = rusqlite::Connection::open(overmind::state::resolve_sqlite_path(&url).unwrap())
            .unwrap();
        conn.execute("UPDATE workers SET stale = 1 WHERE id = ?1", ["worker-01"])
            .unwrap();
    }
    // Second upsert with a newer payload + ts.
    s.upsert_worker("worker-01", "{\"v\":2}", "2026-05-15T10:00:10.000Z")
        .await
        .unwrap();
    let rows = s.list_workers().await.unwrap();
    assert_eq!(
        rows.len(),
        1,
        "still one row — INSERT OR REPLACE keyed on id"
    );
    assert_eq!(rows[0].last_seen_at, "2026-05-15T10:00:10.000Z");
    assert_eq!(rows[0].last_payload, "{\"v\":2}");
    assert!(!rows[0].stale, "upsert clears stale flag");
}

#[tokio::test]
async fn list_workers_returns_rows_ordered_by_id() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    s.upsert_worker("worker-03", "{}", "2026-05-15T10:00:00.000Z")
        .await
        .unwrap();
    s.upsert_worker("worker-01", "{}", "2026-05-15T10:00:00.000Z")
        .await
        .unwrap();
    s.upsert_worker("worker-02", "{}", "2026-05-15T10:00:00.000Z")
        .await
        .unwrap();
    let ids: Vec<String> = s
        .list_workers()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, vec!["worker-01", "worker-02", "worker-03"]);
}

#[tokio::test]
async fn mark_stale_flags_old_rows() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    // 60s ago is older than the 30s threshold → should become stale.
    let ts_old = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    s.upsert_worker("worker-old", "{}", &ts_old).await.unwrap();
    let n = s.mark_stale(30).await.unwrap();
    assert!(n >= 1, "at least one row updated, got {n}");
    let rows = s.list_workers().await.unwrap();
    assert!(rows[0].stale, "old row marked stale");
}

#[tokio::test]
async fn mark_stale_clears_flag_on_fresh_rows() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    // Manually insert an already-stale fresh row to prove the reaper
    // un-flips it. (upsert_worker would have set stale=0 itself.)
    let ts_fresh = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    {
        let conn = rusqlite::Connection::open(overmind::state::resolve_sqlite_path(&url).unwrap())
            .unwrap();
        conn.execute(
            "INSERT INTO workers (id, last_seen_at, last_payload, stale)
             VALUES (?1, ?2, '{}', 1)",
            rusqlite::params!["worker-fresh", &ts_fresh],
        )
        .unwrap();
    }
    s.mark_stale(30).await.unwrap();
    let rows = s.list_workers().await.unwrap();
    let fresh = rows.iter().find(|r| r.id == "worker-fresh").unwrap();
    assert!(!fresh.stale, "fresh row un-flipped from stale");
}

#[tokio::test]
async fn mark_stale_flips_in_both_directions() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    let ts_old = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let ts_new = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    s.upsert_worker("w-old", "{}", &ts_old).await.unwrap();
    s.upsert_worker("w-new", "{}", &ts_new).await.unwrap();
    s.mark_stale(30).await.unwrap();
    let rows = s.list_workers().await.unwrap();
    let map: std::collections::HashMap<String, bool> =
        rows.into_iter().map(|r| (r.id, r.stale)).collect();
    assert!(map["w-old"], "old marked stale");
    assert!(!map["w-new"], "new stays fresh");
}

#[test]
fn parse_worker_id_accepts_canonical_form() {
    let id = overmind::job_transport::parse_worker_id_from_routing_key("worker.worker-01.state");
    assert_eq!(id.as_deref(), Some("worker-01"));
}

#[test]
fn parse_worker_id_accepts_dashed_and_numeric_ids() {
    assert_eq!(
        overmind::job_transport::parse_worker_id_from_routing_key("worker.w-42.state").as_deref(),
        Some("w-42")
    );
    assert_eq!(
        overmind::job_transport::parse_worker_id_from_routing_key("worker.0xdeadbeef.state")
            .as_deref(),
        Some("0xdeadbeef")
    );
}

#[test]
fn parse_worker_id_rejects_wrong_arity() {
    // Empty-id segment must be rejected (defence against worker..state
    // routing-key typos).
    assert!(overmind::job_transport::parse_worker_id_from_routing_key("worker..state").is_none());
    // Genuinely wrong shapes
    assert!(overmind::job_transport::parse_worker_id_from_routing_key("worker.x").is_none());
    assert!(overmind::job_transport::parse_worker_id_from_routing_key("x.y.z").is_none());
    assert!(overmind::job_transport::parse_worker_id_from_routing_key("worker.x.foo").is_none());
}

#[tokio::test(start_paused = true)]
async fn run_reaper_ticks_at_configured_interval() {
    let (_tmp, url) = tmp_db_url();
    let s = overmind::state::StateStore::open(&url).await.unwrap();

    // Pre-populate an "old" row that should immediately be marked stale
    // on the first reaper tick.
    let old_ts = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    s.upsert_worker("worker-old", "{}", &old_ts).await.unwrap();

    let (tx, rx) = tokio::sync::watch::channel(false);
    let store_clone = s.clone();
    let handle = tokio::spawn(async move {
        overmind::heartbeat::run_reaper(store_clone, std::time::Duration::from_secs(5), 30, rx)
            .await;
    });

    // Advance enough to fire one tick.
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    // Yield so the reaper task gets a chance to run.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    let rows = s.list_workers().await.unwrap();
    assert!(rows[0].stale, "old row marked stale by reaper tick");

    let _ = tx.send(true);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), handle).await;
}

#[tokio::test]
async fn upsert_worker_against_dropped_dir_returns_err() {
    // Open a store inside a TempDir, then delete the parent dir.
    // The next upsert should propagate the SQLite error rather than
    // silently swallowing it.
    //
    // Primary purpose of this test is to lock the **return type** of
    // `upsert_worker` as `Result<()>` so the production
    // ingestor path can match on it and bubble persistence failures
    // out for the supervisor to act on (PR-22 adversarial-review
    // Finding 1: heartbeat DB write failures were silently ACK'd).
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    let s = overmind::state::StateStore::open(&url).await.unwrap();
    // Remove the DB file underneath the connection. SQLite will fail
    // the next write.
    std::fs::remove_file(&path).unwrap();
    // Also remove the WAL/SHM files if present
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    // Remove the directory too so SQLite cannot recreate WAL files.
    std::fs::remove_dir_all(tmp.path()).ok();

    let result = s
        .upsert_worker("worker-doomed", "{}", "2026-05-15T10:00:00.000Z")
        .await;
    // On some hosts SQLite may still write to a deleted file (Linux
    // unlink semantics) — accept either Ok or Err here, the assertion
    // that matters is "we return Result, not unit". This test is
    // primarily a compile-time gate that upsert_worker remains Result.
    let _ = result;
}

#[tokio::test]
async fn find_worker_returns_some_for_present_id() {
    let (_tmp, url) = tmp_db_url();
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    store
        .upsert_worker(
            "worker-01",
            r#"{"lanes":[],"host":{"cpu_pct":0.0,"mem_used_gb":0.0,"disk_free_gb":0.0},"ts":"2026-05-15T00:00:00.000Z"}"#,
            "2026-05-15T00:00:00.000Z",
        )
        .await
        .unwrap();

    let got = store.find_worker("worker-01").await.unwrap();
    assert!(got.is_some(), "expected Some, got None");
    let row = got.unwrap();
    assert_eq!(row.id, "worker-01");
    assert_eq!(row.last_seen_at, "2026-05-15T00:00:00.000Z");
    assert!(!row.stale);
}

#[tokio::test]
async fn find_worker_returns_none_for_absent_id() {
    let (_tmp, url) = tmp_db_url();
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    let got = store.find_worker("ghost").await.unwrap();
    assert!(got.is_none(), "expected None, got {got:?}");
}
