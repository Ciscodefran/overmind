//! Auto-merge Dry-Run — Issue #89.
//!
//! Policy-gated, OBSERVATION-ONLY evaluator that consumes #88's
//! `MergeReadinessEvidence` and explicit `PolicyInputs` and returns
//! a closed `DryRunVerdict`. NEVER calls `gh pr merge`. Missing
//! policy → missing evidence (`PolicyMissing` verdict), never
//! permission to proceed.
//!
//! Phase 2 stays maintainer-owned: this is a dry-run by contract.
//! A future slice may layer real auto-merge on top, but #89 itself
//! cannot perform the merge.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum DryRunVerdict {
    Eligible,
    NotEligible { reasons: Vec<NotEligibleReason> },
    PolicyMissing { classes: Vec<MissingPolicyClass> },
}

impl DryRunVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            DryRunVerdict::Eligible => "eligible",
            DryRunVerdict::NotEligible { .. } => "not_eligible",
            DryRunVerdict::PolicyMissing { .. } => "policy_missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "details", rename_all = "snake_case")]
pub enum NotEligibleReason {
    ValidationFailed,
    RequiredCheckMissing { check: String },
    ReviewApprovalNotObserved,
    RollbackPlanIncomplete,
    RiskUnacceptable { detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingPolicyClass {
    RequiredChecksList,
    ApprovalRules,
    RollbackPlan,
    AuditLogTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRules {
    pub min_approvals: u32,
    pub from_codeowners_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackExpectations {
    pub require_rollback_note: bool,
    pub require_revert_command: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyInputs {
    pub required_checks: Vec<String>,
    pub approval_rules: ApprovalRules,
    pub rollback_expectations: RollbackExpectations,
    pub audit_log_target: String,
}

impl PolicyInputs {
    #[cfg(test)]
    pub fn for_test() -> Self {
        Self {
            required_checks: vec!["lint + cargo + cidr".into()],
            approval_rules: ApprovalRules {
                min_approvals: 1,
                from_codeowners_only: false,
            },
            rollback_expectations: RollbackExpectations {
                require_rollback_note: true,
                require_revert_command: false,
            },
            audit_log_target: "github://Ciscodefran/overmind/audit-merge".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DryRunAudit {
    pub verdict: DryRunVerdict,
    pub evidence_status: crate::merge_readiness_evidence::MergeReadinessStatus,
    pub evaluator_at: String,
    pub policy_provided: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_hash: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_verdict_serializes_snake_case_with_typed_reasons() {
        let v = DryRunVerdict::Eligible;
        assert!(serde_json::to_string(&v).unwrap().contains("eligible"));
        let v = DryRunVerdict::NotEligible {
            reasons: vec![
                NotEligibleReason::ValidationFailed,
                NotEligibleReason::RequiredCheckMissing { check: "x".into() },
            ],
        };
        let s = serde_json::to_string(&v).unwrap();
        assert!(s.contains("not_eligible"));
        assert!(s.contains("validation_failed"));
        assert!(s.contains("required_check_missing"));
        assert!(s.contains("\"check\":\"x\""));
    }

    #[test]
    fn policy_inputs_round_trips() {
        let p = PolicyInputs::for_test();
        let s = serde_json::to_string(&p).unwrap();
        let back: PolicyInputs = serde_json::from_str(&s).unwrap();
        assert_eq!(back, p);
        // deny_unknown_fields.
        let bad = format!("{}{}", &s[..s.len() - 1], r#","sneaky":1}"#);
        assert!(serde_json::from_str::<PolicyInputs>(&bad).is_err());
    }

    #[test]
    fn audit_round_trips_with_optional_policy_hash() {
        let a = DryRunAudit {
            verdict: DryRunVerdict::PolicyMissing {
                classes: vec![MissingPolicyClass::RequiredChecksList],
            },
            evidence_status: crate::merge_readiness_evidence::MergeReadinessStatus::PolicyMissing,
            evaluator_at: "2026-05-25T00:00:00.000Z".into(),
            policy_provided: false,
            policy_hash: None,
        };
        let s = serde_json::to_string(&a).unwrap();
        assert!(!s.contains("policy_hash")); // skip-if-none.
        let back: DryRunAudit = serde_json::from_str(&s).unwrap();
        assert_eq!(back, a);
    }
}
