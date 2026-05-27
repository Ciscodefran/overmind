//! Phase 2f (#153) Master Merge Stage orchestrator.
//!
//! Composes `merge_queue` + `merge_gate` + `merge_executor`:
//!   1. Peek the queue head.
//!   2. Build `MergeGateInputs` for that candidate.
//!   3. If the gate returns `Eligible`, claim the head and call the
//!      executor.
//!   4. On `Merged`, mark every other candidate for requalification.
//!   5. Otherwise leave the queue untouched (the caller observes the
//!      decision via `DrainOutcome`).

use crate::auto_merge_dry_run::MergeMethod;
use crate::merge_executor::{MergeExecutor, MergeOutcome};
use crate::merge_gate::{evaluate_merge_gate, MergeGateDecision, MergeGateInputs};
use crate::merge_queue::{CandidateId, MergeQueue};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrainOutcome {
    /// Queue is empty; nothing to do.
    Empty,
    /// Head was blocked by the gate; queue is unchanged.
    Blocked {
        candidate: CandidateId,
        decision: MergeGateDecision,
    },
    /// Merge was attempted; carries the executor outcome.
    Attempted {
        candidate: CandidateId,
        outcome: MergeOutcome,
    },
}

/// Try to drain ONE candidate from the queue. The caller calls this in
/// a loop with fresh `gate_inputs_for` for the head candidate each
/// iteration. The function is async because `MergeExecutor` is async,
/// but it performs at most one merge attempt per call (AC3
/// serialization).
pub async fn try_drain_one<F>(
    queue: &mut MergeQueue,
    method: MergeMethod,
    executor: &dyn MergeExecutor,
    mut gate_inputs_for: F,
) -> DrainOutcome
where
    F: FnMut(CandidateId) -> MergeGateInputs<'static>,
{
    let Some(head) = queue.head() else {
        return DrainOutcome::Empty;
    };
    let inputs = gate_inputs_for(head);
    let decision = evaluate_merge_gate(inputs);
    if !matches!(decision, MergeGateDecision::Eligible) {
        return DrainOutcome::Blocked {
            candidate: head,
            decision,
        };
    }
    // AC2: gate said eligible — claim and perform the merge.
    let claimed = queue.claim_head().expect("head was visible above");
    let outcome = executor.merge_pr(claimed, method).await;
    // AC3/AC4: release the slot; on success, mark every other
    // candidate for requalification.
    queue.release_after_merge(claimed, matches!(outcome, MergeOutcome::Merged));
    DrainOutcome::Attempted {
        candidate: claimed,
        outcome,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_merge_dry_run::{DryRunVerdict, PolicyInputs};
    use crate::merge_executor::FakeMergeExecutor;
    use crate::merge_gate::BaseCiStatus;
    use crate::review_stage::ReviewVerdict;

    // Inputs builder that returns identical "all-green" gate inputs for
    // any candidate. `'static` policy ref because the test owns it for
    // the whole test scope (Box::leak).
    fn all_green_for(_id: CandidateId, policy: &'static PolicyInputs) -> MergeGateInputs<'static> {
        MergeGateInputs {
            policy: Ok(policy),
            base_ci: BaseCiStatus::GreenAgainstCurrentBase,
            up_to_date_with_main: true,
            review_verdict: ReviewVerdict::Approved,
            dry_run: DryRunVerdict::Eligible,
        }
    }

    fn blocked_for(_id: CandidateId, policy: &'static PolicyInputs) -> MergeGateInputs<'static> {
        MergeGateInputs {
            policy: Ok(policy),
            base_ci: BaseCiStatus::NotGreen,
            up_to_date_with_main: true,
            review_verdict: ReviewVerdict::Approved,
            dry_run: DryRunVerdict::Eligible,
        }
    }

    #[tokio::test]
    async fn empty_queue_returns_empty() {
        let mut q = MergeQueue::new();
        let exec = FakeMergeExecutor::new();
        let policy: &'static PolicyInputs = Box::leak(Box::new(PolicyInputs::for_test()));
        let out = try_drain_one(&mut q, MergeMethod::Squash, &exec, |id| {
            all_green_for(id, policy)
        })
        .await;
        assert_eq!(out, DrainOutcome::Empty);
    }

    #[tokio::test]
    async fn eligible_head_is_merged_and_others_marked() {
        let mut q = MergeQueue::new();
        q.enqueue(CandidateId(10));
        q.enqueue(CandidateId(11));
        q.enqueue(CandidateId(12));
        let exec = FakeMergeExecutor::new();
        let policy: &'static PolicyInputs = Box::leak(Box::new(PolicyInputs::for_test()));

        let out = try_drain_one(&mut q, MergeMethod::Squash, &exec, |id| {
            all_green_for(id, policy)
        })
        .await;
        match out {
            DrainOutcome::Attempted {
                candidate,
                outcome: MergeOutcome::Merged,
            } => {
                assert_eq!(candidate, CandidateId(10));
            }
            other => panic!("expected Attempted(Merged); got {other:?}"),
        }
        assert_eq!(exec.calls().len(), 1);
        assert_eq!(
            q.requalification_marks(),
            vec![CandidateId(11), CandidateId(12)]
        );
    }

    #[tokio::test]
    async fn blocked_head_leaves_queue_untouched() {
        let mut q = MergeQueue::new();
        q.enqueue(CandidateId(20));
        q.enqueue(CandidateId(21));
        let exec = FakeMergeExecutor::new();
        let policy: &'static PolicyInputs = Box::leak(Box::new(PolicyInputs::for_test()));

        let out = try_drain_one(&mut q, MergeMethod::Squash, &exec, |id| {
            blocked_for(id, policy)
        })
        .await;
        match out {
            DrainOutcome::Blocked { candidate, .. } => assert_eq!(candidate, CandidateId(20)),
            other => panic!("expected Blocked; got {other:?}"),
        }
        // Queue unchanged: head still at 20, nothing in flight, no marks.
        assert_eq!(q.head(), Some(CandidateId(20)));
        assert_eq!(q.in_flight(), None);
        assert!(q.requalification_marks().is_empty());
        assert!(exec.calls().is_empty());
    }

    #[tokio::test]
    async fn single_in_flight_serializes_two_eligible_candidates() {
        let mut q = MergeQueue::new();
        q.enqueue(CandidateId(30));
        q.enqueue(CandidateId(31));
        let exec = FakeMergeExecutor::new();
        let policy: &'static PolicyInputs = Box::leak(Box::new(PolicyInputs::for_test()));

        // First drain: merges 30.
        let _ = try_drain_one(&mut q, MergeMethod::Squash, &exec, |id| {
            all_green_for(id, policy)
        })
        .await;
        assert_eq!(exec.calls(), vec![(CandidateId(30), MergeMethod::Squash)]);
        // 31 is now marked for requalification; the master would clear
        // the mark after re-evaluating, then drain again.
        assert!(q.take_requalification(CandidateId(31)));

        // Second drain: merges 31.
        let _ = try_drain_one(&mut q, MergeMethod::Squash, &exec, |id| {
            all_green_for(id, policy)
        })
        .await;
        assert_eq!(
            exec.calls(),
            vec![
                (CandidateId(30), MergeMethod::Squash),
                (CandidateId(31), MergeMethod::Squash),
            ]
        );
    }
}
