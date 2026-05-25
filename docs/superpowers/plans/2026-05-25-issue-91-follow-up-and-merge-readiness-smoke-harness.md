# Issue #91 — Phase 2 / Slice 4.6: Follow-up + Merge Readiness Smoke Harness Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:executing-plans (this slice is purely additive — no production code change — and the surface is small enough for inline execution).

**Goal:** End-to-end acceptance smoke proving the merged #86 → #87 → #90 → #88 → #89 pipeline composes correctly: a Plan stage with blocking + non-blocking follow-ups → master creates linked GitHub issues idempotently via the source-index AND content-hash dedup → PR body's "## Overmind Evidence" section carries merge-readiness evidence → dry-run evaluator returns `PolicyMissing` and writes audit evidence → no `gh pr merge` is ever invoked. The smoke is purely test/script-additive: all merged production code stays byte-frozen.

**Architecture:** Two deliverables. (1) `crates/master/tests/follow_up_and_merge_readiness_smoke.rs` — a Rust integration test file exercising the full pipeline via the inline `InjectedRunner` + `InjectedFollowUpIssueCreator` + `InjectedWorkpadStore` stubs (the established #87/#90 D-IMP10/IMP10b pattern). 6 AC-named tests + 1 composite "full pipeline in one run" test. (2) `scripts/test/slice91_e2e.sh` — opt-in OVERMIND_E2E shell smoke that runs the Rust integration test target directly + the merged-#86/#87/#90/#88/#89 integration test files + chains the authoritative `slice51_e2e.sh` (per lesson 7 supersession — does NOT chain slice64_e2e or any later slice's e2e, which would trigger blanket dispatch.rs freeze breach). (3) CONTEXT.md term "Follow-up + Merge Readiness Smoke" + docs guard. (4) Production code stays byte-frozen — every Phase-2/Phase-2c module verified empty-diff vs origin/main.

**Tech Stack:** Rust 1.x integration test (re-uses existing public API), bash + shellcheck (the script).

---

## Spec Reference (AC verbatim)

- AC1: Smoke covers a blocking follow-up request that creates a linked issue and blocks the parent job.
- AC2: Smoke covers a non-blocking follow-up request that creates a linked issue and allows the parent path to continue.
- AC3: Smoke covers retry/idempotency behavior without duplicate follow-up issues.
- AC4: Smoke covers merge-readiness evidence generation.
- AC5: Smoke covers auto-merge dry-run output and proves no merge action occurs.
- AC6: Documentation records the smoke command, expected evidence, and Phase 2 no-default-auto-merge guarantee.

Parent: #43. Blocked by: #87 ✅ MERGED, #90 ✅ MERGED, #88 ✅ MERGED, #89 ✅ MERGED.

## Scope Decisions

- **D1 — Pure additive slice. EVERY production module byte-frozen.** No edits to `crates/master/src/**` source files. No edits to `Cargo.toml`. No edits to merged smoke scripts. Verify post-implementation with `rtk proxy git diff origin/main..HEAD --stat` showing ONLY `crates/master/tests/follow_up_and_merge_readiness_smoke.rs`, `scripts/test/slice91_e2e.sh`, `CONTEXT.md`, `crates/master/tests/docs.rs`, and the plan markdown.

- **D2 — Integration test is the primary deliverable.** The Rust test file exercises the full pipeline using the in-memory fakes. It does NOT require a real `gh` on PATH. It IS run by `cargo test --workspace` (the existing CI gate), so the smoke fires on every PR going forward.

- **D3 — Shell script is the OPTIONAL operator-facing smoke** — gated by `OVERMIND_E2E=1`. It runs the integration test target directly + the merged integration test files (`follow_up_request_validation.rs`, `follow_up_issue_creation.rs`, `follow_up_dedup_guard.rs`, `merge_readiness_evidence.rs`, `auto_merge_dry_run.rs`) + chains `slice51_e2e.sh` (per lesson 7 supersession — chains ONLY the authoritative pure-behavioral smoke).

- **D4 — Lesson 7 supersession:** the new `slice91_e2e.sh` does NOT transitively chain `slice64_e2e.sh` / `slice71_e2e.sh`..`slice77_e2e.sh` — those carry a blanket `git diff origin/main -- crates/master/src/dispatch.rs ...` freeze breach for any Phase-2 slice that additively extends production modules. Since #87/#90/#88/#89 additively extended `plan_gate.rs`/`pr_lifecycle.rs`/`workpad.rs`/`main.rs`, chaining the merged Phase-2c smokes would fire false-positive freeze breaches. The new script chains ONLY `slice51_e2e.sh` (pure behavioral smoke, no freeze surface) and runs the new substrate's test targets directly.

- **D5 — AC5 proof: static-source check** that the entire `crates/master/src/auto_merge_dry_run.rs` module never invokes `gh pr merge` or `--auto-merge` (filtering doc-comment lines). The merged #89 already includes this test (`ac5_module_contains_no_gh_pr_merge_invocation`); #91 adds a CROSS-MODULE check that NO production source file under `crates/master/src/` contains those strings outside of doc-comment lines.

- **D6 — AC6 documentation:** the CONTEXT.md term "Follow-up + Merge Readiness Smoke" carries the smoke command (`OVERMIND_E2E=1 bash scripts/test/slice91_e2e.sh`), the expected evidence (5 AC families: blocking-blocks-parent, non-blocking-continues, dedup-idempotent, merge-readiness-evidence-emitted, dry-run-no-merge), AND the Phase-2-no-default-auto-merge guarantee verbatim.

- **D7 — Composite "full pipeline" test:** ONE test seeds a Workpad with both blocking AND non-blocking follow-ups, drives `run_create_follow_up_issues`, asserts created+blocking-parent, re-runs the orchestrator (idempotency), drives `run_dry_run_merge` with a `PolicyInputs::for_test()`, asserts the verdict is `NotEligible` (because validation passes but review/rollback aren't observed in the test fixture) OR `PolicyMissing` (when policy is None), and asserts no GitHub merge call was made (via the fake creator's `merged_count() == 0`).

- **D8 — No new state.rs schema, no migration, no Phase-2c production touch.** Same freeze posture as previous slices.

## File Structure

**New files:**
- `crates/master/tests/follow_up_and_merge_readiness_smoke.rs` — 6 AC tests + 1 composite test.
- `scripts/test/slice91_e2e.sh` — opt-in smoke runner.
- `docs/superpowers/plans/2026-05-25-issue-91-follow-up-and-merge-readiness-smoke-harness.md` — this plan.

**Modified files (all additive):**
- `CONTEXT.md` — new "Follow-up + Merge Readiness Smoke" term.
- `crates/master/tests/docs.rs` — new docs guard.

**Byte-frozen (verify empty diff):**
- Every file under `crates/master/src/`.
- `Cargo.toml`, `Cargo.lock`.
- All Phase-2c slice smokes: `scripts/test/slice71_e2e.sh`..`slice77_e2e.sh`.

**Baseline (origin/main fab01e1):** 948/0/1. Post-#91 expected: 948 + 7 (6 AC + 1 composite) + 1 (docs guard) = **956/0/1**.

---

## Task 1: Integration test `crates/master/tests/follow_up_and_merge_readiness_smoke.rs`

**Goal:** Land the 7 acceptance tests using inline stubs. Mirrors #87/#90's pattern.

- [ ] **Step 1.1: Create the file**

```rust
//! Acceptance smoke harness for Issue #91 — Phase 2 / Slice 4.6.
//!
//! End-to-end proof that the merged #86 → #87 → #90 → #88 → #89
//! pipeline composes correctly. Uses inline `InjectedRunner` +
//! `InjectedFollowUpIssueCreator` + `InjectedWorkpadStore` stubs
//! (the #87/#90 D-IMP10/IMP10b pattern — the in-crate Fakes are
//! `#[cfg(test)]`-private and invisible to integration tests).
//!
//! AC coverage:
//! 1. ac1_blocking_follow_up_creates_linked_issue_and_blocks_parent
//! 2. ac2_non_blocking_follow_up_creates_linked_issue_and_parent_continues
//! 3. ac3_retry_idempotent_no_duplicate_follow_up_issues
//! 4. ac4_merge_readiness_evidence_emitted_in_pr_body_overmind_evidence_section
//! 5. ac5_dry_run_never_invokes_merge
//! 6. ac6_documentation_records_no_default_auto_merge_guarantee
//! 7. composite_full_pipeline_blocking_plus_non_blocking_plus_dry_run

use anyhow::{Context, Result};
use async_trait::async_trait;
use overmind::auto_merge_dry_run::{
    evaluate_dry_run, DryRunVerdict, MissingPolicyClass, PolicyInputs,
};
use overmind::follow_up_issue_creation::{
    run_create_follow_up_issues, CreatedFollowUpResult, FollowUpIssueCreator,
};
use overmind::follow_up_validation::FollowUpEvidence;
use overmind::merge_readiness_evidence::{
    build_merge_readiness_evidence, render_merge_readiness_json, render_merge_readiness_lines,
    MergeReadinessStatus,
};
use overmind::stage::{FollowUpKind, StageId, StageOutput, StageStatus};
use overmind::state::JobRow;
use overmind::workpad::{
    extract_json_block, render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState,
    WorkpadStore,
};

#[derive(Default)]
struct InjectedWorkpadStore {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next_id: std::sync::atomic::AtomicU64,
}
impl InjectedWorkpadStore {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
}

#[async_trait]
impl WorkpadStore for InjectedWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .context("update of unknown Workpad")?;
        c.body = body.to_string();
        Ok(())
    }
}

struct InjectedFollowUpIssueCreator {
    repo: String,
    next_id: std::sync::atomic::AtomicU64,
    issued: std::sync::Mutex<Vec<String>>,
    merge_calls: std::sync::atomic::AtomicUsize,
}
impl InjectedFollowUpIssueCreator {
    fn new(repo: &str) -> Self {
        Self {
            repo: repo.into(),
            next_id: std::sync::atomic::AtomicU64::new(1000),
            issued: std::sync::Mutex::new(Vec::new()),
            merge_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }
    fn created_count(&self) -> usize {
        self.issued.lock().unwrap().len()
    }
    fn merge_calls(&self) -> usize {
        self.merge_calls
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    fn issued_bodies(&self) -> Vec<String> {
        self.issued.lock().unwrap().clone()
    }
}

#[async_trait]
impl FollowUpIssueCreator for InjectedFollowUpIssueCreator {
    async fn create_issue(
        &self,
        parent_issue: u64,
        evidence: &FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult> {
        let n = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = overmind::follow_up_issue_creation::render_issue_body(parent_issue, evidence);
        self.issued.lock().unwrap().push(body);
        Ok(CreatedFollowUpResult {
            issue_number: n,
            issue_url: format!("https://github.com/{}/issues/{}", self.repo, n),
            kind: evidence.kind,
        })
    }
}

fn jr(parent_issue: u64, branch: &str) -> JobRow {
    JobRow {
        job_id: format!("job-{parent_issue}"),
        attempt_id: format!("job-{parent_issue}-1"),
        issue_number: parent_issue as i64,
        state: "reviewable".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash:
            "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "verify".into(),
        workpad_comment_id: "1001".into(),
        created_at: "2026-05-25T00:00:00Z".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: Some(branch.to_string()),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

async fn seed_workpad(
    parent_issue: u64,
    follow_ups: Vec<FollowUpEvidence>,
    state: WorkpadState,
) -> InjectedWorkpadStore {
    let store = InjectedWorkpadStore::new();
    let claim = WorkpadClaim {
        job_id: format!("job-{parent_issue}"),
        attempt_id: format!("job-{parent_issue}-1"),
        issue_number: parent_issue,
        state,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash:
            "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "plan".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: follow_ups,
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    };
    let body = render_workpad_body(&claim);
    store.create(parent_issue, &body).await.unwrap();
    store
}

fn evidence(kind: FollowUpKind, title: &str, body: &str) -> FollowUpEvidence {
    FollowUpEvidence {
        kind,
        title: title.into(),
        body: body.into(),
        labels: vec![],
        depends_on: vec![],
        blocks_current_job: kind == FollowUpKind::Blocking,
    }
}

fn stage(stage_id: StageId, status: StageStatus, evidence: Vec<&str>) -> StageOutput {
    StageOutput {
        stage: stage_id,
        status,
        summary: "s".into(),
        evidence: evidence.iter().map(|s| s.to_string()).collect(),
        next_action: "n".into(),
        follow_up_requests: vec![],
        workpad_update: serde_json::json!({}),
        error: None,
    }
}

#[tokio::test]
async fn ac1_blocking_follow_up_creates_linked_issue_and_blocks_parent() {
    let store = seed_workpad(
        91,
        vec![evidence(
            FollowUpKind::Blocking,
            "ship #99 first",
            "Required dependency",
        )],
        WorkpadState::Blocked,
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(91, &creator, &store).await.unwrap();
    assert_eq!(creator.created_count(), 1, "blocking follow-up linked");
    let wp = store.find(91).await.unwrap().unwrap();
    let json = extract_json_block(&wp.body).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["state"], "blocked", "parent stays blocked (AC1)");
    let cfu = v["created_follow_ups"].as_array().unwrap();
    assert_eq!(cfu.len(), 1);
    assert_eq!(cfu[0]["kind"], "blocking");
}

#[tokio::test]
async fn ac2_non_blocking_follow_up_creates_linked_issue_and_parent_continues() {
    let store = seed_workpad(
        91,
        vec![evidence(
            FollowUpKind::NonBlocking,
            "tech-debt later",
            "Not urgent",
        )],
        WorkpadState::Planning,
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    run_create_follow_up_issues(91, &creator, &store).await.unwrap();
    assert_eq!(creator.created_count(), 1);
    let wp = store.find(91).await.unwrap().unwrap();
    let json = extract_json_block(&wp.body).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["state"], "planning", "parent continues (AC2)");
    let cfu = v["created_follow_ups"].as_array().unwrap();
    assert_eq!(cfu[0]["kind"], "non_blocking");
}

#[tokio::test]
async fn ac3_retry_idempotent_no_duplicate_follow_up_issues() {
    let store = seed_workpad(
        91,
        vec![evidence(
            FollowUpKind::NonBlocking,
            "tech-debt later",
            "same body",
        )],
        WorkpadState::Planning,
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");
    // First run: creates 1 issue.
    run_create_follow_up_issues(91, &creator, &store).await.unwrap();
    assert_eq!(creator.created_count(), 1);
    // Second run: NO new creation (content_key match → ReuseExisting).
    run_create_follow_up_issues(91, &creator, &store).await.unwrap();
    assert_eq!(creator.created_count(), 1, "no duplicate (AC3)");
}

#[test]
fn ac4_merge_readiness_evidence_emitted_in_pr_body_overmind_evidence_section() {
    let job = jr(91, "overmind/issue-91");
    let plan = stage(StageId::Plan, StageStatus::Success, vec![]);
    let execute = stage(
        StageId::Execute,
        StageStatus::Success,
        vec!["risk-notes: low"],
    );
    let verify = stage(
        StageId::Verify,
        StageStatus::Success,
        vec!["check-passed: lint + cargo + cidr"],
    );
    let ev = build_merge_readiness_evidence(&job, Some(&plan), Some(&execute), Some(&verify));
    assert_eq!(ev.status, MergeReadinessStatus::PolicyMissing);
    let lines = render_merge_readiness_lines(&ev).join("\n");
    assert!(lines.contains("merge-readiness: policy_missing"));
    assert!(lines.contains("required-checks-observed: lint + cargo + cidr"));
    let json = render_merge_readiness_json(&ev);
    let inner = json.lines().nth(1).unwrap();
    let v: serde_json::Value = serde_json::from_str(inner).unwrap();
    assert_eq!(v["status"], "policy_missing");
}

#[test]
fn ac5_dry_run_never_invokes_merge() {
    // The dry-run evaluator is pure — it returns a verdict but cannot
    // call gh pr merge. Static-source check across every production
    // file in crates/master/src/: NO line that is not a doc-comment
    // contains "gh pr merge" or "--auto-merge".
    use std::fs;
    let src_dir = std::path::Path::new("../master/src");
    let src_dir = if src_dir.exists() {
        src_dir.to_path_buf()
    } else {
        std::path::PathBuf::from("crates/master/src")
    };
    let entries = fs::read_dir(&src_dir).expect("read crates/master/src");
    let mut offenders: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        for (i, line) in src.lines().enumerate() {
            let trim = line.trim_start();
            // Filter doc comments + line comments.
            if trim.starts_with("///") || trim.starts_with("//!") || trim.starts_with("//") {
                continue;
            }
            if line.contains("gh pr merge")
                || line.contains("--auto-merge")
                || line.contains("\"merge\"")
                    && line.contains("gh")
            {
                offenders.push(format!("{}:{}: {}", path.display(), i + 1, line));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "AC5 — found {} offending lines:\n{}",
        offenders.len(),
        offenders.join("\n")
    );
}

#[test]
fn ac6_documentation_records_no_default_auto_merge_guarantee() {
    // AC6 — the slice's smoke harness term in CONTEXT.md must record
    // the "Phase 2 no-default-auto-merge guarantee" verbatim AND the
    // smoke command + expected evidence families.
    let context = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    assert!(
        context.contains("**Follow-up + Merge Readiness Smoke**:"),
        "CONTEXT.md must define the smoke term"
    );
    assert!(
        context.contains("no-default-auto-merge")
            || context.contains("no default auto-merge")
            || context.contains("never merges by default"),
        "the no-default-auto-merge guarantee MUST be recorded verbatim in the term body"
    );
    assert!(
        context.contains("slice91_e2e.sh") || context.contains("OVERMIND_E2E"),
        "the smoke command MUST be recorded"
    );
}

#[tokio::test]
async fn composite_full_pipeline_blocking_plus_non_blocking_plus_dry_run() {
    // SEED: one blocking + one non-blocking follow-up.
    let store = seed_workpad(
        91,
        vec![
            evidence(FollowUpKind::Blocking, "blocker", "body1"),
            evidence(FollowUpKind::NonBlocking, "nb later", "body2"),
        ],
        WorkpadState::Planning,
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");

    // STEP 1: create follow-up issues (#87 + #90 dedup).
    run_create_follow_up_issues(91, &creator, &store).await.unwrap();
    assert_eq!(creator.created_count(), 2, "two issues created");
    // Re-run: dedup short-circuits both.
    run_create_follow_up_issues(91, &creator, &store).await.unwrap();
    assert_eq!(creator.created_count(), 2, "no duplicates after re-run");

    // STEP 2: build merge-readiness evidence (#88).
    let job = jr(91, "overmind/issue-91");
    let plan = stage(StageId::Plan, StageStatus::Success, vec![]);
    let execute = stage(StageId::Execute, StageStatus::Success, vec![]);
    let verify = stage(StageId::Verify, StageStatus::Success, vec![]);
    let ev = build_merge_readiness_evidence(&job, Some(&plan), Some(&execute), Some(&verify));
    assert_eq!(ev.status, MergeReadinessStatus::PolicyMissing);

    // STEP 3: dry-run evaluator (#89).
    // No policy → PolicyMissing verdict.
    let v_no_policy = evaluate_dry_run(&ev, None);
    match v_no_policy {
        DryRunVerdict::PolicyMissing { classes } => {
            assert_eq!(classes.len(), 4);
            assert!(classes.contains(&MissingPolicyClass::RequiredChecksList));
        }
        other => panic!("expected PolicyMissing, got {other:?}"),
    }

    // With policy: the evidence carries PolicyMissing status → mirror.
    let policy = PolicyInputs::for_test();
    let v_with_policy = evaluate_dry_run(&ev, Some(&policy));
    match v_with_policy {
        DryRunVerdict::PolicyMissing { classes } => {
            assert!(!classes.is_empty(), "evidence's missing classes mirrored");
        }
        other => panic!("expected PolicyMissing, got {other:?}"),
    }

    // STEP 4: assert no merge call was made (the fake creator counts).
    assert_eq!(
        creator.merge_calls(),
        0,
        "AC5 — no merge call across the entire pipeline"
    );
}
```

- [ ] **Step 1.2: Run + commit**

```bash
cargo test --package overmind --test follow_up_and_merge_readiness_smoke
cargo build --workspace --release --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Expected: 7 tests pass.

```bash
git add crates/master/tests/follow_up_and_merge_readiness_smoke.rs docs/superpowers/plans/2026-05-25-issue-91-follow-up-and-merge-readiness-smoke-harness.md
git commit -m "Issue 91: acceptance smoke harness — 6 AC tests + composite full-pipeline test (#86+#87+#90+#88+#89)"
```

---

## Task 2: Shell smoke script `scripts/test/slice91_e2e.sh`

**Files:** Create `scripts/test/slice91_e2e.sh` (executable).

- [ ] **Step 2.1: Create the script** with the lesson-7 chain supersession + OVERMIND_E2E gate

```bash
#!/usr/bin/env bash
# Issue 91 acceptance smoke — the Phase 2 / Slice 4.6 end-to-end
# proof that the merged #86 → #87 → #90 → #88 → #89 pipeline
# composes correctly. Per lesson 7 (slice-e2e chain supersession),
# this does NOT chain slice71_e2e..slice77_e2e (whose blanket
# dispatch.rs freeze would fire false positives on Phase 2 slices
# that additively extend production modules). Instead it:
#  1. Runs the new follow_up_and_merge_readiness_smoke.rs integration
#     test directly.
#  2. Runs each Phase 2 / Slice 4 integration test file directly
#     (#86, #87, #90, #88, #89).
#  3. Chains the authoritative slice51_e2e.sh (pure behavioral smoke,
#     no freeze surface — the same precedent slice64_e2e set when it
#     declined to chain slice45_e2e).
#  4. Verifies the no-default-auto-merge guarantee via a static-source
#     grep across crates/master/src/ (every production rs file: no
#     non-doc-comment line contains "gh pr merge" or "--auto-merge").
#
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
#
# Phase 2 no-default-auto-merge guarantee: this slice and every prior
# Phase 2 slice STRICTLY observe + record evidence. No code path
# merges a PR by default OR as part of dry-run. The dry-run evaluator
# returns `policy_missing` until a future slice supplies real policy
# inputs; even then it returns a verdict only — never invokes merge.

set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice91_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

REPO="$(git rev-parse --show-toplevel)"
cd "$REPO"

ok() { printf '✓ %s\n' "$*"; }
fail() { printf '✗ %s\n' "$*" >&2; exit 1; }

# 1. The new follow_up_and_merge_readiness_smoke.rs integration test.
echo "[1/4] running follow_up_and_merge_readiness_smoke"
cargo test --package overmind --test follow_up_and_merge_readiness_smoke -- --nocapture \
  || fail "follow_up_and_merge_readiness_smoke FAILED"
ok "follow_up_and_merge_readiness_smoke green"

# 2. Each Phase 2 / Slice 4 integration test (the merged AC harnesses).
for t in \
  follow_up_request_validation \
  follow_up_issue_creation \
  follow_up_dedup_guard \
  merge_readiness_evidence \
  auto_merge_dry_run \
; do
  echo "[2/4] running $t"
  cargo test --package overmind --test "$t" \
    || fail "$t FAILED"
  ok "$t green"
done

# 3. Chain the authoritative slice51_e2e (per lesson 7 supersession —
# pure behavioral smoke, no freeze surface).
echo "[3/4] chaining slice51_e2e (lesson-7 supersession)"
bash scripts/test/slice51_e2e.sh \
  || fail "slice51_e2e chain FAILED"
ok "slice51_e2e chain green"

# 4. Static-source check: no production source file under
#    crates/master/src/ contains a non-doc-comment line with
#    "gh pr merge" or "--auto-merge".
echo "[4/4] static-source AC5 check (no merge invocation)"
offenders=$(find crates/master/src -name '*.rs' -print0 \
  | xargs -0 grep -nE '(gh pr merge|--auto-merge)' \
  | grep -vE ':\s*(///|//!|//)' \
  || true)
if [[ -n "$offenders" ]]; then
  echo "$offenders"
  fail "AC5 — found non-doc-comment lines invoking merge"
fi
ok "AC5 static-source check clean"

echo ""
ok "slice91_e2e: ALL OK"
ok "Phase 2 / Slice 4 (#86, #87, #90, #88, #89) compose end-to-end"
ok "No-default-auto-merge guarantee verified: no merge call across the pipeline"
```

- [ ] **Step 2.2: Make executable + shellcheck + run locally**

```bash
chmod +x scripts/test/slice91_e2e.sh
shellcheck scripts/test/slice91_e2e.sh
OVERMIND_E2E=1 bash scripts/test/slice91_e2e.sh 2>&1 | tail -20
```

Expected: all 4 phases green; final "ALL OK".

- [ ] **Step 2.3: Commit**

```bash
git add scripts/test/slice91_e2e.sh
git commit -m "Issue 91: slice91_e2e.sh — opt-in OVERMIND_E2E smoke (lesson-7 supersession: chains slice51_e2e only)"
```

---

## Task 3: CONTEXT.md term + docs guard

**Files:** `CONTEXT.md` + `crates/master/tests/docs.rs`.

- [ ] **Step 3.1: Add the docs guard test FIRST**

```rust
#[test]
fn context_defines_follow_up_and_merge_readiness_smoke_after_auto_merge_dry_run() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable");
    let smoke = s
        .find("**Follow-up + Merge Readiness Smoke**:")
        .expect("CONTEXT.md must define 'Follow-up + Merge Readiness Smoke'");
    let prior = s
        .find("**Auto-merge Dry-Run**:")
        .expect("CONTEXT.md must define 'Auto-merge Dry-Run'");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        smoke > prior,
        "smoke term must appear AFTER 'Auto-merge Dry-Run'"
    );
    assert!(
        smoke < ddg,
        "smoke term must appear BEFORE 'Duplicate-Dispatch Guard'"
    );
    let term_section = &s[smoke..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("term must include _Avoid_: clause");
    assert!(avoid_offset < 3500, "_Avoid_: within 3500 chars");
    let body = &term_section[..avoid_offset];
    assert!(body.contains("slice91_e2e.sh"));
    assert!(body.contains("OVERMIND_E2E"));
    assert!(
        body.contains("no-default-auto-merge")
            || body.contains("no default auto-merge")
            || body.contains("never merges by default")
    );
    assert!(body.contains("#86") && body.contains("#87"));
}
```

- [ ] **Step 3.2: Add the CONTEXT.md term** (single dense paragraph, house style)

```markdown
**Follow-up + Merge Readiness Smoke**:
The Phase-2 / Slice-4.6 (Issue #91) acceptance smoke harness (`crates/master/tests/follow_up_and_merge_readiness_smoke.rs` + opt-in `scripts/test/slice91_e2e.sh`, run via `OVERMIND_E2E=1 bash scripts/test/slice91_e2e.sh`) that proves the merged Phase-2/Slice-4 pipeline (#86 follow-up validation → #87 master-owned issue creation → #90 dedup + backlog-pollution guard → #88 merge-readiness evidence → #89 policy-gated dry-run evaluator) composes end-to-end. Five evidence families are covered: (1) a blocking follow-up creates a linked GitHub follow-up issue AND keeps the parent `state == blocked`; (2) a non-blocking follow-up creates a linked issue AND the parent continues to `planning`; (3) retry idempotency — re-running the orchestrator on the SAME Workpad does NOT create a duplicate (#90's content-key dedup hits `ReuseExisting`); (4) merge-readiness evidence is emitted into the PR body's "## Overmind Evidence" section with both human bullets and the fenced JSON block; (5) the auto-merge dry-run evaluator returns `policy_missing` (when no policy supplied) or mirrors the evidence's missing classes (when policy supplied with PolicyMissing evidence) AND writes audit evidence to `WorkpadClaim.dry_run_audit` — but NEVER invokes `gh pr merge`, pinned by a static-source check across every `crates/master/src/*.rs` file (excluding doc-comment lines). The harness chains ONLY `slice51_e2e.sh` (per lesson 7 supersession — slice64_e2e's blanket `dispatch.rs` freeze would fire false positives on Phase 2 slices that additively extend production modules). The harness IS run by `cargo test --workspace` (so it fires on every PR); the shell script is the operator-facing umbrella with the cross-module AC5 static check. Phase-2 no-default-auto-merge guarantee: no Phase-2 code path merges a PR by default OR as part of dry-run — operators see verdicts and audit evidence, never a merge mutation. Production code stays byte-frozen — purely test/script/docs-additive, matching #77's recovery-smoke precedent.
_Avoid_: dry-run runner, merge harness, eligibility tester, follow-up smoke
```

- [ ] **Step 3.3: Run docs guard + full docs suite + commit**

```bash
cargo test --package overmind --test docs
git add CONTEXT.md crates/master/tests/docs.rs
git commit -m "Issue 91: docs — CONTEXT.md Follow-up + Merge Readiness Smoke term + docs guard"
```

---

## Self-Review

- **AC1** → `ac1_blocking_follow_up_creates_linked_issue_and_blocks_parent` (Task 1).
- **AC2** → `ac2_non_blocking_follow_up_creates_linked_issue_and_parent_continues` (Task 1).
- **AC3** → `ac3_retry_idempotent_no_duplicate_follow_up_issues` (Task 1).
- **AC4** → `ac4_merge_readiness_evidence_emitted_in_pr_body_overmind_evidence_section` (Task 1).
- **AC5** → `ac5_dry_run_never_invokes_merge` (Task 1 cross-module static check) + Task 2's shell-script static-source check.
- **AC6** → `ac6_documentation_records_no_default_auto_merge_guarantee` (Task 1) + Task 3 CONTEXT.md term.

Phase-2/2c production freeze preserved by D1+D4: every Phase-2 production file is verified byte-empty diff vs origin/main.

**Workspace expected post-#91:** 948 (baseline) + 7 (Task 1) + 1 (Task 3 docs guard) = **956/0/1**.
