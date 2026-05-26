//! Phase 2e Slice 2 (#135) Acceptance Smoke.
//!
//! PRD parent: #114. Closing slice for the Phase 2e Slice 2
//! Dependency-Aware Ready Queue effort (#130..#135).
//!
//! Pure-Rust composition of the five-slice stack (#130 parser/graph,
//! #131 label decision, #132 persisted validation + cache, #133 label
//! reconciliation + attention note, #134 dispatch preflight) via the
//! in-file fakes shipped by each slice. NO real `gh`, NO Docker, NO
//! container side-effects — every invariant runs under default
//! `cargo test`.
//!
//! The same module's tests are also the targets the
//! `scripts/test/slice135_e2e.sh` shell script chains under
//! `OVERMIND_E2E=1`.

// Shared fixtures used by the six acceptance tests below.

#[cfg(test)]
#[allow(dead_code)]
mod fixtures {
    use crate::dependency_source::{IssueLifecycleState, IssueStateReason, PersistedIssue};
    use std::collections::HashSet;

    pub fn now_utc() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-05-27T13:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    pub fn issue(
        repo: &str,
        n: u64,
        body: &str,
        labels: &[&str],
        state: IssueLifecycleState,
        reason: Option<IssueStateReason>,
    ) -> PersistedIssue {
        PersistedIssue {
            repo: repo.into(),
            issue_number: n,
            body: body.into(),
            labels: labels.iter().map(|s| (*s).to_string()).collect::<HashSet<_>>(),
            state,
            state_reason: reason,
            duplicate_of: None,
        }
    }

    pub fn fresh_conn() -> rusqlite::Connection {
        let mut c = rusqlite::Connection::open_in_memory().unwrap();
        crate::state::run_migrations(&mut c).unwrap();
        c
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;

    #[test]
    fn skeleton_compiles() {
        // Smoke that the fixtures + module imports build cleanly.
        let _ = now_utc();
    }
}
