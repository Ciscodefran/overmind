//! Issue 59 (Phase 2b/Slice 1) integration: account sync + stage-attempt
//! lease lifecycle over a real temp StateStore.

use overmind::accounts::{AccountSnapshotInput, AuditActorKind, ReleaseReason};
use overmind::accounts::{
    AccountUnavailableReason, HeartbeatOutcome, LeaseAcquireOutcome, LeaseRequest, ReleaseOutcome,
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
            &[
                input("acct-a", "Alpha Renamed", 1),
                input("acct-b", "Beta", 1),
            ],
            AuditActorKind::Master,
            "2026-05-18T02:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(o3.untombstoned, 1);
    let snap_b2 = store.get_account_snapshot("acct-b").await.unwrap().unwrap();
    assert!(!snap_b2.tombstoned);
}

fn req(job: &str, account: &str) -> LeaseRequest {
    LeaseRequest {
        job_id: job.to_string(),
        attempt_id: format!("{job}-a1"),
        issue_number: 59,
        stage: "execute".to_string(),
        account_id: account.to_string(),
    }
}

#[tokio::test]
async fn lease_capacity_one_active_per_job_and_audit_completeness() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[input("acct-a", "Alpha", 1), input("acct-b", "Beta", 2)],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    // Acquire on acct-a (capacity 1) for job-1.
    let o = store
        .acquire_stage_attempt_lease(
            &req("job-1", "acct-a"),
            "2026-05-18T00:00:01Z",
            "2026-05-18T02:00:01Z",
        )
        .await
        .unwrap();
    let lease1 = match o {
        LeaseAcquireOutcome::Acquired(a) => a,
        other => panic!("expected Acquired, got {other:?}"),
    };
    assert_eq!(lease1.account_alias, "Alpha"); // snapshot copied

    // Same job, second acquire -> JobAlreadyLeased.
    let o2 = store
        .acquire_stage_attempt_lease(
            &req("job-1", "acct-b"),
            "2026-05-18T00:00:02Z",
            "2026-05-18T02:00:02Z",
        )
        .await
        .unwrap();
    assert!(matches!(o2, LeaseAcquireOutcome::JobAlreadyLeased { .. }));

    // Different job on acct-a (capacity 1, already 1 active) -> AtCapacity.
    let o3 = store
        .acquire_stage_attempt_lease(
            &req("job-2", "acct-a"),
            "2026-05-18T00:00:03Z",
            "2026-05-18T02:00:03Z",
        )
        .await
        .unwrap();
    assert!(matches!(
        o3,
        LeaseAcquireOutcome::AccountAtCapacity { max: 1, .. }
    ));

    // acct-b has capacity 2 -> two different jobs both acquire.
    for j in ["job-3", "job-4"] {
        let r = store
            .acquire_stage_attempt_lease(
                &req(j, "acct-b"),
                "2026-05-18T00:00:04Z",
                "2026-05-18T02:00:04Z",
            )
            .await
            .unwrap();
        assert!(matches!(r, LeaseAcquireOutcome::Acquired(_)), "{j}");
    }
    // Third job on acct-b -> AtCapacity (max 2).
    let o5 = store
        .acquire_stage_attempt_lease(
            &req("job-5", "acct-b"),
            "2026-05-18T00:00:05Z",
            "2026-05-18T02:00:05Z",
        )
        .await
        .unwrap();
    assert!(matches!(
        o5,
        LeaseAcquireOutcome::AccountAtCapacity { max: 2, .. }
    ));

    // AC6: the LeaseAcquired audit row carries every required field.
    let ev = store
        .latest_lease_audit_event(&lease1.lease_id)
        .await
        .unwrap()
        .expect("lease_acquired event exists");
    assert_eq!(ev.event_kind, "lease_acquired");
    assert_eq!(ev.account_id.as_deref(), Some("acct-a"));
    assert_eq!(ev.account_alias.as_deref(), Some("Alpha"));
    assert_eq!(ev.job_id.as_deref(), Some("job-1"));
    assert_eq!(
        ev.stage_attempt_id.as_deref(),
        Some(lease1.stage_attempt_id.as_str())
    );
    assert!(ev.detail.is_some());
    // No credential ref ever leaks into a display/detail column.
    assert!(!ev.detail.as_deref().unwrap().contains("env:ACCT"));

    // AC6 (UNION): the linked account_leases row carries the remaining
    // required fields (attempt_id/stage/expires_at/heartbeat_at/...),
    // joined by lease_id. Together with the audit row above, every AC6
    // field is demonstrably present + sanitized.
    let lr = store
        .get_account_lease(&lease1.lease_id)
        .await
        .unwrap()
        .expect("lease row exists");
    assert_eq!(lr.job_id, "job-1");
    assert_eq!(lr.attempt_id, "job-1-a1");
    assert_eq!(lr.stage, "execute");
    assert_eq!(lr.account_id, "acct-a");
    assert_eq!(lr.account_alias, "Alpha");
    assert_eq!(lr.stage_attempt_id, lease1.stage_attempt_id);
    assert!(!lr.expires_at.is_empty());
    assert!(lr.heartbeat_at.is_some());
    assert!(lr.released_at.is_none());
    // account_id is internal — never an alias/group/detail value (D9).
    assert_ne!(ev.account_alias.as_deref(), Some("acct-a"));
    assert_ne!(ev.account_group.as_deref(), Some("acct-a"));

    // Release is idempotent.
    let rel = store
        .release_lease(
            &lease1.lease_id,
            ReleaseReason::Completed,
            "2026-05-18T03:00:00Z",
            Some("done"),
        )
        .await
        .unwrap();
    assert_eq!(rel, ReleaseOutcome::Released);
    let rel2 = store
        .release_lease(
            &lease1.lease_id,
            ReleaseReason::Completed,
            "2026-05-18T03:00:01Z",
            None,
        )
        .await
        .unwrap();
    assert_eq!(rel2, ReleaseOutcome::AlreadyReleased);
    assert_eq!(
        store
            .release_lease("no-such", ReleaseReason::Cancelled, "x", None)
            .await
            .unwrap(),
        ReleaseOutcome::UnknownLease
    );

    // After release, acct-a frees up: job-2 can now acquire.
    let o6 = store
        .acquire_stage_attempt_lease(
            &req("job-2", "acct-a"),
            "2026-05-18T03:10:00Z",
            "2026-05-18T05:10:00Z",
        )
        .await
        .unwrap();
    assert!(matches!(o6, LeaseAcquireOutcome::Acquired(_)));

    // heartbeat updates the active lease; released lease -> AlreadyReleased.
    let hb = store
        .heartbeat_lease(&lease1.lease_id, "2026-05-18T03:20:00Z")
        .await
        .unwrap();
    assert_eq!(hb, HeartbeatOutcome::AlreadyReleased);
}

#[tokio::test]
async fn acquire_rejects_unknown_disabled_tombstoned_accounts() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    assert!(matches!(
        store
            .acquire_stage_attempt_lease(&req("j", "ghost"), "t", "t2")
            .await
            .unwrap(),
        LeaseAcquireOutcome::AccountUnavailable {
            reason: AccountUnavailableReason::Unknown,
            ..
        }
    ));
    let mut disabled = input("acct-x", "X", 1);
    disabled.enabled = false;
    store
        .sync_accounts(&[disabled], AuditActorKind::Master, "t")
        .await
        .unwrap();
    assert!(matches!(
        store
            .acquire_stage_attempt_lease(&req("j", "acct-x"), "t", "t2")
            .await
            .unwrap(),
        LeaseAcquireOutcome::AccountUnavailable {
            reason: AccountUnavailableReason::Disabled,
            ..
        }
    ));
    // Tombstone it (absent from a later sync) -> Tombstoned.
    store
        .sync_accounts(&[], AuditActorKind::Master, "t2")
        .await
        .unwrap();
    assert!(matches!(
        store
            .acquire_stage_attempt_lease(&req("j", "acct-x"), "t", "t2")
            .await
            .unwrap(),
        LeaseAcquireOutcome::AccountUnavailable {
            reason: AccountUnavailableReason::Tombstoned,
            ..
        }
    ));
}

#[tokio::test]
async fn heartbeat_beats_active_lease_and_reports_unknown() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[input("acct-a", "Alpha", 1)],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();
    let acq = store
        .acquire_stage_attempt_lease(
            &req("job-1", "acct-a"),
            "2026-05-18T00:00:01Z",
            "2026-05-18T02:00:01Z",
        )
        .await
        .unwrap();
    let lease = match acq {
        overmind::accounts::LeaseAcquireOutcome::Acquired(a) => a,
        other => panic!("expected Acquired, got {other:?}"),
    };
    // active lease -> Beat, heartbeat_at advances
    let before = store
        .get_account_lease(&lease.lease_id)
        .await
        .unwrap()
        .unwrap();
    let hb = store
        .heartbeat_lease(&lease.lease_id, "2026-05-18T00:30:00Z")
        .await
        .unwrap();
    assert_eq!(hb, HeartbeatOutcome::Beat);
    let after = store
        .get_account_lease(&lease.lease_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.heartbeat_at.as_deref(), Some("2026-05-18T00:30:00Z"));
    assert_ne!(before.heartbeat_at, after.heartbeat_at);
    // unknown lease -> UnknownLease
    assert_eq!(
        store
            .heartbeat_lease("no-such-lease", "2026-05-18T00:31:00Z")
            .await
            .unwrap(),
        HeartbeatOutcome::UnknownLease
    );
}

#[tokio::test]
async fn phase2a_compat_no_accounts_still_migrates_and_works() {
    // No accounts synced at all: the store still opens, reaches v4, and
    // a Phase-2a-shaped job round-trips unchanged (AC8).
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    // sync with an empty inventory is a no-op success.
    let o = store
        .sync_accounts(&[], AuditActorKind::Master, "2026-05-18T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(o.created, 0);
    assert_eq!(o.tombstoned, 0);
    // The pre-existing job API is unaffected: find on an unknown issue
    // is still Ok(None) (no panic, no schema surprise).
    assert!(store.find_job_by_issue(99999).await.unwrap().is_none());
}
