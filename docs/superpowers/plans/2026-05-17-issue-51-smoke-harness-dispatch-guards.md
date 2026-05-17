# Issue 51 — Phase 2a smoke harness + duplicate-dispatch guards Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the master-owned **Duplicate-Dispatch Guard** (a read-only pre-dispatch go/no-go check in a NEW `crates/master/src/dispatch_guard.rs`, wired into `run_claim_issue` BEFORE `claim::claim_issue`), the AC2 **Workpad Liveness Exposure** (exactly one new `WorkpadClaim.last_heartbeat_at` field + a derived, deterministic, e2e-greppable status block in `render_workpad_body`), the AC5 **Reconciliation State** documentation+assertion (the EXISTING durable `JobRow` is the Phase-2c recovery seed — no migration, no new struct), and the offline deterministic full-chain Phase-2a smoke harness `scripts/test/slice51_e2e.sh` that drives `claim-issue → run-lane → execute-issue → verify-issue → open-pr-issue` and pins AC1–AC7 — the FINAL Phase-2a slice.

**Architecture:** A NEW module `crates/master/src/dispatch_guard.rs` (+ `pub mod dispatch_guard;` added to `crates/master/src/lib.rs` at the content-anchored alphabetical site — `dispatch_guard` sorts between `daemon` and `heartbeat`). The guard is split into a PURE classifier `pub fn classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict` (NO I/O — input pre-read; exhaustively unit-tested without sqlite) and a thin orchestrator `pub async fn guard_dispatch(issue_number: u64, state: &StateStore) -> Result<DispatchVerdict>` that does the single `state.find_job_by_issue(issue_number as i64)` read (READ-ONLY — no Workpad write, no state mutation) then calls `classify_dispatch`. The allow/deny decision is BINARY on `find_job_by_issue` `None` vs `Some` — NEVER on a `state` equality (this structurally dodges the #50 T3/T5 defect class). `run_claim_issue` calls `guard_dispatch` BEFORE `claim::claim_issue`; a non-`Allow` verdict prints a loud specific stderr line + exits 2 + does NOT call `claim::claim_issue`; `Allow` proceeds to the unchanged claim flow. AC2 adds exactly ONE new `WorkpadClaim` field (`last_heartbeat_at: Option<String>`, `#[serde(default, skip_serializing_if = "Option::is_none")]` — NO migration, the value is already in the DB as `JobRow.last_heartbeat_at`) threaded by ≤1 additive line each at the Workpad-claim build sites (`claim.rs` × 2 — both `claim_issue` and `block_invalid_workflow`, `plan_gate::write_workpad`, `pr_lifecycle::write_pr_workpad`), plus a deterministic AC2 status block in `render_workpad_body` computed by pure unit-tested helpers `continue_waiting_for`/`human_intervention_for`. AC5 is satisfied by a CONTEXT.md domain term + a post-pipeline assertion that the durable `JobRow` carries the reconciliation-critical fields (NO migration, NO new struct/table). `crates/master/src/plan_gate.rs` / the `gate_*` / `run_*_stage` / `run_*_via_container` / `GateOutcome` family are byte-UNCHANGED except the single ≤1-line additive `last_heartbeat_at` Workpad-claim population in `write_workpad`/`write_pr_workpad`; `state.rs` `MIGRATIONS` is byte-UNCHANGED; the closed `WorkpadState` 8-variant enum and the `ReasonCode` set are UNCHANGED.

**Tech Stack:** Rust 2021, tokio (current-thread on the master CLI), `serde` + `serde_json` (the `WorkpadClaim` serde derive — the one new field uses `#[serde(default, skip_serializing_if = "Option::is_none")]`), `rusqlite` via the existing `StateStore` (NO migration — `schema_version` stays 3; `find_job_by_issue` is the existing read; `last_heartbeat_at` is the existing #47 v3 TEXT column), `anyhow` (`Result` on `guard_dispatch`), the existing `crate::state::{JobRow, StateStore}`, the existing `crate::workpad::{WorkpadClaim, WorkpadState, BlockedInfo, render_workpad_body, WORKPAD_HEADING, FakeWorkpadStore}`, the existing `crate::stage::ReasonCode::ActiveOvermindPrExists` (defined+unused — referenced ONLY for the `RejectActivePr` message label). git/`gh` are stubbed in the offline e2e via a PATH-first fake `gh` + an offline bare git remote (the slice50 idiom). **No new workspace dependency** (everything listed is already in `crates/master/Cargo.toml`).

**Issue:** [#51 — Phase 2a Impl 7: Phase 2a smoke harness + duplicate-dispatch guards](https://github.com/Ciscodefran/overmind/issues/51) (Parent: #40; Blocked-by #45 (merged) + #46 (merged) + #47 (merged) + #48 (merged) + #49 (merged) + #50 (merged); preserves the #39 Phase-2 umbrella invariants and the merged #45/#46/#47/#48/#49/#50 contracts). Type AFK — Phase 2a end-to-end acceptance slice (the FINAL Phase-2a slice). **Closes #51.**

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Duplicate-Dispatch Guard", "Dispatch Verdict", "Reconciliation State", "Workpad Liveness Exposure" (+ relationships).

---

## HITL-significant decisions (read before implementing)

These are the controller-locked architecture decisions D1–D8 (frozen in `/tmp/overmind-51/locked-decisions.md`; restated here verbatim-faithfully so the contract is explicit, not an emergent property of the code). They are the contract the adversarial reviewer checks against. Any divergence found during execution is recorded in the "Execution-discovered plan defect" section, not silently changed. (Concerns the plan author has with any locked decision are flagged for the adversarial reviewer in the `## Locked-decision notes for review (D1–D8)` section at the end — they are NOT silently re-decided here.) The executor reads THIS section, not any scratch file.

### D1 — New module `crates/master/src/dispatch_guard.rs` (NOT in `claim.rs`/`main.rs`)

The pre-dispatch duplicate guard is a distinct master-owned concern (read durable state → go/no-go BEFORE a new lane) — its own module, mirroring the #47 `lane.rs` / #50 `pr_lifecycle.rs` precedent for a cohesive master concern. NEW `crates/master/src/dispatch_guard.rs` + `pub mod dispatch_guard;` added to `crates/master/src/lib.rs` at the content-anchored alphabetical site (`dispatch_guard` sorts before `lane`/`plan_gate`/`pr_lifecycle` — verify the exact module-decl site by content; in-tree it lands between `pub mod daemon;` and `pub mod heartbeat;`). A SEPARATE pure classifier `pub fn classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict` (NO I/O — input pre-read; exhaustively unit-tested without sqlite) + a thin orchestrator `pub async fn guard_dispatch(issue_number: u64, state: &StateStore) -> Result<DispatchVerdict>` that does the single `state.find_job_by_issue(issue_number as i64)` read then calls `classify_dispatch`. `plan_gate.rs`/`gate_*`/`run_*_stage`/`run_*_via_container`/`pr_lifecycle.rs` gate+PR logic are byte-UNCHANGED by #51 (the ONLY plan_gate.rs/pr_lifecycle.rs touch allowed is the AC2 one-line `last_heartbeat_at` field-population in the shared `write_workpad`/`write_pr_workpad` Workpad-claim construction — D4 — and nothing else: no gate-logic/state-machine/GateOutcome/closed-enum change).

### D2 — Dispatch verdict + the binary allow/deny rule (T3/T5-footgun-proof)

`pub enum DispatchVerdict { Allow, RejectActivePr { number: String, url: String }, RejectActiveJob { state: String }, RejectWorkpadOccupied { state: String }, SurfaceAmbiguous { state: String } }` (derive Debug/Clone/PartialEq/Eq). **The allow/deny decision is BINARY on `find_job_by_issue` `None` vs `Some` — NEVER on a `state` equality (this structurally dodges the #50 T3/T5 defect class: any precondition gating on a single expected `jobs.state` breaks when the state advanced on a prior run).** Rule: `None` (issue never claimed) → `Allow`. ANY `Some(row)` → a Reject/Surface verdict (a new lane NEVER auto-starts when a prior row exists — this is also exactly Phase-2a's "no stale-job auto-restart" exclusion: #51 does NOT auto-replace/auto-retry a prior attempt). The verdict variant (for the stderr message + AC mapping ONLY, not the allow/deny) is chosen by this priority: (1) `row.pr_number.is_some()` → `RejectActivePr{number,url}` (AC3 active PR — the robust `pr_number.is_some()` check per the T3/T5 lesson, NOT `state=="pr_opened"`); else (2) `row.state ∈ {"claimed","planning","executing","verifying","reviewable"}` → `RejectActiveJob{state}` (AC3 active job); else (3) `row.state ∈ {"pending","blocked","pr_opened"}` → `RejectWorkpadOccupied{state}` (AC3 pending/blocked/pr_opened Workpad); else (4) any other string incl. `"failed"`/unknown → `SurfaceAmbiguous{state}` (AC4 ambiguous prior attempt surfaced as failed/pending, NOT a new lane). Classification is total (the `else` catch-all guarantees no panic on an unexpected string). The operator's explicit retry/force path is OUT of #51 scope (no `--force`; Phase-2a excludes auto-restart) — stated in this plan.

### D3 — AC5 minimal reconciliation state = the EXISTING durable `JobRow` (no migration, no new struct/table)

The reconciliation state already EXISTS: `state.rs` already names `find_job_by_issue` "the reconciliation seed for #42"; CONTEXT.md "Runtime Durable Record" already names all 12 fields; migration v3 already persists the 7 runtime cols (worktree_path/container_id/stage_output_path/branch_name/pr_number/pr_url/last_heartbeat_at) + state/stage/identity. AC5 = the state EXISTS to support 2c recovery WITHOUT implementing 2c. #51's AC5 obligation is satisfied by: (a) a CONTEXT.md "Reconciliation State" domain term documenting the existing durable `JobRow` as the Phase-2c-recovery seed — **Phase 2a only WRITES this record; it never auto-recovers from it; dead-container/stale-job/lease/replay/orphan recovery are Phase-2c, OUT**; (b) an assertion in the #51 e2e (and/or a unit test) that after a full claim→…→open-pr pipeline the durable `JobRow` has the reconciliation-critical fields populated (worktree_path, branch_name, stage_output_path, pr_number, pr_url, last_heartbeat_at, state, stage). NO migration (schema stays 3), NO new struct/table, NO `reconciliation` type. (If the plan author believes a typed record is unavoidable, flag it for the adversarial reviewer — do NOT silently add one; the default lock is assert+document. This plan keeps the default lock.)

### D4 — AC2 Workpad liveness exposure: ONE new `WorkpadClaim` field + a derived render block (no migration, no new WorkpadState/ReasonCode)

AC2's five items, the Phase-2a-faithful minimal interpretation (the tension is stated explicitly in the "HITL framings" subsection below: Phase-2a stages run synchronously with no mid-stage live heartbeating — true real-time telemetry during a running stage is the Phase-2c long-running-container model, EXCLUDED; AC2 here means **what the Workpad EXPOSES when observed** between/after stage writes and for over-budget/pending/blocked states):

- **current stage** — ALREADY `WorkpadClaim.stage` (rendered today). No change.
- **last heartbeat** — add EXACTLY ONE field `last_heartbeat_at: Option<String>` to `WorkpadClaim` (`#[serde(default, skip_serializing_if = "Option::is_none")]` — NO migration, the value is already in the DB as `JobRow.last_heartbeat_at`; serde-default so already-persisted Workpad bodies still parse). Thread it from the re-read `JobRow` at the Workpad-claim construction sites: the shared `plan_gate::write_workpad` (ONE line — automatically covers plan/execute/verify), `claim.rs`'s claim Workpad build (ONE line), `pr_lifecycle::write_pr_workpad` (ONE line). These ≤3 one-line additive field-populations are the ONLY edits permitted to plan_gate.rs/pr_lifecycle.rs/claim.rs Workpad construction — no gate logic / state machine / GateOutcome / closed-enum change.
- **running command / wait condition**, **continue-waiting flag**, **human-intervention flag** — DERIVED at render time (NOT new typed JSON fields — avoids 3 more cross-cutting struct fields and keeps the parsed `WorkpadClaim` contract minimal). `render_workpad_body` gains an explicit, e2e-greppable AC2 status block emitting labeled lines computed by small PURE helpers in `workpad.rs` (each unit-tested): `continue_waiting_for(state: WorkpadState) -> bool` (active/`Pending` → can keep waiting = true; `Blocked`/`Failed` → false; `PrOpened` → false/done), `human_intervention_for(state: WorkpadState) -> bool` (`Blocked`/`Failed`/`Pending` → true; else false), and a running-command/wait-condition string (for `Blocked`/`Pending` → the existing `BlockedInfo` reason/human_action; otherwise → `stage <stage> running`). The block also surfaces `current stage` + `last heartbeat` (or `n/a` when None). NO new `WorkpadState`, NO new `ReasonCode`, NO migration. The render block must be deterministic + greppable so the e2e and unit tests pin all five AC2 items.

### D5 — End-to-end smoke harness = offline deterministic `scripts/test/slice51_e2e.sh` (full chain), AC6 via the harness + the slice PR Verification block

Mirror the slice50 idiom (OVERMIND_E2E=1 gate + self-skip; fake `gh` persist/serve + `$OVERMIND_GH_LOG`; offline bare remote; lane-worktree SHA recompute; python3 JSON+sqlite asserts; `git status --porcelain` never `check-ignore`; `[slice51_e2e] ALL OK` tail). #51's harness drives the FULL chain as one pipeline: `claim-issue → run-lane → execute-issue → verify-issue → open-pr-issue` and asserts: (AC1/AC7) the chain reaches `pr_opened` (or a clear `pending`/`blocked`) with the #50-composed PR body's `## Smoke Test` section present + its minimum fields; (AC3) a SECOND `claim-issue` on the now-active/pr_opened issue is REJECTED with the guard's loud message + exit 2 and NO second lane/`claim_job`; (AC3) `pending`/`blocked` prior → reject; (AC4) a `failed` (or unknown) prior `jobs.state` → `SurfaceAmbiguous` (reject, no new lane, message names failed/pending); (AC2) the Workpad body exposes the AC2 status block (current stage, last heartbeat, running-command/wait, continue-waiting, human-intervention) on at least a progressing and a pending/blocked path; (AC5) the post-pipeline durable `JobRow` has the reconciliation-critical fields populated. The 12-minute budget: the offline harness completes in seconds; it wraps the pipeline in a generous wall-clock sanity guard (assert elapsed < 12 min) AND this plan states explicitly that the true 12-min budget is a prepared-Ubuntu-host property the deterministic offline harness cannot fully exercise (the Phase-2a-faithful framing — the offline harness proves the functional path + the guards + the AC2 exposure deterministically). AC6: the controller-opened #51 slice PR is the standard plan PR (NOT a #50-product PR); AC6's "Smoke Test section shows the actual e2e result" is satisfied by the PR Verification block reporting `OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh` → `[slice51_e2e] ALL OK` (the end-to-end chain result) + the harness asserting the composed product-PR body's `## Smoke Test` section. This AC6 framing is stated in the "HITL framings" subsection below.

### D6 — No new `ReasonCode`; the guard is verdict-driven and READ-ONLY

The guard conveys rejection via the `DispatchVerdict` enum variant + a clear loud stderr line + exit 2 — NOT a Workpad write and NOT a new `ReasonCode` (mirrors #48/#49/#50 "no new ReasonCode"). `ReasonCode::ActiveOvermindPrExists` (defined+unused, anticipated for exactly this) MAY be referenced ONLY for the `RejectActivePr` message/labeling; the other verdicts are conveyed by the enum + stderr text. No `StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState` schema or enum change.

### D7 — Scope fence: the guard is READ-ONLY; #51 implements NO reconciliation action and NO Phase-2c behavior

`guard_dispatch` does exactly: `find_job_by_issue` (read) → `classify_dispatch` → return verdict. On a non-`Allow` verdict the CLI `run_claim_issue` prints a loud specific **stderr** line and exits **2** and does NOT call `claim::claim_issue` (no new lane / no `claim_job` insert). The guard does NOT write or correct the existing Workpad (the prior attempt's Workpad already reflects its state — rewriting it is #42 Workpad-vs-DB reconciliation, OUT). #51 implements NONE of: #42 Workpad-vs-local drift detection/correction (`extract_json_block` reconciliation), the gemini-#46 workflow-hash-drift check (→#42), or ANY Phase-2c behavior (dead-container auto-recovery, stale-job auto-restart, multi-account lease recovery, crash-after-stage replay, complex orphan cleanup). Exit-code convention: the guard rejection is the operator-precondition family (exit 2 loud stderr, the #46–#50 "not allowed / run X first" analog — here "not starting a new lane: issue {n} already has {an active job|an active PR|a pending Workpad|a blocked Workpad|an open PR|an ambiguous prior attempt (state: {s})}"); infra error → exit 1; `Allow` → proceed to the existing claim flow (unchanged). The guard never mutates durable state.

### D8 — No migration / no enum change (roll-up) + the AC2-vs-Phase-2a tension stated

`schema_version` stays 3; `state.rs` `MIGRATIONS` byte-UNCHANGED; `crates/master/tests/heartbeat_db.rs` `version == 3` stays green. Closed `WorkpadState` 8-variant enum UNCHANGED (the `workpad.rs` `assert_eq!(all.len(), 8)` stays). `ReasonCode` set UNCHANGED. The ONLY struct change is the single additive `WorkpadClaim.last_heartbeat_at: Option<String>` (serde default/skip-none). This plan explicitly states the AC2-vs-Phase-2a tension (synchronous stages, no live mid-stage heartbeat; true real-time telemetry = Phase-2c, excluded) and the AC6 offline-vs-prepared-host framing, as HITL-significant notes (NOT silently re-decided) — see "HITL framings" immediately below.

### HITL framings (stated explicitly, NOT silently re-decided)

**Framing 1 — AC2 vs the Phase-2a synchronous-stages model.** AC2 ("Over-12-minute runs still expose current stage, last heartbeat, running command/wait condition, continue-waiting flag, and human-intervention flag in the Workpad") reads like live mid-stage telemetry. In Phase 2a the stages run **synchronously**: each verb (`plan-issue`/`execute-issue`/`verify-issue` and the lane's internal `run_plan_stage`) runs the stage to completion and only THEN re-reads the `JobRow` + writes the Workpad. There is NO async heartbeating *during* a running stage in Phase 2a — `last_heartbeat_at` is written by `set_job_runtime`, which runs AFTER a stage completes (or when the Phase-2c long-running-container model updates it). True real-time telemetry during a running stage is the Phase-2c long-running-container model and is **EXCLUDED** from #51. AC2 here is therefore scoped to **what the Workpad EXPOSES when observed** — between/after stage writes, and for over-budget/`pending`/`blocked` states: the current stage, the last recorded heartbeat (or `n/a`), the running-command/wait-condition (for `pending`/`blocked` the `BlockedInfo` reason/action; otherwise `stage <stage> running`), the continue-waiting flag, and the human-intervention flag — all derived deterministically from the existing `state`+`stage`+`BlockedInfo` + the one new `last_heartbeat_at` field. This is the Phase-2a-faithful minimal interpretation; it is flagged for the adversarial reviewer (concern 1 in the Locked-decision notes), not silently re-decided.

**Framing 2 — AC6 offline-deterministic-harness vs prepared-Ubuntu-host.** AC1 states a 12-minute budget "on a prepared Ubuntu host/repo … non-pathological dependency fetch". AC6 wants the acceptance PR's `Smoke Test` section to show the actual end-to-end result. The #51 smoke harness is the OFFLINE deterministic `scripts/test/slice51_e2e.sh` (fake `gh`, offline bare remote, shell stages — the slice45–50 idiom): it completes in **seconds**, so it proves the **functional path + the duplicate-dispatch guards + the AC2 exposure + the AC5 reconciliation-field assertion deterministically**, and it wraps the pipeline in a generous wall-clock sanity guard (assert elapsed < 12 min). It CANNOT fully exercise the true 12-minute budget — that is a **prepared-host property** (real `gh`, real agent runners, real dependency fetch on a real Ubuntu host) the offline harness deliberately does not reproduce. AC6 is satisfied by the controller-opened #51 slice PR's Verification block reporting the e2e tail `[slice51_e2e] ALL OK` (the deterministic end-to-end chain result) + the harness asserting the #50-composed product-PR body's `## Smoke Test` section is present with its minimum fields. The #51 slice PR is the standard plan PR, NOT a #50-product PR. This is flagged for the adversarial reviewer (concern 2 in the Locked-decision notes), not silently re-decided.

### Non-goals / scope boundary (freeze)

- #51 does NOT auto-restart / auto-replace / auto-retry a prior attempt (Phase-2a "no stale-job auto-restart"; the guard is reject-only; no `--force`).
- #51 does NOT implement #42 reconciliation (Workpad-vs-DB drift detect/correct; `extract_json_block` is #42's seam) nor the workflow-hash drift check (gemini-#46 → #42).
- #51 does NOT implement any Phase-2c recovery (dead-container, stale-job, multi-account lease, crash-after-stage replay, orphan cleanup).
- #51 does NOT modify gate logic / `gate_*` / `run_*_stage` / `run_*_via_container` / `GateOutcome` / `workpad_state()` / the state machine / any `StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState` definition. No migration. The ONLY edits to plan_gate.rs/pr_lifecycle.rs/claim.rs are the ≤3 one-line additive `last_heartbeat_at` Workpad-claim populations (D4).
- The #51 slice PR (this work's deliverable) is opened by the controller at the final task's Step 8 as usual (controller-gated).

This contract is frozen for the slice.

---

## File map

**Create:**
- `crates/master/src/dispatch_guard.rs` — the master-owned **Duplicate-Dispatch Guard** module: the `DispatchVerdict` enum (D2), the PURE `classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict` (NO I/O — input pre-read; binary allow iff `None`; the D2 priority chain for the variant), the thin `guard_dispatch(issue_number: u64, state: &StateStore) -> Result<DispatchVerdict>` orchestrator (the single `find_job_by_issue` read, READ-ONLY, NO Workpad write / NO state mutation), and `#[cfg(test)] mod dispatch_guard_tests` (exhaustive `classify_dispatch` unit tests without sqlite + `guard_dispatch` tests over a real `StateStore` fixture).
- `scripts/test/slice51_e2e.sh` — opt-in (`OVERMIND_E2E=1`) full-chain end-to-end Phase-2a smoke (mirror `slice50_e2e.sh` idioms): `claim-issue → run-lane → execute-issue → verify-issue → open-pr-issue` reaches `pr_opened` with the #50-composed PR body's `## Smoke Test` section + minimum fields (AC1/AC6/AC7); a SECOND `claim-issue` on the `pr_opened` issue is rejected with the guard's loud message + exit 2 + NO second `claim_job` (AC3 active PR); a `pending`/`blocked` prior → reject (AC3); a `failed` prior `jobs.state` → `SurfaceAmbiguous` reject, no new lane (AC4); the Workpad body exposes the AC2 status block on a progressing and a pending/blocked path (AC2); the post-pipeline durable `JobRow` carries the reconciliation-critical fields (AC5); a generous wall-clock sanity guard (< 12 min) with an explicit comment that the true 12-min budget is a prepared-host property; tail `[slice51_e2e] ALL OK`; self-skip without `OVERMIND_E2E=1`.

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod dispatch_guard;` at the content-anchored module-decl site (alphabetical, after `pub mod daemon;`, before `pub mod heartbeat;`). **Anchor by content, NOT line number.**
- `crates/master/src/main.rs` — in `run_claim_issue`, call `overmind::dispatch_guard::guard_dispatch(issue_number, &state).await` BETWEEN `StateStore::open` and `claim::claim_issue`; a non-`Allow` verdict prints a loud specific stderr line + returns `ExitCode::from(2)` and does NOT call `claim::claim_issue`; `Allow` proceeds to the unchanged claim flow; an infra `Err` from `guard_dispatch` → exit 1. **Anchor by content, NOT line number.** `repo_default_branch`/`init_tracing`/every other variant/arm/handler/the existing `ClaimRequest` build are byte-UNCHANGED.
- `crates/master/src/workpad.rs` — add the ONE new `WorkpadClaim` field `last_heartbeat_at: Option<String>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`; add the pure helpers `continue_waiting_for(WorkpadState) -> bool` + `human_intervention_for(WorkpadState) -> bool`; extend `render_workpad_body` with the deterministic e2e-greppable AC2 status block; extend the `workpad_tests` fixture + add the new AC2 unit tests; the existing `assert_eq!(all.len(), 8)` and the existing render/json tests stay green. **Anchor by content, NOT line number.**
- `crates/master/src/claim.rs` — ≤1 additive line in the `let claim = WorkpadClaim { … }` build (the claim Workpad construction): add `last_heartbeat_at: None,` (the claim-time job has no heartbeat yet — `JobRow.last_heartbeat_at` is `None` at claim). Nothing else changes. **Anchor by content, NOT line number.**
- `crates/master/src/plan_gate.rs` — ≤1 additive line in `write_workpad`'s `let claim = WorkpadClaim { … }` build: add `last_heartbeat_at: job.last_heartbeat_at.clone(),` (threads the re-read `JobRow.last_heartbeat_at` — automatically covers plan/execute/verify since they all call `write_workpad`). Nothing else in `plan_gate.rs` changes (gate logic / `gate_*` / `run_*_stage` / `run_*_via_container` / `GateOutcome` byte-UNCHANGED). **Anchor by content, NOT line number.**
- `crates/master/src/pr_lifecycle.rs` — ≤1 additive line in `write_pr_workpad`'s `let claim = WorkpadClaim { … }` build: add `last_heartbeat_at: job.last_heartbeat_at.clone(),`. Nothing else in `pr_lifecycle.rs` changes (`open_pr`/`compose_pr_body`/duplicate detection byte-UNCHANGED). **Anchor by content, NOT line number.**
- `CONTEXT.md` — Phase 2a domain terms (Duplicate-Dispatch Guard, Dispatch Verdict, Reconciliation State, Workpad Liveness Exposure) + relationships. **Anchor by content, NOT line number.**

**Regression net (must stay green):** `cargo test --workspace` (baseline at this worktree's branch point: **453 passed, 1 ignored, 0 failed** — the merged #45+#46+#47+#48+#49+#50). #51 adds NO migration and NO `JobRow`/`StageOutput`/`StageId`/`ReasonCode`/`WorkpadState`/`RuntimeFields` shape change; the ONLY struct change is the single additive `WorkpadClaim.last_heartbeat_at: Option<String>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`, which is a serde-defaulted Option — every existing `WorkpadClaim { … }` constructor in the tree — the FIVE: `claim.rs` `block_invalid_workflow` (state Blocked), `claim.rs` `claim_issue` (state Claimed), `plan_gate::write_workpad`, `pr_lifecycle::write_pr_workpad`, the `workpad_tests` `claim()` fixture — must add the one new field in this slice's tasks to compile; no other constructor/fixture exists. `plan_gate.rs`/`gate_*`/`run_*_stage`/`run_*_via_container` are byte-UNCHANGED except the single ≤1-line additive `last_heartbeat_at` population in `write_workpad`. The existing `gate_tests` / `runner_tests` / `orchestration_tests` / `pr_lifecycle_tests` / `claim_tests` / `workpad_tests` and `heartbeat_db.rs` (`version == 3`) re-run green (the `workpad_tests` fixture gains the one new field; the assertions are unaffected).

**Note on the dual test-count recipe (inherited from #49/#50):** depending on the rtk hook the workspace test output is EITHER collapsed to one `cargo test: N passed, M ignored` line OR left as raw per-suite `test result:` lines. In this environment rtk collapses `cargo test --workspace` to ONE `cargo test: N passed, M ignored` line; the per-suite `^test result:` awk-sum yields `0 passed, 0 ignored` under rtk (rtk compressed the raw output) — **use the collapsed line as authoritative**. Keep the dual recipe so the plan reads whichever the proxy emits:

```
cargo test --workspace > /tmp/t51.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t51.txt | tail -1; grep '^test result:' /tmp/t51.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }
```

The authoritative baseline is **453 passed, 1 ignored**. All per-task cumulative counts below are relative to this 453. The "1 ignored" is the pre-existing #48/#49 Docker-opt-in self-skip baked into the baseline as a passing skip, unchanged by this slice (#51 adds no container path — no new ignored test).

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are already in an isolated worktree (`/home/cisco/overmind/.claude/worktrees/issue-51-smoke-harness-dispatch-guards`, branched fresh from a base that **includes** the merged #45 + #46 + #47 + #48 + #49 + #50). Do **not** create a new branch.

Run: `cargo test --workspace > /tmp/t51.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t51.txt | tail -1; grep '^test result:' /tmp/t51.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `453 passed, 1 ignored` (the regression baseline this slice must preserve; whichever form the proxy emits — the rtk-collapsed `cargo test: 453 passed, 1 ignored` line, or the summed `453 passed, 1 ignored`; under rtk the awk-sum is `0 passed, 0 ignored` — use the collapsed line). This is the authoritative count for every cumulative number in this plan.

Baseline = 453 passed / 1 ignored is the *code* test count; it is unaffected by the plan-doc commit (docs only). All per-task cumulative counts below are relative to this 453. The "1 ignored" is the pre-existing #48/#49 Docker-opt-in self-skip baked into the baseline as a passing skip, unchanged by this slice.

Note on the worktree-local exclude (inherited from #47, unchanged here): #47's `write_worktree_exclude` already set a genuinely per-worktree `core.excludesFile`. The #51 e2e runs `git -C <wt> add -A` only indirectly via the reused #50 `open_pr`; the e2e asserts the change set / exclusion via `git status --porcelain` (NEVER `git check-ignore` — git 2.43 does not honor per-worktree `core.excludesFile` for `check-ignore`).

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Land the `CONTEXT.md` vocabulary so reviewers have the contract terms. No logic. **Anchor every edit by content — line numbers WILL have drifted across #46–#50.**

**Files:**
- Modify: `CONTEXT.md`

- [ ] **Step 1: Add the #51 domain terms**

In `CONTEXT.md`, locate the **Non-Blocking Follow-up** term block by content — it is the term whose `_Avoid_` line is exactly `_Avoid_: soft followup, non_blocking issue, deferred task issue` (the LAST term block in the domain-language section, immediately before the blank line preceding `## Relationships`). Insert the following four term blocks immediately **after** that `_Avoid_: soft followup, non_blocking issue, deferred task issue` line and immediately **before** the blank line preceding `## Relationships` (as new term blocks, after Non-Blocking Follow-up):

```markdown

**Duplicate-Dispatch Guard**:
The read-only pre-dispatch check in the master-owned `dispatch_guard` module: `find_job_by_issue` → `classify_dispatch` → a **Dispatch Verdict**, run BEFORE a new **Lane Claim** in `claim-issue`. The allow/deny is BINARY on whether a prior **Lane Claim** row exists for the issue (no row → allow; ANY prior row → reject/surface — NEVER a `jobs.state` equality, structurally dodging the #50 T3/T5 footgun). It rejects a second lane/PR for an issue with an active job, an active **Overmind PR** (`JobRow.pr_number.is_some()`), or a `pending`/`blocked`/`pr_opened` **Overmind Workpad**, and surfaces an ambiguous/`failed` prior attempt instead of starting another lane. It is READ-ONLY — it does NOT write or correct the existing **Overmind Workpad** (that is #42 reconciliation) and implements NO recovery (dead-container/stale-job/lease/replay/orphan recovery are Phase 2c). On a non-allow verdict the CLI prints a loud stderr line and exits 2 and does NOT claim; there is no `--force`/auto-retry (Phase 2a "no stale-job auto-restart").
_Avoid_: dispatch lock, claim mutex, dedupe gate, reconciliation guard

**Dispatch Verdict**:
The `DispatchVerdict` enum the **Duplicate-Dispatch Guard** returns: `Allow` / `RejectActivePr { number, url }` / `RejectActiveJob { state }` / `RejectWorkpadOccupied { state }` / `SurfaceAmbiguous { state }` (derive Debug/Clone/PartialEq/Eq). The allow/deny is binary on prior-row presence; the variant is chosen ONLY for the operator stderr message + AC mapping by the fixed priority: `pr_number.is_some()` → `RejectActivePr`; else active `jobs.state` (`claimed`/`planning`/`executing`/`verifying`/`reviewable`) → `RejectActiveJob`; else `pending`/`blocked`/`pr_opened` → `RejectWorkpadOccupied`; else (incl. `failed`/unknown) → `SurfaceAmbiguous`. Classification is total (no panic on an unexpected string). The guard conveys rejection via this enum + a loud stderr line + exit 2 — never a **Reason Code** or a Workpad write.
_Avoid_: dispatch result, guard enum, claim decision, allow flag

**Reconciliation State**:
The existing durable **Runtime Durable Record** (`JobRow` — the twelve PRD-listed fields incl. the seven v3 runtime cols `worktree_path`/`container_id`/`stage_output_path`/`branch_name`/`pr_number`/`pr_url`/`last_heartbeat_at` + `state`/`stage` + identity) IS the minimal reconciliation state that supports Phase-2c recovery. Phase 2a only WRITES this record (claim → run-lane → execute → verify → open-pr persist it via `claim_job`/`set_job_runtime`/`set_job_state`); it never auto-recovers from it. Dead-container auto-recovery, stale-job auto-restart, multi-account lease recovery, crash-after-stage replay, and complex orphan cleanup are Phase 2c (OUT). Workpad-vs-DB reconciliation is #42 (OUT). #51 satisfies the "minimal reconciliation state exists" criterion by documenting this contract here and asserting (e2e + unit) that a post-pipeline `JobRow` carries the reconciliation-critical fields — NO migration (`schema_version` stays 3), NO new struct/table, NO `reconciliation` type.
_Avoid_: recovery state, reconcile table, replay log, durable checkpoint

**Workpad Liveness Exposure**:
The AC2 status block `render_workpad_body` emits so an observer (incl. an over-12-minute run) sees, in the **Overmind Workpad** body, the live-on-observation status: current stage, last heartbeat (the one new `WorkpadClaim.last_heartbeat_at` field, threaded from the re-read `JobRow.last_heartbeat_at`; `n/a` when none), running-command/wait-condition (the `BlockedInfo` reason/action for `pending`/`blocked`, else `stage <stage> running`), continue-waiting (pure `continue_waiting_for(WorkpadState)`), and human-intervention (pure `human_intervention_for(WorkpadState)`). It is derived deterministically from the existing `state`+`stage`+`BlockedInfo` + the one new `last_heartbeat_at` field — NO new **Workpad State**, NO new **Reason Code**, NO migration. Phase 2a stages run synchronously: the Workpad exposes status WHEN OBSERVED (between/after stage writes, and for over-budget/`pending`/`blocked` states), NOT mid-stage live telemetry — true real-time telemetry during a running stage is the Phase-2c long-running-container model (OUT).
_Avoid_: live telemetry, heartbeat stream, progress bar, status feed
```

- [ ] **Step 2: Extend the `## Relationships` section**

In `CONTEXT.md`, locate the LAST relationship bullet by content — it is the bullet beginning `- Structured follow-up requests across \`plan.json\`/\`execute.json\`/\`verify.json\` are classified **Blocking Follow-up** vs **Non-Blocking Follow-up**:` and ending `… The duplicate-*dispatch* guard is #51.` (the bullet immediately before the blank line preceding `## Example Dialogue`; anchor by that content). Immediately **after** that bullet (before the blank line preceding `## Example Dialogue`), append:

```markdown
- Before a new **Lane Claim**, `claim-issue` runs the read-only **Duplicate-Dispatch Guard** (`dispatch_guard::guard_dispatch` → `find_job_by_issue` → the pure `classify_dispatch`) and acts on the returned **Dispatch Verdict**: no prior row → `Allow` → the unchanged claim flow; ANY prior row → a reject/surface verdict → a loud stderr line + exit 2 + NO `claim_job` (a second lane/PR for an issue with an active job, an active PR via `JobRow.pr_number.is_some()`, or a `pending`/`blocked`/`pr_opened` **Overmind Workpad** is rejected; an ambiguous/`failed` prior attempt is surfaced as `failed`/`pending`, not a new lane). The guard is READ-ONLY (no Workpad write/correction — that is #42; no recovery — that is Phase 2c) and there is no `--force`/auto-retry (Phase 2a "no stale-job auto-restart"). No new **Reason Code** (`ActiveOvermindPrExists` is referenced only for the `RejectActivePr` label); no migration; `schema_version` stays 3.
- The existing **Runtime Durable Record** (`JobRow`) IS the minimal **Reconciliation State** for Phase-2c recovery: Phase 2a only WRITES it (claim → run-lane → execute → verify → open-pr) and never auto-recovers from it; #51 documents the Phase-2c-seed contract and asserts a post-pipeline `JobRow` carries the reconciliation-critical fields (`worktree_path`, `branch_name`, `stage_output_path`, `pr_number`, `pr_url`, `last_heartbeat_at`, `state`, `stage`) — NO migration, NO new struct/table. Dead-container/stale-job/lease/replay/orphan recovery and Workpad-vs-DB reconciliation are Phase 2c / #42 (OUT of #51).
- The **Overmind Workpad** body exposes **Workpad Liveness Exposure** — a deterministic AC2 status block in `render_workpad_body` (current stage, last heartbeat or `n/a`, running-command/wait-condition, continue-waiting, human-intervention) derived from the existing `state`+`stage`+`BlockedInfo` plus the ONE new additive `WorkpadClaim.last_heartbeat_at: Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`; the value is already the #47 v3 `JobRow.last_heartbeat_at` — NO migration; serde-default so already-persisted Workpad bodies still parse). Phase 2a stages run synchronously; the Workpad exposes status when observed, not mid-stage live telemetry (that is Phase 2c). NO new **Workpad State** (the closed 8-variant set is unchanged), NO new **Reason Code**.
```

- [ ] **Step 3: Confirm no code compilation broke (docs-only change)**

Run: `cargo test -p overmind --test docs 2>&1 | tail -3`
Expected: PASS — the `docs` integration test stays green (it reads `Brainstorming.md`, not `CONTEXT.md`; it confirms no code or compile broke, NOT that the CONTEXT.md prose is validated — CONTEXT.md is untested by design, consistent with #46/#47/#48/#49/#50). No code changed, so the full suite is unaffected; the cumulative count stays **453**.

- [ ] **Step 4: Commit**

```bash
git add CONTEXT.md
git commit -m "$(cat <<'EOF'
Issue 51: scaffolding — domain language (Duplicate-Dispatch Guard, Dispatch Verdict, Reconciliation State, Workpad Liveness Exposure)

Add the Phase 2a #51 domain terms (Duplicate-Dispatch Guard, Dispatch
Verdict, Reconciliation State, Workpad Liveness Exposure) and the three
relationships freezing the D1/D2/D3/D4/D6/D7 contract: the read-only
pre-dispatch guard runs BEFORE a new Lane Claim in claim-issue and the
allow/deny is binary on prior-row presence (never a jobs.state equality
— the #50 T3/T5 footgun); the existing durable JobRow IS the minimal
Phase-2c reconciliation seed (Phase 2a only WRITES it, never
auto-recovers); the Overmind Workpad exposes a deterministic AC2 status
block derived from state+stage+BlockedInfo plus the ONE new additive
WorkpadClaim.last_heartbeat_at field (no migration; no new
WorkpadState/ReasonCode). The guard is READ-ONLY (no Workpad
correction — #42; no recovery — Phase 2c) with no --force/auto-retry.
No behaviour change.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: `dispatch_guard` module skeleton + `DispatchVerdict` + pure `classify_dispatch` + exhaustive unit tests

Create the new module with the public `DispatchVerdict` enum (D2) and the PURE `classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict` (NO I/O — input pre-read, D1/D2) so it is exhaustively unit-tested WITHOUT sqlite. The thin `guard_dispatch` orchestrator + the `run_claim_issue` wiring are Task 3. This task wires `pub mod dispatch_guard;` into `lib.rs`.

**Files:**
- Modify: `crates/master/src/lib.rs`
- Create: `crates/master/src/dispatch_guard.rs`

> **Anchor every edit by content — line numbers WILL have drifted across #46–#50.**

- [ ] **Step 1: Wire the module into `lib.rs`**

In `crates/master/src/lib.rs`, locate the module-decl block by content — it is the contiguous run of `pub mod <name>;` lines (alphabetical). Find the exact line `pub mod daemon;` and the line immediately after it `pub mod heartbeat;`. Insert `pub mod dispatch_guard;` BETWEEN them (alphabetical order: `daemon` < `dispatch_guard` < `heartbeat`):

```rust
pub mod daemon;
pub mod dispatch_guard;
pub mod heartbeat;
```

- [ ] **Step 2: Create the module skeleton with `DispatchVerdict` + the pure `classify_dispatch` + a stub `guard_dispatch`**

Create `crates/master/src/dispatch_guard.rs` with this exact content (the stub `guard_dispatch` returns `unimplemented!()` so Step 5's `classify_dispatch` tests compile-and-pass while Task 3 fills `guard_dispatch`; the `classify_dispatch` body is the FINAL D2 logic — Step 5 pins it):

```rust
//! The master-owned **Duplicate-Dispatch Guard** (Issue #51). This is
//! NOT a stage gate and NOT reconciliation: it is a READ-ONLY
//! pre-dispatch go/no-go check run BEFORE a new Lane Claim in
//! `claim-issue`. It mirrors the #47 `lane.rs` / #50 `pr_lifecycle.rs`
//! precedent of a dedicated module for a distinct master-owned concern;
//! `plan_gate.rs`/`gate_*`/`run_*_stage`/`pr_lifecycle.rs` are
//! byte-UNCHANGED by it.
//!
//! Split deliberately:
//!  * `classify_dispatch` — a PURE classifier (NO I/O; input pre-read)
//!    so it is exhaustively unit-tested without sqlite. The allow/deny
//!    is BINARY on whether a prior `JobRow` exists for the issue
//!    (`None` → `Allow`; ANY `Some(row)` → a reject/surface verdict) —
//!    NEVER a `jobs.state` equality. This structurally dodges the #50
//!    T3/T5 footgun class (a precondition gating on a single expected
//!    `jobs.state` breaks once the state advances on a prior run): the
//!    decision is "has this issue ever been claimed?", not "is it in
//!    state X?". A new lane NEVER auto-starts when a prior row exists —
//!    this is also exactly Phase-2a's "no stale-job auto-restart"
//!    exclusion (#51 does NOT auto-replace/auto-retry; there is no
//!    `--force`).
//!  * `guard_dispatch` — a thin async orchestrator: ONE
//!    `state.find_job_by_issue(issue as i64)` read (READ-ONLY — NO
//!    Workpad write, NO state mutation, NO recovery) then
//!    `classify_dispatch`. Rejection is conveyed by the
//!    [`DispatchVerdict`] variant + a loud CLI stderr line + exit 2 —
//!    never a new `ReasonCode` and never a Workpad write
//!    (`ActiveOvermindPrExists` is referenced only for the
//!    `RejectActivePr` operator label). Workpad-vs-DB correction is #42;
//!    dead-container/stale-job/lease/replay/orphan recovery is Phase 2c
//!    — BOTH out of #51.

use crate::state::{JobRow, StateStore};
use anyhow::Result;

/// The pre-dispatch decision. The allow/deny is BINARY on prior-row
/// presence (see [`classify_dispatch`]); the variant is chosen ONLY for
/// the operator stderr message + AC mapping, never for the allow/deny.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchVerdict {
    /// The issue has never been claimed (`find_job_by_issue` → `None`):
    /// proceed to the unchanged claim flow.
    Allow,
    /// A prior row exists AND `pr_number.is_some()` — an active Overmind
    /// PR (the robust `pr_number` check per the #50 T3/T5 lesson, NOT a
    /// `state=="pr_opened"` equality). AC3 "active PR".
    RejectActivePr { number: String, url: String },
    /// A prior row exists, no PR, and `state ∈ {claimed, planning,
    /// executing, verifying, reviewable}` — an active Overmind job.
    /// AC3 "active job".
    RejectActiveJob { state: String },
    /// A prior row exists, no PR, and `state ∈ {pending, blocked,
    /// pr_opened}` — the Workpad is occupied. AC3 "pending/blocked/
    /// pr_opened Workpad".
    RejectWorkpadOccupied { state: String },
    /// A prior row exists, no PR, and any other `state` string (incl.
    /// `failed` and any unknown value) — an ambiguous prior attempt
    /// surfaced as failed/pending, NOT a new lane. AC4.
    SurfaceAmbiguous { state: String },
}

/// PURE (no I/O — input pre-read). The allow/deny is BINARY on prior-row
/// presence; `Some(row)` ALWAYS yields a reject/surface verdict (a new
/// lane NEVER auto-starts when a prior row exists — Phase-2a "no
/// stale-job auto-restart"). The variant (operator message + AC mapping
/// ONLY) follows the D2 priority:
///  1. `row.pr_number.is_some()`            → `RejectActivePr`   (AC3 PR)
///  2. active state set                      → `RejectActiveJob`  (AC3 job)
///  3. {pending, blocked, pr_opened}         → `RejectWorkpadOccupied` (AC3 wp)
///  4. else (incl. `failed`/unknown)         → `SurfaceAmbiguous` (AC4)
///
/// Total: the `else` catch-all guarantees no panic on any string.
pub fn classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict {
    let row = match existing {
        // Binary: never claimed → the ONLY Allow path.
        None => return DispatchVerdict::Allow,
        Some(r) => r,
    };
    // ANY prior row → reject/surface. The variant is for the message
    // only; it is NEVER the allow/deny discriminant (T3/T5-proof).
    if let Some(number) = row.pr_number.clone() {
        // Presence of a PR number — with or without a URL — is the
        // robust active-PR discriminant (the #50 T3/T5 lesson:
        // presence, NOT a state equality). A missing URL degrades to
        // "" so the verdict still carries the number.
        return DispatchVerdict::RejectActivePr {
            number,
            url: row.pr_url.clone().unwrap_or_default(),
        };
    }
    match row.state.as_str() {
        "claimed" | "planning" | "executing" | "verifying" | "reviewable" => {
            DispatchVerdict::RejectActiveJob {
                state: row.state.clone(),
            }
        }
        "pending" | "blocked" | "pr_opened" => DispatchVerdict::RejectWorkpadOccupied {
            state: row.state.clone(),
        },
        _ => DispatchVerdict::SurfaceAmbiguous {
            state: row.state.clone(),
        },
    }
}

/// Thin async orchestrator: ONE `find_job_by_issue` read (READ-ONLY — NO
/// Workpad write, NO state mutation) then the pure [`classify_dispatch`].
/// `Err` = genuine infra (sqlite) only. Filled in Task 3.
pub async fn guard_dispatch(issue_number: u64, state: &StateStore) -> Result<DispatchVerdict> {
    let _ = (issue_number, state);
    unimplemented!("guard_dispatch is implemented in Task 3")
}
```

- [ ] **Step 3: Confirm the crate compiles with the new module wired in**

Run: `cargo build -p overmind 2>&1 | tail -5`
Expected: builds clean (the stub `guard_dispatch` compiles; `classify_dispatch` is the final logic; `unimplemented!()` is allowed in a non-test build — it is replaced in Task 3). A `dead_code`/`unused` warning is acceptable at this step only (the new pub items are not yet called until Task 3 wires `run_claim_issue`); clippy is run as the hard gate in Task 6.

- [ ] **Step 4: Write the failing exhaustive `classify_dispatch` unit tests**

Append this `#[cfg(test)] mod dispatch_guard_tests` to the END of `crates/master/src/dispatch_guard.rs` (these test `classify_dispatch` ONLY — no sqlite; the `guard_dispatch`-over-`StateStore` tests are Task 3). The `job_row` helper builds a full `JobRow` field-for-field (the exact 19 fields verified in-tree at `crates/master/src/state.rs`):

```rust
#[cfg(test)]
mod dispatch_guard_tests {
    use super::*;

    /// A full `JobRow` with the given `state`/`pr_number`/`pr_url`. All
    /// other fields are deterministic non-empty placeholders (the 19
    /// fields verified in-tree at `state.rs`).
    fn job_row(state: &str, pr_number: Option<&str>, pr_url: Option<&str>) -> JobRow {
        JobRow {
            job_id: "job-xyz".into(),
            attempt_id: "job-xyz-1".into(),
            issue_number: 51,
            state: state.into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeef".into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-18T00:00:00.000Z".into(),
            updated_at: "2026-05-18T00:00:01.000Z".into(),
            worktree_path: Some("/tmp/overmind-lanes-abc/issue-51".into()),
            container_id: None,
            stage_output_path: Some("/tmp/overmind-lanes-abc/issue-51/.overmind".into()),
            branch_name: Some("overmind/issue-51".into()),
            pr_number: pr_number.map(|s| s.to_string()),
            pr_url: pr_url.map(|s| s.to_string()),
            last_heartbeat_at: Some("2026-05-18T00:00:01.000Z".into()),
        }
    }

    #[test]
    fn none_is_the_only_allow_path() {
        // Binary rule: the issue was never claimed → Allow. This is the
        // ONLY Allow path; every Some(row) below is a reject/surface.
        assert_eq!(classify_dispatch(None), DispatchVerdict::Allow);
    }

    #[test]
    fn pr_number_some_is_reject_active_pr_regardless_of_state() {
        // The robust `pr_number.is_some()` check per the #50 T3/T5
        // lesson — NOT a `state=="pr_opened"` equality. Even a
        // "reviewable" or "claimed" state with a pr_number is an
        // active PR.
        for st in ["pr_opened", "reviewable", "claimed", "failed", "anything"] {
            let r = job_row(st, Some("777"), Some("https://x/pull/777"));
            assert_eq!(
                classify_dispatch(Some(&r)),
                DispatchVerdict::RejectActivePr {
                    number: "777".into(),
                    url: "https://x/pull/777".into()
                },
                "state={st} with a pr_number must be RejectActivePr"
            );
        }
    }

    #[test]
    fn pr_number_without_url_is_still_reject_active_pr() {
        let r = job_row("pr_opened", Some("777"), None);
        assert_eq!(
            classify_dispatch(Some(&r)),
            DispatchVerdict::RejectActivePr {
                number: "777".into(),
                url: String::new()
            }
        );
    }

    #[test]
    fn each_active_state_without_pr_is_reject_active_job() {
        for st in ["claimed", "planning", "executing", "verifying", "reviewable"] {
            let r = job_row(st, None, None);
            assert_eq!(
                classify_dispatch(Some(&r)),
                DispatchVerdict::RejectActiveJob { state: st.into() },
                "active state {st} (no pr) must be RejectActiveJob"
            );
        }
    }

    #[test]
    fn pending_blocked_pr_opened_without_pr_is_reject_workpad_occupied() {
        for st in ["pending", "blocked", "pr_opened"] {
            let r = job_row(st, None, None);
            assert_eq!(
                classify_dispatch(Some(&r)),
                DispatchVerdict::RejectWorkpadOccupied { state: st.into() },
                "occupied state {st} (no pr) must be RejectWorkpadOccupied"
            );
        }
    }

    #[test]
    fn failed_without_pr_is_surface_ambiguous() {
        let r = job_row("failed", None, None);
        assert_eq!(
            classify_dispatch(Some(&r)),
            DispatchVerdict::SurfaceAmbiguous {
                state: "failed".into()
            }
        );
    }

    #[test]
    fn unknown_state_without_pr_is_surface_ambiguous_total_no_panic() {
        // Totality: any arbitrary string falls through to
        // SurfaceAmbiguous — never a panic (the D2 `else` catch-all).
        for st in ["", "weird", "PLANNING", "reviewable ", "42", "claimed\n"] {
            let r = job_row(st, None, None);
            assert_eq!(
                classify_dispatch(Some(&r)),
                DispatchVerdict::SurfaceAmbiguous { state: st.into() },
                "arbitrary state {st:?} must be total → SurfaceAmbiguous"
            );
        }
    }

    #[test]
    fn pr_number_priority_beats_an_active_state() {
        // D2 priority (1) pr_number wins over (2) active-state: a
        // "reviewable" row WITH a pr_number is RejectActivePr, not
        // RejectActiveJob.
        let r = job_row("reviewable", Some("9"), Some("u"));
        assert_eq!(
            classify_dispatch(Some(&r)),
            DispatchVerdict::RejectActivePr {
                number: "9".into(),
                url: "u".into()
            }
        );
    }

    #[test]
    fn pr_number_priority_beats_pending_blocked() {
        // D2 priority (1) pr_number wins over (3) pending/blocked: a
        // "blocked" row WITH a pr_number is RejectActivePr.
        let r = job_row("blocked", Some("9"), Some("u"));
        assert_eq!(
            classify_dispatch(Some(&r)),
            DispatchVerdict::RejectActivePr {
                number: "9".into(),
                url: "u".into()
            }
        );
    }

    #[test]
    fn any_some_row_is_never_allow() {
        // The binary-on-None rule, pinned exhaustively: NO Some(row),
        // for ANY state/pr combination, is ever Allow.
        for st in [
            "claimed", "planning", "executing", "verifying", "reviewable", "pending",
            "blocked", "pr_opened", "failed", "unknown", "",
        ] {
            for pr in [None, Some(("1", "u"))] {
                let r = job_row(st, pr.map(|p| p.0), pr.map(|p| p.1));
                assert_ne!(
                    classify_dispatch(Some(&r)),
                    DispatchVerdict::Allow,
                    "Some(row) state={st} pr={pr:?} must NEVER be Allow"
                );
            }
        }
    }

    #[test]
    fn allow_is_exactly_iff_none() {
        // The binary rule, both directions: Allow ⟺ None.
        assert_eq!(classify_dispatch(None), DispatchVerdict::Allow);
        assert_ne!(
            classify_dispatch(Some(&job_row("claimed", None, None))),
            DispatchVerdict::Allow
        );
    }

    #[test]
    fn verdict_derives_debug_clone_partialeq_eq() {
        // D2 requires Debug/Clone/PartialEq/Eq on DispatchVerdict.
        let v = DispatchVerdict::RejectActiveJob {
            state: "planning".into(),
        };
        let c = v.clone();
        assert_eq!(v, c);
        assert!(format!("{v:?}").contains("RejectActiveJob"));
        assert!(DispatchVerdict::Allow == DispatchVerdict::Allow);
    }
}
```

- [ ] **Step 5: Run the `classify_dispatch` tests to verify they pass**

Run: `cargo test -p overmind dispatch_guard_tests 2>&1 | tail -8`
Expected: PASS — all 12 `dispatch_guard_tests` (`none_is_the_only_allow_path`, `pr_number_some_is_reject_active_pr_regardless_of_state`, `pr_number_without_url_is_still_reject_active_pr`, `each_active_state_without_pr_is_reject_active_job`, `pending_blocked_pr_opened_without_pr_is_reject_workpad_occupied`, `failed_without_pr_is_surface_ambiguous`, `unknown_state_without_pr_is_surface_ambiguous_total_no_panic`, `pr_number_priority_beats_an_active_state`, `pr_number_priority_beats_pending_blocked`, `any_some_row_is_never_allow`, `allow_is_exactly_iff_none`, `verdict_derives_debug_clone_partialeq_eq`) green. (`classify_dispatch` is the final D2 logic; `guard_dispatch` is still `unimplemented!()` but no test calls it yet, so it does not run.)

- [ ] **Step 6: Prove the merged suites + `heartbeat_db` are UNCHANGED-green + count**

Run: `cargo test --workspace > /tmp/t51.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t51.txt | tail -1; grep '^test result:' /tmp/t51.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `465 passed, 1 ignored` — the 453 baseline + 12 new `dispatch_guard_tests` (the merged #45+#46+#47+#48+#49+#50 suite unchanged-green; `heartbeat_db` `version == 3` unchanged; `plan_gate.rs`/`pr_lifecycle.rs`/`claim.rs`/`workpad.rs` byte-UNCHANGED so far — arithmetic in Self-Review §5, which is canonical).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/dispatch_guard.rs
git commit -m "$(cat <<'EOF'
Issue 51: dispatch_guard — DispatchVerdict + pure classify_dispatch (D1/D2)

New crates/master/src/dispatch_guard.rs (+ pub mod dispatch_guard; in
lib.rs, alphabetical between daemon and heartbeat — the #47 lane.rs /
#50 pr_lifecycle.rs precedent for a distinct master-owned concern).
DispatchVerdict { Allow, RejectActivePr {number,url}, RejectActiveJob
{state}, RejectWorkpadOccupied {state}, SurfaceAmbiguous {state} }
(Debug/Clone/PartialEq/Eq). The PURE classify_dispatch(Option<&JobRow>)
-> DispatchVerdict: the allow/deny is BINARY on prior-row presence
(None → Allow is the ONLY allow path; ANY Some(row) → a reject/surface
verdict) — NEVER a jobs.state equality (structurally dodges the #50
T3/T5 footgun). The variant (operator message + AC mapping only)
follows the D2 priority: pr_number.is_some() → RejectActivePr; else
active state → RejectActiveJob; else pending/blocked/pr_opened →
RejectWorkpadOccupied; else (incl. failed/unknown) → SurfaceAmbiguous
(total — no panic on any string). guard_dispatch is a stub
(unimplemented!()) filled in Task 3. 12 exhaustive sqlite-free unit
tests pin the binary-on-None rule + the priority chain + totality. No
behaviour change to any merged path (workspace 465 passed, 1 ignored).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `guard_dispatch` orchestrator (READ-ONLY) + `run_claim_issue` wiring + tests over a real `StateStore`

Fill `guard_dispatch` (the single `find_job_by_issue` read, READ-ONLY — NO Workpad write, NO state mutation, D1/D7) and wire it into `run_claim_issue` BEFORE `claim::claim_issue` (a non-`Allow` verdict → a loud specific stderr line + exit 2 + NO `claim_job`; `Allow` → the unchanged claim flow; infra `Err` → exit 1, D7). Add `guard_dispatch` tests over a real on-disk `StateStore` fixture.

**Files:**
- Modify: `crates/master/src/dispatch_guard.rs` (replace the `guard_dispatch` stub; add the `guard_dispatch` tests to `dispatch_guard_tests`)
- Modify: `crates/master/src/main.rs` (wire the guard into `run_claim_issue`)

> **Anchor every edit by content — line numbers WILL have drifted across #46–#50.**

- [ ] **Step 1: Replace the `guard_dispatch` stub with the real READ-ONLY orchestrator**

In `crates/master/src/dispatch_guard.rs`, FIRST re-add `Context` to the anyhow import: locate the import line by content — `use anyhow::Result;` (the Task-2 clippy-synced form, where `Context` was unused) — and change it to `use anyhow::{Context, Result};` (Task 3's `guard_dispatch` body uses `.context(...)`, so `Context` is now used — this is the natural staged re-add, mirroring #50's Task-2→Task-3 `Context` evolution; without it the crate would not compile). Then locate the function by content — the `pub async fn guard_dispatch(issue_number: u64, state: &StateStore) -> Result<DispatchVerdict>` whose body is the two lines `let _ = (issue_number, state);` and `unimplemented!("guard_dispatch is implemented in Task 3")`. Replace the ENTIRE function (signature unchanged) with:

```rust
/// Thin async orchestrator: ONE `find_job_by_issue` read (READ-ONLY —
/// NO Workpad write, NO state mutation, NO recovery; Workpad-vs-DB
/// correction is #42, dead-container/stale-job/lease/replay/orphan
/// recovery is Phase 2c — BOTH out of #51) then the pure
/// [`classify_dispatch`]. `Err` = genuine infra (sqlite) only; the
/// caller maps a non-`Allow` verdict to a loud stderr line + exit 2 +
/// NO `claim_job`, and an `Err` to exit 1.
pub async fn guard_dispatch(issue_number: u64, state: &StateStore) -> Result<DispatchVerdict> {
    let existing = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("dispatch guard: reading the prior Lane Claim")?;
    Ok(classify_dispatch(existing.as_ref()))
}
```

- [ ] **Step 2: Add the `guard_dispatch`-over-`StateStore` tests**

In `crates/master/src/dispatch_guard.rs`, inside `mod dispatch_guard_tests`, add these tests AFTER `verdict_derives_debug_clone_partialeq_eq` (still inside the `mod`). They use a real on-disk `StateStore` (the in-tree `state.rs` `v3_tests` idiom: `tempfile::tempdir()` + `sqlite://` + `StateStore::open` + `claim_job` + `set_job_state`). The `claimed_store` helper claims issue 51 then advances it to a target state:

```rust
    use crate::state::StateStore;

    /// A real on-disk StateStore with issue 51 claimed and advanced to
    /// `state` (the `v3_tests` fixture idiom). Returns the store + the
    /// tempdir guard (keep it alive for the test's duration).
    async fn claimed_store(state_str: &str) -> (StateStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store.claim_job(&job_row("claimed", None, None)).await.unwrap();
        if state_str != "claimed" {
            store
                .set_job_state("job-xyz", state_str, "plan", "2026-05-18T00:00:02.000Z")
                .await
                .unwrap();
        }
        (store, dir)
    }

    #[tokio::test]
    async fn guard_dispatch_allows_a_never_claimed_issue() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        // Issue 51 was never claimed → find_job_by_issue None → Allow.
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::Allow
        );
    }

    #[tokio::test]
    async fn guard_dispatch_rejects_an_active_job() {
        let (store, _d) = claimed_store("planning").await;
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectActiveJob {
                state: "planning".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_rejects_a_pending_workpad() {
        let (store, _d) = claimed_store("pending").await;
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectWorkpadOccupied {
                state: "pending".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_rejects_a_blocked_workpad() {
        let (store, _d) = claimed_store("blocked").await;
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectWorkpadOccupied {
                state: "blocked".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_surfaces_a_failed_prior_attempt() {
        let (store, _d) = claimed_store("failed").await;
        // AC4: an ambiguous/failed prior attempt is surfaced, NOT a new
        // lane.
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::SurfaceAmbiguous {
                state: "failed".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_rejects_an_active_pr_via_pr_number() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        // Persist a row that already carries pr_number/pr_url (the #50
        // open-pr persisted shape): RejectActivePr regardless of state.
        store
            .claim_job(&job_row("pr_opened", Some("777"), Some("https://x/pull/777")))
            .await
            .unwrap();
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectActivePr {
                number: "777".into(),
                url: "https://x/pull/777".into()
            }
        );
    }

    #[tokio::test]
    async fn guard_dispatch_uses_the_most_recent_row_for_the_issue() {
        // find_job_by_issue returns the MOST-RECENT row (ORDER BY
        // created_at DESC, rowid DESC). A later row in "blocked"
        // supersedes an earlier "claimed" — the guard reads the latest.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let mut first = job_row("claimed", None, None);
        first.job_id = "job-old".into();
        first.attempt_id = "job-old-1".into();
        store.claim_job(&first).await.unwrap();
        let mut second = job_row("blocked", None, None);
        second.job_id = "job-new".into();
        second.attempt_id = "job-new-1".into();
        store.claim_job(&second).await.unwrap();
        assert_eq!(
            guard_dispatch(51, &store).await.unwrap(),
            DispatchVerdict::RejectWorkpadOccupied {
                state: "blocked".into()
            }
        );
    }
```

- [ ] **Step 3: Run the new `guard_dispatch` tests to verify they pass**

Run: `cargo test -p overmind dispatch_guard_tests 2>&1 | tail -10`
Expected: PASS — the 12 Task-2 `classify_dispatch` tests STILL green PLUS the 7 new `guard_dispatch` tests (`guard_dispatch_allows_a_never_claimed_issue`, `guard_dispatch_rejects_an_active_job`, `guard_dispatch_rejects_a_pending_workpad`, `guard_dispatch_rejects_a_blocked_workpad`, `guard_dispatch_surfaces_a_failed_prior_attempt`, `guard_dispatch_rejects_an_active_pr_via_pr_number`, `guard_dispatch_uses_the_most_recent_row_for_the_issue`) green = 19 `dispatch_guard_tests`.

- [ ] **Step 4: Wire the guard into `run_claim_issue` BEFORE `claim::claim_issue`**

In `crates/master/src/main.rs`, locate `run_claim_issue` by content (the `fn run_claim_issue(config_path: &std::path::Path, issue_number: u64, repo_path: &std::path::Path, account: &str, lane: &str) -> ExitCode`). Inside its `rt.block_on(async move { … })`, locate by content the block that opens the state store and the line immediately after it that builds the `ClaimRequest`:

```rust
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        let req = overmind::claim::ClaimRequest {
```

Insert the duplicate-dispatch guard BETWEEN the closing `};` of the `let state = match … ;` block and the `let req = overmind::claim::ClaimRequest {` line, so the final code reads EXACTLY (the `let state = …` block and the `let req = …` line are byte-UNCHANGED — only the guard block is inserted between them):

```rust
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Duplicate-dispatch guard (#51, D1/D2/D6/D7): a READ-ONLY
        // pre-dispatch go/no-go check BEFORE the new Lane Claim. The
        // allow/deny is binary on whether the issue was ever claimed
        // (NOT a jobs.state equality — the #50 T3/T5 footgun). A
        // non-Allow verdict is the operator-precondition family: a loud
        // specific stderr line + exit 2 + NO claim_job (no new lane).
        // The guard NEVER writes/corrects the Workpad (that is #42) and
        // implements NO recovery (that is Phase 2c). There is no
        // --force/auto-retry (Phase-2a "no stale-job auto-restart").
        // ActiveOvermindPrExists is referenced only for the
        // RejectActivePr operator label (no new ReasonCode).
        match overmind::dispatch_guard::guard_dispatch(issue_number, &state).await {
            Ok(overmind::dispatch_guard::DispatchVerdict::Allow) => {}
            Ok(overmind::dispatch_guard::DispatchVerdict::RejectActivePr { number, url }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: not starting a new lane: issue {issue_number} already has an active PR \
                     (#{number} {url}) [{}]",
                    overmind::stage::ReasonCode::ActiveOvermindPrExists.as_str()
                );
                return ExitCode::from(2);
            }
            Ok(overmind::dispatch_guard::DispatchVerdict::RejectActiveJob { state: s }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: not starting a new lane: issue {issue_number} already has an active job \
                     (state: {s})"
                );
                return ExitCode::from(2);
            }
            Ok(overmind::dispatch_guard::DispatchVerdict::RejectWorkpadOccupied { state: s }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: not starting a new lane: issue {issue_number} already has an occupied \
                     Workpad (state: {s})"
                );
                return ExitCode::from(2);
            }
            Ok(overmind::dispatch_guard::DispatchVerdict::SurfaceAmbiguous { state: s }) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: not starting a new lane: issue {issue_number} has an ambiguous prior \
                     attempt (state: {s}); surface it as failed/pending instead of starting another \
                     lane"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: claim-issue infrastructure failure: dispatch guard: {e:#}"
                );
                return ExitCode::from(1);
            }
        }
        let req = overmind::claim::ClaimRequest {
```

This is purely additive: the guard runs AFTER `StateStore::open` and BEFORE the `ClaimRequest` build / `claim::claim_issue` call. On `Allow` the `{}` arm falls through to the byte-UNCHANGED existing claim flow; every non-`Allow` verdict returns early (exit 2) WITHOUT building the `ClaimRequest` or calling `claim::claim_issue` (no `claim_job` insert). `repo_default_branch`/`init_tracing`/the `ClaimRequest` build/the `claim::claim_issue` match/every other handler are byte-UNCHANGED.

- [ ] **Step 5: Confirm it compiles + the CLI verb is wired**

Run: `cargo build -p overmind 2>&1 | tail -5`
Expected: builds clean (the `unimplemented!()` is gone; `overmind::dispatch_guard::{guard_dispatch, DispatchVerdict}` and `overmind::stage::ReasonCode::ActiveOvermindPrExists` resolve; the guard is now called so the prior dead-code warning clears).

- [ ] **Step 6: Prove the merged suites + `heartbeat_db` are UNCHANGED-green + count**

Run: `cargo test --workspace > /tmp/t51.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t51.txt | tail -1; grep '^test result:' /tmp/t51.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `472 passed, 1 ignored` — the 453 baseline + 12 Task-2 + 7 Task-3 `dispatch_guard_tests` = 19 net-new in `dispatch_guard` (the merged #45+#46+#47+#48+#49+#50 suite unchanged-green; `claim_tests` unchanged — the guard is BEFORE `claim::claim_issue` and `claim.rs` is byte-UNCHANGED this task; `heartbeat_db` `version == 3` unchanged — arithmetic in Self-Review §5, which is canonical).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/dispatch_guard.rs crates/master/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 51: dispatch_guard + cli — guard_dispatch (READ-ONLY) + run_claim_issue wiring (D1/D6/D7)

guard_dispatch(issue_number, &StateStore) -> Result<DispatchVerdict>:
ONE find_job_by_issue read (READ-ONLY — NO Workpad write, NO state
mutation, NO recovery; #42 reconciliation + Phase-2c recovery are OUT)
then the pure classify_dispatch. Wired into run_claim_issue BETWEEN
StateStore::open and the ClaimRequest build (before claim::claim_issue):
Allow → the unchanged claim flow; non-Allow → a loud specific stderr
line + exit 2 + NO claim_job (no new lane); infra Err → exit 1. The
RejectActivePr message references ReasonCode::ActiveOvermindPrExists
only as the operator label (no new ReasonCode; no --force/auto-retry —
Phase-2a "no stale-job auto-restart"). 7 new guard_dispatch tests over
a real on-disk StateStore (the v3_tests fixture idiom) incl. the
most-recent-row semantics. claim.rs/plan_gate.rs/pr_lifecycle.rs
byte-UNCHANGED this task; heartbeat_db version==3 unchanged (workspace
472 passed, 1 ignored).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: AC2 Workpad Liveness Exposure — one `WorkpadClaim` field + the ≤3 one-line threading + pure helpers + the `render_workpad_body` AC2 block

Add EXACTLY ONE new `WorkpadClaim` field `last_heartbeat_at: Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]` — NO migration, the value is already in the DB as `JobRow.last_heartbeat_at`, D4/D8), the pure unit-tested helpers `continue_waiting_for`/`human_intervention_for`, the deterministic e2e-greppable AC2 status block in `render_workpad_body`, and thread the field by ≤1 additive line each at the Workpad-claim build sites (`claim.rs` × 2 — both `claim_issue` state-Claimed and `block_invalid_workflow` state-Blocked, `plan_gate::write_workpad`, `pr_lifecycle::write_pr_workpad`). The existing `workpad_tests` (incl. `assert_eq!(all.len(), 8)` and the render/json tests) stay green.

**Files:**
- Modify: `crates/master/src/workpad.rs` (the one new `WorkpadClaim` field + the two pure helpers + the `render_workpad_body` AC2 block + the `workpad_tests` fixture + new AC2 tests)
- Modify: `crates/master/src/claim.rs` (≤1 additive line in EACH of the two `WorkpadClaim { … }` builds (`claim_issue` claimed + `block_invalid_workflow`))
- Modify: `crates/master/src/plan_gate.rs` (≤1 additive line in `write_workpad`'s `WorkpadClaim` build)
- Modify: `crates/master/src/pr_lifecycle.rs` (≤1 additive line in `write_pr_workpad`'s `WorkpadClaim` build)

> **Anchor every edit by content — line numbers WILL have drifted across #46–#50.** The closed `WorkpadState` 8-variant enum is UNCHANGED; the ONLY struct change is the single additive `WorkpadClaim.last_heartbeat_at` field.

- [ ] **Step 1: Add the one new `WorkpadClaim` field**

In `crates/master/src/workpad.rs`, locate the `pub struct WorkpadClaim { … }` by content (the struct whose last field is `#[serde(default, skip_serializing_if = "Option::is_none", flatten)] pub blocked: Option<BlockedInfo>,`). Add the ONE new field `last_heartbeat_at` IMMEDIATELY BEFORE the `blocked` field (so `blocked` stays last — the `flatten` must remain the final field for serde). The struct's other 11 fields are byte-UNCHANGED:

```rust
    pub stage: String,
    pub updated_at: String,
    /// AC2 (#51): the last recorded heartbeat, threaded from the
    /// re-read `JobRow.last_heartbeat_at`. `serde(default,
    /// skip_serializing_if)` means NO migration (the value is already
    /// the #47 v3 `jobs.last_heartbeat_at` TEXT column) and
    /// already-persisted Workpad bodies (written before #51) still
    /// parse (the field defaults to `None`). It is `None` at claim time
    /// (no heartbeat yet) and `Some` once a stage/lane persisted one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", flatten)]
    pub blocked: Option<BlockedInfo>,
}
```

- [ ] **Step 2: Add the two pure helpers + the AC2 status block in `render_workpad_body`**

In `crates/master/src/workpad.rs`, locate `pub fn render_workpad_body(c: &WorkpadClaim) -> String` by content. Add the two pure helpers IMMEDIATELY BEFORE it, and replace the function's final `format!` so the AC2 status block is emitted between the human summary and the ```json fence. The current tail of the function is:

```rust
    format!("{WORKPAD_HEADING}\n\n{summary}\n\n```json\n{json}\n```\n")
}
```

Replace EXACTLY that `format!(...)` line + the closing `}` of `render_workpad_body` with the AC2 block build + the new `format!`, and add the two helpers before the function. The full replacement (the helpers go before `pub fn render_workpad_body`; the AC2 block + new `format!` replace the old single-line `format!`):

```rust
/// AC2 (#51), PURE: can the job keep waiting (no human needed *yet*)?
/// Active states + `Pending` can keep waiting; `Blocked`/`Failed` →
/// false (needs a human); `PrOpened` → false (done, nothing to wait
/// for). Closed-enum exhaustive — NO new `WorkpadState`.
pub fn continue_waiting_for(state: WorkpadState) -> bool {
    match state {
        WorkpadState::Claimed
        | WorkpadState::Planning
        | WorkpadState::Executing
        | WorkpadState::Verifying
        | WorkpadState::Pending => true,
        WorkpadState::PrOpened | WorkpadState::Blocked | WorkpadState::Failed => false,
    }
}

/// AC2 (#51), PURE: does this state need human intervention?
/// `Blocked`/`Failed`/`Pending` → true; every active state + `PrOpened`
/// → false. Closed-enum exhaustive — NO new `WorkpadState`.
pub fn human_intervention_for(state: WorkpadState) -> bool {
    match state {
        WorkpadState::Blocked | WorkpadState::Failed | WorkpadState::Pending => true,
        WorkpadState::Claimed
        | WorkpadState::Planning
        | WorkpadState::Executing
        | WorkpadState::Verifying
        | WorkpadState::PrOpened => false,
    }
}

/// Render the canonical Workpad comment body: the exact heading, a one
/// line human summary, the AC2 (#51) Workpad Liveness Exposure status
/// block, then the fenced ```json machine source of truth.
pub fn render_workpad_body(c: &WorkpadClaim) -> String {
    // Compact (single-line) on purpose: a pretty-printed value that
    // itself contains a newline + ```` ``` ```` (e.g. a human_action
    // echoing a fenced snippet) would let `extract_json_block` stop at
    // a false terminator. With one line, the only `\n``` ` is the true
    // closing fence. This is the machine source of truth all later
    // Phase 2a slices (#42 reconcile, #51 dup-dispatch) parse.
    let json = serde_json::to_string(c).expect("WorkpadClaim is always serializable");
    let summary = match &c.blocked {
        Some(b) => format!(
            "**State:** `{}` — reason `{}` ({}). Action: {}",
            c.state.as_str(),
            b.reason,
            b.offending,
            b.human_action
        ),
        None => format!(
            "**State:** `{}` — job `{}` (attempt `{}`), stage `{}`, workflow `{}`.",
            c.state.as_str(),
            c.job_id,
            c.attempt_id,
            c.stage,
            c.workflow_ref
        ),
    };
    // Fence-safe: the summary likewise embeds BlockedInfo.reason/
    // offending/human_action as plain (NOT JSON-encoded) text BEFORE
    // the ```json fence and renders EARLIER than the AC2 block, so a
    // `\n` + ```` ```json ```` here would let `extract_json_block`
    // latch a false fence first. Same newline->space flattening as the
    // AC2 running value; behavior-preserving for every current static
    // human_action (none contain newlines).
    let summary = summary.replace('\n', " ");
    // AC2 (#51) Workpad Liveness Exposure: a deterministic, e2e- and
    // unit-greppable status block exposing the five AC2 items WHEN THE
    // WORKPAD IS OBSERVED. Phase-2a stages run synchronously (no
    // mid-stage live heartbeating — that is the Phase-2c long-running
    // container model, EXCLUDED); this block exposes status between/
    // after stage writes and for over-budget/pending/blocked states.
    // The three derived items are render-time TEXT (NOT new typed JSON
    // fields — the parsed WorkpadClaim contract stays minimal).
    let last_heartbeat = c.last_heartbeat_at.as_deref().unwrap_or("n/a");
    let running = match &c.blocked {
        // pending/blocked carry the wait condition / human action in
        // the existing BlockedInfo (no new field).
        Some(b) => format!("{} — {}", b.reason, b.human_action),
        None => format!("stage {} running", c.stage),
    };
    // Fence-safe + D4 single-line: the running value is embedded as
    // plain (NOT JSON-encoded) text BEFORE the ```json fence. A `\n` +
    // ```` ```json ```` inside reason/human_action would let
    // `extract_json_block` latch a FALSE fence and corrupt the
    // machine-parsed Workpad contract (#42 reconcile / slice51 e2e).
    // Collapsing every newline to a space keeps this AC2 label
    // deterministic and single-line-greppable (D4) and is
    // behavior-preserving for all current static human_action values
    // (none contain newlines).
    let running = running.replace('\n', " ");
    let liveness = format!(
        "**Workpad Liveness (AC2):**\n\
         - current stage: `{}`\n\
         - last heartbeat: `{}`\n\
         - running command / wait condition: {}\n\
         - continue waiting: `{}`\n\
         - human intervention needed: `{}`",
        c.stage,
        last_heartbeat,
        running,
        continue_waiting_for(c.state),
        human_intervention_for(c.state),
    );
    format!("{WORKPAD_HEADING}\n\n{summary}\n\n{liveness}\n\n```json\n{json}\n```\n")
}
```

- [ ] **Step 3: Thread the one field at the Workpad-claim build sites (≤1 additive line each)**

(a) `crates/master/src/claim.rs` — there are TWO `WorkpadClaim { … }` constructors here; BOTH must gain the one new field (a non-defaulted struct field must be named in every literal — `#[serde(default …)]` affects (de)serialization, NOT struct-literal construction):

(a.i) The **claimed** build in `claim_issue` — the `let claim = WorkpadClaim {` whose fields include `state: WorkpadState::Claimed,` and whose last field is `blocked: None,`. Add ONE line `last_heartbeat_at: None,` immediately BEFORE `blocked: None,` (at claim time the job has no heartbeat yet). The surrounding fields are byte-UNCHANGED; the final fields read:

```rust
        stage: "plan".to_string(),
        updated_at: ts.clone(),
        last_heartbeat_at: None,
        blocked: None,
    };
```

(a.ii) The **block-invalid-workflow** build in `async fn block_invalid_workflow` — the `let claim = WorkpadClaim {` whose fields include `state: WorkpadState::Blocked,` and whose last field is `blocked: Some(BlockedInfo { … })`. Add ONE line `last_heartbeat_at: None,` immediately BEFORE `blocked: Some(BlockedInfo {` (an invalid-workflow block has no claimed job — there is no heartbeat). The surrounding lines are byte-UNCHANGED; the final fields read:

```rust
        stage: "-".to_string(),
        updated_at: now(),
        last_heartbeat_at: None,
        blocked: Some(BlockedInfo {
            reason: err.reason_code().to_string(),
            offending: err.detail(),
            human_action: err.human_action(),
        }),
    };
```

(b) `crates/master/src/plan_gate.rs` — locate `async fn write_workpad(` by content; inside it the `let claim = WorkpadClaim {` whose last field is `blocked: reason.map(|(code, offending, action)| BlockedInfo { … }),`. Add ONE line `last_heartbeat_at: job.last_heartbeat_at.clone(),` immediately BEFORE the `blocked: reason.map(…)` field (threading the re-read `JobRow.last_heartbeat_at` — automatically covers plan/execute/verify since every stage writes the Workpad through `write_workpad`). The surrounding lines are byte-UNCHANGED; the final fields read:

```rust
        stage: stage.to_string(),
        updated_at: now(),
        last_heartbeat_at: job.last_heartbeat_at.clone(),
        blocked: reason.map(|(code, offending, action)| BlockedInfo {
            reason: code.to_string(),
            offending,
            human_action: action,
        }),
    };
```

NO other byte of `plan_gate.rs` changes (gate logic / `gate_*` / `run_*_stage` / `run_*_via_container` / `GateOutcome` byte-UNCHANGED).

(c) `crates/master/src/pr_lifecycle.rs` — locate `async fn write_pr_workpad(` by content; inside it the `let claim = WorkpadClaim {` whose last field is `blocked: reason.map(|(code, offending, action)| BlockedInfo { … }),`. Add ONE line `last_heartbeat_at: job.last_heartbeat_at.clone(),` immediately BEFORE the `blocked: reason.map(…)` field. The surrounding lines are byte-UNCHANGED; the final fields read:

```rust
        stage: stage.to_string(),
        updated_at: now(),
        last_heartbeat_at: job.last_heartbeat_at.clone(),
        blocked: reason.map(|(code, offending, action)| BlockedInfo {
            reason: code.to_string(),
            offending,
            human_action: action,
        }),
    };
```

NO other byte of `pr_lifecycle.rs` changes (`open_pr`/`compose_pr_body`/duplicate detection byte-UNCHANGED).

- [ ] **Step 4: Update the `workpad_tests` fixture for the new field + add the AC2 unit tests**

In `crates/master/src/workpad.rs`, inside `mod workpad_tests`, locate the `fn claim() -> WorkpadClaim` fixture by content (the helper whose `blocked: None,` is its last field). Add ONE line `last_heartbeat_at: None,` immediately BEFORE `blocked: None,` so the fixture compiles with the new field:

```rust
            stage: "plan".into(),
            updated_at: "2026-05-16T00:00:00Z".into(),
            last_heartbeat_at: None,
            blocked: None,
        }
    }
```

Then add these AC2 tests at the END of `mod workpad_tests` (after the existing `fake_store_is_find_or_create_idempotent` test, still inside the `mod`):

```rust
    #[test]
    fn continue_waiting_for_is_exhaustive_over_the_closed_8() {
        // Active + Pending can keep waiting; Blocked/Failed/PrOpened
        // cannot. Closed 8-variant set — NO new WorkpadState.
        assert!(continue_waiting_for(WorkpadState::Claimed));
        assert!(continue_waiting_for(WorkpadState::Planning));
        assert!(continue_waiting_for(WorkpadState::Executing));
        assert!(continue_waiting_for(WorkpadState::Verifying));
        assert!(continue_waiting_for(WorkpadState::Pending));
        assert!(!continue_waiting_for(WorkpadState::Blocked));
        assert!(!continue_waiting_for(WorkpadState::Failed));
        assert!(!continue_waiting_for(WorkpadState::PrOpened));
    }

    #[test]
    fn human_intervention_for_is_exhaustive_over_the_closed_8() {
        assert!(human_intervention_for(WorkpadState::Blocked));
        assert!(human_intervention_for(WorkpadState::Failed));
        // Pending = waiting for a human decision: can keep waiting AND human input required.
        assert!(human_intervention_for(WorkpadState::Pending));
        assert!(!human_intervention_for(WorkpadState::Claimed));
        assert!(!human_intervention_for(WorkpadState::Planning));
        assert!(!human_intervention_for(WorkpadState::Executing));
        assert!(!human_intervention_for(WorkpadState::Verifying));
        assert!(!human_intervention_for(WorkpadState::PrOpened));
    }

    #[test]
    fn ac2_block_surfaces_all_five_items_on_a_progressing_path() {
        let mut c = claim();
        c.state = WorkpadState::Executing;
        c.stage = "execute".into();
        c.last_heartbeat_at = Some("2026-05-18T00:05:00.000Z".into());
        let body = render_workpad_body(&c);
        // The five AC2 items, deterministic + greppable.
        assert!(body.contains("**Workpad Liveness (AC2):**"));
        assert!(body.contains("- current stage: `execute`"));
        assert!(body.contains("- last heartbeat: `2026-05-18T00:05:00.000Z`"));
        assert!(body.contains("- running command / wait condition: stage execute running"));
        assert!(body.contains("- continue waiting: `true`"));
        assert!(body.contains("- human intervention needed: `false`"));
        // The JSON machine block still parses + carries the new field.
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&body).unwrap()).unwrap();
        assert_eq!(v["last_heartbeat_at"], "2026-05-18T00:05:00.000Z");
    }

    #[test]
    fn ac2_block_shows_na_when_no_heartbeat_and_blocked_wait_condition() {
        let mut c = claim();
        c.state = WorkpadState::Blocked;
        c.stage = "-".into();
        c.last_heartbeat_at = None;
        c.blocked = Some(BlockedInfo {
            reason: "blocking_dependency_unresolved".into(),
            offending: "verify.json".into(),
            human_action: "Resolve the dependency, then re-run.".into(),
        });
        let body = render_workpad_body(&c);
        assert!(body.contains("- last heartbeat: `n/a`"));
        assert!(body.contains(
            "- running command / wait condition: blocking_dependency_unresolved — Resolve the dependency, then re-run."
        ));
        assert!(body.contains("- continue waiting: `false`"));
        assert!(body.contains("- human intervention needed: `true`"));
    }

    #[test]
    fn last_heartbeat_at_serde_defaults_when_absent_in_an_old_body() {
        // A pre-#51 Workpad JSON (no last_heartbeat_at key) still parses
        // — serde(default) → None — so reconciliation/parsers do not
        // break on already-persisted bodies (NO migration).
        let old = r#"{"job_id":"j","attempt_id":"j-1","issue_number":45,
            "state":"claimed","workflow_ref":"w@h","workflow_hash":"h",
            "account":"a","lane":"0","stage":"plan",
            "updated_at":"2026-05-16T00:00:00Z"}"#;
        let parsed: WorkpadClaim = serde_json::from_str(old).expect("old body still parses");
        assert_eq!(parsed.last_heartbeat_at, None);
        assert!(parsed.blocked.is_none());
    }

    #[test]
    fn last_heartbeat_at_is_skipped_when_none_and_present_when_some() {
        // skip_serializing_if = Option::is_none: absent in JSON when
        // None, present when Some (round-trips).
        let mut c = claim();
        let body_none = render_workpad_body(&c);
        let j_none = extract_json_block(&body_none).unwrap();
        assert!(
            !j_none.contains("last_heartbeat_at"),
            "None must be skipped in the serialized JSON"
        );
        c.last_heartbeat_at = Some("2026-05-18T01:02:03.000Z".into());
        let body_some = render_workpad_body(&c);
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&body_some).unwrap()).unwrap();
        assert_eq!(v["last_heartbeat_at"], "2026-05-18T01:02:03.000Z");
    }

    #[test]
    fn ac2_running_line_is_fence_safe_when_human_action_contains_a_json_fence() {
        // Regression ([MAJ] Task-4 review): the AC2 running-command /
        // wait-condition value embeds BlockedInfo.reason/human_action as
        // plain (NOT JSON-encoded) text BEFORE the ```json fence. A `\n`
        // + ```` ```json ```` in human_action would let
        // extract_json_block latch that FALSE fence and return the
        // INJECTED object instead of the real WorkpadClaim — corrupting
        // the machine-parsed Workpad contract (#42 reconcile / slice51
        // e2e). The fix collapses newlines to spaces so the only
        // `\n```json` is the true fence. Mirrors
        // json_block_survives_a_fenced_snippet_in_a_string_value.
        let mut c = claim();
        c.state = WorkpadState::Blocked;
        c.stage = "-".into();
        c.blocked = Some(BlockedInfo {
            reason: "invalid_workflow".into(),
            offending: "OVERMIND_WORKFLOW.md".into(),
            human_action: "Fix it:\n```json\n{\"injected\":true}\n```\nthen retry.".into(),
        });
        let body = render_workpad_body(&c);
        // (a) extract_json_block returns the REAL WorkpadClaim JSON, not
        // the injected fenced object.
        let json = extract_json_block(&body).expect("json block present");
        let v: serde_json::Value =
            serde_json::from_str(&json).expect("still valid json despite the fence");
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "invalid_workflow");
        assert!(
            v.get("injected").is_none(),
            "the injected fenced object must NOT be what extract_json_block returns"
        );
        // (b) the AC2 running line is genuinely single-line: the
        // `\n```json\n` in human_action got flattened to spaces, so no
        // false ```json OPENER (the exact `\`\`\`json\n` literal
        // extract_json_block searches for) appears before the real
        // fence. A bare, newline-less "```json " substring is harmless
        // (and is exactly the expected flattened content), so we assert
        // against the opener extract_json_block actually matches, not
        // the bare substring.
        let real_fence = body.find("```json\n").expect("real json fence present");
        assert!(
            !body[..real_fence].contains("```json\n"),
            "no false ```json\\n opener may precede the real machine block"
        );
        // The five AC2 labels are each still on their own single line.
        for label in [
            "- current stage: `",
            "- last heartbeat: `",
            "- running command / wait condition: ",
            "- continue waiting: `",
            "- human intervention needed: `",
        ] {
            let at = body
                .find(label)
                .unwrap_or_else(|| panic!("label {label:?} present"));
            let line_end = body[at..].find('\n').map(|n| at + n).unwrap_or(body.len());
            // The line for each AC2 label contains no embedded newline
            // (single-line-greppable per D4).
            assert!(
                !body[at..line_end].contains('\n'),
                "AC2 label {label:?} must stay on a single line"
            );
        }
        // The running value specifically flattened the fence to spaces.
        assert!(
            body.contains(
                "- running command / wait condition: invalid_workflow — Fix it: ```json {\"injected\":true} ``` then retry."
            ),
            "running value must be the newline-flattened single line"
        );
    }
```

- [ ] **Step 5: Run the workpad tests (the existing ones + the new AC2 ones) to verify they pass**

Run: `cargo test -p overmind workpad_tests 2>&1 | tail -12`
Expected: PASS — the existing `workpad_tests` STILL green (incl. `state_round_trips_as_snake_case`'s `assert_eq!(all.len(), 8)`, `body_starts_with_exact_heading_and_has_canonical_json`, `blocked_body_carries_reason_offending_and_human_action`, `json_block_survives_a_fenced_snippet_in_a_string_value`, `fake_store_is_find_or_create_idempotent`) PLUS the 7 new AC2 tests (`continue_waiting_for_is_exhaustive_over_the_closed_8`, `human_intervention_for_is_exhaustive_over_the_closed_8`, `ac2_block_surfaces_all_five_items_on_a_progressing_path`, `ac2_block_shows_na_when_no_heartbeat_and_blocked_wait_condition`, `last_heartbeat_at_serde_defaults_when_absent_in_an_old_body`, `last_heartbeat_at_is_skipped_when_none_and_present_when_some`, `ac2_running_line_is_fence_safe_when_human_action_contains_a_json_fence`). The closed `WorkpadState` 8-variant set is unchanged (`assert_eq!(all.len(), 8)` green).

- [ ] **Step 6: Run the touched-crate suites (claim/plan_gate/pr_lifecycle) to prove the threading compiled clean + their tests are green**

Run: `cargo test -p overmind claim_tests 2>&1 | tail -4`
Expected: PASS — `claim_tests` green (the claim `WorkpadClaim` build now has `last_heartbeat_at: None,`; the existing claim assertions are unaffected — the Workpad JSON gains no `last_heartbeat_at` key when `None` because of `skip_serializing_if`, and the AC2 block is additive text the claim tests do not pin).

Run: `cargo test -p overmind pr_lifecycle_tests 2>&1 | tail -6`
Expected: PASS — `pr_lifecycle_tests` green (the `write_pr_workpad` `WorkpadClaim` build now threads `job.last_heartbeat_at.clone()`; `open_pr`/`compose_pr_body`/duplicate detection byte-UNCHANGED so the existing assertions hold; the Workpad body gains the additive AC2 block + the JSON `last_heartbeat_at` key only when the durable row carries one).

Run: `cargo test -p overmind plan_gate 2>&1 | tail -6`
Expected: PASS — the `plan_gate` gate/runner/orchestration suites green (the `write_workpad` `WorkpadClaim` build now threads `job.last_heartbeat_at.clone()`; `gate_*`/`run_*_stage`/`run_*_via_container`/`GateOutcome` byte-UNCHANGED so the existing assertions hold).

- [ ] **Step 7: Prove the merged suites + `heartbeat_db` are UNCHANGED-green + count**

Run: `cargo test --workspace > /tmp/t51.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t51.txt | tail -1; grep '^test result:' /tmp/t51.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `479 passed, 1 ignored` — the 453 baseline + 19 `dispatch_guard_tests` (Tasks 2/3: 12 + 7) + EXACTLY 7 net-new `workpad_tests` (`continue_waiting_for_is_exhaustive_over_the_closed_8`, `human_intervention_for_is_exhaustive_over_the_closed_8`, `ac2_block_surfaces_all_five_items_on_a_progressing_path`, `ac2_block_shows_na_when_no_heartbeat_and_blocked_wait_condition`, `last_heartbeat_at_serde_defaults_when_absent_in_an_old_body`, `last_heartbeat_at_is_skipped_when_none_and_present_when_some`, `ac2_running_line_is_fence_safe_when_human_action_contains_a_json_fence`). The `fn claim()` fixture line + the 5 in-tree `WorkpadClaim { … }` constructors (incl. BOTH `claim.rs` builds — `block_invalid_workflow` state-Blocked and `claim_issue` state-Claimed) (`claim.rs` × 2, `plan_gate::write_workpad`, `pr_lifecycle::write_pr_workpad`, the `workpad_tests` fixture) gain the one new field — those are EDITS, not new tests, and do not change any existing test's pass/fail. 453 + 19 + 7 = **479** (see Self-Review §5 for the exact arithmetic, which is canonical). `heartbeat_db` `version == 3` unchanged; `state.rs` `MIGRATIONS` byte-UNCHANGED; the closed `WorkpadState`(8)/`ReasonCode` UNCHANGED.

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/workpad.rs crates/master/src/claim.rs crates/master/src/plan_gate.rs crates/master/src/pr_lifecycle.rs
git commit -m "$(cat <<'EOF'
Issue 51: workpad — AC2 Workpad Liveness Exposure (D4/D8)

Exactly ONE new WorkpadClaim field last_heartbeat_at: Option<String>
(#[serde(default, skip_serializing_if = "Option::is_none")] — NO
migration, the value is already the #47 v3 jobs.last_heartbeat_at;
serde-default so pre-#51 Workpad bodies still parse). Two PURE
closed-enum-exhaustive helpers continue_waiting_for(WorkpadState)->bool
and human_intervention_for(WorkpadState)->bool. render_workpad_body
gains a deterministic, e2e-/unit-greppable AC2 status block surfacing
all five AC2 items (current stage / last heartbeat or n/a /
running-command-or-wait [BlockedInfo for pending|blocked else "stage
<stage> running"] / continue-waiting / human-intervention) — the 3
derived items are render-time TEXT (NOT new typed JSON fields). Threaded
by ≤1 additive line each at the Workpad-claim build sites:
claim.rs (None — at BOTH the claimed and the invalid-workflow build), plan_gate::write_workpad
(job.last_heartbeat_at.clone() — auto-covers plan/execute/verify),
pr_lifecycle::write_pr_workpad. NO other byte of
plan_gate.rs/pr_lifecycle.rs/claim.rs changed (gate logic / gate_* /
run_*_stage / run_*_via_container / GateOutcome / open_pr /
compose_pr_body byte-UNCHANGED). Closed WorkpadState(8) + ReasonCode
UNCHANGED; state.rs MIGRATIONS byte-UNCHANGED; heartbeat_db version==3
unchanged (workspace 479 passed, 1 ignored).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: AC5 Reconciliation-State assertion (the existing `JobRow` IS the Phase-2c seed — assert+document, NO migration/struct)

The AC5 **Reconciliation State** CONTEXT term was already landed in Task 1 (the "Reconciliation State" term block + the matching Relationships bullet — Phase 2a only WRITES the durable `JobRow`; it never auto-recovers; dead-container/stale-job/lease/replay/orphan recovery + Workpad-vs-DB reconciliation are Phase-2c/#42, OUT). This task adds the AC5 ASSERTION half (D3): a unit test pinning that after a full claim→runtime-persist→state-advance pipeline the durable `JobRow` carries the reconciliation-critical fields, documenting the Phase-2c-seed contract IN THE TEST. **NO migration (schema stays 3), NO new struct/table, NO `reconciliation` type** — the assertion uses ONLY the existing `StateStore`/`JobRow`/`RuntimeFields` APIs. (The companion full-pipeline e2e assertion is in Task 6's `slice51_e2e.sh`.)

**Files:**
- Modify: `crates/master/src/dispatch_guard.rs` (add the AC5 reconciliation-seed assertion test to `dispatch_guard_tests` — co-located with the duplicate-dispatch tests since `find_job_by_issue` is the single read both the guard and Phase-2c reconciliation share, exactly as `state.rs` already documents "the duplicate-dispatch seed for #51 and the reconciliation seed for #42")

> **Anchor every edit by content — line numbers WILL have drifted across #46–#50.** This task adds ONLY a test; it touches NO production code (the CONTEXT term is Task 1; the durable `JobRow` already exists — D3 is assert+document, the default lock).

- [ ] **Step 1: Write the AC5 reconciliation-seed assertion test**

In `crates/master/src/dispatch_guard.rs`, inside `mod dispatch_guard_tests`, add this test AFTER `guard_dispatch_uses_the_most_recent_row_for_the_issue` (still inside the `mod`). It simulates the full Phase-2a write path (claim → `set_job_runtime` the 7 runtime cols → `set_job_state` advance) and asserts the durable `JobRow` carries every reconciliation-critical field, documenting the Phase-2c-seed contract inline. The claim-time row is built INLINE (struct-update over `job_row(...)`) with all 7 runtime cols explicitly `None`, to model what `claim_issue` actually persists — the shared `job_row()` helper (Task 2) sets `worktree_path`/etc. to `Some(...)` for classify_dispatch tests, so a bare `job_row("claimed", None, None)` would leave those cols `Some` and the claim-time `== None` assertion would fail:

```rust
    use crate::state::RuntimeFields;

    #[tokio::test]
    async fn ac5_post_pipeline_jobrow_is_the_phase2c_reconciliation_seed() {
        // AC5 (D3): the EXISTING durable JobRow IS the minimal
        // reconciliation state that supports Phase-2c recovery WITHOUT
        // implementing any 2c behavior. Phase 2a only WRITES this
        // record (claim → run-lane set_job_runtime → execute/verify/
        // open-pr set_job_state); it NEVER auto-recovers from it.
        // Dead-container/stale-job/lease/replay/orphan recovery +
        // Workpad-vs-DB reconciliation are Phase-2c / #42 (OUT). This
        // test pins the assert+document half of AC5 (the CONTEXT term
        // is Task 1; the full-pipeline e2e assertion is slice51_e2e.sh)
        // — NO migration (schema stays 3), NO new struct/table.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();

        // 1. claim-issue: the Lane Claim row (runtime cols NULL). Use a
        // bare claim-time row (worktree_path/container_id/
        // stage_output_path/branch_name/pr_number/pr_url/
        // last_heartbeat_at all None) to model what claim_issue actually
        // persists — the shared job_row() helper sets worktree_path/etc.
        // for classify_dispatch tests, so we build the claim row inline.
        let claim_row = JobRow {
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
            ..job_row("claimed", None, None)
        };
        store.claim_job(&claim_row).await.unwrap();
        let claimed = store.find_job_by_issue(51).await.unwrap().unwrap();
        assert_eq!(claimed.worktree_path, None, "runtime cols NULL at claim");

        // 2. run-lane: set_job_runtime persists the 7 runtime cols.
        let rt = RuntimeFields {
            worktree_path: Some("/tmp/overmind-lanes-abc/issue-51".into()),
            container_id: Some("ctr-deadbeef".into()),
            stage_output_path: Some("/tmp/overmind-lanes-abc/issue-51/.overmind".into()),
            branch_name: Some("overmind/issue-51".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-18T00:01:00.000Z".into()),
        };
        store.set_job_runtime("job-xyz", &rt).await.unwrap();

        // 3. open-pr: pr_number/pr_url persisted + state advanced.
        let rt_pr = RuntimeFields {
            pr_number: Some("777".into()),
            pr_url: Some("https://github.com/o/r/pull/777".into()),
            ..rt.clone()
        };
        store.set_job_runtime("job-xyz", &rt_pr).await.unwrap();
        store
            .set_job_state("job-xyz", "pr_opened", "verify", "2026-05-18T00:09:00.000Z")
            .await
            .unwrap();

        // The post-pipeline durable JobRow carries EVERY
        // reconciliation-critical field a Phase-2c recovery would seed
        // from. find_job_by_issue is the single shared read (state.rs
        // already names it "the duplicate-dispatch seed for #51 and the
        // reconciliation seed for #42").
        let seed = store.find_job_by_issue(51).await.unwrap().unwrap();
        assert_eq!(
            seed.worktree_path.as_deref(),
            Some("/tmp/overmind-lanes-abc/issue-51")
        );
        assert_eq!(seed.branch_name.as_deref(), Some("overmind/issue-51"));
        assert_eq!(
            seed.stage_output_path.as_deref(),
            Some("/tmp/overmind-lanes-abc/issue-51/.overmind")
        );
        assert_eq!(seed.container_id.as_deref(), Some("ctr-deadbeef"));
        assert_eq!(seed.pr_number.as_deref(), Some("777"));
        assert_eq!(
            seed.pr_url.as_deref(),
            Some("https://github.com/o/r/pull/777")
        );
        assert_eq!(
            seed.last_heartbeat_at.as_deref(),
            Some("2026-05-18T00:01:00.000Z")
        );
        assert_eq!(seed.state, "pr_opened");
        assert_eq!(seed.stage, "verify");
        // Identity fields (account/lane for a future multi-account
        // lease recovery — Phase 2c, NOT implemented here) are durable.
        assert_eq!(seed.account, "acct-1");
        assert_eq!(seed.lane, "lane-0");
        assert_eq!(seed.job_id, "job-xyz");
    }
```

- [ ] **Step 2: Run the AC5 test to verify it passes**

Run: `cargo test -p overmind dispatch_guard_tests 2>&1 | tail -10`
Expected: PASS — the 19 Tasks-2/3 `dispatch_guard_tests` STILL green PLUS the 1 new `ac5_post_pipeline_jobrow_is_the_phase2c_reconciliation_seed` = 20 `dispatch_guard_tests`. No production code changed (the test uses only the existing `StateStore`/`JobRow`/`RuntimeFields` APIs — NO migration, NO new struct).

- [ ] **Step 3: Prove the merged suites + `heartbeat_db` are UNCHANGED-green + count**

Run: `cargo test --workspace > /tmp/t51.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t51.txt | tail -1; grep '^test result:' /tmp/t51.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `480 passed, 1 ignored` — the 479 (Setup 453 + 19 dispatch_guard Tasks 2/3 + 7 workpad Task 4) + 1 new AC5 test = 480. `heartbeat_db` `version == 3` unchanged; `state.rs` `MIGRATIONS` byte-UNCHANGED; NO new struct/table/`reconciliation` type (D3 — assert+document, the default lock).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/dispatch_guard.rs
git commit -m "$(cat <<'EOF'
Issue 51: dispatch_guard — AC5 reconciliation-seed assertion (D3)

The AC5 Reconciliation State CONTEXT term landed in Task 1; this adds
the assert half: ac5_post_pipeline_jobrow_is_the_phase2c_reconciliation_seed
simulates the full Phase-2a write path (claim → set_job_runtime the 7
runtime cols → set_job_state advance to pr_opened) and asserts the
durable JobRow carries EVERY reconciliation-critical field
(worktree_path, branch_name, stage_output_path, container_id,
pr_number, pr_url, last_heartbeat_at, state, stage + account/lane/
job_id identity) a Phase-2c recovery would seed from. Documents the
Phase-2c-seed contract inline: Phase 2a only WRITES the JobRow, never
auto-recovers; dead-container/stale-job/lease/replay/orphan recovery +
Workpad-vs-DB reconciliation are Phase-2c / #42 (OUT). NO migration
(schema stays 3), NO new struct/table, NO reconciliation type — the
test uses only the existing StateStore/JobRow/RuntimeFields APIs.
Co-located with the duplicate-dispatch tests since find_job_by_issue
is the single shared read (state.rs already names it the dup-dispatch
seed for #51 + the reconciliation seed for #42). heartbeat_db
version==3 unchanged (workspace 480 passed, 1 ignored).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: full-chain offline e2e harness, fmt/clippy/full-suite gates, Self-Review, clean tree, PR

Add the opt-in full-chain end-to-end Phase-2a smoke (`claim-issue → run-lane → execute-issue → verify-issue → open-pr-issue` reaching `pr_opened` with the #50-composed `## Smoke Test` section; the AC3 active-PR / AC3 pending-or-blocked / AC4 ambiguous-failed guard rejections; the AC2 exposure on a progressing AND a blocked path; the AC5 post-pipeline `JobRow` field assertion; a generous wall-clock sanity guard with the explicit "12-min is a prepared-host property" comment). Run all gates, the Self-Review pass, confirm a clean tree, and (controller-gated) open the PR.

**Files:**
- Create: `scripts/test/slice51_e2e.sh`

- [ ] **Step 1: Create the opt-in full-chain e2e smoke**

Create `scripts/test/slice51_e2e.sh` (mirror `slice50_e2e.sh` idioms exactly — `OVERMIND_E2E=1` gate + self-skip; PATH-first fake `gh` persisting/serving the Workpad + handling `pr create`/`pr list`/`issue view`; offline bare remote; lane-worktree SHA recompute via `git rev-parse --git-common-dir` + `sha256sum` hex8; python3 JSON + sqlite3 asserts; `git status --porcelain` never `check-ignore`; `[slice51_e2e] ALL OK` tail; mark it executable in the commit):

```bash
#!/usr/bin/env bash
# Issue 51 full-chain Phase-2a smoke: the complete issue ->
# reviewable-PR path PLUS the read-only duplicate-dispatch guards, the
# AC2 Workpad Liveness Exposure, and the AC5 reconciliation-seed
# assertion.
#
# AC1/AC7: claim-issue -> run-lane -> execute-issue -> verify-issue ->
#   open-pr-issue drives a ready issue to pr_opened; the #50-composed PR
#   body has the `## Smoke Test` section + its minimum fields.
# AC3: a SECOND claim-issue on the now-pr_opened issue is REJECTED by
#   the duplicate-dispatch guard (loud stderr + exit 2) and NO second
#   Lane Claim is inserted (jobs row count for the issue is unchanged).
# AC3: a `blocked` prior attempt -> the guard rejects (exit 2).
# AC4: a `failed` prior attempt -> SurfaceAmbiguous (exit 2, the
#   message names the ambiguous prior attempt; NO new lane).
# AC2: the Workpad body exposes the AC2 status block (current stage,
#   last heartbeat, running command/wait, continue-waiting,
#   human-intervention) on a progressing AND a blocked path.
# AC5: the post-pipeline durable JobRow carries the
#   reconciliation-critical fields (the Phase-2c seed — Phase 2a only
#   WRITES it; it never auto-recovers).
# AC6: this script's `[slice51_e2e] ALL OK` tail + the asserted
#   composed PR `## Smoke Test` section ARE the end-to-end evidence the
#   #51 slice PR's Verification block reports.
#
# The 12-minute budget: a deterministic offline harness completes in
# SECONDS. A generous wall-clock sanity guard asserts the full chain
# stayed < 12 min, but the TRUE 12-minute budget is a prepared-Ubuntu-
# host property (real gh, real agent runners, real dependency fetch)
# this offline harness deliberately does NOT reproduce — it proves the
# functional path + the guards + the AC2 exposure + the AC5 assertion
# deterministically. Workpad + gh I/O is stubbed by a fake `gh` on PATH
# (no GitHub access); `git push` targets an offline bare remote.
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice51_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice51_e2e] $*"; }
fail() { echo "[slice51_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice51_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

START_EPOCH="$(date +%s)"

# Fake `gh`: `repo view` -> slug/branch; `issue view --json title` ->
# a title; `pr list --head` -> [] (no pre-existing PR); `pr create` ->
# log + emit a PR url, copying --body-file aside to $OVERMIND_PR_BODY
# for assertions; `api` -> persist+serve the Workpad. First on PATH.
# All calls logged to $OVERMIND_GH_LOG.
mkdir -p "$WORK/bin"
export OVERMIND_WP_FILE="$WORK/workpad.md"
export OVERMIND_GH_LOG="$WORK/gh_calls.log"
export OVERMIND_PR_BODY="$WORK/pr_body.md"
: > "$OVERMIND_GH_LOG"
cat > "$WORK/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
echo "gh $*" >> "$OVERMIND_GH_LOG"
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  if [[ "$*" == *defaultBranchRef* ]]; then echo "main"; else echo "Ciscodefran/overmind"; fi
  exit 0
fi
if [[ "${1:-}" == "issue" && "${2:-}" == "view" ]]; then
  echo "Phase 2a smoke harness + duplicate-dispatch guards"; exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "list" ]]; then
  echo '[]'; exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "create" ]]; then
  for ((k=1;k<=$#;k++)); do
    if [[ "${!k}" == "--body-file" ]]; then n=$((k+1)); cp "${!n}" "$OVERMIND_PR_BODY"; fi
  done
  echo "https://github.com/Ciscodefran/overmind/pull/951"
  exit 0
fi
if [[ "${1:-}" == "api" ]]; then
  if [[ "$*" == *"--method POST"* || "$*" == *"--method PATCH"* ]]; then
    for a in "$@"; do
      if [[ "$a" == body=@* ]]; then cp "${a#body=@}" "$OVERMIND_WP_FILE"; fi
    done
    echo "1001"; exit 0
  fi
  if [[ -s "$OVERMIND_WP_FILE" ]]; then
    python3 - "$OVERMIND_WP_FILE" <<'PY'
import json, sys
print(json.dumps({"id": 1001, "body": open(sys.argv[1]).read()}))
PY
  fi
  exit 0
fi
exit 0
GH
chmod +x "$WORK/bin/gh"
export PATH="$WORK/bin:$PATH"

# Minimal valid master config (sqlite state DB in the work dir).
CFG="$WORK/config.yaml"
cat > "$CFG" <<YAML
master:
  bind_addr: "127.0.0.1:0"
  rabbitmq_url: "amqp://guest:guest@127.0.0.1:5672/%2f"
  database_url: "sqlite://$WORK/state.db"
  docker_registry: "127.0.0.1:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "127.0.0.1"
workers: []
YAML

log "building overmind"
( cd "$ROOT" && cargo build -p overmind --quiet )
BIN="$ROOT/target/debug/overmind"

# A real git repo. plan -> success plan.json; execute -> modify a
# TRACKED file + the 3 pr drafts + execute.json; verify -> a
# schema-valid verify.json attesting the command. An offline bare
# remote so `git push -u origin <branch>` works without network.
REPO="$WORK/repo"
mkdir -p "$REPO"
git -C "$REPO" init -q -b main
git -C "$REPO" config user.email t@t
git -C "$REPO" config user.name t
git init -q --bare "$WORK/remote.git"
git -C "$REPO" remote add origin "$WORK/remote.git"
cat > "$REPO/OVERMIND_WORKFLOW.md" <<'WF'
---
version: 1
stages:
  - id: plan
    runner: shell
    command: "bash .overmind-plan.sh"
  - id: execute
    runner: shell
    command: "bash .overmind-execute.sh"
  - id: verify
    runner: shell
    command: "bash .overmind-verify.sh"
---
# e2e workflow
WF
cat > "$REPO/.overmind-plan.sh" <<'PLAN'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages
cat > .overmind/stages/plan.json <<'J'
{"stage":"plan","status":"success","summary":"plan ready","evidence":["mapped acceptance criteria"],"next_action":"proceed to execute","follow_up_requests":[],"workpad_update":{},"error":null}
J
PLAN
chmod +x "$REPO/.overmind-plan.sh"
cat > "$REPO/.overmind-execute.sh" <<'EXEC'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages .overmind/pr
echo "implemented by execute stage" >> src.txt
printf 'Issue 51: smoke harness + dispatch guards' > .overmind/pr/title.md
printf 'This PR implements the Phase 2a smoke harness + duplicate-dispatch guards.\n\nCloses #51.' > .overmind/pr/body.md
printf 'Issue 51: execute — worktree change + draft PR artifacts' > .overmind/pr/commit_message.md
cat > .overmind/stages/execute.json <<'J'
{"stage":"execute","status":"success","summary":"impl complete","evidence":["changed-files: src.txt","risk-notes: low; covered by tests"],"next_action":"verify","follow_up_requests":[],"workpad_update":{},"error":null}
J
EXEC
chmod +x "$REPO/.overmind-execute.sh"
cat > "$REPO/.overmind-verify.sh" <<'VERIFY'
#!/usr/bin/env bash
set -euo pipefail
CMD="bash .overmind-verify.sh"
mkdir -p .overmind/stages .overmind/logs
: >> .overmind/logs/verify.log
cat > .overmind/stages/verify.json <<J
{"stage":"verify","status":"success","summary":"validation run","evidence":["verify-command: $CMD","log: .overmind/logs/verify.log","exit-code: 0"],"next_action":"open the PR","follow_up_requests":[],"workpad_update":{},"error":null}
J
VERIFY
chmod +x "$REPO/.overmind-verify.sh"
echo "seed line" > "$REPO/src.txt"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "seed"

jobs_count() {
  python3 - "$WORK/state.db" "$1" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COUNT(*) FROM jobs WHERE issue_number=?", (int(sys.argv[2]),)).fetchone()[0])
PY
}

# ---------------------------------------------------------------------
# AC1/AC7 — the FULL chain: claim -> run-lane -> execute -> verify ->
# open-pr drives issue 51 to pr_opened with the composed Smoke Test.
# ---------------------------------------------------------------------
ISSUE=51
: > "$OVERMIND_WP_FILE"

log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"

# AC2 on a progressing path: after claim the Workpad exposes the AC2
# status block (claim-time heartbeat is n/a).
grep -qF "**Workpad Liveness (AC2):**" "$OVERMIND_WP_FILE" \
  || fail "AC2 status block missing after claim: $(cat "$OVERMIND_WP_FILE")"
grep -qF -- "- current stage: \`plan\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 current stage missing after claim"
grep -qF -- "- last heartbeat: \`n/a\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 last-heartbeat n/a missing after claim"
grep -qF -- "- continue waiting: \`true\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 continue-waiting missing after claim"
grep -qF -- "- human intervention needed: \`false\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 human-intervention flag missing after claim"
ok "AC2 status block exposed on the progressing (claimed) path"

log "run-lane $ISSUE"
"$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "run-lane failed"
log "execute-issue $ISSUE"
"$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "execute-issue failed"
log "verify-issue $ISSUE"
"$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "verify-issue failed"
log "open-pr-issue $ISSUE"
OUT="$("$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "open-pr-issue $ISSUE: pr_opened (#951 https://github.com/Ciscodefran/overmind/pull/951)" \
  || fail "expected open-pr-issue pr_opened (#951 …), got: $OUT"
ok "AC1/AC7 full chain claim->run-lane->execute->verify->open-pr -> pr_opened"

# AC6: the #50-composed PR body has the `## Smoke Test` section + its
# minimum fields (this is the end-to-end evidence the slice PR reports).
test -s "$OVERMIND_PR_BODY" || fail "PR body file not captured"
grep -qF "## Smoke Test" "$OVERMIND_PR_BODY" || fail "PR body missing ## Smoke Test"
grep -qF -- "- issue number: 51" "$OVERMIND_PR_BODY" || fail "Smoke Test missing issue number"
grep -qF "OVERMIND_WORKFLOW.md@" "$OVERMIND_PR_BODY" || fail "Smoke Test missing workflow ref"
grep -qE "completion status: plan=success execute=success verify=success" "$OVERMIND_PR_BODY" \
  || fail "Smoke Test missing Plan->Execute->Verify completion status"
grep -qF "time-to-PR:" "$OVERMIND_PR_BODY" || fail "Smoke Test missing time-to-PR"
grep -qF "final workpad state: pr_opened" "$OVERMIND_PR_BODY" || fail "Smoke Test missing final workpad state"
grep -qF "Closes #51" "$OVERMIND_PR_BODY" || fail "PR body missing issue linkage Closes #51"
ok "AC6 composed PR body has the ## Smoke Test section + minimum fields"

# AC5: the post-pipeline durable JobRow carries the
# reconciliation-critical fields (the Phase-2c seed — Phase 2a only
# WRITES it; it never auto-recovers).
DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, stage, worktree_path, branch_name, stage_output_path, pr_number, pr_url, last_heartbeat_at FROM jobs WHERE issue_number=51 ORDER BY created_at DESC, rowid DESC LIMIT 1").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DB" | grep -q "pr_opened" || fail "AC5 durable state not pr_opened: $DB"
test -n "$(echo "$DB" | cut -f3)" || fail "AC5 worktree_path NULL (reconciliation seed incomplete): $DB"
test -n "$(echo "$DB" | cut -f4)" || fail "AC5 branch_name NULL: $DB"
test -n "$(echo "$DB" | cut -f5)" || fail "AC5 stage_output_path NULL: $DB"
test -n "$(echo "$DB" | cut -f6)" || fail "AC5 pr_number NULL: $DB"
test -n "$(echo "$DB" | cut -f7)" || fail "AC5 pr_url NULL: $DB"
test -n "$(echo "$DB" | cut -f8)" || fail "AC5 last_heartbeat_at NULL: $DB"
ok "AC5 post-pipeline JobRow carries the reconciliation-critical fields (Phase-2c seed)"

# AC2 on the pr_opened path: the Workpad body still exposes the AC2
# status block (current stage + a real heartbeat now).
grep -qF "**Workpad Liveness (AC2):**" "$OVERMIND_WP_FILE" \
  || fail "AC2 status block missing on pr_opened: $(cat "$OVERMIND_WP_FILE")"
grep -qF -- "- human intervention needed: \`false\`" "$OVERMIND_WP_FILE" \
  || fail "AC2 human-intervention flag missing on pr_opened"
grep -qE -- '- last heartbeat: `[^n]' "$OVERMIND_WP_FILE" \
  || fail "AC2 last heartbeat should be a real timestamp (not n/a) on pr_opened"
ok "AC2 status block exposed on the pr_opened path with a real heartbeat"

# ---------------------------------------------------------------------
# AC3 (active PR) — a SECOND claim-issue on the now-pr_opened issue is
# REJECTED by the read-only duplicate-dispatch guard and NO second Lane
# Claim is inserted.
# ---------------------------------------------------------------------
BEFORE="$(jobs_count "$ISSUE")"
set +e
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/g_pr.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "AC3: second claim-issue on a pr_opened issue must exit 2, got $RC"
grep -q "not starting a new lane" "$WORK/g_pr.txt" \
  || fail "AC3: expected the loud guard message: $(cat "$WORK/g_pr.txt")"
grep -q "already has an active PR" "$WORK/g_pr.txt" \
  || fail "AC3: expected the active-PR rejection: $(cat "$WORK/g_pr.txt")"
grep -q "active_overmind_pr_exists" "$WORK/g_pr.txt" \
  || fail "AC3: expected the ActiveOvermindPrExists label: $(cat "$WORK/g_pr.txt")"
AFTER="$(jobs_count "$ISSUE")"
test "$BEFORE" = "$AFTER" \
  || fail "AC3: the guard must NOT insert a second Lane Claim ($BEFORE -> $AFTER)"
ok "AC3 second claim-issue on a pr_opened issue -> guard rejects, exit 2, NO second claim_job"

# ---------------------------------------------------------------------
# AC3 (pending/blocked Workpad) — a `blocked` prior attempt -> the
# guard rejects (a fresh issue claimed then forced blocked).
# ---------------------------------------------------------------------
BISSUE=701
"$BIN" --config "$CFG" claim-issue "$BISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue $BISSUE failed"
python3 - "$WORK/state.db" "$BISSUE" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("UPDATE jobs SET state='blocked' WHERE issue_number=?", (int(sys.argv[2]),))
c.commit()
PY
BBEFORE="$(jobs_count "$BISSUE")"
set +e
"$BIN" --config "$CFG" claim-issue "$BISSUE" --repo-path "$REPO" 2> "$WORK/g_blk.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "AC3: claim-issue on a blocked issue must exit 2, got $RC"
grep -q "occupied Workpad (state: blocked)" "$WORK/g_blk.txt" \
  || fail "AC3: expected the occupied-Workpad blocked rejection: $(cat "$WORK/g_blk.txt")"
test "$BBEFORE" = "$(jobs_count "$BISSUE")" \
  || fail "AC3: the guard must NOT insert a second Lane Claim for the blocked issue"
ok "AC3 claim-issue on a blocked-Workpad issue -> guard rejects, exit 2, NO second claim_job"

# ---------------------------------------------------------------------
# AC4 (ambiguous prior attempt) — a `failed` prior `jobs.state` ->
# SurfaceAmbiguous (exit 2; the message names the ambiguous prior
# attempt; NO new lane).
# ---------------------------------------------------------------------
FISSUE=702
"$BIN" --config "$CFG" claim-issue "$FISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue $FISSUE failed"
python3 - "$WORK/state.db" "$FISSUE" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("UPDATE jobs SET state='failed' WHERE issue_number=?", (int(sys.argv[2]),))
c.commit()
PY
FBEFORE="$(jobs_count "$FISSUE")"
set +e
"$BIN" --config "$CFG" claim-issue "$FISSUE" --repo-path "$REPO" 2> "$WORK/g_fail.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "AC4: claim-issue on a failed issue must exit 2, got $RC"
grep -q "ambiguous prior attempt (state: failed)" "$WORK/g_fail.txt" \
  || fail "AC4: expected the ambiguous-prior-attempt rejection naming failed: $(cat "$WORK/g_fail.txt")"
grep -q "surface it as failed/pending" "$WORK/g_fail.txt" \
  || fail "AC4: expected the surface-as-failed/pending guidance: $(cat "$WORK/g_fail.txt")"
test "$FBEFORE" = "$(jobs_count "$FISSUE")" \
  || fail "AC4: the guard must NOT start another lane for the failed issue"
ok "AC4 ambiguous failed prior attempt -> SurfaceAmbiguous, exit 2, NO new lane"

# AC1 budget sanity guard: the deterministic offline chain completes in
# SECONDS. We assert it stayed well under the 12-minute budget AS A
# SANITY CHECK ONLY. The TRUE 12-minute budget is a prepared-Ubuntu-
# host property (real gh, real agent runners, real dependency fetch)
# this offline harness deliberately does NOT reproduce — it proves the
# functional path + the guards + the AC2 exposure + AC5 deterministically.
ELAPSED=$(( $(date +%s) - START_EPOCH ))
test "$ELAPSED" -lt 720 \
  || fail "offline chain took ${ELAPSED}s (>= 12 min sanity bound — investigate)"
ok "wall-clock sanity: offline full chain completed in ${ELAPSED}s (< 12 min; true budget = prepared-host property)"

echo "[slice51_e2e] ALL OK"
```

- [ ] **Step 2: Format, lint, and full test gates (hard gate before the smoke)**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff after the per-task fmt runs (if it rewrote anything it is whitespace-only — commit it in this task's commit); clippy is clean across the whole workspace with `-D warnings` (the closed-enum `match` in `continue_waiting_for`/`human_intervention_for` is exhaustive — no `_` arm, no `clippy::match_like_matches_macro` since the arms map to distinct booleans; `classify_dispatch` is total). This is the hard fmt/clippy gate (mirrors #48/#49/#50 final task).

Run: `cargo test --workspace > /tmp/t51.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t51.txt | tail -1; grep '^test result:' /tmp/t51.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `480 passed, 1 ignored` — the 453 baseline + 12 Task-2 + 7 Task-3 + 7 Task-4 + 1 Task-5 = 27 net-new (the full pre-existing #45+#46+#47+#48+#49+#50 suite regression-preserved at the 453 baseline; arithmetic in Self-Review §5, which is canonical). The opt-in `slice51_e2e.sh` is `OVERMIND_E2E=1`-gated and is NOT a `cargo test` item (count stays 480).

- [ ] **Step 3: Run the opt-in full-chain functional smoke**

Run: `chmod +x scripts/test/slice51_e2e.sh && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh`
Expected: ends with `[slice51_e2e] ALL OK` and exit 0 (AC2 status block exposed on the claimed path; the AC1/AC7 full chain `claim-issue → run-lane → execute-issue → verify-issue → open-pr-issue` → `pr_opened (#951 …)`; AC6 the composed PR body has the `## Smoke Test` section + minimum fields + `Closes #51`; AC5 the post-pipeline durable `JobRow` carries the reconciliation-critical fields; AC2 status block exposed on the `pr_opened` path with a real heartbeat; AC3 a second `claim-issue` on the `pr_opened` issue → guard rejects, exit 2, NO second `claim_job`; AC3 a `blocked`-Workpad issue → guard rejects, exit 2, NO second `claim_job`; AC4 a `failed` prior attempt → `SurfaceAmbiguous`, exit 2, NO new lane; the wall-clock sanity guard < 12 min). This is the slice's full-chain functional smoke evidence (AC1/AC6/AC7); record the final lines in the PR body.

- [ ] **Step 4: Commit the e2e smoke**

```bash
git add scripts/test/slice51_e2e.sh
git update-index --chmod=+x scripts/test/slice51_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 51: e2e — slice51 full-chain Phase-2a smoke (D5)

scripts/test/slice51_e2e.sh (opt-in OVERMIND_E2E=1, mirrors the
slice50 idiom): the FULL chain claim-issue -> run-lane -> execute-issue
-> verify-issue -> open-pr-issue drives issue 51 to pr_opened with the
#50-composed PR body's `## Smoke Test` section + minimum fields +
Closes #51 (AC1/AC6/AC7). The AC2 Workpad Liveness Exposure block is
asserted on a progressing (claimed, heartbeat n/a) AND the pr_opened
(real heartbeat) path. AC5: the post-pipeline durable JobRow carries
the reconciliation-critical fields (the Phase-2c seed). AC3: a SECOND
claim-issue on the pr_opened issue -> the read-only duplicate-dispatch
guard rejects (loud stderr "not starting a new lane … active PR …
active_overmind_pr_exists" + exit 2) and inserts NO second claim_job;
a blocked-Workpad issue -> reject exit 2, NO second claim_job. AC4: a
failed prior attempt -> SurfaceAmbiguous (exit 2, names the ambiguous
prior attempt, NO new lane). A generous wall-clock sanity guard
(< 12 min) with an explicit comment that the TRUE 12-minute budget is
a prepared-Ubuntu-host property the deterministic offline harness does
NOT reproduce. Fake `gh` persists+serves the Workpad and stubs pr
create/list/issue view (no GitHub access); git push targets an offline
bare remote. No cargo-test count change (e2e is OVERMIND_E2E-gated;
workspace stays 480 passed, 1 ignored).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 5: Final regression confirmation**

Run: `cargo test --workspace > /tmp/t51.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t51.txt | tail -1; grep '^test result:' /tmp/t51.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `480 passed, 1 ignored` (the 453 baseline preserved + 27 new tests; arithmetic in Self-Review §5, which is canonical).

- [ ] **Step 6: Self-review pass**

Re-read the `## Self-Review` section below against the diff. Confirm every Issue #51 acceptance criterion (AC1–AC7) maps to a landed task + a pinning test (unit/integration AND the slice51 e2e), the `DispatchVerdict` variants + the binary-on-`None` rule are T3/T5-footgun-proof, the AC2 five items are all surfaced + greppable, AC5 = assert+document the existing `JobRow` (no migration/struct), the type/signature consistency holds (`classify_dispatch(Option<&JobRow>) -> DispatchVerdict` pure; `guard_dispatch(u64, &StateStore) -> Result<DispatchVerdict>`; `WorkpadClaim.last_heartbeat_at: Option<String>` serde default/skip; the pure helper signatures), the placeholder scan is clean, the scope boundary is respected (no migration — `heartbeat_db` `version==3`; closed `WorkpadState`(8)/`ReasonCode` UNCHANGED; gate logic/`gate_*`/`run_*_stage`/`run_*_via_container`/`GateOutcome`/state machine UNCHANGED except the ≤3 one-line additive `last_heartbeat_at` populations; no #42 reconciliation; no Phase-2c), and the per-task cumulative test-count arithmetic is internally consistent (starting at 453). Fix any gap before the PR.

- [ ] **Step 7: Confirm a clean tree**

Run: `git status --porcelain`
Expected: empty (everything committed). The lane worktrees the smoke creates live under the system temp dir (`overmind-lanes-*`), NOT inside this repo, and the smoke removes them; the `.overmind/` artifact dir and the `src.txt` modification only ever exist inside those out-of-repo worktrees — they never appear in this repo's `git status`. If anything is uncommitted, it is a missed gate above — resolve and amend the relevant task's commit, do not create a stray commit.

- [ ] **Step 8: Push and open the PR** *(the controller gates whether this step runs)*

**The executor MUST STOP before this step.** Do not push or open the PR until the controller explicitly authorizes Step 8.

```bash
git push -u origin "$(git rev-parse --abbrev-ref HEAD)"
gh pr create --base main --title "Issue 51: Phase 2a smoke harness + duplicate-dispatch guards" --body "$(cat <<'EOF'
Closes #51. Parent #40. Blocked-by #45 (merged) + #46 (merged) + #47
(merged) + #48 (merged) + #49 (merged) + #50 (merged). Preserves the
#39 Phase-2 umbrella invariants and the merged #45/#46/#47/#48/#49/#50
contracts. The FINAL Phase-2a slice.

Phase 2a smoke harness + duplicate-dispatch guards + AC2 Workpad
Liveness Exposure + AC5 reconciliation-seed:

- `dispatch_guard` (NEW module — D1): `crates/master/src/dispatch_guard.rs`
  (+ `pub mod dispatch_guard;` in lib.rs, alphabetical between
  `daemon` and `heartbeat` — the #47 `lane.rs` / #50 `pr_lifecycle.rs`
  precedent for a distinct master-owned concern). A PURE
  `classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict`
  (NO I/O — input pre-read; exhaustively unit-tested without sqlite) +
  a thin `guard_dispatch(issue_number: u64, state: &StateStore) ->
  Result<DispatchVerdict>` that does the single
  `find_job_by_issue(issue as i64)` read (READ-ONLY — NO Workpad
  write, NO state mutation, NO recovery) then `classify_dispatch`.
- `DispatchVerdict { Allow, RejectActivePr { number, url },
  RejectActiveJob { state }, RejectWorkpadOccupied { state },
  SurfaceAmbiguous { state } }` (Debug/Clone/PartialEq/Eq — D2). The
  allow/deny is BINARY on `find_job_by_issue` `None` vs `Some` —
  NEVER a `jobs.state` equality (this STRUCTURALLY dodges the #50
  T3/T5 footgun: a precondition gating on a single expected
  `jobs.state` breaks when the state advanced on a prior run). `None`
  → `Allow` (the ONLY allow path). ANY `Some(row)` → a reject/surface
  verdict (a new lane NEVER auto-starts when a prior row exists —
  exactly Phase-2a's "no stale-job auto-restart"; no `--force`). The
  variant (operator stderr message + AC mapping ONLY) follows the D2
  priority: `pr_number.is_some()` → `RejectActivePr` (AC3 active PR —
  the robust `pr_number` check, NOT `state=="pr_opened"`); else active
  state {claimed,planning,executing,verifying,reviewable} →
  `RejectActiveJob` (AC3 active job); else {pending,blocked,pr_opened}
  → `RejectWorkpadOccupied` (AC3 occupied Workpad); else (incl.
  `failed`/unknown) → `SurfaceAmbiguous` (AC4). Classification is
  total (no panic on any string).
- `run_claim_issue` wiring (D6/D7): the guard runs BETWEEN
  `StateStore::open` and the `ClaimRequest` build (BEFORE
  `claim::claim_issue`). `Allow` → the byte-UNCHANGED claim flow; every
  non-`Allow` verdict → a loud specific stderr line + exit 2 + NO
  `claim_job` (no new lane); infra `Err` → exit 1. The
  `RejectActivePr` message references
  `ReasonCode::ActiveOvermindPrExists` ONLY as the operator label —
  NO new `ReasonCode`, NO Workpad write/correction (that is #42), NO
  recovery (that is Phase 2c).
- AC2 Workpad Liveness Exposure (D4/D8): exactly ONE new
  `WorkpadClaim` field `last_heartbeat_at: Option<String>`
  (`#[serde(default, skip_serializing_if = "Option::is_none")]` — NO
  migration; the value is already the #47 v3 `jobs.last_heartbeat_at`;
  serde-default so pre-#51 Workpad bodies still parse). Threaded by ≤1
  additive line each at the Workpad-claim build sites
  (`claim.rs` → `None` at BOTH the claimed + invalid-workflow builds; `plan_gate::write_workpad` →
  `job.last_heartbeat_at.clone()` — auto-covers plan/execute/verify;
  `pr_lifecycle::write_pr_workpad`). Two PURE closed-enum-exhaustive
  helpers `continue_waiting_for(WorkpadState)->bool` /
  `human_intervention_for(WorkpadState)->bool`. `render_workpad_body`
  gains a deterministic, e2e-/unit-greppable AC2 status block
  surfacing all five AC2 items (current stage / last heartbeat or
  `n/a` / running-command-or-wait [`BlockedInfo` for pending|blocked
  else `stage <stage> running`] / continue-waiting /
  human-intervention) — the 3 derived items are render-time TEXT (NOT
  new typed JSON fields). NO new `WorkpadState`/`ReasonCode`/migration.
- AC5 Reconciliation State (D3): the EXISTING durable `JobRow` IS the
  minimal Phase-2c reconciliation seed — a CONTEXT.md term + a
  post-pipeline unit assertion (`find_job_by_issue` carries
  worktree_path/branch_name/stage_output_path/container_id/pr_number/
  pr_url/last_heartbeat_at/state/stage + identity) + the slice51 e2e
  assertion. Phase 2a only WRITES it; it never auto-recovers.
  Dead-container/stale-job/lease/replay/orphan recovery +
  Workpad-vs-DB reconciliation are Phase-2c / #42 (OUT). NO migration
  (`schema_version` stays 3), NO new struct/table, NO `reconciliation`
  type — the default lock.
- D5 full-chain offline e2e: `scripts/test/slice51_e2e.sh` (opt-in
  `OVERMIND_E2E=1`, the slice50 idiom) drives `claim → run-lane →
  execute → verify → open-pr` to `pr_opened` + the composed
  `## Smoke Test` section (AC1/AC6/AC7), asserts the AC2 block on a
  progressing AND a pr_opened path, the AC5 post-pipeline `JobRow`
  fields, AC3 (second claim on pr_opened → reject exit 2, NO second
  claim_job; blocked-Workpad → reject), AC4 (failed → SurfaceAmbiguous
  exit 2, NO new lane), and a generous wall-clock sanity guard.
- No migration (D8: `schema_version` stays 3; `state.rs` `MIGRATIONS`
  byte-UNCHANGED; `heartbeat_db` `version==3` unchanged). No new
  `ReasonCode` (D6). No new `WorkpadState` (D8 — the closed 8-variant
  set + `assert_eq!(all.len(), 8)` unchanged). The ONLY struct change
  is the single additive `WorkpadClaim.last_heartbeat_at`. Gate logic
  / `gate_*` / `run_*_stage` / `run_*_via_container` / `GateOutcome` /
  `workpad_state()` / `open_pr` / `compose_pr_body` are byte-UNCHANGED
  except the ≤3 one-line additive `last_heartbeat_at` populations.
- Non-goals honored: NO auto-restart/auto-replace/auto-retry of a
  prior attempt (Phase-2a "no stale-job auto-restart"; reject-only; no
  `--force`); NO #42 reconciliation (Workpad-vs-DB drift; the
  `extract_json_block` seam is #42's); NO workflow-hash drift check
  (gemini-#46 → #42); NO Phase-2c recovery (dead-container, stale-job,
  multi-account lease, crash-after-stage replay, orphan cleanup).

## HITL framings (stated, NOT silently re-decided)
- **AC2 vs the Phase-2a synchronous-stages model:** Phase-2a stages
  run synchronously — there is NO async heartbeating *during* a
  running stage (`last_heartbeat_at` is written by `set_job_runtime`
  AFTER a stage completes). True real-time mid-stage telemetry is the
  Phase-2c long-running-container model, EXCLUDED. AC2 here is scoped
  to what the Workpad EXPOSES when observed (between/after stage
  writes, and for over-budget/pending/blocked states) — current stage,
  last heartbeat (or `n/a`), running-command/wait-condition,
  continue-waiting, human-intervention — all derived deterministically
  from the existing state+stage+`BlockedInfo` + the one new
  `last_heartbeat_at` field.
- **AC6 offline-deterministic-harness vs prepared-Ubuntu-host:** the
  #51 smoke harness is OFFLINE deterministic (fake `gh`, offline bare
  remote, shell stages) — it proves the functional path + the guards
  + the AC2 exposure + the AC5 assertion deterministically and wraps
  the chain in a generous wall-clock sanity guard, but it CANNOT
  exercise the TRUE 12-minute budget (a prepared-host property: real
  `gh`, real agent runners, real dependency fetch on a real Ubuntu
  host). AC6 is satisfied by the controller-opened #51 slice PR's
  Verification block reporting the e2e tail `[slice51_e2e] ALL OK` +
  the harness asserting the #50-composed product-PR body's
  `## Smoke Test` section. The #51 slice PR is the standard plan PR,
  NOT a #50-product PR.

## Locked-decision notes for review (D1–D8)
The guard is a brand-new module (`crates/master/src/dispatch_guard.rs`
+ `pub mod dispatch_guard;` in lib.rs, alphabetical between `daemon`
and `heartbeat`); `plan_gate.rs`/`gate_*`/`run_*_stage`/
`run_*_via_container`/`GateOutcome`/`pr_lifecycle.rs`'s
`open_pr`/`compose_pr_body` are byte-UNCHANGED except the ≤3 one-line
additive `last_heartbeat_at` Workpad-claim populations (D1/D4). The
allow/deny is binary on `find_job_by_issue` `None` vs `Some` — NEVER a
`state` equality (D2 — the #50 T3/T5 footgun is structurally dodged:
`classify_dispatch` returns `Allow` IFF `None`; the variant is
message-only). `guard_dispatch` is READ-ONLY (D1/D7 — one
`find_job_by_issue` read, no Workpad write, no state mutation, no
recovery; #42 + Phase-2c are OUT). AC5 is assert+document the existing
`JobRow` (D3 — NO migration/struct/`reconciliation` type, the default
lock). The ONLY struct change is the single additive
`WorkpadClaim.last_heartbeat_at: Option<String>` serde default/skip
(D4/D8 — NO migration; the value is the existing #47 v3 column). No new
`ReasonCode` (D6 — `ActiveOvermindPrExists` referenced only as the
`RejectActivePr` operator label). `schema_version` stays 3; `state.rs`
`MIGRATIONS` byte-UNCHANGED; `heartbeat_db` `version==3` unchanged; the
closed `WorkpadState` 8-variant set + `assert_eq!(all.len(), 8)`
UNCHANGED (D8).

**Remaining concerns (flagged for the adversarial reviewer — NOT
silently re-decided):**
1. **AC2's Phase-2a-faithful minimal interpretation.** AC2 reads like
   live mid-stage telemetry; Phase-2a stages are synchronous (no
   async heartbeat during a running stage). This slice exposes the
   five AC2 items as a deterministic render-time block computed from
   the existing state+stage+`BlockedInfo` + the one new
   `last_heartbeat_at` field — "what the Workpad EXPOSES when
   observed", not mid-stage live telemetry (that is Phase-2c). Flagged
   for the reviewer to confirm this is the correct Phase-2a scope vs a
   richer real-time model (which would require the excluded Phase-2c
   long-running-container).
2. **AC6 offline harness vs the true 12-minute prepared-host budget.**
   The offline deterministic harness completes in seconds and proves
   the functional path + guards + AC2 + AC5; the true 12-minute budget
   is a prepared-Ubuntu-host property the offline harness deliberately
   does not reproduce. AC6 is satisfied by the slice PR's Verification
   block (the `[slice51_e2e] ALL OK` tail + the asserted composed
   `## Smoke Test` section). Flagged for the reviewer to confirm the
   offline-evidence framing is acceptable for the Phase-2a acceptance
   PR vs a mandatory prepared-host run.

## Verification
- `cargo fmt --all --check` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace` — `cargo test: 480 passed, 1 ignored` (27
  new tests: 12 Task-2 + 7 Task-3 + 7 Task-4 + 1 Task-5; the
  453-test pre-existing #45+#46+#47+#48+#49+#50 suite green UNCHANGED;
  gate logic / `gate_*` / `run_*_stage` / `run_*_via_container` /
  `GateOutcome` / `open_pr` / `compose_pr_body` byte-UNCHANGED except
  the ≤3 one-line additive `last_heartbeat_at` populations;
  `heartbeat_db` `version==3` unchanged; the closed `WorkpadState`(8)
  set unchanged)
- Full-chain functional smoke: `OVERMIND_E2E=1 bash
  scripts/test/slice51_e2e.sh` — `[slice51_e2e] ALL OK` (AC2 block on
  the claimed path; AC1/AC7 `claim → run-lane → execute → verify →
  open-pr` → `pr_opened (#951 …)`; AC6 the composed PR body has the
  `## Smoke Test` section + minimum fields + `Closes #51`; AC5 the
  post-pipeline `JobRow` carries the reconciliation-critical fields;
  AC2 block on the `pr_opened` path with a real heartbeat; AC3 second
  claim-issue on a `pr_opened` issue → reject exit 2, NO second
  `claim_job`; AC3 a `blocked`-Workpad issue → reject exit 2; AC4 a
  `failed` prior attempt → `SurfaceAmbiguous` exit 2, NO new lane;
  the wall-clock sanity guard < 12 min)

## Execution-discovered plan defects
none at authoring (any divergence found while implementing a task is
recorded in the plan's `## Execution-discovered plan defect` section
and synced to the committed code, plan==code).

## Domain language
CONTEXT.md gains: Duplicate-Dispatch Guard, Dispatch Verdict,
Reconciliation State, Workpad Liveness Exposure (+ 3 relationships).

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**1. Spec/AC coverage (Issue #51):**
- **AC1** "Smoke harness drives a real `ready-for-agent` issue through `Plan -> Execute -> Verify` to a reviewable PR or clear Workpad `pending`/`blocked` under the stated controlled conditions within 12 minutes." → `scripts/test/slice51_e2e.sh` (Task 6) drives the FULL chain `claim-issue → run-lane → execute-issue → verify-issue → open-pr-issue` to `pr_opened` and asserts the #50-composed `## Smoke Test` section + a generous wall-clock sanity guard (< 12 min), with the explicit "the true 12-min budget is a prepared-host property" framing (HITL framing 2). Tests: the slice51 e2e `AC1/AC7 full chain … -> pr_opened` + `wall-clock sanity` assertions (Task 6). (The 12-minute budget itself is a prepared-host property the offline harness deliberately does not reproduce — stated, not silently re-decided.)
- **AC2** "Over-12-minute runs still expose current stage, last heartbeat, running command/wait condition, continue-waiting flag, and human-intervention flag in the Workpad." → the one new `WorkpadClaim.last_heartbeat_at` field (Task 4 Step 1) + the pure `continue_waiting_for`/`human_intervention_for` helpers (Task 4 Step 2) + the deterministic e2e-/unit-greppable AC2 status block in `render_workpad_body` (Task 4 Step 2), threaded by ≤1 line each at the three Workpad-claim sites (Task 4 Step 3). The five items are: current stage (`- current stage:`), last heartbeat (`- last heartbeat:` or `n/a`), running-command/wait-condition (`- running command / wait condition:` — `BlockedInfo` for pending/blocked else `stage <stage> running`), continue-waiting (`- continue waiting:`), human-intervention (`- human intervention needed:`). Tests: `continue_waiting_for_is_exhaustive_over_the_closed_8`, `human_intervention_for_is_exhaustive_over_the_closed_8`, `ac2_block_surfaces_all_five_items_on_a_progressing_path`, `ac2_block_shows_na_when_no_heartbeat_and_blocked_wait_condition`, `last_heartbeat_at_serde_defaults_when_absent_in_an_old_body`, `last_heartbeat_at_is_skipped_when_none_and_present_when_some` (Task 4); the slice51 e2e asserts the AC2 block on a progressing (claimed, heartbeat `n/a`) AND a `pr_opened` (real heartbeat) path (Task 6).
- **AC3** "Pre-dispatch duplicate guards reject a second lane/PR for an issue with an active job, active PR, or `pending`/`blocked`/`pr_opened` Workpad." → `classify_dispatch` (Task 2): `pr_number.is_some()` → `RejectActivePr`; active state → `RejectActiveJob`; `pending`/`blocked`/`pr_opened` → `RejectWorkpadOccupied`. `guard_dispatch` + the `run_claim_issue` wiring (Task 3): each non-`Allow` verdict → loud stderr + exit 2 + NO `claim_job`. Tests: `pr_number_some_is_reject_active_pr_regardless_of_state`, `each_active_state_without_pr_is_reject_active_job`, `pending_blocked_pr_opened_without_pr_is_reject_workpad_occupied`, `pr_number_priority_beats_an_active_state`, `pr_number_priority_beats_pending_blocked` (Task 2), `guard_dispatch_rejects_an_active_job`, `guard_dispatch_rejects_a_pending_workpad`, `guard_dispatch_rejects_a_blocked_workpad`, `guard_dispatch_rejects_an_active_pr_via_pr_number` (Task 3); the slice51 e2e `AC3 second claim-issue on a pr_opened issue` + `AC3 claim-issue on a blocked-Workpad issue` (both → reject exit 2, NO second `claim_job`) (Task 6).
- **AC4** "An ambiguous prior attempt is surfaced as `failed`/`pending` instead of starting another lane." → `classify_dispatch` (Task 2): any `state` not matching the active/occupied sets (incl. `failed`/unknown) → `SurfaceAmbiguous{state}`; the `run_claim_issue` wiring (Task 3) prints "has an ambiguous prior attempt (state: {s}); surface it as failed/pending instead of starting another lane" + exit 2 + NO `claim_job`. Tests: `failed_without_pr_is_surface_ambiguous`, `unknown_state_without_pr_is_surface_ambiguous_total_no_panic` (Task 2), `guard_dispatch_surfaces_a_failed_prior_attempt` (Task 3); the slice51 e2e `AC4 ambiguous failed prior attempt -> SurfaceAmbiguous, exit 2, NO new lane` (Task 6).
- **AC5** "Minimal reconciliation state exists to support Phase 2c recovery without implementing the excluded 2c behaviors." → the CONTEXT.md "Reconciliation State" term + the matching Relationships bullet (Task 1) document the existing durable `JobRow` as the Phase-2c-recovery seed (Phase 2a only WRITES it, never auto-recovers; dead-container/stale-job/lease/replay/orphan + Workpad-vs-DB reconciliation are Phase-2c/#42, OUT); the assertion half (Task 5) pins a post-pipeline `JobRow` carrying every reconciliation-critical field. NO migration (`schema_version` stays 3), NO new struct/table, NO `reconciliation` type (D3 — assert+document, the default lock; a typed record is NOT silently added — it is flagged in the Locked-decision notes if ever reconsidered, but this plan keeps the default lock). Tests: `ac5_post_pipeline_jobrow_is_the_phase2c_reconciliation_seed` (Task 5); the slice51 e2e `AC5 post-pipeline JobRow carries the reconciliation-critical fields` (Task 6).
- **AC6** "The acceptance PR's `Smoke Test` section shows the actual end-to-end issue → reviewable-PR result." → the #51 slice PR (the standard plan PR, controller-opened at Task 6 Step 8) carries a Verification block reporting `OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh` → `[slice51_e2e] ALL OK` (the end-to-end chain result) + the harness asserting the #50-composed product-PR body's `## Smoke Test` section is present with its minimum fields. The offline-vs-prepared-host framing is stated explicitly (HITL framing 2; the Locked-decision notes concern 2). Tests: the slice51 e2e `AC6 composed PR body has the ## Smoke Test section + minimum fields` (Task 6); the PR Verification block (Task 6 Step 8).
- **AC7** "Proves the complete Phase 2a issue-to-reviewable-PR path and preserves the Phase 2 umbrella invariants from #39." → the slice51 e2e drives the COMPLETE merged Phase-2a chain (`claim → run-lane → execute → verify → open-pr`) end-to-end (AC1/AC7) and the workspace regression suite (453 baseline preserved, byte-UNCHANGED gate/PR family except the ≤3 one-line additive populations) proves the #39 umbrella invariants + the merged #45–#50 contracts are preserved. Tests: the slice51 e2e full-chain + the `cargo test --workspace` 480-green regression net (Task 6 Steps 2/3/5).
- **The `DispatchVerdict` variants + the binary-on-`None` rule (T3/T5-footgun-proof):** `DispatchVerdict { Allow, RejectActivePr{number,url}, RejectActiveJob{state}, RejectWorkpadOccupied{state}, SurfaceAmbiguous{state} }` (Debug/Clone/PartialEq/Eq, Task 2). The allow/deny is BINARY on `find_job_by_issue` `None` vs `Some` — `classify_dispatch` returns `Allow` IFF `None`; ANY `Some(row)` is a reject/surface verdict; the variant is chosen for the message ONLY by the D2 priority. This STRUCTURALLY avoids the #50 T3/T5 defect class (no precondition gates on a single expected `jobs.state`). Pinned by `none_is_the_only_allow_path`, `any_some_row_is_never_allow`, `allow_is_exactly_iff_none` (Task 2) + `guard_dispatch_allows_a_never_claimed_issue` (Task 3).
- **Scope boundary** "no migration — `heartbeat_db` `version==3`; closed `WorkpadState`(8)/`ReasonCode` UNCHANGED; gate logic/`gate_*`/`run_*_stage`/`run_*_via_container`/`GateOutcome`/state machine UNCHANGED except the ≤3 one-line additive `last_heartbeat_at` populations; no #42 reconciliation; no Phase-2c" → `state.rs` `MIGRATIONS` byte-UNCHANGED (`heartbeat_db` `version==3` re-run green every task); the closed `WorkpadState` 8-variant enum + `assert_eq!(all.len(), 8)` UNCHANGED; the `ReasonCode` set UNCHANGED (`ActiveOvermindPrExists` referenced only as the `RejectActivePr` operator label — no new code); the ONLY struct change is the single additive `WorkpadClaim.last_heartbeat_at: Option<String>`; `plan_gate.rs`/`pr_lifecycle.rs`/`claim.rs` are touched ONLY by the ≤3 one-line additive `last_heartbeat_at` Workpad-claim populations (gate logic / `gate_*` / `run_*_stage` / `run_*_via_container` / `GateOutcome` / `workpad_state()` / `open_pr` / `compose_pr_body` byte-UNCHANGED); `guard_dispatch` is READ-ONLY (one `find_job_by_issue` read; no Workpad write/correction — that is #42; no recovery — that is Phase-2c); no `--force`/auto-retry. Clean seam left for #42 (Workpad-vs-DB reconciliation via `extract_json_block`) and Phase-2c (the durable `JobRow` recovery seed).

**2. Placeholder scan:** No "TBD"/"handle errors"/"similar to Task N"/"add error handling"/"write tests for the above"/"etc." in any code or step. Every code step contains complete, compilable Rust/bash; every test helper (`job_row`, `claimed_store`) is transcribed in full, not referenced by name only; every run step has an exact command + expected output; every task ends in a `git add <exact files> && git commit` with the required `Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>` footer; Task 6 Step 8 is the controller-gated push + `gh pr create --base main` with a full body containing `Closes #51`, parent #40, blocked-by #45–#50 (merged), the per-area summary, the D1–D8 + AC2/AC6 framings, a Verification block (`cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo test: 480 passed, 1 ignored` / `OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh` → `[slice51_e2e] ALL OK`), an `## Execution-discovered plan defects` line (none at authoring), a Domain-language line, and the `🤖 Generated with [Claude Code](https://claude.com/claude-code)` footer. The Task-2 `guard_dispatch` stub is an explicit transient TDD seam (`unimplemented!("guard_dispatch is implemented in Task 3")`, replaced wholesale in Task 3 Step 1, with a test-ownership note in both tasks) — it is NOT a plan placeholder (the final code has no stub; no test calls it in Task 2).

**3. Type/signature consistency vs the verified #45/#46/#47/#48/#49/#50 in-tree APIs:** Verified against the actual source in this worktree at plan-authoring time:
- `dispatch_guard.rs` (new): `pub fn classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict` — PURE (no I/O; input pre-read). `pub async fn guard_dispatch(issue_number: u64, state: &StateStore) -> Result<DispatchVerdict>` — ONE `state.find_job_by_issue(issue_number as i64)` read then `classify_dispatch(existing.as_ref())`. `pub enum DispatchVerdict { Allow, RejectActivePr { number: String, url: String }, RejectActiveJob { state: String }, RejectWorkpadOccupied { state: String }, SurfaceAmbiguous { state: String } }` derive `Debug, Clone, PartialEq, Eq`.
- `state.rs`: `JobRow` has EXACTLY the 19 fields used by `job_row` (12 base + 7 #47 v3 runtime, verified verbatim: `job_id, attempt_id, issue_number, state, workflow_ref, workflow_hash, account, lane, stage, workpad_comment_id, created_at, updated_at, worktree_path, container_id, stage_output_path, branch_name, pr_number, pr_url, last_heartbeat_at`; `pr_number`/`pr_url`/`last_heartbeat_at: Option<String>`, `state: String` free-form). `pub async fn find_job_by_issue(&self, issue_number: i64) -> Result<Option<JobRow>>` returns the MOST-RECENT row (`ORDER BY created_at DESC, rowid DESC LIMIT 1`) or `Ok(None)`. `pub async fn claim_job(&self, row: &JobRow) -> Result<()>`; `pub async fn set_job_state(&self, job_id: &str, state: &str, stage: &str, updated_at: &str) -> Result<()>`; `pub async fn set_job_runtime(&self, job_id: &str, rt: &RuntimeFields) -> Result<()>` with `RuntimeFields { worktree_path, container_id, stage_output_path, branch_name, pr_number, pr_url, last_heartbeat_at: Option<String> }` (`#[derive(Debug, Clone, Default, PartialEq, Eq)]` — `..rt.clone()` struct-update is valid); `StateStore::open(&str)`; the `v3_tests` fixture idiom (`tempfile::tempdir()` + `sqlite://{}` + `StateStore::open`) confirmed. `MIGRATIONS` byte-UNCHANGED; `schema_version` stays 3 (`heartbeat_db.rs` asserts `version == 3`, twice — D8).
- `workpad.rs`: `WorkpadClaim` has 11 fields with `blocked: Option<BlockedInfo>` LAST (it carries `#[serde(... flatten)]` so it MUST stay last) — #51 inserts `last_heartbeat_at: Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`) IMMEDIATELY BEFORE `blocked` (so `blocked`/`flatten` stays final). `WorkpadState` is the closed 8-variant `enum { Claimed, Planning, Executing, Verifying, PrOpened, Pending, Blocked, Failed }` (`Copy`), pinned by `assert_eq!(all.len(), 8)` — UNCHANGED; `continue_waiting_for`/`human_intervention_for` `match` it exhaustively (no `_` arm — adding a 9th variant later would force a compile error, the intended closed-enum guard). `pub fn render_workpad_body(c: &WorkpadClaim) -> String`, `pub const WORKPAD_HEADING`, `pub fn extract_json_block(body: &str) -> Option<String>`, `BlockedInfo { reason, offending, human_action }`, `#[cfg(test)] FakeWorkpadStore` — confirmed. The compact single-line JSON invariant is preserved (the AC2 block is human-summary text BEFORE the ```json fence; the fenced block is still `serde_json::to_string(c)` one-liner — `extract_json_block` still finds the only `\n``` ` as the closing fence).
- `claim.rs`: TWO `WorkpadClaim { … }` builds — both gain `last_heartbeat_at: None,` before their final `blocked:` field (neither build has a heartbeat: `block_invalid_workflow` never claims a job; `claim_issue` is claim-time): (1) the `claim_issue` build (`state: WorkpadState::Claimed, … blocked: None,`) — #51 adds `last_heartbeat_at: None,` before `blocked: None,`; (2) the `block_invalid_workflow` build (`state: WorkpadState::Blocked, … blocked: Some(BlockedInfo {…})`) — #51 adds `last_heartbeat_at: None,` before `blocked: Some(BlockedInfo {`. `claim::claim_issue(req, store, state)` signature/`ClaimRequest`/`ClaimOutcome` byte-UNCHANGED (the guard runs BEFORE it in `run_claim_issue`).
- `plan_gate.rs`: `async fn write_workpad(store, job: &crate::state::JobRow, state: WorkpadState, stage: &str, reason: Option<(&str, String, String)>) -> Result<()>` builds `let claim = WorkpadClaim { … updated_at: now(), blocked: reason.map(…), }` — #51 adds `last_heartbeat_at: job.last_heartbeat_at.clone(),` before `blocked:` (the re-read `JobRow` is the `job` param; this single shared site auto-covers plan/execute/verify). NO other byte of `plan_gate.rs` changes (`gate_*`/`run_*_stage`/`run_*_via_container`/`GateOutcome`/`workpad_state()`/`now()` byte-UNCHANGED).
- `pr_lifecycle.rs`: `async fn write_pr_workpad(store, job: &JobRow, wp_state: WorkpadState, stage: &str, reason: Option<(&str, String, String)>) -> Result<()>` builds the analogous `let claim = WorkpadClaim { … blocked: reason.map(…), }` — #51 adds `last_heartbeat_at: job.last_heartbeat_at.clone(),` before `blocked:`. `open_pr`/`compose_pr_body`/duplicate detection byte-UNCHANGED.
- `main.rs`: `fn run_claim_issue(config_path: &std::path::Path, issue_number: u64, repo_path: &std::path::Path, account: &str, lane: &str) -> ExitCode` — inside `rt.block_on(async move { … })`, the guard is inserted BETWEEN the `let state = match overmind::state::StateStore::open(&cfg.master.database_url).await { … };` block and the `let req = overmind::claim::ClaimRequest {` line; `Allow` → fall through to the byte-UNCHANGED `ClaimRequest` build + `claim::claim_issue` match; non-`Allow` → early `ExitCode::from(2)`; infra `Err` → `ExitCode::from(1)`. `use std::io::{self, Write}`/`std::process::ExitCode` confirmed at the top; `overmind::stage::ReasonCode::ActiveOvermindPrExists.as_str()` → `"active_overmind_pr_exists"` confirmed in `stage.rs`. `repo_default_branch`/`init_tracing`/the `ClaimRequest` build/the `claim::claim_issue` match/every other variant/arm/handler byte-UNCHANGED.
- `stage.rs`: `ReasonCode::ActiveOvermindPrExists` defined (`as_str()` → `"active_overmind_pr_exists"`, `kind()` → `ReasonKind::Blocked`) and currently UNUSED — #51 references it ONLY for the `RejectActivePr` operator label (no new `ReasonCode`; no `kind()`/`as_str()`/enum change — D6).
- `tempfile`/`serde_json`/`anyhow` confirmed master-crate deps; **no new workspace dependency**.

**4. YAGNI / scope-boundary audit:** `dispatch_guard.rs` is a brand-new module doing exactly one thing (the read-only pre-dispatch go/no-go); `classify_dispatch` is a SEPARATE pure fn ONLY for exhaustive sqlite-free unit-testability (D1 — not speculation). NO `--force`/auto-retry/auto-restart (Phase-2a "no stale-job auto-restart"; the guard is reject-only — the operator's explicit retry path is OUT of #51). NO #42 reconciliation (the guard reads `find_job_by_issue` and rejects; it NEVER writes/corrects the Workpad — `extract_json_block` drift detect/correct is #42's seam, untouched). NO workflow-hash drift check (the deliberate gemini-#46 → #42 inheritance). NO Phase-2c recovery (dead-container/stale-job/lease/replay/orphan — none implemented; the durable `JobRow` is asserted+documented as the seed only, D3). NO migration (D8 — `schema_version` stays 3; the one new `WorkpadClaim.last_heartbeat_at` is a serde-defaulted Option whose value is the existing #47 v3 `jobs.last_heartbeat_at` column — struct change only). NO new `ReasonCode` (D6) / `WorkpadState` (D8 — the closed 8-set unchanged) / `StageOutput`/`StageId`/`StageStatus` change. The AC2 three derived items are render-time TEXT, NOT new typed JSON fields (D4 — keeps the parsed `WorkpadClaim` contract minimal: ONE new field, not four). AC5 is assert+document, NOT a typed record/migration (D3 — the default lock; a typed record is flagged for review if ever reconsidered, never silently added). The plan_gate.rs/pr_lifecycle.rs/claim.rs edits are EXACTLY ≤3 one-line additive `last_heartbeat_at` populations — gate logic / `gate_*` / `run_*_stage` / `run_*_via_container` / `GateOutcome` / `workpad_state()` / `open_pr` / `compose_pr_body` are touched ZERO further bytes. The offline PATH-shim `gh` + bare remote in `slice51_e2e.sh` is the minimal robust deterministic approach (the slice50 idiom; no network) — the true 12-min budget is explicitly a prepared-host property (HITL framing 2), not silently claimed by the offline run.

**5. Per-task cumulative test-count consistency:** baseline **453 passed, 1 ignored** (whichever form the proxy emits — the rtk-collapsed `cargo test: 453 passed, 1 ignored` line is authoritative; under rtk the per-suite awk-sum is `0 passed, 0 ignored`; the merged #45+#46+#47+#48+#49+#50 suite already bakes in the #48/#49 self-skipping Docker-opt-in test as the "1 ignored"). #51 adds NO container path, so the "1 ignored" is unchanged. All new tests live in the single new `dispatch_guard::dispatch_guard_tests` module and the existing `workpad::workpad_tests` module; the merged suites are re-run unchanged-green, NOT added (no double-count; `plan_gate.rs`/`pr_lifecycle.rs`/`claim.rs` are touched only by the ≤3 one-line additive populations — no test touched, the existing assertions are unaffected since `last_heartbeat_at` is `skip_serializing_if = Option::is_none` so a `None` adds no JSON key, and the AC2 block is additive text the existing tests do not pin).

- **Task 1** = 453 (docs only, no tests).
- **Task 2** net-new = **12** `classify_dispatch` tests — count the `#[test]` attributes in the Task-2 `dispatch_guard_tests` block literally: `none_is_the_only_allow_path`(1), `pr_number_some_is_reject_active_pr_regardless_of_state`(2), `pr_number_without_url_is_still_reject_active_pr`(3), `each_active_state_without_pr_is_reject_active_job`(4), `pending_blocked_pr_opened_without_pr_is_reject_workpad_occupied`(5), `failed_without_pr_is_surface_ambiguous`(6), `unknown_state_without_pr_is_surface_ambiguous_total_no_panic`(7), `pr_number_priority_beats_an_active_state`(8), `pr_number_priority_beats_pending_blocked`(9), `any_some_row_is_never_allow`(10), `allow_is_exactly_iff_none`(11), `verdict_derives_debug_clone_partialeq_eq`(12) = **12** net-new → 453 + 12 = **465**.
- **Task 3** net-new = **7** `guard_dispatch` tests (`guard_dispatch_allows_a_never_claimed_issue`, `guard_dispatch_rejects_an_active_job`, `guard_dispatch_rejects_a_pending_workpad`, `guard_dispatch_rejects_a_blocked_workpad`, `guard_dispatch_surfaces_a_failed_prior_attempt`, `guard_dispatch_rejects_an_active_pr_via_pr_number`, `guard_dispatch_uses_the_most_recent_row_for_the_issue`) → 465 + 7 = **472**.
- **Task 4** net-new = **7** `workpad_tests` (`continue_waiting_for_is_exhaustive_over_the_closed_8`, `human_intervention_for_is_exhaustive_over_the_closed_8`, `ac2_block_surfaces_all_five_items_on_a_progressing_path`, `ac2_block_shows_na_when_no_heartbeat_and_blocked_wait_condition`, `last_heartbeat_at_serde_defaults_when_absent_in_an_old_body`, `last_heartbeat_at_is_skipped_when_none_and_present_when_some`, `ac2_running_line_is_fence_safe_when_human_action_contains_a_json_fence`) → 472 + 7 = **479**. (The `fn claim()` fixture line + the 5 in-tree `WorkpadClaim { … }` constructors (incl. BOTH `claim.rs` builds — `block_invalid_workflow` state-Blocked and `claim_issue` state-Claimed) gain the one new field — EDITS, not new tests; existing assertions are unaffected since `last_heartbeat_at` is `skip_serializing_if = Option::is_none` so a `None` adds no JSON key, and the AC2 block is additive text the existing tests do not pin.)
- **Task 5** net-new = **1** (`ac5_post_pipeline_jobrow_is_the_phase2c_reconciliation_seed`) → 479 + 1 = **480**.
- **Task 6** = 480 (the opt-in `slice51_e2e.sh` is `OVERMIND_E2E=1`-gated, NOT a `cargo test` item).

**Final = 453 + 12 + 7 + 7 + 1 = 480 passed, 1 ignored** (12 Task-2 + 7 Task-3 + 7 Task-4 + 1 Task-5 = 27 net-new across the new `dispatch_guard_tests` + the existing `workpad_tests`; #51 adds NO Docker-opt-in test so the "1 ignored" is unchanged: the pre-existing #48/#49 self-skip, untouched). The per-task `cargo test --workspace` expecteds are internally consistent with every Step "Expected" line in Tasks 2–6: Task 1 → 453, Task 2 → 465, Task 3 → 472, Task 4 → 479, Task 5 → 480, Task 6 → 480.

---

## Execution-discovered plan defect

_(Any divergence found while implementing a task is recorded here — mirroring the #45/#46/#47/#48/#49/#50 plans — not silently changed. Each item is detailed inline at its task; this is the consolidated index. Empty at plan-authoring time; the executor appends here if the in-tree reality diverges from a transcribed signature/anchor.)_

### Task 2 — two zero-behavior clippy-cleanliness adjustments to the plan-verbatim `dispatch_guard.rs` (plan==code synced)

The plan's verbatim Task-2 `dispatch_guard.rs` code triggered `cargo clippy --workspace --all-targets -- -D warnings`, which the plan's gate requires clean (same class as #46 Task-3 `doc_lazy_continuation` / #48 Task-5 / #50 Task-2 unused-`Context`): (i) `use anyhow::{Context, Result};` — `Context` is unused in Task-2 scope (`classify_dispatch` is pure; the `guard_dispatch` stub has no `?`/`.context(...)`), so it tripped `unused_imports`; the implementer used `use anyhow::Result;`. (ii) the `classify_dispatch` doc-comment's numbered list immediately followed by the `/// Total: …` continuation tripped `doc_lazy_continuation`; the implementer inserted a bare `///` line between item 4 and the `Total:` line. Both are zero-behavior (no logic/spec/signature/test change — spec-compliance review confirmed `classify_dispatch` is still provably `Allow`-iff-`None`, D2/D1/D6/D8 intact, 12 tests + `465 passed, 1 ignored` unchanged). The committed plan's Task-2 code block was synced to match the committed `dispatch_guard.rs` (the `use anyhow::Result;` line + the bare `///` doc line) so plan==code holds. Caught by the Task-2 spec-compliance review (commit 4bf6866). Recorded per the plan==code discipline; no locked decision weakened; cumulative `465 passed, 1 ignored` unchanged.

### Task 3 — the `Context` import re-add was missing from the Task-3 Step-1 instruction (staged-import evolution)

Task 2 (correctly) clippy-synced `dispatch_guard.rs` to `use anyhow::Result;` (`Context` was unused in Task-2 scope). Task 3's `guard_dispatch` body uses `.context("dispatch guard: reading the prior Lane Claim")?`, which requires `anyhow::Context` in scope — but the plan's Task-3 Step-1 instruction only said "Replace the ENTIRE function" and did NOT instruct re-adding `Context` to the import, so the plan as authored would not compile at Task 3 (`error[E0599]: no method named 'context'`). This is the exact staged-import pattern from #50 (Task-2 removes the not-yet-used `Context`, Task-3 re-adds it when `.context(...)` is introduced). The implementer applied the minimal zero-behavior fix (`use anyhow::{Context, Result};`) and reported it; the committed plan's Task-3 Step 1 was synced to instruct the import re-add FIRST (before replacing the function), so plan==code holds. Caught by the Task-3 implementer + confirmed at the Task-3 spec review (commit 77f4890). Zero behavior/logic/spec change (guard_dispatch is still READ-ONLY: single `find_job_by_issue` read → `classify_dispatch`); no locked decision weakened; cumulative `472 passed, 1 ignored` unchanged.

### Task 4 — AC2 running line + pre-existing summary line: latent `extract_json_block` false-fence risk ([MAJ]; plan==code synced; scope expansion controller-approved)

The plan's Task-4 `render_workpad_body` embedded `BlockedInfo.reason`/`offending`/`human_action` as unescaped plain text BEFORE the ` ```json ` fence in BOTH (a) the new AC2 `running` line and (b) the pre-existing `summary` line (which renders EARLIER than the AC2 block). A `\n```json\n…\n```\n` in `human_action` would make `extract_json_block` latch a FALSE fence opening on the first ` ```json\n` it encounters — returning the injected fenced object instead of the real `WorkpadClaim` JSON, thereby corrupting the machine-parsed Workpad contract that the slice51 e2e and the #42 reconciliation seam depend on. This was not triggered by any current static `human_action` value (all are newline-free and fence-free), and the pre-existing `json_block_survives_a_fenced_snippet_in_a_string_value` test only exercised a ` ```yaml ` fence (which `extract_json_block`'s ` ```json\n ` opener never matches), so the risk was never caught. Resolution: collapse BOTH the `summary` and the AC2 `running` values to a single fence-safe line (`\n` → space) — behavior-preserving for all current static strings, also satisfies D4's deterministic-single-line-greppable requirement, and net-CLOSES the pre-existing latent risk; +1 regression test (`ac2_running_line_is_fence_safe_when_human_action_contains_a_json_fence` — injects a ` ```json ` fence + newlines into `human_action`, asserts `extract_json_block` still returns the REAL `WorkpadClaim` JSON with `state=="blocked"` and no injected object, and all five AC2 labels stay single-line); +1 clarifying comment (`// Pending = waiting for a human decision: can keep waiting AND human input required.` above the `Pending` assert in `human_intervention_for_is_exhaustive_over_the_closed_8`). The `summary`-line flattening is a deliberate, controller-approved minimal scope expansion beyond the literal AC2 block — same defect class, same file, zero struct/helper/JSON/enum/gate change — because the contract-soundness the slice51 e2e and the new AC2 test require is unsatisfiable without it. No residual #42 deferral for THIS specific risk (broader Workpad-vs-DB reconciliation remains #42 as before). Caught by the Task-4 code-quality review; committed `087e7e3`; no locked decision weakened (D4/D8 intact: still one `WorkpadClaim` field, no new `WorkpadState`/`ReasonCode`, no migration, gate logic byte-unchanged); cumulative re-synced to `480 passed, 1 ignored` (Task-4 +7, not +6).

### Task 5 — AC5 claim-time-row construction: shared `job_row()` helper sets runtime cols `Some`, causing the claim-time `== None` assertion to fail (plan==code synced)

The plan's Task-5 verbatim AC5 test constructed the claim-time row as `store.claim_job(&job_row("claimed", None, None))` and then asserted `claimed.worktree_path == None` ("runtime cols NULL at claim"). However, the shared Task-2 `job_row()` helper (committed in `dispatch_guard.rs`) sets `worktree_path: Some("/tmp/overmind-lanes-abc/issue-51".into())` and the other 6 runtime cols to `Some(...)` — those are the values `claim_job` persists verbatim, so the post-claim `find_job_by_issue` row has `worktree_path` non-NULL, and the `== None` assertion fails. The implementer applied the minimal zero-behavior fix: build the claim-time row INLINE with all 7 runtime cols (`worktree_path`, `container_id`, `stage_output_path`, `branch_name`, `pr_number`, `pr_url`, `last_heartbeat_at`) explicitly `None` via struct-update over `job_row("claimed", None, None)` — this models what `claim_issue` actually persists at claim time (NULL runtime cols), preserving the assertion's semantic intent exactly. Zero behavior/semantic change: the AC5 assertion (the post-pipeline durable `JobRow` IS the Phase-2c reconciliation seed, carrying every reconciliation-critical field after the full claim→runtime-persist→state-advance pipeline) is preserved byte-for-byte; only the claim-time row construction changes. No production/struct/enum/migration/#42/Phase-2c change; test-construction-only. Caught by the Task-5 implementer; committed `f31eae3`; cumulative `480 passed, 1 ignored` unchanged; no locked decision weakened (D3/D7/D8 intact — still assert+document the existing `JobRow`, no migration/new type).

### Post-CI PR-review improvement (gemini-code-assist, PR #58) — `classify_dispatch` active-PR block: redundant `(Some, Some)` branch collapsed (plan==code synced; zero behavior change)

After CI went green on PR #58, the `gemini-code-assist` review flagged (medium) that `classify_dispatch`'s active-PR classification had two sequential blocks: `if let (Some(number), Some(url)) = … { RejectActivePr{number,url} }` immediately followed by `if row.pr_number.is_some() { RejectActivePr{ number: …unwrap_or_default(), url: …unwrap_or_default() } }`. The first block is fully redundant: when both `pr_number` and `pr_url` are `Some`, the second block already produces the byte-identical `RejectActivePr { number, url }` (the `unwrap_or_default()` is a no-op when `Some`), and the actual D2 discriminant is `row.pr_number.is_some()` (exactly as the function's own doc-comment item 1 states). Per the `/goal` directive's explicit post-CI "개선" (improve-from-PR-review) step, the two blocks were collapsed into a single `if let Some(number) = row.pr_number.clone() { RejectActivePr { number, url: row.pr_url.clone().unwrap_or_default() } }` — provably behavior-identical across all three input shapes (`(Some,Some)` / `(Some,None)` / `None`), removes one redundant `clone()` pair and one redundant branch, and makes the code match its documented D2 contract directly. The committed plan's Task-2 `classify_dispatch` code block was synced to the collapsed form so plan==code holds. No locked decision weakened (D2 binary-on-`None`/`Some` rule + the robust `pr_number`-presence variant selection + totality are all preserved; D1/D6/D7/D8 untouched); all 25 `dispatch_guard` tests + the cumulative `480 passed, 1 ignored` unchanged; fmt/clippy clean; the slice51 e2e `[slice51_e2e] ALL OK` unchanged.
