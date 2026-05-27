//! Phase 2f (#154) AC5 integration tests for the requalification router.
//! Covers: textual conflict, stale-but-mergeable, successful
//! requalification (post-attempt counter increment), retry exhaustion,
//! and "no stale-green merge" (a stale PR never returns ProceedToMerge).

use overmind::requalification::{
    build_audit, render_audit_json, route_requalification, EscalationReason,
    PrRequalificationState, RecoveryAttempts, RecoveryBudgets, RequalificationRoute,
};

#[test]
fn textual_conflict_routes_to_resolve_conflict() {
    let r = route_requalification(
        PrRequalificationState::Conflicting,
        RecoveryAttempts::default(),
        RecoveryBudgets::default(),
    );
    assert_eq!(r, RequalificationRoute::ResolveConflict { attempt: 1 });
}

#[test]
fn stale_but_mergeable_routes_to_rebase_and_requalify() {
    let r = route_requalification(
        PrRequalificationState::StaleAgainstOlderBase,
        RecoveryAttempts::default(),
        RecoveryBudgets::default(),
    );
    assert_eq!(r, RequalificationRoute::RebaseAndRequalify { attempt: 1 });
}

#[test]
fn successful_requalification_back_to_proceed_after_state_clears() {
    // Round 1: stale-base → rebase attempt 1.
    let r1 = route_requalification(
        PrRequalificationState::StaleAgainstOlderBase,
        RecoveryAttempts {
            conflict: 0,
            stale_base: 0,
        },
        RecoveryBudgets::default(),
    );
    assert_eq!(r1, RequalificationRoute::RebaseAndRequalify { attempt: 1 });

    // Caller persists attempts.stale_base = 1 after this attempt.
    // Round 2: GitHub re-observes; the PR is now mergeable-and-fresh.
    let r2 = route_requalification(
        PrRequalificationState::MergeableAndFresh,
        RecoveryAttempts {
            conflict: 0,
            stale_base: 1,
        },
        RecoveryBudgets::default(),
    );
    assert_eq!(r2, RequalificationRoute::ProceedToMerge);
}

#[test]
fn retry_exhaustion_escalates_to_needs_human() {
    // Conflict counter at budget → escalate.
    let r = route_requalification(
        PrRequalificationState::Conflicting,
        RecoveryAttempts {
            conflict: 3,
            stale_base: 0,
        },
        RecoveryBudgets::default(),
    );
    assert_eq!(
        r,
        RequalificationRoute::NeedsHuman {
            reason: EscalationReason::ConflictBudgetExhausted { attempts: 3 }
        }
    );

    // The audit shape carries the escalation reason for operator replay.
    let a = build_audit(
        99,
        PrRequalificationState::Conflicting,
        RecoveryAttempts {
            conflict: 3,
            stale_base: 0,
        },
        r,
        "2026-05-28T00:00:00.000Z".into(),
    );
    let s = render_audit_json(&a);
    assert!(s.contains("conflict_budget_exhausted"));
}

#[test]
fn stale_pr_never_routes_proceed_to_merge_in_one_step() {
    // AC5 "no stale-green merge": a StaleAgainstOlderBase observation
    // MUST go through RebaseAndRequalify (or NeedsHuman) — never
    // directly to ProceedToMerge.
    for attempts in [
        RecoveryAttempts::default(),
        RecoveryAttempts {
            conflict: 0,
            stale_base: 1,
        },
        RecoveryAttempts {
            conflict: 0,
            stale_base: 2,
        },
    ] {
        let r = route_requalification(
            PrRequalificationState::StaleAgainstOlderBase,
            attempts,
            RecoveryBudgets::default(),
        );
        assert!(
            !matches!(r, RequalificationRoute::ProceedToMerge),
            "stale-base must never route ProceedToMerge in a single step; got {r:?}"
        );
    }
}

#[test]
fn one_pr_escalation_does_not_affect_another_prs_budget() {
    // AC4: exhausting one PR's budget leaves unrelated PRs moving.
    // The router is stateless — different PR audits with independent
    // counters route independently.
    let pr_a_attempts = RecoveryAttempts {
        conflict: 3,
        stale_base: 0,
    };
    let pr_b_attempts = RecoveryAttempts {
        conflict: 0,
        stale_base: 0,
    };
    let route_a = route_requalification(
        PrRequalificationState::Conflicting,
        pr_a_attempts,
        RecoveryBudgets::default(),
    );
    let route_b = route_requalification(
        PrRequalificationState::Conflicting,
        pr_b_attempts,
        RecoveryBudgets::default(),
    );
    assert!(matches!(route_a, RequalificationRoute::NeedsHuman { .. }));
    assert!(matches!(
        route_b,
        RequalificationRoute::ResolveConflict { .. }
    ));
}
