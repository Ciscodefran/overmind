//! Phase 2e Slice 1 (#117) Graph-Producing Issue Detection Preflight.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — Graph-Producing Preflight addendum.
//!
//! Pure parser: reads the persisted issue body, returns a closed
//! [`GraphProducingClassification`] (Ordinary or GraphProducing). No I/O,
//! no labels, no title, no comment inspection.

use crate::cluster_skill_bundle::OutputFamily;
use serde::{Deserialize, Serialize};

/// Closed classification produced by [`classify_issue_body`].
///
/// `Ordinary` issues take the existing Phase 2 dispatch path with no
/// Cluster Skill Bundle requirement. `GraphProducing` issues require the
/// claim-time bundle pin + container mount + attestation slices (#118+).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GraphProducingClassification {
    Ordinary,
    GraphProducing { families: Vec<OutputFamily> },
}

/// Typed parse failure reasons surfaced to the master preflight.
///
/// All variants are fail-closed: a graph-producing issue with an
/// unparseable section MUST NOT silently fall through to ordinary
/// dispatch — the master is expected to map any [`RequiredOutputFamiliesParseError`]
/// to operator-attention output (the dispatch-block reason itself lands
/// in #120 as `invalid_skill_bundle` — preflight failures here are a
/// distinct issue-shape problem reported on the Workpad).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequiredOutputFamiliesParseError {
    SectionMalformed(String),
    UnknownFamily(String),
    DuplicateFamily(String),
}

impl RequiredOutputFamiliesParseError {
    pub fn display(&self) -> String {
        match self {
            Self::SectionMalformed(reason) => {
                format!("required output families section malformed: {reason}")
            }
            Self::UnknownFamily(wire) => {
                format!("required output families: unknown family `{wire}`")
            }
            Self::DuplicateFamily(wire) => {
                format!("required output families: duplicate entry `{wire}`")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_serde_round_trips() {
        let ordinary = GraphProducingClassification::Ordinary;
        let graph = GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        };
        let a = serde_json::to_string(&ordinary).expect("ser");
        let b = serde_json::to_string(&graph).expect("ser");
        assert!(a.contains("Ordinary"));
        assert!(b.contains("GraphProducing"));
        assert!(b.contains("issue_dependency_graph.v1"));
        let ra: GraphProducingClassification = serde_json::from_str(&a).expect("de");
        let rb: GraphProducingClassification = serde_json::from_str(&b).expect("de");
        assert_eq!(ra, ordinary);
        assert_eq!(rb, graph);
    }

    #[test]
    fn parse_error_display_lines_are_operator_facing() {
        let e1 = RequiredOutputFamiliesParseError::UnknownFamily("foo.v1".into());
        let e2 = RequiredOutputFamiliesParseError::DuplicateFamily("issue_dependency_graph.v1".into());
        let e3 = RequiredOutputFamiliesParseError::SectionMalformed("empty bullet".into());
        assert!(e1.display().contains("unknown family"));
        assert!(e2.display().contains("duplicate entry"));
        assert!(e3.display().contains("malformed"));
    }
}
