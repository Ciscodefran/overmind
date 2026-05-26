//! Integration test: pure bundle hash is deterministic across crate boundary.
//! Reuses the publicly exposed `FakeBundleFilesystem` per the Phase 2d
//! fake-seam discipline (#100/#101/#102/#104).

use overmind::cluster_skill_bundle::{
    compute_bundle_hash_pure, compute_canonical_manifest_bytes, validate_bundle, BundleHash,
    BundleValidationRequest, ClusterSkillBundleManifest, CompatibleRunner, FakeBundleFilesystem,
    ManifestEntrypoint, OutputFamily, SkillContractVersion,
};

fn manifest() -> ClusterSkillBundleManifest {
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

#[test]
fn integration_two_reads_produce_identical_hash() {
    let m = manifest();
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&m)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues\n")
        .with_file("skills/to-issues/refs/r.md", b"r");
    let req = BundleValidationRequest {
        required_entrypoint: "to-issues".into(),
        required_output_family: OutputFamily::IssueDependencyGraphV1,
        required_runner: CompatibleRunner::LaneUbuntu2404,
        expected_hash: None,
    };
    let v1 = validate_bundle(&fs, &m, &req).expect("first");
    let v2 = validate_bundle(&fs, &m, &req).expect("second");
    assert_eq!(v1.hash, v2.hash);
}

#[test]
fn integration_hash_unchanged_when_unrelated_field_serialization_order_stable() {
    let m = manifest();
    let h1 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &[]);
    let h2 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &[]);
    assert_eq!(h1, h2);
    assert_ne!(h1, BundleHash::from_sha256_hex("0".repeat(64)));
}
