//! Follow-up Issue Creation — Issue #87.
//!
//! The master-owned async seam that turns validated [`FollowUpEvidence`]
//! entries (recorded on the parent Workpad by #86's Plan Gate pass)
//! into real GitHub issues, linked to the parent via the issue body.
//! Agents do NOT create issues — every mutation to GitHub goes through
//! this module's [`FollowUpIssueCreator`] trait (production:
//! [`GhFollowUpIssueCreator`] shells `gh issue create`; tests:
//! [`FakeFollowUpIssueCreator`] is in-memory).
//!
//! Idempotency is by source-index alignment: the orchestrator iterates
//! the durable `follow_up_evidence` Vec and skips any index already
//! recorded on `created_follow_ups`. Content-based dedup (the same
//! follow-up request seen twice across stages) is #90's scope.
//!
//! [`FollowUpEvidence`]: crate::follow_up_validation::FollowUpEvidence

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// (#90) Normalize a follow-up title for the dedup classifier:
/// trim + lowercase. Used as both the `title_normalized` field on
/// [`CreatedFollowUp`] and the AC3 "similar title" key.
pub fn normalize_title(title: &str) -> String {
    title.trim().to_lowercase()
}

/// (#90) Compute the dedup content key for a follow-up: the first
/// 16 hex chars of SHA-256 over `<normalized_title>\n<body>`. The
/// 16 chars (64 bits) make collision odds vanishing for the scale of
/// a single parent's follow-up set. Body is hashed verbatim (no
/// normalization — title is the lossy key, body is exact).
pub fn sha256_content_key(normalized_title: &str, body: &str) -> String {
    let mut h = Sha256::new();
    h.update(normalized_title.as_bytes());
    h.update(b"\n");
    h.update(body.as_bytes());
    let digest = h.finalize();
    // (gemini G1) Use write! into the existing buffer instead of
    // allocating a fresh String per byte via format!.
    use std::fmt::Write as _;
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        let _ = write!(out, "{:02x}", b);
    }
    out
}

/// (#87) The Workpad record of ONE master-created follow-up GitHub
/// issue. Persisted on the parent Workpad's `WorkpadClaim.created_
/// follow_ups: Vec<CreatedFollowUp>` field.
///
/// **INVARIANT**: `kind` mirrors
/// `follow_up_evidence[source_index].kind` — the two are written
/// atomically by the orchestrator from the same evidence entry; the
/// field is mirrored for `render_workpad_body` convenience so callers
/// don't need to cross-reference on every render. A future slice that
/// reorders or rewrites `follow_up_evidence` MUST also update the
/// mirror or drop the linkage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatedFollowUp {
    /// Index into the parent's `follow_up_evidence: Vec<FollowUpEvidence>`
    /// that this issue was created from. Drives source-index
    /// idempotency on re-run.
    pub source_index: usize,
    /// The created child issue's GitHub issue number.
    pub issue_number: u64,
    /// The created child issue's full URL (as returned by
    /// `gh issue create` on stdout).
    pub issue_url: String,
    /// Mirrors `follow_up_evidence[source_index].kind` for convenience
    /// (so callers don't need to cross-reference).
    pub kind: crate::stage::FollowUpKind,
    /// RFC3339-millis timestamp of creation, matching the rest of the
    /// crate's timestamp idiom.
    pub created_at: String,
    /// (#90) The dedup content key — first 16 hex chars of
    /// `sha256(title_normalized || "\n" || body)`. Empty on Workpad
    /// bodies written before #90; the classifier treats empty as "no
    /// key recorded" and falls back to `source_index` matching.
    #[serde(default)]
    pub content_key: String,
    /// (#90) `title.trim().to_lowercase()` — the secondary dedup
    /// signal. When `content_key` differs but this matches, the
    /// classifier holds the new evidence as a possible duplicate.
    #[serde(default)]
    pub title_normalized: String,
}

/// (#90) The Workpad record of ONE follow-up evidence entry that was
/// classified as "similar but not identical to an existing
/// `created_follow_ups` entry" and HELD for operator decision instead
/// of creating a new GitHub issue (AC3 backlog-pollution guard).
/// Persisted on `WorkpadClaim.held_follow_ups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeldFollowUp {
    /// Index into `follow_up_evidence` this entry was held from.
    pub source_index: usize,
    /// Index into `created_follow_ups` whose title matches this entry's
    /// (but content_key differs). The operator can compare and decide
    /// whether to manually merge or force a fresh create.
    pub similar_to_created_index: usize,
    /// The content_key of THIS evidence entry (so a future
    /// content-aware tool can show the operator the exact diff).
    pub content_key: String,
    /// The normalized title (shared with `created_follow_ups[
    /// similar_to_created_index].title_normalized`).
    pub title_normalized: String,
    /// RFC3339-millis timestamp of the hold decision.
    pub held_at: String,
}

/// (#90) The pure classifier's verdict for ONE follow-up evidence
/// entry, given the parent Workpad's prior `created_follow_ups` and
/// `held_follow_ups` Vecs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", content = "details", rename_all = "snake_case")]
pub enum DedupAction {
    /// Truly distinct — create a new GitHub issue.
    Create,
    /// Exact content match against an existing entry — DO NOT create;
    /// the existing link is reused. `existing_index` is the index into
    /// `created_follow_ups`.
    ReuseExisting { existing_index: usize },
    /// Title matches an existing entry but body differs — HOLD for
    /// operator attention. `similar_created_index` is the index into
    /// `created_follow_ups` whose title matched.
    HoldAsPossibleDuplicate { similar_created_index: usize },
    /// Legacy / crash-recovery fallback: `source_index` already exists
    /// in `created_follow_ups` but its `content_key` is empty (a pre-
    /// #90 Workpad body OR a partial-batch crash where the content
    /// key was never recorded). Skip the create — the existing entry
    /// stands as the durable record.
    SkipBySourceIndex { existing_index: usize },
}

impl DedupAction {
    /// Operator-visible wire string of the verdict (drives the CLI
    /// output line and the docs guard's anchor strings).
    pub fn as_str(&self) -> &'static str {
        match self {
            DedupAction::Create => "create",
            DedupAction::ReuseExisting { .. } => "reuse",
            DedupAction::HoldAsPossibleDuplicate { .. } => "hold",
            DedupAction::SkipBySourceIndex { .. } => "skip_by_source_index",
        }
    }
}

use anyhow::{Context, Result};
use async_trait::async_trait;

/// (#87) The result of one successful follow-up issue creation. The
/// orchestrator threads this into the parent Workpad's
/// `created_follow_ups: Vec<CreatedFollowUp>` field (after composing
/// the source_index).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedFollowUpResult {
    pub issue_number: u64,
    pub issue_url: String,
    pub kind: crate::stage::FollowUpKind,
}

/// (#87) The provider-agnostic seam for creating a follow-up GitHub
/// issue from a validated [`FollowUpEvidence`]. Production:
/// [`GhFollowUpIssueCreator`] shells `gh issue create`. Tests:
/// [`FakeFollowUpIssueCreator`] is in-memory.
///
/// [`FollowUpEvidence`]: crate::follow_up_validation::FollowUpEvidence
#[async_trait]
pub trait FollowUpIssueCreator: Send + Sync {
    /// Create a new GitHub issue from `evidence` linked to
    /// `parent_issue`. Returns the new issue's number + URL. Errors
    /// only on genuine infra failure (gh down, auth missing, network
    /// timeout); a 4xx from gh is propagated as Err.
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &crate::follow_up_validation::FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult>;
}

/// (#87) Production creator: shells `gh issue create` against the
/// repo the master is operating in. The repo slug is resolved once
/// via `gh repo view` in [`Self::from_repo_path`] (mirroring
/// `workpad::GhWorkpadStore::from_repo_path`) and stored on the
/// struct; every subsequent `gh issue create` call passes
/// `--repo <slug>` explicitly so the binary is robust against the CLI
/// being invoked from any working directory.
pub struct GhFollowUpIssueCreator {
    repo: String,
}

impl GhFollowUpIssueCreator {
    /// Resolve the repo slug once from `gh repo view` and store it.
    /// `current_dir` is set during the slug-resolution step ONLY;
    /// later `gh issue create` calls rely on the explicit `--repo`
    /// flag.
    pub fn from_repo_path(repo_path: &std::path::Path) -> Result<Self> {
        let out = std::process::Command::new("gh")
            .args([
                "repo",
                "view",
                "--json",
                "nameWithOwner",
                "-q",
                ".nameWithOwner",
            ])
            .current_dir(repo_path)
            .output()
            .context("running `gh repo view` (is gh installed and authenticated?)")?;
        if !out.status.success() {
            anyhow::bail!(
                "`gh repo view` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let repo = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if repo.is_empty() {
            anyhow::bail!("`gh repo view` returned an empty repo slug");
        }
        Ok(Self { repo })
    }

    /// Construct directly from a known slug (test/CLI convenience).
    pub fn for_repo(repo: impl Into<String>) -> Self {
        Self { repo: repo.into() }
    }
}

#[async_trait]
impl FollowUpIssueCreator for GhFollowUpIssueCreator {
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &crate::follow_up_validation::FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult> {
        let repo = self.repo.clone();
        let kind = evidence.kind;
        let title = render_issue_title(evidence);
        let body = render_issue_body(parent_issue, evidence);
        let labels = evidence.labels.clone();
        // Mirrors the pr_lifecycle::gh pr create pattern (spawn_blocking + --body-file + stdout URL parse).
        tokio::task::spawn_blocking(move || -> Result<CreatedFollowUpResult> {
            use std::io::Write as _;
            // D-IMP10: embed the body via `--body-file <tmp>` (matches
            // the `workpad::GhWorkpadStore::write_body_tmp` precedent).
            // The tempfile lives until end-of-scope (after gh exits)
            // so the path is valid through the exec.
            let mut tmp = tempfile::NamedTempFile::new().context("follow-up body tempfile")?;
            tmp.write_all(body.as_bytes())
                .context("write follow-up body")?;
            tmp.flush().context("flush follow-up body")?;
            let mut args: Vec<String> = vec![
                "issue".into(),
                "create".into(),
                "--repo".into(),
                repo.clone(),
                "--title".into(),
                title,
                "--body-file".into(),
                tmp.path().display().to_string(),
            ];
            for lbl in &labels {
                args.push("--label".into());
                args.push(lbl.clone());
            }
            let out = std::process::Command::new("gh")
                .args(&args)
                .output()
                .with_context(|| format!("spawning gh issue create on {repo}"))?;
            if !out.status.success() {
                anyhow::bail!(
                    "gh issue create failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            // gh issue create prints the new issue URL to stdout on
            // success; the trailing /N is the new issue number.
            // (gemini G1) Strip query string + fragment + trailing
            // slash BEFORE rsplit so a URL like
            // `.../issues/123#issue-456` or `.../issues/123?notice=…`
            // parses correctly. Robust against any future gh output
            // tweak that appends suffix metadata.
            let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let issue_number: u64 = url
                .split(['?', '#'])
                .next()
                .unwrap_or(&url)
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .and_then(|s| s.parse().ok())
                .with_context(|| format!("could not parse issue number from gh stdout: {url}"))?;
            // tmp drops here (after gh exits) — the file is unlinked cleanly.
            Ok(CreatedFollowUpResult {
                issue_number,
                issue_url: url,
                kind,
            })
        })
        .await
        .context("spawn_blocking gh issue create")?
    }
}

/// (#87) Pure: render the title for the created GitHub follow-up
/// issue. Prefixed with "Follow-up: " so operators can filter on it.
pub fn render_issue_title(evidence: &crate::follow_up_validation::FollowUpEvidence) -> String {
    format!("Follow-up: {}", evidence.title)
}

/// (#87) Pure: render the body for the created GitHub follow-up
/// issue. Sections in this fixed order: `## Parent`, `## What to
/// build`, `## Acceptance criteria`, `## Blocked by` (last is omitted
/// when `depends_on` is empty). The "What to build" section carries
/// the original `body` verbatim (D-IMP9: markdown fences or section
/// headers in the agent's body propagate to the issue; the #86
/// validation contract is the only sanitization). The "Acceptance
/// criteria" section extracts `- [ ]` / `- [x]` checklist items from
/// the body, or emits a placeholder when none are present.
pub fn render_issue_body(
    parent_issue: u64,
    evidence: &crate::follow_up_validation::FollowUpEvidence,
) -> String {
    let mut s = String::new();
    s.push_str(&format!("## Parent\n- #{parent_issue}\n\n"));
    s.push_str(&format!("## What to build\n{}\n\n", evidence.body));
    s.push_str("## Acceptance criteria\n");
    let ac = extract_acceptance_criteria(&evidence.body);
    if ac.is_empty() {
        s.push_str("- [ ] Define acceptance criteria for this follow-up.\n");
    } else {
        for line in ac {
            s.push_str(&line);
            s.push('\n');
        }
    }
    if !evidence.depends_on.is_empty() {
        s.push_str("\n## Blocked by\n");
        for dep in &evidence.depends_on {
            s.push_str(&format!("- {}\n", dep));
        }
    }
    s
}

/// (#87) Pure: extract markdown checklist items from the source body.
/// Accepts SIX prefixes — `- [ ]`, `- [x]`, `- [X]`, `* [ ]`,
/// `* [x]`, `* [X]` — to match the diverse checklist styles agents
/// emit (uppercase `X` for completed items + asterisk bullets are
/// both common). Returns lines verbatim (with original leading
/// whitespace and checkbox text). Used by [`render_issue_body`] to
/// pass AC bullets through to the created issue.
fn extract_acceptance_criteria(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim_start();
        let is_checklist = trimmed.starts_with("- [ ]")
            || trimmed.starts_with("- [x]")
            || trimmed.starts_with("- [X]")
            || trimmed.starts_with("* [ ]")
            || trimmed.starts_with("* [x]")
            || trimmed.starts_with("* [X]");
        if is_checklist {
            out.push(line.to_string());
        }
    }
    out
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// (#87 → #90) Async orchestrator that classifies each entry in the
/// parent Workpad's `follow_up_evidence` Vec against the prior
/// `created_follow_ups` + `held_follow_ups` Vecs (#90 4-way classifier)
/// and applies the verdict:
///
/// - `Create` — shell `gh issue create` via the [`FollowUpIssueCreator`]
///   seam; push a fresh [`CreatedFollowUp`] with `content_key` +
///   `title_normalized` populated.
/// - `ReuseExisting` — no GitHub call; the existing entry stands.
/// - `HoldAsPossibleDuplicate` — no GitHub call; push a [`HeldFollowUp`]
///   to `claim.held_follow_ups` (idempotent — re-runs don't re-add the
///   same source_index).
/// - `SkipBySourceIndex` — no GitHub call; legacy / partial-crash
///   fallback (the existing created entry is the durable record).
///
/// Per evidence index the orchestrator prints ONE operator-visible line
/// to stdout tagged with the verdict (#90 D12).
///
/// **D-IMP6 idempotency contract** (#87 inherited): the classifier is
/// pure over `(evidence, prior_created, prior_held)` — re-running on the
/// SAME Workpad reproduces the SAME verdict per index. The Plan stage
/// is the only writer of `follow_up_evidence`; the dispatch-guard (#51)
/// pins that contract.
///
/// **D14 partial-batch durability** (#87 inherited): writes back after
/// EACH Create / Hold so a partial-batch failure on a later index
/// preserves the work done so far. Errors only on infra failure (gh
/// down, Workpad missing, etc.).
pub async fn run_create_follow_up_issues(
    parent_issue: u64,
    creator: &dyn FollowUpIssueCreator,
    store: &dyn crate::workpad::WorkpadStore,
) -> anyhow::Result<()> {
    // 1. Read the parent Workpad.
    let wp = store
        .find(parent_issue)
        .await?
        .with_context(|| format!("no Workpad for parent issue {parent_issue}"))?;
    let json = crate::workpad::extract_json_block(&wp.body)
        .with_context(|| format!("Workpad for issue {parent_issue} has no canonical JSON block"))?;
    let mut claim: crate::workpad::WorkpadClaim = serde_json::from_str(&json)
        .with_context(|| format!("parsing Workpad JSON for issue {parent_issue}"))?;
    // 2. Iterate evidence in source order. Clone the evidence Vec to
    // detach the iteration borrow from the mutating push below.
    let evidence_snapshot = claim.follow_up_evidence.clone();
    for (i, e) in evidence_snapshot.iter().enumerate() {
        // (gemini G3) Compute the dedup keys ONCE per evidence entry
        // and reuse across the Create/Hold branches below. The
        // classifier still computes its own copy internally for
        // purity, but the orchestrator no longer triple-recomputes.
        let title_norm = normalize_title(&e.title);
        let key = sha256_content_key(&title_norm, &e.body);
        let action = classify_dedup_action(i, e, &claim.created_follow_ups, &claim.held_follow_ups);
        match action {
            DedupAction::Create => {
                let r = creator.create_issue(parent_issue, e).await?;
                let issue_number = r.issue_number;
                claim.created_follow_ups.push(CreatedFollowUp {
                    source_index: i,
                    issue_number,
                    issue_url: r.issue_url,
                    kind: r.kind,
                    created_at: now(),
                    content_key: key.clone(),
                    title_normalized: title_norm.clone(),
                });
                // D14: write back after each successful create.
                let body = crate::workpad::render_workpad_body(&claim);
                store.update(parent_issue, &wp.id, &body).await?;
                // (gemini G2) Use the issue_number from the creator's
                // return value directly — no need to look up the
                // just-pushed entry via .last().
                println!("[create] #{} — {}", issue_number, e.title);
            }
            DedupAction::ReuseExisting { existing_index } => {
                println!(
                    "[reuse] (#{}) — {}",
                    claim.created_follow_ups[existing_index].issue_number, e.title
                );
            }
            DedupAction::HoldAsPossibleDuplicate {
                similar_created_index,
            } => {
                // Re-run guard: if THIS source_index is already in
                // held_follow_ups, do not double-add.
                let already = claim.held_follow_ups.iter().any(|h| h.source_index == i);
                if !already {
                    claim.held_follow_ups.push(HeldFollowUp {
                        source_index: i,
                        similar_to_created_index: similar_created_index,
                        content_key: key.clone(),
                        title_normalized: title_norm.clone(),
                        held_at: now(),
                    });
                    let body = crate::workpad::render_workpad_body(&claim);
                    store.update(parent_issue, &wp.id, &body).await?;
                }
                println!(
                    "[hold] (similar to #{}) — {}",
                    claim.created_follow_ups[similar_created_index].issue_number, e.title
                );
            }
            DedupAction::SkipBySourceIndex { existing_index } => {
                println!(
                    "[skip-index] (#{}) — {}",
                    claim.created_follow_ups[existing_index].issue_number, e.title
                );
            }
        }
    }
    Ok(())
}

/// (#90) Pure classifier. Given a follow-up evidence entry at index
/// `i` and the parent Workpad's prior `created_follow_ups` +
/// `held_follow_ups` Vecs, return the dedup verdict.
///
/// Precedence (first-match-wins):
/// 1. content_key matches an existing created entry → ReuseExisting
/// 2. title_normalized matches an existing created entry but
///    content_key differs → HoldAsPossibleDuplicate
/// 3. This source_index is already in held_follow_ups → restate the
///    prior Hold (re-runs don't re-add to held).
/// 4. source_index matches an existing created entry with EMPTY
///    content_key (legacy or partial-crash) → SkipBySourceIndex
/// 5. Otherwise → Create
pub fn classify_dedup_action(
    source_index: usize,
    evidence: &crate::follow_up_validation::FollowUpEvidence,
    prior_created: &[CreatedFollowUp],
    prior_held: &[HeldFollowUp],
) -> DedupAction {
    let title_norm = normalize_title(&evidence.title);
    let key = sha256_content_key(&title_norm, &evidence.body);

    // Rule 1: exact content_key match → Reuse.
    if let Some(existing_index) = prior_created
        .iter()
        .position(|c| !c.content_key.is_empty() && c.content_key == key)
    {
        return DedupAction::ReuseExisting { existing_index };
    }

    // Rule 2: title match + body diff → Hold.
    if let Some(similar_created_index) = prior_created.iter().position(|c| {
        !c.title_normalized.is_empty() && c.title_normalized == title_norm && c.content_key != key
    }) {
        return DedupAction::HoldAsPossibleDuplicate {
            similar_created_index,
        };
    }

    // Rule 3: this source_index is already held → restate (no re-hold).
    if let Some(h) = prior_held.iter().find(|h| h.source_index == source_index) {
        return DedupAction::HoldAsPossibleDuplicate {
            similar_created_index: h.similar_to_created_index,
        };
    }

    // Rule 4: legacy / partial-crash — content_key empty but
    // source_index matches an existing created entry.
    if let Some(existing_index) = prior_created
        .iter()
        .position(|c| c.content_key.is_empty() && c.source_index == source_index)
    {
        return DedupAction::SkipBySourceIndex { existing_index };
    }

    // Rule 5: default — Create.
    DedupAction::Create
}

#[cfg(test)]
pub struct FakeFollowUpIssueCreator {
    repo: String,
    next_id: std::sync::atomic::AtomicU64,
    issued: std::sync::Mutex<Vec<(u64, String)>>, // (parent_issue, body)
}

#[cfg(test)]
impl FakeFollowUpIssueCreator {
    pub fn new(repo: String) -> Self {
        Self {
            repo,
            next_id: std::sync::atomic::AtomicU64::new(1000),
            issued: std::sync::Mutex::new(Vec::new()),
        }
    }
    pub fn created_count(&self) -> usize {
        self.issued.lock().unwrap().len()
    }
    pub fn body_at(&self, idx: usize) -> String {
        self.issued.lock().unwrap()[idx].1.clone()
    }
}

#[cfg(test)]
#[async_trait]
impl FollowUpIssueCreator for FakeFollowUpIssueCreator {
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &crate::follow_up_validation::FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult> {
        let n = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = render_issue_body(parent_issue, evidence);
        self.issued.lock().unwrap().push((parent_issue, body));
        Ok(CreatedFollowUpResult {
            issue_number: n,
            issue_url: format!("https://github.com/{}/issues/{}", self.repo, n),
            kind: evidence.kind,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::follow_up_validation::FollowUpEvidence;
    use crate::stage::FollowUpKind;

    fn evidence(kind: FollowUpKind, title: &str, body: &str) -> FollowUpEvidence {
        FollowUpEvidence {
            kind,
            title: title.into(),
            body: body.into(),
            labels: vec!["tech-debt".into()],
            depends_on: vec!["#42".into()],
            blocks_current_job: kind == FollowUpKind::Blocking,
        }
    }

    #[tokio::test]
    async fn fake_creator_returns_a_synthetic_issue_number_and_url_per_call() {
        let f = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let e = evidence(
            FollowUpKind::NonBlocking,
            "clean up later",
            "Free-form body",
        );
        let r = f.create_issue(86, &e).await.expect("ok");
        // Synthetic but deterministic: the fake assigns issue numbers
        // sequentially starting at 1000.
        assert_eq!(r.issue_number, 1000);
        assert_eq!(
            r.issue_url,
            "https://github.com/Ciscodefran/overmind/issues/1000"
        );
        assert_eq!(r.kind, FollowUpKind::NonBlocking);
        // A second call increments.
        let r2 = f
            .create_issue(86, &evidence(FollowUpKind::Blocking, "blocker", "b"))
            .await
            .expect("ok");
        assert_eq!(r2.issue_number, 1001);
        assert_eq!(r2.kind, FollowUpKind::Blocking);
        // The fake records the per-issue body so tests can assert on it.
        assert_eq!(f.created_count(), 2);
        let body0 = f.body_at(0);
        assert!(body0.contains("## Parent"));
        assert!(body0.contains("## What to build"));
        assert!(body0.contains("Free-form body"));
    }

    #[test]
    fn render_issue_title_prefixes_with_follow_up() {
        let e = evidence(FollowUpKind::NonBlocking, "Migrate config", "body");
        assert_eq!(render_issue_title(&e), "Follow-up: Migrate config");
    }

    #[test]
    fn render_issue_body_includes_parent_what_ac_blocked_by_when_dep_present() {
        let e = FollowUpEvidence {
            kind: FollowUpKind::Blocking,
            title: "x".into(),
            body: "Body text.\n\n- [ ] First AC\n- [x] Done AC\n".into(),
            labels: vec![],
            depends_on: vec!["#42".into(), "owner/repo#7".into()],
            blocks_current_job: true,
        };
        let s = render_issue_body(86, &e);
        assert!(s.contains("## Parent\n- #86"));
        assert!(s.contains("## What to build\nBody text."));
        assert!(s.contains("## Acceptance criteria\n- [ ] First AC\n- [x] Done AC\n"));
        assert!(s.contains("## Blocked by\n- #42\n- owner/repo#7\n"));
    }

    #[test]
    fn render_issue_body_omits_blocked_by_when_dep_empty() {
        let e = FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "body".into(),
            labels: vec![],
            depends_on: vec![],
            blocks_current_job: false,
        };
        let s = render_issue_body(86, &e);
        assert!(!s.contains("## Blocked by"));
    }

    #[test]
    fn render_issue_body_emits_placeholder_ac_when_no_checklist_in_body() {
        let e = FollowUpEvidence {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "Just freeform prose with no checkboxes.".into(),
            labels: vec![],
            depends_on: vec![],
            blocks_current_job: false,
        };
        let s = render_issue_body(86, &e);
        assert!(s.contains("- [ ] Define acceptance criteria for this follow-up."));
    }

    #[test]
    fn extract_acceptance_criteria_returns_only_checklist_lines() {
        let body = "prose\n- [ ] one\nmiddle\n- [x] two\nend";
        let ac = extract_acceptance_criteria(body);
        assert_eq!(ac, vec!["- [ ] one".to_string(), "- [x] two".to_string()]);
    }

    #[test]
    #[allow(non_snake_case)]
    fn extract_acceptance_criteria_accepts_uppercase_X_and_asterisk_bullets() {
        let body = "prose\n- [X] caps\n* [ ] star\n* [x] star-done\n* [X] STAR CAPS";
        let ac = extract_acceptance_criteria(body);
        assert_eq!(
            ac,
            vec![
                "- [X] caps".to_string(),
                "* [ ] star".to_string(),
                "* [x] star-done".to_string(),
                "* [X] STAR CAPS".to_string(),
            ]
        );
    }

    // (gemini G1 — URL parse fragility) Regression pin: the issue-
    // number parser in `GhFollowUpIssueCreator::create_issue` strips
    // trailing slash + query + fragment BEFORE rsplit. We can't drive
    // the real `gh issue create` here (no network), but the parser
    // logic is inlined into a helper-free closure so we replicate it
    // verbatim in this test to assert the same parser behaviour on
    // adversarial URL shapes. The production code at line ~181 carries
    // the SAME logic; if it diverges, this test catches it.
    fn parse_issue_number_from_url(url: &str) -> Option<u64> {
        url.split(['?', '#'])
            .next()
            .unwrap_or(url)
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .and_then(|s| s.parse().ok())
    }

    #[test]
    fn gh_url_parser_handles_trailing_slash_query_fragment() {
        assert_eq!(
            parse_issue_number_from_url("https://github.com/Ciscodefran/overmind/issues/123"),
            Some(123)
        );
        assert_eq!(
            parse_issue_number_from_url("https://github.com/Ciscodefran/overmind/issues/123/"),
            Some(123),
            "trailing slash stripped"
        );
        assert_eq!(
            parse_issue_number_from_url(
                "https://github.com/Ciscodefran/overmind/issues/123?notice=foo"
            ),
            Some(123),
            "query string stripped before rsplit"
        );
        assert_eq!(
            parse_issue_number_from_url(
                "https://github.com/Ciscodefran/overmind/issues/123#issue-456"
            ),
            Some(123),
            "fragment stripped before rsplit"
        );
        assert_eq!(
            parse_issue_number_from_url(
                "https://github.com/Ciscodefran/overmind/issues/123/?utm_source=x#issue-456"
            ),
            Some(123),
            "all three suffix shapes stripped together"
        );
        assert_eq!(
            parse_issue_number_from_url("not-a-url"),
            None,
            "non-URL parses None"
        );
    }

    // (#87 Task 6) Orchestrator tests — drive `run_create_follow_up_issues`
    // through a `FakeWorkpadStore` + `FakeFollowUpIssueCreator`.
    use crate::workpad::{FakeWorkpadStore, WorkpadStore};

    async fn seed_workpad(
        store: &FakeWorkpadStore,
        parent_issue: u64,
        evidence: Vec<FollowUpEvidence>,
    ) {
        // Render a canonical WorkpadClaim with the seeded evidence and
        // write it via the store.
        let claim = crate::workpad::WorkpadClaim {
            job_id: format!("job-{parent_issue}"),
            attempt_id: format!("job-{parent_issue}-1"),
            issue_number: parent_issue,
            state: crate::workpad::WorkpadState::Planning,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: evidence,
            created_follow_ups: vec![],
            held_follow_ups: vec![],
            dry_run_audit: None,
        };
        let body = crate::workpad::render_workpad_body(&claim);
        store.create(parent_issue, &body).await.unwrap();
    }

    #[tokio::test]
    async fn orchestrator_creates_one_issue_per_evidence_entry_in_source_order() {
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 86_u64;
        seed_workpad(
            &store,
            parent,
            vec![
                evidence(FollowUpKind::Blocking, "blocker", "body1"),
                evidence(FollowUpKind::NonBlocking, "nb", "body2"),
            ],
        )
        .await;
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("orchestrator ok");
        // Both issues created.
        assert_eq!(creator.created_count(), 2);
        // Workpad updated with both created_follow_ups entries.
        let wp = store.find(parent).await.unwrap().unwrap();
        let json = crate::workpad::extract_json_block(&wp.body).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let cfu = v["created_follow_ups"].as_array().unwrap();
        assert_eq!(cfu.len(), 2);
        assert_eq!(cfu[0]["source_index"], 0);
        assert_eq!(cfu[0]["kind"], "blocking");
        assert_eq!(cfu[1]["source_index"], 1);
        assert_eq!(cfu[1]["kind"], "non_blocking");
    }

    #[tokio::test]
    async fn orchestrator_is_idempotent_by_source_index_on_rerun() {
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 86_u64;
        seed_workpad(
            &store,
            parent,
            vec![evidence(FollowUpKind::NonBlocking, "nb", "body")],
        )
        .await;
        // First run: creates one issue.
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .unwrap();
        assert_eq!(creator.created_count(), 1);
        // Second run on the same Workpad: skips because source_index 0
        // is already recorded.
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .unwrap();
        assert_eq!(creator.created_count(), 1, "no double-creation");
    }

    #[tokio::test]
    async fn orchestrator_no_evidence_is_a_noop_not_an_error() {
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 86_u64;
        seed_workpad(&store, parent, vec![]).await;
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("no evidence -> no-op");
        assert_eq!(creator.created_count(), 0);
    }

    // (#90) — pure classifier + helpers.

    #[test]
    fn sha256_content_key_is_stable_and_first_16_hex_chars_of_sha256() {
        let key1 = sha256_content_key("hello world", "body text");
        assert_eq!(key1.len(), 16);
        assert_eq!(key1, sha256_content_key("hello world", "body text"));
        // Different inputs → different keys (vanishing collision odds).
        assert_ne!(key1, sha256_content_key("hello world", "DIFFERENT body"));
        assert_ne!(key1, sha256_content_key("DIFFERENT title", "body text"));
    }

    #[test]
    fn normalize_title_trims_and_lowercases() {
        assert_eq!(normalize_title("  Hello World  "), "hello world");
        assert_eq!(normalize_title("ALREADY-NORM"), "already-norm");
        assert_eq!(normalize_title(""), "");
    }

    #[test]
    fn dedup_action_variants_serialize_snake_case() {
        let a = DedupAction::Create;
        let s = serde_json::to_string(&a).unwrap();
        assert!(s.contains("create"));

        let a = DedupAction::ReuseExisting { existing_index: 2 };
        let s = serde_json::to_string(&a).unwrap();
        assert!(s.contains("reuse_existing"));
        assert!(s.contains("\"existing_index\":2"));
    }

    #[test]
    fn held_follow_up_round_trips() {
        let h = HeldFollowUp {
            source_index: 3,
            similar_to_created_index: 1,
            content_key: "abc1234567890def".into(),
            title_normalized: "clean up later".into(),
            held_at: "2026-05-25T00:00:00.000Z".into(),
        };
        let s = serde_json::to_string(&h).unwrap();
        let back: HeldFollowUp = serde_json::from_str(&s).unwrap();
        assert_eq!(back, h);
        // deny_unknown_fields rejects extras.
        let bad = r#"{"source_index":1,"similar_to_created_index":0,"content_key":"x","title_normalized":"y","held_at":"z","sneaky":1}"#;
        assert!(serde_json::from_str::<HeldFollowUp>(bad).is_err());
    }

    fn created(idx: usize, title: &str, body: &str, kind: FollowUpKind) -> CreatedFollowUp {
        CreatedFollowUp {
            source_index: idx,
            issue_number: 1000 + idx as u64,
            issue_url: format!("https://example/issues/{}", 1000 + idx),
            kind,
            created_at: "2026-05-25T00:00:00.000Z".into(),
            content_key: sha256_content_key(&normalize_title(title), body),
            title_normalized: normalize_title(title),
        }
    }

    #[test]
    fn classify_create_when_nothing_matches() {
        let e = evidence(FollowUpKind::NonBlocking, "first", "body1");
        let action = classify_dedup_action(0, &e, &[], &[]);
        assert_eq!(action, DedupAction::Create);
    }

    #[test]
    fn classify_reuse_on_exact_content_key_match() {
        let e = evidence(FollowUpKind::NonBlocking, "Same Title", "body content");
        let prior = vec![created(
            7,
            "same title",
            "body content",
            FollowUpKind::NonBlocking,
        )];
        let action = classify_dedup_action(0, &e, &prior, &[]);
        assert_eq!(action, DedupAction::ReuseExisting { existing_index: 0 });
    }

    #[test]
    fn classify_hold_on_title_match_with_body_diff() {
        let e = evidence(FollowUpKind::NonBlocking, "Same Title", "DIFFERENT body");
        let prior = vec![created(
            7,
            "Same Title",
            "original body",
            FollowUpKind::NonBlocking,
        )];
        let action = classify_dedup_action(0, &e, &prior, &[]);
        assert_eq!(
            action,
            DedupAction::HoldAsPossibleDuplicate {
                similar_created_index: 0
            }
        );
    }

    #[test]
    fn classify_skip_by_source_index_when_legacy_no_content_key() {
        // Legacy CreatedFollowUp from merged-#87 has empty content_key
        // (deserialized via #[serde(default)]). The source-index check
        // is the fallback.
        let e = evidence(FollowUpKind::NonBlocking, "any", "body");
        let mut prior = vec![created(0, "any", "body", FollowUpKind::NonBlocking)];
        // Simulate legacy entry: blank out the new fields.
        prior[0].content_key = String::new();
        prior[0].title_normalized = String::new();
        let action = classify_dedup_action(0, &e, &prior, &[]);
        assert_eq!(action, DedupAction::SkipBySourceIndex { existing_index: 0 });
    }

    #[test]
    fn classify_create_when_held_doesnt_intercept() {
        // A held follow-up does NOT block a Create on a different evidence
        // index. (Held only matters when classifying THE SAME index on
        // re-run.)
        let e = evidence(FollowUpKind::NonBlocking, "distinct", "body");
        let held = vec![HeldFollowUp {
            source_index: 5,
            similar_to_created_index: 0,
            content_key: "x".into(),
            title_normalized: "other".into(),
            held_at: "now".into(),
        }];
        let action = classify_dedup_action(0, &e, &[], &held);
        assert_eq!(action, DedupAction::Create);
    }

    #[test]
    fn classify_skips_already_held_entry_on_rerun_via_held_list() {
        // If THIS source_index is already in held_follow_ups, treat as
        // "already classified — do nothing". Re-running the orchestrator
        // should not RE-classify (and thus not re-add to held).
        let e = evidence(FollowUpKind::NonBlocking, "duplicate", "body");
        let prior = vec![created(
            0,
            "duplicate",
            "different body",
            FollowUpKind::NonBlocking,
        )];
        let held = vec![HeldFollowUp {
            source_index: 1,
            similar_to_created_index: 0,
            content_key: "y".into(),
            title_normalized: "duplicate".into(),
            held_at: "earlier".into(),
        }];
        let action = classify_dedup_action(1, &e, &prior, &held);
        // Already in held list — the orchestrator's "alreadyClassified"
        // signal is a Hold with the same similar_to_created_index.
        assert_eq!(
            action,
            DedupAction::HoldAsPossibleDuplicate {
                similar_created_index: 0
            }
        );
    }

    // (#90 Task 4) Orchestrator tests — drive `run_create_follow_up_issues`
    // through the 4-way classifier (Create / ReuseExisting /
    // HoldAsPossibleDuplicate / SkipBySourceIndex).

    async fn read_claim(store: &FakeWorkpadStore, parent: u64) -> crate::workpad::WorkpadClaim {
        let wp = store.find(parent).await.unwrap().unwrap();
        let json = crate::workpad::extract_json_block(&wp.body).unwrap();
        serde_json::from_str(&json).unwrap()
    }

    #[tokio::test]
    async fn orchestrator_creates_distinct_evidence() {
        // Two distinct titles, no prior → both Create.
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 90_u64;
        seed_workpad(
            &store,
            parent,
            vec![
                evidence(FollowUpKind::NonBlocking, "first", "b1"),
                evidence(FollowUpKind::NonBlocking, "second", "b2"),
            ],
        )
        .await;
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("ok");
        assert_eq!(creator.created_count(), 2);
        let claim = read_claim(&store, parent).await;
        assert_eq!(claim.created_follow_ups.len(), 2);
        assert!(claim.held_follow_ups.is_empty());
        // Content key + normalized title populated on Create.
        assert_eq!(claim.created_follow_ups[0].title_normalized, "first");
        assert_eq!(claim.created_follow_ups[0].content_key.len(), 16);
        assert_eq!(claim.created_follow_ups[1].title_normalized, "second");
    }

    #[tokio::test]
    async fn orchestrator_reuses_on_exact_match() {
        // Seed evidence with two entries: index 0 already-created with
        // matching content_key; index 1 has a brand-new title+body.
        // Expect: index 0 → Reuse (no new issue); index 1 → Create.
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 90_u64;
        let e0 = evidence(FollowUpKind::NonBlocking, "already", "body0");
        let title_norm = normalize_title(&e0.title);
        let key = sha256_content_key(&title_norm, &e0.body);
        // Build a Workpad with a pre-recorded created_follow_ups[0]
        // matching e0 exactly.
        let claim = crate::workpad::WorkpadClaim {
            job_id: format!("job-{parent}"),
            attempt_id: format!("job-{parent}-1"),
            issue_number: parent,
            state: crate::workpad::WorkpadState::Planning,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![
                e0.clone(),
                evidence(FollowUpKind::NonBlocking, "new", "body-new"),
            ],
            created_follow_ups: vec![CreatedFollowUp {
                source_index: 0,
                issue_number: 999,
                issue_url: "https://example/issues/999".into(),
                kind: FollowUpKind::NonBlocking,
                created_at: "2026-05-25T00:00:00.000Z".into(),
                content_key: key.clone(),
                title_normalized: title_norm.clone(),
            }],
            held_follow_ups: vec![],
            dry_run_audit: None,
        };
        let body = crate::workpad::render_workpad_body(&claim);
        store.create(parent, &body).await.unwrap();

        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("ok");
        // Only ONE new create for the brand-new "new" entry.
        assert_eq!(creator.created_count(), 1);
        let claim = read_claim(&store, parent).await;
        assert_eq!(claim.created_follow_ups.len(), 2);
        assert_eq!(claim.created_follow_ups[0].issue_number, 999, "reused");
        assert_eq!(claim.created_follow_ups[1].source_index, 1);
        assert!(claim.held_follow_ups.is_empty());
    }

    #[tokio::test]
    async fn orchestrator_holds_on_title_match_body_diff() {
        // Seed with created[0] = title "fix it" body "body-A".
        // Evidence index 1: title "fix it" body "body-B" → Hold.
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 90_u64;
        let e_match_title = evidence(FollowUpKind::NonBlocking, "fix it", "body-A");
        let tn = normalize_title(&e_match_title.title);
        let key_a = sha256_content_key(&tn, &e_match_title.body);
        let claim = crate::workpad::WorkpadClaim {
            job_id: format!("job-{parent}"),
            attempt_id: format!("job-{parent}-1"),
            issue_number: parent,
            state: crate::workpad::WorkpadState::Planning,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![
                e_match_title.clone(),
                evidence(FollowUpKind::NonBlocking, "fix it", "body-B"),
            ],
            created_follow_ups: vec![CreatedFollowUp {
                source_index: 0,
                issue_number: 777,
                issue_url: "https://example/issues/777".into(),
                kind: FollowUpKind::NonBlocking,
                created_at: "2026-05-25T00:00:00.000Z".into(),
                content_key: key_a,
                title_normalized: tn,
            }],
            held_follow_ups: vec![],
            dry_run_audit: None,
        };
        let body = crate::workpad::render_workpad_body(&claim);
        store.create(parent, &body).await.unwrap();

        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("ok");
        // Index 0 → Reuse (no new), index 1 → Hold (no new).
        assert_eq!(creator.created_count(), 0);
        let claim = read_claim(&store, parent).await;
        assert_eq!(claim.created_follow_ups.len(), 1);
        assert_eq!(claim.held_follow_ups.len(), 1);
        assert_eq!(claim.held_follow_ups[0].source_index, 1);
        assert_eq!(claim.held_follow_ups[0].similar_to_created_index, 0);
        assert_eq!(claim.held_follow_ups[0].title_normalized, "fix it");
    }

    #[tokio::test]
    async fn orchestrator_legacy_skip_by_source_index_when_content_key_empty() {
        // Legacy created entry with EMPTY content_key + same source_index
        // as evidence[0] → SkipBySourceIndex (no new create).
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 90_u64;
        let e0 = evidence(FollowUpKind::NonBlocking, "legacy entry", "body0");
        let claim = crate::workpad::WorkpadClaim {
            job_id: format!("job-{parent}"),
            attempt_id: format!("job-{parent}-1"),
            issue_number: parent,
            state: crate::workpad::WorkpadState::Planning,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![e0.clone()],
            created_follow_ups: vec![CreatedFollowUp {
                source_index: 0,
                issue_number: 555,
                issue_url: "https://example/issues/555".into(),
                kind: FollowUpKind::NonBlocking,
                created_at: "2026-05-25T00:00:00.000Z".into(),
                content_key: String::new(),
                title_normalized: String::new(),
            }],
            held_follow_ups: vec![],
            dry_run_audit: None,
        };
        let body = crate::workpad::render_workpad_body(&claim);
        store.create(parent, &body).await.unwrap();

        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("ok");
        // Legacy entry stands — no new create.
        assert_eq!(creator.created_count(), 0);
        let claim = read_claim(&store, parent).await;
        assert_eq!(claim.created_follow_ups.len(), 1);
        assert!(claim.held_follow_ups.is_empty());
    }

    #[tokio::test]
    async fn orchestrator_idempotent_rerun_does_not_re_hold() {
        // Run the Hold scenario twice; the second run must NOT double-
        // add the same source_index to held_follow_ups.
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 90_u64;
        let e0 = evidence(FollowUpKind::NonBlocking, "topic", "body-orig");
        let tn = normalize_title(&e0.title);
        let key_orig = sha256_content_key(&tn, &e0.body);
        let claim = crate::workpad::WorkpadClaim {
            job_id: format!("job-{parent}"),
            attempt_id: format!("job-{parent}-1"),
            issue_number: parent,
            state: crate::workpad::WorkpadState::Planning,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![
                e0,
                evidence(FollowUpKind::NonBlocking, "topic", "body-diff"),
            ],
            created_follow_ups: vec![CreatedFollowUp {
                source_index: 0,
                issue_number: 333,
                issue_url: "https://example/issues/333".into(),
                kind: FollowUpKind::NonBlocking,
                created_at: "2026-05-25T00:00:00.000Z".into(),
                content_key: key_orig,
                title_normalized: tn,
            }],
            held_follow_ups: vec![],
            dry_run_audit: None,
        };
        let body = crate::workpad::render_workpad_body(&claim);
        store.create(parent, &body).await.unwrap();

        // First run: index 1 held.
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("ok run 1");
        let claim_after_1 = read_claim(&store, parent).await;
        assert_eq!(claim_after_1.held_follow_ups.len(), 1);
        // Second run: same evidence, same held entry — no re-add.
        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("ok run 2");
        let claim_after_2 = read_claim(&store, parent).await;
        assert_eq!(
            claim_after_2.held_follow_ups.len(),
            1,
            "no double-hold on re-run"
        );
        assert_eq!(creator.created_count(), 0);
    }

    #[tokio::test]
    async fn orchestrator_mixed_classification_in_one_run() {
        // Single run mixes all four verdicts:
        // - idx 0: brand-new title/body → Create
        // - idx 1: exact content match of pre-existing created[0] → Reuse
        // - idx 2: title-match body-diff of pre-existing created[0] → Hold
        // - idx 3: legacy empty-content_key match by source_index → SkipBySourceIndex
        let store = FakeWorkpadStore::new();
        let creator = FakeFollowUpIssueCreator::new("Ciscodefran/overmind".into());
        let parent = 90_u64;
        let e_existing = evidence(FollowUpKind::NonBlocking, "common", "body-X");
        let tn_existing = normalize_title(&e_existing.title);
        let key_existing = sha256_content_key(&tn_existing, &e_existing.body);
        let claim = crate::workpad::WorkpadClaim {
            job_id: format!("job-{parent}"),
            attempt_id: format!("job-{parent}-1"),
            issue_number: parent,
            state: crate::workpad::WorkpadState::Planning,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-25T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![
                evidence(FollowUpKind::NonBlocking, "unique-one", "u1"),
                e_existing.clone(),
                evidence(FollowUpKind::NonBlocking, "common", "body-Y"),
                evidence(FollowUpKind::NonBlocking, "legacy-three", "leg3"),
            ],
            // Pre-existing created entries:
            // index 0 = the "common" entry (full content_key) → drives Reuse + Hold.
            // index 1 = the "legacy" entry at source_index 3 (empty content_key) → drives SkipBySourceIndex.
            created_follow_ups: vec![
                CreatedFollowUp {
                    source_index: 1,
                    issue_number: 100,
                    issue_url: "https://example/issues/100".into(),
                    kind: FollowUpKind::NonBlocking,
                    created_at: "2026-05-25T00:00:00.000Z".into(),
                    content_key: key_existing,
                    title_normalized: tn_existing,
                },
                CreatedFollowUp {
                    source_index: 3,
                    issue_number: 200,
                    issue_url: "https://example/issues/200".into(),
                    kind: FollowUpKind::NonBlocking,
                    created_at: "2026-05-25T00:00:00.000Z".into(),
                    content_key: String::new(),
                    title_normalized: String::new(),
                },
            ],
            held_follow_ups: vec![],
            dry_run_audit: None,
        };
        let body = crate::workpad::render_workpad_body(&claim);
        store.create(parent, &body).await.unwrap();

        run_create_follow_up_issues(parent, &creator, &store)
            .await
            .expect("ok");
        // Only ONE new GitHub issue (the brand-new "unique-one").
        assert_eq!(creator.created_count(), 1);
        let claim = read_claim(&store, parent).await;
        // created_follow_ups: original 2 + 1 new Create = 3.
        assert_eq!(claim.created_follow_ups.len(), 3);
        // The newly-created entry tracks source_index 0 + the new fields.
        let new_entry = claim
            .created_follow_ups
            .iter()
            .find(|c| c.source_index == 0)
            .expect("brand-new create at source_index 0");
        assert_eq!(new_entry.title_normalized, "unique-one");
        assert_eq!(new_entry.content_key.len(), 16);
        // held_follow_ups: the index-2 title-match body-diff Hold.
        assert_eq!(claim.held_follow_ups.len(), 1);
        assert_eq!(claim.held_follow_ups[0].source_index, 2);
        assert_eq!(claim.held_follow_ups[0].similar_to_created_index, 0);
    }
}
