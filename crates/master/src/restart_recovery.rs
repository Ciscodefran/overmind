//! Issue #73 — master restart recovery: the APPLY delta over #72.
//!
//! On master startup this module runs a reconciliation pass over every
//! non-terminal job (`state NOT IN ('done','failed')`) and applies a safe
//! durable next `jobs.state`. It reuses #72's `reconcile_before_dispatch`
//! verbatim to produce the per-job [`ReconciliationDecision`], then maps
//! that decision to a closed-set [`RecoveryAction73`] whose target state is
//! validated through #71's `JobClaimState::try_transition` +
//! `assert_forward_stage` guards before any write.
//!
//! The pass NEVER creates a PR, acquires a lease, or starts a worker; it
//! only nudges resumable rows back to `pending` for the existing
//! #72-guarded normal dispatch path, records open-PR evidence, and surfaces
//! conflicts for operator attention. It is idempotent: re-running over an
//! already-recovered job set is a no-op. Structurally it splits into a pure
//! decision/mapping core plus a thin async orchestrator, mirroring #72's
//! `reconcile_guard.rs`.

use crate::reconciliation::{classify_job, JobClaimState, ReconciliationDecision};

/// The durable next `jobs.state` string a recovered job is moved to (D4).
/// Closed set; values are the EXACT existing `jobs.state` strings the
/// codebase already uses (`classify_job`/`reconcile_guard` map them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction73 {
    /// Nothing to recover — leave the durable row exactly as-is (Proceed,
    /// or a Resume/Requeue blocked by an active lease/cooldown — D5).
    LeaveAsIs,
    /// Move the job to `pending` so the existing #72-guarded normal
    /// dispatch can pick it up (resumable). The pass acquires NO lease.
    ToPending,
    /// Move the job to `pr_opened` (open-PR evidence; NEVER create a PR).
    ToPrOpened,
    /// Move the job to `failed`. NB: UNREACHABLE via `recover_on_restart`
    /// — failed jobs are excluded by `list_non_terminal_jobs`
    /// (`WHERE state NOT IN ('done','failed')`); this variant exists only
    /// for `map_recovery` unit completeness (the #72 `Failed` decision
    /// input is never produced by the orchestrator's job set).
    ToFailed,
}

impl RecoveryAction73 {
    /// The target `jobs.state` string, or `None` for `LeaveAsIs`.
    pub fn target_state(self) -> Option<&'static str> {
        match self {
            RecoveryAction73::LeaveAsIs => None,
            RecoveryAction73::ToPending => Some("pending"),
            RecoveryAction73::ToPrOpened => Some("pr_opened"),
            RecoveryAction73::ToFailed => Some("failed"),
        }
    }
}

/// One per-job line in the restart-recovery report (D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredJob {
    pub issue_number: i64,
    pub job_id: String,
    pub decision: ReconciliationDecision,
    pub recovery: RecoveryAction73,
    pub from_state: String,
    pub to_state: String,
    pub rationale: String,
}

/// The typed restart-recovery report (D6) with aggregate counts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestartRecoveryReport {
    pub jobs: Vec<RecoveredJob>,
    pub total: usize,
    pub left_as_is: usize,
    pub moved_to_pending: usize,
    pub moved_to_pr_opened: usize,
    pub moved_to_failed: usize,
    pub already_recovered: usize,
    /// Jobs whose #72 decision was `pending_attach`/`failed`/`blocked` —
    /// the CLI exit-2 "needs operator attention" trigger (D6). For
    /// `pending_attach`/`blocked` the durable `jobs.state` is left
    /// UNCHANGED (those #72 decisions map to `LeaveAsIs`; #72 has already
    /// recorded the conflict's `reconciliation_state` +
    /// `reconciliation_decisions` row). This counter PLUS the per-job
    /// report rationale is the sole AC4 #73 durable operator signal —
    /// #73 NEVER applies an #71-illegal `*->Blocked` transition.
    pub needs_attention: usize,
}

/// The result of validating one durable recovery transition (PURE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyDecision {
    /// `target` is `LeaveAsIs` — no durable write at all.
    LeaveAsIs,
    /// The transition is #71-legal and forward — write `target_state`.
    Applied,
    /// Source row is already in an #71-terminal claim state (`done`/
    /// `failed`); the rejected transition is a benign idempotent re-run.
    AlreadyRecovered,
    /// The transition is #71-illegal from a NON-terminal source — loud,
    /// fail-closed, no write. Carries the #71 `InvalidTransition` triplet.
    ImpossibleTransition {
        from: String,
        to: String,
        kind: &'static str,
    },
}

/// Map a #72 [`ReconciliationDecision`] to a closed-set
/// [`RecoveryAction73`] (D4), overlaying D5: when an active lease or
/// cooldown still blocks the slot, a `Resume`/`Requeue` is held as-is
/// (the next normal #72-guarded pass will pick it up) instead of being
/// nudged back to `pending`. `PendingAttach`/`Blocked` NEVER mutate
/// `jobs.state` (#71 forbids `*->Blocked` non-terminal) — AC4 is carried
/// by #72's already-recorded reconciliation row + the report. `Failed`
/// is unreachable via the orchestrator (failed jobs are excluded from
/// the job set); it exists for unit completeness only.
pub fn map_recovery(
    decision: ReconciliationDecision,
    lease_or_cooldown_blocks: bool,
) -> RecoveryAction73 {
    use ReconciliationDecision::*;
    match decision {
        Proceed => RecoveryAction73::LeaveAsIs,
        Resume | Requeue => {
            if lease_or_cooldown_blocks {
                RecoveryAction73::LeaveAsIs
            } else {
                RecoveryAction73::ToPending
            }
        }
        Done => RecoveryAction73::ToPrOpened,
        PendingAttach | Blocked => RecoveryAction73::LeaveAsIs,
        Failed => RecoveryAction73::ToFailed,
    }
}

/// Validate ONE durable recovery transition through #71's guards (PURE,
/// total, never panics, no I/O). The recovery pass only ever changes
/// `state`, never the runtime stage, so the stage guard is asserted
/// same-stage (`from_stage` -> `from_stage`) purely to fail-closed on an
/// unknown/garbage stage token. A transition rejected from an
/// #71-terminal source (`done`/`failed`) is a benign idempotent re-run
/// ([`ApplyDecision::AlreadyRecovered`]); rejected from a non-terminal
/// source it is loud ([`ApplyDecision::ImpossibleTransition`]).
pub fn apply_one(
    from_state: &str,
    from_has_pr: bool,
    from_stage: &str,
    target: RecoveryAction73,
) -> ApplyDecision {
    let target_state = match target.target_state() {
        None => return ApplyDecision::LeaveAsIs,
        Some(s) => s,
    };

    // `classify_job` already maps `from_state == "pr_opened"` to `PrOpened`
    // regardless of `has_pr`, so passing `from_has_pr` alone is exact (no
    // redundant `|| from_state == "pr_opened"` disjunct at the call site).
    let from_claim = classify_job(from_state, from_has_pr);
    let to_claim = classify_job(target_state, target == RecoveryAction73::ToPrOpened);
    let from_is_terminal = matches!(from_claim, JobClaimState::Done | JobClaimState::Failed);

    // The pass NEVER moves stage — only `state` changes; assert
    // same-stage purely to fail-closed on an unknown stage token.
    if let Err(e) = crate::reconciliation::assert_forward_stage(from_stage, from_stage) {
        return if from_is_terminal {
            ApplyDecision::AlreadyRecovered
        } else {
            ApplyDecision::ImpossibleTransition {
                from: e.from,
                to: e.to,
                kind: e.kind,
            }
        };
    }

    match from_claim.try_transition(to_claim) {
        Ok(_) => ApplyDecision::Applied,
        Err(e) => {
            if from_is_terminal {
                ApplyDecision::AlreadyRecovered
            } else {
                ApplyDecision::ImpossibleTransition {
                    from: e.from,
                    to: e.to,
                    kind: e.kind,
                }
            }
        }
    }
}

#[cfg(test)]
mod restart_recovery_tests {
    use super::*;

    #[test]
    fn types_derive_and_target_state_maps_closed_set() {
        let r = RecoveredJob {
            issue_number: 73,
            job_id: "job-73".into(),
            decision: ReconciliationDecision::Resume,
            recovery: RecoveryAction73::ToPending,
            from_state: "claimed".into(),
            to_state: "pending".into(),
            rationale: "resume".into(),
        };
        assert_eq!(r.clone(), r);
        assert!(format!("{r:?}").contains("RecoveredJob"));

        assert_eq!(RecoveryAction73::LeaveAsIs.target_state(), None);
        assert_eq!(RecoveryAction73::ToPending.target_state(), Some("pending"));
        assert_eq!(
            RecoveryAction73::ToPrOpened.target_state(),
            Some("pr_opened")
        );
        assert_eq!(RecoveryAction73::ToFailed.target_state(), Some("failed"));

        let rep = RestartRecoveryReport::default();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.jobs.len(), 0);
        assert_eq!(rep.needs_attention, 0);
        assert_eq!(rep.clone(), rep);
    }

    #[test]
    fn map_recovery_d4_decision_to_target() {
        assert_eq!(
            map_recovery(ReconciliationDecision::Proceed, false),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Resume, false),
            RecoveryAction73::ToPending
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Requeue, false),
            RecoveryAction73::ToPending
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Done, false),
            RecoveryAction73::ToPrOpened
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::PendingAttach, false),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Blocked, false),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Failed, false),
            RecoveryAction73::ToFailed
        );
    }

    #[test]
    fn map_recovery_d5_lease_or_cooldown_wait_keeps_resume_requeue_as_is() {
        assert_eq!(
            map_recovery(ReconciliationDecision::Resume, true),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Requeue, true),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Failed, true),
            RecoveryAction73::ToFailed
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Blocked, true),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::PendingAttach, true),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Done, true),
            RecoveryAction73::ToPrOpened
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Proceed, true),
            RecoveryAction73::LeaveAsIs
        );
    }

    #[test]
    fn apply_one_leave_as_is_writes_nothing() {
        assert_eq!(
            apply_one("claimed", false, "plan", RecoveryAction73::LeaveAsIs),
            ApplyDecision::LeaveAsIs
        );
    }

    #[test]
    fn apply_one_valid_forward_transitions_are_applied() {
        assert_eq!(
            apply_one("claimed", false, "plan", RecoveryAction73::ToPending),
            ApplyDecision::Applied
        );
        assert_eq!(
            apply_one("executing", false, "execute", RecoveryAction73::ToPrOpened),
            ApplyDecision::Applied
        );
        assert_eq!(
            apply_one("verifying", false, "verify", RecoveryAction73::ToFailed),
            ApplyDecision::Applied
        );
    }

    #[test]
    fn apply_one_terminal_source_is_already_recovered_idempotent() {
        assert_eq!(
            apply_one("failed", false, "verify", RecoveryAction73::ToFailed),
            ApplyDecision::AlreadyRecovered
        );
        assert_eq!(
            apply_one("pr_opened", false, "verify", RecoveryAction73::ToPrOpened),
            ApplyDecision::Applied
        );
    }

    #[test]
    fn apply_one_real_impossible_non_terminal_transition_is_loud() {
        match apply_one("pr_opened", false, "verify", RecoveryAction73::ToPending) {
            ApplyDecision::ImpossibleTransition { from, to, kind } => {
                assert_eq!(from, "pr_opened");
                assert_eq!(to, "pending");
                assert_eq!(kind, "job_claim_state_transition");
            }
            other => panic!("expected ImpossibleTransition, got {other:?}"),
        }
    }

    #[test]
    fn apply_one_unknown_stage_is_loud_fail_closed() {
        match apply_one("claimed", false, "review", RecoveryAction73::ToPending) {
            ApplyDecision::ImpossibleTransition { kind, .. } => assert_eq!(kind, "unknown_stage"),
            other => panic!("expected unknown_stage ImpossibleTransition, got {other:?}"),
        }
    }

    #[test]
    fn apply_one_total_never_panics_over_arbitrary_states() {
        for st in [
            "",
            "weird",
            "PLANNING",
            "claimed\n",
            "42",
            "pr_opened",
            "done",
        ] {
            for stg in ["plan", "execute", "verify", "bogus", ""] {
                for t in [
                    RecoveryAction73::LeaveAsIs,
                    RecoveryAction73::ToPending,
                    RecoveryAction73::ToPrOpened,
                    RecoveryAction73::ToFailed,
                ] {
                    let _ = apply_one(st, false, stg, t);
                }
            }
        }
    }
}
