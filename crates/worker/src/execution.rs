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
use anyhow::Result;
use chrono::{DateTime, Utc};
use overmind::protocol::{Job, JobResult, JobStatus, LaneState, LaneStatus};
use std::time::Duration;

pub const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(2);
pub const NFS_MARKER_HOST_PATH: &str = "/mnt/overmind/test-marker.txt";

pub const NFS_PROBE_INTERVAL: Duration = Duration::from_secs(5);
pub const NFS_PROBE_FAILS_BEFORE_KILL: u32 = 3;

/// Slice 5: bound for each best-effort cleanup step (kill, remove) on
/// the timeout-cleanup path. Two of these run sequentially, so the
/// worst-case extra blocking on `execute` is `2 * CLEANUP_TIMEOUT`
/// even if the engine itself is wedged.
pub const CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);

/// Slice 5: outer deadline on `run_with_assertions` when `assert_nfs=true`.
/// The watchdog fires SIGKILL at ~15 s, but a container blocked on a
/// `hard` NFS mount can stay in kernel D-state and never let
/// `wait_container` return. Without this outer bound, `execute`
/// would pin the worker against its `basic_qos(1)` slot indefinitely.
/// 25 s sits comfortably past the watchdog (3 × 5 s + 2 s ≈ 17 s) and
/// well below the master's 30 s submit deadline.
pub const ASSERT_NFS_RUN_DEADLINE: Duration = Duration::from_secs(25);

/// Slice 5: small surface over Docker's kill + force-remove semantics,
/// so the watchdog and the timeout-cleanup path are testable without
/// bollard. Implemented for `crate::docker::DockerSpawner` in
/// production.
#[async_trait::async_trait]
pub trait DockerKill: Send + Sync {
    async fn kill(&self, container_id: &str) -> anyhow::Result<()>;
    async fn remove_force(&self, container_id: &str) -> anyhow::Result<()>;
}

/// Slice 5: best-effort cleanup for a container whose owning
/// `run_with_assertions` future was dropped by the outer timeout. Each
/// step is independently bounded so a wedged engine still lets
/// `execute` move on within `2 * CLEANUP_TIMEOUT`. Failures are
/// logged but never propagated — by the time we reach this path we have
/// already decided to publish a Failure for the job.
pub async fn cleanup_abandoned_container<C: DockerKill>(cleaner: &C, container_id: &str) {
    match tokio::time::timeout(CLEANUP_TIMEOUT, cleaner.kill(container_id)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("timeout-cleanup: kill failed for {container_id}: {e:#}"),
        Err(_) => tracing::warn!(
            "timeout-cleanup: kill timed out for {container_id} after {}s",
            CLEANUP_TIMEOUT.as_secs()
        ),
    }
    match tokio::time::timeout(CLEANUP_TIMEOUT, cleaner.remove_force(container_id)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("timeout-cleanup: remove failed for {container_id}: {e:#}"),
        Err(_) => tracing::warn!(
            "timeout-cleanup: remove timed out for {container_id} after {}s",
            CLEANUP_TIMEOUT.as_secs()
        ),
    }
}

/// Slice 5: pre-spawn NFS reachability check. Returns Ok if the marker
/// exists and metadata returns within `timeout`. The probe is taken as
/// a closure so tests can inject `pending`, `Err(NotFound)`, etc.,
/// without a real filesystem.
pub async fn preflight_nfs<F, Fut>(
    marker_display: &str,
    timeout: Duration,
    probe: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    match tokio::time::timeout(timeout, probe()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("marker missing: {marker_display}"))
        }
        Ok(Err(e)) => Err(format!("NFS unreachable: {}", e.kind())),
        Err(_) => Err(format!(
            "NFS unreachable: metadata timeout after {}s",
            timeout.as_secs()
        )),
    }
}

/// Slice 5: in-flight NFS reachability watchdog. Probes `probe` every
/// `interval`; when `threshold` consecutive probes fail, calls
/// `killer.kill(container_id)` and returns Some(error_message). Returns
/// None if cancelled before the threshold. `probe_timeout` bounds each
/// individual probe.
pub async fn watchdog<K, F, Fut>(
    killer: K,
    container_id: String,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    mut probe: F,
    probe_timeout: Duration,
    interval: Duration,
    threshold: u32,
) -> Option<String>
where
    K: DockerKill,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    let mut consecutive_fails: u32 = 0;
    loop {
        if *cancel.borrow() {
            return None;
        }
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_ok() && *cancel.borrow() {
                    return None;
                }
            }
            _ = tokio::time::sleep(interval) => {}
        }
        let probe_result = tokio::time::timeout(probe_timeout, probe()).await;
        let ok = matches!(probe_result, Ok(Ok(())));
        if ok {
            consecutive_fails = 0;
        } else {
            consecutive_fails += 1;
            if consecutive_fails >= threshold {
                if let Err(e) = killer.kill(&container_id).await {
                    tracing::warn!("watchdog kill failed for {container_id}: {e:#}");
                }
                let approx_secs = interval.as_secs() * u64::from(threshold);
                return Some(format!(
                    "NFS unreachable (in-flight): probe failed {threshold}× over ~{approx_secs}s, container killed"
                ));
            }
        }
    }
}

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
            match preflight_nfs(NFS_MARKER_HOST_PATH, PREFLIGHT_TIMEOUT, || async {
                tokio::fs::metadata(NFS_MARKER_HOST_PATH).await.map(|_| ())
            })
            .await
            {
                Ok(()) => {}
                Err(msg) => {
                    let ended_at = Some(overmind::protocol::now_rfc3339());
                    let result = JobResult {
                        job_id: job.job_id.clone(),
                        worker_id: worker_id.to_string(),
                        status: JobStatus::Failure,
                        exit_code: None,
                        container_id: None,
                        started_at,
                        ended_at,
                        error: Some(msg),
                        tracer_stdout: None,
                        image_pulled: None,
                    };
                    // Revert the lane to Idle before exiting the
                    // preflight-failure path (the trailing emit at the
                    // bottom handles only the success/normal-failure
                    // path).
                    log.emit(idle_lane());
                    return ExecutionOutput {
                        result,
                        lane_transitions: log.into_recorded(),
                    };
                }
            }

            // The watchdog and the outer timeout cleanup both need to
            // read the container id once `run_with_assertions` has
            // created it. A `watch::channel<Option<String>>` lets the
            // runner update the value once, and both consumers
            // `borrow()` it at their own pace without taking ownership.
            let (id_tx, mut id_rx) = tokio::sync::watch::channel::<Option<String>>(None);
            let id_rx_for_wd = id_rx.clone();
            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
            let killer = spawner.clone_handle();
            let watchdog_handle = tokio::spawn(async move {
                let mut id_rx_for_wd = id_rx_for_wd;
                // Wait for the runner to populate the id (or for it to
                // give up — sender drop signals run failure before
                // create).
                loop {
                    if id_rx_for_wd.borrow().is_some() {
                        break;
                    }
                    if id_rx_for_wd.changed().await.is_err() {
                        return None; // run_with_assertions failed before create
                    }
                }
                let container_id = id_rx_for_wd.borrow().clone().expect("Some after wait");
                watchdog(
                    killer,
                    container_id,
                    cancel_rx,
                    || async { tokio::fs::metadata(NFS_MARKER_HOST_PATH).await.map(|_| ()) },
                    std::time::Duration::from_secs(2),
                    NFS_PROBE_INTERVAL,
                    NFS_PROBE_FAILS_BEFORE_KILL,
                )
                .await
            });

            // Outer deadline: protects against `wait_container` never
            // returning when a `hard` NFS mount holds the container's
            // read syscall in kernel D-state (SIGKILL is queued but the
            // syscall doesn't return until NFS does). The watchdog still
            // fires kill first; this is the safety net that lets the
            // worker move on when kill can't unblock the kernel.
            let outcome = tokio::time::timeout(
                ASSERT_NFS_RUN_DEADLINE,
                spawner.run_with_assertions(&job.image, &job.cmd, id_tx, |container_id| {
                    tracing::info!("spawned container {container_id} for job {job_id_for_log}");
                }),
            )
            .await;
            // Snapshot the id BEFORE matching `outcome`: on the timeout
            // branch the runner's `remove_container` never ran, so this
            // path has to issue the cleanup itself, and it needs the id
            // to do so.
            id_rx.borrow_and_update();
            let abandoned_id = id_rx.borrow().clone();

            // Stop the watchdog as soon as the container is done — on
            // the happy path this fires before any probe interval
            // elapses, so the watchdog returns None.
            let _ = cancel_tx.send(true);
            let watchdog_msg = watchdog_handle.await.unwrap_or(None);
            let ended_at = Some(overmind::protocol::now_rfc3339());

            match outcome {
                Ok(Ok(out)) => {
                    let error = watchdog_msg;
                    let failed = error.is_some();
                    let status = if failed {
                        JobStatus::Failure
                    } else {
                        JobStatus::Success
                    };
                    JobResult {
                        job_id: job.job_id.clone(),
                        worker_id: worker_id.to_string(),
                        status,
                        exit_code: if failed { None } else { Some(out.exit_code) },
                        container_id: Some(out.container_id),
                        started_at,
                        ended_at,
                        error,
                        tracer_stdout: if failed { None } else { Some(out.stdout) },
                        image_pulled: Some(job.image.clone()),
                    }
                }
                Ok(Err(e)) => {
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
                Err(_elapsed) => {
                    // Worker deadline beat both the watchdog kill and
                    // `wait_container`. Almost certainly a wedged
                    // container on a `hard` NFS mount. Prefer the
                    // watchdog's specific diagnostic if it set one,
                    // otherwise synthesize.
                    let error = Some(watchdog_msg.unwrap_or_else(|| {
                        format!(
                            "NFS unreachable (in-flight): container wait timed out after {}s; container abandoned",
                            ASSERT_NFS_RUN_DEADLINE.as_secs()
                        )
                    }));
                    tracing::error!(
                        "job {} container wait timed out after {}s; abandoning",
                        job.job_id,
                        ASSERT_NFS_RUN_DEADLINE.as_secs()
                    );
                    // Best-effort cleanup: the inner `run_with_assertions`
                    // future was dropped at `wait_container.next().await`,
                    // so its trailing `remove_container` never ran.
                    // Without this, every NFS outage would leak a
                    // container plus its bind mount to /mnt/overmind.
                    if let Some(ref id) = abandoned_id {
                        cleanup_abandoned_container(&spawner.clone_handle(), id).await;
                    } else {
                        tracing::warn!(
                            "job {} timed out before container id was published — no cleanup target",
                            job.job_id
                        );
                    }
                    JobResult {
                        job_id: job.job_id.clone(),
                        worker_id: worker_id.to_string(),
                        status: JobStatus::Failure,
                        exit_code: None,
                        container_id: abandoned_id,
                        started_at,
                        ended_at,
                        error,
                        tracer_stdout: None,
                        image_pulled: None,
                    }
                }
            }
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

#[cfg(test)]
mod watchdog_tests {
    use super::*;
    use std::io;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    struct RecordingKill {
        kills: Arc<AtomicU32>,
        removes: Arc<AtomicU32>,
    }

    #[async_trait::async_trait]
    impl DockerKill for RecordingKill {
        async fn kill(&self, _container_id: &str) -> anyhow::Result<()> {
            self.kills.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn remove_force(&self, _container_id: &str) -> anyhow::Result<()> {
            self.removes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn recording_killer() -> (RecordingKill, Arc<AtomicU32>, Arc<AtomicU32>) {
        let kills = Arc::new(AtomicU32::new(0));
        let removes = Arc::new(AtomicU32::new(0));
        let killer = RecordingKill {
            kills: kills.clone(),
            removes: removes.clone(),
        };
        (killer, kills, removes)
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_kills_after_threshold_consecutive_failures() {
        let (killer, kills, _) = recording_killer();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let probe_calls = Arc::new(AtomicU32::new(0));
        let probe_calls_for_closure = probe_calls.clone();
        let probe = move || {
            let calls = probe_calls_for_closure.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Err::<(), io::Error>(io::Error::from(io::ErrorKind::Other))
            }
        };

        let handle = tokio::spawn(watchdog(
            killer,
            "test-id".to_string(),
            cancel_rx,
            probe,
            Duration::from_millis(1),
            Duration::from_millis(10),
            3,
        ));

        for _ in 0..5 {
            tokio::time::advance(Duration::from_millis(11)).await;
        }
        let outcome = handle.await.expect("watchdog joined");
        assert!(
            outcome.is_some(),
            "expected error message on threshold breach"
        );
        let msg = outcome.unwrap();
        assert!(msg.starts_with("NFS unreachable (in-flight)"), "got: {msg}");
        assert!(
            kills.load(Ordering::SeqCst) >= 1,
            "expected kill to be called"
        );
        drop(cancel_tx);
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_recovery_resets_consecutive_counter() {
        let (killer, kills, _) = recording_killer();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let calls = Arc::new(AtomicU32::new(0));
        let calls_for_closure = calls.clone();
        #[allow(clippy::if_same_then_else)]
        let probe = move || {
            let calls = calls_for_closure.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                // Pattern: fail, fail, OK, fail, fail — never 3 consecutive.
                if n == 2 {
                    Ok::<(), io::Error>(())
                } else if n < 5 {
                    Err::<(), io::Error>(io::Error::from(io::ErrorKind::Other))
                } else {
                    Err::<(), io::Error>(io::Error::from(io::ErrorKind::Other))
                }
            }
        };

        let handle = tokio::spawn(watchdog(
            killer,
            "test-id".to_string(),
            cancel_rx,
            probe,
            Duration::from_millis(1),
            Duration::from_millis(10),
            3,
        ));

        for _ in 0..6 {
            tokio::time::advance(Duration::from_millis(11)).await;
        }
        let _ = cancel_tx.send(true);
        tokio::time::advance(Duration::from_millis(20)).await;
        let outcome = handle.await.expect("watchdog joined");
        assert!(outcome.is_none(), "expected None (cancel before threshold)");
        assert_eq!(kills.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cleanup_abandoned_container_issues_kill_then_remove() {
        let (killer, kills, removes) = recording_killer();
        super::cleanup_abandoned_container(&killer, "wedged-container-id").await;
        assert_eq!(kills.load(Ordering::SeqCst), 1, "expected exactly one kill");
        assert_eq!(
            removes.load(Ordering::SeqCst),
            1,
            "expected exactly one remove_force"
        );
    }

    struct KillFailsRemoveSucceeds {
        kills: Arc<AtomicU32>,
        removes: Arc<AtomicU32>,
    }
    #[async_trait::async_trait]
    impl DockerKill for KillFailsRemoveSucceeds {
        async fn kill(&self, _: &str) -> anyhow::Result<()> {
            self.kills.fetch_add(1, Ordering::SeqCst);
            Err(anyhow::anyhow!("simulated kill failure"))
        }
        async fn remove_force(&self, _: &str) -> anyhow::Result<()> {
            self.removes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn cleanup_continues_to_remove_even_when_kill_errors() {
        let kills = Arc::new(AtomicU32::new(0));
        let removes = Arc::new(AtomicU32::new(0));
        let cleaner = KillFailsRemoveSucceeds {
            kills: kills.clone(),
            removes: removes.clone(),
        };
        super::cleanup_abandoned_container(&cleaner, "abandoned-id").await;
        // Kill returned Err but we still tried remove_force — without
        // this guarantee, a transient engine error on kill would orphan
        // the container forever.
        assert_eq!(kills.load(Ordering::SeqCst), 1);
        assert_eq!(removes.load(Ordering::SeqCst), 1);
    }

    struct KillHangs;
    #[async_trait::async_trait]
    impl DockerKill for KillHangs {
        async fn kill(&self, _: &str) -> anyhow::Result<()> {
            std::future::pending::<anyhow::Result<()>>().await
        }
        async fn remove_force(&self, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cleanup_kill_timeout_does_not_block_remove() {
        let cleaner = KillHangs;
        let handle =
            tokio::spawn(
                async move { super::cleanup_abandoned_container(&cleaner, "wedged-id").await },
            );
        // Advance past the per-step bound. Kill should time out and
        // cleanup should then attempt (and complete) remove_force.
        tokio::time::advance(super::CLEANUP_TIMEOUT + Duration::from_millis(50)).await;
        tokio::time::advance(super::CLEANUP_TIMEOUT + Duration::from_millis(50)).await;
        handle
            .await
            .expect("cleanup joined within bounded timeouts");
    }
}

#[cfg(test)]
mod preflight_tests {
    use super::*;
    use std::future::pending;
    use std::io;
    use std::time::Duration;

    #[tokio::test]
    async fn preflight_marker_missing_returns_marker_missing() {
        let result = preflight_nfs("/test/marker.txt", Duration::from_secs(1), || async {
            Err::<(), _>(io::Error::from(io::ErrorKind::NotFound))
        })
        .await;
        let err = result.unwrap_err();
        assert!(
            err.starts_with("marker missing: /test/marker.txt"),
            "got: {err}"
        );
    }

    #[tokio::test]
    async fn preflight_permission_denied_returns_nfs_unreachable() {
        let result = preflight_nfs("/test/marker.txt", Duration::from_secs(1), || async {
            Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .await;
        let err = result.unwrap_err();
        assert!(err.starts_with("NFS unreachable:"), "got: {err}");
        assert!(err.contains("permission denied"), "got: {err}");
    }

    #[tokio::test]
    async fn preflight_timeout_returns_nfs_unreachable_timeout() {
        let result = preflight_nfs("/test/marker.txt", Duration::from_millis(50), || async {
            pending::<io::Result<()>>().await
        })
        .await;
        let err = result.unwrap_err();
        assert!(
            err.starts_with("NFS unreachable: metadata timeout"),
            "got: {err}"
        );
    }

    #[tokio::test]
    async fn preflight_ok_returns_ok() {
        let result = preflight_nfs("/test/marker.txt", Duration::from_secs(1), || async {
            Ok::<(), io::Error>(())
        })
        .await;
        assert!(result.is_ok());
    }
}
