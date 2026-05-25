//! Lane Claim orchestration — Issue #45.
//!
//! `claim_issue` ties the input gate together: load + render the
//! Workflow Manifest, then find-or-create the single Overmind Workpad
//! and persist the Lane Claim to durable state. Any Manifest problem
//! routes to a `blocked`/`invalid_workflow` Workpad and claims nothing
//! (no silent fallback).

use crate::state::{JobRow, StateStore};
use crate::workflow::{self, RenderVars, WorkflowError};
use crate::workpad::{
    render_workpad_body, BlockedInfo, WorkpadClaim, WorkpadState, WorkpadStore, WORKPAD_HEADING,
};
use anyhow::{Context, Result};
use std::path::PathBuf;

/// Inputs for one claim attempt (single account/lane, Phase 2a).
#[derive(Debug, Clone)]
pub struct ClaimRequest {
    /// The prepared local repo containing `OVERMIND_WORKFLOW.md`.
    pub repo_path: PathBuf,
    /// `owner/name` of the GitHub repo whose issue carries the Workpad.
    pub repo_slug: String,
    pub default_branch: String,
    pub issue_number: u64,
    pub account: String,
    pub lane: String,
}

/// The terminal state of `claim_issue`. Infra failures are `Err`.
#[derive(Debug)]
pub enum ClaimOutcome {
    Claimed { job_id: String, comment_id: String },
    Blocked { reason: String },
}

/// Infrastructure failure (gh/sqlite/io that is not a Manifest problem).
/// The CLI maps this to exit 1; an invalid Manifest is **not** this —
/// it is a successful `Blocked` outcome.
pub type ClaimError = anyhow::Error;

fn now() -> String {
    // Millis to match the crate's other RFC3339 producers
    // (protocol.rs / submit.rs) so durable timestamps are uniform.
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// `OVERMIND_WORKFLOW.md@<7-hex>` — stable, human-scannable workflow ref.
fn workflow_ref(hash: &str) -> String {
    format!("OVERMIND_WORKFLOW.md@{}", &hash[..hash.len().min(7)])
}

/// Write (find-or-create) the single Workpad with `body`. Guarantees
/// exactly one Workpad per issue: update if one exists, else create.
async fn upsert_workpad(
    store: &dyn WorkpadStore,
    issue: u64,
    body: &str,
) -> Result<String, ClaimError> {
    match store.find(issue).await.context("finding Workpad")? {
        Some(existing) => {
            store
                .update(issue, &existing.id, body)
                .await
                .context("updating Workpad")?;
            Ok(existing.id)
        }
        None => {
            let c = store
                .create(issue, body)
                .await
                .context("creating Workpad")?;
            Ok(c.id)
        }
    }
}

/// Route a Manifest failure to a `blocked`/`invalid_workflow` Workpad.
/// Claims nothing and never falls back to a default workflow.
async fn block_invalid_workflow(
    store: &dyn WorkpadStore,
    req: &ClaimRequest,
    err: &WorkflowError,
) -> Result<ClaimOutcome, ClaimError> {
    let claim = WorkpadClaim {
        job_id: "-".to_string(),
        attempt_id: "-".to_string(),
        issue_number: req.issue_number,
        state: WorkpadState::Blocked,
        workflow_ref: "-".to_string(),
        workflow_hash: "-".to_string(),
        account: "-".to_string(),
        lane: "-".to_string(),
        stage: "-".to_string(),
        updated_at: now(),
        last_heartbeat_at: None,
        blocked: Some(BlockedInfo {
            reason: err.reason_code().to_string(),
            // `detail()` (not `offending_field()`): for Template errors
            // only `detail()` carries the offending placeholder (e.g.
            // `not_a_var`); for Missing/Schema/Shape it still names the
            // file. The Workpad's `offending` must be actionable, so it
            // gets the file/field *and* the specific cause.
            offending: err.detail(),
            human_action: err.human_action(),
        }),
        non_blocking_follow_ups: vec![],
        follow_up_evidence: vec![],
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    };
    let body = render_workpad_body(&claim);
    debug_assert!(body.starts_with(WORKPAD_HEADING));
    upsert_workpad(store, req.issue_number, &body).await?;
    Ok(ClaimOutcome::Blocked {
        reason: err.reason_code().to_string(),
    })
}

/// The Phase 2a input gate. Load + render the Workflow Manifest, then
/// find-or-create the single Overmind Workpad and persist the Lane
/// Claim. Any Manifest problem → `blocked`/`invalid_workflow`, no claim,
/// no fallback. Returns `Err` only for real infrastructure failure
/// (`WorkflowError::Io`, gh, or sqlite).
pub async fn claim_issue(
    req: &ClaimRequest,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<ClaimOutcome, ClaimError> {
    let workflow_path = req.repo_path.join("OVERMIND_WORKFLOW.md");

    // 1. Load + shape-validate. Io is infra; everything else blocks.
    let loaded = match workflow::load(&workflow_path) {
        Ok(l) => l,
        Err(WorkflowError::Io { path, source }) => {
            return Err(anyhow::Error::new(source).context(format!("reading {}", path.display())))
        }
        Err(e) => return block_invalid_workflow(store, req, &e).await,
    };

    // 2. Render with the closed variable set. Generate the ids the
    //    render + claim need first.
    let job_id = uuid::Uuid::new_v4().to_string();
    let attempt_id = format!("{job_id}-1");
    let branch_name = format!("overmind/issue-{}", req.issue_number);
    let vars = RenderVars {
        issue_number: req.issue_number,
        repo: req.repo_slug.clone(),
        default_branch: req.default_branch.clone(),
        job_id: job_id.clone(),
        attempt_id: attempt_id.clone(),
        workflow_hash: loaded.hash.clone(),
        branch_name: branch_name.clone(),
    };
    if let Err(e) = workflow::render(&loaded, &vars) {
        // Template-invalid is still invalid_workflow: block, no claim.
        return block_invalid_workflow(store, req, &e).await;
    }

    // 3. Claimed: write the Workpad, then persist the Lane Claim.
    let ts = now();
    let wref = workflow_ref(&loaded.hash);
    let claim = WorkpadClaim {
        job_id: job_id.clone(),
        attempt_id: attempt_id.clone(),
        issue_number: req.issue_number,
        state: WorkpadState::Claimed,
        workflow_ref: wref.clone(),
        workflow_hash: loaded.hash.clone(),
        account: req.account.clone(),
        lane: req.lane.clone(),
        stage: "plan".to_string(),
        updated_at: ts.clone(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: vec![],
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    };
    let body = render_workpad_body(&claim);
    debug_assert!(body.starts_with(WORKPAD_HEADING));
    let comment_id = upsert_workpad(store, req.issue_number, &body).await?;

    state
        .claim_job(&JobRow {
            job_id: job_id.clone(),
            attempt_id,
            issue_number: req.issue_number as i64,
            state: "claimed".to_string(),
            workflow_ref: wref,
            workflow_hash: loaded.hash,
            account: req.account.clone(),
            lane: req.lane.clone(),
            stage: "plan".to_string(),
            workpad_comment_id: comment_id.clone(),
            created_at: ts.clone(),
            updated_at: ts,
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        })
        .await
        .context("persisting Lane Claim")?;

    Ok(ClaimOutcome::Claimed { job_id, comment_id })
}

#[cfg(test)]
mod claim_tests {
    use super::*;
    use crate::state::StateStore;
    use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
    use std::io::Write;

    const VALID: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: claude\n    prompt_template: \"Plan #{{ issue_number }} in {{ repo }}\"\n  - id: execute\n    runner: claude\n    prompt_template: \"Do #{{ issue_number }} on {{ branch_name }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test --workspace\"\n---\n# docs\n";

    struct Fx {
        _dir: tempfile::TempDir,
        repo_path: std::path::PathBuf,
        store: FakeWorkpadStore,
        state: StateStore,
    }

    async fn fixture(workflow_body: Option<&str>) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        if let Some(b) = workflow_body {
            let mut f = std::fs::File::create(repo_path.join("OVERMIND_WORKFLOW.md")).unwrap();
            f.write_all(b.as_bytes()).unwrap();
        }
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        Fx {
            _dir: dir,
            repo_path,
            store: FakeWorkpadStore::new(),
            state,
        }
    }

    fn req(repo_path: &std::path::Path) -> ClaimRequest {
        ClaimRequest {
            repo_path: repo_path.to_path_buf(),
            repo_slug: "Ciscodefran/overmind".to_string(),
            default_branch: "main".to_string(),
            issue_number: 45,
            account: "acct-1".to_string(),
            lane: "lane-0".to_string(),
        }
    }

    #[tokio::test]
    async fn valid_workflow_claims_and_writes_claimed_workpad() {
        let fx = fixture(Some(VALID)).await;
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .expect("infra ok");
        let (job_id, comment_id) = match out {
            ClaimOutcome::Claimed { job_id, comment_id } => (job_id, comment_id),
            ClaimOutcome::Blocked { reason } => panic!("unexpected blocked: {reason}"),
        };
        // Durable Lane Claim persisted.
        let row = fx.state.find_job_by_issue(45).await.unwrap().expect("row");
        assert_eq!(row.job_id, job_id);
        assert_eq!(row.state, "claimed");
        assert_eq!(row.stage, "plan");
        assert_eq!(row.workpad_comment_id, comment_id);
        assert_eq!(row.account, "acct-1");
        assert_eq!(row.workflow_hash.len(), 64);
        // Exactly one Workpad, state claimed.
        assert_eq!(fx.store.comment_count(45), 1);
        let wp = fx.store.find(45).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "claimed");
        assert_eq!(v["issue_number"], 45);
    }

    #[tokio::test]
    async fn missing_workflow_blocks_and_claims_nothing() {
        let fx = fixture(None).await; // no OVERMIND_WORKFLOW.md
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .expect("infra ok");
        match out {
            ClaimOutcome::Blocked { reason } => assert_eq!(reason, "invalid_workflow"),
            ClaimOutcome::Claimed { .. } => panic!("must not claim without a workflow"),
        }
        // No Lane Claim. No fallback.
        assert!(fx.state.find_job_by_issue(45).await.unwrap().is_none());
        // Workpad written, state blocked, reason recorded.
        let wp = fx.store.find(45).await.unwrap().expect("blocked workpad");
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "invalid_workflow");
        assert!(v["offending"]
            .as_str()
            .unwrap()
            .contains("OVERMIND_WORKFLOW.md"));
        assert!(!v["human_action"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn invalid_template_blocks_and_claims_nothing() {
        let bad = VALID.replace("{{ issue_number }}", "{{ not_a_var }}");
        let fx = fixture(Some(&bad)).await;
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .expect("infra ok");
        assert!(matches!(out, ClaimOutcome::Blocked { .. }));
        assert!(fx.state.find_job_by_issue(45).await.unwrap().is_none());
        let wp = fx.store.find(45).await.unwrap().unwrap();
        assert!(wp.body.contains("invalid_workflow"));
        assert!(wp.body.contains("not_a_var"));
    }

    #[tokio::test]
    async fn unreadable_workflow_is_infra_err_not_blocked() {
        // A directory named OVERMIND_WORKFLOW.md makes std::fs::read
        // fail with a non-NotFound io error → WorkflowError::Io → an
        // infra Err, NOT a blocked Workpad. Portable (no chmod; safe
        // even when tests run as root).
        let fx = fixture(None).await;
        std::fs::create_dir(fx.repo_path.join("OVERMIND_WORKFLOW.md")).unwrap();
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state).await;
        assert!(out.is_err(), "Io is infrastructure, not a blocked outcome");
        // No Workpad written and no Lane Claim on the infra-error path.
        assert!(fx.store.find(45).await.unwrap().is_none());
        assert!(fx.state.find_job_by_issue(45).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn re_run_updates_the_single_workpad_not_a_duplicate() {
        // First run blocks (no workflow), then the workflow is added and
        // a second run claims — the same single Workpad is updated.
        let fx = fixture(None).await;
        claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .unwrap();
        assert_eq!(fx.store.comment_count(45), 1);
        std::fs::write(fx.repo_path.join("OVERMIND_WORKFLOW.md"), VALID).unwrap();
        let out = claim_issue(&req(&fx.repo_path), &fx.store, &fx.state)
            .await
            .unwrap();
        assert!(matches!(out, ClaimOutcome::Claimed { .. }));
        assert_eq!(fx.store.comment_count(45), 1, "still exactly one Workpad");
        let wp = fx.store.find(45).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "claimed");
    }
}
