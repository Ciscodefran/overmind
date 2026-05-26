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
}
