//! Phase 2e Slice 1 (#116) Cluster Skill Bundle manifest + hash validator.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` Phase 2e Slice 1 addendum.
//!
//! Strictly additive over Phase 2d. No new Workpad State / Reason Code /
//! Dispatch Verdict; those land in #120 (`invalid_skill_bundle`).

use serde::{Deserialize, Serialize};

/// Closed shape of a Cluster Skill Bundle manifest declared at publish time.
///
/// `bundle_name` + `version` identify the bundle; `contract_version` pins the
/// manifest schema; `entrypoints` enumerate the named skill entry markdown
/// files (relative paths inside the bundle root); `required_output_families`
/// declares which output families this bundle can satisfy (graph-producing
/// work checks `IssueDependencyGraphV1`); `compatible_runners` declares which
/// agent container runtimes can mount it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterSkillBundleManifest {
    pub bundle_name: String,
    pub version: String,
    pub contract_version: SkillContractVersion,
    pub entrypoints: Vec<ManifestEntrypoint>,
    pub required_output_families: Vec<OutputFamily>,
    pub compatible_runners: Vec<CompatibleRunner>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntrypoint {
    pub name: String,
    pub path: String,
}

/// Closed enum of supported manifest schema versions.
/// Wire strings are the lowercase variant names (`v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillContractVersion {
    V1,
}

/// Closed enum of output families a bundle can declare.
/// Wire strings: `issue_dependency_graph.v1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputFamily {
    #[serde(rename = "issue_dependency_graph.v1")]
    IssueDependencyGraphV1,
}

/// Closed enum of agent container runtimes compatible with a bundle.
/// Wire strings: `lane_ubuntu_24_04`.
///
/// We use an explicit `rename` (not `rename_all = "snake_case"`) because
/// serde's snake_case converter does not insert underscores at digit
/// boundaries — `LaneUbuntu2404` would otherwise serialize to
/// `lane_ubuntu2404`. The same explicit-rename pattern is used by
/// `OutputFamily::IssueDependencyGraphV1 → "issue_dependency_graph.v1"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompatibleRunner {
    #[serde(rename = "lane_ubuntu_24_04")]
    LaneUbuntu2404,
}

/// Cluster Skill Bundle content hash, rendered as `sha256:<hex64>`.
///
/// The wire form is the canonical evidence string carried in Stage Output,
/// Workpad, PR Body Evidence, and the durable job row (in later slices).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BundleHash(String);

impl BundleHash {
    pub fn from_sha256_hex(hex: impl Into<String>) -> Self {
        let s = hex.into();
        debug_assert_eq!(s.len(), 64, "sha256 hex must be 64 chars");
        Self(format!("sha256:{}", s))
    }

    pub fn as_wire_str(&self) -> &str {
        &self.0
    }

    pub fn hex(&self) -> &str {
        self.0
            .strip_prefix("sha256:")
            .expect("BundleHash always starts with sha256:")
    }
}

/// Bundle-relative regular file fed into the hasher.
///
/// `relative_path` is `/`-separated, no leading slash, no `..` components,
/// no symlinks (caller responsibility — `read_bundle_files` enforces this).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferencedFile {
    pub relative_path: String,
    pub bytes: Vec<u8>,
}

/// Render the manifest into deterministic JSON bytes used as the first
/// pre-image segment of the bundle hash. Struct-derived serde keeps the
/// field order stable; we serialize without whitespace and trailing newline
/// for byte-identical output across hosts.
pub fn compute_canonical_manifest_bytes(manifest: &ClusterSkillBundleManifest) -> Vec<u8> {
    serde_json::to_vec(manifest).expect("manifest serialization is infallible for closed shapes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_round_trips_via_serde_json() {
        let m = ClusterSkillBundleManifest {
            bundle_name: "cluster-skills".into(),
            version: "0.1.0".into(),
            contract_version: SkillContractVersion::V1,
            entrypoints: vec![ManifestEntrypoint {
                name: "to-issues".into(),
                path: "skills/to-issues/SKILL.md".into(),
            }],
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            compatible_runners: vec![CompatibleRunner::LaneUbuntu2404],
        };
        let json = serde_json::to_string(&m).expect("serialize");
        let back: ClusterSkillBundleManifest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, m);
        assert!(json.contains("\"v1\""));
        assert!(json.contains("\"issue_dependency_graph.v1\""));
        assert!(json.contains("\"lane_ubuntu_24_04\""));
    }

    #[test]
    fn canonical_manifest_bytes_are_deterministic() {
        let m = ClusterSkillBundleManifest {
            bundle_name: "b".into(),
            version: "0.1.0".into(),
            contract_version: SkillContractVersion::V1,
            entrypoints: vec![ManifestEntrypoint {
                name: "to-issues".into(),
                path: "skills/to-issues/SKILL.md".into(),
            }],
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            compatible_runners: vec![CompatibleRunner::LaneUbuntu2404],
        };
        let a = compute_canonical_manifest_bytes(&m);
        let b = compute_canonical_manifest_bytes(&m);
        assert_eq!(a, b);
        assert!(!a.is_empty());
    }

    #[test]
    fn bundle_hash_renders_sha256_prefix() {
        let h = BundleHash::from_sha256_hex("a".repeat(64));
        assert_eq!(h.as_wire_str(), format!("sha256:{}", "a".repeat(64)));
    }
}
