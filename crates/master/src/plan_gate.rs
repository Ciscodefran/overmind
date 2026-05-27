//! Stage Runner + Plan Gate — Issue #46.
//!
//! `StageRunner` is the provider-agnostic seam that executes one
//! rendered Stage Spec and yields a `StageOutput`. `LocalStageRunner`
//! runs a `shell` stage as a local subprocess and reads the
//! agent-written `.overmind/stages/plan.json` for agent runners (the
//! agent/container spawn itself is #47). `gate_plan` maps a
//! `StageOutput` to a `GateOutcome` (Proceed / Pending / Blocked /
//! Failed) using only `status` + the Reason Code and the stage id
//! `plan` — never the runner provider. `run_plan_stage` ties it to the
//! Workpad (`planning` then the outcome) and the durable jobs row,
//! reusing #45's workflow/workpad/state seams.

#[allow(unused_imports)]
// parse_stage_output/StageError are consumed by Task 4's runner code in this same module.
use crate::stage::{
    parse_stage_output, ReasonCode, ReasonKind, StageError, StageId, StageOutput, StageStatus,
};

use crate::follow_up_validation::validate_all_follow_up_requests;

/// The Plan Gate decision. Derived ONLY from the Stage Output's
/// `status` + Reason Code (and the blocking-follow-up override) and the
/// stage id `plan` — never from the runner provider, never from prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateOutcome {
    /// `success` and no blocking follow-up → advance toward Execute.
    Proceed,
    /// An ambiguity/choice stop condition → human decision needed.
    Pending(ReasonCode),
    /// An unsafe/unsatisfiable stop condition or a blocking follow-up.
    Blocked(ReasonCode),
    /// Absent/schema-invalid artifact or a status/code contract
    /// violation → fail closed (no forward transition).
    Failed(ReasonCode),
}

impl GateOutcome {
    /// The Workpad State this outcome maps to. `Proceed` enters
    /// `planning` (the Plan stage ran and the gate said go on).
    pub fn workpad_state(&self) -> &'static str {
        match self {
            GateOutcome::Proceed => "planning",
            GateOutcome::Pending(_) => "pending",
            GateOutcome::Blocked(_) => "blocked",
            GateOutcome::Failed(_) => "failed",
        }
    }

    /// The Reason Code wire string for the Workpad, or `None` when
    /// proceeding (no reason on a clean advance).
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            GateOutcome::Proceed => None,
            GateOutcome::Pending(c) | GateOutcome::Blocked(c) | GateOutcome::Failed(c) => {
                Some(c.as_str())
            }
        }
    }
}

/// Pure Stage Gate: map a parsed Stage Output to a `GateOutcome`. No
/// I/O. The only decision authority for a stage. `expected` is the
/// stage id this artifact must carry (Rule 1) — the ONLY thing that
/// varies between the Plan and Execute gates; Rules 2–5 are identical.
///
/// Rules (fail closed):
/// 1. The artifact must be for `expected` (`stage == expected`); else
///    `Failed(invalid_stage_output)` — a misrouted artifact (e.g. a
///    Plan artifact fed to the Execute gate, or vice versa) is never
///    silently accepted.
/// 2. A `blocking` follow-up OR any `blocks_current_job` follow-up
///    forces `Blocked(blocking_dependency_unresolved)` regardless of
///    `status` — a blocking dependency is unresolved by definition.
/// 3. `success` requires `error == null`; else contract violation.
/// 4. `pending`/`blocked` require `error` present AND `error.code`'s
///    `kind()` to match the status family; else contract violation.
/// 5. `failed` requires `error` present; its code is reported as-is.
///
/// Any contract violation → `Failed(invalid_stage_output)`.
pub fn gate_stage(expected: StageId, o: &StageOutput) -> GateOutcome {
    // Rule 1: id-based validation (never provider-based). The ONLY
    // stage-specific rule — parameterized by `expected`.
    if o.stage != expected {
        return GateOutcome::Failed(ReasonCode::InvalidStageOutput);
    }
    // Rule 2: a blocking follow-up overrides everything.
    if o.follow_up_requests
        .iter()
        .any(|f| f.kind == crate::stage::FollowUpKind::Blocking || f.blocks_current_job)
    {
        return GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved);
    }
    match o.status {
        StageStatus::Success => {
            // Rule 3: success must carry no error.
            if o.error.is_some() {
                GateOutcome::Failed(ReasonCode::InvalidStageOutput)
            } else {
                GateOutcome::Proceed
            }
        }
        StageStatus::Pending => match &o.error {
            // Rule 4: pending requires a pending-family code.
            Some(e) if e.code.kind() == ReasonKind::Pending => GateOutcome::Pending(e.code),
            _ => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
        StageStatus::Blocked => match &o.error {
            // Rule 4: blocked requires a blocked-family code.
            Some(e) if e.code.kind() == ReasonKind::Blocked => GateOutcome::Blocked(e.code),
            _ => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
        StageStatus::Failed => match &o.error {
            // Rule 5: failed reports its own code as-is.
            Some(e) => GateOutcome::Failed(e.code),
            None => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
    }
}

/// The Plan-stage Gate. Wraps the shared `gate_stage` body with a
/// (#86) pre-validation pass over `follow_up_requests` so a malformed
/// follow-up is rejected as `Failed(invalid_follow_up_request)` BEFORE
/// the shared body's existing Rule 2 (blocking-follow-up override)
/// fires. The validator runs ONLY in the Plan Gate — `gate_execute`
/// and `gate_verify` delegate to the same shared `gate_stage` body
/// unchanged. The pure gate is the decision authority; the typed
/// sub-reason wire string is re-derived in `run_plan_stage` for the
/// `BlockedInfo.offending` text (the pure gate returns a single closed
/// code).
pub fn gate_plan(o: &StageOutput) -> GateOutcome {
    if validate_all_follow_up_requests(&o.follow_up_requests).is_err() {
        return GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest);
    }
    gate_stage(StageId::Plan, o)
}

/// The Execute Gate: `gate_stage` specialized to the `execute` stage
/// (D1, Issue #48). Same Rules 2–5 as the Plan Gate; Rule 1 requires
/// the artifact to be `stage: "execute"`. The Execute stage's only
/// decision authority — never the runner provider, never the container
/// exit code.
pub fn gate_execute(o: &StageOutput) -> GateOutcome {
    gate_stage(StageId::Execute, o)
}

/// The Verify Gate: `gate_stage` specialized to the `verify` stage (D1,
/// Issue #49). Same Rules 2–5 as the Plan/Execute Gate; Rule 1 requires
/// the artifact to be `stage: "verify"`. The Verify stage's only gate
/// decision authority — never the runner provider, never the container
/// exit code. The master's additional evidence validation lives in the
/// separate `final_transition_check` (invoked only when this returns
/// `Proceed`); `gate_stage` itself is NOT extended for #49 (it stays a
/// pure 5-rule function shared by all three stages).
pub fn gate_verify(o: &StageOutput) -> GateOutcome {
    gate_stage(StageId::Verify, o)
}

use crate::workflow::{RenderedStage, Runner};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The artifact sub-dirs under the resolved artifact-root. #46 kept
/// `.overmind/` hard-coded; #47 (D3) parameterizes the root so the
/// workflow `artifact_dir` override is honored. The default root stays
/// `.overmind` (see `LocalStageRunner::new`), so every #46 test is
/// unchanged.
const STAGES_SUBDIR: &str = "stages";
const LOGS_SUBDIR: &str = "logs";
/// The default Artifact Dir when the runner is built via `new` (the
/// `.overmind` literal, matching #46 behaviour and the workflow
/// `artifact_dir` default).
const DEFAULT_ARTIFACT_DIR: &str = ".overmind";

/// Documented natural-language sentinels. FALLBACK DIAGNOSTIC ONLY:
/// scanned only when the structured artifact is absent/unparseable, and
/// only to enrich the `invalid_stage_output` message. They never
/// produce a `success`/`pending`/`blocked` transition.
const SENTINELS: [&str; 3] = [
    "OVERMIND_STAGE_BLOCKED:",
    "OVERMIND_STAGE_PENDING:",
    "OVERMIND_STAGE_FAILED:",
];

/// The fixed framing prefix the fallback sentinel hint is wrapped in.
/// A test pins this exact string so the fallback-diagnostic path is
/// asserted, not an incidental substring of the sentinel text.
const SENTINEL_HINT_FRAMING: &str = "log sentinel: ";

/// The provider-agnostic Stage Runner seam. Executes one rendered Stage
/// Spec and yields a `StageOutput`. `Err` is reserved for genuine
/// infrastructure failure (cannot create the work dir, cannot spawn the
/// subprocess at all); a missing/invalid artifact is NOT an `Err` — it
/// is a `failed`/`invalid_stage_output` `StageOutput` (fail closed).
#[async_trait::async_trait]
pub trait StageRunner: Send + Sync {
    async fn run_stage(&self, stage_id: &str, stage: &RenderedStage) -> Result<StageOutput>;
}

/// Build a `failed`/`invalid_stage_output` Stage Output. The single
/// place the fail-closed default is constructed.
fn invalid_stage_output(message: impl Into<String>) -> StageOutput {
    StageOutput {
        stage: crate::stage::StageId::Plan,
        status: StageStatus::Failed,
        summary: "stage produced no valid structured output".into(),
        evidence: vec![],
        next_action: "inspect .overmind/logs and the stage command".into(),
        follow_up_requests: vec![],
        workpad_update: serde_json::Value::Null,
        error: Some(StageError {
            code: crate::stage::ReasonCode::InvalidStageOutput,
            message: message.into(),
        }),
    }
}

/// Scan a log for the first documented sentinel line. FALLBACK ONLY:
/// the caller uses this purely to enrich the diagnostic message — it
/// never changes the outcome away from `invalid_stage_output`.
fn sentinel_hint(log: &str) -> Option<String> {
    for line in log.lines() {
        let t = line.trim();
        if SENTINELS.iter().any(|s| t.starts_with(s)) {
            return Some(t.to_string());
        }
    }
    None
}

/// Read + parse `<artifact_root>/stages/<stage>.json` under `workdir`.
/// Absent, unreadable, or schema-invalid → `invalid_stage_output` (the
/// log, if any, is scanned for a sentinel purely to enrich the
/// message). `artifact_root` is relative to `workdir` (e.g. `.overmind`
/// or the workflow override) — the single place the parameterized root
/// is joined for reads.
fn read_artifact(workdir: &Path, artifact_root: &str, stage_id: &str) -> StageOutput {
    let artifact = workdir
        .join(artifact_root)
        .join(STAGES_SUBDIR)
        .join(format!("{stage_id}.json"));
    let log_path = workdir
        .join(artifact_root)
        .join(LOGS_SUBDIR)
        .join(format!("{stage_id}.log"));
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    let hint = || match sentinel_hint(&log) {
        Some(s) => format!(" ({SENTINEL_HINT_FRAMING}{s})"),
        None => String::new(),
    };
    let text = match std::fs::read_to_string(&artifact) {
        Ok(t) => t,
        Err(e) => {
            return invalid_stage_output(format!(
                "no readable {} ({e}){}",
                artifact.display(),
                hint()
            ))
        }
    };
    match parse_stage_output(&text) {
        Ok(o) => o,
        Err(e) => invalid_stage_output(format!(
            "{} is not a valid Stage Output: {e}{}",
            artifact.display(),
            hint()
        )),
    }
}

/// Production Stage Runner. A `shell` stage is run as a local
/// subprocess in `workdir` (it is responsible for producing
/// `<artifact_root>/stages/<stage>.json`); its combined stdout+stderr
/// is captured to `<artifact_root>/logs/<stage>.log`, where
/// `artifact_root` defaults to `.overmind` (#46) or the workflow
/// `artifact_dir` override (#47 D3). For agent runners
/// (`claude`/`codex`/`gemini`) #46 only READS an already-present
/// artifact — spawning the agent/container is #47. Either way the
/// runner is provider-agnostic: it never branches on the provider to
/// decide the outcome, only on shell-vs-agent for *how it obtains* the
/// artifact.
pub struct LocalStageRunner {
    workdir: PathBuf,
    /// The Artifact Dir relative to `workdir` (e.g. `.overmind` or the
    /// workflow `artifact_dir` override). #47 D3: the lane builds this
    /// from the resolved manifest dir; `new` keeps the `.overmind`
    /// default so every #46 test stays green unchanged.
    artifact_root: String,
}

impl LocalStageRunner {
    /// #46-compatible constructor: defaults the Artifact Dir to
    /// `.overmind` (behaviour unchanged from #46).
    pub fn new(workdir: PathBuf) -> Self {
        Self {
            workdir,
            artifact_root: DEFAULT_ARTIFACT_DIR.to_string(),
        }
    }

    /// #47 D3: build a runner rooted at a resolved Artifact Dir (the
    /// workflow `artifact_dir` override, or `.overmind`). The lane uses
    /// this with the worktree path + `manifest.artifact_dir_resolved()`.
    pub fn with_artifact_dir(workdir: PathBuf, artifact_dir: &str) -> Self {
        Self {
            workdir,
            artifact_root: artifact_dir.to_string(),
        }
    }
}

#[async_trait::async_trait]
impl StageRunner for LocalStageRunner {
    async fn run_stage(&self, stage_id: &str, stage: &RenderedStage) -> Result<StageOutput> {
        let workdir = self.workdir.clone();
        let stage_id = stage_id.to_string();
        let runner = stage.runner;
        let rendered = stage.rendered.clone();
        let artifact_root = self.artifact_root.clone();
        tokio::task::spawn_blocking(move || -> Result<StageOutput> {
            // Only the log dir is pre-created; a shell stage owns
            // creating its own artifact stages dir.
            let log_dir = workdir.join(std::path::Path::new(&artifact_root).join(LOGS_SUBDIR));
            std::fs::create_dir_all(&log_dir)
                .with_context(|| format!("creating {} under work dir", log_dir.display()))?;
            let log_path = log_dir.join(format!("{stage_id}.log"));
            match runner {
                Runner::Shell => {
                    let cmd = rendered.unwrap_or_default();
                    // Run the stage command in the work dir; capture
                    // combined output to the stage log. A non-zero exit
                    // is NOT an Err — the gate fails closed via the
                    // (absent) artifact + the captured log.
                    let out = std::process::Command::new("sh")
                        .arg("-c")
                        .arg(&cmd)
                        .current_dir(&workdir)
                        .output()
                        .with_context(|| format!("spawning shell stage `{cmd}`"))?;
                    let mut log = Vec::new();
                    log.extend_from_slice(&out.stdout);
                    log.extend_from_slice(&out.stderr);
                    std::fs::write(&log_path, &log)
                        .with_context(|| format!("writing {}", log_path.display()))?;
                    let parsed = read_artifact(&workdir, &artifact_root, &stage_id);
                    // If the command failed AND no valid artifact, make
                    // the non-zero exit visible in the diagnostic (still
                    // invalid_stage_output — fallback enrichment only).
                    if !out.status.success() && parsed.status == StageStatus::Failed {
                        let code = out.status.code().unwrap_or(-1);
                        // Preserve the sentinel-enriched diagnostic
                        // read_artifact already built (fallback hint);
                        // the non-zero exit only PREPENDS context, it
                        // never changes the outcome.
                        let enriched = parsed
                            .error
                            .as_ref()
                            .map(|e| e.message.clone())
                            .unwrap_or_default();
                        return Ok(invalid_stage_output(format!(
                            "shell stage exited {code}; see {}; {enriched}",
                            log_path.display()
                        )));
                    }
                    Ok(parsed)
                }
                Runner::Claude | Runner::Codex | Runner::Gemini => {
                    // #46 boundary: the agent/container that produces the
                    // artifact is #47's LaneContainer. Here we only read
                    // the artifact it is expected to have left. Ensure
                    // the log file exists so read_artifact's sentinel
                    // scan is uniform.
                    if !log_path.exists() {
                        std::fs::write(&log_path, b"")
                            .with_context(|| format!("touching {}", log_path.display()))?;
                    }
                    Ok(read_artifact(&workdir, &artifact_root, &stage_id))
                }
                Runner::Master => {
                    // Phase 2f (#153) AC1: Master-runner stages (currently
                    // only `merge`) are executed in-process by the master
                    // via `master_merge_stage::try_drain_one`. They never
                    // enter the LocalStageRunner / lane-dispatch path; the
                    // dispatcher in `dispatch.rs` skips them before any
                    // lease acquisition. Reaching this arm means a wiring
                    // bug — fail loudly rather than silently degrade.
                    anyhow::bail!(
                        "stage `{stage_id}` declared runner: master; \
                         master-runner stages are executed by the master, \
                         not by LocalStageRunner (see master_merge_stage)"
                    );
                }
            }
        })
        .await
        .context("spawn_blocking run_stage")?
    }
}

/// In-memory `StageRunner` for tests: returns an injected `StageOutput`
/// and never touches the filesystem or spawns anything.
#[cfg(test)]
pub struct FakeStageRunner {
    out: StageOutput,
}

#[cfg(test)]
impl FakeStageRunner {
    pub fn new(out: StageOutput) -> Self {
        Self { out }
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl StageRunner for FakeStageRunner {
    async fn run_stage(&self, _stage_id: &str, _stage: &RenderedStage) -> Result<StageOutput> {
        Ok(self.out.clone())
    }
}

use crate::state::StateStore;
use crate::workflow::{self, RenderVars, WorkflowError};
use crate::workpad::{
    render_workpad_body, BlockedInfo, WorkpadClaim, WorkpadState, WorkpadStore, WORKPAD_HEADING,
};

fn now() -> String {
    // Millis to match the crate's other RFC3339 producers
    // (protocol.rs / submit.rs / claim.rs) so durable timestamps are
    // uniform.
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A short human action line for the Workpad summary on a non-proceed
/// outcome. Derived only from the typed reason code (never from prose).
/// `stage` is the stage id string ("plan", "execute", …) used to
/// parameterize the Failed arm's log reference. The Proceed arm for
/// `stage=="plan"` is byte-identical to the original string (preserving
/// the existing green `orchestration_tests`).
fn human_action(g: &GateOutcome, stage: &str) -> String {
    match g {
        GateOutcome::Proceed => {
            if stage == "plan" {
                "Plan accepted; advancing toward Execute.".to_string()
            } else {
                format!("{stage} stage accepted; advancing.")
            }
        }
        GateOutcome::Pending(c) => {
            if stage == "plan" {
                format!(
                    "Human decision required (reason `{}`): resolve and re-run the plan stage.",
                    c.as_str()
                )
            } else {
                format!(
                    "Human decision required (reason `{}`): resolve and re-run the {stage} stage.",
                    c.as_str()
                )
            }
        }
        GateOutcome::Blocked(c) => format!(
            "Blocked (reason `{}`): resolve the blocking condition before this issue can proceed.",
            c.as_str()
        ),
        GateOutcome::Failed(c) => {
            if stage == "plan" {
                format!(
                    "Plan stage produced no valid Stage Output (reason `{}`): inspect .overmind/logs/plan.log.",
                    c.as_str()
                )
            } else {
                format!(
                    "{stage} stage produced no valid Stage Output (reason `{}`): inspect .overmind/logs/{stage}.log.",
                    c.as_str()
                )
            }
        }
    }
}

/// Write (find-or-update) the single Workpad with `body`. Mirrors the
/// #45 claim upsert: update if one exists, else create — guarantees
/// exactly one Workpad per issue.
async fn upsert_workpad(store: &dyn WorkpadStore, issue: u64, body: &str) -> Result<String> {
    match store.find(issue).await.context("finding Workpad")? {
        Some(existing) => {
            store
                .update(issue, &existing.id, body)
                .await
                .context("updating Workpad")?;
            Ok(existing.id)
        }
        None => {
            let c = store
                .create(issue, body)
                .await
                .context("creating Workpad")?;
            Ok(c.id)
        }
    }
}

/// Render + write the Workpad for `state`/`stage`, carrying the reason
/// code (and human action) when the outcome is not a clean proceed,
/// and the (#86) non-blocking follow-up carry-forward evidence when
/// the gate proceeded with a non-empty validated set.
///
/// `non_blocking_follow_ups` semantics (gemini G1 fix):
/// - `Some(v)` — SET the field to `v` (overwrite). The Plan Gate's
///   outcome write uses this with the newly-validated carry-forward set.
/// - `None` — PRESERVE the prior Workpad's field. Every NON-Plan-Gate
///   write (Execute/Verify lifecycle, PR lifecycle) uses this so the
///   evidence remains durable across the job lifecycle — #87 will read
///   it from the eventual Workpad regardless of which stage last wrote.
#[allow(clippy::too_many_arguments)]
async fn write_workpad(
    store: &dyn WorkpadStore,
    job: &crate::state::JobRow,
    state: WorkpadState,
    stage: &str,
    reason: Option<(&str, String, String)>,
    // (#86) gemini-G1 preservation semantics:
    // - Some(v) — SET; Plan Gate outcome write uses this.
    // - None    — PRESERVE prior; Execute/Verify writes use this.
    non_blocking_follow_ups: Option<Vec<crate::follow_up_validation::NonBlockingFollowUpEvidence>>,
    // (#87) Same semantics for the richer carry-forward.
    follow_up_evidence: Option<Vec<crate::follow_up_validation::FollowUpEvidence>>,
    // (#87) Same semantics for the created-follow-ups record.
    created_follow_ups: Option<Vec<crate::follow_up_issue_creation::CreatedFollowUp>>,
    // (#90) Same semantics for the held-follow-ups record.
    held_follow_ups: Option<Vec<crate::follow_up_issue_creation::HeldFollowUp>>,
    // (#89) Same semantics for the dry-run audit (an Option<…>, so the
    // outer `Option<Option<_>>` distinguishes "preserve the prior" from
    // "set to None" — the latter is unused by Phase-2 callers but kept
    // explicit for parity with the other carry-forwards).
    dry_run_audit: Option<Option<crate::auto_merge_dry_run::DryRunAudit>>,
) -> Result<()> {
    // (gemini G2) Collapse what was four sequential `store.find +
    // parse` round-trips (one per preservation helper) into ONE read
    // when ANY arg is `None`. The typical Execute/Verify lifecycle
    // write passes `None, None, None, None, None` (preserve all five) —
    // that path now runs exactly ONE `store.find` instead of five.
    let need_read = non_blocking_follow_ups.is_none()
        || follow_up_evidence.is_none()
        || created_follow_ups.is_none()
        || held_follow_ups.is_none()
        || dry_run_audit.is_none();
    let prior = if need_read {
        preserved_carry_forwards(store, job.issue_number as u64).await?
    } else {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), None)
    };
    let non_blocking_follow_ups = non_blocking_follow_ups.unwrap_or(prior.0);
    let follow_up_evidence = follow_up_evidence.unwrap_or(prior.1);
    let created_follow_ups = created_follow_ups.unwrap_or(prior.2);
    let held_follow_ups = held_follow_ups.unwrap_or(prior.3);
    let dry_run_audit = dry_run_audit.unwrap_or(prior.4);
    let claim = WorkpadClaim {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: job.issue_number as u64,
        state,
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
        non_blocking_follow_ups,
        follow_up_evidence,
        created_follow_ups,
        held_follow_ups,
        // (#89) write_workpad currently never sets a dry_run_audit —
        // the master-side dry-run-merge CLI verb writes the audit
        // directly via the orchestrator (Task 4). PRESERVE the prior
        // value via the dry_run_audit arg + preservation tuple.
        dry_run_audit,
    };
    let body = render_workpad_body(&claim);
    debug_assert!(body.starts_with(WORKPAD_HEADING));
    upsert_workpad(store, job.issue_number as u64, &body).await?;
    Ok(())
}

/// (gemini G2 collapse — replaces the three former `preserved_*`
/// helpers from #86 G1 + #87; extended to a 4-tuple in #90; extended
/// to a 5-tuple in #89.) Read the parent Workpad ONCE and return the
/// five carry-forward values as a single 5-tuple
/// `(non_blocking_follow_ups, follow_up_evidence, created_follow_ups,
/// held_follow_ups, dry_run_audit)`. The Execute/Verify/PR-Lifecycle
/// lifecycle pattern passes `None` for all five preservation args;
/// this helper turns that into a SINGLE `store.find + parse`
/// round-trip instead of five.
///
/// Returns `(vec![], vec![], vec![], vec![], None)` when no Workpad
/// exists or the JSON block can't be parsed (e.g., a pre-#86 / pre-#87
/// body without the fields). Preserves the #86 G1 fail-soft semantics —
/// a missing or malformed Workpad is NOT an error; the slice writes
/// a fresh claim instead.
async fn preserved_carry_forwards(
    store: &dyn WorkpadStore,
    issue: u64,
) -> Result<(
    Vec<crate::follow_up_validation::NonBlockingFollowUpEvidence>,
    Vec<crate::follow_up_validation::FollowUpEvidence>,
    Vec<crate::follow_up_issue_creation::CreatedFollowUp>,
    Vec<crate::follow_up_issue_creation::HeldFollowUp>,
    Option<crate::auto_merge_dry_run::DryRunAudit>,
)> {
    let Some(wp) = store.find(issue).await? else {
        return Ok((Vec::new(), Vec::new(), Vec::new(), Vec::new(), None));
    };
    let Some(json) = crate::workpad::extract_json_block(&wp.body) else {
        return Ok((Vec::new(), Vec::new(), Vec::new(), Vec::new(), None));
    };
    match serde_json::from_str::<WorkpadClaim>(&json) {
        Ok(claim) => Ok((
            claim.non_blocking_follow_ups,
            claim.follow_up_evidence,
            claim.created_follow_ups,
            claim.held_follow_ups,
            claim.dry_run_audit,
        )),
        Err(_) => Ok((Vec::new(), Vec::new(), Vec::new(), Vec::new(), None)),
    }
}

/// Run the Plan stage for a previously-claimed issue and apply the Plan
/// Gate. Steps:
/// 1. Find the claimed `JobRow` (no row → a clear `Err`; the caller
///    maps it to a "no claimed job" exit, never a silent proceed).
/// 2. Re-load + re-render the Workflow Manifest with `RenderVars`
///    rebuilt faithfully from the durable `JobRow` plus the resolved
///    repo slug + default branch the caller passes in (so the plan
///    stage renders identically to claim time — a `{{ repo }}` template
///    re-renders to the SAME real slug, never to an empty string).
///    Workflow problems are infra `Err` here — #45's claim gate already
///    validated the manifest; a regression is not a Plan-stage outcome.
/// 3. Transition the Workpad + jobs row to `planning`.
/// 4. Run the `plan` `RenderedStage` via the injected `StageRunner`.
/// 5. Apply `gate_plan`; transition the Workpad + jobs row to the
///    outcome (`planning`/proceed stays planning; else pending/blocked/
///    failed) with the Reason Code.
///
/// `repo` is the GitHub slug the caller already resolved (`gh`
/// before the runtime, mirroring `run_claim_issue`); `default_branch`
/// is `repo_default_branch(repo_path)`. They are NOT persisted on the
/// `JobRow`, so the caller (the `plan-issue` handler) threads them in.
///
/// Returns the `GateOutcome`. `Err` is genuine infrastructure failure
/// (no claimed job, workflow regression, gh/sqlite/io).
#[allow(clippy::too_many_arguments)]
pub async fn run_plan_stage(
    issue_number: u64,
    repo_path: &Path,
    repo: &str,
    default_branch: &str,
    runner: &dyn StageRunner,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // 1. The claimed Lane Claim must exist (set by #45's claim-issue).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;

    // 2. Re-load + re-render the manifest. RenderVars are rebuilt from
    //    the durable row (the snapshot hash is the recorded one).
    let workflow_path = repo_path.join("OVERMIND_WORKFLOW.md");
    let loaded = match workflow::load(&workflow_path) {
        Ok(l) => l,
        Err(WorkflowError::Io { path, source }) => {
            return Err(anyhow::Error::new(source).context(format!("reading {}", path.display())))
        }
        Err(e) => {
            return Err(anyhow::anyhow!(
                "workflow regressed since claim ({}): {}",
                e.reason_code(),
                e.detail()
            ))
        }
    };
    let branch_name = format!("overmind/issue-{issue_number}");
    // Rebuild RenderVars from the durable JobRow + the caller-resolved
    // slug/branch so the plan stage renders identically to claim time.
    // A `{{ repo }}` plan template that #45's claim render expanded to
    // the real slug MUST expand to that SAME slug here — an empty
    // string would silently corrupt the rendered command, not fail.
    let vars = RenderVars {
        issue_number,
        repo: repo.to_string(),
        default_branch: default_branch.to_string(),
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        workflow_hash: job.workflow_hash.clone(),
        branch_name,
    };
    let rendered = workflow::render(&loaded, &vars)
        .map_err(|e| anyhow::anyhow!("workflow regressed since claim: {}", e.detail()))?;
    let plan_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "plan")
        .with_context(|| "rendered workflow has no `plan` stage (invariant)")?;

    // 3. Transition to planning (the stage is about to run).
    state
        .set_job_state(&job.job_id, "planning", "plan", &now())
        .await
        .context("advancing job to planning")?;
    // (gemini G1) The pre-stage Planning seed sets the carry-forward to
    // an explicit empty set — this is the FIRST write of the slice, so
    // there is nothing to preserve. The Plan-stage outcome write below
    // then overwrites with the validated carry-forward Vec on Proceed
    // (or empty on non-Proceed).
    write_workpad(
        store,
        &job,
        WorkpadState::Planning,
        "plan",
        None,
        Some(vec![]), // non_blocking (seed empty)
        Some(vec![]), // follow_up_evidence (seed empty)
        Some(vec![]), // created_follow_ups (seed empty)
        Some(vec![]), // held_follow_ups (seed empty)
        None,         // (#89) dry_run_audit (preserve prior — none on first write)
    )
    .await?;

    // 4. Run the plan stage via the provider-agnostic runner.
    let output = runner
        .run_stage("plan", plan_stage)
        .await
        .context("running the plan stage")?;

    // 5. The gate decides — purely on status + Reason Code + the
    //    blocking-follow-up override (never the provider).
    let outcome = gate_plan(&output);
    let (wp_state, job_state) = match outcome {
        GateOutcome::Proceed => (WorkpadState::Planning, "planning"),
        GateOutcome::Pending(_) => (WorkpadState::Pending, "pending"),
        GateOutcome::Blocked(_) => (WorkpadState::Blocked, "blocked"),
        GateOutcome::Failed(_) => (WorkpadState::Failed, "failed"),
    };
    state
        .set_job_state(&job.job_id, job_state, "plan", &now())
        .await
        .with_context(|| format!("transitioning job to {job_state}"))?;
    // (#86 / D-IMP9) Compute the validator's result ONCE and reuse it
    // for both the offending-message synthesis AND the carry-forward
    // Vec. The pure gate already ran its own `is_err()` check; this
    // second call returns either the same `Err((idx, rej))` (the gate
    // returned `Failed(InvalidFollowUpRequest)`) or `Ok(non_blocking)`
    // (the gate returned anything else; the Ok branch's Vec is the
    // carry-forward evidence for the Proceed case, empty Vec otherwise).
    let follow_up_validation = validate_all_follow_up_requests(&output.follow_up_requests);
    // `offending` carries the real diagnostic — the runner's
    // `error.message` (which includes the fallback sentinel hint when
    // the artifact was absent/unparseable), NOT the opaque summary.
    // When the outcome is Failed(InvalidFollowUpRequest), the
    // validation sub-reason is surfaced (the pure gate doesn't carry
    // it) and prefixed onto the offending text so operators see the
    // specific contract violation in the Workpad.
    let reason = outcome.reason().map(|code| {
        let mut offending = output
            .error
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| output.summary.clone());
        if outcome == GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest) {
            if let Err((idx, rej)) = &follow_up_validation {
                // (gemini G2) Surface the typed sub-reason's inner
                // index/line so operators see the exact offending
                // label or body line, not just the discriminant.
                use crate::follow_up_validation::FollowUpRejection;
                let detail = match rej {
                    FollowUpRejection::UnsafeLabel { index } => {
                        format!("unsafe_label at label index {index}")
                    }
                    FollowUpRejection::MalformedDependencyHint { line_index } => {
                        format!("malformed_dependency_hint at body line {line_index}")
                    }
                    other => other.as_str().to_string(),
                };
                offending = format!("follow_up_requests[{idx}] invalid ({detail}): {offending}");
            }
        }
        (code, offending, human_action(&outcome, "plan"))
    });
    // (#86) Carry-forward evidence — populated ONLY on Proceed. On any
    // non-Proceed outcome the carry-forward is empty (the typed reason
    // already drives operator action).
    let non_blocking = match (&outcome, &follow_up_validation) {
        (GateOutcome::Proceed, Ok(v)) => v.clone(),
        _ => Vec::new(),
    };
    // (#87) Richer carry-forward: validate ALL follow-up requests (both
    // kinds) via the parallel helper. Populated on Proceed AND on
    // Blocked(BlockingDependencyUnresolved) so the master can create
    // GitHub issues for BOTH kinds; empty on every other outcome.
    let follow_up_validation_with_kind =
        crate::follow_up_validation::validate_all_follow_up_requests_with_kind(
            &output.follow_up_requests,
        );
    let follow_up_evidence_vec = match (&outcome, &follow_up_validation_with_kind) {
        (GateOutcome::Proceed, Ok(v)) => v.clone(),
        (GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved), Ok(v)) => v.clone(),
        _ => Vec::new(),
    };
    // (gemini G1) Plan-stage outcome write: explicitly SET the carry-
    // forward to `non_blocking` (the validated subset on Proceed,
    // empty on any non-Proceed). This is the only write in the entire
    // job lifecycle that writes the carry-forward; every subsequent
    // Execute/Verify/PR-Lifecycle write passes None to PRESERVE this
    // value.
    // (#87) follow_up_evidence is SET in parallel with `non_blocking` —
    // the richer view covers BOTH kinds on Proceed AND on
    // Blocked(BlockingDependencyUnresolved). created_follow_ups is
    // always PRESERVE here — only the create-follow-up-issues CLI verb
    // (Task 6) writes it.
    write_workpad(
        store,
        &job,
        wp_state,
        "plan",
        reason,
        Some(non_blocking),
        Some(follow_up_evidence_vec),
        None,
        None,
        None, // (#89) dry_run_audit (preserve)
    )
    .await?;

    Ok(outcome)
}

/// Run the Execute stage for a previously-claimed issue whose lane
/// worktree already exists, and apply the Execute Gate. Mirrors
/// `run_plan_stage`'s 6 steps; the differences are all D4-mandated:
///
/// - The lane worktree MUST already exist: the durable `JobRow`'s
///   `worktree_path` must be set by a prior `run-lane`. Absence is a
///   loud `Err` (the caller maps it to a "run `run-lane` first" exit 2),
///   never a silent proceed — mirrors `run_plan_stage` requiring a
///   claimed job. `worktree_path` IS the `repo_path` analogue (the
///   worktree holds the committed `OVERMIND_WORKFLOW.md`, exactly as
///   `run-lane` ran the plan stage with the worktree as `repo_path`).
/// - The `execute` `RenderedStage` is found by id (`.find(|s| s.id ==
///   "execute")`) — the stage count is never hard-coded.
/// - The Workpad + jobs row transition to `executing` BEFORE the runner.
/// - `gate_execute` (= `gate_stage(StageId::Execute, …)`) decides the
///   outcome from the artifact's `status` + Reason Code only.
/// - `GateOutcome::workpad_state()` is plan-specific (`Proceed →
///   "planning"`), so `Proceed` is mapped to `WorkpadState::Executing`
///   / `"executing"` EXPLICITLY here; Pending/Blocked/Failed map to
///   their own states. `workpad_state()` itself is NOT changed.
///
/// #48 produces DRAFT artifacts only — it runs NO `git commit`/`push`/
/// `gh pr create`. Writing the pr drafts + `execute.json` is the stage
/// command's / agent's job (D3); this function never writes them.
///
/// `repo`/`default_branch` are the caller-resolved gh values (mirrors
/// `run_plan_stage`); they are threaded into `RenderVars` so a
/// `{{ repo }}` execute template re-renders to the SAME real slug.
///
/// Returns the `GateOutcome`. `Err` is genuine infrastructure failure
/// (no claimed job, no lane worktree, workflow regression, gh/sqlite/
/// io).
#[allow(clippy::too_many_arguments)]
pub async fn run_execute_stage(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    runner: &dyn StageRunner,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // 1. The claimed Lane Claim must exist (set by #45's claim-issue).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;

    // 1b. D4 precondition: the lane worktree must already exist (a prior
    //     `run-lane` persisted it). Absence is a loud Err BEFORE any
    //     state mutation — never a silent proceed.
    let persisted_worktree = job.worktree_path.clone().with_context(|| {
        format!("issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first")
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_worktree).is_dir(),
        "the persisted lane worktree {persisted_worktree} does not exist; \
         run `run-lane {issue_number}` first"
    );

    // 2. Re-load + re-render the manifest from the worktree (it holds
    //    the committed OVERMIND_WORKFLOW.md). RenderVars are rebuilt
    //    from the durable row + the caller-resolved slug/branch so the
    //    execute stage renders identically to claim time.
    let workflow_path = worktree_path.join("OVERMIND_WORKFLOW.md");
    let loaded = match workflow::load(&workflow_path) {
        Ok(l) => l,
        Err(WorkflowError::Io { path, source }) => {
            return Err(anyhow::Error::new(source).context(format!("reading {}", path.display())))
        }
        Err(e) => {
            return Err(anyhow::anyhow!(
                "workflow regressed since claim ({}): {}",
                e.reason_code(),
                e.detail()
            ))
        }
    };
    // The durable `JobRow.branch_name` (persisted by #45/#47 `run-lane`)
    // is the source of truth; fall back to the canonical format only if
    // it was never persisted, so the execute stage renders against the
    // ACTUAL lane branch, not a reconstructed guess.
    let branch_name = job
        .branch_name
        .clone()
        .unwrap_or_else(|| format!("overmind/issue-{issue_number}"));
    let vars = RenderVars {
        issue_number,
        repo: repo.to_string(),
        default_branch: default_branch.to_string(),
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        workflow_hash: job.workflow_hash.clone(),
        branch_name,
    };
    let rendered = workflow::render(&loaded, &vars)
        .map_err(|e| anyhow::anyhow!("workflow regressed since claim: {}", e.detail()))?;
    let execute_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "execute")
        .with_context(|| "rendered workflow has no `execute` stage (invariant)")?;

    // 3. Transition to executing (the stage is about to run).
    state
        .set_job_state(&job.job_id, "executing", "execute", &now())
        .await
        .context("advancing job to executing")?;
    // (gemini G1) Execute-stage pre-write PRESERVES the Plan-stage
    // carry-forward (passing `None` for the non_blocking_follow_ups arg
    // tells write_workpad to read the prior Workpad and reuse its
    // value). Otherwise the carry-forward would be silently wiped here
    // and #87 would never see it.
    write_workpad(
        store,
        &job,
        WorkpadState::Executing,
        "execute",
        None,
        None,
        None,
        None,
        None,
        None, // (#89) dry_run_audit (preserve)
    )
    .await?;

    // 4. Run the execute stage via the provider-agnostic runner. For a
    //    shell stage the command writes the pr drafts + execute.json;
    //    for an agent runner the runner reads execute.json (the
    //    LaneContainer spawn is wired in by the execute-issue handler /
    //    Task 5 — the gate still decides from the artifact).
    let output = runner
        .run_stage("execute", execute_stage)
        .await
        .context("running the execute stage")?;

    // 5. The gate decides — purely on status + Reason Code + the
    //    blocking-follow-up override (never the provider/exit code).
    let outcome = gate_execute(&output);
    // D4: Proceed is execute-specific -> Executing (NOT the plan-gate's
    // hard-coded "planning"); Pending/Blocked/Failed map to their own
    // states. `GateOutcome::workpad_state()` is left unchanged.
    let (wp_state, job_state) = match outcome {
        GateOutcome::Proceed => (WorkpadState::Executing, "executing"),
        GateOutcome::Pending(_) => (WorkpadState::Pending, "pending"),
        GateOutcome::Blocked(_) => (WorkpadState::Blocked, "blocked"),
        GateOutcome::Failed(_) => (WorkpadState::Failed, "failed"),
    };
    state
        .set_job_state(&job.job_id, job_state, "execute", &now())
        .await
        .with_context(|| format!("transitioning job to {job_state}"))?;
    let reason = outcome.reason().map(|code| {
        let offending = output
            .error
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| output.summary.clone());
        (code, offending, human_action(&outcome, "execute"))
    });
    // (gemini G1) Execute-stage outcome write also PRESERVES the
    // Plan-stage carry-forward via `None`. (#89) Dry-run audit also
    // PRESERVED here — only the dry-run-merge CLI verb writes it.
    write_workpad(
        store, &job, wp_state, "execute", reason, None, None, None, None, None,
    )
    .await?;

    Ok(outcome)
}

/// Run the Verify stage for a previously-claimed issue whose lane
/// worktree already exists, and apply the Verify Gate. Mirrors
/// `run_execute_stage`'s 6 steps verbatim; the differences are all
/// D1/D4-mandated:
///
/// - The lane worktree MUST already exist: the durable `JobRow`'s
///   `worktree_path` must be set by a prior `run-lane`. Absence is a
///   loud `Err` (the caller maps it to a "run `run-lane` first" exit 2),
///   never a silent proceed.
/// - The `verify` `RenderedStage` is found by id (`.find(|s| s.id ==
///   "verify")`) — the stage count is never hard-coded.
/// - The Workpad + jobs row transition to `verifying` BEFORE the runner.
/// - `gate_verify` (= `gate_stage(StageId::Verify, …)`) decides the
///   outcome from the artifact's `status` + Reason Code only.
/// - `GateOutcome::workpad_state()` is plan-specific (`Proceed →
///   "planning"`), so `Proceed` is mapped to `WorkpadState::Verifying`
///   / `"verifying"` EXPLICITLY here; Pending/Blocked/Failed map to
///   their own states. `workpad_state()` itself is NOT changed.
/// - On `gate_verify` `Proceed` the master runs the separate
///   `final_transition_check` (Task 4 wires it into the marked seam
///   below) before marking the durable job `"reviewable"`; #49 produces
///   NO PR / NO commit (that is #50).
///
/// `repo`/`default_branch` are the caller-resolved gh values (mirrors
/// `run_execute_stage`); threaded into `RenderVars` so a `{{ repo }}`
/// verify template re-renders to the SAME real slug.
///
/// Returns the `GateOutcome`. `Err` is genuine infrastructure failure
/// (no claimed job, no lane worktree, workflow regression, gh/sqlite/
/// io).
#[allow(clippy::too_many_arguments)]
pub async fn run_verify_stage(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    runner: &dyn StageRunner,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // 1. The claimed Lane Claim must exist (set by #45's claim-issue).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;

    // 1b. D4 precondition: the lane worktree must already exist (a prior
    //     `run-lane` persisted it). Absence is a loud Err BEFORE any
    //     state mutation — never a silent proceed.
    let persisted_worktree = job.worktree_path.clone().with_context(|| {
        format!("issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first")
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_worktree).is_dir(),
        "the persisted lane worktree {persisted_worktree} does not exist; \
         run `run-lane {issue_number}` first"
    );

    // 2. Re-load + re-render the manifest from the worktree (it holds
    //    the committed OVERMIND_WORKFLOW.md). RenderVars are rebuilt
    //    from the durable row + the caller-resolved slug/branch so the
    //    verify stage renders identically to claim time.
    let workflow_path = worktree_path.join("OVERMIND_WORKFLOW.md");
    let loaded = match workflow::load(&workflow_path) {
        Ok(l) => l,
        Err(WorkflowError::Io { path, source }) => {
            return Err(anyhow::Error::new(source).context(format!("reading {}", path.display())))
        }
        Err(e) => {
            return Err(anyhow::anyhow!(
                "workflow regressed since claim ({}): {}",
                e.reason_code(),
                e.detail()
            ))
        }
    };
    // The durable `JobRow.branch_name` (persisted by #45/#47 `run-lane`)
    // is the source of truth; fall back to the canonical format only if
    // it was never persisted, so the verify stage renders against the
    // ACTUAL lane branch, not a reconstructed guess.
    let branch_name = job
        .branch_name
        .clone()
        .unwrap_or_else(|| format!("overmind/issue-{issue_number}"));
    let vars = RenderVars {
        issue_number,
        repo: repo.to_string(),
        default_branch: default_branch.to_string(),
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        workflow_hash: job.workflow_hash.clone(),
        branch_name,
    };
    let rendered = workflow::render(&loaded, &vars)
        .map_err(|e| anyhow::anyhow!("workflow regressed since claim: {}", e.detail()))?;
    let verify_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "verify")
        .with_context(|| "rendered workflow has no `verify` stage (invariant)")?;

    // 3. Transition to verifying (the stage is about to run).
    state
        .set_job_state(&job.job_id, "verifying", "verify", &now())
        .await
        .context("advancing job to verifying")?;
    // (gemini G1) Verify-stage pre-write PRESERVES the carry-forward.
    // (#89) Dry-run audit also PRESERVED via `None`.
    write_workpad(
        store,
        &job,
        WorkpadState::Verifying,
        "verify",
        None,
        None,
        None,
        None,
        None,
        None, // (#89) dry_run_audit (preserve)
    )
    .await?;

    // 4. Run the verify stage via the provider-agnostic runner. For a
    //    shell stage the command writes verify.json; for an agent runner
    //    the runner reads verify.json (the LaneContainer spawn is wired
    //    in by the verify-issue handler / Task 5 — the gate still
    //    decides from the artifact).
    let output = runner
        .run_stage("verify", verify_stage)
        .await
        .context("running the verify stage")?;

    // 5. The gate decides — purely on status + Reason Code + the
    //    blocking-follow-up override (never the provider/exit code).
    let mut outcome = gate_verify(&output);

    // D5/D8: on a clean Verify Gate Proceed, run the master's separate
    // Final Transition Check over the persisted lane worktree + resolved
    // artifact dir BEFORE marking the durable job `"reviewable"`. A
    // check failure CONVERTS Proceed into Failed(invalid_stage_output)
    // (D6: the existing catch-all code; the failing sub-check rides in
    // the Workpad reason text + verify.log). #49 marks reviewable only —
    // NO PR / NO commit (that is #50). `verify_cmd` is the rendered
    // verify command (the workflow-required validation command); `None`
    // for a skill-chain verify stage (sub-check (b) is then skipped).
    let mut final_check_detail: Option<String> = None;
    let mut reviewable = false;
    if outcome == GateOutcome::Proceed {
        let artifact_dir = loaded.manifest.artifact_dir_resolved().to_string();
        let verify_cmd = verify_stage.rendered.as_deref();
        match final_transition_check(worktree_path, &artifact_dir, &output, verify_cmd) {
            Ok(()) => {
                reviewable = true;
            }
            Err((code, detail)) => {
                outcome = GateOutcome::Failed(code);
                final_check_detail = Some(detail);
            }
        }
    }

    // D1/D2/D4: Proceed is verify-specific. On a passing final check the
    // durable job.state is the free-form `"reviewable"` marker while the
    // Workpad stays `WorkpadState::Verifying` and REFLECTS the reviewable
    // outcome in its body text (Reviewable is NOT a 9th WorkpadState).
    // Pending/Blocked/Failed map to their own states. A final-check
    // failure is `failed`/`invalid_stage_output`, never reviewable.
    // `GateOutcome::workpad_state()` is left unchanged.
    let (wp_state, job_state) = match outcome {
        GateOutcome::Proceed => {
            debug_assert!(reviewable, "Proceed only survives a passing final check");
            (WorkpadState::Verifying, "reviewable")
        }
        GateOutcome::Pending(_) => (WorkpadState::Pending, "pending"),
        GateOutcome::Blocked(_) => (WorkpadState::Blocked, "blocked"),
        GateOutcome::Failed(_) => (WorkpadState::Failed, "failed"),
    };
    state
        .set_job_state(&job.job_id, job_state, "verify", &now())
        .await
        .with_context(|| format!("transitioning job to {job_state}"))?;
    let reason = if reviewable {
        // Clean reviewable: the Workpad stays `verifying` but its body
        // REFLECTS the reviewable outcome (D2 — AC2/AC5 read literally).
        Some((
            "reviewable",
            "verify passed the Final Transition Check".to_string(),
            "Verified — reviewable; master PR creation is deferred to #50.".to_string(),
        ))
    } else {
        outcome.reason().map(|code| {
            // On a final-check failure surface the failing sub-check
            // detail; otherwise the gate's offending message/summary.
            let offending = final_check_detail.clone().unwrap_or_else(|| {
                output
                    .error
                    .as_ref()
                    .map(|e| e.message.clone())
                    .unwrap_or_else(|| output.summary.clone())
            });
            (code, offending, human_action(&outcome, "verify"))
        })
    };
    // (gemini G1) Verify-stage outcome write PRESERVES the carry-forward.
    // (#89) Dry-run audit also PRESERVED via `None`.
    write_workpad(
        store, &job, wp_state, "verify", reason, None, None, None, None, None,
    )
    .await?;

    Ok(outcome)
}

/// The master's Final Transition Check (D5, Issue #49). Run ONLY when
/// `gate_verify` returns `Proceed`, over the persisted lane worktree +
/// the resolved artifact dir, BEFORE marking the durable job
/// `"reviewable"`. Phase-2a relaxed-but-real: it does NOT re-run tests;
/// it validates evidence coherence. Enforces ALL of:
///
/// - (a) success + no error (defensive re-assert; gate Proceed already
///   implies it).
/// - (b) the workflow-required validation command is attested: if
///   `verify_cmd` is `Some(cmd)`, some `evidence[]` string must contain
///   `cmd` as a substring (the Phase-2a convention `verify-command:
///   <cmd>`). `None` (skill-chain verify, no rendered command) skips
///   this sub-check.
/// - (c) no self-reported non-zero exit token in `evidence[]`
///   (case-insensitive `exit-code: N` / `exit: N` / `exit code N` /
///   `exit code: N`, N != 0) — catches an agent claiming success while
///   self-reporting failure.
/// - (d) every `evidence[]` string carrying a path token (contains
///   `.overmind/`, OR ends `.log`/`.json`, OR starts with
///   `artifact_dir`) names a file that EXISTS under `worktree` (resolve
///   relative; an absolute path outside `worktree` is itself a
///   failure). Prose strings with no path token are not path-checked.
/// - (e) evidence consistent with the change set + PR draft: all three
///   of `<artifact_dir>/pr/{title,body,commit_message}.md` exist and are
///   non-empty under `worktree`; `<artifact_dir>/stages/execute.json`
///   exists and `parse_stage_output` succeeds with `stage == Execute`;
///   and `git status --porcelain` in `worktree` is NON-empty (a
///   "success" verify with a zero change set has nothing to review).
/// - (f) no blocking/pending/blocked conflict: no `follow_up_requests`
///   entry with `kind == Blocking` or `blocks_current_job == true`
///   (defensive — already gate-Blocked, never reaches here).
///
/// Sub-check (e)'s `git status --porcelain` is a brief synchronous
/// `std::process::Command` call on the runtime (acceptable for Phase 2a
/// — a fast read; not wrapped in `spawn_blocking`, consistent with
/// keeping `final_transition_check` synchronous).
///
/// Any failure → `Err((ReasonCode::InvalidStageOutput, detail))` (D6:
/// the EXISTING catch-all code; the specific sub-check is conveyed in
/// `detail`, surfaced in the Workpad reason text + verify.log — no new
/// typed code). #49 marks reviewable only; PR creation is #50.
fn final_transition_check(
    worktree: &Path,
    artifact_dir: &str,
    verify_out: &StageOutput,
    verify_cmd: Option<&str>,
) -> std::result::Result<(), (ReasonCode, String)> {
    let fail = |msg: String| Err((ReasonCode::InvalidStageOutput, msg));

    // (a) defensive: gate Proceed already implies success + no error.
    if verify_out.status != crate::stage::StageStatus::Success {
        return fail(format!(
            "final-check (a): verify status is not success ({:?})",
            verify_out.status
        ));
    }
    if verify_out.error.is_some() {
        return fail("final-check (a): a success verify output must carry no error".to_string());
    }

    // (b) the workflow-required validation command must be attested in
    //     evidence[]. Skipped when the verify stage has no rendered
    //     command (a skill-chain verify stage).
    if let Some(cmd) = verify_cmd {
        let cmd = cmd.trim();
        if !cmd.is_empty() && !verify_out.evidence.iter().any(|e| e.contains(cmd)) {
            return fail(format!(
                "final-check (b): no evidence[] string attests the \
                 workflow-required validation command `{cmd}` (expected a \
                 `verify-command: {cmd}` evidence entry)"
            ));
        }
    }

    // (c) no self-reported non-zero exit token in evidence[].
    for e in &verify_out.evidence {
        let lc = e.to_ascii_lowercase();
        for tok in ["exit-code:", "exit code:", "exit:", "exit code"] {
            if let Some(pos) = lc.find(tok) {
                let rest = lc[pos + tok.len()..]
                    .trim_start_matches(|c: char| c == ':' || c.is_whitespace());
                let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if !num.is_empty() && num.parse::<i64>().unwrap_or(0) != 0 {
                    return fail(format!(
                        "final-check (c): evidence self-reports a non-zero \
                         exit code: {e:?}"
                    ));
                }
            }
        }
    }

    // (d) every path-token evidence string must reference an existing
    //     file under `worktree`.
    for e in &verify_out.evidence {
        let has_path_token = e.contains(".overmind/")
            || e.ends_with(".log")
            || e.ends_with(".json")
            || e.contains(&format!("{artifact_dir}/"))
            || e.starts_with(artifact_dir);
        if !has_path_token {
            continue;
        }
        // Take the last whitespace-separated token as the path (handles
        // `log: .overmind/logs/verify.log` style prefixes).
        let raw = e.split_whitespace().last().unwrap_or(e.as_str());
        let p = std::path::Path::new(raw);
        let resolved = if p.is_absolute() {
            // An absolute path must still live under the worktree.
            if !p.starts_with(worktree) {
                return fail(format!(
                    "final-check (d): evidence references an absolute path \
                     outside the lane worktree: {raw}"
                ));
            }
            p.to_path_buf()
        } else {
            worktree.join(raw)
        };
        if !resolved.exists() {
            return fail(format!(
                "final-check (d): evidence references a path that does not \
                 exist under the lane worktree: {raw}"
            ));
        }
    }

    // (e) PR drafts + execute.json present/coherent + a non-empty change
    //     set. Phase-2a relaxed: presence + coherence, not byte-equality.
    for f in ["title.md", "body.md", "commit_message.md"] {
        let pr = worktree.join(artifact_dir).join("pr").join(f);
        match std::fs::metadata(&pr) {
            Ok(m) if m.len() > 0 => {}
            _ => {
                return fail(format!(
                    "final-check (e): PR draft `{artifact_dir}/pr/{f}` is \
                     missing or empty (verify is inconsistent with the PR \
                     draft)"
                ))
            }
        }
    }
    let exec_json = worktree
        .join(artifact_dir)
        .join("stages")
        .join("execute.json");
    let exec_txt = match std::fs::read_to_string(&exec_json) {
        Ok(t) => t,
        Err(_) => {
            return fail(
                "final-check (e): no execute.json — verify must build on a \
                 real execute stage"
                    .to_string(),
            )
        }
    };
    match crate::stage::parse_stage_output(&exec_txt) {
        Ok(eo) if eo.stage == StageId::Execute => {}
        Ok(_) => {
            return fail(
                "final-check (e): execute.json is not a `stage: \"execute\"` \
                 Stage Output"
                    .to_string(),
            )
        }
        Err(msg) => {
            return fail(format!(
                "final-check (e): execute.json is not schema-valid: {msg}"
            ))
        }
    }
    let porcelain = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(worktree)
        .output();
    match porcelain {
        Ok(o) if o.status.success() => {
            if String::from_utf8_lossy(&o.stdout).trim().is_empty() {
                return fail(
                    "final-check (e): the lane worktree has an empty change \
                     set — a success verify with nothing to review is \
                     inconsistent"
                        .to_string(),
                );
            }
        }
        _ => {
            return fail(
                "final-check (e): `git status --porcelain` failed in the \
                 lane worktree"
                    .to_string(),
            )
        }
    }

    // (f) defensive: no blocking/pending/blocked follow-up conflict
    //     (already gate-Blocked, never reaches here).
    if verify_out
        .follow_up_requests
        .iter()
        .any(|f| f.kind == crate::stage::FollowUpKind::Blocking || f.blocks_current_job)
    {
        return fail(
            "final-check (f): a blocking follow-up conflicts with a \
             reviewable transition"
                .to_string(),
        );
    }

    Ok(())
}

/// Run the Execute stage choosing the runner from the stage's declared
/// Runner (D5). A shell execute stage runs via #46's LocalStageRunner in
/// the worktree (the command writes the pr drafts + execute.json —
/// UNCHANGED #46 behaviour). An agent runner (claude/codex/gemini) spawns
/// #47's real ubuntu:24.04 LaneContainer (run_in_ubuntu("execute",
/// rendered_command)) which produces those artifacts; then the SAME
/// LocalStageRunner agent arm only READS execute.json (the
/// #46-documented boundary) and the gate decides the outcome from the
/// artifact — NEVER from the provider or the container exit code.
///
/// On the agent path the resulting `container_id` is persisted via a
/// FULL `set_job_runtime` rebuilt from the durable `JobRow`: the
/// #47-persisted `worktree_path`/`branch_name`/`stage_output_path`/
/// `pr_number`/`pr_url` are carried forward unchanged and
/// `last_heartbeat_at` is refreshed to `now()`; only `container_id`
/// is added. `set_job_runtime` is a full overwrite, so a partial
/// would NULL the lane's fields; we rebuild the complete set.
/// On the shell path no container is spawned and `container_id` stays
/// whatever it was (NULL after #47).
///
/// This is the `execute-issue` handler's entry point. It does NOT run
/// any git operation (D3: #48 is draft-only).
pub async fn run_execute_via_container(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // Resolve the claimed job + the lane worktree precondition + the
    // execute stage's declared runner up front (loud Err on absence —
    // mirrors run_execute_stage; no premature state mutation).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;
    let persisted_worktree = job.worktree_path.clone().with_context(|| {
        format!("issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first")
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_worktree).is_dir(),
        "the persisted lane worktree {persisted_worktree} does not exist; \
         run `run-lane {issue_number}` first"
    );
    let workflow_path = worktree_path.join("OVERMIND_WORKFLOW.md");
    let loaded = workflow::load(&workflow_path)
        .map_err(|e| anyhow::anyhow!("loading workflow for execute: {}", e.detail()))?;
    let artifact_dir = loaded.manifest.artifact_dir_resolved().to_string();
    let vars = RenderVars {
        issue_number,
        repo: repo.to_string(),
        default_branch: default_branch.to_string(),
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        workflow_hash: job.workflow_hash.clone(),
        // Durable JobRow.branch_name is the source of truth (see
        // run_execute_stage); reconstruct only if it was never persisted.
        branch_name: job
            .branch_name
            .clone()
            .unwrap_or_else(|| format!("overmind/issue-{issue_number}")),
    };
    let rendered = workflow::render(&loaded, &vars)
        .map_err(|e| anyhow::anyhow!("workflow regressed since claim: {}", e.detail()))?;
    let exec_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "execute")
        .with_context(|| "rendered workflow has no `execute` stage (invariant)")?;

    // D5: for an agent runner, spawn #47's LaneContainer to actually
    // produce the artifacts inside ubuntu:24.04, persist the
    // container_id FULL (rebuilt from the JobRow), THEN run the standard
    // run_execute_stage whose agent arm only READS execute.json (the
    // gate still decides from the artifact). For a shell runner there is
    // no container — run_execute_stage runs the command directly.
    if matches!(
        exec_stage.runner,
        Runner::Claude | Runner::Codex | Runner::Gemini
    ) {
        let command = exec_stage.rendered.clone().unwrap_or_default();
        // `_stage_id` is for tracing only — NEVER a provider branch for
        // the OUTCOME (D5). The container runs the agent's rendered
        // command in the worktree-equivalent; in production the
        // worktree is bind-mounted (Phase 2c) — Phase 2a proves the
        // wiring + the durable container_id.
        let lc = crate::lane::LaneContainer::connect()
            .context("connecting to Docker for the execute LaneContainer")?;
        let run = lc
            .run_in_ubuntu("execute", &command)
            .await
            .context("spawning the execute LaneContainer")?;
        // FULL set_job_runtime rebuilt from the durable JobRow: the #47
        // fields are carried forward UNCHANGED, only container_id is
        // added. A partial would NULL worktree_path/branch_name etc.
        let rt = crate::state::RuntimeFields {
            worktree_path: job.worktree_path.clone(),
            container_id: Some(run.container_id.clone()),
            stage_output_path: job.stage_output_path.clone(),
            branch_name: job.branch_name.clone(),
            pr_number: job.pr_number.clone(),
            pr_url: job.pr_url.clone(),
            last_heartbeat_at: Some(now()),
        };
        state
            .set_job_runtime(&job.job_id, &rt)
            .await
            .context("persisting the execute container_id (full RuntimeFields)")?;
    }

    // Either way the SAME run_execute_stage applies (its shell arm runs
    // the command; its agent arm only READS execute.json — the
    // #46-documented LocalStageRunner boundary). The gate decides the
    // outcome from execute.json, never the provider/exit code.
    let runner = LocalStageRunner::with_artifact_dir(worktree_path.to_path_buf(), &artifact_dir);
    run_execute_stage(
        issue_number,
        worktree_path,
        repo,
        default_branch,
        &runner,
        store,
        state,
    )
    .await
}

/// Run the Verify stage choosing the runner from the stage's declared
/// Runner (D4). A shell verify stage runs via #46's LocalStageRunner in
/// the worktree (the command writes verify.json — the #46 boundary). An
/// agent runner (claude/codex/gemini) spawns #47's real ubuntu:24.04
/// LaneContainer (run_in_ubuntu("verify", rendered_command)) which
/// produces verify.json; then the SAME LocalStageRunner agent arm only
/// READS verify.json and the gate decides the outcome from the artifact
/// — NEVER from the provider or the container exit code.
///
/// On the agent path the resulting container_id is persisted via a FULL
/// set_job_runtime rebuilt from the durable JobRow: the #47/#48-persisted
/// worktree_path/branch_name/stage_output_path/pr_number/pr_url are
/// carried forward unchanged and last_heartbeat_at is refreshed to
/// now(); only container_id is added. set_job_runtime is a full
/// overwrite, so a partial would NULL the lane's fields; we rebuild the
/// complete set. On the shell path no container is spawned and
/// container_id stays whatever it was.
///
/// This is the verify-issue handler's entry point. It does NOT run any
/// git operation (#49 marks reviewable only; the PR lifecycle is #50).
pub async fn run_verify_via_container(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // Resolve the claimed job + the lane worktree precondition + the
    // verify stage's declared runner up front (loud Err on absence —
    // mirrors run_verify_stage; no premature state mutation).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;
    let persisted_worktree = job.worktree_path.clone().with_context(|| {
        format!("issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first")
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_worktree).is_dir(),
        "the persisted lane worktree {persisted_worktree} does not exist; \
         run `run-lane {issue_number}` first"
    );
    let workflow_path = worktree_path.join("OVERMIND_WORKFLOW.md");
    let loaded = workflow::load(&workflow_path)
        .map_err(|e| anyhow::anyhow!("loading workflow for verify: {}", e.detail()))?;
    let artifact_dir = loaded.manifest.artifact_dir_resolved().to_string();
    let vars = RenderVars {
        issue_number,
        repo: repo.to_string(),
        default_branch: default_branch.to_string(),
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        workflow_hash: job.workflow_hash.clone(),
        // Durable JobRow.branch_name is the source of truth (see
        // run_verify_stage); reconstruct only if it was never persisted.
        branch_name: job
            .branch_name
            .clone()
            .unwrap_or_else(|| format!("overmind/issue-{issue_number}")),
    };
    let rendered = workflow::render(&loaded, &vars)
        .map_err(|e| anyhow::anyhow!("workflow regressed since claim: {}", e.detail()))?;
    let verify_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "verify")
        .with_context(|| "rendered workflow has no `verify` stage (invariant)")?;

    // D4: for an agent runner, spawn #47's LaneContainer to actually
    // produce verify.json inside ubuntu:24.04, persist the container_id
    // FULL (rebuilt from the JobRow), THEN run the standard
    // run_verify_stage whose agent arm only READS verify.json (the gate
    // still decides from the artifact). For a shell runner there is no
    // container — run_verify_stage runs the command directly.
    if matches!(
        verify_stage.runner,
        Runner::Claude | Runner::Codex | Runner::Gemini
    ) {
        let command = verify_stage.rendered.clone().unwrap_or_default();
        // `_stage_id` is for tracing only — NEVER a provider branch for
        // the OUTCOME (D4). The container runs the agent's rendered
        // command; in production the worktree is bind-mounted (Phase 2c)
        // — Phase 2a proves the wiring + the durable container_id and
        // always fails closed (F1).
        let lc = crate::lane::LaneContainer::connect()
            .context("connecting to Docker for the verify LaneContainer")?;
        let run = lc
            .run_in_ubuntu("verify", &command)
            .await
            .context("spawning the verify LaneContainer")?;
        // FULL set_job_runtime rebuilt from the durable JobRow: the
        // #47/#48 fields are carried forward UNCHANGED, only container_id
        // is added. A partial would NULL worktree_path/branch_name etc.
        let rt = crate::state::RuntimeFields {
            worktree_path: job.worktree_path.clone(),
            container_id: Some(run.container_id.clone()),
            stage_output_path: job.stage_output_path.clone(),
            branch_name: job.branch_name.clone(),
            pr_number: job.pr_number.clone(),
            pr_url: job.pr_url.clone(),
            last_heartbeat_at: Some(now()),
        };
        state
            .set_job_runtime(&job.job_id, &rt)
            .await
            .context("persisting the verify container_id (full RuntimeFields)")?;
    }

    // Either way the SAME run_verify_stage applies (its shell arm runs
    // the command; its agent arm only READS verify.json — the
    // #46-documented LocalStageRunner boundary). The gate + the Final
    // Transition Check decide the outcome from verify.json + the lane
    // worktree, never the provider/exit code.
    let runner = LocalStageRunner::with_artifact_dir(worktree_path.to_path_buf(), &artifact_dir);
    run_verify_stage(
        issue_number,
        worktree_path,
        repo,
        default_branch,
        &runner,
        store,
        state,
    )
    .await
}

/// #63 (D8): master-driven Workpad write for a NEW free-text pending
/// reason (`partial_execute_needs_handoff` /
/// `retry_limit_needs_operator_review`). NOT a `GateOutcome`/ReasonCode
/// path — `BlockedInfo.reason` is free text. Rebuilds the `WorkpadClaim`
/// from the durable `JobRow` exactly like `write_workpad`, sets
/// `WorkpadState::Pending` + the `BlockedInfo`, re-renders via the
/// FROZEN `render_workpad_body`, and find/create/update upserts via the
/// existing `WorkpadStore` (mirrors `upsert_workpad`). `human_action`
/// is master-composed and pre-bounded — NEVER raw provider text.
pub(crate) async fn write_master_pending_workpad(
    store: &dyn WorkpadStore,
    job: &crate::state::JobRow,
    reason: &str,
    offending: &str,
    human_action: &str,
) -> Result<()> {
    let claim = WorkpadClaim {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: job.issue_number as u64,
        state: WorkpadState::Pending,
        workflow_ref: job.workflow_ref.clone(),
        workflow_hash: job.workflow_hash.clone(),
        account: job.account.clone(),
        lane: job.lane.clone(),
        stage: "execute".to_string(),
        updated_at: now(),
        last_heartbeat_at: job.last_heartbeat_at.clone(),
        blocked: Some(BlockedInfo {
            reason: crate::token_classifier::bounded_master_detail(reason),
            offending: crate::token_classifier::bounded_master_detail(offending),
            human_action: crate::token_classifier::bounded_master_detail(human_action),
        }),
        non_blocking_follow_ups: vec![],
        follow_up_evidence: vec![],
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    };
    let body = render_workpad_body(&claim);
    debug_assert!(body.starts_with(WORKPAD_HEADING));
    upsert_workpad(store, job.issue_number as u64, &body).await?;
    Ok(())
}

/// #63: the master-driven post-`run_execute_stage` handoff orchestrator.
/// Invoked ONLY when the execute path returned `GateOutcome::Failed`.
/// Composes the FROZEN #60 classifier + `record_cooldown` / #61 selector
/// / #62 acquire primitives + the #63 pure leaf + the v7 state ops.
/// Returns the FINAL `GateOutcome` (the original `Failed` on
/// non-exhaustion/integrity-failure / a rerouted `Proceed` / a
/// `Pending` for AC4/AC6).
///
/// CONTROL FLOW (the order matters — MAJOR-1/MAJOR-3/MINOR-1/D13):
///  (0) MINOR-1 idempotency guard: if a `handoff_events` row already
///      exists for this FAILED `from_sa`, short-circuit (no double
///      manifest/cooldown/acquire) and return the prior-equivalent
///      outcome.
///  (1) classify (FROZEN #60). MAJOR-3: if NOT an exhaustion, return
///      the ORIGINAL `failed_outcome` IMMEDIATELY — NO manifest, NO
///      handoff_events row, NO cooldown (don't pollute the audit / mask
///      a real failure).
///  (2) D13/CRIT-1: record a cooldown on the EXHAUSTED account via the
///      FROZEN #60 `record_cooldown` so it hard-filters out of the
///      reroute candidate set as `ExclusionReason::ActiveCooldown`.
///  (3) safety + retry decision (pure).
///  (4) release the FAILED lease.
///  (5) per-decision: acquire (Retry) → record_handoff_event (returns
///      handoff_id) → compose_manifest with
///      restricted_evidence_ref="handoff-<handoff_id>.txt" (MAJOR-1) →
///      write the manifest file → Workpad.
///
/// NEVER touches `gate_*`/`GateOutcome` typing. NEVER leaks raw
/// provider/account text (HARD invariant 1): raw classifier evidence
/// goes ONLY to the restricted 0600 files (`cooldown-<uuid>.txt` via
/// `record_cooldown`, `handoff-<handoff_id>.txt` via
/// `record_handoff_event`); the manifest/Workpad/audit carry only
/// sanitized refs.
#[allow(clippy::too_many_arguments)]
pub async fn reroute_or_pend(
    issue_number: u64,
    worktree_path: &Path,
    store: &dyn WorkpadStore,
    state: &StateStore,
    caps: crate::execute_handoff::RetryCaps,
    cooldown_policy: crate::token_classifier::CooldownPolicy,
    failed_outcome: GateOutcome,
) -> Result<GateOutcome> {
    use crate::execute_handoff as eh;

    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("reroute: looking up job")?
        .with_context(|| format!("reroute: issue {issue_number} has no job"))?;

    let exec_json = worktree_path
        .join(".overmind")
        .join("stages")
        .join("execute.json");
    let parsed = std::fs::read_to_string(&exec_json)
        .ok()
        .and_then(|t| crate::stage::parse_stage_output(&t).ok());
    let log = std::fs::read_to_string(
        worktree_path
            .join(".overmind")
            .join("logs")
            .join("execute.log"),
    )
    .unwrap_or_default();
    let stderr_tail: String = log
        .lines()
        .rev()
        .take(40)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");

    let latest_sel = state.latest_selection_for_job(&job.job_id).await?;
    let exhausted_alias = latest_sel
        .as_ref()
        .and_then(|s| s.selected_alias.clone())
        .unwrap_or_else(|| "[unknown]".to_string());
    let exhausted_group = latest_sel
        .as_ref()
        .and_then(|s| s.selected_group.clone())
        .unwrap_or_else(|| "[unknown]".to_string());
    let exhausted_account_id = latest_sel
        .as_ref()
        .and_then(|s| s.selected_account_id.clone());

    // #63 idempotency guard — per-FAILED-ATTEMPT key with
    // re-invocation detection. `from_sa` is the stage_attempt of the
    // job's LATEST lease: that is precisely the attempt that just ran
    // and (genuinely) failed, so a reroute records
    // `handoff_events(from=<that attempt>)`. This key is correct for
    // all three cases below; the guard then has to short-circuit ONLY
    // the spurious re-invocation:
    //
    //  1. Single reroute (happy path): A genuinely failed. Latest
    //     lease = A's lease, `from_sa=A`. No handoff has A as `from`
    //     and A is not the `to` of any handoff → guard does not fire →
    //     reroute A→B, record handoff(from=A, to=B).
    //  2. Spurious re-invocation: A already rerouted to B, B's lease is
    //     still ACTIVE (nothing new failed). Latest lease = B's lease,
    //     `from_sa=B`. B IS the `to` of handoff(A→B) and B's lease is
    //     not released → this is a duplicate call over an
    //     already-handled failure → SHORT-CIRCUIT (Ok(failed_outcome)).
    //  3. Multi-reroute: after A→B, attempt B GENUINELY fails (B's
    //     lease released with a failure reason). Latest lease = B's
    //     (released) lease, `from_sa=B`. B is the `to` of handoff(A→B)
    //     BUT B's lease is released → a real new failure → guard does
    //     NOT fire → reroute B→C, record handoff(from=B, to=C).
    //
    // The discriminator between (2) and (3) — both have `from_sa=B` and
    // an existing handoff with `to=B` — is the LATEST LEASE'S RELEASE
    // STATE: active ⇒ B never failed ⇒ spurious (2); released ⇒ B
    // failed ⇒ genuine (3). This is durable in `account_leases` and
    // invocation-stable (it does not depend on wall-clock ordering:
    // `get_account_lease_for_job_latest` breaks ties by `rowid DESC`,
    // so the most-recently-inserted lease — always the rerouted one —
    // wins regardless of the seed's fixed-timestamp foot-gun).
    let latest_lease = state.get_account_lease_for_job_latest(&job.job_id).await?;
    let from_sa = match &latest_lease {
        Some(l) => l.stage_attempt_id.clone(),
        None => format!("execute-{}-{}", job.job_id, job.attempt_id),
    };

    // Clause A — this attempt already rerouted (it is the `from` of a
    // handoff): a duplicate call over the same handled failure.
    let already_rerouted_from = state.handoff_event_exists_for_from(&from_sa).await?;
    // Clause B — this attempt is the healthy TARGET of a prior reroute
    // (`to` of a handoff) AND its lease is still active: a spurious
    // re-invocation after a completed reroute where nothing new failed
    // (Case 2). If the latest lease is RELEASED the attempt genuinely
    // failed and must be allowed to reroute (Case 3).
    let latest_lease_active = latest_lease
        .as_ref()
        .map(|l| l.released_at.is_none())
        .unwrap_or(false);
    let spurious_reinvocation_of_completed_reroute =
        latest_lease_active && state.handoff_event_exists_for_to(&from_sa).await?;

    if already_rerouted_from || spurious_reinvocation_of_completed_reroute {
        return Ok(failed_outcome);
    }

    let provider = "execute";
    let err_msg = parsed
        .as_ref()
        .and_then(|o| o.error.as_ref().map(|e| e.message.clone()));
    let ci = eh::project_classifier_input(provider, err_msg.as_deref(), "", &stderr_tail);
    let classification = crate::token_classifier::classify_token_exhaustion(&ci);
    let is_exhaustion = classification.may_auto_cooldown();
    let now = crate::protocol::now_rfc3339();

    if !is_exhaustion || parsed.is_none() {
        return Ok(failed_outcome);
    }

    let raw_evidence = format!(
        "provider={provider}\nclassification={classification:?}\n--- stderr tail ---\n{stderr_tail}"
    );
    let (cl_reason, cl_conf, cl_source) = match &classification {
        crate::token_classifier::Classification::ExhaustedParsed {
            reason,
            confidence,
            source,
            ..
        } => (reason.as_str(), confidence.as_str(), source.as_str()),
        crate::token_classifier::Classification::ExhaustedFallback {
            reason,
            confidence,
            source,
        } => (reason.as_str(), confidence.as_str(), source.as_str()),
        _ => ("unknown", "low", "none"),
    };
    let resolved =
        crate::token_classifier::resolve_cooldown_until(&classification, &cooldown_policy, &now)
            .map_err(|e| anyhow::anyhow!("resolve_cooldown_until: {e}"))?;
    if let Some(exhausted_id) = exhausted_account_id.as_deref() {
        let rec = crate::token_classifier::CooldownRecordInput {
            account_id: exhausted_id.to_string(),
            provider: provider.to_string(),
            classifier_reason: cl_reason.to_string(),
            confidence: cl_conf.to_string(),
            source: cl_source.to_string(),
            stage_attempt_id: Some(from_sa.clone()),
            cooldown_started_at: now.clone(),
            cooldown_until: resolved.cooldown_until_rfc3339.clone(),
            clamp_evidence: resolved.clamp_evidence.clone(),
        };
        state
            .record_cooldown(&rec, Some(&raw_evidence), &now)
            .await
            .context("record_cooldown on exhausted account (D13)")?;
    }

    let git_facts = git_worktree_facts(worktree_path);
    let (last_step, next_step) = stage_progress(parsed.as_ref());
    let ctx = eh::ManifestContext {
        last_completed_step: last_step,
        next_step,
        plan_spec_files: plan_spec_files(worktree_path),
        commits: branch_local_commits(worktree_path),
    };
    let safety = eh::classify_handoff_safety(&git_facts, &ctx);
    let safe_handoff = matches!(
        safety,
        eh::HandoffSafety::Clean | eh::HandoffSafety::DirtyRecoverable
    );
    let stage_attempts = state
        .count_stage_attempts(&job.job_id, "execute")
        .await?
        .max(0) as u32;
    let job_attempts = state.count_job_attempts(&job.job_id).await?.max(0) as u32;
    let decision = eh::decide_retry(stage_attempts, job_attempts, &caps, safe_handoff, false);
    let classifier_summary = format!("{classification:?}");
    let manifest_rel = format!(".overmind/handoff/execute-{from_sa}.json");

    if let Some(l) = state.get_account_lease_for_job_latest(&job.job_id).await? {
        if l.released_at.is_none() {
            let _ = state
                .release_lease(
                    &l.lease_id,
                    crate::accounts::ReleaseReason::TokenExhausted,
                    &now,
                    Some("execute token exhaustion handoff"),
                )
                .await;
        }
    }

    let write_manifest = |restricted_ref: &str| -> Result<()> {
        let manifest = eh::compose_manifest(
            &from_sa,
            &job.job_id,
            issue_number,
            &exhausted_alias,
            &exhausted_group,
            &git_facts,
            &ctx,
            safety,
            Some(restricted_ref),
            &classifier_summary,
        );
        let handoff_dir = worktree_path.join(".overmind").join("handoff");
        std::fs::create_dir_all(&handoff_dir)
            .with_context(|| format!("creating {}", handoff_dir.display()))?;
        let manifest_path = handoff_dir.join(format!("execute-{from_sa}.json"));
        std::fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).context("serialize handoff manifest")?,
        )
        .with_context(|| format!("writing {}", manifest_path.display()))?;
        Ok(())
    };

    match decision.kind {
        eh::RetryDecisionKind::Failed => {
            let hid = state
                .record_handoff_event(
                    &job.job_id,
                    issue_number as i64,
                    "execute",
                    &from_sa,
                    None,
                    safety.as_str(),
                    "failed",
                    Some(&manifest_rel),
                    Some(&raw_evidence),
                    Some(&decision.detail),
                    &now,
                )
                .await?;
            write_manifest(&format!("handoff-{hid}.txt"))?;
            Ok(failed_outcome)
        }
        eh::RetryDecisionKind::PendingNeedsHandoff => {
            let human = format!(
                "Execute could not safely hand off (handoff_safety={}); \
                 operator review required. Handoff manifest: {manifest_rel}",
                safety.as_str()
            );
            let hid = state
                .record_handoff_event(
                    &job.job_id,
                    issue_number as i64,
                    "execute",
                    &from_sa,
                    None,
                    safety.as_str(),
                    "partial_execute_needs_handoff",
                    Some(&manifest_rel),
                    Some(&raw_evidence),
                    Some(&decision.detail),
                    &now,
                )
                .await?;
            write_manifest(&format!("handoff-{hid}.txt"))?;
            state
                .set_job_state(&job.job_id, "pending", "execute", &now)
                .await?;
            write_master_pending_workpad(
                store,
                &job,
                "partial_execute_needs_handoff",
                &format!("handoff:{hid}"),
                &human,
            )
            .await?;
            Ok(GateOutcome::Pending(
                crate::stage::ReasonCode::TestFailureNeedsProductDecision,
            ))
        }
        eh::RetryDecisionKind::PendingRetryLimit => {
            let human = format!(
                "Execute retry cap reached for issue {issue_number}; \
                 operator review required. Handoff manifest: {manifest_rel}"
            );
            let hid = state
                .record_handoff_event(
                    &job.job_id,
                    issue_number as i64,
                    "execute",
                    &from_sa,
                    None,
                    safety.as_str(),
                    "retry_limit_needs_operator_review",
                    Some(&manifest_rel),
                    Some(&raw_evidence),
                    Some(&decision.detail),
                    &now,
                )
                .await?;
            write_manifest(&format!("handoff-{hid}.txt"))?;
            state
                .set_job_state(&job.job_id, "pending", "execute", &now)
                .await?;
            write_master_pending_workpad(
                store,
                &job,
                "retry_limit_needs_operator_review",
                &format!("handoff:{hid}"),
                &human,
            )
            .await?;
            Ok(GateOutcome::Pending(
                crate::stage::ReasonCode::TestFailureNeedsProductDecision,
            ))
        }
        eh::RetryDecisionKind::Retry => {
            let snaps = state.list_account_snapshots().await?;
            let mut candidates = Vec::new();
            for s in &snaps {
                let active_cooldown = state
                    .active_cooldown_for(&s.account_id, &now)
                    .await
                    .map(|o| o.is_some())
                    .unwrap_or(false);
                let active_lease_count = state
                    .count_active_leases(&s.account_id)
                    .await
                    .unwrap_or(0)
                    .max(0) as u32;
                candidates.push(crate::account_selector::SelectorCandidate {
                    account_id: s.account_id.clone(),
                    alias: s.alias.clone(),
                    group: s.group.clone(),
                    provider: s.provider.clone(),
                    enabled: s.enabled,
                    tombstoned: s.tombstoned,
                    auth_health_ok: true,
                    weight: s.weight,
                    max_concurrent_leases: s.max_concurrent_leases,
                    active_lease_count,
                    active_cooldown,
                    supported_models: Vec::new(),
                    last_selected_at: s.last_selected_at.clone(),
                });
            }
            let prior_group = snaps
                .iter()
                .find(|s| Some(&s.account_id) == exhausted_account_id.as_ref())
                .map(|s| s.group.clone());
            let prior_provider = snaps
                .iter()
                .find(|s| Some(&s.account_id) == exhausted_account_id.as_ref())
                .map(|s| s.provider.clone());
            let sel_ctx = crate::account_selector::SelectionContext {
                stage: "execute".to_string(),
                requested_model: None,
                prior_stage_account_id: exhausted_account_id.clone(),
                prior_stage_group: prior_group,
                prior_stage_provider: prior_provider,
                policy_name: "default".to_string(),
                tiebreak_seed: format!("handoff:{issue_number}:{from_sa}"),
            };
            let policy = crate::account_selector::AccountPolicy::default();
            match crate::account_selector::select_account(&candidates, &policy, &sel_ctx) {
                crate::account_selector::SelectionOutcome::Selected { account_id, .. } => {
                    let expires_at = {
                        let base = chrono::DateTime::parse_from_rfc3339(&now)
                            .context("parse now for expires_at")?;
                        (base + chrono::Duration::seconds(3600))
                            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                    };
                    let req = crate::accounts::LeaseRequest {
                        job_id: job.job_id.clone(),
                        attempt_id: job.attempt_id.clone(),
                        issue_number: issue_number as i64,
                        stage: "execute".to_string(),
                        account_id: account_id.clone(),
                    };
                    match state
                        .acquire_stage_attempt_lease(&req, &now, &expires_at)
                        .await?
                    {
                        crate::accounts::LeaseAcquireOutcome::Acquired(acq) => {
                            state
                                .link_retry_attempt(
                                    &acq.stage_attempt_id,
                                    &from_sa,
                                    eh::AttemptKind::RerouteRetry.as_str(),
                                )
                                .await?;
                            let _ = state.touch_last_selected(&account_id, &now).await;
                            let hid = state
                                .record_handoff_event(
                                    &job.job_id,
                                    issue_number as i64,
                                    "execute",
                                    &from_sa,
                                    Some(&acq.stage_attempt_id),
                                    safety.as_str(),
                                    "retry",
                                    Some(&manifest_rel),
                                    Some(&raw_evidence),
                                    Some(&decision.detail),
                                    &now,
                                )
                                .await?;
                            write_manifest(&format!("handoff-{hid}.txt"))?;
                            state
                                .set_job_state(&job.job_id, "executing", "execute", &now)
                                .await?;
                            Ok(GateOutcome::Proceed)
                        }
                        _ => {
                            fallback_pending(
                                store,
                                state,
                                &job,
                                issue_number,
                                &from_sa,
                                safety,
                                &manifest_rel,
                                &raw_evidence,
                                &decision.detail,
                                &now,
                                &write_manifest,
                            )
                            .await
                        }
                    }
                }
                _ => {
                    fallback_pending(
                        store,
                        state,
                        &job,
                        issue_number,
                        &from_sa,
                        safety,
                        &manifest_rel,
                        &raw_evidence,
                        &decision.detail,
                        &now,
                        &write_manifest,
                    )
                    .await
                }
            }
        }
    }
}

/// #63 helper: no eligible reroute account → pending-handoff Workpad.
/// `write_manifest` writes the AC1 manifest with the deterministic
/// `handoff-<handoff_id>.txt` restricted ref AFTER the row is recorded
/// (MAJOR-1 — ref is never permanently null).
#[allow(clippy::too_many_arguments)]
async fn fallback_pending(
    store: &dyn WorkpadStore,
    state: &StateStore,
    job: &crate::state::JobRow,
    issue_number: u64,
    from_sa: &str,
    safety: crate::execute_handoff::HandoffSafety,
    manifest_rel: &str,
    raw_evidence: &str,
    detail: &str,
    now: &str,
    write_manifest: &dyn Fn(&str) -> Result<()>,
) -> Result<GateOutcome> {
    let hid = state
        .record_handoff_event(
            &job.job_id,
            issue_number as i64,
            "execute",
            from_sa,
            None,
            safety.as_str(),
            "partial_execute_needs_handoff",
            Some(manifest_rel),
            Some(raw_evidence),
            Some(detail),
            now,
        )
        .await?;
    write_manifest(&format!("handoff-{hid}.txt"))?;
    state
        .set_job_state(&job.job_id, "pending", "execute", now)
        .await?;
    write_master_pending_workpad(
        store,
        job,
        "partial_execute_needs_handoff",
        &format!("handoff:{hid}"),
        &format!(
            "No eligible reroute account; operator review required. \
             Handoff manifest: {manifest_rel}"
        ),
    )
    .await?;
    Ok(GateOutcome::Pending(
        crate::stage::ReasonCode::TestFailureNeedsProductDecision,
    ))
}

/// #63 read-only git-porcelain projection (the pure leaf never runs
/// git). `git -C <wt> status --porcelain`. Empty stdout ⇒ not dirty.
fn git_worktree_facts(wt: &Path) -> crate::execute_handoff::GitWorktreeFacts {
    let out = std::process::Command::new("git")
        .args(["-C"])
        .arg(wt)
        .args(["status", "--porcelain"])
        .output()
        .ok();
    let (dirty, changed_files) = match out {
        Some(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            let files: Vec<String> = s
                .lines()
                .map(|l| l.get(3..).unwrap_or(l).trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            (!files.is_empty(), files)
        }
        _ => (false, Vec::new()),
    };
    let diff_captured = std::process::Command::new("git")
        .args(["-C"])
        .arg(wt)
        .args(["diff", "--stat"])
        .output()
        .ok()
        .map(|o| o.status.success() && !o.stdout.is_empty())
        .unwrap_or(false);
    crate::execute_handoff::GitWorktreeFacts {
        dirty,
        changed_files,
        diff_captured,
    }
}

/// #63: extract the agent's semantic progress from the parsed execute
/// `StageOutput.workpad_update` (`last_completed_step`/`next_step`
/// keys) — falling back to `next_action` for `next_step`. Pure read of
/// already-parsed JSON; the values are UNTRUSTED (sanitized by
/// `compose_manifest`).
fn stage_progress(parsed: Option<&crate::stage::StageOutput>) -> (Option<String>, Option<String>) {
    let Some(o) = parsed else { return (None, None) };
    let last = o
        .workpad_update
        .get("last_completed_step")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let next = o
        .workpad_update
        .get("next_step")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| {
            if o.next_action.trim().is_empty() {
                None
            } else {
                Some(o.next_action.clone())
            }
        });
    (last, next)
}

/// #63: relative committed plan/spec file paths the manifest indexes.
fn plan_spec_files(wt: &Path) -> Vec<String> {
    std::process::Command::new("git")
        .args(["-C"])
        .arg(wt)
        .args([
            "ls-files",
            "--",
            "docs/superpowers/plans",
            "docs/superpowers/specs",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .take(50)
                .collect()
        })
        .unwrap_or_default()
}

/// #63: short shas of branch-local checkpoint commits.
fn branch_local_commits(wt: &Path) -> Vec<String> {
    std::process::Command::new("git")
        .args(["-C"])
        .arg(wt)
        .args(["log", "--format=%h", "-n", "20"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// #63 (D10): the `execute-issue` handler's entry point WITH handoff.
#[allow(clippy::too_many_arguments)]
pub async fn run_execute_issue_with_handoff(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    store: &dyn WorkpadStore,
    state: &StateStore,
    caps: crate::execute_handoff::RetryCaps,
    cooldown_policy: crate::token_classifier::CooldownPolicy,
) -> Result<GateOutcome> {
    let outcome = run_execute_via_container(
        issue_number,
        worktree_path,
        repo,
        default_branch,
        store,
        state,
    )
    .await?;
    match outcome {
        GateOutcome::Failed(_) => {
            reroute_or_pend(
                issue_number,
                worktree_path,
                store,
                state,
                caps,
                cooldown_policy,
                outcome,
            )
            .await
        }
        other => Ok(other),
    }
}

/// #64 (AC1/AC2/AC6): write the all-accounts-cooling-down PENDING
/// Workpad. `BlockedInfo.reason` is the FREE-TEXT literal
/// `"all_accounts_cooling_down"` (the #63 free-text pattern — NOT a
/// ReasonCode / new WorkpadState; uses the existing `Pending`).
///
/// CRIT-1/CRIT-2 (FROZEN 256-cap fit): `write_master_pending_workpad`
/// runs every `BlockedInfo` field through the FROZEN
/// `token_classifier::bounded_master_detail` (a HARD 256-char
/// `t.chars().take(256).collect()` cap — it does NOT collapse runs of
/// spaces). `offending`/`human_action` here are therefore
/// master-composed to fit <=256 AFTER bounding so EVERY token AC1/AC2
/// asserts on survives. AC1's full per-account
/// `sanitize_cooldown_summary` detail is NOT carried on the Workpad (it
/// would overflow the 256-cap for the spec's own >=2-account scenario,
/// silently dropping account-B); it stays in the DB (`account_cooldowns`
/// rows + the `account_selections` selection-audit) + the restricted
/// artifacts — the Workpad carries the sanitized AGGREGATE line below.
/// This IS the documented AC1 contract (see D11/D12).
///
/// MAJOR-2 (AC1 "current stage / stage attempt"): the FROZEN #63
/// `write_master_pending_workpad` HARDCODES `WorkpadClaim.stage =
/// "execute"` (an honest #63 deferral, out of #64 scope), so AC1's
/// "current stage" is delivered via the `stage=<job.stage>` prefix of
/// THIS `offending` line, NOT the structured claim stage. A never-leased
/// all-cooldown job has NO stage_attempt, so AC1 "stage attempt" is
/// honestly `attempt=none` for the never-leased case and the durable
/// `job.attempt_id` otherwise; "current stage" is always carried as
/// `job.stage`.
///
/// MAJOR-1 (AC2 LOAD-BEARING transition): the final
/// `set_job_state(&job.job_id,"pending",&job.stage,now)` is LOAD-BEARING
/// for AC2's Tier-A resume. dispatch.rs stays byte-FROZEN; the AC2 chain
/// is pure WIRING plus this pending transition, NOT a dispatch edit: a
/// freshly (re)claimed `executing` all-cooldown job is Round-1
/// `RejectActiveJob` plus `!job_has_active_lease` then Tier-A, its
/// `select_account` returns `NoEligibleAllCooldown` so
/// `NoEligibleKind::AllCooldown`, recorded as an `account_selections`
/// `outcome_kind="all_cooldown"` row. Flipping the durable job to
/// `pending` HERE makes the NEXT round map `pending` to
/// `RejectWorkpadOccupied` and the `parked_all_cooldown &&
/// any_account_not_cooldown` gate then promotes it Tier-A to "resume
/// older pending before newer ready". If this transition were dropped
/// the job would stay `executing` then `RejectActiveJob` forever and
/// never resume — AC2 would silently fail.
///
/// `next_retry_at` is the FROZEN-query
/// `state.earliest_active_cooldown_until(now)` (= earliest
/// `cooldown_until`). Disabled accounts are surfaced ONLY as an
/// aggregate `disabled=<n>` count (HARD invariant 1 — no per-account
/// id); per-account alias/group are the SAME sanitized fields the FROZEN
/// #60 `token_classifier::sanitize_cooldown_summary` renders (alias and
/// group already sanitized via `accounts::sanitize_detail`; NEVER raw
/// account_id/provider/quota).
pub async fn write_all_cooldown_pending(
    store: &dyn WorkpadStore,
    state: &StateStore,
    job: &crate::state::JobRow,
    now: &str,
) -> Result<()> {
    let active = state
        .list_active_cooldowns(now)
        .await
        .context("all-cooldown: listing active cooldowns")?;
    let next_retry_at = state
        .earliest_active_cooldown_until(now)
        .await
        .context("all-cooldown: earliest cooldown_until")?
        .unwrap_or_else(|| "unknown".to_string());
    let earliest_until = next_retry_at.clone();
    let disabled = state
        .list_disabled_snapshot_count()
        .await
        .context("all-cooldown: disabled count")?;
    let mut groups: Vec<String> = active
        .iter()
        .map(|c| {
            crate::accounts::sanitize_detail(Some(&c.account_group))
                .unwrap_or_else(|| "[redacted]".to_string())
        })
        .collect();
    groups.sort();
    groups.dedup();
    let mut aliases: Vec<String> = active
        .iter()
        .map(|c| {
            crate::accounts::sanitize_detail(Some(&c.account_alias))
                .unwrap_or_else(|| "[redacted]".to_string())
        })
        .collect();
    aliases.sort();
    aliases.dedup();
    let attempt = if job.attempt_id.trim().is_empty() {
        "none".to_string()
    } else {
        job.attempt_id.clone()
    };
    let head = format!(
        "stage={} attempt={} cooling={} earliest_until={} next_retry_at={} disabled={}",
        job.stage,
        attempt,
        active.len(),
        earliest_until,
        next_retry_at,
        disabled,
    );
    fn cap_list(items: &[String], budget: usize) -> String {
        let mut out: Vec<&str> = Vec::new();
        let mut used = 0usize;
        for it in items {
            let sep = if out.is_empty() { 0 } else { 1 };
            if used + sep + it.len() <= budget {
                if !out.is_empty() {
                    used += 1;
                }
                used += it.len();
                out.push(it.as_str());
            } else {
                break;
            }
        }
        let mut dropped = items.len() - out.len();
        if dropped == 0 {
            return out.join(",");
        }
        loop {
            let marker = format!("(+{dropped} more)");
            let joined = out.join(",");
            let sep = if out.is_empty() { 0 } else { 1 };
            if out.is_empty() || joined.len() + sep + marker.len() <= budget {
                let prefix = if out.is_empty() {
                    String::new()
                } else {
                    format!("{joined},")
                };
                return format!("{prefix}{marker}");
            }
            out.pop();
            dropped = items.len() - out.len();
        }
    }
    const CAP: usize = 256;
    let overhead = head.len() + " groups=".len() + " aliases=".len();
    let budget_total = CAP.saturating_sub(overhead);
    let g_budget = budget_total / 2;
    let groups_s = cap_list(&groups, g_budget);
    let a_budget = budget_total.saturating_sub(groups_s.len());
    let aliases_s = cap_list(&aliases, a_budget);
    let offending = format!("{head} groups={groups_s} aliases={aliases_s}");
    let human_action = format!(
        "All accounts cooling down. next_retry_at {next_retry_at}. \
Resumes automatically; or `overmind cooldown-clear --account <id>` / \
`overmind account-enable --account <id>` to resume sooner."
    );
    write_master_pending_workpad(
        store,
        job,
        "all_accounts_cooling_down",
        &offending,
        &human_action,
    )
    .await
    .context("all-cooldown: writing master pending workpad")?;
    state
        .set_job_state(&job.job_id, "pending", &job.stage, now)
        .await
        .context("all-cooldown: advancing job to pending")?;
    Ok(())
}

/// #64 (AC1/AC2/AC3): the `dispatch-once`-with-Workpad orchestrator.
/// Calls the FROZEN `dispatch::dispatch_once` (which records the
/// selection audit AND, in a LATER round, performs the Tier-A "resume
/// older pending before newer ready" promotion — but ONLY once the job
/// is durably `pending`, which is exactly what `write_all_cooldown_
/// pending`'s LOAD-BEARING `set_job_state(...,"pending",...)` does;
/// see MAJOR-1 in that fn's doc), then post-processes ONLY
/// `DispatchAction::NoEligibleAccount{outcome:AllCooldown}` actions into
/// a PENDING all-cooldown Workpad via `write_all_cooldown_pending`
/// (which both writes the Workpad AND performs that pending transition).
/// A `NoEligibleKind::Blocked` action is DELIBERATELY left as-is (its
/// `account_selections` row already carries `outcome_kind="blocked"`
/// plus `no_selection_reason` — the AC3 distinct operator-review signal;
/// NO all-cooldown Workpad). dispatch.rs stays byte-FROZEN. Mirrors
/// `run_execute_issue_with_handoff` wrapping `run_execute_via_container`.
/// Returns the unchanged `(DispatchPlan, DispatchSummary)` from
/// `dispatch_once`.
pub async fn dispatch_once_with_pending(
    cfg: &crate::config::MasterConfig,
    state: &StateStore,
    source: &dyn crate::dispatch::ReadyCandidateSource,
    store: &dyn WorkpadStore,
    now: &str,
) -> Result<(
    crate::dispatch::DispatchPlan,
    crate::dispatch::DispatchSummary,
)> {
    let (plan, summary) = crate::dispatch::dispatch_once(cfg, state, source, now)
        .await
        .context("dispatch_once_with_pending: dispatch_once")?;
    for action in &plan.actions {
        if let crate::dispatch::DispatchAction::NoEligibleAccount {
            issue_number,
            outcome: crate::dispatch::NoEligibleKind::AllCooldown,
            ..
        } = action
        {
            let job = state
                .find_job_by_issue(*issue_number as i64)
                .await
                .with_context(|| {
                    format!("all-cooldown: looking up job for issue {issue_number}")
                })?;
            match job {
                Some(j) => {
                    write_all_cooldown_pending(store, state, &j, now)
                        .await
                        .with_context(|| {
                            format!(
                                "all-cooldown: writing pending workpad for issue {issue_number}"
                            )
                        })?;
                }
                None => {
                    tracing::info!(
                        "dispatch_once_with_pending: issue {issue_number} all-cooldown with no claimed job (audit-only)"
                    );
                }
            }
        }
    }
    Ok((plan, summary))
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    use crate::stage::{
        FollowUpKind, FollowUpRequest, ReasonCode, StageError, StageId, StageOutput, StageStatus,
    };

    fn out(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Plan,
            status,
            summary: "s".into(),
            evidence: vec![],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: code.map(|c| StageError {
                code: c,
                message: "m".into(),
            }),
        }
    }

    #[test]
    fn success_with_no_blocking_follow_up_proceeds() {
        let g = gate_plan(&out(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Proceed);
    }

    #[test]
    fn success_with_blocking_follow_up_is_blocked_dependency() {
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99 first".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        let g = gate_plan(&o);
        assert_eq!(
            g,
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn success_with_blocks_current_job_flag_only_is_also_blocked() {
        let mut o = out(StageStatus::Success, None);
        // kind non_blocking but blocks_current_job true → still blocked.
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "y".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn pending_with_a_pending_code_is_pending_with_that_code() {
        for c in [
            ReasonCode::AmbiguousRequirements,
            ReasonCode::DestructiveCommandApprovalRequired,
            ReasonCode::TestFailureNeedsProductDecision,
            ReasonCode::ImplementationChoiceRequired,
            ReasonCode::TemporaryExternalAccessNeeded,
        ] {
            let g = gate_plan(&out(StageStatus::Pending, Some(c)));
            assert_eq!(g, GateOutcome::Pending(c), "{c:?}");
        }
    }

    #[test]
    fn blocked_with_a_blocked_code_is_blocked_with_that_code() {
        for c in [
            ReasonCode::InvalidWorkflow,
            ReasonCode::MissingRequiredSecret,
            ReasonCode::MissingAccountOrCredential,
            ReasonCode::BlockingDependencyUnresolved,
            ReasonCode::RepoPolicyDenied,
            ReasonCode::IssueNoLongerReadyForAgent,
            ReasonCode::ActiveOvermindPrExists,
        ] {
            let g = gate_plan(&out(StageStatus::Blocked, Some(c)));
            assert_eq!(g, GateOutcome::Blocked(c), "{c:?}");
        }
    }

    #[test]
    fn pending_without_an_error_code_is_invalid_stage_output() {
        let g = gate_plan(&out(StageStatus::Pending, None));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn blocked_with_a_pending_code_is_a_contract_violation() {
        // status=blocked but code is from the pending set → fail closed.
        let g = gate_plan(&out(
            StageStatus::Blocked,
            Some(ReasonCode::AmbiguousRequirements),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn pending_with_a_blocked_code_is_a_contract_violation() {
        let g = gate_plan(&out(
            StageStatus::Pending,
            Some(ReasonCode::RepoPolicyDenied),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn success_with_a_non_null_error_is_a_contract_violation() {
        let g = gate_plan(&out(
            StageStatus::Success,
            Some(ReasonCode::AmbiguousRequirements),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn status_failed_is_failed_with_its_code() {
        let g = gate_plan(&out(
            StageStatus::Failed,
            Some(ReasonCode::InvalidStageOutput),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn wrong_stage_id_is_invalid_stage_output_even_if_success() {
        let mut o = out(StageStatus::Success, None);
        o.stage = StageId::Execute; // a misrouted Execute artifact
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }

    #[test]
    fn malformed_follow_up_request_yields_failed_invalid_follow_up_request() {
        let mut o = out(StageStatus::Success, None);
        // An empty title — the first validator check (title) fires.
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "  ".into(),
            body: "fine".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest)
        );
    }

    #[test]
    fn unsafe_label_yields_failed_invalid_follow_up_request() {
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "ok".into(),
            labels: vec!["-bad".into()],
            blocks_current_job: false,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest)
        );
    }

    #[test]
    fn malformed_dep_hint_yields_failed_invalid_follow_up_request() {
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "fine\nDepends-on: #notanumber".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest)
        );
    }

    #[test]
    fn well_formed_blocking_follow_up_still_blocks_after_validation_layer() {
        // A blocking follow-up that PASSES validation should still be
        // caught by the existing Rule 2 → Blocked(blocking_dependency_
        // unresolved). The validator does not pre-empt Rule 2 on
        // well-formed input.
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "ship #99 first".into(),
            body: "We need #99 to land.\nDepends-on: #99".into(),
            labels: vec!["dependency".into()],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn well_formed_non_blocking_follow_up_does_not_change_proceed() {
        // A non-blocking, fully valid follow-up on a Success stage
        // output must still Proceed. The carry-forward to Workpad is
        // handled in run_plan_stage (orchestration), not by the pure
        // gate function.
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "clean up later".into(),
            body: "free-form body".into(),
            labels: vec!["tech-debt".into()],
            blocks_current_job: false,
        });
        assert_eq!(gate_plan(&o), GateOutcome::Proceed);
    }

    #[test]
    fn malformed_follow_up_takes_precedence_over_blocking_classification() {
        // A blocking follow-up with a malformed body is REJECTED (the
        // contract is the contract) — the gate does NOT silently
        // accept a blocker that fails validation. This is a fail-closed
        // invariant: validation runs BEFORE Rule 2.
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "".into(), // empty title
            body: "ok".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest)
        );
    }

    #[test]
    fn validator_does_not_run_for_execute_or_verify_gate() {
        // D-CR1 / D-MIN15 regression pin: the validator is wired into
        // `gate_plan` ONLY. `gate_execute` and `gate_verify` delegate
        // to the unchanged `gate_stage` body. An Execute Stage Output
        // with a follow-up carrying an unsafe label is NOT rejected as
        // `InvalidFollowUpRequest`; it is processed by `gate_stage`'s
        // existing Rule 2 / status logic. Here we pick a payload where
        // the unsafe label SHOULD have rejected if the validator ran:
        // a non-blocking follow-up with `labels: ["-bad"]` and Success
        // status. The expected outcome from the UNVALIDATED gate is
        // `Proceed` (Rule 2 not triggered because kind is NonBlocking
        // and blocks_current_job is false).
        let mut o = out(StageStatus::Success, None);
        o.stage = StageId::Execute;
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "ok".into(),
            labels: vec!["-bad".into()],
            blocks_current_job: false,
        });
        // If the validator had run, this would be
        // Failed(InvalidFollowUpRequest). With the validator scoped to
        // gate_plan only, gate_execute returns Proceed.
        assert_eq!(gate_execute(&o), GateOutcome::Proceed);
        // Same payload re-pointed at the Verify stage must also Proceed —
        // the test name promises BOTH gates, and `gate_verify` shares the
        // unchanged `gate_stage` body via the same wrapper-only pattern
        // as `gate_execute`. (code-quality review item 4.)
        let mut v = o.clone();
        v.stage = StageId::Verify;
        assert_eq!(gate_verify(&v), GateOutcome::Proceed);
    }

    #[test]
    fn gate_outcome_workpad_state_and_reason_mapping() {
        assert_eq!(GateOutcome::Proceed.workpad_state(), "planning");
        assert_eq!(GateOutcome::Proceed.reason(), None);
        assert_eq!(
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements).workpad_state(),
            "pending"
        );
        assert_eq!(
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements).reason(),
            Some("ambiguous_requirements")
        );
        assert_eq!(
            GateOutcome::Blocked(ReasonCode::RepoPolicyDenied).workpad_state(),
            "blocked"
        );
        assert_eq!(
            GateOutcome::Failed(ReasonCode::InvalidStageOutput).workpad_state(),
            "failed"
        );
        assert_eq!(
            GateOutcome::Failed(ReasonCode::InvalidStageOutput).reason(),
            Some("invalid_stage_output")
        );
    }

    fn out_exec(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Execute,
            status,
            summary: "s".into(),
            evidence: vec![],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: code.map(|c| StageError {
                code: c,
                message: "m".into(),
            }),
        }
    }

    #[test]
    fn gate_execute_proceeds_on_success_with_execute_stage() {
        let g = gate_execute(&out_exec(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Proceed);
    }

    #[test]
    fn gate_execute_rejects_a_plan_artifact_as_invalid_stage_output() {
        // A misrouted plan artifact fed to the execute gate is a hard
        // failure (Rule 1 with expected = Execute), never silently
        // accepted — the mirror of gate_plan rejecting an execute
        // artifact.
        let g = gate_execute(&out(StageStatus::Success, None)); // out() is StageId::Plan
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn gate_execute_pending_blocked_failed_carry_their_codes() {
        assert_eq!(
            gate_execute(&out_exec(
                StageStatus::Pending,
                Some(ReasonCode::AmbiguousRequirements)
            )),
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements)
        );
        assert_eq!(
            gate_execute(&out_exec(
                StageStatus::Blocked,
                Some(ReasonCode::RepoPolicyDenied)
            )),
            GateOutcome::Blocked(ReasonCode::RepoPolicyDenied)
        );
        assert_eq!(
            gate_execute(&out_exec(
                StageStatus::Failed,
                Some(ReasonCode::InvalidStageOutput)
            )),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }

    #[test]
    fn gate_execute_blocking_follow_up_forces_blocked_even_on_success() {
        let mut o = out_exec(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_execute(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn gate_plan_still_rejects_an_execute_artifact_unchanged() {
        // Regression pin for D1: the wrapper preserves gate_plan's
        // behaviour exactly — a misrouted execute artifact fed to
        // gate_plan is STILL Failed(invalid_stage_output).
        let g = gate_plan(&out_exec(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn gate_stage_is_id_parameterized_for_both_stages() {
        // The generalized core: a plan artifact gates clean for
        // expected=Plan and fails for expected=Execute; symmetric for an
        // execute artifact. Rules 2-5 are identical for both.
        let plan_art = out(StageStatus::Success, None);
        let exec_art = out_exec(StageStatus::Success, None);
        assert_eq!(gate_stage(StageId::Plan, &plan_art), GateOutcome::Proceed);
        assert_eq!(
            gate_stage(StageId::Execute, &plan_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
        assert_eq!(
            gate_stage(StageId::Execute, &exec_art),
            GateOutcome::Proceed
        );
        assert_eq!(
            gate_stage(StageId::Plan, &exec_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }

    fn out_verify(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Verify,
            status,
            summary: "s".into(),
            evidence: vec![],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: code.map(|c| StageError {
                code: c,
                message: "m".into(),
            }),
        }
    }

    #[test]
    fn gate_verify_proceeds_on_success_with_verify_stage() {
        let g = gate_verify(&out_verify(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Proceed);
    }

    #[test]
    fn gate_verify_rejects_a_plan_artifact_as_invalid_stage_output() {
        // A misrouted plan artifact fed to the verify gate is a hard
        // failure (Rule 1 with expected = Verify), never silently
        // accepted — the mirror of gate_plan/gate_execute rejecting a
        // foreign artifact.
        let g = gate_verify(&out(StageStatus::Success, None)); // out() is StageId::Plan
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn gate_verify_rejects_an_execute_artifact_as_invalid_stage_output() {
        // Symmetric: a misrouted execute artifact fed to the verify gate
        // is also Failed(invalid_stage_output).
        let g = gate_verify(&out_exec(StageStatus::Success, None)); // out_exec() is StageId::Execute
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn gate_verify_pending_blocked_failed_carry_their_codes() {
        assert_eq!(
            gate_verify(&out_verify(
                StageStatus::Pending,
                Some(ReasonCode::AmbiguousRequirements)
            )),
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements)
        );
        assert_eq!(
            gate_verify(&out_verify(
                StageStatus::Blocked,
                Some(ReasonCode::RepoPolicyDenied)
            )),
            GateOutcome::Blocked(ReasonCode::RepoPolicyDenied)
        );
        assert_eq!(
            gate_verify(&out_verify(
                StageStatus::Failed,
                Some(ReasonCode::InvalidStageOutput)
            )),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }

    #[test]
    fn gate_verify_blocking_follow_up_forces_blocked_even_on_success() {
        let mut o = out_verify(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_verify(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn gate_stage_is_id_parameterized_for_verify_too() {
        // The generalized core extended to the third stage: a verify
        // artifact gates clean for expected=Verify and fails for
        // expected=Plan/Execute; symmetric for plan/execute artifacts
        // against expected=Verify. gate_stage itself is UNCHANGED — this
        // pins that the existing parameterization already covers Verify.
        let plan_art = out(StageStatus::Success, None);
        let exec_art = out_exec(StageStatus::Success, None);
        let verify_art = out_verify(StageStatus::Success, None);
        assert_eq!(
            gate_stage(StageId::Verify, &verify_art),
            GateOutcome::Proceed
        );
        assert_eq!(
            gate_stage(StageId::Verify, &plan_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
        assert_eq!(
            gate_stage(StageId::Verify, &exec_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
        assert_eq!(
            gate_stage(StageId::Plan, &verify_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
        assert_eq!(
            gate_stage(StageId::Execute, &verify_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }
}

#[cfg(test)]
mod runner_tests {
    use super::*;
    use crate::stage::{ReasonCode, StageId, StageStatus};
    use crate::workflow::{RenderedStage, Runner};

    fn shell_stage(cmd: &str) -> RenderedStage {
        RenderedStage {
            id: "plan".into(),
            runner: Runner::Shell,
            rendered: Some(cmd.to_string()),
            skills: vec![],
        }
    }

    fn agent_stage() -> RenderedStage {
        RenderedStage {
            id: "plan".into(),
            runner: Runner::Claude,
            rendered: Some("Plan the issue.".into()),
            skills: vec![],
        }
    }

    #[tokio::test]
    async fn shell_runner_writes_and_reads_a_success_plan_json() {
        let dir = tempfile::tempdir().unwrap();
        let workdir = dir.path().to_path_buf();
        let json = r#"{"stage":"plan","status":"success","summary":"ok",
            "evidence":[],"next_action":"go","follow_up_requests":[],
            "workpad_update":{},"error":null}"#;
        // The shell stage's job is to PRODUCE the artifact. Use a
        // portable heredoc-free command (printf) to write it.
        let cmd = format!(
            "mkdir -p .overmind/stages && printf '%s' '{}' > .overmind/stages/plan.json",
            json
        );
        let runner = LocalStageRunner::new(workdir.clone());
        let out = runner
            .run_stage("plan", &shell_stage(&cmd))
            .await
            .expect("runner ok");
        assert_eq!(out.stage, StageId::Plan);
        assert_eq!(out.status, StageStatus::Success);
        // The artifact and the log both exist under .overmind/.
        assert!(workdir.join(".overmind/stages/plan.json").is_file());
        assert!(workdir.join(".overmind/logs/plan.log").is_file());
    }

    #[tokio::test]
    async fn shell_runner_missing_artifact_is_invalid_stage_output() {
        let dir = tempfile::tempdir().unwrap();
        // A shell command that succeeds but writes NO artifact.
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &shell_stage("true"))
            .await
            .expect("runner ok (the gate, not the runner, fails closed)");
        assert_eq!(out.status, StageStatus::Failed);
        let e = out.error.expect("carries an error");
        assert_eq!(e.code, ReasonCode::InvalidStageOutput);
    }

    #[tokio::test]
    async fn shell_runner_nonzero_exit_is_invalid_stage_output_with_log_tail() {
        let dir = tempfile::tempdir().unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &shell_stage("echo boom-marker 1>&2; exit 3"))
            .await
            .expect("runner returns a failed StageOutput, not Err");
        assert_eq!(out.status, StageStatus::Failed);
        assert_eq!(out.error.unwrap().code, ReasonCode::InvalidStageOutput);
        // The log captured stderr; the diagnostic message mentions the
        // non-zero exit (fallback diagnostic only — does NOT change the
        // outcome away from invalid_stage_output).
        let log = std::fs::read_to_string(dir.path().join(".overmind/logs/plan.log")).unwrap();
        assert!(log.contains("boom-marker"), "log captured stderr");
    }

    #[tokio::test]
    async fn nonzero_exit_with_sentinel_preserves_both_in_message() {
        let dir = tempfile::tempdir().unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        // Shell emits a PENDING sentinel to stdout, writes NO artifact,
        // and exits non-zero. The outcome MUST stay fail-closed and the
        // message MUST carry BOTH the exit code and the sentinel hint.
        let out = runner
            .run_stage(
                "plan",
                &shell_stage("echo 'OVERMIND_STAGE_PENDING: scope unclear'; exit 4"),
            )
            .await
            .expect("runner ok");
        assert_eq!(out.status, StageStatus::Failed);
        let e = out.error.unwrap();
        assert_eq!(e.code, ReasonCode::InvalidStageOutput);
        assert!(
            e.message.contains("exited 4"),
            "message carries the non-zero exit code: {}",
            e.message
        );
        assert!(
            e.message.contains("log sentinel:"),
            "message preserves the sentinel-hint framing: {}",
            e.message
        );
    }

    #[tokio::test]
    async fn nl_sentinel_in_log_only_enriches_message_never_changes_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        // The stage prints a "pending" sentinel but writes NO plan.json.
        // Sentinels are FALLBACK diagnostics: the outcome MUST stay
        // failed/invalid_stage_output, never pending.
        let out = runner
            .run_stage(
                "plan",
                &shell_stage("echo 'OVERMIND_STAGE_PENDING: scope unclear'"),
            )
            .await
            .expect("runner ok");
        // The outcome is fail-closed — NOT pending — even though the
        // log carried an OVERMIND_STAGE_PENDING sentinel.
        assert_eq!(out.status, StageStatus::Failed);
        let e = out.error.unwrap();
        assert_eq!(e.code, ReasonCode::InvalidStageOutput);
        // The message went through the fixed fallback framing, pinning
        // the sentinel-fallback path (not an incidental substring).
        assert!(
            e.message.contains("log sentinel:"),
            "message used the fixed sentinel-hint framing: {}",
            e.message
        );
        // The sentinel text itself is also surfaced for the human.
        assert!(
            e.message.contains("scope unclear") || e.message.contains("OVERMIND_STAGE_PENDING"),
            "sentinel text enriched the diagnostic message: {}",
            e.message
        );
    }

    #[tokio::test]
    async fn agent_runner_reads_a_preexisting_artifact_only() {
        // For agent runners (#47 spawns the agent; #46 only reads the
        // artifact it leaves), a present plan.json is parsed; nothing
        // is spawned.
        let dir = tempfile::tempdir().unwrap();
        let stages = dir.path().join(".overmind/stages");
        std::fs::create_dir_all(&stages).unwrap();
        std::fs::write(
            stages.join("plan.json"),
            r#"{"stage":"plan","status":"pending","summary":"ambig",
               "evidence":[],"next_action":"ask","follow_up_requests":[],
               "workpad_update":{},
               "error":{"code":"ambiguous_requirements","message":"x"}}"#,
        )
        .unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &agent_stage())
            .await
            .expect("runner ok");
        assert_eq!(out.status, StageStatus::Pending);
        assert_eq!(out.error.unwrap().code, ReasonCode::AmbiguousRequirements);
    }

    #[tokio::test]
    async fn agent_runner_absent_artifact_is_invalid_stage_output() {
        let dir = tempfile::tempdir().unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &agent_stage())
            .await
            .expect("runner ok");
        assert_eq!(out.status, StageStatus::Failed);
        assert_eq!(out.error.unwrap().code, ReasonCode::InvalidStageOutput);
    }

    #[tokio::test]
    async fn non_utf8_artifact_is_invalid_stage_output() {
        // AC3 edge: a plan.json that is not valid UTF-8 fails the
        // runner's read_to_string and yields failed/invalid_stage_output
        // (never a forward transition).
        let dir = tempfile::tempdir().unwrap();
        let stages = dir.path().join(".overmind/stages");
        std::fs::create_dir_all(&stages).unwrap();
        std::fs::write(stages.join("plan.json"), [0xff, 0xfe, 0x00]).unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &agent_stage())
            .await
            .expect("runner ok (the gate fails closed, not the runner)");
        assert_eq!(out.status, StageStatus::Failed);
        assert_eq!(out.error.unwrap().code, ReasonCode::InvalidStageOutput);
    }

    #[tokio::test]
    async fn fake_runner_returns_injected_output() {
        let injected = crate::stage::StageOutput {
            stage: StageId::Plan,
            status: StageStatus::Success,
            summary: "injected".into(),
            evidence: vec![],
            next_action: "go".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: None,
        };
        let runner = FakeStageRunner::new(injected.clone());
        let out = runner
            .run_stage("plan", &agent_stage())
            .await
            .expect("fake ok");
        assert_eq!(out, injected);
    }

    #[tokio::test]
    async fn with_artifact_dir_uses_a_custom_root_for_stages_and_logs() {
        let dir = tempfile::tempdir().unwrap();
        let workdir = dir.path().to_path_buf();
        let json = r#"{"stage":"plan","status":"success","summary":"ok",
            "evidence":[],"next_action":"go","follow_up_requests":[],
            "workpad_update":{},"error":null}"#;
        let cmd =
            format!("mkdir -p .om-out/stages && printf '%s' '{json}' > .om-out/stages/plan.json");
        let runner = LocalStageRunner::with_artifact_dir(workdir.clone(), ".om-out");
        let out = runner
            .run_stage("plan", &shell_stage(&cmd))
            .await
            .expect("runner ok");
        assert_eq!(out.stage, StageId::Plan);
        assert_eq!(out.status, StageStatus::Success);
        assert!(
            workdir.join(".om-out/stages/plan.json").is_file(),
            "artifact under the custom root"
        );
        assert!(
            workdir.join(".om-out/logs/plan.log").is_file(),
            "log under the custom root"
        );
        assert!(
            !workdir.join(".overmind").exists(),
            "custom root must not touch the .overmind default"
        );
    }

    #[tokio::test]
    async fn new_still_defaults_to_overmind_root() {
        let dir = tempfile::tempdir().unwrap();
        let workdir = dir.path().to_path_buf();
        let json = r#"{"stage":"plan","status":"success","summary":"ok",
            "evidence":[],"next_action":"go","follow_up_requests":[],
            "workpad_update":{},"error":null}"#;
        let cmd = format!(
            "mkdir -p .overmind/stages && printf '%s' '{json}' > .overmind/stages/plan.json"
        );
        let runner = LocalStageRunner::new(workdir.clone());
        let out = runner
            .run_stage("plan", &shell_stage(&cmd))
            .await
            .expect("runner ok");
        assert_eq!(out.status, StageStatus::Success);
        assert!(workdir.join(".overmind/stages/plan.json").is_file());
        assert!(workdir.join(".overmind/logs/plan.log").is_file());
    }
}

#[cfg(test)]
mod orchestration_tests {
    use super::*;
    use crate::stage::{ReasonCode, StageError, StageId, StageOutput, StageStatus};
    use crate::state::{JobRow, StateStore};
    use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
    use std::io::Write;

    const VALID_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test --workspace\"\n---\n# docs\n";

    struct Fx {
        _dir: tempfile::TempDir,
        repo_path: std::path::PathBuf,
        store: FakeWorkpadStore,
        state: StateStore,
    }

    async fn fixture() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        let mut f = std::fs::File::create(repo_path.join("OVERMIND_WORKFLOW.md")).unwrap();
        f.write_all(VALID_WF.as_bytes()).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        // Seed a claimed JobRow + a claimed Workpad (what #45 leaves).
        let row = JobRow {
            job_id: "job-46".into(),
            attempt_id: "job-46-1".into(),
            issue_number: 46,
            state: "claimed".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(46, "## Overmind Workpad\nclaimed")
            .await
            .unwrap();
        Fx {
            _dir: dir,
            repo_path,
            store,
            state,
        }
    }

    fn injected(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Plan,
            status,
            summary: "s".into(),
            evidence: vec![],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: code.map(|c| StageError {
                code: c,
                message: "m".into(),
            }),
        }
    }

    async fn run(fx: &Fx, runner: &dyn StageRunner) -> GateOutcome {
        // The slug/branch are what the CLI handler resolves via `gh`
        // before the runtime; the fake workflow's templates do not
        // reference {{ repo }}, but we still thread real values so the
        // call site matches the production signature exactly.
        run_plan_stage(
            46,
            &fx.repo_path,
            "Ciscodefran/overmind",
            "main",
            runner,
            &fx.store,
            &fx.state,
        )
        .await
        .expect("infra ok")
    }

    async fn workpad_json(fx: &Fx) -> serde_json::Value {
        let wp = fx.store.find(46).await.unwrap().expect("workpad");
        serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn plannable_issue_proceeds_and_workpad_is_planning() {
        let fx = fixture().await;
        let runner = FakeStageRunner::new(injected(StageStatus::Success, None));
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "planning");
        assert_eq!(v["stage"], "plan");
        assert!(v.get("reason").is_none(), "no reason on a clean proceed");
        // Durable jobs row advanced to planning, still exactly one Workpad.
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        assert_eq!(row.state, "planning");
        assert_eq!(row.stage, "plan");
        assert_eq!(fx.store.comment_count(46), 1);
    }

    #[tokio::test]
    async fn ambiguous_issue_is_pending_with_the_reason_code() {
        let fx = fixture().await;
        let runner = FakeStageRunner::new(injected(
            StageStatus::Pending,
            Some(ReasonCode::AmbiguousRequirements),
        ));
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Pending(ReasonCode::AmbiguousRequirements));
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "pending");
        assert_eq!(v["reason"], "ambiguous_requirements");
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        assert_eq!(row.state, "pending");
    }

    #[tokio::test]
    async fn oversized_policy_issue_is_blocked_with_the_reason_code() {
        let fx = fixture().await;
        let runner = FakeStageRunner::new(injected(
            StageStatus::Blocked,
            Some(ReasonCode::RepoPolicyDenied),
        ));
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Blocked(ReasonCode::RepoPolicyDenied));
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "repo_policy_denied");
        assert!(
            v["human_action"]
                .as_str()
                .unwrap()
                .contains("repo_policy_denied")
                || !v["human_action"].as_str().unwrap().is_empty()
        );
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        assert_eq!(row.state, "blocked");
    }

    #[tokio::test]
    async fn absent_artifact_is_failed_invalid_stage_output() {
        // The real LocalStageRunner with a shell stage that writes
        // nothing → failed/invalid_stage_output end to end.
        let fx = fixture().await;
        let runner = LocalStageRunner::new(fx.repo_path.clone());
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "failed");
        assert_eq!(v["reason"], "invalid_stage_output");
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
    }

    #[tokio::test]
    async fn blocking_follow_up_forces_blocked_even_on_success() {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(
            g,
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "blocking_dependency_unresolved");
    }

    #[tokio::test]
    async fn no_claimed_job_is_an_error_not_a_silent_proceed() {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), VALID_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = FakeStageRunner::new(injected(StageStatus::Success, None));
        // Issue 999 was never claimed → a clear Err, no Workpad, no row.
        let res = run_plan_stage(
            999,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "planning an unclaimed issue must fail loudly");
        assert!(store.find(999).await.unwrap().is_none());
    }

    /// A shell `execute` stage that modifies a tracked file AND writes
    /// the three PR drafts + a schema-valid execute.json under
    /// `.overmind/`. This is the provider-agnostic stand-in for what an
    /// agent does in the container (D3/D5): the COMMAND owns writing the
    /// artifacts; run_execute_stage/the runner never write them.
    const EXEC_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"mkdir -p .overmind/stages .overmind/pr && echo changed > tracked.txt && printf 'T' > .overmind/pr/title.md && printf 'B' > .overmind/pr/body.md && printf 'C' > .overmind/pr/commit_message.md && printf '%s' '{\\\"stage\\\":\\\"execute\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"impl done\\\",\\\"evidence\\\":[\\\"changed-files: tracked.txt\\\",\\\"risk-notes: none\\\"],\\\"next_action\\\":\\\"open PR\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}' > .overmind/stages/execute.json\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";

    /// Seed a claimed job whose worktree_path is already set (what a
    /// prior run-lane persists) plus a claimed Workpad, in `repo_path`
    /// (which doubles as the lane worktree for the test). EXEC_WF is the
    /// committed manifest. Returns (state, store, repo_path tempdir).
    async fn exec_fixture() -> (StateStore, FakeWorkpadStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), EXEC_WF).unwrap();
        std::fs::write(repo_path.join("tracked.txt"), "orig\n").unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-48".into(),
            attempt_id: "job-48-1".into(),
            issue_number: 48,
            state: "planning".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            // A prior run-lane persisted these (D4 precondition).
            worktree_path: Some(repo_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-48".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(48, "## Overmind Workpad\nplanning")
            .await
            .unwrap();
        (state, store, dir)
    }

    #[tokio::test]
    async fn execute_stage_proceeds_and_workpad_is_executing() {
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        // Workpad is `executing` (NOT `planning` — Proceed maps to
        // Executing explicitly in run_execute_stage's caller-side map).
        let wp = store.find(48).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "executing");
        assert_eq!(v["stage"], "execute");
        assert!(v.get("reason").is_none(), "no reason on a clean proceed");
        // Durable jobs row advanced to executing on the execute stage.
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(row.state, "executing");
        assert_eq!(row.stage, "execute");
        // The execute stage modified a TRACKED file + wrote the 3 PR
        // drafts + execute.json (the COMMAND's job, D3).
        assert_eq!(
            std::fs::read_to_string(wt.join("tracked.txt")).unwrap(),
            "changed\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join(".overmind/pr/title.md")).unwrap(),
            "T"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join(".overmind/pr/body.md")).unwrap(),
            "B"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join(".overmind/pr/commit_message.md")).unwrap(),
            "C"
        );
        assert!(wt.join(".overmind/stages/execute.json").is_file());
        // container_id stays None on the shell path (D5).
        assert_eq!(row.container_id, None);
    }

    #[tokio::test]
    async fn execute_stage_requires_a_prior_run_lane_worktree() {
        // D4 precondition: a claimed job whose worktree_path is NULL
        // (run-lane never ran) -> loud Err, no executing transition.
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), EXEC_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-48".into(),
            attempt_id: "job-48-1".into(),
            issue_number: 48,
            state: "planning".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: None, // run-lane NOT run
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = LocalStageRunner::new(repo_path.clone());
        let res = run_execute_stage(
            48,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(
            res.is_err(),
            "execute without a prior run-lane worktree must fail loudly"
        );
        let msg = format!("{:#}", res.unwrap_err());
        assert!(
            msg.contains("run-lane") || msg.contains("worktree"),
            "error must point at the missing lane worktree: {msg}"
        );
        // No executing transition happened (the precondition is checked
        // BEFORE any state mutation).
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(row.state, "planning", "no premature transition");
    }

    #[tokio::test]
    async fn execute_stage_no_claimed_job_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), EXEC_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = LocalStageRunner::new(repo_path.clone());
        let res = run_execute_stage(
            777,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(
            res.is_err(),
            "executing an unclaimed issue must fail loudly"
        );
        assert!(store.find(777).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn execute_stage_missing_execute_json_is_failed_no_pr_side_effects() {
        // D3 negative: the execute command writes NOTHING (no
        // execute.json, no pr drafts). The gate fails closed
        // (Failed/invalid_stage_output); the Workpad/job are `failed`;
        // NO pr drafts exist; #48 ran no git ops.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        // Overwrite the manifest with an execute stage that does nothing.
        let noop_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"true\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), noop_wf).unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok (a missing artifact is a gate Failed, not an Err)");
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
        let wp = store.find(48).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "failed");
        assert_eq!(v["reason"], "invalid_stage_output");
        // NO PR side-effects: the pr/ drafts were never written and no
        // git commit/branch happened (#48 writes no git state).
        assert!(!wt.join(".overmind/pr/title.md").exists());
        assert!(!wt.join(".overmind/pr/body.md").exists());
        assert!(!wt.join(".overmind/pr/commit_message.md").exists());
        assert!(!wt.join(".overmind/stages/execute.json").exists());
    }

    #[tokio::test]
    async fn execute_json_is_schema_validated_via_reused_parse_stage_output() {
        // AC5: master schema-validates execute.json before advancing.
        // The reused read_artifact -> parse_stage_output is the single
        // validator. A syntactically-broken execute.json (extra unknown
        // top-level key) must gate Failed/invalid_stage_output even
        // though the file exists and the command exited 0.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        // execute command writes an execute.json with an UNKNOWN extra
        // field -> parse_stage_output (deny_unknown_fields) rejects it.
        let bad_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"mkdir -p .overmind/stages && printf '%s' '{\\\"stage\\\":\\\"execute\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"x\\\",\\\"evidence\\\":[],\\\"next_action\\\":\\\"n\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null,\\\"sneaky\\\":1}' > .overmind/stages/execute.json\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), bad_wf).unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(
            g,
            GateOutcome::Failed(ReasonCode::InvalidStageOutput),
            "an unknown top-level key is rejected by the reused parse_stage_output"
        );
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
    }

    #[tokio::test]
    async fn execute_stage_misrouted_plan_artifact_is_failed() {
        // The execute command writes a VALID StageOutput but with
        // stage:"plan" -> gate_execute Rule 1 (expected=Execute) rejects
        // it as invalid_stage_output. No PR proceed on a misrouted
        // artifact.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        let wrong = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"mkdir -p .overmind/stages && printf '%s' '{\\\"stage\\\":\\\"plan\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"x\\\",\\\"evidence\\\":[],\\\"next_action\\\":\\\"n\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}' > .overmind/stages/execute.json\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), wrong).unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[tokio::test]
    async fn execute_stage_carries_changed_files_and_risk_in_evidence_no_schema_change() {
        // AC3 / D1: changed-files + risk-notes ride in the EXISTING
        // evidence[] strings (and the opaque workpad_update) — NO
        // StageOutput schema change. The proceed path's parsed output
        // round-trips them through the reused parser.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        // Re-parse the persisted execute.json with the SAME public
        // parser the gate path uses (AC5 single validator) and assert
        // the changed-files/risk-notes evidence survived round-trip.
        let txt = std::fs::read_to_string(wt.join(".overmind/stages/execute.json")).unwrap();
        let parsed = crate::stage::parse_stage_output(&txt).expect("schema-valid");
        assert_eq!(parsed.stage, crate::stage::StageId::Execute);
        assert!(parsed
            .evidence
            .iter()
            .any(|e| e.contains("changed-files: tracked.txt")));
        assert!(parsed.evidence.iter().any(|e| e.contains("risk-notes")));
    }

    #[tokio::test]
    async fn execute_artifact_dir_stays_git_excluded_tracked_change_visible() {
        // D3: the pr drafts + execute.json live under the #47-excluded
        // .overmind/ tree and never appear in `git status`; the tracked
        // file the execute stage modified DOES. Build a real git repo +
        // worktree so the #47 per-worktree exclude is in effect.
        use std::process::Command;
        fn git(p: &std::path::Path, a: &[&str]) {
            let st = Command::new("git").args(a).current_dir(p).status().unwrap();
            assert!(st.success(), "git {a:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), EXEC_WF).unwrap();
        std::fs::write(repo.join("tracked.txt"), "orig\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        // Create the lane worktree + #47 exclude exactly as run-lane
        // would, reusing the merged lane helpers.
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 48, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-48".into(),
            attempt_id: "job-48-1".into(),
            issue_number: 48,
            state: "planning".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-48".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(48, "## Overmind Workpad\nplanning")
            .await
            .unwrap();
        let runner = LocalStageRunner::with_artifact_dir(lane.worktree_path.clone(), ".overmind");
        let g = run_execute_stage(
            48,
            &lane.worktree_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        let porcelain = String::from_utf8_lossy(
            &Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(&lane.worktree_path)
                .output()
                .unwrap()
                .stdout,
        )
        .to_string();
        // The .overmind/ tree (pr drafts + execute.json) is excluded.
        assert!(
            !porcelain.contains(".overmind"),
            "artifact dir must stay git-excluded (status clean for it): {porcelain:?}"
        );
        // The tracked file the execute stage modified IS visible.
        assert!(
            porcelain.contains("tracked.txt"),
            "the tracked-file modification must show in git status: {porcelain:?}"
        );
        // The drafts really exist on disk (just git-excluded).
        assert!(lane.worktree_path.join(".overmind/pr/title.md").is_file());
        assert!(lane.worktree_path.join(".overmind/pr/body.md").is_file());
        assert!(lane
            .worktree_path
            .join(".overmind/pr/commit_message.md")
            .is_file());
        assert!(lane
            .worktree_path
            .join(".overmind/stages/execute.json")
            .is_file());
    }

    /// Mirrors #47's `lane_tests::docker_or_skip` / `docker.rs`'s
    /// `OVERMIND_DOCKER_TESTS` env-gate convention (an early `return` is
    /// a passing libtest skip): CI/local without Docker stays green; opt
    /// in with OVERMIND_DOCKER_TESTS=1.
    fn docker_or_skip() -> bool {
        std::env::var("OVERMIND_DOCKER_TESTS").is_ok()
    }

    #[tokio::test]
    async fn execute_via_lane_container_persists_container_id_when_docker_optin() {
        if !docker_or_skip() {
            eprintln!(
                "execute_via_lane_container_persists_container_id_when_docker_optin: \
                 skipped (set OVERMIND_DOCKER_TESTS=1 to run)"
            );
            return;
        }
        // The execute stage's agent command, run inside ubuntu:24.04 via
        // #47's LaneContainer. Phase 2a: the ubuntu:24.04 lane container
        // has auto_remove=true and NO host bind mount (that is Phase 2c).
        // The agent command's execute.json never reaches the host worktree,
        // so the gate Fails closed (invalid_stage_output). This test pins
        // the container_id wiring + the honest fail-closed outcome — NOT
        // a green pipeline.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        // An "agent" runner stage whose rendered command an agent would
        // run; here we run it via LaneContainer (the D5 seam). EXEC_WF's
        // execute stage is `shell`; override with a `claude` runner +
        // the same artifact-producing command so run_execute_via_container
        // takes the agent arm.
        let agent_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"mkdir -p .overmind/stages .overmind/pr && echo changed > tracked.txt && printf 'T' > .overmind/pr/title.md && printf 'B' > .overmind/pr/body.md && printf 'C' > .overmind/pr/commit_message.md && printf '%s' '{\\\"stage\\\":\\\"execute\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"done\\\",\\\"evidence\\\":[],\\\"next_action\\\":\\\"n\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}'\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), agent_wf).unwrap();
        let g = run_execute_via_container(48, &wt, "Ciscodefran/overmind", "main", &store, &state)
            .await
            .expect("LaneContainer execute infra ok");
        // Phase 2a: the ubuntu:24.04 lane container has auto_remove=true and NO host bind mount (that is Phase 2c). The agent command's execute.json never reaches the host worktree, so the gate Fails closed (invalid_stage_output). This test pins the container_id wiring + the honest fail-closed outcome — NOT a green pipeline.
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        // The container_id was persisted FULL (rebuilt from the JobRow:
        // worktree_path/branch_name/stage_output_path preserved, NOT
        // cleared to NULL — set_job_runtime is a full overwrite).
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert!(
            row.container_id
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            "container_id persisted from the LaneContainer run"
        );
        assert!(
            row.worktree_path.is_some(),
            "the rebuilt RuntimeFields preserved worktree_path (full overwrite, not partial)"
        );
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref()),
            "the rebuilt RuntimeFields preserved worktree_path (full overwrite, not partial)"
        );
        assert_eq!(row.branch_name.as_deref(), Some("overmind/issue-48"));
    }

    #[tokio::test]
    async fn shell_execute_path_persists_no_container_id() {
        // D5: the shell path is unaffected by the agent wiring —
        // container_id stays None (re-pin of the Task-3 assertion at the
        // run_execute_via_container boundary).
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        let g = run_execute_via_container(48, &wt, "Ciscodefran/overmind", "main", &store, &state)
            .await
            .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(
            row.container_id, None,
            "the shell execute path spawns no container"
        );
        // The rebuilt RuntimeFields preserved the #47-persisted fields.
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref())
        );
        assert_eq!(row.stage_output_path.as_deref(), Some(".overmind/stages"));
    }

    /// A workflow whose `execute` stage stages a real change set + the
    /// PR drafts + execute.json, and whose `verify` shell stage runs the
    /// workflow-required validation command and writes a schema-valid
    /// verify.json whose evidence attests the command + the verify.log
    /// path (the Phase-2a evidence convention final_transition_check
    /// validates). The COMMAND owns writing the artifacts (D3 precedent);
    /// run_verify_stage / the runner never write them.
    const VERIFY_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"mkdir -p .overmind/stages .overmind/pr && echo changed > tracked.txt && printf 'T' > .overmind/pr/title.md && printf 'B' > .overmind/pr/body.md && printf 'C' > .overmind/pr/commit_message.md && printf '%s' '{\\\"stage\\\":\\\"execute\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"impl done\\\",\\\"evidence\\\":[\\\"changed-files: tracked.txt\\\"],\\\"next_action\\\":\\\"verify\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}' > .overmind/stages/execute.json\"\n  - id: verify\n    runner: shell\n    command: \"echo verifying-now\"\n---\n# docs\n";

    /// Stage the execute artifacts (change set + pr drafts +
    /// execute.json) into `wt` exactly as a prior #48 execute-issue
    /// would, so the Final Transition Check (Task 4) has real inputs.
    /// Idempotent; called by the verify fixtures + the Task-4 negatives.
    fn stage_execute_artifacts(wt: &std::path::Path) {
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/pr")).unwrap();
        std::fs::write(wt.join("tracked.txt"), "changed\n").unwrap();
        std::fs::write(wt.join(".overmind/pr/title.md"), "T").unwrap();
        std::fs::write(wt.join(".overmind/pr/body.md"), "B").unwrap();
        std::fs::write(wt.join(".overmind/pr/commit_message.md"), "C").unwrap();
        std::fs::write(
            wt.join(".overmind/stages/execute.json"),
            "{\"stage\":\"execute\",\"status\":\"success\",\"summary\":\"impl done\",\
             \"evidence\":[\"changed-files: tracked.txt\"],\"next_action\":\"verify\",\
             \"follow_up_requests\":[],\"workpad_update\":{},\"error\":null}",
        )
        .unwrap();
    }

    /// Write a schema-valid verify.json under `wt/.overmind/stages/`
    /// whose evidence attests `cmd` + the verify.log path. `status`
    /// drives the gate; `cmd`/`extra_evidence` let the Task-4 negatives
    /// perturb a single sub-check. Also touches the referenced
    /// verify.log so sub-check (d) passes on the positive path.
    fn write_verify_json(wt: &std::path::Path, status: &str, cmd: &str, extra_evidence: &[&str]) {
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/logs")).unwrap();
        std::fs::write(wt.join(".overmind/logs/verify.log"), "ok\n").unwrap();
        let mut ev: Vec<String> = vec![
            format!("verify-command: {cmd}"),
            "log: .overmind/logs/verify.log".to_string(),
        ];
        for e in extra_evidence {
            ev.push((*e).to_string());
        }
        let ev_json = serde_json::to_string(&ev).unwrap();
        let err = if status == "failed" {
            "{\"code\":\"invalid_stage_output\",\"message\":\"m\"}"
        } else {
            "null"
        };
        std::fs::write(
            wt.join(".overmind/stages/verify.json"),
            format!(
                "{{\"stage\":\"verify\",\"status\":\"{status}\",\"summary\":\"verified\",\
                 \"evidence\":{ev_json},\"next_action\":\"open PR (deferred to #50)\",\
                 \"follow_up_requests\":[],\"workpad_update\":{{}},\"error\":{err}}}"
            ),
        )
        .unwrap();
    }

    /// Seed a claimed job with a REAL git worktree (so sub-check (e)'s
    /// `git status --porcelain` succeeds). `git init -q -b main`, user
    /// config, OVERMIND_WORKFLOW.md + tracked.txt committed, then a lane
    /// worktree via `ensure_worktree`, `write_worktree_exclude`, and
    /// `stage_execute_artifacts` (which overwrites tracked.txt so git
    /// status is NON-empty). The JobRow is seeded with `worktree_path`
    /// pointing at the lane worktree and `branch_name:
    /// Some("overmind/issue-49")`. Returns `(state, store,
    /// lane_worktree_path, repo_dir, lane_base_dir)` — BOTH TempDirs are
    /// returned so they are not dropped early.
    async fn verify_fixture() -> (
        StateStore,
        FakeWorkpadStore,
        std::path::PathBuf,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        use std::process::Command;
        fn git(p: &std::path::Path, a: &[&str]) {
            let st = Command::new("git").args(a).current_dir(p).status().unwrap();
            assert!(st.success(), "git {a:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        std::fs::write(repo.join("tracked.txt"), "orig\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 49, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        // stage_execute_artifacts overwrites tracked.txt ("changed\n") so
        // `git status --porcelain` is NON-empty (sub-check (e) passes).
        stage_execute_artifacts(&lane.worktree_path);
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-49".into(),
            attempt_id: "job-49-1".into(),
            issue_number: 49,
            state: "executing".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "execute".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-49".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(49, "## Overmind Workpad\nexecuting")
            .await
            .unwrap();
        let wt = lane.worktree_path.clone();
        (state, store, wt, dir, base)
    }

    #[tokio::test]
    async fn verify_stage_proceeds_and_marks_reviewable_workpad_reflects_it() {
        // Post-T4: a clean gate_verify Proceed + a passing
        // final_transition_check sets the durable job.state to the
        // free-form `"reviewable"` marker while the Workpad stays
        // `verifying` and REFLECTS the reviewable outcome in its body
        // (Reviewable is NOT a 9th WorkpadState — D2).
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_verify_stage(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        // Durable jobs row is the free-form `"reviewable"` marker (D2).
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "reviewable");
        assert_eq!(row.stage, "verify");
        assert_eq!(row.container_id, None);
        // The Workpad stays `verifying` but its body REFLECTS reviewable
        // (state still `verifying`; the reason marker is `reviewable`;
        // the summary conveys the #50 deferral). Reviewable is NOT a 9th
        // WorkpadState.
        let wp = store.find(49).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "verifying");
        assert_eq!(v["stage"], "verify");
        assert_eq!(v["reason"], "reviewable");
        assert!(
            wp.body.contains("reviewable") && wp.body.contains("#50"),
            "the Workpad body must reflect the reviewable outcome + the \
             #50 deferral: {}",
            wp.body
        );
    }

    #[tokio::test]
    async fn verify_stage_requires_a_prior_run_lane_worktree() {
        // D4 precondition: a claimed job whose worktree_path is NULL
        // (run-lane never ran) -> loud Err, no verifying transition.
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-49".into(),
            attempt_id: "job-49-1".into(),
            issue_number: 49,
            state: "executing".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "execute".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: None, // run-lane NOT run
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = LocalStageRunner::new(repo_path.clone());
        let res = run_verify_stage(
            49,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(
            res.is_err(),
            "verify without a prior run-lane worktree must fail loudly"
        );
        let msg = format!("{:#}", res.unwrap_err());
        assert!(
            msg.contains("run-lane") || msg.contains("worktree"),
            "error must point at the missing lane worktree: {msg}"
        );
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "executing", "no premature transition");
    }

    #[tokio::test]
    async fn verify_stage_no_claimed_job_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = LocalStageRunner::new(repo_path.clone());
        let res = run_verify_stage(
            778,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(
            res.is_err(),
            "verifying an unclaimed issue must fail loudly"
        );
        assert!(store.find(778).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn verify_stage_missing_verify_json_is_failed() {
        // A missing verify.json -> gate_verify Failed BEFORE the Final
        // Transition Check runs: Workpad/job `failed`, NOT reviewable.
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        let noop_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"true\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), noop_wf).unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_verify_stage(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok (a missing artifact is a gate Failed, not an Err)");
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
        assert_ne!(
            row.state, "reviewable",
            "a failed verify is never reviewable"
        );
        let wp = store.find(49).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "failed");
        assert_eq!(v["reason"], "invalid_stage_output");
    }

    /// A real git repo + lane worktree (the #47 per-worktree exclude in
    /// effect) seeded with the execute change set + pr drafts +
    /// execute.json + VERIFY_WF. Returns (state, store, lane worktree,
    /// the two TempDirs to keep alive).
    async fn verify_real_worktree_fixture() -> (
        StateStore,
        FakeWorkpadStore,
        std::path::PathBuf,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        use std::process::Command;
        fn git(p: &std::path::Path, a: &[&str]) {
            let st = Command::new("git").args(a).current_dir(p).status().unwrap();
            assert!(st.success(), "git {a:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        std::fs::write(repo.join("tracked.txt"), "orig\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 49, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        // The prior execute-issue staged these into the lane worktree.
        stage_execute_artifacts(&lane.worktree_path);
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-49".into(),
            attempt_id: "job-49-1".into(),
            issue_number: 49,
            state: "executing".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "execute".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-49".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(49, "## Overmind Workpad\nexecuting")
            .await
            .unwrap();
        let wt = lane.worktree_path.clone();
        (state, store, wt, dir, base)
    }

    async fn run_verify_real(
        state: &StateStore,
        store: &FakeWorkpadStore,
        wt: &std::path::Path,
    ) -> GateOutcome {
        let runner = LocalStageRunner::with_artifact_dir(wt.to_path_buf(), ".overmind");
        run_verify_stage(
            49,
            wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            store,
            state,
        )
        .await
        .expect("infra ok")
    }

    #[tokio::test]
    async fn final_check_full_pass_marks_reviewable_over_a_real_worktree() {
        // Positive: a real tracked change + pr drafts + execute.json +
        // a verify.json attesting the rendered command + an existing
        // log path -> full final-check pass -> durable `reviewable`,
        // Workpad reflects it.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Proceed);
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "reviewable");
        let wp = store.find(49).await.unwrap().unwrap();
        assert!(wp.body.contains("reviewable") && wp.body.contains("#50"));
    }

    #[tokio::test]
    async fn final_check_a_defensive_non_success_is_failed_not_reviewable() {
        // (a) defensive: a verify.json the gate would Proceed on cannot
        // be non-success (the gate already rejects that). This pins the
        // defensive re-assert by feeding final_transition_check directly
        // a non-success output (gate Proceed is structurally implied for
        // the run_verify_stage path; this exercises the (a) branch).
        let (_state, _store, wt, _d, _b) = verify_real_worktree_fixture().await;
        let bad = StageOutput {
            stage: StageId::Verify,
            status: StageStatus::Failed,
            summary: "s".into(),
            evidence: vec![],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: None,
        };
        let r = final_transition_check(&wt, ".overmind", &bad, Some("echo verifying-now"));
        let (code, detail) = r.expect_err("non-success must fail the final check");
        assert_eq!(code, ReasonCode::InvalidStageOutput);
        assert!(detail.contains("(a)"), "detail: {detail}");
    }

    #[tokio::test]
    async fn final_check_b_missing_command_attestation_is_failed() {
        // (b) negative: verify.json omits the `verify-command:` evidence
        // for the rendered command -> Failed(invalid_stage_output), job
        // failed, NOT reviewable.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        // evidence attests a DIFFERENT command than the rendered one.
        write_verify_json(&wt, "success", "some-other-command", &[]);
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
        assert_ne!(row.state, "reviewable");
        let wp = store.find(49).await.unwrap().unwrap();
        assert!(
            wp.body.contains("invalid_stage_output") && wp.body.contains("(b)"),
            "the Workpad reason must carry the failing sub-check: {}",
            wp.body
        );
    }

    #[tokio::test]
    async fn final_check_c_self_reported_nonzero_exit_is_failed() {
        // (c) negative: an evidence string self-reports `exit-code: 1`
        // while status is success -> Failed.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(
            &wt,
            "success",
            "echo verifying-now",
            &["exit-code: 1 (a sub-command failed)"],
        );
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_d_missing_referenced_log_path_is_failed() {
        // (d) negative: an evidence path token references a file that
        // does not exist under the worktree -> Failed.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(
            &wt,
            "success",
            "echo verifying-now",
            &["log: .overmind/logs/does-not-exist.log"],
        );
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_e_missing_pr_draft_is_failed() {
        // (e) negative: a PR draft is missing -> Failed (verify is
        // inconsistent with the PR draft).
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        std::fs::remove_file(wt.join(".overmind/pr/body.md")).unwrap();
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_e_missing_execute_json_is_failed() {
        // (e) negative: execute.json absent -> verify did not build on a
        // real execute -> Failed.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        std::fs::remove_file(wt.join(".overmind/stages/execute.json")).unwrap();
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_e_empty_change_set_is_failed() {
        // (e) negative: a "success" verify with a zero tracked change
        // set has nothing to review -> Failed. Build a clean lane
        // worktree (no tracked modification) but still stage the
        // artifacts so only the change-set sub-check trips.
        use std::process::Command;
        fn git(p: &std::path::Path, a: &[&str]) {
            assert!(Command::new("git")
                .args(a)
                .current_dir(p)
                .status()
                .unwrap()
                .success());
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 49, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        let wt = lane.worktree_path.clone();
        // Stage the artifacts but DO NOT modify any tracked file (so
        // `git status --porcelain` is empty — only .overmind/ which is
        // excluded).
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/pr")).unwrap();
        std::fs::write(wt.join(".overmind/pr/title.md"), "T").unwrap();
        std::fs::write(wt.join(".overmind/pr/body.md"), "B").unwrap();
        std::fs::write(wt.join(".overmind/pr/commit_message.md"), "C").unwrap();
        std::fs::write(
            wt.join(".overmind/stages/execute.json"),
            "{\"stage\":\"execute\",\"status\":\"success\",\"summary\":\"s\",\
             \"evidence\":[],\"next_action\":\"verify\",\"follow_up_requests\":[],\
             \"workpad_update\":{},\"error\":null}",
        )
        .unwrap();
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-49".into(),
            attempt_id: "job-49-1".into(),
            issue_number: 49,
            state: "executing".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "execute".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(wt.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-49".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(49, "## Overmind Workpad\nexecuting")
            .await
            .unwrap();
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_f_blocking_follow_up_is_failed_defensive() {
        // (f) defensive: a success verify.json carrying a blocking
        // follow-up is gate-Blocked BEFORE the final check (so it never
        // reaches (f) via run_verify_stage). Exercise (f) directly to
        // pin the belt-and-suspenders branch.
        let (_state, _store, wt, _d, _b) = verify_real_worktree_fixture().await;
        let mut o = StageOutput {
            stage: StageId::Verify,
            status: StageStatus::Success,
            summary: "s".into(),
            evidence: vec!["verify-command: echo verifying-now".into()],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: None,
        };
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        let r = final_transition_check(&wt, ".overmind", &o, Some("echo verifying-now"));
        let (code, detail) = r.expect_err("a blocking follow-up must fail (f)");
        assert_eq!(code, ReasonCode::InvalidStageOutput);
        assert!(detail.contains("(f)"), "detail: {detail}");
    }

    #[tokio::test]
    async fn verify_stage_misrouted_execute_artifact_is_failed() {
        // A verify run whose verify.json is actually a `stage:"execute"`
        // artifact -> gate_verify Rule 1 (expected=Verify) rejects it
        // BEFORE the final check; job/Workpad failed, NOT reviewable.
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::write(
            wt.join(".overmind/stages/verify.json"),
            "{\"stage\":\"execute\",\"status\":\"success\",\"summary\":\"x\",\
             \"evidence\":[],\"next_action\":\"n\",\"follow_up_requests\":[],\
             \"workpad_update\":{},\"error\":null}",
        )
        .unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_verify_stage(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn shell_verify_path_persists_no_container_id() {
        // D4: the shell verify path is unaffected by the agent wiring —
        // container_id stays None, the #47/#48-persisted runtime fields
        // are preserved, and a clean run reaches `reviewable`.
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let g = run_verify_via_container(49, &wt, "Ciscodefran/overmind", "main", &store, &state)
            .await
            .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(
            row.container_id, None,
            "the shell verify path spawns no container"
        );
        assert_eq!(row.state, "reviewable");
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref())
        );
        assert_eq!(row.stage_output_path.as_deref(), Some(".overmind/stages"));
    }

    #[tokio::test]
    async fn verify_via_lane_container_persists_container_id_when_docker_optin() {
        if !docker_or_skip() {
            eprintln!(
                "verify_via_lane_container_persists_container_id_when_docker_optin: \
                 skipped (set OVERMIND_DOCKER_TESTS=1 to run)"
            );
            return;
        }
        // F1 (mirrors #48): the ubuntu:24.04 lane container has
        // auto_remove=true and NO host bind mount (that is Phase 2c), so
        // the agent's verify.json never reaches the host worktree -> the
        // gate Fails closed (invalid_stage_output). This test pins the
        // container_id wiring + the honest fail-closed outcome, NOT a
        // green agent pipeline.
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        // Override the verify stage to an agent runner so
        // run_verify_via_container takes the LaneContainer arm.
        let agent_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"true\"\n  - id: verify\n    runner: claude\n    prompt_template: \"echo verifying-now\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), agent_wf).unwrap();
        let g = run_verify_via_container(49, &wt, "Ciscodefran/overmind", "main", &store, &state)
            .await
            .expect("LaneContainer verify infra ok");
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        // The container_id was persisted FULL (rebuilt from the JobRow:
        // worktree_path/branch_name/stage_output_path preserved, NOT
        // cleared to NULL — set_job_runtime is a full overwrite).
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert!(
            row.container_id
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            "container_id persisted from the LaneContainer run"
        );
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref()),
            "the rebuilt RuntimeFields preserved worktree_path (full overwrite, not partial)"
        );
        assert_eq!(row.branch_name.as_deref(), Some("overmind/issue-49"));
        // A fail-closed agent verify is `failed`, never `reviewable`.
        assert_eq!(row.state, "failed");
    }

    // -------------------------------------------------------------------
    // Issue #86 — non-blocking follow-up carry-forward orchestration
    // -------------------------------------------------------------------

    #[tokio::test]
    async fn proceed_with_non_blocking_follow_up_records_carry_forward_evidence() {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        // ONE valid non-blocking follow-up.
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "clean up later".into(),
            body: "Free-form body.\nDepends-on: #42".into(),
            labels: vec!["tech-debt".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        // The Workpad's canonical JSON block carries the structured
        // carry-forward evidence (one entry, with the dep hint parsed).
        let v = workpad_json(&fx).await;
        let arr = v["non_blocking_follow_ups"]
            .as_array()
            .expect("array present on Proceed-with-evidence");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "clean up later");
        assert_eq!(arr[0]["labels"], serde_json::json!(["tech-debt"]));
        assert_eq!(arr[0]["depends_on"], serde_json::json!(["#42"]));
        // Workpad state is still planning (Proceed).
        assert_eq!(v["state"], "planning");
    }

    #[tokio::test]
    async fn proceed_with_no_follow_ups_omits_carry_forward_field() {
        // The skip_if_empty contract keeps the body byte-stable when
        // there are no non-blocking follow-ups.
        let fx = fixture().await;
        let runner = FakeStageRunner::new(injected(StageStatus::Success, None));
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        let v = workpad_json(&fx).await;
        assert!(
            v.get("non_blocking_follow_ups").is_none(),
            "key omitted when empty: {v}"
        );
    }

    #[tokio::test]
    async fn proceed_with_multiple_non_blocking_follow_ups_records_all_in_source_order() {
        // A blocking follow-up triggers Rule 2 → Blocked, not Proceed,
        // so the carry-forward "only-non-blocking" subset is observable
        // only when every entry is non-blocking. Two non-blocking
        // entries; verify BOTH carry forward in source order.
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "first".into(),
            body: "body1".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "second".into(),
            body: "body2\nDepends-on: owner/repo#9".into(),
            labels: vec!["nb".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        let v = workpad_json(&fx).await;
        let arr = v["non_blocking_follow_ups"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["title"], "first");
        assert_eq!(arr[1]["title"], "second");
        assert_eq!(arr[1]["depends_on"], serde_json::json!(["owner/repo#9"]));
    }

    #[tokio::test]
    async fn malformed_follow_up_yields_invalid_follow_up_request_failure_with_typed_sub_reason() {
        // The orchestrator's offending-message synthesizer rebuilds the
        // typed sub-reason (because the pure gate returns one closed
        // code). The Workpad's `reason` is the gate code, and the
        // `offending` text carries the sub-reason wire string + index.
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "ok body".into(),
            labels: vec!["-bad".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "failed");
        assert_eq!(v["reason"], "invalid_follow_up_request");
        // The typed sub-reason wire string is in `offending`.
        let off = v["offending"].as_str().expect("offending present");
        assert!(
            off.contains("unsafe_label"),
            "offending names sub-reason: {off}"
        );
        assert!(
            off.contains("follow_up_requests[0]"),
            "offending names the index: {off}"
        );
    }

    #[tokio::test]
    async fn gemini_g2_offending_text_carries_inner_index_for_unsafe_label() {
        // (gemini G2) The offending text must include the OFFENDING
        // LABEL INDEX inside the rejected follow-up, not just the
        // sub-reason discriminant.
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "ok".into(),
            body: "ok".into(),
            // index 0 is safe, index 1 is unsafe — the rich detail
            // must point to label index 1.
            labels: vec!["ok-label".into(), "bad,csv".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
        let v = workpad_json(&fx).await;
        let off = v["offending"].as_str().unwrap();
        assert!(
            off.contains("unsafe_label at label index 1"),
            "offending carries inner label index: {off}"
        );
    }

    #[tokio::test]
    async fn gemini_g2_offending_text_carries_inner_line_for_malformed_dependency_hint() {
        // (gemini G2) MalformedDependencyHint should surface the body
        // LINE INDEX, not just the discriminant.
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "ok".into(),
            // Body line 0 is prose; line 1 is the malformed hint.
            body: "Some context.\nDepends-on: #notanumber".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidFollowUpRequest));
        let v = workpad_json(&fx).await;
        let off = v["offending"].as_str().unwrap();
        assert!(
            off.contains("malformed_dependency_hint at body line 1"),
            "offending carries body line index: {off}"
        );
    }

    #[tokio::test]
    async fn gemini_g1_non_blocking_follow_ups_persist_across_a_simulated_subsequent_write() {
        // (gemini G1) The Plan stage records the carry-forward; a
        // SUBSEQUENT write_workpad call with `non_blocking_follow_ups
        // = None` (the Execute/Verify/PR-Lifecycle pattern) must
        // PRESERVE the prior value — otherwise #87 cannot consume the
        // durable evidence.
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "remember me".into(),
            body: "body\nDepends-on: #42".into(),
            labels: vec!["tech-debt".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        // After Plan stage: 1 carry-forward recorded.
        let before = workpad_json(&fx).await;
        assert_eq!(
            before["non_blocking_follow_ups"].as_array().unwrap().len(),
            1,
            "Plan-stage carry-forward recorded: {before}"
        );
        // Simulate the Execute pre-write (the lifecycle pattern: passes
        // `None` for non_blocking_follow_ups → preservation path).
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        super::write_workpad(
            &fx.store,
            &row,
            WorkpadState::Executing,
            "execute",
            None,
            None,
            None,
            None,
            None,
            None, // (#89) dry_run_audit (preserve)
        )
        .await
        .expect("write_workpad preservation path");
        let after = workpad_json(&fx).await;
        assert_eq!(after["state"], "executing", "state transitioned: {after}");
        assert_eq!(
            after["non_blocking_follow_ups"].as_array().unwrap().len(),
            1,
            "carry-forward PRESERVED across stage transition: {after}"
        );
        assert_eq!(
            after["non_blocking_follow_ups"][0]["title"], "remember me",
            "exact entry preserved: {after}"
        );
        assert_eq!(
            after["non_blocking_follow_ups"][0]["depends_on"],
            serde_json::json!(["#42"]),
            "dep-hint preserved: {after}"
        );
    }

    // -------------------------------------------------------------------
    // Issue #87 — richer follow_up_evidence carry-forward orchestration
    // -------------------------------------------------------------------

    #[tokio::test]
    async fn proceed_with_mixed_follow_ups_populates_follow_up_evidence_with_both_kinds() {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "nb1".into(),
            body: "body1".into(),
            labels: vec![],
            blocks_current_job: false,
        });
        // A second non-blocking — gate still Proceeds.
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "nb2".into(),
            body: "body2\nDepends-on: #42".into(),
            labels: vec!["nb".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        let v = workpad_json(&fx).await;
        // #87: follow_up_evidence has BOTH entries.
        let evid = v["follow_up_evidence"].as_array().unwrap();
        assert_eq!(evid.len(), 2);
        assert_eq!(evid[0]["kind"], "non_blocking");
        assert_eq!(evid[0]["title"], "nb1");
        assert_eq!(evid[1]["title"], "nb2");
        assert_eq!(evid[1]["depends_on"], serde_json::json!(["#42"]));
        // #86 non_blocking_follow_ups (narrow subset) also populated.
        let nb = v["non_blocking_follow_ups"].as_array().unwrap();
        assert_eq!(nb.len(), 2);
    }

    #[tokio::test]
    async fn blocking_follow_up_populates_follow_up_evidence_even_though_non_blocking_subset_is_empty(
    ) {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::Blocking,
            title: "ship #99 first".into(),
            body: "Required.\nDepends-on: #99".into(),
            labels: vec!["dep".into()],
            blocks_current_job: true,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(
            g,
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
        let v = workpad_json(&fx).await;
        // #87: blocking follow-up IS carried forward in follow_up_evidence.
        let evid = v["follow_up_evidence"].as_array().unwrap();
        assert_eq!(evid.len(), 1, "blocking follow-up captured for #87");
        assert_eq!(evid[0]["kind"], "blocking");
        assert_eq!(evid[0]["title"], "ship #99 first");
        assert_eq!(evid[0]["body"], "Required.\nDepends-on: #99");
        assert_eq!(evid[0]["depends_on"], serde_json::json!(["#99"]));
        // #86 non_blocking_follow_ups stays empty (the field's contract
        // is the non-blocking subset, and there are none here).
        assert!(v.get("non_blocking_follow_ups").is_none(), "skip-if-empty");
    }

    // (gemini G2 — preservation triple-read collapse) Regression pin:
    // a write_workpad call with all THREE preservation args = None
    // PRESERVES every carry-forward from the prior Workpad in a SINGLE
    // store.find read (the collapse). Drives the contract end-to-end:
    // 1) Plan stage writes a Workpad with follow_up_evidence (Some) +
    //    non_blocking_follow_ups (Some) + created_follow_ups (None →
    //    preserved-empty since no prior). 2) Simulate an Execute write
    //    (None, None, None — the lifecycle pattern). 3) Assert all
    //    three carry-forward fields preserved from step 1.
    #[tokio::test]
    async fn gemini_g2_triple_preservation_collapse_preserves_all_carry_forwards() {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::NonBlocking,
            title: "nb".into(),
            body: "body\nDepends-on: #42".into(),
            labels: vec!["tech-debt".into()],
            blocks_current_job: false,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        // After Plan: both follow_up_evidence + non_blocking_follow_ups
        // are populated with the 1 NonBlocking entry.
        let before = workpad_json(&fx).await;
        assert_eq!(before["follow_up_evidence"].as_array().unwrap().len(), 1);
        assert_eq!(
            before["non_blocking_follow_ups"].as_array().unwrap().len(),
            1
        );
        // Simulate the Execute lifecycle write — all three None.
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        super::write_workpad(
            &fx.store,
            &row,
            WorkpadState::Executing,
            "execute",
            None,
            None, // preserve non_blocking
            None, // preserve follow_up_evidence
            None, // preserve created_follow_ups
            None, // preserve held_follow_ups
            None, // (#89) preserve dry_run_audit
        )
        .await
        .expect("preservation collapse path");
        let after = workpad_json(&fx).await;
        assert_eq!(after["state"], "executing", "state transitioned");
        // All three carry-forwards preserved.
        assert_eq!(
            after["follow_up_evidence"].as_array().unwrap().len(),
            1,
            "follow_up_evidence preserved: {after}"
        );
        assert_eq!(
            after["non_blocking_follow_ups"].as_array().unwrap().len(),
            1,
            "non_blocking_follow_ups preserved: {after}"
        );
        // created_follow_ups was empty before; empty + skip_if_empty
        // means the key stays omitted after preservation.
        assert!(
            after.get("created_follow_ups").is_none(),
            "empty created_follow_ups stays omitted: {after}"
        );
    }
}

#[cfg(test)]
mod all_cooldown_pending_tests {
    use super::*;
    use crate::accounts::{AccountSnapshotInput, AuditActorKind};
    use crate::state::{JobRow, StateStore};
    use crate::token_classifier::CooldownRecordInput;
    // MINOR-3: `WorkpadStore` is already in scope via `use super::*;`
    // (plan_gate.rs imports it module-wide) — import ONLY the
    // test-only `extract_json_block`/`FakeWorkpadStore`.
    use crate::workpad::{extract_json_block, FakeWorkpadStore};

    fn acct(id: &str, group: &str) -> AccountSnapshotInput {
        AccountSnapshotInput {
            account_id: id.to_string(),
            alias: format!("{id}-alias"),
            group: group.to_string(),
            provider: "claude".to_string(),
            credential_ref: "env:CLAUDE_TOKEN".to_string(),
            enabled: true,
            weight: 1,
            max_concurrent_leases: 2,
        }
    }

    fn job_row(issue: i64) -> JobRow {
        JobRow {
            job_id: format!("job-{issue}"),
            attempt_id: format!("job-{issue}-att-1"),
            issue_number: issue,
            state: "executing".to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-seed".to_string(),
            lane: "lane-0".to_string(),
            stage: "execute".to_string(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    const NOW: &str = "2026-05-19T00:00:00.000Z";

    #[tokio::test]
    async fn write_all_cooldown_pending_renders_sanitized_pending_workpad() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(
                &[acct("acct-a", "team-a"), acct("acct-b", "team-b")],
                AuditActorKind::Master,
                NOW,
            )
            .await
            .unwrap();
        for (a, until) in [
            ("acct-a", "2099-01-01T00:00:00.000Z"),
            ("acct-b", "2099-06-01T00:00:00.000Z"),
        ] {
            store
                .record_cooldown(
                    &CooldownRecordInput {
                        account_id: a.to_string(),
                        provider: "claude".to_string(),
                        classifier_reason: "rate_limited".to_string(),
                        confidence: "high".to_string(),
                        source: "http_status".to_string(),
                        stage_attempt_id: None,
                        cooldown_started_at: NOW.to_string(),
                        cooldown_until: until.to_string(),
                        clamp_evidence: None,
                    },
                    None,
                    NOW,
                )
                .await
                .unwrap();
        }
        let job = job_row(64);
        store.claim_job(&job).await.unwrap();
        let wp = FakeWorkpadStore::new();
        write_all_cooldown_pending(&wp, &store, &job, NOW)
            .await
            .unwrap();
        let comment = wp.find(64).await.unwrap().expect("a workpad");
        let body = comment.body;
        assert!(body.starts_with(WORKPAD_HEADING));
        let json = extract_json_block(&body).expect("json block");
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["state"], "pending");
        assert_eq!(v["reason"], "all_accounts_cooling_down");
        assert!(
            v["human_action"]
                .as_str()
                .unwrap()
                .contains("2099-01-01T00:00:00.000Z"),
            "human_action carries next_retry_at: {body}"
        );
        let offending = v["offending"].as_str().unwrap();
        assert!(
            offending.len() <= 256,
            "offending within FROZEN 256 bound: {}",
            offending.len()
        );
        assert!(
            offending.contains("acct-a-alias"),
            "alias A shown: {offending}"
        );
        assert!(
            offending.contains("acct-b-alias"),
            "alias B shown (no silent drop): {offending}"
        );
        assert!(
            offending.contains("team-a") && offending.contains("team-b"),
            "both groups: {offending}"
        );
        assert!(
            offending.contains("stage=execute"),
            "AC1 current stage: {offending}"
        );
        assert!(
            offending.contains("next_retry_at=2099-01-01T00:00:00.000Z"),
            "AC1 next_retry_at in offending head: {offending}"
        );
        assert!(
            !offending.contains("(+") && !offending.contains(" more)"),
            "no overflow marker for the 2-account case: {offending}"
        );
        assert!(
            !offending.contains("\"account_id\"") && !body.contains("acct-a\","),
            "raw account_id absent (AC6): {body}"
        );
        assert!(
            offending.contains("disabled=0"),
            "disabled count shown: {offending}"
        );
        let j = store.find_job_by_issue(64).await.unwrap().unwrap();
        assert_eq!(j.state, "pending");
        assert_eq!(j.stage, "execute", "stage preserved");
    }

    #[tokio::test]
    async fn dispatch_once_with_pending_writes_workpad_only_for_all_cooldown() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(&[acct("acct-a", "team-a")], AuditActorKind::Master, NOW)
            .await
            .unwrap();
        store
            .record_cooldown(
                &CooldownRecordInput {
                    account_id: "acct-a".to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: NOW.to_string(),
                    cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                    clamp_evidence: None,
                },
                None,
                NOW,
            )
            .await
            .unwrap();
        let j1 = job_row(91);
        let j2 = job_row(92);
        store.claim_job(&j1).await.unwrap();
        store.claim_job(&j2).await.unwrap();

        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 4
    enabled: true
"#;
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(body.as_bytes()).unwrap();
        let cfg = crate::config::load_from_path(f.path()).unwrap();

        struct Src(Vec<u64>);
        #[async_trait::async_trait]
        impl crate::dispatch::ReadyCandidateSource for Src {
            async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
                Ok(self.0.clone())
            }
        }
        let src = Src(vec![91, 92]);
        let wp = FakeWorkpadStore::new();
        let (plan, _summary) = dispatch_once_with_pending(&cfg, &store, &src, &wp, NOW)
            .await
            .unwrap();
        let all_cd = plan
            .actions
            .iter()
            .filter(|a| {
                matches!(
                    a,
                    crate::dispatch::DispatchAction::NoEligibleAccount {
                        outcome: crate::dispatch::NoEligibleKind::AllCooldown,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(all_cd, 2, "both issues all-cooldown: {plan:?}");
        for issue in [91u64, 92u64] {
            let c = wp.find(issue).await.unwrap().expect("workpad");
            let j = extract_json_block(&c.body).unwrap();
            let v: serde_json::Value = serde_json::from_str(&j).unwrap();
            assert_eq!(v["state"], "pending");
            assert_eq!(v["reason"], "all_accounts_cooling_down");
        }
    }
}
