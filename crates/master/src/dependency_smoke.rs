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

    use crate::dependency_label_decision::{LabelOperation, ManagedLabel};
    use crate::dependency_preflight::{run_dispatch_preflight, FakeOpenAfkSliceLister};
    use crate::dependency_reconciliation::{FakeAttentionNoteWriter, FakeLabelApplier};
    use crate::dependency_source::{FakeIssueSource, IssueLifecycleState};

    #[tokio::test]
    async fn acceptance_root_afk_slice_becomes_ready_for_agent() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";

        source.insert_ok(issue(repo, 200, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open, None));
        lister.seed(repo, vec![200]);

        let summary = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        assert_eq!(summary.ready, 1);
        assert_eq!(summary.blocked, 0);
        assert_eq!(summary.attention, 0);
        assert_eq!(summary.attention_notes_upserted, 0);

        let calls = labels.calls_for(200);
        assert_eq!(calls.len(), 1, "exactly one label apply");
        assert!(calls[0].1.contains(&LabelOperation::Add(ManagedLabel::ReadyForAgent)));
    }

    #[tokio::test]
    async fn acceptance_downstream_stays_blocked_while_upstream_open() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";

        // 200 is the upstream root (still open). 201 depends on 200.
        source.insert_ok(issue(repo, 200, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(issue(
            repo,
            201,
            "## Blocked by\n\n- #200\n",
            &["afk-slice"],
            IssueLifecycleState::Open,
            None,
        ));
        lister.seed(repo, vec![200, 201]);

        let summary = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        assert_eq!(summary.ready, 1, "200 is ready");
        assert_eq!(summary.blocked, 1, "201 is blocked");
        assert_eq!(summary.attention, 0);
        assert_eq!(summary.attention_notes_upserted, 0, "blocked rows do not emit comments");
    }
}
