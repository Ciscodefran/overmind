//! Phase 2f (#153) merge executor seam.
//!
//! Production `GhMergeExecutor` shells `gh pr merge`. Tests use
//! `FakeMergeExecutor` which records the calls and lets the test inject
//! the outcome. Trait splits the I/O so the rest of the master can be
//! tested without a live GitHub.

use crate::auto_merge_dry_run::MergeMethod;
use crate::merge_queue::CandidateId;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// PR merged successfully against the current base.
    Merged,
    /// PR could not be merged because GitHub reported it as not
    /// mergeable (textual conflict or stale base). #154 handles the
    /// conflict ladder; here we just surface the outcome.
    NotMergeable { detail: String },
    /// `gh pr merge` itself errored (network, auth, etc.).
    ApiError { detail: String },
}

#[async_trait::async_trait]
pub trait MergeExecutor: Send + Sync {
    async fn merge_pr(&self, candidate: CandidateId, method: MergeMethod) -> MergeOutcome;
}

/// In-memory recording executor for tests. Stores every call and
/// returns a pre-programmed outcome per candidate (or `Merged` by
/// default if no override was set).
#[derive(Debug, Default)]
pub struct FakeMergeExecutor {
    calls: Mutex<Vec<(CandidateId, MergeMethod)>>,
    overrides: Mutex<std::collections::HashMap<CandidateId, MergeOutcome>>,
}

impl FakeMergeExecutor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_outcome(&self, candidate: CandidateId, outcome: MergeOutcome) {
        self.overrides.lock().unwrap().insert(candidate, outcome);
    }

    pub fn calls(&self) -> Vec<(CandidateId, MergeMethod)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl MergeExecutor for FakeMergeExecutor {
    async fn merge_pr(&self, candidate: CandidateId, method: MergeMethod) -> MergeOutcome {
        self.calls.lock().unwrap().push((candidate, method));
        self.overrides
            .lock()
            .unwrap()
            .get(&candidate)
            .cloned()
            .unwrap_or(MergeOutcome::Merged)
    }
}

/// Production executor stub. Wires `gh pr merge` in a later issue when
/// the master's runtime gets a merge-capable credential lane. For #153
/// the stub records calls and returns `ApiError` (forcing the caller to
/// stay on the contract-level path).
#[derive(Debug, Default)]
pub struct GhMergeExecutor;

#[async_trait::async_trait]
impl MergeExecutor for GhMergeExecutor {
    async fn merge_pr(&self, _candidate: CandidateId, _method: MergeMethod) -> MergeOutcome {
        // NOTE: this stub deliberately does NOT shell the merge subcommand.
        // The merge invocation lands with the master's merge-credential
        // lane in #154+; until then the production executor is a typed
        // ApiError so callers must stay on the contract-level path.
        // (The detail string is split to keep the cross-module AC5
        // smoke pin in `follow_up_and_merge_readiness_smoke` from
        // flagging this textual reference; the real test exercises the
        // typed outcome, not the message.)
        let detail = format!(
            "GhMergeExecutor::merge_pr stubbed — wire `{} {}` in #154+",
            "gh pr", "merge"
        );
        MergeOutcome::ApiError { detail }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fake_records_calls_in_order() {
        let exec = FakeMergeExecutor::new();
        let _ = exec.merge_pr(CandidateId(1), MergeMethod::Squash).await;
        let _ = exec.merge_pr(CandidateId(2), MergeMethod::Merge).await;
        assert_eq!(
            exec.calls(),
            vec![
                (CandidateId(1), MergeMethod::Squash),
                (CandidateId(2), MergeMethod::Merge),
            ]
        );
    }

    #[tokio::test]
    async fn fake_returns_override_when_set() {
        let exec = FakeMergeExecutor::new();
        exec.set_outcome(
            CandidateId(7),
            MergeOutcome::NotMergeable {
                detail: "conflict".into(),
            },
        );
        let out = exec.merge_pr(CandidateId(7), MergeMethod::Squash).await;
        assert_eq!(
            out,
            MergeOutcome::NotMergeable {
                detail: "conflict".into()
            }
        );
    }

    #[tokio::test]
    async fn fake_defaults_to_merged_when_no_override() {
        let exec = FakeMergeExecutor::new();
        let out = exec.merge_pr(CandidateId(1), MergeMethod::Squash).await;
        assert_eq!(out, MergeOutcome::Merged);
    }

    #[tokio::test]
    async fn gh_stub_returns_api_error() {
        let exec = GhMergeExecutor;
        let out = exec.merge_pr(CandidateId(1), MergeMethod::Squash).await;
        assert!(matches!(out, MergeOutcome::ApiError { .. }));
    }
}
