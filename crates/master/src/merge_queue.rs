//! Phase 2f (#153) serialized Merge Queue.
//!
//! Pure data structure: a FIFO of merge candidates with AT MOST ONE
//! in-flight slot, and a `requalification_marks` set the master clears
//! after each candidate is re-evaluated against the new `main`.
//! The Master Merge Stage drains the queue one candidate at a time.

use std::collections::{HashSet, VecDeque};

/// A merge candidate keyed by GitHub PR number. (Issue numbers and PR
/// numbers are 1:1 in the Overmind workflow.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CandidateId(pub u64);

#[derive(Debug, Default)]
pub struct MergeQueue {
    /// FIFO of candidates waiting their turn.
    waiting: VecDeque<CandidateId>,
    /// At most one candidate is being merged at any time.
    in_flight: Option<CandidateId>,
    /// AC4: candidates that must be re-qualified against the new `main`
    /// before they can attempt a merge. Master clears the mark once it
    /// has re-evaluated the candidate (a no-op once Phase 2f #154
    /// stale-base requalification lands).
    requalification_marks: HashSet<CandidateId>,
}

impl MergeQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a candidate at the tail. Duplicates are no-ops.
    pub fn enqueue(&mut self, id: CandidateId) {
        if !self.waiting.contains(&id) && Some(id) != self.in_flight {
            self.waiting.push_back(id);
        }
    }

    /// Peek at the head without taking the in-flight slot.
    pub fn head(&self) -> Option<CandidateId> {
        self.waiting.front().copied()
    }

    /// Take the head into the in-flight slot. Returns `None` when
    /// another candidate is already in flight or the queue is empty.
    pub fn claim_head(&mut self) -> Option<CandidateId> {
        if self.in_flight.is_some() {
            return None;
        }
        let id = self.waiting.pop_front()?;
        self.in_flight = Some(id);
        Some(id)
    }

    /// AC3/AC4: release the in-flight slot after a merge attempt.
    /// On success, every OTHER candidate (the entire `waiting` FIFO) is
    /// marked for requalification against the new `main`.
    pub fn release_after_merge(&mut self, merged: CandidateId, success: bool) {
        if self.in_flight == Some(merged) {
            self.in_flight = None;
        }
        if success {
            for c in self.waiting.iter().copied() {
                self.requalification_marks.insert(c);
            }
        }
    }

    /// Return + clear the requalification mark for one candidate.
    /// Returns true if the candidate WAS marked.
    pub fn take_requalification(&mut self, id: CandidateId) -> bool {
        self.requalification_marks.remove(&id)
    }

    /// AC4 visibility: snapshot of currently marked candidates.
    pub fn requalification_marks(&self) -> Vec<CandidateId> {
        let mut v: Vec<_> = self.requalification_marks.iter().copied().collect();
        v.sort();
        v
    }

    pub fn in_flight(&self) -> Option<CandidateId> {
        self.in_flight
    }

    pub fn len(&self) -> usize {
        self.waiting.len() + usize::from(self.in_flight.is_some())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_dedups() {
        let mut q = MergeQueue::new();
        q.enqueue(CandidateId(1));
        q.enqueue(CandidateId(1));
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn claim_head_is_single_in_flight() {
        let mut q = MergeQueue::new();
        q.enqueue(CandidateId(1));
        q.enqueue(CandidateId(2));
        assert_eq!(q.claim_head(), Some(CandidateId(1)));
        assert_eq!(q.in_flight(), Some(CandidateId(1)));
        // Second claim returns None while in flight.
        assert_eq!(q.claim_head(), None);
    }

    #[test]
    fn release_success_marks_remaining_for_requalification() {
        let mut q = MergeQueue::new();
        q.enqueue(CandidateId(1));
        q.enqueue(CandidateId(2));
        q.enqueue(CandidateId(3));
        let head = q.claim_head().unwrap();
        q.release_after_merge(head, true);
        let marks = q.requalification_marks();
        assert_eq!(marks, vec![CandidateId(2), CandidateId(3)]);
    }

    #[test]
    fn release_failure_does_not_mark_remaining() {
        let mut q = MergeQueue::new();
        q.enqueue(CandidateId(1));
        q.enqueue(CandidateId(2));
        let head = q.claim_head().unwrap();
        q.release_after_merge(head, false);
        assert!(q.requalification_marks().is_empty());
    }

    #[test]
    fn take_requalification_returns_true_once_then_false() {
        let mut q = MergeQueue::new();
        q.enqueue(CandidateId(1));
        q.enqueue(CandidateId(2));
        let head = q.claim_head().unwrap();
        q.release_after_merge(head, true);
        assert!(q.take_requalification(CandidateId(2)));
        assert!(!q.take_requalification(CandidateId(2)));
    }
}
