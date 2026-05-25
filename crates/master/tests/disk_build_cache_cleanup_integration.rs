//! Phase 2d (#100) integration scenario through a full FakeFilesystem
//! and FakeDocker. Exercises the planner + applier end-to-end without
//! touching the real filesystem or Docker daemon.

use overmind::disk_build_cache_cleanup::fake::{FakeDocker, FakeFilesystem};
use overmind::disk_build_cache_cleanup::{
    apply_cleanup, plan_cleanup, BuildCacheCleanupReport, CleanupCategory, CleanupContext,
    CleanupMode, CleanupPolicy, DockerArtifact, EntryMetadata, ProtectedReason,
};
use std::path::PathBuf;

fn scenario() -> (
    CleanupPolicy,
    CleanupContext,
    FakeFilesystem,
    FakeDocker,
    PathBuf,
) {
    let policy = CleanupPolicy {
        scratch_dirs_root: PathBuf::from("/work/scratch"),
        scratch_max_age_secs: 3600,
        cargo_target_dir: PathBuf::from("/work/target"),
        cargo_target_max_bytes: 5_000_000_000,
        docker_max_bytes: 2_000_000_000,
    };

    let inflight = PathBuf::from("/work/scratch/inflight-issue-42");
    let old_scratch = PathBuf::from("/work/scratch/old-issue-30");
    let young_scratch = PathBuf::from("/work/scratch/young-issue-50");

    let target_a = PathBuf::from("/work/target/release/deps-a");
    let target_b = PathBuf::from("/work/target/release/deps-b");
    let target_c = PathBuf::from("/work/target/release/deps-c");

    let now = 1_000_000;

    let context = CleanupContext {
        now_unix_secs: now,
        in_flight_worktree_paths: vec![inflight.clone()],
        worker_state_db_dir: PathBuf::from("/var/lib/overmind/state"),
        nfs_share_root: PathBuf::from("/mnt/overmind-nfs"),
        operator_protected_paths: vec![],
        worker_binary_path: PathBuf::from("/usr/local/bin/overmind-worker"),
    };

    let meta = |bytes, modified, last_used| EntryMetadata {
        bytes,
        modified_unix_secs: modified,
        last_used_unix_secs: last_used,
        is_dir: true,
    };

    let fs = FakeFilesystem::default()
        .with_listing(
            PathBuf::from("/work/scratch"),
            vec![inflight.clone(), old_scratch.clone(), young_scratch.clone()],
        )
        .with_entry(inflight.clone(), meta(1_000, 100, 100))
        .with_entry(old_scratch.clone(), meta(50_000, 100, 100))
        .with_entry(young_scratch.clone(), meta(60_000, now - 60, now - 60))
        .with_listing(
            PathBuf::from("/work/target"),
            vec![target_a.clone(), target_b.clone(), target_c.clone()],
        )
        .with_entry(target_a.clone(), meta(3_000_000_000, now - 100, now - 100))
        .with_entry(target_b.clone(), meta(2_000_000_000, now - 200, now - 200))
        .with_entry(
            target_c.clone(),
            meta(1_500_000_000, now - 90_000, now - 90_000),
        );

    let dk = FakeDocker {
        dangling: vec![
            DockerArtifact {
                id: "old-dangling".into(),
                bytes: 1_500_000_000,
                last_used_unix_secs: 100_000,
                kind: CleanupCategory::DockerDangling,
            },
            DockerArtifact {
                id: "recent-dangling".into(),
                bytes: 600_000_000,
                last_used_unix_secs: now - 30,
                kind: CleanupCategory::DockerDangling,
            },
        ],
        build_cache: vec![DockerArtifact {
            id: "buildcache-old".into(),
            bytes: 500_000_000,
            last_used_unix_secs: 200_000,
            kind: CleanupCategory::DockerBuildCache,
        }],
        ..Default::default()
    };

    (policy, context, fs, dk, old_scratch)
}

#[test]
fn dry_run_lists_eligible_and_protected_without_mutating() {
    let (policy, context, fs, dk, old_scratch) = scenario();
    let report = plan_cleanup(&policy, &context, &fs, &dk);
    assert_eq!(report.mode, CleanupMode::DryRun);
    let scratch_candidates: Vec<_> = report
        .candidates
        .iter()
        .filter(|c| c.category == CleanupCategory::LaneScratch)
        .collect();
    assert_eq!(scratch_candidates.len(), 1);
    assert_eq!(scratch_candidates[0].path, old_scratch.to_string_lossy());

    let cargo_candidates: Vec<_> = report
        .candidates
        .iter()
        .filter(|c| c.category == CleanupCategory::CargoTarget)
        .collect();
    assert!(!cargo_candidates.is_empty());
    // Oldest cargo target dir (target_c, last_used=now-90000) must
    // come first in the LRU trim.
    assert_eq!(cargo_candidates[0].path, "/work/target/release/deps-c");

    let docker_candidates: Vec<_> = report
        .candidates
        .iter()
        .filter(|c| {
            matches!(
                c.category,
                CleanupCategory::DockerDangling | CleanupCategory::DockerBuildCache
            )
        })
        .collect();
    // Total docker bytes = 2.6 GB, budget 2 GB; surplus 600 MB.
    // Sort ASC by last_used_unix_secs (smallest = oldest): old-dangling
    // (100_000), buildcache-old (200_000), recent-dangling (now-30).
    // Pop old-dangling (1.5 GB) → surplus saturating_sub → 0 → stop.
    assert_eq!(docker_candidates.len(), 1);
    assert_eq!(docker_candidates[0].path, "old-dangling");

    // Protected: only the in-flight scratch dir.
    assert_eq!(report.preserved_protected.len(), 1);
    assert_eq!(
        report.preserved_protected[0].reason,
        ProtectedReason::InFlightLane
    );

    // Dry-run mutates nothing.
    assert!(fs.removed.lock().unwrap().is_empty());
    assert!(dk.pruned.lock().unwrap().is_empty());
}

#[test]
fn apply_deletes_planned_and_reports_bytes_reclaimed() {
    let (policy, context, fs, dk, _) = scenario();
    let report: BuildCacheCleanupReport = apply_cleanup(&policy, &context, &fs, &dk);
    assert_eq!(report.mode, CleanupMode::Apply);
    assert!(!report.deleted.is_empty());
    assert!(report.bytes_reclaimed > 0);
    // Sum bytes_reclaimed equals sum of deleted candidates' bytes
    // when no removal failures are seeded.
    let want: u64 = report.deleted.iter().map(|c| c.bytes).sum();
    assert_eq!(report.bytes_reclaimed, want);
    // Filesystem mutations match the filesystem-category deletions.
    let fs_deleted_count = report
        .deleted
        .iter()
        .filter(|c| {
            matches!(
                c.category,
                CleanupCategory::LaneScratch | CleanupCategory::CargoTarget
            )
        })
        .count();
    assert_eq!(fs.removed.lock().unwrap().len(), fs_deleted_count);
}
