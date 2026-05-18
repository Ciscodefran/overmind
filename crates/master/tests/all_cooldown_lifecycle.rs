//! Issue 64 (Task 5) — all-accounts-cooling-down pending state + manual
//! account ops, over a real temp StateStore + a tmp MasterConfig + a
//! test-local WorkpadStore/ReadyCandidateSource fake. Proves:
//! - AC1: all-cooldown -> WorkpadState::Pending with current stage,
//!   stage attempt, sanitized alias/group summaries, earliest
//!   cooldown_until (= next_retry_at), and operator options.
//! - AC2: dispatch excludes the cooled job (zero leases) and, once one
//!   cooldown is cleared, the FROZEN Tier-A promotion resumes the OLDER
//!   pending job before a NEWER ready issue.
//! - AC3: a HARD non-cooldown exclusion (disabled account) produces a
//!   DISTINCT blocked outcome (account_selections.outcome_kind='blocked'
//!   + no_selection_reason) and NO all-cooldown Workpad.
//! - AC4: manual account ops update DB state + append AccountUpdated
//!   audit with closed actor kind, NULL actor id, timestamp, old/new
//!   state, sanitized reason.
//! - AC6: no raw account_id / credential_ref / provider blob / email /
//!   billing in the Workpad body.

use std::io::Write as _;

use overmind::accounts::{AccountSnapshotInput, AuditActorKind};
use overmind::dispatch::{DispatchAction, NoEligibleKind, ReadyCandidateSource};
use overmind::plan_gate::{dispatch_once_with_pending, write_all_cooldown_pending};
use overmind::state::{AccountEnableOutcome, JobRow, StateStore};
use overmind::token_classifier::CooldownRecordInput;
use overmind::workpad::{extract_json_block, WorkpadComment, WorkpadStore};

// CRIT-3 / #62 D4 lesson: workpad::FakeWorkpadStore is #[cfg(test)] inside
// workpad.rs so INVISIBLE here. Ship a test-local fake mirroring
// workpad.rs:413-438 exactly. async-trait is a workspace dep
// (dispatch_lifecycle.rs/handoff_lifecycle.rs already use it).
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

struct Src(Vec<u64>);
#[async_trait::async_trait]
impl ReadyCandidateSource for Src {
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
        Ok(self.0.clone())
    }
}

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn mk_cfg(max_lanes: u32) -> (tempfile::NamedTempFile, overmind::config::MasterConfig) {
    let body = format!(
        r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: {max_lanes}
    enabled: true
"#
    );
    let mut f = tempfile::NamedTempFile::new().expect("tmp yaml");
    f.write_all(body.as_bytes()).expect("write yaml");
    let cfg = overmind::config::load_from_path(f.path()).expect("load cfg");
    (f, cfg)
}

fn acct(id: &str, group: &str, enabled: bool) -> AccountSnapshotInput {
    AccountSnapshotInput {
        account_id: id.to_string(),
        alias: format!("{id}-alias"),
        group: group.to_string(),
        provider: "claude".to_string(),
        credential_ref: "env:CLAUDE_TOKEN".to_string(),
        enabled,
        weight: 1,
        max_concurrent_leases: 2,
    }
}

fn job_row(issue: i64, created_at: &str) -> JobRow {
    JobRow {
        job_id: format!("job-{issue}"),
        attempt_id: format!("job-{issue}-att-1"),
        issue_number: issue,
        state: "executing".to_string(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-seed".to_string(),
        lane: "lane-0".to_string(),
        stage: "execute".to_string(),
        workpad_comment_id: format!("100{issue}"),
        created_at: created_at.to_string(),
        updated_at: created_at.to_string(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: None,
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

// MAJOR-2: a job at a NON-execute stage, to prove AC1's "current
// stage" rides the `offending` free-text prefix (the FROZEN #63
// `WorkpadClaim.stage` is always "execute" — plan_gate.rs:1484).
fn job_row_stage(issue: i64, created_at: &str, stage: &str) -> JobRow {
    JobRow {
        stage: stage.to_string(),
        ..job_row(issue, created_at)
    }
}

const NOW: &str = "2026-05-19T00:00:00.000Z";

fn count(db: &std::path::Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).expect("open db");
    conn.query_row(sql, [], |r| r.get(0)).expect("count")
}

/// AC1 + AC6: two cooled accounts, one claimed job -> Pending Workpad
/// with sanitized summaries, next_retry_at, operator options; no leak.
#[tokio::test]
async fn all_cooldown_writes_sanitized_pending_workpad() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[
                acct("acct-a", "team-a", true),
                acct("acct-b", "team-b", true),
            ],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    for (a, until) in [
        ("acct-a", "2099-01-01T00:00:00.000Z"),
        ("acct-b", "2099-06-01T00:00:00.000Z"),
    ] {
        store
            .record_cooldown(
                &CooldownRecordInput {
                    account_id: a.to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: NOW.to_string(),
                    cooldown_until: until.to_string(),
                    clamp_evidence: None,
                },
                // raw evidence -> restricted file only, NOT a column.
                Some("raw provider 429 quota=999 billing acct=secret"),
                NOW,
            )
            .await
            .unwrap();
    }
    let job = job_row(64, NOW);
    store.claim_job(&job).await.unwrap();
    let wp = FakeWp::new();
    write_all_cooldown_pending(&wp, &store, &job, NOW)
        .await
        .unwrap();
    let c = wp.find(64).await.unwrap().expect("workpad");
    let v: serde_json::Value = serde_json::from_str(&extract_json_block(&c.body).unwrap()).unwrap();
    assert_eq!(v["state"], "pending");
    assert_eq!(v["reason"], "all_accounts_cooling_down");
    let off = v["offending"].as_str().unwrap();
    // CRIT-2: the AGGREGATE offending fits the FROZEN 256 bound and
    // carries BOTH sanitized aliases + BOTH groups (no silent drop, no
    // overflow marker — 2-account line is exactly 189 chars). D11.
    assert!(off.len() <= 256, "AC1/D11 offending <=256: {}", off.len());
    assert!(off.contains("acct-a-alias"), "AC1 sanitized alias A: {off}");
    assert!(
        off.contains("acct-b-alias"),
        "AC1 sanitized alias B (no silent drop): {off}"
    );
    assert!(
        off.contains("team-a") && off.contains("team-b"),
        "AC1 both groups: {off}"
    );
    assert!(
        !off.contains("(+") && !off.contains(" more)"),
        "no overflow marker for 2 accounts: {off}"
    );
    assert!(off.contains("stage=execute"), "AC1 current stage: {off}");
    assert!(
        off.contains(&format!("attempt={}", job.attempt_id)),
        "AC1 stage attempt: {off}"
    );
    assert!(
        off.contains("next_retry_at=2099-01-01T00:00:00.000Z"),
        "AC1 next_retry_at in offending head (= earliest cooldown_until): {off}"
    );
    // CRIT-1: the ~194-char human_action survives the FROZEN 256 bound
    // UNCHANGED (no run of spaces); the asserted tokens land (0-based,
    // with `2099-01-01T00:00:00.000Z`): `next_retry_at` @27-40,
    // timestamp @41-65, `cooldown-clear` @103-117, `account-enable`
    // @146-160 — ALL well inside 256. (Arithmetic also in Task 4.)
    let ha = v["human_action"].as_str().unwrap();
    assert!(
        ha.len() <= 256,
        "CRIT-1 human_action <=256 post-bound: {}",
        ha.len()
    );
    assert!(
        ha.contains("2099-01-01T00:00:00.000Z"),
        "AC1 next_retry_at = earliest cooldown_until: {ha}"
    );
    assert!(
        ha.contains("account-enable") && ha.contains("cooldown-clear"),
        "AC1 operator options listed (both survive the 256 cap): {ha}"
    );
    // AC6: no raw account_id / credential / provider-blob / billing.
    for leak in [
        "\"account_id\"",
        "env:CLAUDE_TOKEN",
        "quota=999",
        "billing acct=secret",
        "raw provider 429",
    ] {
        assert!(!c.body.contains(leak), "AC6 leak {leak:?} in: {}", c.body);
    }
}

/// CRIT-2 regression: the spec's OWN >=2-account scenario MUST keep
/// BOTH per-account sanitized aliases (+ both groups) in the
/// post-bound `offending` — the old `summaries.join(" ; ")` design
/// silently truncated account-B past the FROZEN 256-cap. Arithmetic
/// for job_row(66) (attempt "job-66-att-1", stage "execute", both
/// 24-char RFC3339 timestamps, groups team-a,team-b, aliases
/// acct-a-alias,acct-b-alias): the full aggregate line is exactly 189
/// chars <= 256 ⇒ NOTHING dropped, NO `(+k more)` marker (D11).
#[tokio::test]
async fn all_cooldown_keeps_both_aliases_for_two_accounts() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[
                acct("acct-a", "team-a", true),
                acct("acct-b", "team-b", true),
            ],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    for (a, until) in [
        ("acct-a", "2099-01-01T00:00:00.000Z"),
        ("acct-b", "2099-06-01T00:00:00.000Z"),
    ] {
        store
            .record_cooldown(
                &CooldownRecordInput {
                    account_id: a.to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: NOW.to_string(),
                    cooldown_until: until.to_string(),
                    clamp_evidence: None,
                },
                None,
                NOW,
            )
            .await
            .unwrap();
    }
    let job = job_row(66, NOW);
    store.claim_job(&job).await.unwrap();
    let wp = FakeWp::new();
    write_all_cooldown_pending(&wp, &store, &job, NOW)
        .await
        .unwrap();
    let c = wp.find(66).await.unwrap().expect("workpad");
    let v: serde_json::Value = serde_json::from_str(&extract_json_block(&c.body).unwrap()).unwrap();
    let off = v["offending"].as_str().unwrap();
    assert!(
        off.len() <= 256,
        "D11 offending <=256: {} ({off})",
        off.len()
    );
    assert!(off.contains("acct-a-alias"), "CRIT-2 alias A kept: {off}");
    assert!(
        off.contains("acct-b-alias"),
        "CRIT-2 alias B kept (regression: was silently truncated): {off}"
    );
    assert!(
        off.contains("team-a") && off.contains("team-b"),
        "CRIT-2 both groups kept: {off}"
    );
    assert!(
        !off.contains("(+") && !off.contains(" more)"),
        "CRIT-2 no overflow marker — both fit at 2 accounts: {off}"
    );
}

/// MAJOR-2: AC1's "current stage" rides the `offending` free-text
/// `stage=<job.stage>` prefix, NOT the FROZEN-#63
/// `WorkpadClaim.stage="execute"` hardcode (plan_gate.rs:1484). Prove
/// it with a job whose stage is "plan" (NOT "execute") so the
/// requirement is genuinely exercised, not coincidentally green from
/// an at-execute test job (D12).
#[tokio::test]
async fn all_cooldown_offending_carries_non_execute_stage() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "team-a", true)],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    store
        .record_cooldown(
            &CooldownRecordInput {
                account_id: "acct-a".to_string(),
                provider: "claude".to_string(),
                classifier_reason: "rate_limited".to_string(),
                confidence: "high".to_string(),
                source: "http_status".to_string(),
                stage_attempt_id: None,
                cooldown_started_at: NOW.to_string(),
                cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                clamp_evidence: None,
            },
            None,
            NOW,
        )
        .await
        .unwrap();
    let job = job_row_stage(67, NOW, "plan");
    store.claim_job(&job).await.unwrap();
    let wp = FakeWp::new();
    write_all_cooldown_pending(&wp, &store, &job, NOW)
        .await
        .unwrap();
    let c = wp.find(67).await.unwrap().expect("workpad");
    let v: serde_json::Value = serde_json::from_str(&extract_json_block(&c.body).unwrap()).unwrap();
    let off = v["offending"].as_str().unwrap();
    assert!(off.len() <= 256, "D11 offending <=256: {}", off.len());
    assert!(
        off.contains("stage=plan"),
        "MAJOR-2: AC1 current stage carried via offending prefix (NOT the frozen execute hardcode): {off}"
    );
    assert!(
        !off.contains("stage=execute"),
        "MAJOR-2: offending stage is the job's stage, not the frozen claim stage: {off}"
    );
    // The job DID lease (claimed) so AC1 "stage attempt" is the
    // durable attempt id, not "none".
    assert!(
        off.contains(&format!("attempt={}", job.attempt_id)),
        "AC1 stage attempt carried: {off}"
    );
}

/// AC2: cooled job is excluded (zero leases); after clearing ONE
/// cooldown the FROZEN Tier-A promotion resumes the OLDER pending job
/// (issue 81, claimed earlier) before the NEWER ready issue (82).
#[tokio::test]
async fn dispatch_resumes_older_pending_before_newer_ready_after_clear() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "team-a", true)],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    store
        .record_cooldown(
            &CooldownRecordInput {
                account_id: "acct-a".to_string(),
                provider: "claude".to_string(),
                classifier_reason: "rate_limited".to_string(),
                confidence: "high".to_string(),
                source: "http_status".to_string(),
                stage_attempt_id: None,
                cooldown_started_at: NOW.to_string(),
                cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                clamp_evidence: None,
            },
            None,
            NOW,
        )
        .await
        .unwrap();
    // issue 81 is the OLDER claimed job; it becomes all-cooldown pending.
    let j81 = job_row(81, "2026-05-19T00:00:00.000Z");
    store.claim_job(&j81).await.unwrap();
    let (_f, cfg) = mk_cfg(1);
    let wp = FakeWp::new();
    // Round 1: only issue 81 ready, account cooled -> all-cooldown
    // pending, zero leases (AC2 exclude).
    let src1 = Src(vec![81]);
    let (plan1, _s1) = dispatch_once_with_pending(&cfg, &store, &src1, &wp, NOW)
        .await
        .unwrap();
    assert!(
        plan1.actions.iter().any(|a| matches!(
            a,
            DispatchAction::NoEligibleAccount {
                issue_number: 81,
                outcome: NoEligibleKind::AllCooldown,
                ..
            }
        )),
        "issue 81 all-cooldown: {plan1:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "AC2: zero leases while all-cooled"
    );
    assert_eq!(
        store.find_job_by_issue(81).await.unwrap().unwrap().state,
        "pending",
        "issue 81 parked pending"
    );
    // Clear the cooldown; later round has BOTH the older pending 81 and
    // a newer ready 82. The FROZEN Tier-A promotion (parked_all_cooldown
    // && any_account_not_cooldown) must Start 81 before 82 with one lane.
    store
        .clear_cooldown("acct-a", AuditActorKind::Operator, NOW, None)
        .await
        .unwrap();
    let later = "2026-05-19T02:00:00.000Z";
    let src2 = Src(vec![81, 82]);
    let (plan2, _s2) = dispatch_once_with_pending(&cfg, &store, &src2, &wp, later)
        .await
        .unwrap();
    let started_81 = plan2.actions.iter().any(|a| {
        matches!(
            a,
            DispatchAction::Start {
                issue_number: 81,
                ..
            }
        )
    });
    let started_82 = plan2.actions.iter().any(|a| {
        matches!(
            a,
            DispatchAction::Start {
                issue_number: 82,
                ..
            }
        )
    });
    assert!(
        started_81,
        "AC2: older pending issue 81 resumed first: {plan2:?}"
    );
    assert!(
        !started_82,
        "AC2: newer ready 82 NOT started before the resumed pending 81 (one lane): {plan2:?}"
    );
}

/// AC3: a HARD non-cooldown exclusion (the only account disabled) is a
/// DISTINCT blocked outcome — account_selections.outcome_kind='blocked'
/// with a no_selection_reason, and NO all-cooldown Workpad written.
#[tokio::test]
async fn disabled_account_is_blocked_not_all_cooldown() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "team-a", false)],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let j = job_row(70, NOW);
    store.claim_job(&j).await.unwrap();
    let (_f, cfg) = mk_cfg(4);
    let wp = FakeWp::new();
    let src = Src(vec![70]);
    let (plan, _s) = dispatch_once_with_pending(&cfg, &store, &src, &wp, NOW)
        .await
        .unwrap();
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::NoEligibleAccount {
                issue_number: 70,
                outcome: NoEligibleKind::Blocked,
                ..
            }
        )),
        "AC3: disabled-only -> Blocked, not AllCooldown: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_selections WHERE outcome_kind='blocked' AND no_selection_reason IS NOT NULL"
        ),
        1,
        "AC3: a distinct blocked selection audit row with a reason"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_selections WHERE outcome_kind='all_cooldown'"
        ),
        0,
        "AC3: NOT recorded as all_cooldown"
    );
    // AC3: NO all-cooldown Workpad for the blocked case.
    let c = wp.find(70).await.unwrap();
    let has_all_cd = c
        .map(|c| c.body.contains("all_accounts_cooling_down"))
        .unwrap_or(false);
    assert!(
        !has_all_cd,
        "AC3: no all-cooldown Workpad for a blocked exclusion"
    );
}

/// AC4: manual account ops flip DB state + append an AccountUpdated
/// audit (closed actor kind, NULL actor id, timestamp, old/new state,
/// sanitized reason). reset-health is a composite clear-cooldown+enable.
#[tokio::test]
async fn manual_ops_update_state_and_append_audit() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "team-a", true)],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    // disable
    assert_eq!(
        store
            .set_account_enabled("acct-a", false, AuditActorKind::Operator, NOW, None)
            .await
            .unwrap(),
        AccountEnableOutcome::Changed
    );
    assert!(
        !store
            .get_account_snapshot("acct-a")
            .await
            .unwrap()
            .unwrap()
            .enabled
    );
    let detail = store
        .latest_audit_detail_for_account("acct-a")
        .await
        .unwrap()
        .expect("detail");
    assert!(
        detail.contains("enabled true->false"),
        "AC4 old/new: {detail:?}"
    );
    assert_ne!(detail, "[redacted]");
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_audit_events WHERE event_kind='account_updated' AND actor_kind='operator' AND actor_id IS NULL"
        ),
        1,
        "AC4: AccountUpdated audit, operator actor, NULL actor id"
    );
    // reset-health composite (cooldown then enable). Seed a cooldown so
    // clear has something to do.
    store
        .record_cooldown(
            &CooldownRecordInput {
                account_id: "acct-a".to_string(),
                provider: "claude".to_string(),
                classifier_reason: "rate_limited".to_string(),
                confidence: "high".to_string(),
                source: "http_status".to_string(),
                stage_attempt_id: None,
                cooldown_started_at: NOW.to_string(),
                cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                clamp_evidence: None,
            },
            None,
            NOW,
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .clear_cooldown("acct-a", AuditActorKind::Operator, NOW, None)
            .await
            .unwrap(),
        overmind::token_classifier::CooldownClearOutcome::Cleared
    ));
    assert_eq!(
        store
            .set_account_enabled("acct-a", true, AuditActorKind::Operator, NOW, None)
            .await
            .unwrap(),
        AccountEnableOutcome::Changed
    );
    assert!(
        store
            .get_account_snapshot("acct-a")
            .await
            .unwrap()
            .unwrap()
            .enabled
    );
    assert!(
        store
            .active_cooldown_for("acct-a", NOW)
            .await
            .unwrap()
            .is_none(),
        "AC4: reset-health cleared the cooldown"
    );
}
