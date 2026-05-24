//! The master-owned **PR Lifecycle** (Issue #50). This is NOT a stage
//! gate: it runs ONLY after the durable `jobs.state == "reviewable"`
//! (set by #49), returns no `GateOutcome`, and reuses no
//! `StageRunner`/`gate_*`/`run_*_stage`/`run_*_via_container` (those
//! stay byte-unchanged in `plan_gate.rs`). It lives in its own module
//! to keep the gate family pure and prevent further bloat in
//! `plan_gate.rs` (the #47 `lane.rs` precedent for a distinct
//! master-owned concern).
//!
//! `open_pr` (D12) re-asserts the D11 preconditions, classifies the
//! stage outputs' follow-ups (D6 — a blocking follow-up holds the
//! parent `blocked` and opens NO PR; this is DEFENSIVE since the #49
//! Verify Gate + Final Transition Check already filtered a blocking
//! `verify.json` follow-up before `reviewable`), detects a duplicate PR
//! durable-first then gh-authoritative (D3), commits/pushes the lane
//! branch + runs `gh pr create --body-file` (D4), and persists the FULL
//! `set_job_runtime` rebuild + `set_job_state("pr_opened", …)` +
//! Workpad `PrOpened` (D4/D9). git/`gh` run as synchronous
//! `std::process::Command` calls in the persisted lane worktree (the
//! `final_transition_check` precedent — acceptable for Phase 2a: short,
//! fast; NO `LaneContainer` — D10). #50 creates NO follow-up GitHub
//! issues or dependency labels — that stays #43 (`stage.rs` line
//! `#46 only parses these; creating the follow-up issue is #43.` +
//! CONTEXT); #50 classifies + sets parent state + renders non-blocking
//! follow-ups as PR-body links only (AC5; agents do not create GitHub
//! issues, and #50 also does not).

use anyhow::{Context, Result};
use std::path::Path;

use crate::stage::{FollowUpKind, FollowUpRequest, ReasonCode, StageOutput};
use crate::state::{JobRow, StateStore};
use crate::workpad::{
    render_workpad_body, BlockedInfo, WorkpadClaim, WorkpadState, WorkpadStore, WORKPAD_HEADING,
};

/// The uniform PR-lifecycle outcome (D12). `Opened` = a fresh
/// `gh pr create`; `AlreadyOpen` = the durable short-circuit OR the
/// `gh pr list --head` adopt (idempotent — never a second create, D3);
/// `BlockedByFollowUp` = a DEFENSIVE blocking follow-up in a stage
/// output #50 read (D6 — the parent is held `blocked`, NO PR).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrOutcome {
    Opened { number: String, url: String },
    AlreadyOpen { number: String, url: String },
    BlockedByFollowUp(ReasonCode),
}

/// The issue identity for the `## Issue` section. Pre-read by `open_pr`
/// (via `gh issue view <n> --json title -q .title`, with the
/// `pr/title.md` text as the fallback) so `compose_pr_body` stays pure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueMeta {
    pub number: u64,
    pub title: String,
}

/// Every input `compose_pr_body` needs, ALL pre-read by `open_pr` so
/// the body composition is a PURE function (no git/gh/sqlite/fs — D5/
/// D12) and is exhaustively unit-testable.
#[derive(Debug, Clone)]
pub struct PrBodyInputs<'a> {
    pub issue: IssueMeta,
    /// Parsed `plan.json` (None when absent/invalid — tolerated, D5).
    pub plan: Option<StageOutput>,
    /// Parsed `execute.json` (guaranteed present by #49 final-check (e)).
    pub execute: Option<StageOutput>,
    /// Parsed `verify.json` (guaranteed present by #49 final-check (e)).
    pub verify: Option<StageOutput>,
    /// The durable job row (workflow ref/hash, branch, created_at, …).
    pub job: &'a JobRow,
    /// The verbatim `pr/body.md` prose (the agent's human narrative).
    pub pr_body_prose: String,
    /// `git -C <wt> show --stat HEAD` of the just-created commit (or an
    /// explanatory placeholder when no commit was made / it failed).
    pub diffstat: String,
    /// The resolved artifact dir (e.g. `.overmind`) for evidence paths.
    pub artifact_dir: String,
    /// The final Workpad state string for the Smoke Test field
    /// (`pr_opened` on the open/adopt path).
    pub final_workpad_state: String,
    /// The durable pending/blocking reason code for the Smoke Test
    /// field (`none` when not applicable).
    pub reason_code: String,
    /// The representative-path line for the Smoke Test section (the
    /// slice's own smoke command if discoverable, else the pipeline
    /// description).
    pub representative_path: String,
    /// `now()` (RFC3339) so time-to-PR = created_at → now is pure.
    pub now_rfc3339: String,
    /// (#88) Merge-readiness evidence — computed by
    /// `merge_readiness_evidence::build_merge_readiness_evidence` from
    /// the same JobRow + Stage Outputs already pre-read above. Drives
    /// the trailing bullets + fenced JSON block in the "## Overmind
    /// Evidence" section. Required-on-construction (D10); tests use
    /// `MergeReadinessEvidence::for_test()` for fixtures that don't
    /// care.
    pub merge_readiness: crate::merge_readiness_evidence::MergeReadinessEvidence,
}

/// Classify a slice of `FollowUpRequest`s: `true` if ANY is blocking
/// (`kind == FollowUpKind::Blocking || blocks_current_job`) — the SAME
/// predicate the merged `gate_stage` Rule 2 + `final_transition_check`
/// sub-check (f) use (D6). Pure.
pub fn has_blocking_follow_up(reqs: &[FollowUpRequest]) -> bool {
    reqs.iter()
        .any(|f| f.kind == FollowUpKind::Blocking || f.blocks_current_job)
}

/// Render one `FollowUpRequest` as a `## Follow-ups` bullet (D5). Pure.
fn render_follow_up(f: &FollowUpRequest) -> String {
    let kind = match f.kind {
        FollowUpKind::Blocking => "blocking",
        FollowUpKind::NonBlocking => "non_blocking",
    };
    let labels = if f.labels.is_empty() {
        "none".to_string()
    } else {
        f.labels.join(", ")
    };
    format!("- [{kind}] {} — {} (labels: {labels})", f.title, f.body)
}

/// A coarse human duration between two RFC3339 instants (created_at →
/// now). Falls back to a literal note if either is unparseable. Pure
/// (no clock read — `now_rfc3339` is passed in).
fn human_duration(created_at: &str, now_rfc3339: &str) -> String {
    let parse = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
    match (parse(created_at), parse(now_rfc3339)) {
        (Some(a), Some(b)) => {
            let secs = (b - a).num_seconds().max(0);
            if secs < 60 {
                format!("{secs}s")
            } else if secs < 3600 {
                format!("{}m{}s", secs / 60, secs % 60)
            } else {
                format!("{}h{}m", secs / 3600, (secs % 3600) / 60)
            }
        }
        _ => "(unavailable)".to_string(),
    }
}

/// Status string for a stage's json, `n/a` when that stage output is
/// absent (D5 — plan.json may be absent). Pure.
fn stage_status(o: &Option<StageOutput>) -> &'static str {
    match o {
        Some(s) => match s.status {
            crate::stage::StageStatus::Success => "success",
            crate::stage::StageStatus::Pending => "pending",
            crate::stage::StageStatus::Blocked => "blocked",
            crate::stage::StageStatus::Failed => "failed",
        },
        None => "n/a",
    }
}

/// Compose the FINAL PR body FRESH from the structured stage outputs +
/// the durable job + the lane-derived strings (D5). EXACTLY the eight
/// frozen `##` sections, in this order: Issue, Plan, Changes,
/// Verification, Smoke Test, Risk, Follow-ups, Overmind Evidence.
///
/// PURE — no I/O (no git/gh/sqlite/fs). Every input is pre-read by
/// `open_pr`. This is why it is exhaustively unit-testable (D12).
pub fn compose_pr_body(i: &PrBodyInputs) -> String {
    use std::fmt::Write as _;
    let mut b = String::new();

    // ## Issue
    let _ = writeln!(b, "## Issue");
    let _ = writeln!(b, "#{} — {}", i.issue.number, i.issue.title);
    let _ = writeln!(b);
    let _ = writeln!(b, "Closes #{}", i.issue.number);
    let _ = writeln!(b);

    // ## Plan (plan.json may be absent — tolerate, D5)
    let _ = writeln!(b, "## Plan");
    match &i.plan {
        Some(p) => {
            let _ = writeln!(b, "{}", p.summary);
            let _ = writeln!(b);
            for e in &p.evidence {
                let _ = writeln!(b, "- {e}");
            }
        }
        None => {
            let _ = writeln!(b, "(plan stage output unavailable)");
        }
    }
    let _ = writeln!(b);

    // ## Changes
    let _ = writeln!(b, "## Changes");
    if let Some(e) = &i.execute {
        for line in e
            .evidence
            .iter()
            .filter(|s| s.starts_with("changed-files:"))
        {
            let _ = writeln!(b, "- {line}");
        }
    }
    let _ = writeln!(b);
    let _ = writeln!(b, "```");
    let _ = writeln!(b, "{}", i.diffstat.trim_end());
    let _ = writeln!(b, "```");
    let _ = writeln!(b);
    for line in i.pr_body_prose.trim().lines() {
        let _ = writeln!(b, "> {line}");
    }
    let _ = writeln!(b);

    // ## Verification
    let _ = writeln!(b, "## Verification");
    if let Some(v) = &i.verify {
        let _ = writeln!(b, "{}", v.summary);
        let _ = writeln!(b);
        for e in &v.evidence {
            let _ = writeln!(b, "- {e}");
        }
        let _ = writeln!(b);
    }
    let _ = writeln!(
        b,
        "Final Transition Check: passed (job marked reviewable by #49)"
    );
    let _ = writeln!(b);

    // ## Smoke Test (AC4 minimum fields + representative path)
    let _ = writeln!(b, "## Smoke Test");
    let _ = writeln!(b, "- issue number: {}", i.issue.number);
    let _ = writeln!(
        b,
        "- workflow ref/hash: {} / {}",
        i.job.workflow_ref, i.job.workflow_hash
    );
    let _ = writeln!(
        b,
        "- completion status: plan={} execute={} verify={}",
        stage_status(&i.plan),
        stage_status(&i.execute),
        stage_status(&i.verify)
    );
    let _ = writeln!(
        b,
        "- time-to-PR: {}",
        human_duration(&i.job.created_at, &i.now_rfc3339)
    );
    let _ = writeln!(b, "- final workpad state: {}", i.final_workpad_state);
    let _ = writeln!(b, "- pending/blocking reason code: {}", i.reason_code);
    let _ = writeln!(b, "- representative path: {}", i.representative_path);
    let _ = writeln!(b);

    // ## Risk
    let _ = writeln!(b, "## Risk");
    let risk: Vec<&String> = i
        .execute
        .as_ref()
        .map(|e| {
            e.evidence
                .iter()
                .filter(|s| s.starts_with("risk-notes:"))
                .collect()
        })
        .unwrap_or_default();
    if risk.is_empty() {
        let _ = writeln!(b, "none reported");
    } else {
        for r in risk {
            let _ = writeln!(b, "- {r}");
        }
    }
    let _ = writeln!(b);

    // ## Follow-ups (every request across plan+execute+verify, D5/D6)
    let _ = writeln!(b, "## Follow-ups");
    let mut any = false;
    for s in [&i.plan, &i.execute, &i.verify].into_iter().flatten() {
        for f in &s.follow_up_requests {
            let _ = writeln!(b, "{}", render_follow_up(f));
            any = true;
        }
    }
    if !any {
        let _ = writeln!(b, "none");
    }
    let _ = writeln!(b);

    // ## Overmind Evidence (machine-auditable trailer)
    let _ = writeln!(b, "## Overmind Evidence");
    let _ = writeln!(b, "- workflow ref: {}", i.job.workflow_ref);
    let _ = writeln!(b, "- workflow hash: {}", i.job.workflow_hash);
    let _ = writeln!(
        b,
        "- artifacts: {ad}/stages/plan.json, {ad}/stages/execute.json, {ad}/stages/verify.json, {ad}/logs/*.log",
        ad = i.artifact_dir
    );
    let _ = writeln!(
        b,
        "- status digest: plan={} execute={} verify={}",
        stage_status(&i.plan),
        stage_status(&i.execute),
        stage_status(&i.verify)
    );
    let _ = writeln!(
        b,
        "- lane branch: {}",
        i.job
            .branch_name
            .clone()
            .unwrap_or_else(|| format!("overmind/issue-{}", i.issue.number))
    );

    // (#88) Merge-readiness evidence — bullets + fenced JSON block,
    // appended INSIDE the existing "## Overmind Evidence" section so
    // the frozen 8-section structure is preserved (D1).
    for line in crate::merge_readiness_evidence::render_merge_readiness_lines(&i.merge_readiness) {
        let _ = writeln!(b, "{line}");
    }
    let _ = writeln!(
        b,
        "{}",
        crate::merge_readiness_evidence::render_merge_readiness_json(&i.merge_readiness)
    );

    b
}

fn now() -> String {
    // Millis to match the crate's other RFC3339 producers
    // (plan_gate::now / claim.rs) so durable timestamps are uniform.
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Run a synchronous `git -C <wt> <args>` (the `final_transition_check`
/// precedent — Phase 2a; NO container, NO async). Returns stdout on a
/// zero exit; a non-zero exit is an `Err` with stderr (a no-op push
/// prints "Everything up-to-date" to stderr but still exits 0 — that is
/// success, idempotent re-run, D4 step 3).
fn run_git(wt: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(wt)
        .args(args)
        .output()
        .with_context(|| format!("spawning git {args:?}"))?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Run a synchronous `gh <args>` with `current_dir(wt)` (so `gh`
/// resolves the repo from the lane worktree's `origin`). Returns stdout
/// on a zero exit; a non-zero exit is an `Err` with stderr.
fn run_gh(wt: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("gh")
        .args(args)
        .current_dir(wt)
        .output()
        .with_context(|| format!("spawning gh {args:?}"))?;
    anyhow::ensure!(
        out.status.success(),
        "gh {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Parse the first `{number,url}` PR object from `gh pr list --json
/// number,url` output (a JSON array). `None` when the array is empty /
/// unparseable (no existing PR). Pure.
fn first_pr_from_list(json: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    let arr = v.as_array()?;
    let first = arr.first()?;
    let number = first.get("number")?;
    let number = number
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| number.as_str().map(|s| s.to_string()))?;
    let url = first.get("url")?.as_str()?.to_string();
    Some((number, url))
}

/// Read + parse one stage json under `<wt>/<artifact_dir>/stages/`.
/// `None` when absent OR not schema-valid (the D5 plan.json tolerance;
/// execute/verify absence is caught by the defensive change-set / D11
/// path, not here). Reuses the #46 `parse_stage_output` — no second
/// schema parser.
fn read_stage(worktree: &Path, artifact_dir: &str, stage_id: &str) -> Option<StageOutput> {
    let p = worktree
        .join(artifact_dir)
        .join("stages")
        .join(format!("{stage_id}.json"));
    let txt = std::fs::read_to_string(&p).ok()?;
    crate::stage::parse_stage_output(&txt).ok()
}

/// Render + write the single Workpad through the PUBLIC `workpad` seam
/// — NO `plan_gate` reach-in (D1: `plan_gate.rs` is byte-UNCHANGED). This
/// mirrors the SHAPE of `plan_gate::write_workpad` (the same 11
/// `WorkpadClaim` fields, the same `render_workpad_body` +
/// find-or-(create|update) upsert) but is built ENTIRELY on the public
/// `workpad` API: `WorkpadClaim`/`BlockedInfo`/`render_workpad_body`/
/// `WORKPAD_HEADING` (all `pub`) + the `WorkpadStore` trait's documented
/// exactly-one `find`/`create`/`update` contract. The PR lifecycle is
/// master-owned and writes its Workpad through the intended public
/// module boundary, not by widening a private gate-family fn. `reason`
/// is `Some((code, offending, human_action))` on the defensive blocked
/// path, `None` on a clean `pr_opened` transition.
async fn write_pr_workpad(
    store: &dyn WorkpadStore,
    job: &JobRow,
    wp_state: WorkpadState,
    stage: &str,
    reason: Option<(&str, String, String)>,
) -> Result<()> {
    let claim = WorkpadClaim {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: job.issue_number as u64,
        state: wp_state,
        workflow_ref: job.workflow_ref.clone(),
        workflow_hash: job.workflow_hash.clone(),
        account: job.account.clone(),
        lane: job.lane.clone(),
        stage: stage.to_string(),
        updated_at: now(),
        last_heartbeat_at: job.last_heartbeat_at.clone(),
        blocked: reason.map(|(code, offending, action)| BlockedInfo {
            reason: code.to_string(),
            offending,
            human_action: action,
        }),
        non_blocking_follow_ups: vec![],
        follow_up_evidence: vec![],
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    };
    let body = render_workpad_body(&claim);
    debug_assert!(body.starts_with(WORKPAD_HEADING));
    // The `WorkpadStore` trait's doc-comment specifies the exactly-one
    // contract: `find` returns the single Workpad comment; `create` is
    // called only when `find` returned `None`; otherwise `update`.
    let issue = job.issue_number as u64;
    match store.find(issue).await.context("finding the Workpad")? {
        Some(c) => store
            .update(issue, &c.id, &body)
            .await
            .context("updating the Workpad")?,
        None => {
            store
                .create(issue, &body)
                .await
                .context("creating the Workpad")?;
        }
    }
    Ok(())
}

/// Persist the open/adopt result: FULL `set_job_runtime` REBUILT from
/// the durable `JobRow` (the full-overwrite footgun — carry
/// worktree_path/container_id/stage_output_path/branch_name forward,
/// set pr_number/pr_url, refresh last_heartbeat_at), then
/// `set_job_state(job_id, "pr_opened", "verify", now)`, then Workpad
/// `PrOpened` (AC2). Re-reads the row so the rebuild is from the latest
/// durable truth (D4 step 5).
async fn persist_pr_opened(
    state: &StateStore,
    store: &dyn WorkpadStore,
    job_id: &str,
    issue_number: u64,
    number: &str,
    url: &str,
) -> Result<()> {
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("re-reading the job for the runtime rebuild")?
        .with_context(|| format!("issue {issue_number} job vanished mid-open"))?;
    let rt = crate::state::RuntimeFields {
        worktree_path: job.worktree_path.clone(),
        container_id: job.container_id.clone(),
        stage_output_path: job.stage_output_path.clone(),
        branch_name: job.branch_name.clone(),
        pr_number: Some(number.to_string()),
        pr_url: Some(url.to_string()),
        last_heartbeat_at: Some(now()),
    };
    state
        .set_job_runtime(job_id, &rt)
        .await
        .context("persisting pr_number/pr_url (full RuntimeFields rebuild)")?;
    state
        .set_job_state(job_id, "pr_opened", "verify", &now())
        .await
        .context("setting durable jobs.state = pr_opened")?;
    write_pr_workpad(store, &job, WorkpadState::PrOpened, "verify", None)
        .await
        .context("writing the pr_opened Workpad")?;
    Ok(())
}

/// The master-owned PR Lifecycle entry point (D12). Runs ONLY for a
/// durable `reviewable` job; re-asserts the D11 preconditions loudly
/// BEFORE any side-effect; classifies stage-output follow-ups (D6 — a
/// blocking follow-up holds the parent `blocked` and opens NO PR; this
/// is DEFENSIVE — the #49 Verify Gate + Final Transition Check already
/// filtered a blocking `verify.json` follow-up before `reviewable`);
/// detects a duplicate PR durable-first then gh-authoritative (D3);
/// commits/pushes the lane branch + `gh pr create --body-file` (D4 —
/// the T4 seam); persists the FULL set_job_runtime rebuild +
/// `set_job_state("pr_opened")` + Workpad `PrOpened` (D4/D9).
///
/// git/`gh` are synchronous `std::process::Command` in the persisted
/// lane worktree (the `final_transition_check` precedent — Phase 2a;
/// NO `LaneContainer` — D10). `Err` = genuine infra (git/gh/sqlite/io)
/// OR a defensive precondition violation.
pub async fn open_pr(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<PrOutcome> {
    // ---- D11 preconditions: loud Err BEFORE any side-effect ----
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!(
                "issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first"
            )
        })?;
    let persisted_wt = job.worktree_path.clone().with_context(|| {
        format!("issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first")
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_wt).is_dir(),
        "the persisted lane worktree {persisted_wt} does not exist; \
         run `run-lane {issue_number}` first"
    );

    // ---- D3 step 1: durable short-circuit (cheapest dup detection) ----
    // Runs BEFORE the reviewable state check so idempotent re-runs on an
    // already-pr_opened job (pr_number.is_some()) short-circuit cleanly.
    // NO git/gh mutation. The Workpad is kept pr_opened (idempotent).
    if let (Some(n), Some(u)) = (job.pr_number.clone(), job.pr_url.clone()) {
        write_pr_workpad(store, &job, WorkpadState::PrOpened, "verify", None)
            .await
            .context("ensuring the Workpad is pr_opened (durable short-circuit)")?;
        return Ok(PrOutcome::AlreadyOpen { number: n, url: u });
    }

    // D11 (continued): durable state == "reviewable" (checked after the
    // durable short-circuit above so idempotent re-runs don't fail here).
    anyhow::ensure!(
        job.state == "reviewable",
        "issue {issue_number} is not reviewable (state: {}); \
         run `verify-issue {issue_number}` first",
        job.state
    );

    let artifact_dir = {
        let wf = worktree_path.join("OVERMIND_WORKFLOW.md");
        crate::workflow::load(&wf)
            .map(|l| l.manifest.artifact_dir_resolved().to_string())
            .unwrap_or_else(|_| ".overmind".to_string())
    };
    let branch_name = job
        .branch_name
        .clone()
        .unwrap_or_else(|| format!("overmind/issue-{issue_number}"));

    // ---- Read the stage outputs ONCE (pure inputs downstream) ----
    let plan = read_stage(worktree_path, &artifact_dir, "plan");
    let execute = read_stage(worktree_path, &artifact_dir, "execute");
    let verify = read_stage(worktree_path, &artifact_dir, "verify");

    // ---- D6: classify follow-ups across plan+execute+verify ----
    // ANY blocking follow-up (kind==Blocking OR blocks_current_job) in a
    // stage output #50 reads -> NO PR, parent durable `blocked`, Workpad
    // Blocked + the EXISTING ReasonCode::BlockingDependencyUnresolved
    // (no new code, D8). DEFENSIVE: by open-pr time the job is
    // `reviewable`, so gate_verify Rule 2 + #49 final-check (f) already
    // filtered a blocking verify.json follow-up; this catches one that
    // surfaced only in plan.json/execute.json.
    let any_blocking = [&plan, &execute, &verify].iter().any(|o| {
        o.as_ref()
            .map(|s| has_blocking_follow_up(&s.follow_up_requests))
            .unwrap_or(false)
    });
    if any_blocking {
        state
            .set_job_state(&job.job_id, "blocked", "verify", &now())
            .await
            .context("holding the parent blocked for a blocking follow-up")?;
        write_pr_workpad(
            store,
            &job,
            WorkpadState::Blocked,
            "verify",
            Some((
                ReasonCode::BlockingDependencyUnresolved.as_str(),
                "a blocking follow-up request".to_string(),
                "Resolve the blocking dependency (the follow-up issue is \
                 created by #43); re-run open-pr-issue once unblocked."
                    .to_string(),
            )),
        )
        .await
        .context("writing the blocked Workpad")?;
        return Ok(PrOutcome::BlockedByFollowUp(
            ReasonCode::BlockingDependencyUnresolved,
        ));
    }

    // ---- D4 step 1: git add -A in the lane worktree ----
    // The #47 per-worktree core.excludesFile auto-excludes .overmind/;
    // NEVER stage it explicitly; assert via `git status --porcelain`,
    // never `git check-ignore` (git 2.43 ignores per-worktree
    // core.excludesFile for check-ignore).
    let wt = std::path::Path::new(&persisted_wt);
    run_git(wt, &["add", "-A"]).context("git add -A in the lane worktree")?;

    // ---- D4 step 2: commit ONLY if there is something to commit ----
    // Idempotent re-run: empty tracked porcelain AND a prior overmind
    // commit on the branch -> SKIP the commit. Empty change set with NO
    // prior commit -> defensive Err (a reviewable job MUST have a change
    // set; #49 final-check (e) guaranteed it).
    //
    // `lane_commits` = commits the lane added above `default_branch`
    // (two-dot range). In the fixture: main..HEAD is 0 before the
    // overmind commit and 1 after. In production it counts only the
    // lane's own commits above the default-branch fork point. An
    // unresolvable `default_branch` ref resolves to 0 -> loud defensive
    // Err (fail-closed, the safe direction).
    let porcelain = run_git(wt, &["status", "--porcelain"])
        .context("git status --porcelain in the lane worktree")?;
    let tracked_dirty = !porcelain.trim().is_empty();
    let lane_commits: u64 = run_git(
        wt,
        &["rev-list", "--count", &format!("{default_branch}..HEAD")],
    )
    .ok()
    .and_then(|s| s.trim().parse().ok())
    .unwrap_or(0);
    if tracked_dirty {
        let msg_file = wt.join(&artifact_dir).join("pr").join("commit_message.md");
        anyhow::ensure!(
            msg_file.is_file(),
            "the PR draft commit message {} is missing (the #48 \
             execute stage must have written it)",
            msg_file.display()
        );
        run_git(wt, &["commit", "-F", msg_file.to_str().unwrap()])
            .context("git commit -F pr/commit_message.md")?;
    } else {
        anyhow::ensure!(
            lane_commits > 0,
            "the lane worktree has an empty change set and no prior \
             overmind commit — a reviewable job must have a change set \
             (defensive; #49 final-check (e) guaranteed it)"
        );
        // Empty + a prior commit exists -> idempotent re-run, skip.
    }

    // ---- D4 step 3: push -u origin <branch> (idempotent) ----
    // "Everything up-to-date" on a re-push is success (run_git treats a
    // zero exit as Ok; git prints that to stderr on a no-op push).
    run_git(wt, &["push", "-u", "origin", &branch_name])
        .with_context(|| format!("git push -u origin {branch_name}"))?;

    // ---- D3 step 2: gh-authoritative adopt (partial-failure recovery)
    // The remote branch now exists; if a PR for it already exists on
    // GitHub (a prior run crashed after create but before persisting)
    // ADOPT it — persist + Workpad pr_opened + return AlreadyOpen, NEVER
    // a second `gh pr create`. This is the second AC6 layer.
    let list_out = run_gh(
        wt,
        &[
            "pr",
            "list",
            "--head",
            &branch_name,
            "--state",
            "all",
            "--json",
            "number,url",
        ],
    )
    .context("gh pr list --head for duplicate detection")?;
    if let Some((n, u)) = first_pr_from_list(&list_out) {
        persist_pr_opened(state, store, &job.job_id, issue_number, &n, &u).await?;
        return Ok(PrOutcome::AlreadyOpen { number: n, url: u });
    }

    // ---- D3 step 3 + D4 step 4: compose the body + gh pr create ----
    let issue_title = run_gh(
        wt,
        &[
            "issue",
            "view",
            &issue_number.to_string(),
            "--json",
            "title",
            "-q",
            ".title",
        ],
    )
    .ok()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| {
        std::fs::read_to_string(wt.join(&artifact_dir).join("pr").join("title.md"))
            .unwrap_or_else(|_| format!("Issue {issue_number}"))
            .trim()
            .to_string()
    });
    let pr_body_prose = std::fs::read_to_string(wt.join(&artifact_dir).join("pr").join("body.md"))
        .unwrap_or_default();
    let diffstat = run_git(wt, &["show", "--stat", "HEAD"])
        .unwrap_or_else(|_| "(diffstat unavailable)".to_string());
    let representative_path = {
        let candidate = format!("scripts/test/slice{issue_number}_e2e.sh");
        if wt.join(&candidate).is_file() {
            format!("OVERMIND_E2E=1 bash {candidate}")
        } else {
            "issue → reviewable-PR pipeline (claim → run-lane → execute \
             → verify → open-pr)"
                .to_string()
        }
    };
    let title_text = std::fs::read_to_string(wt.join(&artifact_dir).join("pr").join("title.md"))
        .ok()
        .and_then(|s| {
            s.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(|l| l.to_string())
        })
        .unwrap_or_else(|| format!("Issue {issue_number}"));
    // (#88) Merge-readiness evidence — computed from the same JobRow
    // + Stage Outputs we already pre-read. Pure, no extra I/O. Drives
    // the trailing bullets + fenced JSON block in the existing
    // "## Overmind Evidence" section.
    let merge_readiness = crate::merge_readiness_evidence::build_merge_readiness_evidence(
        &job,
        plan.as_ref(),
        execute.as_ref(),
        verify.as_ref(),
    );
    let body = compose_pr_body(&PrBodyInputs {
        issue: IssueMeta {
            number: issue_number,
            title: issue_title,
        },
        plan: plan.clone(),
        execute: execute.clone(),
        verify: verify.clone(),
        job: &job,
        pr_body_prose,
        diffstat,
        artifact_dir: artifact_dir.clone(),
        final_workpad_state: "pr_opened".to_string(),
        reason_code: "none".to_string(),
        representative_path,
        now_rfc3339: now(),
        merge_readiness,
    });
    let body_file = tempfile::Builder::new()
        .prefix("overmind-pr-body-")
        .suffix(".md")
        .tempfile()
        .context("creating the PR body temp file")?;
    std::fs::write(body_file.path(), &body).context("writing the PR body temp file")?;
    let create_out = run_gh(
        wt,
        &[
            "pr",
            "create",
            "--title",
            &title_text,
            "--body-file",
            body_file.path().to_str().unwrap(),
            "--head",
            &branch_name,
            "--base",
            default_branch,
        ],
    )
    .context("gh pr create")?;
    let pr_url = create_out
        .lines()
        .rev()
        .find(|l| l.contains("github.com"))
        .map(|s| s.trim().to_string())
        .with_context(|| format!("gh pr create returned no PR URL: {create_out}"))?;
    let pr_number = pr_url.rsplit('/').next().unwrap_or("0").to_string();
    let _ = repo; // repo is the slug for context only (D3 branch is the key)
    let (pr_number, pr_url) = (pr_number, pr_url);

    // ---- D4 step 5: persist (FULL rebuild + state + Workpad) ----
    persist_pr_opened(state, store, &job.job_id, issue_number, &pr_number, &pr_url).await?;

    Ok(PrOutcome::Opened {
        number: pr_number,
        url: pr_url,
    })
}

#[cfg(test)]
mod pr_lifecycle_tests {
    use super::*;
    use crate::stage::{StageError, StageId, StageStatus};

    fn job_row() -> JobRow {
        JobRow {
            job_id: "job-50".into(),
            attempt_id: "job-50-1".into(),
            issue_number: 50,
            state: "reviewable".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:10:00Z".into(),
            worktree_path: Some("/tmp/wt".into()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-50".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:10:00Z".into()),
        }
    }

    fn so(
        stage: StageId,
        status: StageStatus,
        summary: &str,
        evidence: &[&str],
        follow_ups: Vec<FollowUpRequest>,
    ) -> StageOutput {
        StageOutput {
            stage,
            status,
            summary: summary.into(),
            evidence: evidence.iter().map(|s| s.to_string()).collect(),
            next_action: "n".into(),
            follow_up_requests: follow_ups,
            workpad_update: serde_json::json!({}),
            error: if status == StageStatus::Failed {
                Some(StageError {
                    code: ReasonCode::InvalidStageOutput,
                    message: "m".into(),
                })
            } else {
                None
            },
        }
    }

    fn fu(
        kind: FollowUpKind,
        title: &str,
        body: &str,
        labels: &[&str],
        blocks: bool,
    ) -> FollowUpRequest {
        FollowUpRequest {
            kind,
            title: title.into(),
            body: body.into(),
            labels: labels.iter().map(|s| s.to_string()).collect(),
            blocks_current_job: blocks,
        }
    }

    fn full_inputs(job: &JobRow) -> PrBodyInputs<'_> {
        PrBodyInputs {
            issue: IssueMeta {
                number: 50,
                title: "Master-owned PR lifecycle".into(),
            },
            plan: Some(so(
                StageId::Plan,
                StageStatus::Success,
                "plan ready",
                &["mapped acceptance criteria", "identified seams"],
                vec![],
            )),
            execute: Some(so(
                StageId::Execute,
                StageStatus::Success,
                "impl complete",
                &[
                    "changed-files: crates/master/src/pr_lifecycle.rs",
                    "risk-notes: low; covered by tests",
                ],
                vec![],
            )),
            verify: Some(so(
                StageId::Verify,
                StageStatus::Success,
                "validation run",
                &[
                    "verify-command: cargo test",
                    "log: .overmind/logs/verify.log",
                ],
                vec![],
            )),
            job,
            pr_body_prose: "This PR implements the master-owned PR lifecycle.\n\nCloses #50."
                .into(),
            diffstat: " crates/master/src/pr_lifecycle.rs | 200 ++++++\n 1 file changed".into(),
            artifact_dir: ".overmind".into(),
            final_workpad_state: "pr_opened".into(),
            reason_code: "none".into(),
            representative_path: "OVERMIND_E2E=1 bash scripts/test/slice50_e2e.sh".into(),
            now_rfc3339: "2026-05-17T00:12:30Z".into(),
            merge_readiness: crate::merge_readiness_evidence::MergeReadinessEvidence::for_test(),
        }
    }

    #[test]
    fn the_eight_sections_are_present_in_the_frozen_order() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let headings: Vec<&str> = body.lines().filter(|l| l.starts_with("## ")).collect();
        assert_eq!(
            headings,
            vec![
                "## Issue",
                "## Plan",
                "## Changes",
                "## Verification",
                "## Smoke Test",
                "## Risk",
                "## Follow-ups",
                "## Overmind Evidence",
            ],
            "exactly the 8 frozen sections in order; got: {body}"
        );
    }

    #[test]
    fn issue_section_has_number_title_and_a_closes_line() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        assert!(body.contains("#50"), "issue number: {body}");
        assert!(
            body.contains("Master-owned PR lifecycle"),
            "issue title: {body}"
        );
        assert!(body.contains("Closes #50"), "issue linkage AC1: {body}");
    }

    #[test]
    fn plan_section_renders_summary_and_evidence() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        assert!(body.contains("plan ready"), "plan summary: {body}");
        assert!(
            body.contains("mapped acceptance criteria"),
            "plan evidence: {body}"
        );
        assert!(body.contains("identified seams"), "plan evidence: {body}");
    }

    #[test]
    fn missing_plan_json_is_tolerated_with_a_placeholder() {
        // D5: plan.json may be absent; the section says so, the PR is
        // NOT failed. execute/verify still present.
        let job = job_row();
        let mut inp = full_inputs(&job);
        inp.plan = None;
        let body = compose_pr_body(&inp);
        assert!(
            body.contains("(plan stage output unavailable)"),
            "missing plan tolerated: {body}"
        );
        // The 8 sections are STILL all present + ordered.
        let headings: Vec<&str> = body.lines().filter(|l| l.starts_with("## ")).collect();
        assert_eq!(headings.len(), 8, "still 8 sections: {body}");
        assert_eq!(headings[0], "## Issue");
        assert_eq!(headings[7], "## Overmind Evidence");
    }

    #[test]
    fn changes_section_has_changed_files_diffstat_and_the_prose() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        assert!(
            body.contains("changed-files: crates/master/src/pr_lifecycle.rs"),
            "execute changed-files evidence: {body}"
        );
        assert!(body.contains("1 file changed"), "diffstat embedded: {body}");
        assert!(
            body.contains("This PR implements the master-owned PR lifecycle."),
            "pr/body.md prose embedded in Changes: {body}"
        );
    }

    #[test]
    fn verification_section_has_summary_evidence_and_the_final_check_line() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        assert!(body.contains("validation run"), "verify summary: {body}");
        assert!(
            body.contains("verify-command: cargo test"),
            "verify evidence: {body}"
        );
        assert!(
            body.contains("Final Transition Check: passed (job marked reviewable by #49)"),
            "final-check attestation line: {body}"
        );
    }

    #[test]
    fn smoke_test_section_has_all_minimum_fields() {
        // AC4: issue number; workflow ref + hash; Plan->Execute->Verify
        // completion status; time-to-PR; final Workpad state; reason code.
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let smoke = body
            .split("## Smoke Test")
            .nth(1)
            .expect("Smoke Test section present")
            .split("## Risk")
            .next()
            .expect("Smoke Test ends before Risk");
        assert!(smoke.contains("issue number: 50"), "issue number: {smoke}");
        assert!(
            smoke.contains("OVERMIND_WORKFLOW.md@deadbee"),
            "workflow ref: {smoke}"
        );
        assert!(
            smoke.contains("deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
            "workflow hash: {smoke}"
        );
        assert!(
            smoke.contains("plan=success")
                && smoke.contains("execute=success")
                && smoke.contains("verify=success"),
            "Plan->Execute->Verify completion status: {smoke}"
        );
        assert!(smoke.contains("time-to-PR:"), "time-to-PR field: {smoke}");
        assert!(
            smoke.contains("final workpad state: pr_opened"),
            "final workpad state: {smoke}"
        );
        assert!(
            smoke.contains("pending/blocking reason code: none"),
            "reason code field: {smoke}"
        );
        assert!(
            smoke.contains("OVERMIND_E2E=1 bash scripts/test/slice50_e2e.sh"),
            "representative path: {smoke}"
        );
    }

    #[test]
    fn smoke_test_completion_status_marks_absent_stage_as_na() {
        let job = job_row();
        let mut inp = full_inputs(&job);
        inp.plan = None;
        let body = compose_pr_body(&inp);
        let smoke = body
            .split("## Smoke Test")
            .nth(1)
            .unwrap()
            .split("## Risk")
            .next()
            .unwrap();
        assert!(smoke.contains("plan=n/a"), "absent plan -> n/a: {smoke}");
        assert!(smoke.contains("execute=success"), "{smoke}");
        assert!(smoke.contains("verify=success"), "{smoke}");
    }

    #[test]
    fn smoke_test_reason_code_is_surfaced_when_applicable() {
        let job = job_row();
        let mut inp = full_inputs(&job);
        inp.reason_code = "blocking_dependency_unresolved".into();
        inp.final_workpad_state = "blocked".into();
        let body = compose_pr_body(&inp);
        let smoke = body
            .split("## Smoke Test")
            .nth(1)
            .unwrap()
            .split("## Risk")
            .next()
            .unwrap();
        assert!(
            smoke.contains("pending/blocking reason code: blocking_dependency_unresolved"),
            "reason code surfaced: {smoke}"
        );
        assert!(smoke.contains("final workpad state: blocked"), "{smoke}");
    }

    #[test]
    fn risk_section_renders_risk_notes_else_none() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let risk = body
            .split("## Risk")
            .nth(1)
            .unwrap()
            .split("## Follow-ups")
            .next()
            .unwrap();
        assert!(
            risk.contains("low; covered by tests"),
            "risk-notes from execute evidence: {risk}"
        );
        // No risk-notes anywhere -> "none reported".
        let mut inp = full_inputs(&job);
        inp.execute = Some(so(
            StageId::Execute,
            StageStatus::Success,
            "impl",
            &["changed-files: a.rs"],
            vec![],
        ));
        let body2 = compose_pr_body(&inp);
        let risk2 = body2
            .split("## Risk")
            .nth(1)
            .unwrap()
            .split("## Follow-ups")
            .next()
            .unwrap();
        assert!(
            risk2.contains("none reported"),
            "no risk-notes -> none reported: {risk2}"
        );
    }

    #[test]
    fn follow_ups_section_renders_each_classified_request() {
        let job = job_row();
        let mut inp = full_inputs(&job);
        inp.plan = Some(so(
            StageId::Plan,
            StageStatus::Success,
            "plan",
            &[],
            vec![fu(
                FollowUpKind::NonBlocking,
                "Add metrics",
                "wire prometheus later",
                &["enhancement", "observability"],
                false,
            )],
        ));
        inp.verify = Some(so(
            StageId::Verify,
            StageStatus::Success,
            "v",
            &[],
            vec![fu(
                FollowUpKind::NonBlocking,
                "Doc the verb",
                "add to README",
                &[],
                false,
            )],
        ));
        let body = compose_pr_body(&inp);
        let fups = body
            .split("## Follow-ups")
            .nth(1)
            .unwrap()
            .split("## Overmind Evidence")
            .next()
            .unwrap();
        assert!(
            fups.contains("- [non_blocking] Add metrics — wire prometheus later (labels: enhancement, observability)"),
            "non-blocking follow-up from plan rendered: {fups}"
        );
        assert!(
            fups.contains("- [non_blocking] Doc the verb — add to README (labels: none)"),
            "non-blocking follow-up from verify rendered, empty labels -> none: {fups}"
        );
    }

    #[test]
    fn follow_ups_section_says_none_when_there_are_no_requests() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let fups = body
            .split("## Follow-ups")
            .nth(1)
            .unwrap()
            .split("## Overmind Evidence")
            .next()
            .unwrap();
        assert!(fups.contains("none"), "no follow-ups -> none: {fups}");
    }

    #[test]
    fn pr_body_overmind_evidence_section_carries_merge_readiness_bullets_and_json() {
        // (#88) AC1/AC2/AC3 integration check: compose_pr_body's
        // "## Overmind Evidence" section carries the merge-readiness
        // bullets AND the fenced JSON block (single-line, machine-
        // parseable). The body uses build_merge_readiness_evidence on
        // the JobRow + Stage Outputs from the fixture helpers, mirroring
        // open_pr's production wiring.
        let job = job_row();
        let plan = so(
            StageId::Plan,
            StageStatus::Success,
            "plan ready",
            &[],
            vec![],
        );
        let execute = so(
            StageId::Execute,
            StageStatus::Success,
            "impl complete",
            &["risk-notes: low; covered by tests"],
            vec![],
        );
        let verify = so(
            StageId::Verify,
            StageStatus::Success,
            "validation run",
            &["check-passed: lint + cargo + cidr"],
            vec![],
        );
        let ev = crate::merge_readiness_evidence::build_merge_readiness_evidence(
            &job,
            Some(&plan),
            Some(&execute),
            Some(&verify),
        );
        let inputs = PrBodyInputs {
            merge_readiness: ev,
            ..full_inputs(&job)
        };
        let body = compose_pr_body(&inputs);
        // The Overmind Evidence section carries the bullets.
        let evidence_offset = body
            .find("## Overmind Evidence")
            .expect("Overmind Evidence section present");
        let evidence_section = &body[evidence_offset..];
        assert!(
            evidence_section.contains("- merge-readiness:"),
            "merge-readiness bullet: {evidence_section}"
        );
        assert!(
            evidence_section.contains("- required-checks-observed:"),
            "required-checks bullet: {evidence_section}"
        );
        assert!(
            evidence_section.contains("- validation-status:"),
            "validation-status bullet: {evidence_section}"
        );
        assert!(
            evidence_section.contains("- review-approval: not-observed"),
            "review-approval bullet: {evidence_section}"
        );
        assert!(
            evidence_section.contains("- audit: job_id="),
            "audit bullet: {evidence_section}"
        );
        // The fenced JSON block is present, single-line content.
        assert!(
            evidence_section.contains("```json\n"),
            "fenced JSON block opener: {evidence_section}"
        );
        // Parse the JSON block back to verify it's machine-parseable (AC3).
        let json_start = evidence_section
            .find("```json\n")
            .expect("```json\\n start fence")
            + "```json\n".len();
        let json_end = evidence_section[json_start..]
            .find("\n```")
            .expect("\\n``` closing fence");
        let json_inner = &evidence_section[json_start..json_start + json_end];
        let v: serde_json::Value =
            serde_json::from_str(json_inner).expect("JSON block is machine-parseable");
        assert_eq!(
            v["status"], "policy_missing",
            "Phase 2 always reports policy_missing"
        );
    }

    #[test]
    fn overmind_evidence_section_has_ref_hash_paths_digest_branch() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let ev = body.split("## Overmind Evidence").nth(1).unwrap();
        assert!(
            ev.contains("OVERMIND_WORKFLOW.md@deadbee"),
            "workflow ref: {ev}"
        );
        assert!(
            ev.contains("deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
            "workflow hash: {ev}"
        );
        assert!(
            ev.contains(".overmind/stages/execute.json"),
            "artifact path: {ev}"
        );
        assert!(
            ev.contains(".overmind/stages/verify.json"),
            "artifact path: {ev}"
        );
        assert!(ev.contains(".overmind/logs/"), "logs path: {ev}");
        assert!(
            ev.contains("plan=success")
                && ev.contains("execute=success")
                && ev.contains("verify=success"),
            "per-stage status digest: {ev}"
        );
        assert!(ev.contains("overmind/issue-50"), "lane branch name: {ev}");
    }

    #[test]
    fn has_blocking_follow_up_predicate_matches_gate_rule_2() {
        // Same predicate as gate_stage Rule 2 / final_transition_check
        // sub-check (f): kind==Blocking OR blocks_current_job.
        assert!(!has_blocking_follow_up(&[]));
        assert!(!has_blocking_follow_up(&[fu(
            FollowUpKind::NonBlocking,
            "t",
            "b",
            &[],
            false
        )]));
        assert!(has_blocking_follow_up(&[fu(
            FollowUpKind::Blocking,
            "t",
            "b",
            &[],
            false
        )]));
        assert!(has_blocking_follow_up(&[fu(
            FollowUpKind::NonBlocking,
            "t",
            "b",
            &[],
            true
        )]));
    }

    use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
    use std::process::Command;

    fn git(p: &std::path::Path, a: &[&str]) {
        let st = Command::new("git").args(a).current_dir(p).status().unwrap();
        assert!(st.success(), "git {a:?}");
    }

    const PR_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"true\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";

    /// Stage exactly what a prior #48 execute-issue + #49 verify-issue
    /// leave in the lane worktree: a tracked change, the 3 pr drafts,
    /// and schema-valid plan/execute/verify.json. `verify_followups`
    /// lets the defensive-blocking test inject a blocking follow-up into
    /// verify.json without touching the happy path.
    fn stage_reviewable_artifacts(wt: &std::path::Path, verify_followups: &str) {
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/pr")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/logs")).unwrap();
        std::fs::write(wt.join("tracked.txt"), "changed\n").unwrap();
        std::fs::write(wt.join(".overmind/pr/title.md"), "Issue 50: PR lifecycle").unwrap();
        std::fs::write(
            wt.join(".overmind/pr/body.md"),
            "This PR implements the master-owned PR lifecycle.\n\nCloses #50.",
        )
        .unwrap();
        std::fs::write(
            wt.join(".overmind/pr/commit_message.md"),
            "Issue 50: execute — worktree change + draft PR artifacts",
        )
        .unwrap();
        std::fs::write(wt.join(".overmind/logs/verify.log"), "ok\n").unwrap();
        std::fs::write(
            wt.join(".overmind/stages/plan.json"),
            "{\"stage\":\"plan\",\"status\":\"success\",\"summary\":\"plan ready\",\
             \"evidence\":[\"mapped acceptance criteria\"],\"next_action\":\"execute\",\
             \"follow_up_requests\":[],\"workpad_update\":{},\"error\":null}",
        )
        .unwrap();
        std::fs::write(
            wt.join(".overmind/stages/execute.json"),
            "{\"stage\":\"execute\",\"status\":\"success\",\"summary\":\"impl complete\",\
             \"evidence\":[\"changed-files: tracked.txt\",\"risk-notes: low\"],\
             \"next_action\":\"verify\",\"follow_up_requests\":[],\"workpad_update\":{},\
             \"error\":null}",
        )
        .unwrap();
        std::fs::write(
            wt.join(".overmind/stages/verify.json"),
            format!(
                "{{\"stage\":\"verify\",\"status\":\"success\",\"summary\":\"validation run\",\
                 \"evidence\":[\"verify-command: cargo test\",\"log: .overmind/logs/verify.log\"],\
                 \"next_action\":\"open PR\",\"follow_up_requests\":[{verify_followups}],\
                 \"workpad_update\":{{}},\"error\":null}}"
            ),
        )
        .unwrap();
    }

    /// Install a PATH-first `gh` shim (logs to OVERMIND_GH_LOG;
    /// `repo view` → slug/branch; `issue view --json title` → a title;
    /// `pr list --head` → empty unless OVERMIND_PR_EXISTS set, then a
    /// PR; `pr create` → log + emit a number/url) and a local bare
    /// remote so `git push -u origin <branch>` works offline. Returns
    /// (bin_dir TempDir, gh_log path) — keep the TempDir alive.
    fn install_pr_shims(repo: &std::path::Path) -> (tempfile::TempDir, std::path::PathBuf) {
        let bin = tempfile::tempdir().unwrap();
        let gh_log = bin.path().join("gh_calls.log");
        std::fs::write(&gh_log, "").unwrap();
        let gh = bin.path().join("gh");
        std::fs::write(
            &gh,
            "#!/usr/bin/env bash\nset -euo pipefail\necho \"gh $*\" >> \"$OVERMIND_GH_LOG\"\n\
             if [[ \"${1:-}\" == \"repo\" && \"${2:-}\" == \"view\" ]]; then\n\
             if [[ \"$*\" == *defaultBranchRef* ]]; then echo main; else echo Ciscodefran/overmind; fi; exit 0\n\
             fi\n\
             if [[ \"${1:-}\" == \"issue\" && \"${2:-}\" == \"view\" ]]; then echo \"Master-owned PR lifecycle\"; exit 0; fi\n\
             if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"list\" ]]; then\n\
             if [[ \"${OVERMIND_PR_EXISTS:-0}\" == \"1\" ]]; then echo '[{\"number\":424,\"url\":\"https://github.com/Ciscodefran/overmind/pull/424\"}]'; else echo '[]'; fi; exit 0\n\
             fi\n\
             if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi\n\
             exit 0\n",
        )
        .unwrap();
        let mut perm = std::fs::metadata(&gh).unwrap().permissions();
        use std::os::unix::fs::PermissionsExt;
        perm.set_mode(0o755);
        std::fs::set_permissions(&gh, perm).unwrap();
        // A local bare remote so `git push -u origin <branch>` is offline.
        let remote = bin.path().join("remote.git");
        Command::new("git")
            .args(["init", "-q", "--bare", remote.to_str().unwrap()])
            .status()
            .unwrap();
        git(repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        (bin, gh_log)
    }

    /// (state, store, lane_worktree, repo TempDir, lane base TempDir,
    /// bin-shim TempDir, gh_log). Mirrors #49 verify_real_worktree_fixture.
    async fn pr_fixture(
        verify_followups: &str,
    ) -> (
        StateStore,
        FakeWorkpadStore,
        std::path::PathBuf,
        tempfile::TempDir,
        tempfile::TempDir,
        tempfile::TempDir,
        std::path::PathBuf,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), PR_WF).unwrap();
        std::fs::write(repo.join("tracked.txt"), "orig\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        let (bin, gh_log) = install_pr_shims(repo);
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 50, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        stage_reviewable_artifacts(&lane.worktree_path, verify_followups);
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-50".into(),
            attempt_id: "job-50-1".into(),
            issue_number: 50,
            state: "reviewable".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-50".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(50, "## Overmind Workpad\nverifying")
            .await
            .unwrap();
        let wt = lane.worktree_path.clone();
        (state, store, wt, dir, base, bin, gh_log)
    }

    /// Serialises all calls that mutate the process PATH and any
    /// shim-control env vars (all shared across threads). `tokio::sync::Mutex`
    /// is async-aware and safe to hold across an `.await` point; it avoids
    /// the `clippy::await_holding_lock` lint that `std::sync::Mutex` would
    /// trigger. Each test holds the lock for the duration of `open_pr` so
    /// that PATH / OVERMIND_GH_LOG / shim-control vars are consistent.
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Run open_pr with the PATH shim active (so `gh`/`git push`
    /// resolve to the offline fixtures). `extra_env` is a list of
    /// `(key, Some(value))` / `(key, None)` pairs set/restored within
    /// the lock; use it for shim-control vars (OVERMIND_PR_EXISTS,
    /// OVERMIND_PR_BODY_OUT) that must not bleed between concurrent tests.
    /// Also restores `OVERMIND_GH_LOG` and `PATH` after the call.
    async fn run_open_pr_env(
        state: &StateStore,
        store: &FakeWorkpadStore,
        wt: &std::path::Path,
        bin: &tempfile::TempDir,
        gh_log: &std::path::Path,
        extra_env: &[(&str, Option<&str>)],
    ) -> Result<PrOutcome> {
        let _guard = ENV_LOCK.lock().await;
        let prev_path = std::env::var("PATH").unwrap_or_default();
        let prev_gh_log = std::env::var("OVERMIND_GH_LOG").ok();
        // Snapshot and set extra env vars within the lock.
        let prev_extras: Vec<(&str, Option<String>)> = extra_env
            .iter()
            .map(|(k, v)| {
                let prev = std::env::var(k).ok();
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
                (*k, prev)
            })
            .collect();
        std::env::set_var("PATH", format!("{}:{prev_path}", bin.path().display()));
        std::env::set_var("OVERMIND_GH_LOG", gh_log);
        let r = open_pr(50, wt, "Ciscodefran/overmind", "main", store, state).await;
        // Restore PATH and OVERMIND_GH_LOG.
        std::env::set_var("PATH", prev_path);
        match prev_gh_log {
            Some(v) => std::env::set_var("OVERMIND_GH_LOG", v),
            None => std::env::remove_var("OVERMIND_GH_LOG"),
        }
        // Restore extra env vars in reverse order.
        for (k, prev) in prev_extras.into_iter().rev() {
            match prev {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        r
    }

    /// Convenience wrapper: run_open_pr_env with no extra env vars.
    async fn run_open_pr(
        state: &StateStore,
        store: &FakeWorkpadStore,
        wt: &std::path::Path,
        bin: &tempfile::TempDir,
        gh_log: &std::path::Path,
    ) -> Result<PrOutcome> {
        run_open_pr_env(state, store, wt, bin, gh_log, &[]).await
    }

    #[tokio::test]
    async fn open_pr_no_claimed_job_is_an_error() {
        // D11: no claimed job -> loud Err, no side-effect.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("s.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let res = open_pr(
            909,
            dir.path(),
            "Ciscodefran/overmind",
            "main",
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "no claimed job must fail loudly");
        let msg = format!("{:#}", res.unwrap_err());
        assert!(msg.contains("claim-issue"), "points at claim-issue: {msg}");
    }

    #[tokio::test]
    async fn open_pr_not_reviewable_is_an_error_before_any_side_effect() {
        // D11: durable state != "reviewable" -> loud Err mentioning the
        // actual state + verify-issue; NO Workpad/state mutation, NO PR.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        state
            .set_job_state("job-50", "verifying", "verify", "2026-05-17T00:01:00Z")
            .await
            .unwrap();
        let res = run_open_pr(&state, &store, &wt, &bin, &gh_log).await;
        assert!(res.is_err(), "a non-reviewable job must fail loudly");
        let msg = format!("{:#}", res.unwrap_err());
        assert!(msg.contains("reviewable"), "names the precondition: {msg}");
        assert!(msg.contains("verifying"), "names the actual state: {msg}");
        // No PR attempt, no state change.
        assert!(
            !std::fs::read_to_string(&gh_log)
                .unwrap()
                .contains("pr create"),
            "no gh pr create before the precondition passes"
        );
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "verifying", "no premature transition");
        assert_eq!(row.pr_number, None, "no pr_number persisted");
    }

    #[tokio::test]
    async fn open_pr_blocking_follow_up_holds_blocked_and_opens_no_pr() {
        // D6 DEFENSIVE path: a blocking follow-up surfacing in
        // verify.json (the verify gate did not see it in this synthetic
        // fixture) -> BlockedByFollowUp, parent durable `blocked`,
        // Workpad `blocked`/blocking_dependency_unresolved, NO PR.
        let blocking = "{\"kind\":\"blocking\",\"title\":\"ship #99 first\",\"body\":\"hard dep\",\"labels\":[],\"blocks_current_job\":true}";
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture(blocking).await;
        let out = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("a blocking follow-up is an outcome, not an Err");
        assert_eq!(
            out,
            PrOutcome::BlockedByFollowUp(ReasonCode::BlockingDependencyUnresolved)
        );
        // NO PR created.
        assert!(
            !std::fs::read_to_string(&gh_log)
                .unwrap()
                .contains("pr create"),
            "a blocking follow-up opens NO PR"
        );
        // Durable parent state = blocked; NO pr_number.
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "blocked");
        assert_eq!(row.pr_number, None);
        // Workpad blocked + blocking_dependency_unresolved (existing code).
        let wp = store.find(50).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "blocking_dependency_unresolved");
    }

    #[tokio::test]
    async fn open_pr_durable_pr_number_short_circuits_to_already_open() {
        // D3 step 1: a durable pr_number -> AlreadyOpen with NO git/gh
        // at all (idempotent; the cheapest dup detection).
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        let rt = crate::state::RuntimeFields {
            worktree_path: row.worktree_path.clone(),
            container_id: row.container_id.clone(),
            stage_output_path: row.stage_output_path.clone(),
            branch_name: row.branch_name.clone(),
            pr_number: Some("123".into()),
            pr_url: Some("https://github.com/Ciscodefran/overmind/pull/123".into()),
            last_heartbeat_at: Some("2026-05-17T00:05:00Z".into()),
        };
        state.set_job_runtime("job-50", &rt).await.unwrap();
        let out = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("durable short-circuit is success");
        assert_eq!(
            out,
            PrOutcome::AlreadyOpen {
                number: "123".into(),
                url: "https://github.com/Ciscodefran/overmind/pull/123".into()
            }
        );
        // NO git/gh at all on the durable short-circuit.
        let log = std::fs::read_to_string(&gh_log).unwrap();
        assert!(
            !log.contains("pr create") && !log.contains("pr list"),
            "durable short-circuit does NO git/gh: {log}"
        );
        // Workpad ensured pr_opened (idempotent).
        let wp = store.find(50).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "pr_opened");
    }

    #[tokio::test]
    async fn open_pr_fresh_creates_and_persists_pr_opened() {
        // Happy-path integration: the real `gh pr create` (PATH shim ->
        // PR #777) is invoked; persist runs the FULL set_job_runtime
        // rebuild + set_job_state("pr_opened") + Workpad PrOpened.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let out = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("fresh open succeeds");
        match out {
            PrOutcome::Opened { number, url } => {
                // The PATH-shim `gh pr create` returns PR #777.
                assert_eq!(number, "777", "the created PR number from the gh shim");
                assert_eq!(
                    url, "https://github.com/Ciscodefran/overmind/pull/777",
                    "the created PR url from the gh shim"
                );
            }
            other => panic!("expected Opened, got {other:?}"),
        }
        // A real `gh pr create` was invoked, with --body-file.
        let log = std::fs::read_to_string(&gh_log).unwrap();
        assert!(log.contains("pr create"), "gh pr create invoked: {log}");
        assert!(log.contains("--body-file"), "used --body-file: {log}");
        assert!(
            log.contains("--head overmind/issue-50"),
            "explicit --head: {log}"
        );
        assert!(log.contains("--base main"), "explicit --base: {log}");
        // A real commit landed (HEAD advanced past the single seed).
        let commits = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "rev-list", "--count", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(
            commits.trim().parse::<u64>().unwrap() >= 2,
            "an overmind commit landed on top of the seed: {commits}"
        );
        // Durable: state=pr_opened, pr_number/pr_url Some, the #47/#48
        // runtime fields carried forward UNCHANGED (full-overwrite
        // footgun handled).
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened");
        assert_eq!(row.stage, "verify");
        assert!(row.pr_number.is_some(), "pr_number persisted");
        assert!(row.pr_url.is_some(), "pr_url persisted");
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref()),
            "worktree_path carried forward (not NULLed)"
        );
        assert_eq!(
            row.branch_name.as_deref(),
            Some("overmind/issue-50"),
            "branch_name carried forward (not NULLed)"
        );
        assert_eq!(
            row.stage_output_path.as_deref(),
            Some(".overmind/stages"),
            "stage_output_path carried forward (not NULLed)"
        );
        // Workpad pr_opened (AC2).
        let wp = store.find(50).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "pr_opened");
        assert_eq!(v["stage"], "verify");
    }

    #[tokio::test]
    async fn open_pr_idempotent_when_pr_number_already_persisted() {
        // Run once, then again: the SECOND run hits the D3 step-1
        // durable short-circuit (pr_number now Some) -> AlreadyOpen, no
        // second create. Task 4 MUTATES this in place to also assert the
        // gh log has exactly ONE `pr create` across both runs.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let _first = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("first open");
        let second = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("second open is idempotent");
        assert!(
            matches!(second, PrOutcome::AlreadyOpen { .. }),
            "second run -> AlreadyOpen (durable short-circuit), got {second:?}"
        );
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened", "still pr_opened after re-run");
        // Exactly ONE `gh pr create` across BOTH runs (the 2nd run hit
        // the durable short-circuit — D3 step 1 — and never created).
        let log = std::fs::read_to_string(&gh_log).unwrap();
        let creates = log.matches("pr create").count();
        assert_eq!(
            creates, 1,
            "exactly one gh pr create across two runs: {log}"
        );
    }

    #[tokio::test]
    async fn open_pr_preconditions_run_before_follow_up_classification() {
        // Ordering (D11 before D6): a not-reviewable job with a blocking
        // follow-up still fails the precondition FIRST (Err), it is NOT
        // reported as BlockedByFollowUp.
        let blocking = "{\"kind\":\"blocking\",\"title\":\"dep\",\"body\":\"x\",\"labels\":[],\"blocks_current_job\":true}";
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture(blocking).await;
        state
            .set_job_state("job-50", "executing", "execute", "2026-05-17T00:01:00Z")
            .await
            .unwrap();
        let res = run_open_pr(&state, &store, &wt, &bin, &gh_log).await;
        assert!(res.is_err(), "precondition fails before classification");
        let msg = format!("{:#}", res.unwrap_err());
        assert!(
            msg.contains("reviewable"),
            "the precondition, not the follow-up: {msg}"
        );
    }

    #[tokio::test]
    async fn open_pr_missing_worktree_dir_is_an_error() {
        // D11: claimed + reviewable but worktree_path points nowhere ->
        // loud Err naming run-lane; no side-effect.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("s.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let mut row = job_row();
        row.worktree_path = Some("/no/such/lane/worktree".into());
        state.claim_job(&row).await.unwrap();
        let res = open_pr(
            50,
            std::path::Path::new("/no/such/lane/worktree"),
            "Ciscodefran/overmind",
            "main",
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "missing worktree dir must fail loudly");
        let msg = format!("{:#}", res.unwrap_err());
        assert!(msg.contains("run-lane"), "points at run-lane: {msg}");
    }

    #[tokio::test]
    async fn write_pr_workpad_upserts_through_the_public_workpad_seam() {
        // The module-private write_pr_workpad mirrors the SHAPE of
        // plan_gate::write_workpad but is built ONLY on the PUBLIC
        // `workpad` API (WorkpadClaim + render_workpad_body +
        // WORKPAD_HEADING + the WorkpadStore find/create/update
        // contract) — NO plan_gate reach-in (D1: plan_gate.rs is
        // byte-UNCHANGED). Asserts the documented exactly-one contract:
        // find-None -> create; find-Some -> update (one comment, body
        // changed); the body starts with WORKPAD_HEADING; and a blocked
        // reason tuple is carried into the claim.
        let store = FakeWorkpadStore::new();
        let job = job_row(); // issue_number == 50

        // find returned None -> create exactly one Workpad.
        write_pr_workpad(&store, &job, WorkpadState::PrOpened, "verify", None)
            .await
            .expect("first write creates");
        assert_eq!(store.comment_count(50), 1, "exactly one Workpad created");
        let first = store.find(50).await.unwrap().unwrap();
        assert!(
            first.body.starts_with(WORKPAD_HEADING),
            "the rendered body starts with WORKPAD_HEADING"
        );
        let v1: serde_json::Value =
            serde_json::from_str(&extract_json_block(&first.body).unwrap()).unwrap();
        assert_eq!(v1["state"], "pr_opened");
        assert_eq!(v1["stage"], "verify");
        assert_eq!(v1["issue_number"], 50);
        assert!(
            v1.get("reason").is_none(),
            "no blocked block on a clean write"
        );

        // find returned Some -> UPDATE in place (still exactly one
        // comment, same id, body now reflects the blocked reason tuple).
        write_pr_workpad(
            &store,
            &job,
            WorkpadState::Blocked,
            "verify",
            Some((
                ReasonCode::BlockingDependencyUnresolved.as_str(),
                "a blocking follow-up request".to_string(),
                "Resolve the blocking dependency.".to_string(),
            )),
        )
        .await
        .expect("second write updates");
        assert_eq!(
            store.comment_count(50),
            1,
            "still exactly one Workpad (updated, not duplicated)"
        );
        let second = store.find(50).await.unwrap().unwrap();
        assert_eq!(
            second.id, first.id,
            "updated the SAME comment (exactly-one contract)"
        );
        assert!(second.body.starts_with(WORKPAD_HEADING));
        let v2: serde_json::Value =
            serde_json::from_str(&extract_json_block(&second.body).unwrap()).unwrap();
        assert_eq!(v2["state"], "blocked");
        assert_eq!(v2["reason"], "blocking_dependency_unresolved");
        assert_eq!(v2["offending"], "a blocking follow-up request");
        assert_eq!(v2["human_action"], "Resolve the blocking dependency.");
    }

    #[tokio::test]
    async fn open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second() {
        // D3 step 2 (AC6 layer 2): pr_number NOT persisted (a prior run
        // crashed after create) but `gh pr list --head` returns a PR ->
        // ADOPT it, persist, Workpad pr_opened, NEVER a 2nd create.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let out = run_open_pr_env(
            &state,
            &store,
            &wt,
            &bin,
            &gh_log,
            &[("OVERMIND_PR_EXISTS", Some("1"))],
        )
        .await;
        let out = out.expect("adopt is success");
        assert_eq!(
            out,
            PrOutcome::AlreadyOpen {
                number: "424".into(),
                url: "https://github.com/Ciscodefran/overmind/pull/424".into()
            },
            "adopted the existing PR #424 from gh pr list"
        );
        let log = std::fs::read_to_string(&gh_log).unwrap();
        assert!(log.contains("pr list"), "gh pr list ran: {log}");
        assert!(
            !log.contains("pr create"),
            "adopt path NEVER runs gh pr create: {log}"
        );
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened");
        assert_eq!(row.pr_number.as_deref(), Some("424"));
        assert_eq!(
            row.pr_url.as_deref(),
            Some("https://github.com/Ciscodefran/overmind/pull/424")
        );
        let wp = store.find(50).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "pr_opened");
    }

    #[tokio::test]
    async fn open_pr_commits_using_the_draft_commit_message_and_pushes() {
        // D4 steps 1-3: git add -A excludes .overmind (per-worktree
        // exclude), commits with pr/commit_message.md, pushes to the
        // offline bare remote (origin now has the branch).
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("open ok");
        // The commit's subject is the draft commit message's first line.
        let subj = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "log", "-1", "--pretty=%s"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(
            subj.contains("Issue 50: execute — worktree change + draft PR artifacts"),
            "commit used pr/commit_message.md: {subj}"
        );
        // .overmind/ is NOT in the commit (per-worktree exclude).
        let files = String::from_utf8(
            Command::new("git")
                .args([
                    "-C",
                    wt.to_str().unwrap(),
                    "show",
                    "--name-only",
                    "--pretty=format:",
                    "HEAD",
                ])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(
            files.contains("tracked.txt"),
            "tracked change committed: {files}"
        );
        assert!(
            !files.contains(".overmind"),
            "the artifact dir is NOT committed: {files}"
        );
        // The branch was pushed to the offline bare remote.
        let remote_branches = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "branch", "-r"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(
            remote_branches.contains("origin/overmind/issue-50"),
            "branch pushed to origin: {remote_branches}"
        );
    }

    #[tokio::test]
    async fn open_pr_re_run_after_create_skips_the_commit_and_does_not_create_again() {
        // D4 step 2 idempotency + D3 step 2 adopt (partial-failure
        // recovery): exercises the D4 empty-porcelain SKIP branch + the
        // gh-list adopt path in a single realistic scenario.
        //
        // Scenario: first run succeeds (commit + push + pr create +
        // persist). Then a simulated crash-after-create-before-persist
        // clears durable pr_number/pr_url (-> None) and resets state ->
        // "reviewable". The second run must therefore BYPASS the D3
        // step-1 short-circuit (pr_number None) AND the reviewable
        // precondition (state == reviewable again), reach D4 step 2 with
        // an EMPTY porcelain (nothing new to stage), find the existing PR
        // via gh pr list (gh shim OVERMIND_PR_EXISTS=1), and return
        // AlreadyOpen WITHOUT creating a second commit or a second PR.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;

        // ---- Step 1: first run -> real commit + push + gh pr create + persist ----
        run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("first open succeeds");

        // ---- Step 2: simulate crash-after-create-before-persist ----
        // Durably clear pr_number/pr_url (-> None) via a FULL
        // set_job_runtime rebuild, carrying all other fields forward.
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        let rt = crate::state::RuntimeFields {
            worktree_path: row.worktree_path.clone(),
            container_id: row.container_id.clone(),
            stage_output_path: row.stage_output_path.clone(),
            branch_name: row.branch_name.clone(),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some(now()),
        };
        state.set_job_runtime("job-50", &rt).await.unwrap();
        // Reset durable state -> "reviewable" so neither the D3-step-1
        // short-circuit (pr_number None now) NOR the reviewable
        // precondition Err fires on the 2nd run.
        state
            .set_job_state("job-50", "reviewable", "verify", &now())
            .await
            .unwrap();

        // Capture commit count BEFORE the 2nd run.
        let commits_before = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "rev-list", "--count", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap();

        // ---- Step 3: second run with OVERMIND_PR_EXISTS=1 ----
        // The gh shim's `pr list --head` returns the existing PR #424 so
        // the adopt path fires; gh pr create must NOT be called again.
        let second = run_open_pr_env(
            &state,
            &store,
            &wt,
            &bin,
            &gh_log,
            &[("OVERMIND_PR_EXISTS", Some("1"))],
        )
        .await
        .expect("second run (adopt) is success");

        // ---- Assertions ----
        // D3 step 2 adopt: AlreadyOpen with the adopted PR's number/url.
        assert_eq!(
            second,
            PrOutcome::AlreadyOpen {
                number: "424".into(),
                url: "https://github.com/Ciscodefran/overmind/pull/424".into()
            },
            "2nd run adopts via gh pr list, got {second:?}"
        );

        // D4 else skip branch ran: commit count is UNCHANGED (empty
        // porcelain + lane_commits > 0 -> no new commit).
        let commits_after = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "rev-list", "--count", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap();
        assert_eq!(
            commits_before, commits_after,
            "D4 else skip: no second commit on the 2nd run"
        );

        // Exactly ONE gh pr create across BOTH runs.
        let log = std::fs::read_to_string(&gh_log).unwrap();
        let creates = log.matches("pr create").count();
        assert_eq!(
            creates, 1,
            "exactly one gh pr create across both runs (adopt not create): {log}"
        );

        // Durable state = pr_opened after the adopt.
        let row2 = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row2.state, "pr_opened", "state -> pr_opened after adopt");
    }

    #[test]
    fn first_pr_from_list_parses_a_present_pr_and_tolerates_empty() {
        assert_eq!(first_pr_from_list("[]"), None, "empty list -> None");
        assert_eq!(first_pr_from_list("not json"), None, "garbage -> None");
        assert_eq!(
            first_pr_from_list("[{\"number\":424,\"url\":\"https://github.com/o/r/pull/424\"}]"),
            Some((
                "424".to_string(),
                "https://github.com/o/r/pull/424".to_string()
            )),
            "numeric number"
        );
        assert_eq!(
            first_pr_from_list("[{\"number\":\"77\",\"url\":\"https://x/pull/77\"}]"),
            Some(("77".to_string(), "https://x/pull/77".to_string())),
            "string number tolerated"
        );
    }

    #[tokio::test]
    async fn open_pr_body_file_contains_all_eight_sections() {
        // The composed body written to --body-file has the 8 frozen
        // sections (the integration-side AC3 pin; compose_pr_body is
        // unit-pinned in Task 2). Capture the body via a gh shim that
        // copies --body-file aside.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let saved = bin.path().join("captured_body.md");
        // Re-point the gh shim's `pr create` arm to also copy the body.
        let gh = bin.path().join("gh");
        let mut s = std::fs::read_to_string(&gh).unwrap();
        s = s.replace(
            "if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi",
            "if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then for ((k=1;k<=$#;k++)); do if [[ \"${!k}\" == \"--body-file\" ]]; then n=$((k+1)); cp \"${!n}\" \"$OVERMIND_PR_BODY_OUT\"; fi; done; echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi",
        );
        std::fs::write(&gh, s).unwrap();
        run_open_pr_env(
            &state,
            &store,
            &wt,
            &bin,
            &gh_log,
            &[("OVERMIND_PR_BODY_OUT", Some(saved.to_str().unwrap()))],
        )
        .await
        .expect("open ok");
        let body = std::fs::read_to_string(&saved).expect("body captured");
        for h in [
            "## Issue",
            "## Plan",
            "## Changes",
            "## Verification",
            "## Smoke Test",
            "## Risk",
            "## Follow-ups",
            "## Overmind Evidence",
        ] {
            assert!(body.contains(h), "PR body missing {h}: {body}");
        }
        assert!(
            body.contains("Closes #50"),
            "issue linkage in the real body"
        );
        assert!(
            body.contains("- issue number: 50"),
            "Smoke Test minimum field present in the real body"
        );
    }

    #[tokio::test]
    async fn open_pr_non_blocking_follow_up_continues_to_pr_and_links_it() {
        // D6 (c): a NON-blocking follow-up does NOT block; the PR is
        // created and the follow-up is rendered in `## Follow-ups`.
        let nb = "{\"kind\":\"non_blocking\",\"title\":\"Add metrics\",\"body\":\"later\",\"labels\":[\"enhancement\"],\"blocks_current_job\":false}";
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture(nb).await;
        let saved = bin.path().join("captured_body2.md");
        let gh = bin.path().join("gh");
        let mut s = std::fs::read_to_string(&gh).unwrap();
        s = s.replace(
            "if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi",
            "if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then for ((k=1;k<=$#;k++)); do if [[ \"${!k}\" == \"--body-file\" ]]; then n=$((k+1)); cp \"${!n}\" \"$OVERMIND_PR_BODY_OUT\"; fi; done; echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi",
        );
        std::fs::write(&gh, s).unwrap();
        let out = run_open_pr_env(
            &state,
            &store,
            &wt,
            &bin,
            &gh_log,
            &[("OVERMIND_PR_BODY_OUT", Some(saved.to_str().unwrap()))],
        )
        .await
        .expect("non-blocking continues to PR");
        assert!(matches!(out, PrOutcome::Opened { .. }), "got {out:?}");
        let body = std::fs::read_to_string(&saved).unwrap();
        assert!(
            body.contains("- [non_blocking] Add metrics — later (labels: enhancement)"),
            "non-blocking follow-up linked in the PR body: {body}"
        );
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(
            row.state, "pr_opened",
            "non-blocking -> PR opened, not blocked"
        );
    }
}
