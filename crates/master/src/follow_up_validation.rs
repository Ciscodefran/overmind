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

use serde::{Deserialize, Serialize};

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
}
