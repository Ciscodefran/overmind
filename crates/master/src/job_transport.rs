//! AMQP control-plane seam — Issues #28 (Job path) and #29 (heartbeat).
//!
//! Owns every lapin primitive for the tracer **Job** path (submit a
//! **Worker Job** + await its correlated **Job Result**; consume Worker
//! Jobs + publish Job replies) AND for **heartbeat** transport (worker
//! `HeartbeatPublisher`; master `HeartbeatIngestChannel`), so
//! `submit.rs`, the worker `runtime.rs`/`heartbeat.rs`, and the master
//! `daemon.rs` work in `Job`/`JobResult`/`Heartbeat` + persistence-
//! outcome terms only. The stale **reaper** stays in
//! `crate::heartbeat` (pure state-DB logic, not AMQP transport). See
//! `CONTEXT.md` ("Job Transport", "Heartbeat Transport").

use crate::amqp::{
    channel_has_unroutable_returns, declare_master_heartbeat_queue, declare_reply_queue,
    declare_state_exchange, declare_worker_queue, publish_heartbeat, publish_job_mandatory,
    publish_reply, worker_queue_name, AmqpClient, HEARTBEAT_QUEUE,
};
use crate::protocol::{Heartbeat, Job, JobResult};
use crate::state::StateStore;
use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use lapin::message::Delivery;
use lapin::options::{BasicAckOptions, BasicConsumeOptions, BasicNackOptions, BasicQosOptions};
use lapin::types::FieldTable;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Master side: submit `job` to `worker_id` and block until the
/// correlated **Job Result** comes back, or `timeout` elapses, or the
/// publish was unroutable. Owns the confirms channel, the exclusive
/// reply queue, the consumer, the mandatory publish + unroutable drain,
/// and the correlation-id/ACK/timeout select loop. `job.job_id` is the
/// correlation id and the reply-queue key. Behavior is identical to the
/// pre-Issue-28 inline flow in `submit.rs`.
///
/// Connects internally (one-shot submit, no shared client); the worker
/// seam in this module instead takes `&AmqpClient` because the worker
/// daemon connects once and reuses it for its whole lifetime.
pub async fn submit_and_await(
    amqp_url: &str,
    worker_id: &str,
    job: &Job,
    timeout: Duration,
) -> Result<JobResult> {
    let job_id = job.job_id.clone();
    let payload = serde_json::to_vec(job).context("serializing job payload")?;

    let client = AmqpClient::connect(amqp_url).await?;
    // `open_channel` enables publisher confirms — required for the
    // mandatory-returns detection we do after publishing.
    let channel = client.open_channel().await?;

    let reply_queue = declare_reply_queue(&channel, &job_id).await?;

    // Start consuming the reply queue *before* publishing so we cannot
    // miss a fast reply.
    let mut reply_consumer = channel
        .basic_consume(
            &reply_queue,
            &format!("submit-{job_id}"),
            BasicConsumeOptions::default(),
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("consuming reply queue {reply_queue}"))?;

    let deadline = Instant::now() + timeout;

    publish_job_mandatory(
        &channel,
        worker_id,
        &payload,
        &job_id,
        &reply_queue,
        timeout.as_millis() as u64,
        now_unix_secs(),
    )
    .await?;

    // Drain publisher confirms once. Because confirms were enabled on
    // the channel and this is the only publish in flight, a non-empty
    // returns list means the broker bounced the message as unroutable.
    if channel_has_unroutable_returns(&channel).await? {
        return Err(anyhow!("unroutable: no queue for {worker_id}"));
    }
    tracing::info!("job {job_id} dispatched to {worker_id}");

    let result = loop {
        tokio::select! {
            biased;
            maybe_delivery = reply_consumer.next() => {
                let delivery = match maybe_delivery {
                    Some(Ok(d)) => d,
                    Some(Err(e)) => {
                        return Err(anyhow!("reply consumer error: {e}"));
                    }
                    None => {
                        return Err(anyhow!("reply consumer stream ended unexpectedly"));
                    }
                };
                let correlation_ok = delivery
                    .properties
                    .correlation_id()
                    .as_ref()
                    .map(|s| s.as_str() == job_id)
                    .unwrap_or(false);
                if !correlation_ok {
                    tracing::warn!(
                        "ignoring reply with mismatched correlation-id (expected {job_id}, got {:?})",
                        delivery.properties.correlation_id()
                    );
                    if let Err(e) = delivery.ack(BasicAckOptions::default()).await {
                        tracing::warn!("ack failed for wrong-correlation delivery: {e}");
                    }
                    continue;
                }
                if let Err(e) = delivery.ack(BasicAckOptions::default()).await {
                    tracing::warn!("ack failed for matched delivery {job_id}: {e}");
                }
                match serde_json::from_slice::<JobResult>(&delivery.data) {
                    Ok(r) => break r,
                    Err(e) => {
                        return Err(anyhow!("job {job_id} got unparseable reply: {e}"));
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                return Err(anyhow!(
                    "timed out after {}s waiting for worker-{worker_id}",
                    timeout.as_secs()
                ));
            }
        }
    };

    drop(reply_consumer);
    drop(channel);
    drop(client);
    Ok(result)
}

/// Worker side: the per-worker Job consume channel. Owns the lapin
/// channel + consumer for the worker's job queue (prefetch=1). The
/// consume *loop* + shutdown select stay in the worker runtime; this
/// type provides Job-level `recv`/reply primitives.
pub struct WorkerJobChannel {
    // Field order = drop order: consumer before channel, matching the
    // pre-Issue-28 `drop(consumer); drop(channel)` teardown sequence.
    consumer: lapin::Consumer,
    channel: lapin::Channel,
}

/// One stream poll result from [`WorkerJobChannel::recv`]. Mirrors the
/// pre-Issue-28 `consumer.next()` match arms.
pub enum WorkerRecv {
    Delivery(Box<IncomingDelivery>),
    Ended,
    Error(String),
}

/// A raw delivery pulled from the job queue, not yet parsed. Parsing,
/// reply-to/correlation extraction, and the poison/no-reply ACK policy
/// live in [`IncomingDelivery::into_job`] so the runtime never touches
/// `lapin::message::Delivery`.
pub struct IncomingDelivery {
    channel: lapin::Channel,
    delivery: Delivery,
}

/// Outcome of parsing a delivery. `HandledInternally` means the seam
/// already logged + ACKed a poison / missing-reply-to message (no reply
/// is owed); the runtime simply moves on — exactly as before.
pub enum JobDelivery {
    Job {
        job: Box<Job>,
        reply: Box<ReplyHandle>,
    },
    HandledInternally,
}

/// Carries what's needed to publish the reply for one Job and ACK the
/// originating delivery, with the pre-Issue-28 best-effort policy.
pub struct ReplyHandle {
    channel: lapin::Channel,
    delivery: Delivery,
    reply_to: String,
    correlation_id: String,
}

impl WorkerJobChannel {
    /// Open the per-worker job channel: confirms channel, declare the
    /// durable worker queue, prefetch=1, start consuming. `client` is
    /// owned by the caller (the worker runtime also needs it for the
    /// heartbeat task — Issue #29 territory, untouched here).
    pub async fn open(client: &AmqpClient, worker_id: &str) -> Result<Self> {
        let channel = client.open_channel().await?;
        declare_worker_queue(&channel, worker_id).await?;

        // Set prefetch=1 and start consuming.
        channel
            .basic_qos(1, BasicQosOptions::default())
            .await
            .context("setting prefetch=1")?;

        let queue = worker_queue_name(worker_id);
        let consumer = channel
            .basic_consume(
                &queue,
                &format!("overmind-worker-{worker_id}"),
                BasicConsumeOptions::default(),
                FieldTable::default(),
            )
            .await
            .with_context(|| format!("consuming {queue}"))?;
        Ok(Self { channel, consumer })
    }

    /// Poll the job queue for the next delivery. Cancel-safe: only polls
    /// the consumer stream (no ACK/reply here), so it is safe inside the
    /// runtime's `tokio::select!` against the shutdown signal.
    pub async fn recv(&mut self) -> WorkerRecv {
        match self.consumer.next().await {
            Some(Ok(delivery)) => WorkerRecv::Delivery(Box::new(IncomingDelivery {
                channel: self.channel.clone(),
                delivery,
            })),
            Some(Err(e)) => WorkerRecv::Error(e.to_string()),
            None => WorkerRecv::Ended,
        }
    }
}

impl IncomingDelivery {
    /// Parse the delivery into a `Job` + `ReplyHandle`. Poison payloads
    /// and missing `reply_to` are logged + ACKed here (no reply owed)
    /// and reported as `HandledInternally` — identical to the
    /// pre-Issue-28 `handle_delivery` early-return arms.
    pub async fn into_job(self) -> JobDelivery {
        let job: Job = match serde_json::from_slice(&self.delivery.data) {
            Ok(j) => j,
            Err(e) => {
                tracing::warn!("poison message dropped: {e}");
                let _ = self.delivery.ack(BasicAckOptions::default()).await;
                return JobDelivery::HandledInternally;
            }
        };

        let reply_to = match self.delivery.properties.reply_to().as_ref() {
            Some(r) => r.as_str().to_string(),
            None => {
                tracing::warn!(
                    "job {} has no reply_to; acking without publishing a result",
                    job.job_id
                );
                let _ = self.delivery.ack(BasicAckOptions::default()).await;
                return JobDelivery::HandledInternally;
            }
        };
        let correlation_id = self
            .delivery
            .properties
            .correlation_id()
            .as_ref()
            .map(|s| s.as_str().to_string())
            .unwrap_or_else(|| job.job_id.clone());

        JobDelivery::Job {
            job: Box::new(job),
            reply: Box::new(ReplyHandle {
                channel: self.channel,
                delivery: self.delivery,
                reply_to,
                correlation_id,
            }),
        }
    }
}

impl ReplyHandle {
    /// Publish the **Job Result** to the request's reply queue and ACK
    /// the originating delivery. Best-effort reply (Spec D8): a publish
    /// failure is logged and the delivery is ACKed anyway; a serialize
    /// failure logs + ACKs without publishing. Always ACKs.
    pub async fn reply_and_ack(self, result: &JobResult) {
        let payload = match serde_json::to_vec(result) {
            Ok(p) => p,
            Err(e) => {
                tracing::error!("serializing JobResult failed: {e}");
                let _ = self.delivery.ack(BasicAckOptions::default()).await;
                return;
            }
        };
        if let Err(e) = publish_reply(
            &self.channel,
            &self.reply_to,
            &payload,
            &self.correlation_id,
        )
        .await
        {
            // Spec D8: log and ack; do not requeue.
            tracing::warn!(
                "publishing reply for job {} to {} failed: {e:#} — acking anyway",
                result.job_id,
                self.reply_to
            );
        }
        let _ = self.delivery.ack(BasicAckOptions::default()).await;
    }
}

/// Worker side: heartbeat publish channel. Owns the confirmless lapin
/// channel and the idempotent state-exchange declare. The worker
/// heartbeat task builds + serializes the `Heartbeat` and hands the
/// bytes here; routing key (`worker.{id}.state`), exchange, transient
/// properties, and `basic_publish` all live behind this seam (in the
/// unchanged `amqp::publish_heartbeat`). Serialization stays in the
/// task so its serialize-vs-publish error policy is unchanged.
pub struct HeartbeatPublisher {
    channel: lapin::Channel,
    worker_id: String,
}

impl HeartbeatPublisher {
    /// Open the publish channel (no publisher confirms — heartbeats are
    /// best-effort) and declare the state exchange idempotently.
    pub async fn open(client: &AmqpClient, worker_id: &str) -> Result<Self> {
        let channel = client.open_channel_no_confirms().await?;
        declare_state_exchange(&channel).await?;
        Ok(Self {
            channel,
            worker_id: worker_id.to_string(),
        })
    }

    /// Publish one already-serialized heartbeat payload. Transient,
    /// best-effort; the caller owns retry/logging policy.
    pub async fn publish(&self, payload: &[u8]) -> Result<()> {
        publish_heartbeat(&self.channel, &self.worker_id, payload).await
    }
}

/// Extract the `{id}` part of `worker.{id}.state`. Returns None if
/// the routing key does not match the expected shape OR if the `id`
/// segment is empty (defence against an upstream typo publishing
/// `worker..state`).
pub fn parse_worker_id_from_routing_key(rk: &str) -> Option<String> {
    let parts: Vec<&str> = rk.split('.').collect();
    if parts.len() == 3 && parts[0] == "worker" && parts[2] == "state" && !parts[1].is_empty() {
        Some(parts[1].to_string())
    } else {
        None
    }
}

/// Outcome of processing a single heartbeat delivery.
///
/// `Persisted` and `Poison` both flow through to ACK (the message is
/// done with the broker either way — either we recorded it, or it's
/// garbage and re-queueing wouldn't help). `PersistenceError` carries
/// the underlying SQL/IO failure so the caller can NACK + propagate;
/// the daemon's supervisor will see the task end in Err and exit the
/// daemon for systemd to restart.
enum DeliveryOutcome {
    Persisted,
    Poison,
    PersistenceError(anyhow::Error),
}

/// Pure-ish per-delivery handler. Separated so it could be unit-tested
/// against a fake delivery in a future slice; for now it's only
/// exercised by the e2e harness because Delivery's lapin internals are
/// not constructable from outside the crate.
async fn handle_one_delivery(
    store: &StateStore,
    delivery: &lapin::message::Delivery,
) -> DeliveryOutcome {
    let hb: Heartbeat = match serde_json::from_slice(&delivery.data) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("malformed heartbeat payload dropped: {e}");
            return DeliveryOutcome::Poison;
        }
    };
    let worker_id = match parse_worker_id_from_routing_key(delivery.routing_key.as_str()) {
        Some(id) => id,
        None => {
            tracing::warn!(
                "heartbeat with unparseable routing key {:?} — dropping",
                delivery.routing_key.as_str()
            );
            return DeliveryOutcome::Poison;
        }
    };
    let payload_str = String::from_utf8_lossy(&delivery.data).into_owned();
    match store.upsert_worker(&worker_id, &payload_str, &hb.ts).await {
        Ok(()) => DeliveryOutcome::Persisted,
        Err(e) => DeliveryOutcome::PersistenceError(
            e.context(format!("upserting heartbeat for {worker_id}")),
        ),
    }
}

/// Master side: the heartbeat ingest channel. Owns the state-exchange
/// and heartbeat-queue declare/bind, plus the consumer.
///
/// The consume loop, shutdown select, and ACK/NACK policy run in
/// [`HeartbeatIngestChannel::run`]; callers (`daemon.rs`) work in
/// `StateStore` and shutdown terms only.
pub struct HeartbeatIngestChannel {
    // Field order = drop order: consumer before channel, matching the
    // `WorkerJobChannel` convention. lapin's `Consumer` holds its own
    // `ChannelCloser` arc, so keeping the `Channel` handle solely for
    // its `Drop` is correct; the field is otherwise unread.
    consumer: lapin::Consumer,
    #[allow(dead_code)] // kept alive: its Drop closes the AMQP channel
    channel: lapin::Channel,
}

impl HeartbeatIngestChannel {
    /// Declare the exchange + heartbeat queue + binding idempotently
    /// (workers may race the master at startup; whoever wins the first
    /// declare locks the topology), then start consuming.
    pub async fn open(client: &AmqpClient) -> Result<Self> {
        let channel = client.open_channel_no_confirms().await?;
        declare_state_exchange(&channel).await?;
        declare_master_heartbeat_queue(&channel).await?;
        let consumer = channel
            .basic_consume(
                HEARTBEAT_QUEUE,
                "overmind-master-heartbeat",
                BasicConsumeOptions::default(),
                Default::default(),
            )
            .await?;
        Ok(Self { channel, consumer })
    }

    /// Consume heartbeats until shutdown.
    ///
    /// Per-delivery semantics (post-PR-22 adversarial review):
    /// - **Poison payload** (JSON parse / routing-key parse): log WARN,
    ///   ACK, continue. Re-queueing would just poison-loop.
    /// - **Persistence failure** (`store.upsert_worker` Err): log ERROR,
    ///   NACK with `requeue: false`, then **return Err** so the spawned
    ///   task ends in an error state. The daemon supervisor polls
    ///   `ingestor_handle.is_finished()` and exits the daemon with code 1
    ///   → systemd `Restart=on-failure` restarts with a fresh
    ///   `StateStore::open`.
    pub async fn run(
        mut self,
        store: StateStore,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        tracing::info!("heartbeat ingestor: consuming {HEARTBEAT_QUEUE}");
        loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_ok() && *shutdown_rx.borrow() {
                        tracing::info!("heartbeat ingestor: shutdown signal");
                        break;
                    }
                }
                maybe = self.consumer.next() => {
                    match maybe {
                        Some(Ok(delivery)) => {
                            match handle_one_delivery(&store, &delivery).await {
                                DeliveryOutcome::Persisted | DeliveryOutcome::Poison => {
                                    let _ = delivery.ack(BasicAckOptions::default()).await;
                                }
                                DeliveryOutcome::PersistenceError(e) => {
                                    tracing::error!(
                                        "heartbeat persistence failed; nacking + exiting ingestor: {e:#}"
                                    );
                                    let _ = delivery
                                        .nack(BasicNackOptions {
                                            multiple: false,
                                            requeue: false,
                                        })
                                        .await;
                                    return Err(e);
                                }
                            }
                        }
                        Some(Err(e)) => {
                            tracing::error!("heartbeat consumer error: {e:#}");
                            break;
                        }
                        None => {
                            tracing::warn!("heartbeat consumer stream ended");
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
