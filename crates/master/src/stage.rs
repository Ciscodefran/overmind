//! Stage Output — Issue #46.
//!
//! The single, schema-validated structured contract a stage produces at
//! `.overmind/stages/<stage>.json`. Exactly the eight PRD #40 fields
//! (`stage`, `status`, `summary`, `evidence`, `next_action`,
//! `follow_up_requests`, `workpad_update`, `error`); unknown top-level
//! fields are rejected (`deny_unknown_fields`). The pending/blocked
//! Reason Code is carried in the typed `error` field, never threaded
//! through the generic `workpad_update`. State transitions derive only
//! from `status` + `error.code`, never from a provider or from prose.
//! See the "Canonical Stage Output contract" section of
//! `docs/superpowers/plans/2026-05-17-issue-46-stage-runner-plan-gate.md`.

use serde::{Deserialize, Serialize};

/// The single `failed` Reason Code this slice introduces: an absent or
/// schema-invalid Stage Output. Documented in CONTEXT.md.
pub const INVALID_STAGE_OUTPUT: &str = "invalid_stage_output";

/// Which stage produced the artifact. The gate asserts a Plan artifact
/// is `Plan`; a misrouted Execute/Verify artifact is a hard failure,
/// never a silent accept. Validated by id, never by provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageId {
    Plan,
    Execute,
    Verify,
    /// Phase 2f (#151) Independent Review Stage — runs after `verify`
    /// and before merge eligibility. Produces a normalized review verdict
    /// (`approved | revise | failed | pending`); routing into the merge
    /// queue / follow-up cycle / needs-human escalation is handled by the
    /// pure `review_stage::route_after_review`.
    Review,
    /// Phase 2f (#153) Master Merge Stage — declared in the workflow
    /// with `runner: master`. The master executes this stage in-process
    /// via `master_merge_stage::try_drain_one`; it never enters the
    /// lane/container dispatch path (AC1: agent containers never
    /// receive merge-capable credentials).
    Merge,
}

/// The structured verdict. State transitions derive ONLY from this
/// plus the typed Reason Code — never from a provider or from prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageStatus {
    Success,
    Pending,
    Blocked,
    Failed,
}

/// Which status family a Reason Code belongs to. The Plan Gate rejects
/// a code whose `kind()` does not match the Stage Output's `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonKind {
    Pending,
    Blocked,
    Failed,
}

/// The closed Reason Code set (PRD #40 pending/blocked sets + the
/// #46-introduced `invalid_stage_output` failed code). Serialized as
/// snake_case; an unknown string is a parse error (closed set).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    // pending set
    AmbiguousRequirements,
    DestructiveCommandApprovalRequired,
    TestFailureNeedsProductDecision,
    ImplementationChoiceRequired,
    TemporaryExternalAccessNeeded,
    // blocked set
    InvalidWorkflow,
    MissingRequiredSecret,
    MissingAccountOrCredential,
    BlockingDependencyUnresolved,
    RepoPolicyDenied,
    IssueNoLongerReadyForAgent,
    ActiveOvermindPrExists,
    // failed set (#46-introduced)
    InvalidStageOutput,
    // failed set (#86-introduced) — a follow-up request failed the
    // semantic contract enforced by `follow_up_validation`. The typed
    // sub-reason (empty_title / empty_body / unsafe_label /
    // malformed_dependency_hint / unknown_kind) is carried in the
    // Stage Output's `error.message` so operators see the specific
    // problem without losing the gate-level typed code.
    InvalidFollowUpRequest,
}

impl ReasonCode {
    /// The status family this code belongs to. The single source of
    /// truth the gate uses to reject a code/status mismatch.
    pub fn kind(&self) -> ReasonKind {
        match self {
            ReasonCode::AmbiguousRequirements
            | ReasonCode::DestructiveCommandApprovalRequired
            | ReasonCode::TestFailureNeedsProductDecision
            | ReasonCode::ImplementationChoiceRequired
            | ReasonCode::TemporaryExternalAccessNeeded => ReasonKind::Pending,
            ReasonCode::InvalidWorkflow
            | ReasonCode::MissingRequiredSecret
            | ReasonCode::MissingAccountOrCredential
            | ReasonCode::BlockingDependencyUnresolved
            | ReasonCode::RepoPolicyDenied
            | ReasonCode::IssueNoLongerReadyForAgent
            | ReasonCode::ActiveOvermindPrExists => ReasonKind::Blocked,
            ReasonCode::InvalidStageOutput | ReasonCode::InvalidFollowUpRequest => {
                ReasonKind::Failed
            }
        }
    }

    /// The wire string (same as the serde representation). Used for the
    /// Workpad `reason` field and the CLI/e2e assertions.
    pub fn as_str(&self) -> &'static str {
        match self {
            ReasonCode::AmbiguousRequirements => "ambiguous_requirements",
            ReasonCode::DestructiveCommandApprovalRequired => {
                "destructive_command_approval_required"
            }
            ReasonCode::TestFailureNeedsProductDecision => "test_failure_needs_product_decision",
            ReasonCode::ImplementationChoiceRequired => "implementation_choice_required",
            ReasonCode::TemporaryExternalAccessNeeded => "temporary_external_access_needed",
            ReasonCode::InvalidWorkflow => "invalid_workflow",
            ReasonCode::MissingRequiredSecret => "missing_required_secret",
            ReasonCode::MissingAccountOrCredential => "missing_account_or_credential",
            ReasonCode::BlockingDependencyUnresolved => "blocking_dependency_unresolved",
            ReasonCode::RepoPolicyDenied => "repo_policy_denied",
            ReasonCode::IssueNoLongerReadyForAgent => "issue_no_longer_ready_for_agent",
            ReasonCode::ActiveOvermindPrExists => "active_overmind_pr_exists",
            ReasonCode::InvalidStageOutput => "invalid_stage_output",
            ReasonCode::InvalidFollowUpRequest => "invalid_follow_up_request",
        }
    }
}

/// The typed pending/blocked/failed cause. Carried in the Stage
/// Output's dedicated `error` field — NOT threaded through the generic
/// `workpad_update`. See the contract section of the #46 plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageError {
    pub code: ReasonCode,
    pub message: String,
}

/// `blocking` blocks the current job; `non_blocking` does not. #46 only
/// parses these; creating the follow-up issue is #43.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpKind {
    Blocking,
    NonBlocking,
}

/// The workflow-extensibility follow-up request shape. Parsed only in
/// #46; a `blocking` request (or `blocks_current_job`) forces the Plan
/// Gate to `blocked`/`blocking_dependency_unresolved`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUpRequest {
    pub kind: FollowUpKind,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub blocks_current_job: bool,
}

/// The canonical Stage Output: exactly the eight PRD #40 fields, no
/// more and no fewer (`deny_unknown_fields`; every field is
/// required-present — no `#[serde(default)]`). `error` is a required
/// field whose value may be JSON `null` (a `success` output carries
/// `"error": null`, not an absent key). `evidence`/`follow_up_requests`
/// are required-present (`[]` when empty); `workpad_update` is the PRD's
/// generic `{}` kept opaque (required-present, advisory only — never
/// drives a transition).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageOutput {
    pub stage: StageId,
    pub status: StageStatus,
    pub summary: String,
    pub evidence: Vec<String>,
    pub next_action: String,
    pub follow_up_requests: Vec<FollowUpRequest>,
    pub workpad_update: serde_json::Value,
    pub error: Option<StageError>,
}

/// Parse a Stage Output JSON string. Any deviation (not JSON, unknown
/// top-level field, unknown enum string, missing required field) is an
/// `Err(String)` the caller maps to `invalid_stage_output`. This is the
/// only Stage Output parser — pure, no I/O, no provider awareness.
///
/// All 8 PRD fields are required-present. Because serde treats absent
/// `Option` fields as `None` by default, we pre-check that every key is
/// present in the JSON object before delegating to serde's typed
/// deserialization. This is the only place that enforces the
/// "required-present, no serde(default)" contract.
pub fn parse_stage_output(text: &str) -> Result<StageOutput, String> {
    // Pre-check: parse as a raw JSON object and verify all 8 required
    // keys are present. An absent key is schema-invalid even for Option
    // fields (e.g. `error` must appear as `"error": null`, not be absent).
    let raw: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    const REQUIRED: &[&str] = &[
        "stage",
        "status",
        "summary",
        "evidence",
        "next_action",
        "follow_up_requests",
        "workpad_update",
        "error",
    ];
    if let Some(obj) = raw.as_object() {
        for key in REQUIRED {
            if !obj.contains_key(*key) {
                return Err(format!("missing field `{key}` at line 1 column 1"));
            }
        }
    }
    serde_json::from_str::<StageOutput>(text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod stage_tests {
    use super::*;

    const SUCCESS: &str = r#"{
        "stage": "plan",
        "status": "success",
        "summary": "Plan ready.",
        "evidence": ["src/foo.rs:1", "issue acceptance criteria mapped"],
        "next_action": "proceed to execute",
        "follow_up_requests": [],
        "workpad_update": {},
        "error": null
    }"#;

    #[test]
    fn parses_the_eight_fields_and_typed_enums() {
        let o = parse_stage_output(SUCCESS).expect("valid success output");
        assert_eq!(o.stage, StageId::Plan);
        assert_eq!(o.status, StageStatus::Success);
        assert_eq!(o.summary, "Plan ready.");
        assert_eq!(o.evidence.len(), 2);
        assert_eq!(o.next_action, "proceed to execute");
        assert!(o.follow_up_requests.is_empty());
        assert!(o.workpad_update.is_object());
        assert!(o.error.is_none());
    }

    #[test]
    fn rejects_unknown_top_level_field() {
        let bad = r#"{"stage":"plan","status":"success","summary":"s",
            "evidence":[],"next_action":"n","follow_up_requests":[],
            "workpad_update":{},"error":null,"sneaky":1}"#;
        let err = parse_stage_output(bad).expect_err("unknown field rejected");
        assert!(err.contains("sneaky"), "names the field: {err}");
    }

    #[test]
    fn rejects_non_json_with_friendly_message() {
        let err = parse_stage_output("not json at all").expect_err("not json");
        assert!(!err.is_empty());
        let err2 = parse_stage_output("{").expect_err("truncated json");
        assert!(!err2.is_empty());
    }

    #[test]
    fn status_and_stage_enums_round_trip_lowercase() {
        assert_eq!(
            serde_json::to_value(StageStatus::Pending).unwrap(),
            serde_json::json!("pending")
        );
        assert_eq!(
            serde_json::to_value(StageId::Verify).unwrap(),
            serde_json::json!("verify")
        );
        let s: StageStatus = serde_json::from_value(serde_json::json!("blocked")).unwrap();
        assert_eq!(s, StageStatus::Blocked);
    }

    #[test]
    fn stage_id_review_serializes_lowercase() {
        // Phase 2f (#151): the Review stage shares the existing
        // lowercase serde wire vocabulary used by plan/execute/verify.
        let id = StageId::Review;
        let s = serde_json::to_string(&id).unwrap();
        assert_eq!(s, "\"review\"");
        let back: StageId = serde_json::from_str("\"review\"").unwrap();
        assert_eq!(back, StageId::Review);
    }

    #[test]
    fn stage_id_merge_serializes_lowercase() {
        // Phase 2f (#153): the Master Merge Stage shares the existing
        // lowercase serde wire vocabulary used by plan/execute/verify/
        // review.
        let id = StageId::Merge;
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"merge\"");
        let back: StageId = serde_json::from_str("\"merge\"").unwrap();
        assert_eq!(back, StageId::Merge);
    }

    #[test]
    fn reason_code_serializes_snake_case_and_classifies() {
        assert_eq!(
            serde_json::to_value(ReasonCode::AmbiguousRequirements).unwrap(),
            serde_json::json!("ambiguous_requirements")
        );
        assert_eq!(
            serde_json::to_value(ReasonCode::BlockingDependencyUnresolved).unwrap(),
            serde_json::json!("blocking_dependency_unresolved")
        );
        assert_eq!(
            serde_json::to_value(ReasonCode::InvalidStageOutput).unwrap(),
            serde_json::json!("invalid_stage_output")
        );
        // The five pending codes classify as Pending.
        for c in [
            ReasonCode::AmbiguousRequirements,
            ReasonCode::DestructiveCommandApprovalRequired,
            ReasonCode::TestFailureNeedsProductDecision,
            ReasonCode::ImplementationChoiceRequired,
            ReasonCode::TemporaryExternalAccessNeeded,
        ] {
            assert_eq!(c.kind(), ReasonKind::Pending, "{c:?} is a pending code");
        }
        // The seven blocked codes classify as Blocked.
        for c in [
            ReasonCode::InvalidWorkflow,
            ReasonCode::MissingRequiredSecret,
            ReasonCode::MissingAccountOrCredential,
            ReasonCode::BlockingDependencyUnresolved,
            ReasonCode::RepoPolicyDenied,
            ReasonCode::IssueNoLongerReadyForAgent,
            ReasonCode::ActiveOvermindPrExists,
        ] {
            assert_eq!(c.kind(), ReasonKind::Blocked, "{c:?} is a blocked code");
        }
        assert_eq!(ReasonCode::InvalidStageOutput.kind(), ReasonKind::Failed);
        assert_eq!(INVALID_STAGE_OUTPUT, "invalid_stage_output");
        assert_eq!(
            ReasonCode::InvalidStageOutput.as_str(),
            INVALID_STAGE_OUTPUT
        );
        // #86 added the typed code for malformed follow-up requests
        // (failed family, wire `invalid_follow_up_request`).
        assert_eq!(
            serde_json::to_value(ReasonCode::InvalidFollowUpRequest).unwrap(),
            serde_json::json!("invalid_follow_up_request")
        );
        assert_eq!(
            ReasonCode::InvalidFollowUpRequest.kind(),
            ReasonKind::Failed
        );
        assert_eq!(
            ReasonCode::InvalidFollowUpRequest.as_str(),
            "invalid_follow_up_request"
        );
    }

    #[test]
    fn parses_pending_with_error_code_and_follow_ups() {
        let s = r#"{
            "stage":"plan","status":"pending","summary":"ambiguous",
            "evidence":[],"next_action":"ask product",
            "follow_up_requests":[
              {"kind":"non_blocking","title":"clarify scope","body":"...",
               "labels":["question"],"blocks_current_job":false}],
            "workpad_update":{"note":"needs decision"},
            "error":{"code":"ambiguous_requirements","message":"3 reqs conflict"}
        }"#;
        let o = parse_stage_output(s).expect("valid pending output");
        assert_eq!(o.status, StageStatus::Pending);
        let e = o.error.as_ref().expect("pending carries error");
        assert_eq!(e.code, ReasonCode::AmbiguousRequirements);
        assert_eq!(e.message, "3 reqs conflict");
        assert_eq!(o.follow_up_requests.len(), 1);
        let f = &o.follow_up_requests[0];
        assert_eq!(f.kind, FollowUpKind::NonBlocking);
        assert!(!f.blocks_current_job);
        assert_eq!(f.title, "clarify scope");
        assert_eq!(f.labels, vec!["question".to_string()]);
        assert_eq!(
            o.workpad_update["note"],
            serde_json::json!("needs decision")
        );
    }

    #[test]
    fn unknown_reason_code_string_is_a_parse_error() {
        let s = r#"{"stage":"plan","status":"blocked","summary":"s",
            "evidence":[],"next_action":"n","follow_up_requests":[],
            "workpad_update":{},
            "error":{"code":"not_a_real_code","message":"m"}}"#;
        let err = parse_stage_output(s).expect_err("unknown reason code");
        assert!(!err.is_empty());
    }

    #[test]
    fn follow_up_with_empty_labels_and_blocking_kind() {
        // `labels` is a required field (no serde default); an empty
        // follow-up carries `"labels": []` explicitly.
        let s = r#"{"stage":"plan","status":"blocked","summary":"s",
            "evidence":[],"next_action":"n",
            "follow_up_requests":[{"kind":"blocking","title":"dep",
              "body":"ship #99 first","labels":[],"blocks_current_job":true}],
            "workpad_update":{},
            "error":{"code":"blocking_dependency_unresolved","message":"dep"}}"#;
        let o = parse_stage_output(s).expect("valid");
        let f = &o.follow_up_requests[0];
        assert_eq!(f.kind, FollowUpKind::Blocking);
        assert!(f.blocks_current_job);
        assert!(f.labels.is_empty(), "explicit empty labels parse as empty");
    }

    #[test]
    fn missing_a_required_field_is_a_parse_error() {
        // Omitting any of the 8 fields (here `error`) is schema-invalid
        // — no serde default fills it.
        let s = r#"{"stage":"plan","status":"success","summary":"s",
            "evidence":[],"next_action":"n","follow_up_requests":[],
            "workpad_update":{}}"#;
        let err = parse_stage_output(s).expect_err("missing error field");
        assert!(!err.is_empty());
    }

    #[test]
    fn follow_up_missing_labels_is_a_parse_error() {
        // `labels` is required-present on every FollowUpRequest.
        let s = r#"{"stage":"plan","status":"blocked","summary":"s",
            "evidence":[],"next_action":"n",
            "follow_up_requests":[{"kind":"blocking","title":"dep",
              "body":"ship #99 first","blocks_current_job":true}],
            "workpad_update":{},
            "error":{"code":"blocking_dependency_unresolved","message":"dep"}}"#;
        let err = parse_stage_output(s).expect_err("follow-up missing labels");
        assert!(!err.is_empty());
    }
}
