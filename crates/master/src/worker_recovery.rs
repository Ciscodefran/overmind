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
/// PURE core never does time math.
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
