//! Follow-up Request Validation — Issue #86.
//!
//! Pure, deterministic semantic validation of every `FollowUpRequest`
//! parsed off a Stage Output. The schema (closed kind enum,
//! deny_unknown_fields, required-present fields) is enforced by
//! `crate::stage::parse_stage_output`; this module layers the semantic
//! contract: non-empty title/body, GitHub-compatible labels, and
//! well-formed structured dependency hints. The closed
//! [`FollowUpRejection`] sub-reason is surfaced via the Plan Gate's
//! `error.message` (the gate maps any rejection to
//! `Failed(InvalidFollowUpRequest)` — see `plan_gate.rs`).
//!
//! On a clean validation, the structured [`NonBlockingFollowUpEvidence`]
//! is the carry-forward seam: the master records every non-blocking
//! follow-up on the parent's Workpad (via `WorkpadClaim`) so #87 can
//! create the GitHub follow-up issue + dependency link from durable
//! state, never by re-parsing the original Stage Output.
//!
//! This module is provider-agnostic, has no I/O, and never calls
//! `gh`/git/sqlite. It is exhaustively unit-tested.

use crate::stage::{FollowUpKind, FollowUpRequest};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// GitHub-compatible label allowlist: 1..=50 chars, must start with
/// alphanumeric, body may include `.`, `_`, `/`, `-`. No whitespace,
/// no commas, no control chars, no leading hyphen.
static SAFE_LABEL_RE: OnceLock<Regex> = OnceLock::new();

fn safe_label_re() -> &'static Regex {
    SAFE_LABEL_RE.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._/-]{0,49}$").expect("SAFE_LABEL_RE is a valid regex")
    })
}

/// A dependency-hint line: optional leading whitespace, `Depends-on:`
/// or `Blocked-by:` (case-insensitive), the value after the colon.
/// `[ \t]*` after the keyword is permissive — `Depends-on:#3` is
/// accepted (no space after the colon).
static DEP_HINT_LINE_RE: OnceLock<Regex> = OnceLock::new();

fn dep_hint_line_re() -> &'static Regex {
    DEP_HINT_LINE_RE.get_or_init(|| {
        Regex::new(r"(?i)^[ \t]*(?:depends-on|blocked-by)[ \t]*:[ \t]*(.*?)[ \t]*$")
            .expect("DEP_HINT_LINE_RE is a valid regex")
    })
}

/// A single dependency ref: bare `#N` or cross-repo `owner/repo#N`.
/// `owner` and `repo` allow alphanumerics, dots, hyphens, underscores
/// (GitHub's documented allowed character set).
static DEP_REF_RE: OnceLock<Regex> = OnceLock::new();

fn dep_ref_re() -> &'static Regex {
    DEP_REF_RE.get_or_init(|| {
        Regex::new(r"^(?:[A-Za-z0-9._-]+/[A-Za-z0-9._-]+)?#\d+$")
            .expect("DEP_REF_RE is a valid regex")
    })
}

/// The closed typed sub-reason a [`FollowUpRequest`] can be rejected
/// for. Serialized as snake_case; consumed by operators via the Plan
/// Gate's `error.message` and (in #87) by the follow-up issue
/// lifecycle's diagnostic surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "at")]
pub enum FollowUpRejection {
    /// `title.trim().is_empty()`. A follow-up must carry a usable
    /// summary for the operator.
    EmptyTitle,
    /// `body.trim().is_empty()`. A follow-up must carry a usable body
    /// for the operator + #87's GitHub issue body.
    EmptyBody,
    /// A label in `labels` does not match the safe allowlist
    /// `^[A-Za-z0-9][A-Za-z0-9._/-]{0,49}$`. `index` is the position
    /// of the offending label in the request's `labels` Vec.
    UnsafeLabel { index: usize },
    /// A line in `body` matched the dependency-hint prefix
    /// (`^\s*(Depends-on|Blocked-by)\s*:\s*(.+)$`, case-insensitive)
    /// but its value did not parse as a comma/whitespace-separated
    /// list of `#N` or `owner/repo#N` refs. `line_index` is the 0-based
    /// line number of the offending hint line in `body`.
    MalformedDependencyHint { line_index: usize },
    /// The kind discriminant could not be recognized. Reachable only
    /// from a programmatic constructor that bypasses the closed
    /// `FollowUpKind` serde enum (JSON callers are rejected earlier by
    /// `parse_stage_output`). Carried for contract completeness.
    UnknownKind,
}

impl FollowUpRejection {
    /// The wire string of the rejection's discriminant (same as the
    /// serde representation). Used for the Plan Gate's `error.message`
    /// and for operator-visible diagnostics.
    pub fn as_str(&self) -> &'static str {
        match self {
            FollowUpRejection::EmptyTitle => "empty_title",
            FollowUpRejection::EmptyBody => "empty_body",
            FollowUpRejection::UnsafeLabel { .. } => "unsafe_label",
            FollowUpRejection::MalformedDependencyHint { .. } => "malformed_dependency_hint",
            FollowUpRejection::UnknownKind => "unknown_kind",
        }
    }
}

/// Carry-forward record for one validated non-blocking follow-up. The
/// master records this on the parent's Workpad (`WorkpadClaim`) when
/// the Plan Gate proceeds. #87 reads it from durable state to drive
/// GitHub follow-up issue creation + dependency linking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NonBlockingFollowUpEvidence {
    /// The follow-up's `title` after validation (non-empty when
    /// trimmed; the original casing and whitespace are preserved).
    pub title: String,
    /// The validated label set, byte-identical to the source order.
    pub labels: Vec<String>,
    /// The parsed dependency-hint refs (e.g., `#42`, `owner/repo#7`).
    /// Empty when the body carried no `Depends-on:`/`Blocked-by:`
    /// lines.
    pub depends_on: Vec<String>,
}

/// (#87) Richer carry-forward record for ONE validated follow-up
/// request — captures the `kind` discriminant AND the original body
/// text (the existing [`NonBlockingFollowUpEvidence`] dropped both for
/// #86's narrower scope). The master's follow-up-issue creator
/// ([`crate::follow_up_issue_creation`]) consumes this from durable
/// Workpad state to render the created GitHub issue title/body/labels
/// and select the kind-driven dependency rendering.
///
/// `serde(deny_unknown_fields)` ensures forward-compat parsing fails
/// loud on stray keys. The struct mirrors the locked
/// [`crate::stage::FollowUpRequest`] shape except for the dropped
/// invalid-source data (every entry is post-validation, so every field
/// is canonical).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUpEvidence {
    pub kind: crate::stage::FollowUpKind,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub depends_on: Vec<String>,
    pub blocks_current_job: bool,
}

/// Reject a title that is empty or whitespace-only after trimming.
/// The original `title` string is preserved on success — the trim is
/// used only for the emptiness check.
pub fn validate_title(title: &str) -> Result<(), FollowUpRejection> {
    if title.trim().is_empty() {
        Err(FollowUpRejection::EmptyTitle)
    } else {
        Ok(())
    }
}

/// Reject a body that is empty or whitespace-only after trimming. The
/// original `body` string is preserved on success.
pub fn validate_body(body: &str) -> Result<(), FollowUpRejection> {
    if body.trim().is_empty() {
        Err(FollowUpRejection::EmptyBody)
    } else {
        Ok(())
    }
}

/// Reject any label that is empty, contains unsafe characters, or
/// exceeds 50 chars. Returns the index of the FIRST offending label
/// (so operators can pinpoint the rejection without scanning the
/// whole list).
pub fn validate_labels(labels: &[String]) -> Result<(), FollowUpRejection> {
    for (i, label) in labels.iter().enumerate() {
        if !safe_label_re().is_match(label) {
            return Err(FollowUpRejection::UnsafeLabel { index: i });
        }
    }
    Ok(())
}

/// Run the four pure validators in the locked precedence order
/// (title → body → labels → dependency hints) and return the
/// structured carry-forward evidence shape on success. The carry-
/// forward field set is identical for blocking and non-blocking
/// requests — the gate decides whether to act on it; this function
/// only enforces the contract.
pub fn validate_follow_up_request(
    r: &FollowUpRequest,
) -> Result<NonBlockingFollowUpEvidence, FollowUpRejection> {
    validate_title(&r.title)?;
    validate_body(&r.body)?;
    validate_labels(&r.labels)?;
    let depends_on = extract_dependency_hints(&r.body)?;
    Ok(NonBlockingFollowUpEvidence {
        title: r.title.clone(),
        labels: r.labels.clone(),
        depends_on,
    })
}

/// Validate every entry in a Stage Output's `follow_up_requests`. On
/// the first failure, returns the offending entry's (0-based index,
/// typed rejection). On full success, returns only the carry-forward
/// evidence for entries that are non-blocking (i.e., `kind ==
/// NonBlocking` AND `blocks_current_job == false`) — the same
/// condition that the Plan Gate's Rule 2 uses to NOT block.
///
/// The Plan Gate calls this BEFORE its Rule 2 blocking check. A
/// malformed blocking follow-up is rejected (the contract is the
/// contract); a well-formed blocking follow-up is NOT carried forward
/// (it drives the gate to Blocked instead). This is how AC3 and AC4
/// are reconciled.
pub fn validate_all_follow_up_requests(
    reqs: &[FollowUpRequest],
) -> Result<Vec<NonBlockingFollowUpEvidence>, (usize, FollowUpRejection)> {
    let mut out: Vec<NonBlockingFollowUpEvidence> = Vec::new();
    for (i, r) in reqs.iter().enumerate() {
        let validated = validate_follow_up_request(r).map_err(|e| (i, e))?;
        // Only the non-blocking subset carries forward as evidence.
        if r.kind == FollowUpKind::NonBlocking && !r.blocks_current_job {
            out.push(validated);
        }
    }
    Ok(out)
}

/// (#87) Like [`validate_all_follow_up_requests`] but returns the
/// richer [`FollowUpEvidence`] view for EVERY entry (both blocking and
/// non-blocking). Same first-match-wins precedence per entry; same
/// `Err((index, FollowUpRejection))` short-circuit. The Plan Gate
/// (`run_plan_stage`) calls BOTH this and the original helper in
/// parallel — the original drives the #86 narrower `non_blocking_
/// follow_ups` carry-forward; this drives the #87 richer
/// `follow_up_evidence` carry-forward.
///
/// Implementation (LOCKED, D-CR1): reuses the
/// [`NonBlockingFollowUpEvidence`] returned by
/// [`validate_follow_up_request`] for its already-validated `title`,
/// `labels`, and `depends_on` — no double-extraction of the dependency
/// hints, no drift risk between the two views.
pub fn validate_all_follow_up_requests_with_kind(
    reqs: &[FollowUpRequest],
) -> Result<Vec<FollowUpEvidence>, (usize, FollowUpRejection)> {
    let mut out: Vec<FollowUpEvidence> = Vec::new();
    for (i, r) in reqs.iter().enumerate() {
        let evidence = validate_follow_up_request(r).map_err(|e| (i, e))?;
        out.push(FollowUpEvidence {
            kind: r.kind,
            title: evidence.title,
            body: r.body.clone(),
            labels: evidence.labels,
            depends_on: evidence.depends_on,
            blocks_current_job: r.blocks_current_job,
        });
    }
    Ok(out)
}

/// Walk `body` line by line. For every line that matches the
/// `Depends-on:` / `Blocked-by:` prefix (case-insensitive), parse the
/// value as a list of refs separated by commas and/or whitespace.
/// Returns the concatenated refs in source order on success, or the
/// 0-based `line_index` of the first malformed hint line on failure.
///
/// Lines without the prefix are ignored — free-form body text remains
/// free-form.
pub fn extract_dependency_hints(body: &str) -> Result<Vec<String>, FollowUpRejection> {
    let mut refs: Vec<String> = Vec::new();
    for (line_index, line) in body.lines().enumerate() {
        let Some(caps) = dep_hint_line_re().captures(line) else {
            continue;
        };
        // Group 1 is the value after the colon, already right-trimmed
        // by the regex. Split on whitespace AND/OR commas.
        let value = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let tokens: Vec<&str> = value
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if tokens.is_empty() {
            return Err(FollowUpRejection::MalformedDependencyHint { line_index });
        }
        for token in tokens {
            if !dep_ref_re().is_match(token) {
                return Err(FollowUpRejection::MalformedDependencyHint { line_index });
            }
            refs.push(token.to_string());
        }
    }
    Ok(refs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejection_discriminants_serialize_snake_case_and_as_str_matches() {
        // Snake_case discriminants on serialization.
        assert_eq!(
            serde_json::to_value(FollowUpRejection::EmptyTitle).unwrap()["kind"],
            serde_json::json!("empty_title")
        );
        assert_eq!(
            serde_json::to_value(FollowUpRejection::EmptyBody).unwrap()["kind"],
            serde_json::json!("empty_body")
        );
        assert_eq!(
            serde_json::to_value(FollowUpRejection::UnsafeLabel { index: 2 }).unwrap()["kind"],
            serde_json::json!("unsafe_label")
        );
        assert_eq!(
            serde_json::to_value(FollowUpRejection::MalformedDependencyHint { line_index: 1 })
                .unwrap()["kind"],
            serde_json::json!("malformed_dependency_hint")
        );
        assert_eq!(
            serde_json::to_value(FollowUpRejection::UnknownKind).unwrap()["kind"],
            serde_json::json!("unknown_kind")
        );

        // as_str matches the wire discriminant exactly.
        assert_eq!(FollowUpRejection::EmptyTitle.as_str(), "empty_title");
        assert_eq!(FollowUpRejection::EmptyBody.as_str(), "empty_body");
        assert_eq!(
            FollowUpRejection::UnsafeLabel { index: 0 }.as_str(),
            "unsafe_label"
        );
        assert_eq!(
            FollowUpRejection::MalformedDependencyHint { line_index: 0 }.as_str(),
            "malformed_dependency_hint"
        );
        assert_eq!(FollowUpRejection::UnknownKind.as_str(), "unknown_kind");
    }

    #[test]
    fn non_blocking_follow_up_evidence_round_trips_through_json() {
        let e = NonBlockingFollowUpEvidence {
            title: "Migrate config".to_string(),
            labels: vec!["tech-debt".to_string(), "infra".to_string()],
            depends_on: vec!["#42".to_string(), "owner/repo#7".to_string()],
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: NonBlockingFollowUpEvidence = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);

        // deny_unknown_fields rejects extra keys (forward compat guard).
        let bad = r#"{"title":"x","labels":[],"depends_on":[],"sneaky":1}"#;
        let err = serde_json::from_str::<NonBlockingFollowUpEvidence>(bad).expect_err("extra");
        assert!(err.to_string().contains("sneaky"));
    }

    #[test]
    fn validate_title_rejects_empty_and_whitespace_only() {
        // Empty.
        assert_eq!(validate_title(""), Err(FollowUpRejection::EmptyTitle));
        // Whitespace-only after trim.
        assert_eq!(validate_title("   "), Err(FollowUpRejection::EmptyTitle));
        assert_eq!(validate_title("\t\n  "), Err(FollowUpRejection::EmptyTitle));
        // A non-empty title with surrounding whitespace passes (whitespace
        // is preserved — only the empty-check trims).
        assert!(validate_title("  Migrate the auth layer  ").is_ok());
        assert!(validate_title("non-empty").is_ok());
    }

    #[test]
    fn validate_body_rejects_empty_and_whitespace_only() {
        assert_eq!(validate_body(""), Err(FollowUpRejection::EmptyBody));
        assert_eq!(validate_body("   "), Err(FollowUpRejection::EmptyBody));
        assert!(validate_body("anything non-empty").is_ok());
    }

    #[test]
    fn validate_labels_accepts_safe_set() {
        // GitHub-compatible labels: alphanumeric first char, alphanum +
        // dot/underscore/slash/hyphen body, 1..=50 chars.
        let safe = vec![
            "bug".to_string(),
            "tech-debt".to_string(),
            "area/auth".to_string(),
            "P0".to_string(),
            "v1.2.3".to_string(),
            "a".repeat(50), // exactly 50 chars
        ];
        assert!(validate_labels(&safe).is_ok());
    }

    #[test]
    fn validate_labels_rejects_each_unsafe_shape_with_index() {
        // Empty label.
        let labels = vec!["ok".to_string(), "".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 1 })
        );
        // Leading hyphen (mimics a CLI flag).
        let labels = vec!["-bad".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Whitespace inside.
        let labels = vec!["bad label".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Comma inside (CSV injection vector).
        let labels = vec!["bug,critical".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Newline (parser-injection vector).
        let labels = vec!["bug\nactive".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Length > 50 (GitHub's documented limit is 50).
        let too_long = "a".repeat(51);
        let labels = vec![too_long];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
        // Leading whitespace.
        let labels = vec!["good".to_string(), " trailing".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 1 })
        );
        // Control char.
        let labels = vec!["bad\x01tag".to_string()];
        assert_eq!(
            validate_labels(&labels),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );
    }

    #[test]
    fn validate_labels_empty_vector_is_accepted() {
        // A follow-up may carry zero labels (Plan Gate Rule 2 still fires
        // on a blocking kind regardless of labels).
        assert!(validate_labels(&[]).is_ok());
    }

    #[test]
    fn extract_dependency_hints_finds_well_formed_refs_in_body() {
        let body = "Some context.\n\
                    Depends-on: #42\n\
                    More prose.\n\
                    blocked-by: owner/repo#7, #99\n\
                    Closing line.";
        let v = extract_dependency_hints(body).expect("valid refs parse");
        assert_eq!(v, vec!["#42", "owner/repo#7", "#99"]);
    }

    #[test]
    fn extract_dependency_hints_ignores_lines_without_the_prefix() {
        let body = "Free-form text that mentions #42 inline (not a hint)\n\
                    and another line with no prefix at all.";
        let v = extract_dependency_hints(body).expect("no hint lines is ok");
        assert!(v.is_empty(), "no hint lines parsed: {v:?}");
    }

    #[test]
    fn extract_dependency_hints_is_case_insensitive_at_line_start() {
        let body = "DEPENDS-ON: #1\n\
                    blocked-By: #2\n\
                    Depends-On:#3"; // no space after colon also accepted
        let v = extract_dependency_hints(body).expect("case-insensitive");
        assert_eq!(v, vec!["#1", "#2", "#3"]);
    }

    #[test]
    fn extract_dependency_hints_rejects_malformed_ref_with_line_index() {
        // Line 1 is the malformed hint line (0-based: "Depends-on:" itself).
        let body = "Intro\n\
                    Depends-on: #foo\n\
                    Outro";
        assert_eq!(
            extract_dependency_hints(body),
            Err(FollowUpRejection::MalformedDependencyHint { line_index: 1 })
        );

        // The second `blocked-by:` line is malformed; the FIRST is fine.
        let body = "Depends-on: #42\n\
                    blocked-by: ##99\n\
                    Outro";
        assert_eq!(
            extract_dependency_hints(body),
            Err(FollowUpRejection::MalformedDependencyHint { line_index: 1 })
        );

        // An entirely empty value after the colon is also malformed.
        let body = "Depends-on:";
        assert_eq!(
            extract_dependency_hints(body),
            Err(FollowUpRejection::MalformedDependencyHint { line_index: 0 })
        );
    }

    #[test]
    fn extract_dependency_hints_accepts_comma_and_whitespace_separators() {
        let body = "Depends-on: #1, #2 #3,#4";
        let v = extract_dependency_hints(body).expect("mixed separators ok");
        assert_eq!(v, vec!["#1", "#2", "#3", "#4"]);
    }

    use crate::stage::{FollowUpKind, FollowUpRequest};

    fn req(
        kind: FollowUpKind,
        title: &str,
        body: &str,
        labels: Vec<&str>,
        blocks: bool,
    ) -> FollowUpRequest {
        FollowUpRequest {
            kind,
            title: title.to_string(),
            body: body.to_string(),
            labels: labels.iter().map(|s| s.to_string()).collect(),
            blocks_current_job: blocks,
        }
    }

    #[test]
    fn validate_follow_up_request_accepts_blocking_with_well_formed_dep_hint() {
        let r = req(
            FollowUpKind::Blocking,
            "Ship #99 first",
            "We need PR #99 to land before this can proceed.\n\
             Depends-on: #99",
            vec!["dependency"],
            true,
        );
        let validated = validate_follow_up_request(&r).expect("well-formed");
        // The carry-forward evidence builder echoes the structured shape
        // verbatim — the validator itself does not normalize.
        assert_eq!(validated.depends_on, vec!["#99"]);
    }

    #[test]
    fn validate_follow_up_request_accepts_non_blocking_without_dep_hints() {
        let r = req(
            FollowUpKind::NonBlocking,
            "Clean up the deprecated config keys",
            "Free-form body, no Depends-on line. Free to ignore the parent.",
            vec!["tech-debt"],
            false,
        );
        let v = validate_follow_up_request(&r).expect("non-blocking ok");
        assert!(v.depends_on.is_empty());
    }

    #[test]
    fn validate_follow_up_request_first_match_precedence_title_then_body_then_labels_then_dep_hint()
    {
        // Title is the FIRST check: an empty title trumps an unsafe
        // label that comes later.
        let r = req(
            FollowUpKind::Blocking,
            "  ",
            "fine body",
            vec!["-bad"],
            true,
        );
        assert_eq!(
            validate_follow_up_request(&r),
            Err(FollowUpRejection::EmptyTitle)
        );

        // With a good title, body is the SECOND check.
        let r = req(FollowUpKind::Blocking, "ok", "", vec!["-bad"], true);
        assert_eq!(
            validate_follow_up_request(&r),
            Err(FollowUpRejection::EmptyBody)
        );

        // With good title/body, labels are the THIRD check.
        let r = req(
            FollowUpKind::Blocking,
            "ok",
            "fine\nDepends-on: #notanumber",
            vec!["-bad"],
            true,
        );
        assert_eq!(
            validate_follow_up_request(&r),
            Err(FollowUpRejection::UnsafeLabel { index: 0 })
        );

        // With good title/body/labels, dep hints are the FOURTH check.
        let r = req(
            FollowUpKind::Blocking,
            "ok",
            "fine\nDepends-on: #notanumber",
            vec!["ok"],
            true,
        );
        assert_eq!(
            validate_follow_up_request(&r),
            Err(FollowUpRejection::MalformedDependencyHint { line_index: 1 })
        );
    }

    #[test]
    fn validate_follow_up_request_blocking_kind_is_carried_through_via_blocks_flag() {
        // The validator does not look at FollowUpKind directly — the
        // Plan Gate's Rule 2 already classifies kind. The validator's
        // job is the contract: well-formed-ness of the *payload*.
        // A blocking kind with valid payload passes; the gate then
        // decides Blocked.
        let r = req(FollowUpKind::Blocking, "blocker", "body", vec![], true);
        let v = validate_follow_up_request(&r).expect("ok");
        // The carry-forward only surfaces non-blocking follow-ups.
        // The validator returns the validated request shape regardless;
        // the gate decides what to do with it.
        assert!(v.depends_on.is_empty());
    }

    #[test]
    fn validate_all_follow_up_requests_returns_only_non_blocking_evidence() {
        // The Plan Gate's helper aggregator: given a slice of requests,
        // validates each in order. On any rejection, returns the first
        // (index, rejection). On full success, returns the
        // carry-forward evidence Vec, populated only from non-blocking
        // (kind == NonBlocking && blocks_current_job == false)
        // entries — the same condition the gate uses to NOT block.
        let reqs = vec![
            req(
                FollowUpKind::NonBlocking,
                "nb1",
                "body1\nDepends-on: #1",
                vec![],
                false,
            ),
            // A blocking entry is validated but NOT carried-forward as
            // non-blocking evidence (the gate handles it separately).
            req(FollowUpKind::Blocking, "b1", "body2", vec![], true),
            req(FollowUpKind::NonBlocking, "nb2", "body3", vec!["nb"], false),
        ];
        let v = validate_all_follow_up_requests(&reqs).expect("ok");
        assert_eq!(
            v.len(),
            2,
            "only the two non-blocking entries carry forward"
        );
        assert_eq!(v[0].title, "nb1");
        assert_eq!(v[0].depends_on, vec!["#1"]);
        assert_eq!(v[1].title, "nb2");
        assert_eq!(v[1].labels, vec!["nb"]);

        // The first rejection short-circuits and returns (index, kind).
        let bad = vec![
            req(FollowUpKind::NonBlocking, "ok", "body", vec![], false),
            req(FollowUpKind::Blocking, "", "body", vec![], true),
        ];
        assert_eq!(
            validate_all_follow_up_requests(&bad),
            Err((1, FollowUpRejection::EmptyTitle))
        );
    }

    #[test]
    fn follow_up_evidence_round_trips_through_json() {
        let e = FollowUpEvidence {
            kind: FollowUpKind::Blocking,
            title: "ship #99".into(),
            body: "Required dependency.\nDepends-on: #99".into(),
            labels: vec!["dependency".into()],
            depends_on: vec!["#99".into()],
            blocks_current_job: true,
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: FollowUpEvidence = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);

        // deny_unknown_fields rejects extra keys.
        let bad = r#"{"kind":"blocking","title":"x","body":"y","labels":[],"depends_on":[],"blocks_current_job":false,"sneaky":1}"#;
        let err = serde_json::from_str::<FollowUpEvidence>(bad).expect_err("extra");
        assert!(err.to_string().contains("sneaky"));
    }

    #[test]
    fn validate_all_follow_up_requests_with_kind_returns_both_kinds_in_source_order() {
        let reqs = vec![
            req(
                FollowUpKind::NonBlocking,
                "nb1",
                "body1\nDepends-on: #1",
                vec![],
                false,
            ),
            req(FollowUpKind::Blocking, "b1", "body2", vec!["dep"], true),
            req(FollowUpKind::NonBlocking, "nb2", "body3", vec!["nb"], false),
        ];
        let v = validate_all_follow_up_requests_with_kind(&reqs).expect("ok");
        assert_eq!(v.len(), 3, "every kind carries forward");
        assert_eq!(v[0].kind, FollowUpKind::NonBlocking);
        assert_eq!(v[0].title, "nb1");
        assert_eq!(v[0].body, "body1\nDepends-on: #1");
        assert_eq!(v[0].depends_on, vec!["#1"]);
        assert_eq!(v[1].kind, FollowUpKind::Blocking);
        assert!(v[1].blocks_current_job);
        assert_eq!(v[1].labels, vec!["dep"]);
        assert_eq!(v[2].kind, FollowUpKind::NonBlocking);

        // First rejection short-circuits and returns (index, kind).
        let bad = vec![
            req(FollowUpKind::Blocking, "ok", "body", vec![], true),
            req(FollowUpKind::NonBlocking, "", "body", vec![], false),
        ];
        assert_eq!(
            validate_all_follow_up_requests_with_kind(&bad),
            Err((1, FollowUpRejection::EmptyTitle))
        );
    }

    #[test]
    fn validate_all_with_kind_runs_same_first_match_wins_precedence_per_entry() {
        // Title → body → labels → dep hints, per request.
        let r = req(
            FollowUpKind::Blocking,
            "  ",         // empty title
            "fine body",  // OK
            vec!["-bad"], // would be unsafe_label
            true,
        );
        assert_eq!(
            validate_all_follow_up_requests_with_kind(std::slice::from_ref(&r)),
            Err((0, FollowUpRejection::EmptyTitle))
        );
    }
}
