//! Phase 2f (#155) AC5 fake-seam integration tests for the post-merge
//! rollback contract. Covers: green no-op, red-main rollback success,
//! rollback-gate block, escalation, and unrelated-issue continuation.

use overmind::post_merge_rollback::{
    build_audit, decide_post_merge_action, evaluate_rollback_gate, render_audit_json, FakeNotifier,
    MainCheckState, Notifier, PostMergeAction, PostMergeWatch, RollbackBudgets,
    RollbackEscalationReason, RollbackGateDecision, RollbackGateInputs,
};

fn watch(pr: u64) -> PostMergeWatch {
    PostMergeWatch {
        merged_pr: pr,
        prior_known_good_main_sha: format!("good-{pr}"),
        new_main_sha: format!("new-{pr}"),
        rollback_attempts: 0,
    }
}

#[test]
fn green_main_no_op() {
    let w = watch(101);
    let action = decide_post_merge_action(&w, MainCheckState::Green, RollbackBudgets::default());
    assert_eq!(action, PostMergeAction::NoOp);
}

#[test]
fn red_main_opens_revert_pr_then_rollback_gate_passes() {
    let w = watch(202);
    let action = decide_post_merge_action(&w, MainCheckState::Red, RollbackBudgets::default());
    match action {
        PostMergeAction::OpenRevertPr {
            offending_pr,
            prior_good_sha,
        } => {
            assert_eq!(offending_pr, 202);
            assert_eq!(prior_good_sha, "good-202");
        }
        other => panic!("expected OpenRevertPr; got {other:?}"),
    }

    // Master opens the revert PR (mutation deferred); when it observes
    // the revert PR restores the prior SHA AND CI is green, the
    // rollback gate is Eligible and the master auto-merges the revert.
    let gate = evaluate_rollback_gate(RollbackGateInputs {
        revert_restores_prior_sha: true,
        revert_ci_green: true,
    });
    assert_eq!(gate, RollbackGateDecision::Eligible);
}

#[test]
fn rollback_gate_blocks_when_revert_does_not_restore_prior_sha() {
    let gate = evaluate_rollback_gate(RollbackGateInputs {
        revert_restores_prior_sha: false,
        revert_ci_green: true,
    });
    assert!(matches!(gate, RollbackGateDecision::Blocked { .. }));
}

#[test]
fn rollback_gate_blocks_when_revert_ci_red() {
    let gate = evaluate_rollback_gate(RollbackGateInputs {
        revert_restores_prior_sha: true,
        revert_ci_green: false,
    });
    assert!(matches!(gate, RollbackGateDecision::Blocked { .. }));
}

#[test]
fn budget_exhaustion_escalates_and_notifies() {
    let mut w = watch(303);
    w.rollback_attempts = 1; // budget is 1 by default → exhausted.
    let action = decide_post_merge_action(&w, MainCheckState::Red, RollbackBudgets::default());
    match &action {
        PostMergeAction::EscalateToHuman {
            reason: RollbackEscalationReason::BudgetExhausted { attempts },
        } => assert_eq!(*attempts, 1),
        other => panic!("expected EscalateToHuman(BudgetExhausted); got {other:?}"),
    }

    // AC4: notification fires on escalation.
    let n = FakeNotifier::new();
    let audit = build_audit(
        &w,
        MainCheckState::Red,
        action,
        "2026-05-28T00:00:00.000Z".into(),
    );
    n.notify_escalation(&audit);
    let calls = n.calls();
    assert_eq!(calls.len(), 1);
    let s = render_audit_json(&calls[0]);
    assert!(s.contains("escalate_to_human"));
    assert!(s.contains("budget_exhausted"));
}

#[test]
fn unrelated_issues_continue_each_pr_has_independent_watch() {
    // AC4 / AC5: one PR's watch escalating does not affect another's.
    let mut w_bad = watch(401);
    w_bad.rollback_attempts = 1;
    let a_bad = decide_post_merge_action(&w_bad, MainCheckState::Red, RollbackBudgets::default());
    assert!(matches!(a_bad, PostMergeAction::EscalateToHuman { .. }));

    let w_good = watch(402);
    let a_good =
        decide_post_merge_action(&w_good, MainCheckState::Green, RollbackBudgets::default());
    assert_eq!(a_good, PostMergeAction::NoOp);

    let w_red_first_try = watch(403);
    let a_red = decide_post_merge_action(
        &w_red_first_try,
        MainCheckState::Red,
        RollbackBudgets::default(),
    );
    assert!(matches!(a_red, PostMergeAction::OpenRevertPr { .. }));
}
