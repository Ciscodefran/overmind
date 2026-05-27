//! Issue #71 (Phase 2c / Slice 1): the durable reconciliation state model.
//!
//! This module defines + (via `state.rs`) persists the CLOSED state sets
//! and the validated transition helpers that Phase 2c reconciliation
//! (#72-#77) will consume. It implements NO reconciliation execution,
//! NO dispatch wiring, NO restart/worker recovery, and NO change to any
//! Phase 2a/2b runtime behaviour — it is purely additive substrate.
//!
//! These types are ADDITIVE and SEPARATE from the Phase-2 `WorkpadState`
//! (workpad.rs, the closed 8) and the free-form durable `jobs.state`
//! string; they do NOT replace `WorkpadState` or `stage::ReasonCode`.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The reconciliation view of a job's claim lifecycle (AC2). ADDITIVE
/// and SEPARATE from `crate::workpad::WorkpadState` and the free-form
/// `jobs.state` string — it never replaces either. `Stale`,
/// `RecoveryNeeded`, and `Done` are reconciliation-DERIVED states: they
/// are never produced by the pure [`classify_job`] `jobs.state` map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobClaimState {
    Active,
    Pending,
    Blocked,
    PrOpened,
    Done,
    Failed,
    Stale,
    Ambiguous,
    RecoveryNeeded,
}

impl JobClaimState {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            JobClaimState::Active => "active",
            JobClaimState::Pending => "pending",
            JobClaimState::Blocked => "blocked",
            JobClaimState::PrOpened => "pr_opened",
            JobClaimState::Done => "done",
            JobClaimState::Failed => "failed",
            JobClaimState::Stale => "stale",
            JobClaimState::Ambiguous => "ambiguous",
            JobClaimState::RecoveryNeeded => "recovery_needed",
        }
    }
}

impl FromStr for JobClaimState {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "active" => Ok(JobClaimState::Active),
            "pending" => Ok(JobClaimState::Pending),
            "blocked" => Ok(JobClaimState::Blocked),
            "pr_opened" => Ok(JobClaimState::PrOpened),
            "done" => Ok(JobClaimState::Done),
            "failed" => Ok(JobClaimState::Failed),
            "stale" => Ok(JobClaimState::Stale),
            "ambiguous" => Ok(JobClaimState::Ambiguous),
            "recovery_needed" => Ok(JobClaimState::RecoveryNeeded),
            other => Err(format!("unknown JobClaimState: {other:?}")),
        }
    }
}

/// Pure classifier from the existing durable `jobs.state` string (+ a
/// "has a PR" hint) to a [`JobClaimState`]. Total: any unrecognised
/// `jobs.state` maps to `Ambiguous` (never a panic). `Stale`,
/// `RecoveryNeeded`, and `Done` are reconciliation-derived and are
/// NEVER produced here.
pub fn classify_job(jobs_state: &str, has_pr: bool) -> JobClaimState {
    if has_pr || jobs_state == "pr_opened" {
        return JobClaimState::PrOpened;
    }
    match jobs_state {
        "claimed" | "planning" | "executing" | "verifying" | "reviewable" => JobClaimState::Active,
        "pending" => JobClaimState::Pending,
        "blocked" => JobClaimState::Blocked,
        "failed" => JobClaimState::Failed,
        _ => JobClaimState::Ambiguous,
    }
}

/// The reconciliation view of a lane's runtime liveness (AC3). ADDITIVE
/// substrate consumed by Phase-2c worker/lane recovery (#72-#77); it
/// does not change any Phase-2a/2b lane behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneState {
    Running,
    Pending,
    Crashed,
    Stuck,
    Done,
    Failed,
    Retryable,
    AttachNeeded,
}

impl LaneState {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            LaneState::Running => "running",
            LaneState::Pending => "pending",
            LaneState::Crashed => "crashed",
            LaneState::Stuck => "stuck",
            LaneState::Done => "done",
            LaneState::Failed => "failed",
            LaneState::Retryable => "retryable",
            LaneState::AttachNeeded => "attach_needed",
        }
    }
}

impl FromStr for LaneState {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "running" => Ok(LaneState::Running),
            "pending" => Ok(LaneState::Pending),
            "crashed" => Ok(LaneState::Crashed),
            "stuck" => Ok(LaneState::Stuck),
            "done" => Ok(LaneState::Done),
            "failed" => Ok(LaneState::Failed),
            "retryable" => Ok(LaneState::Retryable),
            "attach_needed" => Ok(LaneState::AttachNeeded),
            other => Err(format!("unknown LaneState: {other:?}")),
        }
    }
}

/// The durable reconciliation decision for a job (AC1). Recorded in
/// `reconciliation_state.decision` / `reconciliation_decisions.decision`
/// and consumed by Phase-2c (#72-#77); #71 only defines + persists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationDecision {
    Proceed,
    Resume,
    Requeue,
    PendingAttach,
    Blocked,
    Failed,
    Done,
}

impl ReconciliationDecision {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            ReconciliationDecision::Proceed => "proceed",
            ReconciliationDecision::Resume => "resume",
            ReconciliationDecision::Requeue => "requeue",
            ReconciliationDecision::PendingAttach => "pending_attach",
            ReconciliationDecision::Blocked => "blocked",
            ReconciliationDecision::Failed => "failed",
            ReconciliationDecision::Done => "done",
        }
    }
}

impl FromStr for ReconciliationDecision {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "proceed" => Ok(ReconciliationDecision::Proceed),
            "resume" => Ok(ReconciliationDecision::Resume),
            "requeue" => Ok(ReconciliationDecision::Requeue),
            "pending_attach" => Ok(ReconciliationDecision::PendingAttach),
            "blocked" => Ok(ReconciliationDecision::Blocked),
            "failed" => Ok(ReconciliationDecision::Failed),
            "done" => Ok(ReconciliationDecision::Done),
            other => Err(format!("unknown ReconciliationDecision: {other:?}")),
        }
    }
}

/// The durable recovery action a reconciliation decision selects (AC1).
/// Recorded in `reconciliation_state.recovery_action` and consumed by
/// Phase-2c worker/lane recovery (#72-#77); #71 only defines + persists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    None,
    WaitRetry,
    ResumeSameWorker,
    Requeue,
    AttachManually,
    Cancel,
    MarkFailed,
}

impl RecoveryAction {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            RecoveryAction::None => "none",
            RecoveryAction::WaitRetry => "wait_retry",
            RecoveryAction::ResumeSameWorker => "resume_same_worker",
            RecoveryAction::Requeue => "requeue",
            RecoveryAction::AttachManually => "attach_manually",
            RecoveryAction::Cancel => "cancel",
            RecoveryAction::MarkFailed => "mark_failed",
        }
    }
}

impl FromStr for RecoveryAction {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(RecoveryAction::None),
            "wait_retry" => Ok(RecoveryAction::WaitRetry),
            "resume_same_worker" => Ok(RecoveryAction::ResumeSameWorker),
            "requeue" => Ok(RecoveryAction::Requeue),
            "attach_manually" => Ok(RecoveryAction::AttachManually),
            "cancel" => Ok(RecoveryAction::Cancel),
            "mark_failed" => Ok(RecoveryAction::MarkFailed),
            other => Err(format!("unknown RecoveryAction: {other:?}")),
        }
    }
}

/// A rejected reconciliation transition. `kind` is a stable, closed
/// machine tag (`job_claim_state_transition` / `lane_state_transition`
/// / `stage_backward` / `unknown_stage`) — never free-text prose.
#[derive(Debug, PartialEq)]
pub struct InvalidTransition {
    pub from: String,
    pub to: String,
    pub kind: &'static str,
}

impl JobClaimState {
    /// `true` iff `next` is in this state's closed allowed set (D6).
    /// `Done`/`Failed` are terminal (reject everything, incl. self).
    pub fn can_transition_to(self, next: JobClaimState) -> bool {
        use JobClaimState::*;
        let allowed: &[JobClaimState] = match self {
            Active => &[
                Active,
                Stale,
                RecoveryNeeded,
                PrOpened,
                Done,
                Failed,
                Pending,
                Blocked,
                Ambiguous,
            ],
            Pending => &[Pending, Active, RecoveryNeeded, Failed, Ambiguous, Done],
            Blocked => &[Blocked, Active, Failed, Ambiguous, RecoveryNeeded],
            PrOpened => &[PrOpened, Done, Failed, Ambiguous],
            Stale => &[Stale, RecoveryNeeded, Active, Failed, Ambiguous, Done],
            Ambiguous => &[Ambiguous, RecoveryNeeded, Failed],
            RecoveryNeeded => &[
                RecoveryNeeded,
                Active,
                Pending,
                Blocked,
                Failed,
                Done,
                Ambiguous,
            ],
            Done => &[],
            Failed => &[],
        };
        allowed.contains(&next)
    }

    /// `Ok(next)` when [`Self::can_transition_to`] allows it, else a
    /// typed [`InvalidTransition`] (`kind = "job_claim_state_transition"`).
    pub fn try_transition(self, next: JobClaimState) -> Result<JobClaimState, InvalidTransition> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(InvalidTransition {
                from: self.as_str().to_string(),
                to: next.as_str().to_string(),
                kind: "job_claim_state_transition",
            })
        }
    }
}

impl LaneState {
    /// `true` iff `next` is in this state's closed allowed set (D6).
    /// `Done`/`Failed` are terminal (reject everything, incl. self).
    pub fn can_transition_to(self, next: LaneState) -> bool {
        use LaneState::*;
        let allowed: &[LaneState] = match self {
            Running => &[Running, Stuck, Crashed, Done, Failed, AttachNeeded],
            Pending => &[Pending, Running, Failed, AttachNeeded],
            Crashed => &[Crashed, Retryable, Failed, AttachNeeded],
            Stuck => &[Stuck, Retryable, Failed, AttachNeeded, Running],
            Retryable => &[Retryable, Running, Pending, Failed, AttachNeeded],
            AttachNeeded => &[AttachNeeded, Running, Failed, Done],
            Done => &[],
            Failed => &[],
        };
        allowed.contains(&next)
    }

    /// `Ok(next)` when [`Self::can_transition_to`] allows it, else a
    /// typed [`InvalidTransition`] (`kind = "lane_state_transition"`).
    pub fn try_transition(self, next: LaneState) -> Result<LaneState, InvalidTransition> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(InvalidTransition {
                from: self.as_str().to_string(),
                to: next.as_str().to_string(),
                kind: "lane_state_transition",
            })
        }
    }
}

/// Rank of the Phase-2 runtime stages: `plan`=0, `execute`=1,
/// `verify`=2, `review`=3 (Phase 2f #151), `merge`=4 (Phase 2f #153 —
/// master-executed merge stage runs LAST). Case-insensitive; any other
/// token is `None`. This is the state-model encoding of the
/// Plan -> Execute -> Verify [-> Review [-> Merge]] runtime.
pub fn stage_rank(stage: &str) -> Option<u8> {
    if stage.eq_ignore_ascii_case("plan") {
        return Some(0);
    }
    if stage.eq_ignore_ascii_case("execute") {
        return Some(1);
    }
    if stage.eq_ignore_ascii_case("verify") {
        return Some(2);
    }
    if stage.eq_ignore_ascii_case("review") {
        return Some(3);
    }
    if stage.eq_ignore_ascii_case("merge") {
        return Some(4);
    }
    None
}

/// Enforce the FIXED Plan -> Execute -> Verify runtime at the
/// state-model layer (AC4): a reconciliation stage move may stay on the
/// same stage or move FORWARD only; it may NEVER reorder the runtime.
/// An unknown stage token on either side is a hard error
/// (`kind = "unknown_stage"`); a backward move is `kind =
/// "stage_backward"`.
pub fn assert_forward_stage(from: &str, to: &str) -> Result<(), InvalidTransition> {
    let mk_err = |kind: &'static str| InvalidTransition {
        from: from.to_string(),
        to: to.to_string(),
        kind,
    };
    let from_rank = stage_rank(from).ok_or_else(|| mk_err("unknown_stage"))?;
    let to_rank = stage_rank(to).ok_or_else(|| mk_err("unknown_stage"))?;
    if to_rank < from_rank {
        return Err(mk_err("stage_backward"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_claim_state_round_trips_as_snake_case() {
        let all = [
            (JobClaimState::Active, "active"),
            (JobClaimState::Pending, "pending"),
            (JobClaimState::Blocked, "blocked"),
            (JobClaimState::PrOpened, "pr_opened"),
            (JobClaimState::Done, "done"),
            (JobClaimState::Failed, "failed"),
            (JobClaimState::Stale, "stale"),
            (JobClaimState::Ambiguous, "ambiguous"),
            (JobClaimState::RecoveryNeeded, "recovery_needed"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(JobClaimState::from_str(s).unwrap(), v, "FromStr {s}");
            // serde JSON uses the same snake_case wire string.
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: JobClaimState = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
    }

    #[test]
    fn job_claim_state_from_str_rejects_unknown() {
        assert!(JobClaimState::from_str("nope").is_err());
        assert!(JobClaimState::from_str("").is_err());
        assert!(
            JobClaimState::from_str("Active").is_err(),
            "case-sensitive closed set"
        );
    }

    #[test]
    fn classify_job_maps_jobs_state_values() {
        // has_pr OR pr_opened -> PrOpened
        assert_eq!(classify_job("executing", true), JobClaimState::PrOpened);
        assert_eq!(classify_job("pr_opened", false), JobClaimState::PrOpened);
        assert_eq!(classify_job("anything", true), JobClaimState::PrOpened);
        // active family
        for s in [
            "claimed",
            "planning",
            "executing",
            "verifying",
            "reviewable",
        ] {
            assert_eq!(
                classify_job(s, false),
                JobClaimState::Active,
                "{s} -> Active"
            );
        }
        assert_eq!(classify_job("pending", false), JobClaimState::Pending);
        assert_eq!(classify_job("blocked", false), JobClaimState::Blocked);
        assert_eq!(classify_job("failed", false), JobClaimState::Failed);
        // unknown -> Ambiguous (total, never a panic)
        assert_eq!(
            classify_job("weird-unknown", false),
            JobClaimState::Ambiguous
        );
        assert_eq!(classify_job("", false), JobClaimState::Ambiguous);
    }

    #[test]
    fn lane_state_round_trips_as_snake_case() {
        let all = [
            (LaneState::Running, "running"),
            (LaneState::Pending, "pending"),
            (LaneState::Crashed, "crashed"),
            (LaneState::Stuck, "stuck"),
            (LaneState::Done, "done"),
            (LaneState::Failed, "failed"),
            (LaneState::Retryable, "retryable"),
            (LaneState::AttachNeeded, "attach_needed"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(LaneState::from_str(s).unwrap(), v, "FromStr {s}");
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: LaneState = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
    }

    #[test]
    fn lane_state_from_str_rejects_unknown() {
        assert!(LaneState::from_str("nope").is_err());
        assert!(LaneState::from_str("").is_err());
        assert!(
            LaneState::from_str("Running").is_err(),
            "case-sensitive closed set"
        );
        assert!(
            LaneState::from_str("attachneeded").is_err(),
            "exact snake_case only"
        );
    }

    #[test]
    fn reconciliation_decision_round_trips_as_snake_case() {
        let all = [
            (ReconciliationDecision::Proceed, "proceed"),
            (ReconciliationDecision::Resume, "resume"),
            (ReconciliationDecision::Requeue, "requeue"),
            (ReconciliationDecision::PendingAttach, "pending_attach"),
            (ReconciliationDecision::Blocked, "blocked"),
            (ReconciliationDecision::Failed, "failed"),
            (ReconciliationDecision::Done, "done"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(
                ReconciliationDecision::from_str(s).unwrap(),
                v,
                "FromStr {s}"
            );
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: ReconciliationDecision = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
        assert!(ReconciliationDecision::from_str("nope").is_err());
        assert!(ReconciliationDecision::from_str("").is_err());
        assert!(ReconciliationDecision::from_str("Proceed").is_err());
    }

    #[test]
    fn recovery_action_round_trips_as_snake_case() {
        let all = [
            (RecoveryAction::None, "none"),
            (RecoveryAction::WaitRetry, "wait_retry"),
            (RecoveryAction::ResumeSameWorker, "resume_same_worker"),
            (RecoveryAction::Requeue, "requeue"),
            (RecoveryAction::AttachManually, "attach_manually"),
            (RecoveryAction::Cancel, "cancel"),
            (RecoveryAction::MarkFailed, "mark_failed"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(RecoveryAction::from_str(s).unwrap(), v, "FromStr {s}");
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: RecoveryAction = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
        assert!(RecoveryAction::from_str("nope").is_err());
        assert!(RecoveryAction::from_str("").is_err());
        assert!(RecoveryAction::from_str("None").is_err());
    }

    // Helper: every variant of JobClaimState (for exhaustive matrix tests).
    const JCS_ALL: [JobClaimState; 9] = [
        JobClaimState::Active,
        JobClaimState::Pending,
        JobClaimState::Blocked,
        JobClaimState::PrOpened,
        JobClaimState::Done,
        JobClaimState::Failed,
        JobClaimState::Stale,
        JobClaimState::Ambiguous,
        JobClaimState::RecoveryNeeded,
    ];
    const LS_ALL: [LaneState; 8] = [
        LaneState::Running,
        LaneState::Pending,
        LaneState::Crashed,
        LaneState::Stuck,
        LaneState::Done,
        LaneState::Failed,
        LaneState::Retryable,
        LaneState::AttachNeeded,
    ];

    // Intentional copy of the impl's match arms — the exhaustive matrix
    // test catches divergence; key semantic pins are in *_key_rejections_*.
    fn jcs_allowed(from: JobClaimState) -> &'static [JobClaimState] {
        use JobClaimState::*;
        match from {
            Active => &[
                Active,
                Stale,
                RecoveryNeeded,
                PrOpened,
                Done,
                Failed,
                Pending,
                Blocked,
                Ambiguous,
            ],
            Pending => &[Pending, Active, RecoveryNeeded, Failed, Ambiguous, Done],
            Blocked => &[Blocked, Active, Failed, Ambiguous, RecoveryNeeded],
            PrOpened => &[PrOpened, Done, Failed, Ambiguous],
            Stale => &[Stale, RecoveryNeeded, Active, Failed, Ambiguous, Done],
            Ambiguous => &[Ambiguous, RecoveryNeeded, Failed],
            RecoveryNeeded => &[
                RecoveryNeeded,
                Active,
                Pending,
                Blocked,
                Failed,
                Done,
                Ambiguous,
            ],
            Done => &[],
            Failed => &[],
        }
    }

    // Intentional copy of the impl's match arms — the exhaustive matrix
    // test catches divergence; key semantic pins are in *_key_rejections_*.
    fn ls_allowed(from: LaneState) -> &'static [LaneState] {
        use LaneState::*;
        match from {
            Running => &[Running, Stuck, Crashed, Done, Failed, AttachNeeded],
            Pending => &[Pending, Running, Failed, AttachNeeded],
            Crashed => &[Crashed, Retryable, Failed, AttachNeeded],
            Stuck => &[Stuck, Retryable, Failed, AttachNeeded, Running],
            Retryable => &[Retryable, Running, Pending, Failed, AttachNeeded],
            AttachNeeded => &[AttachNeeded, Running, Failed, Done],
            Done => &[],
            Failed => &[],
        }
    }

    #[test]
    fn job_claim_state_transition_matrix_is_exactly_the_closed_graph() {
        for from in JCS_ALL {
            let allowed = jcs_allowed(from);
            for to in JCS_ALL {
                let expect = allowed.contains(&to);
                assert_eq!(
                    from.can_transition_to(to),
                    expect,
                    "{from:?}->{to:?} can_transition_to mismatch (expect {expect})"
                );
                match from.try_transition(to) {
                    Ok(got) => {
                        assert!(expect, "{from:?}->{to:?} unexpectedly Ok");
                        assert_eq!(got, to, "try_transition returns the next state");
                    }
                    Err(e) => {
                        assert!(!expect, "{from:?}->{to:?} unexpectedly Err");
                        assert_eq!(e.from, from.as_str());
                        assert_eq!(e.to, to.as_str());
                        assert_eq!(e.kind, "job_claim_state_transition");
                    }
                }
            }
        }
    }

    #[test]
    fn job_claim_state_key_rejections_are_pinned() {
        // Terminal states reject everything (including self).
        for to in JCS_ALL {
            assert!(
                !JobClaimState::Done.can_transition_to(to),
                "Done->{to:?} must reject"
            );
            assert!(
                !JobClaimState::Failed.can_transition_to(to),
                "Failed->{to:?} must reject"
            );
        }
        // Duplicate-run safety: a PR-opened or ambiguous job must never
        // silently resume as Active.
        assert!(!JobClaimState::PrOpened.can_transition_to(JobClaimState::Active));
        assert!(!JobClaimState::Ambiguous.can_transition_to(JobClaimState::Active));
        assert!(JobClaimState::PrOpened
            .try_transition(JobClaimState::Active)
            .is_err());
        assert!(JobClaimState::Ambiguous
            .try_transition(JobClaimState::Active)
            .is_err());
    }

    #[test]
    fn lane_state_transition_matrix_is_exactly_the_closed_graph() {
        for from in LS_ALL {
            let allowed = ls_allowed(from);
            for to in LS_ALL {
                let expect = allowed.contains(&to);
                assert_eq!(
                    from.can_transition_to(to),
                    expect,
                    "{from:?}->{to:?} can_transition_to mismatch (expect {expect})"
                );
                match from.try_transition(to) {
                    Ok(got) => {
                        assert!(expect, "{from:?}->{to:?} unexpectedly Ok");
                        assert_eq!(got, to);
                    }
                    Err(e) => {
                        assert!(!expect, "{from:?}->{to:?} unexpectedly Err");
                        assert_eq!(e.from, from.as_str());
                        assert_eq!(e.to, to.as_str());
                        assert_eq!(e.kind, "lane_state_transition");
                    }
                }
            }
        }
    }

    #[test]
    fn lane_state_terminal_states_reject_everything() {
        for to in LS_ALL {
            assert!(
                !LaneState::Done.can_transition_to(to),
                "Done->{to:?} must reject"
            );
            assert!(
                !LaneState::Failed.can_transition_to(to),
                "Failed->{to:?} must reject"
            );
        }
    }

    #[test]
    fn stage_rank_is_plan_execute_verify_review_merge() {
        assert_eq!(stage_rank("plan"), Some(0));
        assert_eq!(stage_rank("execute"), Some(1));
        assert_eq!(stage_rank("verify"), Some(2));
        // Phase 2f (#151): review ranks immediately after verify.
        assert_eq!(stage_rank("review"), Some(3));
        // Phase 2f (#153): merge ranks immediately after review.
        assert_eq!(stage_rank("merge"), Some(4));
        // case-insensitive
        assert_eq!(stage_rank("PLAN"), Some(0));
        assert_eq!(stage_rank("Execute"), Some(1));
        assert_eq!(stage_rank("VeRiFy"), Some(2));
        assert_eq!(stage_rank("REVIEW"), Some(3));
        assert_eq!(stage_rank("MERGE"), Some(4));
        // anything else -> None
        assert_eq!(stage_rank(""), None);
        assert_eq!(stage_rank("plan2"), None);
        assert_eq!(stage_rank("bogus"), None);
    }

    #[test]
    fn assert_forward_stage_is_forward_only_and_rejects_unknown() {
        // same stage Ok (recovery may stay)
        assert!(assert_forward_stage("plan", "plan").is_ok());
        assert!(assert_forward_stage("verify", "verify").is_ok());
        assert!(assert_forward_stage("review", "review").is_ok());
        // Phase 2f (#153): same-stage merge is also Ok (a recovery
        // pause at the merge stage stays put).
        assert!(assert_forward_stage("merge", "merge").is_ok());
        // forward Ok
        assert!(assert_forward_stage("plan", "execute").is_ok());
        assert!(assert_forward_stage("plan", "verify").is_ok());
        assert!(assert_forward_stage("execute", "verify").is_ok());
        // Phase 2f (#151): review is forward of verify.
        assert!(assert_forward_stage("verify", "review").is_ok());
        assert!(assert_forward_stage("plan", "review").is_ok());
        // Phase 2f (#153): merge is forward of review/verify/execute/plan.
        assert!(assert_forward_stage("review", "merge").is_ok());
        assert!(assert_forward_stage("verify", "merge").is_ok());
        assert!(assert_forward_stage("plan", "merge").is_ok());
        // backward rejected (never reorder Plan->Execute->Verify->Review->Merge)
        let e = assert_forward_stage("verify", "execute").unwrap_err();
        assert_eq!(e.kind, "stage_backward");
        assert_eq!(e.from, "verify");
        assert_eq!(e.to, "execute");
        assert!(assert_forward_stage("execute", "plan").is_err());
        assert!(assert_forward_stage("verify", "plan").is_err());
        assert!(assert_forward_stage("review", "verify").is_err());
        // Phase 2f (#153): merge -> review/verify/execute/plan rejected.
        assert!(assert_forward_stage("merge", "review").is_err());
        assert!(assert_forward_stage("merge", "verify").is_err());
        // unknown stage token -> Err with kind "unknown_stage"
        let u = assert_forward_stage("plan", "bogus").unwrap_err();
        assert_eq!(u.kind, "unknown_stage");
        assert!(assert_forward_stage("bogus", "execute").is_err());
        assert_eq!(
            assert_forward_stage("bogus", "execute").unwrap_err().kind,
            "unknown_stage"
        );
    }

    #[test]
    fn workpad_state_and_reason_code_are_untouched() {
        // Compile-time proof these Phase-2 closed sets still exist
        // unchanged and JobClaimState is a SEPARATE additive vocabulary.
        let _w = crate::workpad::WorkpadState::PrOpened;
        assert_eq!(crate::workpad::WorkpadState::PrOpened.as_str(), "pr_opened");
        let _r = crate::stage::ReasonCode::InvalidStageOutput;
        assert_eq!(
            crate::stage::ReasonCode::InvalidStageOutput.as_str(),
            "invalid_stage_output"
        );
        // The two vocabularies share the "pr_opened" wire token but are
        // distinct Rust types — this line only compiles if both exist.
        assert_eq!(
            JobClaimState::PrOpened.as_str(),
            crate::workpad::WorkpadState::PrOpened.as_str()
        );
    }
}
