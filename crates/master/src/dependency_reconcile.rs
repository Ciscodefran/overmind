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
    /// Bounded scan over issues carrying afk-slice or any dependency-owned label.
    /// (v1: body-content scanning for ## Blocked by is not performed — such issues
    /// without afk-slice resolve to NotAfk regardless.)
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
                .map(|n| DependencyRef {
                    repo: None,
                    number: *n,
                    raw: format!("#{n}"),
                })
                .collect(),
            block: parse_blocked_by(&r.body).ok(),
        })
        .collect();

    // 2. Pure resolution.
    let decisions = resolve_all(&facts);
    let by_raw: std::collections::BTreeMap<u64, &RawIssue> =
        raw.iter().map(|r| (r.number, r)).collect();
    // Index facts by issue number so step 3a can reuse the already-parsed block.
    let by_facts: std::collections::BTreeMap<u64, &IssueFacts> =
        facts.iter().map(|f| (f.number, f)).collect();

    // 3. Apply per issue.
    for d in &decisions {
        let Some(r) = by_raw.get(&d.issue) else {
            continue;
        };
        let hash = body_hash(&r.body);

        // 3a. Persist parsed edges (audit) — reuse the block already parsed in step 1.
        let edge_rows: Vec<DependencyEdgeRow> =
            match by_facts.get(&d.issue).and_then(|f| f.block.as_ref()) {
                Some(DepBlock::Edges(edges)) => edges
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
        state
            .replace_dependency_edges(d.issue as i64, &edge_rows)
            .await?;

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
            gh.upsert_attention_note(d.issue, &attention_note_body(reason))
                .await?;
        }

        // 3d. Cache audit row.
        let label_result = d.desired.unwrap_or("none");
        let evidence =
            format!("{{\"status\":\"{status_str}\",\"label_result\":\"{label_result}\"}}");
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

use anyhow::Context as _;

/// Pure: decode one `gh issue list --json number,state,stateReason,labels,body`
/// JSON object into a RawIssue. `state` is OPEN/CLOSED; `stateReason` is
/// COMPLETED/NOT_PLANNED/REOPENED/null, normalized to lowercase
/// completed/not_planned (others => None). `duplicate_of` is empty in v1
/// (GitHub stateReason has no distinct duplicate; conservative resolver
/// treats unreadable duplicate targets as attention).
fn decode_issue(v: &serde_json::Value) -> anyhow::Result<RawIssue> {
    let number = v
        .get("number")
        .and_then(|x| x.as_u64())
        .context("issue json missing number")?;
    let state = v.get("state").and_then(|x| x.as_str()).unwrap_or("OPEN");
    let open = state.eq_ignore_ascii_case("OPEN");
    let closed_reason = match v.get("stateReason").and_then(|x| x.as_str()) {
        Some(s) if s.eq_ignore_ascii_case("COMPLETED") => Some("completed".to_string()),
        Some(s) if s.eq_ignore_ascii_case("NOT_PLANNED") => Some("not_planned".to_string()),
        // TODO(v2): GitHub stateReason has no DUPLICATE variant; map duplicate closures
        // and populate duplicate_of so the resolver's duplicate-target logic activates.
        _ => None,
    };
    let labels = v
        .get("labels")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|l| {
                    l.get("name")
                        .and_then(|n| n.as_str())
                        .map(|s| s.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let body = v
        .get("body")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    Ok(RawIssue {
        number,
        labels,
        open,
        closed_reason,
        body,
        duplicate_of: Vec::new(),
    })
}

/// Real `gh`-backed adapter for one repo (e.g. "owner/name").
pub struct GhDependencySource {
    pub repo: String,
}

impl GhDependencySource {
    pub fn new(repo: impl Into<String>) -> Self {
        Self { repo: repo.into() }
    }

    fn run_gh(args: &[String]) -> anyhow::Result<Vec<u8>> {
        let out = std::process::Command::new("gh")
            .args(args)
            .output()
            .context("spawning gh")?;
        anyhow::ensure!(
            out.status.success(),
            "gh {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(out.stdout)
    }
}

#[async_trait::async_trait]
impl GithubDependencySource for GhDependencySource {
    async fn list_bounded(&self) -> Result<Vec<RawIssue>> {
        let repo = self.repo.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<RawIssue>> {
            // Bounded scan: union issues carrying afk-slice or any owned
            // dependency label. A blocked downstream AFK slice always keeps
            // its afk-slice label, so this covers the meaningful set in v1.
            // De-duplicate by issue number.
            let scan_labels = [LABEL_AFK_SLICE, LABEL_READY, LABEL_BLOCKED, LABEL_ATTENTION];
            let mut by_num: std::collections::BTreeMap<u64, RawIssue> =
                std::collections::BTreeMap::new();
            for label in scan_labels {
                let args: Vec<String> = vec![
                    "issue".into(),
                    "list".into(),
                    "-R".into(),
                    repo.clone(),
                    "--label".into(),
                    label.to_string(),
                    "--state".into(),
                    "all".into(),
                    "--limit".into(),
                    "500".into(),
                    "--json".into(),
                    "number,state,stateReason,labels,body".into(),
                ];
                let stdout = GhDependencySource::run_gh(&args)?;
                let arr: serde_json::Value =
                    serde_json::from_slice(&stdout).context("parsing gh issue list json")?;
                if let Some(items) = arr.as_array() {
                    for item in items {
                        let issue = decode_issue(item)?;
                        by_num.entry(issue.number).or_insert(issue);
                    }
                }
            }
            Ok(by_num.into_values().collect())
        })
        .await
        .context("spawn_blocking list_bounded")?
    }

    async fn add_label(&self, issue: u64, label: &str) -> Result<()> {
        let (repo, label) = (self.repo.clone(), label.to_string());
        tokio::task::spawn_blocking(move || -> Result<()> {
            GhDependencySource::run_gh(&[
                "issue".into(),
                "edit".into(),
                issue.to_string(),
                "-R".into(),
                repo,
                "--add-label".into(),
                label,
            ])
            .map(|_| ())
        })
        .await
        .context("spawn_blocking add_label")?
    }

    async fn remove_label(&self, issue: u64, label: &str) -> Result<()> {
        let (repo, label) = (self.repo.clone(), label.to_string());
        tokio::task::spawn_blocking(move || -> Result<()> {
            GhDependencySource::run_gh(&[
                "issue".into(),
                "edit".into(),
                issue.to_string(),
                "-R".into(),
                repo,
                "--remove-label".into(),
                label,
            ])
            .map(|_| ())
        })
        .await
        .context("spawn_blocking remove_label")?
    }

    async fn upsert_attention_note(&self, issue: u64, body: &str) -> Result<()> {
        let (repo, body) = (self.repo.clone(), body.to_string());
        tokio::task::spawn_blocking(move || -> Result<()> {
            // Find an existing "## Dependency Attention" comment from a previous run.
            let view = GhDependencySource::run_gh(&[
                "issue".into(),
                "view".into(),
                issue.to_string(),
                "-R".into(),
                repo.clone(),
                "--json".into(),
                "comments".into(),
            ])?;
            let v: serde_json::Value =
                serde_json::from_slice(&view).context("parsing gh issue view comments json")?;
            let existing_url = v
                .get("comments")
                .and_then(|c| c.as_array())
                .and_then(|arr| {
                    arr.iter().find_map(|c| {
                        let b = c.get("body").and_then(|b| b.as_str()).unwrap_or("");
                        if b.starts_with("## Dependency Attention") {
                            // comment "url" ends with #issuecomment-<id>
                            c.get("url").and_then(|u| u.as_str()).map(|s| s.to_string())
                        } else {
                            None
                        }
                    })
                });

            // Write body to a temp file; keeps multi-line markdown safe from
            // shell quoting issues (mirrors workpad.rs write_body_tmp pattern).
            use std::io::Write as _;
            let mut tmp = tempfile::NamedTempFile::new().context("attention note body tempfile")?;
            tmp.write_all(body.as_bytes())
                .context("write attention note body")?;
            tmp.flush().context("flush attention note body")?;
            let body_file_arg = format!("body=@{}", tmp.path().display());

            match existing_url {
                Some(url) => {
                    // Edit the existing comment via the REST API (idempotent update).
                    // Extract numeric comment id from the url tail.
                    let id = url.rsplit("issuecomment-").next().unwrap_or("").to_string();
                    anyhow::ensure!(
                        !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()),
                        "could not parse numeric comment id from {url}"
                    );
                    let endpoint = format!("repos/{repo}/issues/comments/{id}");
                    GhDependencySource::run_gh(&[
                        "api".into(),
                        "--method".into(),
                        "PATCH".into(),
                        endpoint,
                        "-F".into(),
                        body_file_arg,
                    ])
                    .map(|_| ())
                }
                None => GhDependencySource::run_gh(&[
                    "issue".into(),
                    "comment".into(),
                    issue.to_string(),
                    "-R".into(),
                    repo,
                    "--body-file".into(),
                    tmp.path().display().to_string(),
                ])
                .map(|_| ()),
            }
        })
        .await
        .context("spawn_blocking upsert_attention_note")?
    }
}

#[cfg(test)]
mod gh_tests {
    use super::*;

    #[test]
    fn decode_issue_maps_state_and_labels() {
        let v: serde_json::Value = serde_json::from_str(
            r###"{
            "number": 42,
            "state": "OPEN",
            "stateReason": null,
            "labels": [{"name":"afk-slice"},{"name":"ready-for-agent"}],
            "body": "## Blocked by\n\n- #7\n"
        }"###,
        )
        .unwrap();
        let r = decode_issue(&v).unwrap();
        assert_eq!(r.number, 42);
        assert!(r.open);
        assert_eq!(r.closed_reason, None);
        assert!(r.labels.contains(&"afk-slice".to_string()));
        assert!(r.body.contains("## Blocked by"));
    }

    #[test]
    fn decode_issue_maps_closed_completed_and_not_planned() {
        let done: serde_json::Value = serde_json::from_str(
            r#"{"number":1,"state":"CLOSED","stateReason":"COMPLETED","labels":[],"body":""}"#,
        )
        .unwrap();
        assert_eq!(
            decode_issue(&done).unwrap().closed_reason.as_deref(),
            Some("completed")
        );
        let np: serde_json::Value = serde_json::from_str(
            r#"{"number":2,"state":"CLOSED","stateReason":"NOT_PLANNED","labels":[],"body":""}"#,
        )
        .unwrap();
        let d = decode_issue(&np).unwrap();
        assert!(!d.open);
        assert_eq!(d.closed_reason.as_deref(), Some("not_planned"));
    }
}
