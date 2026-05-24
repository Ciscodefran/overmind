//! Issue #76 AC integration — the pending-attach guide for each closed
//! recovery reason, rendered into the SINGLE Workpad comment with the
//! canonical claim preserved and full sanitization.

use overmind::pending_attach::{
    extract_pending_attach_json, render_pending_attach_guides, PendingAttachGuide, RecoveryReason,
};
use overmind::reconciliation::{
    JobClaimState as C, LaneState as L, ReconciliationDecision as D, RecoveryAction as R,
};
use overmind::state::StateStore;
use overmind::workpad::{
    extract_json_block, render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState,
    WorkpadStore, WORKPAD_HEADING,
};

/// Local in-memory `WorkpadStore` for this integration crate (the
/// `#[cfg(test)] FakeWorkpadStore` in workpad.rs is not linkable here).
/// One optional comment per issue; `find` returns it, `create`/`update`
/// mutate it; never two comments for an issue.
#[derive(Default)]
struct InMemWorkpad {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next: std::sync::atomic::AtomicU64,
}
impl InMemWorkpad {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next: std::sync::atomic::AtomicU64::new(1),
        }
    }
    fn comment_count(&self, issue: u64) -> usize {
        usize::from(self.inner.lock().unwrap().contains_key(&issue))
    }
}
#[async_trait::async_trait]
impl WorkpadStore for InMemWorkpad {
    async fn find(&self, issue: u64) -> anyhow::Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> anyhow::Result<WorkpadComment> {
        let id = self
            .next
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> anyhow::Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .ok_or_else(|| anyhow::anyhow!("InMemWorkpad: update of unknown comment"))?;
        c.body = body.to_string();
        Ok(())
    }
}

fn tmp_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn jobrow(issue: i64, stage: &str) -> overmind::state::JobRow {
    overmind::state::JobRow {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        state: "blocked".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@abc".into(),
        workflow_hash: "abc".into(),
        account: "acct-secret-77".into(),
        lane: "lane-2".into(),
        stage: stage.into(),
        workpad_comment_id: format!("c{issue}"),
        created_at: "2026-05-20T00:00:00Z".into(),
        updated_at: "2026-05-20T00:00:00Z".into(),
        worktree_path: Some(format!("/w/{issue}")),
        container_id: Some("ctr-1".into()),
        stage_output_path: Some(format!("/w/{issue}/.overmind/out")),
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: Some("83".into()),
        pr_url: Some("https://github.com/o/r/pull/83".into()),
        last_heartbeat_at: None,
    }
}

fn recrow(issue: i64, d: D, r: R, l: L, c: C) -> overmind::state::ReconciliationStateRow {
    overmind::state::ReconciliationStateRow {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        claim_state: c,
        lane_state: l,
        decision: d,
        recovery_action: r,
        stage: "execute".into(),
        stage_attempt_id: Some("sa-3".into()),
        lease_id: Some("lease-secret".into()),
        cooldown_id: None,
        workpad_comment_id: Some(format!("c{issue}")),
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: Some("83".into()),
        pr_url: Some("https://github.com/o/r/pull/83".into()),
        worktree_path: Some(format!("/w/{issue}")),
        container_id: Some("ctr-1".into()),
        session_id: Some("tmux-1".into()),
        reconciled_at: "2026-05-20T00:01:00Z".into(),
        created_at: "2026-05-20T00:00:00Z".into(),
        updated_at: "2026-05-20T00:01:00Z".into(),
    }
}

fn wpclaim(issue: u64, state: WorkpadState) -> WorkpadClaim {
    WorkpadClaim {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        state,
        workflow_ref: "OVERMIND_WORKFLOW.md@abc".into(),
        workflow_hash: "abc".into(),
        account: "acct-secret-77".into(),
        lane: "lane-2".into(),
        stage: "execute".into(),
        updated_at: "2026-05-20T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: vec![],
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    }
}

async fn run_one(issue: i64, d: D, r: R, l: L, c: C) -> (PendingAttachGuide, String) {
    let (_dir, url) = tmp_db();
    let st = StateStore::open(&url).await.unwrap();
    st.claim_job(&jobrow(issue, "execute")).await.unwrap();
    st.upsert_reconciliation_state(&recrow(issue, d, r, l, c))
        .await
        .unwrap();
    let wp = InMemWorkpad::new();
    wp.create(
        issue as u64,
        &render_workpad_body(&wpclaim(issue as u64, WorkpadState::Blocked)),
    )
    .await
    .unwrap();
    let rep = render_pending_attach_guides(&st, &wp, "2026-05-20T00:02:00Z")
        .await
        .unwrap();
    assert_eq!(rep.total, 1);
    assert_eq!(rep.attached, 1);
    assert_eq!(rep.needs_attention, 1);
    let body = wp.find(issue as u64).await.unwrap().unwrap().body;
    // single comment, canonical claim preserved & still parseable.
    assert_eq!(wp.comment_count(issue as u64), 1);
    assert!(body.starts_with(WORKPAD_HEADING));
    let cv: serde_json::Value = serde_json::from_str(&extract_json_block(&body).unwrap()).unwrap();
    assert_eq!(cv["job_id"], format!("job-{issue}"));
    assert!(cv.get("recovery_reason").is_none());
    // Sanitization (adjudicated #76 plan defect 1): the account-leak
    // check is scoped to the #76-ADDED guide block — the canonical
    // Phase-2a claim block legitimately serializes `WorkpadClaim.account`
    // and is preserved verbatim (D7). The lease id is NEVER emitted
    // anywhere by #76, so its absence is a valid WHOLE-body check.
    let pj = extract_pending_attach_json(&body).expect("guide json present");
    assert!(!pj.contains("acct-"), "guide block account leak: {pj}");
    assert!(!body.contains("lease-secret"), "lease leak: {body}");
    let g: PendingAttachGuide = serde_json::from_str(&pj).unwrap();
    assert_eq!(g.account_group, "redacted");
    // human summary present.
    assert!(body.contains(&g.next_safe_action));
    (g, body)
}

#[tokio::test]
async fn ambiguous_restart_reason() {
    let (g, body) = run_one(101, D::Blocked, R::AttachManually, L::Pending, C::Ambiguous).await;
    assert_eq!(g.recovery_reason, RecoveryReason::AmbiguousRestart);
    assert!(body.contains("ambiguous_restart"));
}

#[tokio::test]
async fn partial_execute_reason() {
    let (g, body) = run_one(102, D::Requeue, R::Requeue, L::Crashed, C::Active).await;
    assert_eq!(g.recovery_reason, RecoveryReason::PartialExecute);
    assert!(body.contains("partial_execute"));
}

#[tokio::test]
async fn lost_session_reason() {
    let (g, body) = run_one(
        103,
        D::PendingAttach,
        R::AttachManually,
        L::AttachNeeded,
        C::Active,
    )
    .await;
    assert_eq!(g.recovery_reason, RecoveryReason::LostSession);
    assert!(body.contains("lost_session"));
}

#[tokio::test]
async fn stale_stage_output_reason() {
    let (g, body) = run_one(104, D::Requeue, R::Requeue, L::Retryable, C::Active).await;
    assert_eq!(g.recovery_reason, RecoveryReason::StaleStageOutput);
    assert!(body.contains("stale_stage_output"));
}

#[tokio::test]
async fn duplicate_pr_ambiguity_reason() {
    let (g, body) = run_one(105, D::Blocked, R::AttachManually, L::Pending, C::PrOpened).await;
    assert_eq!(g.recovery_reason, RecoveryReason::DuplicatePrAmbiguity);
    assert!(body.contains("duplicate_pr_ambiguity"));
}

#[tokio::test]
async fn manual_decision_required_reason() {
    let (g, body) = run_one(106, D::Failed, R::MarkFailed, L::Failed, C::Failed).await;
    assert_eq!(g.recovery_reason, RecoveryReason::ManualDecisionRequired);
    assert!(body.contains("manual_decision_required"));
}

#[tokio::test]
async fn existing_pending_blocked_pr_opened_states_remain_parseable() {
    // A guide appended to a pr_opened Workpad must not break the
    // canonical claim parse for any existing state.
    for ws in [
        WorkpadState::Pending,
        WorkpadState::Blocked,
        WorkpadState::PrOpened,
    ] {
        let body_in = render_workpad_body(&wpclaim(200, ws));
        let claim: WorkpadClaim =
            serde_json::from_str(&extract_json_block(&body_in).unwrap()).unwrap();
        let g = overmind::pending_attach::build_pending_attach_guide(
            &jobrow(200, "execute"),
            &recrow(200, D::Blocked, R::AttachManually, L::Pending, C::PrOpened),
        );
        let body_out =
            overmind::pending_attach::render_workpad_with_pending_attach(&claim, Some(&g));
        let cv: serde_json::Value =
            serde_json::from_str(&extract_json_block(&body_out).unwrap()).unwrap();
        assert_eq!(cv["state"], claim.state.as_str());
        assert_eq!(cv["job_id"], "job-200");
    }
}
