//! Stage Runner + Plan Gate — Issue #46.
//!
//! `StageRunner` is the provider-agnostic seam that executes one
//! rendered Stage Spec and yields a `StageOutput`. `LocalStageRunner`
//! runs a `shell` stage as a local subprocess and reads the
//! agent-written `.overmind/stages/plan.json` for agent runners (the
//! agent/container spawn itself is #47). `gate_plan` maps a
//! `StageOutput` to a `GateOutcome` (Proceed / Pending / Blocked /
//! Failed) using only `status` + the Reason Code and the stage id
//! `plan` — never the runner provider. `run_plan_stage` ties it to the
//! Workpad (`planning` then the outcome) and the durable jobs row,
//! reusing #45's workflow/workpad/state seams.

#[allow(unused_imports)] // parse_stage_output/StageError are consumed by Task 4's runner code in this same module.
use crate::stage::{
    parse_stage_output, ReasonCode, ReasonKind, StageError, StageId, StageOutput, StageStatus,
};

/// The Plan Gate decision. Derived ONLY from the Stage Output's
/// `status` + Reason Code (and the blocking-follow-up override) and the
/// stage id `plan` — never from the runner provider, never from prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateOutcome {
    /// `success` and no blocking follow-up → advance toward Execute.
    Proceed,
    /// An ambiguity/choice stop condition → human decision needed.
    Pending(ReasonCode),
    /// An unsafe/unsatisfiable stop condition or a blocking follow-up.
    Blocked(ReasonCode),
    /// Absent/schema-invalid artifact or a status/code contract
    /// violation → fail closed (no forward transition).
    Failed(ReasonCode),
}

impl GateOutcome {
    /// The Workpad State this outcome maps to. `Proceed` enters
    /// `planning` (the Plan stage ran and the gate said go on).
    pub fn workpad_state(&self) -> &'static str {
        match self {
            GateOutcome::Proceed => "planning",
            GateOutcome::Pending(_) => "pending",
            GateOutcome::Blocked(_) => "blocked",
            GateOutcome::Failed(_) => "failed",
        }
    }

    /// The Reason Code wire string for the Workpad, or `None` when
    /// proceeding (no reason on a clean advance).
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            GateOutcome::Proceed => None,
            GateOutcome::Pending(c)
            | GateOutcome::Blocked(c)
            | GateOutcome::Failed(c) => Some(c.as_str()),
        }
    }
}

/// Pure Plan Gate: map a parsed Stage Output to a `GateOutcome`. No
/// I/O. The only decision authority for the Plan stage.
///
/// Rules (fail closed):
/// 1. The artifact must be a Plan artifact (`stage == plan`); else
///    `Failed(invalid_stage_output)` — a misrouted Execute/Verify
///    artifact is never silently accepted.
/// 2. A `blocking` follow-up OR any `blocks_current_job` follow-up
///    forces `Blocked(blocking_dependency_unresolved)` regardless of
///    `status` — a blocking dependency is unresolved by definition.
/// 3. `success` requires `error == null`; else contract violation.
/// 4. `pending`/`blocked` require `error` present AND `error.code`'s
///    `kind()` to match the status family; else contract violation.
/// 5. `failed` requires `error` present; its code is reported as-is.
///
/// Any contract violation → `Failed(invalid_stage_output)`.
pub fn gate_plan(o: &StageOutput) -> GateOutcome {
    // Rule 1: id-based validation (never provider-based).
    if o.stage != StageId::Plan {
        return GateOutcome::Failed(ReasonCode::InvalidStageOutput);
    }
    // Rule 2: a blocking follow-up overrides everything.
    if o
        .follow_up_requests
        .iter()
        .any(|f| f.kind == crate::stage::FollowUpKind::Blocking || f.blocks_current_job)
    {
        return GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved);
    }
    match o.status {
        StageStatus::Success => {
            // Rule 3: success must carry no error.
            if o.error.is_some() {
                GateOutcome::Failed(ReasonCode::InvalidStageOutput)
            } else {
                GateOutcome::Proceed
            }
        }
        StageStatus::Pending => match &o.error {
            // Rule 4: pending requires a pending-family code.
            Some(e) if e.code.kind() == ReasonKind::Pending => {
                GateOutcome::Pending(e.code)
            }
            _ => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
        StageStatus::Blocked => match &o.error {
            // Rule 4: blocked requires a blocked-family code.
            Some(e) if e.code.kind() == ReasonKind::Blocked => {
                GateOutcome::Blocked(e.code)
            }
            _ => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
        StageStatus::Failed => match &o.error {
            // Rule 5: failed reports its own code as-is.
            Some(e) => GateOutcome::Failed(e.code),
            None => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    use crate::stage::{
        FollowUpKind, FollowUpRequest, ReasonCode, StageError, StageId, StageOutput, StageStatus,
    };

    fn out(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Plan,
            status,
            summary: "s".into(),
            evidence: vec![],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: code.map(|c| StageError {
                code: c,
                message: "m".into(),
            }),
        }
    }

    #[test]
    fn success_with_no_blocking_follow_up_proceeds() {
        let g = gate_plan(&out(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Proceed);
    }

    #[test]
    fn success_with_blocking_follow_up_is_blocked_dependency() {
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99 first".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        let g = gate_plan(&o);
        assert_eq!(
            g,
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn success_with_blocks_current_job_flag_only_is_also_blocked() {
        let mut o = out(StageStatus::Success, None);
        // kind non_blocking but blocks_current_job true → still blocked.
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "y".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn pending_with_a_pending_code_is_pending_with_that_code() {
        for c in [
            ReasonCode::AmbiguousRequirements,
            ReasonCode::DestructiveCommandApprovalRequired,
            ReasonCode::TestFailureNeedsProductDecision,
            ReasonCode::ImplementationChoiceRequired,
            ReasonCode::TemporaryExternalAccessNeeded,
        ] {
            let g = gate_plan(&out(StageStatus::Pending, Some(c)));
            assert_eq!(g, GateOutcome::Pending(c), "{c:?}");
        }
    }

    #[test]
    fn blocked_with_a_blocked_code_is_blocked_with_that_code() {
        for c in [
            ReasonCode::InvalidWorkflow,
            ReasonCode::MissingRequiredSecret,
            ReasonCode::MissingAccountOrCredential,
            ReasonCode::BlockingDependencyUnresolved,
            ReasonCode::RepoPolicyDenied,
            ReasonCode::IssueNoLongerReadyForAgent,
            ReasonCode::ActiveOvermindPrExists,
        ] {
            let g = gate_plan(&out(StageStatus::Blocked, Some(c)));
            assert_eq!(g, GateOutcome::Blocked(c), "{c:?}");
        }
    }

    #[test]
    fn pending_without_an_error_code_is_invalid_stage_output() {
        let g = gate_plan(&out(StageStatus::Pending, None));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn blocked_with_a_pending_code_is_a_contract_violation() {
        // status=blocked but code is from the pending set → fail closed.
        let g = gate_plan(&out(
            StageStatus::Blocked,
            Some(ReasonCode::AmbiguousRequirements),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn pending_with_a_blocked_code_is_a_contract_violation() {
        let g = gate_plan(&out(
            StageStatus::Pending,
            Some(ReasonCode::RepoPolicyDenied),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn success_with_a_non_null_error_is_a_contract_violation() {
        let g = gate_plan(&out(
            StageStatus::Success,
            Some(ReasonCode::AmbiguousRequirements),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn status_failed_is_failed_with_its_code() {
        let g = gate_plan(&out(
            StageStatus::Failed,
            Some(ReasonCode::InvalidStageOutput),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn wrong_stage_id_is_invalid_stage_output_even_if_success() {
        let mut o = out(StageStatus::Success, None);
        o.stage = StageId::Execute; // a misrouted Execute artifact
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }

    #[test]
    fn gate_outcome_workpad_state_and_reason_mapping() {
        assert_eq!(GateOutcome::Proceed.workpad_state(), "planning");
        assert_eq!(GateOutcome::Proceed.reason(), None);
        assert_eq!(
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements).workpad_state(),
            "pending"
        );
        assert_eq!(
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements).reason(),
            Some("ambiguous_requirements")
        );
        assert_eq!(
            GateOutcome::Blocked(ReasonCode::RepoPolicyDenied).workpad_state(),
            "blocked"
        );
        assert_eq!(
            GateOutcome::Failed(ReasonCode::InvalidStageOutput).workpad_state(),
            "failed"
        );
        assert_eq!(
            GateOutcome::Failed(ReasonCode::InvalidStageOutput).reason(),
            Some("invalid_stage_output")
        );
    }
}
