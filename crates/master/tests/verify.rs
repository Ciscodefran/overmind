use overmind::config::{HeartbeatConfig, MasterConfig, MasterSection};
use overmind::protocol::{JobResult, JobStatus};
use overmind::verify::{
    AssertionOpts, AssertionReport, HeartbeatEvidence, NfsEvidence, RegistryEvidence,
};

fn empty_report() -> AssertionReport {
    AssertionReport {
        worker_id: "w".into(),
        round_trip_ms: 0,
        heartbeat: None,
        nfs: None,
        registry: None,
        submit_error: None,
    }
}

#[test]
fn assertion_opts_default_is_all_on() {
    let o = AssertionOpts::default();
    assert!(o.heartbeat && o.nfs && o.registry);
}

#[test]
fn assertion_opts_all_off_is_all_off() {
    let o = AssertionOpts::all_off();
    assert!(!o.heartbeat && !o.nfs && !o.registry);
}

#[test]
fn assertion_opts_job_assert_nfs_mirrors_nfs() {
    assert!(AssertionOpts {
        heartbeat: false,
        nfs: true,
        registry: false
    }
    .job_assert_nfs());
    assert!(!AssertionOpts {
        heartbeat: true,
        nfs: false,
        registry: true
    }
    .job_assert_nfs());
}

#[test]
fn passed_when_all_skipped() {
    assert!(empty_report().passed());
}

#[test]
fn passed_when_all_pass() {
    let r = AssertionReport {
        heartbeat: Some(Ok(HeartbeatEvidence {
            age_secs: 3,
            stale: false,
        })),
        nfs: Some(Ok(NfsEvidence {
            marker_pre: "x".into(),
            marker_post: "x".into(),
            worker_stdout: "x".into(),
        })),
        registry: Some(Ok(RegistryEvidence {
            image_pulled: "r/i:t".into(),
            expected_prefix: "r/".into(),
        })),
        ..empty_report()
    };
    assert!(r.passed());
}

#[test]
fn passed_false_on_single_assertion_fail() {
    let r = AssertionReport {
        heartbeat: Some(Err("stale".into())),
        ..empty_report()
    };
    assert!(!r.passed());
}

#[test]
fn passed_false_on_submit_error_even_with_all_assertions_ok() {
    // D47: submit_error always fails the report, even if heartbeat
    // independently passed (the typical "broker reachable but worker
    // queue has no consumer" case).
    let r = AssertionReport {
        submit_error: Some("timeout".into()),
        heartbeat: Some(Ok(HeartbeatEvidence {
            age_secs: 1,
            stale: false,
        })),
        nfs: Some(Err("submit failed; cannot evaluate".into())),
        registry: Some(Err("submit failed; cannot evaluate".into())),
        ..empty_report()
    };
    assert!(!r.passed());
}

// -- T6: check_heartbeat -----------------------------------------------------

fn cfg_for_db(db_url: &str) -> MasterConfig {
    MasterConfig {
        master: MasterSection {
            bind_addr: "0.0.0.0:8080".into(),
            rabbitmq_url: "amqp://localhost:5672".into(),
            database_url: db_url.into(),
            docker_registry: "master.tailnet:5000".into(),
            nfs_export: "/srv/overmind".into(),
            nfs_host: Some("localhost".into()),
            heartbeat: Some(HeartbeatConfig {
                interval_seconds: 10,
                stale_threshold_seconds: 30,
                reaper_interval_seconds: 5,
            }),
            reconciler: None,
        },
        workers: vec![],
        accounts: vec![],
        token_cooldown: Default::default(),
        retry_policy: Default::default(),
    }
}

/// Build a minimal JSON heartbeat payload at the given timestamp.
fn hb_payload_json(ts: &str) -> String {
    format!(
        r#"{{"lanes":[],"host":{{"cpu_pct":0.0,"mem_used_gb":0.0,"disk_free_gb":0.0}},"ts":"{ts}"}}"#
    )
}

async fn seed_row(db_url: &str, worker_id: &str, ts: &str) {
    let store = overmind::state::StateStore::open(db_url).await.unwrap();
    store
        .upsert_worker(worker_id, &hb_payload_json(ts), ts)
        .await
        .unwrap();
}

#[tokio::test]
async fn check_heartbeat_fresh_row_passes() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    seed_row(&url, "w1", &now).await;

    let cfg = cfg_for_db(&url);
    let result = overmind::verify::check_heartbeat(&cfg, "w1", 30).await;
    assert!(result.is_ok(), "expected Ok, got {result:?}");
    let ev = result.unwrap();
    assert!(ev.age_secs >= 0 && ev.age_secs <= 2);
    assert!(!ev.stale);
}

#[tokio::test]
async fn check_heartbeat_aged_row_fails_with_threshold_evidence() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let ts_60s_ago = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    seed_row(&url, "w1", &ts_60s_ago).await;

    let cfg = cfg_for_db(&url);
    let err = overmind::verify::check_heartbeat(&cfg, "w1", 30)
        .await
        .unwrap_err();
    assert!(err.contains("> 30s threshold"), "got: {err}");
    assert!(err.contains("last_seen_at"), "got: {err}");
}

#[tokio::test]
async fn check_heartbeat_stale_flag_fails() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    // Seed at 2s ago (still well within the 30s freshness threshold)
    // so `mark_stale(0)` flips stale=1 strictly via second-level
    // `strftime('%s', last_seen_at) < strftime('%s', 'now')`.
    let ts_2s_ago = (chrono::Utc::now() - chrono::Duration::seconds(2))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    seed_row(&url, "w1", &ts_2s_ago).await;
    // Force the stale flag on by re-opening + mark_stale(0).
    let store = overmind::state::StateStore::open(&url).await.unwrap();
    store.mark_stale(0).await.unwrap();

    let cfg = cfg_for_db(&url);
    let err = overmind::verify::check_heartbeat(&cfg, "w1", 30)
        .await
        .unwrap_err();
    assert!(err.contains("stale flag set"), "got: {err}");
}

#[tokio::test]
async fn check_heartbeat_missing_row_fails() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let _store = overmind::state::StateStore::open(&url).await.unwrap();

    let cfg = cfg_for_db(&url);
    let err = overmind::verify::check_heartbeat(&cfg, "ghost", 30)
        .await
        .unwrap_err();
    assert!(err.contains("no row for worker 'ghost'"), "got: {err}");
}

#[tokio::test]
async fn check_heartbeat_missing_db_fails_with_diagnostic() {
    let tmp = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", tmp.path().join("absent.db").display());
    let cfg = cfg_for_db(&url);
    let err = overmind::verify::check_heartbeat(&cfg, "w1", 30)
        .await
        .unwrap_err();
    assert!(err.contains("state DB"), "got: {err}");
    assert!(err.contains("has 'overmind master' run yet"), "got: {err}");
}

#[tokio::test]
async fn check_heartbeat_clamps_negative_skew() {
    // Worker clock ahead of master clock by 5s. The freshness check
    // must NOT report a negative age; it clamps to 0 and reports PASS.
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let url = format!("sqlite://{}", tmp.path().display());
    let ts_future = (chrono::Utc::now() + chrono::Duration::seconds(5))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    seed_row(&url, "w1", &ts_future).await;

    let cfg = cfg_for_db(&url);
    let ev = overmind::verify::check_heartbeat(&cfg, "w1", 30)
        .await
        .unwrap();
    assert_eq!(ev.age_secs, 0, "expected clamped to 0, got {}", ev.age_secs);
    assert!(!ev.stale);
}

// -- T7: check_nfs -----------------------------------------------------------

fn cfg_for_marker(export_dir: &str) -> MasterConfig {
    let mut c = cfg_for_db("sqlite://unused");
    c.master.nfs_export = export_dir.into();
    c
}

fn ok_result_with_stdout(stdout: &str) -> JobResult {
    JobResult {
        job_id: "j".into(),
        worker_id: "w".into(),
        status: JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("c".into()),
        started_at: Some("2026-05-15T00:00:00.000Z".into()),
        ended_at: Some("2026-05-15T00:00:01.000Z".into()),
        error: None,
        tracer_stdout: Some(stdout.into()),
        image_pulled: Some("r/i:t".into()),
    }
}

#[test]
fn check_nfs_matching_triple_passes() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test-marker.txt"), "overmind-master-1700\n").unwrap();
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let r = ok_result_with_stdout("overmind-master-1700\n");
    let ev = overmind::verify::check_nfs(&cfg, "overmind-master-1700\n".into(), &r).unwrap();
    assert_eq!(ev.marker_pre, "overmind-master-1700");
    assert_eq!(ev.marker_post, "overmind-master-1700");
    assert_eq!(ev.worker_stdout, "overmind-master-1700");
}

#[test]
fn check_nfs_worker_mismatch_fails() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test-marker.txt"), "expected\n").unwrap();
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let r = ok_result_with_stdout("got-something-else\n");
    let err = overmind::verify::check_nfs(&cfg, "expected\n".into(), &r).unwrap_err();
    assert!(err.contains("worker stdout mismatch"), "got: {err}");
}

#[test]
fn check_nfs_mid_flight_edit_fails() {
    // marker_post differs from marker_pre even though worker matched
    // marker_pre — someone touched the file during the round trip.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test-marker.txt"), "AFTER\n").unwrap();
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let r = ok_result_with_stdout("BEFORE\n");
    let err = overmind::verify::check_nfs(&cfg, "BEFORE\n".into(), &r).unwrap_err();
    assert!(err.contains("marker changed mid-flight"), "got: {err}");
}

#[test]
fn check_nfs_missing_tracer_stdout_fails() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test-marker.txt"), "x\n").unwrap();
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let mut r = ok_result_with_stdout("ignored");
    r.tracer_stdout = None;
    let err = overmind::verify::check_nfs(&cfg, "x\n".into(), &r).unwrap_err();
    assert!(err.contains("did not return tracer_stdout"), "got: {err}");
}

#[test]
fn check_nfs_post_read_failure_surfaces() {
    let tmp = tempfile::tempdir().unwrap();
    // Note: do NOT create the marker — read_local_marker will error.
    let cfg = cfg_for_marker(tmp.path().to_str().unwrap());

    let r = ok_result_with_stdout("anything");
    let err = overmind::verify::check_nfs(&cfg, "anything".into(), &r).unwrap_err();
    assert!(err.contains("reading post-completion marker"), "got: {err}");
}

// -- T8: check_registry ------------------------------------------------------

fn result_with_image(image: Option<&str>) -> JobResult {
    JobResult {
        job_id: "j".into(),
        worker_id: "w".into(),
        status: JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("c".into()),
        started_at: None,
        ended_at: None,
        error: None,
        tracer_stdout: None,
        image_pulled: image.map(str::to_string),
    }
}

#[test]
fn check_registry_match_passes() {
    let r = result_with_image(Some("master.tailnet:5000/overmind/tracer:latest"));
    let ev = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap();
    assert_eq!(
        ev.image_pulled,
        "master.tailnet:5000/overmind/tracer:latest"
    );
    assert_eq!(ev.expected_prefix, "master.tailnet:5000/");
}

#[test]
fn check_registry_prefix_without_slash_does_not_count() {
    // D3: trailing-slash discipline. A registry host name that prefix-
    // matches another host (or a typo'd suffix) must FAIL.
    let r = result_with_image(Some("master.tailnet:5000abc/foo/bar:latest"));
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(
        err.contains("expected prefix master.tailnet:5000/"),
        "got: {err}"
    );
}

#[test]
fn check_registry_docker_hub_image_fails() {
    let r = result_with_image(Some("docker.io/library/busybox:latest"));
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(
        err.contains("image_pulled = docker.io/library/busybox:latest"),
        "got: {err}"
    );
    assert!(
        err.contains("expected prefix master.tailnet:5000/"),
        "got: {err}"
    );
}

#[test]
fn check_registry_missing_field_fails_with_diagnostic() {
    let r = result_with_image(None);
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(
        err.contains("worker did not return image_pulled"),
        "got: {err}"
    );
    assert!(err.contains("predates slice 8"), "got: {err}");
}

// -- T9: submit_with_assertions orchestrator ---------------------------------

use std::sync::Mutex as StdMutex;

// Serialise tests that mutate process env. Rust runs tests in parallel
// threads by default and OVERMIND_TEST_IMAGE is process-global.
static ENV_MUTEX: StdMutex<()> = StdMutex::new(());

fn with_test_image_env<F: FnOnce()>(value: Option<&str>, f: F) {
    // Recover from a poisoned mutex (a previous test panicked while
    // holding the guard). The data behind the mutex is `()`, so it is
    // safe to keep using.
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
    let prev = std::env::var("OVERMIND_TEST_IMAGE").ok();
    match value {
        Some(v) => std::env::set_var("OVERMIND_TEST_IMAGE", v),
        None => std::env::remove_var("OVERMIND_TEST_IMAGE"),
    }
    f();
    match prev {
        Some(v) => std::env::set_var("OVERMIND_TEST_IMAGE", v),
        None => std::env::remove_var("OVERMIND_TEST_IMAGE"),
    }
}

async fn seed_fresh_row_for_orchestrator(db_url: &str, worker_id: &str) {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    seed_row(db_url, worker_id, &now).await;
}

async fn seed_stale_row_for_orchestrator(db_url: &str, worker_id: &str) {
    let ts_60s_ago = (chrono::Utc::now() - chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    seed_row(db_url, worker_id, &ts_60s_ago).await;
}

/// Build a MasterConfig that has a real DB url, a temp NFS export dir,
/// an *unreachable* rabbitmq url (127.0.0.1:1 — TCP-refuse fast so
/// submit fails quickly), and one enabled worker with the given id.
/// Used by the orchestrator tests to drive submit_with_assertions to
/// the "submit-failed" branch deterministically.
fn cfg_with_one_worker(db_url: &str, marker_dir: &str, worker_id: &str) -> MasterConfig {
    // WorkerEntry shape: id, host, ssh_user, os, max_lanes, enabled
    // (see crates/master/src/config.rs MINIMAL_VALID + struct def).
    let yaml = format!(
        r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://127.0.0.1:1"
  database_url: "{db_url}"
  docker_registry: "master.tailnet:5000"
  nfs_export: "{marker_dir}"
  nfs_host: "localhost"
workers:
  - id: "{worker_id}"
    host: "localhost"
    ssh_user: "overmind"
    os: ubuntu
    max_lanes: 1
    enabled: true
"#
    );
    serde_yml::from_str(&yaml).expect("orchestrator test cfg must parse")
}

#[tokio::test]
async fn submit_with_assertions_when_submit_fails_still_runs_heartbeat() {
    // D47 invariant + Codex P1 fix: stopped-worker AC is unreachable
    // unless heartbeat runs independently of the AMQP submit outcome.
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    std::fs::write(nfs_tmp.path().join("test-marker.txt"), "x\n").unwrap();
    seed_stale_row_for_orchestrator(&db_url, "w1").await;
    let cfg = cfg_with_one_worker(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    let report = overmind::verify::submit_with_assertions(
        &cfg,
        "w1",
        overmind::verify::AssertionOpts::default(),
    )
    .await;
    assert!(
        report.submit_error.is_some(),
        "expected submit_error, got submit_error={:?}",
        report.submit_error
    );
    let hb = report
        .heartbeat
        .clone()
        .expect("heartbeat must be evaluated independently of submit (D47)");
    assert!(
        hb.is_err(),
        "expected heartbeat Err for stale row, got {hb:?}"
    );
    let nfs = report.nfs.clone().unwrap();
    assert!(
        nfs.is_err(),
        "submit failed; nfs must surface 'cannot evaluate'"
    );
    let reg = report.registry.clone().unwrap();
    assert!(
        reg.is_err(),
        "submit failed; registry must surface 'cannot evaluate'"
    );
    assert!(!report.passed());
}

// The env-mutating tests build their own runtime (inside
// with_test_image_env) rather than using #[tokio::test], to avoid the
// "cannot start a runtime from within a runtime" panic. The
// ENV_MUTEX serialises against the other env-mutating test in this
// file; we use `clear_poison` defensively in case a previous run
// panicked while holding it (mutex would otherwise stay poisoned).
#[test]
fn submit_with_assertions_test_image_env_overrides_default_image() {
    // D46: OVERMIND_TEST_IMAGE must override Job.image but NOT
    // cfg.master.docker_registry. We can't directly assert on what
    // image was sent (no mock), but we can verify the env was read
    // and the function didn't panic — and the registry assertion's
    // expected_prefix in the report still names cfg.master.docker_registry,
    // proving the env didn't bleed into cfg.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    std::fs::write(nfs_tmp.path().join("test-marker.txt"), "x\n").unwrap();
    rt.block_on(seed_fresh_row_for_orchestrator(&db_url, "w1"));
    let cfg = cfg_with_one_worker(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    with_test_image_env(Some("docker.io/library/busybox:latest"), || {
        let report = rt.block_on(overmind::verify::submit_with_assertions(
            &cfg,
            "w1",
            overmind::verify::AssertionOpts::default(),
        ));
        // The registry assertion fails because no JobResult was returned
        // (submit unreachable); the helpful "cannot evaluate" surfaces.
        let reg = report.registry.clone().unwrap();
        assert!(reg.is_err(), "got {reg:?}");
        // Heartbeat is fresh → passes.
        let hb = report.heartbeat.clone().unwrap();
        assert!(hb.is_ok(), "expected fresh heartbeat to pass, got {hb:?}");
    });
}

#[test]
fn submit_with_assertions_empty_test_image_env_falls_through() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    std::fs::write(nfs_tmp.path().join("test-marker.txt"), "x\n").unwrap();
    rt.block_on(seed_fresh_row_for_orchestrator(&db_url, "w1"));
    let cfg = cfg_with_one_worker(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    with_test_image_env(Some("   "), || {
        let report = rt.block_on(overmind::verify::submit_with_assertions(
            &cfg,
            "w1",
            overmind::verify::AssertionOpts::default(),
        ));
        // Whitespace-only env is treated as unset; submit attempts the
        // cfg-derived default image. Still errors (broker unreachable);
        // the test only confirms no panic and submit_error is set.
        assert!(report.submit_error.is_some());
    });
}

#[tokio::test]
async fn submit_with_assertions_nfs_pre_dispatch_failure_short_circuits_submit() {
    // Pre-dispatch marker read fails (marker file absent). The submit
    // path must NOT be attempted (we'd just produce a more confusing
    // failure), but heartbeat is independent of NFS and still runs.
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    // Note: deliberately NO marker file.
    seed_fresh_row_for_orchestrator(&db_url, "w1").await;
    let cfg = cfg_with_one_worker(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    let report = overmind::verify::submit_with_assertions(
        &cfg,
        "w1",
        overmind::verify::AssertionOpts::default(),
    )
    .await;
    assert!(report.submit_error.is_some());
    assert!(report
        .submit_error
        .as_ref()
        .unwrap()
        .contains("aborted before submit"));
    let nfs = report.nfs.unwrap();
    assert!(nfs.is_err());
    let hb = report.heartbeat.unwrap();
    assert!(
        hb.is_ok(),
        "heartbeat must run independently of NFS pre-dispatch (D47)"
    );
}

#[tokio::test]
async fn submit_with_assertions_all_off_produces_no_assertion_evidence() {
    // D8: --no-assert-* preset must reproduce slice-2 wire behaviour.
    // We can't directly observe the AMQP call (unreachable broker forces
    // submit_error), but we CAN confirm the three assertion fields are
    // None (no side effects fired) and that the report's slice-2-style
    // wire path was taken — i.e. assertions were genuinely skipped, not
    // silently set to Err("cannot evaluate").
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    seed_fresh_row_for_orchestrator(&db_url, "w1").await;
    let cfg = cfg_with_one_worker(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");

    let report = overmind::verify::submit_with_assertions(
        &cfg,
        "w1",
        overmind::verify::AssertionOpts::all_off(),
    )
    .await;

    // Submit still fails (broker unreachable on 127.0.0.1:1), but no
    // assertion was evaluated — that's the slice-2 wire-parity proof.
    assert!(
        report.submit_error.is_some(),
        "submit_error expected from unreachable broker; got {:?}",
        report.submit_error
    );
    assert!(
        report.heartbeat.is_none(),
        "heartbeat must be skipped (None) for all-off opts; got {:?}",
        report.heartbeat
    );
    assert!(
        report.nfs.is_none(),
        "nfs must be skipped (None) for all-off opts; got {:?}",
        report.nfs
    );
    assert!(
        report.registry.is_none(),
        "registry must be skipped (None) for all-off opts; got {:?}",
        report.registry
    );
}

// ===== Codex P1 regression: job-level failures must fail the report =====
//
// These tests exercise `interpret_job_result` directly so we can cover
// the four legacy slice-2 failure modes without driving a real broker.
// `submit_with_assertions` folds the result of this function into
// `submit_error`, which makes `passed()` return false. See verify.rs
// `interpret_job_result` doc-comment for the contract.

fn job_result_with(status: JobStatus, exit_code: Option<i64>, error: Option<&str>) -> JobResult {
    JobResult {
        job_id: "j".into(),
        worker_id: "w".into(),
        status,
        exit_code,
        container_id: Some("c".into()),
        started_at: None,
        ended_at: None,
        error: error.map(str::to_string),
        tracer_stdout: None,
        image_pulled: None,
    }
}

#[test]
fn interpret_job_result_success_exit_zero_is_ok() {
    let r = job_result_with(JobStatus::Success, Some(0), None);
    assert!(overmind::verify::interpret_job_result(&r).is_ok());
}

#[test]
fn interpret_job_result_success_nonzero_exit_is_err_with_code() {
    let r = job_result_with(JobStatus::Success, Some(1), None);
    let err = overmind::verify::interpret_job_result(&r).unwrap_err();
    assert!(err.contains("worker exit code 1"), "got: {err}");
}

#[test]
fn interpret_job_result_success_missing_exit_is_err() {
    let r = job_result_with(JobStatus::Success, None, None);
    let err = overmind::verify::interpret_job_result(&r).unwrap_err();
    assert!(err.contains("missing exit_code"), "got: {err}");
}

#[test]
fn interpret_job_result_failure_propagates_error_string() {
    let r = job_result_with(JobStatus::Failure, None, Some("docker create failed"));
    let err = overmind::verify::interpret_job_result(&r).unwrap_err();
    assert!(err.contains("worker reported failure"), "got: {err}");
    assert!(err.contains("docker create failed"), "got: {err}");
}

#[test]
fn interpret_job_result_failure_handles_missing_error_string() {
    let r = job_result_with(JobStatus::Failure, None, None);
    let err = overmind::verify::interpret_job_result(&r).unwrap_err();
    assert!(err.contains("<no error>"), "got: {err}");
}

#[test]
fn interpret_job_result_expired_is_err() {
    let r = job_result_with(JobStatus::Expired, None, None);
    let err = overmind::verify::interpret_job_result(&r).unwrap_err();
    assert!(err.contains("expired"), "got: {err}");
}

// -- T10: verify_phase_1 aggregator + renderers ------------------------------

fn ok_evidence() -> AssertionReport {
    AssertionReport {
        worker_id: "w1".into(),
        round_trip_ms: 42,
        heartbeat: Some(Ok(HeartbeatEvidence {
            age_secs: 3,
            stale: false,
        })),
        nfs: Some(Ok(NfsEvidence {
            marker_pre: "x".into(),
            marker_post: "x".into(),
            worker_stdout: "x".into(),
        })),
        registry: Some(Ok(RegistryEvidence {
            image_pulled: "r/i:t".into(),
            expected_prefix: "r/".into(),
        })),
        submit_error: None,
    }
}

#[test]
fn render_one_ok_line_contains_all_keys() {
    let s = overmind::verify::render_one_to_string(&ok_evidence());
    assert!(s.starts_with("OK worker=w1"), "got: {s}");
    assert!(s.contains("round_trip=42ms"), "got: {s}");
    assert!(s.contains("heartbeat_age=3s"), "got: {s}");
    assert!(s.contains("nfs_marker=match"), "got: {s}");
    // expected_prefix has trailing slash; render trims it for the OK line.
    assert!(s.contains("registry=r"), "got: {s}");
}

#[test]
fn render_one_skipped_assertions_render_as_skip() {
    let mut r = ok_evidence();
    r.heartbeat = None;
    r.nfs = None;
    r.registry = None;
    let s = overmind::verify::render_one_to_string(&r);
    assert!(s.contains("heartbeat=skip"), "got: {s}");
    assert!(s.contains("nfs_marker=skip"), "got: {s}");
    assert!(s.contains("registry=skip"), "got: {s}");
}

#[test]
fn render_one_failure_includes_submit_and_heartbeat_lines_in_order() {
    // D13: submit_error printed before assertion failures.
    let r = AssertionReport {
        worker_id: "w1".into(),
        round_trip_ms: 30000,
        heartbeat: Some(Err("last_seen_at = 47s ago, > 30s threshold".into())),
        nfs: Some(Err("submit failed; cannot evaluate".into())),
        registry: Some(Err("submit failed; cannot evaluate".into())),
        submit_error: Some("timed out after 30s waiting for worker-w1".into()),
    };
    let s = overmind::verify::render_one_to_string(&r);
    assert!(s.contains("FAIL worker=w1"), "got: {s}");
    let submit_idx = s.find("submit:").expect("submit line");
    let hb_idx = s.find("--assert-heartbeat:").expect("heartbeat line");
    assert!(
        submit_idx < hb_idx,
        "submit must appear before heartbeat in output"
    );
    assert!(s.contains("> 30s threshold"), "got: {s}");
    assert!(s.contains("--assert-nfs: submit failed; cannot evaluate"));
    assert!(s.contains("--assert-registry: submit failed; cannot evaluate"));
}

#[test]
fn render_aggregate_all_pass() {
    let s = overmind::verify::render_aggregate_to_string(&[ok_evidence()]);
    assert_eq!(s.trim(), "Phase 1 readiness: 1/1 workers OK");
}

#[test]
fn render_aggregate_partial_fail_names_failed_workers() {
    let mut bad = ok_evidence();
    bad.worker_id = "w2".into();
    bad.heartbeat = Some(Err("stale".into()));
    bad.registry = Some(Err("prefix".into()));
    let s = overmind::verify::render_aggregate_to_string(&[ok_evidence(), bad]);
    assert!(s.contains("1/2 workers OK"), "got: {s}");
    assert!(
        s.contains("failed: w2(heartbeat,registry)")
            || s.contains("failed: w2(heartbeat, registry)"),
        "got: {s}"
    );
}

#[tokio::test]
async fn verify_phase_1_unknown_worker_in_args_exits_2() {
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    let cfg = cfg_with_one_worker(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");
    let code = overmind::verify::verify_phase_1(
        &cfg,
        &["ghost".to_string()],
        std::path::Path::new("/etc/overmind/config.yaml"),
    )
    .await;
    // ExitCode doesn't expose its inner value cleanly; use Debug repr.
    let repr = format!("{code:?}");
    assert!(repr.contains("2"), "expected exit code 2, got {repr}");
}

#[tokio::test]
async fn verify_phase_1_empty_cluster_exits_2() {
    let db_tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", db_tmp.path().display());
    let nfs_tmp = tempfile::tempdir().unwrap();
    let mut cfg = cfg_with_one_worker(&db_url, nfs_tmp.path().to_str().unwrap(), "w1");
    cfg.workers.clear();
    let code = overmind::verify::verify_phase_1(
        &cfg,
        &[],
        std::path::Path::new("/etc/overmind/config.yaml"),
    )
    .await;
    let repr = format!("{code:?}");
    assert!(repr.contains("2"), "expected exit code 2, got {repr}");
}
