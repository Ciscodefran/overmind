//! Wire format for the master ↔ worker tracer-bullet messages.
//!
//! These types are serialized as JSON and carried as the body of AMQP
//! messages. The struct field order matches the spec in
//! `docs/superpowers/specs/2026-05-13-phase-1-slice-2-tracer-bullet.md`
//! and (for the Slice 5 additions) the spec in
//! `docs/superpowers/specs/2026-05-15-phase-1-slice-5-nfs-tracer-marker.md`.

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

    /// Slice 5: when true, the worker (a) bind-mounts /mnt/overmind:ro
    /// into the container, (b) captures stdout into
    /// JobResult.tracer_stdout, (c) runs an NFS preflight and an
    /// in-flight watchdog. Default false preserves Slice 2/3/4 tracer
    /// behaviour.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assert_nfs: bool,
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

    /// Slice 5: first MAX_STDOUT_BYTES (4096) of the container's stdout,
    /// captured only when Job.assert_nfs was true. None when assert_nfs
    /// was false or capture was not requested. Truncated outputs end
    /// with the literal "[truncated]" suffix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracer_stdout: Option<String>,

    /// Slice 8: image reference the worker passed to `docker create`.
    /// Populated on every reply path where a container creation was
    /// attempted (the slice-2 tracer Success branch and the slice-5
    /// assert-NFS branch — including the assert-NFS subcase where the
    /// watchdog flips `status` to Failure post-creation). Master compares
    /// this against `cfg.master.docker_registry` for the
    /// `--assert-registry` check. None on paths where no `docker create`
    /// happened (Expired, NFS preflight errors, docker-spawn errors) and
    /// on pre-slice-8 worker binaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_pulled: Option<String>,
}

/// Slice 7: per-lane state in a worker heartbeat payload. Phase 1 has
/// at most one lane (`basic_qos=1`); the `Vec` shape is forward-
/// compatible with Phase 2c's multi-lane workers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LaneState {
    pub id: u32,
    pub state: LaneStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

/// Slice 7 minimal set. Phase 2c grows this to ~9 variants
/// (`pending_user`, `crashed_silent`, etc.).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LaneStatus {
    Idle,
    Setup,
    Working,
}

/// Slice 7: host-level metrics carried with each heartbeat. All three
/// fields are best-effort instantaneous reads from `sysinfo`. `cpu_pct`
/// is averaged across cores (0.0–100.0); `mem_used_gb` is RSS-equivalent;
/// `disk_free_gb` is `available_space` on the deepest matching mount
/// (Slice 7 spec D50 / worker `select_disk_mount`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostMetrics {
    pub cpu_pct: f64,
    pub mem_used_gb: f64,
    pub disk_free_gb: f64,
}

/// Slice 7: structured worker heartbeat. Published to the topic
/// exchange `overmind.state` with routing key `worker.{id}.state` every
/// `heartbeat.interval_seconds` (default 10 s). The master persists the
/// most recent payload per worker into `state.db`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Heartbeat {
    pub lanes: Vec<LaneState>,
    pub host: HostMetrics,
    /// RFC3339 worker-clock timestamp. The master writes this verbatim
    /// into `workers.last_seen_at` (D17).
    pub ts: String,
}
