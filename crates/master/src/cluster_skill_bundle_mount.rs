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

/// Build the read-only bind mount the agent container will receive.
/// Source = `resolve_publish_path(spec)`, target = `CONTAINER_BUNDLE_MOUNT_PATH`,
/// type = BIND, read_only = true. The agent CANNOT write into this path.
pub fn build_bundle_mount(spec: &BundleMountSpec) -> Mount {
    let source = resolve_publish_path(spec)
        .to_string_lossy()
        .into_owned();
    Mount {
        target: Some(CONTAINER_BUNDLE_MOUNT_PATH.to_string()),
        source: Some(source),
        typ: Some(MountTypeEnum::BIND),
        read_only: Some(true),
        ..Default::default()
    }
}

/// Additively apply the bundle mount to a `HostConfig`.
///
/// `None` (ordinary implementation job) returns the `host_config` argument
/// byte-unchanged — preserving the pre-#119 contract (#99/#119 D-rule
/// "ordinary jobs unaffected").
///
/// `Some(spec)` appends exactly one read-only bind mount of the selected
/// hash directory at `CONTAINER_BUNDLE_MOUNT_PATH`. Existing mounts on
/// the `HostConfig` (e.g. tmpfs from #99, or any future mount) are
/// preserved untouched; the bundle mount is appended at the end of the
/// `mounts` vector for deterministic ordering.
pub fn apply_bundle_mount_to_host_config(
    mut host_config: HostConfig,
    spec: Option<&BundleMountSpec>,
) -> HostConfig {
    let Some(spec) = spec else {
        return host_config;
    };
    let mount = build_bundle_mount(spec);
    match host_config.mounts.as_mut() {
        Some(existing) => existing.push(mount),
        None => host_config.mounts = Some(vec![mount]),
    }
    host_config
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

    #[test]
    fn build_bundle_mount_is_read_only_bind_to_stable_container_path() {
        let s = sample_spec();
        let m = build_bundle_mount(&s);
        assert_eq!(m.typ, Some(MountTypeEnum::BIND));
        assert_eq!(m.target.as_deref(), Some("/overmind/skill-bundle"));
        assert_eq!(m.read_only, Some(true));
        let src = m.source.expect("source");
        assert!(src.starts_with("/srv/overmind/shared/skill-bundles/sha256/"));
        assert!(src.ends_with(&"a".repeat(64)));
    }

    #[test]
    fn build_bundle_mount_source_uses_full_hex() {
        let s = BundleMountSpec {
            selected_hash: BundleHash::from_sha256_hex("d".repeat(64)),
            shared_root: PathBuf::from("/mnt/share"),
        };
        let m = build_bundle_mount(&s);
        let src = m.source.expect("source");
        assert_eq!(src, format!("/mnt/share/skill-bundles/sha256/{}", "d".repeat(64)));
    }

    #[test]
    fn apply_bundle_mount_none_leaves_host_config_byte_unchanged() {
        let original = HostConfig {
            auto_remove: Some(true),
            ..Default::default()
        };
        let after = apply_bundle_mount_to_host_config(original.clone(), None);
        assert_eq!(after, original, "ordinary jobs must receive a byte-identical HostConfig");
    }

    #[test]
    fn apply_bundle_mount_some_appends_exactly_one_mount() {
        let s = sample_spec();
        let original = HostConfig::default();
        let after = apply_bundle_mount_to_host_config(original, Some(&s));
        let mounts = after.mounts.expect("mounts set");
        assert_eq!(mounts.len(), 1);
        let only = &mounts[0];
        assert_eq!(only.target.as_deref(), Some("/overmind/skill-bundle"));
        assert_eq!(only.read_only, Some(true));
    }

    #[test]
    fn apply_bundle_mount_preserves_existing_mounts() {
        let preexisting = Mount {
            target: Some("/var/run/docker.sock".into()),
            source: Some("/var/run/docker.sock".into()),
            typ: Some(MountTypeEnum::BIND),
            read_only: Some(false),
            ..Default::default()
        };
        let original = HostConfig {
            mounts: Some(vec![preexisting.clone()]),
            ..Default::default()
        };
        let s = sample_spec();
        let after = apply_bundle_mount_to_host_config(original, Some(&s));
        let mounts = after.mounts.expect("mounts set");
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0], preexisting);
        assert_eq!(mounts[1].target.as_deref(), Some("/overmind/skill-bundle"));
    }

    #[test]
    fn apply_bundle_mount_some_does_not_mount_shared_root() {
        let s = sample_spec();
        let after = apply_bundle_mount_to_host_config(HostConfig::default(), Some(&s));
        let mounts = after.mounts.expect("mounts set");
        for m in &mounts {
            let src = m.source.as_deref().unwrap_or("");
            assert!(
                !src.ends_with("/skill-bundles") && !src.ends_with("/skill-bundles/"),
                "agent must never see the whole shared skill store; mount source: {src:?}"
            );
            assert!(
                !src.contains("/repo-skills/") && !src.contains("/overrides/"),
                "agent must never see repo-owned overrides or repo/global merges; mount source: {src:?}"
            );
            assert!(
                !src.ends_with("/current") && !src.contains("/current/"),
                "agent must never see the master-only `current` pointer; mount source: {src:?}"
            );
        }
    }
}
