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
use std::collections::{HashMap, HashSet};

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
        // Tighten the sentinel so a bare ref-only line like `#42` (which is
        // NOT a heading — it should surface as a malformed non-dash bullet)
        // does not silently terminate the section. `"##"` with no trailing
        // content still parses as a heading line in CommonMark; `"# "` single-
        // hash top-level headings are non-canonical in GitHub-issue bodies and
        // are intentionally not treated as terminators here.
        if trimmed.starts_with("## ") || trimmed == "##" {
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
    if repo.contains('/') {
        return Err("cross-repo bullet has multiple `/` in owner/repo".into());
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
        // Precedence (highest → lowest):
        //   1. SelfDependency        (most-specific operator-facing cause —
        //                             must win even when the same issue also
        //                             participates in a multi-node cycle via
        //                             its non-self edges)
        //   2. DependencyCycle       (via cycle_members from the DFS)
        //   3. Other local_invalid   (MalformedDependencyBlock,
        //                             DuplicateDependencyRef, …)
        //   4. UntrustedUpstream     (transitive walk to any invalid ancestor)
        //   5. HasBlockers / Root    (trusted shapes)
        if matches!(
            local_invalid.get(&issue),
            Some((DependencyReasonCode::SelfDependency, _))
        ) {
            let (reason, detail) = local_invalid.get(&issue).expect("checked just above");
            out.insert(
                issue,
                IssueDependencyClassification::InvalidLocal {
                    reason: *reason,
                    detail: detail.clone(),
                },
            );
            continue;
        }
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
    let mut stack: Vec<u64> = {
        let mut v = edges.get(&start).cloned().unwrap_or_default();
        v.sort_unstable();
        v.reverse();
        v
    };
    let mut visited: HashSet<u64> = HashSet::new();
    visited.insert(start);
    // Iterative DFS via Vec stack; stop at first invalid we find.
    // Deterministic across runs: at every level we sort children before
    // reversing-and-pushing so Vec::pop yields ascending issue numbers.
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

    #[test]
    fn parse_rejects_cross_repo_ref_with_multiple_slashes() {
        // GitHub repo names cannot contain `/`; a bullet like
        // `- a/b/c#5` is malformed rather than being silently
        // accepted as owner=`a`, repo=`b/c`.
        assert_malformed(
            "## Blocked by\n\n- a/b/c#5\n",
            DependencyReasonCode::MalformedDependencyBlock,
        );
    }

    #[test]
    fn parse_does_not_terminate_section_on_bare_hash_ref_line() {
        // A bare `#42` line inside the section is NOT a heading; it must
        // surface as a malformed (non-dash) bullet, not silently terminate
        // the section as if the rest of the block were empty.
        let body = "## Blocked by\n\n#42\n\n## Acceptance criteria\n";
        let r = parse_dependency_block(body);
        assert!(matches!(
            r,
            DependencyBlockParseOutcome::Malformed {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                ..
            }
        ));
    }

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
    fn classify_self_dependency_wins_over_mixed_multi_node_cycle() {
        // 130 has blockers [130, 131] AND 131 has blockers [130]. The self
        // edge AND the 130<->131 cycle both apply. SelfDependency must win
        // over DependencyCycle so the operator sees the more specific cause.
        let out = classify(vec![
            blockers_input(130, &[130, 131]),
            blockers_input(131, &[130]),
        ]);
        match out.get(&130).unwrap() {
            IssueDependencyClassification::InvalidLocal { reason, .. } => {
                assert_eq!(*reason, DependencyReasonCode::SelfDependency);
            }
            other => panic!("expected SelfDependency, got {other:?}"),
        }
        // 131 was a real cycle member with no self-edge: keep DependencyCycle.
        assert!(matches!(
            out.get(&131),
            Some(IssueDependencyClassification::InvalidLocal {
                reason: DependencyReasonCode::DependencyCycle,
                ..
            })
        ));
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
}
