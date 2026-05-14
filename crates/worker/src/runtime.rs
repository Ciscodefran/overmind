//! Worker main loop — spec §7.

use crate::docker::{ContainerOutcome, DockerSpawner};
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

#[allow(dead_code)]
pub const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(2);
#[allow(dead_code)]
pub const NFS_MARKER_HOST_PATH: &str = "/mnt/overmind/test-marker.txt";

/// Slice 5: pre-spawn NFS reachability check. Returns Ok if the marker
/// exists and metadata returns within `timeout`. The probe is taken as
/// a closure so tests can inject `pending`, `Err(NotFound)`, etc.,
/// without a real filesystem.
#[allow(dead_code)]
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

pub struct WorkerRuntime;

impl WorkerRuntime {
    pub async fn run(worker_id: &str, amqp_url: &str) -> Result<()> {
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

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        spawn_signal_listener(shutdown_tx)?;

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
                            handle_delivery(&channel, &spawner, worker_id, delivery).await;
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
        };
        publish_and_ack(channel, &reply_to, &correlation_id, &result, delivery).await;
        return;
    }

    let started_at = Some(overmind::protocol::now_rfc3339());
    let job_id_for_log = job.job_id.clone();
    let outcome: Result<ContainerOutcome> = spawner
        .run(&job.image, &job.cmd, |container_id| {
            tracing::info!("spawned container {container_id} for job {job_id_for_log}");
        })
        .await;
    let ended_at = Some(overmind::protocol::now_rfc3339());

    let result = match outcome {
        Ok(out) => {
            tracing::info!("container exited code={}", out.exit_code);
            JobResult {
                job_id: job.job_id.clone(),
                worker_id: worker_id.to_string(),
                status: JobStatus::Success,
                exit_code: Some(out.exit_code),
                container_id: Some(out.container_id),
                started_at,
                ended_at,
                error: None,
                tracer_stdout: None,
            }
        }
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
            }
        }
    };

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
mod preflight_tests {
    use super::*;
    use std::future::pending;
    use std::io;
    use std::time::Duration;

    #[tokio::test]
    async fn preflight_marker_missing_returns_marker_missing() {
        let result = preflight_nfs(
            "/test/marker.txt",
            Duration::from_secs(1),
            || async { Err::<(), _>(io::Error::from(io::ErrorKind::NotFound)) },
        )
        .await;
        let err = result.unwrap_err();
        assert!(err.starts_with("marker missing: /test/marker.txt"), "got: {err}");
    }

    #[tokio::test]
    async fn preflight_permission_denied_returns_nfs_unreachable() {
        let result = preflight_nfs(
            "/test/marker.txt",
            Duration::from_secs(1),
            || async { Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied)) },
        )
        .await;
        let err = result.unwrap_err();
        assert!(err.starts_with("NFS unreachable:"), "got: {err}");
        assert!(err.contains("permission denied"), "got: {err}");
    }

    #[tokio::test]
    async fn preflight_timeout_returns_nfs_unreachable_timeout() {
        let result = preflight_nfs(
            "/test/marker.txt",
            Duration::from_millis(50),
            || async { pending::<io::Result<()>>().await },
        )
        .await;
        let err = result.unwrap_err();
        assert!(err.starts_with("NFS unreachable: metadata timeout"), "got: {err}");
    }

    #[tokio::test]
    async fn preflight_ok_returns_ok() {
        let result = preflight_nfs(
            "/test/marker.txt",
            Duration::from_secs(1),
            || async { Ok::<(), io::Error>(()) },
        )
        .await;
        assert!(result.is_ok());
    }
}
