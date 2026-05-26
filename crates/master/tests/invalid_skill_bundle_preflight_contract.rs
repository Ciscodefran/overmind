//! Integration test: the master preflight contract is stable across the
//! crate boundary. Mirrors Phase 2d fake-seam discipline.

use overmind::cluster_skill_bundle::{
    BundleHash, BundleValidationFailure, ClusterSkillBundleManifest, CompatibleRunner,
    ManifestEntrypoint, OutputFamily, SkillContractVersion, ValidatedBundle,
};
use overmind::graph_producing_preflight::GraphProducingClassification;
use overmind::invalid_skill_bundle::{
    evaluate_skill_bundle_preflight, SkillBundlePreflightOutcome, SkillBundleValidation,
    INVALID_SKILL_BUNDLE_REASON,
};

fn validated() -> ValidatedBundle {
    ValidatedBundle {
        manifest: ClusterSkillBundleManifest {
            bundle_name: "cluster-skills".into(),
            version: "0.1.0".into(),
            contract_version: SkillContractVersion::V1,
            entrypoints: vec![ManifestEntrypoint {
                name: "to-issues".into(),
                path: "skills/to-issues/SKILL.md".into(),
            }],
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            compatible_runners: vec![CompatibleRunner::LaneUbuntu2404],
        },
        hash: BundleHash::from_sha256_hex("a".repeat(64)),
    }
}

#[test]
fn integration_reason_code_wire_form_is_frozen() {
    assert_eq!(INVALID_SKILL_BUNDLE_REASON, "invalid_skill_bundle");
}

#[test]
fn integration_ordinary_job_is_allowed() {
    let out = evaluate_skill_bundle_preflight(&GraphProducingClassification::Ordinary, None);
    assert_eq!(out, SkillBundlePreflightOutcome::Allow);
}

#[test]
fn integration_graph_producing_with_valid_bundle_is_allowed() {
    let cls = GraphProducingClassification::GraphProducing {
        families: vec![OutputFamily::IssueDependencyGraphV1],
    };
    let v = SkillBundleValidation::Validated(validated());
    assert_eq!(
        evaluate_skill_bundle_preflight(&cls, Some(&v)),
        SkillBundlePreflightOutcome::Allow
    );
}

#[test]
fn integration_graph_producing_with_validation_failure_is_blocked_with_detail() {
    let cls = GraphProducingClassification::GraphProducing {
        families: vec![OutputFamily::IssueDependencyGraphV1],
    };
    let v = SkillBundleValidation::Failed(BundleValidationFailure::HashMismatch {
        expected: BundleHash::from_sha256_hex("0".repeat(64)),
        actual: BundleHash::from_sha256_hex("a".repeat(64)),
    });
    match evaluate_skill_bundle_preflight(&cls, Some(&v)) {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(operator_detail.contains("hash mismatch"));
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}

#[test]
fn integration_graph_producing_without_bundle_is_blocked() {
    let cls = GraphProducingClassification::GraphProducing {
        families: vec![OutputFamily::IssueDependencyGraphV1],
    };
    match evaluate_skill_bundle_preflight(&cls, None) {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(operator_detail.contains("no Cluster Skill Bundle"));
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}
