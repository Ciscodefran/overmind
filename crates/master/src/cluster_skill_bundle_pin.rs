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
    BundleHash, OutputFamily, SkillContractVersion, ValidatedBundle,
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

impl BundlePinRecord {
    /// Build a pin record from a #116-validated bundle, the entrypoint
    /// the master selected for this graph-producing job, and the
    /// claim-time RFC3339-millis timestamp.
    pub fn from_validated_bundle(
        job_id: String,
        validated: &ValidatedBundle,
        pinned_entrypoint: String,
        pinned_at: String,
    ) -> Self {
        let mut families = validated.manifest.required_output_families.clone();
        // Sort by wire string for deterministic DB serialization.
        families.sort_by_key(|f| f.as_wire_str());
        Self {
            job_id,
            bundle_hash: validated.hash.clone(),
            manifest_bundle_name: validated.manifest.bundle_name.clone(),
            manifest_version: validated.manifest.version.clone(),
            manifest_contract_version: validated.manifest.contract_version,
            pinned_entrypoint,
            required_output_families: families,
            pinned_at,
        }
    }
}

impl SkillBundleArtifact {
    /// Project a `BundlePinRecord` to its operator-facing artifact shape
    /// (drops `manifest_bundle_name` + the DB-only `pinned_at` and
    /// `job_id` fields).
    pub fn from_pin(pin: &BundlePinRecord) -> Self {
        Self {
            bundle_hash: pin.bundle_hash.clone(),
            manifest_version: pin.manifest_version.clone(),
            entrypoint: pin.pinned_entrypoint.clone(),
            required_output_families: pin.required_output_families.clone(),
        }
    }
}

/// Render `.overmind/skill-bundle.json` bytes deterministically.
/// The output ends with a trailing newline (POSIX text-file convention).
pub fn render_skill_bundle_artifact_bytes(artifact: &SkillBundleArtifact) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(artifact)
        .expect("artifact serialization is infallible for closed shapes");
    bytes.push(b'\n');
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_skill_bundle::{ClusterSkillBundleManifest, ManifestEntrypoint};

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

    fn validated() -> ValidatedBundle {
        let m = sample_manifest();
        ValidatedBundle {
            manifest: m,
            hash: sample_hash(),
        }
    }

    #[test]
    fn from_validated_bundle_copies_audit_identity() {
        let v = validated();
        let r = BundlePinRecord::from_validated_bundle(
            "job-7".into(),
            &v,
            "to-issues".into(),
            "2026-05-26T07:00:00.000Z".into(),
        );
        assert_eq!(r.job_id, "job-7");
        assert_eq!(r.bundle_hash, sample_hash());
        assert_eq!(r.manifest_bundle_name, "cluster-skills");
        assert_eq!(r.manifest_version, "0.1.0");
        assert_eq!(r.manifest_contract_version, SkillContractVersion::V1);
        assert_eq!(r.pinned_entrypoint, "to-issues");
        assert_eq!(
            r.required_output_families,
            vec![OutputFamily::IssueDependencyGraphV1]
        );
        assert_eq!(r.pinned_at, "2026-05-26T07:00:00.000Z");
    }

    #[test]
    fn artifact_from_pin_drops_bundle_name() {
        let v = validated();
        let r = BundlePinRecord::from_validated_bundle(
            "job-7".into(),
            &v,
            "to-issues".into(),
            "2026-05-26T07:00:00.000Z".into(),
        );
        let a = SkillBundleArtifact::from_pin(&r);
        assert_eq!(a.bundle_hash, r.bundle_hash);
        assert_eq!(a.manifest_version, r.manifest_version);
        assert_eq!(a.entrypoint, r.pinned_entrypoint);
        assert_eq!(a.required_output_families, r.required_output_families);
    }

    #[test]
    fn render_artifact_bytes_is_deterministic() {
        let v = validated();
        let r = BundlePinRecord::from_validated_bundle(
            "job-7".into(),
            &v,
            "to-issues".into(),
            "2026-05-26T07:00:00.000Z".into(),
        );
        let a = SkillBundleArtifact::from_pin(&r);
        let b1 = render_skill_bundle_artifact_bytes(&a);
        let b2 = render_skill_bundle_artifact_bytes(&a);
        assert_eq!(b1, b2);
        let s = String::from_utf8(b1.clone()).expect("utf8");
        assert!(s.contains("\"bundle_hash\":\"sha256:"));
        assert!(s.contains("\"entrypoint\":\"to-issues\""));
        assert!(s.contains("\"issue_dependency_graph.v1\""));
        assert!(
            s.ends_with('\n'),
            "artifact JSON must end with a trailing newline for POSIX file conventions"
        );
    }
}
