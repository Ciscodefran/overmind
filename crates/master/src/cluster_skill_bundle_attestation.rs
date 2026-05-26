//! Phase 2e Slice 1 (#121) Bundle Attestation in Stage Output, Workpad,
//! and PR Evidence.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — Bundle Attestation Rendering addendum.
//!
//! Pure rendering substrate: takes a #118 `BundlePinRecord` and emits
//! four operator-facing projections (Stage Output evidence line, Workpad
//! short text, Workpad JSON field, PR Body markdown section). NO
//! `stage.rs` / `workpad.rs` / `pr_lifecycle.rs` mutation; wiring lands
//! in #122 smoke. Ordinary jobs produce no attestation.

use crate::cluster_skill_bundle::OutputFamily;
use crate::cluster_skill_bundle_pin::BundlePinRecord;

/// All four operator-facing projections of a single claim-time pin.
/// Returned by `attestation_for_pin(Some(pin))`; ordinary jobs receive
/// `None` from that helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleAttestationProjections {
    pub stage_output_evidence_line: String,
    pub workpad_short_text: String,
    pub workpad_json: serde_json::Value,
    pub pr_body_section_markdown: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_skill_bundle::{BundleHash, SkillContractVersion};

    fn sample_pin() -> BundlePinRecord {
        BundlePinRecord {
            job_id: "job-1".into(),
            bundle_hash: BundleHash::from_sha256_hex("a".repeat(64)),
            manifest_bundle_name: "cluster-skills".into(),
            manifest_version: "0.1.0".into(),
            manifest_contract_version: SkillContractVersion::V1,
            pinned_entrypoint: "to-issues".into(),
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            pinned_at: "2026-05-26T07:00:00.000Z".into(),
        }
    }

    #[test]
    fn projections_round_trip_via_clone_eq() {
        let projections = BundleAttestationProjections {
            stage_output_evidence_line: "skill-bundle sha256:aaaa".into(),
            workpad_short_text: "Bundle: sha256:aaaaaaa…".into(),
            workpad_json: serde_json::json!({"x": 1}),
            pr_body_section_markdown: "### Cluster Skill Bundle Attestation".into(),
        };
        assert_eq!(projections.clone(), projections);
    }

    #[test]
    fn sample_pin_carries_a_valid_64_hex_bundle_hash() {
        let pin = sample_pin();
        assert_eq!(pin.bundle_hash.hex().len(), 64);
        assert!(pin.bundle_hash.as_wire_str().starts_with("sha256:"));
    }
}
