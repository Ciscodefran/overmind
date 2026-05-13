use overmind::protocol::{Job, JobResult, JobStatus};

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
    };
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(json.contains(r#""status":"Success""#), "status must be a bare string tag, got: {json}");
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
    };
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(json.contains(r#""status":"Failure""#));
    let parsed: JobResult = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed.status, JobStatus::Failure);
    assert!(parsed.error.unwrap().starts_with("image pull failed"));
}
