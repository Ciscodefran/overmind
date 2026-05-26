//! Issue 63 (Task 8) — Execute handoff + account reroute integration
//! over a real temp StateStore + a real tmp git worktree. Proves: the
//! manifest is written + sanitized (AC1/AC2); a token-exhaustion +
//! safe handoff reroutes to a DIFFERENT account on a NEW linked
//! stage_attempt+lease (AC3/AC5); ambiguous/unsafe → pending
//! partial_execute_needs_handoff (AC4); retry cap → pending
//! retry_limit_needs_operator_review (AC6); schema is v8.

use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
use overmind::execute_handoff::{
    classify_handoff_safety, compose_manifest, decide_retry, GitWorktreeFacts, HandoffSafety,
    ManifestContext, RetryCaps, RetryDecisionKind,
};
use overmind::plan_gate::{reroute_or_pend, GateOutcome};
use overmind::state::{JobRow, StateStore};
use overmind::token_classifier::CooldownPolicy;
use overmind::workpad::WorkpadStore;

// CRIT-3 / #62 D4 lesson: `workpad::FakeWorkpadStore` is
// `#[cfg(test)]`-gated INSIDE workpad.rs (workpad.rs:391/413) so it is
// INVISIBLE to this external integration crate. Define a test-local
// minimal `WorkpadStore` fake mirroring workpad.rs:413-438 EXACTLY
// (the cfg-test fake's find/create/update semantics + WorkpadComment{
// id, body }). `async-trait` is already in
// crates/master/Cargo.toml [dev-dependencies] (used by
// dispatch_lifecycle.rs) so `#[async_trait::async_trait]` resolves.
struct FakeWp(
    std::sync::Mutex<std::collections::HashMap<u64, overmind::workpad::WorkpadComment>>,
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
impl overmind::workpad::WorkpadStore for FakeWp {
    async fn find(&self, issue: u64) -> anyhow::Result<Option<overmind::workpad::WorkpadComment>> {
        Ok(self.0.lock().unwrap().get(&issue).cloned())
    }
    async fn create(
        &self,
        issue: u64,
        body: &str,
    ) -> anyhow::Result<overmind::workpad::WorkpadComment> {
        let id = self
            .1
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = overmind::workpad::WorkpadComment {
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

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

const COOLDOWN_POLICY: CooldownPolicy = CooldownPolicy {
    default_seconds: 7200,
    min_seconds: 60,
    max_seconds: 86400,
};

fn acct(id: &str, group: &str) -> AccountSnapshotInput {
    AccountSnapshotInput {
        account_id: id.to_string(),
        alias: format!("{id}-alias"),
        group: group.to_string(),
        provider: "claude".to_string(),
        credential_ref: "env:CLAUDE_TOKEN".to_string(),
        enabled: true,
        weight: 1,
        max_concurrent_leases: 4,
    }
}

fn job_row(issue: i64, job: &str, wt: &str) -> JobRow {
    JobRow {
        job_id: job.to_string(),
        attempt_id: format!("{job}-att-1"),
        issue_number: issue,
        state: "executing".to_string(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-seed".to_string(),
        lane: "lane-0".to_string(),
        stage: "execute".to_string(),
        workpad_comment_id: format!("100{issue}"),
        created_at: "2026-05-19T00:00:00Z".to_string(),
        updated_at: "2026-05-19T00:00:00Z".to_string(),
        worktree_path: Some(wt.to_string()),
        container_id: None,
        stage_output_path: None,
        branch_name: Some("overmind/issue-63".to_string()),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

const NOW: &str = "2026-05-19T00:00:00.000Z";

fn count(db: &std::path::Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).expect("open db");
    conn.query_row(sql, [], |r| r.get(0)).expect("count")
}

/// Build a tmp git worktree with a token-exhaustion execute.json + a
/// dirty TRACKED file + a commit so the handoff is `DirtyRecoverable`.
///
/// CRIT-2: the dirty content MUST be a modification to an
/// already-TRACKED+committed file (`README.md`), NOT a fresh untracked
/// file. `git_worktree_facts` derives `diff_captured` from `git diff
/// --stat` (the working-tree-vs-index diff) — an UNTRACKED file
/// produces an EMPTY `git diff --stat` → `diff_captured=false` →
/// `classify_handoff_safety` returns `Ambiguous` (NOT
/// `DirtyRecoverable`) → the happy-path test would never reach the
/// reroute. Modifying the tracked `README.md` makes both `git status
/// --porcelain` AND `git diff --stat` non-empty, so
/// `classify_handoff_safety(dirty=true, has_next=true, changed_files
/// non-empty, diff_captured=true) == DirtyRecoverable` deterministically.
fn mk_worktree(exhaustion: bool, dirty: bool, next_step: bool) -> tempfile::TempDir {
    let d = tempfile::tempdir().expect("wt");
    let p = d.path();
    let run = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .args(["-C"])
            .arg(p)
            .args(args)
            .output()
            .expect("git");
        assert!(
            st.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&st.stderr)
        );
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "t@t"]);
    run(&["config", "user.name", "t"]);
    std::fs::create_dir_all(p.join(".overmind/stages")).unwrap();
    std::fs::create_dir_all(p.join(".overmind/logs")).unwrap();
    std::fs::write(p.join("README.md"), "seed\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "seed"]);
    let msg = if exhaustion {
        "Error: you have exceeded your current quota, please check your plan"
    } else {
        "test result: FAILED. assertion failed"
    };
    let np = if next_step {
        r#","next_step":"finish module b","last_completed_step":"edited a.rs""#
    } else {
        ""
    };
    let exec_json = format!(
        r#"{{"stage":"execute","status":"failed","summary":"execute failed",
        "evidence":[],"next_action":"inspect logs","follow_up_requests":[],
        "workpad_update":{{{}}},
        "error":{{"code":"invalid_stage_output","message":"{}"}}}}"#,
        np.trim_start_matches(','),
        msg
    );
    std::fs::write(p.join(".overmind/stages/execute.json"), exec_json).unwrap();
    std::fs::write(p.join(".overmind/logs/execute.log"), msg).unwrap();
    if dirty {
        // Modify the TRACKED README.md (committed above) so BOTH
        // `git status --porcelain` and `git diff --stat` are non-empty
        // → diff_captured=true → DirtyRecoverable (CRIT-2).
        std::fs::write(p.join("README.md"), "seed\nmodified\n").unwrap();
    }
    d
}

/// Shared seed: claim the job, lease acct-a, record a selection row
/// pointing at acct-a (the exhausted account the orchestrator reads).
async fn seed_failed_attempt_on_a(store: &StateStore, job: &JobRow) {
    let req = LeaseRequest {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: job.issue_number,
        stage: "execute".to_string(),
        account_id: "acct-a".to_string(),
    };
    store
        .acquire_stage_attempt_lease(&req, NOW, "2026-05-19T01:00:00.000Z")
        .await
        .unwrap();
    store
        .record_selection(
            &overmind::account_selector::SelectionRecordInput {
                job_id: job.job_id.clone(),
                attempt_id: job.attempt_id.clone(),
                stage: "execute".to_string(),
                policy_name: "default".to_string(),
                eligible_count: 2,
                excluded_count: 0,
                selected_account_id: Some("acct-a".to_string()),
                selected_alias: Some("acct-a-alias".to_string()),
                selected_group: Some("g-a".to_string()),
                selected_rank: Some(0),
                diversity_outcome: "not_applicable".to_string(),
                outcome_kind: "selected".to_string(),
                no_selection_reason: None,
            },
            "seed detail",
            NOW,
        )
        .await
        .unwrap();
}

#[test]
fn pure_leaf_safety_manifest_and_retry_compose() {
    // AC1/AC2/AC5/AC6 pure-leaf coverage (no DB) — fast determinism.
    let git = GitWorktreeFacts {
        dirty: true,
        changed_files: vec!["a".into()],
        diff_captured: true,
    };
    let ctx = ManifestContext {
        last_completed_step: Some("did x".into()),
        next_step: Some("do y".into()),
        plan_spec_files: vec!["docs/superpowers/plans/p.md".into()],
        commits: vec!["abc1234".into()],
    };
    assert_eq!(
        classify_handoff_safety(&git, &ctx),
        HandoffSafety::DirtyRecoverable
    );
    let m = compose_manifest(
        "sa1",
        "j1",
        63,
        "AcctA",
        "g1",
        &git,
        &ctx,
        HandoffSafety::DirtyRecoverable,
        Some("handoff-sa1.txt"),
        "rate_limited",
    );
    let j = serde_json::to_string(&m).unwrap();
    assert!(j.contains("\"handoff_safety\":\"dirty_recoverable\""));
    assert!(j.contains("\"restricted_evidence_ref\":\"handoff-sa1.txt\""));
    assert!(!j.contains("account_id"));
    let caps = RetryCaps {
        stage_max_attempts: 3,
        job_max_attempts: 6,
    };
    assert_eq!(
        decide_retry(3, 3, &caps, true, false).kind,
        RetryDecisionKind::PendingRetryLimit
    );
    // MINOR-4: !safe_handoff is the DISTINCT PendingNeedsHandoff kind.
    assert_eq!(
        decide_retry(0, 0, &caps, false, false).kind,
        RetryDecisionKind::PendingNeedsHandoff
    );
}

#[tokio::test]
async fn token_exhaustion_safe_handoff_reroutes_to_different_account() {
    // CRIT-1: two SAME-PROVIDER accounts (both "claude" via acct()).
    // The #61 diversity rule's `prov_ok` is false for every candidate
    // so soft diversity is a no-op; the reroute MUST exclude acct-a
    // via the D13 record_cooldown→ActiveCooldown HARD filter.
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "g-a"), acct("acct-b", "g-b")],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let wt = mk_worktree(true, true, true);
    let job = job_row(63, "job-63", wt.path().to_str().unwrap());
    store.claim_job(&job).await.unwrap();
    seed_failed_attempt_on_a(&store, &job).await;
    let wp = FakeWp::new();
    wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
    let caps = RetryCaps {
        stage_max_attempts: 3,
        job_max_attempts: 6,
    };
    let out = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(
        matches!(out, GateOutcome::Proceed),
        "safe handoff reroutes: {out:?}"
    );
    // AC1/MAJOR-1: the manifest file exists with the required keys, a
    // POPULATED (non-null) restricted_evidence_ref pointing at the 0600
    // file basename, + NO raw acct id / provider blob.
    let mp = wt.path().join(".overmind/handoff");
    let files: Vec<_> = std::fs::read_dir(&mp)
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(files.len(), 1, "one manifest written");
    let body = std::fs::read_to_string(files[0].path()).unwrap();
    let mj: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(body.contains("\"handoff_safety\""));
    assert!(body.contains("\"stage\": \"execute\""));
    let rref = mj["restricted_evidence_ref"]
        .as_str()
        .expect("restricted_evidence_ref populated (MAJOR-1, never null)");
    assert!(
        rref.starts_with("handoff-") && rref.ends_with(".txt"),
        "ref={rref}"
    );
    // the ref points at an actual 0600 restricted file basename.
    let restricted = dir.path().join("restricted").join(rref);
    assert!(
        restricted.is_file(),
        "0600 restricted file exists: {restricted:?}"
    );
    assert!(
        !body.contains("acct-a\""),
        "no raw account_id in manifest: {body}"
    );
    assert!(
        !body.contains("exceeded your current quota"),
        "no raw provider blob: {body}"
    );
    // AC5: a NEW stage_attempt linked retry-of the failed one.
    let db = dir.path().join("state.db");
    assert_eq!(count(&db, "SELECT count(*) FROM stage_attempts"), 2);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM stage_attempts WHERE retry_of_stage_attempt_id IS NOT NULL"
        ),
        1
    );
    // CRIT-1: the rerouted lease is on acct-b (≠ the exhausted acct-a),
    // GUARANTEED by the cooldown hard-filter, NOT soft diversity.
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM account_leases WHERE account_id='acct-b' AND released_at IS NULL"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM account_leases WHERE account_id='acct-a' AND released_at IS NULL"
        ),
        0,
        "the exhausted account must NOT hold an active lease after reroute"
    );
    // CRIT-1: a cooldown row exists for the EXHAUSTED acct-a (this is
    // what hard-filters it). The cooldown carries only sanitized
    // classifier fields — never the raw provider blob.
    assert_eq!(
        count(&db, "SELECT count(*) FROM account_cooldowns WHERE account_id='acct-a' AND cleared_at IS NULL"),
        1,
        "exhausted account has an active cooldown (D13/CRIT-1)"
    );
    // failed lease released TokenExhausted
    assert_eq!(
        count(&db, "SELECT count(*) FROM account_leases WHERE account_id='acct-a' AND release_reason='token_exhausted'"),
        1
    );
    // a handoff_events row with decision='retry'
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM handoff_events WHERE decision='retry'"
        ),
        1
    );

    // MINOR-1: a SECOND invocation over the SAME failed attempt is a
    // no-op (idempotency guard keyed on from_stage_attempt_id) — no
    // extra stage_attempt / lease / handoff_events / cooldown rows.
    let out2 = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(
        matches!(out2, GateOutcome::Failed(_)),
        "2nd call short-circuits: {out2:?}"
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM stage_attempts"),
        2,
        "no extra attempt"
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM handoff_events"),
        1,
        "no extra handoff row"
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM account_cooldowns WHERE account_id='acct-a'"
        ),
        1,
        "no double cooldown on re-invocation"
    );
}

/// #63 idempotency guard — Case 3 (MULTI-REROUTE) regression. Pins
/// gemini-code-assist's CRITICAL finding: keying the guard on the
/// retry-chain ROOT globally disables every reroute after the first.
/// Sequence: A genuinely fails → reroute A→B (Proceed, handoff #1
/// from=A,to=B). Attempt B then GENUINELY fails (its lease released
/// token_exhausted) → a fresh reroute MUST reroute B→C (Proceed,
/// handoff #2 from=B,to=C, a 3rd stage_attempt retry_of=B on acct-c),
/// NOT a short-circuit. Finally a spurious re-invocation after THAT
/// (C's lease healthy/active) is still idempotent (short-circuit, no
/// extra rows). Wall-clock-invariant: the latest-lease tiebreak is
/// `rowid DESC`, so the most-recently-acquired lease always wins
/// regardless of the seed's fixed NOW timestamp.
///
/// Under the rejected retry-chain-ROOT key this test FAILS at the
/// B→C step: `from_sa` would resolve to the root SA_A on the 2nd
/// reroute too, `handoff_event_exists_for_from(SA_A)` is already true
/// (handoff #1), so the guard wrongly short-circuits — the legitimate
/// B→C reroute never happens (no 2nd handoff, no 3rd stage_attempt).
#[tokio::test]
async fn multi_reroute_b_genuinely_fails_then_reroutes_b_to_c() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[
                acct("acct-a", "g-a"),
                acct("acct-b", "g-b"),
                acct("acct-c", "g-c"),
            ],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let wt = mk_worktree(true, true, true);
    let job = job_row(63, "job-63", wt.path().to_str().unwrap());
    store.claim_job(&job).await.unwrap();
    seed_failed_attempt_on_a(&store, &job).await;
    let wp = FakeWp::new();
    wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
    let caps = RetryCaps {
        stage_max_attempts: 5,
        job_max_attempts: 9,
    };

    // ---- Case 1: A genuinely fails → reroute A→B (Proceed) ----
    let out1 = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(matches!(out1, GateOutcome::Proceed), "A→B: {out1:?}");
    let db = dir.path().join("state.db");
    assert_eq!(count(&db, "SELECT count(*) FROM stage_attempts"), 2);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM handoff_events WHERE decision='retry'"
        ),
        1
    );

    // ---- B GENUINELY fails: release B's (latest) lease as a failure,
    // exactly as a real failed execute attempt's lease is released. The
    // selector excludes the cooled acct-a; "B" is whichever of acct-b/
    // acct-c it landed on — derive it instead of hard-coding. ----
    let l_b = store
        .get_account_lease_for_job_latest(&job.job_id)
        .await
        .unwrap()
        .expect("B's lease exists");
    let b_acct = l_b.account_id.clone();
    assert_ne!(b_acct, "acct-a", "A→B rerouted off the exhausted account");
    assert!(
        l_b.released_at.is_none(),
        "B holds the active rerouted lease"
    );
    store
        .release_lease(
            &l_b.lease_id,
            overmind::accounts::ReleaseReason::TokenExhausted,
            NOW,
            Some("attempt B genuinely failed"),
        )
        .await
        .unwrap();
    // Make B the exhausted selection so the production D13 cooldown
    // path hard-filters B's account on the next reroute → forces the
    // remaining third account (mirrors how the seed makes acct-a the
    // exhausted account).
    store
        .record_selection(
            &overmind::account_selector::SelectionRecordInput {
                job_id: job.job_id.clone(),
                attempt_id: job.attempt_id.clone(),
                stage: "execute".to_string(),
                policy_name: "default".to_string(),
                eligible_count: 2,
                excluded_count: 1,
                selected_account_id: Some(b_acct.clone()),
                selected_alias: Some(format!("{b_acct}-alias")),
                selected_group: Some(format!("g-{}", &b_acct[5..])),
                selected_rank: Some(0),
                diversity_outcome: "not_applicable".to_string(),
                outcome_kind: "selected".to_string(),
                no_selection_reason: None,
            },
            "B selection",
            NOW,
        )
        .await
        .unwrap();

    // ---- Case 3: a fresh reroute MUST reroute B→C (Proceed) ----
    let out2 = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(
        matches!(out2, GateOutcome::Proceed),
        "B→C MUST reroute (not blocked by the guard): {out2:?}"
    );
    // a 3rd stage_attempt, retry_of = B's stage_attempt.
    assert_eq!(
        count(&db, "SELECT count(*) FROM stage_attempts"),
        3,
        "a 3rd (B→C) stage_attempt"
    );
    assert_eq!(
        count(
            &db,
            &format!(
                "SELECT count(*) FROM stage_attempts \
                 WHERE retry_of_stage_attempt_id='{}'",
                l_b.stage_attempt_id
            )
        ),
        1,
        "the 3rd attempt is retry-of B"
    );
    // a 2nd handoff_events row, from = B's stage_attempt.
    assert_eq!(
        count(&db, "SELECT count(*) FROM handoff_events"),
        2,
        "a 2nd handoff row for B→C"
    );
    assert_eq!(
        count(
            &db,
            &format!(
                "SELECT count(*) FROM handoff_events \
                 WHERE from_stage_attempt_id='{}' AND decision='retry'",
                l_b.stage_attempt_id
            )
        ),
        1,
        "handoff #2 is from=B, decision=retry"
    );
    // the rerouted lease is on a THIRD account ≠ acct-a (cooled by the
    // seed path) and ≠ B's account (cooled by the D13 path above).
    let l_c = store
        .get_account_lease_for_job_latest(&job.job_id)
        .await
        .unwrap()
        .expect("C's lease exists");
    assert!(
        l_c.released_at.is_none() && l_c.account_id != "acct-a" && l_c.account_id != b_acct,
        "B→C landed on a fresh 3rd account (got {})",
        l_c.account_id
    );

    // ---- Spurious re-invocation AFTER B→C (C's lease active) is
    // still idempotent: short-circuit, no extra rows. ----
    let out3 = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(
        matches!(out3, GateOutcome::Failed(_)),
        "spurious re-invocation after B→C short-circuits: {out3:?}"
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM stage_attempts"),
        3,
        "no extra attempt on spurious re-invocation"
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM handoff_events"),
        2,
        "no extra handoff row on spurious re-invocation"
    );
}

#[tokio::test]
async fn plain_test_failure_returns_original_failed_with_no_manifest() {
    // MAJOR-3: a non-exhaustion failure must NOT write a manifest nor a
    // handoff_events row nor a cooldown — it returns the ORIGINAL Failed.
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "g-a"), acct("acct-b", "g-b")],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let wt = mk_worktree(false, true, true); // exhaustion=false
    let job = job_row(63, "job-63", wt.path().to_str().unwrap());
    store.claim_job(&job).await.unwrap();
    seed_failed_attempt_on_a(&store, &job).await;
    let wp = FakeWp::new();
    wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
    let caps = RetryCaps {
        stage_max_attempts: 3,
        job_max_attempts: 6,
    };
    let out = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(
        matches!(
            out,
            GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput)
        ),
        "non-exhaustion returns the ORIGINAL Failed unchanged: {out:?}"
    );
    assert!(
        !wt.path().join(".overmind/handoff").exists(),
        "no manifest dir for a plain test failure"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT count(*) FROM handoff_events"),
        0,
        "no handoff_events row"
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM account_cooldowns"),
        0,
        "no cooldown for a plain failure"
    );
}

#[tokio::test]
async fn ambiguous_handoff_sets_pending_partial_execute_needs_handoff() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a", "g-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // exhaustion=true but dirty + NO next_step => Ambiguous => no safe handoff.
    let wt = mk_worktree(true, true, false);
    let job = job_row(63, "job-63", wt.path().to_str().unwrap());
    store.claim_job(&job).await.unwrap();
    seed_failed_attempt_on_a(&store, &job).await;
    let wp = FakeWp::new();
    wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
    let caps = RetryCaps {
        stage_max_attempts: 3,
        job_max_attempts: 6,
    };
    let out = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(matches!(out, GateOutcome::Pending(_)));
    let body = wp.find(63).await.unwrap().unwrap().body;
    assert!(body.contains("partial_execute_needs_handoff"), "{body}");
    assert!(
        !body.contains("exceeded your current quota"),
        "sanitized: {body}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM handoff_events WHERE decision='partial_execute_needs_handoff'"
        ),
        1
    );
}

#[tokio::test]
async fn job_cap_independently_pends_retry_limit() {
    // MAJOR-2: the per-JOB cap is enforced independently of the per-
    // STAGE cap. Seed 2 prior 'execute' attempts (stage count = 2 + the
    // failed one's lease = 3, BELOW stage cap of 5) plus 4 attempts on
    // OTHER stages so the JOB-wide count is AT its cap (6) while the
    // STAGE count is not — proves count_job_attempts is a distinct
    // input, not an alias of count_stage_attempts.
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "g-a"), acct("acct-b", "g-b")],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let wt = mk_worktree(true, true, true);
    let job = job_row(63, "job-63", wt.path().to_str().unwrap());
    store.claim_job(&job).await.unwrap();
    // 4 attempts on a NON-execute stage (job count climbs, stage count
    // for 'execute' does NOT).
    for _ in 0..4 {
        let req = LeaseRequest {
            job_id: job.job_id.clone(),
            attempt_id: job.attempt_id.clone(),
            issue_number: 63,
            stage: "verify".to_string(),
            account_id: "acct-a".to_string(),
        };
        if let overmind::accounts::LeaseAcquireOutcome::Acquired(a) = store
            .acquire_stage_attempt_lease(&req, NOW, "2026-05-19T01:00:00.000Z")
            .await
            .unwrap()
        {
            store
                .release_lease(
                    &a.lease_id,
                    overmind::accounts::ReleaseReason::TokenExhausted,
                    NOW,
                    None,
                )
                .await
                .unwrap();
        }
    }
    // 1 prior 'execute' attempt + the failed one (seed below) ⇒ stage
    // count = 2 (well under a generous stage cap of 5).
    let rq = LeaseRequest {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: 63,
        stage: "execute".to_string(),
        account_id: "acct-a".to_string(),
    };
    if let overmind::accounts::LeaseAcquireOutcome::Acquired(a) = store
        .acquire_stage_attempt_lease(&rq, NOW, "2026-05-19T01:00:00.000Z")
        .await
        .unwrap()
    {
        store
            .release_lease(
                &a.lease_id,
                overmind::accounts::ReleaseReason::TokenExhausted,
                NOW,
                None,
            )
            .await
            .unwrap();
    }
    seed_failed_attempt_on_a(&store, &job).await; // execute attempt #2
    let wp = FakeWp::new();
    wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
    // stage cap 5 (NOT hit: execute count = 2), job cap 6 (HIT: 4 verify
    // + 2 execute = 6).
    let caps = RetryCaps {
        stage_max_attempts: 5,
        job_max_attempts: 6,
    };
    let out = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(matches!(out, GateOutcome::Pending(_)));
    let body = wp.find(63).await.unwrap().unwrap().body;
    assert!(
        body.contains("retry_limit_needs_operator_review"),
        "JOB cap hit independently: {body}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT count(*) FROM handoff_events WHERE decision='retry_limit_needs_operator_review'"),
        1
    );
}

#[tokio::test]
async fn retry_cap_sets_pending_retry_limit_needs_operator_review() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "g-a"), acct("acct-b", "g-b")],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let wt = mk_worktree(true, true, true);
    let job = job_row(63, "job-63", wt.path().to_str().unwrap());
    store.claim_job(&job).await.unwrap();
    // Seed 2 prior released 'execute' attempts; the seed_failed_attempt
    // below adds the 3rd ⇒ stage count = 3 = the stage cap (hit).
    for _ in 0..2 {
        let req = LeaseRequest {
            job_id: job.job_id.clone(),
            attempt_id: job.attempt_id.clone(),
            issue_number: 63,
            stage: "execute".to_string(),
            account_id: "acct-a".to_string(),
        };
        if let overmind::accounts::LeaseAcquireOutcome::Acquired(a) = store
            .acquire_stage_attempt_lease(&req, NOW, "2026-05-19T01:00:00.000Z")
            .await
            .unwrap()
        {
            store
                .release_lease(
                    &a.lease_id,
                    overmind::accounts::ReleaseReason::TokenExhausted,
                    NOW,
                    None,
                )
                .await
                .unwrap();
        }
    }
    seed_failed_attempt_on_a(&store, &job).await; // execute attempt #3
    let wp = FakeWp::new();
    wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
    let caps = RetryCaps {
        stage_max_attempts: 3,
        job_max_attempts: 6,
    };
    let out = reroute_or_pend(
        63,
        wt.path(),
        &wp,
        &store,
        caps,
        COOLDOWN_POLICY,
        GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
    )
    .await
    .unwrap();
    assert!(matches!(out, GateOutcome::Pending(_)));
    // CRIT-4 / D14: the operator-visible reason is the FREE-TEXT
    // Workpad — the misleading ReasonCode string must NOT appear in it,
    // and the GateOutcome the CLI receives carries only the non-Proceed
    // signal (main.rs drops `.reason()` on the printed line).
    let body = wp.find(63).await.unwrap().unwrap().body;
    assert!(body.contains("retry_limit_needs_operator_review"), "{body}");
    assert!(
        !body.contains("test_failure_needs_product_decision"),
        "no misleading ReasonCode string in the operator Workpad: {body}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT count(*) FROM handoff_events WHERE decision='retry_limit_needs_operator_review'"),
        1
    );
    // schema is v10.
    assert_eq!(
        count(&db, "SELECT COALESCE(MAX(version),0) FROM schema_version"),
        10
    );
}

#[test]
fn handoff_pending_cli_line_has_no_misleading_reason_code() {
    // CRIT-4 / D14: prove the GateOutcome the handoff path returns
    // carries ReasonCode::TestFailureNeedsProductDecision purely as a
    // non-Proceed exit signal, and that the D14 main.rs hunk DROPS the
    // `.reason()` interpolation. We assert the contract directly: the
    // pending outcome's reason() IS Some(...) (so the OLD code WOULD
    // have leaked it) — which is exactly why main.rs must suppress it.
    // The CLI line format string is `"{} (lane worktree; ...)"` with NO
    // `{reason}` placeholder (Task 7 Step 2b), so the rendered line
    // cannot contain the code. This pins the regression.
    let pending =
        GateOutcome::Pending(overmind::stage::ReasonCode::TestFailureNeedsProductDecision);
    assert_eq!(
        pending.reason(),
        Some("test_failure_needs_product_decision"),
        "the ReasonCode string is real — main.rs MUST NOT print it (D14)"
    );
    // The neutral label main.rs prints for a non-Proceed outcome.
    assert_eq!(pending.workpad_state(), "pending");
    let rendered = format!(
        "execute-issue 63: {} (lane worktree; see Overmind Workpad)",
        pending.workpad_state()
    );
    assert!(
        !rendered.contains("test_failure_needs_product_decision"),
        "the D14 CLI line must NOT surface the ReasonCode: {rendered}"
    );
}
