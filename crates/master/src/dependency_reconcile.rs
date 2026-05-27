//! GitHub reconciliation adapter for the Dependency-Aware Ready Queue (#144).
use anyhow::Result;

/// One raw issue as read from GitHub (the bounded scan unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawIssue {
    pub number: u64,
    pub labels: Vec<String>,
    pub open: bool,
    /// `completed` / `not_planned` / `duplicate` when closed.
    pub closed_reason: Option<String>,
    pub body: String,
    /// Duplicate target issue numbers (same-repo only in v1).
    pub duplicate_of: Vec<u64>,
}

/// The GitHub-facing seam. Real impl shells out to `gh`; tests use a fake.
#[async_trait::async_trait]
pub trait GithubDependencySource: Send + Sync {
    /// Bounded scan: issues with any owned label, `afk-slice`, or a
    /// `## Blocked by` section.
    async fn list_bounded(&self) -> Result<Vec<RawIssue>>;
    /// Add a dependency-owned label to an issue (idempotent).
    async fn add_label(&self, issue: u64, label: &str) -> Result<()>;
    /// Remove a dependency-owned label from an issue (idempotent).
    async fn remove_label(&self, issue: u64, label: &str) -> Result<()>;
    /// Upsert the single `## Dependency Attention` note comment.
    async fn upsert_attention_note(&self, issue: u64, body: &str) -> Result<()>;
}
