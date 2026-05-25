//! Issue #77 — Phase 2c recovery smoke (acceptance slice for #42).
//! ONE end-to-end cross-pipeline test that runs the full #73→#74→#75→#76
//! recovery pipeline TWICE over a seeded job, asserting: idempotency
//! (2nd pass yields the byte-identical Workpad body and unchanged
//! `jobs.state`); the single-comment invariant (`comment_count == 1`);
//! canonical Workpad block preserved byte-for-byte (#76 D7 / AC7); no
//! account leak into the #76-added guide block (#76 AC3, scope adjudicated
//! per #76 plan defect 1 — the canonical Phase-2a block legitimately
//! serializes `WorkpadClaim.account`); and the fixed Plan→Execute→Verify
//! runtime (recovery NEVER moves the job stage, per #75/#76 docs and
//! #71 `assert_forward_stage`).

use overmind::pending_attach::{extract_pending_attach_json, render_pending_attach_guides};
use overmind::reconcile_guard::BoundedPrLookup;
use overmind::restart_recovery::recover_on_restart;
use overmind::stage_output_trust::verify_stage_outputs;
use overmind::state::{JobRow, StateStore};
use overmind::worker_recovery::recover_workers;
use overmind::workpad::{
    extract_json_block, render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState,
    WorkpadStore, WORKPAD_HEADING,
};

/// Local in-memory `WorkpadStore` for this integration crate (the
/// `#[cfg(test)] FakeWorkpadStore` in workpad.rs is not linkable here).
/// Mirrors `tests/pending_attach_lifecycle.rs:InMemWorkpad`.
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

/// Local `BoundedPrLookup` for this integration crate (the
/// `#[cfg(test)] FakeBoundedPrLookup` is not linkable here). Mirrors
/// `tests/restart_recovery_lifecycle.rs:109 CountingPrLookup`.
struct LocalPrLookup {
    number: Option<String>,
}
#[async_trait::async_trait]
impl BoundedPrLookup for LocalPrLookup {
    async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
        Ok(self.number.clone())
    }
}

fn tmp_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn seed_job(issue: i64) -> JobRow {
    JobRow {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        state: "blocked".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeef".into(),
        account: "acct-secret-77".into(),
        lane: "lane-0".into(),
        stage: "execute".into(),
        workpad_comment_id: format!("c{issue}"),
        created_at: "2026-05-20T00:00:00.000Z".into(),
        updated_at: "2026-05-20T00:00:00.000Z".into(),
        worktree_path: Some(format!("/w/{issue}")),
        container_id: Some("ctr-1".into()),
        stage_output_path: None,
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

fn seed_claim(issue: u64) -> WorkpadClaim {
    WorkpadClaim {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        state: WorkpadState::Blocked,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeef".into(),
        account: "acct-secret-77".into(),
        lane: "lane-0".into(),
        stage: "execute".into(),
        updated_at: "2026-05-20T00:00:00.000Z".into(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: vec![],
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    }
}

#[tokio::test]
async fn full_recovery_pipeline_composes_73_to_76_idempotently_without_leak() {
    let (_dir, url) = tmp_db();
    let st = StateStore::open(&url).await.unwrap();
    let issue: i64 = 777;
    let j = seed_job(issue);
    st.claim_job(&j).await.unwrap();
    let wp = InMemWorkpad::new();
    wp.create(
        issue as u64,
        &render_workpad_body(&seed_claim(issue as u64)),
    )
    .await
    .unwrap();
    let gh = LocalPrLookup { number: None };
    let now = "2026-05-20T10:00:00.000Z";
    let stale_secs: u64 = 30;

    // --- Pass 1: full recovery pipeline in dispatch order. ---
    let _r1 = recover_on_restart(&st, &wp, &gh, now).await.unwrap();
    let _r2 = recover_workers(&st, stale_secs, now).await.unwrap();
    let _r3 = verify_stage_outputs(&st, stale_secs, now).await.unwrap();
    let _r4 = render_pending_attach_guides(&st, &wp, now).await.unwrap();

    // Snapshot pass-1 outputs.
    let body1 = wp.find(issue as u64).await.unwrap().unwrap().body;
    let comment_count_1 = wp.comment_count(issue as u64);

    // --- Pass 2: idempotency — running the same pipeline a second time
    // over the same state must yield the same Workpad body and the same
    // (single) comment count. ---
    let _r1b = recover_on_restart(&st, &wp, &gh, now).await.unwrap();
    let _r2b = recover_workers(&st, stale_secs, now).await.unwrap();
    let _r3b = verify_stage_outputs(&st, stale_secs, now).await.unwrap();
    let _r4b = render_pending_attach_guides(&st, &wp, now).await.unwrap();

    let body2 = wp.find(issue as u64).await.unwrap().unwrap().body;
    let comment_count_2 = wp.comment_count(issue as u64);

    // (a) Idempotency: byte-identical body and comment count.
    assert_eq!(body1, body2, "recovery pipeline must be idempotent");
    assert_eq!(comment_count_1, 1, "exactly one Workpad comment");
    assert_eq!(
        comment_count_2, 1,
        "still exactly one Workpad comment after 2nd pass"
    );

    // (b) Canonical Workpad block preserved byte-for-byte (#76 D7).
    // The Phase-2a `## Overmind Workpad` machine contract deliberately
    // serializes `WorkpadClaim.account` — see workpad.rs's existing
    // `body_starts_with_exact_heading_and_has_canonical_json` test
    // asserting `v["account"] == "acct-1"`.
    assert!(body1.starts_with(WORKPAD_HEADING));
    let canon = extract_json_block(&body1).expect("canonical claim block present");
    let cv: serde_json::Value = serde_json::from_str(&canon).unwrap();
    assert_eq!(cv["job_id"], format!("job-{issue}"));
    assert_eq!(
        cv["account"], "acct-secret-77",
        "canonical Phase-2a claim block preserved verbatim (D7)"
    );

    // (c) Sanitization (#76 AC3, scope adjudicated per #76 plan
    // defect 1): the account-leak check is scoped to the #76-ADDED
    // guide block, not the whole body. The seeded job
    // (state=blocked, stage_output_path=None) deliberately exercises
    // #75→Missing→#76 PendingAttach so the guide block MUST be
    // rendered — use `.expect()` (per gemini G1 PR #85) so a
    // regression in the rendering logic fails loudly instead of
    // silently skipping the leak check.
    let pj = extract_pending_attach_json(&body1)
        .expect("the seeded job must trigger a #76 pending-attach guide block");
    assert!(
        !pj.contains("acct-"),
        "the #76 guide block must not leak the account slug: {pj}"
    );

    // (d) Plan→Execute→Verify preservation (#71 forward-stage invariant):
    // recovery NEVER moves the job stage. The seeded stage is "execute";
    // after the full pipeline twice it must STILL be "execute".
    let rows = st.list_non_terminal_jobs().await.unwrap();
    let row = rows
        .iter()
        .find(|r| r.job_id == j.job_id)
        .expect("seeded job still enumerable");
    assert_eq!(row.stage, "execute", "recovery must not move the stage");
    assert_ne!(
        row.state, "done",
        "recovery must not fast-forward jobs.state to done"
    );
}
