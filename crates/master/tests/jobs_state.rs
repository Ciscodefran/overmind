//! Issue 45: jobs table (migration v2) + Lane Claim persistence.

use overmind::state::{JobRow, StateStore};

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

fn sample(issue: i64, job: &str) -> JobRow {
    JobRow {
        job_id: job.to_string(),
        attempt_id: format!("{job}-att-1"),
        issue_number: issue,
        state: "claimed".to_string(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-1".to_string(),
        lane: "lane-0".to_string(),
        stage: "plan".to_string(),
        workpad_comment_id: "1001".to_string(),
        created_at: "2026-05-16T00:00:00Z".to_string(),
        updated_at: "2026-05-16T00:00:00Z".to_string(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: None,
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

#[tokio::test]
async fn claim_then_find_by_issue_round_trips() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.expect("open");
    assert!(store.find_job_by_issue(45).await.unwrap().is_none());
    store.claim_job(&sample(45, "job-a")).await.expect("claim");
    let got = store.find_job_by_issue(45).await.unwrap().expect("present");
    assert_eq!(got.job_id, "job-a");
    assert_eq!(got.state, "claimed");
    assert_eq!(got.stage, "plan");
    assert_eq!(got.workpad_comment_id, "1001");
}

#[tokio::test]
async fn set_job_state_updates_state_and_stage() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.expect("open");
    store.claim_job(&sample(45, "job-a")).await.unwrap();
    store
        .set_job_state("job-a", "planning", "plan", "2026-05-16T00:01:00Z")
        .await
        .expect("set state");
    let got = store.find_job_by_issue(45).await.unwrap().unwrap();
    assert_eq!(got.state, "planning");
    assert_eq!(got.updated_at, "2026-05-16T00:01:00Z");
}

#[tokio::test]
async fn duplicate_job_id_is_rejected() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.expect("open");
    store.claim_job(&sample(45, "job-a")).await.unwrap();
    let err = store.claim_job(&sample(45, "job-a")).await;
    assert!(
        err.is_err(),
        "job_id is the primary key — re-claim must fail"
    );
}

#[tokio::test]
async fn migrations_are_idempotent_across_reopen() {
    let (_d, url) = tmp_url();
    {
        let s = StateStore::open(&url).await.expect("open 1");
        s.claim_job(&sample(45, "job-a")).await.unwrap();
    }
    // Reopen runs run_migrations again; v2 must be a no-op and data
    // must survive.
    let s2 = StateStore::open(&url).await.expect("open 2");
    assert!(s2.find_job_by_issue(45).await.unwrap().is_some());
}
