//! AMQP control-plane seam for the tracer **Job** path — Issue #28.
//!
//! Owns every lapin primitive for submitting a **Worker Job** and
//! awaiting its correlated **Job Result** (master side) and for
//! consuming Worker Jobs + publishing Job replies (worker side), so
//! `submit.rs` and the worker `runtime.rs` work in `Job`/`JobResult`
//! terms only. Heartbeat transport is intentionally **not** here
//! (Issue #29). See `CONTEXT.md` ("Job Transport").

use crate::amqp::{
    channel_has_unroutable_returns, declare_reply_queue, declare_state_exchange,
    declare_worker_queue, publish_heartbeat, publish_job_mandatory, publish_reply,
    worker_queue_name, AmqpClient,
};
use crate::protocol::{Job, JobResult};
use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use lapin::message::Delivery;
use lapin::options::{BasicAckOptions, BasicConsumeOptions, BasicQosOptions};
use lapin::types::FieldTable;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
