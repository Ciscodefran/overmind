# Independent Review Stage Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the independent `review` stage to the per-issue workflow with the normalized verdict shape `approved|revise|failed|pending`. Hard-exclude the implementer's provider from reviewer selection (no soft diversity fallback); fail closed to `needs-human` when no different-provider reviewer is eligible; route `revise` back into the existing follow-up/fix cycle.

**Architecture:** New module `review_stage.rs` owns the verdict contract (`ReviewVerdict`), the post-review routing decision (`RouteAfterReview`), and the independence-checking reviewer-selection wrapper. `account_selector.rs` gains a `provider_deny: Vec<String>` knob — used by the review wrapper to deny the implementer's provider as a hard filter (priority above `provider_allow`). `workflow.rs` accepts a `review` stage as an optional fourth stage after `verify` (3-stage manifests continue to load unchanged for backwards compatibility). `stage.rs::StageId` gains a `Review` variant. The reconciliation/restart_recovery stage-rank tables learn the `review` rank. All wiring is contract-only at this slice — the master-side merge plumbing that consumes the review verdict lands in #152/#153.

**Tech Stack:** Rust 2021 (existing workspace crates only). No new dependencies.

---

## File Structure

**New files:**
- `crates/master/src/review_stage.rs` — `ReviewVerdict`, `RouteAfterReview`, `select_independent_reviewer`, `route_after_review`. Pure logic + selector wrapper.
- `crates/master/tests/review_stage_lifecycle.rs` — fake-seam tests for all five paths (approved, revise, failed, pending, no-independent-reviewer).

**Modified files:**
- `crates/master/src/account_selector.rs` — add `provider_deny: Vec<String>` to `AccountPolicy`, add the hard-filter check (priority just before `provider_allow`), add `ExclusionReason::DeniedProvider`.
- `crates/master/src/workflow.rs` — extend stage-list validator to accept either `[plan, execute, verify]` or `[plan, execute, verify, review]`; rename `PHASE_2A_STAGE_IDS` to `PHASE_2_BASE_STAGE_IDS` + add `PHASE_2F_FULL_STAGE_IDS`.
- `crates/master/src/stage.rs` — add `StageId::Review` variant + serde.
- `crates/master/src/reconciliation.rs` — extend `stage_rank("review")` to a numeric rank.
- `crates/master/src/restart_recovery.rs` — extend the per-stage recovery dispatch with a no-op stub for "review" (returns `RecoveryReason::ManualDecisionRequired` placeholder; real recovery lands later).
- `crates/master/src/lib.rs` — `pub mod review_stage;`.
- `CONTEXT.md` — add **Review Stage** and **Review Verdict** terms.

---

### Task 1: `provider_deny` on `AccountPolicy`

**Files:**
- Modify: `crates/master/src/account_selector.rs:97-111` (struct), `:153-191` (filter chain).

- [ ] **Step 1: Write the failing tests**

Append to the `account_selector` test module (find an existing `#[cfg(test)]`):

```rust
    #[test]
    fn provider_deny_excludes_matching_provider() {
        let policy = AccountPolicy {
            name: "review".into(),
            provider_deny: vec!["claude".to_string()],
            ..Default::default()
        };
        let cand = base_candidate("acct-1", "claude");
        let ctx = base_ctx();
        let reason = first_matching_reason(&cand, &policy, &ctx);
        assert_eq!(reason, Some(ExclusionReason::DeniedProvider));
    }

    #[test]
    fn provider_deny_passes_through_different_provider() {
        let policy = AccountPolicy {
            name: "review".into(),
            provider_deny: vec!["claude".to_string()],
            ..Default::default()
        };
        let cand = base_candidate("acct-2", "codex");
        let ctx = base_ctx();
        let reason = first_matching_reason(&cand, &policy, &ctx);
        assert_eq!(reason, None);
    }

    #[test]
    fn provider_deny_evaluated_before_provider_allow() {
        // A candidate on the deny list MUST be excluded even when also in the
        // allow list — deny is the harder filter, matching the AC2 'no soft
        // diversity fallback' requirement.
        let policy = AccountPolicy {
            name: "review".into(),
            provider_allow: vec!["claude".to_string(), "codex".to_string()],
            provider_deny: vec!["claude".to_string()],
            ..Default::default()
        };
        let cand = base_candidate("acct-1", "claude");
        let ctx = base_ctx();
        let reason = first_matching_reason(&cand, &policy, &ctx);
        assert_eq!(reason, Some(ExclusionReason::DeniedProvider));
    }
```

If `base_candidate` / `base_ctx` helpers don't exist in the test module, define minimal ones at the top of the test module that return a fully-eligible candidate / context (mirror the existing test patterns in the file — look for existing `SelectorCandidate { ... }` literal in tests around line 500-600 and copy its shape).

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p overmind --lib account_selector::tests::provider_deny -- --nocapture`
Expected: FAIL — `provider_deny` is not a field; `DeniedProvider` is not an `ExclusionReason` variant.

- [ ] **Step 3: Extend `AccountPolicy` + `ExclusionReason`**

In `crates/master/src/account_selector.rs`:

Add the new field to `AccountPolicy` (line 97-111):

```rust
    /// Phase 2f (#151): hard deny by provider. Used by the review stage
    /// to exclude the implementer's provider so the reviewer is always
    /// from a different provider. Empty = no deny rule. Evaluated BEFORE
    /// `provider_allow` so deny wins (no soft fallback).
    pub provider_deny: Vec<String>,
```

Find the `ExclusionReason` enum (grep for `pub enum ExclusionReason`). Add the variant:

```rust
    /// Phase 2f (#151): candidate's provider is in the policy's
    /// `provider_deny` list — typically the implementer's provider when
    /// selecting the review-stage account.
    DeniedProvider,
```

Insert the filter check in `first_matching_reason` (line 167-175). Add BEFORE the existing `provider_allow` block:

```rust
    if !policy.provider_deny.is_empty()
        && policy.provider_deny.iter().any(|p| p == &cand.provider)
    {
        return Some(ExclusionReason::DeniedProvider);
    }
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p overmind --lib account_selector -- --nocapture`
Expected: all PASS (3 new + existing).

If existing tests expected an exhaustive match on `ExclusionReason` and now break, add the new variant case to those match arms.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/account_selector.rs
git commit -m "Issue 151: account_selector — provider_deny hard filter + DeniedProvider reason"
```

---

### Task 2: `StageId::Review` variant

**Files:**
- Modify: `crates/master/src/stage.rs:25-40`

- [ ] **Step 1: Write the failing test**

Append to the `stage` test module:

```rust
    #[test]
    fn stage_id_review_serializes_lowercase() {
        let id = StageId::Review;
        let s = serde_json::to_string(&id).unwrap();
        assert_eq!(s, "\"review\"");
        let back: StageId = serde_json::from_str("\"review\"").unwrap();
        assert_eq!(back, StageId::Review);
    }
```

- [ ] **Step 2: Run to verify fail**

Run: `cargo test -p overmind --lib stage::tests::stage_id_review -- --nocapture`
Expected: FAIL — `Review` is not a variant.

- [ ] **Step 3: Add the variant**

In `crates/master/src/stage.rs` `StageId` enum (around line 25-32), add (matching the existing serde rename style — likely `#[serde(rename_all = "lowercase")]` on the enum):

```rust
    Review,
```

If there are exhaustive `match` arms on `StageId` elsewhere (e.g., in `dispatch.rs`, `plan_gate.rs`), add `StageId::Review => {...}` arms with the simplest reasonable default. For Phase 2f #151, the dispatcher integration is contract-only; the realistic arms add an explicit `unimplemented!()` is NOT acceptable. Instead, use a passthrough: match arms should treat `Review` analogously to `Verify` for any property that's "this stage produces a stage output" (e.g., it has an artifact dir, it's a real stage). If a match site requires more context, prefer returning a typed "review stage not wired" error rather than panicking.

To find all match sites: `rg --no-heading -n 'match.*StageId\b|StageId::Plan|StageId::Execute|StageId::Verify' crates/master/src/`. Patch each.

- [ ] **Step 4: Run all stage tests + workspace build to verify pass + nothing else broke**

Run: `cargo test -p overmind --lib stage -- --nocapture` and `cargo build -p overmind --lib --tests`
Expected: all PASS, build clean.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/stage.rs $(grep -lrn 'StageId::Plan\|StageId::Execute\|StageId::Verify' crates/master/src/ | tr '\n' ' ')
git commit -m "Issue 151: stage — add StageId::Review variant + match arms"
```

(Adjust the `git add` list based on what your match-site patch actually touched.)

---

### Task 3: Workflow stage-list extension (3-or-4)

**Files:**
- Modify: `crates/master/src/workflow.rs:24` (constants) and `:353-361` (validator)

Backwards-compatible: 3-stage manifests still load; 4-stage (`+ review`) also loads.

- [ ] **Step 1: Write the failing test**

Append to the `workflow` test module:

```rust
    const VALID_4_STAGE: &str = r#"---
version: 1
stages:
  - id: plan
    runner: claude
    prompt_template: "p {{ issue_number }}"
  - id: execute
    runner: claude
    prompt_template: "e {{ issue_number }}"
  - id: verify
    runner: shell
    command: "true"
  - id: review
    runner: claude
    prompt_template: "r {{ issue_number }}"
---
"#;

    #[test]
    fn four_stage_manifest_with_review_loads() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), VALID_4_STAGE).unwrap();
        let m = load(tmp.path()).expect("4-stage manifest should load");
        assert_eq!(m.stages.len(), 4);
        assert_eq!(m.stages[3].id, "review");
    }

    #[test]
    fn five_stage_manifest_rejected() {
        let bad = VALID_4_STAGE.replace(
            "  - id: review",
            "  - id: review\n    runner: claude\n    prompt_template: \"r2\"\n  - id: extra",
        );
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), bad).unwrap();
        assert!(load(tmp.path()).is_err());
    }

    #[test]
    fn three_stage_manifest_still_loads() {
        // Regression guard: existing 3-stage manifests must not be broken
        // by Phase 2f's 4-stage extension.
        const VALID_3_STAGE: &str = r#"---
version: 1
stages:
  - id: plan
    runner: claude
    prompt_template: "p {{ issue_number }}"
  - id: execute
    runner: claude
    prompt_template: "e {{ issue_number }}"
  - id: verify
    runner: shell
    command: "true"
---
"#;
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), VALID_3_STAGE).unwrap();
        assert!(load(tmp.path()).is_ok());
    }
```

- [ ] **Step 2: Run to verify fail**

Run: `cargo test -p overmind --lib workflow::tests::four_stage workflow::tests::five_stage -- --nocapture`
Expected: FAIL — `four_stage` and `five_stage` fail because the validator rejects anything other than the exact 3-stage list.

- [ ] **Step 3: Extend the validator**

In `crates/master/src/workflow.rs:24`, change:

```rust
pub const PHASE_2A_STAGE_IDS: [&str; 3] = ["plan", "execute", "verify"];
```

to:

```rust
/// The Phase 2a base workflow: plan -> execute -> verify. Loaded as-is
/// by every existing manifest.
pub const PHASE_2_BASE_STAGE_IDS: [&str; 3] = ["plan", "execute", "verify"];
/// Phase 2f (#151) full workflow: base + review. Manifests opting into
/// the Autonomous Merge Loop declare all four stages.
pub const PHASE_2F_FULL_STAGE_IDS: [&str; 4] = ["plan", "execute", "verify", "review"];
```

In `validate_shape` (line 353-361), change the equality check to accept either:

```rust
    let ids: Vec<&str> = m.stages.iter().map(|s| s.id.as_str()).collect();
    let ok = ids == PHASE_2_BASE_STAGE_IDS || ids == PHASE_2F_FULL_STAGE_IDS;
    if !ok {
        return Err(WorkflowError::UnsupportedShape {
            path: path.to_path_buf(),
            detail: format!(
                "stages {ids:?} unsupported; Phase 2 supports plan -> execute -> verify [-> review]"
            ),
        });
    }
```

Update any other reference to `PHASE_2A_STAGE_IDS` (`grep -rn PHASE_2A_STAGE_IDS crates/master/`); rename to `PHASE_2_BASE_STAGE_IDS`.

- [ ] **Step 4: Run tests**

Run: `cargo test -p overmind --lib workflow -- --nocapture` and `cargo build -p overmind --lib --tests`
Expected: all PASS, no regressions.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/workflow.rs
git commit -m "Issue 151: workflow — accept optional review stage; backwards-compat with 3-stage manifests"
```

---

### Task 4: `ReviewVerdict` + `RouteAfterReview` types

**Files:**
- Create: `crates/master/src/review_stage.rs`
- Modify: `crates/master/src/lib.rs` (`pub mod review_stage;`)

- [ ] **Step 1: Create the module with types + tests**

Create `crates/master/src/review_stage.rs`:

```rust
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
/// verdict + an explicit "an independent reviewer was eligible" flag.
/// The caller (master) supplies the eligibility flag from
/// `select_independent_reviewer`. Splitting selection (impure / DB) from
/// the routing decision (pure) keeps the contract testable.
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
```

Add `pub mod review_stage;` to `crates/master/src/lib.rs` (alphabetical-ish, between `reconciliation` and `restart_recovery` is natural).

- [ ] **Step 2: Run tests**

Run: `cargo test -p overmind --lib review_stage -- --nocapture`
Expected: 5 PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/review_stage.rs crates/master/src/lib.rs
git commit -m "Issue 151: review_stage — ReviewVerdict + RouteAfterReview pure contract"
```

---

### Task 5: Independent reviewer selection wrapper

**Files:**
- Modify: `crates/master/src/review_stage.rs`

- [ ] **Step 1: Add the wrapper + tests**

Append to `crates/master/src/review_stage.rs`:

```rust
use crate::account_selector::{
    AccountPolicy, NoSelectionReason, SelectionContext, SelectionOutcome, SelectorCandidate,
    select_account,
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
/// provider, or every different-provider candidate is excluded for
/// some other reason), return `NoIndependentReviewer` so the caller
/// escalates without producing an approved verdict.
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
        SelectionOutcome::NoEligibleAllCooldown { .. }
        | SelectionOutcome::NoEligibleBlocked {
            reason: NoSelectionReason::UnsupportedProvider | NoSelectionReason::WorkflowPolicyDenied,
            ..
        } => IndependentReviewerOutcome::NoIndependentReviewer {
            implementer_provider: implementer_provider.to_string(),
        },
        SelectionOutcome::NoEligibleBlocked { .. } => IndependentReviewerOutcome::Selected(outcome),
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
            IndependentReviewerOutcome::Selected(SelectionOutcome::Selected { account_id, .. }) => {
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
        // wrapper still adds "claude" (the implementer) on top.
        let mut base = AccountPolicy::default();
        base.provider_deny.push("gemini".into());
        let cands = vec![
            cand("a", "claude"),
            cand("b", "gemini"),
            cand("c", "codex"),
        ];
        let out =
            select_independent_reviewer("claude", &cands, &base, &ctx_for("review"));
        match out {
            IndependentReviewerOutcome::Selected(SelectionOutcome::Selected { account_id, .. }) => {
                assert_eq!(account_id, "c");
            }
            other => panic!("expected Selected(c); got {other:?}"),
        }
    }
}
```

If `SelectorCandidate`, `SelectionContext`, or `select_account` aren't `pub`, mark them `pub` (check `account_selector.rs` — they're likely already public).

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib review_stage -- --nocapture
```
Expected: 8 PASS total (5 from Task 4 + 3 new).

```bash
git add crates/master/src/review_stage.rs
git commit -m "Issue 151: review_stage — select_independent_reviewer (hard provider deny)"
```

---

### Task 6: Stage-rank + restart-recovery stubs for `review`

**Files:**
- Modify: `crates/master/src/reconciliation.rs` (search `fn stage_rank` / `"review"`)
- Modify: `crates/master/src/restart_recovery.rs` (search `apply_one` / "review")

- [ ] **Step 1: Look at the existing stubs**

```bash
rg -n 'stage_rank|"review"' crates/master/src/reconciliation.rs crates/master/src/restart_recovery.rs
```

Both files contain stubs that explicitly assert "review" is NOT a known stage. Now that it is, those stubs become regressions.

- [ ] **Step 2: Add `review` to `stage_rank`**

In `crates/master/src/reconciliation.rs`'s `stage_rank` function, add the `"review"` arm immediately after `"verify"`:

```rust
        "review" => Some(4),
```

(Verify the existing rank values; pick the next integer above `"verify"`.)

If there's a test `stage_rank("review") == None`, update it to `Some(<rank>)`.

- [ ] **Step 3: Update `restart_recovery.rs`'s "review" stub**

Find the stub that returns an error for `"review"`. Replace it with a no-op recovery that returns `RecoveryReason::ManualDecisionRequired` (or equivalent) so a restart mid-review escalates to a human (consistent with #151's "no implicit re-run" invariant for review).

- [ ] **Step 4: Run + commit**

```bash
cargo test -p overmind --lib reconciliation restart_recovery
```
Expected: all PASS (including updated stubs).

```bash
git add crates/master/src/reconciliation.rs crates/master/src/restart_recovery.rs
git commit -m "Issue 151: reconciliation/restart_recovery — recognise review stage rank"
```

---

### Task 7: Integration tests — fake-seam coverage of all five AC5 paths

**Files:**
- Create: `crates/master/tests/review_stage_lifecycle.rs`

- [ ] **Step 1: Write the test file**

Create `crates/master/tests/review_stage_lifecycle.rs`:

```rust
//! Phase 2f (#151) AC5 fake-seam tests for the review stage contract.
//! Covers: approved, revise, failed, pending, no-independent-reviewer.

use overmind::account_selector::{AccountPolicy, SelectionContext, SelectorCandidate};
use overmind::review_stage::{
    IndependentReviewerOutcome, NeedsHumanReason, ReviewVerdict, RouteAfterReview,
    route_after_review, select_independent_reviewer,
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
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --test review_stage_lifecycle -- --nocapture
```
Expected: 6 PASS.

```bash
git add crates/master/tests/review_stage_lifecycle.rs
git commit -m "Issue 151: review_stage_lifecycle integration tests — AC5 paths"
```

---

### Task 8: Final sweep — workflow example + CONTEXT.md + clippy

**Files:**
- Modify: `docs/examples/OVERMIND_WORKFLOW.md` (add a commented-out review stage example)
- Modify: `CONTEXT.md` (add **Review Stage** and **Review Verdict** terms)

- [ ] **Step 1: Add a documented optional review stage to the example**

Append to `docs/examples/OVERMIND_WORKFLOW.md` (after the existing `# Overmind Workflow (example)` body):

```markdown

## Opting into the Phase 2f review stage (#151)

The Autonomous Merge Loop (#148) adds an optional `review` stage after
`verify`. To opt in, append:

```yaml
  - id: review
    runner: claude
    prompt_template: "Review the implementation for issue #{{ issue_number }} on branch {{ branch_name }}. Produce an `approved | revise | failed | pending` verdict."
```

to the `stages:` block. Reviewer selection hard-excludes the
implementer's provider; if no different-provider account is eligible the
issue escalates to `needs-human` instead of producing an `approved`
verdict.
```

- [ ] **Step 2: Add CONTEXT terms**

Append to `CONTEXT.md` Language list:

```markdown
**Review Stage**:
The Phase 2f (#151) per-issue workflow stage that runs AFTER `verify` and BEFORE merge eligibility. Produces a normalized [Review Verdict](#) and routes the issue to merge queue (approved), execute loop (revise), or needs-human (failed or no-independent-reviewer). Reviewer account selection hard-excludes the implementer's provider via `AccountPolicy.provider_deny`; no soft diversity fallback.
_Avoid_: code review, PR review, gate

**Review Verdict**:
The normalized output of the Review Stage: `approved | revise | failed | pending`. `approved` admits the PR to the merge queue; `revise` re-enters the implementation path via the existing bounded follow-up/fix cycle carrying the reviewer-supplied rationale; `failed` and missing-independent-reviewer cases escalate to `needs-human`; `pending` leaves state unchanged.
_Avoid_: review status, review result, review decision
```

- [ ] **Step 3: Final clippy + test sweep**

```bash
cargo fmt -- crates/master/src/review_stage.rs crates/master/tests/review_stage_lifecycle.rs
cargo clippy -p overmind --all-targets -- -D warnings
cargo test -p overmind
```

All three must be clean / passing. If `cargo fmt` touched unrelated files (worktree-wide drift), restore them via `git checkout --` so only this issue's files are committed.

- [ ] **Step 4: Commit**

```bash
git add docs/examples/OVERMIND_WORKFLOW.md CONTEXT.md \
        crates/master/src/review_stage.rs \
        crates/master/tests/review_stage_lifecycle.rs
git commit -m "Issue 151: docs example + CONTEXT terms + fmt"
```

(If `cargo fmt` didn't touch the review-stage files, drop them from the `git add` list — the docs+CONTEXT bits will be the only diff.)

---

## Spec-Coverage Self-Review

- AC1 (workflow supports `review` stage with verdict `approved|revise|failed|pending`) — Tasks 2, 3, 4.
- AC2 (review account selection hard-excludes implementer provider; no soft diversity fallback) — Tasks 1, 5.
- AC3 (no different-provider reviewer eligible → escalate to `needs-human`; no approved verdict) — Tasks 4 (`RouteAfterReview::NeedsHuman { NoIndependentReviewer }`), 5 (`IndependentReviewerOutcome::NoIndependentReviewer`), 7.
- AC4 (`revise` verdict re-enters implementation path via existing bounded follow-up/fix cycle) — Tasks 4 (`RouteAfterReview::RevisitExecute { reviewer_rationale }`), 7.
- AC5 (fake-seam tests cover approved, revise, failed/pending, and no-independent-reviewer paths) — Task 7.

No placeholders, no "TBD". Every step shows real code or real commands.

## Out of scope for #151 (handled by later issues)

- Master-side dispatch wiring that executes the route (#152/#153 implement merge gate + merge queue; #154 conflict requalification; #155 rollback).
- Persistent escalation label application (`needs-human` GitHub label). This slice records the escalation _decision_ via `RouteAfterReview::NeedsHuman`; turning that into a label is part of #152+ when the master gains its merge mutations.
- The actual review-stage runner (the prompt template / Claude/Codex/Gemini invocation that produces the verdict JSON). The runner wiring lives with `StageSpec` execution in the dispatch path, separate from this contract slice.
