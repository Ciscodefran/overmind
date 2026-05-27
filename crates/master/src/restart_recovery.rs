//! Issue #73 — master restart recovery: the APPLY delta over #72.
//!
//! On master startup this module runs a reconciliation pass over every
//! non-terminal job (`state NOT IN ('done','failed')`) and applies a safe
//! durable next `jobs.state`. It reuses #72's `reconcile_before_dispatch`
//! verbatim to produce the per-job [`ReconciliationDecision`], then maps
//! that decision to a closed-set [`RecoveryAction73`] whose target state is
//! validated through #71's `JobClaimState::try_transition` +
//! `assert_forward_stage` guards before any write.
//!
//! The pass NEVER creates a PR, acquires a lease, or starts a worker; it
//! only nudges resumable rows back to `pending` for the existing
//! #72-guarded normal dispatch path, records open-PR evidence, and surfaces
//! conflicts for operator attention. It is idempotent: re-running over an
//! already-recovered job set is a no-op. Structurally it splits into a pure
//! decision/mapping core plus a thin async orchestrator, mirroring #72's
//! `reconcile_guard.rs`.

use crate::reconciliation::{classify_job, JobClaimState, ReconciliationDecision};

/// The durable next `jobs.state` string a recovered job is moved to (D4).
/// Closed set; values are the EXACT existing `jobs.state` strings the
/// codebase already uses (`classify_job`/`reconcile_guard` map them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction73 {
    /// Nothing to recover — leave the durable row exactly as-is (Proceed,
    /// or a Resume/Requeue blocked by an active lease/cooldown — D5).
    LeaveAsIs,
    /// Move the job to `pending` so the existing #72-guarded normal
    /// dispatch can pick it up (resumable). The pass acquires NO lease.
    ToPending,
    /// Move the job to `pr_opened` (open-PR evidence; NEVER create a PR).
    ToPrOpened,
    /// Move the job to `failed`. NB: UNREACHABLE via `recover_on_restart`
    /// — failed jobs are excluded by `list_non_terminal_jobs`
    /// (`WHERE state NOT IN ('done','failed')`); this variant exists only
    /// for `map_recovery` unit completeness (the #72 `Failed` decision
    /// input is never produced by the orchestrator's job set).
    ToFailed,
}

impl RecoveryAction73 {
    /// The target `jobs.state` string, or `None` for `LeaveAsIs`.
    pub fn target_state(self) -> Option<&'static str> {
        match self {
            RecoveryAction73::LeaveAsIs => None,
            RecoveryAction73::ToPending => Some("pending"),
            RecoveryAction73::ToPrOpened => Some("pr_opened"),
            RecoveryAction73::ToFailed => Some("failed"),
        }
    }
}

/// One per-job line in the restart-recovery report (D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredJob {
    pub issue_number: i64,
    pub job_id: String,
    pub decision: ReconciliationDecision,
    pub recovery: RecoveryAction73,
    pub from_state: String,
    pub to_state: String,
    pub rationale: String,
}

/// The typed restart-recovery report (D6) with aggregate counts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestartRecoveryReport {
    pub jobs: Vec<RecoveredJob>,
    pub total: usize,
    pub left_as_is: usize,
    pub moved_to_pending: usize,
    pub moved_to_pr_opened: usize,
    pub moved_to_failed: usize,
    /// Jobs whose recovery transition was a benign #71 no-op (already in
    /// a terminal claim state). A SUBSET of `left_as_is` (an
    /// already-recovered job is also bumped into `left_as_is` — they do
    /// not sum disjointly with the other counters).
    pub already_recovered: usize,
    /// Jobs that need operator attention — the CLI exit-2 trigger (D6):
    /// (a) a #72 decision of `pending_attach`/`failed`/`blocked` (those
    /// map to `LeaveAsIs`; the durable `jobs.state` is left UNCHANGED and
    /// #72 has already recorded the conflict's `reconciliation_state` +
    /// `reconciliation_decisions` row), OR (b) a job whose recovery
    /// transition was #71-impossible from a non-terminal source (degraded
    /// PER-JOB — `jobs.state` left unchanged, the pass continues, the
    /// rationale carries the operator guidance — so one crash-shaped job
    /// never starves recovery of the rest). This counter PLUS the per-job
    /// report rationale is the AC4 #73 durable operator signal — #73
    /// NEVER applies an #71-illegal transition.
    pub needs_attention: usize,
}

/// The result of validating one durable recovery transition (PURE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyDecision {
    /// `target` is `LeaveAsIs` — no durable write at all.
    LeaveAsIs,
    /// The transition is #71-legal and forward — write `target_state`.
    Applied,
    /// Source row is already in an #71-terminal claim state (`done`/
    /// `failed`); the rejected transition is a benign idempotent re-run.
    AlreadyRecovered,
    /// The transition is #71-illegal from a NON-terminal source — loud,
    /// fail-closed, no write. Carries the #71 `InvalidTransition` triplet.
    ImpossibleTransition {
        from: String,
        to: String,
        kind: &'static str,
    },
}

/// Map a #72 [`ReconciliationDecision`] to a closed-set
/// [`RecoveryAction73`] (D4), overlaying D5: when an active lease or
/// cooldown still blocks the slot, a `Resume`/`Requeue` is held as-is
/// (the next normal #72-guarded pass will pick it up) instead of being
/// nudged back to `pending`. `PendingAttach`/`Blocked` NEVER mutate
/// `jobs.state` (#71 forbids `*->Blocked` non-terminal) — AC4 is carried
/// by #72's already-recorded reconciliation row + the report. `Failed`
/// is unreachable via the orchestrator (failed jobs are excluded from
/// the job set); it exists for unit completeness only.
pub fn map_recovery(
    decision: ReconciliationDecision,
    lease_or_cooldown_blocks: bool,
) -> RecoveryAction73 {
    use ReconciliationDecision::*;
    match decision {
        Proceed => RecoveryAction73::LeaveAsIs,
        Resume | Requeue => {
            if lease_or_cooldown_blocks {
                RecoveryAction73::LeaveAsIs
            } else {
                RecoveryAction73::ToPending
            }
        }
        Done => RecoveryAction73::ToPrOpened,
        PendingAttach | Blocked => RecoveryAction73::LeaveAsIs,
        Failed => RecoveryAction73::ToFailed,
    }
}

/// Validate ONE durable recovery transition through #71's guards (PURE,
/// total, never panics, no I/O). The recovery pass only ever changes
/// `state`, never the runtime stage, so the stage guard is asserted
/// same-stage (`from_stage` -> `from_stage`) purely to fail-closed on an
/// unknown/garbage stage token. A transition rejected from an
/// #71-terminal source (`done`/`failed`) is a benign idempotent re-run
/// ([`ApplyDecision::AlreadyRecovered`]); rejected from a non-terminal
/// source it is loud ([`ApplyDecision::ImpossibleTransition`]).
pub fn apply_one(
    from_state: &str,
    from_has_pr: bool,
    from_stage: &str,
    target: RecoveryAction73,
) -> ApplyDecision {
    let target_state = match target.target_state() {
        None => return ApplyDecision::LeaveAsIs,
        Some(s) => s,
    };

    // `classify_job` already maps `from_state == "pr_opened"` to `PrOpened`
    // regardless of `has_pr`, so passing `from_has_pr` alone is exact (no
    // redundant `|| from_state == "pr_opened"` disjunct at the call site).
    let from_claim = classify_job(from_state, from_has_pr);
    let to_claim = classify_job(target_state, target == RecoveryAction73::ToPrOpened);
    let from_is_terminal = matches!(from_claim, JobClaimState::Done | JobClaimState::Failed);

    // The pass NEVER moves stage — only `state` changes; assert
    // same-stage purely to fail-closed on an unknown stage token.
    if let Err(e) = crate::reconciliation::assert_forward_stage(from_stage, from_stage) {
        return if from_is_terminal {
            ApplyDecision::AlreadyRecovered
        } else {
            ApplyDecision::ImpossibleTransition {
                from: e.from,
                to: e.to,
                kind: e.kind,
            }
        };
    }

    match from_claim.try_transition(to_claim) {
        Ok(_) => ApplyDecision::Applied,
        Err(e) => {
            if from_is_terminal {
                ApplyDecision::AlreadyRecovered
            } else {
                ApplyDecision::ImpossibleTransition {
                    from: e.from,
                    to: e.to,
                    kind: e.kind,
                }
            }
        }
    }
}

/// The thin async restart-recovery orchestrator (D6). On master startup
/// it enumerates every non-terminal job and, per job:
///
///  * reuses #72's [`crate::reconcile_guard::reconcile_before_dispatch`]
///    VERBATIM to produce the per-job [`ReconciliationDecision`] (the
///    same dispatch-time reconciliation gate; NO duplicated logic),
///  * consults the D5 lease/cooldown signals (`job_has_active_lease` +
///    `active_cooldown_for`) so a `Resume`/`Requeue` whose slot is still
///    held is left as-is (the next normal #72-guarded pass picks it up),
///  * maps the decision via [`map_recovery`] then validates the durable
///    transition via [`apply_one`], and on `Applied` writes ONLY
///    `jobs.state` via `set_job_state` (the runtime stage is passed
///    through UNCHANGED — recovery NEVER moves a stage).
///
/// It NEVER creates a PR, acquires a lease, or starts a worker — it only
/// nudges resumable rows back to `pending` for the existing #72-guarded
/// normal dispatch path, records open-PR evidence as `pr_opened`, and
/// surfaces `pending_attach`/`blocked`/`failed` conflicts via the
/// `needs_attention` counter + the per-job rationale (operator-safe
/// text; `pending_attach` is prefixed with an explicit attach
/// instruction). It is idempotent: a second pass over an
/// already-recovered job set is a benign no-op (`AlreadyRecovered` is
/// swallowed). An #71-illegal transition from a non-terminal source is
/// fail-closed but degraded PER-JOB: it writes NOTHING, is surfaced as
/// an operator-attention report item (`needs_attention++`, durable
/// `jobs.state` left UNCHANGED) and the pass CONTINUES — one
/// crash-shaped job never starves recovery of the rest. ONLY a genuine
/// infra error (DB enumerate / reconcile / `set_job_state`) aborts the
/// whole pass loudly with an `Err`.
pub async fn recover_on_restart(
    state: &crate::state::StateStore,
    workpad: &dyn crate::workpad::WorkpadStore,
    gh: &dyn crate::reconcile_guard::BoundedPrLookup,
    now: &str,
) -> anyhow::Result<RestartRecoveryReport> {
    use anyhow::Context as _;
    let jobs = state
        .list_non_terminal_jobs()
        .await
        .context("restart recovery: enumerating non-terminal jobs")?;
    let mut report = RestartRecoveryReport::default();
    for job in jobs {
        let outcome = crate::reconcile_guard::reconcile_before_dispatch(
            job.issue_number as u64,
            state,
            workpad,
            gh,
            now,
        )
        .await
        .with_context(|| format!("restart recovery: reconcile for issue {}", job.issue_number))?;
        let active_lease = state
            .job_has_active_lease(&job.job_id)
            .await
            .with_context(|| format!("restart recovery: job_has_active_lease {}", job.job_id))?;
        let active_cooldown = state
            .active_cooldown_for(&job.account, now)
            .await
            .with_context(|| {
                format!(
                    "restart recovery: active_cooldown_for account of job {}",
                    job.job_id
                )
            })?
            .is_some();
        let blocks = active_lease || active_cooldown;
        let target = map_recovery(outcome.decision, blocks);
        let has_pr = job.pr_number.is_some();
        let decision = apply_one(&job.state, has_pr, &job.stage, target);
        let from_state = job.state.clone();
        let to_state: String = match decision {
            ApplyDecision::LeaveAsIs => {
                report.left_as_is += 1;
                from_state.clone()
            }
            ApplyDecision::Applied => {
                let target_state = target
                    .target_state()
                    .expect("Applied implies a concrete target state");
                state
                    .set_job_state(&job.job_id, target_state, &job.stage, now)
                    .await
                    .with_context(|| {
                        format!(
                            "restart recovery: set_job_state {} -> {}",
                            job.job_id, target_state
                        )
                    })?;
                match target {
                    RecoveryAction73::ToPending => report.moved_to_pending += 1,
                    RecoveryAction73::ToPrOpened => report.moved_to_pr_opened += 1,
                    RecoveryAction73::ToFailed => report.moved_to_failed += 1,
                    RecoveryAction73::LeaveAsIs => unreachable!(),
                }
                target_state.to_string()
            }
            ApplyDecision::AlreadyRecovered => {
                report.already_recovered += 1;
                report.left_as_is += 1;
                from_state.clone()
            }
            ApplyDecision::ImpossibleTransition { from, to, kind } => {
                // Fail-closed but DO NOT starve recovery of the rest of
                // the job set. One crash-shaped job (e.g. a `pending` DB
                // row whose Workpad already flipped to `PrOpened` — #72
                // returns `Done` and `Pending->PrOpened` is an #71-illegal
                // non-terminal transition) is surfaced as a PER-JOB
                // operator-attention item with its durable `jobs.state`
                // LEFT UNCHANGED (no bad write); the pass CONTINUES. This
                // satisfies AC4 (conflicting Workpad/DB evidence -> a
                // precise operator-guidance outcome, NOT a whole-pass
                // abort). #72's `reconcile_before_dispatch` has already
                // durably recorded the conflict's reconciliation_state +
                // reconciliation_decisions row. A genuine INFRA failure
                // (DB / enumerate / reconcile) still aborts loudly via
                // `?`; only an #71-classification `ImpossibleTransition`
                // is degraded per-job here.
                report.left_as_is += 1;
                report.needs_attention += 1;
                report.jobs.push(RecoveredJob {
                    issue_number: job.issue_number,
                    job_id: job.job_id.clone(),
                    decision: outcome.decision,
                    recovery: RecoveryAction73::LeaveAsIs,
                    from_state: job.state.clone(),
                    to_state: job.state.clone(),
                    rationale: format!(
                        "operator attention required (manual reconcile): \
                         impossible recovery transition {from}->{to} \
                         ({kind}); jobs.state left unchanged at '{}'; \
                         reconcile decision was {:?}",
                        job.state, outcome.decision
                    ),
                });
                report.total += 1;
                continue;
            }
        };
        if matches!(
            outcome.decision,
            ReconciliationDecision::PendingAttach
                | ReconciliationDecision::Failed
                | ReconciliationDecision::Blocked
        ) {
            report.needs_attention += 1;
        }
        let rationale = if outcome.decision == ReconciliationDecision::PendingAttach {
            format!(
                "operator attention required (attach manually): {}",
                outcome.rationale
            )
        } else {
            outcome.rationale.clone()
        };
        report.jobs.push(RecoveredJob {
            issue_number: job.issue_number,
            job_id: job.job_id.clone(),
            decision: outcome.decision,
            recovery: target,
            from_state,
            to_state,
            rationale,
        });
        report.total += 1;
    }
    Ok(report)
}

#[cfg(test)]
mod restart_recovery_tests {
    use super::*;

    use crate::reconcile_guard::FakeBoundedPrLookup;
    use crate::state::{JobRow, StateStore};
    use crate::workpad::FakeWorkpadStore;
    use crate::workpad::WorkpadStore as _;

    const NOW73: &str = "2026-05-19T00:00:00.000Z";

    fn rr_job(issue: i64, job: &str, state: &str, stage: &str, pr: Option<&str>) -> JobRow {
        JobRow {
            job_id: job.into(),
            attempt_id: format!("{job}-1"),
            issue_number: issue,
            state: state.into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: stage.into(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: pr.map(|s| s.to_string()),
            pr_url: pr.map(|_| "https://example/pr".to_string()),
            last_heartbeat_at: None,
        }
    }

    async fn open_store() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        (dir, store)
    }

    fn rr_claim(
        issue: u64,
        job: &str,
        state: crate::workpad::WorkpadState,
        stage: &str,
    ) -> crate::workpad::WorkpadClaim {
        crate::workpad::WorkpadClaim {
            job_id: job.into(),
            attempt_id: format!("{job}-1"),
            issue_number: issue,
            state,
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-seed".into(),
            lane: "lane-0".into(),
            stage: stage.into(),
            updated_at: NOW73.into(),
            last_heartbeat_at: None,
            blocked: None,
            non_blocking_follow_ups: vec![],
            follow_up_evidence: vec![],
            created_follow_ups: vec![],
            held_follow_ups: vec![],
            dry_run_audit: None,
        }
    }

    #[tokio::test]
    async fn recover_on_restart_empty_db_is_clean_zero_report() {
        let (_dir, store) = open_store().await;
        let wp = FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.jobs.len(), 0);
        assert_eq!(rep.needs_attention, 0);
        assert_eq!(rep.left_as_is, 0);
        assert_eq!(rep.moved_to_pending, 0);
        assert_eq!(rep.moved_to_pr_opened, 0);
        assert_eq!(rep.moved_to_failed, 0);
        assert_eq!(rep.already_recovered, 0);
    }

    #[tokio::test]
    async fn recover_between_stages_marks_resumable_pending_preserving_stage() {
        let (_dir, store) = open_store().await;
        store
            .claim_job(&rr_job(60, "job-60", "pending", "plan", None))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        wp.create(
            60,
            &crate::workpad::render_workpad_body(&rr_claim(
                60,
                "job-60",
                crate::workpad::WorkpadState::Pending,
                "plan",
            )),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(rep.total, 1);
        let j = &rep.jobs[0];
        assert_eq!(j.decision, ReconciliationDecision::Resume);
        assert_eq!(j.recovery, RecoveryAction73::ToPending);
        assert_eq!(j.from_state, "pending");
        assert_eq!(j.to_state, "pending");
        assert_eq!(rep.moved_to_pending, 1);
        let after = store.find_job_by_issue(60).await.unwrap().unwrap();
        assert_eq!(after.state, "pending");
        assert_eq!(after.stage, "plan", "stage must NEVER be moved");
    }

    #[tokio::test]
    async fn recover_after_pr_creation_marks_pr_opened_no_duplicate_pr() {
        let (_dir, store) = open_store().await;
        store
            .claim_job(&rr_job(61, "job-61", "verifying", "verify", Some("777")))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(rep.total, 1);
        let j = &rep.jobs[0];
        assert_eq!(j.decision, ReconciliationDecision::Done);
        assert_eq!(j.recovery, RecoveryAction73::ToPrOpened);
        assert_eq!(j.to_state, "pr_opened");
        assert_eq!(rep.moved_to_pr_opened, 1);
        let after = store.find_job_by_issue(61).await.unwrap().unwrap();
        assert_eq!(after.state, "pr_opened");
        assert_eq!(after.pr_number, Some("777".to_string()));
    }

    #[tokio::test]
    async fn recover_ambiguous_evidence_is_left_for_attach_with_operator_guidance() {
        let (_dir, store) = open_store().await;
        store
            .claim_job(&rr_job(62, "job-62", "pending", "plan", None))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        wp.create(
            62,
            &crate::workpad::render_workpad_body(&rr_claim(
                62,
                "job-62",
                crate::workpad::WorkpadState::Failed,
                "plan",
            )),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(rep.total, 1);
        let j = &rep.jobs[0];
        assert_eq!(j.decision, ReconciliationDecision::PendingAttach);
        assert_eq!(j.recovery, RecoveryAction73::LeaveAsIs);
        assert_eq!(j.to_state, j.from_state);
        assert_eq!(j.from_state, "pending");
        assert!(
            j.rationale.contains("pending_attach"),
            "rationale carries the #72 decision token: {}",
            j.rationale
        );
        assert!(
            j.rationale.to_lowercase().contains("operator"),
            "rationale carries operator guidance: {}",
            j.rationale
        );
        assert_eq!(rep.needs_attention, 1);
        let after = store.find_job_by_issue(62).await.unwrap().unwrap();
        assert_eq!(after.state, "pending", "durable state STILL pending");
    }

    #[tokio::test]
    async fn recover_impossible_transition_is_per_job_attention_not_whole_pass_abort() {
        // A crash-shaped job: a `pending` DB row with NO pr_number whose
        // Workpad already flipped to `PrOpened` (crash AFTER the Workpad
        // PR flip, BEFORE the DB pr_number/state write — exactly what
        // restart recovery exists to repair). #72 -> Done; the
        // orchestrator maps Done -> ToPrOpened; `apply_one("pending",
        // has_pr=false, ToPrOpened)` is the #71-ILLEGAL non-terminal
        // Pending->PrOpened. It MUST be degraded PER-JOB (operator
        // attention, jobs.state UNCHANGED) and MUST NOT abort the whole
        // pass: a second clean resumable job (higher issue number,
        // processed later by the issue-ASC order) is still recovered.
        let (_dir, store) = open_store().await;
        store
            .claim_job(&rr_job(70, "job-70", "pending", "plan", None))
            .await
            .unwrap();
        store
            .claim_job(&rr_job(71, "job-71", "pending", "plan", None))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        wp.create(
            70,
            &crate::workpad::render_workpad_body(&rr_claim(
                70,
                "job-70",
                crate::workpad::WorkpadState::PrOpened,
                "plan",
            )),
        )
        .await
        .unwrap();
        wp.create(
            71,
            &crate::workpad::render_workpad_body(&rr_claim(
                71,
                "job-71",
                crate::workpad::WorkpadState::Pending,
                "plan",
            )),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };

        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();

        // The pass was NOT starved by the bad job: BOTH jobs reported.
        assert_eq!(rep.total, 2, "one bad job must not abort the pass");

        let bad = rep
            .jobs
            .iter()
            .find(|j| j.issue_number == 70)
            .expect("job-70 reported");
        assert_eq!(bad.decision, ReconciliationDecision::Done);
        assert_eq!(bad.recovery, RecoveryAction73::LeaveAsIs);
        assert_eq!(bad.from_state, "pending");
        assert_eq!(bad.to_state, "pending");
        assert!(
            bad.rationale.to_lowercase().contains("impossible")
                && bad.rationale.to_lowercase().contains("operator"),
            "bad job carries impossible-transition operator guidance: {}",
            bad.rationale
        );
        assert_eq!(
            store.find_job_by_issue(70).await.unwrap().unwrap().state,
            "pending",
            "fail-closed: no bad write — jobs.state left unchanged"
        );

        let good = rep
            .jobs
            .iter()
            .find(|j| j.issue_number == 71)
            .expect("job-71 reported (pass continued past the bad job)");
        assert_eq!(good.decision, ReconciliationDecision::Resume);
        assert_eq!(good.recovery, RecoveryAction73::ToPending);
        assert_eq!(good.to_state, "pending");
        assert_eq!(rep.moved_to_pending, 1, "clean job still recovered");
        assert_eq!(
            rep.needs_attention, 1,
            "only the impossible-transition job needs attention"
        );
    }

    #[tokio::test]
    async fn recover_is_idempotent_second_pass_is_safe_noop() {
        let (_dir, store) = open_store().await;
        store
            .claim_job(&rr_job(63, "job-63", "verifying", "verify", Some("888")))
            .await
            .unwrap();
        let wp = FakeWorkpadStore::new();
        let gh = FakeBoundedPrLookup { number: None };
        let r1 = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(r1.moved_to_pr_opened, 1);
        let r2 = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        for j in &r2.jobs {
            assert_eq!(
                j.to_state, "pr_opened",
                "second pass over an already-recovered job is a safe no-op"
            );
        }
        let after = store.find_job_by_issue(63).await.unwrap().unwrap();
        assert_eq!(after.state, "pr_opened");
    }

    #[tokio::test]
    async fn recover_d5_active_lease_keeps_resume_as_is_no_double_run() {
        use crate::accounts::{
            AccountSnapshotInput, AuditActorKind, LeaseAcquireOutcome, LeaseRequest,
        };
        let (_dir, store) = open_store().await;
        store
            .sync_accounts(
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
                NOW73,
            )
            .await
            .unwrap();
        store
            .claim_job(&rr_job(64, "job-64", "pending", "plan", None))
            .await
            .unwrap();
        let acq = store
            .acquire_stage_attempt_lease(
                &LeaseRequest {
                    job_id: "job-64".into(),
                    attempt_id: "job-64-1".into(),
                    issue_number: 64,
                    stage: "plan".into(),
                    account_id: "acct-seed".into(),
                },
                NOW73,
                "2026-05-19T01:00:00.000Z",
            )
            .await
            .unwrap();
        assert!(
            matches!(acq, LeaseAcquireOutcome::Acquired(_)),
            "seed lease for job-64 must acquire: {acq:?}"
        );
        let wp = FakeWorkpadStore::new();
        wp.create(
            64,
            &crate::workpad::render_workpad_body(&rr_claim(
                64,
                "job-64",
                crate::workpad::WorkpadState::Pending,
                "plan",
            )),
        )
        .await
        .unwrap();
        let gh = FakeBoundedPrLookup { number: None };
        let rep = recover_on_restart(&store, &wp, &gh, NOW73).await.unwrap();
        assert_eq!(rep.total, 1);
        let j = &rep.jobs[0];
        // #72 returns Blocked (D5.3 active_lease) for a leased job.
        assert_eq!(j.decision, ReconciliationDecision::Blocked);
        assert_eq!(j.recovery, RecoveryAction73::LeaveAsIs);
        assert_eq!(j.to_state, j.from_state);
        assert_eq!(j.from_state, "pending");
        assert_eq!(rep.needs_attention, 1);
        let after = store.find_job_by_issue(64).await.unwrap().unwrap();
        assert_eq!(
            after.state, "pending",
            "AC5: an active lease must NOT yield a redispatchable flip"
        );
    }

    #[test]
    fn types_derive_and_target_state_maps_closed_set() {
        let r = RecoveredJob {
            issue_number: 73,
            job_id: "job-73".into(),
            decision: ReconciliationDecision::Resume,
            recovery: RecoveryAction73::ToPending,
            from_state: "claimed".into(),
            to_state: "pending".into(),
            rationale: "resume".into(),
        };
        assert_eq!(r.clone(), r);
        assert!(format!("{r:?}").contains("RecoveredJob"));

        assert_eq!(RecoveryAction73::LeaveAsIs.target_state(), None);
        assert_eq!(RecoveryAction73::ToPending.target_state(), Some("pending"));
        assert_eq!(
            RecoveryAction73::ToPrOpened.target_state(),
            Some("pr_opened")
        );
        assert_eq!(RecoveryAction73::ToFailed.target_state(), Some("failed"));

        let rep = RestartRecoveryReport::default();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.jobs.len(), 0);
        assert_eq!(rep.needs_attention, 0);
        assert_eq!(rep.clone(), rep);
    }

    #[test]
    fn map_recovery_d4_decision_to_target() {
        assert_eq!(
            map_recovery(ReconciliationDecision::Proceed, false),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Resume, false),
            RecoveryAction73::ToPending
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Requeue, false),
            RecoveryAction73::ToPending
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Done, false),
            RecoveryAction73::ToPrOpened
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::PendingAttach, false),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Blocked, false),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Failed, false),
            RecoveryAction73::ToFailed
        );
    }

    #[test]
    fn map_recovery_d5_lease_or_cooldown_wait_keeps_resume_requeue_as_is() {
        assert_eq!(
            map_recovery(ReconciliationDecision::Resume, true),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Requeue, true),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Failed, true),
            RecoveryAction73::ToFailed
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Blocked, true),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::PendingAttach, true),
            RecoveryAction73::LeaveAsIs
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Done, true),
            RecoveryAction73::ToPrOpened
        );
        assert_eq!(
            map_recovery(ReconciliationDecision::Proceed, true),
            RecoveryAction73::LeaveAsIs
        );
    }

    #[test]
    fn apply_one_leave_as_is_writes_nothing() {
        assert_eq!(
            apply_one("claimed", false, "plan", RecoveryAction73::LeaveAsIs),
            ApplyDecision::LeaveAsIs
        );
    }

    #[test]
    fn apply_one_valid_forward_transitions_are_applied() {
        assert_eq!(
            apply_one("claimed", false, "plan", RecoveryAction73::ToPending),
            ApplyDecision::Applied
        );
        assert_eq!(
            apply_one("executing", false, "execute", RecoveryAction73::ToPrOpened),
            ApplyDecision::Applied
        );
        assert_eq!(
            apply_one("verifying", false, "verify", RecoveryAction73::ToFailed),
            ApplyDecision::Applied
        );
    }

    #[test]
    fn apply_one_terminal_source_is_already_recovered_idempotent() {
        assert_eq!(
            apply_one("failed", false, "verify", RecoveryAction73::ToFailed),
            ApplyDecision::AlreadyRecovered
        );
        assert_eq!(
            apply_one("pr_opened", false, "verify", RecoveryAction73::ToPrOpened),
            ApplyDecision::Applied
        );
    }

    #[test]
    fn apply_one_real_impossible_non_terminal_transition_is_loud() {
        match apply_one("pr_opened", false, "verify", RecoveryAction73::ToPending) {
            ApplyDecision::ImpossibleTransition { from, to, kind } => {
                assert_eq!(from, "pr_opened");
                assert_eq!(to, "pending");
                assert_eq!(kind, "job_claim_state_transition");
            }
            other => panic!("expected ImpossibleTransition, got {other:?}"),
        }
    }

    #[test]
    fn apply_one_unknown_stage_is_loud_fail_closed() {
        // Phase 2f (#151): `review` is now a known stage; use a genuine
        // garbage token to exercise the unknown-stage fail-closed path.
        match apply_one("claimed", false, "bogus_stage", RecoveryAction73::ToPending) {
            ApplyDecision::ImpossibleTransition { kind, .. } => assert_eq!(kind, "unknown_stage"),
            other => panic!("expected unknown_stage ImpossibleTransition, got {other:?}"),
        }
    }

    #[test]
    fn apply_one_recognises_review_stage_like_verify() {
        // Phase 2f (#151): the restart-recovery pass only ever changes
        // `state` (never `stage`), so a job pinned at the review stage is
        // recognised and either applies the forward state move or remains
        // idempotent — exactly like the verify stage.
        assert_eq!(
            apply_one("claimed", false, "review", RecoveryAction73::ToPending),
            ApplyDecision::Applied
        );
        assert_eq!(
            apply_one("failed", false, "review", RecoveryAction73::ToFailed),
            ApplyDecision::AlreadyRecovered
        );
    }

    #[test]
    fn apply_one_recognises_merge_stage_like_verify() {
        // Phase 2f (#153): a mid-restart merge stage is recognised
        // (no longer "unknown_stage") and behaves like verify/review at
        // the state-transition layer — the recovery pass never moves
        // stage; mid-merge restart is a Manual Decision in operator
        // terms (the in-flight merge slot in master_merge_stage is
        // process-local and a restart starts fresh).
        assert_eq!(
            apply_one("claimed", false, "merge", RecoveryAction73::ToPending),
            ApplyDecision::Applied
        );
        assert_eq!(
            apply_one("failed", false, "merge", RecoveryAction73::ToFailed),
            ApplyDecision::AlreadyRecovered
        );
    }

    #[test]
    fn apply_one_total_never_panics_over_arbitrary_states() {
        for st in [
            "",
            "weird",
            "PLANNING",
            "claimed\n",
            "42",
            "pr_opened",
            "done",
        ] {
            for stg in ["plan", "execute", "verify", "review", "merge", "bogus", ""] {
                for t in [
                    RecoveryAction73::LeaveAsIs,
                    RecoveryAction73::ToPending,
                    RecoveryAction73::ToPrOpened,
                    RecoveryAction73::ToFailed,
                ] {
                    let _ = apply_one(st, false, stg, t);
                }
            }
        }
    }
}
