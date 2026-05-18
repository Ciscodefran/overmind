//! Issue 59 (Phase 2b/Slice 1) integration: account sync + stage-attempt
//! lease lifecycle over a real temp StateStore.

use overmind::accounts::{
    AccountSnapshotInput, AuditActorKind, ReleaseReason,
};
use overmind::state::StateStore;

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

fn input(id: &str, alias: &str, max: u32) -> AccountSnapshotInput {
    AccountSnapshotInput {
        account_id: id.to_string(),
        alias: alias.to_string(),
        group: "team-alpha".to_string(),
        provider: "claude".to_string(),
        credential_ref: "env:ACCT".to_string(),
        enabled: true,
        weight: 1,
        max_concurrent_leases: max,
    }
}

#[tokio::test]
async fn sync_creates_updates_and_tombstones_preserving_audit() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();

    // Initial sync: two accounts created.
    let o = store
        .sync_accounts(
            &[input("acct-a", "Alpha", 1), input("acct-b", "Beta", 1)],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(o.created, 2);
    assert_eq!(o.tombstoned, 0);

    // Re-sync: acct-a alias changed, acct-b removed -> tombstoned.
    let o2 = store
        .sync_accounts(
            &[input("acct-a", "Alpha Renamed", 1)],
            AuditActorKind::Master,
            "2026-05-18T01:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(o2.updated, 1);
    assert_eq!(o2.tombstoned, 1);

    // acct-b row still exists (tombstoned, not deleted) and audit
    // history is preserved (created + tombstoned events for acct-b).
    let snap_b = store.get_account_snapshot("acct-b").await.unwrap().unwrap();
    assert!(snap_b.tombstoned);
    let n_b = store.count_account_audit_events("acct-b").await.unwrap();
    assert!(n_b >= 2, "acct-b keeps created+tombstoned audit, got {n_b}");

    // Re-add acct-b -> untombstoned.
    let o3 = store
        .sync_accounts(
            &[input("acct-a", "Alpha Renamed", 1), input("acct-b", "Beta", 1)],
            AuditActorKind::Master,
            "2026-05-18T02:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(o3.untombstoned, 1);
    let snap_b2 = store.get_account_snapshot("acct-b").await.unwrap().unwrap();
    assert!(!snap_b2.tombstoned);
}
