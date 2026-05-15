//! Thin lapin wrapper. The goal is to keep `lapin::*` types out of the
//! submit and worker-runtime modules — if we swap AMQP libraries in a
//! future slice, the change lives here only.

use anyhow::{Context, Result};
use lapin::{
    options::{BasicPublishOptions, ConfirmSelectOptions, QueueDeclareOptions},
    types::FieldTable,
    BasicProperties, Channel, Connection, ConnectionProperties,
};

/// Default broker URL for the worker daemon when neither `--master-amqp`
/// nor the env override is set. The master no longer consults this —
/// since Slice 3 it reads `master.rabbitmq_url` from the config.
pub const DEFAULT_AMQP_URL: &str = "amqp://localhost:5672";
/// Worker-side env override for `--master-amqp`. The master path
/// deliberately does not honor this (Slice 3 §10): config is the single
/// source of truth on the master side. The worker reads this env var
/// from its systemd `EnvironmentFile=/etc/overmind/worker.env` (Issue
/// #14) — a root-only file the master writes during `bootstrap-worker`.
/// The same env var name also works for manual / CI invocations.
pub const MASTER_AMQP_ENV: &str = "OVERMIND_MASTER_AMQP";

/// Worker-side broker-URL resolution helper: env override if set and
/// non-empty, otherwise the hard-coded default. Not used on the master
/// path.
pub fn resolve_amqp_url(env_value: Option<&str>) -> String {
    match env_value {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => DEFAULT_AMQP_URL.to_string(),
    }
}

/// Redact the userinfo component of an AMQP URL for log output.
///
/// Returns the input unchanged when no userinfo is present. Returns
/// `<redacted>` for inputs containing `\n`, `\r`, or `\0` (defensive —
/// those should never appear in a validated URL).
///
/// Hand-rolled (no `url` crate) because the only call site is the
/// worker's startup log line.
pub fn redact_userinfo(url: &str) -> String {
    if url.contains('\n') || url.contains('\r') || url.contains('\0') {
        return "<redacted>".to_string();
    }
    let scheme_sep = match url.find("://") {
        Some(i) => i + 3,
        None => return url.to_string(),
    };
    let after_scheme = &url[scheme_sep..];
    // Bound the userinfo search to the authority. Per RFC 3986 §3.2 the
    // authority is terminated by the first `/`, `?`, or `#`.
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let at_in_authority = match authority.find('@') {
        Some(i) => i,
        None => return url.to_string(),
    };
    let mut out = String::with_capacity(url.len());
    out.push_str(&url[..scheme_sep]);
    out.push_str("***");
    out.push_str(&after_scheme[at_in_authority..]);
    out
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
        // The connect-failure context is the single AMQP-side site that
        // sees the raw URL (other lapin errors carry only host:port).
        // Redact userinfo before it enters the anyhow chain — otherwise
        // a failed `submit-test-job` or `bootstrap-worker` readiness
        // probe leaks credentials through tracing::error!("{e:#}") at
        // its caller. Same credential-leak class Issue #14 closed.
        let conn = Connection::connect(url, props)
            .await
            .with_context(|| format!("connecting to AMQP broker at {}", redact_userinfo(url)))?;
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

    /// Open a channel **without** publisher confirms. For consume-only
    /// channels (ingestor) or fire-and-forget publish paths (worker
    /// heartbeat), confirms add an extra RPC at setup + per-publish
    /// state tracking that the caller never reads — spec §3 D15 calls
    /// this out explicitly for the heartbeat path. Matches the
    /// `passive_consumer_count` precedent at line ~153.
    pub async fn open_channel_no_confirms(&self) -> Result<Channel> {
        let channel = self
            .conn
            .create_channel()
            .await
            .context("opening AMQP channel (no confirms)")?;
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

/// Probe the per-worker queue for its current consumer count. Opens a
/// one-shot connection + channel + passive declare. Returns the
/// `consumer_count` on success.
///
/// Treats every error (connect refused, channel error, NOT_FOUND on
/// a never-declared queue, broker rejection) the same: bubbles up an
/// `anyhow::Error`. The caller (`bootstrap::wait_for_consumer`)
/// retries on a fresh connection until its deadline.
///
/// One connection per call is deliberate: a channel-level NOT_FOUND on
/// `passive=true` closes the channel, and reusing the connection adds
/// state-tracking complexity we don't need at < 30 attempts per minute.
pub async fn passive_consumer_count(url: &str, worker_id: &str) -> Result<u32> {
    let client = AmqpClient::connect(url).await?;
    // Bypass `open_channel()`: it enables publisher confirms (an extra
    // RPC plus tracking state for confirms that will never arrive on
    // a probe-only channel). Same module, so accessing the private
    // `conn` field is legal — keeps the "lapin types stay in amqp.rs"
    // boundary intact while saving a round-trip per probe attempt.
    let channel = client
        .conn
        .create_channel()
        .await
        .context("opening AMQP channel for passive probe")?;
    let name = worker_queue_name(worker_id);
    let queue = channel
        .queue_declare(
            &name,
            QueueDeclareOptions {
                passive: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("passive declare {name}"))?;
    Ok(queue.consumer_count())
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
        .basic_publish("", reply_to, BasicPublishOptions::default(), payload, props)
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

// ===== Slice 7: heartbeat exchange / queue / publish =====

/// Topic exchange that carries worker → master heartbeat payloads.
/// Routing key on each message is `worker.{id}.state`.
pub const HEARTBEAT_EXCHANGE: &str = "overmind.state";

/// Master-side queue bound to `worker.*.state` on `HEARTBEAT_EXCHANGE`.
pub const HEARTBEAT_QUEUE: &str = "master.heartbeats";

/// Per-message TTL on `HEARTBEAT_QUEUE`. 3× the default 10 s heartbeat
/// so a transient (~20 s) master outage drops ≤3 messages per worker
/// on resume instead of pinning broker disk.
pub const HEARTBEAT_QUEUE_TTL_MS: u32 = 30_000;

/// Cap on queue length (default `x-overflow=drop-head` — prefer fresh
/// state over stale).
pub const HEARTBEAT_QUEUE_MAX_LEN: u32 = 1000;

/// Idempotent. Declares the topic exchange. Safe to call from both
/// master and worker on every startup.
pub async fn declare_state_exchange(channel: &Channel) -> Result<()> {
    use lapin::options::ExchangeDeclareOptions;
    channel
        .exchange_declare(
            HEARTBEAT_EXCHANGE,
            lapin::ExchangeKind::Topic,
            ExchangeDeclareOptions {
                durable: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .with_context(|| format!("declaring exchange {HEARTBEAT_EXCHANGE}"))?;
    Ok(())
}

/// Master-only: declare the heartbeat queue with TTL + max-length, then
/// bind it to `worker.*.state` on `HEARTBEAT_EXCHANGE`.
pub async fn declare_master_heartbeat_queue(channel: &Channel) -> Result<()> {
    use lapin::options::{QueueBindOptions, QueueDeclareOptions};
    use lapin::types::AMQPValue;
    let mut args = FieldTable::default();
    args.insert(
        "x-message-ttl".into(),
        AMQPValue::LongUInt(HEARTBEAT_QUEUE_TTL_MS),
    );
    args.insert(
        "x-max-length".into(),
        AMQPValue::LongUInt(HEARTBEAT_QUEUE_MAX_LEN),
    );
    channel
        .queue_declare(
            HEARTBEAT_QUEUE,
            QueueDeclareOptions {
                durable: true,
                ..Default::default()
            },
            args,
        )
        .await
        .with_context(|| format!("declaring queue {HEARTBEAT_QUEUE}"))?;
    channel
        .queue_bind(
            HEARTBEAT_QUEUE,
            HEARTBEAT_EXCHANGE,
            "worker.*.state",
            QueueBindOptions::default(),
            FieldTable::default(),
        )
        .await
        .with_context(|| {
            format!("binding {HEARTBEAT_QUEUE} to {HEARTBEAT_EXCHANGE} as worker.*.state")
        })?;
    Ok(())
}

/// Worker-side publish helper. Transient delivery (delivery_mode=1),
/// no publisher confirms — heartbeats are best-effort.
pub async fn publish_heartbeat(channel: &Channel, worker_id: &str, payload: &[u8]) -> Result<()> {
    let routing_key = format!("worker.{worker_id}.state");
    let props = BasicProperties::default()
        .with_content_type("application/json".into())
        .with_delivery_mode(1);
    channel
        .basic_publish(
            HEARTBEAT_EXCHANGE,
            &routing_key,
            BasicPublishOptions::default(),
            payload,
            props,
        )
        .await
        .with_context(|| format!("publishing heartbeat to {routing_key}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_userinfo_strips_password_from_credential_url() {
        assert_eq!(
            redact_userinfo("amqp://user:pass@host:5672/vhost"),
            "amqp://***@host:5672/vhost"
        );
    }

    #[test]
    fn redact_userinfo_handles_amqps_scheme() {
        assert_eq!(redact_userinfo("amqps://u:p@h:5671"), "amqps://***@h:5671");
    }

    #[test]
    fn redact_userinfo_passes_through_credentialless_url() {
        assert_eq!(
            redact_userinfo("amqp://localhost:5672"),
            "amqp://localhost:5672"
        );
    }

    #[test]
    fn redact_userinfo_passes_through_credentialless_url_with_path() {
        assert_eq!(
            redact_userinfo("amqp://localhost:5672/"),
            "amqp://localhost:5672/"
        );
    }

    #[test]
    fn redact_userinfo_passes_through_non_url_input() {
        assert_eq!(redact_userinfo("not-a-url"), "not-a-url");
    }

    #[test]
    fn redact_userinfo_only_redacts_userinfo_at_authority() {
        // The `@` after the first `/` is part of the path, not userinfo.
        assert_eq!(redact_userinfo("amqp://u:p@a/b@c"), "amqp://***@a/b@c");
    }

    #[test]
    fn redact_userinfo_treats_query_string_as_outside_authority() {
        // Per RFC 3986 §3.2 the authority ends at `?`. An `@` inside the
        // query string is not userinfo and must not trigger redaction.
        assert_eq!(
            redact_userinfo("amqp://host?user@domain"),
            "amqp://host?user@domain"
        );
        // A genuine userinfo + a credential-free query string still
        // redacts only the userinfo.
        assert_eq!(
            redact_userinfo("amqp://u:p@host?heartbeat=30"),
            "amqp://***@host?heartbeat=30"
        );
    }

    #[test]
    fn redact_userinfo_treats_fragment_as_outside_authority() {
        // Per RFC 3986 §3.2 the authority also ends at `#`. An `@` inside
        // the fragment is not userinfo.
        assert_eq!(
            redact_userinfo("amqp://host#user@frag"),
            "amqp://host#user@frag"
        );
        assert_eq!(
            redact_userinfo("amqp://u:p@host#frag"),
            "amqp://***@host#frag"
        );
    }

    #[test]
    fn redact_userinfo_returns_redacted_for_input_with_newline() {
        assert_eq!(redact_userinfo("amqp://u:p@h\n"), "<redacted>");
    }

    #[test]
    fn redact_userinfo_returns_redacted_for_input_with_carriage_return() {
        assert_eq!(redact_userinfo("amqp://u:p@h\r"), "<redacted>");
    }

    #[test]
    fn redact_userinfo_returns_redacted_for_input_with_null() {
        assert_eq!(redact_userinfo("amqp://u:p@h\0"), "<redacted>");
    }

    #[test]
    fn heartbeat_constants_are_stable() {
        // Locks the wire-contract values — operators read these names
        // in `slice7_e2e.sh` and any future ops doc. A typo'd rename
        // here would silently break worker→master routing.
        assert_eq!(HEARTBEAT_EXCHANGE, "overmind.state");
        assert_eq!(HEARTBEAT_QUEUE, "master.heartbeats");
        assert_eq!(HEARTBEAT_QUEUE_TTL_MS, 30_000);
        assert_eq!(HEARTBEAT_QUEUE_MAX_LEN, 1000);
    }
}
