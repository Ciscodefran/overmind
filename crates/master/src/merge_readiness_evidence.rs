//! Merge Readiness Evidence — Issue #88.
//!
//! Structured PR-body evidence the master records on every Phase-2
//! Overmind PR so a future policy-evaluator (#89) can decide auto-
//! merge eligibility. Phase 2 is STRICTLY observation + rendering —
//! this module never calls `gh pr merge` and never gates the existing
//! PR-create path. Missing policy inputs are reported as MISSING
//! EVIDENCE (status = `policy_missing`), NEVER as permission to merge.

use serde::{Deserialize, Serialize};

/// (#88) The closed merge-readiness verdict. Three variants:
/// - `Ready`: every observed input satisfied — would be eligible IF
///   the policy evaluator (#89) ran. Phase 2 still does NOT merge.
/// - `NotReady`: validation failed, a required check is missing, or
///   the Stage Outputs are incomplete.
/// - `PolicyMissing`: one or more required policy inputs are absent
///   from the evidence. Operators see this as "missing evidence",
///   never as permission to proceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeReadinessStatus {
    Ready,
    NotReady,
    PolicyMissing,
}

impl MergeReadinessStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            MergeReadinessStatus::Ready => "ready",
            MergeReadinessStatus::NotReady => "not_ready",
            MergeReadinessStatus::PolicyMissing => "policy_missing",
        }
    }
}

/// (#88) Audit identifiers — the Stage-Output-independent metadata
/// that pinpoints WHICH job + attempt + branch + (eventual) PR the
/// evidence was generated from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditIdentifiers {
    pub job_id: String,
    pub attempt_id: String,
    pub branch_name: String,
    /// `None` at PR-creation time (the number is assigned by GitHub
    /// AFTER the PR is opened). The PR body is composed BEFORE the
    /// gh API call, so this stays `None` in the rendered body for
    /// the initial create.
    pub pr_number: Option<u64>,
    pub workflow_ref: String,
    pub workflow_hash: String,
}

/// (#88) The structured merge-readiness evidence the PR Body carries
/// inside its "## Overmind Evidence" section. A future policy
/// evaluator (#89) consumes this from the fenced JSON block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeReadinessEvidence {
    pub status: MergeReadinessStatus,
    /// Verify-stage check observations — derived from the verify
    /// Stage Output's `evidence` Vec, filtering lines that look like
    /// "check-passed: ..." / "required-check: ...". Empty Vec means
    /// no observable checks were reported.
    pub required_checks_observed: Vec<String>,
    /// One-line summary of the verify stage status (e.g., "success",
    /// "failed", "pending"). Used by #89 to gate eligibility on the
    /// validation outcome.
    pub validation_status: String,
    /// Placeholder text noting that review/approval observation is
    /// deferred to #89. Always `"not-observed (#89 will populate)"`.
    pub review_approval_placeholder: String,
    /// Risk summary pulled from execute stage's `risk-notes:` lines.
    /// Empty → `"none reported"`.
    pub risk_summary: String,
    /// Rollback note pulled from execute stage's `rollback-note:`
    /// lines. Empty → `"not provided"`.
    pub rollback_note: String,
    /// Policy inputs that are REQUIRED for #89's evaluator but are
    /// not yet observable in the evidence. Phase 2 always carries
    /// all four classes here (see D6 of the plan):
    /// `required_checks_list`, `approval_rules`, `rollback_plan`,
    /// `audit_log_target`. AC5 — these are MISSING EVIDENCE, never
    /// permission to merge.
    pub missing_policy_inputs: Vec<String>,
    /// Audit metadata identifying this evidence's source.
    pub audit: AuditIdentifiers,
}

impl MergeReadinessEvidence {
    /// (#88) Default test fixture — all-missing-policy-inputs +
    /// PolicyMissing status. Used by callers that don't compute a
    /// real evidence value (e.g., unit tests for unrelated PR-body
    /// surfaces).
    #[cfg(test)]
    pub fn for_test() -> Self {
        Self {
            status: MergeReadinessStatus::PolicyMissing,
            required_checks_observed: vec![],
            validation_status: "verify=unknown".into(),
            review_approval_placeholder: "not-observed (#89 will populate)".into(),
            risk_summary: "none reported".into(),
            rollback_note: "not provided".into(),
            missing_policy_inputs: vec![
                "required_checks_list".into(),
                "approval_rules".into(),
                "rollback_plan".into(),
                "audit_log_target".into(),
            ],
            audit: AuditIdentifiers {
                job_id: "job-test".into(),
                attempt_id: "job-test-1".into(),
                branch_name: "overmind/issue-test".into(),
                pr_number: None,
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_serializes_snake_case() {
        assert_eq!(
            serde_json::to_value(MergeReadinessStatus::Ready).unwrap(),
            serde_json::json!("ready")
        );
        assert_eq!(
            serde_json::to_value(MergeReadinessStatus::NotReady).unwrap(),
            serde_json::json!("not_ready")
        );
        assert_eq!(
            serde_json::to_value(MergeReadinessStatus::PolicyMissing).unwrap(),
            serde_json::json!("policy_missing")
        );
        assert_eq!(MergeReadinessStatus::Ready.as_str(), "ready");
        assert_eq!(MergeReadinessStatus::NotReady.as_str(), "not_ready");
        assert_eq!(
            MergeReadinessStatus::PolicyMissing.as_str(),
            "policy_missing"
        );
    }

    #[test]
    fn evidence_struct_round_trips_through_json() {
        let e = MergeReadinessEvidence {
            status: MergeReadinessStatus::NotReady,
            required_checks_observed: vec!["lint + cargo + cidr".into()],
            validation_status: "verify=failed".into(),
            review_approval_placeholder: "not-observed (#89 will populate)".into(),
            risk_summary: "shellcheck pending".into(),
            rollback_note: "git revert HEAD".into(),
            missing_policy_inputs: vec!["approval_rules".into()],
            audit: AuditIdentifiers {
                job_id: "job-88".into(),
                attempt_id: "job-88-1".into(),
                branch_name: "overmind/issue-88".into(),
                pr_number: Some(95),
                workflow_ref: "OVERMIND_WORKFLOW.md@cafe".into(),
                workflow_hash: "cafecafe".into(),
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: MergeReadinessEvidence = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);
        // deny_unknown_fields rejects extras.
        let bad = format!("{}{}", &s[..s.len() - 1], r#","sneaky":1}"#);
        assert!(serde_json::from_str::<MergeReadinessEvidence>(&bad).is_err());
    }

    #[test]
    fn for_test_fixture_is_policy_missing_with_all_four_classes() {
        let e = MergeReadinessEvidence::for_test();
        assert_eq!(e.status, MergeReadinessStatus::PolicyMissing);
        assert_eq!(e.missing_policy_inputs.len(), 4);
        assert!(e
            .missing_policy_inputs
            .iter()
            .any(|m| m == "required_checks_list"));
        assert!(e
            .missing_policy_inputs
            .iter()
            .any(|m| m == "approval_rules"));
        assert!(e.missing_policy_inputs.iter().any(|m| m == "rollback_plan"));
        assert!(e
            .missing_policy_inputs
            .iter()
            .any(|m| m == "audit_log_target"));
    }
}
