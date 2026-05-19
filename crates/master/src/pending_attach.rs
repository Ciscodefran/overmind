//! Workpad Pending Attach Guide — Issue #76 (Phase 2c / Slice 6).
//!
//! The Workpad-rendering analogue of #75 Stage Output Trust. A PURE
//! total deterministic fail-closed core (recovery-reason classifier +
//! action-guidance map + sanitized guide builder + fence-safe renderer)
//! plus a thin async orchestrator that, for every non-terminal job
//! whose persisted reconciliation state needs human attention, rebuilds
//! the SINGLE `## Overmind Workpad` comment with a sanitized
//! pending-attach guide appended (the canonical `WorkpadClaim` JSON
//! block is preserved byte-for-byte). It writes ONLY the Workpad guide
//! section — never `jobs.state`, `reconciliation_state`, a PR/lease/
//! worker, git/docker, and never a second comment.

use serde::{Deserialize, Serialize};

/// The constant, non-identifying account/group summary. #76 NEVER
/// renders `JobRow.account` (the internal account_id slug) to GitHub
/// (Phase-2c sanitization invariant, AC3) — the summary is always this
/// deliberately redacted token.
pub const REDACTED_ACCOUNT_GROUP: &str = "redacted";

/// The distinct subheading that introduces the pending-attach guide
/// section, appended AFTER the canonical Workpad body. Lets
/// `extract_pending_attach_json` locate the guide block without
/// disturbing the existing `extract_json_block` (which still returns
/// the FIRST, canonical, `WorkpadClaim` block).
pub const PENDING_ATTACH_HEADING: &str = "### Pending Attach Guide";

/// Closed set of recovery reasons surfaced to an operator (AC1). NO
/// open-ended variant — anything without a narrower signal is
/// `ManualDecisionRequired` (fail-closed: a human must decide).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryReason {
    AmbiguousRestart,
    PartialExecute,
    LostSession,
    StaleStageOutput,
    DuplicatePrAmbiguity,
    ManualDecisionRequired,
}

impl RecoveryReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            RecoveryReason::AmbiguousRestart => "ambiguous_restart",
            RecoveryReason::PartialExecute => "partial_execute",
            RecoveryReason::LostSession => "lost_session",
            RecoveryReason::StaleStageOutput => "stale_stage_output",
            RecoveryReason::DuplicatePrAmbiguity => "duplicate_pr_ambiguity",
            RecoveryReason::ManualDecisionRequired => "manual_decision_required",
        }
    }
}

/// Operator action guidance for a closed `RecoveryAction` (D5, AC4):
/// the single next safe action and the explicitly-unsafe actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionGuidance {
    pub next_safe_action: &'static str,
    pub blocked_unsafe_actions: &'static [&'static str],
}

/// The sanitized pending-attach guide — the machine JSON payload AND
/// the source of the human summary (AC2). Built ONLY from closed
/// reconciliation tokens + JobRow durable refs; `account_group` is
/// always `REDACTED_ACCOUNT_GROUP`; `rationale`/`evidence_paths` pass
/// through `accounts::sanitize_detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAttachGuide {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub current_stage: String,
    pub stage_attempt_id: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub account_group: String,
    pub evidence_paths: Vec<String>,
    pub recovery_reason: RecoveryReason,
    pub recovery_action: String,
    pub next_safe_action: String,
    pub blocked_unsafe_actions: Vec<String>,
    pub rationale: String,
}

/// One per-job line in the pending-attach report (mirrors #75
/// `VerifiedStageOutput` for CLI parity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPendingAttach {
    pub issue_number: i64,
    pub job_id: String,
    pub recovery_reason: RecoveryReason,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub attached: bool,
    pub rationale: String,
}

/// The typed pending-attach report with aggregate counts. Mirrors #75
/// `StageOutputTrustReport`. `needs_attention` is the CLI exit-2
/// trigger: every job that required a guide (a human must look) PLUS
/// any per-job lesson-8b degrade.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingAttachReport {
    pub jobs: Vec<VerifiedPendingAttach>,
    pub total: usize,
    pub attached: usize,
    pub skipped: usize,
    pub needs_attention: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_reason_round_trips_as_snake_case_over_the_closed_6() {
        let all = [
            (RecoveryReason::AmbiguousRestart, "ambiguous_restart"),
            (RecoveryReason::PartialExecute, "partial_execute"),
            (RecoveryReason::LostSession, "lost_session"),
            (RecoveryReason::StaleStageOutput, "stale_stage_output"),
            (
                RecoveryReason::DuplicatePrAmbiguity,
                "duplicate_pr_ambiguity",
            ),
            (
                RecoveryReason::ManualDecisionRequired,
                "manual_decision_required",
            ),
        ];
        assert_eq!(all.len(), 6);
        for (r, s) in all {
            assert_eq!(r.as_str(), s);
            let j = serde_json::to_string(&r).unwrap();
            assert_eq!(j, format!("\"{s}\""));
            let back: RecoveryReason = serde_json::from_str(&j).unwrap();
            assert_eq!(back, r);
        }
    }

    #[test]
    fn report_default_is_all_zero() {
        let r = PendingAttachReport::default();
        assert_eq!(r.total, 0);
        assert_eq!(r.attached, 0);
        assert_eq!(r.skipped, 0);
        assert_eq!(r.needs_attention, 0);
        assert!(r.jobs.is_empty());
    }
}
