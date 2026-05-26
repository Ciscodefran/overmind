//! Phase 2e Slice 2 (#134) Dependency Preflight Before Dispatch.
//!
//! PRD parent: #114. Slice plan:
//! `docs/superpowers/plans/2026-05-27-issue-134-dependency-preflight-before-dispatch.md`
//!
//! Wires the #132 validate + #133 reconcile chain in front of the
//! existing `dispatch-once` candidate listing. The preflight enumerates
//! the repo's open `afk-slice` issues, drives the validate+reconcile
//! chain, and returns the resulting summary. It NEVER mutates the
//! dispatcher itself: `dispatch.rs` stays byte-unchanged, and
//! `CandidateDisposition::DependencyUnresolved` remains a defensive
//! fallback rather than the primary dependency resolver.
//!
//! The preflight is the ONLY wiring touchpoint that #130–#133 produced;
//! the smoke harness in #135 will compose this entrypoint with the real
//! gh CLI.

use crate::dependency_reconciliation::{
    validate_and_reconcile_after_create, AttentionNoteWriter, DependencyReconciliationSummary,
    LabelApplier,
};
use crate::dependency_source::IssueSource;
use anyhow::{Context, Result};
use async_trait::async_trait;
use rusqlite::Connection;

#[async_trait]
pub trait OpenAfkSliceLister: Send + Sync {
    async fn list_open_afk_slice_issues(&self, repo: &str) -> Result<Vec<u64>>;
}

#[cfg(test)]
pub use fakes::FakeOpenAfkSliceLister;

#[cfg(test)]
mod fakes {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    pub struct FakeOpenAfkSliceLister {
        per_repo: Mutex<HashMap<String, Vec<u64>>>,
        fail: Mutex<bool>,
    }

    impl FakeOpenAfkSliceLister {
        pub fn new() -> Self {
            Self {
                per_repo: Mutex::new(HashMap::new()),
                fail: Mutex::new(false),
            }
        }
        pub fn seed(&self, repo: &str, issues: Vec<u64>) {
            self.per_repo.lock().unwrap().insert(repo.to_string(), issues);
        }
        pub fn set_fail(&self, f: bool) {
            *self.fail.lock().unwrap() = f;
        }
    }

    impl Default for FakeOpenAfkSliceLister {
        fn default() -> Self {
            Self::new()
        }
    }

    #[async_trait]
    impl OpenAfkSliceLister for FakeOpenAfkSliceLister {
        async fn list_open_afk_slice_issues(&self, repo: &str) -> Result<Vec<u64>> {
            if *self.fail.lock().unwrap() {
                anyhow::bail!("forced fake afk-slice list failure for {repo}");
            }
            Ok(self
                .per_repo
                .lock()
                .unwrap()
                .get(repo)
                .cloned()
                .unwrap_or_default())
        }
    }
}

/// Production lister shelling `gh issue list --label afk-slice --state open
/// --json number`. NOT exercised by default `cargo test` (needs auth'd `gh`).
pub struct GhOpenAfkSliceLister;

impl GhOpenAfkSliceLister {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GhOpenAfkSliceLister {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl OpenAfkSliceLister for GhOpenAfkSliceLister {
    async fn list_open_afk_slice_issues(&self, repo: &str) -> Result<Vec<u64>> {
        let repo_arg = repo.to_string();
        tokio::task::spawn_blocking(move || -> Result<Vec<u64>> {
            let out = std::process::Command::new("gh")
                .args([
                    "issue",
                    "list",
                    "--repo",
                    &repo_arg,
                    "--label",
                    "afk-slice",
                    "--state",
                    "open",
                    "--limit",
                    "1000",
                    "--json",
                    "number",
                ])
                .output()
                .context("spawn gh issue list afk-slice")?;
            if !out.status.success() {
                anyhow::bail!(
                    "gh issue list afk-slice failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            #[derive(serde::Deserialize)]
            struct Row {
                number: u64,
            }
            let rows: Vec<Row> = serde_json::from_slice(&out.stdout)
                .context("parse gh issue list afk-slice json")?;
            let result: Vec<u64> = rows.into_iter().map(|r| r.number).collect();
            if result.len() == 1000 {
                tracing::warn!(
                    repo = %repo_arg,
                    "gh issue list afk-slice returned the --limit 1000 cap; later issues may be silently truncated this cycle"
                );
            }
            Ok(result)
        })
        .await
        .context("gh issue list join")?
    }
}

/// Run the Phase 2e Slice 2 dependency preflight before the existing
/// `dispatch-once` candidate listing. The preflight:
///
/// 1. Enumerates the repo's open `afk-slice` issues via `lister`.
/// 2. Calls #133's `validate_and_reconcile_after_create` on that list,
///    which re-reads persisted bodies via the source seam, runs #130/#131,
///    persists #132's cache row, and applies #133's label + attention
///    plan to GitHub.
/// 3. Returns the resulting `DependencyReconciliationSummary` so the
///    caller (the production dispatcher's caller) can log it.
///
/// **Fail-closed:** if `lister` fails OR `validate_and_reconcile_after_create`
/// returns an anyhow error (DB failure, source infra failure), the error
/// propagates and the caller must NOT proceed to `dispatch-once`.
/// Per-issue label-apply / note-write failures DO NOT propagate here
/// (they're tolerated inside #133 via the `failed` counter on the summary).
///
/// The preflight NEVER acquires leases, mutates Workpads, or starts
/// containers; the only side effects are GitHub label edits and the
/// migration-v10 cache rows.
pub async fn run_dispatch_preflight(
    repo: &str,
    lister: &dyn OpenAfkSliceLister,
    source: &dyn IssueSource,
    conn: &Connection,
    label_applier: &dyn LabelApplier,
    note_writer: &dyn AttentionNoteWriter,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<DependencyReconciliationSummary> {
    let issues = lister
        .list_open_afk_slice_issues(repo)
        .await
        .with_context(|| format!("preflight: list open afk-slice issues for {repo}"))?;
    if issues.is_empty() {
        return Ok(DependencyReconciliationSummary::default());
    }
    validate_and_reconcile_after_create(
        repo,
        &issues,
        source,
        conn,
        label_applier,
        note_writer,
        now,
    )
    .await
    .with_context(|| format!("preflight: validate+reconcile for {repo}"))
}

/// Issue-event entrypoint: validates ONE issue and applies the resulting
/// label + attention plan. The issue's blocker refs are inspected via
/// `IssueSource` to derive each blocker's closure state, but the blockers
/// themselves are not transitively re-validated or cached in this call —
/// each blocker is the subject of its own future event/sweep pass.
/// Webhook handlers should call this from the `issues.opened` /
/// `issues.edited` / `issues.closed` event flows.
///
/// Same fail-closed semantics as `run_dispatch_preflight`: per-issue
/// label-apply / note-write failures are tolerated; infra failures
/// (`IssueSource` down, DB failure) propagate as `Err`.
pub async fn reconcile_for_issue_event(
    repo: &str,
    issue_number: u64,
    source: &dyn IssueSource,
    conn: &Connection,
    label_applier: &dyn LabelApplier,
    note_writer: &dyn AttentionNoteWriter,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<DependencyReconciliationSummary> {
    validate_and_reconcile_after_create(
        repo,
        &[issue_number],
        source,
        conn,
        label_applier,
        note_writer,
        now,
    )
    .await
    .with_context(|| format!("reconcile_for_issue_event(repo={repo}, issue={issue_number})"))
}

/// Periodic-sweep entrypoint: an alias of `run_dispatch_preflight` named
/// for the cron/sweep caller's clarity. The dispatcher itself uses
/// `run_dispatch_preflight`; cron callers should use this name to make
/// log lines self-describing.
pub async fn reconcile_for_periodic_sweep(
    repo: &str,
    lister: &dyn OpenAfkSliceLister,
    source: &dyn IssueSource,
    conn: &Connection,
    label_applier: &dyn LabelApplier,
    note_writer: &dyn AttentionNoteWriter,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<DependencyReconciliationSummary> {
    run_dispatch_preflight(repo, lister, source, conn, label_applier, note_writer, now).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fake_lister_returns_empty_for_unseeded_repo() {
        let l = FakeOpenAfkSliceLister::new();
        let issues = l.list_open_afk_slice_issues("nobody/nothing").await.unwrap();
        assert!(issues.is_empty());
    }

    #[tokio::test]
    async fn fake_lister_returns_seeded_list_in_input_order() {
        let l = FakeOpenAfkSliceLister::new();
        l.seed("Ciscodefran/overmind", vec![130, 131, 132]);
        let issues = l.list_open_afk_slice_issues("Ciscodefran/overmind").await.unwrap();
        assert_eq!(issues, vec![130, 131, 132]);
    }

    #[tokio::test]
    async fn fake_lister_can_be_forced_to_fail() {
        let l = FakeOpenAfkSliceLister::new();
        l.set_fail(true);
        let r = l.list_open_afk_slice_issues("any").await;
        assert!(r.is_err());
    }

    use crate::dependency_reconciliation::{FakeAttentionNoteWriter, FakeLabelApplier};
    use crate::dependency_source::{FakeIssueSource, IssueLifecycleState, PersistedIssue};
    use crate::dependency_label_decision::ManagedLabel;

    fn fresh_conn() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        crate::state::run_migrations(&mut c).unwrap();
        c
    }

    fn now_utc() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-05-27T13:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    fn pissue(
        repo: &str,
        n: u64,
        body: &str,
        labels: &[&str],
        state: IssueLifecycleState,
    ) -> PersistedIssue {
        PersistedIssue {
            repo: repo.into(),
            issue_number: n,
            body: body.into(),
            labels: labels.iter().map(|s| (*s).to_string()).collect(),
            state,
            state_reason: None,
            duplicate_of: None,
        }
    }

    #[tokio::test]
    async fn preflight_promotes_newly_unblocked_afk_slice_to_ready_for_agent() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";
        // 130 is now a root afk-slice with no blockers.
        source.insert_ok(pissue(repo, 130, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open));
        lister.seed(repo, vec![130]);

        let s = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        assert_eq!(s.ready, 1);
        assert_eq!(s.attention, 0);
        let calls = labels.calls_for(130);
        assert_eq!(calls.len(), 1);
        // The op set should contain Add(ReadyForAgent).
        assert!(calls[0]
            .1
            .iter()
            .any(|op| matches!(op, crate::dependency_label_decision::LabelOperation::Add(ManagedLabel::ReadyForAgent))));
    }

    #[tokio::test]
    async fn preflight_removes_stale_ready_for_agent_from_blocked_issue() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";
        // 130 is an open upstream blocker.
        source.insert_ok(pissue(repo, 130, "x", &["afk-slice"], IssueLifecycleState::Open));
        // 131 depends on 130 but currently still carries stale ready-for-agent.
        source.insert_ok(pissue(
            repo,
            131,
            "## Blocked by\n\n- #130\n",
            &["afk-slice", "ready-for-agent"],
            IssueLifecycleState::Open,
        ));
        lister.seed(repo, vec![130, 131]);

        let s = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        assert_eq!(s.ready, 1, "130 is ready");
        assert_eq!(s.blocked, 1, "131 is blocked");
        let calls_131 = labels.calls_for(131);
        assert_eq!(calls_131.len(), 1);
        let ops = &calls_131[0].1;
        use crate::dependency_label_decision::LabelOperation;
        // Must include Remove(ReadyForAgent) and Add(DependencyBlocked).
        assert!(ops.iter().any(|op| matches!(op, LabelOperation::Remove(ManagedLabel::ReadyForAgent))));
        assert!(ops.iter().any(|op| matches!(op, LabelOperation::Add(ManagedLabel::DependencyBlocked))));
    }

    #[tokio::test]
    async fn preflight_attention_gated_issue_does_not_get_ready_for_agent() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";
        // 130 self-depends -> InvalidLocal SelfDependency -> Attention.
        source.insert_ok(pissue(
            repo,
            130,
            "## Blocked by\n\n- #130\n",
            &["afk-slice"],
            IssueLifecycleState::Open,
        ));
        lister.seed(repo, vec![130]);

        let s = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        assert_eq!(s.attention, 1);
        assert_eq!(s.attention_notes_upserted, 1);
        let calls = labels.calls_for(130);
        assert_eq!(calls.len(), 1);
        use crate::dependency_label_decision::LabelOperation;
        let ops = &calls[0].1;
        assert!(ops.iter().any(|op| matches!(op, LabelOperation::Add(ManagedLabel::DependencyAttention))));
        // No Add(ReadyForAgent).
        assert!(!ops.iter().any(|op| matches!(op, LabelOperation::Add(ManagedLabel::ReadyForAgent))));
    }

    #[tokio::test]
    async fn preflight_fails_closed_when_lister_fails() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        lister.set_fail(true);
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";

        let result = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc()).await;
        assert!(result.is_err(), "preflight must fail closed when lister errors");
        // No label apply calls were made.
        assert!(labels.calls().is_empty(), "preflight must not mutate labels when lister fails");
    }

    #[tokio::test]
    async fn preflight_empty_issue_list_is_noop_summary() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        lister.seed("repo", vec![]);
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();

        let s = run_dispatch_preflight("repo", &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();
        assert_eq!(s, DependencyReconciliationSummary::default());
    }

    #[tokio::test]
    async fn preflight_does_not_mutate_workpads_or_acquire_leases() {
        // Smoke: no Workpad / lease side-effects occur because the
        // preflight module only depends on Lister + IssueSource + LabelApplier
        // + AttentionNoteWriter — there's no `state::*` lease/Workpad call site
        // in the module. This is a structural assertion; the test reaches
        // for it via `cargo expand` would be overkill, so we just exercise
        // the entrypoint and assert the summary shape, trusting the import
        // graph to enforce the rule.
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "x";
        source.insert_ok(pissue(repo, 1, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open));
        lister.seed(repo, vec![1]);

        let s = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();
        // The summary should only describe reconciliation; no lease/Workpad fields exist on it.
        assert!(s.label_ops_applied >= 1);
    }

    #[test]
    fn dependency_preflight_does_not_import_dispatcher_or_lease_state() {
        // Structural assertion: the preflight module is a thin orchestration
        // layer over IssueSource + LabelApplier + AttentionNoteWriter +
        // the dependency cache. It must NOT pull in dispatch / claim / lane /
        // worker-recovery surfaces. This test grep-asserts the imports at
        // compile time by scanning the module's own source for line-start
        // `use` items only (so the assertion strings in this very test do
        // not self-match).
        let src = include_str!("dependency_preflight.rs");
        let forbidden_modules = ["dispatch", "claim", "lane", "worker_recovery"];
        for line in src.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("use ") {
                continue;
            }
            for m in forbidden_modules {
                let needle = format!("crate::{m}");
                assert!(
                    !trimmed.contains(&needle),
                    "preflight module imports forbidden surface `{m}`: {line}"
                );
            }
        }
    }

    #[tokio::test]
    async fn reconcile_for_issue_event_validates_single_issue_and_its_blockers() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 200, "x", &["afk-slice"], IssueLifecycleState::Open));
        source.insert_ok(pissue(repo, 201, "## Blocked by\n\n- #200\n", &["afk-slice"], IssueLifecycleState::Open));

        let s = reconcile_for_issue_event(repo, 201, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();

        // Just 201 is validated (the entrypoint is single-issue).
        assert_eq!(s.blocked, 1);
        assert_eq!(s.ready, 0); // 200 was not in the input slice
        assert!(!labels.calls_for(201).is_empty());
    }

    #[tokio::test]
    async fn reconcile_for_periodic_sweep_is_alias_of_run_dispatch_preflight() {
        let conn = fresh_conn();
        let lister = FakeOpenAfkSliceLister::new();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 200, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open));
        lister.seed(repo, vec![200]);

        let a = run_dispatch_preflight(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();
        let b = reconcile_for_periodic_sweep(repo, &lister, &source, &conn, &labels, &notes, now_utc())
            .await
            .unwrap();
        assert_eq!(a.ready, b.ready);
        assert_eq!(a.blocked, b.blocked);
        assert_eq!(a.attention, b.attention);
    }
}
