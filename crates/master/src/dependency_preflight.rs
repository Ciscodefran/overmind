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
