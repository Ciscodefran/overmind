# Conflict + Stale-Base Requalification Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the per-PR requalification routing that drives a `CONFLICTING` PR through `resolve-conflict → verify → review → merge`, and a non-conflicting-but-stale (green-against-old-base) PR through `rebase/update → verify → review → merge`. Retry budgets bound each recovery type; exhausted recovery applies `needs-human` while leaving unrelated issues moving.

**Architecture:** New module `requalification.rs` owns the pure routing decision. A new `PrRequalificationState { Mergeable | Conflicting | StaleAgainstOlderBase }` summarises the GitHub-side observation; a new `RecoveryAttempts { conflict: u32, stale_base: u32 }` carries the per-PR retry counts; a closed `RequalificationRoute { ProceedToMerge | ResolveConflict { attempt } | RebaseAndRequalify { attempt } | NeedsHuman { reason } }` is the routing decision. `route_requalification(state, attempts, policy)` is pure. `policy` is a new `RecoveryBudgets { conflict_max: u32, stale_base_max: u32 }` (defaults 3 / 3). The Merge Queue's existing `requalification_marks` becomes the trigger: when the master clears a mark, it consults this router instead of going straight back to the gate. The actual replay/rebase mutation lives later; #154 lands the routing contract + retry budgets + tests.

**Tech Stack:** Rust 2021, workspace crates only.

---

## File Structure

**New files:**
- `crates/master/src/requalification.rs` — pure router + types.
- `crates/master/tests/requalification_lifecycle.rs` — integration coverage for AC5.

**Modified files:**
- `crates/master/src/lib.rs` — `pub mod requalification;`.
- `crates/master/src/merge_gate.rs` (optional) — re-export `BaseCiStatus` only if `requalification` needs the same enum; if not, leave as-is.
- `CONTEXT.md` — add **Requalification Route** + **Recovery Budget** terms.

---

### Task 1: Types + retry budgets

**Files:**
- Create: `crates/master/src/requalification.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Module with types + tests**

Create `crates/master/src/requalification.rs`:

```rust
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
```

Add `pub mod requalification;` to `crates/master/src/lib.rs` (alphabetical-ish near `reconciliation`).

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib requalification -- --nocapture
```
Expected: 7 PASS.

```bash
git add crates/master/src/requalification.rs crates/master/src/lib.rs
git commit -m "Issue 154: requalification — PrRequalificationState + retry-budget router"
```

---

### Task 2: Audit shape + JSON rendering

**Files:**
- Modify: `crates/master/src/requalification.rs`

The master needs a stable audit record for each routing decision so the operator can replay history. Same pattern as #149's `ReconcilerAuditEvent` and #152's `MergeGateAudit`.

- [ ] **Step 1: Add the audit type + renderer + tests**

Append to `crates/master/src/requalification.rs`:

```rust
/// One operator-readable audit line for a requalification decision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequalificationAudit {
    pub pr_number: u64,
    pub state: PrRequalificationState,
    pub attempts: RecoveryAttempts,
    pub route: RequalificationRoute,
    pub at: String,
}

/// Build an audit shape from observation + route + now.
pub fn build_audit(
    pr_number: u64,
    state: PrRequalificationState,
    attempts: RecoveryAttempts,
    route: RequalificationRoute,
    now_rfc3339: String,
) -> RequalificationAudit {
    RequalificationAudit {
        pr_number,
        state,
        attempts,
        route,
        at: now_rfc3339,
    }
}

/// JSON line render (single line, no trailing newline). The fallback
/// renders an error envelope via serde_json::json! so any special
/// characters in the error message stay escaped correctly.
pub fn render_audit_json(audit: &RequalificationAudit) -> String {
    serde_json::to_string(audit)
        .unwrap_or_else(|e| serde_json::json!({ "render_error": e.to_string() }).to_string())
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn proceed_to_merge_audit_renders_stable_shape() {
        let a = build_audit(
            42,
            PrRequalificationState::MergeableAndFresh,
            RecoveryAttempts::default(),
            RequalificationRoute::ProceedToMerge,
            "2026-05-28T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("\"pr_number\":42"));
        assert!(s.contains("\"state\":\"mergeable_and_fresh\""));
        assert!(s.contains("\"route\":\"proceed_to_merge\""));
    }

    #[test]
    fn needs_human_audit_carries_typed_reason() {
        let a = build_audit(
            42,
            PrRequalificationState::Conflicting,
            RecoveryAttempts {
                conflict: 3,
                stale_base: 0,
            },
            RequalificationRoute::NeedsHuman {
                reason: EscalationReason::ConflictBudgetExhausted { attempts: 3 },
            },
            "2026-05-28T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("\"route\":\"needs_human\""));
        assert!(s.contains("conflict_budget_exhausted"));
        assert!(s.contains("\"attempts\":3"));
    }

    #[test]
    fn resolve_conflict_audit_carries_attempt_number() {
        let a = build_audit(
            42,
            PrRequalificationState::Conflicting,
            RecoveryAttempts {
                conflict: 1,
                stale_base: 0,
            },
            RequalificationRoute::ResolveConflict { attempt: 2 },
            "2026-05-28T00:00:00.000Z".into(),
        );
        let s = render_audit_json(&a);
        assert!(s.contains("\"route\":\"resolve_conflict\""));
        assert!(s.contains("\"attempt\":2"));
    }
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib requalification -- --nocapture
```
Expected: 10 PASS (7 from Task 1 + 3 new).

```bash
git add crates/master/src/requalification.rs
git commit -m "Issue 154: requalification — RequalificationAudit + JSON renderer"
```

---

### Task 3: Integration tests — AC5 lifecycle paths

**Files:**
- Create: `crates/master/tests/requalification_lifecycle.rs`

- [ ] **Step 1: Test file**

Create `crates/master/tests/requalification_lifecycle.rs`:

```rust
//! Phase 2f (#154) AC5 integration tests for the requalification router.
//! Covers: textual conflict, stale-but-mergeable, successful
//! requalification (post-attempt counter increment), retry exhaustion,
//! and "no stale-green merge" (a stale PR never returns ProceedToMerge).

use overmind::requalification::{
    EscalationReason, PrRequalificationState, RecoveryAttempts, RecoveryBudgets,
    RequalificationRoute, build_audit, render_audit_json, route_requalification,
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
    let route_a =
        route_requalification(PrRequalificationState::Conflicting, pr_a_attempts, RecoveryBudgets::default());
    let route_b =
        route_requalification(PrRequalificationState::Conflicting, pr_b_attempts, RecoveryBudgets::default());
    assert!(matches!(route_a, RequalificationRoute::NeedsHuman { .. }));
    assert!(matches!(route_b, RequalificationRoute::ResolveConflict { .. }));
}
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --test requalification_lifecycle -- --nocapture
```
Expected: 6 PASS.

```bash
git add crates/master/tests/requalification_lifecycle.rs
git commit -m "Issue 154: requalification_lifecycle integration tests — AC5 paths"
```

---

### Task 4: CONTEXT + final sweep

**Files:**
- Modify: `CONTEXT.md`

- [ ] **Step 1: Add CONTEXT terms**

Append to `CONTEXT.md` (after #153's Master Merge Stage / Merge Queue terms):

```markdown
**Requalification Route**:
The Phase 2f (#154) per-PR routing decision the master makes when a candidate's Merge Queue requalification mark is cleared. Pure function over the observed `PrRequalificationState` (mergeable-and-fresh, conflicting, stale-against-older-base) and the per-PR `RecoveryAttempts`. Returns one of `ProceedToMerge`, `ResolveConflict { attempt }`, `RebaseAndRequalify { attempt }`, or `NeedsHuman { reason }`. Stale PRs never route `ProceedToMerge` directly (AC5 "no stale-green merge").
_Avoid_: rebase decision, conflict resolver

**Recovery Budget**:
The Phase 2f (#154) per-recovery-type retry cap (default 3 conflict / 3 stale-base). Each PR tracks its own `RecoveryAttempts`; the router escalates to `NeedsHuman { ConflictBudgetExhausted | StaleBaseBudgetExhausted }` when the relevant counter reaches the budget. Budgets are independent per recovery type so a stale-then-conflicting PR gets the full conflict budget.
_Avoid_: retry policy, retry count
```

- [ ] **Step 2: Final fmt + clippy + test**

```bash
cargo fmt -- crates/master/src/requalification.rs crates/master/tests/requalification_lifecycle.rs
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p overmind
```

Restore unrelated fmt drift via `git checkout --`. Only commit fmt for files this issue touches.

- [ ] **Step 3: Commit**

```bash
git add CONTEXT.md crates/master/src/requalification.rs crates/master/tests/requalification_lifecycle.rs 2>/dev/null
git commit -m "Issue 154: CONTEXT terms + scope-tight fmt"
```

---

## Spec-Coverage Self-Review

- AC1 (`CONFLICTING` PR routed to `resolve-conflict`, replayed on updated `main`, sent through verify + review before merge) — Task 1 (`RequalificationRoute::ResolveConflict`); the actual replay mutation is master-wired in a future slice but the contract is here.
- AC2 (stale non-conflicting PR routed to rebase/update, verify, review before merge) — Task 1 (`RequalificationRoute::RebaseAndRequalify`), 3 (`stale_pr_never_routes_proceed_to_merge_in_one_step`).
- AC3 (retry budgets enforced for conflict + stale-base) — Task 1 (`RecoveryBudgets` + budget check), 3 (`retry_exhaustion_escalates_to_needs_human`).
- AC4 (exhausted recovery applies `needs-human`, records audit evidence, leaves unrelated issues moving) — Tasks 1, 2 (`NeedsHuman { reason }` + audit), 3 (`one_pr_escalation_does_not_affect_another_prs_budget`).
- AC5 (tests cover textual conflict, stale-but-mergeable, successful requalification, retry exhaustion, no stale-green merge) — Task 3.

No placeholders. Every step has real code or real commands.

## Out of scope (later issues)

- Actual `resolve-conflict` lane stage runner / git replay machinery — wired in the master's lane dispatcher in a future slice (likely #156 acceptance smoke surfaces gaps).
- Actual rebase/update mutation against GitHub (the master invoking `git rebase` or `gh pr update-branch`) — same.
- Persisting the per-PR `RecoveryAttempts` counter to the state DB — added when the master starts driving the route end-to-end (#155 or #156 will pull this in).
- Operator-tuneable budgets via `.overmind/merge-policy.yaml` — #154 bakes in 3/3; tunability is additive when needed.
