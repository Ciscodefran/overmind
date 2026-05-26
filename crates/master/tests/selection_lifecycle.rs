//! Issue 61 (Task 6) — selection-audit DB ops integration tests over a
//! real temp StateStore (the #59/#60 lifecycle-test shape).
//!
//! Covers: migration v6; `list_account_snapshots`; `count_active_leases`;
//! `touch_last_selected`; `record_selection` (row + restricted 0600 detail
//! file + detail_ref-only, raw account_id/credential ABSENT from every
//! column AND the sanitized summary, present only in the 0600 file);
//! `get_selection`; AC7 no-accounts config still migrates to v6.

use overmind::account_selector::{
    self, AccountDecision, DiversityOutcome, SelectionAudit, SelectionRecordInput,
};
use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseAcquireOutcome, LeaseRequest};
use overmind::state::StateStore;

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

fn acct(id: &str) -> AccountSnapshotInput {
    AccountSnapshotInput {
        account_id: id.to_string(),
        alias: "Alpha Pool".to_string(),
        group: "team-alpha".to_string(),
        provider: "claude".to_string(),
        credential_ref: "env:CLAUDE_TOKEN".to_string(),
        enabled: true,
        weight: 1,
        max_concurrent_leases: 1,
    }
}

/// Read the current schema_version via a raw rusqlite connection to the
/// db path (the `cooldown_lifecycle.rs:520-530` idiom).
fn schema_version(db_path: &std::path::Path) -> i64 {
    let conn = rusqlite::Connection::open(db_path).expect("open db for schema check");
    conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )
    .expect("query schema_version")
}

/// migration reaches the current version; list_account_snapshots returns the synced rows;
/// every fresh snapshot has last_selected_at == None.
#[tokio::test]
async fn migration_reaches_current_version_and_snapshots_list() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a"), acct("acct-b")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    let snaps = store.list_account_snapshots().await.unwrap();
    assert_eq!(snaps.len(), 2, "two synced accounts must be listed");
    for s in &snaps {
        assert_eq!(
            s.last_selected_at, None,
            "fresh snapshot must have NULL last_selected_at: {s:?}"
        );
    }

    let db_path = dir.path().join("state.db");
    assert_eq!(
        schema_version(&db_path),
        10,
        "schema_version must be 10 after migration"
    );
}

/// count_active_leases reflects an acquire: 0 before, 1 for the leased
/// account / 0 for the other after.
#[tokio::test]
async fn count_active_leases_reflects_acquire() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a"), acct("acct-b")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    assert_eq!(store.count_active_leases("acct-a").await.unwrap(), 0);
    assert_eq!(store.count_active_leases("acct-b").await.unwrap(), 0);

    let outcome = store
        .acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "j1".into(),
                attempt_id: "j1-a1".into(),
                issue_number: 61,
                stage: "execute".into(),
                account_id: "acct-a".into(),
            },
            "2026-05-18T00:00:00Z",
            "2026-05-18T01:00:00Z",
        )
        .await
        .unwrap();
    match outcome {
        LeaseAcquireOutcome::Acquired(a) => {
            assert_eq!(a.account_id, "acct-a");
        }
        other => panic!("expected Acquired, got {other:?}"),
    }

    assert_eq!(store.count_active_leases("acct-a").await.unwrap(), 1);
    assert_eq!(store.count_active_leases("acct-b").await.unwrap(), 0);
}

/// touch_last_selected stamps the column read back by get_account_snapshot.
#[tokio::test]
async fn touch_last_selected_updates_snapshot() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    let before = store
        .get_account_snapshot("acct-a")
        .await
        .unwrap()
        .expect("acct-a must exist");
    assert_eq!(before.last_selected_at, None);

    store
        .touch_last_selected("acct-a", "2026-05-18T02:00:00Z")
        .await
        .unwrap();

    let after = store
        .get_account_snapshot("acct-a")
        .await
        .unwrap()
        .expect("acct-a must exist");
    assert_eq!(
        after.last_selected_at,
        Some("2026-05-18T02:00:00Z".to_string()),
        "last_selected_at must be stamped"
    );
}

/// record_selection inserts a row, writes the restricted 0600 detail file
/// under <db-dir>/restricted/, stores ONLY the filename in detail_ref, and
/// keeps the planted credential marker out of every column AND the
/// sanitized summary (present only in the 0600 file).
#[tokio::test]
async fn record_selection_writes_row_and_restricted_detail() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a")],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    // A SelectionAudit whose per_account body carries the raw account_id;
    // we additionally plant a credential-like marker in the detail string
    // to prove the no-leak property (it must reach ONLY the 0600 file).
    let marker = "sk-ant-api03-SUPERSECRETTOKEN0000000000000000000000000000000000";
    let audit = SelectionAudit {
        eligible_count: 1,
        excluded_count: 0,
        policy_name: "p-default".to_string(),
        diversity_outcome: DiversityOutcome::NotApplicable,
        selected_rank: Some(1),
        per_account: vec![(
            "acct-a".to_string(),
            "Alpha Pool".to_string(),
            "team-alpha".to_string(),
            AccountDecision::Eligible { rank: 1 },
        )],
    };
    let detail_string = format!(
        "{} ; planted_credential={marker}",
        account_selector::per_account_detail(&audit)
    );
    assert!(
        detail_string.contains("acct-a"),
        "detail body should carry the raw account_id"
    );
    assert!(
        detail_string.contains("SUPERSECRETTOKEN"),
        "detail body should carry the planted credential marker"
    );

    let input = SelectionRecordInput {
        job_id: "j1".to_string(),
        attempt_id: "j1-a1".to_string(),
        stage: "execute".to_string(),
        policy_name: "p-default".to_string(),
        eligible_count: 1,
        excluded_count: 0,
        selected_account_id: Some("acct-a".to_string()),
        selected_alias: Some("Alpha Pool".to_string()),
        selected_group: Some("team-alpha".to_string()),
        selected_rank: Some(1),
        diversity_outcome: DiversityOutcome::NotApplicable.as_str().to_string(),
        outcome_kind: "selected".to_string(),
        no_selection_reason: None,
    };

    let selection_id = store
        .record_selection(&input, &detail_string, "2026-05-18T03:00:00Z")
        .await
        .unwrap();
    assert!(!selection_id.is_empty(), "selection_id must not be empty");

    // Row exists; columns match the input; detail_ref is the FILENAME.
    let row = store
        .get_selection(&selection_id)
        .await
        .unwrap()
        .expect("selection row must exist");
    assert_eq!(row.selection_id, selection_id);
    assert_eq!(row.job_id, "j1");
    assert_eq!(row.attempt_id, "j1-a1");
    assert_eq!(row.stage, "execute");
    assert_eq!(row.policy_name, "p-default");
    assert_eq!(row.eligible_count, 1);
    assert_eq!(row.excluded_count, 0);
    assert_eq!(row.selected_account_id.as_deref(), Some("acct-a"));
    assert_eq!(row.selected_alias.as_deref(), Some("Alpha Pool"));
    assert_eq!(row.selected_group.as_deref(), Some("team-alpha"));
    assert_eq!(row.selected_rank, Some(1));
    assert_eq!(
        row.diversity_outcome,
        DiversityOutcome::NotApplicable.as_str()
    );
    assert_eq!(row.outcome_kind, "selected");
    assert_eq!(row.no_selection_reason, None);
    let expected_filename = format!("selection-{selection_id}.txt");
    assert_eq!(
        row.detail_ref.as_deref(),
        Some(expected_filename.as_str()),
        "detail_ref must be the bare restricted filename"
    );

    // No column carries the credential marker (the per-account detail body
    // / credential marker is restricted-file-only; selected_account_id
    // legitimately holds the SELECTED account id per the v6 schema).
    let row_debug = format!("{row:?}");
    assert!(
        !row_debug.contains("SUPERSECRETTOKEN"),
        "credential marker must not appear in any column; got: {row_debug}"
    );

    // Restricted detail file: exists, mode 0600, content has the marker.
    let restricted_dir = dir.path().join("restricted");
    assert!(restricted_dir.exists(), "restricted dir must exist");
    let file_path = restricted_dir.join(&expected_filename);
    assert!(
        file_path.exists(),
        "restricted detail file must exist at {file_path:?}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(&file_path).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "detail file must be 0600, got {mode:o}");
    }
    let content = std::fs::read_to_string(&file_path).unwrap();
    assert!(
        content.contains("SUPERSECRETTOKEN"),
        "detail file must contain the planted marker (proving it went ONLY here)"
    );

    // The GitHub-facing sanitized summary leaks neither the marker nor the
    // raw account_id.
    let summary =
        account_selector::sanitize_selection_summary(&audit, Some(("Alpha Pool", "team-alpha")));
    assert!(
        !summary.contains("SUPERSECRETTOKEN"),
        "sanitized summary must not contain the credential marker; got: {summary}"
    );
    assert!(
        !summary.contains("acct-a"),
        "sanitized summary must not expose the raw account_id; got: {summary}"
    );
}

/// AC7 — a no-accounts config still reaches the current schema version (v8 as of Issue 71):
/// empty sync is a no-op, list is empty, unknown snapshot is None.
#[tokio::test]
async fn no_accounts_config_still_migrates_to_current_version() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    let o = store
        .sync_accounts(&[], AuditActorKind::Master, "2026-05-18T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(o.created, 0);
    assert_eq!(o.tombstoned, 0);

    let snaps = store.list_account_snapshots().await.unwrap();
    assert!(snaps.is_empty(), "no accounts => empty snapshot list");
    assert!(store.get_account_snapshot("nope").await.unwrap().is_none());

    let db_path = dir.path().join("state.db");
    assert_eq!(
        schema_version(&db_path),
        10,
        "schema_version must be 10 even with no accounts"
    );
}

/// AC7 — #61 did not regress #45/#59/#60: a fresh store with no accounts
/// and no policy config still reaches the current schema version (v10 as of Issue 132)
/// and the pre-existing APIs behave exactly as before. A #45-era job lookup
/// on an unknown issue is None, an empty sync is a no-op, and an unknown
/// account's cooldown is None.
#[tokio::test]
async fn no_accounts_or_policy_config_still_at_current_version_and_apis_behave() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();

    // #45-era job lookup on an unknown issue returns None.
    assert!(
        store.find_job_by_issue(99999_i64).await.unwrap().is_none(),
        "unknown issue must have no job row"
    );

    // #59 empty sync is a no-op (created == 0).
    let o = store
        .sync_accounts(&[], AuditActorKind::Master, "2026-05-18T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(o.created, 0, "empty sync must create nothing");

    // #60 unknown-account cooldown lookup returns None.
    assert!(
        store
            .active_cooldown_for("nope", "2026-05-18T00:00:00Z")
            .await
            .unwrap()
            .is_none(),
        "unknown account must have no active cooldown"
    );

    let db_path = dir.path().join("state.db");
    assert_eq!(
        schema_version(&db_path),
        10,
        "schema_version must be 10 with no accounts/policy config"
    );
}
