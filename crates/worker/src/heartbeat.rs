//! Slice 7: worker-side heartbeat publisher.
//!
//! `build_heartbeat_payload` and `select_disk_mount` are pure and
//! covered by `crates/worker/tests/heartbeat_publisher.rs`. The lapin
//! glue in `HeartbeatTask::run` is exercised end-to-end by
//! `scripts/test/slice7_e2e.sh`.

use anyhow::Result;
use overmind::amqp::{declare_state_exchange, publish_heartbeat, AmqpClient};
use overmind::protocol::{Heartbeat, HostMetrics, LaneState, LaneStatus};
use std::path::{Path, PathBuf};
use std::time::Duration;
use sysinfo::{Disks, System};
use tokio::sync::watch;

/// Worker-side NFS mount point. Matches `NFS_MARKER_HOST_PATH`'s
/// parent in `crates/worker/src/runtime.rs`. Hard-coded — no env
/// override in Slice 7 (spec D27).
pub const NFS_MOUNT: &str = "/mnt/overmind";

/// Slice 7 D50: pick the deepest mount that contains `target`. Falls
/// back to the `/` mount if nothing matches. Returns the
/// `available_space` value in **bytes**, or `None` if no mount
/// matches and there's no `/` entry either.
pub fn select_disk_mount(disks: &Disks, target: &Path) -> Option<u64> {
    let best = disks
        .list()
        .iter()
        .filter(|d| target.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len());
    if let Some(d) = best {
        return Some(d.available_space());
    }
    disks
        .list()
        .iter()
        .find(|d| d.mount_point() == Path::new("/"))
        .map(|d| d.available_space())
}

/// Pure heartbeat-payload assembler. Takes already-refreshed `sys` +
/// `disks` so tests can inject fixtures.
pub fn build_heartbeat_payload(
    lanes: &[LaneState],
    sys: &System,
    disks: &Disks,
    disk_target: &Path,
) -> Heartbeat {
    let cpu_pct = sys.global_cpu_info().cpu_usage() as f64;
    let mem_used_gb = (sys.used_memory() as f64) / 1_073_741_824.0;
    let disk_free_bytes = select_disk_mount(disks, disk_target).unwrap_or(0);
    let disk_free_gb = (disk_free_bytes as f64) / 1_073_741_824.0;
    Heartbeat {
        lanes: lanes.to_vec(),
        host: HostMetrics {
            cpu_pct,
            mem_used_gb,
            disk_free_gb,
        },
        ts: overmind::protocol::now_rfc3339(),
    }
}

/// AMQP-backed heartbeat publisher. Spawns a tokio task that ticks on
/// `interval` and publishes the latest `lanes` snapshot. On
/// shutdown, publishes one terminal heartbeat with all lanes forced
/// to `Idle` (best-effort) and exits within ~1 s.
pub struct HeartbeatTask {
    worker_id: String,
    channel: lapin::Channel,
    interval: Duration,
    lanes_rx: watch::Receiver<Vec<LaneState>>,
    shutdown_rx: watch::Receiver<bool>,
    disk_target: PathBuf,
}

impl HeartbeatTask {
    pub async fn new(
        worker_id: &str,
        client: &AmqpClient,
        interval: Duration,
        lanes_rx: watch::Receiver<Vec<LaneState>>,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<Self> {
        let channel = client.open_channel_no_confirms().await?;
        declare_state_exchange(&channel).await?;
        Ok(Self {
            worker_id: worker_id.to_string(),
            channel,
            interval,
            lanes_rx,
            shutdown_rx,
            disk_target: PathBuf::from(NFS_MOUNT),
        })
    }

    pub async fn run(mut self) {
        let mut sys = System::new_all();
        let mut disks = Disks::new_with_refreshed_list();
        let mut consecutive_failures: u32 = 0;
        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                changed = self.shutdown_rx.changed() => {
                    match changed {
                        Ok(()) if *self.shutdown_rx.borrow() => {
                            // Terminal heartbeat: force all lanes idle. Best-effort.
                            let idle_lanes: Vec<LaneState> = self
                                .lanes_rx
                                .borrow()
                                .iter()
                                .map(|l| LaneState { id: l.id, state: LaneStatus::Idle, job_id: None })
                                .collect();
                            sys.refresh_cpu_usage();
                            sys.refresh_memory();
                            disks.refresh();
                            let hb = build_heartbeat_payload(&idle_lanes, &sys, &disks, &self.disk_target);
                            if let Ok(bytes) = serde_json::to_vec(&hb) {
                                let _ = publish_heartbeat(&self.channel, &self.worker_id, &bytes).await;
                            }
                            return;
                        }
                        Ok(()) => {
                            // Spurious false flip; keep looping.
                        }
                        Err(_) => {
                            // Sender dropped — no more shutdown signals can arrive.
                            // Exit cleanly so we don't hot-spin on the changed() arm.
                            tracing::info!("heartbeat task: shutdown_tx dropped, exiting");
                            return;
                        }
                    }
                }
                _ = ticker.tick() => {
                    sys.refresh_cpu_usage();
                    sys.refresh_memory();
                    disks.refresh();
                    let lanes_snapshot: Vec<LaneState> = self.lanes_rx.borrow().clone();
                    let hb = build_heartbeat_payload(&lanes_snapshot, &sys, &disks, &self.disk_target);
                    let payload = match serde_json::to_vec(&hb) {
                        Ok(p) => p,
                        Err(e) => {
                            tracing::warn!("serializing heartbeat: {e}");
                            continue;
                        }
                    };
                    match publish_heartbeat(&self.channel, &self.worker_id, &payload).await {
                        Ok(()) => { consecutive_failures = 0; }
                        Err(e) => {
                            consecutive_failures = consecutive_failures.saturating_add(1);
                            if consecutive_failures < 6 {
                                tracing::warn!(
                                    "heartbeat publish failed ({consecutive_failures}/6): {e:#}"
                                );
                            } else if consecutive_failures == 6 {
                                tracing::error!(
                                    "heartbeat publish failing repeatedly; will retry silently: {e:#}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sysinfo::{Disks, System};

    #[test]
    fn select_disk_mount_returns_some_for_root() {
        let disks = Disks::new_with_refreshed_list();
        let v = select_disk_mount(&disks, std::path::Path::new("/"));
        assert!(v.is_some(), "every Linux host has a / mount");
    }

    #[test]
    fn build_heartbeat_payload_passes_through_lanes_and_ts() {
        let mut sys = System::new_all();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let mut disks = Disks::new_with_refreshed_list();
        disks.refresh();
        let lanes = vec![LaneState {
            id: 7,
            state: LaneStatus::Setup,
            job_id: Some("xyz".to_string()),
        }];
        let hb = build_heartbeat_payload(&lanes, &sys, &disks, std::path::Path::new("/"));
        assert_eq!(hb.lanes.len(), 1);
        assert_eq!(hb.lanes[0].id, 7);
        assert_eq!(hb.lanes[0].state, LaneStatus::Setup);
        assert_eq!(hb.lanes[0].job_id.as_deref(), Some("xyz"));
        assert!(!hb.ts.is_empty(), "ts populated by now_rfc3339");
    }
}
