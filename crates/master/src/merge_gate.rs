//! Phase 2f (#152) Merge Gate.
//!
//! Pure observation-only evaluator that says whether a PR is
//! merge-eligible from four INDEPENDENT inputs:
//!   1. Current-base CI status (green vs stale vs failing).
//!   2. PR up-to-date with `main`.
//!   3. Independent review verdict (#151).
//!   4. Existing dry-run outcome (#89).
//!
//! A PR is `Eligible` only when all four conditions hold AND a valid
//! `PolicyInputs` was supplied. Missing/failing inputs accumulate into a
//! `Blocked { reasons }` list so the master operator sees every reason
//! a PR is held (not just the first). NEVER performs any merge mutation.

use crate::auto_merge_dry_run::{DryRunVerdict, PolicyInputs};
use crate::merge_policy_loader::LoadPolicyError;
use crate::review_stage::ReviewVerdict;
use serde::{Deserialize, Serialize};

/// Whether the latest CI on the PR's base SHA matches the current base.
/// `Stale` means the recorded CI run was against an older base; the
/// gate treats stale as not-eligible (#152 AC3 + #154 stale-base
/// requalification).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseCiStatus {
    /// All required checks green AND the runs were executed against
    /// the PR's current base SHA.
    GreenAgainstCurrentBase,
    /// Latest CI runs were green but ran against an older base SHA.
    StaleAgainstOlderBase,
    /// At least one required check is failing or missing.
    NotGreen,
}

/// Inputs to one Merge Gate evaluation. Pure data; caller sources each
/// field from a separate observation (GitHub API for CI/base-status,
/// review-stage output for verdict, dry-run for policy outcome).
#[derive(Debug, Clone)]
pub struct MergeGateInputs<'a> {
    pub policy: Result<&'a PolicyInputs, &'a LoadPolicyError>,
    pub base_ci: BaseCiStatus,
    pub up_to_date_with_main: bool,
    pub review_verdict: ReviewVerdict,
    pub dry_run: DryRunVerdict,
}

/// Why a PR is not merge-eligible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "details", rename_all = "snake_case")]
pub enum BlockReason {
    /// The repo has no valid `.overmind/merge-policy.yaml` — autonomous
    /// merge fail-closed.
    PolicyMissing { class_tag: String },
    /// Required CI checks are not all green on the PR's current base.
    StaleOrFailingBaseCi { observed: BaseCiStatus },
    /// PR is behind `main`.
    PrNotUpToDateWithMain,
    /// Independent review (#151) did not produce `approved`.
    ReviewNotApproved { observed: ReviewVerdict },
    /// The existing dry-run evaluator (#89) returned non-eligible.
    DryRunNotEligible { verdict: DryRunVerdict },
}

/// The Merge Gate's final answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum MergeGateDecision {
    Eligible,
    Blocked { reasons: Vec<BlockReason> },
}

impl MergeGateDecision {
    pub fn as_str(&self) -> &'static str {
        match self {
            MergeGateDecision::Eligible => "eligible",
            MergeGateDecision::Blocked { .. } => "blocked",
        }
    }
}

/// AC3/AC4: evaluate the four independent gates. Reasons accumulate so
/// the operator sees every blocker, not just the first. Eligible only
/// when policy is present AND all four observations satisfy.
pub fn evaluate_merge_gate(inputs: MergeGateInputs<'_>) -> MergeGateDecision {
    let mut reasons: Vec<BlockReason> = Vec::new();

    // Gate 0 (precondition): a valid policy must be loaded.
    let policy = match inputs.policy {
        Ok(p) => Some(p),
        Err(e) => {
            reasons.push(BlockReason::PolicyMissing {
                class_tag: e.class_tag().to_string(),
            });
            None
        }
    };

    // Gate 1: current-base CI.
    if inputs.base_ci != BaseCiStatus::GreenAgainstCurrentBase {
        reasons.push(BlockReason::StaleOrFailingBaseCi {
            observed: inputs.base_ci,
        });
    }

    // Gate 2: up to date with main.
    if !inputs.up_to_date_with_main {
        reasons.push(BlockReason::PrNotUpToDateWithMain);
    }

    // Gate 3: independent review approved.
    if inputs.review_verdict != ReviewVerdict::Approved {
        reasons.push(BlockReason::ReviewNotApproved {
            observed: inputs.review_verdict,
        });
    }

    // Gate 4: dry-run eligible. `inputs` is consumed at function scope;
    // move the dry-run value rather than cloning its inner Vecs.
    if !matches!(inputs.dry_run, DryRunVerdict::Eligible) {
        reasons.push(BlockReason::DryRunNotEligible {
            verdict: inputs.dry_run,
        });
    }

    // Belt-and-braces: even if all four observations pass but the
    // policy ref is None (impossible given the early push above, kept
    // here as a static invariant), refuse to declare Eligible.
    if reasons.is_empty() && policy.is_some() {
        MergeGateDecision::Eligible
    } else {
        MergeGateDecision::Blocked { reasons }
    }
}

/// Operator-readable audit line shape for a Merge Gate decision.
/// Stable across the master + ops tooling so the same JSON is
/// recoverable from logs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeGateAudit {
    pub decision: MergeGateDecision,
    pub evaluator_at: String,
    /// Sha256 hex of the PolicyInputs (only when a policy was supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_hash: Option<String>,
}

/// Build an audit shape from a decision + optional hashed policy + now.
/// `evaluator_at` is RFC3339 (millisecond precision); the caller passes
/// the time so audit replay/golden tests stay deterministic.
pub fn build_audit(
    decision: MergeGateDecision,
    policy_hash: Option<String>,
    now_rfc3339: String,
) -> MergeGateAudit {
    MergeGateAudit {
        decision,
        evaluator_at: now_rfc3339,
        policy_hash,
    }
}

/// JSON line render (single-line, no trailing newline). The fallback
/// path runs serde_json again on a structured error envelope so any
/// special characters in the error message are escaped correctly.
pub fn render_audit_json(audit: &MergeGateAudit) -> String {
    serde_json::to_string(audit)
        .unwrap_or_else(|e| serde_json::json!({ "render_error": e.to_string() }).to_string())
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn eligible_audit_renders_stable_shape() {
        let a = build_audit(
            MergeGateDecision::Eligible,
            Some("abcdef0123456789".into()),
            "2026-05-27T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("\"decision\":\"eligible\""));
        assert!(s.contains("\"evaluator_at\":\"2026-05-27T00:00:00.000Z\""));
        assert!(s.contains("\"policy_hash\":\"abcdef0123456789\""));
    }

    #[test]
    fn blocked_audit_lists_reasons() {
        let a = build_audit(
            MergeGateDecision::Blocked {
                reasons: vec![
                    BlockReason::PrNotUpToDateWithMain,
                    BlockReason::ReviewNotApproved {
                        observed: ReviewVerdict::Revise,
                    },
                ],
            },
            None,
            "2026-05-27T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("\"decision\":\"blocked\""));
        assert!(s.contains("pr_not_up_to_date_with_main"));
        assert!(s.contains("review_not_approved"));
        assert!(!s.contains("policy_hash"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_merge_dry_run::PolicyInputs;
    use crate::merge_policy_loader::LoadPolicyError;
    use std::path::PathBuf;

    fn ok_policy() -> PolicyInputs {
        PolicyInputs::for_test()
    }

    fn all_green_inputs<'a>(p: &'a PolicyInputs) -> MergeGateInputs<'a> {
        MergeGateInputs {
            policy: Ok(p),
            base_ci: BaseCiStatus::GreenAgainstCurrentBase,
            up_to_date_with_main: true,
            review_verdict: ReviewVerdict::Approved,
            dry_run: DryRunVerdict::Eligible,
        }
    }

    #[test]
    fn all_green_returns_eligible() {
        let p = ok_policy();
        let d = evaluate_merge_gate(all_green_inputs(&p));
        assert_eq!(d, MergeGateDecision::Eligible);
    }

    #[test]
    fn missing_policy_blocks_with_class_tag() {
        let err = LoadPolicyError::FileMissing {
            path: PathBuf::from("/x"),
        };
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.policy = Err(&err);
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert!(reasons.iter().any(|r| matches!(
                    r,
                    BlockReason::PolicyMissing { class_tag } if class_tag == "file_missing"
                )));
            }
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[test]
    fn stale_base_ci_blocks() {
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.base_ci = BaseCiStatus::StaleAgainstOlderBase;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert!(reasons.iter().any(|r| matches!(
                    r,
                    BlockReason::StaleOrFailingBaseCi {
                        observed: BaseCiStatus::StaleAgainstOlderBase
                    }
                )));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn behind_main_blocks() {
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.up_to_date_with_main = false;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert!(reasons
                    .iter()
                    .any(|r| matches!(r, BlockReason::PrNotUpToDateWithMain)));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn unapproved_review_blocks() {
        for v in [
            ReviewVerdict::Revise,
            ReviewVerdict::Failed,
            ReviewVerdict::Pending,
        ] {
            let p = ok_policy();
            let mut inp = all_green_inputs(&p);
            inp.review_verdict = v;
            let d = evaluate_merge_gate(inp);
            match d {
                MergeGateDecision::Blocked { reasons } => {
                    assert!(reasons.iter().any(|r| matches!(
                        r,
                        BlockReason::ReviewNotApproved { observed } if observed == &v
                    )));
                }
                _ => panic!("expected Blocked for verdict {v:?}"),
            }
        }
    }

    #[test]
    fn non_eligible_dry_run_blocks() {
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.dry_run = DryRunVerdict::NotEligible {
            reasons: vec![crate::auto_merge_dry_run::NotEligibleReason::ValidationFailed],
        };
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert!(reasons
                    .iter()
                    .any(|r| matches!(r, BlockReason::DryRunNotEligible { .. })));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn multiple_blocks_accumulate() {
        let p = ok_policy();
        let mut inp = all_green_inputs(&p);
        inp.base_ci = BaseCiStatus::NotGreen;
        inp.up_to_date_with_main = false;
        inp.review_verdict = ReviewVerdict::Revise;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 3, "expected 3 accumulated reasons");
            }
            _ => panic!(),
        }
    }
}
