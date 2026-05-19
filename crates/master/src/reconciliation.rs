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
