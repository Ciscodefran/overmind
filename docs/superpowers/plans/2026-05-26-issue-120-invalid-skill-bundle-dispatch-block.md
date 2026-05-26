# invalid_skill_bundle Dispatch Block Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land the pure preflight that combines #117 classification + #116 bundle validation into a single dispatch-time decision: `Allow` for ordinary jobs and validated graph-producing jobs, `BlockedInvalidSkillBundle { operator_detail }` for graph-producing jobs whose Cluster Skill Bundle cannot be trusted. Freezes the single operator-facing Reason Code wire string `invalid_skill_bundle`. Strictly substrate — no dispatch wiring or `claim.rs` mutation; wiring lands in #122 smoke.

**Architecture:** New module `crates/master/src/invalid_skill_bundle.rs`. Pure functions only — composes `GraphProducingClassification` from #117 with a caller-supplied bundle-validation outcome (either a `ValidatedBundle` from #116 or a `BundleValidationFailure` from #116). Single closed `SkillBundlePreflightOutcome` enum + one operator-facing detail rendering. The new wire string `invalid_skill_bundle` is the SINGLE blocked-family Reason Code added by Phase 2e Slice 1 — all bundle-validation sub-reasons (missing field, hash mismatch, symlink, path escape, unsupported output family, incompatible runner) are surfaced via the operator-facing detail, NOT as separate Reason Codes.

**Tech Stack:** Rust 2021, the existing `cluster_skill_bundle` (#116) + `graph_producing_preflight` (#117) modules.

---

## File Structure

- Create: `crates/master/src/invalid_skill_bundle.rs` — closed types + constant + pure `evaluate_skill_bundle_preflight` + operator-facing detail rendering + inline `#[cfg(test)]` tests.
- Modify: `crates/master/src/lib.rs` — register `pub mod invalid_skill_bundle;` alphabetically (after `heartbeat`, before `job_transport`).
- Create: `crates/master/tests/invalid_skill_bundle_preflight_contract.rs` — cross-crate integration test.
- Modify: `CONTEXT.md` — new `**invalid_skill_bundle Reason Code**` term + Invariants bullet.
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 1 — invalid_skill_bundle Dispatch Block (Issue #120) Addendum`.
- Modify: `crates/master/tests/docs.rs` — one position-anchored docs guard.

---

## Closed shapes (frozen by this slice)

```rust
pub const INVALID_SKILL_BUNDLE_REASON: &str = "invalid_skill_bundle";

/// Outcome of the master-owned preflight that combines #117 classification
/// with #116 bundle validation. `Allow` means dispatch proceeds normally;
/// `BlockedInvalidSkillBundle` means the master blocks BEFORE the agent
/// executes — never from agent self-reporting.
pub enum SkillBundlePreflightOutcome {
    Allow,
    BlockedInvalidSkillBundle { operator_detail: String },
}

/// Caller-supplied validation result. Either:
/// - a successfully validated bundle (`Ok(validated)`), or
/// - a typed failure (`Err(failure)`).
/// The classifier itself is the master's #117 output.
pub enum SkillBundleValidation {
    Validated(ValidatedBundle),
    Failed(BundleValidationFailure),
}

pub fn evaluate_skill_bundle_preflight(
    classification: &GraphProducingClassification,
    bundle_validation: Option<&SkillBundleValidation>,
) -> SkillBundlePreflightOutcome;
```

### Decision table

| `classification`             | `bundle_validation`                     | Outcome                                  |
|------------------------------|-----------------------------------------|------------------------------------------|
| `Ordinary`                   | anything (typically `None`)             | `Allow`                                  |
| `GraphProducing { ... }`     | `Some(Validated)` with matching family  | `Allow`                                  |
| `GraphProducing { ... }`     | `Some(Validated)` with mismatch         | `BlockedInvalidSkillBundle("manifest does not declare required output family …")` |
| `GraphProducing { ... }`     | `Some(Failed(failure))`                 | `BlockedInvalidSkillBundle(failure.display())` |
| `GraphProducing { ... }`     | `None`                                  | `BlockedInvalidSkillBundle("no Cluster Skill Bundle selected for graph-producing work")` |

The mismatch-detection step inside the `Validated` arm uses `validated.manifest.required_output_families` against the classification's `families` list; if the manifest does not contain ALL declared graph-producing families, the bundle is rejected. (This is the cross-validation gap between #117 and #116 that #120 closes — neither module asserts the relationship on its own.)

---

## Task 1: Module skeleton + closed types + INVALID_SKILL_BUNDLE_REASON constant

**Files:**
- Create: `crates/master/src/invalid_skill_bundle.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Register module**

In `crates/master/src/lib.rs`, add `pub mod invalid_skill_bundle;` alphabetically (after `heartbeat`, before `job_transport`).

- [ ] **Step 2: Write failing closed-surface test**

Create `crates/master/src/invalid_skill_bundle.rs`:

```rust
//! Phase 2e Slice 1 (#120) invalid_skill_bundle dispatch block.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — invalid_skill_bundle Dispatch Block addendum.
//!
//! Pure preflight: combines the #117 `GraphProducingClassification` with
//! a caller-supplied bundle-validation outcome (either a #116
//! `ValidatedBundle` or a #116 `BundleValidationFailure`) into a single
//! dispatch-time decision. Ordinary jobs and well-validated
//! graph-producing jobs are `Allow`ed; everything else surfaces the
//! single Reason Code `invalid_skill_bundle` plus an operator-facing
//! detail string. NO dispatch wiring (lands in #122).

use crate::cluster_skill_bundle::{BundleValidationFailure, OutputFamily, ValidatedBundle};
use crate::graph_producing_preflight::GraphProducingClassification;

/// The single Reason Code wire string Phase 2e Slice 1 adds for
/// Cluster Skill Bundle preflight failures. All sub-reasons (missing
/// field, hash mismatch, symlink, path escape, unsupported output
/// family, incompatible runner) are surfaced via the operator-facing
/// detail string, NOT as separate Reason Codes.
pub const INVALID_SKILL_BUNDLE_REASON: &str = "invalid_skill_bundle";

/// Closed outcome of the master-owned preflight. The master applies the
/// decision BEFORE the agent executes; agent self-reporting cannot
/// produce a `BlockedInvalidSkillBundle` outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillBundlePreflightOutcome {
    Allow,
    BlockedInvalidSkillBundle { operator_detail: String },
}

/// Caller-supplied bundle-validation result. `Validated` carries a
/// successful #116 `ValidatedBundle`; `Failed` carries a typed #116
/// failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillBundleValidation {
    Validated(ValidatedBundle),
    Failed(BundleValidationFailure),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_skill_bundle::{
        BundleHash, ClusterSkillBundleManifest, CompatibleRunner, ManifestEntrypoint,
        SkillContractVersion,
    };

    fn sample_validated() -> ValidatedBundle {
        ValidatedBundle {
            manifest: ClusterSkillBundleManifest {
                bundle_name: "cluster-skills".into(),
                version: "0.1.0".into(),
                contract_version: SkillContractVersion::V1,
                entrypoints: vec![ManifestEntrypoint {
                    name: "to-issues".into(),
                    path: "skills/to-issues/SKILL.md".into(),
                }],
                required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
                compatible_runners: vec![CompatibleRunner::LaneUbuntu2404],
            },
            hash: BundleHash::from_sha256_hex("a".repeat(64)),
        }
    }

    #[test]
    fn reason_code_wire_string_is_frozen() {
        assert_eq!(INVALID_SKILL_BUNDLE_REASON, "invalid_skill_bundle");
    }

    #[test]
    fn closed_types_round_trip_via_clone_eq() {
        let allow = SkillBundlePreflightOutcome::Allow;
        let blocked = SkillBundlePreflightOutcome::BlockedInvalidSkillBundle {
            operator_detail: "bundle missing manifest field foo".into(),
        };
        assert_eq!(allow.clone(), allow);
        assert_eq!(blocked.clone(), blocked);
        assert_ne!(allow, blocked);

        let validated = SkillBundleValidation::Validated(sample_validated());
        let failed = SkillBundleValidation::Failed(BundleValidationFailure::MissingField(
            "bundle_name".into(),
        ));
        assert_eq!(validated.clone(), validated);
        assert_eq!(failed.clone(), failed);
    }
}
```

- [ ] **Step 3: Run tests, confirm pass**

Run: `cargo test -p overmind --lib invalid_skill_bundle`
Expected: PASS (2 tests).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/invalid_skill_bundle.rs
git commit -m "Issue 120: invalid_skill_bundle module skeleton + closed types + INVALID_SKILL_BUNDLE_REASON"
```

---

## Task 2: evaluate_skill_bundle_preflight — Ordinary → Allow; GraphProducing+Validated → Allow

**Files:**
- Modify: `crates/master/src/invalid_skill_bundle.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn evaluate_returns_allow_for_ordinary_classification() {
    let out = evaluate_skill_bundle_preflight(
        &GraphProducingClassification::Ordinary,
        None,
    );
    assert_eq!(out, SkillBundlePreflightOutcome::Allow);
}

#[test]
fn evaluate_returns_allow_when_ordinary_with_unused_validation() {
    // Even if a validation is passed in by accident, an ordinary job
    // is still Allow — the contract is "ordinary jobs unaffected".
    let out = evaluate_skill_bundle_preflight(
        &GraphProducingClassification::Ordinary,
        Some(&SkillBundleValidation::Validated(sample_validated())),
    );
    assert_eq!(out, SkillBundlePreflightOutcome::Allow);
}

#[test]
fn evaluate_returns_allow_for_graph_producing_with_matching_validated_bundle() {
    let out = evaluate_skill_bundle_preflight(
        &GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        },
        Some(&SkillBundleValidation::Validated(sample_validated())),
    );
    assert_eq!(out, SkillBundlePreflightOutcome::Allow);
}
```

- [ ] **Step 2: Run, confirm fails (undefined function)**

Run: `cargo test -p overmind --lib invalid_skill_bundle 2>&1 | tail -5`
Expected: FAIL.

- [ ] **Step 3: Add evaluate_skill_bundle_preflight (Allow paths only)**

Append above `#[cfg(test)] mod tests`:

```rust
/// Master-owned preflight decision.
///
/// - `Ordinary` classification → `Allow` (ordinary jobs unaffected; the
///   passed `bundle_validation` is ignored on this path).
/// - `GraphProducing` classification + `Some(Validated)` whose manifest
///   declares every classification family → `Allow`.
/// - Any other graph-producing combination → `BlockedInvalidSkillBundle`
///   with a non-empty operator-facing detail.
pub fn evaluate_skill_bundle_preflight(
    classification: &GraphProducingClassification,
    bundle_validation: Option<&SkillBundleValidation>,
) -> SkillBundlePreflightOutcome {
    let families = match classification {
        GraphProducingClassification::Ordinary => return SkillBundlePreflightOutcome::Allow,
        GraphProducingClassification::GraphProducing { families } => families,
    };
    let validation = match bundle_validation {
        Some(v) => v,
        None => {
            return SkillBundlePreflightOutcome::BlockedInvalidSkillBundle {
                operator_detail:
                    "no Cluster Skill Bundle selected for graph-producing work".into(),
            };
        }
    };
    match validation {
        SkillBundleValidation::Failed(failure) => SkillBundlePreflightOutcome::BlockedInvalidSkillBundle {
            operator_detail: failure.display(),
        },
        SkillBundleValidation::Validated(validated) => {
            for required in families {
                if !validated.manifest.required_output_families.contains(required) {
                    return SkillBundlePreflightOutcome::BlockedInvalidSkillBundle {
                        operator_detail: format!(
                            "Cluster Skill Bundle does not declare required output family `{}`",
                            required.as_wire_str()
                        ),
                    };
                }
            }
            SkillBundlePreflightOutcome::Allow
        }
    }
}
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib invalid_skill_bundle`
Expected: PASS (5 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/invalid_skill_bundle.rs
git commit -m "Issue 120: evaluate_skill_bundle_preflight — Allow paths for Ordinary + GraphProducing-with-matching-bundle"
```

---

## Task 3: Block paths — failure variants, missing bundle, output-family mismatch

**Files:**
- Modify: `crates/master/src/invalid_skill_bundle.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
fn graph_producing_v1() -> GraphProducingClassification {
    GraphProducingClassification::GraphProducing {
        families: vec![OutputFamily::IssueDependencyGraphV1],
    }
}

#[test]
fn evaluate_blocks_when_graph_producing_with_no_validation() {
    let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), None);
    match out {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(operator_detail.contains("no Cluster Skill Bundle"));
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}

#[test]
fn evaluate_blocks_on_missing_field_failure() {
    let validation = SkillBundleValidation::Failed(BundleValidationFailure::MissingField(
        "bundle_name".into(),
    ));
    let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
    match out {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(operator_detail.contains("bundle_name"));
            assert!(operator_detail.contains("missing"));
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}

#[test]
fn evaluate_blocks_on_hash_mismatch_failure() {
    let validation = SkillBundleValidation::Failed(BundleValidationFailure::HashMismatch {
        expected: BundleHash::from_sha256_hex("0".repeat(64)),
        actual: BundleHash::from_sha256_hex("a".repeat(64)),
    });
    let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
    match out {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(operator_detail.contains("hash mismatch"));
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}

#[test]
fn evaluate_blocks_on_symlink_failure() {
    let validation = SkillBundleValidation::Failed(BundleValidationFailure::ContainsSymlink(
        "skills/evil.md".into(),
    ));
    let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
    assert!(matches!(out, SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { .. }));
}

#[test]
fn evaluate_blocks_on_path_escape_failure() {
    let validation = SkillBundleValidation::Failed(BundleValidationFailure::PathEscape(
        "../escape.md".into(),
    ));
    let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
    assert!(matches!(out, SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { .. }));
}

#[test]
fn evaluate_blocks_on_unsupported_output_family_failure() {
    let validation = SkillBundleValidation::Failed(BundleValidationFailure::UnsupportedOutputFamily(
        "issue_dependency_graph.v1".into(),
    ));
    let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
    assert!(matches!(out, SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { .. }));
}

#[test]
fn evaluate_blocks_on_incompatible_runner_failure() {
    let validation = SkillBundleValidation::Failed(BundleValidationFailure::IncompatibleRunner(
        "lane_ubuntu_24_04".into(),
    ));
    let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
    assert!(matches!(out, SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { .. }));
}

#[test]
fn evaluate_blocks_when_validated_bundle_does_not_declare_required_family() {
    // Construct a `Validated` bundle whose manifest does NOT include
    // `IssueDependencyGraphV1`. (Hard to do today since the only
    // OutputFamily variant IS that one; simulate by clearing the manifest
    // families list and verify the mismatch check fires.)
    let mut v = sample_validated();
    v.manifest.required_output_families.clear();
    let validation = SkillBundleValidation::Validated(v);
    let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
    match out {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(operator_detail.contains("issue_dependency_graph.v1"));
            assert!(operator_detail.contains("required output family"));
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --lib invalid_skill_bundle`
Expected: PASS (13 tests). All failure-path tests should ALREADY pass with the Task 2 implementation — Task 3 only adds coverage; if any test fails, halt and report which test + which arm of the match is missing.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/invalid_skill_bundle.rs
git commit -m "Issue 120: block-path tests — failure variants + missing bundle + output-family mismatch"
```

---

## Task 4: Integration test — cross-crate contract stability

**Files:**
- Create: `crates/master/tests/invalid_skill_bundle_preflight_contract.rs`

- [ ] **Step 1: Write the integration test**

Create `crates/master/tests/invalid_skill_bundle_preflight_contract.rs`:

```rust
//! Integration test: the master preflight contract is stable across the
//! crate boundary. Mirrors Phase 2d fake-seam discipline.

use overmind::cluster_skill_bundle::{
    BundleHash, BundleValidationFailure, ClusterSkillBundleManifest, CompatibleRunner,
    ManifestEntrypoint, OutputFamily, SkillContractVersion, ValidatedBundle,
};
use overmind::graph_producing_preflight::GraphProducingClassification;
use overmind::invalid_skill_bundle::{
    evaluate_skill_bundle_preflight, SkillBundlePreflightOutcome, SkillBundleValidation,
    INVALID_SKILL_BUNDLE_REASON,
};

fn validated() -> ValidatedBundle {
    ValidatedBundle {
        manifest: ClusterSkillBundleManifest {
            bundle_name: "cluster-skills".into(),
            version: "0.1.0".into(),
            contract_version: SkillContractVersion::V1,
            entrypoints: vec![ManifestEntrypoint {
                name: "to-issues".into(),
                path: "skills/to-issues/SKILL.md".into(),
            }],
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            compatible_runners: vec![CompatibleRunner::LaneUbuntu2404],
        },
        hash: BundleHash::from_sha256_hex("a".repeat(64)),
    }
}

#[test]
fn integration_reason_code_wire_form_is_frozen() {
    assert_eq!(INVALID_SKILL_BUNDLE_REASON, "invalid_skill_bundle");
}

#[test]
fn integration_ordinary_job_is_allowed() {
    let out = evaluate_skill_bundle_preflight(&GraphProducingClassification::Ordinary, None);
    assert_eq!(out, SkillBundlePreflightOutcome::Allow);
}

#[test]
fn integration_graph_producing_with_valid_bundle_is_allowed() {
    let cls = GraphProducingClassification::GraphProducing {
        families: vec![OutputFamily::IssueDependencyGraphV1],
    };
    let v = SkillBundleValidation::Validated(validated());
    assert_eq!(
        evaluate_skill_bundle_preflight(&cls, Some(&v)),
        SkillBundlePreflightOutcome::Allow
    );
}

#[test]
fn integration_graph_producing_with_validation_failure_is_blocked_with_detail() {
    let cls = GraphProducingClassification::GraphProducing {
        families: vec![OutputFamily::IssueDependencyGraphV1],
    };
    let v = SkillBundleValidation::Failed(BundleValidationFailure::HashMismatch {
        expected: BundleHash::from_sha256_hex("0".repeat(64)),
        actual: BundleHash::from_sha256_hex("a".repeat(64)),
    });
    match evaluate_skill_bundle_preflight(&cls, Some(&v)) {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(operator_detail.contains("hash mismatch"));
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}

#[test]
fn integration_graph_producing_without_bundle_is_blocked() {
    let cls = GraphProducingClassification::GraphProducing {
        families: vec![OutputFamily::IssueDependencyGraphV1],
    };
    match evaluate_skill_bundle_preflight(&cls, None) {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(operator_detail.contains("no Cluster Skill Bundle"));
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test invalid_skill_bundle_preflight_contract`
Expected: PASS (5 tests).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/invalid_skill_bundle_preflight_contract.rs
git commit -m "Issue 120: integration test — preflight contract across crate boundary"
```

---

## Task 5: CONTEXT term + Invariant + ADR addendum + docs guard

**Files:**
- Modify: `CONTEXT.md`
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
- Modify: `crates/master/tests/docs.rs`

- [ ] **Step 1: Add CONTEXT.md term**

Open `CONTEXT.md`. Find `**Cluster Skill Bundle Mount**:` term. Insert immediately after it (before the next term):

```markdown
**invalid_skill_bundle Reason Code**:
The single operator-facing wire string `invalid_skill_bundle` that the master applies as the dispatch-time blocked-family Reason Code when the Cluster Skill Bundle for a graph-producing job cannot be trusted; the master's pure `evaluate_skill_bundle_preflight` composes the #117 `GraphProducingClassification` with a caller-supplied bundle-validation outcome (a #116 `ValidatedBundle` or `BundleValidationFailure`), surfaces every sub-reason (missing field, missing entrypoint, hash mismatch, symlink, path escape, unsupported output family, incompatible runner, no bundle selected, manifest output-family mismatch) via an operator-facing detail string, and never splits the machine Reason Code into per-sub-reason codes — ordinary implementation jobs are always `Allow`ed, the decision is applied BEFORE agent execution, and agent self-reporting cannot produce this Reason Code.
_Avoid_: bundle error code, skill-bundle blocked, invalid bundle path
```

Append a new Invariants bullet:

```markdown
- The **invalid_skill_bundle Reason Code** is the single machine wire string Phase 2e Slice 1 adds for Cluster Skill Bundle preflight failures; all sub-reasons (#116 typed `BundleValidationFailure` variants + the no-bundle-selected + manifest output-family-mismatch cases) surface via the operator-facing detail string only, the master's pure `evaluate_skill_bundle_preflight` applies the decision BEFORE agent execution, and ordinary implementation jobs always receive `SkillBundlePreflightOutcome::Allow`.
```

- [ ] **Step 2: Add ADR addendum**

Append to `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`:

```markdown

## Phase 2e Slice 1 — invalid_skill_bundle Dispatch Block (Issue #120) Addendum

**Disposition:** Issue #120 lands the pure preflight composition (`evaluate_skill_bundle_preflight`, `SkillBundlePreflightOutcome`, `SkillBundleValidation`, the `INVALID_SKILL_BUNDLE_REASON` constant). Dispatch wiring (the master calls `evaluate_skill_bundle_preflight` at claim time, persists `BundlePinRecord` on `Allow`, writes a `Blocked` Workpad with `invalid_skill_bundle` on a Blocked outcome, and applies the #119 mount only on `Allow`) lands in #122 smoke. Attestation rendering for the `Allow` path lands in #121.

**Why split here:** keeps the decision logic + operator-facing detail rendering reviewable in isolation, freezes the single Reason Code wire string (`invalid_skill_bundle`) for #121's PR Body / Workpad / Stage Output renderers, and lets #122's smoke build on a stable preflight Result shape without re-litigating Reason Code splits.

**Out of scope for #120:** any dispatch / `claim.rs` mutation, any Workpad State / new Reason Code (other than `invalid_skill_bundle` itself) / Dispatch Verdict change, any PR Body Evidence change, any container or filesystem interaction.
```

- [ ] **Step 3: Add docs guard**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_invalid_skill_bundle_reason_code_after_cluster_skill_bundle_mount() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Cluster Skill Bundle Mount**:")
        .expect("Cluster Skill Bundle Mount term must exist");
    let new_term = s
        .find("**invalid_skill_bundle Reason Code**:")
        .expect("invalid_skill_bundle Reason Code term must exist");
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
        "evaluate_skill_bundle_preflight",
        "GraphProducingClassification",
        "ValidatedBundle",
        "BundleValidationFailure",
        "operator-facing detail",
        "before agent execution",
        "ordinary implementation jobs",
    ] {
        assert!(
            body.to_lowercase().contains(&needle.to_lowercase()),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}
```

- [ ] **Step 4: Run all gates**

Run: `cargo test -p overmind 2>&1 | tail -10`
Expected: full workspace passes; new tests = 13 unit + 5 integration + 1 docs guard = 19 new tests.

Run: `cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -10`
Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add CONTEXT.md \
        docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md \
        crates/master/tests/docs.rs
git commit -m "Issue 120: CONTEXT term + Invariant + ADR addendum + docs guard"
```

---

## Self-Review

**Spec coverage check (against #120 AC):**

- AC1 "Adds `invalid_skill_bundle` as the dedicated blocked-family reason for Cluster Skill Bundle preflight failures" → Task 1 (`INVALID_SKILL_BUNDLE_REASON` constant) + Task 2/3 (single Reason Code, sub-reasons via operator-facing detail).
- AC2 "Applies the reason from master preflight before agent execution, not from agent self-reporting" → Module is pure / called by the master before dispatch; agent has no access to this code path (no agent-side surface).
- AC3 "Blocks only jobs that declare `issue_dependency_graph.v1` in `Required Output Families`" → Task 2 (`Ordinary` → `Allow`; `GraphProducing` only ever reaches the block-path code).
- AC4 "Keeps ordinary implementation jobs dispatchable when no bundle is required" → Task 2 (`Ordinary` → `Allow` even with unused validation) + integration test.
- AC5 "Surfaces the validation failure details in operator-facing text without splitting the machine reason into many codes" → `operator_detail` string carries the full failure cause; the single `INVALID_SKILL_BUNDLE_REASON` machine code is the sole Reason Code.
- AC6 "Covers invalid manifest, missing selected path, hash mismatch, incompatible runner/output family, graph-job blocked, and ordinary-job unaffected" → Tasks 2/3 (13 unit) + Task 4 (5 integration).

**Placeholder scan:** no `TODO` / `TBD`, all code blocks concrete.

**Type consistency:** `SkillBundlePreflightOutcome { Allow, BlockedInvalidSkillBundle { operator_detail } }`, `SkillBundleValidation { Validated(ValidatedBundle), Failed(BundleValidationFailure) }`, `evaluate_skill_bundle_preflight(classification, bundle_validation)`, `INVALID_SKILL_BUNDLE_REASON` — consistent across all tasks.

**Risk notes for the implementer:**
- The "missing selected path" AC sub-case maps to `BundleValidationFailure::ContainsSymlink` / `PathEscape` from #116, or to a higher-level "no bundle selected" surface that comes through `bundle_validation = None`. Don't invent a new failure variant.
- Don't add `Display`/`Error` impls to `SkillBundlePreflightOutcome` — operator-facing rendering is a single string in the variant; downstream PR Body / Workpad slices will render from that string. (#121 may add Display later if needed.)
- The output-family-mismatch check (`validated.manifest.required_output_families.contains(required)`) uses `Vec::contains`, which requires `OutputFamily: PartialEq`. #116 derives this; do not reintroduce the `.iter().any()` workaround.
