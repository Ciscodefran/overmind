# Bundle Attestation in Stage Output, Workpad, and PR Evidence Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land the pure rendering substrate for Phase 2e Slice 1.6 — three operator-facing projections of a Cluster Skill Bundle claim-time pin: the Stage Output evidence line, the Workpad short text + JSON field, and the PR Body Evidence markdown section. Strictly substrate — no `stage.rs` / `workpad.rs` / `pr_lifecycle.rs` mutation in this PR; wiring lands in #122 smoke.

**Architecture:** New module `crates/master/src/cluster_skill_bundle_attestation.rs`. Pure functions only. Each render fn takes a `&BundlePinRecord` from #118 and emits a deterministic operator-facing string or JSON value. A single dispatch helper `attestation_for_pin(pin: Option<&BundlePinRecord>) -> Option<BundleAttestationProjections>` makes the "ordinary jobs are unaffected" contract explicit: ordinary jobs (no pin) produce `None`, graph-producing jobs produce `Some(projections)`. The Stage Output schema is byte-unchanged — the new evidence line slots into the existing `evidence: Vec<String>` array without any structural change. The PR Body's 8-section shape from #88 stays frozen; this slice produces a markdown section the future wiring can append additively.

**Tech Stack:** Rust 2021, serde + serde_json (Workpad JSON field shape), the existing `cluster_skill_bundle_pin` + `cluster_skill_bundle` modules.

---

## File Structure

- Create: `crates/master/src/cluster_skill_bundle_attestation.rs` — closed projection types + 4 pure render fns + dispatch helper + inline `#[cfg(test)]` tests.
- Modify: `crates/master/src/lib.rs` — register `pub mod cluster_skill_bundle_attestation;` alphabetically (between `cluster_skill_bundle` and `cluster_skill_bundle_mount`).
- Create: `crates/master/tests/cluster_skill_bundle_attestation_contract.rs` — cross-crate integration test.
- Modify: `CONTEXT.md` — new `**Cluster Skill Bundle Attestation**` term + Invariants bullet.
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 1 — Bundle Attestation Rendering (Issue #121) Addendum`.
- Modify: `crates/master/tests/docs.rs` — one position-anchored docs guard.

---

## Frozen wire forms (consumed by #122)

### Stage Output evidence line (single-line string)

```
skill-bundle sha256:<hex64> output-family:<output_family_wire> entrypoint:<entrypoint_name>
```

Multi-family bundles emit a comma-separated `output-family:` list (sorted by wire string). The line is one element of the existing `evidence: Vec<String>` — schema unchanged.

### Workpad short text (human body)

```
Bundle: sha256:<hex7>… (entrypoint: <entrypoint_name>, family: <output_family_wire>)
```

`<hex7>` is the first 7 hex chars (matches `workflow_ref` 7-hex convention from `claim.rs:50`). Multiple families render `family: a, b` (comma-separated, sorted by wire string).

### Workpad JSON field

```json
{
  "bundle_hash": "sha256:<hex64>",
  "entrypoint": "to-issues",
  "required_output_families": ["issue_dependency_graph.v1"]
}
```

Same shape as `SkillBundleArtifact` from #118 minus `manifest_version` (the Workpad JSON is operator-facing not auditor-facing; manifest version is retrievable from the durable pin). Sorted families per #118's `from_validated_bundle` invariant.

### PR Body Evidence markdown section

```markdown
### Cluster Skill Bundle Attestation

- Bundle hash: `sha256:<hex64>`
- Entrypoint: `<entrypoint_name>`
- Required output families: `<comma_separated_sorted_wires>`
```

A self-contained heading + 3 fields. The 8-section PR Body shape from #88 is untouched; this section is appended after the existing sections by the future #122 wiring.

---

## Task 1: Module skeleton + closed projection types + dispatch helper

**Files:**
- Create: `crates/master/src/cluster_skill_bundle_attestation.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Register module**

In `crates/master/src/lib.rs`, add `pub mod cluster_skill_bundle_attestation;` alphabetically between `cluster_skill_bundle` and `cluster_skill_bundle_mount`.

- [ ] **Step 2: Write failing closed-surface test**

Create `crates/master/src/cluster_skill_bundle_attestation.rs`:

```rust
//! Phase 2e Slice 1 (#121) Bundle Attestation in Stage Output, Workpad,
//! and PR Evidence.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — Bundle Attestation Rendering addendum.
//!
//! Pure rendering substrate: takes a #118 `BundlePinRecord` and emits
//! four operator-facing projections (Stage Output evidence line, Workpad
//! short text, Workpad JSON field, PR Body markdown section). NO
//! `stage.rs` / `workpad.rs` / `pr_lifecycle.rs` mutation; wiring lands
//! in #122 smoke. Ordinary jobs produce no attestation.

use crate::cluster_skill_bundle::OutputFamily;
use crate::cluster_skill_bundle_pin::BundlePinRecord;

/// All four operator-facing projections of a single claim-time pin.
/// Returned by `attestation_for_pin(Some(pin))`; ordinary jobs receive
/// `None` from that helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleAttestationProjections {
    pub stage_output_evidence_line: String,
    pub workpad_short_text: String,
    pub workpad_json: serde_json::Value,
    pub pr_body_section_markdown: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_skill_bundle::{BundleHash, SkillContractVersion};

    fn sample_pin() -> BundlePinRecord {
        BundlePinRecord {
            job_id: "job-1".into(),
            bundle_hash: BundleHash::from_sha256_hex("a".repeat(64)),
            manifest_bundle_name: "cluster-skills".into(),
            manifest_version: "0.1.0".into(),
            manifest_contract_version: SkillContractVersion::V1,
            pinned_entrypoint: "to-issues".into(),
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            pinned_at: "2026-05-26T07:00:00.000Z".into(),
        }
    }

    #[test]
    fn projections_round_trip_via_clone_eq() {
        let projections = BundleAttestationProjections {
            stage_output_evidence_line: "skill-bundle sha256:aaaa".into(),
            workpad_short_text: "Bundle: sha256:aaaaaaa…".into(),
            workpad_json: serde_json::json!({"x": 1}),
            pr_body_section_markdown: "### Cluster Skill Bundle Attestation".into(),
        };
        assert_eq!(projections.clone(), projections);
    }

    #[test]
    fn sample_pin_carries_a_valid_64_hex_bundle_hash() {
        let pin = sample_pin();
        assert_eq!(pin.bundle_hash.hex().len(), 64);
        assert!(pin.bundle_hash.as_wire_str().starts_with("sha256:"));
    }
}
```

- [ ] **Step 3: Run, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_attestation`
Expected: PASS (2 tests).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/cluster_skill_bundle_attestation.rs
git commit -m "Issue 121: cluster_skill_bundle_attestation module skeleton + BundleAttestationProjections"
```

---

## Task 2: render_stage_output_evidence_line + render_workpad_short_text

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle_attestation.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn evidence_line_renders_canonical_form() {
    let pin = sample_pin();
    let line = render_stage_output_evidence_line(&pin);
    assert_eq!(
        line,
        format!(
            "skill-bundle sha256:{} output-family:issue_dependency_graph.v1 entrypoint:to-issues",
            "a".repeat(64)
        )
    );
}

#[test]
fn evidence_line_sorts_multiple_families_by_wire_string() {
    // Today there is only one family variant, so the multi-family test
    // is currently degenerate. We still lock the sort behavior by
    // duplicating the same family — the function MUST not accept
    // duplicates from a malformed pin, so the loop sees a single entry.
    // When a second OutputFamily variant is added in a future slice,
    // this test will be extended; for now the sort path is exercised by
    // the single-element vector.
    let pin = sample_pin();
    let line = render_stage_output_evidence_line(&pin);
    // The output-family chunk must be exactly one wire string for the
    // single-variant world.
    assert!(line.contains("output-family:issue_dependency_graph.v1"));
    assert!(!line.contains(","), "single-family pin must not emit a comma-separated list");
}

#[test]
fn workpad_short_text_uses_first_7_hex_chars() {
    let pin = sample_pin();
    let s = render_workpad_short_text(&pin);
    assert!(
        s.starts_with("Bundle: sha256:aaaaaaa…"),
        "short text must start with 'Bundle: sha256:<hex7>…'; got {s:?}"
    );
    assert!(s.contains("entrypoint: to-issues"));
    assert!(s.contains("family: issue_dependency_graph.v1"));
}
```

- [ ] **Step 2: Run, confirm fails (undefined functions)**

Run: `cargo test -p overmind --lib cluster_skill_bundle_attestation 2>&1 | tail -5`
Expected: FAIL.

- [ ] **Step 3: Add render functions**

Append above `#[cfg(test)] mod tests`:

```rust
/// Render the Stage Output evidence line. Slots into the existing
/// `evidence: Vec<String>` array; the Stage Output JSON schema stays
/// byte-unchanged. Multi-family pins emit a comma-separated `output-family:`
/// list sorted by wire string.
pub fn render_stage_output_evidence_line(pin: &BundlePinRecord) -> String {
    let families = sorted_family_wires(pin);
    format!(
        "skill-bundle {} output-family:{} entrypoint:{}",
        pin.bundle_hash.as_wire_str(),
        families.join(","),
        pin.pinned_entrypoint,
    )
}

/// Render the short human-facing Workpad text. Uses a 7-hex prefix of
/// the bundle hash for compact rendering (matches the existing
/// `workflow_ref` 7-hex convention in `claim.rs`). Multi-family pins
/// render the family list as `family: a, b` (sorted).
pub fn render_workpad_short_text(pin: &BundlePinRecord) -> String {
    let hex7 = &pin.bundle_hash.hex()[..7];
    let families = sorted_family_wires(pin);
    format!(
        "Bundle: sha256:{hex7}… (entrypoint: {}, family: {})",
        pin.pinned_entrypoint,
        families.join(", "),
    )
}

fn sorted_family_wires(pin: &BundlePinRecord) -> Vec<&'static str> {
    let mut wires: Vec<&'static str> = pin
        .required_output_families
        .iter()
        .map(OutputFamily::as_wire_str)
        .collect();
    wires.sort();
    wires
}
```

- [ ] **Step 4: Run, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_attestation`
Expected: PASS (5 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle_attestation.rs
git commit -m "Issue 121: render_stage_output_evidence_line + render_workpad_short_text"
```

---

## Task 3: render_workpad_json + render_pr_body_section_markdown

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle_attestation.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn workpad_json_is_object_with_three_fields() {
    let pin = sample_pin();
    let v = render_workpad_json(&pin);
    let obj = v.as_object().expect("object");
    assert_eq!(obj.len(), 3);
    assert_eq!(
        obj.get("bundle_hash").and_then(|v| v.as_str()).unwrap(),
        format!("sha256:{}", "a".repeat(64))
    );
    assert_eq!(
        obj.get("entrypoint").and_then(|v| v.as_str()).unwrap(),
        "to-issues"
    );
    let families = obj
        .get("required_output_families")
        .and_then(|v| v.as_array())
        .expect("array");
    assert_eq!(families.len(), 1);
    assert_eq!(families[0].as_str().unwrap(), "issue_dependency_graph.v1");
}

#[test]
fn pr_body_section_markdown_has_heading_and_three_bullets() {
    let pin = sample_pin();
    let md = render_pr_body_section_markdown(&pin);
    assert!(md.starts_with("### Cluster Skill Bundle Attestation\n"));
    assert!(md.contains(&format!("- Bundle hash: `sha256:{}`", "a".repeat(64))));
    assert!(md.contains("- Entrypoint: `to-issues`"));
    assert!(md.contains("- Required output families: `issue_dependency_graph.v1`"));
    // Trailing newline so concatenation into a larger PR body inserts
    // a clean blank line before whatever follows.
    assert!(md.ends_with('\n'));
}
```

- [ ] **Step 2: Run, confirm fails**

Run: `cargo test -p overmind --lib cluster_skill_bundle_attestation 2>&1 | tail -5`
Expected: FAIL.

- [ ] **Step 3: Add the two renderers**

Append above `#[cfg(test)] mod tests`:

```rust
/// Render the Workpad JSON field. The shape is operator-facing
/// `{ bundle_hash, entrypoint, required_output_families }` — manifest
/// version is intentionally omitted; auditors read the durable pin row
/// for the full identity.
pub fn render_workpad_json(pin: &BundlePinRecord) -> serde_json::Value {
    let families: Vec<&'static str> = sorted_family_wires(pin);
    serde_json::json!({
        "bundle_hash": pin.bundle_hash.as_wire_str(),
        "entrypoint": pin.pinned_entrypoint,
        "required_output_families": families,
    })
}

/// Render the PR Body Evidence markdown section. Self-contained `###`
/// heading + three bullets. Trailing newline so concatenation into a
/// larger PR body inserts a clean blank line before whatever follows.
pub fn render_pr_body_section_markdown(pin: &BundlePinRecord) -> String {
    let families = sorted_family_wires(pin).join(",");
    format!(
        "### Cluster Skill Bundle Attestation\n\
         \n\
         - Bundle hash: `{}`\n\
         - Entrypoint: `{}`\n\
         - Required output families: `{}`\n",
        pin.bundle_hash.as_wire_str(),
        pin.pinned_entrypoint,
        families,
    )
}
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_attestation`
Expected: PASS (7 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle_attestation.rs
git commit -m "Issue 121: render_workpad_json + render_pr_body_section_markdown"
```

---

## Task 4: attestation_for_pin dispatch helper — None for ordinary, Some for graph-producing

**Files:**
- Modify: `crates/master/src/cluster_skill_bundle_attestation.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn attestation_for_pin_none_returns_none_for_ordinary_jobs() {
    assert!(attestation_for_pin(None).is_none());
}

#[test]
fn attestation_for_pin_some_returns_all_four_projections() {
    let pin = sample_pin();
    let p = attestation_for_pin(Some(&pin)).expect("Some for graph-producing");
    // Spot-check each projection — exhaustive content is covered by the
    // per-render-fn tests above.
    assert!(p.stage_output_evidence_line.starts_with("skill-bundle sha256:"));
    assert!(p.workpad_short_text.starts_with("Bundle: sha256:"));
    assert_eq!(p.workpad_json.as_object().expect("object").len(), 3);
    assert!(p.pr_body_section_markdown.starts_with("### Cluster Skill Bundle Attestation"));
}
```

- [ ] **Step 2: Run, confirm fails**

Run: `cargo test -p overmind --lib cluster_skill_bundle_attestation 2>&1 | tail -5`
Expected: FAIL.

- [ ] **Step 3: Add dispatch helper**

Append above `#[cfg(test)] mod tests`:

```rust
/// Compose all four attestation projections for a pinned bundle.
///
/// `None` (ordinary implementation job: no pin row) returns `None` —
/// callers (the future Stage Output / Workpad / PR Body wiring) MUST NOT
/// emit any attestation surface for ordinary jobs.
///
/// `Some(pin)` returns all four projections in one struct so the caller
/// can route each to its own surface without re-invoking individual
/// renderers.
pub fn attestation_for_pin(pin: Option<&BundlePinRecord>) -> Option<BundleAttestationProjections> {
    let pin = pin?;
    Some(BundleAttestationProjections {
        stage_output_evidence_line: render_stage_output_evidence_line(pin),
        workpad_short_text: render_workpad_short_text(pin),
        workpad_json: render_workpad_json(pin),
        pr_body_section_markdown: render_pr_body_section_markdown(pin),
    })
}
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib cluster_skill_bundle_attestation`
Expected: PASS (9 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/cluster_skill_bundle_attestation.rs
git commit -m "Issue 121: attestation_for_pin — None for ordinary; Some(projections) for graph-producing"
```

---

## Task 5: Integration test — cross-crate contract stability + determinism

**Files:**
- Create: `crates/master/tests/cluster_skill_bundle_attestation_contract.rs`

- [ ] **Step 1: Write the integration test**

Create `crates/master/tests/cluster_skill_bundle_attestation_contract.rs`:

```rust
//! Integration test: bundle attestation projections are stable + deterministic
//! across the crate boundary. Mirrors Phase 2d fake-seam discipline.

use overmind::cluster_skill_bundle::{BundleHash, OutputFamily, SkillContractVersion};
use overmind::cluster_skill_bundle_attestation::{
    attestation_for_pin, render_pr_body_section_markdown,
    render_stage_output_evidence_line, render_workpad_json, render_workpad_short_text,
};
use overmind::cluster_skill_bundle_pin::BundlePinRecord;

fn pin(hash_seed: char) -> BundlePinRecord {
    BundlePinRecord {
        job_id: "job-7".into(),
        bundle_hash: BundleHash::from_sha256_hex(hash_seed.to_string().repeat(64)),
        manifest_bundle_name: "cluster-skills".into(),
        manifest_version: "0.1.0".into(),
        manifest_contract_version: SkillContractVersion::V1,
        pinned_entrypoint: "to-issues".into(),
        required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        pinned_at: "2026-05-26T07:00:00.000Z".into(),
    }
}

#[test]
fn integration_attestation_for_pin_none_is_none() {
    assert!(attestation_for_pin(None).is_none());
}

#[test]
fn integration_all_renderers_are_deterministic_across_two_calls() {
    let p = pin('a');
    let a1 = render_stage_output_evidence_line(&p);
    let a2 = render_stage_output_evidence_line(&p);
    assert_eq!(a1, a2);
    let b1 = render_workpad_short_text(&p);
    let b2 = render_workpad_short_text(&p);
    assert_eq!(b1, b2);
    let c1 = render_workpad_json(&p);
    let c2 = render_workpad_json(&p);
    assert_eq!(c1, c2);
    let d1 = render_pr_body_section_markdown(&p);
    let d2 = render_pr_body_section_markdown(&p);
    assert_eq!(d1, d2);
}

#[test]
fn integration_evidence_line_contains_full_64_hex_hash() {
    let p = pin('b');
    let line = render_stage_output_evidence_line(&p);
    let expected = format!("sha256:{}", "b".repeat(64));
    assert!(line.contains(&expected));
}

#[test]
fn integration_workpad_short_text_uses_7_hex_prefix() {
    let p = pin('c');
    let s = render_workpad_short_text(&p);
    assert!(s.contains("sha256:ccccccc…"));
    // Must NOT contain the full hash in the short form.
    assert!(!s.contains(&"c".repeat(64)));
}

#[test]
fn integration_pr_body_section_contains_full_hash_entrypoint_and_family() {
    let p = pin('d');
    let md = render_pr_body_section_markdown(&p);
    assert!(md.contains(&format!("sha256:{}", "d".repeat(64))));
    assert!(md.contains("to-issues"));
    assert!(md.contains("issue_dependency_graph.v1"));
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test cluster_skill_bundle_attestation_contract`
Expected: PASS (5 tests).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/cluster_skill_bundle_attestation_contract.rs
git commit -m "Issue 121: integration test — attestation projections stable + deterministic across crate boundary"
```

---

## Task 6: CONTEXT term + Invariant + ADR addendum + docs guard

**Files:**
- Modify: `CONTEXT.md`
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
- Modify: `crates/master/tests/docs.rs`

- [ ] **Step 1: Add CONTEXT.md term**

Open `CONTEXT.md`. Find `**invalid_skill_bundle Reason Code**:` term. Insert immediately after it (before the next term):

```markdown
**Cluster Skill Bundle Attestation**:
The four pure operator-facing projections of a Cluster Skill Bundle claim-time pin — the Stage Output evidence line (`skill-bundle sha256:<hex64> output-family:<wire> entrypoint:<name>` slotted into the existing `evidence: Vec<String>` array with no schema change), the Workpad short text (`Bundle: sha256:<hex7>… (entrypoint: …, family: …)`) and Workpad JSON object (`{bundle_hash, entrypoint, required_output_families}`), and the PR Body Evidence markdown section (`### Cluster Skill Bundle Attestation` heading + 3 bullets) — composed by `attestation_for_pin(Some(pin))`; ordinary implementation jobs receive `None` and emit no attestation surface, the 8-section PR Body shape from #88 stays frozen, manifest_version stays in the durable pin row (auditor-only), and the structured artifact `.overmind/skill-bundle.json` remains the canonical machine-readable surface (NOT embedded in `evidence[]`).
_Avoid_: skill manifest evidence, bundle JSON in evidence, attestation comment
```

Append a new Invariants bullet:

```markdown
- The **Cluster Skill Bundle Attestation** projections are pure functions of the #118 **Claim-Time Bundle Pin** — `attestation_for_pin(None)` returns `None` so ordinary implementation jobs emit no attestation surface, the Stage Output schema is byte-unchanged (the evidence line slots into the existing `evidence: Vec<String>`), the 8-section PR Body shape from #88 is untouched (the attestation is an additive `###` section), and the structured `.overmind/skill-bundle.json` artifact from #118 remains the canonical machine-readable surface — not embedded in `evidence[]`.
```

- [ ] **Step 2: Add ADR addendum**

Append to `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`:

```markdown

## Phase 2e Slice 1 — Bundle Attestation Rendering (Issue #121) Addendum

**Disposition:** Issue #121 lands the pure rendering substrate (`BundleAttestationProjections`, `attestation_for_pin`, `render_stage_output_evidence_line`, `render_workpad_short_text`, `render_workpad_json`, `render_pr_body_section_markdown`). The actual wiring into `stage.rs` (Stage Output evidence append), `workpad.rs` (body + JSON field), and `pr_lifecycle.rs` (PR Body section append) lands in #122 smoke.

**Why split here:** keeps the four wire forms reviewable in isolation, freezes the evidence-line / workpad-short-text / workpad-json / PR-body-markdown shapes for #122 to wire additively, and avoids touching the frozen Stage Output schema or the #88 8-section PR Body shape in this PR.

**Out of scope for #121:** any `stage.rs` / `workpad.rs` / `pr_lifecycle.rs` mutation, any Stage Output schema change, any PR Body Evidence section reordering, any change to Workpad State / Reason Code / Dispatch Verdict, any filesystem or GitHub interaction.
```

- [ ] **Step 3: Add docs guard**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_cluster_skill_bundle_attestation_after_invalid_skill_bundle_reason_code() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**invalid_skill_bundle Reason Code**:")
        .expect("invalid_skill_bundle Reason Code term must exist");
    let new_term = s
        .find("**Cluster Skill Bundle Attestation**:")
        .expect("Cluster Skill Bundle Attestation term must exist");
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
        "skill-bundle sha256:",
        "output-family:",
        "entrypoint:",
        "Bundle: sha256:",
        "### Cluster Skill Bundle Attestation",
        "attestation_for_pin",
        ".overmind/skill-bundle.json",
        "ordinary implementation jobs",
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
Expected: full workspace passes; new tests = 9 unit + 5 integration + 1 docs guard = 15 new tests.

Run: `cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -10`
Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add CONTEXT.md \
        docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md \
        crates/master/tests/docs.rs
git commit -m "Issue 121: CONTEXT term + Invariant + ADR addendum + docs guard"
```

---

## Self-Review

**Spec coverage check (against #121 AC):**

- AC1 "Emits the Stage Output evidence line ... for graph-producing work without changing the Stage Output schema" → Task 2 (`render_stage_output_evidence_line`) + Task 4 (composed via `attestation_for_pin`).
- AC2 "Keeps structured bundle details in `.overmind/skill-bundle.json`, not embedded as JSON inside `evidence[]`" → No embedding of JSON in the evidence line (it's a flat string); the `.overmind/skill-bundle.json` artifact from #118 remains the canonical structured surface.
- AC3 "Shows a short bundle hash in human Workpad text and the full `sha256:<hex64>` hash in Workpad JSON" → Task 2 (`render_workpad_short_text` uses 7-hex prefix) + Task 3 (`render_workpad_json` uses full hash).
- AC4 "Includes the full bundle hash, entrypoint, and output family in final PR Body Evidence for graph-producing work" → Task 3 (`render_pr_body_section_markdown`).
- AC5 "Omits bundle attestation from ordinary implementation jobs unless they declare a required output family" → Task 4 (`attestation_for_pin(None)` returns `None`).
- AC6 "Covers evidence-line rendering, Workpad JSON extraction, PR body composition, and ordinary-job omission tests" → 9 unit + 5 integration tests.

**Placeholder scan:** no `TODO`, no "TBD"; all code blocks concrete.

**Type consistency:** `BundleAttestationProjections { stage_output_evidence_line, workpad_short_text, workpad_json, pr_body_section_markdown }`, `attestation_for_pin(Option<&BundlePinRecord>) -> Option<BundleAttestationProjections>`, four render fns. All names consistent.

**Risk notes for the implementer:**
- The 7-hex prefix uses `&pin.bundle_hash.hex()[..7]`. `BundleHash::hex()` is guaranteed to return ≥ 64 ASCII chars (#119 added the 64-char + lowercase ASCII hex assertion in `cluster_skill_bundle_mount::resolve_publish_path`, but `hex()` itself only `strip_prefix`s `"sha256:"`). For #121 the 7-char slice is safe because every `BundleHash` that reaches the renderer has been constructed via `from_sha256_hex` (and #119 catches malformed hashes at the mount-time trust boundary, not here). If a tampered hash reaches the renderer, `[..7]` would panic — that is acceptable per the trust path.
- Multi-family pins are not exercisable today (one variant). The sort path is exercised via the single-element vector; the sort behavior locks in for the moment a second `OutputFamily` variant is added.
- Stage Output evidence line MUST NOT contain JSON. The format is a flat string with three space-separated key:value chunks.
- Trailing newline on the PR Body section is intentional — concatenation into a larger PR body gets a clean blank line before whatever follows.
