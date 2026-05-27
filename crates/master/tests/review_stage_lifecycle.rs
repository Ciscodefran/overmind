//! Phase 2f (#151) AC5 fake-seam tests for the review stage contract.
//! Covers: approved, revise, failed, pending, no-independent-reviewer,
//! and the happy-path different-provider selection.

use overmind::account_selector::{AccountPolicy, SelectionContext, SelectorCandidate};
use overmind::review_stage::{
    route_after_review, select_independent_reviewer, IndependentReviewerOutcome, NeedsHumanReason,
    ReviewVerdict, RouteAfterReview,
};

fn cand(id: &str, provider: &str) -> SelectorCandidate {
    SelectorCandidate {
        account_id: id.to_string(),
        alias: id.to_string(),
        group: "g".to_string(),
        provider: provider.to_string(),
        enabled: true,
        tombstoned: false,
        weight: 1,
        supported_models: vec![],
        active_lease_count: 0,
        max_concurrent_leases: 1,
        active_cooldown: false,
        auth_health_ok: true,
        last_selected_at: None,
    }
}

fn ctx() -> SelectionContext {
    SelectionContext {
        stage: "review".into(),
        requested_model: None,
        prior_stage_account_id: None,
        prior_stage_group: None,
        prior_stage_provider: Some("claude".into()),
        policy_name: "p".into(),
        tiebreak_seed: "seed".into(),
    }
}

#[test]
fn approved_verdict_routes_to_merge_queue() {
    let r = route_after_review(ReviewVerdict::Approved, None, None);
    assert_eq!(r, RouteAfterReview::ToMergeQueue);
}

#[test]
fn revise_verdict_carries_rationale_back_into_followup_cycle() {
    let r = route_after_review(
        ReviewVerdict::Revise,
        Some("missing edge case: empty body".into()),
        None,
    );
    assert_eq!(
        r,
        RouteAfterReview::RevisitExecute {
            reviewer_rationale: "missing edge case: empty body".into(),
        }
    );
}

#[test]
fn failed_verdict_escalates_with_detail() {
    let r = route_after_review(ReviewVerdict::Failed, None, Some("runner OOM".into()));
    assert_eq!(
        r,
        RouteAfterReview::NeedsHuman {
            reason: NeedsHumanReason::ReviewStageFailed {
                detail: "runner OOM".into(),
            }
        }
    );
}

#[test]
fn pending_verdict_is_noop() {
    let r = route_after_review(ReviewVerdict::Pending, None, None);
    assert_eq!(r, RouteAfterReview::NoOp);
}

#[test]
fn no_independent_reviewer_escalates() {
    // Only same-provider candidates available -> selection must escalate
    // (AC3 fail-closed). The wrapper returns NoIndependentReviewer; the
    // caller maps that into NeedsHuman { NoIndependentReviewer{..} }.
    let cands = vec![cand("a", "claude"), cand("b", "claude")];
    let out = select_independent_reviewer("claude", &cands, &AccountPolicy::default(), &ctx());
    assert_eq!(
        out,
        IndependentReviewerOutcome::NoIndependentReviewer {
            implementer_provider: "claude".into(),
        }
    );
}

#[test]
fn independent_reviewer_picks_different_provider_when_available() {
    let cands = vec![cand("a", "claude"), cand("b", "codex")];
    let out = select_independent_reviewer("claude", &cands, &AccountPolicy::default(), &ctx());
    match out {
        IndependentReviewerOutcome::Selected(s) => match s {
            overmind::account_selector::SelectionOutcome::Selected { account_id, .. } => {
                assert_eq!(account_id, "b");
            }
            other => panic!("expected Selected(b); got {other:?}"),
        },
        other => panic!("expected Selected; got {other:?}"),
    }
}
