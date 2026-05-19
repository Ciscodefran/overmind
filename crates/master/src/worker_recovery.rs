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
