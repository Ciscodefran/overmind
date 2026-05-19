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

use crate::reconciliation::ReconciliationDecision;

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
}
