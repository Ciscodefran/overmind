//! AMQP control-plane seam for the tracer **Job** path — Issue #28.
//!
//! Owns every lapin primitive for submitting a **Worker Job** and
//! awaiting its correlated **Job Result** (master side) and for
//! consuming Worker Jobs + publishing Job replies (worker side), so
//! `submit.rs` and the worker `runtime.rs` work in `Job`/`JobResult`
//! terms only. Heartbeat transport is intentionally **not** here
//! (Issue #29). See `CONTEXT.md` ("Job Transport").

use crate::amqp::{
    channel_has_unroutable_returns, declare_reply_queue, publish_job_mandatory, AmqpClient,
};
use crate::protocol::{Job, JobResult};
use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use lapin::options::{BasicAckOptions, BasicConsumeOptions};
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
