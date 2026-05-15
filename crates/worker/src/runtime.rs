//! Worker main loop — spec §7.

use crate::docker::DockerSpawner;
use crate::execution::{JobExecutor, WatchLaneSink};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use lapin::message::Delivery;
use lapin::options::BasicAckOptions;
use overmind::amqp::{declare_worker_queue, publish_reply, AmqpClient};
use overmind::protocol::{Job, JobResult};
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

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

    // Delegate the execution decision tree to the Worker Execution
    // Module. The consume loop owns only the AMQP envelope: validate,
    // delegate, publish the reply, ack.
    let sink = WatchLaneSink(lanes_tx);
    let output = JobExecutor::new(spawner, worker_id)
        .execute(job, &sink)
        .await;

    publish_and_ack(
        channel,
        &reply_to,
        &correlation_id,
        &output.result,
        delivery,
    )
    .await;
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
