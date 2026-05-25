//! Phase 2d (#99) integration test wiring the resource-isolation
//! classifier through a synthetic outcome. Does NOT spawn Docker —
//! the contract is asserted purely on the public lane_resource_isolation
//! API and the `LaneContainerOutcome` shape.

use overmind::lane_resource_isolation::{
    build_host_config, classify_resource_limit_failure, ClassifierState, LaneResourceLimits,
    LimitKind, RESOURCE_LIMIT_FAILURE_KIND,
};

#[test]
fn build_host_config_default_limits_carries_prd_baseline() {
    let h = build_host_config(Some(&LaneResourceLimits::default()));
    // Hardened path: auto_remove UNSET (lane runtime owns explicit
    // removal so it can inspect OOMKilled first).
    assert!(h.auto_remove.is_none());
    assert_eq!(h.cpu_quota, Some(200_000));
    assert_eq!(h.cpu_period, Some(100_000));
    assert_eq!(h.memory, Some(4 * 1024 * 1024 * 1024_i64));
    assert_eq!(h.pids_limit, Some(1024));
    let tmpfs = h.tmpfs.expect("tmpfs present");
    assert_eq!(
        tmpfs.get("/tmp"),
        Some(&format!("size={}", 512 * 1024 * 1024_u64))
    );
}

#[test]
fn build_host_config_none_is_byte_identical_pre_99() {
    let h = build_host_config(None);
    assert_eq!(h.auto_remove, Some(true));
    assert!(h.cpu_quota.is_none());
    assert!(h.memory.is_none());
    assert!(h.pids_limit.is_none());
    assert!(h.tmpfs.is_none());
}

#[test]
fn classifier_picks_memory_then_pids_then_tmpfs() {
    let limits = LaneResourceLimits::default();
    let oom = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: true,
            error: String::new(),
        },
        137,
        &limits,
        "c-oom",
    )
    .expect("memory evidence");
    assert_eq!(oom.limit_kind, LimitKind::Memory);
    assert_eq!(oom.kind, RESOURCE_LIMIT_FAILURE_KIND);

    let pids = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: false,
            error: "OCI runtime: pids limit reached".to_string(),
        },
        1,
        &limits,
        "c-pids",
    )
    .expect("pids evidence");
    assert_eq!(pids.limit_kind, LimitKind::Pids);

    let tmpfs = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: false,
            error: "write: ENOSPC on tmpfs".to_string(),
        },
        1,
        &limits,
        "c-tmpfs",
    )
    .expect("tmpfs evidence");
    assert_eq!(tmpfs.limit_kind, LimitKind::Tmpfs);
    assert!(tmpfs.configured.contains("tmpfs_size_bytes=536870912"));
}

#[test]
fn classifier_returns_none_on_clean_exit() {
    let limits = LaneResourceLimits::default();
    assert!(classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: false,
            error: String::new()
        },
        0,
        &limits,
        "ok"
    )
    .is_none());
}
