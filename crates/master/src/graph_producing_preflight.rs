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
    let mut start_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    let mut byte_cursor: usize = 0;

    // Pre-compute line byte offsets to allow slicing without re-scanning.
    let line_offsets: Vec<usize> = std::iter::once(0)
        .chain(body.match_indices('\n').map(|(i, _)| i + 1))
        .collect();

    for (idx, raw) in body.lines().enumerate() {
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
    fn resolve_output_family_covers_every_variant_via_exhaustive_match() {
        // Compile-time guard: when `OutputFamily` gains a new variant,
        // the match below stops compiling, forcing the implementer to
        // either add the variant to `resolve_output_family`'s candidates
        // table or extend this match — preventing silent omissions.
        for family in [OutputFamily::IssueDependencyGraphV1] {
            match family {
                OutputFamily::IssueDependencyGraphV1 => {
                    assert_eq!(
                        resolve_output_family(family.as_wire_str()).expect("resolvable"),
                        family,
                    );
                }
            }
        }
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
}
