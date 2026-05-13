//! Wire format for the master ↔ worker tracer-bullet messages.
//!
//! These types are serialized as JSON and carried as the body of AMQP
//! messages. The struct field order matches the spec in
//! `docs/superpowers/specs/2026-05-13-phase-1-slice-2-tracer-bullet.md`.

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub job_id: String,
    pub worker_id: String,
    pub image: String,
    pub cmd: Vec<String>,
    pub submitted_at: String,
    pub deadline_at: String,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Success,
    Failure,
    Expired,
}

/// RFC3339 UTC timestamp with millisecond precision — the format used
/// throughout the master/worker wire protocol.
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobResult {
    pub job_id: String,
    pub worker_id: String,
    pub status: JobStatus,
    pub exit_code: Option<i64>,
    pub container_id: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub error: Option<String>,
}
