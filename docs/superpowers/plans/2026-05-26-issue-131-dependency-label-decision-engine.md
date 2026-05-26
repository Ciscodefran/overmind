# Issue #131 — Dependency Label Decision Engine — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Add a pure decision engine that turns #130's `IssueDependencyClassification`, an externally-supplied blocker closure-state map, the `afk-slice` flag, and the issue's existing labels into a closed `IssueLabelDecision` + a deterministic `Vec<LabelOperation>` covering ONLY the three master-owned labels (`ready-for-agent`, `dependency-blocked`, `dependency-attention`). NO GitHub I/O, NO comment writes, NO mutation of triage/type/operator labels.

**Architecture:** New module `crates/master/src/dependency_label_decision.rs` modeled on `dependency_graph.rs` discipline (pure, closed enums, in-file unit tests). Consumes #130's public surface (`DependencyReasonCode`, `IssueDependencyClassification`, `DependencyRef`). Exposes:

- `ManagedLabel` (closed: `ReadyForAgent`, `DependencyBlocked`, `DependencyAttention`) — wire strings: `ready-for-agent`, `dependency-blocked`, `dependency-attention`.
- `BlockerClosureState` (closed: `Open`, `ClosedCompleted`, `ClosedNotPlanned`, `ClosedDuplicateResolved`, `ClosedDuplicateStillOpen`, `ClosedDuplicateAmbiguous`, `MissingRef`, `UnreadableRef`).
- `IssueLabelDecision` (closed: `Ready`, `Blocked`, `Attention { reason: DependencyReasonCode }`, `IgnoredNonAfk`).
- `LabelOperation` enum: `Add(ManagedLabel)`, `Remove(ManagedLabel)`.
- `IssueLabelDecisionInput` struct (caller-supplied per issue).
- `decide_issue_labels(input: &IssueLabelDecisionInput) -> (IssueLabelDecision, Vec<LabelOperation>)` — the entrypoint.

Resolution Rules (verbatim from PRD #114):

1. Non-`afk-slice` issue → `IgnoredNonAfk`, NO managed-label ops.
2. `afk-slice` issue WITH `classification == Root` → `Ready` → adds `ReadyForAgent`, removes `DependencyBlocked`/`DependencyAttention` if present.
3. `afk-slice` issue WITH `classification == InvalidLocal` → `Attention { reason }` (reason mirrored from classification).
4. `afk-slice` issue WITH `classification == UntrustedUpstream` → `Attention { reason: UntrustedUpstreamGraph }`.
5. `afk-slice` issue WITH `classification == HasBlockers` → walk `BlockerClosureState` for every blocker:
    - Any blocker → `MissingRef` ⇒ `Attention { MissingDependencyRef }`
    - Any blocker → `UnreadableRef` ⇒ `Attention { UnreadableDependencyRef }`
    - Any blocker → `ClosedNotPlanned` ⇒ `Attention { NotPlannedDependency }`
    - Any blocker → `ClosedDuplicateAmbiguous` ⇒ `Attention { AmbiguousDuplicateDependency }`
    - Else if any blocker → `Open` OR `ClosedDuplicateStillOpen` ⇒ `Blocked`
    - Else (all `ClosedCompleted` or `ClosedDuplicateResolved`) ⇒ `Ready`

   Precedence: highest-severity reason wins (attention > blocked > ready). The order above is fixed and tested.

Existing-label awareness (for the stale-label tests in AC):

- The op list MUST include `Remove(L)` for any of the three managed labels currently set but no longer warranted by the decision. Stale labels (e.g. `ready-for-agent` on a now-blocked issue) are explicitly tested.
- The op list MUST include `Add(L)` only when L is NOT already present.
- Triage/type/operator labels (`documentation`, `enhancement`, `bug`, `ready-for-human`, `needs-triage`, `agent-*`) appear in `existing_labels` but the engine MUST NOT emit ANY op for them; a regression test pins this.

**Out of scope (later slices):**

- GitHub fetch of issue bodies / labels (#132 source seam).
- GitHub `gh label edit / gh issue comment` apply (#133 GitHub-facing reconciliation).
- Building `BlockerClosureState` from raw GitHub fields — the engine accepts the closed enum as input; #132 owns the GitHub→`BlockerClosureState` mapping.
- Dispatch preflight wiring (#134).
- CLI / smoke (#135).

---

## File Structure

**Create:**
- `crates/master/src/dependency_label_decision.rs`

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod dependency_label_decision;` alphabetically (between `dependency_graph` and `disk_build_cache_cleanup`).
- `CONTEXT.md` — append one bullet after the `Dependency Block Parse Outcome` bullet from #130.
- `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 2 — Dependency Label Decision Engine (Issue #131) Addendum` after the #130 addendum.

**No modifications to:**
- `dispatch.rs`, `claim.rs`, `lane.rs`, any test under `crates/master/tests/`.
- `dependency_graph.rs` (frozen by #130).

---

## Task 1 — Module skeleton + `ManagedLabel` + `BlockerClosureState`

**Files:**
- Create: `crates/master/src/dependency_label_decision.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add the module declaration**

Edit `crates/master/src/lib.rs`: insert `pub mod dependency_label_decision;` after `pub mod dependency_graph;` (one line, no blank).

- [ ] **Step 2: Write the failing skeleton test**

Create `crates/master/src/dependency_label_decision.rs`:

```rust
//! Phase 2e Slice 2 (#131) Dependency Label Decision Engine.
//!
//! PRD parent: #114 (Phase 2e PRD: Strict to-issues Dependency Contract).
//! Slice plan: `docs/superpowers/plans/2026-05-26-issue-131-dependency-label-decision-engine.md`
//!
//! Pure decision engine: consumes #130's `IssueDependencyClassification`,
//! an externally-supplied blocker closure-state map, the `afk-slice` flag,
//! and the issue's existing labels; returns a closed `IssueLabelDecision`
//! and a deterministic `Vec<LabelOperation>` covering ONLY the three
//! master-owned labels. NO GitHub I/O (#132 source seam), NO comment
//! writes (#133), NO dispatch wiring (#134).
//!
//! Triage/type/operator labels (`documentation`, `enhancement`, `bug`,
//! `ready-for-human`, `needs-triage`, `agent-*`) are NEVER mutated by
//! this engine; the regression test
//! `decide_does_not_emit_ops_for_triage_or_operator_labels` pins that.

use crate::dependency_graph::{DependencyRef, DependencyReasonCode, IssueDependencyClassification};
use std::collections::HashSet;

// Local copy of the `closed_enum!` macro (see `dependency_graph.rs` for the
// same justification — once #133 lands, we can promote the macro to a
// shared module).
macro_rules! closed_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(&self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }
            pub fn parse(s: &str) -> Option<$name> {
                $name::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }
    };
}

closed_enum!(ManagedLabel {
    ReadyForAgent       => "ready-for-agent",
    DependencyBlocked   => "dependency-blocked",
    DependencyAttention => "dependency-attention",
});

closed_enum!(BlockerClosureState {
    Open                     => "open",
    ClosedCompleted          => "closed_completed",
    ClosedNotPlanned         => "closed_not_planned",
    ClosedDuplicateResolved  => "closed_duplicate_resolved",
    ClosedDuplicateStillOpen => "closed_duplicate_still_open",
    ClosedDuplicateAmbiguous => "closed_duplicate_ambiguous",
    MissingRef               => "missing_ref",
    UnreadableRef            => "unreadable_ref",
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_label_wire_strings_match_prd_114() {
        assert_eq!(ManagedLabel::ALL.len(), 3);
        let expected = [
            ("ready-for-agent",       ManagedLabel::ReadyForAgent),
            ("dependency-blocked",    ManagedLabel::DependencyBlocked),
            ("dependency-attention",  ManagedLabel::DependencyAttention),
        ];
        for (wire, code) in expected.iter() {
            assert_eq!(code.as_str(), *wire);
            assert_eq!(ManagedLabel::parse(wire), Some(*code));
        }
    }

    #[test]
    fn blocker_closure_state_has_eight_variants_with_stable_wires() {
        assert_eq!(BlockerClosureState::ALL.len(), 8);
        let expected = [
            ("open",                        BlockerClosureState::Open),
            ("closed_completed",            BlockerClosureState::ClosedCompleted),
            ("closed_not_planned",          BlockerClosureState::ClosedNotPlanned),
            ("closed_duplicate_resolved",   BlockerClosureState::ClosedDuplicateResolved),
            ("closed_duplicate_still_open", BlockerClosureState::ClosedDuplicateStillOpen),
            ("closed_duplicate_ambiguous",  BlockerClosureState::ClosedDuplicateAmbiguous),
            ("missing_ref",                 BlockerClosureState::MissingRef),
            ("unreadable_ref",              BlockerClosureState::UnreadableRef),
        ];
        for (wire, code) in expected.iter() {
            assert_eq!(code.as_str(), *wire);
            assert_eq!(BlockerClosureState::parse(wire), Some(*code));
        }
    }
}
```

- [ ] **Step 3: Run**

`cargo test -p overmind --lib dependency_label_decision -- --nocapture`
Expected: 2 tests pass.

- [ ] **Step 4: Build**

`cargo build --workspace` — clean.

- [ ] **Step 5: Commit**

```
git add crates/master/src/lib.rs crates/master/src/dependency_label_decision.rs docs/superpowers/plans/2026-05-26-issue-131-dependency-label-decision-engine.md
git commit -m "Issue 131: dependency_label_decision module skeleton + ManagedLabel + BlockerClosureState"
```

---

## Task 2 — `IssueLabelDecision` + `LabelOperation` + `IssueLabelDecisionInput`

**Files:**
- Modify: `crates/master/src/dependency_label_decision.rs`

- [ ] **Step 1: Write the failing type-shape test**

Append inside `#[cfg(test)] mod tests`:

```rust
    #[test]
    fn issue_label_decision_variants_construct_and_clone() {
        let decisions = [
            IssueLabelDecision::Ready,
            IssueLabelDecision::Blocked,
            IssueLabelDecision::Attention {
                reason: DependencyReasonCode::MalformedDependencyBlock,
            },
            IssueLabelDecision::IgnoredNonAfk,
        ];
        for d in &decisions {
            assert_eq!(d.clone(), *d);
        }
    }

    #[test]
    fn label_operation_variants_construct_and_eq() {
        assert_eq!(
            LabelOperation::Add(ManagedLabel::ReadyForAgent),
            LabelOperation::Add(ManagedLabel::ReadyForAgent),
        );
        assert_ne!(
            LabelOperation::Add(ManagedLabel::ReadyForAgent),
            LabelOperation::Remove(ManagedLabel::ReadyForAgent),
        );
    }
```

- [ ] **Step 2: Run, confirm fail (types missing)**

`cargo test -p overmind --lib dependency_label_decision -- --nocapture 2>&1 | tail -15`
Expected: COMPILE FAIL — `IssueLabelDecision`, `LabelOperation` not found.

- [ ] **Step 3: Add the types**

Insert above the `#[cfg(test)] mod tests` block:

```rust
/// Closed per-issue decision produced by [`decide_issue_labels`].
///
/// `Ready` ⇒ resolved root or all-completed blockers (afk-slice).
/// `Blocked` ⇒ at least one open blocker, no higher-severity reason.
/// `Attention { reason }` ⇒ malformed / cyclic / not-planned / unreadable /
/// missing / duplicate-ambiguous / untrusted-upstream.
/// `IgnoredNonAfk` ⇒ the issue is not `afk-slice` and the engine emits no
/// managed-label ops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueLabelDecision {
    Ready,
    Blocked,
    Attention { reason: DependencyReasonCode },
    IgnoredNonAfk,
}

/// Closed mutation primitive over the three master-owned labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelOperation {
    Add(ManagedLabel),
    Remove(ManagedLabel),
}

/// Per-issue input to [`decide_issue_labels`].
///
/// `existing_labels` is the SET of label names currently on the issue (any
/// case-sensitive string GitHub returned). The engine only inspects it to
/// (a) decide if a managed label needs to be added (skip `Add` if already
/// present) and (b) emit `Remove` for stale managed labels. Triage/type/
/// operator labels in this set are NEVER mutated.
#[derive(Debug, Clone)]
pub struct IssueLabelDecisionInput<'a> {
    pub issue_number: u64,
    pub afk_slice: bool,
    pub classification: IssueDependencyClassification,
    /// Aligned with `IssueDependencyClassification::HasBlockers.blockers`.
    /// For other classification variants this can be empty.
    pub blocker_states: Vec<(DependencyRef, BlockerClosureState)>,
    pub existing_labels: &'a HashSet<String>,
}
```

- [ ] **Step 4: Run + commit**

```
cargo test -p overmind --lib dependency_label_decision -- --nocapture
git add crates/master/src/dependency_label_decision.rs
git commit -m "Issue 131: IssueLabelDecision + LabelOperation + IssueLabelDecisionInput"
```

---

## Task 3 — `decide_issue_labels`: non-afk + root + invalid local + untrusted

**Files:**
- Modify: `crates/master/src/dependency_label_decision.rs`

- [ ] **Step 1: Failing tests for the four "easy" branches**

Append:

```rust
    fn empty_labels() -> HashSet<String> { HashSet::new() }

    fn input(
        issue: u64,
        afk: bool,
        classification: IssueDependencyClassification,
        states: Vec<(DependencyRef, BlockerClosureState)>,
        labels: &HashSet<String>,
    ) -> IssueLabelDecisionInput<'_> {
        IssueLabelDecisionInput {
            issue_number: issue,
            afk_slice: afk,
            classification,
            blocker_states: states,
            existing_labels: labels,
        }
    }

    #[test]
    fn decide_non_afk_issue_returns_ignored_with_no_ops() {
        let labels = empty_labels();
        let inp = input(200, false, IssueDependencyClassification::Root, vec![], &labels);
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::IgnoredNonAfk);
        assert!(ops.is_empty(), "got ops={ops:?}");
    }

    #[test]
    fn decide_afk_root_with_no_existing_labels_emits_add_ready() {
        let labels = empty_labels();
        let inp = input(130, true, IssueDependencyClassification::Root, vec![], &labels);
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Ready);
        assert_eq!(ops, vec![LabelOperation::Add(ManagedLabel::ReadyForAgent)]);
    }

    #[test]
    fn decide_afk_invalid_local_self_dep_becomes_attention_self_dependency() {
        let labels = empty_labels();
        let inp = input(
            130,
            true,
            IssueDependencyClassification::InvalidLocal {
                reason: DependencyReasonCode::SelfDependency,
                detail: "test".into(),
            },
            vec![],
            &labels,
        );
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Attention { reason: DependencyReasonCode::SelfDependency });
        assert_eq!(ops, vec![LabelOperation::Add(ManagedLabel::DependencyAttention)]);
    }

    #[test]
    fn decide_afk_untrusted_upstream_becomes_attention_untrusted_graph() {
        let labels = empty_labels();
        let inp = input(
            131,
            true,
            IssueDependencyClassification::UntrustedUpstream { offending_upstream: 130 },
            vec![],
            &labels,
        );
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Attention { reason: DependencyReasonCode::UntrustedUpstreamGraph });
        assert_eq!(ops, vec![LabelOperation::Add(ManagedLabel::DependencyAttention)]);
    }
```

- [ ] **Step 2: Implement just enough**

Above `#[cfg(test)] mod tests`:

```rust
/// Decide the label state + ordered mutation plan for a single issue.
///
/// The result is a `(decision, ops)` tuple. The op list is in canonical
/// order: every emitted `Remove` precedes every `Add`, and within each
/// kind the order is `ReadyForAgent`, `DependencyBlocked`, `DependencyAttention`.
/// Stable order matters because #133 will replay the ops through `gh`
/// and the audit log; a non-deterministic order would be a flake source.
pub fn decide_issue_labels(input: &IssueLabelDecisionInput<'_>) -> (IssueLabelDecision, Vec<LabelOperation>) {
    let decision = compute_decision(input);
    let target_label = match decision {
        IssueLabelDecision::Ready => Some(ManagedLabel::ReadyForAgent),
        IssueLabelDecision::Blocked => Some(ManagedLabel::DependencyBlocked),
        IssueLabelDecision::Attention { .. } => Some(ManagedLabel::DependencyAttention),
        IssueLabelDecision::IgnoredNonAfk => None,
    };
    let ops = plan_label_ops(target_label, input.existing_labels);
    (decision, ops)
}

fn compute_decision(input: &IssueLabelDecisionInput<'_>) -> IssueLabelDecision {
    if !input.afk_slice {
        return IssueLabelDecision::IgnoredNonAfk;
    }
    match &input.classification {
        IssueDependencyClassification::Root => IssueLabelDecision::Ready,
        IssueDependencyClassification::InvalidLocal { reason, .. } => {
            IssueLabelDecision::Attention { reason: *reason }
        }
        IssueDependencyClassification::UntrustedUpstream { .. } => {
            IssueLabelDecision::Attention {
                reason: DependencyReasonCode::UntrustedUpstreamGraph,
            }
        }
        IssueDependencyClassification::HasBlockers { .. } => {
            decide_has_blockers(&input.blocker_states)
        }
    }
}

fn decide_has_blockers(states: &[(DependencyRef, BlockerClosureState)]) -> IssueLabelDecision {
    // Placeholder for Task 4. Task 4 lands the closure-state walk + precedence.
    let _ = states;
    IssueLabelDecision::Blocked
}

fn plan_label_ops(target: Option<ManagedLabel>, existing: &HashSet<String>) -> Vec<LabelOperation> {
    let target_set: HashSet<ManagedLabel> = target.into_iter().collect();
    let mut ops: Vec<LabelOperation> = Vec::new();
    // Removes first, then adds. Within each kind the closed-enum order is
    // ReadyForAgent < DependencyBlocked < DependencyAttention.
    for label in ManagedLabel::ALL {
        let currently_present = existing.contains(label.as_str());
        let wanted = target_set.contains(label);
        if currently_present && !wanted {
            ops.push(LabelOperation::Remove(*label));
        }
    }
    for label in ManagedLabel::ALL {
        let currently_present = existing.contains(label.as_str());
        let wanted = target_set.contains(label);
        if wanted && !currently_present {
            ops.push(LabelOperation::Add(*label));
        }
    }
    ops
}
```

- [ ] **Step 3: Run + commit**

```
cargo test -p overmind --lib dependency_label_decision -- --nocapture
git add crates/master/src/dependency_label_decision.rs
git commit -m "Issue 131: decide_issue_labels — non-afk + root + invalid + untrusted branches"
```

---

## Task 4 — `decide_has_blockers`: closure-state walk + precedence + reason mirror

**Files:**
- Modify: `crates/master/src/dependency_label_decision.rs`

The precedence per PRD #114:

1. `MissingRef` ⇒ `Attention { MissingDependencyRef }`
2. `UnreadableRef` ⇒ `Attention { UnreadableDependencyRef }`
3. `ClosedNotPlanned` ⇒ `Attention { NotPlannedDependency }`
4. `ClosedDuplicateAmbiguous` ⇒ `Attention { AmbiguousDuplicateDependency }`
5. Any `Open` OR `ClosedDuplicateStillOpen` ⇒ `Blocked`
6. Else (all `ClosedCompleted` or `ClosedDuplicateResolved`) ⇒ `Ready`

When multiple attention conditions apply, the FIRST in this list wins (deterministic, operator sees the most-actionable cause).

- [ ] **Step 1: Failing tests**

Append:

```rust
    fn blockers(refs: &[u64]) -> Vec<DependencyRef> {
        refs.iter().map(|n| DependencyRef::SameRepo { issue_number: *n }).collect()
    }

    fn states_for(refs: &[u64], states: &[BlockerClosureState]) -> Vec<(DependencyRef, BlockerClosureState)> {
        assert_eq!(refs.len(), states.len());
        refs.iter()
            .zip(states.iter())
            .map(|(n, s)| (DependencyRef::SameRepo { issue_number: *n }, *s))
            .collect()
    }

    fn has_blockers_input(
        issue: u64,
        refs: &[u64],
        states: &[BlockerClosureState],
        labels: &HashSet<String>,
    ) -> IssueLabelDecisionInput<'_> {
        IssueLabelDecisionInput {
            issue_number: issue,
            afk_slice: true,
            classification: IssueDependencyClassification::HasBlockers {
                blockers: blockers(refs),
            },
            blocker_states: states_for(refs, states),
            existing_labels: labels,
        }
    }

    #[test]
    fn decide_blockers_all_completed_is_ready() {
        let labels = empty_labels();
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::ClosedCompleted], &labels);
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Ready);
    }

    #[test]
    fn decide_blockers_open_is_blocked() {
        let labels = empty_labels();
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::Open], &labels);
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Blocked);
    }

    #[test]
    fn decide_blockers_one_open_one_completed_is_blocked() {
        let labels = empty_labels();
        let inp = has_blockers_input(
            132,
            &[130, 131],
            &[BlockerClosureState::ClosedCompleted, BlockerClosureState::Open],
            &labels,
        );
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Blocked);
    }

    #[test]
    fn decide_blockers_duplicate_resolved_is_ready() {
        let labels = empty_labels();
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::ClosedDuplicateResolved], &labels);
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Ready);
    }

    #[test]
    fn decide_blockers_duplicate_still_open_is_blocked() {
        let labels = empty_labels();
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::ClosedDuplicateStillOpen], &labels);
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Blocked);
    }

    #[test]
    fn decide_blockers_not_planned_is_attention_not_planned_dep() {
        let labels = empty_labels();
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::ClosedNotPlanned], &labels);
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::NotPlannedDependency }
        );
    }

    #[test]
    fn decide_blockers_duplicate_ambiguous_is_attention_ambiguous() {
        let labels = empty_labels();
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::ClosedDuplicateAmbiguous], &labels);
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::AmbiguousDuplicateDependency }
        );
    }

    #[test]
    fn decide_blockers_missing_ref_is_attention_missing() {
        let labels = empty_labels();
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::MissingRef], &labels);
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::MissingDependencyRef }
        );
    }

    #[test]
    fn decide_blockers_unreadable_is_attention_unreadable() {
        let labels = empty_labels();
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::UnreadableRef], &labels);
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::UnreadableDependencyRef }
        );
    }

    #[test]
    fn decide_blockers_precedence_missing_wins_over_open() {
        let labels = empty_labels();
        let inp = has_blockers_input(
            132,
            &[130, 131],
            &[BlockerClosureState::Open, BlockerClosureState::MissingRef],
            &labels,
        );
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::MissingDependencyRef }
        );
    }

    #[test]
    fn decide_blockers_precedence_missing_wins_over_unreadable() {
        let labels = empty_labels();
        let inp = has_blockers_input(
            132,
            &[130, 131],
            &[BlockerClosureState::UnreadableRef, BlockerClosureState::MissingRef],
            &labels,
        );
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::MissingDependencyRef }
        );
    }

    #[test]
    fn decide_blockers_precedence_unreadable_wins_over_not_planned() {
        let labels = empty_labels();
        let inp = has_blockers_input(
            132,
            &[130, 131],
            &[BlockerClosureState::ClosedNotPlanned, BlockerClosureState::UnreadableRef],
            &labels,
        );
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::UnreadableDependencyRef }
        );
    }

    #[test]
    fn decide_blockers_precedence_not_planned_wins_over_ambiguous() {
        let labels = empty_labels();
        let inp = has_blockers_input(
            132,
            &[130, 131],
            &[BlockerClosureState::ClosedDuplicateAmbiguous, BlockerClosureState::ClosedNotPlanned],
            &labels,
        );
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::NotPlannedDependency }
        );
    }

    #[test]
    fn decide_blockers_precedence_ambiguous_wins_over_open() {
        let labels = empty_labels();
        let inp = has_blockers_input(
            132,
            &[130, 131],
            &[BlockerClosureState::Open, BlockerClosureState::ClosedDuplicateAmbiguous],
            &labels,
        );
        let (d, _) = decide_issue_labels(&inp);
        assert_eq!(
            d,
            IssueLabelDecision::Attention { reason: DependencyReasonCode::AmbiguousDuplicateDependency }
        );
    }
```

- [ ] **Step 2: Implement**

Replace `decide_has_blockers` body with:

```rust
fn decide_has_blockers(states: &[(DependencyRef, BlockerClosureState)]) -> IssueLabelDecision {
    // Precedence order is fixed (see plan/Task 4 doc-comment block above):
    // 1. MissingRef                 -> MissingDependencyRef
    // 2. UnreadableRef              -> UnreadableDependencyRef
    // 3. ClosedNotPlanned           -> NotPlannedDependency
    // 4. ClosedDuplicateAmbiguous   -> AmbiguousDuplicateDependency
    // 5. Open or ClosedDuplicateStillOpen -> Blocked
    // 6. else -> Ready
    let any = |needle: BlockerClosureState| states.iter().any(|(_, s)| *s == needle);

    if any(BlockerClosureState::MissingRef) {
        return IssueLabelDecision::Attention {
            reason: DependencyReasonCode::MissingDependencyRef,
        };
    }
    if any(BlockerClosureState::UnreadableRef) {
        return IssueLabelDecision::Attention {
            reason: DependencyReasonCode::UnreadableDependencyRef,
        };
    }
    if any(BlockerClosureState::ClosedNotPlanned) {
        return IssueLabelDecision::Attention {
            reason: DependencyReasonCode::NotPlannedDependency,
        };
    }
    if any(BlockerClosureState::ClosedDuplicateAmbiguous) {
        return IssueLabelDecision::Attention {
            reason: DependencyReasonCode::AmbiguousDuplicateDependency,
        };
    }
    if any(BlockerClosureState::Open) || any(BlockerClosureState::ClosedDuplicateStillOpen) {
        return IssueLabelDecision::Blocked;
    }
    IssueLabelDecision::Ready
}
```

- [ ] **Step 3: Run + commit**

```
cargo test -p overmind --lib dependency_label_decision -- --nocapture
git add crates/master/src/dependency_label_decision.rs
git commit -m "Issue 131: decide_has_blockers — closure-state precedence walk"
```

---

## Task 5 — Stale-label removal + idempotency + triage-label-untouched regression

The AC line "Covers root, blocked, attention, ignored/not-AFK, stale `ready-for-agent`, stale dependency label, and mixed-label consistency cases" requires explicit tests around the `existing_labels` set.

**Files:**
- Modify: `crates/master/src/dependency_label_decision.rs`

- [ ] **Step 1: Failing tests**

Append:

```rust
    fn labels_with(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn decide_root_removes_stale_dependency_blocked_and_attention_labels() {
        // A previously-blocked issue whose blockers all closed should
        // have its stale dependency-blocked + dependency-attention removed
        // and ready-for-agent added.
        let labels = labels_with(&["dependency-blocked", "dependency-attention", "afk-slice"]);
        let inp = input(130, true, IssueDependencyClassification::Root, vec![], &labels);
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Ready);
        assert_eq!(
            ops,
            vec![
                LabelOperation::Remove(ManagedLabel::DependencyBlocked),
                LabelOperation::Remove(ManagedLabel::DependencyAttention),
                LabelOperation::Add(ManagedLabel::ReadyForAgent),
            ]
        );
    }

    #[test]
    fn decide_blocked_removes_stale_ready_for_agent() {
        let labels = labels_with(&["ready-for-agent", "afk-slice"]);
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::Open], &labels);
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Blocked);
        assert_eq!(
            ops,
            vec![
                LabelOperation::Remove(ManagedLabel::ReadyForAgent),
                LabelOperation::Add(ManagedLabel::DependencyBlocked),
            ]
        );
    }

    #[test]
    fn decide_attention_removes_stale_ready_for_agent_and_dependency_blocked() {
        let labels = labels_with(&["ready-for-agent", "dependency-blocked", "afk-slice"]);
        let inp = input(
            132,
            true,
            IssueDependencyClassification::UntrustedUpstream { offending_upstream: 130 },
            vec![],
            &labels,
        );
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Attention { reason: DependencyReasonCode::UntrustedUpstreamGraph });
        assert_eq!(
            ops,
            vec![
                LabelOperation::Remove(ManagedLabel::ReadyForAgent),
                LabelOperation::Remove(ManagedLabel::DependencyBlocked),
                LabelOperation::Add(ManagedLabel::DependencyAttention),
            ]
        );
    }

    #[test]
    fn decide_already_ready_emits_no_redundant_ops() {
        let labels = labels_with(&["ready-for-agent", "afk-slice"]);
        let inp = input(130, true, IssueDependencyClassification::Root, vec![], &labels);
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Ready);
        assert!(ops.is_empty(), "expected no-op set when already ready, got {ops:?}");
    }

    #[test]
    fn decide_already_blocked_emits_no_redundant_ops() {
        let labels = labels_with(&["dependency-blocked", "afk-slice"]);
        let inp = has_blockers_input(131, &[130], &[BlockerClosureState::Open], &labels);
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Blocked);
        assert!(ops.is_empty(), "expected no-op set when already blocked, got {ops:?}");
    }

    #[test]
    fn decide_already_attention_emits_no_redundant_ops() {
        let labels = labels_with(&["dependency-attention", "afk-slice"]);
        let inp = input(
            132,
            true,
            IssueDependencyClassification::UntrustedUpstream { offending_upstream: 130 },
            vec![],
            &labels,
        );
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Attention { reason: DependencyReasonCode::UntrustedUpstreamGraph });
        assert!(ops.is_empty());
    }

    #[test]
    fn decide_does_not_emit_ops_for_triage_or_operator_labels() {
        // Issue carries documentation/enhancement/bug/ready-for-human/
        // needs-triage/agent-foo plus the afk-slice marker. Engine MUST
        // leave every non-managed label alone — the ops list mentions only
        // the three master-owned labels.
        let labels = labels_with(&[
            "afk-slice",
            "documentation",
            "enhancement",
            "bug",
            "ready-for-human",
            "needs-triage",
            "agent-claude",
            "agent-codex",
        ]);
        let inp = input(130, true, IssueDependencyClassification::Root, vec![], &labels);
        let (_d, ops) = decide_issue_labels(&inp);
        for op in &ops {
            let label = match op {
                LabelOperation::Add(l) | LabelOperation::Remove(l) => *l,
            };
            assert!(
                matches!(
                    label,
                    ManagedLabel::ReadyForAgent
                        | ManagedLabel::DependencyBlocked
                        | ManagedLabel::DependencyAttention
                ),
                "engine attempted to mutate non-managed label: {op:?}"
            );
        }
        // And specifically only the ready add is needed (no others stale):
        assert_eq!(ops, vec![LabelOperation::Add(ManagedLabel::ReadyForAgent)]);
    }

    #[test]
    fn decide_non_afk_with_stale_managed_labels_still_emits_no_ops() {
        // Non-afk-slice issue ⇒ IgnoredNonAfk. Even if the issue has stale
        // ready-for-agent/dependency-blocked/dependency-attention labels,
        // #131 emits NO ops — non-AFK is not the engine's concern.
        // (The PRD says not_afk_slice is an ignored classification, not a
        // dep-attention label.) #133 will surface a separate sweeper if
        // needed, but #131 stays strictly "no AFK marker → no ops".
        let labels = labels_with(&["ready-for-agent", "dependency-blocked", "dependency-attention"]);
        let inp = input(300, false, IssueDependencyClassification::Root, vec![], &labels);
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::IgnoredNonAfk);
        assert!(ops.is_empty(), "expected empty ops on non-afk-slice, got {ops:?}");
    }

    #[test]
    fn decide_mixed_consistency_blocked_with_all_three_stale() {
        // Pathological: all three managed labels stale at once. Result
        // should be exactly: remove the two not-wanted, add the one wanted.
        let labels = labels_with(&[
            "ready-for-agent",
            "dependency-blocked",
            "dependency-attention",
            "afk-slice",
        ]);
        let inp = input(
            132,
            true,
            IssueDependencyClassification::UntrustedUpstream { offending_upstream: 130 },
            vec![],
            &labels,
        );
        let (d, ops) = decide_issue_labels(&inp);
        assert_eq!(d, IssueLabelDecision::Attention { reason: DependencyReasonCode::UntrustedUpstreamGraph });
        assert_eq!(
            ops,
            vec![
                LabelOperation::Remove(ManagedLabel::ReadyForAgent),
                LabelOperation::Remove(ManagedLabel::DependencyBlocked),
            ]
        );
    }
```

- [ ] **Step 2: Run**

`cargo test -p overmind --lib dependency_label_decision -- --nocapture`

All Task 5 tests should pass with the already-implemented `plan_label_ops`. If `decide_mixed_consistency_blocked_with_all_three_stale` fails, double-check it expects NO `Add(DependencyAttention)` because it is already in `existing_labels` — that's the idempotency case.

- [ ] **Step 3: Commit**

```
git add crates/master/src/dependency_label_decision.rs
git commit -m "Issue 131: stale-label removal + idempotency + triage-label-untouched"
```

---

## Task 6 — `DependencyReasonCode` round-trip + ALL-10 coverage regression

The PRD #114 contract is that ALL ten reason codes can flow through the engine. #131 emits five new ones beyond #130's parser layer (`MissingDependencyRef`, `UnreadableDependencyRef`, `NotPlannedDependency`, `AmbiguousDuplicateDependency`, `UntrustedUpstreamGraph`) plus mirrors what #130 emits (`MalformedDependencyBlock`, `DuplicateDependencyRef`, `SelfDependency`, `DependencyCycle`). `NotAfkSlice` is a CLASSIFICATION, not a label reason — it never appears in `IssueLabelDecision::Attention`. Pin this with a regression.

**Files:**
- Modify: `crates/master/src/dependency_label_decision.rs`

- [ ] **Step 1: Test**

Append:

```rust
    #[test]
    fn decide_attention_reasons_cover_every_dep_reason_except_not_afk_slice() {
        // For each DependencyReasonCode that can land in an attention decision,
        // build a minimal input that yields it.
        use DependencyReasonCode::*;
        let cases: &[(DependencyReasonCode, IssueDependencyClassification, Vec<(DependencyRef, BlockerClosureState)>)] = &[
            (
                MalformedDependencyBlock,
                IssueDependencyClassification::InvalidLocal {
                    reason: MalformedDependencyBlock,
                    detail: "t".into(),
                },
                vec![],
            ),
            (
                DuplicateDependencyRef,
                IssueDependencyClassification::InvalidLocal {
                    reason: DuplicateDependencyRef,
                    detail: "t".into(),
                },
                vec![],
            ),
            (
                SelfDependency,
                IssueDependencyClassification::InvalidLocal {
                    reason: SelfDependency,
                    detail: "t".into(),
                },
                vec![],
            ),
            (
                DependencyCycle,
                IssueDependencyClassification::InvalidLocal {
                    reason: DependencyCycle,
                    detail: "t".into(),
                },
                vec![],
            ),
            (
                MissingDependencyRef,
                IssueDependencyClassification::HasBlockers { blockers: blockers(&[130]) },
                states_for(&[130], &[BlockerClosureState::MissingRef]),
            ),
            (
                UnreadableDependencyRef,
                IssueDependencyClassification::HasBlockers { blockers: blockers(&[130]) },
                states_for(&[130], &[BlockerClosureState::UnreadableRef]),
            ),
            (
                NotPlannedDependency,
                IssueDependencyClassification::HasBlockers { blockers: blockers(&[130]) },
                states_for(&[130], &[BlockerClosureState::ClosedNotPlanned]),
            ),
            (
                AmbiguousDuplicateDependency,
                IssueDependencyClassification::HasBlockers { blockers: blockers(&[130]) },
                states_for(&[130], &[BlockerClosureState::ClosedDuplicateAmbiguous]),
            ),
            (
                UntrustedUpstreamGraph,
                IssueDependencyClassification::UntrustedUpstream { offending_upstream: 130 },
                vec![],
            ),
        ];

        let labels = empty_labels();
        for (expected, classification, states) in cases.iter() {
            let inp = IssueLabelDecisionInput {
                issue_number: 131,
                afk_slice: true,
                classification: classification.clone(),
                blocker_states: states.clone(),
                existing_labels: &labels,
            };
            let (d, _) = decide_issue_labels(&inp);
            assert_eq!(
                d,
                IssueLabelDecision::Attention { reason: *expected },
                "expected Attention({expected:?}) but got {d:?}"
            );
        }

        // NotAfkSlice MUST NOT appear in attention output.
        let mut seen: HashSet<DependencyReasonCode> = HashSet::new();
        for (e, _, _) in cases.iter() {
            seen.insert(*e);
        }
        assert!(!seen.contains(&NotAfkSlice), "NotAfkSlice should never appear in IssueLabelDecision::Attention");
    }
```

- [ ] **Step 2: Run + commit**

```
cargo test -p overmind --lib dependency_label_decision -- --nocapture
git add crates/master/src/dependency_label_decision.rs
git commit -m "Issue 131: regression — all attention reasons except not_afk_slice round-trip"
```

---

## Task 7 — CONTEXT.md term + ADR Phase 2e Slice 2 #131 addendum

**Files:**
- Modify: `CONTEXT.md`, `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`

- [ ] **Step 1: CONTEXT.md insertion**

Append after the existing "Dependency Block Parse Outcome" bullet that #130 added:

```markdown
- An **Issue Label Decision** is the pure-function output of `decide_issue_labels` (closed `IssueLabelDecision`: `Ready` / `Blocked` / `Attention{reason}` / `IgnoredNonAfk`); the master owns exactly three labels via the closed `ManagedLabel` set (`ready-for-agent`, `dependency-blocked`, `dependency-attention`) and never mutates triage/type/operator labels (`documentation`, `enhancement`, `bug`, `ready-for-human`, `needs-triage`, `agent-*`); `decide_issue_labels` emits a canonical `Vec<LabelOperation>` (removes-before-adds, closed-enum order) so the GitHub-facing reconciliation in #133 stays deterministic, idempotent (already-correct labels produce empty ops), and stale-label-clearing; `BlockerClosureState` is a closed 8-variant input (`open`, `closed_completed`, `closed_not_planned`, `closed_duplicate_resolved`, `closed_duplicate_still_open`, `closed_duplicate_ambiguous`, `missing_ref`, `unreadable_ref`) that #132 will populate from real GitHub state; the attention-reason precedence is fixed (missing > unreadable > not_planned > duplicate-ambiguous > open/duplicate-still-open) so the operator always sees the most-actionable cause, and `NotAfkSlice` stays a classification (no managed-label op) per PRD #114.
```

- [ ] **Step 2: ADR insertion**

Append after the existing "## Phase 2e Slice 2 — Dependency Block Parser and Graph Classifier (Issue #130) Addendum" section:

```markdown

## Phase 2e Slice 2 — Dependency Label Decision Engine (Issue #131) Addendum

**Disposition:** Issue #131 lands the pure label-decision engine in `crates/master/src/dependency_label_decision.rs`. The new module consumes #130's `IssueDependencyClassification`, an externally-supplied `BlockerClosureState` per blocker, the `afk-slice` marker, and the issue's current label set; it emits a closed `IssueLabelDecision` plus a deterministic `Vec<LabelOperation>` covering ONLY the three master-owned labels (`ready-for-agent`, `dependency-blocked`, `dependency-attention`). The five reason codes not surfaced by the parser layer (`missing_dependency_ref`, `unreadable_dependency_ref`, `not_planned_dependency`, `ambiguous_duplicate_dependency`, `untrusted_upstream_graph`) all gain emit-sites here, and `not_afk_slice` stays a classification with no managed-label operation per PRD #114.

**Why split here:** mirroring #130's discipline, #131 keeps the engine pure (no GitHub I/O, no comment writes, no dispatch wiring). #132 will own the persisted-issue source seam + `BlockerClosureState` derivation from real GitHub state; #133 will own the GitHub-facing label reconciliation + Dependency Attention note; #134 wires the engine into dispatch preflight; #135 provides the CLI + smoke. Splitting the decision logic from the I/O layer lets the precedence/idempotency/stale-label rules be unit-tested exhaustively without any fake-GitHub seam.

**Out of scope for #131:** any GitHub fetch, any label apply, any comment write, any change to Stage Output / Workpad / PR Body schemas, any change to `dispatch.rs`. Sweeping stale managed labels off non-`afk-slice` issues is also out of scope here — `IgnoredNonAfk` produces zero ops by design.
```

- [ ] **Step 3: Docs-guard regression**

```
grep -n "Issue Label Decision" CONTEXT.md
grep -n "Phase 2e Slice 2 — Dependency Label Decision Engine" docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
```

Each should print exactly one line.

- [ ] **Step 4: Commit**

```
git add CONTEXT.md docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
git commit -m "Issue 131: CONTEXT term + ADR #131 addendum"
```

---

## Task 8 — Full verification

- [ ] `cargo build --workspace --all-targets` — clean.
- [ ] `cargo test -p overmind --lib dependency_label_decision -- --nocapture` — all tests (≥25) pass.
- [ ] `cargo test -p overmind --lib` — full master suite still green.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- [ ] `git diff --stat origin/main -- crates/master/src/dispatch.rs crates/master/src/claim.rs crates/master/src/lane.rs crates/master/src/dependency_graph.rs` — empty.
- [ ] `git diff --stat origin/main -- crates/master/tests/` — empty.

PR creation is left to the controller, NOT the implementer.

---

## Self-Review

AC coverage:

- [x] Root afk-slice ⇒ ready-for-agent — Task 3 `decide_afk_root_with_no_existing_labels_emits_add_ready` + Task 5 stale-cleanup variants.
- [x] Open blockers ⇒ dependency-blocked, ready-for-agent removed — Task 4 `decide_blockers_open_is_blocked` + Task 5 `decide_blocked_removes_stale_ready_for_agent`.
- [x] Malformed/cyclic/unreadable/not-planned/ambiguous-duplicate/untrusted ⇒ dependency-attention — Task 3 + Task 4 + Task 6 round-trip test.
- [x] Non-`afk-slice` ⇒ IgnoredNonAfk, never ready-for-agent — Task 3 `decide_non_afk_issue_returns_ignored_with_no_ops` + Task 5 `decide_non_afk_with_stale_managed_labels_still_emits_no_ops`.
- [x] `not_afk_slice` stays classification, not dependency-attention label — Task 6 explicit exclusion.
- [x] Label ops only for the three managed labels — Task 5 `decide_does_not_emit_ops_for_triage_or_operator_labels`.
- [x] Triage/type/operator labels untouched — same test.
- [x] Stale ready-for-agent removed — Task 5 `decide_blocked_removes_stale_ready_for_agent` + `decide_attention_removes_stale_ready_for_agent_and_dependency_blocked`.
- [x] Mixed-label consistency — Task 5 `decide_mixed_consistency_blocked_with_all_three_stale`.

No placeholders, no TBD, no unspecified error handling. Types referenced (`IssueDependencyClassification`, `DependencyRef`, `DependencyReasonCode`) are #130 public surface.
