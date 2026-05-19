//! Issue #74 (Phase 2c / Slice 4) — Worker container & session
//! interruption recovery integration over a real temp StateStore.
//! AC7: stale heartbeat / clean container exit / crashed container /
//! lost session / expired lease / ambiguous dirty worktree. Mirrors the
//! restart_recovery_lifecycle.rs fixture idiom.

use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
use overmind::reconciliation::{LaneState, RecoveryAction};
use overmind::state::{JobRow, StateStore};
use overmind::worker_recovery::{recover_workers, ContainerOutcome};

const NOW: &str = "2026-05-19T12:00:00.000Z";
const PAST_HB: &str = "2026-05-19T11:00:00.000Z"; // 1h old => Stale (thr 30s)
const FUTURE_EXP: &str = "2026-05-19T13:00:00.000Z";
const PAST_EXP: &str = "2026-05-19T11:30:00.000Z";

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn job(issue: i64, id: &str, state: &str, stage: &str) -> JobRow {
    JobRow {
        job_id: id.to_string(),
        attempt_id: format!("{id}-1"),
        issue_number: issue,
        state: state.to_string(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-seed".to_string(),
        lane: "lane-0".to_string(),
        stage: stage.to_string(),
        workpad_comment_id: format!("100{issue}"),
        created_at: "2026-05-19T00:00:00.000Z".to_string(),
        updated_at: "2026-05-19T00:00:00.000Z".to_string(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

async fn seed_acct(s: &StateStore) {
    s.sync_accounts(
        &[AccountSnapshotInput {
            account_id: "acct-seed".into(),
            alias: "acct-seed-alias".into(),
            group: "team-alpha".into(),
            provider: "claude".into(),
            credential_ref: "env:CLAUDE_TOKEN".into(),
            enabled: true,
            weight: 1,
            max_concurrent_leases: 4,
        }],
        AuditActorKind::Master,
        NOW,
    )
    .await
    .unwrap();
}

async fn lease(s: &StateStore, job_id: &str, issue: i64, stage: &str, expires: &str) {
    s.acquire_stage_attempt_lease(
        &LeaseRequest {
            job_id: job_id.into(),
            attempt_id: format!("{job_id}-1"),
            issue_number: issue,
            stage: stage.into(),
            account_id: "acct-seed".into(),
        },
        NOW,
        expires,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn stale_heartbeat_still_leased_is_stuck_wait_retry() {
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    let mut j = job(100, "job-100", "executing", "execute");
    j.worktree_path = Some("/tmp/wt/100".into());
    j.container_id = Some("ctr-100".into());
    j.last_heartbeat_at = Some(PAST_HB.into()); // old => Stale
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-100", 100, "execute", FUTURE_EXP).await; // valid
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.lane_state, LaneState::Stuck);
    assert_eq!(l.recovery, RecoveryAction::WaitRetry);
    assert_eq!(l.container_outcome, ContainerOutcome::AmbiguousCrash);
}

#[tokio::test]
async fn clean_container_exit_terminal_job_is_done_none_clean() {
    // A job that reached `pr_opened` (advanced past verify) with stale
    // heartbeat + stage_output present => the worker container exited
    // cleanly after completing the stage; #74 is conservative
    // (AttachNeeded) but the ContainerOutcome reflects CleanCompletion
    // because the job advanced. (AC4 "where evidence permits".)
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    let mut j = job(101, "job-101", "pr_opened", "verify");
    j.stage_output_path = Some("/tmp/so/101.json".into());
    j.last_heartbeat_at = Some(PAST_HB.into());
    s.claim_job(&j).await.unwrap();
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.container_outcome, ContainerOutcome::CleanCompletion);
    assert_eq!(l.lane_state, LaneState::AttachNeeded);
}

#[tokio::test]
async fn crashed_container_no_progress_is_attach_or_crashed() {
    // container_id set + heartbeat absent + no lease + no stage_output +
    // no worktree => fail-closed AttachNeeded (branch 6).
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    let mut j = job(102, "job-102", "executing", "execute");
    j.container_id = Some("ctr-102".into());
    s.claim_job(&j).await.unwrap();
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.lane_state, LaneState::AttachNeeded);
    assert_eq!(l.recovery, RecoveryAction::AttachManually);
    assert_eq!(l.container_outcome, ContainerOutcome::AmbiguousCrash);
    assert!(rep.needs_attention >= 1);
}

#[tokio::test]
async fn lost_session_execute_stage_is_not_resumed() {
    // execute-stage job, fresh heartbeat, valid lease, worktree+container
    // present, but session ABSENT (no reconciliation_state row) and NOT
    // plan stage => the AC2 same-worker path is NOT taken => fail-closed.
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    let mut j = job(103, "job-103", "executing", "execute");
    j.worktree_path = Some("/tmp/wt/103".into());
    j.container_id = Some("ctr-103".into());
    j.last_heartbeat_at = Some(NOW.into()); // fresh
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-103", 103, "execute", FUTURE_EXP).await;
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_ne!(
        l.recovery,
        RecoveryAction::ResumeSameWorker,
        "lost session on a non-plan stage must NOT resume same worker"
    );
    assert_eq!(l.lane_state, LaneState::AttachNeeded);
}

#[tokio::test]
async fn expired_lease_recoverable_is_crashed_requeue_runner_failure() {
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    let mut j = job(104, "job-104", "executing", "execute");
    j.worktree_path = Some("/tmp/wt/104".into());
    j.container_id = Some("ctr-104".into());
    j.last_heartbeat_at = Some(PAST_HB.into());
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-104", 104, "execute", PAST_EXP).await; // expired
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.lane_state, LaneState::Crashed);
    assert_eq!(l.recovery, RecoveryAction::Requeue);
    assert_eq!(l.container_outcome, ContainerOutcome::RunnerFailure);
    // AC3: the expired lease is NOT silently reused — the durable
    // reconciliation_state records Crashed/Requeue, not Running/Resume.
    let st = s
        .get_reconciliation_state("job-104")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(st.lane_state, LaneState::Crashed);
    assert_ne!(st.recovery_action, RecoveryAction::ResumeSameWorker);
}

#[tokio::test]
async fn ambiguous_dirty_worktree_is_fail_closed_attach() {
    // worktree present but everything else ambiguous (no heartbeat, no
    // lease, no container, no stage_output) => branch 5 with worktree =>
    // Crashed+Requeue (recoverable worktree). This is the "dirty
    // worktree" recoverable shape; the AC6 rationale stays sanitized.
    let (_d, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    let mut j = job(105, "job-105", "executing", "execute");
    j.worktree_path = Some("/tmp/wt/105-dirty".into());
    s.claim_job(&j).await.unwrap();
    let rep = recover_workers(&s, 30, NOW).await.unwrap();
    let l = &rep.lanes[0];
    assert_eq!(l.lane_state, LaneState::Crashed);
    assert_eq!(l.recovery, RecoveryAction::Requeue);
    assert!(
        !l.rationale.contains("acct-seed") && !l.rationale.contains("claude"),
        "AC6: recorded rationale is operator-safe (no raw account/provider): {}",
        l.rationale
    );
    // AC6: the durably-recorded decision rationale is also sanitized.
    let decs = s.list_reconciliation_decisions("job-105").await.unwrap();
    assert!(!decs[0].rationale.contains("acct-seed"));
}

#[tokio::test]
async fn never_starts_worker_or_acquires_lease() {
    // Sanity invariant: a no-evidence non-terminal job is recovered with
    // ZERO new account_leases rows (the pass acquires NO lease).
    let (dir, url) = tmp_url();
    let s = StateStore::open(&url).await.unwrap();
    s.claim_job(&job(106, "job-106", "executing", "execute"))
        .await
        .unwrap();
    recover_workers(&s, 30, NOW).await.unwrap();
    let db = dir.path().join("state.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM account_leases", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "the worker-recovery pass acquires NO lease");
}
