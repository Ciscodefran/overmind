//! Phase 2e Slice 1 (#119) Selected-Hash Read-Only Container Mount.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — Selected-Hash Read-Only Mount addendum.
//!
//! Pure substrate: resolves the master-published bundle path
//! (`<shared_root>/skill-bundles/sha256/<hex64>/`), builds the bollard
//! read-only `Mount`, and additively applies it to a `HostConfig`. No
//! `lane.rs` mutation, no Docker calls, no filesystem I/O. Wiring lands
//! in #120/#122.

use crate::cluster_skill_bundle::BundleHash;
use bollard::models::{HostConfig, Mount, MountTypeEnum};
use std::path::PathBuf;

/// Stable container path the agent always sees for the pinned bundle.
/// The selected hash directory is mounted here read-only; ordinary
/// implementation jobs leave this path absent.
pub const CONTAINER_BUNDLE_MOUNT_PATH: &str = "/overmind/skill-bundle";

/// Publish-path prefix under the master's shared root. The mount source
/// is always `<shared_root>/skill-bundles/sha256/<hex64>/`. The `current`
/// pointer is master-only selection convenience and MUST NOT appear in
/// any container mount.
pub const PUBLISH_PATH_PREFIX: &str = "skill-bundles/sha256";

/// Closed inputs the master supplies after the #117 preflight + #116
/// validation + #118 claim-time pin succeed. `shared_root` is the
/// master-owned shared volume (typically the NFS root mounted into both
/// the master and the agent container hosts); `selected_hash` is the
/// claim-time pinned bundle hash from `BundlePinRecord::bundle_hash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleMountSpec {
    pub selected_hash: BundleHash,
    pub shared_root: PathBuf,
}

/// Resolve the selected bundle's publish path under the shared root.
///
/// Layout: `<shared_root>/skill-bundles/sha256/<hex64>/`. The `current`
/// pointer is intentionally not consulted — operators may use it for
/// master-side selection, but the resolved container mount source is
/// always the immutable selected-hash directory.
pub fn resolve_publish_path(spec: &BundleMountSpec) -> PathBuf {
    spec.shared_root
        .join(PUBLISH_PATH_PREFIX)
        .join(spec.selected_hash.hex())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> BundleMountSpec {
        BundleMountSpec {
            selected_hash: BundleHash::from_sha256_hex("a".repeat(64)),
            shared_root: PathBuf::from("/srv/overmind/shared"),
        }
    }

    #[test]
    fn container_mount_path_is_stable() {
        assert_eq!(CONTAINER_BUNDLE_MOUNT_PATH, "/overmind/skill-bundle");
    }

    #[test]
    fn publish_path_prefix_is_sha256_layout() {
        assert_eq!(PUBLISH_PATH_PREFIX, "skill-bundles/sha256");
    }

    #[test]
    fn bundle_mount_spec_round_trips_via_clone_eq() {
        let s = sample_spec();
        let cloned = s.clone();
        assert_eq!(cloned, s);
    }

    #[test]
    fn resolve_publish_path_uses_sha256_hex_subdir() {
        let s = sample_spec();
        let p = resolve_publish_path(&s);
        assert_eq!(p, PathBuf::from("/srv/overmind/shared/skill-bundles/sha256/").join("a".repeat(64)));
    }

    #[test]
    fn resolve_publish_path_keeps_full_64_char_hex() {
        let s = BundleMountSpec {
            selected_hash: BundleHash::from_sha256_hex("c".repeat(64)),
            shared_root: PathBuf::from("/var/skills"),
        };
        let p = resolve_publish_path(&s);
        let leaf = p.file_name().expect("leaf").to_string_lossy().to_string();
        assert_eq!(leaf.len(), 64);
        assert!(leaf.chars().all(|c| c == 'c'));
    }

    #[test]
    fn resolve_publish_path_never_contains_current_pointer() {
        let s = sample_spec();
        let p = resolve_publish_path(&s);
        let as_str = p.to_string_lossy().to_string();
        assert!(
            !as_str.contains("current"),
            "publish path must not contain the master-only `current` pointer; got {as_str:?}"
        );
    }
}
