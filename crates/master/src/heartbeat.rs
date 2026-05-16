//! Slice 7: master-side heartbeat reaper task.
//!
//! The reaper ticks every `reaper_interval_seconds` and flips the
//! `stale` flag based on `last_seen_at` vs the threshold. Heartbeat
//! *ingestion* transport moved behind the AMQP seam in Issue #29
//! (`job_transport::HeartbeatIngestChannel`); the reaper stays here
//! because it is pure state-DB logic, not AMQP transport.
//!
//! Exits cleanly when `shutdown_rx` flips.

use crate::state::StateStore;
use tokio::sync::watch;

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
