# Issue #130 — Dependency Block Parser and Graph Classifier — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a pure parser + in-memory graph classifier for Phase 2e dependency-aware scheduling. The module reads persisted GitHub issue bodies, classifies roots / blocked / invalid graphs, exposes the closed `DependencyReasonCode` vocabulary from #114, and performs NO GitHub or DB mutation.

**Architecture:** A single new module `crates/master/src/dependency_graph.rs` modeled on the existing `graph_producing_preflight.rs` discipline (pure parser + closed enums + serde-stable wire strings + exhaustive unit tests). Two layers: (1) **block parser** — pulls a strict `## Blocked by` section out of a single issue body and returns `Vec<DependencyRef>` or a typed parse failure; (2) **graph classifier** — takes a map of `issue_number → (afk_slice_flag, parse_result)` and returns an `IssueDependencyClassification` per issue (root, depends-on-resolved upstream graph, invalid/untrusted graph) with the reason code that caused the verdict. Cycle and downstream-of-invalid-subgraph detection runs purely in memory using DFS. No GitHub source seam (that lands in #132), no labels (#131/#133), no dispatch wiring (#134), no smoke (#135).

**Tech Stack:** Rust 2021, no new workspace dependencies. Reuses the existing `closed_enum!` macro pattern (currently inlined in `dispatch.rs` line 17 — copy the macro literal into the new module rather than refactoring across crates; #131 may later promote it to a shared location). Tests use the standard `#[cfg(test)] mod tests` in-file pattern that the rest of the master crate uses.

**Parent PRD:** #114 (Phase 2e PRD: Strict to-issues Dependency Contract). All reason codes, resolution rules, and wire strings come from #114 verbatim.

**Out of scope (later slices):**
- Persisted GitHub source seam, body hash, durable resolution cache → #132
- Label decision engine (afk-slice ⇒ ready-for-agent / dependency-blocked / dependency-attention) → #131
- Closed-blocker resolution (open / completed / not_planned / duplicate) → #131 + #132 (the parser/classifier only sees the graph shape, not blocker close-state)
- GitHub label application + Dependency Attention comment → #133
- Dispatch preflight → #134
- CLI / smoke harness → #135

---

## File Structure

**Create:**
- `crates/master/src/dependency_graph.rs` — new module: `DependencyRef`, `DependencyBlockParseOutcome`, `DependencyReasonCode` closed enum, `parse_dependency_block`, `IssueDependencyClassification`, `classify_dependency_graph`. Includes in-file `#[cfg(test)] mod tests` covering the AC matrix.

**Modify:**
- `crates/master/src/lib.rs:23` — add `pub mod dependency_graph;` in alphabetical position (between `daemon` and `disk_build_cache_cleanup`). Match the existing one-line-per-module style.

**No modifications to:**
- `dispatch.rs` (`CandidateDisposition::DependencyUnresolved` stays as defensive fallback per PRD)
- `claim.rs`, `lane.rs`, `pr_lifecycle.rs`, `stage.rs`, Workpad schemas
- Any test file outside the new module (the in-file `#[cfg(test)] mod tests` is the only test surface for #130 — cross-crate integration tests land in #132+)
- `CONTEXT.md`, `docs/adr/*` — those land in Task 8 of this plan as a closing addendum, not earlier

---

## Reason Code Wire Strings (frozen contract)

The new module MUST define `DependencyReasonCode` exactly as below, with one variant per PRD #114 line. The 10-variant `ALL` array and `as_str` mapping is asserted by a regression test in Task 7.

```rust
closed_enum!(DependencyReasonCode {
    MalformedDependencyBlock   => "malformed_dependency_block",
    DuplicateDependencyRef     => "duplicate_dependency_ref",
    SelfDependency             => "self_dependency",
    DependencyCycle            => "dependency_cycle",
    MissingDependencyRef       => "missing_dependency_ref",
    UnreadableDependencyRef    => "unreadable_dependency_ref",
    NotPlannedDependency       => "not_planned_dependency",
    AmbiguousDuplicateDependency => "ambiguous_duplicate_dependency",
    UntrustedUpstreamGraph     => "untrusted_upstream_graph",
    NotAfkSlice                => "not_afk_slice",
});
```

`MissingDependencyRef`, `UnreadableDependencyRef`, `NotPlannedDependency`, `AmbiguousDuplicateDependency`, and `NotAfkSlice` are part of the enum even though #130's parser/graph layer only emits the first four (`MalformedDependencyBlock`, `DuplicateDependencyRef`, `SelfDependency`, `DependencyCycle`) and `UntrustedUpstreamGraph` for downstream-of-invalid cases. Defining the full vocabulary now matches the AC line "Uses the closed dependency reason-code vocabulary from #114 and keeps it separate from stage `ReasonCode`" and prevents wire-string drift when #131/#132 land.

---

## Public Types (frozen contract)

```rust
/// A parsed dependency edge target. Same-repo refs collapse to `SameRepo`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum DependencyRef {
    SameRepo { issue_number: u64 },
    CrossRepo { owner: String, repo: String, issue_number: u64 },
}

/// Outcome of parsing a single issue body. `Root` ⇒ no `## Blocked by` section.
/// `Blockers` ⇒ a present section with at least one valid ref. `Malformed` carries
/// the typed reason code + the offending line for operator output (later slices).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyBlockParseOutcome {
    Root,
    Blockers { refs: Vec<DependencyRef> },
    Malformed { reason: DependencyReasonCode, detail: String },
}

/// Per-issue classification produced by the graph layer. The dispatcher does NOT
/// consume this directly — #131 maps it to label operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueDependencyClassification {
    /// No `## Blocked by` section AND afk-slice flag set ⇒ candidate root.
    /// (`afk_slice` is a separate concern — #131 owns the not_afk_slice classification.)
    Root,
    /// Has blockers, every upstream parsed cleanly. #130 stops here; later slices
    /// resolve open/closed state.
    HasBlockers { blockers: Vec<DependencyRef> },
    /// Local parse failure (this issue's own `## Blocked by` block is invalid).
    InvalidLocal { reason: DependencyReasonCode, detail: String },
    /// Indirect invalidity: this issue depends (transitively, within the same
    /// in-memory graph) on a malformed / cyclic / self / duplicate upstream.
    UntrustedUpstream { offending_upstream: u64 },
}
```

`DependencyBlockParseOutcome::Malformed` is what `parse_dependency_block` returns; `IssueDependencyClassification::InvalidLocal` is what `classify_dependency_graph` emits for the same issue. They share the same reason-code vocabulary but live at different layers (parser vs graph), matching the PRD distinction.

---

## Task 1 — Module skeleton + `closed_enum!` macro + `DependencyReasonCode`

**Files:**
- Create: `crates/master/src/dependency_graph.rs`
- Modify: `crates/master/src/lib.rs` (add `pub mod dependency_graph;` in alphabetical order)

- [ ] **Step 1: Add the module declaration**

Edit `crates/master/src/lib.rs` and insert `pub mod dependency_graph;` between `pub mod daemon;` and `pub mod disk_build_cache_cleanup;` (alphabetical placement, matching existing file style — one line, no blank lines around it).

- [ ] **Step 2: Write the failing skeleton test**

Create `crates/master/src/dependency_graph.rs` with:

```rust
//! Phase 2e Slice 2 (#130) Dependency Block Parser and Graph Classifier.
//!
//! PRD parent: #114 (Phase 2e PRD: Strict to-issues Dependency Contract).
//! Slice plan: `docs/superpowers/plans/2026-05-26-issue-130-dependency-block-parser-and-graph-classifier.md`
//!
//! Pure parser + in-memory graph classifier: reads persisted GitHub issue
//! bodies, returns closed `DependencyBlockParseOutcome` per issue and a
//! closed `IssueDependencyClassification` per node in the in-memory graph.
//! NO GitHub I/O (#132 source seam), NO label mutation (#131/#133), NO
//! dispatch wiring (#134).
//!
//! All reason codes in `DependencyReasonCode` are the persisted wire strings
//! from PRD #114; the enum stays SEPARATE from the stage / dispatch
//! `ReasonCode` family so the two never collide via accidental serde reuse.

use serde::{Deserialize, Serialize};

// Local copy of the `closed_enum!` macro from `dispatch.rs` line 17. We keep
// the macro local to the module rather than promoting it cross-module —
// #131+ can refactor toward a shared helper once a second user lands.
macro_rules! closed_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(&self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }
            pub fn parse(s: &str) -> Option<$name> {
                $name::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }
    };
}

closed_enum!(DependencyReasonCode {
    MalformedDependencyBlock     => "malformed_dependency_block",
    DuplicateDependencyRef       => "duplicate_dependency_ref",
    SelfDependency               => "self_dependency",
    DependencyCycle              => "dependency_cycle",
    MissingDependencyRef         => "missing_dependency_ref",
    UnreadableDependencyRef      => "unreadable_dependency_ref",
    NotPlannedDependency         => "not_planned_dependency",
    AmbiguousDuplicateDependency => "ambiguous_duplicate_dependency",
    UntrustedUpstreamGraph       => "untrusted_upstream_graph",
    NotAfkSlice                  => "not_afk_slice",
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_reason_code_has_ten_variants_with_prd_114_wire_strings() {
        assert_eq!(DependencyReasonCode::ALL.len(), 10);
        let expected: [(&str, DependencyReasonCode); 10] = [
            ("malformed_dependency_block",     DependencyReasonCode::MalformedDependencyBlock),
            ("duplicate_dependency_ref",       DependencyReasonCode::DuplicateDependencyRef),
            ("self_dependency",                DependencyReasonCode::SelfDependency),
            ("dependency_cycle",               DependencyReasonCode::DependencyCycle),
            ("missing_dependency_ref",         DependencyReasonCode::MissingDependencyRef),
            ("unreadable_dependency_ref",      DependencyReasonCode::UnreadableDependencyRef),
            ("not_planned_dependency",         DependencyReasonCode::NotPlannedDependency),
            ("ambiguous_duplicate_dependency", DependencyReasonCode::AmbiguousDuplicateDependency),
            ("untrusted_upstream_graph",       DependencyReasonCode::UntrustedUpstreamGraph),
            ("not_afk_slice",                  DependencyReasonCode::NotAfkSlice),
        ];
        for (wire, code) in expected.iter() {
            assert_eq!(code.as_str(), *wire);
            assert_eq!(DependencyReasonCode::parse(wire), Some(*code));
        }
        assert_eq!(DependencyReasonCode::parse("nope"), None);
    }
}
```

- [ ] **Step 3: Run the test to confirm it passes**

Run: `cargo test -p overmind-master --lib dependency_graph::tests::dependency_reason_code_has_ten_variants_with_prd_114_wire_strings -- --exact --nocapture`
Expected: PASS (1 test).

- [ ] **Step 4: Confirm the workspace still builds**

Run: `cargo build --workspace`
Expected: build succeeds, no new warnings introduced by the new module.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/dependency_graph.rs docs/superpowers/plans/2026-05-26-issue-130-dependency-block-parser-and-graph-classifier.md
git commit -m "Issue 130: dependency_graph module skeleton + DependencyReasonCode closed enum"
```

---

## Task 2 — `DependencyRef` + `DependencyBlockParseOutcome` types

**Files:**
- Modify: `crates/master/src/dependency_graph.rs` (append `DependencyRef`, `DependencyBlockParseOutcome`)

- [ ] **Step 1: Write the failing test for `DependencyRef` shape**

Append inside the existing `#[cfg(test)] mod tests` block in `dependency_graph.rs`:

```rust
    #[test]
    fn dependency_ref_serde_round_trips_same_repo_and_cross_repo() {
        let same = DependencyRef::SameRepo { issue_number: 130 };
        let cross = DependencyRef::CrossRepo {
            owner: "Ciscodefran".into(),
            repo: "overmind".into(),
            issue_number: 7,
        };
        let same_json = serde_json::to_string(&same).unwrap();
        let cross_json = serde_json::to_string(&cross).unwrap();
        assert_eq!(serde_json::from_str::<DependencyRef>(&same_json).unwrap(), same);
        assert_eq!(serde_json::from_str::<DependencyRef>(&cross_json).unwrap(), cross);
    }

    #[test]
    fn dependency_block_parse_outcome_root_blockers_malformed_compile_and_clone() {
        // Pure type-shape test: every variant constructable + Clone + PartialEq.
        let outcomes = [
            DependencyBlockParseOutcome::Root,
            DependencyBlockParseOutcome::Blockers {
                refs: vec![DependencyRef::SameRepo { issue_number: 42 }],
            },
            DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: "checklist bullet rejected".into(),
            },
        ];
        for o in &outcomes {
            assert_eq!(o.clone(), *o);
        }
    }
```

- [ ] **Step 2: Run to confirm fail (types missing)**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture 2>&1 | tail -20`
Expected: COMPILE FAIL with "cannot find type `DependencyRef`" and "cannot find type `DependencyBlockParseOutcome`".

- [ ] **Step 3: Add the types**

Insert directly above the `#[cfg(test)] mod tests` block in `dependency_graph.rs`:

```rust
/// A parsed dependency edge target.
///
/// Same-repo refs (`- #123`) become `SameRepo`. Cross-repo refs
/// (`- owner/repo#123`) become `CrossRepo`. The parser does NOT consult
/// GitHub authorization or close-state — readability and not-planned
/// classification land in #132 / #131 once the persisted source seam exists.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DependencyRef {
    SameRepo { issue_number: u64 },
    CrossRepo { owner: String, repo: String, issue_number: u64 },
}

/// Result of parsing a single persisted GitHub issue body for its
/// `## Blocked by` section.
///
/// `Root` is the happy path for new graph roots — the section is absent.
/// `Blockers` requires the section to be present AND contain at least one
/// strict ref-only bullet. `Malformed` carries one of the four parser-layer
/// reason codes (`MalformedDependencyBlock`, `DuplicateDependencyRef`,
/// `SelfDependency`, plus the special-case empty-section variant which uses
/// `MalformedDependencyBlock`) and a short operator-facing detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyBlockParseOutcome {
    Root,
    Blockers { refs: Vec<DependencyRef> },
    Malformed { reason: DependencyReasonCode, detail: String },
}
```

- [ ] **Step 4: Run the two new tests**

Run: `cargo test -p overmind-master --lib dependency_graph::tests::dependency_ref_serde_round_trips_same_repo_and_cross_repo dependency_graph::tests::dependency_block_parse_outcome_root_blockers_malformed_compile_and_clone -- --nocapture`
Expected: PASS (2 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dependency_graph.rs
git commit -m "Issue 130: DependencyRef + DependencyBlockParseOutcome shapes"
```

---

## Task 3 — `parse_dependency_block`: section extraction + root vs present

**Files:**
- Modify: `crates/master/src/dependency_graph.rs`

The parser uses the same line-scanning discipline as `graph_producing_preflight::extract_required_output_families_section` (crates/master/src/graph_producing_preflight.rs:76): scan lines, find the canonical heading, slice until the next top-level `## ` heading, then parse the bullet list.

- [ ] **Step 1: Write the failing parser tests for the section-extraction path**

Append inside `#[cfg(test)] mod tests`:

```rust
    #[test]
    fn parse_returns_root_when_blocked_by_section_absent() {
        let body = "## Parent\n\n#114\n\n## What to build\n\nFoo.\n";
        assert_eq!(parse_dependency_block(body), DependencyBlockParseOutcome::Root);
    }

    #[test]
    fn parse_returns_root_for_empty_body() {
        assert_eq!(parse_dependency_block(""), DependencyBlockParseOutcome::Root);
    }

    #[test]
    fn parse_returns_blockers_for_single_same_repo_ref() {
        let body = "## Blocked by\n\n- #42\n";
        assert_eq!(
            parse_dependency_block(body),
            DependencyBlockParseOutcome::Blockers {
                refs: vec![DependencyRef::SameRepo { issue_number: 42 }],
            }
        );
    }

    #[test]
    fn parse_returns_blockers_for_cross_repo_ref() {
        let body = "## Blocked by\n\n- Ciscodefran/overmind#7\n";
        assert_eq!(
            parse_dependency_block(body),
            DependencyBlockParseOutcome::Blockers {
                refs: vec![DependencyRef::CrossRepo {
                    owner: "Ciscodefran".into(),
                    repo: "overmind".into(),
                    issue_number: 7,
                }],
            }
        );
    }

    #[test]
    fn parse_returns_blockers_for_mixed_chain_of_refs() {
        let body = "## Parent\n\n#114\n\n## Blocked by\n\n- #42\n- Ciscodefran/overmind#7\n- #99\n";
        assert_eq!(
            parse_dependency_block(body),
            DependencyBlockParseOutcome::Blockers {
                refs: vec![
                    DependencyRef::SameRepo { issue_number: 42 },
                    DependencyRef::CrossRepo {
                        owner: "Ciscodefran".into(),
                        repo: "overmind".into(),
                        issue_number: 7,
                    },
                    DependencyRef::SameRepo { issue_number: 99 },
                ],
            }
        );
    }

    #[test]
    fn parse_stops_at_next_top_level_heading() {
        let body = "## Blocked by\n\n- #42\n\n## Acceptance criteria\n\n- [ ] foo\n";
        assert_eq!(
            parse_dependency_block(body),
            DependencyBlockParseOutcome::Blockers {
                refs: vec![DependencyRef::SameRepo { issue_number: 42 }],
            }
        );
    }

    #[test]
    fn parse_treats_empty_blocked_by_section_as_malformed() {
        let body = "## Blocked by\n\n## Acceptance criteria\n";
        let r = parse_dependency_block(body);
        assert!(matches!(
            r,
            DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                ..
            }
        ));
    }
```

- [ ] **Step 2: Run to confirm fail (function missing)**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture 2>&1 | tail -20`
Expected: COMPILE FAIL with "cannot find function `parse_dependency_block`".

- [ ] **Step 3: Implement `parse_dependency_block` extraction layer**

Insert above the `#[cfg(test)] mod tests` block in `dependency_graph.rs`:

```rust
const BLOCKED_BY_HEADING: &str = "## Blocked by";

/// Parse the persisted GitHub issue body and return the dependency-block
/// outcome for a single issue.
///
/// Strict grammar (PRD #114):
/// * Missing top-level `## Blocked by` section ⇒ `Root`.
/// * Present section with no bullets ⇒ `Malformed` (`MalformedDependencyBlock`).
/// * Bullets must be ref-only: `- #123` or `- owner/repo#123`.
/// * Checklist bullets (`- [ ]`), prose, URLs, comma-separated refs, refs
///   with explanatory text, duplicate refs, and self-references are all
///   `Malformed` (the parser does not yet know its own issue number; the
///   self-dependency check runs in `classify_dependency_graph`).
pub fn parse_dependency_block(body: &str) -> DependencyBlockParseOutcome {
    let Some(section) = extract_blocked_by_section(body) else {
        return DependencyBlockParseOutcome::Root;
    };
    parse_section_bullets(section)
}

fn extract_blocked_by_section(body: &str) -> Option<&str> {
    let mut start_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;

    let line_offsets: Vec<usize> = std::iter::once(0)
        .chain(body.match_indices('\n').map(|(i, _)| i + 1))
        .collect();

    for (idx, raw) in body.lines().enumerate() {
        let trimmed = raw.trim_end_matches([' ', '\t']);
        if start_byte.is_none() {
            if trimmed.trim_start() == BLOCKED_BY_HEADING {
                start_byte = Some(line_offsets.get(idx + 1).copied().unwrap_or(body.len()));
            }
            continue;
        }
        // The PRD says the section runs until the next top-level `## ` heading.
        // A line starting with `#` that is NOT a heading (e.g. an issue ref
        // `#42`) appears only inside bullets, never at column 0 outside one,
        // so a leading `#` at column 0 is sufficient to terminate.
        if trimmed.starts_with('#') {
            end_byte = Some(line_offsets[idx]);
            break;
        }
    }

    let start = start_byte?;
    let end = end_byte.unwrap_or(body.len());
    Some(&body[start..end])
}

fn parse_section_bullets(section: &str) -> DependencyBlockParseOutcome {
    // Placeholder until Task 4 lands the strict bullet rules.
    // Task 4's tests will replace this with the real implementation.
    let mut refs: Vec<DependencyRef> = Vec::new();
    for raw in section.lines() {
        let line = raw.trim_end_matches([' ', '\t']);
        if line.trim().is_empty() {
            continue;
        }
        let Some(rest) = line.strip_prefix("- ") else {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("non-dash bullet: {raw:?}"),
            };
        };
        // Same-repo `#N`
        if let Some(num_str) = rest.strip_prefix('#') {
            match num_str.parse::<u64>() {
                Ok(n) => refs.push(DependencyRef::SameRepo { issue_number: n }),
                Err(_) => {
                    return DependencyBlockParseOutcome::Malformed {
                        reason: DependencyReasonCode::MalformedDependencyBlock,
                        detail: format!("not a same-repo issue number: {raw:?}"),
                    };
                }
            }
            continue;
        }
        // Cross-repo `owner/repo#N`
        let Some((owner_repo, num_str)) = rest.split_once('#') else {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("bullet missing `#`: {raw:?}"),
            };
        };
        let Some((owner, repo)) = owner_repo.split_once('/') else {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("cross-repo bullet missing `/`: {raw:?}"),
            };
        };
        let Ok(n) = num_str.parse::<u64>() else {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("cross-repo bullet has non-numeric issue: {raw:?}"),
            };
        };
        if owner.is_empty() || repo.is_empty() {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("cross-repo owner or repo empty: {raw:?}"),
            };
        }
        refs.push(DependencyRef::CrossRepo {
            owner: owner.to_string(),
            repo: repo.to_string(),
            issue_number: n,
        });
    }
    if refs.is_empty() {
        return DependencyBlockParseOutcome::Malformed {
            reason: DependencyReasonCode::MalformedDependencyBlock,
            detail: "blocked-by section present but empty".into(),
        };
    }
    DependencyBlockParseOutcome::Blockers { refs }
}
```

The placeholder `parse_section_bullets` here ALREADY enforces the basic ref-only grammar (Task 4 adds dup + self + URL + comma + checklist rejection on top, then re-uses the same scaffolding). This is intentional: Task 3 gets all seven extraction tests green without leaving Task 4 to rewrite the parser from scratch.

- [ ] **Step 4: Run Task 3 tests**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture`
Expected: all 9 tests from Tasks 1+2+3 pass.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dependency_graph.rs
git commit -m "Issue 130: parse_dependency_block — section extraction + ref-only bullets"
```

---

## Task 4 — Strict rejection: checklist / prose / URL / comma / explanatory / duplicate / self

**Files:**
- Modify: `crates/master/src/dependency_graph.rs`

- [ ] **Step 1: Write the failing rejection tests**

Append inside `#[cfg(test)] mod tests`:

```rust
    fn assert_malformed(body: &str, expected_reason: DependencyReasonCode) {
        match parse_dependency_block(body) {
            DependencyBlockParseOutcome::Malformed { reason, .. } => {
                assert_eq!(reason, expected_reason, "body: {body:?}");
            }
            other => panic!("expected Malformed({expected_reason:?}), got {other:?} for {body:?}"),
        }
    }

    #[test]
    fn parse_rejects_checklist_bullet() {
        assert_malformed(
            "## Blocked by\n\n- [ ] #42\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
        assert_malformed(
            "## Blocked by\n\n- [x] #42\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
    }

    #[test]
    fn parse_rejects_prose_bullet() {
        assert_malformed(
            "## Blocked by\n\n- waiting on the API spec to land\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
    }

    #[test]
    fn parse_rejects_url_bullet() {
        assert_malformed(
            "## Blocked by\n\n- https://github.com/Ciscodefran/overmind/issues/42\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
    }

    #[test]
    fn parse_rejects_comma_separated_refs() {
        assert_malformed(
            "## Blocked by\n\n- #42, #43\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
    }

    #[test]
    fn parse_rejects_ref_with_explanatory_text() {
        assert_malformed(
            "## Blocked by\n\n- #42 (the parser slice)\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
        assert_malformed(
            "## Blocked by\n\n- #42 — needed for hashing\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
    }

    #[test]
    fn parse_rejects_duplicate_same_repo_ref() {
        assert_malformed(
            "## Blocked by\n\n- #42\n- #42\n",
            DependencyReasonCode::DuplicateDependencyRef,
        );
    }

    #[test]
    fn parse_rejects_duplicate_cross_repo_ref() {
        assert_malformed(
            "## Blocked by\n\n- Ciscodefran/overmind#7\n- Ciscodefran/overmind#7\n",
            DependencyReasonCode::DuplicateDependencyRef,
        );
    }

    #[test]
    fn parse_rejects_numbered_list_instead_of_dash() {
        assert_malformed(
            "## Blocked by\n\n1. #42\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
    }

    #[test]
    fn parse_rejects_indented_bullet() {
        assert_malformed(
            "## Blocked by\n\n  - #42\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
    }
```

(Note: self-dependency is a graph-level check covered in Task 5, since the parser does not know its own issue number.)

- [ ] **Step 2: Run to confirm fail**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture 2>&1 | tail -40`
Expected: failures on `parse_rejects_checklist_bullet`, `parse_rejects_prose_bullet`, `parse_rejects_url_bullet`, `parse_rejects_comma_separated_refs`, `parse_rejects_ref_with_explanatory_text`, `parse_rejects_duplicate_same_repo_ref`, `parse_rejects_duplicate_cross_repo_ref`, plus the numbered/indented cases. (Some may already pass thanks to Task 3's basic grammar; the new tests pin behavior.)

- [ ] **Step 3: Tighten `parse_section_bullets`**

Replace the body of `parse_section_bullets` in `dependency_graph.rs` with:

```rust
fn parse_section_bullets(section: &str) -> DependencyBlockParseOutcome {
    let mut refs: Vec<DependencyRef> = Vec::new();
    for raw in section.lines() {
        // Indented bullets are out-of-scope: the PRD lists checklist /
        // prose / URL / comma / explanatory text as the only rejections,
        // but indented bullets are an obvious smell — they parse as
        // continuation lines in some Markdown renderers. Reject them
        // explicitly so the rule cannot drift later.
        if raw != raw.trim_start_matches([' ', '\t']) && !raw.trim().is_empty() {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("indented bullet: {raw:?}"),
            };
        }
        let line = raw.trim_end_matches([' ', '\t']);
        if line.trim().is_empty() {
            continue;
        }
        // Reject numbered list / `*` bullets / anything not `- ` at column 0.
        let Some(rest) = line.strip_prefix("- ") else {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("non-dash bullet: {raw:?}"),
            };
        };
        // Checklist bullets (`- [ ]`, `- [x]`).
        if rest.starts_with("[ ]") || rest.starts_with("[x]") || rest.starts_with("[X]") {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("checklist bullet: {raw:?}"),
            };
        }
        // The whole bullet body MUST be exactly one ref token. Reject if
        // there is any whitespace after the ref, any comma, any URL prefix,
        // any explanatory text. We enforce this by requiring `rest` to
        // contain no whitespace and no comma at all.
        if rest.contains(' ') || rest.contains('\t') || rest.contains(',') {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("bullet body has trailing prose / comma: {raw:?}"),
            };
        }
        // Reject URL refs explicitly so the operator detail is clearer than
        // "not a same-repo issue number".
        if rest.starts_with("http://") || rest.starts_with("https://") {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: format!("URL bullet: {raw:?}"),
            };
        }
        let parsed_ref = match parse_ref_token(rest) {
            Ok(r) => r,
            Err(detail) => {
                return DependencyBlockParseOutcome::Malformed {
                    reason: DependencyReasonCode::MalformedDependencyBlock,
                    detail: format!("{detail}: {raw:?}"),
                };
            }
        };
        if refs.contains(&parsed_ref) {
            return DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::DuplicateDependencyRef,
                detail: format!("duplicate ref: {raw:?}"),
            };
        }
        refs.push(parsed_ref);
    }
    if refs.is_empty() {
        return DependencyBlockParseOutcome::Malformed {
            reason: DependencyReasonCode::MalformedDependencyBlock,
            detail: "blocked-by section present but empty".into(),
        };
    }
    DependencyBlockParseOutcome::Blockers { refs }
}

fn parse_ref_token(token: &str) -> Result<DependencyRef, String> {
    if let Some(num_str) = token.strip_prefix('#') {
        let n = num_str
            .parse::<u64>()
            .map_err(|_| "not a same-repo issue number".to_string())?;
        if num_str.is_empty() {
            return Err("empty same-repo number".into());
        }
        return Ok(DependencyRef::SameRepo { issue_number: n });
    }
    let (owner_repo, num_str) = token
        .split_once('#')
        .ok_or_else(|| "bullet missing `#`".to_string())?;
    let (owner, repo) = owner_repo
        .split_once('/')
        .ok_or_else(|| "cross-repo bullet missing `/`".to_string())?;
    if owner.is_empty() || repo.is_empty() {
        return Err("cross-repo owner or repo empty".into());
    }
    let n = num_str
        .parse::<u64>()
        .map_err(|_| "cross-repo bullet has non-numeric issue".to_string())?;
    Ok(DependencyRef::CrossRepo {
        owner: owner.to_string(),
        repo: repo.to_string(),
        issue_number: n,
    })
}
```

- [ ] **Step 4: Run all parser tests**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture`
Expected: all parser tests (Tasks 1+2+3+4) pass.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dependency_graph.rs
git commit -m "Issue 130: strict bullet rejection — checklist/URL/comma/text/dup/non-dash"
```

---

## Task 5 — `IssueDependencyClassification` + `classify_dependency_graph`: roots, self, cycles, downstream

**Files:**
- Modify: `crates/master/src/dependency_graph.rs`

The classifier consumes a `HashMap<u64, DependencyBlockParseOutcome>` keyed by SAME-REPO issue numbers (cross-repo refs are recorded but not treated as in-graph nodes — they cannot self-cycle within this repo, and #132 owns cross-repo readability). It returns a `HashMap<u64, IssueDependencyClassification>` with one entry per input issue.

- [ ] **Step 1: Write the failing classifier tests**

Append inside `#[cfg(test)] mod tests`:

```rust
    use std::collections::HashMap;

    fn root_input(issue: u64) -> (u64, DependencyBlockParseOutcome) {
        (issue, DependencyBlockParseOutcome::Root)
    }

    fn blockers_input(issue: u64, blockers: &[u64]) -> (u64, DependencyBlockParseOutcome) {
        (
            issue,
            DependencyBlockParseOutcome::Blockers {
                refs: blockers
                    .iter()
                    .map(|n| DependencyRef::SameRepo { issue_number: *n })
                    .collect(),
            },
        )
    }

    fn malformed_input(issue: u64, reason: DependencyReasonCode) -> (u64, DependencyBlockParseOutcome) {
        (
            issue,
            DependencyBlockParseOutcome::Malformed {
                reason,
                detail: "test".into(),
            },
        )
    }

    fn classify(input: Vec<(u64, DependencyBlockParseOutcome)>)
        -> HashMap<u64, IssueDependencyClassification>
    {
        classify_dependency_graph(input.into_iter().collect())
    }

    #[test]
    fn classify_single_root_returns_root() {
        let out = classify(vec![root_input(130)]);
        assert_eq!(out.get(&130), Some(&IssueDependencyClassification::Root));
    }

    #[test]
    fn classify_chain_root_then_downstream() {
        // 130 root; 131 depends on 130
        let out = classify(vec![root_input(130), blockers_input(131, &[130])]);
        assert_eq!(out.get(&130), Some(&IssueDependencyClassification::Root));
        assert_eq!(
            out.get(&131),
            Some(&IssueDependencyClassification::HasBlockers {
                blockers: vec![DependencyRef::SameRepo { issue_number: 130 }],
            })
        );
    }

    #[test]
    fn classify_fan_in_two_upstreams_one_downstream() {
        // 130, 131 roots; 132 depends on both
        let out = classify(vec![
            root_input(130),
            root_input(131),
            blockers_input(132, &[130, 131]),
        ]);
        assert_eq!(out.get(&130), Some(&IssueDependencyClassification::Root));
        assert_eq!(out.get(&131), Some(&IssueDependencyClassification::Root));
        match out.get(&132).unwrap() {
            IssueDependencyClassification::HasBlockers { blockers } => {
                assert_eq!(blockers.len(), 2);
            }
            other => panic!("expected HasBlockers, got {other:?}"),
        }
    }

    #[test]
    fn classify_fan_out_one_root_two_downstreams() {
        let out = classify(vec![
            root_input(130),
            blockers_input(131, &[130]),
            blockers_input(132, &[130]),
        ]);
        assert_eq!(out.get(&130), Some(&IssueDependencyClassification::Root));
        assert!(matches!(out.get(&131), Some(IssueDependencyClassification::HasBlockers { .. })));
        assert!(matches!(out.get(&132), Some(IssueDependencyClassification::HasBlockers { .. })));
    }

    #[test]
    fn classify_self_dependency_is_invalid_local() {
        // 130 depends on itself
        let out = classify(vec![blockers_input(130, &[130])]);
        assert_eq!(
            out.get(&130),
            Some(&IssueDependencyClassification::InvalidLocal {
                reason: DependencyReasonCode::SelfDependency,
                detail: "issue #130 depends on itself".into(),
            })
        );
    }

    #[test]
    fn classify_two_node_cycle_is_dependency_cycle_for_both() {
        // 130 <-> 131
        let out = classify(vec![
            blockers_input(130, &[131]),
            blockers_input(131, &[130]),
        ]);
        for n in [130, 131] {
            assert!(
                matches!(
                    out.get(&n),
                    Some(IssueDependencyClassification::InvalidLocal {
                        reason: DependencyReasonCode::DependencyCycle,
                        ..
                    })
                ),
                "issue {n} should be DependencyCycle, got {:?}",
                out.get(&n)
            );
        }
    }

    #[test]
    fn classify_three_node_cycle_is_dependency_cycle_for_all() {
        // 130 -> 131 -> 132 -> 130
        let out = classify(vec![
            blockers_input(130, &[131]),
            blockers_input(131, &[132]),
            blockers_input(132, &[130]),
        ]);
        for n in [130, 131, 132] {
            assert!(matches!(
                out.get(&n),
                Some(IssueDependencyClassification::InvalidLocal {
                    reason: DependencyReasonCode::DependencyCycle,
                    ..
                })
            ));
        }
    }

    #[test]
    fn classify_downstream_of_cycle_is_untrusted_upstream() {
        // Cycle: 130 <-> 131. 132 depends on 131 (downstream).
        let out = classify(vec![
            blockers_input(130, &[131]),
            blockers_input(131, &[130]),
            blockers_input(132, &[131]),
        ]);
        match out.get(&132).unwrap() {
            IssueDependencyClassification::UntrustedUpstream { offending_upstream } => {
                assert_eq!(*offending_upstream, 131);
            }
            other => panic!("expected UntrustedUpstream, got {other:?}"),
        }
    }

    #[test]
    fn classify_downstream_of_malformed_is_untrusted_upstream() {
        // 130 is malformed; 131 depends on 130.
        let out = classify(vec![
            malformed_input(130, DependencyReasonCode::MalformedDependencyBlock),
            blockers_input(131, &[130]),
        ]);
        // Local: 130 is InvalidLocal
        assert!(matches!(
            out.get(&130),
            Some(IssueDependencyClassification::InvalidLocal {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                ..
            })
        ));
        // Downstream: 131 is UntrustedUpstream{130}
        assert!(matches!(
            out.get(&131),
            Some(IssueDependencyClassification::UntrustedUpstream { offending_upstream: 130 })
        ));
    }

    #[test]
    fn classify_independent_subgraph_outside_cycle_survives() {
        // Cycle: 130<->131. Independent root 140 with downstream 141.
        let out = classify(vec![
            blockers_input(130, &[131]),
            blockers_input(131, &[130]),
            root_input(140),
            blockers_input(141, &[140]),
        ]);
        // Cycle members untrusted
        assert!(matches!(
            out.get(&130),
            Some(IssueDependencyClassification::InvalidLocal {
                reason: DependencyReasonCode::DependencyCycle,
                ..
            })
        ));
        // Independent subgraph survives
        assert_eq!(out.get(&140), Some(&IssueDependencyClassification::Root));
        assert!(matches!(
            out.get(&141),
            Some(IssueDependencyClassification::HasBlockers { .. })
        ));
    }

    #[test]
    fn classify_local_duplicate_ref_is_invalid_local() {
        let out = classify(vec![
            malformed_input(130, DependencyReasonCode::DuplicateDependencyRef),
        ]);
        assert!(matches!(
            out.get(&130),
            Some(IssueDependencyClassification::InvalidLocal {
                reason: DependencyReasonCode::DuplicateDependencyRef,
                ..
            })
        ));
    }
```

- [ ] **Step 2: Run to confirm fail**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture 2>&1 | tail -30`
Expected: COMPILE FAIL: `IssueDependencyClassification` and `classify_dependency_graph` not found.

- [ ] **Step 3: Implement classifier**

Append to `crates/master/src/dependency_graph.rs` (above the `#[cfg(test)] mod tests` block):

```rust
use std::collections::{HashMap, HashSet};

/// Per-issue classification produced by `classify_dependency_graph`.
///
/// `Root` and `HasBlockers` are the trusted shapes; `InvalidLocal` and
/// `UntrustedUpstream` are the failure shapes the master will surface via
/// the `dependency-attention` label + sanitized note in later slices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueDependencyClassification {
    Root,
    HasBlockers { blockers: Vec<DependencyRef> },
    InvalidLocal { reason: DependencyReasonCode, detail: String },
    UntrustedUpstream { offending_upstream: u64 },
}

/// Build the in-memory same-repo dependency graph from a map of per-issue
/// parse outcomes, then classify every node.
///
/// Cross-repo refs ARE preserved in `HasBlockers` outputs but are not
/// connected as graph nodes — they cannot create a same-repo cycle, and
/// their readability is #132's concern. Missing same-repo refs (refs that
/// point to issues NOT in the input map) are NOT flagged here; #132 owns
/// the persisted-issue presence check via its GitHub source seam.
pub fn classify_dependency_graph(
    inputs: HashMap<u64, DependencyBlockParseOutcome>,
) -> HashMap<u64, IssueDependencyClassification> {
    // Pre-compute the same-repo edge set per node + record local-invalid nodes.
    let mut same_repo_blockers: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut full_blockers: HashMap<u64, Vec<DependencyRef>> = HashMap::new();
    let mut local_invalid: HashMap<u64, (DependencyReasonCode, String)> = HashMap::new();

    for (&issue, outcome) in &inputs {
        match outcome {
            DependencyBlockParseOutcome::Root => {
                // No edges.
            }
            DependencyBlockParseOutcome::Blockers { refs } => {
                full_blockers.insert(issue, refs.clone());
                let mut sr: Vec<u64> = refs
                    .iter()
                    .filter_map(|r| match r {
                        DependencyRef::SameRepo { issue_number } => Some(*issue_number),
                        DependencyRef::CrossRepo { .. } => None,
                    })
                    .collect();
                // Detect self-dependency before any DFS — cheaper + cleaner detail.
                if sr.contains(&issue) {
                    local_invalid.insert(
                        issue,
                        (
                            DependencyReasonCode::SelfDependency,
                            format!("issue #{issue} depends on itself"),
                        ),
                    );
                    sr.retain(|n| *n != issue); // do not also count it as cycle
                }
                same_repo_blockers.insert(issue, sr);
            }
            DependencyBlockParseOutcome::Malformed { reason, detail } => {
                local_invalid.insert(issue, (*reason, detail.clone()));
            }
        }
    }

    // DFS-based cycle detection over same_repo_blockers. Three colors: WHITE
    // (unvisited), GRAY (in current path), BLACK (fully processed). When we
    // encounter a GRAY node we are on a cycle; mark every GRAY ancestor back
    // to (and including) the re-encountered node as cycle members.
    let mut color: HashMap<u64, u8> = HashMap::new(); // 0 = white default
    let mut cycle_members: HashSet<u64> = HashSet::new();

    fn dfs(
        node: u64,
        edges: &HashMap<u64, Vec<u64>>,
        color: &mut HashMap<u64, u8>,
        path: &mut Vec<u64>,
        cycle_members: &mut HashSet<u64>,
    ) {
        color.insert(node, 1); // GRAY
        path.push(node);
        if let Some(succs) = edges.get(&node) {
            for &next in succs {
                match color.get(&next).copied().unwrap_or(0) {
                    0 => {
                        // WHITE — only descend if `next` is itself a graph node.
                        // If `next` is not in the edge map AND not in the input
                        // at all, we still try (it has no out-edges so DFS just
                        // marks BLACK and returns).
                        dfs(next, edges, color, path, cycle_members);
                    }
                    1 => {
                        // GRAY — cycle. Mark every node on the path from `next`
                        // through the current end as a cycle member.
                        if let Some(start) = path.iter().position(|n| *n == next) {
                            for &m in &path[start..] {
                                cycle_members.insert(m);
                            }
                        }
                    }
                    _ => {
                        // BLACK — already processed, no cycle through here.
                    }
                }
            }
        }
        color.insert(node, 2); // BLACK
        path.pop();
    }

    // Run DFS from every node so disconnected components are covered.
    let mut nodes: Vec<u64> = inputs.keys().copied().collect();
    nodes.sort();
    for n in &nodes {
        if color.get(n).copied().unwrap_or(0) == 0 {
            let mut path: Vec<u64> = Vec::new();
            dfs(*n, &same_repo_blockers, &mut color, &mut path, &mut cycle_members);
        }
    }

    // Compute the "invalid set" = local_invalid keys ∪ cycle_members.
    // (Self-dependencies were promoted to local_invalid already, but were
    // ALSO removed from same_repo_blockers so the DFS does not count the
    // self-edge as a 1-cycle.)
    let mut invalid: HashSet<u64> = HashSet::new();
    invalid.extend(local_invalid.keys().copied());
    invalid.extend(cycle_members.iter().copied());

    // For each node, walk same_repo_blockers transitively to find any
    // invalid ancestor. The first found wins (deterministic via sorted
    // candidate set + min issue number tiebreaker). This is O(N*E) which
    // is fine for the dispatcher's expected graph size (low hundreds).
    let mut out: HashMap<u64, IssueDependencyClassification> = HashMap::new();
    for &issue in &nodes {
        // Local invalid wins first (cycle takes priority over Malformed when
        // both apply, because cycle membership is structurally worse and
        // operator-facing reason should reflect that).
        if cycle_members.contains(&issue) {
            out.insert(
                issue,
                IssueDependencyClassification::InvalidLocal {
                    reason: DependencyReasonCode::DependencyCycle,
                    detail: format!("issue #{issue} is a member of a dependency cycle"),
                },
            );
            continue;
        }
        if let Some((reason, detail)) = local_invalid.get(&issue) {
            out.insert(
                issue,
                IssueDependencyClassification::InvalidLocal {
                    reason: *reason,
                    detail: detail.clone(),
                },
            );
            continue;
        }
        // Walk transitive same-repo ancestors for any invalid node.
        if let Some(offending) = find_invalid_ancestor(issue, &same_repo_blockers, &invalid) {
            out.insert(
                issue,
                IssueDependencyClassification::UntrustedUpstream {
                    offending_upstream: offending,
                },
            );
            continue;
        }
        // Trusted shape.
        match full_blockers.get(&issue) {
            Some(refs) => {
                out.insert(
                    issue,
                    IssueDependencyClassification::HasBlockers {
                        blockers: refs.clone(),
                    },
                );
            }
            None => {
                out.insert(issue, IssueDependencyClassification::Root);
            }
        }
    }
    out
}

fn find_invalid_ancestor(
    start: u64,
    edges: &HashMap<u64, Vec<u64>>,
    invalid: &HashSet<u64>,
) -> Option<u64> {
    let mut stack: Vec<u64> = edges.get(&start).cloned().unwrap_or_default();
    let mut visited: HashSet<u64> = HashSet::new();
    visited.insert(start);
    // BFS-ish; stop at first invalid we find. Deterministic via sorted
    // pop order: we sort children before pushing.
    let mut sorted_children: Vec<u64>;
    while let Some(node) = stack.pop() {
        if !visited.insert(node) {
            continue;
        }
        if invalid.contains(&node) {
            return Some(node);
        }
        sorted_children = edges.get(&node).cloned().unwrap_or_default();
        sorted_children.sort_unstable();
        sorted_children.reverse(); // pop order = ascending after reverse + Vec::pop
        for c in sorted_children {
            if !visited.contains(&c) {
                stack.push(c);
            }
        }
    }
    None
}
```

(The `dfs` helper uses recursion. Graph depth is bounded by issue count which is small in practice; if a future slice produces graphs deeper than the default Rust recursion limit, #131/#132 can convert it to an explicit stack — but recursion is fine for #130's scope.)

- [ ] **Step 4: Run all classifier tests**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture`
Expected: every test from Tasks 1–5 passes.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dependency_graph.rs
git commit -m "Issue 130: classify_dependency_graph — roots, self, cycles, downstream-of-invalid"
```

---

## Task 6 — Self-cycle (1-node cycle via self-edge) regression

The PRD calls out "self-cycle" specifically. Task 5 already routes self-dependency to `SelfDependency` rather than `DependencyCycle`, but the PRD #114 graph-test list says cycle detection must include the 1-node case. Add a regression test that asserts the chosen behavior is intentional (self ⇒ `SelfDependency`, not `DependencyCycle`).

**Files:**
- Modify: `crates/master/src/dependency_graph.rs`

- [ ] **Step 1: Write the regression test**

Append inside `#[cfg(test)] mod tests`:

```rust
    #[test]
    fn classify_self_dependency_prefers_self_dependency_over_dependency_cycle() {
        // PRD #114 lists `self_dependency` and `dependency_cycle` as DISTINCT
        // reason codes. A self-edge MUST use `SelfDependency` so operators
        // see the more specific cause; `DependencyCycle` is reserved for
        // multi-node cycles.
        let out = classify(vec![blockers_input(130, &[130])]);
        match out.get(&130).unwrap() {
            IssueDependencyClassification::InvalidLocal { reason, .. } => {
                assert_eq!(*reason, DependencyReasonCode::SelfDependency);
            }
            other => panic!("expected InvalidLocal{{SelfDependency}}, got {other:?}"),
        }
    }

    #[test]
    fn classify_downstream_of_self_dependency_is_untrusted_upstream() {
        // 130 self-depends; 131 depends on 130 — 131 must be untrusted.
        let out = classify(vec![
            blockers_input(130, &[130]),
            blockers_input(131, &[130]),
        ]);
        assert!(matches!(
            out.get(&131),
            Some(IssueDependencyClassification::UntrustedUpstream {
                offending_upstream: 130
            })
        ));
    }
```

- [ ] **Step 2: Run**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture`
Expected: both new tests pass alongside the previous ones.

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/dependency_graph.rs
git commit -m "Issue 130: regression — self-dependency wins over dependency_cycle"
```

---

## Task 7 — Stage / dispatch ReasonCode-separation regression

The AC line "Uses the closed dependency reason-code vocabulary from #114 and keeps it separate from stage `ReasonCode`" needs a guard. Add a test that asserts the wire strings cannot collide with the `CandidateDisposition` family in `dispatch.rs`.

**Files:**
- Modify: `crates/master/src/dependency_graph.rs`

- [ ] **Step 1: Write the failing test**

Append inside `#[cfg(test)] mod tests`:

```rust
    #[test]
    fn dependency_reason_codes_do_not_collide_with_candidate_disposition_wire_strings() {
        use crate::dispatch::CandidateDisposition;
        let dispatch_wires: std::collections::HashSet<&'static str> =
            CandidateDisposition::ALL.iter().map(|d| d.as_str()).collect();
        for code in DependencyReasonCode::ALL {
            assert!(
                !dispatch_wires.contains(code.as_str()),
                "DependencyReasonCode::{:?} (wire `{}`) collides with a \
                 CandidateDisposition wire string — PRD #114 requires the \
                 two vocabularies stay separate",
                code,
                code.as_str(),
            );
        }
    }
```

- [ ] **Step 2: Run**

Run: `cargo test -p overmind-master --lib dependency_graph -- --nocapture`
Expected: PASS (the 10 dependency wires and the 6 dispatch wires are disjoint by construction).

- [ ] **Step 3: Commit**

```bash
git add crates/master/src/dependency_graph.rs
git commit -m "Issue 130: regression — DependencyReasonCode disjoint from CandidateDisposition"
```

---

## Task 8 — CONTEXT.md term + ADR-0001 Phase 2e Slice 2 opening addendum + docs guard

The Slice 1 closing addendum at `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md:255` already says "the production wiring … is a separate Phase 2e Slice 2+ effort that builds on the now-frozen substrates without re-litigating any wire string." Land the Slice 2 opening addendum here — one short section for #130. Then add a CONTEXT.md bullet for the new term `Dependency Block Parse Outcome`.

The `docs guard` is a project convention from #117–#122: every slice that adds a new contract gets exactly one CONTEXT.md bullet + exactly one ADR addendum. Keep both short — wire strings + scope statement only.

**Files:**
- Modify: `CONTEXT.md` (append one bullet to the existing terminology list, near the Phase 2e Slice 1 bullets at the end of the section)
- Modify: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` (append a new `## Phase 2e Slice 2 — Dependency Block Parser and Graph Classifier (Issue #130) Addendum` section after the Issue #122 addendum)

- [ ] **Step 1: Find the CONTEXT.md insertion point**

Run: `grep -n "Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke" CONTEXT.md`
The output line number (e.g. line 376) tells you where the Slice 1 closing CONTEXT bullet lives. Insert the new bullet immediately AFTER that line.

- [ ] **Step 2: Append the CONTEXT.md bullet**

Use `Edit` to insert this line after the existing `**Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke**` bullet:

```markdown
- A **Dependency Block Parse Outcome** is the pure parser result for a single persisted GitHub issue body; the master classifies same-repo dependency graphs in memory via `classify_dependency_graph` (closed `IssueDependencyClassification`: `Root` / `HasBlockers` / `InvalidLocal` / `UntrustedUpstream`), the closed `DependencyReasonCode` vocabulary (`malformed_dependency_block`, `duplicate_dependency_ref`, `self_dependency`, `dependency_cycle`, `missing_dependency_ref`, `unreadable_dependency_ref`, `not_planned_dependency`, `ambiguous_duplicate_dependency`, `untrusted_upstream_graph`, `not_afk_slice`) is the persisted wire string set from PRD #114 and stays SEPARATE from the stage / dispatch `ReasonCode` and `CandidateDisposition` families, self-dependency takes precedence over `dependency_cycle` so the operator sees the more specific cause, and parser-layer self / cross-repo readability / persisted-issue-presence checks remain pure (no GitHub I/O, no label mutation, no dispatch wiring — those land in #131..#135).
```

- [ ] **Step 3: Append the ADR addendum**

Use `Edit` to add after the existing "Phase 2e Slice 1 — End-to-End Smoke (Issue #122) Addendum" section in `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`:

```markdown

## Phase 2e Slice 2 — Dependency Block Parser and Graph Classifier (Issue #130) Addendum

**Disposition:** Issue #130 opens Phase 2e Slice 2 (Dependency-Aware Issue Scheduling) by landing the pure parser + in-memory graph classifier substrate that #131..#135 will compose. The new module `crates/master/src/dependency_graph.rs` exposes `parse_dependency_block` (returns `DependencyBlockParseOutcome::Root` / `Blockers` / `Malformed`) and `classify_dependency_graph` (returns per-issue `IssueDependencyClassification::Root` / `HasBlockers` / `InvalidLocal` / `UntrustedUpstream`), plus the closed `DependencyReasonCode` vocabulary from PRD #114 with all 10 wire strings frozen at module-load time.

**Why split here:** mirroring the Phase 2e Slice 1 discipline (`#116..#122` each landed a single self-contained substrate before the acceptance composite), #130 lands the parser/graph layer with full unit-test coverage but ZERO GitHub I/O, ZERO label mutation, and ZERO dispatch wiring. The persisted source seam (#132), label decision engine (#131), GitHub label reconciliation + Dependency Attention note (#133), dispatch preflight (#134), and reconciliation triggers + opt-in smoke (#135) all build on the now-frozen `DependencyReasonCode` strings and the `IssueDependencyClassification` shape without re-litigating either.

**Out of scope for #130:** any GitHub source seam, any label or comment write, any change to Stage Output / Workpad / PR Body schemas, any change to `dispatch.rs` (`CandidateDisposition::DependencyUnresolved` stays the defensive/fallback branch per PRD #114), any closed-blocker resolution (`open` / `completed` / `not_planned` / `duplicate` is #131+#132), any cross-repo readability check (that is #132 via the new GitHub source seam).
```

- [ ] **Step 4: Run the docs-guard regression manually**

Run: `grep -n "Dependency Block Parse Outcome" CONTEXT.md && grep -n "Phase 2e Slice 2 — Dependency Block Parser" docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
Expected: each grep prints exactly ONE line.

- [ ] **Step 5: Commit**

```bash
git add CONTEXT.md docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
git commit -m "Issue 130: CONTEXT term + ADR Phase 2e Slice 2 opening addendum"
```

---

## Task 9 — Full workspace verification + cleanup

**Files:** none new.

- [ ] **Step 1: Run the workspace build**

Run: `cargo build --workspace --all-targets`
Expected: build succeeds, no new warnings introduced by the new module. If clippy is part of the project's CI baseline (check `.github/workflows/`), run `cargo clippy --workspace --all-targets -- -D warnings` and fix any new lints.

- [ ] **Step 2: Run the full master test suite**

Run: `cargo test -p overmind-master --lib`
Expected: all existing tests still pass; the new `dependency_graph::tests` module contributes ≥20 tests.

- [ ] **Step 3: Confirm no test outside the new module was modified**

Run: `git diff --stat origin/main -- tests/ crates/master/tests/`
Expected: empty output (no integration test was touched; integration tests for the parser/graph land in #132 when the GitHub source seam lands).

- [ ] **Step 4: Confirm no dispatcher / claim / lane mutation**

Run: `git diff --stat origin/main -- crates/master/src/dispatch.rs crates/master/src/claim.rs crates/master/src/lane.rs`
Expected: empty output.

- [ ] **Step 5: Push branch + open PR**

```bash
git push -u origin <worktree-branch-name>
gh pr create \
  --title "Issue 130: Phase 2e Slice 2 — dependency block parser + graph classifier" \
  --body "$(cat <<'EOF'
## Summary
- Adds `crates/master/src/dependency_graph.rs`: pure parser (`parse_dependency_block`) + in-memory graph classifier (`classify_dependency_graph`) + closed `DependencyReasonCode` vocabulary from PRD #114.
- Lands the Phase 2e Slice 2 opening discipline: one new module, one CONTEXT term, one ADR addendum, ZERO mutation of `dispatch.rs` / `claim.rs` / `lane.rs` / Stage Output / Workpad / PR Body schemas.
- Covers root, ref-only, malformed (checklist / prose / URL / comma / explanatory / non-dash / indented), duplicate, self, chain, fan-in, fan-out, two-node cycle, three-node cycle, downstream-of-cycle, downstream-of-malformed, downstream-of-self, and independent-subgraph survival via in-file `#[cfg(test)] mod tests`.
- Regression: `DependencyReasonCode` wire strings disjoint from `CandidateDisposition` wires; self-dependency wins over `DependencyCycle`.

Closes #130.

## Test plan
- [ ] `cargo build --workspace --all-targets` succeeds
- [ ] `cargo test -p overmind-master --lib dependency_graph` passes (~20 tests)
- [ ] `cargo test -p overmind-master --lib` passes (no existing test regression)
- [ ] `grep "Dependency Block Parse Outcome" CONTEXT.md` returns one line
- [ ] `grep "Phase 2e Slice 2 — Dependency Block Parser" docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` returns one line
- [ ] `git diff --stat origin/main -- crates/master/src/dispatch.rs crates/master/src/claim.rs crates/master/src/lane.rs` empty

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**Spec coverage (cross-check against issue #130 AC):**

- [x] Parses missing `## Blocked by` as root → Task 3 `parse_returns_root_when_blocked_by_section_absent`
- [x] Parses present section until next `## ` heading → Task 3 `parse_stops_at_next_top_level_heading`
- [x] Requires present section to contain ≥1 bullet → Task 3 `parse_treats_empty_blocked_by_section_as_malformed`
- [x] Accepts ref-only bullets `- #N` and `- owner/repo#N` → Task 3 `parse_returns_blockers_for_single_same_repo_ref` + cross-repo + chain
- [x] Rejects checklist / prose / URL / comma / explanatory / duplicate refs → Task 4 nine rejection tests
- [x] Rejects self-dependency → Task 5 `classify_self_dependency_is_invalid_local` + Task 6 regression
- [x] Builds in-memory dependency graph + detects cycles incl self-cycles → Task 5 two-node / three-node + Task 6 self-cycle
- [x] Classifies downstream-of-cycle / downstream-of-malformed as `untrusted_upstream_graph` → Task 5 + Task 6 (downstream-of-self)
- [x] Uses closed dependency reason-code vocabulary from #114, separate from stage ReasonCode → Task 1 wire-string regression + Task 7 disjoint regression
- [x] Unit-test coverage matrix: root, strict ref-only, malformed, duplicate, self, chain, fan-in, fan-out, cycle, downstream-of-cycle, independent-subgraph survival → All covered in Tasks 3–6

**Placeholder scan:** no `TBD` / "implement later" / unspecified error handling. Every step shows literal code. No types referenced that are not introduced by Tasks 1–5.

**Type consistency:** `DependencyRef`, `DependencyBlockParseOutcome`, `DependencyReasonCode`, `IssueDependencyClassification` are used with identical signatures across Tasks 2–7. The classifier function name `classify_dependency_graph` matches in Tasks 5, 6, 7, and the PR body.

**One known divergence from PRD wording (intentional and tested):** PRD #114 lists `dependency_cycle` and `self_dependency` as siblings; #130 prefers `SelfDependency` when an issue self-edges (PRD-conformant: a self-edge IS a 1-node cycle but the more specific code is operator-friendlier). Task 6 pins this with an explicit regression so it cannot drift later.
