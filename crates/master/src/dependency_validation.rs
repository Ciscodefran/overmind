//! Phase 2e Slice 2 (#132) Persisted Dependency Validation + Cache.
//!
//! PRD parent: #114. Slice plan:
//! `docs/superpowers/plans/2026-05-26-issue-132-persisted-dependency-validation-and-cache.md`
//!
//! Composes #130's parser/graph + #131's label decision engine on top of
//! #132's `IssueSource` seam. The entrypoint `validate_persisted_dependency_graph`
//! re-reads every issue body via the source seam, computes a body hash,
//! parses dependencies, classifies the in-memory graph, derives closure
//! state for every blocker from the persisted upstream, computes the
//! label decision, and writes one durable row per issue into the
//! migration-v10 `dependency_resolution_cache` table.
//!
//! The cache is AUDIT, not source of truth — `is_cache_row_stale` lets
//! the dispatch preflight (#134) demand a fresh re-read before promotion.

use crate::dependency_label_decision::BlockerClosureState;
use crate::dependency_source::{
    IssueFetchError, IssueLifecycleState, IssueStateReason, PersistedIssue,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Hex-lowercase sha256 of the persisted issue body. The cache stores
/// this value to detect drift between agent-drafted body and the body
/// GitHub actually persisted.
pub fn compute_body_hash(body: &str) -> String {
    let mut h = Sha256::new();
    h.update(body.as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out.iter() {
        use std::fmt::Write as _;
        write!(&mut s, "{b:02x}").unwrap();
    }
    s
}

/// Map a persisted-issue fetch result + lifecycle state to a
/// `BlockerClosureState` per PRD #114.
///
/// `None` means the upstream was not even seen in the input map; this
/// surfaces as `MissingRef`. `Err(NotFound)` / `Err(Unauthorized)` /
/// `Err(Other)` are all conservative fail-closed: 404 ⇒ `MissingRef`,
/// 403/other ⇒ `UnreadableRef`. Closed-duplicate without a known target
/// is `ClosedDuplicateAmbiguous`.
pub fn derive_blocker_closure_state(
    fetched: Option<&std::result::Result<PersistedIssue, IssueFetchError>>,
    duplicate_target: Option<&PersistedIssue>,
) -> BlockerClosureState {
    let Some(result) = fetched else {
        return BlockerClosureState::MissingRef;
    };
    let issue = match result {
        Ok(i) => i,
        Err(IssueFetchError::NotFound) => return BlockerClosureState::MissingRef,
        Err(IssueFetchError::Unauthorized) | Err(IssueFetchError::Other(_)) => {
            return BlockerClosureState::UnreadableRef;
        }
    };
    match (issue.state, issue.state_reason) {
        (IssueLifecycleState::Open, _) => BlockerClosureState::Open,
        (IssueLifecycleState::Closed, Some(IssueStateReason::Completed))
        | (IssueLifecycleState::Closed, None) => BlockerClosureState::ClosedCompleted,
        (IssueLifecycleState::Closed, Some(IssueStateReason::NotPlanned)) => {
            BlockerClosureState::ClosedNotPlanned
        }
        (IssueLifecycleState::Closed, Some(IssueStateReason::Duplicate)) => match duplicate_target {
            None => BlockerClosureState::ClosedDuplicateAmbiguous,
            Some(t) => match (t.state, t.state_reason) {
                (IssueLifecycleState::Open, _) => BlockerClosureState::ClosedDuplicateStillOpen,
                (IssueLifecycleState::Closed, Some(IssueStateReason::Completed))
                | (IssueLifecycleState::Closed, None) => {
                    BlockerClosureState::ClosedDuplicateResolved
                }
                _ => BlockerClosureState::ClosedDuplicateAmbiguous,
            },
        },
    }
}

/// One durable row in the migration-v10 cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyResolutionCacheRow {
    pub issue_number: u64,
    pub repo: String,
    pub body_hash: String,
    pub parse_status: String,
    pub parse_reason: Option<String>,
    /// JSON serialization of `Vec<DependencyRef>` (or `[]`).
    pub blockers_json: String,
    pub classification: String,
    pub classification_reason: Option<String>,
    /// JSON object: each blocker's `DependencyRef` (as JSON) -> closure-state wire.
    pub upstream_states_json: String,
    pub label_decision: String,
    pub label_decision_reason: Option<String>,
    /// JSON array of `{op,label}` records.
    pub last_label_ops_json: String,
    pub check_time: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn body_hash_is_deterministic_and_64_hex_chars() {
        let h1 = compute_body_hash("## Blocked by\n\n- #42\n");
        let h2 = compute_body_hash("## Blocked by\n\n- #42\n");
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
        assert!(h1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn body_hash_differs_when_body_differs() {
        let h1 = compute_body_hash("## Blocked by\n\n- #42\n");
        let h2 = compute_body_hash("## Blocked by\n\n- #43\n");
        assert_ne!(h1, h2);
    }

    fn open_issue() -> PersistedIssue {
        PersistedIssue {
            repo: "Ciscodefran/overmind".into(),
            issue_number: 1,
            body: "x".into(),
            labels: HashSet::new(),
            state: IssueLifecycleState::Open,
            state_reason: None,
            duplicate_of: None,
        }
    }

    fn closed_with(reason: Option<IssueStateReason>) -> PersistedIssue {
        let mut p = open_issue();
        p.state = IssueLifecycleState::Closed;
        p.state_reason = reason;
        p
    }

    #[test]
    fn closure_open_maps_to_open() {
        let r = Ok(open_issue());
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::Open);
    }

    #[test]
    fn closure_closed_completed_maps_to_completed() {
        let r = Ok(closed_with(Some(IssueStateReason::Completed)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedCompleted);
    }

    #[test]
    fn closure_closed_no_reason_treated_as_completed() {
        let r = Ok(closed_with(None));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedCompleted);
    }

    #[test]
    fn closure_closed_not_planned() {
        let r = Ok(closed_with(Some(IssueStateReason::NotPlanned)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedNotPlanned);
    }

    #[test]
    fn closure_closed_duplicate_no_target_is_ambiguous() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedDuplicateAmbiguous);
    }

    #[test]
    fn closure_closed_duplicate_target_open_is_still_open() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = open_issue();
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateStillOpen);
    }

    #[test]
    fn closure_closed_duplicate_target_completed_is_resolved() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = closed_with(Some(IssueStateReason::Completed));
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateResolved);
    }

    #[test]
    fn closure_closed_duplicate_target_not_planned_is_ambiguous() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = closed_with(Some(IssueStateReason::NotPlanned));
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateAmbiguous);
    }

    #[test]
    fn closure_not_found_is_missing_ref() {
        let r = Err(IssueFetchError::NotFound);
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::MissingRef);
    }

    #[test]
    fn closure_unauthorized_is_unreadable_ref() {
        let r = Err(IssueFetchError::Unauthorized);
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::UnreadableRef);
    }

    #[test]
    fn closure_other_is_unreadable_ref_fail_closed() {
        let r = Err(IssueFetchError::Other("transient".into()));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::UnreadableRef);
    }

    #[test]
    fn closure_unfetched_is_missing_ref() {
        let s = derive_blocker_closure_state(None, None);
        assert_eq!(s, BlockerClosureState::MissingRef);
    }
}
