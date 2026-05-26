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

#[test]
fn ac3_ordinary_implementation_issue_dispatches_without_bundle_state() {
    // Ordinary issue (no `## Required Output Families` section) →
    // classifier returns Ordinary.
    let classification = classify_issue_body(ORDINARY_BODY).expect("classify");
    assert_eq!(classification, GraphProducingClassification::Ordinary);

    // Preflight allows even with no bundle supplied.
    let outcome = evaluate_skill_bundle_preflight(&classification, None);
    assert_eq!(outcome, SkillBundlePreflightOutcome::Allow);

    // No pin → no attestation.
    assert!(attestation_for_pin(None).is_none());

    // Mount projection MUST be byte-unchanged HostConfig (the
    // ordinary-job contract).
    let original = HostConfig {
        auto_remove: Some(true),
        ..Default::default()
    };
    let after = apply_bundle_mount_to_host_config(original.clone(), None);
    assert_eq!(after, original);
    // Specifically: no mounts vec means the agent container does NOT
    // see `/overmind/skill-bundle`.
    assert!(after.mounts.is_none());
}

#[test]
fn ac4_agent_container_mount_is_only_selected_hash_directory() {
    let manifest = sample_manifest();
    let fs = valid_bundle_filesystem(&manifest);
    let validated = validate_bundle(&fs, &manifest, &validation_request_for_graph_work())
        .expect("validate");
    let mount_spec = BundleMountSpec {
        selected_hash: validated.hash.clone(),
        shared_root: PathBuf::from("/srv/overmind/shared"),
    };
    let host_config = apply_bundle_mount_to_host_config(HostConfig::default(), Some(&mount_spec));
    let mounts = host_config.mounts.expect("mounts present");
    assert_eq!(mounts.len(), 1, "agent must see exactly one bundle mount");
    let m = &mounts[0];
    assert_eq!(m.target.as_deref(), Some(CONTAINER_BUNDLE_MOUNT_PATH));
    assert_eq!(m.read_only, Some(true));
    assert_eq!(m.typ, Some(MountTypeEnum::BIND));
    let src = m.source.as_deref().expect("source");
    // Source path MUST be the selected-hash sha256 dir.
    assert!(src.starts_with("/srv/overmind/shared/skill-bundles/sha256/"));
    assert!(src.ends_with(validated.hash.hex()));
    // Source path MUST NOT contain the master-only `current` pointer
    // and MUST NOT mount the wider shared store.
    assert!(!src.contains("/current"));
    assert!(!src.ends_with("/skill-bundles") && !src.ends_with("/skill-bundles/"));
    assert!(!src.contains("/repo-skills/"));
    assert!(!src.contains("/overrides/"));
}

#[test]
fn ac5_publish_after_claim_does_not_mutate_running_jobs_pin_or_attestation() {
    let manifest_v1 = sample_manifest();
    let fs_v1 = valid_bundle_filesystem(&manifest_v1);
    let validated_v1 = validate_bundle(&fs_v1, &manifest_v1, &validation_request_for_graph_work())
        .expect("v1 validates");
    let pin_running = BundlePinRecord::from_validated_bundle(
        "running-job".into(),
        &validated_v1,
        "to-issues".into(),
        "2026-05-26T09:00:00.000Z".into(),
    );
    let artifact_running = SkillBundleArtifact::from_pin(&pin_running);
    let attestation_running =
        attestation_for_pin(Some(&pin_running)).expect("attestation v1");

    // Simulate publishing a newer bundle (different content → different
    // hash) AFTER the running job's claim time.
    let mut manifest_v2 = sample_manifest();
    manifest_v2.version = "0.2.0".into();
    let fs_v2 = FakeBundleFilesystem::new()
        .with_manifest(&manifest_v2)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues skill v2\n");
    let validated_v2 = validate_bundle(&fs_v2, &manifest_v2, &validation_request_for_graph_work())
        .expect("v2 validates");
    assert_ne!(validated_v2.hash, validated_v1.hash, "different content → different hash");
    let _pin_future_job = BundlePinRecord::from_validated_bundle(
        "future-job".into(),
        &validated_v2,
        "to-issues".into(),
        "2026-05-26T10:00:00.000Z".into(),
    );

    // The running job's pin + artifact + attestation must remain
    // byte-identical to their claim-time snapshots.
    let attestation_after_publish =
        attestation_for_pin(Some(&pin_running)).expect("attestation still v1");
    assert_eq!(attestation_after_publish, attestation_running);
    let artifact_after_publish = SkillBundleArtifact::from_pin(&pin_running);
    assert_eq!(artifact_after_publish, artifact_running);
    let bytes_before = render_skill_bundle_artifact_bytes(&artifact_running);
    let bytes_after = render_skill_bundle_artifact_bytes(&artifact_after_publish);
    assert_eq!(bytes_before, bytes_after);

    // And the actual claim-time bundle hash is still v1.
    assert_eq!(pin_running.bundle_hash, validated_v1.hash);
}

#[test]
fn composite_full_pipeline_graph_producing_issue_runs_attests_and_isolates() {
    // 1) Classify the persisted issue body (#117).
    let classification = classify_issue_body(GRAPH_PRODUCING_BODY).expect("classify");

    // 2) Validate the cluster skill bundle (#116).
    let manifest = sample_manifest();
    let fs = valid_bundle_filesystem(&manifest);
    let validated = validate_bundle(&fs, &manifest, &validation_request_for_graph_work())
        .expect("validate");

    // 3) Preflight composes Allow (#120).
    let outcome = evaluate_skill_bundle_preflight(
        &classification,
        Some(&SkillBundleValidation::Validated(validated.clone())),
    );
    assert_eq!(outcome, SkillBundlePreflightOutcome::Allow);

    // 4) Pin at claim time (#118).
    let pin = BundlePinRecord::from_validated_bundle(
        "composite-job".into(),
        &validated,
        "to-issues".into(),
        "2026-05-26T09:30:00.000Z".into(),
    );

    // 5) Write the .overmind/skill-bundle.json artifact via the
    //    publicly-exposed fake writer (#118).
    let artifact = SkillBundleArtifact::from_pin(&pin);
    let bytes = render_skill_bundle_artifact_bytes(&artifact);
    let writer = FakeBundlePinArtifactWriter::new();
    writer
        .write(
            std::path::Path::new("/work/composite-job/.overmind/skill-bundle.json"),
            &bytes,
        )
        .expect("write artifact");
    let snap = writer.snapshot();
    assert_eq!(snap.len(), 1);
    assert!(snap[0]
        .0
        .ends_with(".overmind/skill-bundle.json"));

    // 6) Compute the read-only container mount (#119).
    let mount_spec = BundleMountSpec {
        selected_hash: validated.hash.clone(),
        shared_root: PathBuf::from("/srv/overmind/shared"),
    };
    let host_config = apply_bundle_mount_to_host_config(HostConfig::default(), Some(&mount_spec));
    let mounts = host_config.mounts.expect("mounts present");
    assert_eq!(mounts.len(), 1);
    assert_eq!(mounts[0].read_only, Some(true));
    assert_eq!(
        mounts[0].target.as_deref(),
        Some(CONTAINER_BUNDLE_MOUNT_PATH)
    );

    // 7) Attestation projections are emitted for every surface (#121).
    let projections = attestation_for_pin(Some(&pin)).expect("attestation");
    assert!(projections.stage_output_evidence_line.contains(&pin.bundle_hash.as_wire_str().to_string()));
    assert!(projections.workpad_short_text.contains("entrypoint: to-issues"));
    assert!(projections
        .pr_body_section_markdown
        .contains("Required output families: `issue_dependency_graph.v1`"));
}
