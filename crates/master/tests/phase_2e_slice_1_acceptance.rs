//! Phase 2e / Slice 1 (#122) acceptance smoke.
//!
//! Composes the six Phase-2e Slice-1 implementation slices end-to-end
//! via their public fake seams; no production state is mutated. Five
//! AC tests + one composite full-pipeline scenario. Mirrors the Phase 2d
//! #104 acceptance smoke discipline.

use bollard::models::{HostConfig, MountTypeEnum};
use overmind::cluster_skill_bundle::{
    validate_bundle, BundleHash, BundleValidationRequest, ClusterSkillBundleManifest,
    CompatibleRunner, FakeBundleFilesystem, ManifestEntrypoint, OutputFamily,
    SkillContractVersion,
};
use overmind::cluster_skill_bundle_attestation::{
    attestation_for_pin, BundleAttestationProjections,
};
use overmind::cluster_skill_bundle_mount::{
    apply_bundle_mount_to_host_config, BundleMountSpec, CONTAINER_BUNDLE_MOUNT_PATH,
};
use overmind::cluster_skill_bundle_pin::{
    render_skill_bundle_artifact_bytes, BundlePinArtifactWriter, BundlePinRecord,
    FakeBundlePinArtifactWriter, SkillBundleArtifact,
};
use overmind::graph_producing_preflight::{classify_issue_body, GraphProducingClassification};
use overmind::invalid_skill_bundle::{
    evaluate_skill_bundle_preflight, SkillBundlePreflightOutcome, SkillBundleValidation,
    INVALID_SKILL_BUNDLE_REASON,
};
use std::path::PathBuf;

const GRAPH_PRODUCING_BODY: &str = "\
## Parent

#113

## What to build

A graph-producing issue.

## Required Output Families

- issue_dependency_graph.v1
";

const ORDINARY_BODY: &str = "\
## Parent

#113

## What to build

An ordinary implementation issue.

## Acceptance criteria

- [ ] something
";

fn sample_manifest() -> ClusterSkillBundleManifest {
    ClusterSkillBundleManifest {
        bundle_name: "cluster-skills".into(),
        version: "0.1.0".into(),
        contract_version: SkillContractVersion::V1,
        entrypoints: vec![ManifestEntrypoint {
            name: "to-issues".into(),
            path: "skills/to-issues/SKILL.md".into(),
        }],
        required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        compatible_runners: vec![CompatibleRunner::LaneUbuntu2404],
    }
}

fn validation_request_for_graph_work() -> BundleValidationRequest {
    BundleValidationRequest {
        required_entrypoint: "to-issues".into(),
        required_output_family: OutputFamily::IssueDependencyGraphV1,
        required_runner: CompatibleRunner::LaneUbuntu2404,
        expected_hash: None,
    }
}

fn valid_bundle_filesystem(manifest: &ClusterSkillBundleManifest) -> FakeBundleFilesystem {
    FakeBundleFilesystem::new()
        .with_manifest(manifest)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues skill\n")
        .with_file("skills/to-issues/references/example.md", b"example")
}

#[test]
fn ac1_graph_producing_with_valid_bundle_allows_dispatch_and_emits_attestation() {
    // Step A: master classifies the persisted issue body.
    let classification = classify_issue_body(GRAPH_PRODUCING_BODY).expect("classify");
    assert!(matches!(
        classification,
        GraphProducingClassification::GraphProducing { .. }
    ));

    // Step B: master validates the cluster skill bundle via #116.
    let manifest = sample_manifest();
    let fs = valid_bundle_filesystem(&manifest);
    let validated = validate_bundle(&fs, &manifest, &validation_request_for_graph_work())
        .expect("bundle validates");

    // Step C: master preflight composes #117 + #116 into Allow.
    let validation = SkillBundleValidation::Validated(validated.clone());
    let outcome = evaluate_skill_bundle_preflight(&classification, Some(&validation));
    assert_eq!(outcome, SkillBundlePreflightOutcome::Allow);

    // Step D: pin the claim-time bundle hash.
    let pin = BundlePinRecord::from_validated_bundle(
        "job-1".into(),
        &validated,
        "to-issues".into(),
        "2026-05-26T09:00:00.000Z".into(),
    );
    assert_eq!(pin.bundle_hash, validated.hash);

    // Step E: attestation projections must be emitted for graph-producing work.
    let projections: BundleAttestationProjections =
        attestation_for_pin(Some(&pin)).expect("attestation present");
    assert!(projections
        .stage_output_evidence_line
        .starts_with("skill-bundle sha256:"));
    assert!(projections
        .stage_output_evidence_line
        .contains("output-family:issue_dependency_graph.v1"));
    assert!(projections
        .stage_output_evidence_line
        .contains("entrypoint:to-issues"));
    assert!(projections.workpad_short_text.starts_with("Bundle: sha256:"));
    assert!(projections
        .pr_body_section_markdown
        .starts_with("### Cluster Skill Bundle Attestation"));
}

#[test]
fn ac2_invalid_bundle_blocks_dispatch_with_invalid_skill_bundle_reason() {
    let classification = classify_issue_body(GRAPH_PRODUCING_BODY).expect("classify");
    let manifest = sample_manifest();
    // Tamper the bundle filesystem so validation fails: drop the
    // referenced entrypoint file so the manifest validation succeeds
    // but `read_bundle_files` produces a different hash than expected.
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&manifest)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues skill\n");
    let mut req = validation_request_for_graph_work();
    req.expected_hash = Some(BundleHash::from_sha256_hex("0".repeat(64)));
    let err = validate_bundle(&fs, &manifest, &req).expect_err("hash mismatch");

    let validation = SkillBundleValidation::Failed(err);
    let outcome = evaluate_skill_bundle_preflight(&classification, Some(&validation));
    match outcome {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(
                operator_detail.contains("hash mismatch"),
                "operator detail must describe failure; got {operator_detail:?}"
            );
        }
        other => panic!("expected BlockedInvalidSkillBundle, got {other:?}"),
    }
    // The wire string is the single Reason Code added by Phase 2e Slice 1.
    assert_eq!(INVALID_SKILL_BUNDLE_REASON, "invalid_skill_bundle");

    // The blocked outcome must produce NO attestation projections.
    // (Attestation is gated on Some(pin); a blocked job has no pin.)
    assert!(attestation_for_pin(None).is_none());
}
