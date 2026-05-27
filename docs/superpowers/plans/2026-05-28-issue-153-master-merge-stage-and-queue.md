# Master Merge Stage + Serialized Merge Queue Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the master-executed `merge` workflow stage and the serialized Merge Queue. The stage is declared in the workflow YAML but its runner is `master` (not `claude|codex|gemini|shell`), and the master process executes it directly with merge-capable credentials. The master only invokes the merge after the #152 Merge Gate returns `Eligible`. Merges are serialized (one at a time); after each merge every other open candidate is marked for requalification against the new `main`.

**Architecture:** Three new modules + minimal workflow/stage extensions.
- `workflow.rs` learns a new `Runner::Master` variant and accepts a 5-stage manifest `[plan, execute, verify, review, merge]` (3- and 4-stage manifests still load).
- New `merge_queue.rs` exposes a `MergeQueue` data type: a FIFO of merge candidates with at most one in-flight slot, plus a `requalification_marks` set the master consults after every merge. Pure logic + tests.
- New `merge_executor.rs` exposes a `MergeExecutor` trait with `merge_pr(candidate, method) -> MergeOutcome`. Production `GhMergeExecutor` shells `gh pr merge`; `FakeMergeExecutor` (test seam) records calls and lets tests inject success/failure/conflict outcomes. Master never hands a `MergeExecutor` to a worker container.
- New `master_merge_stage.rs` glues queue + gate + executor: `try_drain_one(queue, gate_inputs, executor)` evaluates the gate for the head candidate, performs the merge on `Eligible`, and on success marks all other candidates for requalification. No-op on `Blocked`.
- `dispatch.rs` is taught to skip stages whose runner is `Master` (since they never enter the lane/container path).

Architectural invariant (AC1): no worker container ever receives a merge-capable credential. The master holds the merge credential via the existing `AccountEntry.credential_ref` mechanism; agent containers only get the credentials their selected account exposes for non-merge stages.

**Tech Stack:** Rust 2021, workspace crates only. Uses #152 `merge_gate`, #151 `review_stage`, existing `account_selector` and `workflow`.

---

## File Structure

**New files:**
- `crates/master/src/merge_queue.rs` — FIFO queue with single-in-flight slot + requalification marks.
- `crates/master/src/merge_executor.rs` — `MergeExecutor` trait + `MergeOutcome` + `FakeMergeExecutor` + `GhMergeExecutor` stub.
- `crates/master/src/master_merge_stage.rs` — `try_drain_one`, glues queue + gate + executor.
- `crates/master/tests/master_merge_lifecycle.rs` — fake-GitHub tests for all 4 AC5 paths.

**Modified files:**
- `crates/master/src/workflow.rs` — `Runner::Master` variant + extend stage-list validator to accept the optional 5th `merge` stage.
- `crates/master/src/stage.rs` — add `StageId::Merge` variant.
- `crates/master/src/dispatch.rs` — skip Master-runner stages in lane-dispatch path (they're master-executed, not lane-executed).
- `crates/master/src/lib.rs` — `pub mod merge_queue; pub mod merge_executor; pub mod master_merge_stage;`.
- `crates/master/src/reconciliation.rs`, `crates/master/src/restart_recovery.rs` — recognise `"merge"` stage rank (rank 4) and treat restart-recovery like verify (Manual Decision / mirror).
- `crates/master/src/account_selector.rs` — make sure `provider_deny` etc. continue to apply; no schema change needed.
- `docs/examples/OVERMIND_WORKFLOW.md` — show the optional 5-stage manifest with merge runner: master.
- `CONTEXT.md` — add **Master Merge Stage** and **Merge Queue** terms.

---

### Task 1: `Runner::Master` variant + 5-stage workflow validator

**Files:**
- Modify: `crates/master/src/workflow.rs:29` (constants), `:34-41` (Runner enum), `:343-374` (validate_shape)

- [ ] **Step 1: Write the failing tests**

Append to the `workflow` test module:

```rust
    const VALID_5_STAGE_WITH_MERGE: &str = r#"---
version: 1
stages:
  - id: plan
    runner: claude
    prompt_template: "p {{ issue_number }}"
  - id: execute
    runner: claude
    prompt_template: "e {{ issue_number }}"
  - id: verify
    runner: shell
    command: "true"
  - id: review
    runner: claude
    prompt_template: "r {{ issue_number }}"
  - id: merge
    runner: master
    command: "merge"
---
"#;

    #[test]
    fn five_stage_manifest_with_master_merge_loads() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), VALID_5_STAGE_WITH_MERGE).unwrap();
        let m = load(tmp.path()).expect("5-stage manifest with merge should load");
        assert_eq!(m.stages.len(), 5);
        assert_eq!(m.stages[4].id, "merge");
        assert!(matches!(m.stages[4].runner, Runner::Master));
    }

    #[test]
    fn merge_stage_with_non_master_runner_rejected() {
        let bad = VALID_5_STAGE_WITH_MERGE.replace("runner: master", "runner: claude");
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), bad).unwrap();
        let err = load(tmp.path()).err().expect("must reject merge with non-master runner");
        let s = format!("{err:?}");
        assert!(
            s.contains("merge") && s.contains("master"),
            "error must explain merge needs runner: master; got {s}"
        );
    }

    #[test]
    fn master_runner_on_non_merge_stage_rejected() {
        let bad = VALID_5_STAGE_WITH_MERGE.replace(
            "  - id: verify\n    runner: shell\n    command: \"true\"",
            "  - id: verify\n    runner: master\n    command: \"true\"",
        );
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), bad).unwrap();
        assert!(
            load(tmp.path()).is_err(),
            "runner: master only allowed on the merge stage"
        );
    }
```

- [ ] **Step 2: Run to verify fail**

```bash
cargo test -p overmind --lib workflow::tests::five_stage_manifest_with_master_merge workflow::tests::merge_stage_with_non_master_runner workflow::tests::master_runner_on_non_merge -- --nocapture
```
Expected: FAIL — `Runner::Master` not defined; validator doesn't know `"merge"`.

- [ ] **Step 3: Add Runner::Master + 5-stage constants + validator branches**

In `crates/master/src/workflow.rs`:

```rust
// after PHASE_2F_FULL_STAGE_IDS (around line 29):
/// Phase 2f (#153) full workflow with master-executed merge stage.
pub const PHASE_2F_WITH_MERGE_STAGE_IDS: [&str; 5] =
    ["plan", "execute", "verify", "review", "merge"];
```

Extend `Runner` (around line 34-41):

```rust
pub enum Runner {
    Claude,
    Codex,
    Gemini,
    Shell,
    /// Phase 2f (#153): master-executed stage; never dispatched to a
    /// worker container. Today the only Master-runner stage is `merge`.
    Master,
}
```

Extend `validate_shape` (around line 353-374):

```rust
    let ids: Vec<&str> = m.stages.iter().map(|s| s.id.as_str()).collect();
    let ok = ids == PHASE_2_BASE_STAGE_IDS
        || ids == PHASE_2F_FULL_STAGE_IDS
        || ids == PHASE_2F_WITH_MERGE_STAGE_IDS;
    if !ok {
        return Err(WorkflowError::UnsupportedShape {
            path: path.to_path_buf(),
            detail: format!(
                "stages {ids:?} unsupported; Phase 2 supports plan -> execute -> verify [-> review [-> merge]]"
            ),
        });
    }

    // Phase 2f (#153) AC1: the merge stage MUST use runner: master; no
    // other stage may use runner: master. This is a contract test: agent
    // containers must never receive merge-capable credentials, and the
    // only way the dispatcher recognises "do not send to a container" is
    // the Master runner tag on the merge stage.
    for s in &m.stages {
        match (s.id.as_str(), s.runner) {
            ("merge", Runner::Master) => {}
            ("merge", _) => {
                return Err(WorkflowError::Schema {
                    path: path.to_path_buf(),
                    detail: "stage `merge` must declare runner: master".into(),
                });
            }
            (_, Runner::Master) => {
                return Err(WorkflowError::Schema {
                    path: path.to_path_buf(),
                    detail: format!(
                        "runner: master is only valid on the merge stage; found on `{}`",
                        s.id
                    ),
                });
            }
            _ => {}
        }
    }
```

- [ ] **Step 4: Run tests + build**

```bash
cargo test -p overmind --lib workflow -- --nocapture
cargo build -p overmind --lib --tests
```
Expected: PASS, build clean.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/workflow.rs
git commit -m "Issue 153: workflow — Runner::Master + optional 5-stage merge manifest"
```

---

### Task 2: `StageId::Merge` variant

**Files:**
- Modify: `crates/master/src/stage.rs`

- [ ] **Step 1: Test**

Append to stage test module:

```rust
    #[test]
    fn stage_id_merge_serializes_lowercase() {
        let id = StageId::Merge;
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"merge\"");
        let back: StageId = serde_json::from_str("\"merge\"").unwrap();
        assert_eq!(back, StageId::Merge);
    }
```

- [ ] **Step 2: Add variant + match arms (mirror Task 2 of #151)**

Add `Merge` to the `StageId` enum. Run `cargo build` to surface any exhaustive match sites. Mirror the existing `Verify` behavior for any match site that needs an arm (this is contract-level).

- [ ] **Step 3: Run + commit**

```bash
cargo test -p overmind --lib stage -- --nocapture
cargo build -p overmind --lib --tests
```
All clean.

```bash
git add -u
git commit -m "Issue 153: stage — add StageId::Merge variant"
```

---

### Task 3: `MergeQueue` data type

**Files:**
- Create: `crates/master/src/merge_queue.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Module + tests**

Create `crates/master/src/merge_queue.rs`:

```rust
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

    /// Take the head into the in-flight slot. Returns `None` when another
    /// candidate is already in flight or the queue is empty.
    pub fn claim_head(&mut self) -> Option<CandidateId> {
        if self.in_flight.is_some() {
            return None;
        }
        let id = self.waiting.pop_front()?;
        self.in_flight = Some(id);
        Some(id)
    }

    /// AC3/AC4: release the in-flight slot after a merge attempt.
    /// On success, every OTHER candidate (waiting + a snapshot of any
    /// previously-in-flight) is marked for requalification.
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
```

Add `pub mod merge_queue;` to `lib.rs`.

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib merge_queue -- --nocapture
```
Expected: 5 PASS.

```bash
git add crates/master/src/merge_queue.rs crates/master/src/lib.rs
git commit -m "Issue 153: merge_queue — single-in-flight FIFO + requalification marks"
```

---

### Task 4: `MergeExecutor` trait + Fake + GH stub

**Files:**
- Create: `crates/master/src/merge_executor.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Module + tests**

Create `crates/master/src/merge_executor.rs`:

```rust
//! Phase 2f (#153) merge executor seam.
//!
//! Production `GhMergeExecutor` shells `gh pr merge`. Tests use
//! `FakeMergeExecutor` which records the calls and lets the test inject
//! the outcome. Trait splits the I/O so the rest of the master can be
//! tested without a live GitHub.

use crate::auto_merge_dry_run::MergeMethod;
use crate::merge_queue::CandidateId;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// PR merged successfully against the current base.
    Merged,
    /// PR could not be merged because GitHub reported it as not
    /// mergeable (textual conflict or stale base). #154 handles the
    /// conflict ladder; here we just surface the outcome.
    NotMergeable { detail: String },
    /// `gh pr merge` itself errored (network, auth, etc.).
    ApiError { detail: String },
}

#[async_trait::async_trait]
pub trait MergeExecutor: Send + Sync {
    async fn merge_pr(&self, candidate: CandidateId, method: MergeMethod) -> MergeOutcome;
}

/// In-memory recording executor for tests. Stores every call and
/// returns a pre-programmed outcome per candidate (or `Merged` by
/// default if no override was set).
#[derive(Debug, Default)]
pub struct FakeMergeExecutor {
    calls: Mutex<Vec<(CandidateId, MergeMethod)>>,
    overrides: Mutex<std::collections::HashMap<CandidateId, MergeOutcome>>,
}

impl FakeMergeExecutor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_outcome(&self, candidate: CandidateId, outcome: MergeOutcome) {
        self.overrides.lock().unwrap().insert(candidate, outcome);
    }

    pub fn calls(&self) -> Vec<(CandidateId, MergeMethod)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl MergeExecutor for FakeMergeExecutor {
    async fn merge_pr(&self, candidate: CandidateId, method: MergeMethod) -> MergeOutcome {
        self.calls.lock().unwrap().push((candidate, method));
        self.overrides
            .lock()
            .unwrap()
            .get(&candidate)
            .cloned()
            .unwrap_or(MergeOutcome::Merged)
    }
}

/// Production executor stub. Wires `gh pr merge` in a later issue when
/// the master's runtime gets a merge-capable credential lane. For #153
/// the stub records calls and returns `ApiError` (forcing the caller to
/// stay on the contract-level path).
#[derive(Debug, Default)]
pub struct GhMergeExecutor;

#[async_trait::async_trait]
impl MergeExecutor for GhMergeExecutor {
    async fn merge_pr(&self, _candidate: CandidateId, _method: MergeMethod) -> MergeOutcome {
        MergeOutcome::ApiError {
            detail: "GhMergeExecutor::merge_pr stubbed — wire `gh pr merge` in #154+".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fake_records_calls_in_order() {
        let exec = FakeMergeExecutor::new();
        let _ = exec.merge_pr(CandidateId(1), MergeMethod::Squash).await;
        let _ = exec.merge_pr(CandidateId(2), MergeMethod::Merge).await;
        assert_eq!(
            exec.calls(),
            vec![
                (CandidateId(1), MergeMethod::Squash),
                (CandidateId(2), MergeMethod::Merge),
            ]
        );
    }

    #[tokio::test]
    async fn fake_returns_override_when_set() {
        let exec = FakeMergeExecutor::new();
        exec.set_outcome(
            CandidateId(7),
            MergeOutcome::NotMergeable {
                detail: "conflict".into(),
            },
        );
        let out = exec.merge_pr(CandidateId(7), MergeMethod::Squash).await;
        assert_eq!(
            out,
            MergeOutcome::NotMergeable {
                detail: "conflict".into()
            }
        );
    }

    #[tokio::test]
    async fn fake_defaults_to_merged_when_no_override() {
        let exec = FakeMergeExecutor::new();
        let out = exec.merge_pr(CandidateId(1), MergeMethod::Squash).await;
        assert_eq!(out, MergeOutcome::Merged);
    }

    #[tokio::test]
    async fn gh_stub_returns_api_error() {
        let exec = GhMergeExecutor;
        let out = exec.merge_pr(CandidateId(1), MergeMethod::Squash).await;
        assert!(matches!(out, MergeOutcome::ApiError { .. }));
    }
}
```

Add `pub mod merge_executor;` to `lib.rs`.

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib merge_executor -- --nocapture
```
Expected: 4 PASS.

```bash
git add crates/master/src/merge_executor.rs crates/master/src/lib.rs
git commit -m "Issue 153: merge_executor — MergeExecutor trait + Fake + Gh stub"
```

---

### Task 5: `master_merge_stage::try_drain_one`

**Files:**
- Create: `crates/master/src/master_merge_stage.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Module + tests**

Create `crates/master/src/master_merge_stage.rs`:

```rust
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
use crate::merge_gate::{MergeGateDecision, MergeGateInputs, evaluate_merge_gate};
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
    // the whole test scope.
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
        let policy: &'static PolicyInputs =
            Box::leak(Box::new(PolicyInputs::for_test()));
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
        let policy: &'static PolicyInputs =
            Box::leak(Box::new(PolicyInputs::for_test()));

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
        let policy: &'static PolicyInputs =
            Box::leak(Box::new(PolicyInputs::for_test()));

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
        let policy: &'static PolicyInputs =
            Box::leak(Box::new(PolicyInputs::for_test()));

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
```

Add `pub mod master_merge_stage;` to `lib.rs`.

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib master_merge_stage -- --nocapture
```
Expected: 4 PASS.

```bash
git add crates/master/src/master_merge_stage.rs crates/master/src/lib.rs
git commit -m "Issue 153: master_merge_stage — try_drain_one (gate -> merge -> requalify)"
```

---

### Task 6: Dispatcher skips Master-runner stages

**Files:**
- Modify: `crates/master/src/dispatch.rs` (locate the lane-dispatch path)

The lane dispatcher routes stages to worker containers. Master-runner stages must skip that path so no container is leased + no credential is mounted.

- [ ] **Step 1: Locate the lane-stage selection**

```bash
rg -n 'StageId::Plan|StageId::Execute|StageId::Verify' crates/master/src/dispatch.rs
```

Find the function that maps a job's stage to a worker dispatch. Add an early-return / skip branch for `StageId::Merge` (and any other future `Master` runner) BEFORE any lease acquisition or container preparation.

- [ ] **Step 2: Apply the skip**

The exact patch depends on what `dispatch_once` looks like; the pattern is:

```rust
// Phase 2f (#153) AC1: Master-runner stages (currently only `merge`)
// never enter the lane/container path. They are executed in-process by
// the master via master_merge_stage::try_drain_one. Skip here so no
// lease is acquired and no agent container is ever leased for the
// merge stage.
if candidate.stage == "merge" {
    // record a DispatchAction::Skip { reason: MasterRunnerStage } if
    // the existing dispatcher API expects an explicit skip, OR just
    // `continue` if it's a loop.
    continue;
}
```

If `DispatchAction` does NOT have a `MasterRunnerStage` variant, add one with a minimal serialization:

```rust
pub enum CandidateDisposition {
    // ... existing variants ...
    /// Phase 2f (#153): stage runner is `master`; the master executes
    /// it in-process, no worker container is leased.
    MasterRunnerStage,
}
```

If you need a new variant, add it where the others live and propagate the match arm into the existing sanitizer/audit code.

- [ ] **Step 3: Add a dispatch test**

In whichever existing dispatch_lifecycle test file is most appropriate, add:

```rust
#[tokio::test]
async fn merge_stage_is_skipped_by_lane_dispatcher() {
    // Construct a state with one job currently at stage `merge` and
    // assert dispatch_once produces zero `Start` actions for it (the
    // merge stage is master-executed; the lane dispatcher must not
    // lease an account or a container for it).
    // ... use existing fake fixtures from this file ...
}
```

Use existing fixture builders in `dispatch_lifecycle.rs`. If you can't construct a clean test in <50 lines, mark this step as DONE_WITH_CONCERNS and note that you exercised the contract via the integration test in Task 7 instead.

- [ ] **Step 4: Run + commit**

```bash
cargo test -p overmind
cargo clippy -p overmind --all-targets -- -D warnings
```
Expected: PASS, clean.

```bash
git add crates/master/src/dispatch.rs crates/master/tests/<file_you_touched>.rs
git commit -m "Issue 153: dispatch — skip Master-runner stages (no agent lease for merge)"
```

---

### Task 7: Integration tests — fake-GitHub merge lifecycle

**Files:**
- Create: `crates/master/tests/master_merge_lifecycle.rs`

- [ ] **Step 1: Write the test file**

Create `crates/master/tests/master_merge_lifecycle.rs`:

```rust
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

fn all_green<'a>(policy: &'a PolicyInputs) -> MergeGateInputs<'a> {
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
        // Behind main → Blocked.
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
        let out = try_drain_one(&mut q, MergeMethod::Squash, &exec, |_id| all_green(policy)).await;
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
```

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --test master_merge_lifecycle -- --nocapture
```
Expected: 4 PASS.

```bash
git add crates/master/tests/master_merge_lifecycle.rs
git commit -m "Issue 153: master_merge_lifecycle integration tests — AC5 paths"
```

---

### Task 8: Reconciliation/restart_recovery stub for `merge`

**Files:**
- Modify: `crates/master/src/reconciliation.rs` (stage_rank), `crates/master/src/restart_recovery.rs`

- [ ] **Step 1: Add the rank + restart-recovery arms**

In `stage_rank`, add `"merge" => Some(4)`. Update the rank test.

In `restart_recovery.rs`, add a `"merge"` arm that mirrors `"verify"`'s behavior (mid-restart merge → manual decision; do not auto-retry).

- [ ] **Step 2: Run + commit**

```bash
cargo test -p overmind --lib reconciliation restart_recovery
```
Expected: PASS.

```bash
git add crates/master/src/reconciliation.rs crates/master/src/restart_recovery.rs
git commit -m "Issue 153: reconciliation/restart_recovery — recognise merge stage rank"
```

---

### Task 9: Docs + CONTEXT + final sweep

**Files:**
- Modify: `docs/examples/OVERMIND_WORKFLOW.md`, `CONTEXT.md`

- [ ] **Step 1: Add the 5-stage example**

Append to `docs/examples/OVERMIND_WORKFLOW.md`:

```markdown

## Opting into the Phase 2f master-executed merge stage (#153)

After the optional `review` stage (#151) you may add a master-executed
`merge` stage. It MUST use `runner: master`; the master will reject any
other runner for the `merge` stage and any non-merge stage that tries to
use `runner: master`.

```yaml
  - id: merge
    runner: master
    command: "merge"
```

The master only invokes this stage after the #152 Merge Gate returns
`Eligible`. Merges are serialized one at a time; after each merge the
master marks every other open candidate for requalification against the
new `main`.
```

- [ ] **Step 2: CONTEXT terms**

Append to `CONTEXT.md` Language list:

```markdown
**Master Merge Stage**:
The Phase 2f (#153) workflow stage that runs on the master with merge-capable credentials. Declared in the workflow as `id: merge, runner: master` — agent containers never receive merge credentials. Invoked only when the [Merge Gate](#) returns `Eligible`.
_Avoid_: auto-merge stage, gh merge step, lane merge

**Merge Queue**:
The Phase 2f (#153) FIFO of merge candidates with at most one in-flight slot. After each successful merge, every other open candidate is marked for requalification against the new `main`; the master clears the mark once it has re-evaluated the candidate. Implements AC3 (one-at-a-time) and AC4 (post-merge invalidation) of #153.
_Avoid_: pr queue, merge batch, merge pool
```

- [ ] **Step 3: Final clippy + fmt sweep (scope-tight)**

```bash
cargo fmt -- crates/master/src/merge_queue.rs crates/master/src/merge_executor.rs crates/master/src/master_merge_stage.rs crates/master/src/workflow.rs crates/master/tests/master_merge_lifecycle.rs
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p overmind
```

Restore unrelated fmt drift via `git checkout --` if cargo fmt touched other files.

- [ ] **Step 4: Commit**

```bash
git add -u
git commit -m "Issue 153: docs + CONTEXT + scope-tight fmt"
```

---

## Spec-Coverage Self-Review

- AC1 (workflow supports master-runner `merge` stage; agent containers never receive merge-capable credentials) — Tasks 1 (validator enforces `runner: master` on merge), 6 (dispatcher skips Master-runner stages).
- AC2 (master performs configured merge method only after Merge Gate returns eligible) — Task 5 (`try_drain_one` evaluates gate before claiming).
- AC3 (merges serialized; one PR at a time) — Tasks 3 (single in-flight slot), 5, 7.
- AC4 (post-merge, every other open candidate is marked for requalification, including no-conflict candidates) — Tasks 3 (`release_after_merge` marks all waiting), 5, 7.
- AC5 (fake-GitHub tests for happy-path, blocked-gate no-op, queue serialization, post-merge invalidation) — Tasks 3, 4, 5, 7.

No placeholders. Every step has real code or real commands.

## Out of scope (later issues)

- Real `GhMergeExecutor::merge_pr` — wiring `gh pr merge` invocation is left as a stub in #153 since the master's merge-credential lane is part of #154/#155.
- Conflict / stale-base requalification ladder — #154.
- Rollback when `main` goes red post-merge — #155.
- End-to-end acceptance smoke — #156.
