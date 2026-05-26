//! Phase 2e Slice 1 (#118) Claim-Time Bundle Pin + Artifact Attestation.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — Claim-Time Bundle Pin addendum.
//!
//! Pure substrate: closed `BundlePinRecord` (durable shape), closed
//! `SkillBundleArtifact` (`.overmind/skill-bundle.json` shape), pure
//! renderer, and a `BundlePinArtifactWriter` filesystem seam. No
//! dispatch wiring, no `claim.rs` mutation — wiring lands in #120.

use crate::cluster_skill_bundle::{
    BundleHash, ClusterSkillBundleManifest, OutputFamily, SkillContractVersion, ValidatedBundle,
};
use serde::{Deserialize, Serialize};

/// Durable per-job pin recorded at claim time.
///
/// The bundle hash is the single source of authority — `manifest_bundle_name`,
/// `manifest_version`, and `manifest_contract_version` are audit-only
/// identity. Publish paths are intentionally not persisted: mutable paths
/// must never be the authority (see ADR Phase 2e Slice 1 — Cluster Skill
/// Bundle (#116) Addendum).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundlePinRecord {
    pub job_id: String,
    pub bundle_hash: BundleHash,
    pub manifest_bundle_name: String,
    pub manifest_version: String,
    pub manifest_contract_version: SkillContractVersion,
    pub pinned_entrypoint: String,
    pub required_output_families: Vec<OutputFamily>,
    pub pinned_at: String,
}

/// `.overmind/skill-bundle.json` artifact shape.
///
/// Operator-facing minimum: bundle hash, manifest version, the pinned
/// entrypoint wire string, and the sorted list of required output families.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillBundleArtifact {
    pub bundle_hash: BundleHash,
    pub manifest_version: String,
    pub entrypoint: String,
    pub required_output_families: Vec<OutputFamily>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_skill_bundle::ManifestEntrypoint;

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
            compatible_runners: vec![
                crate::cluster_skill_bundle::CompatibleRunner::LaneUbuntu2404,
            ],
        }
    }

    fn sample_hash() -> BundleHash {
        BundleHash::from_sha256_hex("a".repeat(64))
    }

    #[test]
    fn bundle_pin_record_round_trips_via_serde_json() {
        let r = BundlePinRecord {
            job_id: "job-1".into(),
            bundle_hash: sample_hash(),
            manifest_bundle_name: "cluster-skills".into(),
            manifest_version: "0.1.0".into(),
            manifest_contract_version: SkillContractVersion::V1,
            pinned_entrypoint: "to-issues".into(),
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            pinned_at: "2026-05-26T07:00:00.000Z".into(),
        };
        let json = serde_json::to_string(&r).expect("ser");
        let back: BundlePinRecord = serde_json::from_str(&json).expect("de");
        assert_eq!(back, r);
    }

    #[test]
    fn skill_bundle_artifact_round_trips_via_serde_json() {
        let a = SkillBundleArtifact {
            bundle_hash: sample_hash(),
            manifest_version: "0.1.0".into(),
            entrypoint: "to-issues".into(),
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        };
        let json = serde_json::to_string(&a).expect("ser");
        let back: SkillBundleArtifact = serde_json::from_str(&json).expect("de");
        assert_eq!(back, a);
        assert!(json.contains("issue_dependency_graph.v1"));
        assert!(json.contains("sha256:"));
    }
}
