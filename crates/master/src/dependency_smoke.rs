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

    #[tokio::test]
    async fn acceptance_closing_root_promotes_downstream_to_ready() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";

        // First pass: 200 open, 201 blocked.
        source.insert_ok(issue(repo, 200, "x", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(issue(
            repo,
            201,
            "## Blocked by\n\n- #200\n",
            &["afk-slice"],
            IssueLifecycleState::Open,
            None,
        ));
        lister.seed(repo, vec![200, 201]);
        let first = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();
        assert_eq!(first.blocked, 1);

        // Now close 200 as Completed (the operator merged the PR). 201
        // should promote to ready on the next preflight.
        source.insert_ok(issue(
            repo,
            200,
            "x",
            &["afk-slice"],
            IssueLifecycleState::Closed,
            Some(crate::dependency_source::IssueStateReason::Completed),
        ));
        // 200 is no longer "open afk-slice", so the lister returns just 201.
        lister.seed(repo, vec![201]);
        let second = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        assert_eq!(second.ready, 1, "201 is now ready after 200 completed");
        assert_eq!(second.blocked, 0);
        assert_eq!(second.attention, 0);

        // The second call should include Remove(DependencyBlocked) + Add(ReadyForAgent)
        // for 201 (the existing labels need not be tracked by the fake — the engine
        // emits both ops regardless).
        let calls_201_second_pass: Vec<_> = labels
            .calls()
            .into_iter()
            .filter(|(_, n, _)| *n == 201)
            .collect();
        // Two calls total for 201 across the two passes; the second pass must
        // include the ready-for-agent add.
        assert_eq!(calls_201_second_pass.len(), 2);
        let last_ops = &calls_201_second_pass.last().unwrap().2;
        assert!(last_ops.contains(&LabelOperation::Add(ManagedLabel::ReadyForAgent)));
    }

    #[tokio::test]
    async fn acceptance_dependency_cycle_becomes_dependency_attention() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";

        // 200 <-> 201 cycle.
        source.insert_ok(issue(
            repo,
            200,
            "## Blocked by\n\n- #201\n",
            &["afk-slice"],
            IssueLifecycleState::Open,
            None,
        ));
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

        assert_eq!(summary.attention, 2, "both cycle members are attention");
        assert_eq!(summary.attention_notes_upserted, 2);
        // Each issue gets ONE attention note in this single pass.
        assert_eq!(notes.upsert_count_for(repo, 200), 1);
        assert_eq!(notes.upsert_count_for(repo, 201), 1);
        let note = notes.note_for(repo, 200).unwrap();
        assert!(note.starts_with("## Dependency Attention\n"));
        assert!(note.contains("dependency_cycle"));
    }

    #[tokio::test]
    async fn acceptance_normal_blocked_or_promoted_emits_no_comments() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";

        // 200 root (will promote → ready). 201 depends on 200 (will be blocked).
        source.insert_ok(issue(repo, 200, "x", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(issue(
            repo,
            201,
            "## Blocked by\n\n- #200\n",
            &["afk-slice"],
            IssueLifecycleState::Open,
            None,
        ));
        lister.seed(repo, vec![200, 201]);

        run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        assert_eq!(notes.upsert_count_for(repo, 200), 0, "ready row emits no comment");
        assert_eq!(notes.upsert_count_for(repo, 201), 0, "blocked row emits no comment");
    }

    #[tokio::test]
    async fn acceptance_attention_upserts_one_dependency_attention_note() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";

        // Self-dependency → SelfDependency attention.
        source.insert_ok(issue(
            repo,
            200,
            "## Blocked by\n\n- #200\n",
            &["afk-slice"],
            IssueLifecycleState::Open,
            None,
        ));
        lister.seed(repo, vec![200]);

        run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        assert_eq!(notes.upsert_count_for(repo, 200), 1, "exactly one note per pass");
        let note = notes.note_for(repo, 200).unwrap();
        assert!(note.starts_with("## Dependency Attention\n"));
        assert!(note.contains("self_dependency"));
    }
}
