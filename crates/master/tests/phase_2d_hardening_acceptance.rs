//! Phase 2d / Slice 5.6 (#104) acceptance smoke.
//!
//! Composes the four Phase-2d implementation slices end-to-end via
//! their public seams; no production state is mutated. Six AC tests
//! + one composite "pressure-then-allow" scenario.

use overmind::disk_build_cache_cleanup::fake::{FakeDocker, FakeFilesystem};
use overmind::disk_build_cache_cleanup::{
    apply_cleanup, plan_cleanup, CleanupCategory, CleanupContext, CleanupMode, CleanupPolicy,
    DockerArtifact, EntryMetadata,
};
use overmind::disk_pressure_guard::fake::FakeDiskFreeSpace;
use overmind::disk_pressure_guard::{evaluate, DiskPressurePolicy, DispatchDecision};
use overmind::lane_resource_isolation::{
    build_host_config, classify_resource_limit_failure, ClassifierState, LaneResourceLimits,
    LimitKind, RESOURCE_LIMIT_FAILURE_KIND,
};
use overmind::startup_measurement::fake::FakeStartupRunner;
use overmind::startup_measurement::{run_harness, StartupRunnerConfig, STARTUP_MEASUREMENT_KIND};
use std::path::PathBuf;

fn ctx(now: u64) -> CleanupContext {
    CleanupContext {
        now_unix_secs: now,
        in_flight_worktree_paths: vec![],
        worker_state_db_dir: PathBuf::from("/var/lib/overmind/state"),
        nfs_share_root: PathBuf::from("/mnt/overmind-nfs"),
        operator_protected_paths: vec![],
        worker_binary_path: PathBuf::from("/usr/local/bin/overmind-worker"),
    }
}

fn meta(bytes: u64, modified: u64, last_used: u64) -> EntryMetadata {
    EntryMetadata {
        bytes,
        modified_unix_secs: modified,
        last_used_unix_secs: last_used,
        is_dir: true,
    }
}

fn cleanup_policy() -> CleanupPolicy {
    CleanupPolicy {
        scratch_dirs_root: PathBuf::from("/work/scratch"),
        scratch_max_age_secs: 3600,
        cargo_target_dir: PathBuf::from("/work/target"),
        cargo_target_max_bytes: 5_000_000_000,
        docker_max_bytes: 2_000_000_000,
    }
}

#[test]
fn ac1_lane_resource_isolation_baseline_is_applied() {
    // Hardened path: PRD §2 defaults flow through build_host_config.
    let h = build_host_config(Some(&LaneResourceLimits::default()));
    assert_eq!(h.cpu_quota, Some(200_000));
    assert_eq!(h.cpu_period, Some(100_000));
    assert_eq!(h.memory, Some(4 * 1024 * 1024 * 1024_i64));
    assert_eq!(h.pids_limit, Some(1024));
    let tmpfs = h.tmpfs.expect("tmpfs present");
    assert_eq!(
        tmpfs.get("/tmp"),
        Some(&format!("size={}", 512 * 1024 * 1024_u64))
    );
    // OOMKilled state → LimitKind::Memory evidence.
    let limits = LaneResourceLimits::default();
    let ev = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: true,
            error: String::new(),
        },
        137,
        &limits,
        "container-x",
    )
    .expect("memory evidence");
    assert_eq!(ev.limit_kind, LimitKind::Memory);
    assert_eq!(ev.kind, RESOURCE_LIMIT_FAILURE_KIND);
    // Opt-out path is byte-identical pre-#99.
    let h_off = build_host_config(None);
    assert_eq!(h_off.auto_remove, Some(true));
    assert!(h_off.cpu_quota.is_none());
    assert!(h_off.tmpfs.is_none());
}

#[test]
fn ac2_cleanup_and_disk_pressure_guard_record_evidence() {
    let now = 1_000_000;
    let old = PathBuf::from("/work/scratch/old");
    let fs = FakeFilesystem::default()
        .with_listing(PathBuf::from("/work/scratch"), vec![old.clone()])
        .with_entry(old.clone(), meta(1_000_000, 100, 100));
    let dk = FakeDocker {
        dangling: vec![DockerArtifact {
            id: "old-img".into(),
            bytes: 500_000_000,
            last_used_unix_secs: 100,
            kind: CleanupCategory::DockerDangling,
        }],
        ..Default::default()
    };
    // Dry-run inspection.
    let dry = plan_cleanup(&cleanup_policy(), &ctx(now), &fs, &dk);
    assert_eq!(dry.mode, CleanupMode::DryRun);
    assert!(!dry.candidates.is_empty());
    // Guard scenario: free space rises after cleanup.
    let guard_policy = DiskPressurePolicy {
        threshold_bytes_free: 1_000,
        partition: PathBuf::from("/work"),
        allow_cleanup: true,
        cleanup_policy: Some(cleanup_policy()),
    };
    let disk = FakeDiskFreeSpace::sequence(PathBuf::from("/work"), vec![500, 2_000]);
    let ev = evaluate(&guard_policy, &ctx(now), &fs, &dk, &disk);
    assert_eq!(ev.dispatch_decision, DispatchDecision::Allow);
    let cleanup_outcome = ev.cleanup_outcome.expect("cleanup ran");
    assert!(cleanup_outcome.bytes_reclaimed > 0);
    assert!(!cleanup_outcome.deleted.is_empty());
}

#[test]
fn ac3_startup_measurement_harness_emits_expected_evidence() {
    let runner = FakeStartupRunner::new(
        vec![10_000, 12_000, 14_000, 16_000, 18_000],
        vec![3_000, 4_000, 5_000, 6_000, 7_000],
    );
    let config = StartupRunnerConfig {
        run_id: "smoke-1".into(),
        host: "worker-x".into(),
        image: "ubuntu:24.04".into(),
        command: "true".into(),
        sample_count: 5,
    };
    let run = run_harness(&config, &runner);
    assert_eq!(run.kind, STARTUP_MEASUREMENT_KIND);
    assert_eq!(run.cold_ms.len(), 5);
    assert_eq!(run.warm_ms.len(), 5);
    assert_eq!(run.sample_count, 5);
    // delta_p50 = cold_p50 (14000) - warm_p50 (5000) = 9000
    assert_eq!(run.summary.delta_p50_ms, 9_000);
    // JSON round-trip.
    let s = serde_json::to_string(&run).expect("serialize");
    let back: overmind::startup_measurement::StartupMeasurementRun =
        serde_json::from_str(&s).expect("deserialize");
    assert_eq!(back, run);
}

#[test]
fn ac4_modules_remain_opt_in_no_dispatch_side_effects() {
    // build_host_config + classifier are pure: invoking them yields
    // the same value for the same inputs and never panics.
    let h1 = build_host_config(Some(&LaneResourceLimits::default()));
    let h2 = build_host_config(Some(&LaneResourceLimits::default()));
    assert_eq!(h1.cpu_quota, h2.cpu_quota);
    let limits = LaneResourceLimits::default();
    let none = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: false,
            error: String::new(),
        },
        0,
        &limits,
        "c",
    );
    assert!(none.is_none(), "clean exit yields no evidence");
    // apply_cleanup on an empty fake fs is a no-op.
    let fs = FakeFilesystem::default();
    let dk = FakeDocker::default();
    let report = apply_cleanup(&cleanup_policy(), &ctx(0), &fs, &dk);
    assert!(report.candidates.is_empty());
    assert!(report.deleted.is_empty());
    assert_eq!(report.bytes_reclaimed, 0);
    // run_harness with empty samples returns the runner's
    // fallback zeros without panicking.
    let runner = FakeStartupRunner::new(vec![], vec![]);
    let cfg = StartupRunnerConfig {
        run_id: "x".into(),
        host: "h".into(),
        image: "i".into(),
        command: "c".into(),
        sample_count: 1,
    };
    let run = run_harness(&cfg, &runner);
    assert_eq!(run.cold_ms.len(), 1);
    assert_eq!(run.warm_ms.len(), 1);
}

#[test]
fn ac5_out_of_scope_reminders_are_documented() {
    let prd = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("PRD readable");
    let adr = std::fs::read_to_string("../../docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md")
        .expect("ADR readable");
    let brainstorming =
        std::fs::read_to_string("../../Brainstorming.md").expect("Brainstorming readable");
    for needle in ["macOS", "Prometheus", "dashboard", "Telegram", "warm pool"] {
        let hits = prd.contains(needle) || adr.contains(needle) || brainstorming.contains(needle);
        assert!(
            hits,
            "out-of-scope reminder {needle:?} must appear in PRD §8, ADR D7, or Brainstorming Phase 2d"
        );
    }
}

#[test]
fn ac6_composite_end_to_end_pressure_then_allow() {
    let now = 1_000_000;
    let old_scratch = PathBuf::from("/work/scratch/issue-30");
    let fs = FakeFilesystem::default()
        .with_listing(PathBuf::from("/work/scratch"), vec![old_scratch.clone()])
        .with_entry(old_scratch.clone(), meta(800_000_000, 100, 100));
    let dk = FakeDocker {
        dangling: vec![DockerArtifact {
            id: "ancient-img".into(),
            bytes: 1_200_000_000,
            last_used_unix_secs: 100,
            kind: CleanupCategory::DockerDangling,
        }],
        ..Default::default()
    };
    // (1) disk below threshold; (2) cleanup runs; (3) guard re-reads
    // free space and returns Allow.
    let guard_policy = DiskPressurePolicy {
        threshold_bytes_free: 5_000_000_000,
        partition: PathBuf::from("/work"),
        allow_cleanup: true,
        cleanup_policy: Some(cleanup_policy()),
    };
    let disk =
        FakeDiskFreeSpace::sequence(PathBuf::from("/work"), vec![3_000_000_000, 8_000_000_000]);
    let guard_ev = evaluate(&guard_policy, &ctx(now), &fs, &dk, &disk);
    assert_eq!(guard_ev.dispatch_decision, DispatchDecision::Allow);
    assert!(guard_ev.cleanup_outcome.is_some());

    // (4) Lane container is configured with PRD §2 limits.
    let host_config = build_host_config(Some(&LaneResourceLimits::default()));
    assert!(host_config.cpu_quota.is_some());
    assert!(host_config.memory.is_some());
    assert!(host_config.tmpfs.is_some());

    // (5) Classify a synthetic post-exit OOM state.
    let oom_ev = classify_resource_limit_failure(
        &ClassifierState {
            oom_killed: true,
            error: String::new(),
        },
        137,
        &LaneResourceLimits::default(),
        "container-composite",
    )
    .expect("memory evidence");
    assert_eq!(oom_ev.limit_kind, LimitKind::Memory);

    // (6) Run a 3-sample measurement and assert the harness produces
    // a populated record.
    let runner = FakeStartupRunner::new(vec![20_000, 25_000, 30_000], vec![8_000, 9_000, 10_000]);
    let config = StartupRunnerConfig {
        run_id: "composite".into(),
        host: "worker-composite".into(),
        image: "ubuntu:24.04".into(),
        command: "echo ok".into(),
        sample_count: 3,
    };
    let measurement = run_harness(&config, &runner);
    assert_eq!(measurement.sample_count, 3);
    assert!(measurement.summary.delta_p50_ms > 0);
}
