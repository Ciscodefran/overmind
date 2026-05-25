//! Acceptance integration tests for Issue #87 — Master-owned Follow-up
//! Issue Creation. Walks the full AC matrix end-to-end through
//! `run_create_follow_up_issues`, using an inline `InjectedFollowUp
//! IssueCreator` and `InjectedWorkpadStore` because both fakes are
//! `#[cfg(test)]`-gated in the master crate.

use anyhow::{Context, Result};
use async_trait::async_trait;
use overmind::follow_up_issue_creation::{
    run_create_follow_up_issues, CreatedFollowUpResult, FollowUpIssueCreator,
};
use overmind::follow_up_validation::FollowUpEvidence;
use overmind::stage::FollowUpKind;
use overmind::workpad::{
    extract_json_block, render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState,
    WorkpadStore,
};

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

struct InjectedFollowUpIssueCreator {
    repo: String,
    next_id: std::sync::atomic::AtomicU64,
    issued: std::sync::Mutex<Vec<String>>, // captured bodies for assertions
}
impl InjectedFollowUpIssueCreator {
    fn new(repo: &str) -> Self {
        Self {
            repo: repo.into(),
            next_id: std::sync::atomic::AtomicU64::new(1000),
            issued: std::sync::Mutex::new(Vec::new()),
        }
    }
    fn issued_bodies(&self) -> Vec<String> {
        self.issued.lock().unwrap().clone()
    }
}

#[async_trait]
impl FollowUpIssueCreator for InjectedFollowUpIssueCreator {
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult> {
        let n = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = overmind::follow_up_issue_creation::render_issue_body(parent_issue, evidence);
        self.issued.lock().unwrap().push(body);
        Ok(CreatedFollowUpResult {
            issue_number: n,
            issue_url: format!("https://github.com/{}/issues/{}", self.repo, n),
            kind: evidence.kind,
        })
    }
}

async fn seed(parent_issue: u64, evidence: Vec<FollowUpEvidence>) -> InjectedWorkpadStore {
    let store = InjectedWorkpadStore::new();
    let claim = WorkpadClaim {
        job_id: format!("job-{parent_issue}"),
        attempt_id: format!("job-{parent_issue}-1"),
        issue_number: parent_issue,
        state: WorkpadState::Planning,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "plan".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: evidence,
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    };
    let body = render_workpad_body(&claim);
    store.create(parent_issue, &body).await.unwrap();
    store
}

async fn workpad_claim(store: &InjectedWorkpadStore, issue: u64) -> WorkpadClaim {
    let wp = store.find(issue).await.unwrap().unwrap();
    let json = extract_json_block(&wp.body).unwrap();
    serde_json::from_str(&json).unwrap()
}

#[tokio::test]
async fn ac1_blocking_follow_up_creates_a_linked_child_issue() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::Blocking,
            title: "ship #99 first".into(),
            body: "Required dependency.\nDepends-on: #99".into(),
            labels: vec!["dependency".into()],
            depends_on: vec!["#99".into()],
            blocks_current_job: true,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store)
        .await
        .unwrap();
    let claim = workpad_claim(&store, 87).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
    let cfu = &claim.created_follow_ups[0];
    assert_eq!(cfu.kind, FollowUpKind::Blocking);
    assert!(cfu.issue_url.starts_with("https://github.com/"));
    // The created issue body includes parent + AC + dep context.
    let body = &creator.issued_bodies()[0];
    assert!(body.contains("## Parent\n- #87"));
    assert!(body.contains("## What to build\nRequired dependency."));
    assert!(body.contains("## Blocked by\n- #99"));
}

#[tokio::test]
async fn ac2_non_blocking_creates_issue_and_parent_remains_recordable() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "clean up later".into(),
            body: "Free-form body.".into(),
            labels: vec!["tech-debt".into()],
            depends_on: vec![],
            blocks_current_job: false,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store)
        .await
        .unwrap();
    let claim = workpad_claim(&store, 87).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
    assert_eq!(claim.created_follow_ups[0].kind, FollowUpKind::NonBlocking);
    // Parent Workpad state is unchanged (still Planning, no Blocked).
    assert_eq!(claim.state, WorkpadState::Planning);
    assert!(claim.blocked.is_none());
}

#[tokio::test]
async fn ac3_workpad_records_kind_and_references() {
    let store = seed(
        87,
        vec![
            FollowUpEvidence {
                kind: FollowUpKind::Blocking,
                title: "b".into(),
                body: "body".into(),
                labels: vec![],
                depends_on: vec!["#10".into()],
                blocks_current_job: true,
            },
            FollowUpEvidence {
                kind: FollowUpKind::NonBlocking,
                title: "nb".into(),
                body: "body".into(),
                labels: vec![],
                depends_on: vec![],
                blocks_current_job: false,
            },
        ],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store)
        .await
        .unwrap();
    let claim = workpad_claim(&store, 87).await;
    assert_eq!(claim.created_follow_ups.len(), 2);
    assert_eq!(claim.created_follow_ups[0].source_index, 0);
    assert_eq!(claim.created_follow_ups[0].kind, FollowUpKind::Blocking);
    assert_eq!(claim.created_follow_ups[1].source_index, 1);
    assert_eq!(claim.created_follow_ups[1].kind, FollowUpKind::NonBlocking);
    // Workpad body has the Created Follow-Ups section.
    let wp = store.find(87).await.unwrap().unwrap();
    assert!(wp.body.contains("## Created Follow-Ups"));
}

#[tokio::test]
async fn ac4_blocking_follow_up_records_dep_context_in_created_issue_body() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::Blocking,
            title: "blocker".into(),
            body: "Body text\nDepends-on: #99".into(),
            labels: vec![],
            depends_on: vec!["#99".into()],
            blocks_current_job: true,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store)
        .await
        .unwrap();
    let body = &creator.issued_bodies()[0];
    assert!(body.contains("## Blocked by\n- #99"));
}

#[tokio::test]
async fn ac5_issue_body_has_four_sections_in_locked_order() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "Free prose.\n\n- [ ] AC1\n- [ ] AC2".into(),
            labels: vec![],
            depends_on: vec!["#5".into()],
            blocks_current_job: false,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store)
        .await
        .unwrap();
    let body = &creator.issued_bodies()[0];
    let parent = body.find("## Parent").unwrap();
    let what = body.find("## What to build").unwrap();
    let ac = body.find("## Acceptance criteria").unwrap();
    let blocked = body.find("## Blocked by").unwrap();
    assert!(parent < what && what < ac && ac < blocked, "section order");
    assert!(body.contains("- [ ] AC1"));
    assert!(body.contains("- [ ] AC2"));
}

#[tokio::test]
async fn ac6_idempotent_rerun_does_not_create_duplicate_issues() {
    let store = seed(
        87,
        vec![FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "body".into(),
            labels: vec![],
            depends_on: vec![],
            blocks_current_job: false,
        }],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(87, &creator, &store)
        .await
        .unwrap();
    run_create_follow_up_issues(87, &creator, &store)
        .await
        .unwrap();
    let claim = workpad_claim(&store, 87).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
}
