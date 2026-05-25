//! Phase 2d (#101) integration: the AC5 three-case scenario plus the
//! `apply_guard_to_plan` plan-filter wiring. No Docker / no real
//! filesystem.

use overmind::account_selector::{DiversityOutcome, SelectionAudit};
use overmind::disk_build_cache_cleanup::fake::{FakeDocker, FakeFilesystem};
use overmind::disk_build_cache_cleanup::{CleanupContext, CleanupPolicy};
use overmind::disk_pressure_guard::fake::FakeDiskFreeSpace;
use overmind::disk_pressure_guard::{
    apply_guard_to_plan, evaluate, DiskPressureGuardEvidence, DiskPressurePolicy, DispatchDecision,
};
use overmind::dispatch::{DispatchAction, DispatchPlan, DispatchSummary};
use std::path::PathBuf;

fn ctx() -> CleanupContext {
    CleanupContext {
        now_unix_secs: 1_000_000,
        in_flight_worktree_paths: vec![],
        worker_state_db_dir: PathBuf::from("/var/lib/overmind/state"),
        nfs_share_root: PathBuf::from("/mnt/overmind-nfs"),
        operator_protected_paths: vec![],
        worker_binary_path: PathBuf::from("/usr/local/bin/overmind-worker"),
    }
}

fn cp() -> CleanupPolicy {
    CleanupPolicy {
        scratch_dirs_root: PathBuf::from("/work/scratch"),
        scratch_max_age_secs: 3600,
        cargo_target_dir: PathBuf::from("/work/target"),
        cargo_target_max_bytes: 5_000_000_000,
        docker_max_bytes: 2_000_000_000,
    }
}

#[test]
fn ac5_case_1_pass_observed_above_threshold() {
    let policy = DiskPressurePolicy {
        threshold_bytes_free: 5_000_000_000,
        partition: PathBuf::from("/work"),
        allow_cleanup: true,
        cleanup_policy: Some(cp()),
    };
    let disk = FakeDiskFreeSpace::single(PathBuf::from("/work"), 10_000_000_000);
    let fs = FakeFilesystem::default();
    let dk = FakeDocker::default();
    let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
    assert_eq!(ev.dispatch_decision, DispatchDecision::Allow);
    assert!(ev.cleanup_outcome.is_none());
}

#[test]
fn ac5_case_2_cleanup_then_pass() {
    let policy = DiskPressurePolicy {
        threshold_bytes_free: 5_000_000_000,
        partition: PathBuf::from("/work"),
        allow_cleanup: true,
        cleanup_policy: Some(cp()),
    };
    let disk =
        FakeDiskFreeSpace::sequence(PathBuf::from("/work"), vec![3_000_000_000, 8_000_000_000]);
    let fs = FakeFilesystem::default();
    let dk = FakeDocker::default();
    let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
    assert_eq!(ev.dispatch_decision, DispatchDecision::Allow);
    assert!(ev.cleanup_outcome.is_some());
}

#[test]
fn ac5_case_3_block_after_cleanup() {
    let policy = DiskPressurePolicy {
        threshold_bytes_free: 5_000_000_000,
        partition: PathBuf::from("/work"),
        allow_cleanup: true,
        cleanup_policy: Some(cp()),
    };
    let disk =
        FakeDiskFreeSpace::sequence(PathBuf::from("/work"), vec![3_000_000_000, 4_000_000_000]);
    let fs = FakeFilesystem::default();
    let dk = FakeDocker::default();
    let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
    assert_eq!(ev.dispatch_decision, DispatchDecision::HoldAfterCleanup);
    assert!(ev.cleanup_outcome.is_some());
}

#[test]
fn apply_guard_to_plan_drops_starts_when_hold() {
    let mut plan = DispatchPlan {
        actions: vec![DispatchAction::Start {
            issue_number: 42,
            job_id: "j".into(),
            attempt_id: "a".into(),
            stage: "plan".into(),
            account_id: "ac".into(),
            alias: "al".into(),
            group: "g".into(),
            rank: 0,
            audit: SelectionAudit {
                eligible_count: 0,
                excluded_count: 0,
                policy_name: String::new(),
                diversity_outcome: DiversityOutcome::NotApplicable,
                selected_rank: None,
                per_account: vec![],
            },
        }],
        summary: DispatchSummary {
            started: 1,
            skipped: 0,
            no_eligible: 0,
            queued: 0,
            lane_capacity: 0,
            in_flight_before: 0,
        },
    };
    let ev = DiskPressureGuardEvidence {
        threshold_bytes_free: 5,
        observed_bytes_free: 1,
        cleanup_outcome: None,
        dispatch_decision: DispatchDecision::HoldAfterCleanup,
        evidence_path: ".overmind/evidence/disk_pressure_hold/r1.json".to_string(),
    };
    let held = apply_guard_to_plan(&mut plan, &ev);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].issue_number, 42);
    assert!(plan.actions.is_empty());
    assert_eq!(plan.summary.started, 0);
}

#[test]
fn hold_no_cleanup_when_disabled() {
    let policy = DiskPressurePolicy {
        threshold_bytes_free: 5_000_000_000,
        partition: PathBuf::from("/work"),
        allow_cleanup: false,
        cleanup_policy: Some(cp()),
    };
    let disk = FakeDiskFreeSpace::single(PathBuf::from("/work"), 3_000_000_000);
    let fs = FakeFilesystem::default();
    let dk = FakeDocker::default();
    let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
    assert_eq!(ev.dispatch_decision, DispatchDecision::HoldNoCleanup);
    assert!(ev.cleanup_outcome.is_none());
}
