//! Slice 7: master-side heartbeat ingestor + reaper tasks.
//!
//! The ingestor consumes `master.heartbeats`, parses the routing key
//! to extract the worker id, and upserts the payload into the state
//! DB. The reaper ticks every `reaper_interval_seconds` and flips the
//! `stale` flag based on `last_seen_at` vs the threshold.
//!
//! Both tasks share the same `shutdown_rx` watch channel and exit
//! cleanly when it flips.

use crate::amqp::{
    declare_master_heartbeat_queue, declare_state_exchange, HEARTBEAT_QUEUE,
};
use crate::protocol::Heartbeat;
use crate::state::StateStore;
use anyhow::Result;
use futures_util::StreamExt;
use lapin::options::{BasicAckOptions, BasicConsumeOptions};
use tokio::sync::watch;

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

/// Master-side ingestor task. Declares the exchange + queue + binding
/// idempotently (workers may race the master at startup; whoever wins
/// the first declare locks the topology), then consumes until
/// shutdown.
///
/// Errors on a single delivery are logged and swallowed — the task
/// never crashes on payload corruption, only on broker-level fatal
/// errors (consumer stream returning None).
pub async fn run_ingestor(
    channel: lapin::Channel,
    store: StateStore,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    declare_state_exchange(&channel).await?;
    declare_master_heartbeat_queue(&channel).await?;
    let mut consumer = channel
        .basic_consume(
            HEARTBEAT_QUEUE,
            "overmind-master-heartbeat",
            BasicConsumeOptions::default(),
            Default::default(),
        )
        .await?;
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
            maybe = consumer.next() => {
                match maybe {
                    Some(Ok(delivery)) => {
                        handle_one_delivery(&store, &delivery).await;
                        let _ = delivery.ack(BasicAckOptions::default()).await;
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

/// Pure-ish per-delivery handler. Separated so it could be unit-tested
/// against a fake delivery in a future slice; for now it's only
/// exercised by the e2e harness because Delivery's lapin internals are
/// not constructable from outside the crate.
async fn handle_one_delivery(store: &StateStore, delivery: &lapin::message::Delivery) {
    let hb: Heartbeat = match serde_json::from_slice(&delivery.data) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("malformed heartbeat payload dropped: {e}");
            return;
        }
    };
    let worker_id = match parse_worker_id_from_routing_key(delivery.routing_key.as_str()) {
        Some(id) => id,
        None => {
            tracing::warn!(
                "heartbeat with unparseable routing key {:?} — dropping",
                delivery.routing_key.as_str()
            );
            return;
        }
    };
    let payload_str = String::from_utf8_lossy(&delivery.data).into_owned();
    if let Err(e) = store.upsert_worker(&worker_id, &payload_str, &hb.ts).await {
        tracing::error!("upserting heartbeat for {worker_id}: {e:#}");
    }
}

/// Master-side reaper task. Every `interval` ticks, runs
/// `store.mark_stale(stale_threshold_secs)`. Errors are logged at
/// WARN and the loop continues — a broken DB does not stop the reaper.
pub async fn run_reaper(
    store: StateStore,
    interval: std::time::Duration,
    stale_threshold_secs: u64,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tracing::info!(
        "heartbeat reaper: interval={:?}, threshold={}s",
        interval,
        stale_threshold_secs
    );
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_ok() && *shutdown_rx.borrow() {
                    tracing::info!("heartbeat reaper: shutdown signal");
                    return;
                }
            }
            _ = ticker.tick() => {
                if let Err(e) = store.mark_stale(stale_threshold_secs).await {
                    tracing::warn!("reaper UPDATE failed: {e:#}");
                }
            }
        }
    }
}
