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
}
