//! Phase 2e Slice 2 (#130) Dependency Block Parser and Graph Classifier.
//!
//! PRD parent: #114 (Phase 2e PRD: Strict to-issues Dependency Contract).
//! Slice plan: `docs/superpowers/plans/2026-05-26-issue-130-dependency-block-parser-and-graph-classifier.md`
//!
//! Pure parser + in-memory graph classifier: reads persisted GitHub issue
//! bodies, returns closed `DependencyBlockParseOutcome` per issue and a
//! closed `IssueDependencyClassification` per node in the in-memory graph.
//! NO GitHub I/O (#132 source seam), NO label mutation (#131/#133), NO
//! dispatch wiring (#134).
//!
//! All reason codes in `DependencyReasonCode` are the persisted wire strings
//! from PRD #114; the enum stays SEPARATE from the stage / dispatch
//! `ReasonCode` family so the two never collide via accidental serde reuse.

use serde::{Deserialize, Serialize};

// Local copy of the `closed_enum!` macro from `dispatch.rs` line 17. We keep
// the macro local to the module rather than promoting it cross-module —
// #131+ can refactor toward a shared helper once a second user lands.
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

closed_enum!(DependencyReasonCode {
    MalformedDependencyBlock     => "malformed_dependency_block",
    DuplicateDependencyRef       => "duplicate_dependency_ref",
    SelfDependency               => "self_dependency",
    DependencyCycle              => "dependency_cycle",
    MissingDependencyRef         => "missing_dependency_ref",
    UnreadableDependencyRef      => "unreadable_dependency_ref",
    NotPlannedDependency         => "not_planned_dependency",
    AmbiguousDuplicateDependency => "ambiguous_duplicate_dependency",
    UntrustedUpstreamGraph       => "untrusted_upstream_graph",
    NotAfkSlice                  => "not_afk_slice",
});

/// A parsed dependency edge target.
///
/// Same-repo refs (`- #123`) become `SameRepo`. Cross-repo refs
/// (`- owner/repo#123`) become `CrossRepo`. The parser does NOT consult
/// GitHub authorization or close-state — readability and not-planned
/// classification land in #132 / #131 once the persisted source seam exists.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DependencyRef {
    SameRepo { issue_number: u64 },
    CrossRepo { owner: String, repo: String, issue_number: u64 },
}

/// Result of parsing a single persisted GitHub issue body for its
/// `## Blocked by` section.
///
/// `Root` is the happy path for new graph roots — the section is absent.
/// `Blockers` requires the section to be present AND contain at least one
/// strict ref-only bullet. `Malformed` carries one of the four parser-layer
/// reason codes (`MalformedDependencyBlock`, `DuplicateDependencyRef`,
/// `SelfDependency`, plus the special-case empty-section variant which uses
/// `MalformedDependencyBlock`) and a short operator-facing detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyBlockParseOutcome {
    Root,
    Blockers { refs: Vec<DependencyRef> },
    Malformed { reason: DependencyReasonCode, detail: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_reason_code_has_ten_variants_with_prd_114_wire_strings() {
        assert_eq!(DependencyReasonCode::ALL.len(), 10);
        let expected: [(&str, DependencyReasonCode); 10] = [
            ("malformed_dependency_block",     DependencyReasonCode::MalformedDependencyBlock),
            ("duplicate_dependency_ref",       DependencyReasonCode::DuplicateDependencyRef),
            ("self_dependency",                DependencyReasonCode::SelfDependency),
            ("dependency_cycle",               DependencyReasonCode::DependencyCycle),
            ("missing_dependency_ref",         DependencyReasonCode::MissingDependencyRef),
            ("unreadable_dependency_ref",      DependencyReasonCode::UnreadableDependencyRef),
            ("not_planned_dependency",         DependencyReasonCode::NotPlannedDependency),
            ("ambiguous_duplicate_dependency", DependencyReasonCode::AmbiguousDuplicateDependency),
            ("untrusted_upstream_graph",       DependencyReasonCode::UntrustedUpstreamGraph),
            ("not_afk_slice",                  DependencyReasonCode::NotAfkSlice),
        ];
        for (wire, code) in expected.iter() {
            assert_eq!(code.as_str(), *wire);
            assert_eq!(DependencyReasonCode::parse(wire), Some(*code));
        }
        assert_eq!(DependencyReasonCode::parse("nope"), None);
    }

    #[test]
    fn dependency_ref_serde_round_trips_same_repo_and_cross_repo() {
        let same = DependencyRef::SameRepo { issue_number: 130 };
        let cross = DependencyRef::CrossRepo {
            owner: "Ciscodefran".into(),
            repo: "overmind".into(),
            issue_number: 7,
        };
        let same_json = serde_json::to_string(&same).unwrap();
        let cross_json = serde_json::to_string(&cross).unwrap();
        assert_eq!(serde_json::from_str::<DependencyRef>(&same_json).unwrap(), same);
        assert_eq!(serde_json::from_str::<DependencyRef>(&cross_json).unwrap(), cross);
    }

    #[test]
    fn dependency_block_parse_outcome_root_blockers_malformed_compile_and_clone() {
        // Pure type-shape test: every variant constructable + Clone + PartialEq.
        let outcomes = [
            DependencyBlockParseOutcome::Root,
            DependencyBlockParseOutcome::Blockers {
                refs: vec![DependencyRef::SameRepo { issue_number: 42 }],
            },
            DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: "checklist bullet rejected".into(),
            },
        ];
        for o in &outcomes {
            assert_eq!(o.clone(), *o);
        }
    }
}
