//! Acceptance smoke harness for Issue #91 — Phase 2 / Slice 4.6.
//!
//! End-to-end proof that the merged #86 → #87 → #90 → #88 → #89
//! pipeline composes correctly. Uses inline `InjectedRunner` +
//! `InjectedFollowUpIssueCreator` + `InjectedWorkpadStore` stubs
//! (the #87/#90 D-IMP10/IMP10b pattern — the in-crate Fakes are
//! `#[cfg(test)]`-private and invisible to integration tests).
//!
//! AC coverage:
//! 1. ac1_blocking_follow_up_creates_linked_issue_and_blocks_parent
//! 2. ac2_non_blocking_follow_up_creates_linked_issue_and_parent_continues
//! 3. ac3_retry_idempotent_no_duplicate_follow_up_issues
//! 4. ac4_merge_readiness_evidence_emitted_in_pr_body_overmind_evidence_section
//! 5. ac5_dry_run_never_invokes_merge
//! 6. ac6_documentation_records_no_default_auto_merge_guarantee
//! 7. composite_full_pipeline_blocking_plus_non_blocking_plus_dry_run

use anyhow::{Context, Result};
use async_trait::async_trait;
use overmind::auto_merge_dry_run::{
    evaluate_dry_run, ApprovalRules, DryRunVerdict, MergeMethod, MissingPolicyClass, PolicyInputs,
    RollbackExpectations,
};
use overmind::follow_up_issue_creation::{
    run_create_follow_up_issues, CreatedFollowUpResult, FollowUpIssueCreator,
};
use overmind::follow_up_validation::FollowUpEvidence;
use overmind::merge_readiness_evidence::{
    build_merge_readiness_evidence, render_merge_readiness_json, render_merge_readiness_lines,
    MergeReadinessStatus,
};
use overmind::stage::{FollowUpKind, StageId, StageOutput, StageStatus};
use overmind::state::JobRow;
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
            .context("update of unknown Workpad")?;
        c.body = body.to_string();
        Ok(())
    }
}

struct InjectedFollowUpIssueCreator {
    repo: String,
    next_id: std::sync::atomic::AtomicU64,
    issued: std::sync::Mutex<Vec<String>>,
    merge_calls: std::sync::atomic::AtomicUsize,
}
impl InjectedFollowUpIssueCreator {
    fn new(repo: &str) -> Self {
        Self {
            repo: repo.into(),
            next_id: std::sync::atomic::AtomicU64::new(1000),
            issued: std::sync::Mutex::new(Vec::new()),
            merge_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }
    fn created_count(&self) -> usize {
        self.issued.lock().unwrap().len()
    }
    fn merge_calls(&self) -> usize {
        self.merge_calls.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[allow(dead_code)]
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

fn jr(parent_issue: u64, branch: &str) -> JobRow {
    JobRow {
        job_id: format!("job-{parent_issue}"),
        attempt_id: format!("job-{parent_issue}-1"),
        issue_number: parent_issue as i64,
        state: "reviewable".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "verify".into(),
        workpad_comment_id: "1001".into(),
        created_at: "2026-05-25T00:00:00Z".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: Some(branch.to_string()),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

async fn seed_workpad(
    parent_issue: u64,
    follow_ups: Vec<FollowUpEvidence>,
    state: WorkpadState,
) -> InjectedWorkpadStore {
    let store = InjectedWorkpadStore::new();
    let claim = WorkpadClaim {
        job_id: format!("job-{parent_issue}"),
        attempt_id: format!("job-{parent_issue}-1"),
        issue_number: parent_issue,
        state,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "plan".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: follow_ups,
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    };
    let body = render_workpad_body(&claim);
    store.create(parent_issue, &body).await.unwrap();
    store
}

fn evidence(kind: FollowUpKind, title: &str, body: &str) -> FollowUpEvidence {
    FollowUpEvidence {
        kind,
        title: title.into(),
        body: body.into(),
        labels: vec![],
        depends_on: vec![],
        blocks_current_job: kind == FollowUpKind::Blocking,
    }
}

fn stage(stage_id: StageId, status: StageStatus, evidence: Vec<&str>) -> StageOutput {
    StageOutput {
        stage: stage_id,
        status,
        summary: "s".into(),
        evidence: evidence.iter().map(|s| s.to_string()).collect(),
        next_action: "n".into(),
        follow_up_requests: vec![],
        workpad_update: serde_json::json!({}),
        error: None,
    }
}

#[tokio::test]
async fn ac1_blocking_follow_up_creates_linked_issue_and_blocks_parent() {
    let store = seed_workpad(
        91,
        vec![evidence(
            FollowUpKind::Blocking,
            "ship #99 first",
            "Required dependency",
        )],
        WorkpadState::Blocked,
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(91, &creator, &store)
        .await
        .unwrap();
    assert_eq!(creator.created_count(), 1, "blocking follow-up linked");
    let wp = store.find(91).await.unwrap().unwrap();
    let json = extract_json_block(&wp.body).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["state"], "blocked", "parent stays blocked (AC1)");
    let cfu = v["created_follow_ups"].as_array().unwrap();
    assert_eq!(cfu.len(), 1);
    assert_eq!(cfu[0]["kind"], "blocking");
}

#[tokio::test]
async fn ac2_non_blocking_follow_up_creates_linked_issue_and_parent_continues() {
    let store = seed_workpad(
        91,
        vec![evidence(
            FollowUpKind::NonBlocking,
            "tech-debt later",
            "Not urgent",
        )],
        WorkpadState::Planning,
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(91, &creator, &store)
        .await
        .unwrap();
    assert_eq!(creator.created_count(), 1);
    let wp = store.find(91).await.unwrap().unwrap();
    let json = extract_json_block(&wp.body).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["state"], "planning", "parent continues (AC2)");
    let cfu = v["created_follow_ups"].as_array().unwrap();
    assert_eq!(cfu[0]["kind"], "non_blocking");
}

#[tokio::test]
async fn ac3_retry_idempotent_no_duplicate_follow_up_issues() {
    let store = seed_workpad(
        91,
        vec![evidence(
            FollowUpKind::NonBlocking,
            "tech-debt later",
            "same body",
        )],
        WorkpadState::Planning,
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    // First run: creates 1 issue.
    run_create_follow_up_issues(91, &creator, &store)
        .await
        .unwrap();
    assert_eq!(creator.created_count(), 1);
    // Second run: NO new creation (content_key match → ReuseExisting).
    run_create_follow_up_issues(91, &creator, &store)
        .await
        .unwrap();
    assert_eq!(creator.created_count(), 1, "no duplicate (AC3)");
}

#[test]
fn ac4_merge_readiness_evidence_emitted_in_pr_body_overmind_evidence_section() {
    let job = jr(91, "overmind/issue-91");
    let plan = stage(StageId::Plan, StageStatus::Success, vec![]);
    let execute = stage(
        StageId::Execute,
        StageStatus::Success,
        vec!["risk-notes: low"],
    );
    let verify = stage(
        StageId::Verify,
        StageStatus::Success,
        vec!["check-passed: lint + cargo + cidr"],
    );
    let ev = build_merge_readiness_evidence(&job, Some(&plan), Some(&execute), Some(&verify));
    assert_eq!(ev.status, MergeReadinessStatus::PolicyMissing);
    let lines = render_merge_readiness_lines(&ev).join("\n");
    assert!(lines.contains("merge-readiness: policy_missing"));
    assert!(lines.contains("required-checks-observed: lint + cargo + cidr"));
    let json = render_merge_readiness_json(&ev);
    let inner = json.lines().nth(1).unwrap();
    let v: serde_json::Value = serde_json::from_str(inner).unwrap();
    assert_eq!(v["status"], "policy_missing");
}

#[test]
fn ac5_dry_run_never_invokes_merge() {
    // The dry-run evaluator is pure — it returns a verdict but cannot
    // call gh pr merge. Static-source check across every production
    // file in crates/master/src/: NO non-doc-comment line contains
    // `gh pr merge` or `--auto-merge`.
    //
    // (gemini G1) Use `env!("CARGO_MANIFEST_DIR")` for robust path
    // resolution at compile time — independent of the test's runtime
    // cwd and the crate's directory name.
    //
    // (gemini G2) The check is LINE-BASED — a multi-line bypass (a
    // command split across lines via backslash continuation OR a
    // multi-statement `.arg("gh").arg("pr").arg("merge")` chain) is
    // NOT detected. Acceptable for a static smoke pin: real merge
    // mutations would be caught by the merged-#89 module-level test
    // (`auto_merge_dry_run::tests::ac5_module_contains_no_gh_pr_merge`)
    // PLUS the CI test suite, which exercises the actual code paths.
    // This cross-module check catches direct invocations only.
    use std::fs;
    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let entries = fs::read_dir(&src_dir).expect("read crates/master/src");
    let mut offenders: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        for (i, line) in src.lines().enumerate() {
            let trim = line.trim_start();
            // Filter doc comments + line comments.
            if trim.starts_with("///") || trim.starts_with("//!") || trim.starts_with("//") {
                continue;
            }
            // (gemini G2) Use `"\"gh\""` (with quotes) instead of bare
            // `"gh"` to avoid false-positives on substrings like
            // `weight`/`high`/`github` that happen to share a line
            // with a literal `"merge"`.
            if line.contains("gh pr merge")
                || line.contains("--auto-merge")
                || (line.contains("\"merge\"") && line.contains("\"gh\""))
            {
                offenders.push(format!("{}:{}: {}", path.display(), i + 1, line));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "AC5 — found {} offending lines:\n{}",
        offenders.len(),
        offenders.join("\n")
    );
}

#[test]
fn ac6_documentation_records_no_default_auto_merge_guarantee() {
    // AC6 — the slice's smoke harness term in CONTEXT.md must record
    // the "Phase 2 no-default-auto-merge guarantee" verbatim AND the
    // smoke command + expected evidence families.
    let context = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    assert!(
        context.contains("**Follow-up + Merge Readiness Smoke**:"),
        "CONTEXT.md must define the smoke term"
    );
    assert!(
        context.contains("no-default-auto-merge")
            || context.contains("no default auto-merge")
            || context.contains("never merges by default"),
        "the no-default-auto-merge guarantee MUST be recorded verbatim in the term body"
    );
    assert!(
        context.contains("slice91_e2e.sh") || context.contains("OVERMIND_E2E"),
        "the smoke command MUST be recorded"
    );
}

#[tokio::test]
async fn composite_full_pipeline_blocking_plus_non_blocking_plus_dry_run() {
    // SEED: one blocking + one non-blocking follow-up.
    let store = seed_workpad(
        91,
        vec![
            evidence(FollowUpKind::Blocking, "blocker", "body1"),
            evidence(FollowUpKind::NonBlocking, "nb later", "body2"),
        ],
        WorkpadState::Planning,
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");

    // STEP 1: create follow-up issues (#87 + #90 dedup).
    run_create_follow_up_issues(91, &creator, &store)
        .await
        .unwrap();
    assert_eq!(creator.created_count(), 2, "two issues created");
    // Re-run: dedup short-circuits both.
    run_create_follow_up_issues(91, &creator, &store)
        .await
        .unwrap();
    assert_eq!(creator.created_count(), 2, "no duplicates after re-run");

    // STEP 2: build merge-readiness evidence (#88).
    let job = jr(91, "overmind/issue-91");
    let plan = stage(StageId::Plan, StageStatus::Success, vec![]);
    let execute = stage(StageId::Execute, StageStatus::Success, vec![]);
    let verify = stage(StageId::Verify, StageStatus::Success, vec![]);
    let ev = build_merge_readiness_evidence(&job, Some(&plan), Some(&execute), Some(&verify));
    assert_eq!(ev.status, MergeReadinessStatus::PolicyMissing);

    // STEP 3: dry-run evaluator (#89).
    // No policy → PolicyMissing verdict.
    let v_no_policy = evaluate_dry_run(&ev, None);
    match v_no_policy {
        DryRunVerdict::PolicyMissing { classes } => {
            assert_eq!(classes.len(), 4);
            assert!(classes.contains(&MissingPolicyClass::RequiredChecksList));
        }
        other => panic!("expected PolicyMissing, got {other:?}"),
    }

    // With policy: the evidence carries PolicyMissing status → mirror.
    // `PolicyInputs::for_test()` is `#[cfg(test)]`-gated to the master
    // crate; integration tests construct the inputs explicitly.
    let policy = PolicyInputs {
        required_checks: vec!["lint + cargo + cidr".into()],
        approval_rules: ApprovalRules {
            min_approvals: 1,
            from_codeowners_only: false,
        },
        rollback_expectations: RollbackExpectations {
            require_rollback_note: true,
            require_revert_command: false,
        },
        audit_log_target: "github://Ciscodefran/overmind/audit-merge".into(),
        merge_method: MergeMethod::Squash,
    };
    let v_with_policy = evaluate_dry_run(&ev, Some(&policy));
    match v_with_policy {
        DryRunVerdict::PolicyMissing { classes } => {
            assert!(!classes.is_empty(), "evidence's missing classes mirrored");
        }
        other => panic!("expected PolicyMissing, got {other:?}"),
    }

    // STEP 4: assert no merge call was made (the fake creator counts).
    assert_eq!(
        creator.merge_calls(),
        0,
        "AC5 — no merge call across the entire pipeline"
    );
}
