//! Phase 2f (#155) post-merge rollback + escalation.
//!
//! After a successful merge from the Master Merge Stage (#153), the
//! master records the prior known-good `main` SHA and watches the
//! resulting `main` check suite. If `main` goes red, the master opens a
//! revert PR for the offending issue and auto-merges it through a
//! narrower Rollback Gate. Failures escalate to `needs-human` and emit
//! a Telegram notification — unrelated issues keep moving because each
//! merge carries its own `PostMergeWatch`.

use serde::{Deserialize, Serialize};

/// State of the `main` check suite after the most recent merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MainCheckState {
    /// Required checks are all green on the new `main` SHA.
    Green,
    /// At least one required check failed on the new `main` SHA.
    Red,
    /// Checks are still in progress (the master will revisit on the
    /// next reconcile pass).
    Pending,
}

/// Per-merge watch record. The master persists this when a merge lands;
/// the watch is consulted on subsequent reconcile passes to decide
/// whether the merge needs to be rolled back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostMergeWatch {
    /// PR number whose merge produced the new `main` SHA.
    pub merged_pr: u64,
    /// The `main` SHA BEFORE this merge — the rollback target.
    pub prior_known_good_main_sha: String,
    /// The `main` SHA AFTER this merge — what the watch observes.
    pub new_main_sha: String,
    /// Per-watch rollback attempt counter. Bounded by `RollbackBudgets`.
    pub rollback_attempts: u32,
}

/// Per-watch rollback retry budget. Default 1 — a failed rollback
/// escalates immediately. Operators tune the cap in a future slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackBudgets {
    pub max_attempts: u32,
}

impl Default for RollbackBudgets {
    fn default() -> Self {
        Self { max_attempts: 1 }
    }
}

/// Why a watch was escalated to `needs-human`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "details", rename_all = "snake_case")]
pub enum RollbackEscalationReason {
    /// Attempted the rollback but the gate blocked it (e.g., revert
    /// CI was not green, or the revert wouldn't restore the prior SHA).
    RollbackGateBlocked { detail: String },
    /// Rollback retried `RollbackBudgets::max_attempts` times without
    /// restoring `main` to green.
    BudgetExhausted { attempts: u32 },
    /// `main` is RED after the rollback merged (the rollback itself
    /// failed to restore green) — a human must intervene.
    RollbackDidNotRestoreGreen,
}

/// Closed routing decision for one post-merge observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PostMergeAction {
    /// `main` is green — no rollback needed.
    NoOp,
    /// `main` checks are still running — revisit later.
    Wait,
    /// `main` is red — open a revert PR for the offending merged PR.
    OpenRevertPr {
        offending_pr: u64,
        prior_good_sha: String,
    },
    /// Escalate to a human; carries the typed reason.
    EscalateToHuman { reason: RollbackEscalationReason },
}

/// AC1 / AC4: pure router over the watch + observed main state.
///
/// - `Green` → `NoOp` (the happy case; the watch is cleared).
/// - `Pending` → `Wait` (the master revisits on the next reconcile).
/// - `Red` + budget remaining → `OpenRevertPr { offending_pr, prior_good_sha }`.
/// - `Red` + budget exhausted → `EscalateToHuman { BudgetExhausted }`.
pub fn decide_post_merge_action(
    watch: &PostMergeWatch,
    main_state: MainCheckState,
    budgets: RollbackBudgets,
) -> PostMergeAction {
    match main_state {
        MainCheckState::Green => PostMergeAction::NoOp,
        MainCheckState::Pending => PostMergeAction::Wait,
        MainCheckState::Red => {
            if watch.rollback_attempts >= budgets.max_attempts {
                PostMergeAction::EscalateToHuman {
                    reason: RollbackEscalationReason::BudgetExhausted {
                        attempts: watch.rollback_attempts,
                    },
                }
            } else {
                PostMergeAction::OpenRevertPr {
                    offending_pr: watch.merged_pr,
                    prior_good_sha: watch.prior_known_good_main_sha.clone(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_watch() -> PostMergeWatch {
        PostMergeWatch {
            merged_pr: 42,
            prior_known_good_main_sha: "abc1234567".into(),
            new_main_sha: "def9876543".into(),
            rollback_attempts: 0,
        }
    }

    #[test]
    fn green_main_is_no_op() {
        let r = decide_post_merge_action(
            &base_watch(),
            MainCheckState::Green,
            RollbackBudgets::default(),
        );
        assert_eq!(r, PostMergeAction::NoOp);
    }

    #[test]
    fn pending_main_waits() {
        let r = decide_post_merge_action(
            &base_watch(),
            MainCheckState::Pending,
            RollbackBudgets::default(),
        );
        assert_eq!(r, PostMergeAction::Wait);
    }

    #[test]
    fn red_main_opens_revert_pr_for_offending_pr() {
        let r = decide_post_merge_action(
            &base_watch(),
            MainCheckState::Red,
            RollbackBudgets::default(),
        );
        assert_eq!(
            r,
            PostMergeAction::OpenRevertPr {
                offending_pr: 42,
                prior_good_sha: "abc1234567".into(),
            }
        );
    }

    #[test]
    fn red_with_exhausted_budget_escalates() {
        let mut w = base_watch();
        w.rollback_attempts = 1;
        let r = decide_post_merge_action(&w, MainCheckState::Red, RollbackBudgets::default());
        assert_eq!(
            r,
            PostMergeAction::EscalateToHuman {
                reason: RollbackEscalationReason::BudgetExhausted { attempts: 1 }
            }
        );
    }
}
