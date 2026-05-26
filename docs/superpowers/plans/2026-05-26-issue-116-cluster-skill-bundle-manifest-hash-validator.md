# Cluster Skill Bundle Manifest + Hash Validator Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land the pure Cluster Skill Bundle core for Phase 2e Slice 1 — manifest closed shape, canonical bytes, deterministic SHA-256 bundle hash, symlink + path-escape rejection, and typed validation failures — with zero dispatch or container coupling.

**Architecture:** New self-contained module `crates/master/src/cluster_skill_bundle.rs` (analogue of `lane_resource_isolation.rs` / `disk_build_cache_cleanup.rs`). Closed enums for `SkillContractVersion` / `OutputFamily` / `CompatibleRunner`. Pure `compute_canonical_manifest_bytes` (deterministic serde_json with stable struct field order) and `compute_bundle_hash_pure(manifest_bytes, &[ReferencedFile])` (sorted by relative path → SHA-256). A `BundleFilesystem` trait seam keeps the I/O wrapper (`read_bundle_files`, `validate_and_hash_bundle`) testable via a public `FakeBundleFilesystem`. Hash mismatch, missing field, missing entrypoint, unsupported output family, incompatible runner, symlink, and path-escape produce typed `BundleValidationFailure` variants. Strictly additive — no changes to existing modules, dispatcher, or PR Body / Workpad / Stage Output schemas. Phase 2e wiring lives in #117..#122.

**Tech Stack:** Rust 2021, serde + serde_json (canonical manifest bytes), sha2 (SHA-256), std::path (relative path checks).

---

## File Structure

- Create: `crates/master/src/cluster_skill_bundle.rs` — closed types + pure functions + `BundleFilesystem` trait + `FakeBundleFilesystem` + `#[cfg(test)]` unit tests.
- Modify: `crates/master/src/lib.rs:1-50` — add `pub mod cluster_skill_bundle;`.
- Create: `crates/master/tests/cluster_skill_bundle_hash_determinism.rs` — integration test asserting hash stability across two reads of an identical fake bundle and divergence when any byte changes.
- Modify: `CONTEXT.md` — add `**Cluster Skill Bundle Manifest**` term (Term Dictionary section) and a single-sentence Invariants bullet. Restore from stash if available; otherwise write fresh.
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 1 — Cluster Skill Bundle (Issue #116) Addendum` noting this issue lands the pure core only.
- Modify: `tests/docs_guards.rs` (or whichever existing docs-guard file references CONTEXT.md terms — verify with `grep -ln 'Cluster Skill Bundle' tests/ crates/master/tests/`) — add one guard ensuring the new term + Invariant exist.

---

## Task 1: Module skeleton + manifest closed shape

**Files:**
- Create: `crates/master/src/cluster_skill_bundle.rs`
- Modify: `crates/master/src/lib.rs:1-50`
- Test: inline `#[cfg(test)]` in `crates/master/src/cluster_skill_bundle.rs`

- [ ] **Step 1: Add module declaration**

In `crates/master/src/lib.rs`, insert `pub mod cluster_skill_bundle;` alphabetically between `claim` and `config`.

- [ ] **Step 2: Write the failing test for manifest serde round-trip**

Create `crates/master/src/cluster_skill_bundle.rs`:

```rust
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
}
```

- [ ] **Step 3: Run the test, confirm it passes**

Run: `cargo test -p overmind --lib cluster_skill_bundle::tests::manifest_round_trips_via_serde_json`
Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/cluster_skill_bundle.rs
git commit -m "Issue 116: cluster_skill_bundle module skeleton + closed manifest shape"
```

---

## Task 2: BundleHash newtype + ReferencedFile + canonical manifest bytes

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle.rs`

- [ ] **Step 1: Write failing test for canonical bytes determinism**

Append to `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 2: Run, confirm fails (undefined symbols)**

Run: `cargo test -p overmind --lib cluster_skill_bundle::tests::canonical_manifest_bytes_are_deterministic 2>&1 | tail -5`
Expected: FAIL "cannot find function `compute_canonical_manifest_bytes`".

- [ ] **Step 3: Add BundleHash + ReferencedFile + canonical bytes function**

Append to the module (above `#[cfg(test)] mod tests`):

```rust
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
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle`
Expected: PASS (3 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle.rs
git commit -m "Issue 116: BundleHash + ReferencedFile + canonical manifest bytes"
```

---

## Task 3: Pure compute_bundle_hash + determinism + byte-change divergence tests

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle.rs`

- [ ] **Step 1: Write failing test for compute_bundle_hash_pure determinism + divergence**

Append to `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 2: Run, confirm fails (undefined symbol)**

Run: `cargo test -p overmind --lib cluster_skill_bundle::tests::compute_bundle_hash_is_deterministic_across_calls 2>&1 | tail -5`
Expected: FAIL "cannot find function `compute_bundle_hash_pure`".

- [ ] **Step 3: Implement compute_bundle_hash_pure**

Append above `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle`
Expected: PASS (7 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle.rs
git commit -m "Issue 116: pure compute_bundle_hash_pure (sorted by relpath, SHA-256)"
```

---

## Task 4: BundleValidationFailure + validate_manifest pure function

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle.rs`

- [ ] **Step 1: Write failing tests for typed validation failures**

Append to `#[cfg(test)] mod tests`:

```rust
fn validation_request_for_graph_work() -> BundleValidationRequest {
    BundleValidationRequest {
        required_entrypoint: "to-issues".into(),
        required_output_family: OutputFamily::IssueDependencyGraphV1,
        required_runner: CompatibleRunner::LaneUbuntu2404,
        expected_hash: None,
    }
}

#[test]
fn validate_manifest_accepts_well_formed_graph_bundle() {
    let m = sample_manifest();
    let req = validation_request_for_graph_work();
    assert!(validate_manifest(&m, &req).is_ok());
}

#[test]
fn validate_manifest_rejects_missing_entrypoint() {
    let mut m = sample_manifest();
    m.entrypoints.clear();
    let err = validate_manifest(&m, &validation_request_for_graph_work()).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::MissingEntrypoint(ref name) if name == "to-issues"));
}

#[test]
fn validate_manifest_rejects_unsupported_output_family() {
    let mut m = sample_manifest();
    m.required_output_families.clear();
    let err = validate_manifest(&m, &validation_request_for_graph_work()).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::UnsupportedOutputFamily(_)));
}

#[test]
fn validate_manifest_rejects_incompatible_runner() {
    let mut m = sample_manifest();
    m.compatible_runners.clear();
    let err = validate_manifest(&m, &validation_request_for_graph_work()).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::IncompatibleRunner(_)));
}

#[test]
fn validate_manifest_rejects_empty_bundle_name() {
    let mut m = sample_manifest();
    m.bundle_name.clear();
    let err = validate_manifest(&m, &validation_request_for_graph_work()).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::MissingField(ref f) if f == "bundle_name"));
}

#[test]
fn validate_manifest_rejects_empty_version() {
    let mut m = sample_manifest();
    m.version.clear();
    let err = validate_manifest(&m, &validation_request_for_graph_work()).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::MissingField(ref f) if f == "version"));
}

#[test]
fn validate_manifest_rejects_hash_mismatch() {
    let m = sample_manifest();
    let mut req = validation_request_for_graph_work();
    req.expected_hash = Some(BundleHash::from_sha256_hex("0".repeat(64)));
    let actual = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &sample_files());
    let err = validate_manifest_and_hash(&m, &actual, &req).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::HashMismatch { .. }));
}

#[test]
fn validate_manifest_accepts_hash_match() {
    let m = sample_manifest();
    let f = sample_files();
    let actual = compute_bundle_hash_pure(&compute_canonical_manifest_bytes(&m), &f);
    let mut req = validation_request_for_graph_work();
    req.expected_hash = Some(actual.clone());
    assert!(validate_manifest_and_hash(&m, &actual, &req).is_ok());
}
```

- [ ] **Step 2: Run, confirm fails (undefined symbols)**

Run: `cargo test -p overmind --lib cluster_skill_bundle 2>&1 | tail -5`
Expected: FAIL "cannot find type `BundleValidationFailure`".

- [ ] **Step 3: Add typed failure enum + validation functions**

Append above `#[cfg(test)] mod tests`:

```rust
/// Caller-provided contract the master enforces against a manifest before
/// dispatching graph-producing work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleValidationRequest {
    pub required_entrypoint: String,
    pub required_output_family: OutputFamily,
    pub required_runner: CompatibleRunner,
    /// If present, the recomputed bundle hash must equal this value.
    pub expected_hash: Option<BundleHash>,
}

/// Typed validation failure reasons surfaced to the master. The operator
/// string is built by `display()` for log/Workpad rendering in later slices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleValidationFailure {
    ManifestParse(String),
    MissingField(String),
    MissingEntrypoint(String),
    UnsupportedOutputFamily(String),
    IncompatibleRunner(String),
    HashMismatch { expected: BundleHash, actual: BundleHash },
    ContainsSymlink(String),
    PathEscape(String),
}

impl BundleValidationFailure {
    pub fn display(&self) -> String {
        match self {
            Self::ManifestParse(msg) => format!("manifest parse error: {msg}"),
            Self::MissingField(field) => format!("missing required field: {field}"),
            Self::MissingEntrypoint(name) => format!("missing required entrypoint: {name}"),
            Self::UnsupportedOutputFamily(name) => {
                format!("manifest does not declare required output family: {name}")
            }
            Self::IncompatibleRunner(name) => {
                format!("manifest is not compatible with required runner: {name}")
            }
            Self::HashMismatch { expected, actual } => format!(
                "bundle hash mismatch: expected {} actual {}",
                expected.as_wire_str(),
                actual.as_wire_str()
            ),
            Self::ContainsSymlink(path) => format!("bundle contains symlink: {path}"),
            Self::PathEscape(path) => format!("bundle entry escapes root: {path}"),
        }
    }
}

/// Pure validation of the manifest contents against the caller's contract.
/// Hash equality is checked separately by `validate_manifest_and_hash` so
/// the bundle-files snapshot does not need to be re-read here.
pub fn validate_manifest(
    manifest: &ClusterSkillBundleManifest,
    req: &BundleValidationRequest,
) -> Result<(), BundleValidationFailure> {
    if manifest.bundle_name.is_empty() {
        return Err(BundleValidationFailure::MissingField("bundle_name".into()));
    }
    if manifest.version.is_empty() {
        return Err(BundleValidationFailure::MissingField("version".into()));
    }
    if manifest.entrypoints.is_empty() {
        return Err(BundleValidationFailure::MissingField("entrypoints".into()));
    }
    if !manifest
        .entrypoints
        .iter()
        .any(|e| e.name == req.required_entrypoint)
    {
        return Err(BundleValidationFailure::MissingEntrypoint(
            req.required_entrypoint.clone(),
        ));
    }
    if !manifest
        .required_output_families
        .iter()
        .any(|f| *f == req.required_output_family)
    {
        return Err(BundleValidationFailure::UnsupportedOutputFamily(format!(
            "{:?}",
            req.required_output_family
        )));
    }
    if !manifest
        .compatible_runners
        .iter()
        .any(|r| *r == req.required_runner)
    {
        return Err(BundleValidationFailure::IncompatibleRunner(format!(
            "{:?}",
            req.required_runner
        )));
    }
    Ok(())
}

/// Validate the manifest and (if `expected_hash` is set) compare it to the
/// recomputed bundle hash. Used by I/O wrapper in Task 6.
pub fn validate_manifest_and_hash(
    manifest: &ClusterSkillBundleManifest,
    actual_hash: &BundleHash,
    req: &BundleValidationRequest,
) -> Result<(), BundleValidationFailure> {
    validate_manifest(manifest, req)?;
    if let Some(expected) = &req.expected_hash {
        if expected != actual_hash {
            return Err(BundleValidationFailure::HashMismatch {
                expected: expected.clone(),
                actual: actual_hash.clone(),
            });
        }
    }
    Ok(())
}
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle`
Expected: PASS (15 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle.rs
git commit -m "Issue 116: BundleValidationFailure + validate_manifest + hash check"
```

---

## Task 5: BundleFilesystem trait + FakeBundleFilesystem + symlink/path-escape rejection

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle.rs`

- [ ] **Step 1: Write failing tests for the trait + symlink + path-escape**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn fake_fs_round_trips_a_valid_bundle() {
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&sample_manifest())
        .with_file("skills/to-issues/SKILL.md", b"# to-issues\n")
        .with_file("skills/to-issues/references/example.md", b"example");
    let files = read_bundle_files(&fs).expect("read");
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|f| f.relative_path == "skills/to-issues/SKILL.md"));
}

#[test]
fn read_bundle_files_rejects_symlink() {
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&sample_manifest())
        .with_file("skills/to-issues/SKILL.md", b"# to-issues\n")
        .with_symlink("skills/to-issues/evil.md");
    let err = read_bundle_files(&fs).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::ContainsSymlink(ref p) if p.ends_with("evil.md")));
}

#[test]
fn read_bundle_files_rejects_path_escape() {
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&sample_manifest())
        .with_file("../escape.md", b"x");
    let err = read_bundle_files(&fs).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::PathEscape(ref p) if p.contains("..")));
}

#[test]
fn read_bundle_files_rejects_absolute_path() {
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&sample_manifest())
        .with_file("/etc/passwd", b"x");
    let err = read_bundle_files(&fs).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::PathEscape(ref p) if p.starts_with('/')));
}

#[test]
fn read_bundle_files_excludes_cache_entries() {
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&sample_manifest())
        .with_file("skills/to-issues/SKILL.md", b"# to-issues\n")
        .with_file(".cache/foo", b"junk")
        .with_file("skills/to-issues/__pycache__/x.pyc", b"junk");
    let files = read_bundle_files(&fs).expect("read");
    assert!(files.iter().all(|f| !f.relative_path.contains(".cache/")));
    assert!(files.iter().all(|f| !f.relative_path.contains("__pycache__")));
}
```

- [ ] **Step 2: Run, confirm fails (undefined symbols)**

Run: `cargo test -p overmind --lib cluster_skill_bundle 2>&1 | tail -5`
Expected: FAIL "cannot find type `FakeBundleFilesystem`".

- [ ] **Step 3: Add trait + fake + read_bundle_files**

Append above `#[cfg(test)] mod tests`:

```rust
/// Filesystem seam for reading a Cluster Skill Bundle. Implementations are
/// expected to enumerate **regular** file entries only; symlinks must be
/// surfaced via [`BundleFileKind::Symlink`] so `read_bundle_files` can
/// reject them with a typed error.
pub trait BundleFilesystem {
    fn list_entries(&self) -> Result<Vec<BundleEntry>, BundleValidationFailure>;
    fn read_file(&self, relative_path: &str) -> Result<Vec<u8>, BundleValidationFailure>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleEntry {
    pub relative_path: String,
    pub kind: BundleFileKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleFileKind {
    Regular,
    Symlink,
}

/// Read all referenced files from a bundle filesystem, rejecting symlinks,
/// absolute paths, parent-escape components, and known cache entries.
pub fn read_bundle_files(
    fs: &dyn BundleFilesystem,
) -> Result<Vec<ReferencedFile>, BundleValidationFailure> {
    let mut out = Vec::new();
    for entry in fs.list_entries()? {
        if is_excluded_cache_path(&entry.relative_path) {
            continue;
        }
        if entry.relative_path.starts_with('/') {
            return Err(BundleValidationFailure::PathEscape(entry.relative_path));
        }
        if entry
            .relative_path
            .split('/')
            .any(|c| c == ".." || c.is_empty())
        {
            return Err(BundleValidationFailure::PathEscape(entry.relative_path));
        }
        match entry.kind {
            BundleFileKind::Symlink => {
                return Err(BundleValidationFailure::ContainsSymlink(entry.relative_path));
            }
            BundleFileKind::Regular => {
                let bytes = fs.read_file(&entry.relative_path)?;
                out.push(ReferencedFile {
                    relative_path: entry.relative_path,
                    bytes,
                });
            }
        }
    }
    Ok(out)
}

fn is_excluded_cache_path(path: &str) -> bool {
    path.split('/').any(|c| {
        c == "__pycache__" || c == ".cache" || c == "target" || c == ".git"
    })
}

/// In-memory `BundleFilesystem` used by unit and integration tests.
/// Publicly exposed (not `#[cfg(test)]`) so external integration tests can
/// reuse it — matches the Phase 2d fake-seam discipline.
#[derive(Debug, Default, Clone)]
pub struct FakeBundleFilesystem {
    manifest_bytes: Vec<u8>,
    entries: Vec<BundleEntry>,
    contents: std::collections::HashMap<String, Vec<u8>>,
}

impl FakeBundleFilesystem {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_manifest(mut self, manifest: &ClusterSkillBundleManifest) -> Self {
        self.manifest_bytes = compute_canonical_manifest_bytes(manifest);
        self.entries.push(BundleEntry {
            relative_path: "manifest.json".into(),
            kind: BundleFileKind::Regular,
        });
        self.contents
            .insert("manifest.json".into(), self.manifest_bytes.clone());
        self
    }

    pub fn with_file(mut self, path: &str, bytes: &[u8]) -> Self {
        self.entries.push(BundleEntry {
            relative_path: path.into(),
            kind: BundleFileKind::Regular,
        });
        self.contents.insert(path.into(), bytes.to_vec());
        self
    }

    pub fn with_symlink(mut self, path: &str) -> Self {
        self.entries.push(BundleEntry {
            relative_path: path.into(),
            kind: BundleFileKind::Symlink,
        });
        self
    }

    pub fn manifest_bytes(&self) -> &[u8] {
        &self.manifest_bytes
    }
}

impl BundleFilesystem for FakeBundleFilesystem {
    fn list_entries(&self) -> Result<Vec<BundleEntry>, BundleValidationFailure> {
        Ok(self.entries.clone())
    }
    fn read_file(&self, relative_path: &str) -> Result<Vec<u8>, BundleValidationFailure> {
        self.contents
            .get(relative_path)
            .cloned()
            .ok_or_else(|| BundleValidationFailure::ManifestParse(format!("missing file: {relative_path}")))
    }
}
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle`
Expected: PASS (20 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle.rs
git commit -m "Issue 116: BundleFilesystem trait + FakeBundleFilesystem + symlink/path-escape/cache rejection"
```

---

## Task 6: validate_bundle high-level wrapper + integration test + CONTEXT.md + docs guard + ADR addendum

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle.rs`
- Create: `crates/master/tests/cluster_skill_bundle_hash_determinism.rs`
- Modify: `CONTEXT.md` (Term Dictionary + Invariants)
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` (Phase 2e Slice 1 addendum)
- Modify: `tests/docs_guards.rs` (or equivalent — see Step 1)

- [ ] **Step 1: Inspect existing docs-guard pattern**

Run: `grep -ln "Cluster Skill Bundle\|Phase 2d Ubuntu" crates/master/tests/*.rs tests/*.rs 2>/dev/null | head`
Expected output: list of files asserting CONTEXT.md terms. Pick the one already used by Phase 2d slices (e.g. `crates/master/tests/phase_2d_hardening_acceptance.rs` or a dedicated docs-guard module) and follow its grep-based style.

- [ ] **Step 2: Write failing high-level wrapper test**

Append to `#[cfg(test)] mod tests` in `crates/master/src/cluster_skill_bundle.rs`:

```rust
#[test]
fn validate_bundle_succeeds_on_well_formed_graph_bundle() {
    let m = sample_manifest();
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&m)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues\n");
    let validated = validate_bundle(&fs, &m, &validation_request_for_graph_work())
        .expect("validate");
    assert_eq!(validated.manifest, m);
    assert!(validated.hash.as_wire_str().starts_with("sha256:"));
}

#[test]
fn validate_bundle_fails_on_symlink() {
    let m = sample_manifest();
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&m)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues\n")
        .with_symlink("skills/to-issues/evil.md");
    let err = validate_bundle(&fs, &m, &validation_request_for_graph_work()).unwrap_err();
    assert!(matches!(err, BundleValidationFailure::ContainsSymlink(_)));
}
```

- [ ] **Step 3: Run, confirm fails (undefined symbol)**

Run: `cargo test -p overmind --lib cluster_skill_bundle 2>&1 | tail -5`
Expected: FAIL "cannot find function `validate_bundle`".

- [ ] **Step 4: Add validate_bundle + ValidatedBundle**

Append above `#[cfg(test)] mod tests`:

```rust
/// Result of a successful end-to-end bundle validation. Used by #117/#118
/// to pin the claim-time bundle hash into durable job state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBundle {
    pub manifest: ClusterSkillBundleManifest,
    pub hash: BundleHash,
}

/// End-to-end validation: read referenced files, recompute the bundle hash,
/// validate manifest contents + (optionally) hash equality. The manifest
/// itself is provided separately so the caller can decide whether it came
/// from `manifest.json` inside the bundle or from a trusted publish-time
/// record; this slice does not couple to either choice.
pub fn validate_bundle(
    fs: &dyn BundleFilesystem,
    manifest: &ClusterSkillBundleManifest,
    req: &BundleValidationRequest,
) -> Result<ValidatedBundle, BundleValidationFailure> {
    let files = read_bundle_files(fs)?;
    let manifest_bytes = compute_canonical_manifest_bytes(manifest);
    let hash = compute_bundle_hash_pure(&manifest_bytes, &files);
    validate_manifest_and_hash(manifest, &hash, req)?;
    Ok(ValidatedBundle {
        manifest: manifest.clone(),
        hash,
    })
}
```

- [ ] **Step 5: Run lib tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle`
Expected: PASS (22 tests).

- [ ] **Step 6: Write integration test in a separate test crate**

Create `crates/master/tests/cluster_skill_bundle_hash_determinism.rs`:

```rust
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
```

- [ ] **Step 7: Run integration tests**

Run: `cargo test -p overmind --test cluster_skill_bundle_hash_determinism`
Expected: PASS (2 tests).

- [ ] **Step 8: Add CONTEXT.md term + Invariant bullet**

Open `CONTEXT.md`. Look for the existing **Term Dictionary** section (search for `Phase 2d Ubuntu Hardening`). Add immediately after it:

```markdown
**Cluster Skill Bundle Manifest**:
The closed manifest shape that declares a Cluster Skill Bundle's `bundle_name`, `version`, `contract_version`, named `entrypoints`, `required_output_families`, and `compatible_runners`; the master computes a deterministic SHA-256 bundle hash over the canonical manifest bytes plus the sorted referenced regular files, rejects symlinks and any path that escapes the bundle root, and surfaces typed `BundleValidationFailure` reasons for missing fields, missing entrypoints, unsupported output families, incompatible runners, and hash mismatches before any dispatch or container slice is involved.
_Avoid_: skills tarball, plugin manifest, fuzzy bundle hash
```

Find the existing Invariants section and append (use a leading line break to separate from the prior bullet):

```markdown
- The **Cluster Skill Bundle Manifest** is the closed shape from which the master derives the deterministic bundle hash; `mtimes`, absolute paths, owner/group, and well-known cache directories (`__pycache__`, `.cache`, `target`, `.git`) are never fed into the hash, and any symlink or path escaping the bundle root surfaces a typed `BundleValidationFailure` rather than a successful hash.
```

- [ ] **Step 9: Add ADR addendum**

Open `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`. Append:

```markdown

## Phase 2e Slice 1 — Cluster Skill Bundle (Issue #116) Addendum

**Disposition:** Issue #116 lands the pure Cluster Skill Bundle core only (manifest closed shape, canonical bytes, deterministic SHA-256 bundle hash, symlink/path-escape rejection, typed `BundleValidationFailure`). Dispatch wiring (`invalid_skill_bundle`), claim-time pin, container mount, attestation in Stage Output / Workpad / PR Body Evidence, and the end-to-end smoke land in #117..#122.

**Why split here:** keeps the hash contract reviewable in isolation, lets #117 build the persisted-issue-body preflight on top of a frozen `OutputFamily::IssueDependencyGraphV1` wire string, and lets #118+ rely on a stable `BundleHash` wire form (`sha256:<hex64>`) without re-litigating canonical-bytes design.

**Out of scope for #116:** any change to the dispatcher, Workpad State, Reason Code, Dispatch Verdict, or PR Body Evidence; any I/O outside the bundle filesystem trait seam; any cross-repo / repo-override behavior.
```

- [ ] **Step 10: Add docs guard test**

Append to the existing docs-guard file located in Step 1 (e.g. `crates/master/tests/phase_2d_hardening_acceptance.rs` or a dedicated docs guard test). Match its existing style. Example:

```rust
#[test]
fn context_md_defines_cluster_skill_bundle_manifest_term() {
    let context = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("CONTEXT.md"),
    )
    .expect("read CONTEXT.md");
    assert!(
        context.contains("**Cluster Skill Bundle Manifest**:"),
        "CONTEXT.md must define the Cluster Skill Bundle Manifest term"
    );
    assert!(
        context.contains("`BundleValidationFailure`"),
        "CONTEXT.md must mention typed BundleValidationFailure"
    );
}
```

If the project already has a single canonical docs-guard test file (look for one referencing other terms like `Phase 2d Ubuntu Hardening` or `Merge Readiness Evidence`), put this test there instead of creating a new file.

- [ ] **Step 11: Run full workspace tests**

Run: `cargo test -p overmind 2>&1 | tail -15`
Expected: workspace test count = previous baseline (1038) + ~24 new tests (22 unit + 2 integration + docs guard). No regressions in other tests.

- [ ] **Step 12: Run clippy**

Run: `cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -20`
Expected: clean (no warnings, no errors).

- [ ] **Step 13: Commit**

```bash
git add crates/master/src/cluster_skill_bundle.rs \
        crates/master/tests/cluster_skill_bundle_hash_determinism.rs \
        CONTEXT.md \
        docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md \
        crates/master/tests/phase_2d_hardening_acceptance.rs
git commit -m "Issue 116: validate_bundle wrapper + integration test + CONTEXT term + ADR addendum + docs guard"
```

Adjust the staged docs-guard file path to whichever file Step 10 actually modified.

---

## Self-Review

**Spec coverage check (against #116 AC):**

- AC1 "Defines the manifest shape for bundle name, version, contract version, entrypoints, required output families, and compatible runners" → Task 1 (`ClusterSkillBundleManifest` + closed `SkillContractVersion` / `OutputFamily` / `CompatibleRunner`).
- AC2 "Computes the bundle hash from canonical manifest bytes plus referenced regular files and relative paths" → Task 3 (`compute_bundle_hash_pure` over manifest bytes + sorted relpaths + bytes).
- AC3 "Excludes mtimes, absolute paths, owner/group metadata, and generated cache files from the hash" → Task 3 (only canonical manifest bytes + relpath + bytes feed the hasher) + Task 5 (`is_excluded_cache_path` filters `__pycache__`, `.cache`, `target`, `.git`).
- AC4 "Rejects symlinks and any referenced path outside the bundle directory" → Task 5 (`ContainsSymlink` + `PathEscape` typed errors, tests for symlink, absolute path, `..` component).
- AC5 "Validates requested entrypoint, output family, runner compatibility, and recomputed hash mismatch with typed failure details" → Task 4 (`validate_manifest` + `validate_manifest_and_hash`) and Task 6 (`validate_bundle` end-to-end wrapper).
- AC6 "Covers valid, missing-field, missing-entrypoint, unsupported-output-family, incompatible-runner, hash-mismatch, symlink, and path-escape cases in focused tests" → Tasks 1/2/3/4/5/6 unit tests + Task 6 integration tests.

**Placeholder scan:** no `TODO` / `TBD` / "similar to" / vague "add validation"; all code blocks present.

**Type consistency:** `BundleHash` newtype, `ReferencedFile { relative_path, bytes }`, `BundleValidationRequest { required_entrypoint, required_output_family, required_runner, expected_hash }`, `BundleValidationFailure` variants, `ValidatedBundle { manifest, hash }`, `BundleFilesystem::list_entries` / `read_file`, `FakeBundleFilesystem::with_manifest` / `with_file` / `with_symlink`, `compute_canonical_manifest_bytes`, `compute_bundle_hash_pure`, `validate_manifest`, `validate_manifest_and_hash`, `read_bundle_files`, `validate_bundle` — all names used consistently across tasks.

**Risk notes for the implementer:**
- `serde_json::to_vec` on a struct preserves struct-derived field order; do not switch to `serde_yml::to_string` (insertion-order-only) without re-validating determinism.
- Step 10 docs-guard file path is decided by Step 1 inspection — do not blindly create a new file if a Phase 2d acceptance test already plays this role.
- Keep `BundleFilesystem` trait + `FakeBundleFilesystem` public (`pub`, not `#[cfg(test)]`) — integration tests in `tests/` are separate crates and cannot see `cfg(test)` items (Phase 2d lesson).
- If clippy complains about `&dyn BundleFilesystem` vs generic, prefer dyn for the wrapper — it keeps `validate_bundle` non-monomorphic and reusable from later slices.
