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

use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};

/// PURE (D4): the FAIL-CLOSED operator-attention gate. Returns `false`
/// ONLY for the provably-clean steady state (a normally proceeding or
/// finished job); `true` for EVERY other reconciliation posture so the
/// `(Requeue,Requeue,Crashed/Retryable,…)` rows that yield
/// `partial_execute`/`stale_stage_output` (AC1) are NOT skipped
/// (adversarial CRITICAL-1). Rendering an informational guide for a
/// recovering job is fail-safe; withholding one when needed is not.
pub fn needs_pending_attach(
    decision: ReconciliationDecision,
    recovery: RecoveryAction,
    lane: LaneState,
    claim: JobClaimState,
) -> bool {
    use JobClaimState as C;
    use LaneState as L;
    use ReconciliationDecision as D;
    use RecoveryAction as R;
    let clean = matches!(decision, D::Proceed | D::Done)
        && matches!(recovery, R::None)
        && matches!(lane, L::Running | L::Pending | L::Done)
        && matches!(claim, C::Active | C::Pending | C::PrOpened | C::Done);
    !clean
}

/// PURE (D3): total deterministic first-match recovery-reason
/// classifier. The fail-closed `_` arm is `ManualDecisionRequired` —
/// the safest default (a human must decide). NO panic, NO I/O.
pub fn classify_recovery_reason(
    decision: ReconciliationDecision,
    recovery: RecoveryAction,
    lane: LaneState,
    claim: JobClaimState,
) -> RecoveryReason {
    use JobClaimState as C;
    use LaneState as L;
    use RecoveryAction as R;
    match (decision, recovery, lane, claim) {
        // #75 stale stage output: the trust pass requeues a superseded
        // artifact (decision=Requeue, recovery=Requeue, lane=Retryable).
        (_, R::Requeue, L::Retryable, _) => RecoveryReason::StaleStageOutput,
        // #74 lost worker session / lost lane: unknown state, manual
        // attach required (lane=AttachNeeded + recovery=AttachManually).
        (_, R::AttachManually, L::AttachNeeded, _) => RecoveryReason::LostSession,
        // #74 partial execute / container crash mid-stage: a
        // requeue-able or stuck crash shape.
        (_, _, L::Crashed, _) | (_, _, L::Stuck, _) => RecoveryReason::PartialExecute,
        // #73 ambiguous restart: the crash-shaped DB/Workpad divergence
        // (claim_state Ambiguous, no narrower lane signal).
        (_, _, _, C::Ambiguous) => RecoveryReason::AmbiguousRestart,
        // #77-family duplicate-PR ambiguity surfaced as a Blocked
        // decision on a pr_opened claim.
        (ReconciliationDecision::Blocked, _, _, C::PrOpened) => {
            RecoveryReason::DuplicatePrAmbiguity
        }
        // Fail-closed catch-all: an explicit operator decision
        // (cancel / mark_failed / attach with no narrower signal).
        _ => RecoveryReason::ManualDecisionRequired,
    }
}

/// PURE (D5, AC4): operator action guidance keyed on the closed
/// `RecoveryAction`. Distinguishes every wait/retry, resume-same-worker,
/// requeue, attach-manually, cancel, mark-failed, none path.
pub fn action_guidance(recovery: RecoveryAction) -> ActionGuidance {
    use RecoveryAction as R;
    match recovery {
        R::None => ActionGuidance {
            next_safe_action: "No recovery action required; observe and let the job proceed.",
            blocked_unsafe_actions: &["do not requeue", "do not cancel", "do not mark failed"],
        },
        R::WaitRetry => ActionGuidance {
            next_safe_action: "Wait for the automatic retry; no operator action is needed yet.",
            blocked_unsafe_actions: &[
                "do not manually requeue",
                "do not cancel",
                "do not resume the old worker",
            ],
        },
        R::ResumeSameWorker => ActionGuidance {
            next_safe_action: "Allow the existing worker to resume the current stage.",
            blocked_unsafe_actions: &[
                "do not requeue to a new worker",
                "do not cancel",
                "do not mark failed",
            ],
        },
        R::Requeue => ActionGuidance {
            next_safe_action:
                "Requeue the job to a fresh worker; the prior attempt is not reusable.",
            blocked_unsafe_actions: &[
                "do not resume the old container or session",
                "do not cancel",
                "do not mark failed",
            ],
        },
        R::AttachManually => ActionGuidance {
            next_safe_action:
                "Attach manually, inspect the linked evidence, then decide requeue or cancel.",
            blocked_unsafe_actions: &[
                "do not blind-requeue",
                "do not auto-resume",
                "do not mark failed without inspecting the evidence",
            ],
        },
        R::Cancel => ActionGuidance {
            next_safe_action: "Cancel the job; it cannot be safely recovered.",
            blocked_unsafe_actions: &["do not resume", "do not requeue", "do not retry"],
        },
        R::MarkFailed => ActionGuidance {
            next_safe_action: "Mark the job failed and triage the linked evidence.",
            blocked_unsafe_actions: &["do not auto-retry", "do not requeue", "do not resume"],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reconciliation::{
        JobClaimState as C, LaneState as L, ReconciliationDecision as D, RecoveryAction as R,
    };

    #[test]
    fn needs_pending_attach_skips_only_the_provably_clean_steady_state() {
        // The ONLY skipped shape: clean steady-state (a normally
        // proceeding/finished job). Everything else fails closed → guide.
        assert!(!needs_pending_attach(
            D::Proceed,
            R::None,
            L::Running,
            C::Active
        ));
        assert!(!needs_pending_attach(
            D::Proceed,
            R::None,
            L::Pending,
            C::Pending
        ));
        assert!(!needs_pending_attach(
            D::Proceed,
            R::None,
            L::Pending,
            C::PrOpened
        ));
        assert!(!needs_pending_attach(D::Done, R::None, L::Done, C::Done));
        // Recovery postures → guide (fail-closed). Includes the exact
        // (Requeue,Requeue,Crashed/Retryable) rows AC1's partial_execute /
        // stale_stage_output reasons need (adversarial CRITICAL-1).
        assert!(needs_pending_attach(
            D::PendingAttach,
            R::None,
            L::Running,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Blocked,
            R::None,
            L::Running,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Failed,
            R::None,
            L::Running,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Proceed,
            R::AttachManually,
            L::Running,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Requeue,
            R::Requeue,
            L::Crashed,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Requeue,
            R::Requeue,
            L::Retryable,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Proceed,
            R::None,
            L::Stuck,
            C::Active
        ));
        assert!(needs_pending_attach(
            D::Proceed,
            R::None,
            L::Running,
            C::Ambiguous
        ));
        // Totality: never panics over the full closed cross-product.
        for d in [
            D::Proceed,
            D::Resume,
            D::Requeue,
            D::PendingAttach,
            D::Blocked,
            D::Failed,
            D::Done,
        ] {
            for rec in [
                R::None,
                R::WaitRetry,
                R::ResumeSameWorker,
                R::Requeue,
                R::AttachManually,
                R::Cancel,
                R::MarkFailed,
            ] {
                for lane in [
                    L::Running,
                    L::Pending,
                    L::Crashed,
                    L::Stuck,
                    L::Done,
                    L::Failed,
                    L::Retryable,
                    L::AttachNeeded,
                ] {
                    for claim in [
                        C::Active,
                        C::Pending,
                        C::Blocked,
                        C::PrOpened,
                        C::Done,
                        C::Failed,
                        C::Stale,
                        C::Ambiguous,
                        C::RecoveryNeeded,
                    ] {
                        let _ = needs_pending_attach(d, rec, lane, claim);
                    }
                }
            }
        }
    }

    #[test]
    fn classify_recovery_reason_is_total_and_deterministic_first_match() {
        // #75 stale stage output: trust pass requeues a superseded artifact.
        assert_eq!(
            classify_recovery_reason(D::Requeue, R::Requeue, L::Retryable, C::Active),
            RecoveryReason::StaleStageOutput
        );
        // #74 lost worker session / lost lane: nothing recoverable.
        assert_eq!(
            classify_recovery_reason(
                D::PendingAttach,
                R::AttachManually,
                L::AttachNeeded,
                C::Active
            ),
            RecoveryReason::LostSession
        );
        // #74 partial execute / container crash mid-stage.
        assert_eq!(
            classify_recovery_reason(D::Requeue, R::Requeue, L::Crashed, C::Active),
            RecoveryReason::PartialExecute
        );
        assert_eq!(
            classify_recovery_reason(D::PendingAttach, R::AttachManually, L::Stuck, C::Active),
            RecoveryReason::PartialExecute
        );
        // #73 ambiguous restart: crash-shaped DB/Workpad divergence.
        assert_eq!(
            classify_recovery_reason(D::Blocked, R::AttachManually, L::Pending, C::Ambiguous),
            RecoveryReason::AmbiguousRestart
        );
        // #77-family duplicate-PR ambiguity surfaced as blocked + pr_opened.
        assert_eq!(
            classify_recovery_reason(D::Blocked, R::AttachManually, L::Pending, C::PrOpened),
            RecoveryReason::DuplicatePrAmbiguity
        );
        // fail-closed catch-all.
        assert_eq!(
            classify_recovery_reason(D::Failed, R::MarkFailed, L::Failed, C::Failed),
            RecoveryReason::ManualDecisionRequired
        );

        // Totality: never panics over the full closed cross-product.
        for d in [
            D::Proceed,
            D::Resume,
            D::Requeue,
            D::PendingAttach,
            D::Blocked,
            D::Failed,
            D::Done,
        ] {
            for rec in [
                R::None,
                R::WaitRetry,
                R::ResumeSameWorker,
                R::Requeue,
                R::AttachManually,
                R::Cancel,
                R::MarkFailed,
            ] {
                for lane in [
                    L::Running,
                    L::Pending,
                    L::Crashed,
                    L::Stuck,
                    L::Done,
                    L::Failed,
                    L::Retryable,
                    L::AttachNeeded,
                ] {
                    for claim in [
                        C::Active,
                        C::Pending,
                        C::Blocked,
                        C::PrOpened,
                        C::Done,
                        C::Failed,
                        C::Stale,
                        C::Ambiguous,
                        C::RecoveryNeeded,
                    ] {
                        let _ = classify_recovery_reason(d, rec, lane, claim);
                    }
                }
            }
        }
    }

    #[test]
    fn action_guidance_distinguishes_every_recovery_action_path() {
        for rec in [
            R::None,
            R::WaitRetry,
            R::ResumeSameWorker,
            R::Requeue,
            R::AttachManually,
            R::Cancel,
            R::MarkFailed,
        ] {
            let g = action_guidance(rec);
            assert!(!g.next_safe_action.is_empty());
            assert!(!g.blocked_unsafe_actions.is_empty());
        }
        // The six AC paths are each distinct next-safe-action text.
        let texts: Vec<&str> = [
            R::WaitRetry,
            R::ResumeSameWorker,
            R::Requeue,
            R::AttachManually,
            R::Cancel,
            R::MarkFailed,
        ]
        .iter()
        .map(|r| action_guidance(*r).next_safe_action)
        .collect();
        let mut uniq = texts.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(
            uniq.len(),
            texts.len(),
            "each RecoveryAction path must be distinct"
        );
    }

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
