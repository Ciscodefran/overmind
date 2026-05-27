//! Phase 2f (#151) Independent Review Stage.
//!
//! Owns the normalized review verdict contract and the post-review
//! routing decision. The actual master-side dispatch that consumes a
//! verdict (merge-queue insertion, follow-up creation, escalation
//! application) is wired by later issues (#152-#155). This module
//! provides the pure contract and the independence-checking reviewer
//! selection wrapper.

use serde::{Deserialize, Serialize};

/// The normalized review verdict (AC1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewVerdict {
    /// Reviewer accepts the work as-is; eligible for merge queue.
    Approved,
    /// Reviewer requests changes; re-enters the implementation path
    /// through the existing bounded follow-up/fix cycle.
    Revise,
    /// Review itself could not produce a verdict (runner error,
    /// timeout, malformed output). Treated as a stage-level failure.
    Failed,
    /// Review is still in progress / not yet produced. Used by reconcile
    /// passes that observe an in-flight review without forcing a state
    /// transition.
    Pending,
}

impl ReviewVerdict {
    /// The wire string (matches the serde `rename_all = "lowercase"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            ReviewVerdict::Approved => "approved",
            ReviewVerdict::Revise => "revise",
            ReviewVerdict::Failed => "failed",
            ReviewVerdict::Pending => "pending",
        }
    }
}

/// The decision a verdict drives after the review stage emits it.
/// Pure value; the master executes the route in a later issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteAfterReview {
    /// AC1: approved work becomes merge-eligible (the merge gate is the
    /// next decision point in #152/#153).
    ToMergeQueue,
    /// AC4: revise re-enters the implementation path via the existing
    /// bounded follow-up/fix cycle. Carries the reviewer-supplied
    /// rationale so the follow-up issue body is operator-readable.
    RevisitExecute { reviewer_rationale: String },
    /// AC3 OR Failed: escalate to a human operator. Carries the typed
    /// reason so the audit + Workpad render an actionable line.
    NeedsHuman { reason: NeedsHumanReason },
    /// Pending: no transition. The master leaves state unchanged and
    /// will observe again on the next reconcile pass.
    NoOp,
}

/// Why a review stage hit the needs-human escalation path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeedsHumanReason {
    /// AC3: no different-provider reviewer was eligible. The implementer
    /// provider is the only available pool.
    NoIndependentReviewer { implementer_provider: String },
    /// The review stage itself failed (runner error or invalid output).
    ReviewStageFailed { detail: String },
}

/// AC4 / AC3: compute the post-review routing decision purely from the
/// verdict + the reviewer-supplied rationale / failure detail. The caller
/// (master) supplies the independent-reviewer-eligibility flag via the
/// separate `select_independent_reviewer` selector wrapper; splitting
/// selection (impure / DB) from the routing decision (pure) keeps the
/// contract testable.
pub fn route_after_review(
    verdict: ReviewVerdict,
    reviewer_rationale: Option<String>,
    failure_detail: Option<String>,
) -> RouteAfterReview {
    match verdict {
        ReviewVerdict::Approved => RouteAfterReview::ToMergeQueue,
        ReviewVerdict::Revise => RouteAfterReview::RevisitExecute {
            reviewer_rationale: reviewer_rationale.unwrap_or_default(),
        },
        ReviewVerdict::Failed => RouteAfterReview::NeedsHuman {
            reason: NeedsHumanReason::ReviewStageFailed {
                detail: failure_detail.unwrap_or_else(|| "(no detail provided)".into()),
            },
        },
        ReviewVerdict::Pending => RouteAfterReview::NoOp,
    }
}

use crate::account_selector::{
    select_account, AccountPolicy, SelectionContext, SelectionOutcome, SelectorCandidate,
};

/// AC2/AC3: result of trying to pick an independent reviewer (different
/// provider than the implementer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndependentReviewerOutcome {
    /// A different-provider reviewer was selected. Carries the master
    /// `SelectionOutcome` so existing audit/dispatch wiring is reused.
    Selected(SelectionOutcome),
    /// No different-provider reviewer was eligible (every candidate is
    /// either the implementer's provider, on cooldown, etc.). The
    /// caller must route this to `NeedsHuman`.
    NoIndependentReviewer { implementer_provider: String },
}

/// AC2: select an independent reviewer. Hard-excludes the implementer's
/// provider by stamping the implementer provider into `provider_deny`
/// (a deny filter, not a soft preference). If selection yields no
/// candidate (because every remaining candidate is the implementer's
/// provider, or every different-provider candidate is excluded for some
/// other reason), return `NoIndependentReviewer` so the caller escalates
/// without producing an approved verdict — AC3 fail-closed.
pub fn select_independent_reviewer(
    implementer_provider: &str,
    candidates: &[SelectorCandidate],
    base_policy: &AccountPolicy,
    ctx: &SelectionContext,
) -> IndependentReviewerOutcome {
    let mut policy = base_policy.clone();
    if !policy
        .provider_deny
        .iter()
        .any(|p| p == implementer_provider)
    {
        policy.provider_deny.push(implementer_provider.to_string());
    }
    let outcome = select_account(candidates, &policy, ctx);
    match outcome {
        SelectionOutcome::Selected { .. } => IndependentReviewerOutcome::Selected(outcome),
        // Fail-closed: any non-selection outcome (cooldown, capacity,
        // policy-excluded, auth-invalid) becomes `NoIndependentReviewer`
        // because we cannot produce an approved verdict without a real
        // different-provider reviewer. The pure routing layer maps this
        // to `RouteAfterReview::NeedsHuman { NoIndependentReviewer }`.
        SelectionOutcome::NoEligibleAllCooldown { .. }
        | SelectionOutcome::NoEligibleBlocked { .. } => {
            IndependentReviewerOutcome::NoIndependentReviewer {
                implementer_provider: implementer_provider.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod selector_tests {
    use super::*;
    use crate::account_selector::*;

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

    fn ctx_for(stage: &str) -> SelectionContext {
        SelectionContext {
            stage: stage.to_string(),
            requested_model: None,
            prior_stage_account_id: None,
            prior_stage_group: None,
            prior_stage_provider: None,
            policy_name: "p".to_string(),
            tiebreak_seed: "seed".to_string(),
        }
    }

    #[test]
    fn picks_different_provider_when_available() {
        let cands = vec![cand("a", "claude"), cand("b", "codex")];
        let out = select_independent_reviewer(
            "claude",
            &cands,
            &AccountPolicy::default(),
            &ctx_for("review"),
        );
        match out {
            IndependentReviewerOutcome::Selected(SelectionOutcome::Selected {
                account_id, ..
            }) => {
                assert_eq!(account_id, "b");
            }
            other => panic!("expected Selected(Selected); got {other:?}"),
        }
    }

    #[test]
    fn escalates_when_only_same_provider_available() {
        let cands = vec![cand("a", "claude"), cand("b", "claude")];
        let out = select_independent_reviewer(
            "claude",
            &cands,
            &AccountPolicy::default(),
            &ctx_for("review"),
        );
        assert_eq!(
            out,
            IndependentReviewerOutcome::NoIndependentReviewer {
                implementer_provider: "claude".to_string(),
            }
        );
    }

    #[test]
    fn provider_deny_is_additive_to_caller_supplied_policy() {
        // The caller passes a policy that already denies "gemini"; the
        // wrapper still adds "claude" (the implementer) on top — the
        // surviving eligible candidate is "codex".
        let base = AccountPolicy {
            provider_deny: vec!["gemini".to_string()],
            ..Default::default()
        };
        let cands = vec![
            cand("a", "claude"),
            cand("b", "gemini"),
            cand("c", "codex"),
        ];
        let out = select_independent_reviewer("claude", &cands, &base, &ctx_for("review"));
        match out {
            IndependentReviewerOutcome::Selected(SelectionOutcome::Selected {
                account_id, ..
            }) => {
                assert_eq!(account_id, "c");
            }
            other => panic!("expected Selected(c); got {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_serializes_lowercase() {
        for (v, s) in [
            (ReviewVerdict::Approved, "\"approved\""),
            (ReviewVerdict::Revise, "\"revise\""),
            (ReviewVerdict::Failed, "\"failed\""),
            (ReviewVerdict::Pending, "\"pending\""),
        ] {
            assert_eq!(serde_json::to_string(&v).unwrap(), s);
            let back: ReviewVerdict = serde_json::from_str(s).unwrap();
            assert_eq!(back, v);
            // `as_str` is the single wire vocabulary — must agree with
            // the serde representation (sans quotes).
            assert_eq!(format!("\"{}\"", v.as_str()), s);
        }
    }

    #[test]
    fn approved_routes_to_merge_queue() {
        let r = route_after_review(ReviewVerdict::Approved, None, None);
        assert_eq!(r, RouteAfterReview::ToMergeQueue);
    }

    #[test]
    fn revise_carries_reviewer_rationale_into_followup() {
        let r = route_after_review(
            ReviewVerdict::Revise,
            Some("tighten lock ordering".into()),
            None,
        );
        assert_eq!(
            r,
            RouteAfterReview::RevisitExecute {
                reviewer_rationale: "tighten lock ordering".into(),
            }
        );
    }

    #[test]
    fn failed_routes_to_needs_human_with_detail() {
        let r = route_after_review(
            ReviewVerdict::Failed,
            None,
            Some("runner timed out".into()),
        );
        assert_eq!(
            r,
            RouteAfterReview::NeedsHuman {
                reason: NeedsHumanReason::ReviewStageFailed {
                    detail: "runner timed out".into(),
                }
            }
        );
    }

    #[test]
    fn pending_is_noop() {
        let r = route_after_review(ReviewVerdict::Pending, None, None);
        assert_eq!(r, RouteAfterReview::NoOp);
    }
}
