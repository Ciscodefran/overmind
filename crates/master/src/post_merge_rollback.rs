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

/// AC3 inputs to the Rollback Gate. Pure data; caller observes each
/// field from GitHub. `Copy` is fine — two booleans only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RollbackGateInputs {
    /// Does the revert PR, when merged, restore `main` to the prior
    /// known-good SHA the master recorded before the offending merge?
    pub revert_restores_prior_sha: bool,
    /// Is the revert PR's own CI green on its current base?
    pub revert_ci_green: bool,
}

/// Why the Rollback Gate refused a revert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum RollbackBlockReason {
    /// The revert PR would not actually restore the prior SHA.
    RevertDoesNotRestorePriorSha,
    /// The revert PR's CI is not green.
    RevertCiNotGreen,
}

/// Closed decision from the Rollback Gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum RollbackGateDecision {
    Eligible,
    Blocked { reasons: Vec<RollbackBlockReason> },
}

/// AC3: pure rollback-eligibility evaluator. Both conditions must hold
/// for `Eligible`; otherwise `Blocked` accumulates every reason.
pub fn evaluate_rollback_gate(inputs: RollbackGateInputs) -> RollbackGateDecision {
    let mut reasons = Vec::new();
    if !inputs.revert_restores_prior_sha {
        reasons.push(RollbackBlockReason::RevertDoesNotRestorePriorSha);
    }
    if !inputs.revert_ci_green {
        reasons.push(RollbackBlockReason::RevertCiNotGreen);
    }
    if reasons.is_empty() {
        RollbackGateDecision::Eligible
    } else {
        RollbackGateDecision::Blocked { reasons }
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    #[test]
    fn both_inputs_pass_yields_eligible() {
        let d = evaluate_rollback_gate(RollbackGateInputs {
            revert_restores_prior_sha: true,
            revert_ci_green: true,
        });
        assert_eq!(d, RollbackGateDecision::Eligible);
    }

    #[test]
    fn missing_restore_blocks() {
        let d = evaluate_rollback_gate(RollbackGateInputs {
            revert_restores_prior_sha: false,
            revert_ci_green: true,
        });
        match d {
            RollbackGateDecision::Blocked { reasons } => {
                assert_eq!(
                    reasons,
                    vec![RollbackBlockReason::RevertDoesNotRestorePriorSha]
                );
            }
            _ => panic!(),
        }
    }

    #[test]
    fn red_revert_ci_blocks() {
        let d = evaluate_rollback_gate(RollbackGateInputs {
            revert_restores_prior_sha: true,
            revert_ci_green: false,
        });
        match d {
            RollbackGateDecision::Blocked { reasons } => {
                assert_eq!(reasons, vec![RollbackBlockReason::RevertCiNotGreen]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn both_inputs_failing_yields_two_block_reasons() {
        let d = evaluate_rollback_gate(RollbackGateInputs {
            revert_restores_prior_sha: false,
            revert_ci_green: false,
        });
        match d {
            RollbackGateDecision::Blocked { reasons } => assert_eq!(reasons.len(), 2),
            _ => panic!(),
        }
    }
}

/// Operator-readable audit line for one post-merge decision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PostMergeAudit {
    pub merged_pr: u64,
    pub main_state: MainCheckState,
    pub action: PostMergeAction,
    pub at: String,
}

pub fn build_audit(
    watch: &PostMergeWatch,
    main_state: MainCheckState,
    action: PostMergeAction,
    now_rfc3339: String,
) -> PostMergeAudit {
    PostMergeAudit {
        merged_pr: watch.merged_pr,
        main_state,
        action,
        at: now_rfc3339,
    }
}

pub fn render_audit_json(audit: &PostMergeAudit) -> String {
    serde_json::to_string(audit)
        .unwrap_or_else(|e| serde_json::json!({ "render_error": e.to_string() }).to_string())
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    fn base_watch() -> PostMergeWatch {
        PostMergeWatch {
            merged_pr: 7,
            prior_known_good_main_sha: "old".into(),
            new_main_sha: "new".into(),
            rollback_attempts: 0,
        }
    }

    #[test]
    fn green_audit_renders_no_op() {
        let a = build_audit(
            &base_watch(),
            MainCheckState::Green,
            PostMergeAction::NoOp,
            "2026-05-28T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("\"merged_pr\":7"));
        assert!(s.contains("\"main_state\":\"green\""));
        assert!(s.contains("\"action\":\"no_op\""));
    }

    #[test]
    fn escalation_audit_carries_typed_reason() {
        let a = build_audit(
            &base_watch(),
            MainCheckState::Red,
            PostMergeAction::EscalateToHuman {
                reason: RollbackEscalationReason::BudgetExhausted { attempts: 1 },
            },
            "2026-05-28T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("escalate_to_human"));
        assert!(s.contains("budget_exhausted"));
        assert!(s.contains("\"attempts\":1"));
    }
}

/// AC4: notification surface. Production wires a Telegram bot; tests
/// use `FakeNotifier`; the daemon's startup wires `LogNotifier` until
/// the Telegram token is configured.
pub trait Notifier: Send + Sync {
    fn notify_escalation(&self, audit: &PostMergeAudit);
}

/// Records every escalation call for tests.
#[derive(Debug, Default)]
pub struct FakeNotifier {
    calls: std::sync::Mutex<Vec<PostMergeAudit>>,
}

impl FakeNotifier {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn calls(&self) -> Vec<PostMergeAudit> {
        self.calls.lock().unwrap().clone()
    }
}

impl Notifier for FakeNotifier {
    fn notify_escalation(&self, audit: &PostMergeAudit) {
        self.calls.lock().unwrap().push(audit.clone());
    }
}

/// Production stub: emits a `tracing::warn!` line until the Telegram
/// wire lands. Operators see the escalation in `journalctl` immediately.
#[derive(Debug, Default)]
pub struct LogNotifier;

impl Notifier for LogNotifier {
    fn notify_escalation(&self, audit: &PostMergeAudit) {
        let line = render_audit_json(audit);
        tracing::warn!(target: "overmind::rollback", "{line}");
    }
}

#[cfg(test)]
mod notifier_tests {
    use super::*;

    #[test]
    fn fake_notifier_records_calls() {
        let n = FakeNotifier::new();
        let audit = PostMergeAudit {
            merged_pr: 1,
            main_state: MainCheckState::Red,
            action: PostMergeAction::EscalateToHuman {
                reason: RollbackEscalationReason::BudgetExhausted { attempts: 1 },
            },
            at: "t".into(),
        };
        n.notify_escalation(&audit);
        n.notify_escalation(&audit);
        assert_eq!(n.calls().len(), 2);
    }
}
