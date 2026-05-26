# Graph-Producing Issue Detection Preflight Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land the pure persisted-issue-body preflight for Phase 2e Slice 1.2 — parse a strict `## Required Output Families` section from a GitHub issue body, classify the issue as `Ordinary` or `GraphProducing` (with the parsed `OutputFamily` set), and fail closed on unknown families, malformed bullets, duplicate entries, or any prose-style dependency form.

**Architecture:** New self-contained module `crates/master/src/graph_producing_preflight.rs`. Pure functions only — no GitHub API, no DB, no labels, no title, no comment inspection. Reuses the closed `OutputFamily` enum and its `as_wire_str()` helper from `cluster_skill_bundle` (#116). Issue body is the sole input; labels / title / comments / NL inference are explicitly out of contract. Strictly additive — no changes to dispatcher, Workpad, Reason Code, or Dispatch Verdict surfaces.

**Tech Stack:** Rust 2021, serde (derives), no regex needed (line-by-line scan is sufficient for the strict bullet grammar).

---

## File Structure

- Create: `crates/master/src/graph_producing_preflight.rs` — closed types + pure `classify_issue_body` + `#[cfg(test)]` unit tests.
- Modify: `crates/master/src/lib.rs` — register `pub mod graph_producing_preflight;` alphabetically (after `follow_up_validation`, before `heartbeat`).
- Modify: `CONTEXT.md` — new `**Required Output Families Section**` term (after `**Cluster Skill Bundle Manifest**`, before `**Duplicate-Dispatch Guard**`) + Invariants bullet.
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 1 — Graph-Producing Preflight (Issue #117) Addendum`.
- Modify: `crates/master/tests/docs.rs` — add one position-anchored docs guard test.

---

## Section grammar (frozen by this slice)

The strict shape of the `Required Output Families` section is:

```text
## Required Output Families

- issue_dependency_graph.v1
```

Rules:
- Heading must be `## Required Output Families` exactly (no trailing punctuation, leading/trailing whitespace allowed on the line).
- Section body is the lines between the heading and the next heading (`#` at column 0) or end of file.
- Each non-blank, non-comment line in the section body MUST be a bullet of the form `- <wire_string>` (a single `- ` prefix; no nested bullets, no trailing whitespace on the wire string after trim).
- Wire strings must be exact matches against `OutputFamily::as_wire_str()` values; unknown wire strings fail closed.
- Empty section body (heading present, zero bullets) fails closed as `SectionMalformed("required output families section has no entries")`.
- Absence of the heading → classification is `Ordinary` (no bundle required).
- Duplicate wire strings within the section fail closed as `DuplicateFamily`.
- Any bullet not matching `- <wire>` (e.g. `* foo`, `1. foo`, `- foo bar`, `- `, indented `  - foo`) fails closed as `SectionMalformed`.
- Any prose/free-text content between bullets (e.g. a paragraph or note) is silently ignored ONLY if it is a blank line. Anything else fails closed.

---

## Task 1: Module skeleton + closed types

**Files:**
- Create: `crates/master/src/graph_producing_preflight.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add module declaration in lib.rs**

In `crates/master/src/lib.rs`, insert `pub mod graph_producing_preflight;` alphabetically after `follow_up_validation` and before `heartbeat`.

- [ ] **Step 2: Write the failing test for closed enum surface**

Create `crates/master/src/graph_producing_preflight.rs`:

```rust
//! Phase 2e Slice 1 (#117) Graph-Producing Issue Detection Preflight.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — Graph-Producing Preflight addendum.
//!
//! Pure parser: reads the persisted issue body, returns a closed
//! [`GraphProducingClassification`] (Ordinary or GraphProducing). No I/O,
//! no labels, no title, no comment inspection.

use crate::cluster_skill_bundle::OutputFamily;
use serde::{Deserialize, Serialize};

/// Closed classification produced by [`classify_issue_body`].
///
/// `Ordinary` issues take the existing Phase 2 dispatch path with no
/// Cluster Skill Bundle requirement. `GraphProducing` issues require the
/// claim-time bundle pin + container mount + attestation slices (#118+).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GraphProducingClassification {
    Ordinary,
    GraphProducing { families: Vec<OutputFamily> },
}

/// Typed parse failure reasons surfaced to the master preflight.
///
/// All variants are fail-closed: a graph-producing issue with an
/// unparseable section MUST NOT silently fall through to ordinary
/// dispatch — the master is expected to map any [`RequiredOutputFamiliesParseError`]
/// to operator-attention output (the dispatch-block reason itself lands
/// in #120 as `invalid_skill_bundle` — preflight failures here are a
/// distinct issue-shape problem reported on the Workpad).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequiredOutputFamiliesParseError {
    SectionMalformed(String),
    UnknownFamily(String),
    DuplicateFamily(String),
}

impl RequiredOutputFamiliesParseError {
    pub fn display(&self) -> String {
        match self {
            Self::SectionMalformed(reason) => {
                format!("required output families section malformed: {reason}")
            }
            Self::UnknownFamily(wire) => {
                format!("required output families: unknown family `{wire}`")
            }
            Self::DuplicateFamily(wire) => {
                format!("required output families: duplicate entry `{wire}`")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_serde_round_trips() {
        let ordinary = GraphProducingClassification::Ordinary;
        let graph = GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        };
        let a = serde_json::to_string(&ordinary).expect("ser");
        let b = serde_json::to_string(&graph).expect("ser");
        assert!(a.contains("Ordinary"));
        assert!(b.contains("GraphProducing"));
        assert!(b.contains("issue_dependency_graph.v1"));
        let ra: GraphProducingClassification = serde_json::from_str(&a).expect("de");
        let rb: GraphProducingClassification = serde_json::from_str(&b).expect("de");
        assert_eq!(ra, ordinary);
        assert_eq!(rb, graph);
    }

    #[test]
    fn parse_error_display_lines_are_operator_facing() {
        let e1 = RequiredOutputFamiliesParseError::UnknownFamily("foo.v1".into());
        let e2 = RequiredOutputFamiliesParseError::DuplicateFamily("issue_dependency_graph.v1".into());
        let e3 = RequiredOutputFamiliesParseError::SectionMalformed("empty bullet".into());
        assert!(e1.display().contains("unknown family"));
        assert!(e2.display().contains("duplicate entry"));
        assert!(e3.display().contains("malformed"));
    }
}
```

- [ ] **Step 3: Run tests, confirm pass**

Run: `cargo test -p overmind --lib graph_producing_preflight`
Expected: PASS (2 tests).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/graph_producing_preflight.rs
git commit -m "Issue 117: graph_producing_preflight module skeleton + closed types"
```

---

## Task 2: classify_issue_body — section-absent → Ordinary; valid single family → GraphProducing

**Files:**
- Modify: `crates/master/src/graph_producing_preflight.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn classify_returns_ordinary_when_section_absent() {
    let body = "## Parent\n\n#113\n\n## What to build\n\nSome work.\n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::Ordinary,
    );
}

#[test]
fn classify_returns_ordinary_for_empty_body() {
    assert_eq!(
        classify_issue_body("").expect("ok"),
        GraphProducingClassification::Ordinary,
    );
}

#[test]
fn classify_returns_graph_producing_for_single_valid_family() {
    let body = r#"## Parent

#113

## Required Output Families

- issue_dependency_graph.v1

## Acceptance criteria

- [ ] something
"#;
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        },
    );
}

#[test]
fn classify_accepts_section_at_end_of_body() {
    let body = "## Parent\n\n#113\n\n## Required Output Families\n\n- issue_dependency_graph.v1\n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        },
    );
}

#[test]
fn classify_is_insensitive_to_trailing_whitespace_on_bullet() {
    let body = "## Required Output Families\n\n- issue_dependency_graph.v1   \n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        },
    );
}
```

- [ ] **Step 2: Run, confirm fails (undefined function)**

Run: `cargo test -p overmind --lib graph_producing_preflight 2>&1 | tail -5`
Expected: FAIL "cannot find function `classify_issue_body`".

- [ ] **Step 3: Add classify_issue_body + helpers**

Append above `#[cfg(test)] mod tests`:

```rust
/// Parse the persisted issue body and return a closed classification.
///
/// See the module-level documentation for the strict section grammar.
pub fn classify_issue_body(
    body: &str,
) -> Result<GraphProducingClassification, RequiredOutputFamiliesParseError> {
    let Some(section_body) = extract_required_output_families_section(body) else {
        return Ok(GraphProducingClassification::Ordinary);
    };
    let families = parse_section_bullets(section_body)?;
    if families.is_empty() {
        return Err(RequiredOutputFamiliesParseError::SectionMalformed(
            "required output families section has no entries".into(),
        ));
    }
    Ok(GraphProducingClassification::GraphProducing { families })
}

const SECTION_HEADING: &str = "## Required Output Families";

fn extract_required_output_families_section(body: &str) -> Option<&str> {
    let mut lines = body.lines().enumerate();
    let mut start_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    let mut byte_cursor: usize = 0;

    // Pre-compute line byte offsets to allow slicing without re-scanning.
    let line_offsets: Vec<usize> = std::iter::once(0)
        .chain(body.match_indices('\n').map(|(i, _)| i + 1))
        .collect();

    while let Some((idx, raw)) = lines.next() {
        let trimmed = raw.trim_end_matches([' ', '\t']);
        if start_byte.is_none() {
            if trimmed.trim_start() == SECTION_HEADING {
                start_byte = Some(line_offsets.get(idx + 1).copied().unwrap_or(body.len()));
            }
            continue;
        }
        if trimmed.starts_with('#') {
            end_byte = Some(line_offsets[idx]);
            break;
        }
        byte_cursor = line_offsets.get(idx + 1).copied().unwrap_or(body.len());
    }

    start_byte.map(|s| {
        let e = end_byte.unwrap_or(byte_cursor).max(s);
        &body[s..e]
    })
}

fn parse_section_bullets(
    section: &str,
) -> Result<Vec<OutputFamily>, RequiredOutputFamiliesParseError> {
    let mut out: Vec<OutputFamily> = Vec::new();
    for raw in section.lines() {
        let line = raw.trim_end_matches([' ', '\t']);
        if line.trim().is_empty() {
            continue;
        }
        let wire = parse_bullet_line(line)?;
        let family = resolve_output_family(wire)?;
        if out.contains(&family) {
            return Err(RequiredOutputFamiliesParseError::DuplicateFamily(wire.to_string()));
        }
        out.push(family);
    }
    Ok(out)
}

fn parse_bullet_line(line: &str) -> Result<&str, RequiredOutputFamiliesParseError> {
    // Strict: exactly "- " prefix at column 0, then the wire string.
    let rest = line
        .strip_prefix("- ")
        .ok_or_else(|| {
            RequiredOutputFamiliesParseError::SectionMalformed(format!(
                "expected `- <wire>` bullet, got: {line:?}"
            ))
        })?;
    let wire = rest.trim();
    if wire.is_empty() {
        return Err(RequiredOutputFamiliesParseError::SectionMalformed(
            "empty bullet entry".into(),
        ));
    }
    if wire.contains(char::is_whitespace) {
        return Err(RequiredOutputFamiliesParseError::SectionMalformed(format!(
            "bullet wire string contains whitespace: {wire:?}"
        )));
    }
    Ok(wire)
}

fn resolve_output_family(wire: &str) -> Result<OutputFamily, RequiredOutputFamiliesParseError> {
    // Reverse lookup against the closed enum. Add new families here as
    // [`OutputFamily`] gains variants.
    let candidates: &[OutputFamily] = &[OutputFamily::IssueDependencyGraphV1];
    candidates
        .iter()
        .copied()
        .find(|f| f.as_wire_str() == wire)
        .ok_or_else(|| RequiredOutputFamiliesParseError::UnknownFamily(wire.to_string()))
}
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test -p overmind --lib graph_producing_preflight`
Expected: PASS (7 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/graph_producing_preflight.rs
git commit -m "Issue 117: classify_issue_body — section-absent → Ordinary; valid family → GraphProducing"
```

---

## Task 3: Fail-closed cases — unknown family, duplicate entry, malformed bullets, empty section

**Files:**
- Modify: `crates/master/src/graph_producing_preflight.rs`

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn classify_rejects_unknown_family() {
    let body = "## Required Output Families\n\n- foo.v1\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::UnknownFamily(ref s) if s == "foo.v1"));
}

#[test]
fn classify_rejects_duplicate_family() {
    let body = "## Required Output Families\n\n- issue_dependency_graph.v1\n- issue_dependency_graph.v1\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::DuplicateFamily(ref s) if s == "issue_dependency_graph.v1"));
}

#[test]
fn classify_rejects_empty_section() {
    let body = "## Required Output Families\n\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::SectionMalformed(ref s) if s.contains("no entries")));
}

#[test]
fn classify_rejects_non_dash_bullet_prefix() {
    let body = "## Required Output Families\n\n* issue_dependency_graph.v1\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::SectionMalformed(_)));
}

#[test]
fn classify_rejects_numbered_list() {
    let body = "## Required Output Families\n\n1. issue_dependency_graph.v1\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::SectionMalformed(_)));
}

#[test]
fn classify_rejects_indented_bullet() {
    let body = "## Required Output Families\n\n  - issue_dependency_graph.v1\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::SectionMalformed(_)));
}

#[test]
fn classify_rejects_bullet_with_extra_words() {
    let body = "## Required Output Families\n\n- issue_dependency_graph.v1 extra\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::SectionMalformed(_)));
}

#[test]
fn classify_rejects_empty_bullet() {
    let body = "## Required Output Families\n\n- \n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::SectionMalformed(_)));
}

#[test]
fn classify_rejects_prose_line_inside_section() {
    let body = "## Required Output Families\n\nThis section requires:\n- issue_dependency_graph.v1\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::SectionMalformed(_)));
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --lib graph_producing_preflight`
Expected: PASS (16 tests). All fail-closed cases are already covered by the helpers from Task 2; no implementation change required — these tests verify the existing behavior.

If any test fails, halt with the failing test name + the actual error variant; do NOT change implementation without controller approval (the helpers in Task 2 are designed to produce these specific outcomes).

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/graph_producing_preflight.rs
git commit -m "Issue 117: fail-closed tests — unknown / duplicate / malformed / empty / prose / numbered / indented"
```

---

## Task 4: Body source contract tests — labels / title / comments are NEVER read

**Files:**
- Modify: `crates/master/src/graph_producing_preflight.rs`

The AC says: "Uses persisted issue body content, not labels, issue title, comments, or natural-language inference." This is enforced *structurally* by the function signature (`classify_issue_body(body: &str)` — there is no other input). We still add discriminating tests that lock the source contract by demonstrating that information outside the body cannot influence the result.

- [ ] **Step 1: Write failing tests**

Append to `#[cfg(test)] mod tests`:

```rust
#[test]
fn classify_ignores_title_like_first_line() {
    // A body whose first line LOOKS like a title — but the function does
    // not treat any line as a title. Section detection still requires the
    // canonical `## Required Output Families` heading.
    let body = "Required Output Families\n\n- issue_dependency_graph.v1\n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::Ordinary,
        "a plain-text 'Required Output Families' line (no `## ` prefix) must not trigger graph classification"
    );
}

#[test]
fn classify_rejects_section_inside_code_fence_via_closing_backticks() {
    // This slice does NOT special-case fenced code blocks. A `## Required
    // Output Families` heading inside a code fence still triggers section
    // detection (no fence-aware skipping), but the closing ``` line is
    // neither a `#` heading (so it does not terminate the section) nor a
    // valid `- <wire>` bullet — the strict grammar fails closed.
    //
    // Operator contract: keep the section unfenced. The test locks in
    // that wrapping the section in a code fence produces a typed
    // SectionMalformed rather than degrading to a silent classification.
    let body = "```\n## Required Output Families\n\n- issue_dependency_graph.v1\n```\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(
        matches!(err, RequiredOutputFamiliesParseError::SectionMalformed(_)),
        "closing ``` inside the section body must fail closed; got {err:?}"
    );
}

#[test]
fn classify_first_matching_heading_wins() {
    // Two `## Required Output Families` headings is an authoring bug; the
    // first one defines the section, the second is treated as a new
    // heading that terminates the first section's body.
    let body = "## Required Output Families\n\n- issue_dependency_graph.v1\n\n## Required Output Families\n\n- issue_dependency_graph.v1\n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        },
        "second heading terminates the first section; second body is ignored"
    );
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --lib graph_producing_preflight`
Expected: PASS (19 tests). If the fenced-code-block test fails (because the implementer chose a different stance), discuss with the controller before changing the test — this is a deliberate contract decision.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/graph_producing_preflight.rs
git commit -m "Issue 117: source-contract tests — plain title line ignored; first heading wins"
```

---

## Task 5: Integration test crossing crate boundary

**Files:**
- Create: `crates/master/tests/graph_producing_preflight_contract.rs`

- [ ] **Step 1: Write the integration test**

Create `crates/master/tests/graph_producing_preflight_contract.rs`:

```rust
//! Integration test: the public preflight contract is stable across the
//! crate boundary. Mirrors the Phase 2d fake-seam discipline used by
//! `cluster_skill_bundle_hash_determinism`.

use overmind::cluster_skill_bundle::OutputFamily;
use overmind::graph_producing_preflight::{
    classify_issue_body, GraphProducingClassification, RequiredOutputFamiliesParseError,
};

#[test]
fn integration_ordinary_when_section_absent() {
    let body = "## Parent\n\n#113\n\n## What to build\n\nSome work.\n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::Ordinary,
    );
}

#[test]
fn integration_graph_producing_when_section_valid() {
    let body = "## Required Output Families\n\n- issue_dependency_graph.v1\n";
    assert_eq!(
        classify_issue_body(body).expect("ok"),
        GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        },
    );
}

#[test]
fn integration_fails_closed_on_unknown_family() {
    let body = "## Required Output Families\n\n- some.future.family.v9\n";
    let err = classify_issue_body(body).unwrap_err();
    assert!(matches!(err, RequiredOutputFamiliesParseError::UnknownFamily(_)));
}
```

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test -p overmind --test graph_producing_preflight_contract`
Expected: PASS (3 tests).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/graph_producing_preflight_contract.rs
git commit -m "Issue 117: integration test — preflight contract across crate boundary"
```

---

## Task 6: CONTEXT.md term + Invariants bullet + ADR addendum + docs guard

**Files:**
- Modify: `CONTEXT.md`
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
- Modify: `crates/master/tests/docs.rs`

- [ ] **Step 1: Add CONTEXT.md term**

Open `CONTEXT.md`. Find the existing `**Cluster Skill Bundle Manifest**:` term. Insert immediately after it (before the next term):

```markdown
**Required Output Families Section**:
The strict, canonical `## Required Output Families` block parsed from a persisted GitHub issue body that declares which output families a slice must produce; each non-blank line is a `- <wire_string>` bullet against `OutputFamily::as_wire_str()`, the master pure-parses it via `classify_issue_body` into a closed `GraphProducingClassification::Ordinary` or `GraphProducingClassification::GraphProducing { families }` outcome, and unknown / duplicate / malformed / numbered / indented / prose-style entries fail closed via typed `RequiredOutputFamiliesParseError` rather than degrading to ordinary dispatch. Labels, issue title, comments, and natural-language prose are explicitly out of scope — the body is the sole source.
_Avoid_: required outputs label, prose dependency block, free-form output family
```

Find the existing Invariants section and append a new bullet (the test in Step 3 anchors on `**Required Output Families Section**` substring):

```markdown
- The `## Required Output Families` section in a persisted issue body is the sole input the master uses to classify a slice as graph-producing — labels, title, comments, and natural-language inference are ignored; an unknown wire string, duplicate entry, or non-canonical bullet produces a typed `RequiredOutputFamiliesParseError` instead of a silent ordinary-dispatch fallback.
```

- [ ] **Step 2: Add ADR addendum**

Open `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`. Append:

```markdown

## Phase 2e Slice 1 — Graph-Producing Preflight (Issue #117) Addendum

**Disposition:** Issue #117 lands the pure persisted-issue-body classifier only (`GraphProducingClassification`, `RequiredOutputFamiliesParseError`, `classify_issue_body`). Dispatch wiring lands in #120; bundle pinning + container mount + attestation in #118/#119/#121; smoke in #122.

**Why split here:** keeps the body grammar reviewable in isolation, freezes the `## Required Output Families` heading + strict bullet shape for #114 (Strict to-issues Dependency Contract) to reuse, and lets #120 build the `invalid_skill_bundle` preflight on top of a stable `Result<GraphProducingClassification, RequiredOutputFamiliesParseError>` shape.

**Out of scope for #117:** any dispatcher, Workpad State, Reason Code, or Dispatch Verdict change; any GitHub API read of comments / labels / title; any natural-language inference; any container or bundle wiring; cross-repo dependency parsing.
```

- [ ] **Step 3: Add docs guard test**

Open `crates/master/tests/docs.rs` and append (mirror the existing `context_defines_*_after_*` house style — relative `../../CONTEXT.md`, position anchors, body content checks):

```rust
#[test]
fn context_defines_required_output_families_section_after_cluster_skill_bundle_manifest() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Cluster Skill Bundle Manifest**:")
        .expect("Cluster Skill Bundle Manifest term must exist");
    let new_term = s
        .find("**Required Output Families Section**:")
        .expect("Required Output Families Section term must exist");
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
        "## Required Output Families",
        "classify_issue_body",
        "GraphProducingClassification::Ordinary",
        "GraphProducingClassification::GraphProducing",
        "RequiredOutputFamiliesParseError",
        "OutputFamily::as_wire_str",
        "labels",
        "comments",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}
```

- [ ] **Step 4: Run all gates**

Run: `cargo test -p overmind --test docs context_defines_required_output_families_section_after_cluster_skill_bundle_manifest`
Expected: PASS.

Run: `cargo test -p overmind 2>&1 | tail -10`
Expected: full workspace passes; new tests added: 19 unit + 3 integration + 1 docs guard = 23 new tests over the #116 baseline.

Run: `cargo clippy -p overmind --all-targets -- -D warnings 2>&1 | tail -10`
Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add CONTEXT.md \
        docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md \
        crates/master/tests/docs.rs
git commit -m "Issue 117: CONTEXT term + Invariant + ADR addendum + docs guard"
```

---

## Self-Review

**Spec coverage check (against #117 AC):**

- AC1 "Parses a strict `Required Output Families` issue-body section from the persisted GitHub issue body" → Task 2 (`extract_required_output_families_section` + `parse_section_bullets`) + Task 3 (strict-grammar fail-closed tests).
- AC2 "Classifies `issue_dependency_graph.v1` as graph-producing work that requires a Cluster Skill Bundle" → Task 2 (`resolve_output_family` reverse lookup against `OutputFamily::as_wire_str()` from #116, returns `GraphProducing { families: vec![IssueDependencyGraphV1] }`).
- AC3 "Treats absence of the section as ordinary implementation work with no bundle requirement" → Task 2 (`classify_returns_ordinary_when_section_absent`, `classify_returns_ordinary_for_empty_body`).
- AC4 "Rejects unknown or malformed output-family entries with a fail-closed operator-facing outcome" → Task 3 (`UnknownFamily`, `SectionMalformed` variants + `display()` operator-facing message).
- AC5 "Uses persisted issue body content, not labels, issue title, comments, or natural-language inference" → Task 4 (structural via signature + `classify_ignores_title_like_first_line` test).
- AC6 "Covers section absent, valid family, unknown family, malformed bullets, and duplicate entries in tests" → Tasks 2/3/4 (19 unit) + Task 5 (3 integration).

**Placeholder scan:** no `TODO`, no "TBD", no vague phrases; all code blocks complete; all expected test names spelled out.

**Type consistency:** `GraphProducingClassification { Ordinary, GraphProducing { families: Vec<OutputFamily> } }`, `RequiredOutputFamiliesParseError { SectionMalformed, UnknownFamily, DuplicateFamily }`, `classify_issue_body`, `extract_required_output_families_section`, `parse_section_bullets`, `parse_bullet_line`, `resolve_output_family`, constant `SECTION_HEADING` — used consistently across all tasks.

**Risk notes for the implementer:**
- Task 3 expects PASS without implementation changes — if a test fails, the helpers from Task 2 don't yet match the strict grammar, and the controller decides whether to tighten Task 2 or relax the test (DO NOT relax silently).
- The fenced-code-block test in Task 4 documents intentional strictness (operators must keep the section outside code fences). If the implementer disagrees, halt rather than rewrite.
- The reverse-lookup table in `resolve_output_family` is `&[OutputFamily::IssueDependencyGraphV1]` for now; future `OutputFamily` variants must be appended there — a follow-up slice or compile-time exhaustiveness check would close this gap, but YAGNI for #117.
- Use plain `str` ops, not regex — the bullet grammar is too narrow to need regex and dragging in `Regex` requires updating `Cargo.toml` (avoidable).
