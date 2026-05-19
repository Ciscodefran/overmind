//! Issue #75 (Phase 2c / Slice 5) — stage-output trust integration over
//! a real temp StateStore. AC7: missing / malformed / stale /
//! mismatched-attempt / contradictory / trusted across Plan, Execute,
//! Verify. AC5: a contradiction durably records a reconciliation
//! decision. Mirrors the worker_recovery_lifecycle.rs fixture idiom.

use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
use overmind::reconciliation::{LaneState, ReconciliationDecision, RecoveryAction};
use overmind::stage_output_trust::{verify_stage_outputs, StageOutputTrust};
use overmind::state::{JobRow, StateStore};

const NOW: &str = "2026-05-19T12:00:00.000Z";

fn tmp() -> (tempfile::TempDir, String) {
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

fn write_artifact(base: &std::path::Path, stage: &str, json: &str) -> String {
    let stages = base.join("stages");
    std::fs::create_dir_all(&stages).unwrap();
    std::fs::write(stages.join(format!("{stage}.json")), json).unwrap();
    stages.to_string_lossy().to_string()
}

fn ok_output(stage: &str) -> String {
    format!(
        r#"{{"stage":"{stage}","status":"success","summary":"done",
           "evidence":["src/x.rs:1"],"next_action":"proceed",
           "follow_up_requests":[],"workpad_update":{{}},"error":null}}"#
    )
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

async fn lease(s: &StateStore, job_id: &str, issue: i64, stage: &str) {
    s.acquire_stage_attempt_lease(
        &LeaseRequest {
            job_id: job_id.into(),
            attempt_id: format!("{job_id}-1"),
            issue_number: issue,
            stage: stage.into(),
            account_id: "acct-seed".into(),
        },
        NOW,
        "2026-05-19T13:00:00.000Z",
    )
    .await
    .unwrap();
}

// --- AC7: missing, across Plan/Execute/Verify ---
#[tokio::test]
async fn missing_output_each_stage_is_missing() {
    for (issue, stage, st) in [
        (700, "plan", "planning"),
        (701, "execute", "executing"),
        (702, "verify", "verifying"),
    ] {
        let (_d, url) = tmp();
        let s = StateStore::open(&url).await.unwrap();
        let mut j = job(issue, &format!("job-{issue}"), st, stage);
        j.stage_output_path = Some("/no/such/stages".into());
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.jobs[0].trust, StageOutputTrust::Missing, "{stage}");
        assert!(rep.needs_attention >= 1);
    }
}

// --- AC7: malformed, across Plan/Execute/Verify ---
#[tokio::test]
async fn malformed_output_each_stage_is_invalid() {
    for (issue, stage, st) in [
        (703, "plan", "planning"),
        (704, "execute", "executing"),
        (705, "verify", "verifying"),
    ] {
        let (d, url) = tmp();
        let s = StateStore::open(&url).await.unwrap();
        let p = write_artifact(&d.path().join(format!("wt-{issue}")), stage, "{ broken");
        let mut j = job(issue, &format!("job-{issue}"), st, stage);
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.jobs[0].trust, StageOutputTrust::Invalid, "{stage}");
    }
}

// --- AC7: trusted, across Plan/Execute/Verify ---
#[tokio::test]
async fn trusted_output_each_stage_advances_without_rerun() {
    for (issue, stage, st) in [
        (706, "plan", "planning"),
        (707, "execute", "executing"),
        (708, "verify", "verifying"),
    ] {
        let (d, url) = tmp();
        let s = StateStore::open(&url).await.unwrap();
        seed_acct(&s).await;
        let p = write_artifact(
            &d.path().join(format!("wt-{issue}")),
            stage,
            &ok_output(stage),
        );
        let mut j = job(issue, &format!("job-{issue}"), st, stage);
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        lease(&s, &format!("job-{issue}"), issue, stage).await;
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.jobs[0].trust, StageOutputTrust::Trusted, "{stage}");
        assert_eq!(rep.jobs[0].decision, ReconciliationDecision::Proceed);
        // AC6: Trusted is RECORDED so #72/#73/#74 do not re-run the work.
        let recon = s
            .get_reconciliation_state(&format!("job-{issue}"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recon.decision, ReconciliationDecision::Proceed);
        assert_eq!(recon.stage, stage, "#75 never moves the stage");
    }
}

// --- AC7: mismatched attempt => Stale (must not advance), Execute ---
#[tokio::test]
async fn mismatched_attempt_execute_is_stale() {
    use overmind::reconciliation::JobClaimState;
    use overmind::state::ReconciliationStateRow;
    let (d, url) = tmp();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    let p = write_artifact(&d.path().join("wt-709"), "execute", &ok_output("execute"));
    let mut j = job(709, "job-709", "executing", "execute");
    j.stage_output_path = Some(p);
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-709", 709, "execute").await;
    s.upsert_reconciliation_state(&ReconciliationStateRow {
        job_id: "job-709".into(),
        attempt_id: "job-709-1".into(),
        issue_number: 709,
        claim_state: JobClaimState::Active,
        lane_state: LaneState::Running,
        decision: ReconciliationDecision::Resume,
        recovery_action: RecoveryAction::ResumeSameWorker,
        stage: "execute".into(),
        stage_attempt_id: Some("superseded-attempt".into()),
        lease_id: None,
        cooldown_id: None,
        workpad_comment_id: None,
        branch_name: None,
        pr_number: None,
        pr_url: None,
        worktree_path: None,
        container_id: None,
        session_id: None,
        reconciled_at: "2026-05-19T11:00:00.000Z".into(),
        created_at: "2026-05-19T11:00:00.000Z".into(),
        updated_at: "2026-05-19T11:00:00.000Z".into(),
    })
    .await
    .unwrap();
    let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
    assert_eq!(
        rep.jobs[0].trust,
        StageOutputTrust::Stale,
        "AC4/AC7: a superseded attempt's output must not advance"
    );
}

// --- AC7: stale timestamp => Stale, Plan (no lease => attempt
// Unknown, so the stale mtime fails closed; a Match artifact's old
// mtime is expected and stays Trusted — see the T2 pair
// stale_timestamp_without_match_is_stale /
// trusted_when_match_even_if_timestamp_stale). ---
#[tokio::test]
async fn stale_timestamp_no_lease_is_stale() {
    let (d, url) = tmp();
    let s = StateStore::open(&url).await.unwrap();
    let p = write_artifact(&d.path().join("wt-710"), "plan", &ok_output("plan"));
    let mut j = job(710, "job-710", "planning", "plan");
    j.stage_output_path = Some(p);
    s.claim_job(&j).await.unwrap();
    // NO lease is acquired => the orchestrator derives
    // AttemptIdentity::Unknown. With stale_threshold_seconds = 0 and a
    // NOW far in the future the just-written file's mtime is strictly
    // before the boundary (now - 0), so timeliness is Stale; because
    // attempt is NOT a positive Match the stale mtime fails closed.
    let far_future = "2099-01-01T00:00:00.000Z";
    let rep = verify_stage_outputs(&s, 0, far_future).await.unwrap();
    assert_eq!(
        rep.jobs[0].trust,
        StageOutputTrust::Stale,
        "AC7: a file older than the freshness boundary with no \
         current-attempt Match is Stale"
    );
}

// --- AC7 + AC5: contradictory (backward stage) records a decision, Verify ---
#[tokio::test]
async fn contradictory_verify_records_a_decision_and_is_operator_safe() {
    let (d, url) = tmp();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    // Job on `verify`; the verify.json artifact CLAIMS `plan` (backward).
    let p = write_artifact(&d.path().join("wt-711"), "verify", &ok_output("plan"));
    let mut j = job(711, "job-711", "verifying", "verify");
    j.stage_output_path = Some(p);
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-711", 711, "verify").await;
    let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
    let v = &rep.jobs[0];
    assert_eq!(v.trust, StageOutputTrust::Contradictory);
    assert_eq!(v.decision, ReconciliationDecision::PendingAttach);
    // AC5: a reconciliation decision is durably recorded.
    let decs = s.list_reconciliation_decisions("job-711").await.unwrap();
    assert_eq!(decs.len(), 1, "AC5: the contradiction is recorded");
    assert_eq!(decs[0].to_lane_state, LaneState::AttachNeeded);
    // AC6: the recorded rationale is operator-safe.
    assert!(
        !decs[0].rationale.contains("acct-seed")
            && !decs[0].rationale.to_lowercase().contains("credential")
            && !decs[0].rationale.contains("claude"),
        "operator-safe rationale: {}",
        decs[0].rationale
    );
}

// --- Invariant: #75 acquires NO lease, NEVER moves the stage. ---
#[tokio::test]
async fn verify_pass_acquires_no_lease_and_never_moves_stage() {
    let (dir, url) = tmp();
    let s = StateStore::open(&url).await.unwrap();
    let p = write_artifact(&dir.path().join("wt-712"), "plan", &ok_output("plan"));
    let mut j = job(712, "job-712", "planning", "plan");
    j.stage_output_path = Some(p);
    s.claim_job(&j).await.unwrap();
    verify_stage_outputs(&s, 3600, NOW).await.unwrap();
    let db = dir.path().join("state.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let leases: i64 = conn
        .query_row("SELECT COUNT(*) FROM account_leases", [], |r| r.get(0))
        .unwrap();
    assert_eq!(leases, 0, "#75 acquires NO lease");
    let stage: String = conn
        .query_row("SELECT stage FROM jobs WHERE job_id='job-712'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stage, "plan", "#75 never mutates JobRow.stage");
}
