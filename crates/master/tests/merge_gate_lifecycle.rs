//! Phase 2f (#152) AC5 integration tests for the Merge Policy loader
//! and the Merge Gate evaluator. Drives the real loader against a temp
//! repo root and the real gate against shaped inputs.

use overmind::auto_merge_dry_run::{DryRunVerdict, MergeMethod, PolicyInputs};
use overmind::merge_gate::{
    build_audit, evaluate_merge_gate, render_audit_json, BaseCiStatus, BlockReason,
    MergeGateDecision, MergeGateInputs,
};
use overmind::merge_policy_loader::{load_merge_policy, LoadPolicyError};
use overmind::review_stage::ReviewVerdict;
use std::fs;
use tempfile::TempDir;

fn write_policy(dir: &TempDir, body: &str) {
    let p = dir.path().join(".overmind");
    fs::create_dir_all(&p).unwrap();
    fs::write(p.join("merge-policy.yaml"), body).unwrap();
}

#[test]
fn absent_policy_yields_policy_missing_audit() {
    let dir = TempDir::new().unwrap();
    let err = load_merge_policy(dir.path()).unwrap_err();
    let inp = MergeGateInputs {
        policy: Err(&err),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    };
    let d = evaluate_merge_gate(inp);
    let a = build_audit(d.clone(), None, "2026-05-27T00:00:00.000Z".into());
    let s = render_audit_json(&a);
    assert!(s.contains("\"decision\":\"blocked\""));
    assert!(s.contains("policy_missing"));
    assert!(s.contains("file_missing"));
}

#[test]
fn malformed_policy_blocks_via_malformed_class() {
    let dir = TempDir::new().unwrap();
    write_policy(&dir, "garbage: : : :");
    let err = load_merge_policy(dir.path()).unwrap_err();
    assert!(matches!(err, LoadPolicyError::Malformed { .. }));
    assert_eq!(err.class_tag(), "malformed");
}

#[test]
fn valid_policy_all_green_returns_eligible() {
    let dir = TempDir::new().unwrap();
    write_policy(
        &dir,
        r#"
required_checks: ["lint + cargo + cidr"]
approval_rules: { min_approvals: 1, from_codeowners_only: false }
rollback_expectations: { require_rollback_note: true, require_revert_command: false }
audit_log_target: "github://x/y/audit"
merge_method: squash
"#,
    );
    let policy = load_merge_policy(dir.path()).expect("policy loads");
    assert_eq!(policy.merge_method, MergeMethod::Squash);
    let d = evaluate_merge_gate(MergeGateInputs {
        policy: Ok(&policy),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    });
    assert_eq!(d, MergeGateDecision::Eligible);
}

#[test]
fn each_independent_gate_blocks_independently() {
    // Build a baseline-green inputs set, then flip ONE field at a time
    // and assert exactly one corresponding BlockReason fires.
    let policy = PolicyInputs::for_test();
    let baseline = MergeGateInputs {
        policy: Ok(&policy),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    };

    {
        let mut inp = baseline.clone();
        inp.base_ci = BaseCiStatus::NotGreen;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 1);
                assert!(matches!(
                    reasons[0],
                    BlockReason::StaleOrFailingBaseCi {
                        observed: BaseCiStatus::NotGreen
                    }
                ));
            }
            _ => panic!(),
        }
    }
    {
        let mut inp = baseline.clone();
        inp.up_to_date_with_main = false;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 1);
                assert!(matches!(reasons[0], BlockReason::PrNotUpToDateWithMain));
            }
            _ => panic!(),
        }
    }
    {
        let mut inp = baseline.clone();
        inp.review_verdict = ReviewVerdict::Revise;
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 1);
                assert!(matches!(reasons[0], BlockReason::ReviewNotApproved { .. }));
            }
            _ => panic!(),
        }
    }
    {
        let mut inp = baseline.clone();
        inp.dry_run = DryRunVerdict::NotEligible {
            reasons: vec![overmind::auto_merge_dry_run::NotEligibleReason::ValidationFailed],
        };
        let d = evaluate_merge_gate(inp);
        match d {
            MergeGateDecision::Blocked { reasons } => {
                assert_eq!(reasons.len(), 1);
                assert!(matches!(reasons[0], BlockReason::DryRunNotEligible { .. }));
            }
            _ => panic!(),
        }
    }
}
