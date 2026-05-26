# Selected-Hash Read-Only Container Mount Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land the pure substrate for Phase 2e Slice 1.4 — resolve the selected Cluster Skill Bundle's publish path (`<shared_root>/skill-bundles/sha256/<hex64>/`), build the bollard read-only bind mount, and apply it additively to a `HostConfig`. No `lane.rs` mutation, no dispatch wiring — that lands in #120/#122.

**Architecture:** New module `crates/master/src/cluster_skill_bundle_mount.rs`. Pure functions only — no Docker API calls, no filesystem I/O, no `lane.rs` mutation. Reuses `BundleHash` from #116. Strictly additive: ordinary implementation jobs continue to use the byte-unchanged pre-#119 `HostConfig` (no bundle mount), and graph-producing jobs get exactly one read-only bind of the selected hash directory at a stable container path. The "current" pointer (master selection convenience) never appears inside the container — only the resolved selected-hash path does.

**Tech Stack:** Rust 2021, bollard (`Mount`, `MountTypeEnum`, `HostConfig`), the existing `cluster_skill_bundle` module from #116.

---

## File Structure

- Create: `crates/master/src/cluster_skill_bundle_mount.rs` — closed types + constants + pure functions + `#[cfg(test)]` tests.
- Modify: `crates/master/src/lib.rs` — register `pub mod cluster_skill_bundle_mount;` alphabetically (after `cluster_skill_bundle_pin`, before `config`).
- Create: `crates/master/tests/cluster_skill_bundle_mount_contract.rs` — cross-crate integration test.
- Modify: `CONTEXT.md` — new `**Cluster Skill Bundle Mount**` term + Invariants bullet.
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 1 — Selected-Hash Read-Only Mount (Issue #119) Addendum`.
- Modify: `crates/master/tests/docs.rs` — one position-anchored docs guard.

---

## Frozen contract (consumed by #120/#122)

- Publish path layout: `<shared_root>/skill-bundles/sha256/<hex64>/` (the `current` pointer is master-only — never appears in container mounts).
- Container mount path: `/overmind/skill-bundle` (constant `CONTAINER_BUNDLE_MOUNT_PATH`).
- Read-only: `Mount::read_only = Some(true)` — the agent cannot write into the mounted bundle path.
- One mount per graph-producing job. Ordinary jobs get zero bundle mounts.

```rust
pub const CONTAINER_BUNDLE_MOUNT_PATH: &str = "/overmind/skill-bundle";
pub const PUBLISH_PATH_PREFIX: &str = "skill-bundles/sha256";

pub struct BundleMountSpec {
    pub selected_hash: BundleHash,
    pub shared_root: PathBuf,
}

pub fn resolve_publish_path(spec: &BundleMountSpec) -> PathBuf;
pub fn build_bundle_mount(spec: &BundleMountSpec) -> bollard::models::Mount;
pub fn apply_bundle_mount_to_host_config(
    host_config: HostConfig,
    spec: Option<&BundleMountSpec>,
) -> HostConfig;
```

---

## Task 1: Module skeleton + constants + closed BundleMountSpec

**Files:**
- Create: `crates/master/src/cluster_skill_bundle_mount.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Register module**

In `crates/master/src/lib.rs`, add `pub mod cluster_skill_bundle_mount;` alphabetically after `pub mod cluster_skill_bundle_pin;`.

- [ ] **Step 2: Write the failing test for the closed surface**

Create `crates/master/src/cluster_skill_bundle_mount.rs`:

```rust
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
}
```

- [ ] **Step 3: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_mount`
Expected: PASS (3 tests).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/cluster_skill_bundle_mount.rs
git commit -m "Issue 119: cluster_skill_bundle_mount module skeleton + constants + BundleMountSpec"
```

---

## Task 2: resolve_publish_path pure function

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle_mount.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 2: Run, confirm fails (undefined function)**

Run: `cargo test -p overmind --lib cluster_skill_bundle_mount 2>&1 | tail -5`
Expected: FAIL "cannot find function `resolve_publish_path`".

- [ ] **Step 3: Add resolve_publish_path**

Append above `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_mount`
Expected: PASS (6 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle_mount.rs
git commit -m "Issue 119: resolve_publish_path — selected sha256 hex, no current pointer"
```

---

## Task 3: build_bundle_mount pure function (bollard Mount, read-only)

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle_mount.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 2: Run, confirm fails (undefined function)**

Run: `cargo test -p overmind --lib cluster_skill_bundle_mount 2>&1 | tail -5`
Expected: FAIL.

- [ ] **Step 3: Add build_bundle_mount**

Append above `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_mount`
Expected: PASS (8 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle_mount.rs
git commit -m "Issue 119: build_bundle_mount — read-only BIND to /overmind/skill-bundle"
```

---

## Task 4: apply_bundle_mount_to_host_config — additive, None passes through unchanged

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle_mount.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 2: Run, confirm fails (undefined function)**

Run: `cargo test -p overmind --lib cluster_skill_bundle_mount 2>&1 | tail -5`
Expected: FAIL.

- [ ] **Step 3: Add apply_bundle_mount_to_host_config**

Append above `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_mount`
Expected: PASS (12 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle_mount.rs
git commit -m "Issue 119: apply_bundle_mount_to_host_config — None passes through; Some appends single RO bind"
```

---

## Task 5: Integration test — contract stability across crate boundary

**Files:**
- Create: `crates/master/tests/cluster_skill_bundle_mount_contract.rs`

- [ ] **Step 1: Write the integration test**

Create `crates/master/tests/cluster_skill_bundle_mount_contract.rs`:

```rust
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
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test cluster_skill_bundle_mount_contract`
Expected: PASS (4 tests).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/cluster_skill_bundle_mount_contract.rs
git commit -m "Issue 119: integration test — RO mount contract across crate boundary"
```

---

## Task 6: CONTEXT term + Invariant + ADR addendum + docs guard

**Files:**
- Modify: `CONTEXT.md`
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
- Modify: `crates/master/tests/docs.rs`

- [ ] **Step 1: Add CONTEXT.md term**

Open `CONTEXT.md`. Find `**Claim-Time Bundle Pin**:` term. Insert immediately after it (before the next term):

```markdown
**Cluster Skill Bundle Mount**:
The single read-only bind mount that the master attaches to a graph-producing agent container at `/overmind/skill-bundle`, sourced from the immutable selected-hash directory `<shared_root>/skill-bundles/sha256/<hex64>/` derived from the **Claim-Time Bundle Pin**; ordinary implementation jobs leave the `HostConfig` byte-unchanged, the master-only `current` pointer never appears in any container mount, the whole shared skill store is never mounted, and repo-owned overrides + repo/global merges are explicitly out of scope.
_Avoid_: bundle volume mount, current pointer mount, shared skill store mount
```

Append a new Invariants bullet:

```markdown
- The **Cluster Skill Bundle Mount** is the single read-only bind the master applies at `/overmind/skill-bundle` for graph-producing jobs only; the source is always the resolved selected-hash directory (no `current` pointer, no whole-skill-store mount, no repo override), and `apply_bundle_mount_to_host_config(host_config, None)` returns the `HostConfig` byte-unchanged so ordinary implementation jobs continue on the pre-#119 contract.
```

- [ ] **Step 2: Add ADR addendum**

Append to `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`:

```markdown

## Phase 2e Slice 1 — Selected-Hash Read-Only Mount (Issue #119) Addendum

**Disposition:** Issue #119 lands the pure mount substrate (`BundleMountSpec`, `resolve_publish_path`, `build_bundle_mount`, `apply_bundle_mount_to_host_config`, the `CONTAINER_BUNDLE_MOUNT_PATH` / `PUBLISH_PATH_PREFIX` constants). Dispatch / `lane.rs` wiring (calling `apply_bundle_mount_to_host_config` inside `build_host_config` for graph-producing jobs) lands in #120 together with the `invalid_skill_bundle` block.

**Why split here:** keeps the bollard `Mount` shape and the publish-path layout reviewable in isolation, freezes the read-only-bind invariant for #122's smoke, and lets #120 build on a stable `HostConfig` projection without re-litigating mount placement.

**Out of scope for #119:** any `lane.rs` mutation, any Docker API call, any filesystem I/O, any `current` pointer or repo-override behavior, any change to Workpad / Reason Code / Dispatch Verdict / PR Body Evidence.
```

- [ ] **Step 3: Add docs guard**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_cluster_skill_bundle_mount_after_claim_time_bundle_pin() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Claim-Time Bundle Pin**:")
        .expect("Claim-Time Bundle Pin term must exist");
    let new_term = s
        .find("**Cluster Skill Bundle Mount**:")
        .expect("Cluster Skill Bundle Mount term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "/overmind/skill-bundle",
        "skill-bundles/sha256",
        "read-only",
        "current",
        "ordinary implementation jobs",
        "HostConfig",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}
```

- [ ] **Step 4: Run all gates**

Run: `cargo test -p overmind 2>&1 | tail -10`
Expected: full workspace passes; new tests = 12 unit + 4 integration + 1 docs guard = 17 new tests.

Run: `cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -10`
Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add CONTEXT.md \
        docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md \
        crates/master/tests/docs.rs
git commit -m "Issue 119: CONTEXT term + Invariant + ADR addendum + docs guard"
```

---

## Self-Review

**Spec coverage check (against #119 AC):**

- AC1 "Resolves bundle publish paths as `skill-bundles/sha256/<hex64>/` and treats any `current` pointer as master-only" → Task 2 (`resolve_publish_path` + `resolve_publish_path_never_contains_current_pointer` test).
- AC2 "Mounts only the selected hash directory into graph-producing agent containers at a stable container path" → Task 3 (`build_bundle_mount` targets `/overmind/skill-bundle`).
- AC3 "Mounts the bundle read-only and prevents agent writes" → Task 3 (`read_only: Some(true)` + asserted in tests).
- AC4 "Does not mount repo-owned overrides, repo/global merges, or the whole shared skill store" → Task 4 (`apply_bundle_mount_some_does_not_mount_shared_root` test asserts source path never ends with `/skill-bundles` and never contains `repo-skills` / `overrides` / `current`).
- AC5 "Leaves ordinary implementation container behavior unchanged when no output family requires a bundle" → Task 4 (`apply_bundle_mount_none_leaves_host_config_byte_unchanged`).
- AC6 "Covers selected-hash mount wiring, read-only behavior, no-current-in-container, and ordinary-job no-bundle cases" → 12 unit + 4 integration tests.

**Placeholder scan:** no `TODO`, no "TBD", all code blocks concrete.

**Type consistency:** `BundleMountSpec { selected_hash, shared_root }`, `CONTAINER_BUNDLE_MOUNT_PATH`, `PUBLISH_PATH_PREFIX`, `resolve_publish_path`, `build_bundle_mount`, `apply_bundle_mount_to_host_config` — all consistent.

**Risk notes for the implementer:**
- `BundleHash::hex()` returns the 64-char hex *without* the `sha256:` prefix — verify by reading the #116 module before writing `resolve_publish_path` to confirm. If `hex()` is missing, use `as_wire_str().strip_prefix("sha256:").unwrap()` (it's guaranteed to be present per #116's invariant).
- `bollard::models::Mount` is the type used elsewhere in the codebase (`registry.rs:45`). Do NOT use `bollard::models::HostConfigMount` or any alternate; match the existing import path exactly.
- The "no docker socket / current" assertions in Task 4 are deliberate. If a future slice ever does need to mount the master's `current` pointer, this test must change in tandem — flag rather than silently relax.
