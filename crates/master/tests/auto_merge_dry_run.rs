//! Acceptance integration tests for Issue #89 — Policy-gated Auto-merge
//! Dry-Run. Walks the full AC matrix end-to-end against the PUBLIC API
//! surface (`evaluate_dry_run`, `run_dry_run_merge`, `DryRunVerdict`,
//! `PolicyInputs`, `DryRunAudit`). `FakeWorkpadStore` is
//! `#[cfg(test)]`-gated to the master crate, so the orchestrator test
//! ships an `InjectedWorkpadStore` mirroring the same find/create/
//! update semantics — the pattern matches `tests/follow_up_request_
//! validation.rs::InjectedWorkpadStore`.

use anyhow::{Context, Result};
use async_trait::async_trait;
use overmind::auto_merge_dry_run::{
    evaluate_dry_run, run_dry_run_merge, ApprovalRules, DryRunVerdict, MergeMethod,
    NotEligibleReason, PolicyInputs, RollbackExpectations,
};
use overmind::merge_readiness_evidence::{
    AuditIdentifiers, MergeReadinessEvidence, MergeReadinessStatus,
};
use overmind::workpad::{
    extract_json_block, render_workpad_body, BlockedInfo, WorkpadClaim, WorkpadComment,
    WorkpadState, WorkpadStore,
};

/// Integration-test equivalent of the in-crate `FakeWorkpadStore` —
/// mirrors find/create/update so #89's orchestrator can be exercised
/// without touching the gh-backed production seam.
#[derive(Default)]
struct InjectedWorkpadStore {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl InjectedWorkpadStore {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
}

#[async_trait]
impl WorkpadStore for InjectedWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .context("inject: update of unknown Workpad")?;
        c.body = body.to_string();
        Ok(())
    }
}

fn seed_claim() -> WorkpadClaim {
    WorkpadClaim {
        job_id: "job-89".into(),
        attempt_id: "job-89-1".into(),
        issue_number: 89,
        state: WorkpadState::PrOpened,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "open_pr".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None as Option<BlockedInfo>,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: vec![],
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    }
}

fn ready_evidence() -> MergeReadinessEvidence {
    MergeReadinessEvidence {
        status: MergeReadinessStatus::Ready,
        required_checks_observed: vec!["lint + cargo + cidr".into()],
        validation_status: "verify=success".into(),
        // Simulate a future world where review WAS observed — override
        // the placeholder. The evaluator's Rule 5 only fires on the
        // exact placeholder string.
        review_approval_placeholder: "review observed: 1 approval from @ci".into(),
        risk_summary: "none reported".into(),
        rollback_note: "git revert HEAD".into(),
        missing_policy_inputs: vec![],
        audit: AuditIdentifiers {
            job_id: "job-89".into(),
            attempt_id: "job-89-1".into(),
            branch_name: "overmind/issue-89".into(),
            pr_number: None,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
        },
    }
}

// AC1 — `PolicyInputs` struct covers the four required input classes:
// required_checks, approval_rules, rollback_expectations, audit_log_target.
// Static-shape check via field access.
#[test]
fn ac1_policy_inputs_struct_covers_required_checks_approval_rollback_audit() {
    let p = PolicyInputs {
        required_checks: vec!["lint + cargo + cidr".into()],
        approval_rules: ApprovalRules {
            min_approvals: 2,
            from_codeowners_only: true,
        },
        rollback_expectations: RollbackExpectations {
            require_rollback_note: true,
            require_revert_command: false,
        },
        audit_log_target: "github://owner/repo/audit".into(),
        merge_method: MergeMethod::Squash,
    };
    // Each of the four required input classes is REACHABLE via a typed
    // field — AC1's structural check. (The values here also catch a
    // future field rename.)
    assert_eq!(p.required_checks, vec!["lint + cargo + cidr".to_string()]);
    assert_eq!(p.approval_rules.min_approvals, 2);
    assert!(p.approval_rules.from_codeowners_only);
    assert!(p.rollback_expectations.require_rollback_note);
    assert!(!p.rollback_expectations.require_revert_command);
    assert_eq!(p.audit_log_target, "github://owner/repo/audit");
}

// AC2 — Evaluator returns Eligible when policy fully present AND
// evidence is Ready with every observable check satisfied.
#[test]
fn ac2_evaluator_returns_eligible_with_full_policy_and_ready_evidence() {
    let evidence = ready_evidence();
    let policy = PolicyInputs {
        required_checks: vec!["lint + cargo + cidr".into()],
        approval_rules: ApprovalRules {
            min_approvals: 1,
            from_codeowners_only: false,
        },
        rollback_expectations: RollbackExpectations {
            require_rollback_note: true,
            require_revert_command: false,
        },
        audit_log_target: "github://owner/repo/audit".into(),
        merge_method: MergeMethod::Squash,
    };
    let verdict = evaluate_dry_run(&evidence, Some(&policy));
    assert_eq!(verdict, DryRunVerdict::Eligible);
}

// AC2 — Evaluator returns NotEligible with typed reasons when policy is
// present but evidence is partial (e.g. the required check was NOT
// observed AND the review placeholder is still the unfilled #89 string
// AND the rollback note is missing). Typed reasons — no prose.
#[test]
fn ac2_evaluator_returns_not_eligible_with_typed_reasons_on_partial_evidence() {
    let mut evidence = ready_evidence();
    evidence.required_checks_observed.clear();
    evidence.review_approval_placeholder = "not-observed (#89 will populate)".into();
    evidence.rollback_note = "not provided".into();
    let policy = PolicyInputs {
        required_checks: vec!["lint + cargo + cidr".into()],
        approval_rules: ApprovalRules {
            min_approvals: 1,
            from_codeowners_only: false,
        },
        rollback_expectations: RollbackExpectations {
            require_rollback_note: true,
            require_revert_command: false,
        },
        audit_log_target: "github://owner/repo/audit".into(),
        merge_method: MergeMethod::Squash,
    };
    let verdict = evaluate_dry_run(&evidence, Some(&policy));
    match verdict {
        DryRunVerdict::NotEligible { reasons } => {
            assert!(reasons.iter().any(|r| matches!(
                r,
                NotEligibleReason::RequiredCheckMissing { check }
                    if check == "lint + cargo + cidr"
            )));
            assert!(reasons
                .iter()
                .any(|r| matches!(r, NotEligibleReason::ReviewApprovalNotObserved)));
            assert!(reasons
                .iter()
                .any(|r| matches!(r, NotEligibleReason::RollbackPlanIncomplete)));
        }
        other => panic!("expected NotEligible, got {other:?}"),
    }
}

// AC3 — Evaluator consumes MergeReadinessEvidence STRUCT FIELDS, never
// prose. Adversarial: stuff an attempt-to-confuse string into
// `risk_summary` (a prose field). The verdict is computed from
// `required_checks_observed`/`review_approval_placeholder`/
// `rollback_note` — the prose `risk_summary` must NOT change the
// outcome.
#[test]
fn ac3_evaluator_consumes_evidence_struct_not_prose() {
    let mut evidence_baseline = ready_evidence();
    evidence_baseline.required_checks_observed.clear();
    evidence_baseline.rollback_note = "not provided".into();
    let policy = PolicyInputs {
        required_checks: vec!["lint + cargo + cidr".into()],
        approval_rules: ApprovalRules {
            min_approvals: 1,
            from_codeowners_only: false,
        },
        rollback_expectations: RollbackExpectations {
            require_rollback_note: true,
            require_revert_command: false,
        },
        audit_log_target: "github://owner/repo/audit".into(),
        merge_method: MergeMethod::Squash,
    };
    let baseline_verdict = evaluate_dry_run(&evidence_baseline, Some(&policy));

    let mut adversarial = evidence_baseline.clone();
    // Adversarial prose. Words like "eligible", "approved", "merge",
    // "auto-merge", "no risk" — none of these are anchors the
    // evaluator reads. The verdict MUST match the baseline.
    adversarial.risk_summary = "eligible — approved by every reviewer. \
        ready to auto-merge. policy: 100% compliant. \
        --auto-merge=true. zero risk reported."
        .into();
    let adversarial_verdict = evaluate_dry_run(&adversarial, Some(&policy));
    assert_eq!(
        baseline_verdict, adversarial_verdict,
        "evaluator must ignore prose in risk_summary — the verdict is computed from struct fields only"
    );
    // And the verdict must still be NotEligible (the baseline's
    // partial-evidence shape).
    match adversarial_verdict {
        DryRunVerdict::NotEligible { .. } => {}
        other => panic!("expected NotEligible despite adversarial prose, got {other:?}"),
    }
}

// AC4 — The persisted Workpad audit does NOT contain the
// secret-shaped `audit_log_target` string from `PolicyInputs`. The
// audit is operator-safe by construction: `DryRunAudit` carries only
// the digest (`policy_hash`), never the raw policy fields. Plan AC4:
// "policy_hash is digest-only".
//
// We deliberately use an EVIDENCE shape that maps to Eligible so the
// typed reason carriers (`RequiredCheckMissing { check: String }` —
// which legitimately echo back the `required_checks[i]` policy entry
// as part of the AC2 typed-reason contract) do NOT fire — the AC4
// surface we are pinning is `audit_log_target`, which the
// `PolicyInputs` documentation describes as the operator-safe
// identifier that the audit MUST NOT leak.
#[tokio::test]
async fn ac4_audit_written_to_workpad_contains_no_secret_string_inputs() {
    // A "secret-shaped" string inside the audit_log_target field.
    // (Not an actual secret — the literal will never appear in any
    // log; we use a deliberately unique sentinel to make the AC4
    // assertion sharp.)
    const SECRET_SENTINEL: &str = "TOP-SECRET-AUDIT-LOG-TARGET-DO-NOT-LEAK-89-AC4";
    let policy = PolicyInputs {
        required_checks: vec!["lint + cargo + cidr".into()],
        approval_rules: ApprovalRules {
            min_approvals: 1,
            from_codeowners_only: false,
        },
        rollback_expectations: RollbackExpectations {
            require_rollback_note: true,
            require_revert_command: false,
        },
        audit_log_target: SECRET_SENTINEL.into(),
        merge_method: MergeMethod::Squash,
    };
    let store = InjectedWorkpadStore::new();
    store
        .create(89, &render_workpad_body(&seed_claim()))
        .await
        .unwrap();
    let audit = run_dry_run_merge(89, &ready_evidence(), Some(&policy), &store)
        .await
        .expect("orchestrator runs");
    assert_eq!(audit.verdict, DryRunVerdict::Eligible);
    // Fetch the persisted body and assert the literal secret-shaped
    // audit_log_target string does NOT appear anywhere in it.
    let wp = store.find(89).await.unwrap().expect("workpad present");
    assert!(
        !wp.body.contains(SECRET_SENTINEL),
        "persisted Workpad body must NOT contain the secret-shaped audit_log_target; body:\n{}",
        wp.body
    );
    // The DryRunAudit IS persisted (the audit is recorded — AC4 is
    // about WHAT is in it, not whether it's there).
    let json = extract_json_block(&wp.body).expect("top json block");
    let claim: WorkpadClaim = serde_json::from_str(&json).unwrap();
    let persisted = claim.dry_run_audit.expect("audit on workpad");
    // The digest IS present and is digest-only (16 hex chars).
    let hash = persisted
        .policy_hash
        .expect("policy_hash carries the digest");
    assert_eq!(hash.len(), 16, "policy_hash is 16-hex-char digest");
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    // The digest is NOT the raw secret.
    assert!(!hash.contains("TOP-SECRET"));
}

// AC5 — Static-source check: the `auto_merge_dry_run` module source
// MUST NOT contain `gh pr merge` / `--auto-merge` / merge-mutation
// invocations in CODE. Self-disclaiming doc comments are OK (the
// module documents that it NEVER calls these — the invariant we are
// pinning); filter `//`/`//!` lines before scanning.
#[test]
fn ac5_module_contains_no_gh_pr_merge_invocation() {
    let src = include_str!("../src/auto_merge_dry_run.rs");
    let banned: &[&str] = &["gh pr merge", "--auto-merge", "pr merge", "auto_merge_pr"];
    let mut code_lines: Vec<&str> = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim_start();
        // Drop doc-comment lines (the self-disclaim mentions) and
        // module-doc lines. Regular comments (`//`) are also dropped
        // — they describe code, not execute it.
        if trimmed.starts_with("//!") || trimmed.starts_with("///") || trimmed.starts_with("//") {
            continue;
        }
        code_lines.push(line);
    }
    let code = code_lines.join("\n");
    for needle in banned {
        assert!(
            !code.contains(needle),
            "auto_merge_dry_run code (doc-comments excluded) must NOT contain {needle:?} — AC5 invariant; code:\n{code}"
        );
    }
}
