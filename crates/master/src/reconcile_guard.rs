//! The master-owned **Reconciliation-First Dispatch Guard** (Issue #72,
//! Phase 2c / Slice 2). This is the DISPATCH-TIME reconciliation gate —
//! SEPARATE from and NOT a replacement for the #51 claim-time
//! **Duplicate-Dispatch Guard** (`dispatch_guard.rs`, byte-frozen here).
//!
//! Split deliberately (mirrors #51's split + #71's pure-core):
//!  * `classify_reconcile` — a PURE, total, deterministic, fail-closed
//!    classifier (NO I/O; input pre-read) so it is exhaustively
//!    unit-tested without sqlite/gh.
//!  * `reconcile_before_dispatch` — a thin async orchestrator: durable
//!    DB reads FIRST, a bounded `gh pr list --head` ONLY on ambiguous/
//!    conflicting evidence (AC4), then `classify_reconcile`, then on a
//!    CONFLICT/gating outcome (any decision that is NOT `Proceed` AND
//!    NOT `Resume`) it records a sanitized reconciliation decision (#71
//!    persistence). `Proceed` AND a clean `Resume` (the AC1/AC5 resume
//!    path) are non-conflicting continuations and record NOTHING.
//!
//! It DECIDES + GATES dispatch only — it executes NO recovery
//! (master-restart #73 / worker #74 / stage-output classifier #75 /
//! pending-attach Workpad #76 / final smoke #77 are OUT) and NEVER
//! writes/corrects the GitHub Workpad (that stays #76/#42-family).

use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};

/// The JobRow-derived subset the durable readers can supply (no I/O —
/// pre-read by the orchestrator). Mirrors the #51 binary-on-presence
/// discipline: any `Some(ExistingJobSnapshot)` is a prior claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingJobSnapshot {
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,
    pub stage: String,
    pub pr_number: Option<String>,
}

/// The `ReconciliationStateRow`-derived subset the orchestrator pre-reads
/// (#71 `get_reconciliation_state`). `None` when no prior reconcile row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorReconcileSnapshot {
    pub claim_state: JobClaimState,
    pub decision: ReconciliationDecision,
}

/// All reconciliation evidence, pre-read (PURE input — no I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileEvidence {
    pub existing: Option<ExistingJobSnapshot>,
    pub workpad_state: Option<crate::workpad::WorkpadState>,
    pub stage_output_status: Option<String>,
    pub active_lease: bool,
    pub active_cooldown: bool,
    pub gh_open_pr: Option<String>,
    pub blocking_dependency: bool,
    pub prior_reconcile: Option<PriorReconcileSnapshot>,
}

/// The guard outcome — bundles the #71 types (D2). `rationale` is
/// operator-safe sanitized text ONLY (D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub decision: ReconciliationDecision,
    pub recovery: RecoveryAction,
    pub claim_state: JobClaimState,
    pub lane_state: LaneState,
    pub rationale: String,
}

#[cfg(test)]
mod reconcile_guard_tests {
    use super::*;

    #[test]
    fn types_derive_debug_clone_partialeq_eq_and_compose_71_types() {
        let ev = ReconcileEvidence {
            existing: Some(ExistingJobSnapshot {
                job_id: "job-72".into(),
                attempt_id: "job-72-1".into(),
                state: "claimed".into(),
                stage: "plan".into(),
                pr_number: None,
            }),
            workpad_state: Some(crate::workpad::WorkpadState::Pending),
            stage_output_status: Some("pending".into()),
            active_lease: false,
            active_cooldown: false,
            gh_open_pr: None,
            blocking_dependency: false,
            prior_reconcile: Some(PriorReconcileSnapshot {
                claim_state: JobClaimState::Pending,
                decision: ReconciliationDecision::Resume,
            }),
        };
        assert_eq!(ev.clone(), ev);
        let out = ReconcileOutcome {
            decision: ReconciliationDecision::Proceed,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Pending,
            rationale: "clean".into(),
        };
        assert_eq!(out.clone(), out);
        assert!(format!("{out:?}").contains("ReconcileOutcome"));
        assert!(format!("{ev:?}").contains("ReconcileEvidence"));
    }
}
