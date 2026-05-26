//! Integration test: the read-only mount contract is stable across the
//! crate boundary. Mirrors Phase 2d fake-seam discipline.

use bollard::models::{HostConfig, Mount, MountTypeEnum};
use overmind::cluster_skill_bundle::BundleHash;
use overmind::cluster_skill_bundle_mount::{
    apply_bundle_mount_to_host_config, build_bundle_mount, resolve_publish_path,
    BundleMountSpec, CONTAINER_BUNDLE_MOUNT_PATH, PUBLISH_PATH_PREFIX,
};
use std::path::PathBuf;

fn spec(hash_seed: char) -> BundleMountSpec {
    BundleMountSpec {
        selected_hash: BundleHash::from_sha256_hex(hash_seed.to_string().repeat(64)),
        shared_root: PathBuf::from("/srv/overmind/shared"),
    }
}

#[test]
fn integration_publish_path_layout_is_sha256_keyed() {
    let p = resolve_publish_path(&spec('a'));
    let s = p.to_string_lossy().to_string();
    assert!(s.contains(PUBLISH_PATH_PREFIX));
    assert!(s.ends_with(&"a".repeat(64)));
}

#[test]
fn integration_build_mount_is_read_only_bind_at_stable_path() {
    let m: Mount = build_bundle_mount(&spec('b'));
    assert_eq!(m.target.as_deref(), Some(CONTAINER_BUNDLE_MOUNT_PATH));
    assert_eq!(m.typ, Some(MountTypeEnum::BIND));
    assert_eq!(m.read_only, Some(true));
}

#[test]
fn integration_ordinary_job_host_config_is_unchanged() {
    let original = HostConfig {
        auto_remove: Some(true),
        cpu_quota: Some(200_000),
        ..Default::default()
    };
    let after = apply_bundle_mount_to_host_config(original.clone(), None);
    assert_eq!(after, original);
}

#[test]
fn integration_graph_producing_job_appends_single_ro_mount() {
    let after = apply_bundle_mount_to_host_config(HostConfig::default(), Some(&spec('c')));
    let mounts = after.mounts.expect("mounts present");
    assert_eq!(mounts.len(), 1);
    let only = &mounts[0];
    assert_eq!(only.target.as_deref(), Some(CONTAINER_BUNDLE_MOUNT_PATH));
    assert_eq!(only.read_only, Some(true));
    assert!(only
        .source
        .as_deref()
        .expect("source")
        .ends_with(&"c".repeat(64)));
}
