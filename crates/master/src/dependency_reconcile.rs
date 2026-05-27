//! GitHub reconciliation adapter for the Dependency-Aware Ready Queue (#144).
use anyhow::Result;

use crate::dependency_parser::{
    body_hash, parse_blocked_by, DepBlock, DependencyRef, LABEL_AFK_SLICE, LABEL_ATTENTION,
    LABEL_BLOCKED, LABEL_READY,
};
use crate::dependency_resolver::{resolve_all, AttentionReason, DependencyStatus, IssueFacts};
use crate::state::{DependencyEdgeRow, DependencyResolutionRow, StateStore};

const OWNED: [&str; 3] = [LABEL_READY, LABEL_BLOCKED, LABEL_ATTENTION];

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

/// Reconcile dependency-owned labels for the bounded issue set, upsert
/// attention notes, and record audit evidence in the cache. The persisted
/// GitHub issue body remains source of truth; we re-read it here.
pub async fn reconcile_dependencies(
    gh: &dyn GithubDependencySource,
    state: &StateStore,
    now: &str,
) -> Result<()> {
    let raw = gh.list_bounded().await?;

    // 1. Build IssueFacts from freshly-read bodies/labels.
    let facts: Vec<IssueFacts> = raw
        .iter()
        .map(|r| IssueFacts {
            number: r.number,
            is_afk_slice: r.labels.iter().any(|l| l == LABEL_AFK_SLICE),
            labels: r.labels.clone(),
            open: r.open,
            closed_reason: r.closed_reason.clone(),
            duplicate_of: r
                .duplicate_of
                .iter()
                .map(|n| DependencyRef { repo: None, number: *n, raw: format!("#{n}") })
                .collect(),
            block: parse_blocked_by(&r.body).ok(),
        })
        .collect();

    // 2. Pure resolution.
    let decisions = resolve_all(&facts);
    let by_raw: std::collections::BTreeMap<u64, &RawIssue> =
        raw.iter().map(|r| (r.number, r)).collect();

    // 3. Apply per issue.
    for d in &decisions {
        let Some(r) = by_raw.get(&d.issue) else { continue };
        let hash = body_hash(&r.body);

        // 3a. Persist parsed edges (audit).
        let edge_rows: Vec<DependencyEdgeRow> = match parse_blocked_by(&r.body) {
            Ok(DepBlock::Edges(edges)) => edges
                .iter()
                .map(|e| DependencyEdgeRow {
                    downstream_issue: d.issue as i64,
                    upstream_repo: e.repo.clone(),
                    upstream_issue: e.number as i64,
                    source_body_hash: hash.clone(),
                    checked_at: now.to_string(),
                })
                .collect(),
            _ => Vec::new(),
        };
        state.replace_dependency_edges(d.issue as i64, &edge_rows).await?;

        // 3b. Label reconciliation — only the 3 owned labels.
        match d.desired {
            Some(want) => {
                if !r.labels.iter().any(|l| l == want) {
                    gh.add_label(d.issue, want).await?;
                }
                for owned in OWNED.iter().filter(|o| **o != want) {
                    if r.labels.iter().any(|l| l == *owned) {
                        gh.remove_label(d.issue, owned).await?;
                    }
                }
            }
            None => {
                // NotAfk: ensure none of the owned labels remain.
                for owned in OWNED {
                    if r.labels.iter().any(|l| l == owned) {
                        gh.remove_label(d.issue, owned).await?;
                    }
                }
            }
        }

        // 3c. Attention note only for attention cases (idempotent upsert).
        let (status_str, reason_code): (&str, Option<&str>) = match &d.status {
            DependencyStatus::Ready => ("ready", None),
            DependencyStatus::Blocked => ("blocked", None),
            DependencyStatus::Resolved => ("resolved", None),
            DependencyStatus::NotAfk => ("not_afk", None),
            DependencyStatus::Attention(reason) => ("attention", Some(reason.code())),
        };
        if let DependencyStatus::Attention(reason) = &d.status {
            gh.upsert_attention_note(d.issue, &attention_note_body(reason)).await?;
        }

        // 3d. Cache audit row.
        let label_result = d.desired.unwrap_or("none");
        let evidence = format!(
            "{{\"status\":\"{status_str}\",\"label_result\":\"{label_result}\"}}"
        );
        state
            .upsert_dependency_resolution(&DependencyResolutionRow {
                issue_number: d.issue as i64,
                status: status_str.to_string(),
                reason_code: reason_code.map(|c| c.to_string()),
                source_body_hash: hash,
                checked_at: now.to_string(),
                label_result: label_result.to_string(),
                evidence,
            })
            .await?;
    }
    Ok(())
}

fn attention_note_body(reason: &AttentionReason) -> String {
    format!(
        "## Dependency Attention\n\nThis issue needs operator attention: `{}`.\n\n\
         The dependency reconciler held this issue out of the ready queue. \
         Resolve the dependency graph issue, then re-run dispatch.",
        reason.code()
    )
}
