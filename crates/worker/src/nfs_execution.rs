//! NFS Assertion Execution — Issue #27.
//!
//! Owns the `assert_nfs` execution path behind a single interface
//! (`run_nfs_assertion`) so the **Worker Job Execution** decision tree
//! (`execution::JobExecutor::execute`) delegates NFS orchestration
//! instead of inlining marker preflight, the in-flight watchdog,
//! container-id watching, the outer timeout + abandoned-container
//! cleanup, stdout capture, and NFS-specific `JobResult` mapping.
//!
//! Behavior is identical to the pre-Issue-27 inline branch; lane
//! transitions are emitted by the caller (`execute`) uniformly around
//! this call. See `CONTEXT.md`.

use crate::docker::DockerSpawner;
use anyhow::Result;
use overmind::protocol::{Job, JobResult, JobStatus};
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

/// **NFS Assertion Execution**: runs one `assert_nfs=true` **Worker
/// Job** and returns its `JobResult`. Owns marker preflight, the
/// in-flight watchdog, container-id watching, the outer timeout +
/// abandoned-container cleanup, stdout capture, and NFS-specific
/// `JobResult` mapping. The caller (`execution::JobExecutor::execute`)
/// emits the surrounding Working/Idle Lane Transitions; this function
/// does not touch lane state. `started_at` is the RFC3339 timestamp the
/// caller captured before delegating.
pub async fn run_nfs_assertion(
    spawner: &DockerSpawner,
    worker_id: &str,
    job: &Job,
    started_at: Option<String>,
) -> JobResult {
    let job_id_for_log = job.job_id.clone();

    match preflight_nfs(NFS_MARKER_HOST_PATH, PREFLIGHT_TIMEOUT, || async {
        tokio::fs::metadata(NFS_MARKER_HOST_PATH).await.map(|_| ())
    })
    .await
    {
        Ok(()) => {}
        Err(msg) => {
            let ended_at = Some(overmind::protocol::now_rfc3339());
            return JobResult {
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
}

#[cfg(test)]
mod tests {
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

    // preflight_tests (verbatim from execution.rs mod preflight_tests)
    use std::future::pending;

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
