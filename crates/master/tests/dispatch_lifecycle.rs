//! Issue 62 (Task 7) — `dispatch_once` async orchestrator integration over
//! a real temp StateStore + a tmp `MasterConfig` (the #59/#60/#61
//! lifecycle-test shape). The ONE bounded GitHub call is the injected
//! `ReadyCandidateSource`; the only DB writes are the existing
//! acquire/record/touch primitives; NO Workpad, NO schema migration.

use std::io::Write;

use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseAcquireOutcome, LeaseRequest};
use overmind::dispatch::{dispatch_once, DispatchAction, ReadyCandidateSource};
use overmind::state::{JobRow, StateStore};
use overmind::token_classifier::CooldownRecordInput;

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
        8,
        "dispatch_once must not migrate the schema"
    );
}
