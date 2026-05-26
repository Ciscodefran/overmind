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

/// Compute the deterministic Cluster Skill Bundle hash from canonical
/// manifest bytes plus a snapshot of referenced regular files.
///
/// Pre-image layout (sorted by relative path, byte-wise comparison):
///
/// ```text
///   manifest_canonical_bytes
///   "\0FILE\0"
///   <rel_path_1_utf8> "\0" <bytes_1>
///   "\0FILE\0"
///   <rel_path_2_utf8> "\0" <bytes_2>
///   ...
/// ```
///
/// Mtimes, absolute paths, owner/group, and the bundle root location are
/// never fed into the hasher — only canonical manifest bytes, relative
/// paths, and file contents.
pub fn compute_bundle_hash_pure(
    manifest_bytes: &[u8],
    files: &[ReferencedFile],
) -> BundleHash {
    use sha2::{Digest as _, Sha256};
    let mut sorted: Vec<&ReferencedFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.relative_path.as_bytes().cmp(b.relative_path.as_bytes()));
    let mut hasher = Sha256::new();
    hasher.update(manifest_bytes);
    for f in sorted {
        hasher.update(b"\0FILE\0");
        hasher.update(f.relative_path.as_bytes());
        hasher.update(b"\0");
        hasher.update(&f.bytes);
    }
    let digest = hasher.finalize();
    BundleHash::from_sha256_hex(hex_lower(&digest))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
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

    fn sample_files() -> Vec<ReferencedFile> {
        vec![
            ReferencedFile {
                relative_path: "skills/to-issues/SKILL.md".into(),
                bytes: b"# to-issues\n".to_vec(),
            },
            ReferencedFile {
                relative_path: "skills/to-issues/references/example.md".into(),
                bytes: b"example".to_vec(),
            },
        ]
    }

    #[test]
    fn compute_bundle_hash_is_deterministic_across_calls() {
        let m = sample_manifest();
        let f = sample_files();
        let h1 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &f);
        let h2 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &f);
        assert_eq!(h1, h2);
        assert!(h1.as_wire_str().starts_with("sha256:"));
        assert_eq!(h1.hex().len(), 64);
    }

    #[test]
    fn compute_bundle_hash_is_insensitive_to_input_file_order() {
        let m = sample_manifest();
        let mut f1 = sample_files();
        let mut f2 = sample_files();
        f2.reverse();
        let h1 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &f1);
        let h2 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &f2);
        assert_eq!(h1, h2);
        f1.push(ReferencedFile {
            relative_path: "skills/to-issues/extra.md".into(),
            bytes: b"x".to_vec(),
        });
        let h3 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &f1);
        assert_ne!(h1, h3);
    }

    #[test]
    fn compute_bundle_hash_diverges_when_a_file_byte_changes() {
        let m = sample_manifest();
        let mut f = sample_files();
        let h1 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &f);
        f[0].bytes.push(b'!');
        let h2 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &f);
        assert_ne!(h1, h2);
    }

    #[test]
    fn compute_bundle_hash_diverges_when_manifest_field_changes() {
        let m1 = sample_manifest();
        let mut m2 = sample_manifest();
        m2.version = "0.2.0".into();
        let f = sample_files();
        let h1 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m1), &f);
        let h2 = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m2), &f);
        assert_ne!(h1, h2);
    }
}
