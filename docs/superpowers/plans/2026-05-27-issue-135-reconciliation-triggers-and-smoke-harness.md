# Issue #135 — Reconciliation Triggers + Smoke Harness — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`).

**Goal:** Close Phase 2e Slice 2 by (a) adding the `overmind reconcile-dependencies <repo>` CLI verb, (b) exposing reusable entrypoints `reconcile_for_issue_event(...)` and `reconcile_for_periodic_sweep(...)` for future webhook + cron callers, (c) landing an end-to-end smoke (`dependency_smoke.rs`) that composes #130–#134 fakes to prove the four PRD invariants (root→ready, downstream→blocked, closing root→downstream-promoted, cycle→attention), and (d) shipping an `OVERMIND_E2E=1`-gated shell script `slice135_e2e.sh` that chains `slice122_e2e.sh` and runs the full workspace tests including this slice's acceptance tests.

**Architecture:** Two new module files + one CLI-verb wire-up + one shell script + the standard CONTEXT/ADR pair.

- `crates/master/src/dependency_smoke.rs` — pure-Rust acceptance smoke that exercises the five-slice composition via fakes:
  - `acceptance_root_afk_slice_becomes_ready_for_agent` (root path).
  - `acceptance_downstream_stays_blocked_while_upstream_open` (blocked path).
  - `acceptance_closing_root_promotes_downstream_to_ready` (root close + re-run → promotion).
  - `acceptance_dependency_cycle_becomes_dependency_attention` (cycle path).
  - `acceptance_normal_blocked_or_promoted_emits_no_comments` (no-comment discipline).
  - `acceptance_attention_upserts_one_dependency_attention_note` (note idempotency).
- Extends `crates/master/src/dependency_preflight.rs` with two thin trampolines: `reconcile_for_issue_event(repo, issue_number, source, conn, label_applier, note_writer, now)` (validates ONE issue + its blockers; reuses `validate_and_reconcile_after_create` with a single-issue slice) and `reconcile_for_periodic_sweep(repo, lister, source, conn, label_applier, note_writer, now)` (the existing `run_dispatch_preflight` renamed-as-alias for caller clarity — keep the original name, add the alias).
- `crates/master/src/main.rs` — adds the `ReconcileDependencies { repo: String, repo_path: PathBuf }` clap variant + handler. The handler constructs production `GhOpenAfkSliceLister` + `GhIssueSource` + `GhLabelApplier` + `GhAttentionNoteWriter`, opens the state DB, calls `run_dispatch_preflight`, and prints the sanitized summary. Exit 0 on clean reconciliation, 2 on infra-class config/repo failure (matching the project's exit-code convention), 1 on a runtime/DB infra error.
- `scripts/test/slice135_e2e.sh` — `OVERMIND_E2E=1`-gated shell that chains `slice122_e2e.sh` (lesson-7 supersession) and runs `cargo test --workspace --no-fail-fast` so the acceptance tests are part of the smoke chain.

**Tech Stack:** Existing workspace deps. No new crates.

**Parent PRD:** #114. This is the final implementation slice; it closes the Slice-2 contract.

---

## File Structure

**Create:**
- `crates/master/src/dependency_smoke.rs`
- `scripts/test/slice135_e2e.sh`

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod dependency_smoke;` alphabetically (after `dependency_source`, before `dependency_validation`).
- `crates/master/src/dependency_preflight.rs` — append `reconcile_for_issue_event` + `reconcile_for_periodic_sweep` trampolines.
- `crates/master/src/main.rs` — add the `ReconcileDependencies` clap variant + handler. Touch is intentional and scoped to this slice (the CLI verb is the SOLE main.rs touch in Phase 2e Slice 2).
- `CONTEXT.md` — one bullet after the "Dependency Dispatch Preflight" bullet from #134.
- `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 2 — Reconciliation Triggers + Smoke Harness (Issue #135) Closing Addendum`. This is the closing-of-Slice-2 addendum.

**No modifications to:** `dispatch.rs`, `claim.rs`, `lane.rs`, `dependency_graph.rs`, `dependency_label_decision.rs`, `dependency_source.rs`, `dependency_validation.rs`, `dependency_reconciliation.rs`, `state.rs`, `worker_recovery.rs`, anything else under `crates/master/tests/`.

---

## Task 1 — `dependency_smoke.rs` skeleton + shared fixtures

**Files:**
- Create: `crates/master/src/dependency_smoke.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add `pub mod dependency_smoke;` to `lib.rs`** alphabetically (after `dependency_source` and before `dependency_validation`).

- [ ] **Step 2: Create the new module with shared fixtures only (no tests yet)**

```rust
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
```

- [ ] **Step 3: Build + test**

```
cargo build --workspace
cargo test -p overmind --lib dependency_smoke -- --nocapture
```

Expected: 1 test pass.

- [ ] **Step 4: Commit**

```
git add crates/master/src/lib.rs crates/master/src/dependency_smoke.rs docs/superpowers/plans/2026-05-27-issue-135-reconciliation-triggers-and-smoke-harness.md
git commit -m "Issue 135: dependency_smoke skeleton — shared fixtures"
```

---

## Task 2 — Acceptance: root afk-slice becomes ready-for-agent

**Files:**
- Modify: `crates/master/src/dependency_smoke.rs`

- [ ] **Step 1: Failing test**

Append inside `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 2: Run + commit**

```
cargo test -p overmind --lib dependency_smoke -- --nocapture
git add crates/master/src/dependency_smoke.rs
git commit -m "Issue 135: acceptance — root afk-slice becomes ready-for-agent"
```

---

## Task 3 — Acceptance: downstream stays blocked while upstream open

- [ ] **Step 1: Test**

Append:

```rust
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
```

- [ ] **Step 2: Run + commit**

```
cargo test -p overmind --lib dependency_smoke -- --nocapture
git add crates/master/src/dependency_smoke.rs
git commit -m "Issue 135: acceptance — downstream stays blocked while upstream open"
```

---

## Task 4 — Acceptance: closing the root promotes the downstream issue

- [ ] **Step 1: Test**

Append:

```rust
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
        assert!(calls_201_second_pass.len() >= 2);
        let last_ops = &calls_201_second_pass.last().unwrap().2;
        assert!(last_ops.contains(&LabelOperation::Add(ManagedLabel::ReadyForAgent)));
    }
```

- [ ] **Step 2: Run + commit**

```
cargo test -p overmind --lib dependency_smoke -- --nocapture
git add crates/master/src/dependency_smoke.rs
git commit -m "Issue 135: acceptance — closing root promotes downstream to ready"
```

---

## Task 5 — Acceptance: dependency cycle becomes dependency-attention

- [ ] **Step 1: Test**

Append:

```rust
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
```

- [ ] **Step 2: Run + commit**

```
cargo test -p overmind --lib dependency_smoke -- --nocapture
git add crates/master/src/dependency_smoke.rs
git commit -m "Issue 135: acceptance — dependency cycle becomes dependency-attention"
```

---

## Task 6 — Acceptance: no comments on normal flows + one attention note per attention case

- [ ] **Step 1: Tests**

Append:

```rust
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
```

- [ ] **Step 2: Run + commit**

```
cargo test -p overmind --lib dependency_smoke -- --nocapture
git add crates/master/src/dependency_smoke.rs
git commit -m "Issue 135: acceptance — no comments on normal flows + one attention note per case"
```

---

## Task 7 — `reconcile_for_issue_event` + `reconcile_for_periodic_sweep` trampolines

**Files:**
- Modify: `crates/master/src/dependency_preflight.rs`

These are thin wrappers over the existing `validate_and_reconcile_after_create` / `run_dispatch_preflight` so future webhook + cron callers have stable named entrypoints.

- [ ] **Step 1: Failing tests**

Append inside `#[cfg(test)] mod tests` of `dependency_preflight.rs`:

```rust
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
        assert!(labels.calls_for(201).len() >= 1);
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
```

- [ ] **Step 2: Implement**

Append at the end of `dependency_preflight.rs` (above the `#[cfg(test)] mod tests`):

```rust
/// Issue-event entrypoint: validates ONE issue (and its blockers, fetched
/// transitively via `IssueSource`) and applies the resulting label +
/// attention plan. Webhook handlers should call this from the
/// `issues.opened` / `issues.edited` / `issues.closed` event flows.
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
```

- [ ] **Step 3: Run + commit**

```
cargo test -p overmind --lib dependency_preflight -- --nocapture
git add crates/master/src/dependency_preflight.rs
git commit -m "Issue 135: reconcile_for_issue_event + reconcile_for_periodic_sweep trampolines"
```

---

## Task 8 — `overmind reconcile-dependencies <repo>` CLI verb

**Files:**
- Modify: `crates/master/src/main.rs`

- [ ] **Step 1: Add the clap variant**

Find the existing `ReconcileDispatch { ... }` variant in `main.rs` (search for `ReconcileDispatch` — it's around line 285). Add the new variant immediately after `RecoverRestart { ... }` (or any nearby Phase-2c verb that has a similar `--repo-path` shape):

```rust
    /// Phase 2e Slice 2 (#135): manual dependency reconciliation pass for one
    /// GitHub repo. Lists every open `afk-slice` issue, re-reads persisted
    /// bodies + labels, validates the dependency graph (#130/#131/#132),
    /// applies the resulting label plan + one `## Dependency Attention` note
    /// per attention case (#133), and prints a sanitized summary. Does NOT
    /// acquire leases, start workers, or mutate Workpads (#134's preflight
    /// invariant). Exit 0 on a clean pass (failed-count may be > 0 for
    /// per-issue gh failures, surfaced in the summary), 2 on infra/config
    /// failure (matches the codebase's exit-2 convention), 1 on runtime/DB
    /// infra error.
    ReconcileDependencies {
        /// GitHub repo slug, e.g. `owner/name`. Required.
        #[arg(long, value_name = "OWNER/NAME")]
        repo: String,
        /// Prepared local repo (used to resolve the state DB path the same
        /// way the sibling Phase-2 verbs do). Default: current directory.
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

- [ ] **Step 2: Add the handler**

Find the `match cli.command { ... }` block (search for `Commands::ReconcileDispatch` to locate the surrounding `match` body). Add a new arm:

```rust
        Some(Commands::ReconcileDependencies { repo, repo_path }) => {
            run_reconcile_dependencies(&cli.config, &repo, &repo_path)
        }
```

- [ ] **Step 3: Implement `run_reconcile_dependencies`**

Add (near the end of `main.rs`, after the existing `run_reconcile_dispatch` helper — search for `fn run_reconcile_dispatch`):

```rust
fn run_reconcile_dependencies(
    config_path: &std::path::Path,
    repo: &str,
    repo_path: &std::path::Path,
) -> i32 {
    use overmind::dependency_preflight::{run_dispatch_preflight, GhOpenAfkSliceLister};
    use overmind::dependency_reconciliation::{GhAttentionNoteWriter, GhLabelApplier};
    use overmind::dependency_source::GhIssueSource;

    let cfg = match overmind::config::load_config_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("reconcile-dependencies: config load failed: {e:#}");
            return 2;
        }
    };
    let _ = repo_path; // reserved for future per-repo state-db routing; not used in Slice-2 v1
    let db_path = cfg.state_db_path();
    let mut conn = match rusqlite::Connection::open(&db_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("reconcile-dependencies: open state db at {} failed: {e:#}", db_path.display());
            return 1;
        }
    };
    if let Err(e) = overmind::state::run_migrations(&mut conn) {
        eprintln!("reconcile-dependencies: state migration failed: {e:#}");
        return 1;
    }
    let lister = GhOpenAfkSliceLister::new();
    let source = GhIssueSource::new();
    let labels = GhLabelApplier::new();
    let notes = GhAttentionNoteWriter::new();
    let now = chrono::Utc::now();
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("reconcile-dependencies: tokio runtime build failed: {e:#}");
            return 1;
        }
    };
    let summary_result = runtime.block_on(run_dispatch_preflight(
        repo, &lister, &source, &conn, &labels, &notes, now,
    ));
    let s = match summary_result {
        Ok(s) => s,
        Err(e) => {
            eprintln!("reconcile-dependencies: preflight failed: {e:#}");
            return 1;
        }
    };
    println!(
        "reconcile-dependencies: repo={repo} ready={r} blocked={b} attention={a} ignored={i} label_ops_applied={lo} attention_notes_upserted={n} failed={f}",
        r = s.ready,
        b = s.blocked,
        a = s.attention,
        i = s.ignored,
        lo = s.label_ops_applied,
        n = s.attention_notes_upserted,
        f = s.failed,
    );
    0
}
```

If the existing `state_db_path()` / `load_config_from_path()` helper names differ in this codebase, adapt — search for how `run_reconcile_dispatch` and `run_dispatch_once` open their connections and mirror that exactly. The pattern MUST match the existing handlers' DB-open style; do NOT invent a new path resolution.

- [ ] **Step 4: Build + clippy**

```
cargo build --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Expected: clean. If clippy flags the `let _ = repo_path;` line, replace with `#[allow(unused_variables)]` on the parameter, or thread it into a future capability (per the existing `run_reconcile_dispatch` precedent).

- [ ] **Step 5: Commit**

```
git add crates/master/src/main.rs
git commit -m "Issue 135: overmind reconcile-dependencies <repo> CLI verb"
```

---

## Task 9 — `slice135_e2e.sh` smoke harness

**Files:**
- Create: `scripts/test/slice135_e2e.sh`

- [ ] **Step 1: Create the script**

```bash
#!/usr/bin/env bash
# Phase 2e / Slice 2.6 (#135) acceptance smoke — chains the merged
# Phase-2e Slice 1 acceptance smoke (slice122_e2e) and runs the full
# workspace tests carrying the six #135 acceptance tests + the
# dependency_preflight, dependency_reconciliation, dependency_validation,
# dependency_source, dependency_label_decision, and dependency_graph
# unit suites that compose Slice 2.
#
# Gate: OVERMIND_E2E=1 (otherwise a fast no-op so default CI without the
# env var stays green).
#
# Ubuntu prerequisites: a working `cargo` toolchain; `bash`; no Docker
# required because every Phase 2e Slice 2 substrate is exercised through
# its fake-seam in the in-Rust acceptance tests under
# `crates/master/src/dependency_smoke.rs`.
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice135_e2e: skipped (set OVERMIND_E2E=1 to run)" >&2
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

echo "==> slice135_e2e: chaining slice122_e2e (lesson-7 supersession)"
bash scripts/test/slice122_e2e.sh

echo "==> slice135_e2e: cargo test --workspace (carries the six #135 acceptance tests + the Slice 2 module suites)"
cargo test --workspace --no-fail-fast

echo "==> slice135_e2e: PASS"
```

- [ ] **Step 2: Make executable + dry-run as a no-op (the gate)**

```
chmod +x scripts/test/slice135_e2e.sh
bash scripts/test/slice135_e2e.sh
```

Expected: prints `slice135_e2e: skipped (set OVERMIND_E2E=1 to run)` and exits 0.

- [ ] **Step 3: Commit**

```
git add scripts/test/slice135_e2e.sh
git commit -m "Issue 135: slice135_e2e.sh — OVERMIND_E2E-gated, chains slice122_e2e"
```

---

## Task 10 — CONTEXT.md term + ADR closing addendum

**Files:**
- Modify: `CONTEXT.md`, `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`

- [ ] **Step 1: CONTEXT bullet** — insert after the "Dependency Dispatch Preflight" bullet:

```markdown
- A **Phase 2e Slice 2 Dependency-Aware Ready Queue Acceptance Smoke** is the closing acceptance gate for Phase 2e Slice 2 (#130..#135); it composes the five implementation slices via their in-file fakes (`FakeIssueSource` / `FakeLabelApplier` / `FakeAttentionNoteWriter` / `FakeOpenAfkSliceLister`) in `crates/master/src/dependency_smoke.rs`, without touching `dispatch.rs` / `claim.rs` / `lane.rs`, and the `OVERMIND_E2E`-gated `scripts/test/slice135_e2e.sh` chains `slice122_e2e` per the lesson-7 supersession discipline. The six acceptance tests (`acceptance_root_afk_slice_becomes_ready_for_agent`, `acceptance_downstream_stays_blocked_while_upstream_open`, `acceptance_closing_root_promotes_downstream_to_ready`, `acceptance_dependency_cycle_becomes_dependency_attention`, `acceptance_normal_blocked_or_promoted_emits_no_comments`, `acceptance_attention_upserts_one_dependency_attention_note`) plus the `reconcile_for_issue_event` / `reconcile_for_periodic_sweep` trampolines and the `overmind reconcile-dependencies <repo>` CLI verb give operators a manual trigger plus reusable webhook + cron entrypoints over the dispatcher-preflight engine.
```

- [ ] **Step 2: ADR closing addendum** — append after the #134 addendum:

```markdown

## Phase 2e Slice 2 — Reconciliation Triggers + Smoke Harness (Issue #135) Closing Addendum

**Disposition:** Issue #135 closes Phase 2e Slice 2 (Dependency-Aware Ready Queue, #130..#135). It lands the in-Rust acceptance smoke `crates/master/src/dependency_smoke.rs` with six tests composing the five implementation slices via their fakes, the `reconcile_for_issue_event` and `reconcile_for_periodic_sweep` trampolines in `dependency_preflight.rs`, the `overmind reconcile-dependencies <repo>` CLI verb (the SOLE `main.rs` touch in Phase 2e Slice 2), and the OVERMIND_E2E-gated `scripts/test/slice135_e2e.sh` shell that chains `slice122_e2e`. With #135 merged, **Phase 2e Slice 2 (Dependency-Aware Ready Queue) is complete**: persisted strict `## Blocked by` parsing + graph classification, the closed `DependencyReasonCode` vocabulary, the master-owned label decision engine, the migration-v10 dependency resolution cache, the GitHub-facing label reconciliation + sanitized `## Dependency Attention` note upsert, the dispatch preflight that runs before `dispatch-once`, and the manual + event + sweep + smoke surfaces are all locked.

**Why split here:** keeping #135 as a pure closing slice mirrors the Phase 2e Slice 1 #122 discipline — the production wiring (the master actually calls `run_dispatch_preflight` ahead of every `dispatch-once` cycle, plus webhook + cron callers wire the trampolines) is a future operational task that builds on the now-frozen Slice-2 substrates without re-litigating any wire string, label name, or reason code.

**Out of scope for #135:** any change to `dispatch.rs` / `claim.rs` / `lane.rs` / `worker_recovery.rs` (the dispatcher itself stays label-driven and byte-unchanged); any new SQLite migration (schema stays at v10 from #132); resolving DUPLICATE blockers by comment scraping (post-v1); cross-repo write surfaces (PRD: not v1); production webhook + cron harness wiring (operational, post-Slice-2).
```

- [ ] **Step 3: Docs-guard regression**

```
grep -n "Dependency-Aware Ready Queue Acceptance Smoke" CONTEXT.md
grep -n "Phase 2e Slice 2 — Reconciliation Triggers" docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
```

Each one line.

- [ ] **Step 4: Commit**

```
git add CONTEXT.md docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
git commit -m "Issue 135: CONTEXT term + ADR Phase 2e Slice 2 closing addendum"
```

---

## Task 11 — Verification

- [ ] `cargo build --workspace --all-targets` clean.
- [ ] `cargo test -p overmind --lib dependency_smoke` 6 tests pass.
- [ ] `cargo test -p overmind --lib dependency_preflight` 12 tests pass (10 prior + 2 new).
- [ ] `cargo test --workspace --locked` all green.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` clean.
- [ ] `bash scripts/test/slice135_e2e.sh` exits 0 with the "skipped" message (default no-env path).
- [ ] `git diff --stat origin/main -- crates/master/src/dispatch.rs crates/master/src/claim.rs crates/master/src/lane.rs crates/master/src/dependency_graph.rs crates/master/src/dependency_label_decision.rs crates/master/src/dependency_source.rs crates/master/src/dependency_validation.rs crates/master/src/dependency_reconciliation.rs crates/master/src/state.rs crates/master/src/worker_recovery.rs crates/master/tests/` empty.

Controller opens the PR.

---

## Self-Review

AC coverage:

- [x] Manual CLI entrypoint `overmind reconcile-dependencies <repo>` — Task 8.
- [x] Reusable entrypoints for issue-event + periodic-sweep callers — Task 7 (`reconcile_for_issue_event`, `reconcile_for_periodic_sweep`).
- [x] Same-repo first-class in smoke — every fixture in dependency_smoke.rs uses `Ciscodefran/overmind` same-repo refs.
- [x] Cross-repo unreadable → fail-closed dep-attention — covered by #132's `closure_unauthorized_is_unreadable_ref` regression + #131's mapping; #135's smoke does not re-add a cross-repo case because that branch is exhaustively tested upstream, but the closing CONTEXT/ADR document the chain.
- [x] Sanitized summary counts — `DependencyReconciliationSummary` from #133; the CLI handler in Task 8 prints all 7 counters; CONTEXT bullet covers.
- [x] Opt-in smoke proving root → ready — Task 2.
- [x] Smoke: downstream → blocked while open — Task 3.
- [x] Smoke: closing root → promotes downstream — Task 4.
- [x] Smoke: cycle → attention — Task 5.
- [x] No comments for normal blocked/promotion — Task 6 `acceptance_normal_blocked_or_promoted_emits_no_comments`.
- [x] Attention upserts ONE note per case — Task 6 `acceptance_attention_upserts_one_dependency_attention_note`.

No placeholders. All public types referenced are #130–#134 public surface, frozen. The only fresh public surface in #135 is `reconcile_for_issue_event` + `reconcile_for_periodic_sweep` + the CLI verb.
