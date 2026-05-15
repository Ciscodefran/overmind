//! Worker main loop — spec §7.

use crate::docker::DockerSpawner;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use lapin::message::Delivery;
use lapin::options::BasicAckOptions;
use overmind::amqp::{declare_worker_queue, publish_reply, AmqpClient};
use overmind::protocol::{Job, JobResult, JobStatus};
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

pub const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(2);
pub const NFS_MARKER_HOST_PATH: &str = "/mnt/overmind/test-marker.txt";

pub const NFS_PROBE_INTERVAL: Duration = Duration::from_secs(5);
pub const NFS_PROBE_FAILS_BEFORE_KILL: u32 = 3;

/// Slice 5: bound for each best-effort cleanup step (kill, remove) on
/// the timeout-cleanup path. Two of these run sequentially, so the
/// worst-case extra blocking on `handle_delivery` is `2 * CLEANUP_TIMEOUT`
/// even if the engine itself is wedged.
pub const CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);

/// Slice 5: outer deadline on `run_with_assertions` when `assert_nfs=true`.
/// The watchdog fires SIGKILL at ~15 s, but a container blocked on a
/// `hard` NFS mount can stay in kernel D-state and never let
/// `wait_container` return. Without this outer bound, `handle_delivery`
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
/// `handle_delivery` move on within `2 * CLEANUP_TIMEOUT`. Failures are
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

pub struct WorkerRuntime;

impl WorkerRuntime {
    pub async fn run(worker_id: &str, amqp_url: &str, heartbeat_interval: Duration) -> Result<()> {
        tracing::info!(
            "overmind-worker starting (id={worker_id}, amqp={})",
            overmind::amqp::redact_userinfo(amqp_url)
        );

        let client = AmqpClient::connect(amqp_url).await?;
        let channel = client.open_channel().await?;
        declare_worker_queue(&channel, worker_id).await?;

        // Set prefetch=1 and start consuming.
        channel
            .basic_qos(1, lapin::options::BasicQosOptions::default())
            .await
            .context("setting prefetch=1")?;

        let queue = overmind::amqp::worker_queue_name(worker_id);
        let mut consumer = channel
            .basic_consume(
                &queue,
                &format!("overmind-worker-{worker_id}"),
                lapin::options::BasicConsumeOptions::default(),
                lapin::types::FieldTable::default(),
            )
            .await
            .with_context(|| format!("consuming {queue}"))?;

        let spawner = DockerSpawner::connect()?;

        // Slice 7: lane-state watch channel. Phase 1 always has one lane.
        let initial_lanes = vec![overmind::protocol::LaneState {
            id: 0,
            state: overmind::protocol::LaneStatus::Idle,
            job_id: None,
        }];
        let (lanes_tx, lanes_rx) = tokio::sync::watch::channel(initial_lanes);

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        spawn_signal_listener(shutdown_tx)?;

        // Slice 7: heartbeat publisher.
        let hb_task = crate::heartbeat::HeartbeatTask::new(
            worker_id,
            &client,
            heartbeat_interval,
            lanes_rx.clone(),
            shutdown_rx.clone(),
        )
        .await?;
        let hb_handle = tokio::spawn(hb_task.run());

        loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_ok() && *shutdown_rx.borrow() {
                        tracing::info!("shutdown signal received, closing consumer");
                        break;
                    }
                }
                maybe_delivery = consumer.next() => {
                    match maybe_delivery {
                        Some(Ok(delivery)) => {
                            handle_delivery(&channel, &spawner, worker_id, delivery, &lanes_tx).await;
                        }
                        Some(Err(e)) => {
                            tracing::error!("consumer error: {e}");
                            break;
                        }
                        None => {
                            tracing::warn!("consumer stream ended");
                            break;
                        }
                    }
                }
            }
        }

        // Slice 7: give the heartbeat task a brief grace to publish
        // a terminal "all idle" beat before tearing down lapin.
        let _ = tokio::time::timeout(Duration::from_secs(2), hb_handle).await;

        // Best-effort orderly teardown.
        drop(consumer);
        drop(channel);
        drop(client);
        Ok(())
    }
}

fn spawn_signal_listener(shutdown_tx: watch::Sender<bool>) -> Result<()> {
    let mut term = signal(SignalKind::terminate()).context("install SIGTERM handler")?;
    let mut int = signal(SignalKind::interrupt()).context("install SIGINT handler")?;
    tokio::spawn(async move {
        tokio::select! {
            _ = term.recv() => tracing::info!("received SIGTERM"),
            _ = int.recv() => tracing::info!("received SIGINT"),
        }
        let _ = shutdown_tx.send(true);
    });
    Ok(())
}

async fn handle_delivery(
    channel: &lapin::Channel,
    spawner: &DockerSpawner,
    worker_id: &str,
    delivery: Delivery,
    lanes_tx: &tokio::sync::watch::Sender<Vec<overmind::protocol::LaneState>>,
) {
    let job: Job = match serde_json::from_slice(&delivery.data) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!("poison message dropped: {e}");
            let _ = delivery.ack(BasicAckOptions::default()).await;
            return;
        }
    };

    let reply_to = match delivery.properties.reply_to().as_ref() {
        Some(r) => r.as_str().to_string(),
        None => {
            tracing::warn!(
                "job {} has no reply_to; acking without publishing a result",
                job.job_id
            );
            let _ = delivery.ack(BasicAckOptions::default()).await;
            return;
        }
    };
    let correlation_id = delivery
        .properties
        .correlation_id()
        .as_ref()
        .map(|s| s.as_str().to_string())
        .unwrap_or_else(|| job.job_id.clone());

    if past_deadline(&job.deadline_at) {
        let result = JobResult {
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
        };
        publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await;
        return;
    }

    // Slice 7: announce lane transition to Working. Best-effort —
    // a failed send means the heartbeat task already exited.
    let _ = lanes_tx.send(vec![overmind::protocol::LaneState {
        id: 0,
        state: overmind::protocol::LaneStatus::Working,
        job_id: Some(job.job_id.clone()),
    }]);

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
                // Slice 7 T18 fix: revert lane to Idle before exiting the
                // preflight-failure path (the trailing publish_and_ack at
                // function bottom handles only the success/normal-failure
                // path). Without this the lane stays Working until the
                // next delivery.
                let _ = lanes_tx.send(vec![overmind::protocol::LaneState {
                    id: 0,
                    state: overmind::protocol::LaneStatus::Idle,
                    job_id: None,
                }]);
                publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await;
                return;
            }
        }

        // The watchdog and the outer timeout cleanup both need to read
        // the container id once `run_with_assertions` has created it.
        // A `watch::channel<Option<String>>` lets the runner update the
        // value once, and both consumers `borrow()` it at their own
        // pace without taking ownership.
        let (id_tx, mut id_rx) = tokio::sync::watch::channel::<Option<String>>(None);
        let id_rx_for_wd = id_rx.clone();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let killer = spawner.clone_handle();
        let watchdog_handle = tokio::spawn(async move {
            let mut id_rx_for_wd = id_rx_for_wd;
            // Wait for the runner to populate the id (or for it to give
            // up — sender drop signals run failure before create).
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
        // returning when a `hard` NFS mount holds the container's read
        // syscall in kernel D-state (SIGKILL is queued but the syscall
        // doesn't return until NFS does). The watchdog still fires kill
        // first; this is the safety net that lets the worker move on
        // when kill can't unblock the kernel.
        let outcome = tokio::time::timeout(
            ASSERT_NFS_RUN_DEADLINE,
            spawner.run_with_assertions(&job.image, &job.cmd, id_tx, |container_id| {
                tracing::info!("spawned container {container_id} for job {job_id_for_log}");
            }),
        )
        .await;
        // Snapshot the id BEFORE matching `outcome`: on the timeout
        // branch the runner's `remove_container` never ran, so handle_
        // delivery has to issue the cleanup itself, and it needs the
        // id to do so.
        id_rx.borrow_and_update();
        let abandoned_id = id_rx.borrow().clone();

        // Stop the watchdog as soon as the container is done — on the
        // happy path this fires before any probe interval elapses, so
        // the watchdog returns None.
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
                // `wait_container`. Almost certainly a wedged container
                // on a `hard` NFS mount. Prefer the watchdog's specific
                // diagnostic if it set one, otherwise synthesize.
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
                // so its trailing `remove_container` never ran. Without
                // this, every NFS outage would leak a container plus
                // its bind mount to /mnt/overmind.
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
        // Non-assert path — Slice 2/3/4 behaviour, unchanged except for
        // the trailing tracer_stdout: None field.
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

    let _ = lanes_tx.send(vec![overmind::protocol::LaneState {
        id: 0,
        state: overmind::protocol::LaneStatus::Idle,
        job_id: None,
    }]);

    publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await;
}

async fn publish_and_ack(
    channel: &lapin::Channel,
    reply_to: &str,
    correlation_id: &str,
    result: &JobResult,
    delivery: Delivery,
) {
    let payload = match serde_json::to_vec(result) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("serializing JobResult failed: {e}");
            let _ = delivery.ack(BasicAckOptions::default()).await;
            return;
        }
    };
    if let Err(e) = publish_reply(channel, reply_to, &payload, correlation_id).await {
        // Spec D8: log and ack; do not requeue.
        tracing::warn!(
            "publishing reply for job {} to {reply_to} failed: {e:#} — acking anyway",
            result.job_id
        );
    }
    let _ = delivery.ack(BasicAckOptions::default()).await;
}

fn past_deadline(deadline_at: &str) -> bool {
    match DateTime::parse_from_rfc3339(deadline_at) {
        Ok(dt) => Utc::now() > dt.with_timezone(&Utc),
        Err(e) => {
            tracing::warn!("unparseable deadline_at {deadline_at:?}: {e}; treating as not expired");
            false
        }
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
