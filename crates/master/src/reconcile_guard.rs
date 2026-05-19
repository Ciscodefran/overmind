//! The master-owned **Reconciliation-First Dispatch Guard** (Issue #72,
//! Phase 2c / Slice 2). This is the DISPATCH-TIME reconciliation gate —
//! SEPARATE from and NOT a replacement for the #51 claim-time
//! **Duplicate-Dispatch Guard** (`dispatch_guard.rs`, byte-frozen here).
//!
//! Split deliberately (mirrors #51's split + #71's pure-core):
//!  * `classify_reconcile` — a PURE, total, deterministic, fail-closed
//!    classifier (NO I/O; input pre-read) so it is exhaustively
//!    unit-tested without sqlite/gh.
//!  * `reconcile_before_dispatch` — a thin async orchestrator: durable
//!    DB reads FIRST, a bounded `gh pr list --head` ONLY on ambiguous/
//!    conflicting evidence (AC4), then `classify_reconcile`, then on a
//!    CONFLICT/gating outcome (any decision that is NOT `Proceed` AND
//!    NOT `Resume`) it records a sanitized reconciliation decision (#71
//!    persistence). `Proceed` AND a clean `Resume` (the AC1/AC5 resume
//!    path) are non-conflicting continuations and record NOTHING.
//!
//! It DECIDES + GATES dispatch only — it executes NO recovery
//! (master-restart #73 / worker #74 / stage-output classifier #75 /
//! pending-attach Workpad #76 / final smoke #77 are OUT) and NEVER
//! writes/corrects the GitHub Workpad (that stays #76/#42-family).

use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};

/// The JobRow-derived subset the durable readers can supply (no I/O —
/// pre-read by the orchestrator). Mirrors the #51 binary-on-presence
/// discipline: any `Some(ExistingJobSnapshot)` is a prior claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingJobSnapshot {
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,
    pub stage: String,
    pub pr_number: Option<String>,
}

/// The `ReconciliationStateRow`-derived subset the orchestrator pre-reads
/// (#71 `get_reconciliation_state`). `None` when no prior reconcile row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorReconcileSnapshot {
    pub claim_state: JobClaimState,
    pub decision: ReconciliationDecision,
}

/// All reconciliation evidence, pre-read (PURE input — no I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileEvidence {
    pub existing: Option<ExistingJobSnapshot>,
    pub workpad_state: Option<crate::workpad::WorkpadState>,
    pub stage_output_status: Option<String>,
    pub active_lease: bool,
    /// Consumed by the orchestrator only (cooldown bypass gate); not a
    /// classifier discriminant — see `reconcile_before_dispatch`.
    pub active_cooldown: bool,
    pub gh_open_pr: Option<String>,
    pub blocking_dependency: bool,
    pub prior_reconcile: Option<PriorReconcileSnapshot>,
}

/// The guard outcome — bundles the #71 types (D2). `rationale` is
/// operator-safe sanitized text ONLY (D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub decision: ReconciliationDecision,
    pub recovery: RecoveryAction,
    pub claim_state: JobClaimState,
    pub lane_state: LaneState,
    pub rationale: String,
}

/// Map a `jobs.state` string + has-PR hint to a #71 `JobClaimState`
/// (reuse the frozen #71 pure map).
fn claim_state_for(existing: &Option<ExistingJobSnapshot>) -> JobClaimState {
    match existing {
        None => JobClaimState::Pending,
        Some(j) => crate::reconciliation::classify_job(&j.state, j.pr_number.is_some()),
    }
}

/// Is this Workpad state an active/occupied state for the consistency
/// check (active family + PrOpened)? Pure; exhaustive over the closed 8.
fn workpad_is_active(w: crate::workpad::WorkpadState) -> bool {
    use crate::workpad::WorkpadState::*;
    match w {
        Claimed | Planning | Executing | Verifying | PrOpened => true,
        Pending | Blocked | Failed => false,
    }
}

/// PURE, TOTAL, DETERMINISTIC, FAIL-CLOSED reconciliation classifier
/// (D5). First match wins; NEVER `Proceed` when any duplicate-run /
/// duplicate-PR / cross-source conflict evidence is present.
pub fn classify_reconcile(ev: &ReconcileEvidence) -> ReconcileOutcome {
    let cs = claim_state_for(&ev.existing);
    let job_state = ev.existing.as_ref().map(|j| j.state.as_str());
    let job_id = ev
        .existing
        .as_ref()
        .map(|j| j.job_id.as_str())
        .unwrap_or("none");
    let active_state = matches!(
        job_state,
        Some("claimed")
            | Some("planning")
            | Some("executing")
            | Some("verifying")
            | Some("reviewable")
    );
    let has_durable_pr = ev
        .existing
        .as_ref()
        .map(|j| j.pr_number.is_some())
        .unwrap_or(false);

    // -- D5.1: clean new dispatch (no row + zero conflict signals).
    if ev.existing.is_none()
        && ev.workpad_state.is_none()
        && ev.stage_output_status.is_none()
        && ev.gh_open_pr.is_none()
        && !ev.active_lease
        && !ev.blocking_dependency
        && ev.prior_reconcile.is_none()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Proceed,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Pending,
            rationale: format!(
                "proceed: issue has no prior claim/Workpad/PR/stage evidence; job={job_id}"
            ),
        };
    }

    // -- D5.2: duplicate-PR prevention (DB-first then Workpad then gh).
    if has_durable_pr
        || ev.workpad_state == Some(crate::workpad::WorkpadState::PrOpened)
        || ev.gh_open_pr.is_some()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Done,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::PrOpened,
            lane_state: LaneState::Done,
            rationale: format!(
                "done: duplicate-PR prevention (durable_pr={has_durable_pr} \
                 workpad_pr_opened={} gh_open_pr={}); job={job_id}; not re-dispatching",
                ev.workpad_state == Some(crate::workpad::WorkpadState::PrOpened),
                ev.gh_open_pr.is_some()
            ),
        };
    }

    // -- D5.3: active job / lease ⇒ duplicate-run prevention.
    if active_state || ev.active_lease {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Blocked,
            recovery: RecoveryAction::WaitRetry,
            claim_state: cs,
            lane_state: LaneState::Running,
            rationale: format!(
                "blocked: duplicate-run prevention (active_state={active_state} \
                 active_lease={}); claim_state={}; job={job_id}",
                ev.active_lease,
                cs.as_str()
            ),
        };
    }

    // -- D5.4: unresolved blocking dependency / blocked state.
    if ev.blocking_dependency || job_state == Some("blocked") {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Blocked,
            recovery: RecoveryAction::AttachManually,
            claim_state: cs,
            lane_state: LaneState::AttachNeeded,
            rationale: format!(
                "blocked: unresolved dependency (blocking_dependency={} \
                 jobs_state={}); claim_state={}; job={job_id}",
                ev.blocking_dependency,
                job_state.unwrap_or("none"),
                cs.as_str()
            ),
        };
    }

    // Cross-source consistency: when a Workpad and/or stage-output is
    // present alongside a non-terminal jobs.state they must AGREE with a
    // pending shape; any disagreement is ambiguous (D5.6, fail-closed).
    let pending_state = job_state == Some("pending");
    let workpad_pending = matches!(
        ev.workpad_state,
        None | Some(crate::workpad::WorkpadState::Pending)
    );
    let stage_pending = matches!(ev.stage_output_status.as_deref(), None | Some("pending"));
    let workpad_conflicts = ev
        .workpad_state
        .map(|w| {
            workpad_is_active(w)
                || w == crate::workpad::WorkpadState::Failed
                || w == crate::workpad::WorkpadState::Blocked
        })
        .unwrap_or(false);

    // -- D5.5: pending + consistent + no lease/pr ⇒ resume.
    if pending_state && workpad_pending && stage_pending {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Resume,
            recovery: RecoveryAction::ResumeSameWorker,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Running,
            rationale: format!(
                "resume: pending job with consistent Workpad/stage evidence and \
                 no active lease/PR; job={job_id}"
            ),
        };
    }

    // -- D5.6: sources disagree / stale Workpad / lone stage out / a
    // present-but-non-pending Workpad / unknown jobs.state ⇒ ambiguous.
    let lone_stage_out = ev.existing.is_none() && ev.stage_output_status.is_some();
    let unknown_state = matches!(cs, JobClaimState::Ambiguous) && ev.existing.is_some();
    if lone_stage_out
        || workpad_conflicts
        || unknown_state
        || (ev.stage_output_status.is_some() && !stage_pending)
        || ev.prior_reconcile.is_some()
    {
        return ReconcileOutcome {
            decision: ReconciliationDecision::PendingAttach,
            recovery: RecoveryAction::AttachManually,
            claim_state: if ev.existing.is_some() {
                cs
            } else {
                JobClaimState::Ambiguous
            },
            lane_state: LaneState::AttachNeeded,
            rationale: format!(
                "pending_attach: source-of-truth conflict \
                 (jobs_state={} workpad={} stage_output={} \
                 prior_reconcile={}); job={job_id}; needs operator attach",
                job_state.unwrap_or("none"),
                ev.workpad_state.map(|w| w.as_str()).unwrap_or("none"),
                ev.stage_output_status.as_deref().unwrap_or("none"),
                ev.prior_reconcile.is_some()
            ),
        };
    }

    // -- D5.7: failed + consistent ⇒ failed.
    if job_state == Some("failed") {
        return ReconcileOutcome {
            decision: ReconciliationDecision::Failed,
            recovery: RecoveryAction::MarkFailed,
            claim_state: JobClaimState::Failed,
            lane_state: LaneState::Failed,
            rationale: format!("failed: prior attempt failed consistently; job={job_id}"),
        };
    }

    // -- D5.8: residual ⇒ Proceed (no conflict signal remained).
    ReconcileOutcome {
        decision: ReconciliationDecision::Proceed,
        recovery: RecoveryAction::None,
        claim_state: JobClaimState::Pending,
        lane_state: LaneState::Pending,
        rationale: format!("proceed: no conflicting evidence; job={job_id}"),
    }
}

#[cfg(test)]
mod reconcile_guard_tests {
    use super::*;

    #[test]
    fn types_derive_debug_clone_partialeq_eq_and_compose_71_types() {
        let ev = ReconcileEvidence {
            existing: Some(ExistingJobSnapshot {
                job_id: "job-72".into(),
                attempt_id: "job-72-1".into(),
                state: "claimed".into(),
                stage: "plan".into(),
                pr_number: None,
            }),
            workpad_state: Some(crate::workpad::WorkpadState::Pending),
            stage_output_status: Some("pending".into()),
            active_lease: false,
            active_cooldown: false,
            gh_open_pr: None,
            blocking_dependency: false,
            prior_reconcile: Some(PriorReconcileSnapshot {
                claim_state: JobClaimState::Pending,
                decision: ReconciliationDecision::Resume,
            }),
        };
        assert_eq!(ev.clone(), ev);
        let out = ReconcileOutcome {
            decision: ReconciliationDecision::Proceed,
            recovery: RecoveryAction::None,
            claim_state: JobClaimState::Pending,
            lane_state: LaneState::Pending,
            rationale: "clean".into(),
        };
        assert_eq!(out.clone(), out);
        assert!(format!("{out:?}").contains("ReconcileOutcome"));
        assert!(format!("{ev:?}").contains("ReconcileEvidence"));
    }

    fn ev_empty() -> ReconcileEvidence {
        ReconcileEvidence {
            existing: None,
            workpad_state: None,
            stage_output_status: None,
            active_lease: false,
            active_cooldown: false,
            gh_open_pr: None,
            blocking_dependency: false,
            prior_reconcile: None,
        }
    }

    fn job(state: &str, pr: Option<&str>) -> ExistingJobSnapshot {
        ExistingJobSnapshot {
            job_id: "job-72".into(),
            attempt_id: "job-72-1".into(),
            state: state.into(),
            stage: "plan".into(),
            pr_number: pr.map(|s| s.to_string()),
        }
    }

    #[test]
    fn d5_1_clean_new_dispatch_is_proceed() {
        let out = classify_reconcile(&ev_empty());
        assert_eq!(out.decision, ReconciliationDecision::Proceed);
        assert_eq!(out.recovery, RecoveryAction::None);
        assert_eq!(out.claim_state, JobClaimState::Pending);
        assert_eq!(out.lane_state, LaneState::Pending);
    }

    #[test]
    fn d5_2_duplicate_pr_is_done_no_redispatch() {
        // (a) durable pr_number
        let mut ev = ev_empty();
        ev.existing = Some(job("verifying", Some("777")));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Done);
        assert_eq!(o.recovery, RecoveryAction::None);
        assert_eq!(o.claim_state, JobClaimState::PrOpened);
        assert_eq!(o.lane_state, LaneState::Done);
        // (b) Workpad PrOpened, no durable pr_number
        let mut ev = ev_empty();
        ev.existing = Some(job("verifying", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::PrOpened);
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::Done
        );
        // (c) gh_open_pr present
        let mut ev = ev_empty();
        ev.gh_open_pr = Some("424".into());
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::Done
        );
    }

    #[test]
    fn d5_3_active_job_or_lease_is_blocked_wait_retry() {
        for st in [
            "claimed",
            "planning",
            "executing",
            "verifying",
            "reviewable",
        ] {
            let mut ev = ev_empty();
            ev.existing = Some(job(st, None));
            let o = classify_reconcile(&ev);
            assert_eq!(o.decision, ReconciliationDecision::Blocked, "state {st}");
            assert_eq!(o.recovery, RecoveryAction::WaitRetry, "state {st}");
            assert_eq!(o.lane_state, LaneState::Running, "state {st}");
            assert_eq!(o.claim_state, JobClaimState::Active, "state {st}");
        }
        // active_lease with NO existing row still Blocked/WaitRetry.
        let mut ev = ev_empty();
        ev.active_lease = true;
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::WaitRetry);
    }

    #[test]
    fn d5_4_blocking_dependency_or_blocked_state_is_blocked_attach() {
        let mut ev = ev_empty();
        ev.blocking_dependency = true;
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        let mut ev = ev_empty();
        ev.existing = Some(job("blocked", None));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Blocked);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.claim_state, JobClaimState::Blocked);
    }

    #[test]
    fn d5_5_pending_consistent_is_resume_same_worker() {
        // jobs.state pending + Workpad Pending + stage pending, no lease/pr.
        let mut ev = ev_empty();
        ev.existing = Some(job("pending", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::Pending);
        ev.stage_output_status = Some("pending".into());
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Resume);
        assert_eq!(o.recovery, RecoveryAction::ResumeSameWorker);
        assert_eq!(o.claim_state, JobClaimState::Pending);
        assert_eq!(o.lane_state, LaneState::Running);
    }

    #[test]
    fn d5_6_source_disagreement_is_pending_attach() {
        // jobs.state executing but Workpad Pending — sources disagree.
        let mut ev = ev_empty();
        ev.existing = Some(job("pending", None));
        ev.workpad_state = Some(crate::workpad::WorkpadState::Failed);
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::PendingAttach);
        assert_eq!(o.recovery, RecoveryAction::AttachManually);
        assert_eq!(o.lane_state, LaneState::AttachNeeded);
        // stage-output vs jobs.state disagreement (no row, lone stage out).
        let mut ev = ev_empty();
        ev.stage_output_status = Some("failed".into());
        assert_eq!(
            classify_reconcile(&ev).decision,
            ReconciliationDecision::PendingAttach
        );
    }

    #[test]
    fn d5_7_failed_consistent_is_failed_mark_failed() {
        let mut ev = ev_empty();
        ev.existing = Some(job("failed", None));
        let o = classify_reconcile(&ev);
        assert_eq!(o.decision, ReconciliationDecision::Failed);
        assert_eq!(o.recovery, RecoveryAction::MarkFailed);
        assert_eq!(o.claim_state, JobClaimState::Failed);
        assert_eq!(o.lane_state, LaneState::Failed);
    }

    #[test]
    fn d5_total_unknown_state_never_panics() {
        for st in ["", "weird", "PLANNING", "claimed\n", "42"] {
            let mut ev = ev_empty();
            ev.existing = Some(job(st, None));
            let _ = classify_reconcile(&ev); // must not panic
        }
    }

    #[test]
    fn invariant_never_proceed_with_any_conflict_evidence() {
        // Fail-closed: any single conflict signal must NOT yield Proceed.
        let conflicts: Vec<Box<dyn Fn(&mut ReconcileEvidence)>> = vec![
            Box::new(|e| e.existing = Some(job("executing", None))),
            Box::new(|e| e.existing = Some(job("blocked", None))),
            Box::new(|e| e.existing = Some(job("failed", None))),
            Box::new(|e| e.existing = Some(job("pending", None))),
            Box::new(|e| e.existing = Some(job("anything", Some("9")))),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::PrOpened)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Blocked)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Claimed)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Planning)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Executing)),
            Box::new(|e| e.workpad_state = Some(crate::workpad::WorkpadState::Verifying)),
            Box::new(|e| e.stage_output_status = Some("failed".into())),
            Box::new(|e| e.active_lease = true),
            Box::new(|e| e.gh_open_pr = Some("1".into())),
            Box::new(|e| e.blocking_dependency = true),
        ];
        for mutate in &conflicts {
            let mut ev = ev_empty();
            mutate(&mut ev);
            assert_ne!(
                classify_reconcile(&ev).decision,
                ReconciliationDecision::Proceed,
                "fail-closed: a conflict must never Proceed: {ev:?}"
            );
        }
    }

    #[test]
    fn d6_rationale_is_operator_safe_only() {
        // A conflict rationale carries safe tokens (decision/recovery/
        // state names, ids) and NEVER a raw account id / provider error.
        let mut ev = ev_empty();
        ev.existing = Some(ExistingJobSnapshot {
            job_id: "job-72".into(),
            attempt_id: "job-72-1".into(),
            state: "pending".into(),
            stage: "plan".into(),
            pr_number: None,
        });
        ev.workpad_state = Some(crate::workpad::WorkpadState::Failed);
        let r = classify_reconcile(&ev).rationale;
        assert!(r.contains("pending_attach"), "safe decision token: {r}");
        assert!(r.contains("job-72"), "safe job id token: {r}");
        assert!(
            !r.contains("acct-") && !r.to_lowercase().contains("token"),
            "no raw account id / credential ref leaks: {r}"
        );
        assert!(
            !r.to_lowercase().contains("rate limit")
                && !r.to_lowercase().contains("quota")
                && !r.contains('@'),
            "no provider-error / billing / email leaks: {r}"
        );
    }
}
