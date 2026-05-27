//! Issue 62 (Task 7) — `dispatch_once` async orchestrator integration over
//! a real temp StateStore + a tmp `MasterConfig` (the #59/#60/#61
//! lifecycle-test shape). The ONE bounded GitHub call is the injected
//! `ReadyCandidateSource`; the only DB writes are the existing
//! acquire/record/touch primitives; NO Workpad, NO schema migration.

use std::io::Write;

use overmind::account_selector::{DiversityOutcome, SelectionRecordInput};
use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseAcquireOutcome, LeaseRequest};
use overmind::dispatch::{
    dispatch_once, dispatch_once_reconciled, CandidateDisposition, DispatchAction,
    ReadyCandidateSource,
};
use overmind::reconcile_guard::BoundedPrLookup;
use overmind::state::{JobRow, StateStore};
use overmind::token_classifier::CooldownRecordInput;
use overmind::workpad::{WorkpadComment, WorkpadStore};

/// Test-local fake (the crate's own `FakeReadyCandidateSource` is
/// `#[cfg(test)]`-gated and therefore NOT visible to this external
/// integration-test crate — execution-discovered).
struct FakeReadyCandidateSource {
    numbers: Vec<u64>,
}
#[async_trait::async_trait]
impl ReadyCandidateSource for FakeReadyCandidateSource {
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
        Ok(self.numbers.clone())
    }
}

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

/// A `MasterConfig` loaded from a tmp YAML whose enabled workers sum to
/// `max_lanes` lanes (one worker, one entry).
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

fn acct(id: &str) -> AccountSnapshotInput {
    AccountSnapshotInput {
        account_id: id.to_string(),
        alias: format!("{id}-alias"),
        group: "team-alpha".to_string(),
        provider: "claude".to_string(),
        credential_ref: "env:CLAUDE_TOKEN".to_string(),
        enabled: true,
        weight: 1,
        max_concurrent_leases: 4,
    }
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
        created_at: "2026-05-18T00:00:00Z".to_string(),
        updated_at: "2026-05-18T00:00:00Z".to_string(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: None,
        pr_number: pr.map(|p| p.to_string()),
        pr_url: pr.map(|_| "https://example/pr".to_string()),
        last_heartbeat_at: None,
    }
}

const NOW: &str = "2026-05-18T00:00:00.000Z";

/// Raw rusqlite count of a `WHERE`-filtered table (the
/// `selection_lifecycle.rs:38` raw-connection idiom).
fn count(db_path: &std::path::Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db_path).expect("open db");
    conn.query_row(sql, [], |r| r.get(0)).expect("count query")
}

fn schema_version(db_path: &std::path::Path) -> i64 {
    let conn = rusqlite::Connection::open(db_path).expect("open db for schema check");
    conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )
    .expect("query schema_version")
}

/// AC: two fresh issues + two accounts + lane_capacity 2 ⇒ two parallel
/// Starts, each backed by a real lease + stage_attempt + selected audit.
#[tokio::test]
async fn dispatch_once_starts_parallel_leases() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a"), acct("acct-b")],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(2);
    let src = FakeReadyCandidateSource {
        numbers: vec![101, 102],
    };

    let (plan, summary) = dispatch_once(&cfg, &store, &src, NOW).await.unwrap();
    assert_eq!(summary.started, 2, "two parallel Starts: {plan:?}");
    assert_eq!(summary.queued, 0);

    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        2,
        "two active leases"
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM stage_attempts"),
        2,
        "two stage_attempts"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_selections WHERE outcome_kind='selected'"
        ),
        2,
        "two selected audit rows"
    );
}

/// AC4 end-to-end through the orchestrator: a resumable prior job (issue
/// 100, no active lease) MUST win the single lane over a brand-new issue
/// 200 — issue 100 Starts (with its existing job_id + `execute` stage),
/// issue 200 is `Queued{LaneCapacityExhausted}`.
#[tokio::test]
async fn dispatch_once_ac4_resumable_preferred_over_new() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // Prior resumable job for issue 100 — `executing`, stage `execute`,
    // NO PR, NO lease acquired (so it is not Skip{ActiveJobLeased}).
    store
        .claim_job(&job_row(100, "job-100", "executing", "execute", None))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(1); // exactly ONE lane
    let src = FakeReadyCandidateSource {
        numbers: vec![100, 200],
    };

    let (plan, summary) = dispatch_once(&cfg, &store, &src, NOW).await.unwrap();
    assert_eq!(summary.started, 1, "exactly one lane consumed: {plan:?}");
    assert_eq!(summary.queued, 1);

    // Issue 100 got the Start — with its EXISTING job_id and `execute`.
    let started_100 = plan.actions.iter().any(|a| {
        matches!(
            a,
            DispatchAction::Start { issue_number: 100, job_id, stage, .. }
                if job_id == "job-100" && stage == "execute"
        )
    });
    assert!(started_100, "resumable issue 100 must Start: {plan:?}");
    let queued_200 = plan.actions.iter().any(|a| {
        matches!(
            a,
            DispatchAction::Queued {
                issue_number: 200,
                reason: overmind::dispatch::QueuedReason::LaneCapacityExhausted,
            }
        )
    });
    assert!(
        queued_200,
        "brand-new issue 200 must be Queued{{LaneCapacityExhausted}}: {plan:?}"
    );

    // The real lease/stage_attempt/selection rows belong to the issue-100
    // job at stage `execute`.
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases \
             WHERE job_id='job-100' AND stage='execute' AND released_at IS NULL"
        ),
        1,
        "issue-100 job holds the single lane"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM stage_attempts WHERE job_id='job-100'"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_selections \
             WHERE job_id='job-100' AND stage='execute' AND outcome_kind='selected'"
        ),
        1
    );
}

/// Active-PR job ⇒ Skip{ActivePr}; a job WITH an active lease ⇒
/// Skip{ActiveJobLeased}; a fresh issue ⇒ Start.
#[tokio::test]
async fn dispatch_once_excludes_active_pr_and_leased() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();

    // 300: has a PR -> Skip{ActivePr}.
    store
        .claim_job(&job_row(300, "job-300", "pr_open", "verify", Some("12")))
        .await
        .unwrap();
    // 301: a job + a directly-acquired active lease -> Skip{ActiveJobLeased}.
    store
        .claim_job(&job_row(301, "job-301", "executing", "execute", None))
        .await
        .unwrap();
    let acq = store
        .acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-301".to_string(),
                attempt_id: "job-301-att-1".to_string(),
                issue_number: 301,
                stage: "execute".to_string(),
                account_id: "acct-a".to_string(),
            },
            NOW,
            "2026-05-18T01:00:00.000Z",
        )
        .await
        .unwrap();
    assert!(
        matches!(acq, LeaseAcquireOutcome::Acquired(_)),
        "seed lease for 301 must acquire: {acq:?}"
    );

    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource {
        numbers: vec![300, 301, 302],
    };
    let (plan, _summary) = dispatch_once(&cfg, &store, &src, NOW).await.unwrap();

    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Skip {
                issue_number: 300,
                reason: overmind::dispatch::CandidateDisposition::ActivePr,
            }
        )),
        "issue 300 -> Skip{{ActivePr}}: {plan:?}"
    );
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Skip {
                issue_number: 301,
                reason: overmind::dispatch::CandidateDisposition::ActiveJobLeased,
            }
        )),
        "issue 301 -> Skip{{ActiveJobLeased}}: {plan:?}"
    );
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Start {
                issue_number: 302,
                ..
            }
        )),
        "fresh issue 302 -> Start: {plan:?}"
    );
}

/// The only account is in an active (far-future) cooldown ⇒ the planner
/// emits `NoEligibleAccount{AllCooldown}`: an `all_cooldown` selection
/// audit row is recorded and ZERO leases are taken.
#[tokio::test]
async fn dispatch_once_all_cooldown_records_audit_no_lease() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // Far-future cooldown -> active for `NOW` (cooldown_until > now).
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

    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![777] };
    let (plan, summary) = dispatch_once(&cfg, &store, &src, NOW).await.unwrap();

    assert_eq!(
        summary.no_eligible, 1,
        "all-cooldown -> no_eligible: {plan:?}"
    );
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::NoEligibleAccount {
                issue_number: 777,
                outcome: overmind::dispatch::NoEligibleKind::AllCooldown,
                ..
            }
        )),
        "issue 777 -> NoEligibleAccount{{AllCooldown}}: {plan:?}"
    );

    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_selections WHERE outcome_kind='all_cooldown'"
        ),
        1,
        "an all_cooldown selection audit row is recorded"
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "no lease is taken when all accounts are in cooldown"
    );
}

/// Two fresh issues, two accounts, but only ONE lane ⇒ exactly one Start
/// (one active lease) and the other issue Queued{LaneCapacityExhausted}.
#[tokio::test]
async fn dispatch_once_lane_capacity_queues() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a"), acct("acct-b")],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(1);
    let src = FakeReadyCandidateSource {
        numbers: vec![401, 402],
    };

    let (plan, summary) = dispatch_once(&cfg, &store, &src, NOW).await.unwrap();
    assert_eq!(summary.started, 1, "one lane -> one Start: {plan:?}");
    assert_eq!(summary.queued, 1);

    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        1,
        "exactly one active lease"
    );
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Queued {
                reason: overmind::dispatch::QueuedReason::LaneCapacityExhausted,
                ..
            }
        )),
        "the other issue is Queued{{LaneCapacityExhausted}}: {plan:?}"
    );
}

/// AC7: exactly ONE GitHub call per `dispatch_once` — a counting source
/// asserts `list_ready` ran exactly once.
#[tokio::test]
async fn dispatch_once_bounded_github() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct CountingSource {
        calls: Arc<AtomicUsize>,
        numbers: Vec<u64>,
    }
    #[async_trait::async_trait]
    impl ReadyCandidateSource for CountingSource {
        async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.numbers.clone())
        }
    }

    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(2);
    let calls = Arc::new(AtomicUsize::new(0));
    let src = CountingSource {
        calls: calls.clone(),
        numbers: vec![501],
    };

    let _ = dispatch_once(&cfg, &store, &src, NOW).await.unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "exactly one GitHub list_ready call per dispatch_once"
    );
}

/// `dispatch_once` performs NO schema migration: the store is not migrated by `dispatch_once`
/// (it is already at the current schema version (v8)).
#[tokio::test]
async fn dispatch_once_no_migration_schema_stays_at_current_version() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(2);
    let src = FakeReadyCandidateSource { numbers: vec![601] };
    let _ = dispatch_once(&cfg, &store, &src, NOW).await.unwrap();

    let db = dir.path().join("state.db");
    assert_eq!(
        schema_version(&db),
        9,
        "dispatch_once must not migrate the schema"
    );
}

// ---- AC7: dispatch_once_reconciled integration tests ---------------------

// Test-local fakes (the crate's own `FakeWorkpadStore`/`FakeBoundedPrLookup`
// are `#[cfg(test)]`-gated inside the crate and NOT visible to this
// external integration-test crate). `FakeWp` mirrors
// `all_cooldown_lifecycle.rs:32-70` EXACTLY; `FakeBoundedPrLookup` is the
// minimal external impl of the `pub` `BoundedPrLookup` trait.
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

struct FakeBoundedPrLookup {
    number: Option<String>,
}
#[async_trait::async_trait]
impl BoundedPrLookup for FakeBoundedPrLookup {
    async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
        Ok(self.number.clone())
    }
}

/// AC7-1: clean proceed — a brand-new ready issue with no prior claim
/// still Starts through the `dispatch_once_reconciled` wrapper (the
/// guard is a no-op pass-through on Proceed; behaviour is unchanged
/// from #62's bare `dispatch_once`).
#[tokio::test]
async fn dispatch_once_clean_proceed_starts_unchanged() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(2);
    let src = FakeReadyCandidateSource { numbers: vec![910] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(summary.started, 1, "clean issue Starts: {plan:?}");
    assert!(plan.actions.iter().any(|a| matches!(
        a,
        DispatchAction::Start {
            issue_number: 910,
            ..
        }
    )));
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        1,
        "clean proceed acquires exactly one lease (unchanged behaviour)"
    );
    // The guard recorded NO decision on a Proceed.
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM reconciliation_decisions"),
        0,
        "Proceed records no reconciliation decision"
    );
}

/// AC7-2: duplicate active job — a prior `executing` job (NOT leased,
/// so #62 would Tier-A resume it) is now GATED through the
/// `dispatch_once_reconciled` wrapper: the reconciliation guard
/// classifies `Blocked` (a duplicate-run conflict) ⇒ the issue never
/// enters the byte-frozen `dispatch_once` candidate list ⇒ surfaced as
/// Skip{AmbiguousReconcile}, NO lease.
#[tokio::test]
async fn dispatch_once_duplicate_active_job_is_gated_no_lease() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    store
        .claim_job(&job_row(920, "job-920", "executing", "execute", None))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![920] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(summary.started, 0, "active job must NOT Start: {plan:?}");
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Skip {
                issue_number: 920,
                reason: CandidateDisposition::AmbiguousReconcile,
            }
        )),
        "gated active job downgraded to Skip{{AmbiguousReconcile}}: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "duplicate-run prevention: NO lease acquired before the gate"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM reconciliation_decisions WHERE job_id='job-920'"
        ),
        1,
        "the gating decision is recorded (AC6)"
    );
}

/// AC7-3: duplicate PR — PRE-#72-PLANNER NON-REGRESSION (honest framing,
/// Patch 6). This test does NOT exercise the #72 reconciliation gate:
/// the pre-existing #51/#62 PURE planner Skips a durable-`pr_number` row
/// as `ActivePr` BEFORE the candidate ever reaches `dispatch_once`'s
/// Start arm, so the #72 gate never runs for issue 930. It asserts only
/// that the pre-#72 duplicate-PR prevention still holds (issue NOT
/// Started, NO lease, DB-first, no gh). The #72 gate's duplicate-PR &
/// `Done` classification is GENUINELY covered by the `reconcile_guard`
/// unit tests (`d5_2_*`, `db_first_pr_skips_the_bounded_gh_call`,
/// `ambiguous_workpad_pr_opened_triggers_bounded_gh`) + the
/// `reconcile-dispatch` CLI verb + the `dispatch_once_reconciled`
/// Workpad-aware integration test below — NOT by this test.
#[tokio::test]
async fn dispatch_once_duplicate_pr_db_first_no_lease() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    store
        .claim_job(&job_row(930, "job-930", "verifying", "verify", Some("777")))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![930] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(summary.started, 0, "duplicate PR must NOT Start: {plan:?}");
    // Pre-#72-planner non-regression: #51/#62's pure planner Skips a
    // pr_number row as ActivePr BEFORE the walk, so it never reaches the
    // Start arm and the #72 gate is NOT exercised here. This asserts the
    // pre-existing duplicate-PR prevention only: issue NOT started, NO
    // lease/PR-redispatch (DB-first, no gh).
    assert!(
        !plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Start {
                issue_number: 930,
                ..
            }
        )),
        "issue 930 (durable PR) must never Start: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "pre-#72 duplicate-PR prevention: NO lease (DB-first, no gh)"
    );
}

/// AC7-4: parked-`pending` job RESUMES through the gate (Patch 1 + Patch
/// 3 semantics). This case REACHES the #72 gate's `Resume` continuation
/// path. Setup: claim issue 940 as `executing`, record an `all_cooldown`
/// selection (simulating the durable state left by a prior
/// `dispatch_once_with_pending` all-cooldown parking cycle), then
/// transition it to `pending` via `set_job_state`. Then dispatch:
/// the parked `pending` job (consistent evidence, no lease, no PR, no
/// observable Workpad disagreement) classifies `Resume` — a LEGITIMATE
/// NON-CONFLICTING CONTINUATION (the AC1/AC5 resume path) — so it
/// CONTINUES to lease acquisition and is STARTED, and NO gating
/// reconciliation decision row is recorded for a clean Resume. (This is
/// the Proceed-or-Resume-continues rule that keeps #64's all-cooldown-
/// resume contract passing.)
#[tokio::test]
async fn dispatch_once_parked_pending_resumes_through_gate() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // Claim issue 940 as `executing` (the starting state before parking).
    store
        .claim_job(&job_row(940, "job-940", "executing", "execute", None))
        .await
        .unwrap();
    // Record an `all_cooldown` selection (the durable evidence that
    // `dispatch_once_with_pending` leaves behind; makes `parked_all_cooldown=true`
    // so bare `dispatch_once` can resume it as Tier-A).
    store
        .record_selection(
            &SelectionRecordInput {
                job_id: "job-940".to_string(),
                attempt_id: "job-940-att-1".to_string(),
                stage: "execute".to_string(),
                policy_name: "p-default".to_string(),
                eligible_count: 0,
                excluded_count: 1,
                selected_account_id: None,
                selected_alias: None,
                selected_group: None,
                selected_rank: None,
                diversity_outcome: DiversityOutcome::NotApplicable.as_str().to_string(),
                outcome_kind: "all_cooldown".to_string(),
                no_selection_reason: None,
            },
            "{}",
            NOW,
        )
        .await
        .unwrap();
    // Transition to `pending` (mirrors `write_all_cooldown_pending`'s
    // `set_job_state(...,"pending",...)` — the LOAD-BEARING DB state that
    // makes the next round's `parked_all_cooldown=true` Tier-A promotion work).
    store
        .set_job_state("job-940", "pending", "execute", NOW)
        .await
        .unwrap();

    let (_f, cfg) = mk_cfg(1); // exactly ONE lane (mirror #64)
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let db = dir.path().join("state.db");

    // The parked `pending` job classifies `Resume` (consistent evidence,
    // no lease/PR, no observable Workpad disagreement) ⇒ the gate is a
    // no-op pass-through; the issue continues to bare `dispatch_once`
    // which detects `parked_all_cooldown=true` (from the `all_cooldown`
    // selection row) + account not cooled ⇒ Tier-A promotion ⇒ Started.
    // A clean Resume records NO gating decision row.
    let later = "2026-05-19T02:00:00.000Z";
    let src = FakeReadyCandidateSource { numbers: vec![940] };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, later)
        .await
        .unwrap();
    assert_eq!(
        summary.started, 1,
        "the parked pending job RESUMES into a Start (Resume continues like Proceed): {plan:?}"
    );
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Start {
                issue_number: 940,
                ..
            }
        )),
        "issue 940 Started via the Resume continuation path: {plan:?}"
    );
    assert!(
        !plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Skip {
                issue_number: 940,
                reason: CandidateDisposition::AmbiguousReconcile,
            }
        )),
        "a clean Resume must NOT be downgraded to Skip{{AmbiguousReconcile}}: {plan:?}"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        1,
        "the resumed pending job holds exactly one lease"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM reconciliation_decisions WHERE job_id='job-940'"
        ),
        0,
        "a clean Resume is a non-conflicting continuation — NO gating decision row recorded (Patch-1/Patch-3 semantics)"
    );
}

/// AC7-5: ambiguous source-of-truth — PRE-#72-PLANNER NON-REGRESSION
/// (honest framing, Patch 6). This test does NOT exercise the #72
/// reconciliation gate: the pre-existing #51/#62 PURE planner maps any
/// non-empty prior row in an unknown jobs.state to a reject/surface
/// `AmbiguousReconcile` Skip BEFORE the candidate reaches
/// `dispatch_once`'s Start arm, so the #72 gate never runs for issue
/// 950. It asserts only that the pre-#72 ambiguous-prior prevention
/// still holds (issue NOT Started, NO lease). The #72 gate's ambiguous /
/// `PendingAttach` classification is GENUINELY covered by the
/// `reconcile_guard` unit tests (`d5_6_*`, `d5_total_*`,
/// `invariant_never_proceed_*`) + the `reconcile-dispatch` CLI verb +
/// the `dispatch_once_reconciled` Workpad-aware integration test — NOT
/// by this test.
#[tokio::test]
async fn dispatch_once_ambiguous_source_of_truth_is_gated() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // An unknown jobs.state — #51/#62's frozen pure planner maps any
    // non-empty prior row to a reject/surface verdict BEFORE the walk,
    // so the #72 gate is NOT exercised here.
    store
        .claim_job(&job_row(950, "job-950", "weird-unknown", "plan", None))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![950] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(
        summary.started, 0,
        "ambiguous prior must NOT Start: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "pre-#72 ambiguous-prior prevention: NO lease"
    );
}

/// Defensive: ALL candidates gated — both ready issues have an active
/// `executing` job with no lease (would be Tier-A resumable in bare
/// `dispatch_once`), but the reconciliation guard classifies both as
/// `Blocked` ⇒ `continuing` is empty ⇒ `dispatch_once` runs over an
/// empty `FilteredSource([])` ⇒ zero Starts, zero active leases.
/// The merged plan surfaces BOTH as `Skip{AmbiguousReconcile}` and the
/// recomputed `DispatchSummary` is internally consistent: `started==0`,
/// `lane_capacity` equals the configured cluster capacity (not zero —
/// it is state/cfg-derived, not candidate-derived), and 2
/// `reconciliation_decisions` rows are recorded (one per gated job).
#[tokio::test]
async fn dispatch_once_reconciled_all_candidates_gated_yields_no_starts() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // Seed TWO ready issues, each with an `executing` job and no lease.
    // The reconciliation guard classifies these as Blocked (duplicate
    // active-job conflict) — neither should ever acquire a lease.
    store
        .claim_job(&job_row(970, "job-970", "executing", "execute", None))
        .await
        .unwrap();
    store
        .claim_job(&job_row(971, "job-971", "executing", "execute", None))
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(4); // lane_capacity=4 from config; must survive in summary
    let src = FakeReadyCandidateSource {
        numbers: vec![970, 971],
    };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();

    // Zero Starts: both were gated before dispatch_once ever ran.
    assert_eq!(summary.started, 0, "all-gated: zero Starts: {plan:?}");
    assert_eq!(summary.queued, 0, "all-gated: zero Queued: {plan:?}");

    // Both issues present as Skip{AmbiguousReconcile}.
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Skip {
                issue_number: 970,
                reason: CandidateDisposition::AmbiguousReconcile,
            }
        )),
        "issue 970 must be Skip{{AmbiguousReconcile}}: {plan:?}"
    );
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Skip {
                issue_number: 971,
                reason: CandidateDisposition::AmbiguousReconcile,
            }
        )),
        "issue 971 must be Skip{{AmbiguousReconcile}}: {plan:?}"
    );

    // Exactly 2 Skip actions (one per gated issue), nothing else.
    let skip_count = plan
        .actions
        .iter()
        .filter(|a| matches!(a, DispatchAction::Skip { .. }))
        .count();
    assert_eq!(skip_count, 2, "exactly 2 gated skips in actions: {plan:?}");
    assert_eq!(plan.actions.len(), 2, "no extra actions: {plan:?}");

    // Summary is internally consistent: skipped reflects both gated issues.
    assert_eq!(
        summary.skipped, 2,
        "skipped count must be 2 (both gated): {plan:?}"
    );
    assert_eq!(
        summary.started + summary.skipped + summary.no_eligible + summary.queued,
        2,
        "summary total must equal candidate count: {plan:?}"
    );

    // lane_capacity is cfg-derived (4), NOT zeroed by the all-gated path.
    assert_eq!(
        summary.lane_capacity, 4,
        "lane_capacity must reflect cfg (not 0): {plan:?}"
    );

    let db = dir.path().join("state.db");
    // No leases: neither job acquired any lease.
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "all-gated: zero leases in DB"
    );
    // Two reconciliation_decisions rows: one per gated job.
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM reconciliation_decisions"),
        2,
        "one reconciliation_decisions row per gated job (AC6)"
    );
}

/// AC2/AC4 at the REAL dispatch path: a Workpad-aware integration case
/// proving `dispatch_once_reconciled` consults the REAL (test-fake)
/// Workpad + bounded gh. A prior `verifying` job with NO durable
/// `pr_number` but a Workpad whose machine block is `pr_opened` is
/// AMBIGUOUS ⇒ the wrapper consults the bounded gh (which finds PR
/// #424) ⇒ the guard classifies `Done` ⇒ gated, NO lease, decision
/// recorded. This is the case the bare byte-frozen `dispatch_once`
/// (no Workpad/gh) could NEVER detect — it is the AC2/AC4 coverage at
/// the operator dispatch path.
#[tokio::test]
async fn dispatch_once_reconciled_consults_workpad_and_bounded_gh() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // Prior job, NO durable pr_number (DB inconclusive on PR).
    store
        .claim_job(&job_row(960, "job-960", "verifying", "verify", None))
        .await
        .unwrap();
    // A Workpad whose machine block says pr_opened (issue-side source) —
    // disagrees with the DB (no pr_number) ⇒ ambiguous ⇒ bounded gh.
    let wp = FakeWp::new();
    wp.create(
        960,
        &overmind::workpad::render_workpad_body(&overmind::workpad::WorkpadClaim {
            job_id: "job-960".into(),
            attempt_id: "job-960-att-1".into(),
            issue_number: 960,
            state: overmind::workpad::WorkpadState::PrOpened,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            updated_at: NOW.into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![],
            created_follow_ups: vec![],
            held_follow_ups: vec![],
            dry_run_audit: None,
        }),
    )
    .await
    .unwrap();
    // The bounded gh lookup finds an existing PR for the branch.
    let gh = FakeBoundedPrLookup {
        number: Some("424".into()),
    };
    let (_f, cfg) = mk_cfg(4);
    let src = FakeReadyCandidateSource { numbers: vec![960] };
    let (plan, summary) = dispatch_once_reconciled(&cfg, &store, &src, &wp, &gh, NOW)
        .await
        .unwrap();
    assert_eq!(
        summary.started, 0,
        "Workpad pr_opened + gh-found PR ⇒ Done ⇒ NOT Started: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "Workpad/gh-detected duplicate-PR: NO lease"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM reconciliation_decisions WHERE job_id='job-960'"
        ),
        1,
        "the Done (conflict) decision is recorded (AC6) — proves the wrapper consulted the real Workpad + bounded gh (AC2/AC4)"
    );
}

// ---- #145: dependency-reconcile preflight wrapper ----
struct CountingReconciler {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fail: bool,
}
#[async_trait::async_trait]
impl overmind::dispatch::DependencyReconciler for CountingReconciler {
    async fn reconcile(&self, _now: &str) -> anyhow::Result<()> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail {
            anyhow::bail!("reconcile infra failure");
        }
        Ok(())
    }
}

#[tokio::test]
async fn dep_reconcile_runs_once_then_dispatches() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(2);
    let src = FakeReadyCandidateSource { numbers: vec![910] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rec = CountingReconciler {
        calls: calls.clone(),
        fail: false,
    };
    let (plan, summary) =
        overmind::dispatch::dispatch_once_dep_reconciled(&cfg, &store, &src, &wp, &gh, &rec, NOW)
            .await
            .unwrap();
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "reconcile runs exactly once"
    );
    assert_eq!(
        summary.started, 1,
        "clean no-op reconcile still dispatches: {plan:?}"
    );
    assert!(plan.actions.iter().any(|a| matches!(
        a,
        DispatchAction::Start {
            issue_number: 910,
            ..
        }
    )));
}

#[tokio::test]
async fn dep_reconcile_infra_failure_aborts_without_lease() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(2);
    let src = FakeReadyCandidateSource { numbers: vec![910] };
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let rec = CountingReconciler {
        calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        fail: true,
    };
    let res =
        overmind::dispatch::dispatch_once_dep_reconciled(&cfg, &store, &src, &wp, &gh, &rec, NOW)
            .await;
    assert!(
        res.is_err(),
        "preflight infra failure must surface as dispatch error"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_leases WHERE released_at IS NULL"
        ),
        0,
        "no lease acquired when preflight fails"
    );
}

#[tokio::test]
async fn dep_reconcile_prunes_stale_before_listing_never_leases() {
    // Reconciler prunes #920 from the shared ready set BEFORE listing ⇒ #920 never leases.
    let ready = std::sync::Arc::new(std::sync::Mutex::new(vec![910u64, 920u64]));
    struct PruningReconciler(std::sync::Arc<std::sync::Mutex<Vec<u64>>>);
    #[async_trait::async_trait]
    impl overmind::dispatch::DependencyReconciler for PruningReconciler {
        async fn reconcile(&self, _now: &str) -> anyhow::Result<()> {
            self.0.lock().unwrap().retain(|n| *n != 920);
            Ok(())
        }
    }
    struct SharedSource(std::sync::Arc<std::sync::Mutex<Vec<u64>>>);
    #[async_trait::async_trait]
    impl overmind::dispatch::ReadyCandidateSource for SharedSource {
        async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
            Ok(self.0.lock().unwrap().clone())
        }
    }
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a")], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    let (_f, cfg) = mk_cfg(2);
    let wp = FakeWp::new();
    let gh = FakeBoundedPrLookup { number: None };
    let (plan, _summary) = overmind::dispatch::dispatch_once_dep_reconciled(
        &cfg,
        &store,
        &SharedSource(ready.clone()),
        &wp,
        &gh,
        &PruningReconciler(ready.clone()),
        NOW,
    )
    .await
    .unwrap();
    assert!(
        !plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::Start {
                issue_number: 920,
                ..
            }
        )),
        "stale blocked #920 must not be leased: {plan:?}"
    );
}
