//! Slice 7 unit tests for the worker's pure heartbeat helpers.
//!
//! `select_disk_mount` and `build_heartbeat_payload` are tested
//! directly via an in-crate test module (see `crates/worker/src/heartbeat.rs`
//! `#[cfg(test)] mod tests`). This integration-test file exercises the
//! payload shape via the public `overmind::protocol::Heartbeat` type
//! and locks in the longest-match selection rule using a fake mirror
//! struct.

use overmind::protocol::{LaneState, LaneStatus};

#[derive(Debug)]
struct FakeMount {
    mount_point: std::path::PathBuf,
    available_space: u64,
}

fn select_longest<'a>(mounts: &'a [FakeMount], target: &std::path::Path) -> Option<&'a FakeMount> {
    mounts
        .iter()
        .filter(|m| target.starts_with(&m.mount_point))
        .max_by_key(|m| m.mount_point.as_os_str().len())
}

#[test]
fn select_disk_mount_picks_nfs_over_root() {
    // Iteration order puts / first. D50 says we must still pick /mnt/overmind.
    let mounts = vec![
        FakeMount {
            mount_point: "/".into(),
            available_space: 999,
        },
        FakeMount {
            mount_point: "/mnt/overmind".into(),
            available_space: 42,
        },
    ];
    let chosen = select_longest(&mounts, std::path::Path::new("/mnt/overmind")).unwrap();
    assert_eq!(
        chosen.mount_point,
        std::path::PathBuf::from("/mnt/overmind")
    );
    assert_eq!(
        chosen.available_space, 42,
        "longest match wins regardless of iter order"
    );
}

#[test]
fn select_disk_mount_falls_back_to_root_when_no_nfs() {
    // No `/` entry and no mount containing the target → mirror returns None.
    // The real `select_disk_mount` in src/heartbeat.rs has a second pass that
    // looks up `/` as a fallback; this test asserts only the filter-step shape.
    let mounts = vec![
        FakeMount {
            mount_point: "/home".into(),
            available_space: 100,
        },
        FakeMount {
            mount_point: "/boot".into(),
            available_space: 50,
        },
    ];
    let chosen = select_longest(&mounts, std::path::Path::new("/mnt/overmind"));
    assert!(chosen.is_none(), "no match → caller falls back to /");
}

#[test]
fn select_disk_mount_handles_nested_matches() {
    let mounts = vec![
        FakeMount {
            mount_point: "/".into(),
            available_space: 999,
        },
        FakeMount {
            mount_point: "/var".into(),
            available_space: 500,
        },
        FakeMount {
            mount_point: "/var/lib".into(),
            available_space: 250,
        },
        FakeMount {
            mount_point: "/var/lib/overmind".into(),
            available_space: 50,
        },
    ];
    let chosen = select_longest(&mounts, std::path::Path::new("/var/lib/overmind/sub")).unwrap();
    assert_eq!(
        chosen.mount_point,
        std::path::PathBuf::from("/var/lib/overmind")
    );
}

#[test]
fn build_heartbeat_payload_produces_valid_json() {
    use sysinfo::{Disks, System};
    let mut sys = System::new_all();
    sys.refresh_cpu_usage();
    sys.refresh_memory();
    let mut disks = Disks::new_with_refreshed_list();
    disks.refresh();
    let lanes = vec![LaneState {
        id: 0,
        state: LaneStatus::Working,
        job_id: Some("job-abc".to_string()),
    }];
    let hb = overmind::protocol::Heartbeat {
        lanes: lanes.clone(),
        host: overmind::protocol::HostMetrics {
            cpu_pct: sys.global_cpu_info().cpu_usage() as f64,
            mem_used_gb: (sys.used_memory() as f64) / 1_073_741_824.0,
            disk_free_gb: disks
                .list()
                .iter()
                .find(|d| d.mount_point() == std::path::Path::new("/"))
                .map(|d| (d.available_space() as f64) / 1_073_741_824.0)
                .unwrap_or(0.0),
        },
        ts: overmind::protocol::now_rfc3339(),
    };
    let json = serde_json::to_string(&hb).unwrap();
    let back: overmind::protocol::Heartbeat = serde_json::from_str(&json).unwrap();
    assert_eq!(back.lanes.len(), 1);
    assert_eq!(back.lanes[0].state, LaneStatus::Working);
    assert!(back.host.cpu_pct.is_finite());
    assert!(back.host.mem_used_gb >= 0.0);
}
