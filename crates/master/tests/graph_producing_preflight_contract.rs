//! Integration test: the public preflight contract is stable across the
//! crate boundary. Mirrors the Phase 2d fake-seam discipline used by
//! `cluster_skill_bundle_hash_determinism`.

use overmind::cluster_skill_bundle::OutputFamily;
use overmind::graph_producing_preflight::{
    classify_issue_body, GraphProducingClassification, RequiredOutputFamiliesParseError,
};

#[test]
fn integration_ordinary_when_section_absent() {
    let body = "## Parent\n\n#113\n\n## What to build\n\nSome work.\n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::Ordinary,
    );
}

#[test]
fn integration_graph_producing_when_section_valid() {
    let body = "## Required Output Families\n\n- issue_dependency_graph.v1\n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        },
    );
}

#[test]
fn integration_fails_closed_on_unknown_family() {
    let body = "## Required Output Families\n\n- some.future.family.v9\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::UnknownFamily(_)));
}
