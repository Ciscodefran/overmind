# Claim-time Bundle Pin + Artifact Attestation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land the substrate for Phase 2e Slice 1.3 — pin the selected Cluster Skill Bundle hash at job-claim time in durable state, render the `.overmind/skill-bundle.json` artifact, and prove that publishing a newer bundle hash after claim does not mutate a running job's pin. Strictly additive; no dispatch wiring, no `claim.rs` mutation. Wiring lands in #120.

**Architecture:** New module `crates/master/src/cluster_skill_bundle_pin.rs` carrying closed `BundlePinRecord` (DB shape) and `SkillBundleArtifact` (filesystem JSON shape) types plus pure renderers. New DB migration v9 creates `cluster_skill_bundle_pins` (one row per job, PK on `job_id`, additive-only — `jobs` table byte-unchanged, matching the Phase 2c #71 v8 precedent). New `StateStore::persist_bundle_pin` + `StateStore::load_bundle_pin` methods. New `BundlePinArtifactWriter` trait + public `FakeBundlePinArtifactWriter` (Phase 2d fake-seam discipline). All wired through the existing `cluster_skill_bundle::ValidatedBundle` from #116 — `BundlePinRecord::from_validated_bundle(job_id, validated)` is the single ingestion point, so the substrate is consumable by future slices without touching `claim.rs` in this PR.

**Tech Stack:** Rust 2021, serde + serde_json (artifact bytes + DB JSON column), rusqlite (state store), the existing `cluster_skill_bundle` module from #116.

---

## File Structure

- Create: `crates/master/src/cluster_skill_bundle_pin.rs` — closed types + pure renderers + `BundlePinArtifactWriter` trait + `FakeBundlePinArtifactWriter` + inline `#[cfg(test)]` tests.
- Modify: `crates/master/src/lib.rs` — register `pub mod cluster_skill_bundle_pin;` alphabetically (after `cluster_skill_bundle`, before `config`).
- Modify: `crates/master/src/state.rs` — add migration v9 (`cluster_skill_bundle_pins` table) + `persist_bundle_pin` + `load_bundle_pin` methods.
- Create: `crates/master/tests/cluster_skill_bundle_pin_durability.rs` — integration test (sqlite-backed) covering pin persistence, ordinary-job absence, future-publish-does-not-mutate.
- Modify: `CONTEXT.md` — new `**Claim-Time Bundle Pin**` term + Invariants bullet.
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 1 — Claim-Time Bundle Pin (Issue #118) Addendum`.
- Modify: `crates/master/tests/docs.rs` — one position-anchored docs guard.

---

## Data shapes (frozen by this slice)

### `BundlePinRecord` — durable DB shape (per-job)

```rust
pub struct BundlePinRecord {
    pub job_id: String,
    pub bundle_hash: BundleHash,                  // sha256:<hex64>
    pub manifest_bundle_name: String,             // verbatim from manifest
    pub manifest_version: String,                 // verbatim from manifest
    pub manifest_contract_version: SkillContractVersion,
    pub pinned_entrypoint: String,                // wire string of the entrypoint name (e.g. "to-issues")
    pub required_output_families: Vec<OutputFamily>,
    pub pinned_at: String,                        // RFC3339 millis (existing claim.rs::now style)
}
```

### `SkillBundleArtifact` — `.overmind/skill-bundle.json` shape

```rust
pub struct SkillBundleArtifact {
    pub bundle_hash: BundleHash,
    pub manifest_version: String,
    pub entrypoint: String,
    pub required_output_families: Vec<OutputFamily>,
}
```

The DB row stores enough manifest identity to audit the bundle (`manifest_bundle_name`, `manifest_version`, `manifest_contract_version`) without storing the publish path as authority (no `bundle_path` column — the hash IS authority). The artifact JSON deliberately ships only the minimum fields a human/operator audits — bundle name is omitted from the artifact (operator-facing `bundle_hash` is sufficient and `manifest_version` carries the human-readable identity).

### DB table `cluster_skill_bundle_pins` (migration v9)

```sql
CREATE TABLE cluster_skill_bundle_pins (
    job_id                      TEXT NOT NULL PRIMARY KEY,
    bundle_hash                 TEXT NOT NULL,
    manifest_bundle_name        TEXT NOT NULL,
    manifest_version            TEXT NOT NULL,
    manifest_contract_version   TEXT NOT NULL,
    pinned_entrypoint           TEXT NOT NULL,
    required_output_families    TEXT NOT NULL,   -- JSON array of wire strings (sorted)
    pinned_at                   TEXT NOT NULL
);
CREATE INDEX cluster_skill_bundle_pins_bundle_hash_idx
  ON cluster_skill_bundle_pins(bundle_hash);
```

Additive only — NO ALTER of `jobs` (the Phase 2c #71 v8 precedent). The PK on `job_id` enforces 1:1 with a job. Ordinary jobs simply have no row; `load_bundle_pin(job_id)` returns `Ok(None)`.

---

## Task 1: Module skeleton + closed BundlePinRecord + SkillBundleArtifact types

**Files:**
- Create: `crates/master/src/cluster_skill_bundle_pin.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Register module**

In `crates/master/src/lib.rs`, add `pub mod cluster_skill_bundle_pin;` alphabetically immediately after `pub mod cluster_skill_bundle;`.

- [ ] **Step 2: Write failing test for closed-type surface**

Create `crates/master/src/cluster_skill_bundle_pin.rs`:

```rust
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
```

- [ ] **Step 3: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_pin`
Expected: PASS (2 tests).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/cluster_skill_bundle_pin.rs
git commit -m "Issue 118: cluster_skill_bundle_pin module skeleton + closed BundlePinRecord + SkillBundleArtifact"
```

---

## Task 2: BundlePinRecord::from_validated_bundle + render_artifact_bytes pure functions

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle_pin.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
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
    assert!(s.ends_with('\n'), "artifact JSON must end with a trailing newline for POSIX file conventions");
}
```

- [ ] **Step 2: Run, confirm fails (undefined methods)**

Run: `cargo test -p overmind --lib cluster_skill_bundle_pin 2>&1 | tail -5`
Expected: FAIL "cannot find function `from_validated_bundle`" or similar.

- [ ] **Step 3: Add constructors + renderer**

Append above `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_pin`
Expected: PASS (5 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle_pin.rs
git commit -m "Issue 118: from_validated_bundle + artifact projection + render_skill_bundle_artifact_bytes"
```

---

## Task 3: DB migration v9 + StateStore::persist_bundle_pin / load_bundle_pin

**Files:**
- Modify: `crates/master/src/state.rs`

- [ ] **Step 1: Locate the MIGRATIONS table**

Open `crates/master/src/state.rs`. Find the `MIGRATIONS: &[(i64, &str)]` constant array (search for `MIGRATIONS: &[(`). The current highest entry is `(8, ...)`.

- [ ] **Step 2: Append migration v9**

Append to the MIGRATIONS array immediately before the closing `]`:

```rust
    (
        9,
        // Issue #118 (Phase 2e Slice 1.3): claim-time Cluster Skill Bundle
        // pin durability. ADDITIVE ONLY — no ALTER of `jobs` or any prior
        // table (the #59 D4 / #60 D6 / #61 v6 / #63 v7 / #71 v8 precedent).
        // The PK on `job_id` enforces 1:1 with a job; ordinary
        // implementation jobs have no row (load_bundle_pin returns
        // Ok(None)) and stay free of bundle state. The bundle hash IS
        // authority — `manifest_*` columns are audit-only identity, and
        // no publish path is persisted (mutable paths must never be the
        // authority — see ADR Phase 2e Slice 1 #116 Addendum).
        "CREATE TABLE cluster_skill_bundle_pins (
             job_id                      TEXT NOT NULL PRIMARY KEY,
             bundle_hash                 TEXT NOT NULL,
             manifest_bundle_name        TEXT NOT NULL,
             manifest_version            TEXT NOT NULL,
             manifest_contract_version   TEXT NOT NULL,
             pinned_entrypoint           TEXT NOT NULL,
             required_output_families    TEXT NOT NULL,
             pinned_at                   TEXT NOT NULL
         );
         CREATE INDEX cluster_skill_bundle_pins_bundle_hash_idx
           ON cluster_skill_bundle_pins(bundle_hash);",
    ),
```

- [ ] **Step 3: Write failing test for persist + load (inline `#[cfg(test)]`)**

Open `crates/master/src/state.rs`, find the existing `#[cfg(test)] mod tests` block (or the closest analogous test area). Append a test that opens an in-memory SQLite connection, runs migrations, builds a `StateStore`, and asserts persist + load round-trip. If the file already has a helper like `fn test_store() -> StateStore` or `fn in_memory()`, use that helper.

Search first: `rg "fn test_store|in_memory" crates/master/src/state.rs | head` — to find the existing helper. Reuse it.

Add (adapt to existing helper name):

```rust
#[test]
fn cluster_skill_bundle_pin_round_trips() {
    use crate::cluster_skill_bundle::{
        BundleHash, OutputFamily, SkillContractVersion,
    };
    use crate::cluster_skill_bundle_pin::BundlePinRecord;
    let store = <existing in-memory helper>();
    assert_eq!(store.load_bundle_pin("job-X").expect("load"), None);
    let pin = BundlePinRecord {
        job_id: "job-X".into(),
        bundle_hash: BundleHash::from_sha256_hex("a".repeat(64)),
        manifest_bundle_name: "cluster-skills".into(),
        manifest_version: "0.1.0".into(),
        manifest_contract_version: SkillContractVersion::V1,
        pinned_entrypoint: "to-issues".into(),
        required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        pinned_at: "2026-05-26T07:00:00.000Z".into(),
    };
    store.persist_bundle_pin(&pin).expect("persist");
    let back = store.load_bundle_pin("job-X").expect("load").expect("present");
    assert_eq!(back, pin);
}

#[test]
fn cluster_skill_bundle_pin_publishing_newer_hash_does_not_mutate_claim_time_pin() {
    use crate::cluster_skill_bundle::{
        BundleHash, OutputFamily, SkillContractVersion,
    };
    use crate::cluster_skill_bundle_pin::BundlePinRecord;
    let store = <existing in-memory helper>();
    let pin = BundlePinRecord {
        job_id: "job-Y".into(),
        bundle_hash: BundleHash::from_sha256_hex("a".repeat(64)),
        manifest_bundle_name: "cluster-skills".into(),
        manifest_version: "0.1.0".into(),
        manifest_contract_version: SkillContractVersion::V1,
        pinned_entrypoint: "to-issues".into(),
        required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        pinned_at: "2026-05-26T07:00:00.000Z".into(),
    };
    store.persist_bundle_pin(&pin).expect("persist");
    // Simulate publishing a newer bundle hash for a *different* job —
    // this MUST NOT mutate job-Y's claim-time pin row.
    let pin2 = BundlePinRecord {
        job_id: "job-Z".into(),
        bundle_hash: BundleHash::from_sha256_hex("b".repeat(64)),
        manifest_bundle_name: "cluster-skills".into(),
        manifest_version: "0.2.0".into(),
        manifest_contract_version: SkillContractVersion::V1,
        pinned_entrypoint: "to-issues".into(),
        required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        pinned_at: "2026-05-26T08:00:00.000Z".into(),
    };
    store.persist_bundle_pin(&pin2).expect("persist 2");
    let back_y = store.load_bundle_pin("job-Y").expect("load").expect("Y present");
    assert_eq!(back_y, pin, "job-Y pin must be byte-identical after job-Z publish");
}
```

- [ ] **Step 4: Run, confirm fails (undefined StateStore methods)**

Run: `cargo test -p overmind --lib state::tests::cluster_skill_bundle_pin 2>&1 | tail -10`
Expected: FAIL "cannot find method `persist_bundle_pin`".

- [ ] **Step 5: Add StateStore methods**

In `crates/master/src/state.rs`, find the `impl StateStore { ... }` block. Append:

```rust
    /// Persist (insert-or-replace) the claim-time Cluster Skill Bundle pin
    /// for `pin.job_id`. Issue #118.
    pub fn persist_bundle_pin(
        &self,
        pin: &crate::cluster_skill_bundle_pin::BundlePinRecord,
    ) -> Result<()> {
        let families_json = serde_json::to_string(
            &pin.required_output_families
                .iter()
                .map(|f| f.as_wire_str().to_string())
                .collect::<Vec<_>>(),
        )
        .context("serializing required_output_families")?;
        let contract_wire = serde_json::to_string(&pin.manifest_contract_version)
            .context("serializing manifest_contract_version")?;
        // Strip JSON-quoted "v1" → v1 for human-readable column value.
        let contract = contract_wire.trim_matches('"').to_string();
        let conn = self.conn();
        conn.execute(
            "INSERT OR REPLACE INTO cluster_skill_bundle_pins (
                 job_id, bundle_hash, manifest_bundle_name, manifest_version,
                 manifest_contract_version, pinned_entrypoint,
                 required_output_families, pinned_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                pin.job_id,
                pin.bundle_hash.as_wire_str(),
                pin.manifest_bundle_name,
                pin.manifest_version,
                contract,
                pin.pinned_entrypoint,
                families_json,
                pin.pinned_at,
            ],
        )
        .context("inserting cluster_skill_bundle_pins row")?;
        Ok(())
    }

    /// Load the claim-time pin for `job_id`. Returns `Ok(None)` for ordinary
    /// implementation jobs that have no pin row.
    pub fn load_bundle_pin(
        &self,
        job_id: &str,
    ) -> Result<Option<crate::cluster_skill_bundle_pin::BundlePinRecord>> {
        use crate::cluster_skill_bundle::{BundleHash, OutputFamily, SkillContractVersion};
        use crate::cluster_skill_bundle_pin::BundlePinRecord;
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT bundle_hash, manifest_bundle_name, manifest_version,
                        manifest_contract_version, pinned_entrypoint,
                        required_output_families, pinned_at
                 FROM cluster_skill_bundle_pins WHERE job_id = ?1",
            )
            .context("preparing load_bundle_pin")?;
        let row = stmt
            .query_row(rusqlite::params![job_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })
            .optional()
            .context("querying cluster_skill_bundle_pins")?;
        let Some((
            bundle_hash_wire,
            bundle_name,
            version,
            contract,
            entrypoint,
            families_json,
            pinned_at,
        )) = row
        else {
            return Ok(None);
        };
        let hex = bundle_hash_wire
            .strip_prefix("sha256:")
            .ok_or_else(|| anyhow::anyhow!("bundle_hash missing sha256: prefix"))?
            .to_string();
        let contract_version: SkillContractVersion =
            serde_json::from_str(&format!("\"{}\"", contract))
                .context("parsing manifest_contract_version")?;
        let family_wires: Vec<String> = serde_json::from_str(&families_json)
            .context("parsing required_output_families")?;
        let mut families: Vec<OutputFamily> = Vec::with_capacity(family_wires.len());
        for w in family_wires {
            let f: OutputFamily =
                serde_json::from_str(&format!("\"{}\"", w))
                    .with_context(|| format!("unknown output_family wire: {w}"))?;
            families.push(f);
        }
        Ok(Some(BundlePinRecord {
            job_id: job_id.to_string(),
            bundle_hash: BundleHash::from_sha256_hex(hex),
            manifest_bundle_name: bundle_name,
            manifest_version: version,
            manifest_contract_version: contract_version,
            pinned_entrypoint: entrypoint,
            required_output_families: families,
            pinned_at,
        }))
    }
```

(If `self.conn()` is not the existing helper name for getting a `&Connection`, replace with the actual helper observed in the file. Search: `rg "fn conn\b|self\.conn\b|Connection>" crates/master/src/state.rs | head` before writing.)

The `rusqlite::OptionalExtension` import is required for `.optional()` — add `use rusqlite::OptionalExtension;` at the top of `state.rs` if not already present. (Check with `rg "OptionalExtension" crates/master/src/state.rs`.)

- [ ] **Step 6: Run all tests, confirm pass**

Run: `cargo test -p overmind --lib 2>&1 | tail -5`
Expected: all unit tests pass (no regressions); the two new pin tests pass.

Run: `cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -10`
Expected: clean.

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/state.rs
git commit -m "Issue 118: DB migration v9 (cluster_skill_bundle_pins) + persist_bundle_pin + load_bundle_pin"
```

---

## Task 4: BundlePinArtifactWriter trait + public FakeBundlePinArtifactWriter

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle_pin.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn fake_artifact_writer_records_exact_bytes_and_path() {
    let v = validated();
    let r = BundlePinRecord::from_validated_bundle(
        "job-9".into(),
        &v,
        "to-issues".into(),
        "2026-05-26T07:00:00.000Z".into(),
    );
    let artifact = SkillBundleArtifact::from_pin(&r);
    let bytes = render_skill_bundle_artifact_bytes(&artifact);
    let writer = FakeBundlePinArtifactWriter::new();
    writer
        .write(std::path::Path::new("/tmp/lane-9/.overmind/skill-bundle.json"), &bytes)
        .expect("write");
    let recorded = writer.snapshot();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, std::path::PathBuf::from("/tmp/lane-9/.overmind/skill-bundle.json"));
    assert_eq!(recorded[0].1, bytes);
}

#[test]
fn fake_artifact_writer_replays_on_duplicate_write_to_same_path() {
    let writer = FakeBundlePinArtifactWriter::new();
    let p = std::path::Path::new("/tmp/x.json");
    writer.write(p, b"first").expect("w1");
    writer.write(p, b"second").expect("w2");
    let snap = writer.snapshot();
    assert_eq!(snap.len(), 2, "writer records every write, not just the last");
    assert_eq!(snap[1].1, b"second".to_vec());
}
```

- [ ] **Step 2: Run, confirm fails (undefined types)**

Run: `cargo test -p overmind --lib cluster_skill_bundle_pin 2>&1 | tail -5`
Expected: FAIL "cannot find type `FakeBundlePinArtifactWriter`".

- [ ] **Step 3: Add trait + fake**

Append above `#[cfg(test)] mod tests`:

```rust
use std::path::Path;
use std::sync::Mutex;

/// Filesystem seam used by future slices (#119/#120/#121/#122) to write
/// the `.overmind/skill-bundle.json` artifact. Kept publicly accessible
/// (NOT `#[cfg(test)]`) so integration tests in separate test crates can
/// construct `FakeBundlePinArtifactWriter` — matches the Phase 2d
/// fake-seam discipline.
pub trait BundlePinArtifactWriter {
    fn write(&self, path: &Path, bytes: &[u8]) -> Result<(), BundlePinArtifactError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundlePinArtifactError {
    Io(String),
}

impl BundlePinArtifactError {
    pub fn display(&self) -> String {
        match self {
            Self::Io(msg) => format!("skill-bundle.json write failed: {msg}"),
        }
    }
}

/// In-memory `BundlePinArtifactWriter` for tests. Records every
/// `(path, bytes)` write in order; the snapshot reveals later writes
/// without collapsing them so tests can assert duplicate-write semantics.
#[derive(Debug, Default)]
pub struct FakeBundlePinArtifactWriter {
    writes: Mutex<Vec<(std::path::PathBuf, Vec<u8>)>>,
}

impl FakeBundlePinArtifactWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        self.writes.lock().expect("lock not poisoned").clone()
    }
}

impl BundlePinArtifactWriter for FakeBundlePinArtifactWriter {
    fn write(&self, path: &Path, bytes: &[u8]) -> Result<(), BundlePinArtifactError> {
        self.writes
            .lock()
            .expect("lock not poisoned")
            .push((path.to_path_buf(), bytes.to_vec()));
        Ok(())
    }
}
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_pin`
Expected: PASS (7 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle_pin.rs
git commit -m "Issue 118: BundlePinArtifactWriter trait + public FakeBundlePinArtifactWriter"
```

---

## Task 5: Integration test — sqlite-backed pin durability + ordinary-job absence + future-publish-isolation

**Files:**
- Create: `crates/master/tests/cluster_skill_bundle_pin_durability.rs`

- [ ] **Step 1: Inspect how existing integration tests open a StateStore**

Run: `rg -l "StateStore::open|StateStore::in_memory|run_migrations" crates/master/tests/ | head` — identify the canonical test entry. Match its style for opening the store. Many Phase 2 integration tests use `tempfile::tempdir()` + `StateStore::open(path)`.

- [ ] **Step 2: Write the integration test**

Create `crates/master/tests/cluster_skill_bundle_pin_durability.rs`:

```rust
//! Integration test: claim-time Cluster Skill Bundle pin survives across
//! StateStore reopens, ordinary jobs have no pin row, and publishing a
//! newer bundle hash for a different job does not mutate a running job's
//! claim-time pin. Mirrors the Phase 2d cross-crate fake-seam discipline.

use overmind::cluster_skill_bundle::{
    BundleHash, OutputFamily, SkillContractVersion,
};
use overmind::cluster_skill_bundle_pin::{
    render_skill_bundle_artifact_bytes, BundlePinArtifactWriter, BundlePinRecord,
    FakeBundlePinArtifactWriter, SkillBundleArtifact,
};

fn sample_pin(job_id: &str, hash_seed: char, version: &str, ts: &str) -> BundlePinRecord {
    BundlePinRecord {
        job_id: job_id.into(),
        bundle_hash: BundleHash::from_sha256_hex(hash_seed.to_string().repeat(64)),
        manifest_bundle_name: "cluster-skills".into(),
        manifest_version: version.into(),
        manifest_contract_version: SkillContractVersion::V1,
        pinned_entrypoint: "to-issues".into(),
        required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        pinned_at: ts.into(),
    }
}

#[test]
fn integration_pin_survives_store_reopen() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("state.db");
    {
        let store = overmind::state::StateStore::open(&db_path).expect("open");
        let pin = sample_pin("job-1", 'a', "0.1.0", "2026-05-26T07:00:00.000Z");
        store.persist_bundle_pin(&pin).expect("persist");
    }
    let store = overmind::state::StateStore::open(&db_path).expect("reopen");
    let pin = store.load_bundle_pin("job-1").expect("load").expect("present");
    assert_eq!(pin.bundle_hash.hex(), "a".repeat(64));
    assert_eq!(pin.manifest_version, "0.1.0");
}

#[test]
fn integration_ordinary_job_has_no_pin_row() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = overmind::state::StateStore::open(&tmp.path().join("state.db")).expect("open");
    assert_eq!(store.load_bundle_pin("ordinary-job").expect("load"), None);
}

#[test]
fn integration_future_publish_does_not_mutate_running_job() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = overmind::state::StateStore::open(&tmp.path().join("state.db")).expect("open");
    let running = sample_pin("running", 'a', "0.1.0", "2026-05-26T07:00:00.000Z");
    store.persist_bundle_pin(&running).expect("persist running");
    let published_later = sample_pin("future-job", 'b', "0.2.0", "2026-05-26T08:00:00.000Z");
    store.persist_bundle_pin(&published_later).expect("persist future");
    let back = store.load_bundle_pin("running").expect("load").expect("running present");
    assert_eq!(back, running, "running job's claim-time pin must be unchanged");
}

#[test]
fn integration_artifact_bytes_round_trip() {
    let pin = sample_pin("job-7", 'a', "0.1.0", "2026-05-26T07:00:00.000Z");
    let artifact = SkillBundleArtifact::from_pin(&pin);
    let bytes = render_skill_bundle_artifact_bytes(&artifact);
    let s = String::from_utf8(bytes.clone()).expect("utf8");
    assert!(s.contains("\"bundle_hash\":\"sha256:"));
    assert!(s.contains("\"entrypoint\":\"to-issues\""));
    assert!(s.contains("\"manifest_version\":\"0.1.0\""));
    assert!(s.contains("\"issue_dependency_graph.v1\""));
    let writer = FakeBundlePinArtifactWriter::new();
    writer
        .write(std::path::Path::new("/tmp/job-7/.overmind/skill-bundle.json"), &bytes)
        .expect("write");
    assert_eq!(writer.snapshot().len(), 1);
}
```

- [ ] **Step 3: Run integration tests, confirm pass**

Run: `cargo test -p overmind --test cluster_skill_bundle_pin_durability`
Expected: PASS (4 tests).

If `StateStore::open(&path)` is not the actual constructor name, search for the real one with `rg "impl StateStore" crates/master/src/state.rs | head` and adapt all four tests to the actual constructor signature. Do not guess.

- [ ] **Step 4: Commit**

```bash
git add crates/master/tests/cluster_skill_bundle_pin_durability.rs
git commit -m "Issue 118: integration test — pin durability + ordinary-job absence + future-publish-isolation + artifact bytes"
```

---

## Task 6: CONTEXT.md term + Invariant + ADR addendum + docs guard

**Files:**
- Modify: `CONTEXT.md`
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
- Modify: `crates/master/tests/docs.rs`

- [ ] **Step 1: Add CONTEXT.md term**

Open `CONTEXT.md`. Find `**Required Output Families Section**:` term. Insert immediately after it (before the next term):

```markdown
**Claim-Time Bundle Pin**:
The durable per-job record (`cluster_skill_bundle_pins` table, PK on `job_id`) that captures the master-selected Cluster Skill Bundle hash, its manifest identity (`manifest_bundle_name`, `manifest_version`, `manifest_contract_version`), the pinned entrypoint wire string, and the sorted list of required output families at job-claim time; the bundle hash is authority, mutable publish paths are intentionally not persisted, ordinary implementation jobs have no row, and publishing a newer bundle hash for a future job never mutates a running job's pin. The same record projects to the operator-facing `.overmind/skill-bundle.json` artifact via `SkillBundleArtifact::from_pin`.
_Avoid_: bundle pointer, mutable skill path, version pin
```

Append a new Invariants bullet:

```markdown
- The **Claim-Time Bundle Pin** for a graph-producing job is recorded once at claim time in `cluster_skill_bundle_pins`; the bundle hash is the durable authority, manifest identity columns are audit-only, no publish path is persisted, and ordinary implementation jobs leave `load_bundle_pin(job_id)` returning `Ok(None)` — a later bundle publish never mutates a running job's pin.
```

- [ ] **Step 2: Add ADR addendum**

Append to `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`:

```markdown

## Phase 2e Slice 1 — Claim-Time Bundle Pin (Issue #118) Addendum

**Disposition:** Issue #118 lands the durable pin substrate (`BundlePinRecord`, `SkillBundleArtifact`, `render_skill_bundle_artifact_bytes`, DB migration v9 `cluster_skill_bundle_pins`, `StateStore::persist_bundle_pin` / `load_bundle_pin`, `BundlePinArtifactWriter` trait + `FakeBundlePinArtifactWriter`). Dispatch wiring (the master calls `persist_bundle_pin` + writes the artifact at claim time) lands in #120 together with the `invalid_skill_bundle` block. Container mount lands in #119; attestation rendering in #121; smoke in #122.

**Why split here:** keeps the DB row shape + artifact JSON shape reviewable in isolation, freezes the wire form of `cluster_skill_bundle_pins` columns and the artifact byte layout for #121's Stage Output / Workpad / PR Body Evidence wiring, and lets #119/#120 build on a stable persistence contract without re-litigating durable shape.

**Out of scope for #118:** any mutation of `claim.rs`, dispatch, Workpad State, Reason Code, Dispatch Verdict, or PR Body Evidence; any GitHub or container interaction; any mutation of the `jobs` table (additive `cluster_skill_bundle_pins` only).
```

- [ ] **Step 3: Add docs guard**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_claim_time_bundle_pin_after_required_output_families_section() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Required Output Families Section**:")
        .expect("Required Output Families Section term must exist");
    let new_term = s
        .find("**Claim-Time Bundle Pin**:")
        .expect("Claim-Time Bundle Pin term must exist");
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
        "cluster_skill_bundle_pins",
        "BundlePinRecord",
        "SkillBundleArtifact",
        ".overmind/skill-bundle.json",
        "manifest_bundle_name",
        "manifest_version",
        "manifest_contract_version",
        "ordinary implementation jobs",
        "no row",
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
Expected: full workspace passes; new tests added: 7 unit + 4 integration + 1 docs guard = 12 new tests over the #117 baseline.

Run: `cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -10`
Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add CONTEXT.md \
        docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md \
        crates/master/tests/docs.rs
git commit -m "Issue 118: CONTEXT term + Invariant + ADR addendum + docs guard"
```

---

## Self-Review

**Spec coverage check (against #118 AC):**

- AC1 "Persists the selected `sha256:<hex64>` Cluster Skill Bundle hash in durable job state for graph-producing work" → Task 3 (migration v9 + `persist_bundle_pin`).
- AC2 "Persists enough manifest identity to audit the selected bundle without storing mutable paths as authority" → Task 1 + Task 3 (`manifest_bundle_name`/`manifest_version`/`manifest_contract_version` columns; no path column).
- AC3 "Writes `.overmind/skill-bundle.json` with bundle hash, manifest version, entrypoint, and required output families" → Task 2 (`SkillBundleArtifact::from_pin` + `render_skill_bundle_artifact_bytes`); Task 4 (`BundlePinArtifactWriter` trait).
- AC4 "Keeps ordinary implementation jobs free of required bundle state" → Task 3 (PK on `job_id`, ordinary jobs simply have no row, `load_bundle_pin` returns `Ok(None)`); locked in Task 5 integration test.
- AC5 "Preserves the claim-time hash for running jobs even when a newer bundle hash is published later" → Task 3 unit test + Task 5 integration test `integration_future_publish_does_not_mutate_running_job`.
- AC6 "Covers graph-producing pinning, ordinary-job absence, artifact creation, and future-hash-does-not-mutate-running-job behavior in tests" → 7 unit + 4 integration tests.

**Placeholder scan:** no `TODO` / `TBD` / "Similar to" / vague phrases. Every code block is concrete.

**Type consistency:** `BundlePinRecord { job_id, bundle_hash, manifest_bundle_name, manifest_version, manifest_contract_version, pinned_entrypoint, required_output_families, pinned_at }`, `SkillBundleArtifact { bundle_hash, manifest_version, entrypoint, required_output_families }`, `from_validated_bundle`, `SkillBundleArtifact::from_pin`, `render_skill_bundle_artifact_bytes`, `BundlePinArtifactWriter::write`, `FakeBundlePinArtifactWriter::snapshot`, `StateStore::persist_bundle_pin` / `load_bundle_pin`, migration version 9 — all consistent across tasks.

**Risk notes for the implementer:**
- The DB row stores `manifest_contract_version` as the wire string (`v1`) not as a JSON-quoted string. The `persist_bundle_pin` implementation strips the surrounding quotes; `load_bundle_pin` re-adds them for `serde_json::from_str`. This is intentional — operator audit of the DB row sees `v1`, not `"v1"`.
- `OptionalExtension` import: required for `.optional()` on `query_row`. Check whether `state.rs` already imports it before adding.
- `self.conn()` is a guess at the StateStore helper — the implementer must verify the actual accessor name and adapt the methods accordingly. Halt if no such helper exists (it almost certainly does — every other method in `state.rs` accesses the underlying `Connection` somehow).
- `BundleHash::hex()` is the public accessor added in #116. Use it for the integration test's content assertions (`pin.bundle_hash.hex()`).
- The integration test in Task 5 assumes `StateStore::open(&Path) -> Result<StateStore>`. Verify in `state.rs` before writing; if the API differs, halt.
- Step 3 of Task 3 references `<existing in-memory helper>` as a placeholder for the in-tree test fixture name. The implementer MUST resolve that name from the actual file (e.g. `crate::state::tests::test_store()` or similar) — do not invent a constructor.
