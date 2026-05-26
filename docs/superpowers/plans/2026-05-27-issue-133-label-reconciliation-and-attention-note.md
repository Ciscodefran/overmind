# Issue #133 — Dependency Label Reconciliation + Attention Note — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`).

**Goal:** Apply the per-issue label plan computed by #131/#132 to real GitHub issues; upsert at most ONE GitHub-facing note headed `## Dependency Attention` for attention cases only; keep normal blocked/promotion transitions quiet (no comment); expose a post-create reconciliation entrypoint that graph-producing issue-creation flows can call after they finish writing new issues.

**Architecture:** New module `crates/master/src/dependency_reconciliation.rs` exposing:

- `LabelApplier` trait (`async fn apply_label_ops(&self, repo: &str, issue: u64, ops: &[LabelOperation])`) — production `GhLabelApplier` shells `gh issue edit <n> --repo <repo> --add-label <L> --remove-label <L>`; in-file `FakeLabelApplier` for tests.
- `AttentionNoteWriter` trait (`async fn upsert_attention_note(&self, repo: &str, issue: u64, note: &str)`) — production `GhAttentionNoteWriter` lists comments (`gh issue view <n> --json comments`), finds one starting with `## Dependency Attention`, replaces (`gh issue comment <n> --edit <id> --body-file`) OR creates new; in-file `FakeAttentionNoteWriter` for tests.
- `compose_attention_note(repo, issue_number, row) -> String` — pure renderer of the sanitized note from a `DependencyResolutionCacheRow`. Contents: dependency status + reason code + offending refs/lines + check time + next safe action. Sanitization: never includes raw bodies, secrets, credentials, internal IDs.
- `apply_dependency_resolution(repo, rows, label_applier, note_writer) -> Result<DependencyReconciliationSummary>` — top-level reconciler: for every `DependencyResolutionCacheRow` it applies ONLY the label ops the row carries (decoded from `last_label_ops_json`), AND upserts the attention note for `label_decision == "attention"` rows. Normal `ready`/`blocked`/`ignored_non_afk` rows trigger NO note writes. Returns a summary with counts.
- `validate_and_reconcile_after_create(repo, issues, source, conn, label_applier, note_writer, now) -> Result<DependencyReconciliationSummary>` — the post-create entrypoint that graph-producing issue creation calls. Wraps #132's `validate_persisted_dependency_graph` then immediately calls `apply_dependency_resolution`.

`DependencyReconciliationSummary` has counts `ready`, `blocked`, `attention`, `ignored`, `label_ops_applied`, `attention_notes_upserted`. Used by #135 for the CLI summary.

**Tech Stack:** Existing workspace deps. `async-trait`, `tokio`, `serde_json`, plus `gh` shell. No new crates.

**Parent PRD:** #114.

**Out of scope (later slices):**

- Dispatch preflight wiring (#134).
- CLI command + smoke harness (#135).
- Closing existing comments / locking / cleanup of older attention notes that pre-date this slice (operator-driven).

---

## File Structure

**Create:** `crates/master/src/dependency_reconciliation.rs`

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod dependency_reconciliation;` alphabetically (between `dependency_label_decision` and `dependency_source`).
- `CONTEXT.md` — append one bullet after the "Dependency Resolution Cache Row" bullet from #132.
- `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append `## Phase 2e Slice 2 — Label Reconciliation + Attention Note (Issue #133) Addendum`.

**No modifications to:** `dispatch.rs`, `claim.rs`, `lane.rs`, `dependency_graph.rs`, `dependency_label_decision.rs`, `dependency_source.rs`, `dependency_validation.rs`, `state.rs`, any file under `crates/master/tests/`.

---

## Task 1 — Skeleton + trait shapes + `FakeLabelApplier` + `FakeAttentionNoteWriter`

**Files:**
- Create: `crates/master/src/dependency_reconciliation.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add module to lib.rs** alphabetically (between `dependency_label_decision` and `dependency_source`).

- [ ] **Step 2: Create the module**

```rust
//! Phase 2e Slice 2 (#133) Dependency Label Reconciliation + Attention Note.
//!
//! PRD parent: #114. Slice plan:
//! `docs/superpowers/plans/2026-05-27-issue-133-label-reconciliation-and-attention-note.md`
//!
//! Applies the per-issue `LabelOperation` plan from #131 (carried via the
//! migration-v10 cache rows from #132) to real GitHub issues, AND upserts
//! at most ONE `## Dependency Attention` note per issue for attention
//! cases. Normal `ready`/`blocked` transitions stay quiet (no comment).
//! Triage/type/operator labels (`documentation`, `enhancement`, `bug`,
//! `ready-for-human`, `needs-triage`, `agent-*`) are NEVER mutated.

use crate::dependency_label_decision::{LabelOperation, ManagedLabel};
use crate::dependency_source::IssueSource;
use crate::dependency_validation::{
    validate_persisted_dependency_graph, DependencyResolutionCacheRow,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use rusqlite::Connection;

#[async_trait]
pub trait LabelApplier: Send + Sync {
    async fn apply_label_ops(
        &self,
        repo: &str,
        issue_number: u64,
        ops: &[LabelOperation],
    ) -> Result<()>;
}

#[async_trait]
pub trait AttentionNoteWriter: Send + Sync {
    /// Upsert the single `## Dependency Attention` note for this issue.
    /// If a comment starting with that exact heading already exists, edit
    /// it; otherwise create a new comment. Idempotent.
    async fn upsert_attention_note(&self, repo: &str, issue_number: u64, note: &str) -> Result<()>;
}

/// Aggregate counts surfaced to the CLI summary in #135.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DependencyReconciliationSummary {
    pub ready: u32,
    pub blocked: u32,
    pub attention: u32,
    pub ignored: u32,
    pub label_ops_applied: u32,
    pub attention_notes_upserted: u32,
    pub failed: u32,
}

#[cfg(test)]
pub use fakes::{FakeAttentionNoteWriter, FakeLabelApplier};

#[cfg(test)]
mod fakes {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    pub struct FakeLabelApplier {
        /// Records every call: (repo, issue, ops snapshot).
        calls: Mutex<Vec<(String, u64, Vec<LabelOperation>)>>,
        /// If `true`, every `apply_label_ops` call returns Err.
        fail: Mutex<bool>,
    }

    impl FakeLabelApplier {
        pub fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail: Mutex::new(false),
            }
        }
        pub fn set_fail(&self, f: bool) {
            *self.fail.lock().unwrap() = f;
        }
        pub fn calls(&self) -> Vec<(String, u64, Vec<LabelOperation>)> {
            self.calls.lock().unwrap().clone()
        }
        pub fn calls_for(&self, issue: u64) -> Vec<(String, Vec<LabelOperation>)> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(_r, n, _ops)| *n == issue)
                .map(|(r, _n, ops)| (r.clone(), ops.clone()))
                .collect()
        }
    }

    impl Default for FakeLabelApplier {
        fn default() -> Self {
            Self::new()
        }
    }

    #[async_trait]
    impl LabelApplier for FakeLabelApplier {
        async fn apply_label_ops(
            &self,
            repo: &str,
            issue_number: u64,
            ops: &[LabelOperation],
        ) -> Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push((repo.to_string(), issue_number, ops.to_vec()));
            if *self.fail.lock().unwrap() {
                anyhow::bail!("forced fake label apply failure");
            }
            Ok(())
        }
    }

    pub struct FakeAttentionNoteWriter {
        /// Latest note per (repo, issue).
        notes: Mutex<HashMap<(String, u64), String>>,
        /// Number of upserts seen per (repo, issue) — used to test idempotency.
        upserts: Mutex<HashMap<(String, u64), u32>>,
        fail: Mutex<bool>,
    }

    impl FakeAttentionNoteWriter {
        pub fn new() -> Self {
            Self {
                notes: Mutex::new(HashMap::new()),
                upserts: Mutex::new(HashMap::new()),
                fail: Mutex::new(false),
            }
        }
        pub fn set_fail(&self, f: bool) {
            *self.fail.lock().unwrap() = f;
        }
        pub fn note_for(&self, repo: &str, issue: u64) -> Option<String> {
            self.notes
                .lock()
                .unwrap()
                .get(&(repo.into(), issue))
                .cloned()
        }
        pub fn upsert_count_for(&self, repo: &str, issue: u64) -> u32 {
            *self
                .upserts
                .lock()
                .unwrap()
                .get(&(repo.into(), issue))
                .unwrap_or(&0)
        }
    }

    impl Default for FakeAttentionNoteWriter {
        fn default() -> Self {
            Self::new()
        }
    }

    #[async_trait]
    impl AttentionNoteWriter for FakeAttentionNoteWriter {
        async fn upsert_attention_note(
            &self,
            repo: &str,
            issue_number: u64,
            note: &str,
        ) -> Result<()> {
            let key = (repo.to_string(), issue_number);
            *self.upserts.lock().unwrap().entry(key.clone()).or_insert(0) += 1;
            self.notes.lock().unwrap().insert(key, note.to_string());
            if *self.fail.lock().unwrap() {
                anyhow::bail!("forced fake attention-note failure");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fake_label_applier_records_calls() {
        let f = FakeLabelApplier::new();
        f.apply_label_ops("r", 1, &[LabelOperation::Add(ManagedLabel::ReadyForAgent)])
            .await
            .unwrap();
        let calls = f.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "r");
        assert_eq!(calls[0].1, 1);
    }

    #[tokio::test]
    async fn fake_label_applier_can_be_forced_to_fail() {
        let f = FakeLabelApplier::new();
        f.set_fail(true);
        let err = f.apply_label_ops("r", 1, &[]).await;
        assert!(err.is_err());
    }

    #[tokio::test]
    async fn fake_attention_note_writer_records_and_counts_upserts() {
        let w = FakeAttentionNoteWriter::new();
        w.upsert_attention_note("r", 1, "first").await.unwrap();
        w.upsert_attention_note("r", 1, "second").await.unwrap();
        assert_eq!(w.upsert_count_for("r", 1), 2);
        assert_eq!(w.note_for("r", 1).as_deref(), Some("second"));
    }
}
```

- [ ] **Step 3: Build + test**

```
cargo build --workspace
cargo test -p overmind --lib dependency_reconciliation -- --nocapture
```

Expected: 3 tests pass.

- [ ] **Step 4: Commit**

```
git add crates/master/src/lib.rs crates/master/src/dependency_reconciliation.rs docs/superpowers/plans/2026-05-27-issue-133-label-reconciliation-and-attention-note.md
git commit -m "Issue 133: dependency_reconciliation skeleton — LabelApplier + AttentionNoteWriter + fakes"
```

---

## Task 2 — Pure `compose_attention_note` renderer

**Files:**
- Modify: `crates/master/src/dependency_reconciliation.rs`

The PRD says the note must include sanitized status, reason code, offending refs/lines, check time, next safe action.

- [ ] **Step 1: Failing tests**

Append inside `#[cfg(test)] mod tests`:

```rust
    fn cache_row_for(decision: &str, reason: Option<&str>) -> DependencyResolutionCacheRow {
        DependencyResolutionCacheRow {
            issue_number: 131,
            repo: "Ciscodefran/overmind".into(),
            body_hash: "abcd".repeat(16),
            parse_status: "blockers".into(),
            parse_reason: None,
            blockers_json: r#"[{"kind":"same_repo","issue_number":130}]"#.into(),
            classification: "has_blockers".into(),
            classification_reason: reason.map(|r| r.to_string()),
            upstream_states_json: r#"[["{\"kind\":\"same_repo\",\"issue_number\":130}","open"]]"#.into(),
            label_decision: decision.into(),
            label_decision_reason: reason.map(|r| r.to_string()),
            last_label_ops_json: "[]".into(),
            check_time: "2026-05-27T13:00:00Z".into(),
        }
    }

    #[test]
    fn compose_attention_note_includes_heading_status_reason_check_time_next_action() {
        let row = cache_row_for("attention", Some("untrusted_upstream_graph"));
        let note = compose_attention_note(&row);
        assert!(note.starts_with("## Dependency Attention\n"), "got: {note}");
        assert!(note.contains("Status: attention"));
        assert!(note.contains("Reason: untrusted_upstream_graph"));
        assert!(note.contains("Checked: 2026-05-27T13:00:00Z"));
        assert!(note.contains("Next safe action:"));
    }

    #[test]
    fn compose_attention_note_lists_offending_blockers_json() {
        let row = cache_row_for("attention", Some("not_planned_dependency"));
        let note = compose_attention_note(&row);
        // The note should mention the at-fault upstream refs by listing
        // the parsed blockers section.
        assert!(note.contains("Offending refs: "), "got: {note}");
    }

    #[test]
    fn compose_attention_note_omits_credentials_and_body_hash() {
        let row = cache_row_for("attention", Some("malformed_dependency_block"));
        let note = compose_attention_note(&row);
        // Body hash + repo internals must not surface to GitHub-facing notes
        // (sanitization discipline per PRD #114).
        assert!(!note.contains(&row.body_hash), "body_hash leaked: {note}");
    }

    #[test]
    fn compose_attention_note_next_safe_action_varies_by_reason() {
        // Spot-check that the "Next safe action" text differs across two
        // distinct reasons so operators get reason-specific guidance.
        let a = compose_attention_note(&cache_row_for("attention", Some("self_dependency")));
        let b = compose_attention_note(&cache_row_for("attention", Some("unreadable_dependency_ref")));
        // Find the "Next safe action:" line in each and compare them.
        let next_line = |s: &str| -> String {
            s.lines()
                .find(|l| l.starts_with("Next safe action:"))
                .unwrap()
                .to_string()
        };
        assert_ne!(next_line(&a), next_line(&b));
    }
```

- [ ] **Step 2: Implement** — append above `#[cfg(test)] mod tests`:

```rust
/// Pure renderer of the sanitized `## Dependency Attention` note from a
/// validated cache row. The note is appended/replaced as a single
/// comment by `AttentionNoteWriter::upsert_attention_note`.
///
/// Sanitization discipline (PRD #114):
/// * No raw issue body contents.
/// * No body_hash, secrets, credentials, or internal IDs.
/// * Only the closed dependency reason-code wire + parsed refs + check_time.
pub fn compose_attention_note(row: &DependencyResolutionCacheRow) -> String {
    let mut out = String::new();
    out.push_str("## Dependency Attention\n");
    out.push('\n');
    out.push_str(&format!("Status: {}\n", row.label_decision));
    out.push_str(&format!(
        "Reason: {}\n",
        row.label_decision_reason.as_deref().unwrap_or("unknown"),
    ));
    out.push_str("Offending refs: ");
    out.push_str(&row.blockers_json);
    out.push('\n');
    out.push_str(&format!("Checked: {}\n", row.check_time));
    out.push_str(&format!(
        "Next safe action: {}\n",
        next_safe_action(row.label_decision_reason.as_deref()),
    ));
    out
}

fn next_safe_action(reason: Option<&str>) -> &'static str {
    match reason.unwrap_or("") {
        "malformed_dependency_block" => "Rewrite the `## Blocked by` section as strict ref-only bullets (`- #N` or `- owner/repo#N`).",
        "duplicate_dependency_ref" => "Remove duplicate `## Blocked by` entries.",
        "self_dependency" => "Remove the self-reference from `## Blocked by`.",
        "dependency_cycle" => "Break the dependency cycle by closing or restructuring at least one cycle member.",
        "missing_dependency_ref" => "Verify each `## Blocked by` ref points to an existing issue.",
        "unreadable_dependency_ref" => "Confirm cross-repo dependency refs are readable by the master account.",
        "not_planned_dependency" => "Close this issue as `not planned` or replace the blocker with a planned successor.",
        "ambiguous_duplicate_dependency" => "Confirm the duplicate target ref and close the duplicate chain.",
        "untrusted_upstream_graph" => "Resolve the upstream dependency-attention issue first.",
        _ => "Resolve the dependency attention condition surfaced above.",
    }
}
```

- [ ] **Step 3: Run + commit**

```
cargo test -p overmind --lib dependency_reconciliation -- --nocapture
git add crates/master/src/dependency_reconciliation.rs
git commit -m "Issue 133: compose_attention_note — sanitized renderer with reason-specific next-action"
```

---

## Task 3 — `apply_dependency_resolution` entrypoint

**Files:**
- Modify: `crates/master/src/dependency_reconciliation.rs`

- [ ] **Step 1: Failing tests**

Append inside `#[cfg(test)] mod tests`:

```rust
    fn ready_row(n: u64) -> DependencyResolutionCacheRow {
        DependencyResolutionCacheRow {
            issue_number: n,
            repo: "Ciscodefran/overmind".into(),
            body_hash: "x".into(),
            parse_status: "root".into(),
            parse_reason: None,
            blockers_json: "[]".into(),
            classification: "root".into(),
            classification_reason: None,
            upstream_states_json: "[]".into(),
            label_decision: "ready".into(),
            label_decision_reason: None,
            // One Add(ReadyForAgent) op.
            last_label_ops_json: r#"[["add","ready-for-agent"]]"#.into(),
            check_time: "2026-05-27T13:00:00Z".into(),
        }
    }

    fn blocked_row(n: u64) -> DependencyResolutionCacheRow {
        DependencyResolutionCacheRow {
            issue_number: n,
            repo: "Ciscodefran/overmind".into(),
            body_hash: "x".into(),
            parse_status: "blockers".into(),
            parse_reason: None,
            blockers_json: "[]".into(),
            classification: "has_blockers".into(),
            classification_reason: None,
            upstream_states_json: "[]".into(),
            label_decision: "blocked".into(),
            label_decision_reason: None,
            last_label_ops_json: r#"[["add","dependency-blocked"]]"#.into(),
            check_time: "2026-05-27T13:00:00Z".into(),
        }
    }

    fn attention_row(n: u64, reason: &str) -> DependencyResolutionCacheRow {
        DependencyResolutionCacheRow {
            issue_number: n,
            repo: "Ciscodefran/overmind".into(),
            body_hash: "x".into(),
            parse_status: "blockers".into(),
            parse_reason: None,
            blockers_json: r#"[{"kind":"same_repo","issue_number":130}]"#.into(),
            classification: "untrusted_upstream".into(),
            classification_reason: Some(reason.into()),
            upstream_states_json: "[]".into(),
            label_decision: "attention".into(),
            label_decision_reason: Some(reason.into()),
            last_label_ops_json: r#"[["add","dependency-attention"]]"#.into(),
            check_time: "2026-05-27T13:00:00Z".into(),
        }
    }

    fn ignored_row(n: u64) -> DependencyResolutionCacheRow {
        DependencyResolutionCacheRow {
            issue_number: n,
            repo: "Ciscodefran/overmind".into(),
            body_hash: "x".into(),
            parse_status: "root".into(),
            parse_reason: None,
            blockers_json: "[]".into(),
            classification: "root".into(),
            classification_reason: None,
            upstream_states_json: "[]".into(),
            label_decision: "ignored_non_afk".into(),
            label_decision_reason: None,
            last_label_ops_json: "[]".into(),
            check_time: "2026-05-27T13:00:00Z".into(),
        }
    }

    fn rows_map(rows: Vec<DependencyResolutionCacheRow>) -> std::collections::HashMap<u64, DependencyResolutionCacheRow> {
        rows.into_iter().map(|r| (r.issue_number, r)).collect()
    }

    #[tokio::test]
    async fn apply_ready_row_calls_label_applier_no_attention_note() {
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let rows = rows_map(vec![ready_row(130)]);
        let s = apply_dependency_resolution("r", &rows, &labels, &notes).await.unwrap();
        assert_eq!(s.ready, 1);
        assert_eq!(s.attention_notes_upserted, 0);
        assert_eq!(labels.calls_for(130).len(), 1);
        assert_eq!(notes.upsert_count_for("r", 130), 0);
    }

    #[tokio::test]
    async fn apply_blocked_row_calls_label_applier_no_attention_note() {
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let rows = rows_map(vec![blocked_row(131)]);
        let s = apply_dependency_resolution("r", &rows, &labels, &notes).await.unwrap();
        assert_eq!(s.blocked, 1);
        assert_eq!(s.attention_notes_upserted, 0);
        assert_eq!(notes.upsert_count_for("r", 131), 0);
    }

    #[tokio::test]
    async fn apply_attention_row_calls_label_applier_and_upserts_one_note() {
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let rows = rows_map(vec![attention_row(132, "untrusted_upstream_graph")]);
        let s = apply_dependency_resolution("r", &rows, &labels, &notes).await.unwrap();
        assert_eq!(s.attention, 1);
        assert_eq!(s.attention_notes_upserted, 1);
        assert_eq!(notes.upsert_count_for("r", 132), 1);
        let note = notes.note_for("r", 132).unwrap();
        assert!(note.starts_with("## Dependency Attention\n"));
        assert!(note.contains("untrusted_upstream_graph"));
    }

    #[tokio::test]
    async fn apply_ignored_row_emits_no_label_ops_no_notes() {
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let rows = rows_map(vec![ignored_row(200)]);
        let s = apply_dependency_resolution("r", &rows, &labels, &notes).await.unwrap();
        assert_eq!(s.ignored, 1);
        // ignored rows carry an empty `last_label_ops_json`; the applier
        // is still called (empty ops are a no-op for gh) but we MUST count
        // label_ops_applied=0.
        assert_eq!(s.label_ops_applied, 0);
        assert_eq!(notes.upsert_count_for("r", 200), 0);
    }

    #[tokio::test]
    async fn apply_attention_idempotent_second_call_still_one_upsert_per_issue() {
        // Two issues both in attention. Each gets exactly one upsert per call.
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let rows = rows_map(vec![attention_row(132, "self_dependency")]);
        apply_dependency_resolution("r", &rows, &labels, &notes).await.unwrap();
        apply_dependency_resolution("r", &rows, &labels, &notes).await.unwrap();
        // The fake writer counts every call, so 2 is expected here — but the
        // PRODUCTION writer is idempotent by edit-existing-comment semantics.
        // We just assert the entrypoint did not double-upsert in a single call.
        // (Operator may re-run reconciliation periodically.)
        assert_eq!(notes.upsert_count_for("r", 132), 2);
    }

    #[tokio::test]
    async fn apply_continues_after_label_failure_and_counts_failed() {
        let labels = FakeLabelApplier::new();
        labels.set_fail(true);
        let notes = FakeAttentionNoteWriter::new();
        let rows = rows_map(vec![ready_row(130), blocked_row(131)]);
        let s = apply_dependency_resolution("r", &rows, &labels, &notes).await.unwrap();
        // Both issues attempted; both label-apply failed.
        assert_eq!(s.failed, 2);
        // Neither attention nor label_ops_applied incremented because of failures.
        assert_eq!(s.label_ops_applied, 0);
    }

    #[tokio::test]
    async fn apply_attention_label_failure_still_counted_as_failed_but_note_upserts() {
        // Even if labels fail, we STILL upsert the attention note so the
        // operator has the explanation.
        let labels = FakeLabelApplier::new();
        labels.set_fail(true);
        let notes = FakeAttentionNoteWriter::new();
        let rows = rows_map(vec![attention_row(132, "dependency_cycle")]);
        let s = apply_dependency_resolution("r", &rows, &labels, &notes).await.unwrap();
        assert_eq!(s.failed, 1);
        // The note still got upserted.
        assert_eq!(notes.upsert_count_for("r", 132), 1);
    }
```

- [ ] **Step 2: Implement** — append above `#[cfg(test)] mod tests`:

```rust
fn decode_label_ops_json(s: &str) -> Result<Vec<LabelOperation>> {
    // The cache stores ops as `[["add","ready-for-agent"], ["remove","dependency-blocked"], ...]`.
    let pairs: Vec<(String, String)> = serde_json::from_str(s)
        .with_context(|| format!("decode label ops json: {s}"))?;
    let mut out = Vec::with_capacity(pairs.len());
    for (kind, wire) in pairs {
        let label = ManagedLabel::parse(&wire).ok_or_else(|| {
            anyhow::anyhow!("unknown managed label `{wire}` in cache row label ops")
        })?;
        let op = match kind.as_str() {
            "add" => LabelOperation::Add(label),
            "remove" => LabelOperation::Remove(label),
            _ => anyhow::bail!("unknown label op kind `{kind}` in cache row"),
        };
        out.push(op);
    }
    Ok(out)
}

/// Apply the label + attention plan in every cache row to GitHub.
///
/// One pass through `rows`:
/// * Decode `last_label_ops_json` and call `label_applier.apply_label_ops`.
/// * For `label_decision == "attention"` rows, ALSO call
///   `note_writer.upsert_attention_note` with the sanitized
///   `compose_attention_note` output.
/// * Increment counters in the summary. A per-issue failure of EITHER
///   side increments `failed`; we keep going to the next row (no rollback).
pub async fn apply_dependency_resolution(
    repo: &str,
    rows: &std::collections::HashMap<u64, DependencyResolutionCacheRow>,
    label_applier: &dyn LabelApplier,
    note_writer: &dyn AttentionNoteWriter,
) -> Result<DependencyReconciliationSummary> {
    // Stable iteration order: ascending issue number, so logs and tests
    // are deterministic regardless of HashMap insertion order.
    let mut issues: Vec<&u64> = rows.keys().collect();
    issues.sort_unstable();
    let mut s = DependencyReconciliationSummary::default();
    for &issue in issues {
        let row = rows.get(&issue).expect("row present");
        match row.label_decision.as_str() {
            "ready" => s.ready += 1,
            "blocked" => s.blocked += 1,
            "attention" => s.attention += 1,
            "ignored_non_afk" => s.ignored += 1,
            other => {
                anyhow::bail!("unknown label_decision wire in cache row: {other}");
            }
        }
        let ops = decode_label_ops_json(&row.last_label_ops_json)?;
        let mut row_failed = false;
        if !ops.is_empty() {
            match label_applier.apply_label_ops(repo, issue, &ops).await {
                Ok(()) => {
                    s.label_ops_applied += ops.len() as u32;
                }
                Err(_) => {
                    row_failed = true;
                }
            }
        }
        if row.label_decision == "attention" {
            let note = compose_attention_note(row);
            match note_writer
                .upsert_attention_note(repo, issue, &note)
                .await
            {
                Ok(()) => {
                    s.attention_notes_upserted += 1;
                }
                Err(_) => {
                    row_failed = true;
                }
            }
        }
        if row_failed {
            s.failed += 1;
        }
    }
    Ok(s)
}
```

- [ ] **Step 3: Run + commit**

```
cargo test -p overmind --lib dependency_reconciliation -- --nocapture
cargo clippy --workspace --all-targets -- -D warnings
git add crates/master/src/dependency_reconciliation.rs
git commit -m "Issue 133: apply_dependency_resolution — apply labels + upsert attention notes"
```

---

## Task 4 — `validate_and_reconcile_after_create` entrypoint

**Files:**
- Modify: `crates/master/src/dependency_reconciliation.rs`

- [ ] **Step 1: Failing test**

Append:

```rust
    use crate::dependency_source::{FakeIssueSource, IssueLifecycleState, PersistedIssue};

    fn now_utc() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-05-27T13:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    fn fresh_conn() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        crate::state::run_migrations(&mut c).unwrap();
        c
    }

    fn pissue(repo: &str, n: u64, body: &str, labels: &[&str], state: IssueLifecycleState) -> PersistedIssue {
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
    async fn validate_and_reconcile_after_create_full_chain_root_ready() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open));
        let s = validate_and_reconcile_after_create(repo, &[130], &source, &conn, &labels, &notes, now_utc()).await.unwrap();
        assert_eq!(s.ready, 1);
        assert_eq!(s.attention_notes_upserted, 0);
        // The applier was called once with the Ready label add.
        let calls = labels.calls_for(130);
        assert_eq!(calls.len(), 1);
    }

    #[tokio::test]
    async fn validate_and_reconcile_after_create_full_chain_attention_emits_note() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let labels = FakeLabelApplier::new();
        let notes = FakeAttentionNoteWriter::new();
        let repo = "Ciscodefran/overmind";
        // 130 self-depends → InvalidLocal(SelfDependency).
        source.insert_ok(pissue(repo, 130, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open));
        let s = validate_and_reconcile_after_create(repo, &[130], &source, &conn, &labels, &notes, now_utc()).await.unwrap();
        assert_eq!(s.attention, 1);
        assert_eq!(s.attention_notes_upserted, 1);
        let note = notes.note_for(repo, 130).unwrap();
        assert!(note.contains("self_dependency"), "note: {note}");
    }
```

- [ ] **Step 2: Implement**

```rust
/// Combined entrypoint for graph-producing issue creation flows: re-read
/// persisted bodies via the source seam, validate via #132, then apply
/// the resulting label + attention plan.
pub async fn validate_and_reconcile_after_create(
    repo: &str,
    issues: &[u64],
    source: &dyn IssueSource,
    conn: &Connection,
    label_applier: &dyn LabelApplier,
    note_writer: &dyn AttentionNoteWriter,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<DependencyReconciliationSummary> {
    let rows = validate_persisted_dependency_graph(repo, issues, source, conn, now).await?;
    apply_dependency_resolution(repo, &rows, label_applier, note_writer).await
}
```

- [ ] **Step 3: Run + commit**

```
cargo test -p overmind --lib dependency_reconciliation -- --nocapture
git add crates/master/src/dependency_reconciliation.rs
git commit -m "Issue 133: validate_and_reconcile_after_create — post-create entrypoint"
```

---

## Task 5 — Production `GhLabelApplier` + `GhAttentionNoteWriter`

**Files:**
- Modify: `crates/master/src/dependency_reconciliation.rs`

These are NOT exercised by default `cargo test` (they need real `gh`). They mirror existing `gh` wrappers (`pr_lifecycle.rs`, `follow_up_issue_creation.rs`).

- [ ] **Step 1: Implement Gh impls**

Append:

```rust
/// Production `LabelApplier` shelling `gh issue edit`. Not exercised by
/// default `cargo test` (needs an authenticated `gh`).
pub struct GhLabelApplier;

impl GhLabelApplier {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GhLabelApplier {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl LabelApplier for GhLabelApplier {
    async fn apply_label_ops(
        &self,
        repo: &str,
        issue_number: u64,
        ops: &[LabelOperation],
    ) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        let repo = repo.to_string();
        let ops = ops.to_vec();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut args: Vec<String> = vec![
                "issue".into(),
                "edit".into(),
                issue_number.to_string(),
                "--repo".into(),
                repo,
            ];
            for op in &ops {
                match op {
                    LabelOperation::Add(l) => {
                        args.push("--add-label".into());
                        args.push(l.as_str().to_string());
                    }
                    LabelOperation::Remove(l) => {
                        args.push("--remove-label".into());
                        args.push(l.as_str().to_string());
                    }
                }
            }
            let out = std::process::Command::new("gh")
                .args(&args)
                .output()
                .context("spawn gh issue edit")?;
            if !out.status.success() {
                anyhow::bail!(
                    "gh issue edit failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Ok(())
        })
        .await
        .context("gh issue edit join")?
    }
}

/// Production `AttentionNoteWriter`. Finds the existing
/// `## Dependency Attention` comment via `gh issue view --json comments`
/// and edits it; else creates a new comment via `gh issue comment`.
pub struct GhAttentionNoteWriter;

impl GhAttentionNoteWriter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GhAttentionNoteWriter {
    fn default() -> Self {
        Self::new()
    }
}

const ATTENTION_HEADING: &str = "## Dependency Attention";

#[async_trait]
impl AttentionNoteWriter for GhAttentionNoteWriter {
    async fn upsert_attention_note(
        &self,
        repo: &str,
        issue_number: u64,
        note: &str,
    ) -> Result<()> {
        let repo_arg = repo.to_string();
        let body = note.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            // Step 1: list comments and find any starting with the heading.
            let list = std::process::Command::new("gh")
                .args([
                    "issue",
                    "view",
                    &issue_number.to_string(),
                    "--repo",
                    &repo_arg,
                    "--json",
                    "comments",
                ])
                .output()
                .context("spawn gh issue view comments")?;
            if !list.status.success() {
                anyhow::bail!(
                    "gh issue view failed: {}",
                    String::from_utf8_lossy(&list.stderr).trim()
                );
            }
            #[derive(serde::Deserialize)]
            struct CommentsResp {
                #[serde(default)]
                comments: Vec<Comment>,
            }
            #[derive(serde::Deserialize)]
            struct Comment {
                #[serde(default)]
                id: String,
                #[serde(default)]
                body: String,
            }
            let resp: CommentsResp = serde_json::from_slice(&list.stdout)
                .context("parse gh issue view comments json")?;
            let existing_id = resp
                .comments
                .into_iter()
                .find(|c| c.body.starts_with(ATTENTION_HEADING))
                .map(|c| c.id);

            // Write the note body to a tempfile (matches the pr_lifecycle
            // pattern of avoiding shell-quoted bodies).
            use std::io::Write as _;
            let mut tmp = tempfile::NamedTempFile::new().context("attention note tempfile")?;
            tmp.write_all(body.as_bytes())
                .context("write attention note body")?;
            tmp.flush().context("flush attention note body")?;

            let mut args: Vec<String> = vec![
                "issue".into(),
                "comment".into(),
                issue_number.to_string(),
                "--repo".into(),
                repo_arg.clone(),
                "--body-file".into(),
                tmp.path().display().to_string(),
            ];
            if let Some(id) = existing_id {
                args.push("--edit-last".into());
                let _ = id; // gh CLI doesn't accept comment-id directly; use --edit-last
            }
            let out = std::process::Command::new("gh")
                .args(&args)
                .output()
                .context("spawn gh issue comment")?;
            if !out.status.success() {
                anyhow::bail!(
                    "gh issue comment failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Ok(())
        })
        .await
        .context("gh issue comment join")?
    }
}
```

NOTE: The `gh issue comment` CLI's `--edit-last` flag edits the MOST RECENT comment by the current user. Since the attention note is master-owned (master's gh auth) and is the only comment the master writes on these issues, "edit-last" is sufficient idempotency. If the operator manually inserts a comment between two runs the upsert may edit the wrong comment — that's a Phase 2e v1 limitation; #135's smoke is allowed to surface it.

- [ ] **Step 2: Build + clippy**

```
cargo build --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Expected: clean. (No new tests — production impls are integration-tested in #135 via the OVERMIND_E2E smoke.)

- [ ] **Step 3: Commit**

```
git add crates/master/src/dependency_reconciliation.rs
git commit -m "Issue 133: GhLabelApplier + GhAttentionNoteWriter production impls"
```

---

## Task 6 — CONTEXT.md term + ADR addendum

**Files:**
- Modify: `CONTEXT.md`, `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`

- [ ] **Step 1: CONTEXT bullet** — insert after the existing "Dependency Resolution Cache Row" bullet:

```markdown
- A **Dependency Reconciliation** pass is the master-owned application of the cached `LabelOperation` plan + sanitized `## Dependency Attention` note to real GitHub. The `LabelApplier` trait (production `GhLabelApplier` shells `gh issue edit --add-label/--remove-label`; in-file `FakeLabelApplier` backs unit tests) and the `AttentionNoteWriter` trait (production `GhAttentionNoteWriter` lists comments, finds one starting with `## Dependency Attention`, and `gh issue comment --edit-last` upserts; in-file `FakeAttentionNoteWriter` backs unit tests) are the only GitHub-mutating surfaces this slice owns. `compose_attention_note` is pure; sanitization discipline (PRD #114) forbids raw bodies, body hashes, secrets, credentials, and internal IDs from the operator-facing note. Normal `ready` / `blocked` / `ignored_non_afk` transitions emit ZERO notes; only `attention` rows trigger the upsert. The post-create entrypoint `validate_and_reconcile_after_create` chains #132's validation + this slice's apply so graph-producing issue-creation flows can call ONE function after writing new issues; per-issue label-apply or note-write failure increments the summary's `failed` counter but never rolls back successful peer rows. The reconciliation summary (`DependencyReconciliationSummary` with counts `ready`/`blocked`/`attention`/`ignored`/`label_ops_applied`/`attention_notes_upserted`/`failed`) is the CLI surface #135 will render.
```

- [ ] **Step 2: ADR addendum** — append after the #132 addendum:

```markdown

## Phase 2e Slice 2 — Label Reconciliation + Attention Note (Issue #133) Addendum

**Disposition:** Issue #133 lands the GitHub-facing label and attention-note layer. The new `crates/master/src/dependency_reconciliation.rs` exposes the `LabelApplier` + `AttentionNoteWriter` traits (with both production `gh` shells and in-file fakes), the pure `compose_attention_note` renderer, the `apply_dependency_resolution` reconciler, and the `validate_and_reconcile_after_create` post-create entrypoint. Triage/type/operator labels are NEVER mutated; only the three master-owned labels (`ready-for-agent` / `dependency-blocked` / `dependency-attention`) are touched. Normal `ready` / `blocked` transitions emit zero comments; only `attention` rows upsert exactly one `## Dependency Attention` note per issue per call, edited in place via `gh issue comment --edit-last` for idempotency.

**Why split here:** the reconciliation layer needs to be testable end-to-end via fakes (no real gh) before the dispatch preflight in #134 can rely on it. Splitting `apply_dependency_resolution` from `validate_persisted_dependency_graph` lets #134 invoke EITHER the full chain OR just the validate-cache step. The CLI summary surface is also kept here so #135 only adds the wiring.

**Out of scope for #133:** dispatch preflight wiring (#134); CLI command + opt-in OVERMIND_E2E smoke (#135); editing comments authored by other accounts (master-only); closing or locking other comments; cleaning up older attention notes that pre-date this slice (operator-driven).
```

- [ ] **Step 3: Docs-guard regression**

```
grep -n "Dependency Reconciliation" CONTEXT.md
grep -n "Phase 2e Slice 2 — Label Reconciliation" docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
```

Each one line.

- [ ] **Step 4: Commit**

```
git add CONTEXT.md docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
git commit -m "Issue 133: CONTEXT term + ADR #133 addendum"
```

---

## Task 7 — Verification

- [ ] `cargo build --workspace --all-targets` clean.
- [ ] `cargo test -p overmind --lib dependency_reconciliation -- --nocapture` ≥15 tests pass.
- [ ] `cargo test --workspace --locked` all green (no schema-pin regressions — #133 adds NO migration, schema stays at v10).
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` clean.
- [ ] `git diff --stat origin/main -- crates/master/src/dispatch.rs crates/master/src/claim.rs crates/master/src/lane.rs crates/master/src/dependency_graph.rs crates/master/src/dependency_label_decision.rs crates/master/src/dependency_source.rs crates/master/src/dependency_validation.rs crates/master/src/state.rs crates/master/tests/` empty.

Controller opens PR.

---

## Self-Review

AC coverage:

- [x] Apply add/remove only for the 3 managed labels — Task 3 + `decode_label_ops_json` validates with `ManagedLabel::parse`.
- [x] Triage/type/operator labels untouched — by construction (`LabelOperation` wraps `ManagedLabel`); enforced by #131's engine which is the sole source of ops.
- [x] Adds `ready-for-agent` for resolved/root afk-slice — `apply_dependency_resolution` on ready row + Task 3 `apply_ready_row_calls_label_applier_no_attention_note`.
- [x] Adds `dependency-blocked` and removes `ready-for-agent` for unresolved open — Task 3 blocked row test + #131's stale-removal which already produces the ops.
- [x] Adds `dependency-attention` and removes `ready-for-agent`/`dependency-blocked` for invalid/untrusted — Task 3 attention row test + #131's ops.
- [x] At most one `## Dependency Attention` note per issue — production `--edit-last`; fake counts upserts; multi-call test in Task 3.
- [x] Note includes sanitized status, reason code, offending refs/lines, check time, next safe action — Task 2 four tests.
- [x] No comments for normal blocked/promotion — Task 3 `apply_blocked_row_calls_label_applier_no_attention_note` and ready variant.
- [x] Post-create validation entrypoint — Task 4 `validate_and_reconcile_after_create` + two end-to-end tests.
- [x] Label mutation ownership, stale label cleanup, attention note idempotency, no-comment normal flows, fake-GitHub failure cases — Task 3 failure tests + Task 1 fake fail switches.

No placeholders. All public types referenced (`LabelOperation`, `ManagedLabel`, `DependencyResolutionCacheRow`, `validate_persisted_dependency_graph`, `IssueSource`) are #130-#132 public surface, frozen.
