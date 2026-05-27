//! Phase 2f (#156) acceptance smoke — pure-Rust end-to-end composition.
//!
//! Walks the Autonomous Merge Loop contracts published in #149-#155 in a
//! single integration test file. Each test maps to one #156 AC. No live
//! GitHub, no Docker — every substrate is exercised through its
//! fake-seam type, so this smoke can run on any host with `cargo`.
//! Chained by `scripts/test/slice156_e2e.sh`.

use overmind::auto_merge_dry_run::{DryRunVerdict, MergeMethod, PolicyInputs};
use overmind::master_merge_stage::{try_drain_one, DrainOutcome};
use overmind::merge_executor::{FakeMergeExecutor, MergeOutcome};
use overmind::merge_gate::{BaseCiStatus, MergeGateInputs};
use overmind::merge_queue::{CandidateId, MergeQueue};
use overmind::post_merge_rollback::{
    build_audit, decide_post_merge_action, evaluate_rollback_gate, render_audit_json, FakeNotifier,
    MainCheckState, Notifier, PostMergeAction, PostMergeWatch, RollbackBudgets,
    RollbackEscalationReason, RollbackGateDecision, RollbackGateInputs,
};
use overmind::reconciler_loop::{Coalescer, ReconcilerPass, WakeKind};
use overmind::requalification::{
    route_requalification, EscalationReason, PrRequalificationState, RecoveryAttempts,
    RecoveryBudgets, RequalificationRoute,
};
use overmind::review_stage::{
    route_after_review, select_independent_reviewer, IndependentReviewerOutcome, NeedsHumanReason,
    ReviewVerdict, RouteAfterReview,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn policy_static() -> &'static PolicyInputs {
    // OnceLock so repeated calls (across tests, loops, future additions)
    // never accumulate leaked allocations. The PolicyInputs lives for
    // the whole test binary's lifetime, which is what `'static` requires.
    static POLICY: std::sync::OnceLock<PolicyInputs> = std::sync::OnceLock::new();
    POLICY.get_or_init(PolicyInputs::for_test)
}

fn all_green_for(policy: &'static PolicyInputs) -> MergeGateInputs<'static> {
    MergeGateInputs {
        policy: Ok(policy),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    }
}

// ---------------------------------------------------------------------
// AC2: issue labeled ready -> implementation pipeline -> independent
// review -> eligible merge -> merged.
// ---------------------------------------------------------------------

#[tokio::test]
async fn ac2_ready_to_merged_happy_path() {
    // 1. Independent review picks a reviewer from a different provider.
    let cands = vec![
        overmind::account_selector::SelectorCandidate {
            account_id: "claude-impl".into(),
            alias: "claude-impl".into(),
            group: "g".into(),
            provider: "claude".into(),
            enabled: true,
            tombstoned: false,
            weight: 1,
            supported_models: vec![],
            active_lease_count: 0,
            max_concurrent_leases: 1,
            active_cooldown: false,
            auth_health_ok: true,
            last_selected_at: None,
        },
        overmind::account_selector::SelectorCandidate {
            account_id: "codex-rev".into(),
            alias: "codex-rev".into(),
            group: "g".into(),
            provider: "codex".into(),
            enabled: true,
            tombstoned: false,
            weight: 1,
            supported_models: vec![],
            active_lease_count: 0,
            max_concurrent_leases: 1,
            active_cooldown: false,
            auth_health_ok: true,
            last_selected_at: None,
        },
    ];
    let ctx = overmind::account_selector::SelectionContext {
        stage: "review".into(),
        requested_model: None,
        prior_stage_account_id: None,
        prior_stage_group: None,
        prior_stage_provider: Some("claude".into()),
        policy_name: "p".into(),
        tiebreak_seed: "seed".into(),
    };
    let r = select_independent_reviewer(
        "claude",
        &cands,
        &overmind::account_selector::AccountPolicy::default(),
        &ctx,
    );
    match r {
        IndependentReviewerOutcome::Selected(_) => {}
        other => panic!("expected Selected; got {other:?}"),
    }

    // 2. Reviewer issues an `approved` verdict.
    let route = route_after_review(ReviewVerdict::Approved, None, None);
    assert_eq!(route, RouteAfterReview::ToMergeQueue);

    // 3. Master enqueues the candidate; merge gate evaluates eligible.
    let policy = policy_static();
    let mut q = MergeQueue::new();
    q.enqueue(CandidateId(1001));
    let exec = FakeMergeExecutor::new();

    let outcome = try_drain_one(&mut q, MergeMethod::Squash, &exec, |_| {
        all_green_for(policy)
    })
    .await;
    match outcome {
        DrainOutcome::Attempted {
            candidate,
            outcome: MergeOutcome::Merged,
        } => assert_eq!(candidate, CandidateId(1001)),
        other => panic!("expected Attempted(Merged); got {other:?}"),
    }
}

// ---------------------------------------------------------------------
// AC3: event-trigger wakeup AND periodic-pass recovery.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn ac3_event_trigger_wakeup_and_periodic_recovery() {
    use tokio::sync::watch;
    let counter = Arc::new(AtomicU32::new(0));
    struct CountingPass {
        counter: Arc<AtomicU32>,
    }
    #[async_trait::async_trait]
    impl ReconcilerPass for CountingPass {
        async fn run_once(&self) -> String {
            self.counter.fetch_add(1, Ordering::SeqCst);
            "ok".into()
        }
    }
    let pass: Arc<dyn ReconcilerPass> = Arc::new(CountingPass {
        counter: counter.clone(),
    });
    let coal = Arc::new(Coalescer::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let consumer = tokio::spawn(overmind::reconciler_loop::run_consumer(
        coal.clone(),
        pass.clone(),
        shutdown_rx.clone(),
    ));
    let timer = tokio::spawn(overmind::reconciler_loop::run_periodic_timer(
        coal.clone(),
        Duration::from_secs(60),
        shutdown_rx,
    ));
    // First, a synthetic event-trigger wake (immediate path).
    coal.notify(WakeKind::Trigger);
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    // Then advance virtual time twice for periodic recovery (the
    // safety net catches missed events).
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    for _ in 0..2 {
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
    }
    let _ = shutdown_tx.send(true);
    let _ = timer.await;
    let _ = consumer.await;
    // 1 trigger + at least 2 periodic = 3+
    assert!(counter.load(Ordering::SeqCst) >= 3);
}

// ---------------------------------------------------------------------
// AC4: conflict ladder, stale-base requalification, rollback path, and
// retry-exhaustion escalation.
// ---------------------------------------------------------------------

#[test]
fn ac4_conflict_ladder_reaches_needs_human() {
    // Walk three rounds of conflict (attempt 1, 2, 3), then assert the
    // 4th routes to NeedsHuman { ConflictBudgetExhausted }.
    let budgets = RecoveryBudgets::default();
    let mut attempts = RecoveryAttempts::default();
    for expected in 1..=3 {
        let r = route_requalification(PrRequalificationState::Conflicting, attempts, budgets);
        assert_eq!(
            r,
            RequalificationRoute::ResolveConflict { attempt: expected }
        );
        attempts.conflict += 1;
    }
    let r = route_requalification(PrRequalificationState::Conflicting, attempts, budgets);
    assert_eq!(
        r,
        RequalificationRoute::NeedsHuman {
            reason: EscalationReason::ConflictBudgetExhausted { attempts: 3 },
        }
    );
}

#[test]
fn ac4_stale_base_requalification_is_independent() {
    // Stale-base counter can be max even if conflict counter is 0
    // (each retry budget is independent — #154).
    let budgets = RecoveryBudgets::default();
    let attempts = RecoveryAttempts {
        conflict: 0,
        stale_base: 3,
    };
    let r = route_requalification(
        PrRequalificationState::StaleAgainstOlderBase,
        attempts,
        budgets,
    );
    assert_eq!(
        r,
        RequalificationRoute::NeedsHuman {
            reason: EscalationReason::StaleBaseBudgetExhausted { attempts: 3 },
        }
    );
}

#[tokio::test]
async fn ac4_rollback_path_open_revert_then_gate_eligible() {
    // Merge a PR (1001), then `main` goes red → open revert → revert PR
    // restores prior SHA + CI green → Rollback Gate Eligible.
    let watch = PostMergeWatch {
        merged_pr: 1001,
        prior_known_good_main_sha: "good".into(),
        new_main_sha: "new".into(),
        rollback_attempts: 0,
    };
    let action = decide_post_merge_action(&watch, MainCheckState::Red, RollbackBudgets::default());
    match action {
        PostMergeAction::OpenRevertPr {
            offending_pr,
            prior_good_sha,
        } => {
            assert_eq!(offending_pr, 1001);
            assert_eq!(prior_good_sha, "good");
        }
        other => panic!("expected OpenRevertPr; got {other:?}"),
    }
    let gate = evaluate_rollback_gate(RollbackGateInputs {
        revert_restores_prior_sha: true,
        revert_ci_green: true,
    });
    assert_eq!(gate, RollbackGateDecision::Eligible);
}

#[test]
fn ac4_retry_exhaustion_escalates_with_notification() {
    let watch = PostMergeWatch {
        merged_pr: 1001,
        prior_known_good_main_sha: "good".into(),
        new_main_sha: "new".into(),
        rollback_attempts: 1, // already attempted once; budget is 1
    };
    let action = decide_post_merge_action(&watch, MainCheckState::Red, RollbackBudgets::default());
    let audit = build_audit(
        &watch,
        MainCheckState::Red,
        action.clone(),
        "2026-05-28T00:00:00.000Z".into(),
    );
    let notifier = FakeNotifier::new();
    notifier.notify_escalation(&audit);
    let calls = notifier.calls();
    assert_eq!(calls.len(), 1);
    let s = render_audit_json(&calls[0]);
    assert!(s.contains("budget_exhausted"));
    assert!(matches!(
        action,
        PostMergeAction::EscalateToHuman {
            reason: RollbackEscalationReason::BudgetExhausted { .. }
        }
    ));
}

// ---------------------------------------------------------------------
// AC5: unrelated-issue continuation.
// ---------------------------------------------------------------------

#[test]
fn ac5_unrelated_issue_continues_when_other_pr_escalates() {
    // PR A: conflict budget exhausted -> needs-human.
    let attempts_a = RecoveryAttempts {
        conflict: 3,
        stale_base: 0,
    };
    let route_a = route_requalification(
        PrRequalificationState::Conflicting,
        attempts_a,
        RecoveryBudgets::default(),
    );
    assert!(matches!(route_a, RequalificationRoute::NeedsHuman { .. }));

    // PR B: fresh, mergeable, fresh -> proceed.
    let route_b = route_requalification(
        PrRequalificationState::MergeableAndFresh,
        RecoveryAttempts::default(),
        RecoveryBudgets::default(),
    );
    assert_eq!(route_b, RequalificationRoute::ProceedToMerge);
}

// ---------------------------------------------------------------------
// AC1: independent reviewer no different-provider candidate -> escalate.
// ---------------------------------------------------------------------

#[test]
fn ac1_no_independent_reviewer_escalates_route() {
    // Only same-provider candidate -> select_independent_reviewer
    // returns NoIndependentReviewer; route_after_review on a 'failed'
    // verdict downstream maps to NeedsHuman.
    let cands = vec![overmind::account_selector::SelectorCandidate {
        account_id: "claude-only".into(),
        alias: "claude-only".into(),
        group: "g".into(),
        provider: "claude".into(),
        enabled: true,
        tombstoned: false,
        weight: 1,
        supported_models: vec![],
        active_lease_count: 0,
        max_concurrent_leases: 1,
        active_cooldown: false,
        auth_health_ok: true,
        last_selected_at: None,
    }];
    let ctx = overmind::account_selector::SelectionContext {
        stage: "review".into(),
        requested_model: None,
        prior_stage_account_id: None,
        prior_stage_group: None,
        prior_stage_provider: Some("claude".into()),
        policy_name: "p".into(),
        tiebreak_seed: "seed".into(),
    };
    let r = select_independent_reviewer(
        "claude",
        &cands,
        &overmind::account_selector::AccountPolicy::default(),
        &ctx,
    );
    assert_eq!(
        r,
        IndependentReviewerOutcome::NoIndependentReviewer {
            implementer_provider: "claude".into(),
        }
    );

    // The downstream master would map this to NeedsHuman via route_after_review
    // on a Failed verdict carrying the typed reason.
    let downstream = route_after_review(
        ReviewVerdict::Failed,
        None,
        Some("no different-provider reviewer eligible".into()),
    );
    assert!(matches!(
        downstream,
        RouteAfterReview::NeedsHuman {
            reason: NeedsHumanReason::ReviewStageFailed { .. }
        }
    ));
}
