//! Issue #73 (Phase 2c / Slice 3) — Master Restart Recovery integration
//! over a real temp StateStore. Simulates master shutdown (a) between
//! stages, (b) after PR creation, (c) during an ambiguous GitHub update.
//! Mirrors the dispatch_lifecycle.rs fixture idiom (external-crate fakes).

use overmind::reconcile_guard::BoundedPrLookup;
use overmind::reconciliation::ReconciliationDecision;
use overmind::restart_recovery::{recover_on_restart, RecoveryAction73};
use overmind::state::{JobRow, StateStore};
use overmind::workpad::{
    render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState, WorkpadStore,
};

const NOW: &str = "2026-05-19T00:00:00.000Z";

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

fn job_row(issue: i64, job: &str, state: &str, stage: &str, pr: Option<&str>) -> JobRow {
    JobRow {
        job_id: job.to_string(),
        attempt_id: format!("{job}-att-1"),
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
        pr_number: pr.map(|p| p.to_string()),
        pr_url: pr.map(|_| "https://example/pr".to_string()),
        last_heartbeat_at: None,
    }
}

fn wp_claim(issue: u64, job: &str, state: WorkpadState) -> WorkpadClaim {
    WorkpadClaim {
        job_id: job.to_string(),
        attempt_id: format!("{job}-att-1"),
        issue_number: issue,
        state,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-seed".to_string(),
        lane: "lane-0".to_string(),
        stage: "plan".to_string(),
        updated_at: NOW.to_string(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: vec![],
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    }
}

struct FakeWp(
    std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    std::sync::atomic::AtomicU64,
);
impl FakeWp {
    fn new() -> Self {
        FakeWp(
            std::sync::Mutex::new(std::collections::HashMap::new()),
            std::sync::atomic::AtomicU64::new(1),
        )
    }
}
#[async_trait::async_trait]
impl WorkpadStore for FakeWp {
    async fn find(&self, issue: u64) -> anyhow::Result<Option<WorkpadComment>> {
        Ok(self.0.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> anyhow::Result<WorkpadComment> {
        let id = self
            .1
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.0.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> anyhow::Result<()> {
        let mut g = self.0.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .ok_or_else(|| anyhow::anyhow!("fake: update of unknown Workpad"))?;
        c.body = body.to_string();
        Ok(())
    }
}

struct CountingPrLookup {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    number: Option<String>,
}
#[async_trait::async_trait]
impl BoundedPrLookup for CountingPrLookup {
    async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.number.clone())
    }
}

fn count(db: &std::path::Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).expect("open db");
    conn.query_row(sql, [], |r| r.get(0)).expect("count query")
}

#[tokio::test]
async fn shutdown_between_stages_marks_resumable_stage_preserved() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .claim_job(&job_row(710, "job-710", "pending", "execute", None))
        .await
        .unwrap();
    let wp = FakeWp::new();
    wp.create(
        710,
        &render_workpad_body(&wp_claim(710, "job-710", WorkpadState::Pending)),
    )
    .await
    .unwrap();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let gh = CountingPrLookup {
        calls: calls.clone(),
        number: None,
    };
    let rep = recover_on_restart(&store, &wp, &gh, NOW).await.unwrap();
    assert_eq!(rep.total, 1);
    let j = &rep.jobs[0];
    assert_eq!(j.decision, ReconciliationDecision::Resume);
    assert_eq!(j.recovery, RecoveryAction73::ToPending);
    let row = store.find_job_by_issue(710).await.unwrap().unwrap();
    assert_eq!(row.state, "pending", "resumable");
    assert_eq!(row.stage, "execute", "stage NEVER moved backward/forward");
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        0,
        "the restart pass acquires NO lease"
    );
}

#[tokio::test]
async fn shutdown_after_pr_creation_marks_pr_opened_no_duplicate_pr() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .claim_job(&job_row(
            720,
            "job-720",
            "verifying",
            "verify",
            Some("4242"),
        ))
        .await
        .unwrap();
    let wp = FakeWp::new();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let gh = CountingPrLookup {
        calls: calls.clone(),
        number: None,
    };
    let rep = recover_on_restart(&store, &wp, &gh, NOW).await.unwrap();
    let j = &rep.jobs[0];
    assert_eq!(j.decision, ReconciliationDecision::Done);
    assert_eq!(j.recovery, RecoveryAction73::ToPrOpened);
    assert_eq!(rep.moved_to_pr_opened, 1);
    let row = store.find_job_by_issue(720).await.unwrap().unwrap();
    assert_eq!(row.state, "pr_opened");
    assert_eq!(
        row.pr_number.as_deref(),
        Some("4242"),
        "durable PR untouched — NO duplicate PR"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "DB-conclusive PR => NO bounded gh call"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "no lease acquired"
    );
}

#[tokio::test]
async fn shutdown_during_ambiguous_github_update_is_left_for_attach_with_guidance() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .claim_job(&job_row(730, "job-730", "pending", "plan", None))
        .await
        .unwrap();
    let wp = FakeWp::new();
    wp.create(
        730,
        &render_workpad_body(&wp_claim(730, "job-730", WorkpadState::Failed)),
    )
    .await
    .unwrap();
    let gh = CountingPrLookup {
        calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        number: None,
    };
    let rep = recover_on_restart(&store, &wp, &gh, NOW).await.unwrap();
    let j = &rep.jobs[0];
    assert_eq!(j.decision, ReconciliationDecision::PendingAttach);
    assert_eq!(j.recovery, RecoveryAction73::LeaveAsIs);
    assert_eq!(j.to_state, j.from_state);
    assert_eq!(j.from_state, "pending");
    assert!(
        j.rationale.to_lowercase().contains("operator") && j.rationale.contains("pending_attach"),
        "AC4 precise pending-attach + operator guidance: {}",
        j.rationale
    );
    assert!(
        !j.rationale.contains("acct-seed"),
        "rationale stays operator-safe (no raw account id): {}",
        j.rationale
    );
    assert_eq!(rep.needs_attention, 1);
    let row = store.find_job_by_issue(730).await.unwrap().unwrap();
    assert_eq!(
        row.state, "pending",
        "durable jobs.state NOT mutated (left for operator attach)"
    );
    assert_eq!(row.stage, "plan", "stage preserved");
}

#[tokio::test]
async fn recovered_jobs_keep_fixed_plan_execute_verify_stage() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    for (iss, job, stg) in [
        (740, "job-740", "plan"),
        (741, "job-741", "execute"),
        (742, "job-742", "verify"),
    ] {
        store
            .claim_job(&job_row(iss, job, "pending", stg, None))
            .await
            .unwrap();
    }
    let wp = FakeWp::new();
    for (iss, job) in [(740u64, "job-740"), (741, "job-741"), (742, "job-742")] {
        wp.create(
            iss,
            &render_workpad_body(&wp_claim(iss, job, WorkpadState::Pending)),
        )
        .await
        .unwrap();
    }
    let gh = CountingPrLookup {
        calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        number: None,
    };
    recover_on_restart(&store, &wp, &gh, NOW).await.unwrap();
    assert_eq!(
        store.find_job_by_issue(740).await.unwrap().unwrap().stage,
        "plan"
    );
    assert_eq!(
        store.find_job_by_issue(741).await.unwrap().unwrap().stage,
        "execute"
    );
    assert_eq!(
        store.find_job_by_issue(742).await.unwrap().unwrap().stage,
        "verify"
    );
}
