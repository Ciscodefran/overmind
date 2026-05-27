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
