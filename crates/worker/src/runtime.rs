//! Worker main loop — spec §7.

use crate::docker::DockerSpawner;
use crate::execution::{JobExecutor, WatchLaneSink};
use anyhow::{Context, Result};
use overmind::amqp::AmqpClient;
use overmind::job_transport::{JobDelivery, WorkerJobChannel, WorkerRecv};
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
        let mut job_channel = WorkerJobChannel::open(&client, worker_id).await?;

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
                recv = job_channel.recv() => {
                    match recv {
                        WorkerRecv::Delivery(incoming) => {
                            match incoming.into_job().await {
                                JobDelivery::HandledInternally => {}
                                JobDelivery::Job { job, reply } => {
                                    let sink = WatchLaneSink(&lanes_tx);
                                    let output = JobExecutor::new(&spawner, worker_id)
                                        .execute(*job, &sink)
                                        .await;
                                    reply.reply_and_ack(&output.result).await;
                                }
                            }
                        }
                        WorkerRecv::Error(e) => {
                            tracing::error!("consumer error: {e}");
                            break;
                        }
                        WorkerRecv::Ended => {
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
        drop(job_channel);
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
