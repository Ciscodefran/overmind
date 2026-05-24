//! Acceptance integration tests for Issue #88 — Merge Readiness Evidence.
//!
//! Five AC-named tests cover the spec verbatim:
//! - AC1 (Ready):  status `ready` renders in both bullets and JSON.
//! - AC2 (NotReady): verify-failed builder path renders `not_ready`.
//! - AC3 (PolicyMissing): Phase-2 default — builder always carries the
//!   four D6 missing policy classes.
//! - AC4 (observe-only): the module source contains NO `gh pr merge`
//!   invocation and NO `--auto-merge` flag (static `include_str!` check).
//! - AC6 (machine-parseable JSON): the fenced JSON block round-trips
//!   through `serde_json` and exposes the canonical field shape.

use overmind::merge_readiness_evidence::{
    build_merge_readiness_evidence, render_merge_readiness_json, render_merge_readiness_lines,
    AuditIdentifiers, MergeReadinessEvidence, MergeReadinessStatus,
};
use overmind::stage::{StageId, StageOutput, StageStatus};
use overmind::state::JobRow;

fn jr() -> JobRow {
    JobRow {
        job_id: "job-88".into(),
        attempt_id: "job-88-1".into(),
        issue_number: 88,
        state: "reviewable".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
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
fn ac1_ready_case_renders_status_ready_in_bullets_and_json_when_no_missing_policy() {
    // (AC1/AC6) Ready code path: construct evidence manually because the
    // production builder hardcodes the four D6 PolicyMissing classes
    // (so Phase 2 never reaches Ready until #89 ships). This test
    // proves the renderer + JSON emit the `ready` wire string whenever
    // the contract is satisfied.
    let ev = MergeReadinessEvidence {
        status: MergeReadinessStatus::Ready,
        required_checks_observed: vec!["lint + cargo + cidr".into()],
        validation_status: "verify=success".into(),
        review_approval_placeholder: "not-observed (#89 will populate)".into(),
        risk_summary: "none reported".into(),
        rollback_note: "not provided".into(),
        missing_policy_inputs: vec![],
        audit: AuditIdentifiers {
            job_id: "job-test".into(),
            attempt_id: "att".into(),
            branch_name: "br".into(),
            pr_number: Some(1),
            workflow_ref: "ref".into(),
            workflow_hash: "hash".into(),
        },
    };
    let lines = render_merge_readiness_lines(&ev).join("\n");
    assert!(
        lines.contains("merge-readiness: ready"),
        "Ready bullet not present; lines:\n{lines}"
    );
    let json = render_merge_readiness_json(&ev);
    assert!(
        json.contains("\"status\":\"ready\""),
        "Ready JSON wire string not present; json:\n{json}"
    );
}

#[test]
fn ac2_not_ready_case_renders_when_verify_failed() {
    // (AC2) Drive the builder with a failed verify stage — the status
    // derivation must select `NotReady` (validation-failure takes
    // precedence over PolicyMissing).
    let job = jr();
    let p = stage(StageId::Plan, StageStatus::Success, vec![]);
    let e = stage(StageId::Execute, StageStatus::Success, vec![]);
    let v = stage(StageId::Verify, StageStatus::Failed, vec![]);
    let ev = build_merge_readiness_evidence(&job, Some(&p), Some(&e), Some(&v));
    assert_eq!(ev.status, MergeReadinessStatus::NotReady);
    let lines = render_merge_readiness_lines(&ev).join("\n");
    assert!(
        lines.contains("merge-readiness: not_ready"),
        "NotReady bullet not present; lines:\n{lines}"
    );
    assert!(
        lines.contains("validation-status: verify=failed"),
        "verify=failed bullet not present; lines:\n{lines}"
    );
}

#[test]
fn ac3_policy_missing_case_is_phase_2_default() {
    // (AC3/AC5) Phase 2's permanent default: every successful verify
    // builds a PolicyMissing evidence carrying all four D6 classes. The
    // four classes are REPORTED as missing, NEVER as permission.
    let job = jr();
    let p = stage(StageId::Plan, StageStatus::Success, vec![]);
    let e = stage(
        StageId::Execute,
        StageStatus::Success,
        vec!["risk-notes: low"],
    );
    let v = stage(
        StageId::Verify,
        StageStatus::Success,
        vec!["check-passed: lint + cargo + cidr"],
    );
    let ev = build_merge_readiness_evidence(&job, Some(&p), Some(&e), Some(&v));
    assert_eq!(ev.status, MergeReadinessStatus::PolicyMissing);
    assert_eq!(ev.missing_policy_inputs.len(), 4);
    let lines = render_merge_readiness_lines(&ev).join("\n");
    assert!(
        lines.contains("merge-readiness: policy_missing"),
        "policy_missing bullet not present; lines:\n{lines}"
    );
    assert!(
        lines.contains("required-checks-observed: lint + cargo + cidr"),
        "required-checks-observed bullet missing canonical content; lines:\n{lines}"
    );
    assert!(
        lines.contains(
            "missing-policy-inputs: required_checks_list, approval_rules, \
             rollback_plan, audit_log_target"
        ),
        "four D6 missing policy classes not reported in canonical order; lines:\n{lines}"
    );
}

#[test]
fn ac4_module_contains_no_gh_pr_merge_invocation() {
    // (AC4) Observe-only contract — the module SHOULD NOT INVOKE
    // `gh pr merge` and SHOULD NOT pass an `--auto-merge` flag. Static
    // check via `include_str!` so a future regression that pastes a
    // merge call into the module is caught at compile time.
    //
    // The module's own doc-comment header explicitly DOCUMENTS the
    // prohibition ("this module never calls `gh pr merge` ..."), so a
    // naive substring search would flag the prohibition statement
    // itself. Strip doc-comment / line-comment lines before checking
    // so the test catches actual code-level invocations only.
    let raw = include_str!("../src/merge_readiness_evidence.rs");
    let code_only: String = raw
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !(t.starts_with("//!") || t.starts_with("///") || t.starts_with("//"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code_only.contains("gh pr merge"),
        "merge_readiness module must not invoke `gh pr merge` (AC4); \
         offending code:\n{code_only}"
    );
    assert!(
        !code_only.contains("--auto-merge"),
        "merge_readiness module must not pass `--auto-merge` (AC4); \
         offending code:\n{code_only}"
    );
    // Sanity: the prohibition IS documented in the raw source (the
    // header `//!` block) — guards against a future edit that silently
    // drops the self-prohibition comment.
    assert!(
        raw.contains("never calls `gh pr merge`"),
        "module header must keep the explicit `gh pr merge` prohibition (AC4)"
    );
}

#[test]
fn ac6_json_block_is_machine_parseable() {
    // (AC6) The fenced JSON block must round-trip cleanly through
    // `serde_json::from_str` and expose the canonical field shape #89's
    // evaluator will consume.
    let job = jr();
    let p = stage(StageId::Plan, StageStatus::Success, vec![]);
    let e = stage(StageId::Execute, StageStatus::Success, vec![]);
    let v = stage(StageId::Verify, StageStatus::Success, vec![]);
    let ev = build_merge_readiness_evidence(&job, Some(&p), Some(&e), Some(&v));
    let json = render_merge_readiness_json(&ev);
    // The first line is the ```json fence; the second line is the
    // single-line JSON (D11 fence-safety); the third line is the
    // closing fence.
    let inner = json.lines().nth(1).expect("inner JSON line must exist");
    let parsed: serde_json::Value =
        serde_json::from_str(inner).expect("inner JSON must round-trip through serde_json");
    assert!(parsed["status"].is_string(), "status must be a string");
    assert!(
        parsed["required_checks_observed"].is_array(),
        "required_checks_observed must be an array"
    );
    assert!(
        parsed["missing_policy_inputs"].is_array(),
        "missing_policy_inputs must be an array"
    );
    assert!(
        parsed["audit"]["job_id"].is_string(),
        "audit.job_id must be a string"
    );
}
