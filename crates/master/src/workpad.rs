//! Overmind Workpad — Issue #45.
//!
//! Exactly one master-managed GitHub issue comment, headed
//! `## Overmind Workpad`, is the issue-side source of truth for the
//! Workpad State and Lane Claim. `WorkpadStore` is the seam: production
//! shells to `gh api`; tests use an in-memory fake. The comment body
//! carries a canonical JSON block (machine source of truth) plus a
//! short human summary.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// The exact, reserved heading of the single Overmind Workpad comment.
/// "Find the Workpad" = the issue comment whose body starts with this.
pub const WORKPAD_HEADING: &str = "## Overmind Workpad";

/// Workpad lifecycle state (issue #45 AC: the eight minimum states).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkpadState {
    Claimed,
    Planning,
    Executing,
    Verifying,
    PrOpened,
    Pending,
    Blocked,
    Failed,
}

impl WorkpadState {
    pub fn as_str(&self) -> &'static str {
        match self {
            WorkpadState::Claimed => "claimed",
            WorkpadState::Planning => "planning",
            WorkpadState::Executing => "executing",
            WorkpadState::Verifying => "verifying",
            WorkpadState::PrOpened => "pr_opened",
            WorkpadState::Pending => "pending",
            WorkpadState::Blocked => "blocked",
            WorkpadState::Failed => "failed",
        }
    }
}

/// The `blocked` detail block (reason code + offending file/field +
/// the concrete human action).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockedInfo {
    pub reason: String,
    pub offending: String,
    pub human_action: String,
}

/// Everything the Workpad records at the claim/blocked boundary.
///
/// NB: no `#[serde(deny_unknown_fields)]` here — it is incompatible
/// with the `#[serde(flatten)]` on `blocked` and will fail to compile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkpadClaim {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: u64,
    #[serde(serialize_with = "ser_state", deserialize_with = "de_state")]
    pub state: WorkpadState,
    pub workflow_ref: String,
    pub workflow_hash: String,
    pub account: String,
    pub lane: String,
    pub stage: String,
    pub updated_at: String,
    /// AC2 (#51): the last recorded heartbeat, threaded from the
    /// re-read `JobRow.last_heartbeat_at`. `serde(default,
    /// skip_serializing_if)` means NO migration (the value is already
    /// the #47 v3 `jobs.last_heartbeat_at` TEXT column) and
    /// already-persisted Workpad bodies (written before #51) still
    /// parse (the field defaults to `None`). It is `None` at claim time
    /// (no heartbeat yet) and `Some` once a stage/lane persisted one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", flatten)]
    pub blocked: Option<BlockedInfo>,
    /// (#86) Carry-forward evidence for validated non-blocking
    /// follow-up requests. Populated by the Plan Gate's
    /// `run_plan_stage` when the gate proceeds AND the Stage Output
    /// carried at least one well-formed non-blocking follow-up. #87
    /// consumes this from durable Workpad state to drive GitHub
    /// follow-up issue creation + dependency linking. Default empty
    /// + skip-if-empty keeps merged-#71-#77 Workpad bodies byte-stable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub non_blocking_follow_ups: Vec<crate::follow_up_validation::NonBlockingFollowUpEvidence>,
    /// (#87) Richer carry-forward for both blocking and non-blocking
    /// follow-up requests parsed off the Plan stage output. Populated
    /// by `run_plan_stage` in parallel with `non_blocking_follow_ups`
    /// (#86 backward-compat). Read by the follow-up-issue creator
    /// (#87 CLI verb `create-follow-up-issues`) to render and
    /// `gh issue create` the child GitHub issues. Empty + skip-if-empty
    /// keeps merged-#86 Workpad bodies byte-stable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follow_up_evidence: Vec<crate::follow_up_validation::FollowUpEvidence>,
    /// (#87) The master's record of follow-up GitHub issues already
    /// created from this Workpad's `follow_up_evidence`. The orchestrator
    /// uses `source_index` alignment to skip already-created entries
    /// on re-run (source-index idempotency). Empty + skip-if-empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_follow_ups: Vec<crate::follow_up_issue_creation::CreatedFollowUp>,
    /// (#90) The Workpad record of follow-up evidence entries that the
    /// dedup classifier held for operator attention (similar to an
    /// existing `created_follow_ups` entry but with a different body).
    /// Populated by `run_create_follow_up_issues`. Default empty +
    /// skip-if-empty for byte-stable older bodies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_follow_ups: Vec<crate::follow_up_issue_creation::HeldFollowUp>,
    /// (#89) The most-recent Auto-merge Dry-Run audit record (see
    /// `auto_merge_dry_run::DryRunAudit`) — written by the master's
    /// `dry-run-merge` CLI verb (Task 4). Observation-only: the
    /// presence of an `Eligible` audit here NEVER triggers a merge;
    /// Phase 2 remains maintainer-owned. Default `None` +
    /// skip-if-none keeps merged-#71-#77/#88 Workpad bodies
    /// byte-stable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run_audit: Option<crate::auto_merge_dry_run::DryRunAudit>,
}

fn ser_state<S: serde::Serializer>(s: &WorkpadState, ser: S) -> Result<S::Ok, S::Error> {
    ser.serialize_str(s.as_str())
}
fn de_state<'de, D: serde::Deserializer<'de>>(de: D) -> Result<WorkpadState, D::Error> {
    WorkpadState::deserialize(de)
}

/// AC2 (#51), PURE: can the job keep waiting (no human needed *yet*)?
/// Active states + `Pending` can keep waiting; `Blocked`/`Failed` →
/// false (needs a human); `PrOpened` → false (done, nothing to wait
/// for). Closed-enum exhaustive — NO new `WorkpadState`.
pub fn continue_waiting_for(state: WorkpadState) -> bool {
    match state {
        WorkpadState::Claimed
        | WorkpadState::Planning
        | WorkpadState::Executing
        | WorkpadState::Verifying
        | WorkpadState::Pending => true,
        WorkpadState::PrOpened | WorkpadState::Blocked | WorkpadState::Failed => false,
    }
}

/// AC2 (#51), PURE: does this state need human intervention?
/// `Blocked`/`Failed`/`Pending` → true; every active state + `PrOpened`
/// → false. Closed-enum exhaustive — NO new `WorkpadState`.
pub fn human_intervention_for(state: WorkpadState) -> bool {
    match state {
        WorkpadState::Blocked | WorkpadState::Failed | WorkpadState::Pending => true,
        WorkpadState::Claimed
        | WorkpadState::Planning
        | WorkpadState::Executing
        | WorkpadState::Verifying
        | WorkpadState::PrOpened => false,
    }
}

/// Render the canonical Workpad comment body: the exact heading, a one
/// line human summary, the AC2 (#51) Workpad Liveness Exposure status
/// block, then the fenced ```json machine source of truth.
pub fn render_workpad_body(c: &WorkpadClaim) -> String {
    // Compact (single-line) on purpose: a pretty-printed value that
    // itself contains a newline + ```` ``` ```` (e.g. a human_action
    // echoing a fenced snippet) would let `extract_json_block` stop at
    // a false terminator. With one line, the only `\n``` ` is the true
    // closing fence. This is the machine source of truth all later
    // Phase 2a slices (#42 reconcile, #51 dup-dispatch) parse.
    let json = serde_json::to_string(c).expect("WorkpadClaim is always serializable");
    let summary = match &c.blocked {
        Some(b) => format!(
            "**State:** `{}` — reason `{}` ({}). Action: {}",
            c.state.as_str(),
            b.reason,
            b.offending,
            b.human_action
        ),
        None => format!(
            "**State:** `{}` — job `{}` (attempt `{}`), stage `{}`, workflow `{}`.",
            c.state.as_str(),
            c.job_id,
            c.attempt_id,
            c.stage,
            c.workflow_ref
        ),
    };
    // Fence-safe: the summary likewise embeds BlockedInfo.reason/
    // offending/human_action as plain (NOT JSON-encoded) text BEFORE
    // the ```json fence and renders EARLIER than the AC2 block, so a
    // `\n` + ```` ```json ```` here would let `extract_json_block`
    // latch a false fence first. Same newline->space flattening as the
    // AC2 running value; behavior-preserving for every current static
    // human_action (none contain newlines).
    let summary = summary.replace('\n', " ");
    // (#86) When non-blocking follow-ups are recorded, append a single
    // human-readable clause to the (already flattened) summary. The
    // clause is purely cosmetic — the canonical JSON block (below,
    // serialized via `serde_json::to_string(c)`) carries the structured
    // evidence that #87 consumes. The clause contains no `\n` (a hyphen
    // + space + count + " non-blocking follow-up(s) recorded"), so the
    // existing D4 fence-safety guarantee is preserved.
    //
    // (gemini G3) The clause renders whenever the field is non-empty,
    // not just on `Planning`. Paired with the gemini-G1 carry-forward
    // preservation across stage transitions, this keeps the human
    // summary in sync with the durable carry-forward through the
    // Executing/Verifying/Pending/Blocked/PrOpened/Failed states — the
    // operator-visible count never disappears mid-lifecycle.
    let summary = if c.non_blocking_follow_ups.is_empty() {
        summary
    } else {
        let n = c.non_blocking_follow_ups.len();
        format!(
            "{summary} — {n} non-blocking follow-up{} recorded",
            if n == 1 { "" } else { "s" }
        )
    };
    // AC2 (#51) Workpad Liveness Exposure: a deterministic, e2e- and
    // unit-greppable status block exposing the five AC2 items WHEN THE
    // WORKPAD IS OBSERVED. Phase-2a stages run synchronously (no
    // mid-stage live heartbeating — that is the Phase-2c long-running
    // container model, EXCLUDED); this block exposes status between/
    // after stage writes and for over-budget/pending/blocked states.
    // The three derived items are render-time TEXT (NOT new typed JSON
    // fields — the parsed WorkpadClaim contract stays minimal).
    let last_heartbeat = c.last_heartbeat_at.as_deref().unwrap_or("n/a");
    let running = match &c.blocked {
        // pending/blocked carry the wait condition / human action in
        // the existing BlockedInfo (no new field).
        Some(b) => format!("{} — {}", b.reason, b.human_action),
        None => format!("stage {} running", c.stage),
    };
    // Fence-safe + D4 single-line: the running value is embedded as
    // plain (NOT JSON-encoded) text BEFORE the ```json fence. A `\n` +
    // ```` ```json ```` inside reason/human_action would let
    // `extract_json_block` latch a FALSE fence and corrupt the
    // machine-parsed Workpad contract (#42 reconcile / slice51 e2e).
    // Collapsing every newline to a space keeps this AC2 label
    // deterministic and single-line-greppable (D4) and is
    // behavior-preserving for all current static human_action values
    // (none contain newlines).
    let running = running.replace('\n', " ");
    let liveness = format!(
        "**Workpad Liveness (AC2):**\n\
         - current stage: `{}`\n\
         - last heartbeat: `{}`\n\
         - running command / wait condition: {}\n\
         - continue waiting: `{}`\n\
         - human intervention needed: `{}`",
        c.stage,
        last_heartbeat,
        running,
        continue_waiting_for(c.state),
        human_intervention_for(c.state),
    );
    let mut body =
        format!("{WORKPAD_HEADING}\n\n{summary}\n\n{liveness}\n\n```json\n{json}\n```\n");
    // (#87 D13) Created follow-up issue list, rendered BELOW the
    // canonical JSON block. Purely cosmetic; the JSON block IS the
    // machine source of truth. Section omitted when no issues created.
    // Fence-safe (D4 of #51): `extract_json_block` latches the FIRST
    // `\n```` after `\`\`\`json\n`, which is the closing fence above —
    // this section appends AFTER that closing fence, so it cannot
    // interfere. Title lookup is by `source_index` into
    // `follow_up_evidence`; on missing/desync the literal
    // `(title unavailable)` is rendered so the section is never
    // mis-formatted.
    if !c.created_follow_ups.is_empty() {
        body.push_str("\n## Created Follow-Ups\n");
        for created in &c.created_follow_ups {
            let title = c
                .follow_up_evidence
                .get(created.source_index)
                .map(|e| e.title.as_str())
                .unwrap_or("(title unavailable)");
            let kind = match created.kind {
                crate::stage::FollowUpKind::Blocking => "blocking",
                crate::stage::FollowUpKind::NonBlocking => "non_blocking",
            };
            body.push_str(&format!(
                "- [{kind}] #{} — {title} ({})\n",
                created.issue_number, created.issue_url
            ));
        }
    }
    // (#90) Held follow-up entries, rendered BELOW the (#87) Created
    // section (or below the canonical JSON block when none were
    // created). Purely cosmetic — the JSON block's `held_follow_ups`
    // Vec IS the machine source of truth. Section omitted when no
    // entries were held. The `similar to #NNN` reference makes the
    // operator-attention semantic explicit: "compare this held entry
    // against that already-created issue and decide." Falls back to
    // `(unknown)` if the similar index is out of range, so the section
    // is never mis-formatted.
    if !c.held_follow_ups.is_empty() {
        body.push_str("\n## Held Follow-Ups\n");
        for h in &c.held_follow_ups {
            let similar = c
                .created_follow_ups
                .get(h.similar_to_created_index)
                .map(|cr| format!("#{}", cr.issue_number))
                .unwrap_or_else(|| "(unknown)".to_string());
            body.push_str(&format!(
                "- (similar to {similar}) — {} (content_key: {})\n",
                h.title_normalized, h.content_key
            ));
        }
    }
    // (#89) The most-recent Auto-merge Dry-Run audit, rendered BELOW
    // the #87/#90 follow-up sections (and BELOW the canonical JSON
    // block — the audit is also carried INSIDE the JSON block as the
    // machine source of truth via `WorkpadClaim.dry_run_audit`). The
    // human bullets + single-line fenced ```json block are reused
    // from the pure renderers `render_dry_run_lines` /
    // `render_dry_run_json` so the rendered shape is one source of
    // truth across the CLI stdout AND the Workpad body. Section
    // omitted when `dry_run_audit` is `None` — byte-stable with
    // merged-#71-#77/#86/#87/#90 Workpad bodies.
    if let Some(audit) = &c.dry_run_audit {
        body.push_str("\n## Dry-Run Merge Audit\n");
        for line in crate::auto_merge_dry_run::render_dry_run_lines(audit) {
            body.push_str(&line);
            body.push('\n');
        }
        body.push_str(&crate::auto_merge_dry_run::render_dry_run_json(audit));
        body.push('\n');
    }
    body
}

/// Extract the contents of the first fenced ```json block (test/parsing
/// helper; also used by reconciliation in later slices).
pub fn extract_json_block(body: &str) -> Option<String> {
    let start = body.find("```json\n")? + "```json\n".len();
    let end = body[start..].find("\n```")?;
    Some(body[start..start + end].to_string())
}

/// Issue #76 ergonomic re-exports: the pending-attach Workpad render
/// entrypoints live in the `pending_attach` module (pure core +
/// orchestrator); they are re-exported here so Workpad call sites have
/// one import path. This is the ONLY #76 change to `workpad.rs` and is
/// purely additive (no existing item is modified).
pub use crate::pending_attach::{
    extract_pending_attach_json, render_pending_attach_section, render_workpad_with_pending_attach,
};

/// One issue comment as seen by the store.
#[derive(Debug, Clone)]
pub struct WorkpadComment {
    /// The GitHub REST comment id (numeric, as a string).
    pub id: String,
    pub body: String,
}

/// The Overmind Workpad seam. Production shells to `gh api`; tests use
/// `FakeWorkpadStore`. Implementations must guarantee "exactly one"
/// Workpad per issue: `find` returns the single comment whose body
/// starts with `WORKPAD_HEADING`, and `create` is only called when
/// `find` returned `None`.
#[async_trait::async_trait]
pub trait WorkpadStore: Send + Sync {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>>;
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment>;
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()>;
}

/// Production store: shells to `gh api` against the GitHub REST API.
/// `repo` is `owner/name`, resolved once from the target repo's origin
/// remote. Each call runs `gh` in `tokio::task::spawn_blocking`
/// (mirrors the `state.rs` blocking-in-async pattern).
pub struct GhWorkpadStore {
    repo: String,
}

impl GhWorkpadStore {
    /// Resolve `owner/name` from the prepared repo's git remote via
    /// `gh repo view`. This is the only place repo identity is derived.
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

    pub fn for_repo(repo: impl Into<String>) -> Self {
        Self { repo: repo.into() }
    }

    /// The already-resolved `owner/name`. Lets the caller reuse the
    /// slug instead of re-running `gh repo view` a second time.
    pub fn slug(&self) -> &str {
        &self.repo
    }

    fn gh_json(args: &[String]) -> Result<Vec<u8>> {
        let out = std::process::Command::new("gh")
            .args(args)
            .output()
            .with_context(|| format!("running `gh {}`", args.join(" ")))?;
        if !out.status.success() {
            anyhow::bail!(
                "`gh {}` failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out.stdout)
    }

    fn write_body_tmp(body: &str) -> Result<tempfile::NamedTempFile> {
        use std::io::Write as _;
        let mut f = tempfile::NamedTempFile::new().context("workpad body tempfile")?;
        f.write_all(body.as_bytes()).context("write workpad body")?;
        f.flush().context("flush workpad body")?;
        Ok(f)
    }
}

#[async_trait::async_trait]
impl WorkpadStore for GhWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        let repo = self.repo.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<WorkpadComment>> {
            // `--paginate` walks every comment page; `--jq` keeps only
            // the Workpad and emits `{id,body}` lines.
            let endpoint = format!("repos/{repo}/issues/{issue}/comments");
            let args = vec![
                "api".to_string(),
                "--paginate".to_string(),
                endpoint,
                "--jq".to_string(),
                r###".[] | select(.body|startswith("## Overmind Workpad")) | {id:.id, body:.body}"###
                    .to_string(),
            ];
            let stdout = GhWorkpadStore::gh_json(&args)?;
            let text = String::from_utf8_lossy(&stdout);
            let mut found: Vec<WorkpadComment> = Vec::new();
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                let v: serde_json::Value =
                    serde_json::from_str(line).context("parsing gh comment json")?;
                let id = v["id"].to_string().trim_matches('"').to_string();
                let body = v["body"].as_str().unwrap_or_default().to_string();
                found.push(WorkpadComment { id, body });
            }
            match found.len() {
                0 => Ok(None),
                1 => Ok(Some(found.pop().expect("len==1"))),
                // "Exactly one Workpad" is an invariant, not an
                // assumption. Duplicates (a crash mid-create, a manual
                // paste, a race) must be loud — infra Err → exit 1 with
                // the ids so a human can clean up. Never silently pick.
                n => anyhow::bail!(
                    "Overmind Workpad invariant violated: {n} `## Overmind Workpad` comments on issue {issue} (ids {:?}); manual cleanup required",
                    found.iter().map(|c| c.id.clone()).collect::<Vec<_>>()
                ),
            }
        })
        .await
        .context("spawn_blocking gh find")?
    }

    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let repo = self.repo.clone();
        let body = body.to_string();
        tokio::task::spawn_blocking(move || -> Result<WorkpadComment> {
            let tmp = GhWorkpadStore::write_body_tmp(&body)?;
            let endpoint = format!("repos/{repo}/issues/{issue}/comments");
            let args = vec![
                "api".to_string(),
                "--method".to_string(),
                "POST".to_string(),
                endpoint,
                "-F".to_string(),
                format!("body=@{}", tmp.path().display()),
                "--jq".to_string(),
                ".id".to_string(),
            ];
            let stdout = GhWorkpadStore::gh_json(&args)?;
            let id = String::from_utf8_lossy(&stdout).trim().to_string();
            anyhow::ensure!(!id.is_empty(), "gh create returned no comment id");
            Ok(WorkpadComment { id, body })
        })
        .await
        .context("spawn_blocking gh create")?
    }

    async fn update(&self, _issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let repo = self.repo.clone();
        let comment_id = comment_id.to_string();
        let body = body.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let tmp = GhWorkpadStore::write_body_tmp(&body)?;
            let endpoint = format!("repos/{repo}/issues/comments/{comment_id}");
            let args = vec![
                "api".to_string(),
                "--method".to_string(),
                "PATCH".to_string(),
                endpoint,
                "-F".to_string(),
                format!("body=@{}", tmp.path().display()),
                "--jq".to_string(),
                ".id".to_string(),
            ];
            GhWorkpadStore::gh_json(&args)?;
            Ok(())
        })
        .await
        .context("spawn_blocking gh update")?
    }
}

/// In-memory `WorkpadStore` for tests: one optional Workpad per issue.
#[cfg(test)]
#[derive(Default)]
pub struct FakeWorkpadStore {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next_id: std::sync::atomic::AtomicU64,
}

#[cfg(test)]
impl FakeWorkpadStore {
    pub fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
    pub fn comment_count(&self, issue: u64) -> usize {
        usize::from(self.inner.lock().unwrap().contains_key(&issue))
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl WorkpadStore for FakeWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .context("fake: update of unknown Workpad")?;
        c.body = body.to_string();
        Ok(())
    }
}

#[cfg(test)]
mod workpad_tests {
    use super::*;

    fn claim() -> WorkpadClaim {
        WorkpadClaim {
            job_id: "job-abc".into(),
            attempt_id: "att-1".into(),
            issue_number: 45,
            state: WorkpadState::Claimed,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            updated_at: "2026-05-16T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![],
            created_follow_ups: vec![],
            held_follow_ups: vec![],
            dry_run_audit: None,
        }
    }

    #[test]
    fn state_round_trips_as_snake_case() {
        assert_eq!(WorkpadState::PrOpened.as_str(), "pr_opened");
        assert_eq!(WorkpadState::Blocked.as_str(), "blocked");
        let all = [
            WorkpadState::Claimed,
            WorkpadState::Planning,
            WorkpadState::Executing,
            WorkpadState::Verifying,
            WorkpadState::PrOpened,
            WorkpadState::Pending,
            WorkpadState::Blocked,
            WorkpadState::Failed,
        ];
        assert_eq!(all.len(), 8);
    }

    #[test]
    fn body_starts_with_exact_heading_and_has_canonical_json() {
        let body = render_workpad_body(&claim());
        assert!(body.starts_with(WORKPAD_HEADING));
        assert_eq!(WORKPAD_HEADING, "## Overmind Workpad");
        // The fenced ```json block parses and is the machine truth.
        let json = extract_json_block(&body).expect("json block present");
        let v: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(v["state"], "claimed");
        assert_eq!(v["job_id"], "job-abc");
        assert_eq!(v["attempt_id"], "att-1");
        assert_eq!(v["issue_number"], 45);
        assert_eq!(v["workflow_hash"], "deadbeef");
        assert_eq!(v["account"], "acct-1");
        assert_eq!(v["lane"], "lane-0");
        assert_eq!(v["stage"], "plan");
        assert!(v.get("reason").is_none(), "no reason when not blocked");
    }

    #[test]
    fn blocked_body_carries_reason_offending_and_human_action() {
        let mut c = claim();
        c.state = WorkpadState::Blocked;
        c.stage = "-".into();
        c.blocked = Some(BlockedInfo {
            reason: "invalid_workflow".into(),
            offending: "OVERMIND_WORKFLOW.md".into(),
            human_action: "Add a valid OVERMIND_WORKFLOW.md.".into(),
        });
        let body = render_workpad_body(&c);
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&body).unwrap()).unwrap();
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "invalid_workflow");
        assert_eq!(v["offending"], "OVERMIND_WORKFLOW.md");
        assert!(v["human_action"].as_str().unwrap().contains("Add a valid"));
        assert!(body.contains("invalid_workflow"));
    }

    #[test]
    fn json_block_survives_a_fenced_snippet_in_a_string_value() {
        // Regression (review M2): a string value containing a newline
        // + ``` must not let extract_json_block stop early. Compact
        // single-line JSON guarantees the only `\n```` is the closing
        // fence.
        let mut c = claim();
        c.state = WorkpadState::Blocked;
        c.blocked = Some(BlockedInfo {
            reason: "invalid_workflow".into(),
            offending: "OVERMIND_WORKFLOW.md (frontmatter)".into(),
            human_action: "Fix it, e.g.:\n```yaml\nversion: 1\n```\nthen retry.".into(),
        });
        let body = render_workpad_body(&c);
        let json = extract_json_block(&body).expect("json block present");
        let v: serde_json::Value =
            serde_json::from_str(&json).expect("still valid json despite the fence");
        assert_eq!(v["reason"], "invalid_workflow");
        assert!(v["human_action"].as_str().unwrap().contains("```yaml"));
    }

    #[tokio::test]
    async fn fake_store_is_find_or_create_idempotent() {
        let store = FakeWorkpadStore::new();
        assert!(store.find(45).await.unwrap().is_none());
        let c = store
            .create(45, "## Overmind Workpad\nfirst")
            .await
            .unwrap();
        let found = store.find(45).await.unwrap().expect("now present");
        assert_eq!(found.id, c.id);
        store
            .update(45, &c.id, "## Overmind Workpad\nsecond")
            .await
            .unwrap();
        let after = store.find(45).await.unwrap().unwrap();
        assert_eq!(after.body, "## Overmind Workpad\nsecond");
        // Still exactly one Workpad for the issue.
        assert_eq!(store.comment_count(45), 1);
    }

    #[test]
    fn continue_waiting_for_is_exhaustive_over_the_closed_8() {
        // Active + Pending can keep waiting; Blocked/Failed/PrOpened
        // cannot. Closed 8-variant set — NO new WorkpadState.
        assert!(continue_waiting_for(WorkpadState::Claimed));
        assert!(continue_waiting_for(WorkpadState::Planning));
        assert!(continue_waiting_for(WorkpadState::Executing));
        assert!(continue_waiting_for(WorkpadState::Verifying));
        assert!(continue_waiting_for(WorkpadState::Pending));
        assert!(!continue_waiting_for(WorkpadState::Blocked));
        assert!(!continue_waiting_for(WorkpadState::Failed));
        assert!(!continue_waiting_for(WorkpadState::PrOpened));
    }

    #[test]
    fn human_intervention_for_is_exhaustive_over_the_closed_8() {
        assert!(human_intervention_for(WorkpadState::Blocked));
        assert!(human_intervention_for(WorkpadState::Failed));
        // Pending = waiting for a human decision: can keep waiting AND human input required.
        assert!(human_intervention_for(WorkpadState::Pending));
        assert!(!human_intervention_for(WorkpadState::Claimed));
        assert!(!human_intervention_for(WorkpadState::Planning));
        assert!(!human_intervention_for(WorkpadState::Executing));
        assert!(!human_intervention_for(WorkpadState::Verifying));
        assert!(!human_intervention_for(WorkpadState::PrOpened));
    }

    #[test]
    fn ac2_block_surfaces_all_five_items_on_a_progressing_path() {
        let mut c = claim();
        c.state = WorkpadState::Executing;
        c.stage = "execute".into();
        c.last_heartbeat_at = Some("2026-05-18T00:05:00.000Z".into());
        let body = render_workpad_body(&c);
        // The five AC2 items, deterministic + greppable.
        assert!(body.contains("**Workpad Liveness (AC2):**"));
        assert!(body.contains("- current stage: `execute`"));
        assert!(body.contains("- last heartbeat: `2026-05-18T00:05:00.000Z`"));
        assert!(body.contains("- running command / wait condition: stage execute running"));
        assert!(body.contains("- continue waiting: `true`"));
        assert!(body.contains("- human intervention needed: `false`"));
        // The JSON machine block still parses + carries the new field.
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&body).unwrap()).unwrap();
        assert_eq!(v["last_heartbeat_at"], "2026-05-18T00:05:00.000Z");
    }

    #[test]
    fn ac2_block_shows_na_when_no_heartbeat_and_blocked_wait_condition() {
        let mut c = claim();
        c.state = WorkpadState::Blocked;
        c.stage = "-".into();
        c.last_heartbeat_at = None;
        c.blocked = Some(BlockedInfo {
            reason: "blocking_dependency_unresolved".into(),
            offending: "verify.json".into(),
            human_action: "Resolve the dependency, then re-run.".into(),
        });
        let body = render_workpad_body(&c);
        assert!(body.contains("- last heartbeat: `n/a`"));
        assert!(body.contains(
            "- running command / wait condition: blocking_dependency_unresolved — Resolve the dependency, then re-run."
        ));
        assert!(body.contains("- continue waiting: `false`"));
        assert!(body.contains("- human intervention needed: `true`"));
    }

    #[test]
    fn last_heartbeat_at_serde_defaults_when_absent_in_an_old_body() {
        // A pre-#51 Workpad JSON (no last_heartbeat_at key) still parses
        // — serde(default) → None — so reconciliation/parsers do not
        // break on already-persisted bodies (NO migration).
        let old = r#"{"job_id":"j","attempt_id":"j-1","issue_number":45,
            "state":"claimed","workflow_ref":"w@h","workflow_hash":"h",
            "account":"a","lane":"0","stage":"plan",
            "updated_at":"2026-05-16T00:00:00Z"}"#;
        let parsed: WorkpadClaim = serde_json::from_str(old).expect("old body still parses");
        assert_eq!(parsed.last_heartbeat_at, None);
        assert!(parsed.blocked.is_none());
    }

    #[test]
    fn last_heartbeat_at_is_skipped_when_none_and_present_when_some() {
        // skip_serializing_if = Option::is_none: absent in JSON when
        // None, present when Some (round-trips).
        let mut c = claim();
        let body_none = render_workpad_body(&c);
        let j_none = extract_json_block(&body_none).unwrap();
        assert!(
            !j_none.contains("last_heartbeat_at"),
            "None must be skipped in the serialized JSON"
        );
        c.last_heartbeat_at = Some("2026-05-18T01:02:03.000Z".into());
        let body_some = render_workpad_body(&c);
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&body_some).unwrap()).unwrap();
        assert_eq!(v["last_heartbeat_at"], "2026-05-18T01:02:03.000Z");
    }

    #[test]
    fn ac2_running_line_is_fence_safe_when_human_action_contains_a_json_fence() {
        // Regression ([MAJ] Task-4 review): the AC2 running-command /
        // wait-condition value embeds BlockedInfo.reason/human_action as
        // plain (NOT JSON-encoded) text BEFORE the ```json fence. A `\n`
        // + ```` ```json ```` in human_action would let
        // extract_json_block latch that FALSE fence and return the
        // INJECTED object instead of the real WorkpadClaim — corrupting
        // the machine-parsed Workpad contract (#42 reconcile / slice51
        // e2e). The fix collapses newlines to spaces so the only
        // `\n```json` is the true fence. Mirrors
        // json_block_survives_a_fenced_snippet_in_a_string_value.
        let mut c = claim();
        c.state = WorkpadState::Blocked;
        c.stage = "-".into();
        c.blocked = Some(BlockedInfo {
            reason: "invalid_workflow".into(),
            offending: "OVERMIND_WORKFLOW.md".into(),
            human_action: "Fix it:\n```json\n{\"injected\":true}\n```\nthen retry.".into(),
        });
        let body = render_workpad_body(&c);
        // (a) extract_json_block returns the REAL WorkpadClaim JSON, not
        // the injected fenced object.
        let json = extract_json_block(&body).expect("json block present");
        let v: serde_json::Value =
            serde_json::from_str(&json).expect("still valid json despite the fence");
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "invalid_workflow");
        assert!(
            v.get("injected").is_none(),
            "the injected fenced object must NOT be what extract_json_block returns"
        );
        // (b) the AC2 running line is genuinely single-line: the
        // `\n```json\n` in human_action got flattened to spaces, so no
        // false ```json OPENER (the exact `\`\`\`json\n` literal
        // extract_json_block searches for) appears before the real
        // fence. A bare, newline-less "```json " substring is harmless
        // (and is exactly the expected flattened content), so we assert
        // against the opener extract_json_block actually matches, not
        // the bare substring.
        let real_fence = body.find("```json\n").expect("real json fence present");
        assert!(
            !body[..real_fence].contains("```json\n"),
            "no false ```json\\n opener may precede the real machine block"
        );
        // The five AC2 labels are each still on their own single line.
        for label in [
            "- current stage: `",
            "- last heartbeat: `",
            "- running command / wait condition: ",
            "- continue waiting: `",
            "- human intervention needed: `",
        ] {
            let at = body
                .find(label)
                .unwrap_or_else(|| panic!("label {label:?} present"));
            let line_end = body[at..].find('\n').map(|n| at + n).unwrap_or(body.len());
            // The line for each AC2 label contains no embedded newline
            // (single-line-greppable per D4).
            assert!(
                !body[at..line_end].contains('\n'),
                "AC2 label {label:?} must stay on a single line"
            );
        }
        // The running value specifically flattened the fence to spaces.
        assert!(
            body.contains(
                "- running command / wait condition: invalid_workflow — Fix it: ```json {\"injected\":true} ``` then retry."
            ),
            "running value must be the newline-flattened single line"
        );
    }

    #[test]
    fn workpad_claim_round_trips_with_non_blocking_follow_ups_field() {
        // The new #86 field is optional + skipped when empty for
        // backward compatibility with merged-#71-#77 Workpad bodies
        // (which never carry the field).
        let mut c = claim();
        c.non_blocking_follow_ups =
            vec![crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "Migrate auth".into(),
                labels: vec!["tech-debt".into()],
                depends_on: vec!["#42".into()],
            }];
        let s = serde_json::to_string(&c).unwrap();
        // The new key is present when populated.
        assert!(
            s.contains("non_blocking_follow_ups"),
            "populated field is serialized: {s}"
        );
        // Round-trip preserves the structured shape.
        let back: WorkpadClaim = serde_json::from_str(&s).unwrap();
        assert_eq!(back.non_blocking_follow_ups.len(), 1);
        assert_eq!(back.non_blocking_follow_ups[0].title, "Migrate auth");
        assert_eq!(back.non_blocking_follow_ups[0].depends_on, vec!["#42"]);
    }

    #[test]
    fn workpad_claim_with_empty_non_blocking_follow_ups_is_omitted() {
        // skip_serializing_if = "Vec::is_empty" keeps existing Workpad
        // bodies byte-stable (no new key when the field is empty).
        let c = claim();
        assert!(c.non_blocking_follow_ups.is_empty(), "default is empty Vec");
        let s = serde_json::to_string(&c).unwrap();
        assert!(
            !s.contains("non_blocking_follow_ups"),
            "empty field is omitted: {s}"
        );
    }

    #[test]
    fn workpad_body_summary_appends_count_clause_when_planning_and_evidence_present() {
        let mut c = claim();
        c.state = WorkpadState::Planning;
        c.non_blocking_follow_ups = vec![
            crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "x".into(),
                labels: vec![],
                depends_on: vec![],
            },
            crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "y".into(),
                labels: vec![],
                depends_on: vec![],
            },
        ];
        let body = render_workpad_body(&c);
        // The summary line carries the new clause.
        assert!(
            body.contains("2 non-blocking follow-ups recorded"),
            "summary carries the clause: {body}"
        );
        // The canonical JSON block still parses cleanly and has the
        // structured field.
        let json = extract_json_block(&body).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["non_blocking_follow_ups"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn workpad_body_summary_singular_clause_when_exactly_one_follow_up() {
        // Pluralization branch coverage: n=1 emits `follow-up` (no `s`).
        let mut c = claim();
        c.state = WorkpadState::Planning;
        c.non_blocking_follow_ups =
            vec![crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "only".into(),
                labels: vec![],
                depends_on: vec![],
            }];
        let body = render_workpad_body(&c);
        assert!(
            body.contains("1 non-blocking follow-up recorded"),
            "singular form (no trailing 's') for n=1: {body}"
        );
        assert!(
            !body.contains("1 non-blocking follow-ups recorded"),
            "plural form must not appear for n=1: {body}"
        );
    }

    #[test]
    fn gemini_g3_workpad_body_summary_renders_count_clause_for_non_planning_active_states() {
        // (gemini G3) The carry-forward count clause must remain
        // visible across every state that legitimately carries
        // non-blocking follow-ups — not just `Planning`. Paired with
        // the gemini-G1 preservation across stage transitions, this
        // keeps the operator-visible count in sync with the durable
        // carry-forward through Executing, Verifying, PrOpened,
        // Pending, Blocked, Failed.
        let mut c = claim();
        c.non_blocking_follow_ups = vec![
            crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "x".into(),
                labels: vec![],
                depends_on: vec![],
            },
            crate::follow_up_validation::NonBlockingFollowUpEvidence {
                title: "y".into(),
                labels: vec![],
                depends_on: vec![],
            },
        ];
        // Spot-check each state that the carry-forward can be observed
        // in. The clause renders regardless of state when the Vec is
        // populated; the JSON block also carries the structured field.
        for state in [
            WorkpadState::Executing,
            WorkpadState::Verifying,
            WorkpadState::PrOpened,
            WorkpadState::Pending,
            WorkpadState::Blocked,
            WorkpadState::Failed,
        ] {
            c.state = state;
            let body = render_workpad_body(&c);
            assert!(
                body.contains("2 non-blocking follow-ups recorded"),
                "state {state:?}: clause present even when not Planning: {body}"
            );
        }
    }

    #[test]
    fn workpad_body_summary_unchanged_when_evidence_empty() {
        // Backward compatibility: when the field is empty, the existing
        // summary format is byte-identical to merged-#71-#77 behavior.
        let mut c = claim();
        c.state = WorkpadState::Planning;
        assert!(c.non_blocking_follow_ups.is_empty());
        let body = render_workpad_body(&c);
        assert!(
            !body.contains("non-blocking follow-ups recorded"),
            "no clause when empty: {body}"
        );
    }

    #[test]
    fn workpad_claim_with_empty_non_blocking_follow_ups_does_not_emit_key(/*D-IMP11*/) {
        // D-IMP11 byte-stability pin: the canonical Workpad JSON block
        // serialized from a `claim()` (default `non_blocking_follow_ups
        // = vec![]`) MUST NOT carry the new key. This catches accidental
        // removal of `skip_serializing_if = "Vec::is_empty"` in a future
        // refactor — which would silently break every merged Phase-2c
        // smoke test asserting byte-stable Workpad bodies (slice76,
        // recovery_smoke, …).
        let c = claim();
        assert!(c.non_blocking_follow_ups.is_empty());
        let s = serde_json::to_string(&c).expect("WorkpadClaim serializes");
        assert!(
            !s.contains("non_blocking_follow_ups"),
            "empty Vec must be skipped on serialize (byte-stable): {s}"
        );
        // And the canonical JSON block parses round-trip without the key.
        let back: WorkpadClaim = serde_json::from_str(&s).unwrap();
        assert!(back.non_blocking_follow_ups.is_empty());
    }

    #[test]
    fn workpad_claim_round_trips_with_follow_up_evidence_and_created_follow_ups_fields() {
        let mut c = claim();
        c.follow_up_evidence = vec![crate::follow_up_validation::FollowUpEvidence {
            kind: crate::stage::FollowUpKind::Blocking,
            title: "ship #99".into(),
            body: "Body.\nDepends-on: #99".into(),
            labels: vec!["dep".into()],
            depends_on: vec!["#99".into()],
            blocks_current_job: true,
        }];
        c.created_follow_ups = vec![crate::follow_up_issue_creation::CreatedFollowUp {
            source_index: 0,
            issue_number: 100,
            issue_url: "https://github.com/owner/repo/issues/100".into(),
            kind: crate::stage::FollowUpKind::Blocking,
            created_at: "2026-05-25T00:00:00Z".into(),
            content_key: String::new(),
            title_normalized: String::new(),
        }];
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains("follow_up_evidence"));
        assert!(s.contains("created_follow_ups"));
        let back: WorkpadClaim = serde_json::from_str(&s).unwrap();
        assert_eq!(back.follow_up_evidence.len(), 1);
        assert_eq!(back.follow_up_evidence[0].title, "ship #99");
        assert_eq!(back.created_follow_ups.len(), 1);
        assert_eq!(back.created_follow_ups[0].issue_number, 100);
    }

    #[test]
    fn workpad_claim_empty_follow_up_evidence_and_created_follow_ups_are_omitted_on_serialize() {
        // skip_serializing_if = "Vec::is_empty" — byte-stable with
        // merged #86 Workpad bodies (which carry neither field).
        let c = claim();
        assert!(c.follow_up_evidence.is_empty());
        assert!(c.created_follow_ups.is_empty());
        let s = serde_json::to_string(&c).unwrap();
        assert!(!s.contains("follow_up_evidence"));
        assert!(!s.contains("created_follow_ups"));
    }

    #[test]
    fn workpad_body_renders_created_follow_ups_section_when_populated() {
        let mut c = claim();
        c.created_follow_ups = vec![
            crate::follow_up_issue_creation::CreatedFollowUp {
                source_index: 0,
                issue_number: 100,
                issue_url: "https://github.com/Ciscodefran/overmind/issues/100".into(),
                kind: crate::stage::FollowUpKind::Blocking,
                created_at: "2026-05-25T00:00:00Z".into(),
                content_key: String::new(),
                title_normalized: String::new(),
            },
            crate::follow_up_issue_creation::CreatedFollowUp {
                source_index: 1,
                issue_number: 101,
                issue_url: "https://github.com/Ciscodefran/overmind/issues/101".into(),
                kind: crate::stage::FollowUpKind::NonBlocking,
                created_at: "2026-05-25T00:00:01Z".into(),
                content_key: String::new(),
                title_normalized: String::new(),
            },
        ];
        // Populate follow_up_evidence with matching entries so the
        // titles are renderable.
        c.follow_up_evidence = vec![
            crate::follow_up_validation::FollowUpEvidence {
                kind: crate::stage::FollowUpKind::Blocking,
                title: "ship #99 first".into(),
                body: "body".into(),
                labels: vec![],
                depends_on: vec![],
                blocks_current_job: true,
            },
            crate::follow_up_validation::FollowUpEvidence {
                kind: crate::stage::FollowUpKind::NonBlocking,
                title: "clean up later".into(),
                body: "body".into(),
                labels: vec![],
                depends_on: vec![],
                blocks_current_job: false,
            },
        ];
        let body = render_workpad_body(&c);
        assert!(body.contains("## Created Follow-Ups"));
        assert!(body.contains("- [blocking] #100 — ship #99 first"));
        assert!(body.contains("- [non_blocking] #101 — clean up later"));
        assert!(body.contains("https://github.com/Ciscodefran/overmind/issues/100"));
    }

    #[test]
    fn workpad_body_omits_created_follow_ups_section_when_empty() {
        let c = claim();
        let body = render_workpad_body(&c);
        assert!(!body.contains("## Created Follow-Ups"));
    }

    #[test]
    fn workpad_claim_round_trips_with_held_follow_ups() {
        let mut c = claim();
        c.held_follow_ups = vec![crate::follow_up_issue_creation::HeldFollowUp {
            source_index: 2,
            similar_to_created_index: 0,
            content_key: "abc123def4567890".into(),
            title_normalized: "clean up later".into(),
            held_at: "2026-05-25T00:00:00.000Z".into(),
        }];
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains("held_follow_ups"));
        let back: WorkpadClaim = serde_json::from_str(&s).unwrap();
        assert_eq!(back.held_follow_ups.len(), 1);
        assert_eq!(back.held_follow_ups[0].source_index, 2);
    }

    #[test]
    fn workpad_claim_empty_held_follow_ups_omits_key_on_serialize() {
        let c = claim();
        assert!(c.held_follow_ups.is_empty());
        let s = serde_json::to_string(&c).unwrap();
        assert!(!s.contains("held_follow_ups"));
    }

    #[test]
    fn workpad_body_renders_held_follow_ups_section_when_populated() {
        // (#90) The `## Held Follow-Ups` section appears below the
        // (#87) `## Created Follow-Ups` section when the dedup
        // classifier held one or more evidence entries for operator
        // attention. Each line names the similar `#NNN` issue plus the
        // held entry's normalized title and content_key, so the
        // operator can compare and decide.
        let mut c = claim();
        c.created_follow_ups = vec![crate::follow_up_issue_creation::CreatedFollowUp {
            source_index: 0,
            issue_number: 200,
            issue_url: "https://github.com/Ciscodefran/overmind/issues/200".into(),
            kind: crate::stage::FollowUpKind::NonBlocking,
            created_at: "2026-05-25T00:00:00Z".into(),
            content_key: "0123456789abcdef".into(),
            title_normalized: "clean up later".into(),
        }];
        c.follow_up_evidence = vec![crate::follow_up_validation::FollowUpEvidence {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "Clean up later".into(),
            body: "body".into(),
            labels: vec![],
            depends_on: vec![],
            blocks_current_job: false,
        }];
        c.held_follow_ups = vec![crate::follow_up_issue_creation::HeldFollowUp {
            source_index: 1,
            similar_to_created_index: 0,
            content_key: "fedcba9876543210".into(),
            title_normalized: "clean up later".into(),
            held_at: "2026-05-25T00:00:01.000Z".into(),
        }];
        let body = render_workpad_body(&c);
        assert!(
            body.contains("## Held Follow-Ups"),
            "section heading present: {body}"
        );
        assert!(
            body.contains("- (similar to #200) — clean up later (content_key: fedcba9876543210)"),
            "held entry line present with similar #, normalized title and content_key: {body}"
        );
        // The (#87) Created section still renders too.
        assert!(body.contains("## Created Follow-Ups"));
    }

    #[test]
    fn workpad_body_omits_held_follow_ups_section_when_empty() {
        // (#90) No `## Held Follow-Ups` header when the Vec is empty
        // — byte-stable with merged-#87 Workpad bodies.
        let c = claim();
        assert!(c.held_follow_ups.is_empty());
        let body = render_workpad_body(&c);
        assert!(
            !body.contains("## Held Follow-Ups"),
            "no held section when empty: {body}"
        );
    }

    #[test]
    fn workpad_body_renders_dry_run_audit_section_when_populated() {
        // (#89) The `## Dry-Run Merge Audit` section appears below the
        // (#87/#90) follow-up sections when an observation-only audit
        // has been recorded by `run_dry_run_merge`. The section carries
        // the human bullets + the single-line fenced JSON block —
        // one source of truth across the CLI stdout AND the Workpad
        // body.
        let mut c = claim();
        c.dry_run_audit = Some(crate::auto_merge_dry_run::DryRunAudit {
            verdict: crate::auto_merge_dry_run::DryRunVerdict::PolicyMissing {
                classes: vec![
                    crate::auto_merge_dry_run::MissingPolicyClass::RequiredChecksList,
                    crate::auto_merge_dry_run::MissingPolicyClass::ApprovalRules,
                    crate::auto_merge_dry_run::MissingPolicyClass::RollbackPlan,
                    crate::auto_merge_dry_run::MissingPolicyClass::AuditLogTarget,
                ],
            },
            evidence_status: crate::merge_readiness_evidence::MergeReadinessStatus::PolicyMissing,
            evaluator_at: "2026-05-25T00:00:00.000Z".into(),
            policy_provided: false,
            policy_hash: None,
        });
        let body = render_workpad_body(&c);
        assert!(
            body.contains("## Dry-Run Merge Audit"),
            "section heading present: {body}"
        );
        assert!(
            body.contains("- dry-run-verdict: policy_missing"),
            "human verdict line present: {body}"
        );
        assert!(
            body.contains("- evidence-status: policy_missing"),
            "evidence-status line present: {body}"
        );
        assert!(
            body.contains("- evaluator-at: 2026-05-25T00:00:00.000Z"),
            "evaluator-at line present: {body}"
        );
        // The single-line fenced JSON block parses back into a
        // DryRunAudit (machine source of truth, fence-safe).
        let after_section = body
            .find("## Dry-Run Merge Audit")
            .expect("heading present");
        let section_body = &body[after_section..];
        let fence_start = section_body.find("```json\n").expect("json fence present");
        let after_fence = &section_body[fence_start + "```json\n".len()..];
        let line_end = after_fence.find('\n').expect("fence has content");
        let inner = &after_fence[..line_end];
        let v: serde_json::Value = serde_json::from_str(inner).expect("inner is valid json");
        assert_eq!(v["verdict"]["verdict"], "policy_missing");
        assert_eq!(v["evidence_status"], "policy_missing");
        // The canonical (top) WorkpadClaim JSON block also still
        // parses + carries the field (the source of truth for #42
        // reconcile / #51 dup-dispatch).
        let json = extract_json_block(&body).expect("top json block present");
        let claim_back: WorkpadClaim = serde_json::from_str(&json).unwrap();
        assert!(claim_back.dry_run_audit.is_some());
    }

    #[test]
    fn workpad_body_omits_dry_run_audit_section_when_empty() {
        // (#89) No `## Dry-Run Merge Audit` header when the field is
        // None — byte-stable with merged-#71-#77/#86/#87/#90 Workpad
        // bodies.
        let c = claim();
        assert!(c.dry_run_audit.is_none());
        let body = render_workpad_body(&c);
        assert!(
            !body.contains("## Dry-Run Merge Audit"),
            "no audit section when empty: {body}"
        );
    }
}
