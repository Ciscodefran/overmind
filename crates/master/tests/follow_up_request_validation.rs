//! Acceptance integration tests for Issue #86 — the Follow-up Request
//! Stage Output Contract. Walks the full AC matrix end-to-end through
//! `overmind::plan_gate::run_plan_stage`, using inline `InjectedRunner`
//! and `InjectedWorkpadStore` stubs because both `FakeStageRunner`
//! (D-IMP10) and `FakeWorkpadStore` are `#[cfg(test)]`-gated in the
//! master crate and invisible to integration tests. This file exercises
//! the PUBLIC API surface that #87 will consume.

use anyhow::{Context, Result};
use async_trait::async_trait;
use overmind::plan_gate::{run_plan_stage, GateOutcome, StageRunner};
use overmind::stage::{
    FollowUpKind, FollowUpRequest, ReasonCode, StageId, StageOutput, StageStatus,
};
use overmind::state::{JobRow, StateStore};
use overmind::workflow::RenderedStage;
use overmind::workpad::{extract_json_block, WorkpadComment, WorkpadStore};
use std::io::Write;

struct InjectedRunner(StageOutput);

#[async_trait]
impl StageRunner for InjectedRunner {
    async fn run_stage(&self, _stage_id: &str, _stage: &RenderedStage) -> Result<StageOutput> {
        Ok(self.0.clone())
    }
}

/// Integration-test equivalent of the in-crate `FakeWorkpadStore` —
/// mirrors the find/create/update/comment_count semantics so the AC
/// assertions (`comment_count == 1` after a Blocked outcome) can be
/// expressed here without touching the production API.
#[derive(Default)]
struct InjectedWorkpadStore {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl InjectedWorkpadStore {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
    fn comment_count(&self, issue: u64) -> usize {
        usize::from(self.inner.lock().unwrap().contains_key(&issue))
    }
}

#[async_trait]
impl WorkpadStore for InjectedWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .context("inject: update of unknown Workpad")?;
        c.body = body.to_string();
        Ok(())
    }
}

const VALID_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test --workspace\"\n---\n# docs\n";

struct Fx {
    _dir: tempfile::TempDir,
    repo_path: std::path::PathBuf,
    store: InjectedWorkpadStore,
    state: StateStore,
}

async fn fixture() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let repo_path = dir.path().to_path_buf();
    let mut f = std::fs::File::create(repo_path.join("OVERMIND_WORKFLOW.md")).unwrap();
    f.write_all(VALID_WF.as_bytes()).unwrap();
    let url = format!("sqlite://{}", repo_path.join("state.db").display());
    let state = StateStore::open(&url).await.unwrap();
    let row = JobRow {
        job_id: "job-86".into(),
        attempt_id: "job-86-1".into(),
        issue_number: 86,
        state: "claimed".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "plan".into(),
        workpad_comment_id: "1001".into(),
        created_at: "2026-05-25T00:00:00Z".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: None,
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    };
    state.claim_job(&row).await.unwrap();
    let store = InjectedWorkpadStore::new();
    store
        .create(86, "## Overmind Workpad\nclaimed")
        .await
        .unwrap();
    Fx {
        _dir: dir,
        repo_path,
        store,
        state,
    }
}

fn injected_with_follow_ups(follow_ups: Vec<FollowUpRequest>) -> StageOutput {
    StageOutput {
        stage: StageId::Plan,
        status: StageStatus::Success,
        summary: "s".into(),
        evidence: vec![],
        next_action: "n".into(),
        follow_up_requests: follow_ups,
        workpad_update: serde_json::json!({}),
        error: None,
    }
}

async fn run(fx: &Fx, runner: &dyn StageRunner) -> GateOutcome {
    run_plan_stage(
        86,
        &fx.repo_path,
        "Ciscodefran/overmind",
        "main",
        runner,
        &fx.store,
        &fx.state,
    )
    .await
    .expect("infra ok")
}

async fn workpad_json(fx: &Fx) -> serde_json::Value {
    let wp = fx.store.find(86).await.unwrap().expect("workpad");
    serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap()
}

#[tokio::test]
async fn ac1_well_formed_blocking_follow_up_blocks_parent_without_github_issue() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::Blocking,
        title: "ship #99 first".to_string(),
        body: "Required dependency.\nDepends-on: #99".to_string(),
        labels: vec!["dependency".to_string()],
        blocks_current_job: true,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(
        g,
        GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
    );
    let v = workpad_json(&fx).await;
    assert_eq!(v["state"], "blocked");
    assert_eq!(v["reason"], "blocking_dependency_unresolved");
    assert!(
        v.get("follow_up_issue_number").is_none(),
        "no follow-up issue created: {v}"
    );
}

#[tokio::test]
async fn ac1_well_formed_non_blocking_follow_up_proceeds_and_is_carried_forward() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "clean up later".to_string(),
        body: "Free-form non-blocking body.\nDepends-on: #42, owner/repo#7".to_string(),
        labels: vec!["tech-debt".to_string()],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Proceed);
    let v = workpad_json(&fx).await;
    assert_eq!(v["state"], "planning");
    let arr = v["non_blocking_follow_ups"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "clean up later");
    assert_eq!(arr[0]["labels"], serde_json::json!(["tech-debt"]));
    assert_eq!(
        arr[0]["depends_on"],
        serde_json::json!(["#42", "owner/repo#7"])
    );
}

#[tokio::test]
async fn ac2_empty_title_rejected_with_typed_sub_reason_in_offending() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "  ".to_string(),
        body: "fine".to_string(),
        labels: vec![],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
    let v = workpad_json(&fx).await;
    assert_eq!(v["reason"], "invalid_follow_up_request");
    let off = v["offending"].as_str().unwrap();
    assert!(off.contains("empty_title"), "typed sub-reason: {off}");
}

#[tokio::test]
async fn ac2_empty_body_rejected_with_typed_sub_reason() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "ok".to_string(),
        body: "   ".to_string(),
        labels: vec![],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
    let v = workpad_json(&fx).await;
    let off = v["offending"].as_str().unwrap();
    assert!(off.contains("empty_body"), "typed sub-reason: {off}");
}

#[tokio::test]
async fn ac2_unsafe_label_rejected_with_typed_sub_reason() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "ok".to_string(),
        body: "ok".to_string(),
        labels: vec!["good".to_string(), "bad,csv".to_string()],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
    let v = workpad_json(&fx).await;
    let off = v["offending"].as_str().unwrap();
    assert!(off.contains("unsafe_label"), "typed sub-reason: {off}");
    assert!(
        off.contains("[0]"),
        "names the offending follow-up index: {off}"
    );
}

#[tokio::test]
async fn ac2_malformed_dependency_hint_rejected_with_typed_sub_reason() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "ok".to_string(),
        body: "Some context.\nDepends-on: #foo".to_string(),
        labels: vec![],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
    let v = workpad_json(&fx).await;
    let off = v["offending"].as_str().unwrap();
    assert!(
        off.contains("malformed_dependency_hint"),
        "typed sub-reason: {off}"
    );
}

#[tokio::test]
async fn ac3_blocking_follow_up_drives_parent_blocked_without_github_call() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::Blocking,
        title: "blocker".to_string(),
        body: "free-form body".to_string(),
        labels: vec![],
        blocks_current_job: true,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(
        g,
        GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
    );
    let v = workpad_json(&fx).await;
    assert_eq!(v["state"], "blocked");
    assert_eq!(
        fx.store.comment_count(86),
        1,
        "exactly one Workpad, no follow-up GitHub issue side-effect"
    );
}

#[tokio::test]
async fn ac4_non_blocking_carry_forward_does_not_change_parent_state() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![FollowUpRequest {
        kind: FollowUpKind::NonBlocking,
        title: "log later".to_string(),
        body: "free-form body".to_string(),
        labels: vec!["nb".to_string()],
        blocks_current_job: false,
    }]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Proceed);
    let row = fx.state.find_job_by_issue(86).await.unwrap().unwrap();
    assert_eq!(row.state, "planning");
    let v = workpad_json(&fx).await;
    assert_eq!(v["state"], "planning");
    let arr = v["non_blocking_follow_ups"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "log later");
}

#[tokio::test]
async fn ac6_multiple_non_blocking_follow_ups_are_all_carried_forward_in_order() {
    let fx = fixture().await;
    let out = injected_with_follow_ups(vec![
        FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "first".to_string(),
            body: "body1".to_string(),
            labels: vec![],
            blocks_current_job: false,
        },
        FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "second".to_string(),
            body: "body2\nblocked-by: #42".to_string(),
            labels: vec!["nb".to_string()],
            blocks_current_job: false,
        },
        FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "third".to_string(),
            body: "body3\nDepends-on: owner/repo#7".to_string(),
            labels: vec![],
            blocks_current_job: false,
        },
    ]);
    let runner = InjectedRunner(out);
    let g = run(&fx, &runner).await;
    assert_eq!(g, GateOutcome::Proceed);
    let v = workpad_json(&fx).await;
    let arr = v["non_blocking_follow_ups"].as_array().unwrap();
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["title"], "first");
    assert_eq!(arr[1]["title"], "second");
    assert_eq!(arr[1]["depends_on"], serde_json::json!(["#42"]));
    assert_eq!(arr[2]["title"], "third");
    assert_eq!(arr[2]["depends_on"], serde_json::json!(["owner/repo#7"]));
}
