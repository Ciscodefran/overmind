//! Phase 2f (#154) per-PR requalification routing.
//!
//! Pure logic that decides, given a PR's current state observed from
//! GitHub and the per-PR retry counters, whether the PR should
//!   * proceed to the Merge Queue head,
//!   * be routed through `resolve-conflict` and then re-verify/
//!     re-review before re-entering the queue,
//!   * be rebased/updated on the latest `main` and then re-verify/
//!     re-review,
//!   * or be escalated to `needs-human` because the retry budget is
//!     exhausted.
//!
//! The actual replay/rebase mutation is performed by the master in a
//! later issue; this slice lands the contract + budget tracker.

use serde::{Deserialize, Serialize};

/// Summary of the PR's mergeability observed from GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrRequalificationState {
    /// GitHub reports the PR as mergeable AND its latest required CI
    /// ran against the PR's current base SHA.
    MergeableAndFresh,
    /// GitHub reports the PR as textually conflicting with `main`.
    Conflicting,
    /// PR is mergeable, but its green CI was recorded against an older
    /// `main` SHA — the merge would land on a base the checks never
    /// saw.
    StaleAgainstOlderBase,
}

/// Per-PR retry counters. Persisted by the master alongside the
/// candidate's queue entry. Each recovery type has its own counter so a
/// repeatedly stale-base PR can still get the full conflict budget if
/// it later becomes textually conflicting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryAttempts {
    pub conflict: u32,
    pub stale_base: u32,
}

/// Per-recovery-type retry budgets. The default is 3 attempts each;
/// operators tune via the `.overmind/merge-policy.yaml` extension in a
/// future slice (#155+). For #154 the defaults are baked in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryBudgets {
    pub conflict_max: u32,
    pub stale_base_max: u32,
}

impl Default for RecoveryBudgets {
    fn default() -> Self {
        Self {
            conflict_max: 3,
            stale_base_max: 3,
        }
    }
}

/// Why a PR was escalated to `needs-human`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "details", rename_all = "snake_case")]
pub enum EscalationReason {
    ConflictBudgetExhausted { attempts: u32 },
    StaleBaseBudgetExhausted { attempts: u32 },
}

/// The closed routing decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "route", rename_all = "snake_case")]
pub enum RequalificationRoute {
    /// PR is fresh and mergeable — proceed to the Merge Queue head.
    ProceedToMerge,
    /// Route through the `resolve-conflict` stage; this is the Nth
    /// recovery attempt.
    ResolveConflict { attempt: u32 },
    /// Rebase/update on the latest `main`, then re-verify + re-review.
    RebaseAndRequalify { attempt: u32 },
    /// Recovery budget exhausted; escalate to a human.
    NeedsHuman { reason: EscalationReason },
}

/// Pure router. `attempts` records counts BEFORE this routing call;
/// the caller persists the incremented value when the route is
/// `ResolveConflict` or `RebaseAndRequalify`. AC3: budgets enforced
/// strictly — when `attempts.<kind> >= budget.<kind>` the route is
/// `NeedsHuman` with the typed reason.
pub fn route_requalification(
    state: PrRequalificationState,
    attempts: RecoveryAttempts,
    budgets: RecoveryBudgets,
) -> RequalificationRoute {
    match state {
        PrRequalificationState::MergeableAndFresh => RequalificationRoute::ProceedToMerge,
        PrRequalificationState::Conflicting => {
            if attempts.conflict >= budgets.conflict_max {
                RequalificationRoute::NeedsHuman {
                    reason: EscalationReason::ConflictBudgetExhausted {
                        attempts: attempts.conflict,
                    },
                }
            } else {
                RequalificationRoute::ResolveConflict {
                    attempt: attempts.conflict + 1,
                }
            }
        }
        PrRequalificationState::StaleAgainstOlderBase => {
            if attempts.stale_base >= budgets.stale_base_max {
                RequalificationRoute::NeedsHuman {
                    reason: EscalationReason::StaleBaseBudgetExhausted {
                        attempts: attempts.stale_base,
                    },
                }
            } else {
                RequalificationRoute::RebaseAndRequalify {
                    attempt: attempts.stale_base + 1,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_and_mergeable_proceeds_to_merge() {
        let r = route_requalification(
            PrRequalificationState::MergeableAndFresh,
            RecoveryAttempts::default(),
            RecoveryBudgets::default(),
        );
        assert_eq!(r, RequalificationRoute::ProceedToMerge);
    }

    #[test]
    fn first_conflict_routes_to_resolve_conflict_attempt_1() {
        let r = route_requalification(
            PrRequalificationState::Conflicting,
            RecoveryAttempts::default(),
            RecoveryBudgets::default(),
        );
        assert_eq!(r, RequalificationRoute::ResolveConflict { attempt: 1 });
    }

    #[test]
    fn stale_base_routes_to_rebase_attempt_1() {
        let r = route_requalification(
            PrRequalificationState::StaleAgainstOlderBase,
            RecoveryAttempts::default(),
            RecoveryBudgets::default(),
        );
        assert_eq!(r, RequalificationRoute::RebaseAndRequalify { attempt: 1 });
    }

    #[test]
    fn conflict_budget_exhausted_escalates() {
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
    }

    #[test]
    fn stale_base_budget_exhausted_escalates() {
        let r = route_requalification(
            PrRequalificationState::StaleAgainstOlderBase,
            RecoveryAttempts {
                conflict: 0,
                stale_base: 3,
            },
            RecoveryBudgets::default(),
        );
        assert_eq!(
            r,
            RequalificationRoute::NeedsHuman {
                reason: EscalationReason::StaleBaseBudgetExhausted { attempts: 3 }
            }
        );
    }

    #[test]
    fn budgets_are_independent_per_recovery_type() {
        // Conflict budget exhausted, but stale-base counter is 0 →
        // a state flip to stale-base still gets a fresh retry.
        let attempts = RecoveryAttempts {
            conflict: 3,
            stale_base: 0,
        };
        let r = route_requalification(
            PrRequalificationState::StaleAgainstOlderBase,
            attempts,
            RecoveryBudgets::default(),
        );
        assert_eq!(r, RequalificationRoute::RebaseAndRequalify { attempt: 1 });
    }

    #[test]
    fn attempt_increments_returned_value() {
        let r = route_requalification(
            PrRequalificationState::Conflicting,
            RecoveryAttempts {
                conflict: 2,
                stale_base: 0,
            },
            RecoveryBudgets::default(),
        );
        assert_eq!(r, RequalificationRoute::ResolveConflict { attempt: 3 });
    }
}
