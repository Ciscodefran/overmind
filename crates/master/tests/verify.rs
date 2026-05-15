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
    assert!(AssertionOpts { heartbeat: false, nfs: true, registry: false }.job_assert_nfs());
    assert!(!AssertionOpts { heartbeat: true, nfs: false, registry: true }.job_assert_nfs());
}

#[test]
fn passed_when_all_skipped() {
    assert!(empty_report().passed());
}

#[test]
fn passed_when_all_pass() {
    let r = AssertionReport {
        heartbeat: Some(Ok(HeartbeatEvidence { age_secs: 3, stale: false })),
        nfs: Some(Ok(NfsEvidence {
            marker_pre: "x".into(), marker_post: "x".into(), worker_stdout: "x".into(),
        })),
        registry: Some(Ok(RegistryEvidence {
            image_pulled: "r/i:t".into(), expected_prefix: "r/".into(),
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
        heartbeat: Some(Ok(HeartbeatEvidence { age_secs: 1, stale: false })),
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
        },
        workers: vec![],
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
    assert_eq!(ev.image_pulled, "master.tailnet:5000/overmind/tracer:latest");
    assert_eq!(ev.expected_prefix, "master.tailnet:5000/");
}

#[test]
fn check_registry_prefix_without_slash_does_not_count() {
    // D3: trailing-slash discipline. A registry host name that prefix-
    // matches another host (or a typo'd suffix) must FAIL.
    let r = result_with_image(Some("master.tailnet:5000abc/foo/bar:latest"));
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(err.contains("expected prefix master.tailnet:5000/"), "got: {err}");
}

#[test]
fn check_registry_docker_hub_image_fails() {
    let r = result_with_image(Some("docker.io/library/busybox:latest"));
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(err.contains("image_pulled = docker.io/library/busybox:latest"), "got: {err}");
    assert!(err.contains("expected prefix master.tailnet:5000/"), "got: {err}");
}

#[test]
fn check_registry_missing_field_fails_with_diagnostic() {
    let r = result_with_image(None);
    let err = overmind::verify::check_registry("master.tailnet:5000", &r).unwrap_err();
    assert!(err.contains("worker did not return image_pulled"), "got: {err}");
    assert!(err.contains("predates slice 8"), "got: {err}");
}
