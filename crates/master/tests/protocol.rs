//! Wire format round-trip tests — includes Slice 2/3/4 baseline tests and
//! Slice 5 protocol additions: Job.assert_nfs, JobResult.tracer_stdout.

use overmind::protocol::{Job, JobResult, JobStatus};

// ── Slice 2/3/4 baseline tests (updated with new default fields) ─────────────

#[test]
fn job_round_trips_through_json() {
    let job = Job {
        job_id: "550e8400-e29b-41d4-a716-446655440000".to_string(),
        worker_id: "worker-01".to_string(),
        image: "busybox:latest".to_string(),
        cmd: vec!["echo".to_string(), "hello".to_string()],
        submitted_at: "2026-05-13T10:00:00Z".to_string(),
        deadline_at: "2026-05-13T10:00:30Z".to_string(),
        timeout_ms: 30000,
        assert_nfs: false,
    };
    let json = serde_json::to_string(&job).expect("serialize");
    let parsed: Job = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.job_id, job.job_id);
    assert_eq!(parsed.cmd, vec!["echo", "hello"]);
    assert_eq!(parsed.timeout_ms, 30000);
}

#[test]
fn job_result_success_round_trips_with_exit_code() {
    let result = JobResult {
        job_id: "550e8400-e29b-41d4-a716-446655440000".to_string(),
        worker_id: "worker-01".to_string(),
        status: JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("abc123".to_string()),
        started_at: Some("2026-05-13T10:00:00.123Z".to_string()),
        ended_at: Some("2026-05-13T10:00:00.456Z".to_string()),
        error: None,
        tracer_stdout: None,
        image_pulled: None,
    };
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(
        json.contains(r#""status":"Success""#),
        "status must be a bare string tag, got: {json}"
    );
    let parsed: JobResult = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.exit_code, Some(0));
    assert_eq!(parsed.status, JobStatus::Success);
    assert!(parsed.error.is_none());
}

#[test]
fn job_result_expired_carries_null_exit_code_and_container() {
    let result = JobResult {
        job_id: "id".to_string(),
        worker_id: "w".to_string(),
        status: JobStatus::Expired,
        exit_code: None,
        container_id: None,
        started_at: None,
        ended_at: Some("2026-05-13T10:00:00Z".to_string()),
        error: Some("deadline exceeded before execution".to_string()),
        tracer_stdout: None,
        image_pulled: None,
    };
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(json.contains(r#""status":"Expired""#));
    assert!(json.contains(r#""exit_code":null"#));
    assert!(json.contains(r#""container_id":null"#));
    let parsed: JobResult = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.status, JobStatus::Expired);
    assert!(parsed.exit_code.is_none());
}

#[test]
fn job_result_failure_round_trips_with_error_string() {
    let result = JobResult {
        job_id: "id".to_string(),
        worker_id: "w".to_string(),
        status: JobStatus::Failure,
        exit_code: None,
        container_id: None,
        started_at: Some("2026-05-13T10:00:00Z".to_string()),
        ended_at: Some("2026-05-13T10:00:00.999Z".to_string()),
        error: Some("image pull failed: pull access denied".to_string()),
        tracer_stdout: None,
        image_pulled: None,
    };
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(json.contains(r#""status":"Failure""#));
    let parsed: JobResult = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.status, JobStatus::Failure);
    assert!(parsed.error.unwrap().starts_with("image pull failed"));
}

// ── Slice 5 additions ─────────────────────────────────────────────────────────

fn sample_job(assert_nfs: bool) -> Job {
    Job {
        job_id: "abc-123".to_string(),
        worker_id: "worker-01".to_string(),
        image: "busybox:latest".to_string(),
        cmd: vec!["echo".to_string(), "hello".to_string()],
        submitted_at: "2026-05-15T00:00:00.000Z".to_string(),
        deadline_at: "2026-05-15T00:00:30.000Z".to_string(),
        timeout_ms: 30_000,
        assert_nfs,
    }
}

#[test]
fn job_round_trip_with_assert_nfs_true() {
    let j = sample_job(true);
    let s = serde_json::to_string(&j).expect("serialize");
    assert!(s.contains("\"assert_nfs\":true"), "got: {s}");
    let back: Job = serde_json::from_str(&s).expect("deserialize");
    assert!(back.assert_nfs);
}

#[test]
fn job_serializes_assert_nfs_false_omits_field() {
    let j = sample_job(false);
    let s = serde_json::to_string(&j).expect("serialize");
    assert!(
        !s.contains("assert_nfs"),
        "expected assert_nfs:false to be elided, got: {s}"
    );
}

#[test]
fn old_payload_without_assert_nfs_parses_to_false() {
    // Mirrors a Slice 2/3/4 payload that has none of the new fields.
    let s = r#"{
        "job_id":"x",
        "worker_id":"w",
        "image":"busybox:latest",
        "cmd":["echo","hi"],
        "submitted_at":"2026-05-15T00:00:00.000Z",
        "deadline_at":"2026-05-15T00:00:30.000Z",
        "timeout_ms":30000
    }"#;
    let j: Job = serde_json::from_str(s).expect("deserialize");
    assert!(!j.assert_nfs);
}

fn sample_result(tracer_stdout: Option<String>) -> JobResult {
    JobResult {
        job_id: "abc-123".to_string(),
        worker_id: "worker-01".to_string(),
        status: JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("c1".to_string()),
        started_at: Some("2026-05-15T00:00:01.000Z".to_string()),
        ended_at: Some("2026-05-15T00:00:02.000Z".to_string()),
        error: None,
        tracer_stdout,
        image_pulled: None,
    }
}

#[test]
fn job_result_round_trip_with_tracer_stdout() {
    let r = sample_result(Some("overmind-master-1700000000\n".to_string()));
    let s = serde_json::to_string(&r).expect("serialize");
    assert!(
        s.contains("\"tracer_stdout\":\"overmind-master-1700000000\\n\""),
        "got: {s}"
    );
    let back: JobResult = serde_json::from_str(&s).expect("deserialize");
    assert_eq!(
        back.tracer_stdout.as_deref(),
        Some("overmind-master-1700000000\n")
    );
}

#[test]
fn job_result_serializes_none_tracer_stdout_omits_field() {
    let r = sample_result(None);
    let s = serde_json::to_string(&r).expect("serialize");
    assert!(
        !s.contains("tracer_stdout"),
        "expected tracer_stdout:None to be elided, got: {s}"
    );
}

#[test]
fn old_job_result_without_tracer_stdout_parses_to_none() {
    let s = r#"{
        "job_id":"x","worker_id":"w","status":"Success","exit_code":0,
        "container_id":"c","started_at":null,"ended_at":null,"error":null
    }"#;
    let r: JobResult = serde_json::from_str(s).expect("deserialize");
    assert!(r.tracer_stdout.is_none());
}

#[test]
fn heartbeat_serializes_under_1kb_with_realistic_payload() {
    use overmind::protocol::{Heartbeat, HostMetrics, LaneState, LaneStatus};
    let hb = Heartbeat {
        lanes: vec![LaneState {
            id: 0,
            state: LaneStatus::Working,
            job_id: Some("job-abcdef01234567".to_string()),
        }],
        host: HostMetrics {
            cpu_pct: 42.5,
            mem_used_gb: 3.125,
            disk_free_gb: 84.0,
        },
        ts: "2026-05-15T10:00:00.000Z".to_string(),
    };
    let bytes = serde_json::to_vec(&hb).expect("serialize");
    assert!(
        bytes.len() < 1024,
        "heartbeat serialized to {} bytes (budget 1024)",
        bytes.len()
    );
}

#[test]
fn heartbeat_round_trips_through_json() {
    use overmind::protocol::{Heartbeat, HostMetrics, LaneState, LaneStatus};
    let hb = Heartbeat {
        lanes: vec![
            LaneState {
                id: 0,
                state: LaneStatus::Idle,
                job_id: None,
            },
            LaneState {
                id: 1,
                state: LaneStatus::Setup,
                job_id: Some("j1".into()),
            },
            LaneState {
                id: 2,
                state: LaneStatus::Working,
                job_id: Some("j2".into()),
            },
        ],
        host: HostMetrics {
            cpu_pct: 12.4,
            mem_used_gb: 3.1,
            disk_free_gb: 84.0,
        },
        ts: "2026-05-15T10:00:00.000Z".to_string(),
    };
    let json = serde_json::to_string(&hb).expect("serialize");
    let back: Heartbeat = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back.lanes.len(), 3);
    assert_eq!(back.lanes[0].state, LaneStatus::Idle);
    assert_eq!(back.lanes[1].state, LaneStatus::Setup);
    assert_eq!(back.lanes[2].state, LaneStatus::Working);
    assert_eq!(back.lanes[2].job_id.as_deref(), Some("j2"));
    assert!((back.host.cpu_pct - 12.4).abs() < 1e-9);
    assert_eq!(back.ts, "2026-05-15T10:00:00.000Z");
}

#[test]
fn lane_status_serializes_lowercase() {
    use overmind::protocol::LaneStatus;
    assert_eq!(
        serde_json::to_string(&LaneStatus::Idle).unwrap(),
        "\"idle\""
    );
    assert_eq!(
        serde_json::to_string(&LaneStatus::Setup).unwrap(),
        "\"setup\""
    );
    assert_eq!(
        serde_json::to_string(&LaneStatus::Working).unwrap(),
        "\"working\""
    );
}

#[test]
fn job_result_image_pulled_round_trip() {
    let r = overmind::protocol::JobResult {
        job_id: "j1".into(),
        worker_id: "w1".into(),
        status: overmind::protocol::JobStatus::Success,
        exit_code: Some(0),
        container_id: Some("c1".into()),
        started_at: Some("2026-05-15T00:00:00.000Z".into()),
        ended_at: Some("2026-05-15T00:00:01.000Z".into()),
        error: None,
        tracer_stdout: None,
        image_pulled: Some("registry.example:5000/foo/bar:latest".into()),
    };
    let s = serde_json::to_string(&r).unwrap();
    assert!(
        s.contains("\"image_pulled\":\"registry.example:5000/foo/bar:latest\""),
        "got: {s}"
    );
    let back: overmind::protocol::JobResult = serde_json::from_str(&s).unwrap();
    assert_eq!(
        back.image_pulled.as_deref(),
        Some("registry.example:5000/foo/bar:latest")
    );
}

#[test]
fn job_result_legacy_payload_parses_without_image_pulled() {
    // A payload from a pre-slice-8 worker (no image_pulled key) must
    // decode cleanly with image_pulled = None.
    let legacy = r#"{
        "job_id":"j1","worker_id":"w1","status":"Success",
        "exit_code":0,"container_id":"c1",
        "started_at":"2026-05-15T00:00:00.000Z",
        "ended_at":"2026-05-15T00:00:01.000Z","error":null
    }"#;
    let r: overmind::protocol::JobResult = serde_json::from_str(legacy).unwrap();
    assert!(
        r.image_pulled.is_none(),
        "expected None, got {:?}",
        r.image_pulled
    );
}

#[test]
fn job_result_none_image_pulled_omits_field() {
    // skip_serializing_if must drop the field when None — pre-slice-8
    // readers depend on it not being present.
    let r = overmind::protocol::JobResult {
        job_id: "j1".into(),
        worker_id: "w1".into(),
        status: overmind::protocol::JobStatus::Failure,
        exit_code: None,
        container_id: None,
        started_at: None,
        ended_at: None,
        error: Some("boom".into()),
        tracer_stdout: None,
        image_pulled: None,
    };
    let s = serde_json::to_string(&r).unwrap();
    assert!(!s.contains("image_pulled"), "got: {s}");
}
