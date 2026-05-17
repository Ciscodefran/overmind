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

use anyhow::Result;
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

    b
}

/// `open_pr` stub — Task 3 fills in the full implementation. Returns a
/// deterministic placeholder so the module compiles.
pub async fn open_pr(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<PrOutcome> {
    // Suppress unused-variable warnings on the stub parameters.
    let _ = (
        issue_number,
        worktree_path,
        repo,
        default_branch,
        store,
        state,
    );
    // Suppress unused-import warnings for symbols imported but not yet
    // used by the stub body (Task 3 will reference them).
    let _: Option<&dyn WorkpadStore> = None;
    let _: Option<&StateStore> = None;
    let _: Option<&JobRow> = None;
    let _: Option<WorkpadState> = None;
    let _: Option<WorkpadClaim> = None;
    let _: Option<BlockedInfo> = None;
    let _render: fn(&WorkpadClaim) -> String = render_workpad_body;
    let _heading: &str = WORKPAD_HEADING;
    anyhow::bail!("open_pr: not yet implemented (Task 3)")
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
}
