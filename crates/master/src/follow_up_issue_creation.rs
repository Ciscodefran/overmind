//! Follow-up Issue Creation — Issue #87.
//!
//! The master-owned async seam that turns validated [`FollowUpEvidence`]
//! entries (recorded on the parent Workpad by #86's Plan Gate pass)
//! into real GitHub issues, linked to the parent via the issue body.
//! Agents do NOT create issues — every mutation to GitHub goes through
//! this module's [`FollowUpIssueCreator`] trait (production:
//! [`GhFollowUpIssueCreator`] shells `gh issue create`; tests:
//! [`FakeFollowUpIssueCreator`] is in-memory).
//!
//! Idempotency is by source-index alignment: the orchestrator iterates
//! the durable `follow_up_evidence` Vec and skips any index already
//! recorded on `created_follow_ups`. Content-based dedup (the same
//! follow-up request seen twice across stages) is #90's scope.
//!
//! [`FollowUpEvidence`]: crate::follow_up_validation::FollowUpEvidence

use serde::{Deserialize, Serialize};

/// (#87) The Workpad record of ONE master-created follow-up GitHub
/// issue. Persisted on the parent Workpad's `WorkpadClaim.created_
/// follow_ups: Vec<CreatedFollowUp>` field.
///
/// **INVARIANT**: `kind` mirrors
/// `follow_up_evidence[source_index].kind` — the two are written
/// atomically by the orchestrator from the same evidence entry; the
/// field is mirrored for `render_workpad_body` convenience so callers
/// don't need to cross-reference on every render. A future slice that
/// reorders or rewrites `follow_up_evidence` MUST also update the
/// mirror or drop the linkage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatedFollowUp {
    /// Index into the parent's `follow_up_evidence: Vec<FollowUpEvidence>`
    /// that this issue was created from. Drives source-index
    /// idempotency on re-run.
    pub source_index: usize,
    /// The created child issue's GitHub issue number.
    pub issue_number: u64,
    /// The created child issue's full URL (as returned by
    /// `gh issue create` on stdout).
    pub issue_url: String,
    /// Mirrors `follow_up_evidence[source_index].kind` for convenience
    /// (so callers don't need to cross-reference).
    pub kind: crate::stage::FollowUpKind,
    /// RFC3339-millis timestamp of creation, matching the rest of the
    /// crate's timestamp idiom.
    pub created_at: String,
}
