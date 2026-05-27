//! Phase 2f (#153) AC5 integration: master-executed merge stage with a
//! fake GitHub. Covers: happy-path merge, blocked-gate no-op, queue
//! serialization, and post-merge invalidation of remaining candidates.

use overmind::auto_merge_dry_run::{DryRunVerdict, MergeMethod, PolicyInputs};
use overmind::master_merge_stage::{DrainOutcome, try_drain_one};
use overmind::merge_executor::{FakeMergeExecutor, MergeOutcome};
use overmind::merge_gate::{BaseCiStatus, MergeGateDecision, MergeGateInputs};
use overmind::merge_queue::{CandidateId, MergeQueue};
use overmind::review_stage::ReviewVerdict;

fn make_policy() -> &'static PolicyInputs {
    Box::leak(Box::new(PolicyInputs::for_test()))
}

fn all_green(policy: &'static PolicyInputs) -> MergeGateInputs<'static> {
    MergeGateInputs {
        policy: Ok(policy),
        base_ci: BaseCiStatus::GreenAgainstCurrentBase,
        up_to_date_with_main: true,
        review_verdict: ReviewVerdict::Approved,
        dry_run: DryRunVerdict::Eligible,
    }
}

#[tokio::test]
async fn happy_path_merge_consumes_head_and_marks_others() {
    let policy = make_policy();
    let mut q = MergeQueue::new();
    q.enqueue(CandidateId(101));
    q.enqueue(CandidateId(102));
    q.enqueue(CandidateId(103));
    let exec = FakeMergeExecutor::new();
    let out = try_drain_one(&mut q, MergeMethod::Squash, &exec, |_id| all_green(policy)).await;
    match out {
        DrainOutcome::Attempted {
            candidate,
            outcome: MergeOutcome::Merged,
        } => assert_eq!(candidate, CandidateId(101)),
        other => panic!("expected merge of 101; got {other:?}"),
    }
    assert_eq!(
        q.requalification_marks(),
        vec![CandidateId(102), CandidateId(103)]
    );
}

#[tokio::test]
async fn blocked_gate_is_noop_no_merge_call() {
    let policy = make_policy();
    let mut q = MergeQueue::new();
    q.enqueue(CandidateId(201));
    let exec = FakeMergeExecutor::new();
    let out = try_drain_one(&mut q, MergeMethod::Squash, &exec, |_id| {
        // Behind main -> Blocked.
        let mut i = all_green(policy);
        i.up_to_date_with_main = false;
        i
    })
    .await;
    match out {
        DrainOutcome::Blocked {
            candidate,
            decision: MergeGateDecision::Blocked { .. },
        } => assert_eq!(candidate, CandidateId(201)),
        other => panic!("expected Blocked; got {other:?}"),
    }
    assert!(exec.calls().is_empty(), "executor must not be called");
    assert_eq!(q.in_flight(), None);
}

#[tokio::test]
async fn queue_is_serialized_one_at_a_time_across_drains() {
    let policy = make_policy();
    let mut q = MergeQueue::new();
    for n in [301u64, 302, 303] {
        q.enqueue(CandidateId(n));
    }
    let exec = FakeMergeExecutor::new();

    // Drain three times; between drains the master would clear the
    // requalification mark (a no-op for #153 since the gate is happy).
    for expected in [CandidateId(301), CandidateId(302), CandidateId(303)] {
        // Simulate the master clearing the mark for the new head.
        q.take_requalification(expected);
        let out =
            try_drain_one(&mut q, MergeMethod::Squash, &exec, |_id| all_green(policy)).await;
        match out {
            DrainOutcome::Attempted {
                candidate,
                outcome: MergeOutcome::Merged,
            } => assert_eq!(candidate, expected),
            other => panic!("expected merge of {expected:?}; got {other:?}"),
        }
    }
    assert_eq!(
        exec.calls(),
        vec![
            (CandidateId(301), MergeMethod::Squash),
            (CandidateId(302), MergeMethod::Squash),
            (CandidateId(303), MergeMethod::Squash),
        ]
    );
}

#[tokio::test]
async fn merge_failure_does_not_mark_others() {
    let policy = make_policy();
    let mut q = MergeQueue::new();
    q.enqueue(CandidateId(401));
    q.enqueue(CandidateId(402));
    let exec = FakeMergeExecutor::new();
    exec.set_outcome(
        CandidateId(401),
        MergeOutcome::NotMergeable {
            detail: "conflict".into(),
        },
    );
    let out = try_drain_one(&mut q, MergeMethod::Squash, &exec, |_id| all_green(policy)).await;
    match out {
        DrainOutcome::Attempted {
            candidate,
            outcome: MergeOutcome::NotMergeable { .. },
        } => assert_eq!(candidate, CandidateId(401)),
        other => panic!("expected NotMergeable; got {other:?}"),
    }
    assert!(
        q.requalification_marks().is_empty(),
        "no requalification on failure"
    );
}
