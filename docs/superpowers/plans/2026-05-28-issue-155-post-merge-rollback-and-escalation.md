# Post-Merge Rollback + Escalation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** After an autonomous merge (#153), the master records the prior known-good `main` SHA and watches the new `main`'s check suite. If `main` goes red, the master opens a revert PR tied to the offending issue and auto-merges it through a narrower **Rollback Gate**: the revert is permitted only when it restores the prior known-good SHA and its CI is green. Failed rollback, repeated red results, or exhausted retry budget applies `needs-human`, records rollback audit evidence, and sends a Telegram notification — while unrelated issues keep moving.

**Architecture:** New module `post_merge_rollback.rs` owns the pure rollback decision logic and the audit shape. A new `MainCheckState` summarises the post-merge `main` CI state (`Green | Red | Pending`). The master records a `PostMergeWatch { last_known_good_main_sha, last_merged_pr, last_merged_main_sha, rollback_attempts }` per successful merge. A `decide_post_merge_action(watch, main_state, rollback_budgets) -> PostMergeAction` returns one of `NoOp | OpenRevertPr { offending_issue, prior_good_sha } | AutoMergeRevert | EscalateToHuman { reason }`. A new `RollbackGateInputs { revert_restores_prior_sha, revert_ci_green }` feeds a pure `RollbackGateDecision { Eligible | Blocked { reasons } }`. Notifications go through a new `Notifier` trait with a `FakeNotifier` (recording) and a `LogNotifier` (production stub that emits a `tracing::warn!` until the Telegram wire is added).

This slice lands the contract + audit + notification seam + tests. The actual `gh pr create --revert` mutation and the watch-loop master wiring are stubbed; the master will pick this up alongside #156's acceptance smoke.

**Tech Stack:** Rust 2021, workspace crates only. Reuses #152 `merge_gate::BaseCiStatus` concept patterns, #154 `EscalationReason` patterns.

---

## File Structure

**New files:**
- `crates/master/src/post_merge_rollback.rs` — pure decision logic + `MainCheckState` + `PostMergeWatch` + `RollbackGateInputs/Decision` + audit shape + `Notifier` trait + `FakeNotifier`/`LogNotifier`.
- `crates/master/tests/post_merge_rollback_lifecycle.rs` — fake-seam tests covering all AC5 paths.

**Modified files:**
- `crates/master/src/lib.rs` — `pub mod post_merge_rollback;`.
- `CONTEXT.md` — add **Post-Merge Watch** + **Rollback Gate** terms.

---

### Task 1: `MainCheckState` + `PostMergeWatch` + `PostMergeAction`

**Files:**
- Create: `crates/master/src/post_merge_rollback.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Module + tests**

Create `crates/master/src/post_merge_rollback.rs`:

```rust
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
    EscalateToHuman {
        reason: RollbackEscalationReason,
    },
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
        let r = decide_post_merge_action(&base_watch(), MainCheckState::Green, RollbackBudgets::default());
        assert_eq!(r, PostMergeAction::NoOp);
    }

    #[test]
    fn pending_main_waits() {
        let r = decide_post_merge_action(&base_watch(), MainCheckState::Pending, RollbackBudgets::default());
        assert_eq!(r, PostMergeAction::Wait);
    }

    #[test]
    fn red_main_opens_revert_pr_for_offending_pr() {
        let r = decide_post_merge_action(&base_watch(), MainCheckState::Red, RollbackBudgets::default());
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
```

Add `pub mod post_merge_rollback;` to `crates/master/src/lib.rs`.

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib post_merge_rollback -- --nocapture
```
Expected: 4 PASS.

```bash
git add crates/master/src/post_merge_rollback.rs crates/master/src/lib.rs
git commit -m "Issue 155: post_merge_rollback — PostMergeWatch + decide_post_merge_action"
```

---

### Task 2: Rollback Gate (narrower than the main Merge Gate)

**Files:**
- Modify: `crates/master/src/post_merge_rollback.rs`

The Rollback Gate is intentionally narrower than the main Merge Gate (#152): it only needs to confirm (a) the revert PR restores the prior known-good `main` SHA and (b) the revert PR's CI is green. No review, no policy hash, no up-to-date check.

- [ ] **Step 1: Add the gate + tests**

Append to `crates/master/src/post_merge_rollback.rs`:

```rust
/// AC3 inputs to the Rollback Gate. Pure data; caller observes each
/// field from GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackGateInputs {
    /// Does the revert PR, when merged, restore `main` to the prior
    /// known-good SHA the master recorded before the offending merge?
    pub revert_restores_prior_sha: bool,
    /// Is the revert PR's own CI green on its current base?
    pub revert_ci_green: bool,
}

/// Why the Rollback Gate refused a revert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
                assert_eq!(reasons, vec![RollbackBlockReason::RevertDoesNotRestorePriorSha]);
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
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib post_merge_rollback -- --nocapture
```
Expected: 8 PASS (4 + 4).

```bash
git add crates/master/src/post_merge_rollback.rs
git commit -m "Issue 155: post_merge_rollback — Rollback Gate (restore-prior + CI green)"
```

---

### Task 3: Audit shape + JSON rendering

**Files:**
- Modify: `crates/master/src/post_merge_rollback.rs`

- [ ] **Step 1: Append the audit shape + tests**

Append to `crates/master/src/post_merge_rollback.rs`:

```rust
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
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib post_merge_rollback -- --nocapture
```
Expected: 10 PASS (4 + 4 + 2).

```bash
git add crates/master/src/post_merge_rollback.rs
git commit -m "Issue 155: post_merge_rollback — PostMergeAudit + JSON renderer"
```

---

### Task 4: Notifier seam (Telegram-ready)

**Files:**
- Modify: `crates/master/src/post_merge_rollback.rs`

- [ ] **Step 1: Add the trait + Fake + Log impls + tests**

Append to `crates/master/src/post_merge_rollback.rs`:

```rust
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
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib post_merge_rollback -- --nocapture
```
Expected: 11 PASS.

```bash
git add crates/master/src/post_merge_rollback.rs
git commit -m "Issue 155: post_merge_rollback — Notifier trait + FakeNotifier + LogNotifier"
```

---

### Task 5: Integration tests — AC5 paths

**Files:**
- Create: `crates/master/tests/post_merge_rollback_lifecycle.rs`

- [ ] **Step 1: Test file**

Create `crates/master/tests/post_merge_rollback_lifecycle.rs`:

```rust
//! Phase 2f (#155) AC5 fake-seam integration tests for the post-merge
//! rollback contract. Covers: green no-op, red-main rollback success,
//! rollback-gate block, escalation, and unrelated-issue continuation.

use overmind::post_merge_rollback::{
    FakeNotifier, MainCheckState, Notifier, PostMergeAction, PostMergeWatch, RollbackBudgets,
    RollbackEscalationReason, RollbackGateDecision, RollbackGateInputs,
    build_audit, decide_post_merge_action, evaluate_rollback_gate, render_audit_json,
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
    let audit = build_audit(&w, MainCheckState::Red, action, "2026-05-28T00:00:00.000Z".into());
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
    let a_good = decide_post_merge_action(&w_good, MainCheckState::Green, RollbackBudgets::default());
    assert_eq!(a_good, PostMergeAction::NoOp);

    let w_red_first_try = watch(403);
    let a_red = decide_post_merge_action(&w_red_first_try, MainCheckState::Red, RollbackBudgets::default());
    assert!(matches!(a_red, PostMergeAction::OpenRevertPr { .. }));
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --test post_merge_rollback_lifecycle -- --nocapture
```
Expected: 6 PASS.

```bash
git add crates/master/tests/post_merge_rollback_lifecycle.rs
git commit -m "Issue 155: post_merge_rollback_lifecycle integration tests — AC5 paths"
```

---

### Task 6: CONTEXT + final sweep

**Files:**
- Modify: `CONTEXT.md`

- [ ] **Step 1: Add CONTEXT terms**

Append to `CONTEXT.md` (after #154's Requalification Route + Recovery Budget terms):

```markdown
**Post-Merge Watch**:
The Phase 2f (#155) per-merge record `{ merged_pr, prior_known_good_main_sha, new_main_sha, rollback_attempts }` the master persists after each autonomous merge. Drives `decide_post_merge_action` on subsequent reconcile passes: green → NoOp, pending → Wait, red → OpenRevertPr (or EscalateToHuman when the rollback budget is exhausted). Each PR carries its own watch so one bad merge cannot block unrelated issues.
_Avoid_: post-merge state, main watcher

**Rollback Gate**:
The Phase 2f (#155) narrower-than-Merge-Gate evaluator for revert PRs. Returns `Eligible` only when the revert PR restores the prior known-good `main` SHA AND the revert PR's CI is green. Reasons accumulate in `Blocked { reasons }` so the operator sees every blocker. Independent of #152's Merge Gate (no policy/review/up-to-date checks — a revert is allowed to land without those gates because it is mechanical and only restores known-good state).
_Avoid_: revert gate, rollback policy
```

- [ ] **Step 2: Final fmt + clippy + test**

```bash
cargo fmt -- crates/master/src/post_merge_rollback.rs crates/master/tests/post_merge_rollback_lifecycle.rs
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p overmind
```

Restore unrelated drift with `git checkout --`.

- [ ] **Step 3: Commit**

```bash
git add CONTEXT.md crates/master/src/post_merge_rollback.rs crates/master/tests/post_merge_rollback_lifecycle.rs 2>/dev/null
git commit -m "Issue 155: CONTEXT terms + scope-tight fmt"
```

---

## Spec-Coverage Self-Review

- AC1 (master records prior known-good `main` SHA and watches the resulting check suite) — Task 1 (`PostMergeWatch.prior_known_good_main_sha` + `new_main_sha`; `MainCheckState`).
- AC2 (red `main` creates revert PR tied to offending issue + records rollback audit evidence) — Tasks 1, 3 (`OpenRevertPr { offending_pr, prior_good_sha }` + `PostMergeAudit`/`render_audit_json`).
- AC3 (rollback auto-merges only when revert restores prior SHA AND revert CI green) — Task 2 (Rollback Gate Eligible iff both flags true).
- AC4 (failed rollback / repeated red / exhausted budget applies `needs-human` and sends Telegram notification; unrelated issues keep moving) — Tasks 1 (`EscalateToHuman`), 4 (`Notifier`/`FakeNotifier`/`LogNotifier`), 5 (`unrelated_issues_continue_each_pr_has_independent_watch`).
- AC5 (tests for green no-op, red-main rollback success, rollback gate block, escalation, unrelated-issue continuation) — Task 5.

No placeholders. Every step has real code or real commands.

## Out of scope (later issues)

- Actual `gh pr create --revert` mutation — wiring lands in #156 acceptance smoke.
- Telegram bot wiring — `LogNotifier` is the stub until token configuration lands.
- Persisting `PostMergeWatch` to the state DB — added when the master starts driving the watch end-to-end.
- Persisting per-PR `rollback_attempts` counter — same.
