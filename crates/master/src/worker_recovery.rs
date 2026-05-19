//! Issue #74 (Phase 2c / Slice 4) — worker container & session
//! interruption recovery: the lane-liveness recovery pass.
//!
//! This is the lane-level analogue of #73's `restart_recovery` (job
//! `jobs.state` recovery). It classifies worker-restart / stale-heartbeat
//! / container-exit / tmux-session-interruption / lost-lane state into
//! typed #71 `LaneState`s from DURABLE DB evidence only, and RECORDS a
//! sanitized decision linked to the #71 `reconciliation_state` AC5 ref
//! columns. It NEVER starts a worker/container, NEVER reuses an expired
//! lease, NEVER touches the filesystem/git/docker, and NEVER writes the
//! GitHub Workpad (Workpad rendering of pending/attach guidance is #76 /
//! the #42-family).
//!
//! Structure mirrors #73 EXACTLY: a PURE total deterministic fail-closed
//! [`classify_lane_recovery`] core over a pre-read [`LaneEvidence`]
//! (no I/O; exhaustively unit-tested) plus a thin async
//! [`recover_workers`] orchestrator that does all I/O + the
//! heartbeat-staleness time math + the lease-expiry comparison, reduces
//! it to [`LaneEvidence`], calls the pure core, then RECORDS via #71's
//! existing persistence (`record_reconciliation_decision` +
//! `upsert_reconciliation_state`), degrading an #71-impossible
//! `LaneState::try_transition` PER-JOB (lesson 8b — never whole-pass
//! abort on one job's #71-illegal transition).
//!
//! D4 — AC4 boundary: the master has NO durable container exit-code
//! column (`JobRow` has `container_id` but no `exit_code`; the fine
//! command-vs-test-vs-token-provider exit reason needs the stage-output
//! artifact, which is #75's scope). #74 satisfies AC4 "where evidence
//! permits": it distinguishes the COARSE [`ContainerOutcome`] from the
//! durable evidence shapes it CAN see; exit-code-reason granularity is
//! DEFERRED to #75 (stage output trust). `ContainerOutcome::ProviderFailure`
//! is reserved — #74 has no durable provider-failure signal so it is
//! NEVER produced (folds to `AmbiguousCrash`).
//!
//! D5 — `session_id` is READ-only evidence. `JobRow` has NO `session_id`
//! field (it lives on `ReconciliationStateRow`); the orchestrator derives
//! `session_id_present` from `get_reconciliation_state` (no reconcile row
//! OR `session_id == None` ⇒ session Absent). #74 NEVER writes/populates
//! `session_id` (that is worker / #76-#77 scope).

use crate::reconciliation::{LaneState, RecoveryAction};

/// Heartbeat liveness, reduced from the durable `JobRow.last_heartbeat_at`
/// + the config `stale_threshold_seconds` by the orchestrator (D3). The
///   PURE core never does time math.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatEvidence {
    /// `last_heartbeat_at` present AND `(now - it) <= stale_threshold`.
    Fresh,
    /// `last_heartbeat_at` present but older than `stale_threshold`.
    Stale,
    /// `last_heartbeat_at` is `None`.
    Absent,
}

/// Lease validity, reduced from the additive `active_lease_for_job` read
/// + `now` by the orchestrator (D3). The PURE core never compares times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseEvidence {
    /// An unreleased lease exists AND `expires_at > now`.
    ValidActive,
    /// An unreleased lease exists AND `expires_at <= now`.
    Expired,
    /// No unreleased lease for the job.
    None,
}

/// The pre-read durable evidence for ONE lane (D3). Built entirely by the
/// orchestrator; the PURE [`classify_lane_recovery`] core consumes only
/// this — NO I/O, NO time, NO randomness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneEvidence {
    /// The free-form durable `jobs.state` string.
    pub job_state: String,
    /// The fixed runtime stage (`plan`/`execute`/`verify`).
    pub stage: String,
    pub heartbeat: HeartbeatEvidence,
    pub lease: LeaseEvidence,
    pub container_id_present: bool,
    pub session_id_present: bool,
    pub worktree_path_present: bool,
    pub stage_output_present: bool,
}

/// AC4 — the COARSE container-exit classification #74 can derive from
/// DURABLE evidence (D4). The fine command/test/token-provider reason is
/// DEFERRED to #75. `ProviderFailure` is reserved (never produced by #74
/// — no durable provider-failure signal exists; folds to AmbiguousCrash).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerOutcome {
    CleanCompletion,
    Failure,
    RunnerFailure,
    ProviderFailure,
    AmbiguousCrash,
}

/// The PURE classification result for one lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRecoveryOutcome {
    pub lane_state: LaneState,
    pub recovery: RecoveryAction,
    pub container_outcome: ContainerOutcome,
    /// Operator-safe (D7): ONLY job_id/issue/state/stage/lane-state/
    /// recovery/container-outcome/heartbeat-evidence/lease-evidence
    /// tokens + booleans — NEVER a raw account_id/provider/credential.
    pub rationale: String,
}

/// One per-lane line in the worker-recovery report (D8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredLane {
    pub issue_number: i64,
    pub job_id: String,
    pub lane_state: LaneState,
    pub recovery: RecoveryAction,
    pub container_outcome: ContainerOutcome,
    pub from_lane_state: Option<LaneState>,
    pub to_lane_state: LaneState,
    pub rationale: String,
}

/// The typed worker-recovery report (D8) with aggregate counts. Mirrors
/// #73's `RestartRecoveryReport` shape.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkerRecoveryReport {
    pub lanes: Vec<RecoveredLane>,
    pub total: usize,
    pub resumed_same_worker: usize,
    pub requeued: usize,
    pub wait_retry: usize,
    pub attach_needed: usize,
    pub terminal: usize,
    /// Lanes that need operator attention — the CLI exit-2 trigger:
    /// any `AttachNeeded`/`AttachManually` outcome OR a lane whose
    /// recovery `LaneState::try_transition` from a prior reconcile row's
    /// lane_state was #71-impossible (degraded PER-JOB — durable
    /// lane_state LEFT UNCHANGED, the pass CONTINUES; lesson 8b).
    pub needs_attention: usize,
}

/// Has the job advanced past `stage` (used by branch 7 — a possibly
/// complete stage where liveness is lost)? Uses #71's `stage_rank`
/// ordering (`plan`=0 < `execute`=1 < `verify`=2); the durable
/// `job_state` strings map to a runtime stage rank via the same fixed
/// runtime. Conservative: any unknown token => NOT advanced.
fn job_advanced_past_stage(job_state: &str, stage: &str) -> bool {
    // The fixed runtime: `planning`->plan, `executing`->execute,
    // `verifying`->verify; `reviewable`/`pr_opened` are past `verify`.
    let js_rank = match job_state {
        "claimed" | "pending" | "planning" => 0u8,
        "executing" => 1,
        "verifying" => 2,
        "reviewable" | "pr_opened" => 3,
        _ => return false,
    };
    let stage_rank = match crate::reconciliation::stage_rank(stage) {
        Some(r) => r,
        None => return false,
    };
    js_rank > stage_rank
}

/// The PURE, total, deterministic, fail-closed lane-recovery classifier
/// (D3). NO I/O, NO time, NO randomness — the orchestrator pre-reduces
/// all evidence (incl. the heartbeat-staleness time math and the
/// lease-expiry comparison) into [`LaneEvidence`]. Precedence is exactly
/// the locked D3 8-branch order; an unknown/inconsistent combination is
/// fail-closed `AttachNeeded` (the issue's "no magical recovery from
/// unknown worktree or session state"). Every produced `LaneState`/
/// `RecoveryAction` is a #71 enum value; the `rationale` is operator-safe
/// (D7): only job_state/stage/lane-state/recovery/container-outcome +
/// heartbeat/lease evidence tokens + booleans — NEVER a raw
/// account_id/provider/credential.
///
/// D4 — AC4 boundary: `ContainerOutcome` is COARSE (the durable evidence
/// the master can see). The fine command-vs-test-vs-token-provider exit
/// reason needs the stage-output artifact and is DEFERRED to #75.
/// `ContainerOutcome::ProviderFailure` is reserved and NEVER produced
/// here (no durable provider-failure signal exists at #74).
pub fn classify_lane_recovery(e: &LaneEvidence) -> LaneRecoveryOutcome {
    use ContainerOutcome::*;
    use HeartbeatEvidence as H;
    use LeaseEvidence as L;

    let mk = |lane_state: LaneState,
              recovery: RecoveryAction,
              container_outcome: ContainerOutcome,
              why: &str|
     -> LaneRecoveryOutcome {
        LaneRecoveryOutcome {
            lane_state,
            recovery,
            container_outcome,
            rationale: format!(
                "lane recovery: state={} job_state={:?} stage={:?} \
                 lane_state={} recovery={} container_outcome={:?} \
                 heartbeat={:?} lease={:?} container={} session={} \
                 worktree={} stage_output={} — {}",
                lane_state.as_str(),
                e.job_state,
                e.stage,
                lane_state.as_str(),
                recovery.as_str(),
                container_outcome,
                e.heartbeat,
                e.lease,
                e.container_id_present,
                e.session_id_present,
                e.worktree_path_present,
                e.stage_output_present,
                why,
            ),
        }
    };

    // Branch 1: terminal job_state — nothing to recover.
    if e.job_state == "done" {
        return mk(
            LaneState::Done,
            RecoveryAction::None,
            CleanCompletion,
            "terminal job_state done",
        );
    }
    if e.job_state == "failed" {
        return mk(
            LaneState::Failed,
            RecoveryAction::None,
            Failure,
            "terminal job_state failed",
        );
    }

    let is_plan_stage = crate::reconciliation::stage_rank(&e.stage) == Some(0);

    // Branch 2: AC2 same-worker grace-window — the ONLY same-worker path.
    if e.heartbeat == H::Fresh
        && e.lease == L::ValidActive
        && e.container_id_present
        && e.worktree_path_present
        && (e.session_id_present || is_plan_stage)
    {
        return mk(
            LaneState::Running,
            RecoveryAction::ResumeSameWorker,
            CleanCompletion,
            "AC2 same-worker grace window: consistent live evidence + valid lease",
        );
    }

    // Branch 3: stale within grace, still leased, worktree present — wait.
    if e.heartbeat == H::Stale && e.lease == L::ValidActive && e.worktree_path_present {
        return mk(
            LaneState::Stuck,
            RecoveryAction::WaitRetry,
            AmbiguousCrash,
            "stale heartbeat within grace but lease still valid — wait, do not requeue",
        );
    }

    // Branch 4: AC3 expired lease — never silently reuse.
    if e.lease == L::Expired {
        if e.worktree_path_present && e.container_id_present {
            return mk(
                LaneState::Crashed,
                RecoveryAction::Requeue,
                RunnerFailure,
                "AC3 expired lease with recoverable worktree+container evidence — requeue",
            );
        }
        return mk(
            LaneState::AttachNeeded,
            RecoveryAction::AttachManually,
            AmbiguousCrash,
            "AC3 expired lease without recoverable evidence — attach manually",
        );
    }

    // Branch 5: lost worker/session, no progress evidence — and NO
    // leftover container (a present `container_id` with no heartbeat /
    // lease / progress is NOT a clean lost-lane requeue; it is genuinely
    // ambiguous and falls THROUGH to branch 6, the more AC4-correct
    // classification). The `!e.container_id_present` guard is what makes
    // branch 6 reachable (without it B5's guard subsumes B6's).
    if e.heartbeat == H::Absent
        && e.lease == L::None
        && !e.stage_output_present
        && !e.container_id_present
    {
        if e.worktree_path_present {
            return mk(
                LaneState::Crashed,
                RecoveryAction::Requeue,
                AmbiguousCrash,
                "lost worker/session, no progress, no container, recoverable worktree — requeue",
            );
        }
        return mk(
            LaneState::AttachNeeded,
            RecoveryAction::AttachManually,
            AmbiguousCrash,
            "lost worker/session, no progress, no container, no worktree — attach manually",
        );
    }

    // Branch 6: ambiguous crash — container present (leftover), heartbeat
    // absent, lease not valid, no progress. Reachable because branch 5
    // now excludes the container-present case (`!e.container_id_present`).
    if e.container_id_present
        && e.heartbeat == H::Absent
        && e.lease != L::ValidActive
        && !e.stage_output_present
    {
        return mk(
            LaneState::AttachNeeded,
            RecoveryAction::AttachManually,
            AmbiguousCrash,
            "ambiguous crash: container present, heartbeat absent, lease not valid",
        );
    }

    // Branch 7: a stage may have completed but liveness lost — never
    // auto-resume a possibly-complete stage.
    if e.stage_output_present && e.heartbeat != H::Fresh {
        let co = if job_advanced_past_stage(&e.job_state, &e.stage) {
            CleanCompletion
        } else {
            AmbiguousCrash
        };
        return mk(
            LaneState::AttachNeeded,
            RecoveryAction::AttachManually,
            co,
            "stage output present but liveness lost — conservative attach (no auto-resume)",
        );
    }

    // Branch 8: residual / any unknown / inconsistent — fail-closed.
    mk(
        LaneState::AttachNeeded,
        RecoveryAction::AttachManually,
        AmbiguousCrash,
        "fail-closed: unknown/inconsistent evidence — no magical recovery",
    )
}

/// RFC3339-string time compare: `a > b` lexically. RFC3339 UTC `Z`
/// timestamps with fixed millisecond precision (the codebase's
/// `protocol::now_rfc3339` shape) sort lexically == chronologically.
/// PURE helper used ONLY by the orchestrator for the staleness/expiry
/// reduction — the classifier core never touches time.
fn rfc3339_gt(a: &str, b: &str) -> bool {
    a > b
}

/// Subtract `stale_threshold_seconds` from a `now` RFC3339 string,
/// yielding the oldest still-Fresh boundary. Fail-closed: an unparseable
/// `now` yields `None` so the caller treats heartbeat as NOT Fresh
/// (Stale/Absent — never a spurious resume).
fn stale_boundary(now: &str, stale_threshold_seconds: u64) -> Option<String> {
    use chrono::{DateTime, Utc};
    let now_dt: DateTime<Utc> = now.parse().ok()?;
    let boundary = now_dt - chrono::Duration::seconds(stale_threshold_seconds as i64);
    Some(
        boundary
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .to_string(),
    )
}

/// The thin async worker/lane-recovery orchestrator (D6/D8). It
/// enumerates every non-terminal job via #73's EXISTING
/// `state::list_non_terminal_jobs` (reuse — NO new enumerate) and
/// iterates those enumerated `JobRow`s DIRECTLY (mirrors #73's
/// `recover_on_restart` loop EXACTLY — NO `find_job_by_issue` re-read;
/// a per-issue re-read would N×-inflate processing when two
/// non-terminal rows share an issue, and the enumerated row already
/// carries state/stage/container_id/worktree_path/stage_output_path/
/// last_heartbeat_at/job_id/attempt_id/issue_number/workpad_comment_id/
/// branch_name/pr_number/pr_url). Per row it additionally pre-reads the
/// D2 `active_lease_for_job` and `session_id` presence from
/// `get_reconciliation_state` (`JobRow` has no `session_id`), does the
/// heartbeat-staleness time math + the lease-expiry comparison, builds
/// [`LaneEvidence`], calls the PURE [`classify_lane_recovery`], then
/// RECORDS a sanitized decision via #71's EXISTING persistence
/// (`record_reconciliation_decision` + `upsert_reconciliation_state`,
/// carrying the AC5 ref columns from the enumerated JobRow so the
/// decision is durably LINKED to worktree/checkpoint evidence — AC5).
/// An #71-impossible `LaneState::try_transition` from a prior reconcile
/// row's lane_state is degraded PER-JOB (needs_attention++, durable
/// lane_state LEFT UNCHANGED — `reconciled_at`/`decision`/
/// `recovery_action`/`rationale` ARE still rewritten, only `lane_state`
/// is held — the pass CONTINUES — lesson 8b); ONLY a genuine infra `?`
/// error aborts the whole pass. The narrow AC3 Stuck->Crashed/Requeue
/// case is legal-nearest-remapped to Retryable+Requeue BEFORE the
/// try_transition gate (see the inline comment). #74 DECIDES + RECORDS
/// ONLY — it NEVER starts a worker/container, NEVER reuses an expired
/// lease, NEVER touches FS/git/docker, NEVER writes the GitHub Workpad
/// (Workpad rendering is #76).
pub async fn recover_workers(
    state: &crate::state::StateStore,
    stale_threshold_seconds: u64,
    now: &str,
) -> anyhow::Result<WorkerRecoveryReport> {
    use crate::reconciliation::{JobClaimState, ReconciliationDecision};
    use crate::state::{ReconciliationDecisionInput, ReconciliationStateRow};
    use anyhow::Context as _;

    let jobs = state
        .list_non_terminal_jobs()
        .await
        .context("worker recovery: enumerating non-terminal jobs")?;
    let boundary = stale_boundary(now, stale_threshold_seconds);
    let mut report = WorkerRecoveryReport::default();

    // Iterate the enumerated `list_non_terminal_jobs` rows DIRECTLY
    // (mirror #73's `recover_on_restart` loop EXACTLY — it uses each
    // enumerated `job.*` field directly, NO `find_job_by_issue` re-read).
    // The enumerated `JobRow` already carries every field this
    // orchestrator needs (state, stage, container_id, worktree_path,
    // stage_output_path, last_heartbeat_at, job_id, attempt_id,
    // issue_number, workpad_comment_id, branch_name, pr_number, pr_url).
    // A per-issue re-read would N×-inflate processing when two
    // non-terminal `jobs` rows share an issue (each row IS a distinct
    // lane and must be processed once — no dedup, no duplicate
    // reconciliation_decisions).
    for job in jobs {
        // Heartbeat evidence — orchestrator time math (D3). Fail-closed:
        // unparseable boundary => never Fresh.
        let heartbeat = match (&job.last_heartbeat_at, &boundary) {
            (Some(hb), Some(b)) => {
                if rfc3339_gt(hb, b) || hb == b {
                    HeartbeatEvidence::Fresh
                } else {
                    HeartbeatEvidence::Stale
                }
            }
            (Some(_), None) => HeartbeatEvidence::Stale,
            (None, _) => HeartbeatEvidence::Absent,
        };

        // Lease evidence — orchestrator expiry compare (D3).
        let active = state
            .active_lease_for_job(&job.job_id)
            .await
            .with_context(|| format!("worker recovery: active_lease_for_job {}", job.job_id))?;
        let lease = match active {
            Some(a) => {
                if rfc3339_gt(&a.expires_at, now) {
                    LeaseEvidence::ValidActive
                } else {
                    LeaseEvidence::Expired
                }
            }
            None => LeaseEvidence::None,
        };

        // session_id is on ReconciliationStateRow, NOT JobRow (D5). No
        // row OR session_id None => session Absent.
        let prior = state
            .get_reconciliation_state(&job.job_id)
            .await
            .with_context(|| format!("worker recovery: get_reconciliation_state {}", job.job_id))?;
        let session_id_present = prior.as_ref().and_then(|r| r.session_id.as_ref()).is_some();

        let evidence = LaneEvidence {
            job_state: job.state.clone(),
            stage: job.stage.clone(),
            heartbeat,
            lease,
            container_id_present: job.container_id.is_some(),
            session_id_present,
            worktree_path_present: job.worktree_path.is_some(),
            stage_output_present: job.stage_output_path.is_some(),
        };

        let outcome = classify_lane_recovery(&evidence);

        // Validate the durable LaneState transition from the prior
        // reconcile row's lane_state (if any) via #71 try_transition.
        // Per-job degrade on an #71-impossible transition (lesson 8b):
        // do NOT change lane_state, surface needs_attention, CONTINUE
        // the pass.
        let from_lane = prior.as_ref().map(|r| r.lane_state);
        let mut want_lane = outcome.lane_state;
        let mut recovery = outcome.recovery;
        let mut container_outcome = outcome.container_outcome;
        let mut rationale = outcome.rationale.clone();

        // AC3 legal-nearest-recovery-target remap (NARROW, applied
        // BEFORE the try_transition gate, ONLY for the one canonical
        // AC3 case): #71's `Stuck` allowed set is
        // `[Stuck, Retryable, Failed, AttachNeeded, Running]` — it does
        // NOT include `Crashed`. The canonical AC3 path is: pass 1
        // records `Stuck` (B3: stale heartbeat + ValidActive lease +
        // worktree); the lease later expires; pass 2's classifier wants
        // `Crashed`+`Requeue` (B4-expired-recoverable). Without this
        // remap `Stuck.try_transition(Crashed)` is Err, the generic
        // degrade below would pin the lane at `Stuck`+`AttachManually`
        // and the AC3-mandated requeue would be SUPPRESSED. So: when the
        // classifier wants exactly `(Crashed, Requeue)` AND the prior
        // reconcile-row lane_state is `Stuck` (i.e. `Stuck ->Crashed` is
        // #71-illegal), record `Retryable`+`Requeue` instead — `Stuck ->
        // Retryable` IS legal per #71 and `Retryable`+`Requeue` still
        // satisfies AC3 ("expired/ambiguous lease → requeue, never
        // silently reused"). This is NOT a broad silent remap: it fires
        // ONLY for prior==Stuck && want==(Crashed,Requeue).
        if from_lane == Some(LaneState::Stuck)
            && want_lane == LaneState::Crashed
            && recovery == crate::reconciliation::RecoveryAction::Requeue
        {
            want_lane = LaneState::Retryable;
            // recovery stays Requeue (AC3 honored); container_outcome
            // unchanged (still the classifier's RunnerFailure).
            rationale = format!(
                "AC3 legal-nearest-recovery-target remap: prior \
                 lane_state Stuck cannot transition to Crashed (#71 \
                 Stuck allowed set excludes Crashed); recording \
                 Retryable+Requeue instead (Stuck->Retryable is legal; \
                 the expired lease is still requeued, never reused) — {}",
                outcome.rationale,
            );
        }

        let mut to_lane = want_lane;
        let mut impossible = false;
        if let Some(from) = from_lane {
            if let Err(e) = from.try_transition(want_lane) {
                impossible = true;
                to_lane = from; // unchanged
                recovery = crate::reconciliation::RecoveryAction::AttachManually;
                container_outcome = ContainerOutcome::AmbiguousCrash;
                rationale = format!(
                    "operator attention required (manual reconcile): \
                     impossible lane transition {}->{} ({}); durable \
                     lane_state left unchanged at '{}'; recovery wanted \
                     {} — {}",
                    e.from,
                    e.to,
                    e.kind,
                    from.as_str(),
                    want_lane.as_str(),
                    outcome.rationale,
                );
            }
        }

        // Record the sanitized decision (#71 persistence — AC6). The
        // claim_state is the pure #71 classifier over the durable
        // jobs.state (no PR hint needed here — recovery records lane
        // liveness; the claim vocabulary is recorded for the #71 row
        // completeness, consistent with #72/#73).
        let claim_state = crate::reconciliation::classify_job(&job.state, job.pr_number.is_some());
        let decision = match recovery {
            crate::reconciliation::RecoveryAction::ResumeSameWorker => {
                ReconciliationDecision::Resume
            }
            crate::reconciliation::RecoveryAction::Requeue => ReconciliationDecision::Requeue,
            crate::reconciliation::RecoveryAction::WaitRetry => ReconciliationDecision::Resume,
            crate::reconciliation::RecoveryAction::AttachManually => {
                ReconciliationDecision::PendingAttach
            }
            _ => ReconciliationDecision::Proceed,
        };

        state
            .record_reconciliation_decision(
                &ReconciliationDecisionInput {
                    job_id: job.job_id.clone(),
                    attempt_id: job.attempt_id.clone(),
                    issue_number: job.issue_number,
                    from_claim_state: prior.as_ref().map(|r| r.claim_state),
                    to_claim_state: claim_state,
                    from_lane_state: from_lane,
                    to_lane_state: to_lane,
                    decision,
                    recovery_action: recovery,
                    stage: job.stage.clone(),
                    stage_attempt_id: None,
                    rationale: rationale.clone(),
                },
                now,
            )
            .await
            .with_context(|| {
                format!(
                    "worker recovery: record_reconciliation_decision {}",
                    job.job_id
                )
            })?;

        state
            .upsert_reconciliation_state(&ReconciliationStateRow {
                job_id: job.job_id.clone(),
                attempt_id: job.attempt_id.clone(),
                issue_number: job.issue_number,
                claim_state,
                lane_state: to_lane,
                decision,
                recovery_action: recovery,
                stage: job.stage.clone(),
                stage_attempt_id: None,
                lease_id: None,
                cooldown_id: None,
                workpad_comment_id: Some(job.workpad_comment_id.clone()),
                branch_name: job.branch_name.clone(),
                pr_number: job.pr_number.clone(),
                pr_url: job.pr_url.clone(),
                worktree_path: job.worktree_path.clone(),
                container_id: job.container_id.clone(),
                session_id: prior.as_ref().and_then(|r| r.session_id.clone()),
                reconciled_at: now.to_string(),
                created_at: prior
                    .as_ref()
                    .map(|r| r.created_at.clone())
                    .unwrap_or_else(|| now.to_string()),
                updated_at: now.to_string(),
            })
            .await
            .with_context(|| {
                format!(
                    "worker recovery: upsert_reconciliation_state {}",
                    job.job_id
                )
            })?;

        match recovery {
            crate::reconciliation::RecoveryAction::ResumeSameWorker => {
                report.resumed_same_worker += 1
            }
            crate::reconciliation::RecoveryAction::Requeue => report.requeued += 1,
            crate::reconciliation::RecoveryAction::WaitRetry => report.wait_retry += 1,
            crate::reconciliation::RecoveryAction::AttachManually => {
                report.attach_needed += 1;
                report.needs_attention += 1;
            }
            crate::reconciliation::RecoveryAction::None => report.terminal += 1,
            _ => {}
        }
        if impossible {
            report.needs_attention += 1;
        }
        // claim_state is recorded; suppress unused warning when the
        // JobClaimState import is otherwise only used transitively.
        let _ = JobClaimState::Active;

        report.lanes.push(RecoveredLane {
            issue_number: job.issue_number,
            job_id: job.job_id.clone(),
            lane_state: to_lane,
            recovery,
            container_outcome,
            from_lane_state: from_lane,
            to_lane_state: to_lane,
            rationale,
        });
        report.total += 1;
    }
    Ok(report)
}

#[cfg(test)]
mod classify_tests {
    use super::*;
    use crate::reconciliation::{LaneState, RecoveryAction};

    #[allow(clippy::too_many_arguments)]
    fn ev(
        job_state: &str,
        stage: &str,
        hb: HeartbeatEvidence,
        lease: LeaseEvidence,
        container: bool,
        session: bool,
        worktree: bool,
        stage_output: bool,
    ) -> LaneEvidence {
        LaneEvidence {
            job_state: job_state.to_string(),
            stage: stage.to_string(),
            heartbeat: hb,
            lease,
            container_id_present: container,
            session_id_present: session,
            worktree_path_present: worktree,
            stage_output_present: stage_output,
        }
    }

    #[test]
    fn b1_terminal_done_is_done_none_clean() {
        let o = classify_lane_recovery(&ev(
            "done",
            "verify",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Done);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.container_outcome, ContainerOutcome::CleanCompletion);
    }

    #[test]
    fn b1_terminal_failed_is_failed_none_failure() {
        let o = classify_lane_recovery(&ev(
            "failed",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            true,
            true,
            true,
            true,
        ));
        assert_eq!(o.lane_state, LaneState::Failed);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.container_outcome, ContainerOutcome::Failure);
    }

    #[test]
    fn b2_same_worker_grace_window_resume_with_session() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Fresh,
            LeaseEvidence::ValidActive,
            true,
            true,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Running);
        assert_eq!(o.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(o.container_outcome, ContainerOutcome::CleanCompletion);
        assert!(!o.rationale.contains("acct"));
    }

    #[test]
    fn b2_same_worker_grace_window_plan_stage_no_session_yet() {
        let o = classify_lane_recovery(&ev(
            "planning",
            "plan",
            HeartbeatEvidence::Fresh,
            LeaseEvidence::ValidActive,
            true,
            false,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Running);
        assert_eq!(o.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(o.container_outcome, ContainerOutcome::CleanCompletion);
    }

    #[test]
    fn b2_no_resume_when_session_absent_and_not_plan_stage() {
        // execute stage, session absent => NOT the same-worker path =>
        // fail-closed AttachNeeded (residual branch 8).
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Fresh,
            LeaseEvidence::ValidActive,
            true,
            false,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b3_stale_but_leased_with_worktree_is_stuck_wait_retry() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Stale,
            LeaseEvidence::ValidActive,
            true,
            true,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Stuck);
        assert_eq!(o.recovery, RecoveryAction::WaitRetry);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b4_expired_lease_recoverable_is_crashed_requeue_runner_failure() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Stale,
            LeaseEvidence::Expired,
            true,
            true,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Crashed);
        assert_eq!(o.recovery, RecoveryAction::Requeue);
        assert_eq!(o.container_outcome, ContainerOutcome::RunnerFailure);
    }

    #[test]
    fn b4_expired_lease_no_recoverable_evidence_is_attach() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::Expired,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b5_lost_worker_no_progress_with_worktree_is_crashed_requeue() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            false,
            false,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::Crashed);
        assert_eq!(o.recovery, RecoveryAction::Requeue);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b5_lost_worker_no_progress_no_worktree_is_attach() {
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b6_container_present_absent_hb_not_valid_lease_no_progress_is_attach() {
        // container present, heartbeat Absent, lease None (not ValidActive),
        // no stage_output, worktree present. Branch 5 now EXCLUDES the
        // container-present case (its guard carries `!container_id_present`),
        // so this leftover-container/no-liveness shape FALLS THROUGH B5 and
        // is classified by branch 6 (AttachNeeded — genuinely ambiguous,
        // not a clean lost-lane requeue). This is what makes B6 reachable.
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            true,
            false,
            true,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b7_stage_output_present_hb_not_fresh_is_attach_ambiguous() {
        // stage_output present, heartbeat Stale, job_state NOT advanced
        // past stage => AttachNeeded + AmbiguousCrash (conservative: never
        // auto-resume a possibly-complete stage).
        let o = classify_lane_recovery(&ev(
            "executing",
            "execute",
            HeartbeatEvidence::Stale,
            LeaseEvidence::None,
            false,
            false,
            false,
            true,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn b7_stage_output_present_job_advanced_is_attach_clean() {
        // stage_output present, heartbeat Stale, job_state == "verifying"
        // while stage == "plan" => job advanced past the stage =>
        // AttachNeeded but ContainerOutcome::CleanCompletion.
        let o = classify_lane_recovery(&ev(
            "verifying",
            "plan",
            HeartbeatEvidence::Stale,
            LeaseEvidence::None,
            false,
            false,
            false,
            true,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::CleanCompletion);
    }

    #[test]
    fn b8_residual_unknown_is_fail_closed_attach() {
        let o = classify_lane_recovery(&ev(
            "weird-unknown",
            "bogus-stage",
            HeartbeatEvidence::Absent,
            LeaseEvidence::None,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.container_outcome, ContainerOutcome::AmbiguousCrash);
    }

    #[test]
    fn never_resume_running_on_unknown_session_or_worktree() {
        // The issue invariant: unknown worktree/session => NEVER
        // Running/ResumeSameWorker. Exhaustively: for every hb/lease combo,
        // if worktree is absent the result is NEVER ResumeSameWorker.
        for hb in [
            HeartbeatEvidence::Fresh,
            HeartbeatEvidence::Stale,
            HeartbeatEvidence::Absent,
        ] {
            for lease in [
                LeaseEvidence::ValidActive,
                LeaseEvidence::Expired,
                LeaseEvidence::None,
            ] {
                let o = classify_lane_recovery(&ev(
                    "executing",
                    "execute",
                    hb,
                    lease,
                    true,
                    true,
                    false,
                    false,
                ));
                assert_ne!(
                    o.recovery,
                    RecoveryAction::ResumeSameWorker,
                    "no-worktree must never ResumeSameWorker (hb={hb:?} lease={lease:?})"
                );
                assert_ne!(
                    o.lane_state,
                    LaneState::Running,
                    "no-worktree must never be Running (hb={hb:?} lease={lease:?})"
                );
            }
        }
    }

    #[test]
    fn total_never_panics_over_the_full_matrix_and_rationale_is_operator_safe() {
        for js in [
            "pending",
            "claimed",
            "planning",
            "executing",
            "verifying",
            "reviewable",
            "pr_opened",
            "blocked",
            "done",
            "failed",
            "",
            "garbage",
        ] {
            for stg in ["plan", "execute", "verify", "bogus", ""] {
                for hb in [
                    HeartbeatEvidence::Fresh,
                    HeartbeatEvidence::Stale,
                    HeartbeatEvidence::Absent,
                ] {
                    for lease in [
                        LeaseEvidence::ValidActive,
                        LeaseEvidence::Expired,
                        LeaseEvidence::None,
                    ] {
                        for c in [false, true] {
                            for s in [false, true] {
                                for w in [false, true] {
                                    for so in [false, true] {
                                        let o = classify_lane_recovery(&ev(
                                            js, stg, hb, lease, c, s, w, so,
                                        ));
                                        // operator-safe: never a raw account/provider token
                                        assert!(
                                            !o.rationale.contains("acct-"),
                                            "rationale leaked account: {}",
                                            o.rationale
                                        );
                                        assert!(
                                            !o.rationale.to_lowercase().contains("credential"),
                                            "rationale leaked credential: {}",
                                            o.rationale
                                        );
                                        assert!(
                                            !o.rationale.contains("claude"),
                                            "rationale leaked provider: {}",
                                            o.rationale
                                        );
                                        // rationale mentions the lane state + an evidence token
                                        assert!(
                                            o.rationale.contains(o.lane_state.as_str()),
                                            "rationale must name lane state: {}",
                                            o.rationale
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod orchestrator_tests {
    use super::*;
    use crate::reconciliation::{LaneState, RecoveryAction};
    use crate::state::{JobRow, StateStore};

    const NOW: &str = "2026-05-19T12:00:00.000Z";

    async fn store() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let s = StateStore::open(&url).await.unwrap();
        (dir, s)
    }

    fn job(issue: i64, id: &str, state: &str, stage: &str) -> JobRow {
        JobRow {
            job_id: id.to_string(),
            attempt_id: format!("{id}-1"),
            issue_number: issue,
            state: state.to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-seed".to_string(),
            lane: "lane-0".to_string(),
            stage: stage.to_string(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    #[tokio::test]
    async fn empty_db_is_clean_zero_report() {
        let (_d, s) = store().await;
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.lanes.len(), 0);
        assert_eq!(rep.needs_attention, 0);
    }

    #[tokio::test]
    async fn lost_worker_no_evidence_is_attach_needed_and_recorded() {
        let (_d, s) = store().await;
        // executing job, no heartbeat, no lease, no worktree => branch 5
        // no-worktree => AttachNeeded + needs_attention.
        s.claim_job(&job(90, "job-90", "executing", "execute"))
            .await
            .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(rep.total, 1);
        let l = &rep.lanes[0];
        assert_eq!(l.issue_number, 90);
        assert_eq!(l.lane_state, LaneState::AttachNeeded);
        assert_eq!(l.recovery, RecoveryAction::AttachManually);
        assert_eq!(rep.needs_attention, 1);
        assert!(
            !l.rationale.contains("acct-seed"),
            "rationale operator-safe: {}",
            l.rationale
        );
        // The decision is durably recorded (#71 persistence).
        let decs = s.list_reconciliation_decisions("job-90").await.unwrap();
        assert_eq!(decs.len(), 1, "one reconciliation_decisions row recorded");
        assert_eq!(decs[0].to_lane_state, LaneState::AttachNeeded);
        let st = s
            .get_reconciliation_state("job-90")
            .await
            .unwrap()
            .expect("reconciliation_state upserted");
        assert_eq!(st.lane_state, LaneState::AttachNeeded);
        // AC5: the row links worktree/container/session ref columns.
        assert_eq!(st.worktree_path, None);
        assert_eq!(st.issue_number, 90);
    }

    #[tokio::test]
    async fn same_worker_grace_window_resumes_when_evidence_consistent() {
        use crate::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
        let (_d, s) = store().await;
        s.sync_accounts(
            &[AccountSnapshotInput {
                account_id: "acct-seed".into(),
                alias: "acct-seed-alias".into(),
                group: "team-alpha".into(),
                provider: "claude".into(),
                credential_ref: "env:CLAUDE_TOKEN".into(),
                enabled: true,
                weight: 1,
                max_concurrent_leases: 4,
            }],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
        // plan-stage job, fresh heartbeat (= NOW), valid lease (expires
        // in the future), worktree + container present => AC2 same-worker
        // (plan stage needs no session).
        let mut j = job(91, "job-91", "planning", "plan");
        j.worktree_path = Some("/tmp/wt/issue-91".into());
        j.container_id = Some("ctr-91".into());
        j.last_heartbeat_at = Some(NOW.to_string());
        s.claim_job(&j).await.unwrap();
        s.acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-91".into(),
                attempt_id: "job-91-1".into(),
                issue_number: 91,
                stage: "plan".into(),
                account_id: "acct-seed".into(),
            },
            NOW,
            "2026-05-19T13:00:00.000Z",
        )
        .await
        .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        let l = &rep.lanes[0];
        assert_eq!(l.lane_state, LaneState::Running);
        assert_eq!(l.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(l.container_outcome, ContainerOutcome::CleanCompletion);
        assert_eq!(rep.resumed_same_worker, 1);
        assert_eq!(rep.needs_attention, 0);
    }

    #[tokio::test]
    async fn one_bad_job_does_not_starve_the_pass_lesson_8b() {
        // Seed a prior reconciliation_state row for job-92 whose
        // lane_state is `done` (#71-terminal => any try_transition is
        // illegal). #74 must degrade THAT lane PER-JOB (needs_attention++,
        // durable lane_state held at Done — the row's reconciled_at/
        // decision/recovery_action/rationale ARE still rewritten) and
        // STILL process job-93.
        use crate::reconciliation::{JobClaimState, ReconciliationDecision, RecoveryAction as RA};
        use crate::state::ReconciliationStateRow;
        let (_d, s) = store().await;
        s.claim_job(&job(92, "job-92", "executing", "execute"))
            .await
            .unwrap();
        s.claim_job(&job(93, "job-93", "executing", "execute"))
            .await
            .unwrap();
        s.upsert_reconciliation_state(&ReconciliationStateRow {
            job_id: "job-92".into(),
            attempt_id: "job-92-1".into(),
            issue_number: 92,
            claim_state: JobClaimState::Done,
            lane_state: LaneState::Done, // terminal — rejects everything
            decision: ReconciliationDecision::Done,
            recovery_action: RA::None,
            stage: "execute".into(),
            stage_attempt_id: None,
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            worktree_path: None,
            container_id: None,
            session_id: None,
            reconciled_at: "2026-05-19T00:00:00.000Z".into(),
            created_at: "2026-05-19T00:00:00.000Z".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
        })
        .await
        .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(rep.total, 2, "one bad lane must not abort the pass");
        let bad = rep.lanes.iter().find(|l| l.issue_number == 92).unwrap();
        assert!(
            bad.rationale.to_lowercase().contains("impossible")
                && bad.rationale.to_lowercase().contains("operator"),
            "bad lane carries impossible-transition operator guidance: {}",
            bad.rationale
        );
        // The terminal `done` durable lane_state is LEFT UNCHANGED
        // (only lane_state is held; the rest of the row is rewritten).
        let st92 = s.get_reconciliation_state("job-92").await.unwrap().unwrap();
        assert_eq!(
            st92.lane_state,
            LaneState::Done,
            "fail-closed: impossible transition leaves the durable lane_state unchanged"
        );
        assert!(rep.needs_attention >= 1);
        assert!(rep.lanes.iter().any(|l| l.issue_number == 93));
    }

    #[tokio::test]
    async fn idempotent_second_pass_is_safe() {
        let (_d, s) = store().await;
        s.claim_job(&job(94, "job-94", "executing", "execute"))
            .await
            .unwrap();
        let r1 = recover_workers(&s, 30, NOW).await.unwrap();
        let r2 = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(r1.total, r2.total);
        assert_eq!(
            r1.lanes[0].to_lane_state, r2.lanes[0].to_lane_state,
            "second pass over an already-recovered lane is a safe no-op"
        );
    }

    #[tokio::test]
    async fn recover_workers_two_nonterminal_rows_same_issue_are_each_processed() {
        // I3 regression: the orchestrator iterates the enumerated
        // `list_non_terminal_jobs` rows DIRECTLY (no `find_job_by_issue`
        // per-issue re-read). `claim_job` is a plain `INSERT INTO jobs`
        // keyed on `job_id` (NOT `issue_number`), so two claims with the
        // SAME issue_number but distinct job_id/attempt_id create TWO
        // rows; `list_non_terminal_jobs` returns one row per `jobs` row
        // (no dedup). Each row IS a distinct lane and MUST be processed
        // exactly once — no N× inflation, no duplicate
        // reconciliation_decisions.
        let (_d, s) = store().await;
        s.claim_job(&job(95, "job-95a", "executing", "execute"))
            .await
            .unwrap();
        s.claim_job(&job(95, "job-95b", "executing", "execute"))
            .await
            .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        assert_eq!(
            rep.total, 2,
            "two non-terminal rows on the same issue => exactly 2 lanes \
             (no N× inflation, no per-issue collapse)"
        );
        let ids: std::collections::BTreeSet<_> =
            rep.lanes.iter().map(|l| l.job_id.clone()).collect();
        assert_eq!(
            ids,
            ["job-95a".to_string(), "job-95b".to_string()]
                .into_iter()
                .collect(),
            "exactly one report.lanes entry per distinct job_id"
        );
        // Each job_id has exactly ONE reconciliation_decisions row
        // (processed once — no duplicate decisions from a re-read).
        assert_eq!(
            s.list_reconciliation_decisions("job-95a")
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            s.list_reconciliation_decisions("job-95b")
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn recover_workers_stuck_then_expired_lease_requeues_via_retryable() {
        // I4 regression (AC3): canonical two-pass path. Pass 1 recorded
        // a prior `Stuck` reconciliation_state (B3: stale heartbeat +
        // ValidActive lease + worktree). The lease later EXPIRES; the
        // classifier now wants `Crashed`+`Requeue` (B4-expired-
        // recoverable). #71's `Stuck` allowed set is
        // `[Stuck, Retryable, Failed, AttachNeeded, Running]` — it
        // EXCLUDES `Crashed`, so `Stuck.try_transition(Crashed)` is Err.
        // Without the narrow legal-nearest-recovery-target remap the
        // generic degrade would pin the lane at `Stuck`+`AttachManually`
        // and the AC3-mandated requeue would be SUPPRESSED. The remap
        // records `Retryable`+`Requeue` (Stuck->Retryable IS #71-legal;
        // the expired lease is still requeued, never silently reused).
        use crate::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
        use crate::reconciliation::{JobClaimState, ReconciliationDecision, RecoveryAction as RA};
        use crate::state::ReconciliationStateRow;
        let (_d, s) = store().await;
        s.sync_accounts(
            &[AccountSnapshotInput {
                account_id: "acct-seed".into(),
                alias: "acct-seed-alias".into(),
                group: "team-alpha".into(),
                provider: "claude".into(),
                credential_ref: "env:CLAUDE_TOKEN".into(),
                enabled: true,
                weight: 1,
                max_concurrent_leases: 4,
            }],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
        let mut j = job(96, "job-96", "executing", "execute");
        j.worktree_path = Some("/tmp/wt/96".into());
        j.container_id = Some("ctr-96".into());
        s.claim_job(&j).await.unwrap();
        // Seed an EXPIRED lease (expires_at strictly before NOW).
        s.acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-96".into(),
                attempt_id: "job-96-1".into(),
                issue_number: 96,
                stage: "execute".into(),
                account_id: "acct-seed".into(),
            },
            "2026-05-19T10:00:00.000Z",
            "2026-05-19T11:00:00.000Z", // expired by NOW (12:00)
        )
        .await
        .unwrap();
        // Seed the prior pass-1 `Stuck` reconciliation_state row.
        s.upsert_reconciliation_state(&ReconciliationStateRow {
            job_id: "job-96".into(),
            attempt_id: "job-96-1".into(),
            issue_number: 96,
            claim_state: JobClaimState::Active,
            lane_state: LaneState::Stuck,
            decision: ReconciliationDecision::Resume,
            recovery_action: RA::WaitRetry,
            stage: "execute".into(),
            stage_attempt_id: None,
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            worktree_path: Some("/tmp/wt/96".into()),
            container_id: Some("ctr-96".into()),
            session_id: None,
            reconciled_at: "2026-05-19T11:30:00.000Z".into(),
            created_at: "2026-05-19T11:30:00.000Z".into(),
            updated_at: "2026-05-19T11:30:00.000Z".into(),
        })
        .await
        .unwrap();
        let rep = recover_workers(&s, 30, NOW).await.unwrap();
        let l = rep.lanes.iter().find(|l| l.issue_number == 96).unwrap();
        assert_eq!(
            l.to_lane_state,
            LaneState::Retryable,
            "Stuck->Crashed is #71-illegal; the AC3 requeue is recorded \
             as the legal-nearest target Retryable, NOT pinned at Stuck"
        );
        assert_eq!(
            l.recovery,
            RecoveryAction::Requeue,
            "AC3: the expired lease is REQUEUED, never silently reused"
        );
        // It is a clean requeue, NOT a Stuck-pinned AttachManually and
        // NOT counted as needs_attention.
        assert_ne!(l.recovery, RecoveryAction::AttachManually);
        assert_eq!(
            rep.needs_attention, 0,
            "the legal remap is a clean requeue, not operator attention"
        );
        // The durable reconciliation_state reflects Retryable+Requeue
        // (the AC3 requeue is persisted, the expired lease NOT reused).
        let st = s.get_reconciliation_state("job-96").await.unwrap().unwrap();
        assert_eq!(st.lane_state, LaneState::Retryable);
        assert_ne!(st.recovery_action, RecoveryAction::ResumeSameWorker);
    }
}
