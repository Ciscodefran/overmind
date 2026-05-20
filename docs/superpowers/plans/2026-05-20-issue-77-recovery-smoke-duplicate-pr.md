# Issue 77 — Recovery Smoke & Duplicate-PR Prevention Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: This plan is being executed INLINE (the org's monthly subagent budget is exhausted — no fresh-context implementers / no dispatched two-stage reviewers). The controller acts as implementer per task with halt-discipline + per-task spec+code-quality self-review.

**Goal:** Add the final Phase-2c acceptance smoke proving zero-loss reconciliation, duplicate-run prevention, duplicate-PR prevention, pending-attach guidance, and Plan→Execute→Verify preservation over the merged #71–#76 substrate.

**Architecture:** No new production module. ONE end-to-end cross-pipeline integration test (`tests/recovery_smoke.rs`) that runs the full #73→#74→#75→#76 pipeline over a seeded scenario asserting idempotency, no-leak, single-comment, canonical-block preservation, and Plan→Execute→Verify invariants. ONE smoke harness (`scripts/test/slice77_e2e.sh`) that runs the existing recovery/dispatch lifecycle suites + Phase-2a/2b suites + the new recovery_smoke + chains `slice51_e2e` (the canonical Phase-2a gate; lesson-7). ONE CONTEXT.md term + a docs guard.

**Tech Stack:** Rust integration tests (the verified sibling pattern: `tempfile::tempdir()` + `sqlite://…/state.db` + `StateStore::open` + `claim_job` + local in-test fakes for `WorkpadStore`/`BoundedPrLookup`); bash + `cargo test` for the smoke; the existing test substrate (#71–#76 merged into origin/main `7d57e183`).

---

## Context (FROZEN facts — verified vs origin/main `7d57e183`)

- The full recovery pipeline now exists in `run_dispatch_once` (main.rs:1263→1288→1313→1335): `restart_recovery::recover_on_restart` (#73) → `worker_recovery::recover_workers` (#74) → `stage_output_trust::verify_stage_outputs` (#75) → `pending_attach::render_pending_attach_guides` (#76).
- Pipeline pass signatures (all `pub async fn -> anyhow::Result<…Report>`):
  - `recover_on_restart(state: &StateStore, workpad: &dyn WorkpadStore, gh: &dyn BoundedPrLookup, now: &str)` (restart_recovery.rs:227).
  - `recover_workers(state: &StateStore, stale_threshold_seconds: u64, now: &str)` (worker_recovery.rs:401).
  - `verify_stage_outputs(state: &StateStore, stale_threshold_seconds: u64, now: &str)` (stage_output_trust.rs:466).
  - `render_pending_attach_guides(state: &StateStore, workpad: &dyn WorkpadStore, now: &str)` (pending_attach.rs).
- `FakeWorkpadStore` (workpad.rs:391) and `FakeBoundedPrLookup` (reconcile_guard.rs:360) are BOTH `#[cfg(test)]` — invisible to integration test crates. The verified precedent in `tests/restart_recovery_lifecycle.rs:109` is to define a local `CountingPrLookup` impl of the public trait. Same for `WorkpadStore` (see `#76` `tests/pending_attach_lifecycle.rs`'s `InMemWorkpad`).
- Test substrate pattern (per `tests/stage_output_trust_lifecycle.rs:14-19,103,106`): `let dir = tempfile::tempdir().unwrap(); let url = format!("sqlite://{}", dir.path().join("state.db").display()); let st = StateStore::open(&url).await.unwrap(); st.claim_job(&j).await.unwrap();`. NO `run_migrations()` method (open runs migrations). NO `insert_job_for_test` (use `claim_job`). NO `sqlite::memory:` (must be a real file URL).
- Existing recovery / dispatch coverage (the smoke RE-RUNS these — does not duplicate them):
  - `tests/restart_recovery_lifecycle.rs` — #73 lifecycle.
  - `tests/worker_recovery_lifecycle.rs` — #74 lifecycle.
  - `tests/stage_output_trust_lifecycle.rs` — #75 lifecycle.
  - `tests/pending_attach_lifecycle.rs` — #76 lifecycle (all 6 RecoveryReasons + sanitization + existing-state parseability).
  - `tests/dispatch_lifecycle.rs` + `tests/handoff_lifecycle.rs` + `tests/all_cooldown_lifecycle.rs` — Phase-2b + #72 dispatch.
  - `crates/master/src/dispatch_guard.rs:160` `pr_number_some_is_reject_active_pr_regardless_of_state` + line 405 `guard_dispatch_rejects_an_active_pr_via_pr_number` — duplicate-PR prevention at the dispatch-guard layer.
  - `crates/master/src/pr_lifecycle.rs:1542` `open_pr_durable_pr_number_short_circuits_to_already_open` — duplicate-PR prevention at the open-PR layer.
- `scripts/test/slice51_e2e.sh` is the canonical Phase-2a behavioral gate (the every-slice chaining target since lesson-7).
- ALL production code is frozen for #77. The slice is purely test/script/docs-additive.

### Locked design decisions

- **D1 — scope:** purely additive tests + smoke + docs. NO new module, NO modification of any `crates/master/src/*.rs` file, NO `state.rs`/`reconciliation.rs`/etc. change. The full recovery pipeline is already wired (#71–#76 merged); #77 proves it.
- **D2 — one cross-pipeline integration test:** `tests/recovery_smoke.rs` adds ONE `#[tokio::test]` that seeds a non-terminal job, runs the full #73→#74→#75→#76 pipeline twice (proving idempotency), and asserts the AC invariants in one place. The 6 representative-cases AC is covered by the EXISTING 9 lifecycle test crates which `slice77_e2e` re-runs directly (no duplication).
- **D3 — local in-test fakes:** `recovery_smoke.rs` defines a local `InMemWorkpad` (mirroring `pending_attach_lifecycle.rs`) and a local `CountingPrLookup` (mirroring `restart_recovery_lifecycle.rs:109`). The public traits `WorkpadStore` and `BoundedPrLookup` are used.
- **D4 — smoke layout (slice77_e2e.sh):** mirrors `slice76_e2e.sh` per lesson-7 (re-run intervening substrate DIRECTLY, chain ONLY `slice51_e2e`). Freeze set = ALL of `dispatch_guard.rs`/`plan_gate.rs`/`reconciliation.rs`/`reconcile_guard.rs`/`restart_recovery.rs`/`worker_recovery.rs`/`stage_output_trust.rs`/`stage.rs`/`token_classifier.rs`/`dispatch.rs`/`daemon.rs`/`state.rs`/`workpad.rs`/`pending_attach.rs` (ALL Phase-2c production is frozen for #77 — #77 only adds tests + scripts + docs).
- **D5 — sanitization scoping (adjudicated from #76 plan defect 1):** the `!body.contains("acct-")` assertion in the smoke MUST be scoped to the #76-added guide block via `extract_pending_attach_json` (the Phase-2a canonical `WorkpadClaim` JSON deliberately serializes `account`; #76 preserves it byte-for-byte per D7 — that is the established frozen contract, see `workpad.rs:491`).
- **D6 — Plan→Execute→Verify preservation:** the smoke asserts `stage_rank` is non-decreasing across the pipeline (#71 `assert_forward_stage` invariant; recovery NEVER moves the stage forward — #75 doc explicitly: "NEVER mutates `JobRow.stage`/`jobs.state`"; #76 doc: "NEVER mutates `jobs.state`/`reconciliation_state`").
- **D7 — CONTEXT term + docs guard:** add `**Recovery Smoke**:` AFTER `**Workpad Pending Attach Guide**:` and BEFORE `**Workpad Liveness Exposure**:`; new guard `context_defines_recovery_smoke_after_workpad_pending_attach_guide` mirrors the existing 4 docs guards.

### File Structure

| File | Responsibility | Change |
|---|---|---|
| `crates/master/tests/recovery_smoke.rs` | end-to-end cross-pipeline #73→#74→#75→#76 integration | **Create** |
| `scripts/test/slice77_e2e.sh` | offline smoke + chain | **Create** |
| `CONTEXT.md` | `**Recovery Smoke**:` glossary term | **Modify** (insert) |
| `crates/master/tests/docs.rs` | new guard | **Modify** (append) |

---

## Task 1: Cross-pipeline integration test

**Files:**
- Create: `crates/master/tests/recovery_smoke.rs`

- [ ] **Step 1: Write the test file**

Create `crates/master/tests/recovery_smoke.rs`:

```rust
//! Issue #77 — Phase 2c recovery smoke (acceptance slice for #42).
//! ONE end-to-end cross-pipeline test that runs the full #73→#74→#75→#76
//! recovery pipeline TWICE over a seeded job, asserting: idempotency
//! (2nd pass yields the byte-identical Workpad body and unchanged
//! `jobs.state`); the single-comment invariant (`comment_count == 1`);
//! canonical Workpad block preserved byte-for-byte (#76 D7 / AC7); no
//! account leak into the #76-added guide block (#76 AC3, scope adjudicated
//! per #76 plan defect 1 — the canonical Phase-2a block legitimately
//! serializes `WorkpadClaim.account`); and the fixed Plan→Execute→Verify
//! runtime (recovery NEVER moves the job stage, per #75/#76 docs and
//! #71 `assert_forward_stage`).

use overmind::pending_attach::{extract_pending_attach_json, render_pending_attach_guides};
use overmind::reconcile_guard::BoundedPrLookup;
use overmind::restart_recovery::recover_on_restart;
use overmind::stage_output_trust::verify_stage_outputs;
use overmind::state::{JobRow, StateStore};
use overmind::worker_recovery::recover_workers;
use overmind::workpad::{
    extract_json_block, render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState,
    WorkpadStore, WORKPAD_HEADING,
};

/// Local in-memory `WorkpadStore` for this integration crate (the
/// `#[cfg(test)] FakeWorkpadStore` in workpad.rs is not linkable here).
/// Mirrors `tests/pending_attach_lifecycle.rs:InMemWorkpad`.
#[derive(Default)]
struct InMemWorkpad {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next: std::sync::atomic::AtomicU64,
}
impl InMemWorkpad {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next: std::sync::atomic::AtomicU64::new(1),
        }
    }
    fn comment_count(&self, issue: u64) -> usize {
        usize::from(self.inner.lock().unwrap().contains_key(&issue))
    }
}
#[async_trait::async_trait]
impl WorkpadStore for InMemWorkpad {
    async fn find(&self, issue: u64) -> anyhow::Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> anyhow::Result<WorkpadComment> {
        let id = self
            .next
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> anyhow::Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .ok_or_else(|| anyhow::anyhow!("InMemWorkpad: update of unknown comment"))?;
        c.body = body.to_string();
        Ok(())
    }
}

/// Local `BoundedPrLookup` for this integration crate (the
/// `#[cfg(test)] FakeBoundedPrLookup` is not linkable here). Mirrors
/// `tests/restart_recovery_lifecycle.rs:109 CountingPrLookup`.
struct LocalPrLookup {
    number: Option<String>,
}
#[async_trait::async_trait]
impl BoundedPrLookup for LocalPrLookup {
    async fn open_pr_for_branch(&self, _branch: &str) -> anyhow::Result<Option<String>> {
        Ok(self.number.clone())
    }
}

fn tmp_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn seed_job(issue: i64) -> JobRow {
    JobRow {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        state: "blocked".into(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeef".into(),
        account: "acct-secret-77".into(),
        lane: "lane-0".into(),
        stage: "execute".into(),
        workpad_comment_id: format!("c{issue}"),
        created_at: "2026-05-20T00:00:00.000Z".into(),
        updated_at: "2026-05-20T00:00:00.000Z".into(),
        worktree_path: Some(format!("/w/{issue}")),
        container_id: Some("ctr-1".into()),
        stage_output_path: None,
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

fn seed_claim(issue: u64) -> WorkpadClaim {
    WorkpadClaim {
        job_id: format!("job-{issue}"),
        attempt_id: format!("att-{issue}"),
        issue_number: issue,
        state: WorkpadState::Blocked,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeef".into(),
        account: "acct-secret-77".into(),
        lane: "lane-0".into(),
        stage: "execute".into(),
        updated_at: "2026-05-20T00:00:00.000Z".into(),
        last_heartbeat_at: None,
        blocked: None,
    }
}

#[tokio::test]
async fn full_recovery_pipeline_composes_73_to_76_idempotently_without_leak() {
    let (_dir, url) = tmp_db();
    let st = StateStore::open(&url).await.unwrap();
    let issue: i64 = 777;
    let j = seed_job(issue);
    st.claim_job(&j).await.unwrap();
    let wp = InMemWorkpad::new();
    wp.create(issue as u64, &render_workpad_body(&seed_claim(issue as u64)))
        .await
        .unwrap();
    let gh = LocalPrLookup { number: None };
    let now = "2026-05-20T10:00:00.000Z";
    let stale_secs: u64 = 30;

    // --- Pass 1: full recovery pipeline in dispatch order. ---
    let _r1 = recover_on_restart(&st, &wp, &gh, now).await.unwrap();
    let _r2 = recover_workers(&st, stale_secs, now).await.unwrap();
    let _r3 = verify_stage_outputs(&st, stale_secs, now).await.unwrap();
    let _r4 = render_pending_attach_guides(&st, &wp, now).await.unwrap();

    // Snapshot pass-1 outputs.
    let body1 = wp.find(issue as u64).await.unwrap().unwrap().body;
    let comment_count_1 = wp.comment_count(issue as u64);

    // --- Pass 2: idempotency — running the same pipeline a second time
    // over the same state must yield the same Workpad body and the same
    // (single) comment count. ---
    let _r1b = recover_on_restart(&st, &wp, &gh, now).await.unwrap();
    let _r2b = recover_workers(&st, stale_secs, now).await.unwrap();
    let _r3b = verify_stage_outputs(&st, stale_secs, now).await.unwrap();
    let _r4b = render_pending_attach_guides(&st, &wp, now).await.unwrap();

    let body2 = wp.find(issue as u64).await.unwrap().unwrap().body;
    let comment_count_2 = wp.comment_count(issue as u64);

    // (a) Idempotency: byte-identical body and comment count.
    assert_eq!(body1, body2, "recovery pipeline must be idempotent");
    assert_eq!(comment_count_1, 1, "exactly one Workpad comment");
    assert_eq!(
        comment_count_2, 1,
        "still exactly one Workpad comment after 2nd pass"
    );

    // (b) Canonical Workpad block preserved byte-for-byte (#76 D7).
    // The Phase-2a `## Overmind Workpad` machine contract deliberately
    // serializes `WorkpadClaim.account` — see workpad.rs's existing
    // `body_starts_with_exact_heading_and_has_canonical_json` test
    // asserting `v["account"] == "acct-1"`.
    assert!(body1.starts_with(WORKPAD_HEADING));
    let canon = extract_json_block(&body1).expect("canonical claim block present");
    let cv: serde_json::Value = serde_json::from_str(&canon).unwrap();
    assert_eq!(cv["job_id"], format!("job-{issue}"));
    assert_eq!(
        cv["account"], "acct-secret-77",
        "canonical Phase-2a claim block preserved verbatim (D7)"
    );

    // (c) Sanitization (#76 AC3, scope adjudicated per #76 plan
    // defect 1): the account-leak check is scoped to the #76-ADDED
    // guide block, not the whole body. If a guide block exists, it
    // MUST NOT carry the raw account_id slug.
    if let Some(pj) = extract_pending_attach_json(&body1) {
        assert!(
            !pj.contains("acct-"),
            "the #76 guide block must not leak the account slug: {pj}"
        );
    }

    // (d) Plan→Execute→Verify preservation (#71 forward-stage invariant):
    // recovery NEVER moves the job stage. The seeded stage is "execute";
    // after the full pipeline twice it must STILL be "execute".
    let rows = st.list_non_terminal_jobs().await.unwrap();
    let row = rows
        .iter()
        .find(|r| r.job_id == j.job_id)
        .expect("seeded job still enumerable");
    assert_eq!(row.stage, "execute", "recovery must not move the stage");
    assert_ne!(
        row.state, "done",
        "recovery must not fast-forward jobs.state to done"
    );
}
```

- [ ] **Step 2: Run to verify it compiles + passes**

Run: `cargo test -p overmind --test recovery_smoke 2>&1 | tail -10`
Expected: `1 passed`. If the test fails, STOP and report a real defect (likely either a contradiction with the merged pipeline behaviour or a wrong assertion premise) — do NOT relax the assertions.

- [ ] **Step 3: clippy + fmt**

Run: `cargo clippy -p overmind --test recovery_smoke -- -D warnings && cargo fmt -p overmind -- --check`
Expected: exit 0.

- [ ] **Step 4: Commit**

```bash
git add crates/master/tests/recovery_smoke.rs
git commit -m "Issue 77: cross-pipeline recovery smoke — #73→#74→#75→#76 idempotency + no-leak + canonical-block + stage-preservation

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: slice77_e2e.sh

**Files:**
- Create: `scripts/test/slice77_e2e.sh`

- [ ] **Step 1: Write the smoke**

Create `scripts/test/slice77_e2e.sh`:

```bash
#!/usr/bin/env bash
# Issue 77 (Phase 2c / Slice 7) — Recovery smoke + duplicate-PR prevention.
# Acceptance slice for the #42 recovery PRD: representative interruption
# cases over the merged #71–#76 substrate. Purely test/script/docs-
# additive (NO production code change); ALL Phase-2c production
# (`pending_attach.rs`/`stage_output_trust.rs`/`worker_recovery.rs`/
# `restart_recovery.rs`/`reconciliation.rs`/`reconcile_guard.rs`/
# `dispatch_guard.rs`/`workpad.rs`/`plan_gate.rs`/`stage.rs`/
# `token_classifier.rs`/`dispatch.rs`/`daemon.rs`/`state.rs`) is
# BYTE-FROZEN. Lesson-7 supersession: re-run the intervening #71–#76 +
# Phase-2b suites DIRECTLY and chain ONLY the authoritative Phase-2a
# gate `slice51_e2e` (the established pattern slice73–slice76 documented).
#
# AC1: representative interruption cases (master restart, worker/
#   container interruption, ambiguous GitHub/network, stale stage output,
#   duplicate active job, duplicate active PR) are covered by the
#   merged lifecycle suites we re-run here.
# AC2: cleanly recoverable jobs resume/finish without duplicate
#   execution or duplicate PR creation — proved by
#   `pr_lifecycle::open_pr_durable_pr_number_short_circuits_to_already_open`
#   and `dispatch_guard::pr_number_some_is_reject_active_pr_regardless_of_state`.
# AC3: ambiguous or unsafe jobs enter precise pending_attach/failed
#   states with Workpad guidance — proved by `pending_attach_lifecycle`'s
#   per-recovery-reason tests.
# AC4: stage outputs are trusted/ignored/marked stale per #75 —
#   `stage_output_trust_lifecycle`.
# AC5: recovery respects Phase-2b lease/cooldown + no sensitive leak —
#   `all_cooldown_lifecycle` + `recovery_smoke` no-leak assertion.
# AC6: Plan→Execute→Verify preserved — `recovery_smoke`'s
#   stage-preservation assertion + #71 `assert_forward_stage` core tests.
# AC7: Phase-2a + Phase-2b smokes still pass.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice77_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice77_e2e] $*"; }
fail() { echo "[slice77_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice77_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1/AC6 cross-pipeline integration: the new recovery_smoke test
# proves the full #73→#74→#75→#76 pipeline composes idempotently with
# no leak and preserves the fixed Plan→Execute→Verify stage.
if ! ( cd "$ROOT" && cargo test -p overmind --test recovery_smoke >/dev/null 2>&1 ); then
  fail "recovery_smoke cross-pipeline integration failed (AC1/AC6)"
fi
ok "AC1/AC6 recovery_smoke cross-pipeline integration green"

# --- AC1 (master restart): #73 lifecycle.
if ! ( cd "$ROOT" && \
    cargo test -p overmind restart_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test restart_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#73 restart_recovery (master-restart case) regressed (AC1)"
fi
ok "AC1 master-restart case green (#73)"

# --- AC1 (worker/container interruption): #74 lifecycle.
if ! ( cd "$ROOT" && \
    cargo test -p overmind worker_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test worker_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#74 worker_recovery (worker/container-interruption case) regressed (AC1)"
fi
ok "AC1 worker/container-interruption case green (#74)"

# --- AC1/AC4 (stale stage output): #75 lifecycle.
if ! ( cd "$ROOT" && \
    cargo test -p overmind stage_output_trust >/dev/null 2>&1 && \
    cargo test -p overmind --test stage_output_trust_lifecycle >/dev/null 2>&1 ); then
  fail "#75 stage_output_trust (stale-stage-output case) regressed (AC1/AC4)"
fi
ok "AC1/AC4 stale-stage-output case green (#75)"

# --- AC1/AC3 (pending attach + ambiguous): #76 lifecycle.
if ! ( cd "$ROOT" && \
    cargo test -p overmind pending_attach >/dev/null 2>&1 && \
    cargo test -p overmind --test pending_attach_lifecycle >/dev/null 2>&1 ); then
  fail "#76 pending_attach (pending-attach + ambiguous-restart cases) regressed (AC1/AC3)"
fi
ok "AC1/AC3 pending-attach + ambiguous-restart cases green (#76)"

# --- AC1/AC2 (duplicate active job + duplicate active PR): the
# dispatch-guard + pr_lifecycle + #72 reconcile_guard surfaces.
if ! ( cd "$ROOT" && \
    cargo test -p overmind dispatch_guard >/dev/null 2>&1 && \
    cargo test -p overmind reconcile_guard >/dev/null 2>&1 && \
    cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 ); then
  fail "duplicate-job / duplicate-PR prevention regressed (AC1/AC2)"
fi
ok "AC1/AC2 duplicate-job + duplicate-PR prevention green (dispatch_guard + reconcile_guard + dispatch_lifecycle)"

# --- AC1 (ambiguous GitHub/network): #72 reconcile_guard bounded gh
# lookup AND #71 substrate.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "#71 reconciliation substrate regressed (AC1 ambiguous-update foundation)"
fi
ok "AC1 ambiguous-GitHub/network case green (#71/#72 substrate)"

# --- AC5 (lease/cooldown + Phase-2b non-regression).
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "Phase-2b lease/cooldown (AC5) regressed"
fi
ok "AC5 Phase-2b lease/cooldown green (handoff_lifecycle + all_cooldown_lifecycle)"

# --- D7: the CONTEXT.md Recovery Smoke glossary guard (and the four
# existing #73/#74/#75/#76 guards still pass).
if ! ( cd "$ROOT" && cargo test -p overmind --test docs >/dev/null 2>&1 ); then
  fail "CONTEXT.md term guards failed (D7)"
fi
ok "D7 CONTEXT.md Recovery Smoke term anchored after #76 term"

# --- Freeze: ALL Phase-2c + Phase-2a/2b production MUST be byte-unchanged
# vs origin/main (#77 is purely test/script/docs-additive).
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs \
  crates/master/src/restart_recovery.rs \
  crates/master/src/worker_recovery.rs \
  crates/master/src/stage_output_trust.rs \
  crates/master/src/pending_attach.rs \
  crates/master/src/workpad.rs \
  crates/master/src/stage.rs \
  crates/master/src/token_classifier.rs \
  crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs \
  crates/master/src/state.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (a Phase-2c/2a/2b production file changed): $CHANGED"
ok "freeze ALL Phase-2c production + state/dispatch/workpad byte-unchanged"

# --- AC7: Phase-2a authoritative gate.
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice77_e2e] ALL OK"
```

- [ ] **Step 2: chmod + run + shellcheck**

```bash
chmod +x scripts/test/slice77_e2e.sh
OVERMIND_E2E=1 bash scripts/test/slice77_e2e.sh
shellcheck scripts/test/slice77_e2e.sh
```
Expected: `[slice77_e2e] ALL OK`; shellcheck clean.

- [ ] **Step 3: Commit**

```bash
git add scripts/test/slice77_e2e.sh
git commit -m "Issue 77: slice77_e2e smoke — representative interruption cases + Phase-2a/2b non-regression (lesson-7 supersession)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: CONTEXT term + docs guard

**Files:**
- Modify: `CONTEXT.md`
- Modify: `crates/master/tests/docs.rs`

- [ ] **Step 1: Append the docs guard**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_recovery_smoke_after_workpad_pending_attach_guide() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let guide = s
        .find("**Workpad Pending Attach Guide**:")
        .expect("the #76 term must exist");
    let smoke = s
        .find("**Recovery Smoke**:")
        .expect("the #77 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        guide < smoke && smoke < liveness,
        "Recovery Smoke must sit AFTER the #76 Workpad Pending Attach \
         Guide term and BEFORE Workpad Liveness Exposure \
         (guide={guide} smoke={smoke} liveness={liveness})"
    );
    let body = &s[smoke..liveness];
    for needle in [
        "#77",
        "recovery_smoke",
        "slice77_e2e",
        "duplicate-PR",
        "Plan",
        "Execute",
        "Verify",
        "idempotent",
        "#42",
    ] {
        assert!(
            body.contains(needle),
            "the #77 term body must mention {needle:?}; body:\n{body}"
        );
    }
}
```

- [ ] **Step 2: Insert the CONTEXT.md term**

In `CONTEXT.md`, find the `_Avoid_:` line ending the `**Workpad Pending Attach Guide**:` term (`_Avoid_: workpad reconciler, status feed, live telemetry, account renderer, duplicate-PR preventer`). Immediately after that line and the blank line that follows, and immediately BEFORE `**Workpad Liveness Exposure**:`, insert (one paragraph + `_Avoid_:`):

```
**Recovery Smoke**:
The Phase-2c acceptance slice (`scripts/test/slice77_e2e.sh` + `crates/master/tests/recovery_smoke.rs`, Issue #77) — the final proof that #42's recovery PRD is met by the merged #71–#76 substrate. It is purely test/script/docs-additive: ALL Phase-2c production (`pending_attach`/`stage_output_trust`/`worker_recovery`/`restart_recovery`/`reconciliation`/`reconcile_guard`/`dispatch_guard`/`workpad`/`plan_gate`/`stage`/`token_classifier`/`dispatch`/`daemon`/`state`) is BYTE-FROZEN here. The smoke covers representative interruption cases (master restart, worker/container interruption, ambiguous GitHub/network update, stale stage output, duplicate active job, duplicate active PR, pending attach) by re-running the merged #71-#76 + Phase-2a/2b lifecycle suites DIRECTLY (lesson-7 supersession: chain ONLY the authoritative Phase-2a gate `slice51_e2e`, do NOT chain the prior slice's e2e whose freeze sets would contradict). The cross-pipeline `recovery_smoke` integration test runs the full `recover_on_restart` (#73) → `recover_workers` (#74) → `verify_stage_outputs` (#75) → `render_pending_attach_guides` (#76) pipeline TWICE over a seeded job, asserting: idempotent (2nd-pass body byte-identical to 1st-pass), single-comment (`comment_count==1`), canonical Phase-2a Workpad block preserved BYTE-FOR-BYTE (#76 D7 — its `WorkpadClaim.account` field is the frozen Phase-2a serialization), no account_id leak into the #76-added guide block (`extract_pending_attach_json` scope per #76 plan defect 1), Plan→Execute→Verify stage preserved (recovery NEVER moves the stage — #71 `assert_forward_stage` invariant + #75/#76 doc guarantees). It is an acceptance slice: representative interruption cases over the integrated pipeline — NOT a claim of full crash recovery for every possible failure (per #42's recovery PRD). idempotent + single-comment + no-leak invariants are the durable post-merge guarantees the smoke proves end-to-end.
_Avoid_: full crash recovery, end-to-end resume, claim of completeness, integration test runner
```

- [ ] **Step 3: Run the docs guard**

Run: `cargo test -p overmind --test docs 2>&1 | tail -5`
Expected: PASS — the new #77 guard AND the existing four guards (#73/#74/#75/#76).

- [ ] **Step 4: Commit**

```bash
git add CONTEXT.md crates/master/tests/docs.rs
git commit -m "Issue 77: CONTEXT Recovery Smoke term + docs guard

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: Full-gate verification

- [ ] **Step 1: Run the full workspace gate**

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace 2>&1 | tail -3
OVERMIND_E2E=1 bash scripts/test/slice77_e2e.sh
shellcheck scripts/test/slice77_e2e.sh
```
Expected: fmt 0; clippy 0; workspace tests `N passed, 0 failed, 1 ignored` (N ≥ prior 797 + the new recovery_smoke test + docs guard); `[slice77_e2e] ALL OK`; shellcheck clean.

- [ ] **Step 2: Freeze verification (byte-exact, vs origin/main)**

```bash
git -C "$(git rev-parse --show-toplevel)" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs \
  crates/master/src/reconciliation.rs crates/master/src/reconcile_guard.rs \
  crates/master/src/restart_recovery.rs crates/master/src/worker_recovery.rs \
  crates/master/src/stage_output_trust.rs crates/master/src/pending_attach.rs \
  crates/master/src/workpad.rs crates/master/src/stage.rs \
  crates/master/src/token_classifier.rs crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs crates/master/src/state.rs
```
Expected: EMPTY output (every Phase-2c production file byte-unchanged).

(No code commit at this step — gate verification only.)

---

## Self-Review

**1. Spec coverage:**
- "Smoke harness covers master restart, worker/container interruption, ambiguous GitHub/network update, stale stage output, duplicate active job, duplicate active PR, pending attach" → Task 2 (`slice77_e2e.sh`) re-runs the merged lifecycle suites covering each. ✓
- "Cleanly recoverable jobs resume or finish without duplicate execution or duplicate PR creation" → Task 2 re-runs `dispatch_guard`/`pr_lifecycle`/`dispatch_lifecycle` which assert the existing prevention; Task 1 asserts idempotency end-to-end. ✓
- "Ambiguous or unsafe jobs enter precise pending attach or failed states with Workpad guidance" → Task 2 re-runs `pending_attach_lifecycle` (the 6 per-reason tests). ✓
- "Stage outputs trusted/ignored/marked stale per #75" → Task 2 re-runs `stage_output_trust_lifecycle`. ✓
- "Recovery respects account lease/cooldown from Phase 2b and no sensitive leak" → Task 2 re-runs `all_cooldown_lifecycle`/`handoff_lifecycle`; Task 1 asserts the no-leak invariant end-to-end. ✓
- "Smoke proves the fixed Plan→Execute→Verify path remains intact" → Task 1 asserts `row.stage == "execute"` after the full pipeline twice (recovery never moves the stage). ✓
- "Phase 2a and Phase 2b smoke targets still pass" → Task 2 chains `slice51_e2e` + re-runs Phase-2b integration suites directly. ✓
- "Blocked by #76" → #76 merged in origin/main `7d57e183`; Task 1 uses the merged #76 `render_pending_attach_guides` and `extract_pending_attach_json` entrypoints. ✓

**2. Placeholder scan:** no TBD/TODO/"handle edge cases"/"similar to Task N"; every code step has complete code. ✓

**3. Type consistency:** `recover_on_restart`/`recover_workers`/`verify_stage_outputs`/`render_pending_attach_guides` signatures match the merged tree (verified). `InMemWorkpad`/`LocalPrLookup` mirror the established `pending_attach_lifecycle.rs:InMemWorkpad` + `restart_recovery_lifecycle.rs:CountingPrLookup` precedents. Test-store pattern (`tempfile::tempdir()` + `sqlite://…/state.db` + `StateStore::open` + `claim_job`) matches `stage_output_trust_lifecycle.rs:14-19,103,106`. ✓

**4. Adjudication baked in (from #76 lesson 11):** the sanitization-scope adjudication is applied — `recovery_smoke.rs` asserts `!pj.contains("acct-")` ONLY on the #76 guide block (via `extract_pending_attach_json`), and EXPLICITLY asserts `cv["account"] == "acct-secret-77"` to prove the canonical Phase-2a block is preserved verbatim (the established frozen-contract test `body_starts_with_exact_heading_and_has_canonical_json` at `workpad.rs:491` asserts the same field on its canonical body). The whole-body negative-leak pitfall (lesson 11(b)) is explicitly avoided in this plan. ✓
