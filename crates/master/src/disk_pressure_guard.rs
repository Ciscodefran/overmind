//! Phase 2d (#101) disk pressure dispatch guard.
//!
//! PRD: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` §4
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` D4
//!
//! Pure substrate — the guard returns a closed `DispatchDecision`
//! (`Allow` / `HoldAfterCleanup` / `HoldNoCleanup`) carried on a
//! `DiskPressureGuardEvidence` record, optionally invoking #100's
//! `apply_cleanup` at MOST ONCE per dispatch round, and exposes a
//! plan-filter helper (`apply_guard_to_plan`) that drops Start
//! actions from a `DispatchPlan` when the decision is `Hold*`.
//!
//! The guard never mutates in-flight lane state — the cleanup
//! invocation respects `CleanupContext.in_flight_worktree_paths` and
//! the guard itself never writes `JobRow.*`.

use crate::disk_build_cache_cleanup::{
    apply_cleanup, BuildCacheCleanupReport, CleanupContext, CleanupFilesystem, CleanupPolicy,
    DockerCleanup,
};
use crate::dispatch::{DispatchAction, DispatchPlan};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Closed three-way decision returned by the guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchDecision {
    /// `observed_bytes_free >= threshold_bytes_free`; lane starts may
    /// proceed.
    Allow,
    /// Below threshold initially, cleanup ran and freed space but
    /// still below threshold; new lane is held with evidence.
    HoldAfterCleanup,
    /// Below threshold AND cleanup was disabled (or no cleanup
    /// policy was provided); new lane is held with evidence.
    HoldNoCleanup,
}

/// Closed evidence record for one guard evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskPressureGuardEvidence {
    pub threshold_bytes_free: u64,
    pub observed_bytes_free: u64,
    pub cleanup_outcome: Option<BuildCacheCleanupReport>,
    pub dispatch_decision: DispatchDecision,
    pub evidence_path: String,
}

/// Per-invocation policy (PRD §4).
#[derive(Debug, Clone)]
pub struct DiskPressurePolicy {
    /// Free-space threshold (worker workspace partition).
    pub threshold_bytes_free: u64,
    /// The partition the guard reads free space against.
    pub partition: PathBuf,
    /// If true, the guard MAY invoke `apply_cleanup` (still at most
    /// once per invocation).
    pub allow_cleanup: bool,
    /// Cleanup policy to use when `allow_cleanup=true`. `None`
    /// degrades to `HoldNoCleanup` on first hit even if
    /// `allow_cleanup=true`.
    pub cleanup_policy: Option<CleanupPolicy>,
}

/// Free-space seam. Production wires a `statvfs`-backed adapter;
/// tests use `FakeDiskFreeSpace`.
pub trait DiskFreeSpace {
    fn free_bytes(&self, partition: &Path) -> u64;
}

/// One Start action that the guard suppressed (returned by
/// `apply_guard_to_plan` so the caller can render Workpad
/// evidence per held issue).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldStart {
    pub issue_number: u64,
    pub evidence_path: String,
}

/// Pure guard evaluator. Reads free space once, optionally invokes
/// `apply_cleanup` (at most once), reads free space again if cleanup
/// ran, and returns a closed `DiskPressureGuardEvidence`.
pub fn evaluate(
    policy: &DiskPressurePolicy,
    context: &CleanupContext,
    fs: &dyn CleanupFilesystem,
    docker: &dyn DockerCleanup,
    disk: &dyn DiskFreeSpace,
) -> DiskPressureGuardEvidence {
    let initial_observed = disk.free_bytes(&policy.partition);
    if initial_observed >= policy.threshold_bytes_free {
        return DiskPressureGuardEvidence {
            threshold_bytes_free: policy.threshold_bytes_free,
            observed_bytes_free: initial_observed,
            cleanup_outcome: None,
            dispatch_decision: DispatchDecision::Allow,
            evidence_path: String::new(),
        };
    }
    // Below threshold. Cleanup-or-hold branch.
    let (decision, cleanup_outcome, final_observed) =
        match (policy.allow_cleanup, policy.cleanup_policy.as_ref()) {
            (true, Some(cp)) => {
                let report = apply_cleanup(cp, context, fs, docker);
                let after = disk.free_bytes(&policy.partition);
                let decision = if after >= policy.threshold_bytes_free {
                    // Cleanup-then-pass: dispatch allowed, evidence
                    // still records cleanup ran (operators see the work).
                    DispatchDecision::Allow
                } else {
                    DispatchDecision::HoldAfterCleanup
                };
                (decision, Some(report), after)
            }
            _ => (DispatchDecision::HoldNoCleanup, None, initial_observed),
        };
    DiskPressureGuardEvidence {
        threshold_bytes_free: policy.threshold_bytes_free,
        observed_bytes_free: final_observed,
        cleanup_outcome,
        dispatch_decision: decision,
        evidence_path: String::new(),
    }
}

/// Filter a `DispatchPlan` in place: when the guard decision is
/// `Hold*`, every `DispatchAction::Start` is removed, the
/// `summary.started` count is decremented, and the held Start
/// metadata is returned for Workpad rendering by the caller.
pub fn apply_guard_to_plan(
    plan: &mut DispatchPlan,
    evidence: &DiskPressureGuardEvidence,
) -> Vec<HeldStart> {
    if matches!(evidence.dispatch_decision, DispatchDecision::Allow) {
        return Vec::new();
    }
    let mut held = Vec::new();
    let evidence_path_is_empty = evidence.evidence_path.is_empty();
    plan.actions.retain(|a| match a {
        DispatchAction::Start { issue_number, .. } => {
            held.push(HeldStart {
                issue_number: *issue_number,
                // Skip the clone when the caller has not yet filled
                // in the evidence path (typical during planning;
                // the renderer fills the path at write time).
                evidence_path: if evidence_path_is_empty {
                    String::new()
                } else {
                    evidence.evidence_path.clone()
                },
            });
            false
        }
        _ => true,
    });
    let held_count = u32::try_from(held.len()).unwrap_or(u32::MAX);
    plan.summary.started = plan.summary.started.saturating_sub(held_count);
    held
}

/// Fake `DiskFreeSpace` impl exposed for integration tests + downstream
/// slices.
pub mod fake {
    use super::*;
    use std::collections::HashMap;

    /// In-memory `DiskFreeSpace` whose free-bytes can change between
    /// calls (tests cleanup-then-pass scenarios). Yields the values
    /// in order; the LAST value is reused once the queue empties.
    pub struct FakeDiskFreeSpace {
        pub partitions: HashMap<PathBuf, std::cell::RefCell<Vec<u64>>>,
    }

    impl FakeDiskFreeSpace {
        pub fn single(partition: PathBuf, free_bytes: u64) -> Self {
            let mut p = HashMap::new();
            p.insert(partition, std::cell::RefCell::new(vec![free_bytes]));
            Self { partitions: p }
        }
        pub fn sequence(partition: PathBuf, values: Vec<u64>) -> Self {
            let mut p = HashMap::new();
            p.insert(partition, std::cell::RefCell::new(values));
            Self { partitions: p }
        }
    }

    impl DiskFreeSpace for FakeDiskFreeSpace {
        fn free_bytes(&self, partition: &Path) -> u64 {
            let cell = self.partitions.get(partition).expect("partition seeded");
            let mut v = cell.borrow_mut();
            if v.len() == 1 {
                v[0]
            } else {
                v.remove(0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use crate::disk_build_cache_cleanup::fake::{FakeDocker, FakeFilesystem};
    use crate::disk_build_cache_cleanup::{
        CleanupCategory, CleanupPolicy as Cp, DockerArtifact, EntryMetadata,
    };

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

    fn empty_cleanup_policy() -> Cp {
        Cp {
            scratch_dirs_root: PathBuf::from("/work/scratch"),
            scratch_max_age_secs: 3600,
            cargo_target_dir: PathBuf::from("/work/target"),
            cargo_target_max_bytes: 5_000_000_000,
            docker_max_bytes: 2_000_000_000,
        }
    }

    fn partition() -> PathBuf {
        PathBuf::from("/work")
    }

    #[test]
    fn allow_when_observed_above_threshold() {
        let policy = DiskPressurePolicy {
            threshold_bytes_free: 5_000_000_000,
            partition: partition(),
            allow_cleanup: true,
            cleanup_policy: Some(empty_cleanup_policy()),
        };
        let disk = FakeDiskFreeSpace::single(partition(), 10_000_000_000);
        let fs = FakeFilesystem::default();
        let dk = FakeDocker::default();
        let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
        assert_eq!(ev.dispatch_decision, DispatchDecision::Allow);
        assert_eq!(ev.observed_bytes_free, 10_000_000_000);
        assert!(ev.cleanup_outcome.is_none());
    }

    #[test]
    fn hold_no_cleanup_when_cleanup_disabled() {
        let policy = DiskPressurePolicy {
            threshold_bytes_free: 5_000_000_000,
            partition: partition(),
            allow_cleanup: false,
            cleanup_policy: Some(empty_cleanup_policy()),
        };
        let disk = FakeDiskFreeSpace::single(partition(), 3_000_000_000);
        let fs = FakeFilesystem::default();
        let dk = FakeDocker::default();
        let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
        assert_eq!(ev.dispatch_decision, DispatchDecision::HoldNoCleanup);
        assert_eq!(ev.observed_bytes_free, 3_000_000_000);
        assert!(ev.cleanup_outcome.is_none());
    }

    #[test]
    fn hold_no_cleanup_when_cleanup_policy_absent() {
        let policy = DiskPressurePolicy {
            threshold_bytes_free: 5_000_000_000,
            partition: partition(),
            allow_cleanup: true,
            cleanup_policy: None,
        };
        let disk = FakeDiskFreeSpace::single(partition(), 3_000_000_000);
        let fs = FakeFilesystem::default();
        let dk = FakeDocker::default();
        let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
        assert_eq!(ev.dispatch_decision, DispatchDecision::HoldNoCleanup);
    }

    #[test]
    fn cleanup_then_pass_when_post_cleanup_free_above_threshold() {
        // Observed before=3G, threshold=5G, after-cleanup=8G → Allow.
        let policy = DiskPressurePolicy {
            threshold_bytes_free: 5_000_000_000,
            partition: partition(),
            allow_cleanup: true,
            cleanup_policy: Some(empty_cleanup_policy()),
        };
        let disk = FakeDiskFreeSpace::sequence(partition(), vec![3_000_000_000, 8_000_000_000]);
        let fs = FakeFilesystem::default();
        let dk = FakeDocker::default();
        let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
        assert_eq!(ev.dispatch_decision, DispatchDecision::Allow);
        assert_eq!(ev.observed_bytes_free, 8_000_000_000);
        assert!(ev.cleanup_outcome.is_some());
    }

    #[test]
    fn block_after_cleanup_when_post_cleanup_still_below_threshold() {
        let policy = DiskPressurePolicy {
            threshold_bytes_free: 5_000_000_000,
            partition: partition(),
            allow_cleanup: true,
            cleanup_policy: Some(empty_cleanup_policy()),
        };
        let disk = FakeDiskFreeSpace::sequence(partition(), vec![3_000_000_000, 4_000_000_000]);
        let fs = FakeFilesystem::default();
        let dk = FakeDocker::default();
        let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
        assert_eq!(ev.dispatch_decision, DispatchDecision::HoldAfterCleanup);
        assert_eq!(ev.observed_bytes_free, 4_000_000_000);
        assert!(ev.cleanup_outcome.is_some());
    }

    #[test]
    fn cleanup_real_filesystem_artifacts_when_present() {
        // Cleanup actually moves the needle: scratch dir 100 bytes,
        // protected dirs all empty in the FakeFilesystem. After
        // apply_cleanup runs we re-read free space.
        let scratch = PathBuf::from("/work/scratch/old");
        let fs = FakeFilesystem::default()
            .with_listing(PathBuf::from("/work/scratch"), vec![scratch.clone()])
            .with_entry(
                scratch.clone(),
                EntryMetadata {
                    bytes: 100,
                    modified_unix_secs: 50,
                    last_used_unix_secs: 50,
                    is_dir: true,
                },
            );
        let mut dk = FakeDocker::default();
        dk.dangling.push(DockerArtifact {
            id: "i1".into(),
            bytes: 500,
            last_used_unix_secs: 50,
            kind: CleanupCategory::DockerDangling,
        });
        // Docker total 500 < docker_max_bytes 2G → no docker
        // candidates; only scratch. After cleanup runs, the planner
        // has been exercised. We sequence the disk so cleanup
        // re-read returns above threshold.
        let policy = DiskPressurePolicy {
            threshold_bytes_free: 1_000,
            partition: partition(),
            allow_cleanup: true,
            cleanup_policy: Some(empty_cleanup_policy()),
        };
        let disk = FakeDiskFreeSpace::sequence(partition(), vec![500, 2_000]);
        let ev = evaluate(&policy, &ctx(), &fs, &dk, &disk);
        assert_eq!(ev.dispatch_decision, DispatchDecision::Allow);
        let report = ev.cleanup_outcome.expect("cleanup ran");
        // Cleanup picked the scratch candidate.
        assert!(!report.candidates.is_empty());
        assert_eq!(report.deleted.len(), 1);
    }

    fn fake_audit() -> crate::account_selector::SelectionAudit {
        crate::account_selector::SelectionAudit {
            eligible_count: 0,
            excluded_count: 0,
            policy_name: String::new(),
            diversity_outcome: crate::account_selector::DiversityOutcome::NotApplicable,
            selected_rank: None,
            per_account: Vec::new(),
        }
    }

    fn fake_dispatch_plan_with_starts(issues: &[u64]) -> DispatchPlan {
        use crate::dispatch::DispatchSummary;
        let actions: Vec<DispatchAction> = issues
            .iter()
            .map(|n| DispatchAction::Start {
                issue_number: *n,
                job_id: format!("job-{n}"),
                attempt_id: format!("attempt-{n}"),
                stage: "plan".to_string(),
                account_id: "acct".to_string(),
                alias: "alias".to_string(),
                group: "group".to_string(),
                rank: 0,
                audit: fake_audit(),
            })
            .collect();
        let started = actions.len() as u32;
        DispatchPlan {
            actions,
            summary: DispatchSummary {
                started,
                skipped: 0,
                no_eligible: 0,
                queued: 0,
                lane_capacity: 0,
                in_flight_before: 0,
            },
        }
    }

    #[test]
    fn apply_guard_to_plan_noop_on_allow() {
        let mut plan = fake_dispatch_plan_with_starts(&[1, 2, 3]);
        let ev = DiskPressureGuardEvidence {
            threshold_bytes_free: 5,
            observed_bytes_free: 10,
            cleanup_outcome: None,
            dispatch_decision: DispatchDecision::Allow,
            evidence_path: String::new(),
        };
        let held = apply_guard_to_plan(&mut plan, &ev);
        assert!(held.is_empty());
        assert_eq!(plan.actions.len(), 3);
        assert_eq!(plan.summary.started, 3);
    }

    #[test]
    fn apply_guard_to_plan_removes_all_starts_on_hold_after_cleanup() {
        let mut plan = fake_dispatch_plan_with_starts(&[1, 2, 3]);
        let ev = DiskPressureGuardEvidence {
            threshold_bytes_free: 5,
            observed_bytes_free: 1,
            cleanup_outcome: None,
            dispatch_decision: DispatchDecision::HoldAfterCleanup,
            evidence_path: "/x/h.json".to_string(),
        };
        let held = apply_guard_to_plan(&mut plan, &ev);
        assert_eq!(held.len(), 3);
        assert_eq!(held[0].issue_number, 1);
        assert_eq!(held[0].evidence_path, "/x/h.json");
        assert!(plan.actions.is_empty());
        assert_eq!(plan.summary.started, 0);
    }

    #[test]
    fn apply_guard_to_plan_preserves_non_start_actions_on_hold() {
        use crate::dispatch::{CandidateDisposition, DispatchSummary, QueuedReason};
        let mut plan = DispatchPlan {
            actions: vec![
                DispatchAction::Start {
                    issue_number: 1,
                    job_id: "job".into(),
                    attempt_id: "a".into(),
                    stage: "plan".into(),
                    account_id: "ac".into(),
                    alias: "al".into(),
                    group: "g".into(),
                    rank: 0,
                    audit: crate::account_selector::SelectionAudit {
                        eligible_count: 0,
                        excluded_count: 0,
                        policy_name: String::new(),
                        diversity_outcome: crate::account_selector::DiversityOutcome::NotApplicable,
                        selected_rank: None,
                        per_account: Vec::new(),
                    },
                },
                DispatchAction::Skip {
                    issue_number: 2,
                    reason: CandidateDisposition::ActiveJobLeased,
                },
                DispatchAction::Queued {
                    issue_number: 3,
                    reason: QueuedReason::LaneCapacityExhausted,
                },
            ],
            summary: DispatchSummary {
                started: 1,
                skipped: 1,
                no_eligible: 0,
                queued: 1,
                lane_capacity: 0,
                in_flight_before: 0,
            },
        };
        let ev = DiskPressureGuardEvidence {
            threshold_bytes_free: 5,
            observed_bytes_free: 1,
            cleanup_outcome: None,
            dispatch_decision: DispatchDecision::HoldNoCleanup,
            evidence_path: String::new(),
        };
        let held = apply_guard_to_plan(&mut plan, &ev);
        assert_eq!(held.len(), 1);
        assert_eq!(plan.actions.len(), 2);
        assert!(matches!(plan.actions[0], DispatchAction::Skip { .. }));
        assert!(matches!(plan.actions[1], DispatchAction::Queued { .. }));
        assert_eq!(plan.summary.started, 0);
        // Other counters unchanged.
        assert_eq!(plan.summary.queued, 1);
        assert_eq!(plan.summary.skipped, 1);
    }

    #[test]
    fn evidence_serializes_with_snake_case_decisions() {
        let ev = DiskPressureGuardEvidence {
            threshold_bytes_free: 5,
            observed_bytes_free: 1,
            cleanup_outcome: None,
            dispatch_decision: DispatchDecision::HoldAfterCleanup,
            evidence_path: String::new(),
        };
        let j: serde_json::Value = serde_json::to_value(&ev).unwrap();
        assert_eq!(j["dispatch_decision"], "hold_after_cleanup");
    }
}
