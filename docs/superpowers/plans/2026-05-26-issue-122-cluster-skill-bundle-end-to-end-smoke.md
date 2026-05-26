# Cluster Skill Bundle End-to-End Smoke Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close out Phase 2e Slice 1 with the acceptance smoke that composes #116..#121 end-to-end via their existing public fake seams. Five AC tests + one composite full-pipeline test + one `OVERMIND_E2E`-gated shell script. NO production wiring of `claim.rs` / `dispatch.rs` / `lane.rs` — every substrate is exercised through its established fake-seam, mirroring Phase 2d's #104 acceptance smoke discipline.

**Architecture:** New integration test `crates/master/tests/phase_2e_slice_1_acceptance.rs` (analogue of `phase_2d_hardening_acceptance.rs`). Uses ONLY the publicly-exposed fakes + closed types from #116/#117/#118/#119/#120/#121. New script `scripts/test/slice122_e2e.sh` chains `slice104_e2e` (lesson-7 supersession) and then runs the workspace tests. Strictly additive — no module mutation, no dispatcher wiring; if the wiring later needs adjustment, that lives in a follow-up Phase 2e Slice 2+ issue, NOT here.

**Tech Stack:** Rust 2021, `tempfile` for transient publish-root simulation, the existing `cluster_skill_bundle*` + `graph_producing_preflight` + `invalid_skill_bundle` modules.

---

## File Structure

- Create: `crates/master/tests/phase_2e_slice_1_acceptance.rs` — 5 AC tests + 1 composite scenario (all using public fakes).
- Create: `scripts/test/slice122_e2e.sh` — `OVERMIND_E2E`-gated shell smoke (executable, mirrors `slice104_e2e.sh`).
- Modify: `CONTEXT.md` — new `**Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke**` term + Invariants bullet.
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 1 — Cluster Skill Bundle End-to-End Smoke (Issue #122) Addendum` marking Phase 2e Slice 1 complete.
- Modify: `crates/master/tests/docs.rs` — one position-anchored docs guard.

---

## AC mapping

| AC | Test name |
|---|---|
| Graph-producing issue with `issue_dependency_graph.v1` runs with a valid pinned bundle | `ac1_graph_producing_with_valid_bundle_allows_dispatch_and_emits_attestation` |
| Invalid selected bundle blocks dispatch with `invalid_skill_bundle` BEFORE agent execution | `ac2_invalid_bundle_blocks_dispatch_with_invalid_skill_bundle_reason` |
| Ordinary implementation issue without `Required Output Families` dispatches without requiring a bundle | `ac3_ordinary_implementation_issue_dispatches_without_bundle_state` |
| Agent container receives only the selected hash bundle path when a bundle is required | `ac4_agent_container_mount_is_only_selected_hash_directory` |
| Publishing a newer bundle hash does not mutate a running job's claim-time hash or attestation | `ac5_publish_after_claim_does_not_mutate_running_jobs_pin_or_attestation` |
| Composite end-to-end full pipeline | `composite_full_pipeline_graph_producing_issue_runs_attests_and_isolates` |

---

## Task 1: AC1 — graph-producing-with-valid-bundle → Allow + attestation projections

**Files:**
- Create: `crates/master/tests/phase_2e_slice_1_acceptance.rs`

- [ ] **Step 1: Write the failing test file skeleton + AC1**

Create `crates/master/tests/phase_2e_slice_1_acceptance.rs`:

```rust
//! Phase 2e / Slice 1 (#122) acceptance smoke.
//!
//! Composes the six Phase-2e Slice-1 implementation slices end-to-end
//! via their public fake seams; no production state is mutated. Five
//! AC tests + one composite full-pipeline scenario. Mirrors the Phase 2d
//! #104 acceptance smoke discipline.

use bollard::models::{HostConfig, MountTypeEnum};
use overmind::cluster_skill_bundle::{
    validate_bundle, BundleHash, BundleValidationRequest, ClusterSkillBundleManifest,
    CompatibleRunner, FakeBundleFilesystem, ManifestEntrypoint, OutputFamily,
    SkillContractVersion,
};
use overmind::cluster_skill_bundle_attestation::{
    attestation_for_pin, BundleAttestationProjections,
};
use overmind::cluster_skill_bundle_mount::{
    apply_bundle_mount_to_host_config, BundleMountSpec, CONTAINER_BUNDLE_MOUNT_PATH,
};
use overmind::cluster_skill_bundle_pin::{
    render_skill_bundle_artifact_bytes, BundlePinArtifactWriter, BundlePinRecord,
    FakeBundlePinArtifactWriter, SkillBundleArtifact,
};
use overmind::graph_producing_preflight::{classify_issue_body, GraphProducingClassification};
use overmind::invalid_skill_bundle::{
    evaluate_skill_bundle_preflight, SkillBundlePreflightOutcome, SkillBundleValidation,
    INVALID_SKILL_BUNDLE_REASON,
};
use std::path::PathBuf;

const GRAPH_PRODUCING_BODY: &str = "\
## Parent

#113

## What to build

A graph-producing issue.

## Required Output Families

- issue_dependency_graph.v1
";

const ORDINARY_BODY: &str = "\
## Parent

#113

## What to build

An ordinary implementation issue.

## Acceptance criteria

- [ ] something
";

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

fn validation_request_for_graph_work() -> BundleValidationRequest {
    BundleValidationRequest {
        required_entrypoint: "to-issues".into(),
        required_output_family: OutputFamily::IssueDependencyGraphV1,
        required_runner: CompatibleRunner::LaneUbuntu2404,
        expected_hash: None,
    }
}

fn valid_bundle_filesystem(manifest: &ClusterSkillBundleManifest) -> FakeBundleFilesystem {
    FakeBundleFilesystem::new()
        .with_manifest(manifest)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues skill\n")
        .with_file("skills/to-issues/references/example.md", b"example")
}

#[test]
fn ac1_graph_producing_with_valid_bundle_allows_dispatch_and_emits_attestation() {
    // Step A: master classifies the persisted issue body.
    let classification = classify_issue_body(GRAPH_PRODUCING_BODY).expect("classify");
    assert!(matches!(
        classification,
        GraphProducingClassification::GraphProducing { .. }
    ));

    // Step B: master validates the cluster skill bundle via #116.
    let manifest = sample_manifest();
    let fs = valid_bundle_filesystem(&manifest);
    let validated = validate_bundle(&fs, &manifest, &validation_request_for_graph_work())
        .expect("bundle validates");

    // Step C: master preflight composes #117 + #116 into Allow.
    let validation = SkillBundleValidation::Validated(validated.clone());
    let outcome = evaluate_skill_bundle_preflight(&classification, Some(&validation));
    assert_eq!(outcome, SkillBundlePreflightOutcome::Allow);

    // Step D: pin the claim-time bundle hash.
    let pin = BundlePinRecord::from_validated_bundle(
        "job-1".into(),
        &validated,
        "to-issues".into(),
        "2026-05-26T09:00:00.000Z".into(),
    );
    assert_eq!(pin.bundle_hash, validated.hash);

    // Step E: attestation projections must be emitted for graph-producing work.
    let projections: BundleAttestationProjections =
        attestation_for_pin(Some(&pin)).expect("attestation present");
    assert!(projections
        .stage_output_evidence_line
        .starts_with("skill-bundle sha256:"));
    assert!(projections
        .stage_output_evidence_line
        .contains("output-family:issue_dependency_graph.v1"));
    assert!(projections
        .stage_output_evidence_line
        .contains("entrypoint:to-issues"));
    assert!(projections.workpad_short_text.starts_with("Bundle: sha256:"));
    assert!(projections
        .pr_body_section_markdown
        .starts_with("### Cluster Skill Bundle Attestation"));
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test phase_2e_slice_1_acceptance ac1`
Expected: PASS (1 test).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/phase_2e_slice_1_acceptance.rs
git commit -m "Issue 122: AC1 — graph-producing-with-valid-bundle allows dispatch + emits attestation"
```

---

## Task 2: AC2 — invalid bundle blocks dispatch with invalid_skill_bundle Reason Code

**Files:**
- Modify: `crates/master/tests/phase_2e_slice_1_acceptance.rs`

- [ ] **Step 1: Append AC2 test**

```rust
#[test]
fn ac2_invalid_bundle_blocks_dispatch_with_invalid_skill_bundle_reason() {
    let classification = classify_issue_body(GRAPH_PRODUCING_BODY).expect("classify");
    let manifest = sample_manifest();
    // Tamper the bundle filesystem so validation fails: drop the
    // referenced entrypoint file so the manifest validation succeeds
    // but `read_bundle_files` produces a different hash than expected.
    let fs = FakeBundleFilesystem::new()
        .with_manifest(&manifest)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues skill\n");
    let mut req = validation_request_for_graph_work();
    req.expected_hash = Some(BundleHash::from_sha256_hex("0".repeat(64)));
    let err = validate_bundle(&fs, &manifest, &req).expect_err("hash mismatch");

    let validation = SkillBundleValidation::Failed(err);
    let outcome = evaluate_skill_bundle_preflight(&classification, Some(&validation));
    match outcome {
        SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
            assert!(
                operator_detail.contains("hash mismatch"),
                "operator detail must describe failure; got {operator_detail:?}"
            );
        }
        other => panic!("expected BlockedInvalidSkillBundle, got {other:?}"),
    }
    // The wire string is the single Reason Code added by Phase 2e Slice 1.
    assert_eq!(INVALID_SKILL_BUNDLE_REASON, "invalid_skill_bundle");

    // The blocked outcome must produce NO attestation projections.
    // (Attestation is gated on Some(pin); a blocked job has no pin.)
    assert!(attestation_for_pin(None).is_none());
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test phase_2e_slice_1_acceptance ac2`
Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/phase_2e_slice_1_acceptance.rs
git commit -m "Issue 122: AC2 — invalid bundle blocks dispatch with invalid_skill_bundle Reason Code"
```

---

## Task 3: AC3 + AC4 — ordinary jobs unaffected + selected-hash-only mount

**Files:**
- Modify: `crates/master/tests/phase_2e_slice_1_acceptance.rs`

- [ ] **Step 1: Append AC3 + AC4 tests**

```rust
#[test]
fn ac3_ordinary_implementation_issue_dispatches_without_bundle_state() {
    // Ordinary issue (no `## Required Output Families` section) →
    // classifier returns Ordinary.
    let classification = classify_issue_body(ORDINARY_BODY).expect("classify");
    assert_eq!(classification, GraphProducingClassification::Ordinary);

    // Preflight allows even with no bundle supplied.
    let outcome = evaluate_skill_bundle_preflight(&classification, None);
    assert_eq!(outcome, SkillBundlePreflightOutcome::Allow);

    // No pin → no attestation.
    assert!(attestation_for_pin(None).is_none());

    // Mount projection MUST be byte-unchanged HostConfig (the
    // ordinary-job contract).
    let original = HostConfig {
        auto_remove: Some(true),
        ..Default::default()
    };
    let after = apply_bundle_mount_to_host_config(original.clone(), None);
    assert_eq!(after, original);
    // Specifically: no mounts vec means the agent container does NOT
    // see `/overmind/skill-bundle`.
    assert!(after.mounts.is_none());
}

#[test]
fn ac4_agent_container_mount_is_only_selected_hash_directory() {
    let manifest = sample_manifest();
    let fs = valid_bundle_filesystem(&manifest);
    let validated = validate_bundle(&fs, &manifest, &validation_request_for_graph_work())
        .expect("validate");
    let mount_spec = BundleMountSpec {
        selected_hash: validated.hash.clone(),
        shared_root: PathBuf::from("/srv/overmind/shared"),
    };
    let host_config = apply_bundle_mount_to_host_config(HostConfig::default(), Some(&mount_spec));
    let mounts = host_config.mounts.expect("mounts present");
    assert_eq!(mounts.len(), 1, "agent must see exactly one bundle mount");
    let m = &mounts[0];
    assert_eq!(m.target.as_deref(), Some(CONTAINER_BUNDLE_MOUNT_PATH));
    assert_eq!(m.read_only, Some(true));
    assert_eq!(m.typ, Some(MountTypeEnum::BIND));
    let src = m.source.as_deref().expect("source");
    // Source path MUST be the selected-hash sha256 dir.
    assert!(src.starts_with("/srv/overmind/shared/skill-bundles/sha256/"));
    assert!(src.ends_with(validated.hash.hex()));
    // Source path MUST NOT contain the master-only `current` pointer
    // and MUST NOT mount the wider shared store.
    assert!(!src.contains("/current"));
    assert!(!src.ends_with("/skill-bundles/"));
    assert!(!src.contains("/repo-skills/"));
    assert!(!src.contains("/overrides/"));
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test phase_2e_slice_1_acceptance ac3` and `cargo test -p overmind --test phase_2e_slice_1_acceptance ac4`
Expected: PASS (both).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/phase_2e_slice_1_acceptance.rs
git commit -m "Issue 122: AC3 + AC4 — ordinary jobs unaffected + selected-hash-only RO mount"
```

---

## Task 4: AC5 — claim-time pin survives later bundle publish

**Files:**
- Modify: `crates/master/tests/phase_2e_slice_1_acceptance.rs`

- [ ] **Step 1: Append AC5 test**

```rust
#[test]
fn ac5_publish_after_claim_does_not_mutate_running_jobs_pin_or_attestation() {
    let manifest_v1 = sample_manifest();
    let fs_v1 = valid_bundle_filesystem(&manifest_v1);
    let validated_v1 = validate_bundle(&fs_v1, &manifest_v1, &validation_request_for_graph_work())
        .expect("v1 validates");
    let pin_running = BundlePinRecord::from_validated_bundle(
        "running-job".into(),
        &validated_v1,
        "to-issues".into(),
        "2026-05-26T09:00:00.000Z".into(),
    );
    let artifact_running = SkillBundleArtifact::from_pin(&pin_running);
    let attestation_running =
        attestation_for_pin(Some(&pin_running)).expect("attestation v1");

    // Simulate publishing a newer bundle (different content → different
    // hash) AFTER the running job's claim time.
    let mut manifest_v2 = sample_manifest();
    manifest_v2.version = "0.2.0".into();
    let fs_v2 = FakeBundleFilesystem::new()
        .with_manifest(&manifest_v2)
        .with_file("skills/to-issues/SKILL.md", b"# to-issues skill v2\n");
    let validated_v2 = validate_bundle(&fs_v2, &manifest_v2, &validation_request_for_graph_work())
        .expect("v2 validates");
    assert_ne!(validated_v2.hash, validated_v1.hash, "different content → different hash");
    let _pin_future_job = BundlePinRecord::from_validated_bundle(
        "future-job".into(),
        &validated_v2,
        "to-issues".into(),
        "2026-05-26T10:00:00.000Z".into(),
    );

    // The running job's pin + artifact + attestation must remain
    // byte-identical to their claim-time snapshots.
    let attestation_after_publish =
        attestation_for_pin(Some(&pin_running)).expect("attestation still v1");
    assert_eq!(attestation_after_publish, attestation_running);
    let artifact_after_publish = SkillBundleArtifact::from_pin(&pin_running);
    assert_eq!(artifact_after_publish, artifact_running);
    let bytes_before = render_skill_bundle_artifact_bytes(&artifact_running);
    let bytes_after = render_skill_bundle_artifact_bytes(&artifact_after_publish);
    assert_eq!(bytes_before, bytes_after);

    // And the actual claim-time bundle hash is still v1.
    assert_eq!(pin_running.bundle_hash, validated_v1.hash);
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test phase_2e_slice_1_acceptance ac5`
Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/phase_2e_slice_1_acceptance.rs
git commit -m "Issue 122: AC5 — claim-time pin + attestation survives later bundle publish"
```

---

## Task 5: Composite full-pipeline test

**Files:**
- Modify: `crates/master/tests/phase_2e_slice_1_acceptance.rs`

- [ ] **Step 1: Append composite test**

```rust
#[test]
fn composite_full_pipeline_graph_producing_issue_runs_attests_and_isolates() {
    // 1) Classify the persisted issue body (#117).
    let classification = classify_issue_body(GRAPH_PRODUCING_BODY).expect("classify");

    // 2) Validate the cluster skill bundle (#116).
    let manifest = sample_manifest();
    let fs = valid_bundle_filesystem(&manifest);
    let validated = validate_bundle(&fs, &manifest, &validation_request_for_graph_work())
        .expect("validate");

    // 3) Preflight composes Allow (#120).
    let outcome = evaluate_skill_bundle_preflight(
        &classification,
        Some(&SkillBundleValidation::Validated(validated.clone())),
    );
    assert_eq!(outcome, SkillBundlePreflightOutcome::Allow);

    // 4) Pin at claim time (#118).
    let pin = BundlePinRecord::from_validated_bundle(
        "composite-job".into(),
        &validated,
        "to-issues".into(),
        "2026-05-26T09:30:00.000Z".into(),
    );

    // 5) Write the .overmind/skill-bundle.json artifact via the
    //    publicly-exposed fake writer (#118).
    let artifact = SkillBundleArtifact::from_pin(&pin);
    let bytes = render_skill_bundle_artifact_bytes(&artifact);
    let writer = FakeBundlePinArtifactWriter::new();
    writer
        .write(
            std::path::Path::new("/work/composite-job/.overmind/skill-bundle.json"),
            &bytes,
        )
        .expect("write artifact");
    let snap = writer.snapshot();
    assert_eq!(snap.len(), 1);
    assert!(snap[0]
        .0
        .ends_with(".overmind/skill-bundle.json"));

    // 6) Compute the read-only container mount (#119).
    let mount_spec = BundleMountSpec {
        selected_hash: validated.hash.clone(),
        shared_root: PathBuf::from("/srv/overmind/shared"),
    };
    let host_config = apply_bundle_mount_to_host_config(HostConfig::default(), Some(&mount_spec));
    let mounts = host_config.mounts.expect("mounts present");
    assert_eq!(mounts.len(), 1);
    assert_eq!(mounts[0].read_only, Some(true));
    assert_eq!(
        mounts[0].target.as_deref(),
        Some(CONTAINER_BUNDLE_MOUNT_PATH)
    );

    // 7) Attestation projections are emitted for every surface (#121).
    let projections = attestation_for_pin(Some(&pin)).expect("attestation");
    assert!(projections.stage_output_evidence_line.contains(&pin.bundle_hash.as_wire_str().to_string()));
    assert!(projections.workpad_short_text.contains("entrypoint: to-issues"));
    assert!(projections
        .pr_body_section_markdown
        .contains("Required output families: `issue_dependency_graph.v1`"));
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test phase_2e_slice_1_acceptance composite`
Expected: PASS.

- [ ] **Step 3: Run all 6 AC + composite tests at once**

Run: `cargo test -p overmind --test phase_2e_slice_1_acceptance`
Expected: PASS (6 tests).

- [ ] **Step 4: Commit**

```bash
git add crates/master/tests/phase_2e_slice_1_acceptance.rs
git commit -m "Issue 122: composite full-pipeline — classify → validate → preflight → pin → artifact → mount → attest"
```

---

## Task 6: slice122_e2e.sh — OVERMIND_E2E-gated, chains slice104_e2e (lesson-7 supersession)

**Files:**
- Create: `scripts/test/slice122_e2e.sh`

- [ ] **Step 1: Create the script**

Create `scripts/test/slice122_e2e.sh` with mode 755:

```bash
#!/usr/bin/env bash
# Phase 2e / Slice 1.7 (#122) acceptance smoke — chains the merged
# Phase-2 substrates, the four Phase-2d implementation slices via
# slice104_e2e, and the six Phase-2e Slice-1 implementation slices
# (#116..#121) via the workspace test suite.
#
# Gate: OVERMIND_E2E=1 (otherwise a fast no-op so CI without the env
# var stays green).
#
# Ubuntu prerequisites: a working `cargo` toolchain; `bash`; no Docker
# required because every #116..#121 substrate is exercised through its
# fake-seam in the integration test.
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice122_e2e: skipped (set OVERMIND_E2E=1 to run)" >&2
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

echo "==> slice122_e2e: chaining slice104_e2e (lesson-7 supersession)"
bash scripts/test/slice104_e2e.sh

echo "==> slice122_e2e: cargo test --workspace (carries the six #122 AC tests + composite)"
cargo test --workspace --no-fail-fast

echo "==> slice122_e2e: PASS"
```

- [ ] **Step 2: Make it executable**

Run: `chmod +x scripts/test/slice122_e2e.sh`

- [ ] **Step 3: Smoke-test the no-op path**

Run: `bash scripts/test/slice122_e2e.sh`
Expected: exits 0 with `slice122_e2e: skipped (set OVERMIND_E2E=1 to run)` on stderr.

- [ ] **Step 4: Commit**

```bash
git add scripts/test/slice122_e2e.sh
git commit -m "Issue 122: slice122_e2e.sh — OVERMIND_E2E-gated, chains slice104_e2e (lesson-7 supersession)"
```

---

## Task 7: CONTEXT term + Invariant + ADR addendum + docs guards

**Files:**
- Modify: `CONTEXT.md`
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
- Modify: `crates/master/tests/docs.rs`

- [ ] **Step 1: Add CONTEXT.md term**

Open `CONTEXT.md`. Find `**Cluster Skill Bundle Attestation**:` term. Insert immediately after it (before the next term):

```markdown
**Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke**:
The opt-in end-to-end smoke that composes #116..#121 via their public fake seams (`FakeBundleFilesystem`, `FakeBundlePinArtifactWriter`) — six tests (`ac1_graph_producing_with_valid_bundle_allows_dispatch_and_emits_attestation`, `ac2_invalid_bundle_blocks_dispatch_with_invalid_skill_bundle_reason`, `ac3_ordinary_implementation_issue_dispatches_without_bundle_state`, `ac4_agent_container_mount_is_only_selected_hash_directory`, `ac5_publish_after_claim_does_not_mutate_running_jobs_pin_or_attestation`, `composite_full_pipeline_graph_producing_issue_runs_attests_and_isolates`) in `crates/master/tests/phase_2e_slice_1_acceptance.rs`, plus `scripts/test/slice122_e2e.sh` (OVERMIND_E2E-gated, chains slice104_e2e per the lesson-7 supersession discipline) that runs the full workspace test suite. No production wiring of `claim.rs` / `dispatch.rs` / `lane.rs`; every substrate is exercised through its established fake-seam, mirroring the Phase 2d #104 acceptance smoke.
_Avoid_: e2e bundle test, integration smoke, cluster acceptance run
```

Append a new Invariants bullet:

```markdown
- The **Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke** is the closing acceptance gate for Phase 2e Slice 1 (#116..#122); it composes the six implementation slices via their public fake seams without touching `claim.rs` / `dispatch.rs` / `lane.rs`, the OVERMIND_E2E-gated `scripts/test/slice122_e2e.sh` chains `slice104_e2e` per the lesson-7 supersession discipline, and the six AC tests + composite full-pipeline test run under the default `cargo test` so every CI lane carries them.
```

- [ ] **Step 2: Add ADR addendum (Phase 2e Slice 1 closing)**

Append to `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`:

```markdown

## Phase 2e Slice 1 — End-to-End Smoke (Issue #122) Addendum

**Disposition:** Issue #122 lands the acceptance smoke that composes #116..#121 end-to-end via their public fake seams. The smoke does NOT mutate `claim.rs` / `dispatch.rs` / `lane.rs`. With #122 merged, **Phase 2e Slice 1 (Cluster Skill Bundle + Attestation) is complete**: the cluster-only Cluster Skill Bundle contract, the graph-producing preflight, the claim-time pin + artifact, the read-only selected-hash mount, the single `invalid_skill_bundle` Reason Code, and the four operator-facing attestation projections are all locked.

**Why split here:** keeping #122 as a pure acceptance slice mirrors the Phase 2d #104 discipline — the production wiring (the master actually calls these substrates at dispatch time) is a separate Phase 2e Slice 2+ effort that builds on the now-frozen substrates without re-litigating any wire string.

**Out of scope for #122:** any production wiring of the substrates into `claim.rs` / `dispatch.rs` / `lane.rs`, any change to Stage Output / Workpad / PR Body schemas, any new Reason Code beyond `invalid_skill_bundle`, any GitHub or Docker interaction.
```

- [ ] **Step 3: Add docs guards (term + ADR closure)**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_phase_2e_slice_1_acceptance_smoke_after_cluster_skill_bundle_attestation() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Cluster Skill Bundle Attestation**:")
        .expect("Cluster Skill Bundle Attestation term must exist");
    let new_term = s
        .find("**Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke**:")
        .expect("Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke term must exist");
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
        "phase_2e_slice_1_acceptance",
        "slice122_e2e.sh",
        "OVERMIND_E2E",
        "FakeBundleFilesystem",
        "FakeBundlePinArtifactWriter",
        "ac1_graph_producing_with_valid_bundle_allows_dispatch_and_emits_attestation",
        "ac5_publish_after_claim_does_not_mutate_running_jobs_pin_or_attestation",
        "composite_full_pipeline_graph_producing_issue_runs_attests_and_isolates",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn adr_0001_includes_phase_2e_slice_1_closing_addendum() {
    let s = std::fs::read_to_string("../../docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md")
        .expect("ADR-0001 readable");
    assert!(s.contains("## Phase 2e Slice 1 — End-to-End Smoke (Issue #122) Addendum"));
    assert!(s.contains("Phase 2e Slice 1 (Cluster Skill Bundle + Attestation) is complete"));
}
```

- [ ] **Step 4: Run all gates**

Run: `cargo test -p overmind 2>&1 | tail -10`
Expected: full workspace passes; new tests = 6 (5 AC + composite) + 2 docs guards = 8 new tests over the #121 baseline.

Run: `cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -10`
Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add CONTEXT.md \
        docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md \
        crates/master/tests/docs.rs
git commit -m "Issue 122: CONTEXT term + Invariant + ADR Phase 2e Slice 1 closing addendum + docs guards"
```

---

## Self-Review

**Spec coverage check (against #122 AC):**

- AC1 "Graph-producing issue runs with valid pinned bundle" → `ac1_*` test.
- AC2 "Invalid bundle blocks dispatch with `invalid_skill_bundle`" → `ac2_*` test (asserts both the Blocked variant and the wire string).
- AC3 "Ordinary implementation issue dispatches without bundle" → `ac3_*` test (classifier + preflight + ordinary HostConfig byte-identity).
- AC4 "Agent container receives only selected hash bundle path" → `ac4_*` test (asserts mount target, RO flag, source path layout, and exclusion of `current`/wider store/repo overrides).
- AC5 "Publishing newer bundle hash does not mutate running job's pin or attestation" → `ac5_*` test (compares attestation + artifact bytes before/after a `future-job` pin construction).
- "Reuses focused lower-level tests where possible; docker-dependent checks gated" → all tests use existing public fakes; no Docker.

**Placeholder scan:** no `TODO`, no "TBD".

**Type consistency:** all imports + identifiers match the merged surfaces from #116..#121. The composite test exercises every wire form once.

**Risk notes for the implementer:**
- The AC2 test relies on `validate_bundle` rejecting the hash mismatch. `expected_hash = Some("0".repeat(64))` while the real hash differs → `BundleValidationFailure::HashMismatch`. Verify the failure's `display()` includes the substring `"hash mismatch"` (it does per #116).
- `BundleValidation::Failed(err)` requires `err` to be a `BundleValidationFailure` value (cloned out of the result). Use `validate_bundle(...).expect_err(...)` directly.
- The composite test asserts `mounts[0].read_only == Some(true)` — this depends on #119's `build_bundle_mount` setting it. Already validated by #119's own tests, but re-asserting here proves the end-to-end RO contract.
- The `slice122_e2e.sh` script's `cargo test --workspace` includes the new acceptance file; the script does not need to specifically invoke `phase_2e_slice_1_acceptance` — the workspace test pass covers it.
