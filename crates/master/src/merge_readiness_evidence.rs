//! Merge Readiness Evidence — Issue #88.
//!
//! Structured PR-body evidence the master records on every Phase-2
//! Overmind PR so a future policy-evaluator (#89) can decide auto-
//! merge eligibility. Phase 2 is STRICTLY observation + rendering —
//! this module never calls `gh pr merge` and never gates the existing
//! PR-create path. Missing policy inputs are reported as MISSING
//! EVIDENCE (status = `policy_missing`), NEVER as permission to merge.

use serde::{Deserialize, Serialize};

// (gemini G1/G2 — #89 review) Exported sentinel strings the
// downstream evaluator (`auto_merge_dry_run`) reads. Defining them
// HERE (the source-of-truth module) keeps the contract single-locus:
// any future rename ripples to all consumers via the constant, NOT
// via parallel hardcoded magic strings. Per the plan==code discipline
// surfaced in #89 G1/G2.

/// The default `risk_summary` rendered when the execute Stage Output
/// emits no `risk-notes:` lines.
pub const RISK_NONE_REPORTED: &str = "none reported";

/// The default `rollback_note` rendered when the execute Stage Output
/// emits no `rollback-note:` lines. The dry-run evaluator (#89)
/// recognizes this sentinel to push `RollbackPlanIncomplete`.
pub const ROLLBACK_NOT_PROVIDED: &str = "not provided";

/// The placeholder `review_approval_placeholder` string. Until a
/// future slice supplies real review observations, every
/// `MergeReadinessEvidence` carries this verbatim. The dry-run
/// evaluator (#89) recognizes this sentinel to push
/// `ReviewApprovalNotObserved`.
pub const REVIEW_NOT_OBSERVED: &str = "not-observed (#89 will populate)";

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
            review_approval_placeholder: REVIEW_NOT_OBSERVED.into(),
            risk_summary: RISK_NONE_REPORTED.into(),
            rollback_note: ROLLBACK_NOT_PROVIDED.into(),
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

/// (#88) Pure builder. Composes the structured evidence from the
/// JobRow + the three Stage Outputs already pre-read by `open_pr`.
/// All-pure: no gh calls, no state.rs reads, no file I/O.
///
/// Status derivation (first-match-wins):
/// 1. Verify stage absent OR status != Success → `NotReady`.
/// 2. `missing_policy_inputs.is_empty() == false` → `PolicyMissing`
///    (D6: Phase 2 always carries 4 missing classes → always
///    PolicyMissing in practice).
/// 3. Otherwise → `Ready`.
pub fn build_merge_readiness_evidence(
    job: &crate::state::JobRow,
    _plan: Option<&crate::stage::StageOutput>,
    execute: Option<&crate::stage::StageOutput>,
    verify: Option<&crate::stage::StageOutput>,
) -> MergeReadinessEvidence {
    // Validation status from verify outcome.
    let (validation_status, verify_ok) = match verify {
        None => ("verify=missing".to_string(), false),
        Some(v) => {
            let s = match v.status {
                crate::stage::StageStatus::Success => "success",
                crate::stage::StageStatus::Pending => "pending",
                crate::stage::StageStatus::Blocked => "blocked",
                crate::stage::StageStatus::Failed => "failed",
            };
            (
                format!("verify={s}"),
                v.status == crate::stage::StageStatus::Success,
            )
        }
    };

    // Required checks: scan verify evidence for "check-passed: " /
    // "required-check: " prefixes; strip the prefix.
    let required_checks_observed: Vec<String> = verify
        .iter()
        .flat_map(|v| v.evidence.iter())
        .filter_map(|line| {
            for prefix in ["check-passed: ", "required-check: "] {
                if let Some(rest) = line.strip_prefix(prefix) {
                    return Some(rest.to_string());
                }
            }
            None
        })
        .collect();

    // (gemini G1) Risk summary from execute evidence — collect ALL
    // matching lines, not just the first. Agents may emit multiple
    // risk-notes lines; joining preserves every note for the future
    // policy evaluator.
    let risk_lines: Vec<&str> = execute
        .iter()
        .flat_map(|e| e.evidence.iter())
        .filter_map(|line| line.strip_prefix("risk-notes: "))
        .collect();
    let risk_summary = if risk_lines.is_empty() {
        RISK_NONE_REPORTED.to_string()
    } else {
        risk_lines.join("; ")
    };

    // (gemini G2) Rollback note from execute evidence — collect ALL
    // matching lines (symmetric to risk_summary).
    let rollback_lines: Vec<&str> = execute
        .iter()
        .flat_map(|e| e.evidence.iter())
        .filter_map(|line| line.strip_prefix("rollback-note: "))
        .collect();
    let rollback_note = if rollback_lines.is_empty() {
        ROLLBACK_NOT_PROVIDED.to_string()
    } else {
        rollback_lines.join("; ")
    };

    // (D6) Phase 2 always carries these four missing classes —
    // until #89 ships its policy evaluator, every PR reports
    // PolicyMissing.
    let missing_policy_inputs: Vec<String> = vec![
        "required_checks_list".into(),
        "approval_rules".into(),
        "rollback_plan".into(),
        "audit_log_target".into(),
    ];

    // (gemini G3) Plan D5: NotReady also when execute stage is
    // missing/absent (not just verify). Aligns the runtime status
    // with the documented precedence.
    let status = if !verify_ok || execute.is_none() {
        MergeReadinessStatus::NotReady
    } else if !missing_policy_inputs.is_empty() {
        MergeReadinessStatus::PolicyMissing
    } else {
        MergeReadinessStatus::Ready
    };

    MergeReadinessEvidence {
        status,
        required_checks_observed,
        validation_status,
        review_approval_placeholder: REVIEW_NOT_OBSERVED.into(),
        risk_summary,
        rollback_note,
        missing_policy_inputs,
        audit: AuditIdentifiers {
            job_id: job.job_id.clone(),
            attempt_id: job.attempt_id.clone(),
            // (gemini G4) Canonical fallback `overmind/issue-{N}`
            // (mirrors pr_lifecycle's branch-name convention) instead
            // of an empty string. Keeps the bullets + JSON consistent
            // with the rest of the master's branch-naming.
            branch_name: job
                .branch_name
                .clone()
                .unwrap_or_else(|| format!("overmind/issue-{}", job.issue_number)),
            pr_number: job.pr_number.as_ref().and_then(|s| s.parse().ok()),
            workflow_ref: job.workflow_ref.clone(),
            workflow_hash: job.workflow_hash.clone(),
        },
    }
}

/// (#88) Render the human-readable bullet form of the evidence —
/// 8 lines, in canonical order, suitable for appending into the
/// existing "## Overmind Evidence" PR-body section.
pub fn render_merge_readiness_lines(ev: &MergeReadinessEvidence) -> Vec<String> {
    let mut out = Vec::with_capacity(8);
    out.push(format!("- merge-readiness: {}", ev.status.as_str()));
    let checks = if ev.required_checks_observed.is_empty() {
        "(none observed)".to_string()
    } else {
        ev.required_checks_observed.join(", ")
    };
    out.push(format!("- required-checks-observed: {checks}"));
    out.push(format!("- validation-status: {}", ev.validation_status));
    out.push(format!(
        "- review-approval: {}",
        ev.review_approval_placeholder
    ));
    out.push(format!("- risk: {}", ev.risk_summary));
    out.push(format!("- rollback-note: {}", ev.rollback_note));
    let missing = if ev.missing_policy_inputs.is_empty() {
        "(none)".to_string()
    } else {
        ev.missing_policy_inputs.join(", ")
    };
    out.push(format!("- missing-policy-inputs: {missing}"));
    let pr = ev
        .audit
        .pr_number
        .map(|n| n.to_string())
        .unwrap_or_else(|| "(none)".to_string());
    out.push(format!(
        "- audit: job_id={} attempt={} branch={} pr={} workflow={}@{}",
        ev.audit.job_id,
        ev.audit.attempt_id,
        ev.audit.branch_name,
        pr,
        ev.audit.workflow_ref,
        ev.audit.workflow_hash
    ));
    out
}

/// (#88) Render the machine-parseable JSON block carrying the full
/// structured evidence. Single-line inside the fenced block so a
/// downstream parser can't latch a false fence (D11 fence-safety).
pub fn render_merge_readiness_json(ev: &MergeReadinessEvidence) -> String {
    let json = serde_json::to_string(ev).expect("MergeReadinessEvidence is always serializable");
    format!("```json\n{json}\n```")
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
            review_approval_placeholder: REVIEW_NOT_OBSERVED.into(),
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

    use crate::stage::{StageId, StageOutput, StageStatus};
    use crate::state::JobRow;

    fn job() -> JobRow {
        JobRow {
            job_id: "job-88".into(),
            attempt_id: "job-88-1".into(),
            issue_number: 88,
            state: "reviewable".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-25T00:00:00Z".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some("overmind/issue-88".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    fn stage(stage_id: StageId, status: StageStatus, evidence: Vec<&str>) -> StageOutput {
        StageOutput {
            stage: stage_id,
            status,
            summary: "s".into(),
            evidence: evidence.iter().map(|s| s.to_string()).collect(),
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: None,
        }
    }

    #[test]
    fn build_evidence_policy_missing_is_default_for_phase_2() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let v = stage(
            StageId::Verify,
            StageStatus::Success,
            vec!["check-passed: lint + cargo + cidr"],
        );
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        // (D6) Phase 2 always reports the 4 missing policy classes.
        assert_eq!(ev.status, MergeReadinessStatus::PolicyMissing);
        assert_eq!(ev.missing_policy_inputs.len(), 4);
        // Verify-stage check observations passed through.
        assert_eq!(
            ev.required_checks_observed,
            vec!["lint + cargo + cidr".to_string()]
        );
        // Validation status mirrors verify outcome.
        assert_eq!(ev.validation_status, "verify=success");
    }

    #[test]
    fn build_evidence_not_ready_when_verify_failed() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let v = stage(StageId::Verify, StageStatus::Failed, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        // NotReady wins over PolicyMissing on validation failure
        // (operator must fix validation before evaluator considers policy).
        assert_eq!(ev.status, MergeReadinessStatus::NotReady);
        assert_eq!(ev.validation_status, "verify=failed");
    }

    #[test]
    fn build_evidence_not_ready_when_verify_absent() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), None);
        assert_eq!(ev.status, MergeReadinessStatus::NotReady);
        assert_eq!(ev.validation_status, "verify=missing");
    }

    #[test]
    fn build_evidence_risk_and_rollback_pulled_from_execute_evidence_lines() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(
            StageId::Execute,
            StageStatus::Success,
            vec![
                "risk-notes: low risk — pure refactor",
                "rollback-note: git revert HEAD",
            ],
        );
        let v = stage(StageId::Verify, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        assert_eq!(ev.risk_summary, "low risk — pure refactor");
        assert_eq!(ev.rollback_note, "git revert HEAD");
    }

    #[test]
    fn build_evidence_audit_carries_branch_and_workflow_refs_from_jobrow() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let v = stage(StageId::Verify, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        assert_eq!(ev.audit.job_id, "job-88");
        assert_eq!(ev.audit.branch_name, "overmind/issue-88");
        assert_eq!(ev.audit.workflow_ref, "OVERMIND_WORKFLOW.md@deadbee");
        assert_eq!(ev.audit.pr_number, None);
    }

    #[test]
    fn render_lines_emits_bullet_form_in_canonical_order() {
        let ev = MergeReadinessEvidence::for_test();
        let lines = render_merge_readiness_lines(&ev);
        let s = lines.join("\n");
        assert!(s.contains("- merge-readiness: policy_missing"));
        assert!(s.contains("- required-checks-observed:"));
        assert!(s.contains("- validation-status:"));
        assert!(s.contains("- review-approval: not-observed (#89 will populate)"));
        assert!(s.contains("- risk:"));
        assert!(s.contains("- rollback-note:"));
        assert!(s.contains("- missing-policy-inputs:"));
        assert!(s.contains("- audit: job_id=job-test"));
    }

    #[test]
    fn render_json_emits_single_line_fenced_block_with_full_struct() {
        let ev = MergeReadinessEvidence::for_test();
        let s = render_merge_readiness_json(&ev);
        assert!(s.starts_with("```json\n"));
        assert!(s.trim_end().ends_with("```"));
        // Single-line JSON inside (D11 fence-safety).
        let inner = s.lines().nth(1).unwrap();
        let v: serde_json::Value = serde_json::from_str(inner).unwrap();
        assert_eq!(v["status"], "policy_missing");
        assert_eq!(v["missing_policy_inputs"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn gemini_g1_build_evidence_joins_multiple_risk_notes_lines() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(
            StageId::Execute,
            StageStatus::Success,
            vec![
                "risk-notes: schema migration",
                "risk-notes: needs operator sign-off",
            ],
        );
        let v = stage(StageId::Verify, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        // Both notes preserved, joined with "; ".
        assert_eq!(ev.risk_summary, "schema migration; needs operator sign-off");
    }

    #[test]
    fn gemini_g2_build_evidence_joins_multiple_rollback_note_lines() {
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(
            StageId::Execute,
            StageStatus::Success,
            vec![
                "rollback-note: git revert HEAD",
                "rollback-note: restore db backup if migration applied",
            ],
        );
        let v = stage(StageId::Verify, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        assert_eq!(
            ev.rollback_note,
            "git revert HEAD; restore db backup if migration applied"
        );
    }

    #[test]
    fn gemini_g3_build_evidence_not_ready_when_execute_stage_missing() {
        // Plan D5: NotReady takes precedence when EXECUTE is absent
        // (was previously falling through to PolicyMissing).
        let j = job();
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let v = stage(StageId::Verify, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), None, Some(&v));
        assert_eq!(ev.status, MergeReadinessStatus::NotReady);
    }

    #[test]
    fn gemini_g4_build_evidence_branch_name_fallback_is_canonical_overmind_issue_n() {
        // When the JobRow's branch_name is absent, the audit field
        // gets the canonical `overmind/issue-{N}` form (mirroring
        // pr_lifecycle's branch-naming), not the empty string.
        let mut j = job();
        j.branch_name = None;
        j.issue_number = 88;
        let p = stage(StageId::Plan, StageStatus::Success, vec![]);
        let e = stage(StageId::Execute, StageStatus::Success, vec![]);
        let v = stage(StageId::Verify, StageStatus::Success, vec![]);
        let ev = build_merge_readiness_evidence(&j, Some(&p), Some(&e), Some(&v));
        assert_eq!(ev.audit.branch_name, "overmind/issue-88");
    }
}
