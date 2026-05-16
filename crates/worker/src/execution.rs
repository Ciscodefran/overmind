//! Worker Job Execution — Issue #24.
//!
//! The **Worker Execution Module** owns the end-to-end behavior of
//! executing one valid **Worker Job** and producing one **Worker Job
//! Execution Output** (`ExecutionOutput`): a single `JobResult` plus the
//! **Lane Transitions** observed while producing it. The **Worker AMQP
//! Consume Loop** (`runtime::handle_delivery`) validates the AMQP
//! envelope and delegates here; it does not own the execution decision
//! tree.
//!
//! Lane Transitions are *emitted during* execution through a `LaneSink`
//! (so heartbeats show the worker as Working while the job is still
//! running) and *recorded* into `ExecutionOutput` for verification. See
//! `CONTEXT.md`.

use crate::docker::DockerSpawner;
use chrono::{DateTime, Utc};
use overmind::protocol::{Job, JobResult, JobStatus, LaneState, LaneStatus};

/// Sink for **Lane Transitions** emitted during **Worker Job
/// Execution**. Production backs this with the heartbeat lane
/// `watch::Sender`; tests use a recording sink.
pub trait LaneSink {
    fn emit(&self, lanes: Vec<LaneState>);
}

/// Production `LaneSink`: forwards each transition to the heartbeat lane
/// watch channel. Best-effort — a closed channel means the heartbeat
/// task already exited (matches the prior inline `let _ = lanes_tx.send`
/// behavior).
pub struct WatchLaneSink<'a>(pub &'a tokio::sync::watch::Sender<Vec<LaneState>>);

impl LaneSink for WatchLaneSink<'_> {
    fn emit(&self, lanes: Vec<LaneState>) {
        let _ = self.0.send(lanes);
    }
}

/// One **Job Result** plus every **Lane Transition** emitted while
/// producing it, in emission order. An expired Worker Job yields an
/// empty `lane_transitions` (no Working transition; see `CONTEXT.md`).
pub struct ExecutionOutput {
    pub result: JobResult,
    pub lane_transitions: Vec<Vec<LaneState>>,
}

/// Tees Lane Transitions to the live sink while recording them so the
/// `ExecutionOutput` can carry the sequence for verification. Keeps the
/// emit-and-record contract in one place (DRY).
struct EmitLog<'s, S: LaneSink> {
    sink: &'s S,
    recorded: Vec<Vec<LaneState>>,
}

impl<'s, S: LaneSink> EmitLog<'s, S> {
    fn new(sink: &'s S) -> Self {
        Self {
            sink,
            recorded: Vec::new(),
        }
    }

    /// Emit a transition live (timely heartbeats) and record it.
    fn emit(&mut self, lanes: Vec<LaneState>) {
        self.sink.emit(lanes.clone());
        self.recorded.push(lanes);
    }

    fn into_recorded(self) -> Vec<Vec<LaneState>> {
        self.recorded
    }
}

/// The Idle lane snapshot Phase 1 publishes when no job is running.
fn idle_lane() -> Vec<LaneState> {
    vec![LaneState {
        id: 0,
        state: LaneStatus::Idle,
        job_id: None,
    }]
}

/// The Working lane snapshot Phase 1 publishes for an in-flight job.
fn working_lane(job_id: &str) -> Vec<LaneState> {
    vec![LaneState {
        id: 0,
        state: LaneStatus::Working,
        job_id: Some(job_id.to_string()),
    }]
}

/// True when `deadline_at` (RFC3339) is in the past. An unparseable
/// deadline is treated as not expired (logged), matching prior behavior.
pub(crate) fn past_deadline(deadline_at: &str) -> bool {
    match DateTime::parse_from_rfc3339(deadline_at) {
        Ok(dt) => Utc::now() > dt.with_timezone(&Utc),
        Err(e) => {
            tracing::warn!("unparseable deadline_at {deadline_at:?}: {e}; treating as not expired");
            false
        }
    }
}

/// Pure deadline mapping. Returns the `Expired` **Job Result** when the
/// Worker Job's deadline passed before execution, else `None`. No Docker,
/// no **Lane Transition** — an expired Worker Job produces a Job Result
/// without a Working Lane Transition (`CONTEXT.md`).
pub(crate) fn expired_result(job: &Job, worker_id: &str) -> Option<JobResult> {
    if !past_deadline(&job.deadline_at) {
        return None;
    }
    Some(JobResult {
        job_id: job.job_id.clone(),
        worker_id: worker_id.to_string(),
        status: JobStatus::Expired,
        exit_code: None,
        container_id: None,
        started_at: None,
        ended_at: Some(overmind::protocol::now_rfc3339()),
        error: Some("deadline exceeded before execution".to_string()),
        tracer_stdout: None,
        image_pulled: None,
    })
}

/// **Worker Job Execution**: executes one valid **Worker Job** and
/// returns its **Worker Job Execution Output**. Implemented in Task 3.
pub struct JobExecutor<'a> {
    spawner: &'a DockerSpawner,
    worker_id: &'a str,
}

impl<'a> JobExecutor<'a> {
    pub fn new(spawner: &'a DockerSpawner, worker_id: &'a str) -> Self {
        Self { spawner, worker_id }
    }

    /// Execute one valid **Worker Job** and return its **Worker Job
    /// Execution Output**. Emits Lane Transitions live through `sink`
    /// while recording them into the returned `ExecutionOutput`.
    pub async fn execute<S: LaneSink>(&self, job: Job, sink: &S) -> ExecutionOutput {
        let worker_id = self.worker_id;
        let spawner = self.spawner;
        let mut log = EmitLog::new(sink);

        // Expired Worker Job: a Job Result with no Working Lane
        // Transition (CONTEXT.md).
        if let Some(result) = expired_result(&job, worker_id) {
            return ExecutionOutput {
                result,
                lane_transitions: log.into_recorded(),
            };
        }

        // Announce the Working Lane Transition. Best-effort — a closed
        // sink means the heartbeat task already exited.
        log.emit(working_lane(&job.job_id));

        let started_at = Some(overmind::protocol::now_rfc3339());
        let job_id_for_log = job.job_id.clone();

        let result = if job.assert_nfs {
            crate::nfs_execution::run_nfs_assertion(spawner, worker_id, &job, started_at).await
        } else {
            // Non-assert path — Slice 2/3/4 behaviour, unchanged.
            let outcome = spawner
                .run(&job.image, &job.cmd, |container_id| {
                    tracing::info!("spawned container {container_id} for job {job_id_for_log}");
                })
                .await;
            let ended_at = Some(overmind::protocol::now_rfc3339());
            match outcome {
                Ok(out) => JobResult {
                    job_id: job.job_id.clone(),
                    worker_id: worker_id.to_string(),
                    status: JobStatus::Success,
                    exit_code: Some(out.exit_code),
                    container_id: Some(out.container_id),
                    started_at,
                    ended_at,
                    error: None,
                    tracer_stdout: None,
                    image_pulled: Some(job.image.clone()),
                },
                Err(e) => {
                    tracing::error!("docker run failed for job {}: {e:#}", job.job_id);
                    JobResult {
                        job_id: job.job_id.clone(),
                        worker_id: worker_id.to_string(),
                        status: JobStatus::Failure,
                        exit_code: None,
                        container_id: None,
                        started_at,
                        ended_at,
                        error: Some(format!("{e:#}")),
                        tracer_stdout: None,
                        image_pulled: None,
                    }
                }
            }
        };

        log.emit(idle_lane());

        let output = ExecutionOutput {
            result,
            lane_transitions: log.into_recorded(),
        };
        tracing::debug!(
            job_id = %output.result.job_id,
            transitions = output.lane_transitions.len(),
            "execution complete"
        );
        output
    }
}

#[cfg(test)]
mod seam_tests {
    use super::*;
    use std::sync::Mutex;

    /// Recording sink: captures every emitted transition for assertions.
    struct RecordingSink(Mutex<Vec<Vec<LaneState>>>);
    impl RecordingSink {
        fn new() -> Self {
            Self(Mutex::new(Vec::new()))
        }
        fn seen(&self) -> Vec<Vec<LaneState>> {
            self.0.lock().unwrap().clone()
        }
    }
    impl LaneSink for RecordingSink {
        fn emit(&self, lanes: Vec<LaneState>) {
            self.0.lock().unwrap().push(lanes);
        }
    }

    fn job_with_deadline(deadline_at: &str) -> Job {
        Job {
            job_id: "job-1".to_string(),
            worker_id: "w1".to_string(),
            image: "busybox:latest".to_string(),
            cmd: vec!["true".to_string()],
            submitted_at: "2026-05-16T00:00:00.000Z".to_string(),
            deadline_at: deadline_at.to_string(),
            timeout_ms: 30_000,
            assert_nfs: false,
        }
    }

    #[test]
    fn expired_result_maps_past_deadline_job() {
        let job = job_with_deadline("2000-01-01T00:00:00.000Z");
        let r = expired_result(&job, "w1").expect("past-deadline job is Expired");
        assert_eq!(r.status, JobStatus::Expired);
        assert_eq!(r.job_id, "job-1");
        assert_eq!(r.worker_id, "w1");
        assert_eq!(r.exit_code, None);
        assert_eq!(r.container_id, None);
        assert_eq!(r.started_at, None);
        assert!(r.ended_at.is_some(), "Expired still records ended_at");
        assert_eq!(
            r.error.as_deref(),
            Some("deadline exceeded before execution")
        );
        assert_eq!(r.tracer_stdout, None);
        assert_eq!(r.image_pulled, None);
    }

    #[test]
    fn expired_result_none_for_future_deadline() {
        let job = job_with_deadline("2999-01-01T00:00:00.000Z");
        assert!(expired_result(&job, "w1").is_none());
    }

    #[test]
    fn expired_result_none_for_unparseable_deadline() {
        let job = job_with_deadline("not-a-timestamp");
        assert!(
            expired_result(&job, "w1").is_none(),
            "unparseable deadline is treated as not-expired"
        );
    }

    #[test]
    fn watch_lane_sink_forwards_to_channel() {
        let (tx, rx) = tokio::sync::watch::channel::<Vec<LaneState>>(idle_lane());
        let sink = WatchLaneSink(&tx);
        sink.emit(working_lane("job-1"));
        let got = rx.borrow().clone();
        assert_eq!(got, working_lane("job-1"));
    }

    #[test]
    fn watch_lane_sink_emit_after_receiver_dropped_is_noop() {
        let (tx, rx) = tokio::sync::watch::channel::<Vec<LaneState>>(idle_lane());
        drop(rx);
        let sink = WatchLaneSink(&tx);
        // Must not panic — best-effort, mirrors prior `let _ = send`.
        sink.emit(working_lane("job-1"));
    }

    #[test]
    fn emit_log_tees_and_records_in_order() {
        let sink = RecordingSink::new();
        let mut log = EmitLog::new(&sink);
        log.emit(working_lane("job-1"));
        log.emit(idle_lane());
        let recorded = log.into_recorded();
        assert_eq!(recorded, vec![working_lane("job-1"), idle_lane()]);
        assert_eq!(
            sink.seen(),
            vec![working_lane("job-1"), idle_lane()],
            "every recorded transition was also emitted live, in order"
        );
    }

    #[test]
    fn execution_output_carries_recorded_lane_transitions() {
        // Seam contract: transitions emitted through EmitLog are both
        // forwarded live to the sink AND carried out via
        // ExecutionOutput.lane_transitions, in order.
        let sink = RecordingSink::new();
        let mut log = EmitLog::new(&sink);
        log.emit(working_lane("job-1"));
        log.emit(idle_lane());

        let result = JobResult {
            job_id: "job-1".to_string(),
            worker_id: "w1".to_string(),
            status: JobStatus::Success,
            exit_code: Some(0),
            container_id: Some("abc".to_string()),
            started_at: None,
            ended_at: None,
            error: None,
            tracer_stdout: None,
            image_pulled: None,
        };
        let out = ExecutionOutput {
            result,
            lane_transitions: log.into_recorded(),
        };

        assert_eq!(out.result.job_id, "job-1");
        assert_eq!(out.result.status, JobStatus::Success);
        assert_eq!(
            out.lane_transitions,
            vec![working_lane("job-1"), idle_lane()],
            "ExecutionOutput carries exactly the recorded transitions, in order"
        );
        assert_eq!(
            sink.seen(),
            vec![working_lane("job-1"), idle_lane()],
            "the same transitions were forwarded live to the sink"
        );
    }
}
