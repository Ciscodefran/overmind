//! Thin lapin wrapper. The goal is to keep `lapin::*` types out of the
//! submit and worker-runtime modules — if we swap AMQP libraries in a
//! future slice, the change lives here only.

use anyhow::{Context, Result};
use lapin::{
    options::{
        BasicConsumeOptions, BasicPublishOptions, BasicQosOptions, ConfirmSelectOptions,
        QueueDeclareOptions,
    },
    types::FieldTable,
    BasicProperties, Channel, Connection, ConnectionProperties, Consumer,
};

/// Default broker URL used by every Slice 2 binary unless overridden.
pub const DEFAULT_AMQP_URL: &str = "amqp://localhost:5672";
/// Environment variable that overrides `DEFAULT_AMQP_URL`.
pub const AMQP_URL_ENV: &str = "OVERMIND_RABBITMQ_URL";

/// Resolve the broker URL: env override if set and non-empty, otherwise
/// the hard-coded default.
pub fn resolve_amqp_url(env_value: Option<&str>) -> String {
    match env_value {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => DEFAULT_AMQP_URL.to_string(),
    }
}

/// Per-worker job queue name. The default exchange routes by queue
/// name, so this string is both the queue name and the routing key.
pub fn worker_queue_name(worker_id: &str) -> String {
    format!("test.jobs.{worker_id}")
}

/// Per-submit reply queue name. Master declares this exclusive +
/// auto-delete before publishing; worker reads it from `reply-to`.
pub fn reply_queue_name(job_id: &str) -> String {
    format!("test.results.{job_id}")
}

/// Wrap a `lapin::Connection` so callers can open channels without
/// importing lapin.
pub struct AmqpClient {
    conn: Connection,
}

impl AmqpClient {
    pub async fn connect(url: &str) -> Result<Self> {
        let props = ConnectionProperties::default()
            .with_executor(tokio_executor_trait::Tokio::current())
            .with_reactor(tokio_reactor_trait::Tokio);
        let conn = Connection::connect(url, props)
            .await
            .with_context(|| format!("connecting to AMQP broker at {url}"))?;
        Ok(Self { conn })
    }

    /// Open a channel with publisher confirms enabled. Confirms are
    /// required for the `mandatory=true` unroutable-detection flow used
    /// by `submit-test-job` (spec §3 D3). Worker callers also benefit
    /// from confirms on their reply publishes — it's safe everywhere.
    pub async fn open_channel(&self) -> Result<Channel> {
        let channel = self
            .conn
            .create_channel()
            .await
            .context("opening AMQP channel")?;
        channel
            .confirm_select(ConfirmSelectOptions::default())
            .await
            .context("enabling publisher confirms")?;
        Ok(channel)
    }
}

/// Declare a per-worker job queue (durable, non-exclusive, non-auto-delete).
/// Idempotent — declaring an existing queue with matching properties is a no-op.
pub async fn declare_worker_queue(channel: &Channel, worker_id: &str) -> Result<()> {
    let name = worker_queue_name(worker_id);
    channel
        .queue_declare(
            &name,
            QueueDeclareOptions {
                durable: true,
                exclusive: false,
                auto_delete: false,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("declaring worker queue {name}"))?;
    Ok(())
}

/// Declare a per-submit reply queue (exclusive, auto-delete, non-durable).
/// Master calls this just before publishing a job.
pub async fn declare_reply_queue(channel: &Channel, job_id: &str) -> Result<String> {
    let name = reply_queue_name(job_id);
    channel
        .queue_declare(
            &name,
            QueueDeclareOptions {
                durable: false,
                exclusive: true,
                auto_delete: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("declaring reply queue {name}"))?;
    Ok(name)
}

/// Start consuming from a queue with `prefetch=1`. Caller drives the
/// returned `Consumer` stream.
pub async fn consume(channel: &Channel, queue: &str, tag: &str) -> Result<Consumer> {
    channel
        .basic_qos(1, BasicQosOptions::default())
        .await
        .context("setting prefetch=1")?;
    channel
        .basic_consume(
            queue,
            tag,
            BasicConsumeOptions::default(),
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("starting consumer on {queue}"))
}

/// Publish a job payload with `mandatory=true` and the per-message
/// AMQP properties from spec §5.1. The default exchange routes by
/// routing-key == queue-name.
#[allow(clippy::too_many_arguments)]
pub async fn publish_job_mandatory(
    channel: &Channel,
    worker_id: &str,
    payload: &[u8],
    correlation_id: &str,
    reply_to: &str,
    expiration_ms: u64,
    timestamp_secs: u64,
) -> Result<()> {
    let routing_key = worker_queue_name(worker_id);
    let props = BasicProperties::default()
        .with_content_type("application/json".into())
        .with_content_encoding("utf-8".into())
        .with_correlation_id(correlation_id.into())
        .with_reply_to(reply_to.into())
        .with_expiration(expiration_ms.to_string().into())
        .with_delivery_mode(2) // persistent
        .with_timestamp(timestamp_secs);
    channel
        .basic_publish(
            "", // default exchange
            &routing_key,
            BasicPublishOptions {
                mandatory: true,
                immediate: false,
            },
            payload,
            props,
        )
        .await
        .with_context(|| format!("publishing job to {routing_key}"))?
        .await
        .with_context(|| format!("confirming publish of job to {routing_key}"))?;
    Ok(())
}

/// Publish a reply payload (worker → master) on the default exchange
/// with `routing_key = reply_to`. Transient delivery.
pub async fn publish_reply(
    channel: &Channel,
    reply_to: &str,
    payload: &[u8],
    correlation_id: &str,
) -> Result<()> {
    let props = BasicProperties::default()
        .with_content_type("application/json".into())
        .with_correlation_id(correlation_id.into())
        .with_delivery_mode(1); // transient
    channel
        .basic_publish(
            "",
            reply_to,
            BasicPublishOptions::default(),
            payload,
            props,
        )
        .await
        .with_context(|| format!("publishing reply to {reply_to}"))?
        .await
        .with_context(|| format!("confirming reply publish to {reply_to}"))?;
    Ok(())
}

/// Drain the channel's pending publisher confirms. Returns `true` iff
/// at least one prior `mandatory=true` publish on this channel was
/// returned by the broker as unroutable.
///
/// `wait_for_confirms` returns once every in-flight confirm has been
/// received. The exact element type of the returned `Vec` is a lapin
/// internal (`BasicReturnMessage`); we only need the emptiness check
/// for Slice 2 control flow, so we collapse it here.
pub async fn channel_has_unroutable_returns(channel: &Channel) -> Result<bool> {
    let returned = channel
        .wait_for_confirms()
        .await
        .context("waiting for publisher confirms")?;
    Ok(!returned.is_empty())
}

// `ExchangeKind` is re-exported only because future slices may declare
// exchanges. Slice 2 uses the default exchange exclusively.
#[allow(dead_code)]
pub use lapin::ExchangeKind as ReExportedExchangeKind;
