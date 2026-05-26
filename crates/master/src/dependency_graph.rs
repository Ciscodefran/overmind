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
}
