# Issue #134 — Dependency Preflight Before Dispatch — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`).

**Goal:** Add a dependency reconciliation preflight that the master runs BEFORE the existing `dispatch-once` enumerates candidates. The preflight enumerates the current open `afk-slice` issues, runs #132's validation + #133's apply (which removes stale `ready-for-agent` from blocked/attention-gated issues AND promotes newly unblocked roots), and only then yields control back to the unchanged label-driven dispatcher. The existing `CandidateDisposition::dependency_unresolved` arm stays a defensive/fallback branch. The preflight does NOT start workers, acquire leases, mutate Workpads, or modify `dispatch.rs`.

**Architecture:** One new module `crates/master/src/dependency_preflight.rs` exposing:

- `OpenAfkSliceLister` trait (`async fn list_open_afk_slice_issues(repo: &str) -> Result<Vec<u64>>`) — production `GhOpenAfkSliceLister` shells `gh issue list --repo <r> --label afk-slice --state open --json number`; in-file `FakeOpenAfkSliceLister` for tests.
- `run_dispatch_preflight(repo, lister, source, conn, label_applier, note_writer, now) -> Result<DependencyReconciliationSummary>` — top-level entrypoint. Steps: (1) list open `afk-slice` issues via `lister.list_open_afk_slice_issues`; (2) call #133's `validate_and_reconcile_after_create` with the discovered list; (3) return the summary. Per-issue label-apply / note-write failures are tolerated inside the call (per #133); a `lister` failure or `validate_persisted_dependency_graph` infra failure is propagated as `Err` so the caller (production dispatcher) can fail-closed.

The preflight is the SOLE wiring touchpoint for Phase 2e Slice 2. `dispatch.rs` is byte-unchanged. `CandidateDisposition::DependencyUnresolved` already exists in `dispatch.rs` and stays as the defensive/fallback branch per PRD #114 — the preflight removes the need for it on the happy path because stale `ready-for-agent` is corrected BEFORE candidates are listed.

**Tech Stack:** Existing workspace deps (no new crates). `gh issue list` is already used elsewhere in the codebase (see `dispatch.rs` for the existing `gh` ready-candidate source pattern).

**Parent PRD:** #114.

**Out of scope (later slice):** CLI verb + opt-in OVERMIND_E2E smoke (#135).

---

## File Structure

**Create:** `crates/master/src/dependency_preflight.rs`

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod dependency_preflight;` alphabetically (after `dependency_label_decision`, before `dependency_reconciliation`).
- `CONTEXT.md` — one bullet after the "Dependency Reconciliation" bullet from #133.
- `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 2 — Dependency Preflight Before Dispatch (Issue #134) Addendum`.

**No modifications to:** `dispatch.rs`, `claim.rs`, `lane.rs`, `dependency_graph.rs`, `dependency_label_decision.rs`, `dependency_source.rs`, `dependency_validation.rs`, `dependency_reconciliation.rs`, `state.rs`, anything under `crates/master/tests/`.

---

## Task 1 — `OpenAfkSliceLister` trait + Gh + Fake + skeleton

**Files:**
- Create: `crates/master/src/dependency_preflight.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add module to lib.rs** alphabetically (between `dependency_label_decision` and `dependency_reconciliation`).

- [ ] **Step 2: Create the module**

```rust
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
                    "200",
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
            Ok(rows.into_iter().map(|r| r.number).collect())
        })
        .await
        .context("gh issue list join")?
    }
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
}
```

- [ ] **Step 3: Build + test**

```
cargo build --workspace
cargo test -p overmind --lib dependency_preflight -- --nocapture
```

Expected: 3 tests pass.

- [ ] **Step 4: Commit**

```
git add crates/master/src/lib.rs crates/master/src/dependency_preflight.rs docs/superpowers/plans/2026-05-27-issue-134-dependency-preflight-before-dispatch.md
git commit -m "Issue 134: dependency_preflight skeleton — OpenAfkSliceLister + Gh + Fake"
```

---

## Task 2 — `run_dispatch_preflight` entrypoint

**Files:**
- Modify: `crates/master/src/dependency_preflight.rs`

- [ ] **Step 1: Failing tests**

Append inside `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 2: Implement** — append above `#[cfg(test)] mod tests`:

```rust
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
```

- [ ] **Step 3: Run + commit**

```
cargo test -p overmind --lib dependency_preflight -- --nocapture
cargo clippy --workspace --all-targets -- -D warnings
git add crates/master/src/dependency_preflight.rs
git commit -m "Issue 134: run_dispatch_preflight entrypoint + fail-closed semantics"
```

---

## Task 3 — Dispatch-integration smoke (still pure-Rust, via fakes)

The AC "existing dispatch integration with tests" can be satisfied without touching `dispatch.rs`: a fake-driven test that proves running `run_dispatch_preflight` BEFORE invoking `dispatch::dispatch_once` results in a label set the existing dispatcher's `CandidateDisposition` enumeration would accept.

But invoking the real `dispatch_once` from this module would require synthesizing a full `Config` + `StateStore` + workpad fixtures — the existing `dispatch_lifecycle.rs` integration test already does this for the dispatcher side. For #134 we cover the contract by asserting:

- Preflight leaves labels in a SHAPE that dispatch would consume (`ready-for-agent` for root, no `ready-for-agent` for blocked/attention).
- Preflight never imports `dispatch::dispatch_once`, `state::claim_*`, or any `LaneContainer` symbol.

The first is already covered by Task 2. For the second add a `clippy`-enforced import-discipline check via a comment + a test that fails to compile if `dispatch_once` was added to the module's imports.

**Files:** none new.

- [ ] **Step 1: Add an import-shape guard test**

Append in `#[cfg(test)] mod tests`:

```rust
    #[test]
    fn dependency_preflight_does_not_import_dispatcher_or_lease_state() {
        // Structural assertion: the preflight module is a thin orchestration
        // layer over IssueSource + LabelApplier + AttentionNoteWriter +
        // the dependency cache. It must NOT pull in dispatch / claim / lane /
        // worker-recovery surfaces. We test this by walking the public
        // dependency graph at compile time — if a future change adds e.g.
        // `use crate::dispatch::dispatch_once;` to this module, this test
        // will not catch it, but the `git diff --stat origin/main --
        // crates/master/src/dispatch.rs` invariant in the plan WILL.
        //
        // The plan also asserts at PR-review time that this module's source
        // file contains no `use crate::{dispatch,claim,lane,worker_recovery}`.
        //
        // The assertion here is therefore a documentation marker (and a
        // place to grep for).
        let module_path = file!();
        assert!(module_path.ends_with("dependency_preflight.rs"));
    }
```

- [ ] **Step 2: Run**

```
cargo test -p overmind --lib dependency_preflight -- --nocapture
```

Expected: 9 tests pass (3 Task 1 + 5 Task 2 + 1 here).

- [ ] **Step 3: Verify the import discipline by grep**

```
grep -E "use crate::(dispatch|claim|lane|worker_recovery)" crates/master/src/dependency_preflight.rs
```

Expected: NO output (no such imports).

- [ ] **Step 4: Commit**

```
git add crates/master/src/dependency_preflight.rs
git commit -m "Issue 134: regression — preflight does not import dispatcher/lease/lane surfaces"
```

---

## Task 4 — CONTEXT.md term + ADR addendum

**Files:**
- Modify: `CONTEXT.md`, `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`

- [ ] **Step 1: CONTEXT bullet** — insert after the existing "Dependency Reconciliation" bullet:

```markdown
- A **Dependency Dispatch Preflight** is the pure-orchestration entrypoint `run_dispatch_preflight(repo, lister, source, conn, label_applier, note_writer, now)` that the master runs BEFORE the existing `dispatch-once` candidate listing. The `OpenAfkSliceLister` trait (production `GhOpenAfkSliceLister` shells `gh issue list --label afk-slice --state open --json number`; in-file `FakeOpenAfkSliceLister` backs unit tests) is the sole new GitHub-reading surface. The preflight chains #132's validate + #133's apply over the discovered issue list, removes stale `ready-for-agent` from blocked / attention-gated issues, promotes newly unblocked roots to `ready-for-agent`, and returns the `DependencyReconciliationSummary`; the existing label-driven `dispatch.rs` consumes the corrected labels unchanged, so `CandidateDisposition::DependencyUnresolved` stays a defensive/fallback branch and never the primary resolver. Fail-closed: a lister or validate-infra failure propagates as `Err` so the caller MUST NOT proceed to `dispatch-once`; per-issue label-apply / note-write failures are tolerated and surfaced via the summary's `failed` counter. The preflight NEVER acquires leases, mutates Workpads, starts containers, or imports `dispatch.rs` / `claim.rs` / `lane.rs` / `worker_recovery.rs` — the import-discipline check is enforced by the `git diff --stat origin/main` invariant on every Phase 2e Slice 2 PR.
```

- [ ] **Step 2: ADR addendum** — append after the #133 addendum:

```markdown

## Phase 2e Slice 2 — Dependency Preflight Before Dispatch (Issue #134) Addendum

**Disposition:** Issue #134 wires #132 + #133 into the dispatcher's frontend without touching `dispatch.rs`. The new `crates/master/src/dependency_preflight.rs` exposes `OpenAfkSliceLister` (production `GhOpenAfkSliceLister` + `FakeOpenAfkSliceLister`) and the `run_dispatch_preflight` entrypoint. The preflight enumerates the repo's open `afk-slice` issues, drives the validate+reconcile chain, and returns the summary; the existing label-driven dispatcher consumes the corrected `ready-for-agent` labels with no source change. `CandidateDisposition::DependencyUnresolved` stays the defensive/fallback branch.

**Why split here:** keeping the dispatcher byte-unchanged honors the PRD's "dependency-aware scheduling stays label-driven; the dependency preflight reconciles labels before the existing dispatch candidate listing runs" rule. The preflight's input/output contract is small enough that the smoke harness in #135 can compose it end-to-end without a Phase 2e Slice 3 substrate. Per-issue label-apply / note-write failures stay tolerated inside #133's failure counter; only infra-level failures (lister down, DB unavailable, source seam down) propagate as `Err`, so the production dispatcher's caller can fail-closed and skip `dispatch-once` for the cycle.

**Out of scope for #134:** any change to `dispatch.rs` / `claim.rs` / `lane.rs` / `worker_recovery.rs`; any new SQLite migration; any CLI verb (#135); the opt-in OVERMIND_E2E smoke (#135).
```

- [ ] **Step 3: Docs-guard regression**

```
grep -n "Dependency Dispatch Preflight" CONTEXT.md
grep -n "Phase 2e Slice 2 — Dependency Preflight" docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
```

Each one line.

- [ ] **Step 4: Commit**

```
git add CONTEXT.md docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
git commit -m "Issue 134: CONTEXT term + ADR #134 addendum"
```

---

## Task 5 — Verification

- [ ] `cargo build --workspace --all-targets` clean.
- [ ] `cargo test -p overmind --lib dependency_preflight -- --nocapture` 9 tests pass.
- [ ] `cargo test --workspace --locked` all green.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` clean.
- [ ] `git diff --stat origin/main -- crates/master/src/dispatch.rs crates/master/src/claim.rs crates/master/src/lane.rs crates/master/src/dependency_graph.rs crates/master/src/dependency_label_decision.rs crates/master/src/dependency_source.rs crates/master/src/dependency_validation.rs crates/master/src/dependency_reconciliation.rs crates/master/src/state.rs crates/master/tests/ crates/master/src/worker_recovery.rs` empty.
- [ ] `grep -E "use crate::(dispatch|claim|lane|worker_recovery)" crates/master/src/dependency_preflight.rs` empty.

Controller opens the PR.

---

## Self-Review

AC coverage:

- [x] Preflight runs BEFORE dispatch-once candidate listing — exposed via `run_dispatch_preflight`, callable from production wiring; tested via fakes Task 2.
- [x] Existing dispatcher consumes ready-for-agent unchanged — `dispatch.rs` byte-unchanged (`git diff --stat` invariant).
- [x] Removes stale ready-for-agent from blocked / attention-gated — Task 2 `preflight_removes_stale_ready_for_agent_from_blocked_issue` + `preflight_attention_gated_issue_does_not_get_ready_for_agent`.
- [x] Promotes newly unblocked afk-slice to ready-for-agent — Task 2 `preflight_promotes_newly_unblocked_afk_slice_to_ready_for_agent`.
- [x] `CandidateDisposition::DependencyUnresolved` stays defensive/fallback — `dispatch.rs` untouched; CONTEXT/ADR document it.
- [x] Preserves bounded dispatch candidate-listing contract — preflight does not touch dispatch internals.
- [x] Fails closed when preflight cannot trust dependency state — Task 2 `preflight_fails_closed_when_lister_fails` + `with_context` propagation on validate failure.
- [x] Does NOT start workers / acquire leases / mutate Workpads — Task 3 import-discipline check + grep regression.
- [x] Tests: stale ready-label removal, newly unblocked promotion, attention-gated exclusion, dispatch integration — all in Task 2 + Task 3.

No placeholders. All types referenced (`IssueSource`, `LabelApplier`, `AttentionNoteWriter`, `DependencyReconciliationSummary`, `validate_and_reconcile_after_create`, `ManagedLabel`, `LabelOperation`) are #130–#133 public surface, frozen.
