# Issue 49 — Verify stage evidence validation + master transition Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the **Verify Stage** + the master's **Final Transition Check** to the single-account **Lane**. After `execute-issue` (the merged #48) leaves a tracked change set + the **PR Draft Artifacts** + a schema-valid `execute.json` in the persisted lane worktree, a new `verify-issue` CLI verb runs the `verify` stage **inside that same lane worktree**: the stage runs the workflow-required validation command(s) and writes a schema-valid `.overmind/stages/verify.json` (a `StageOutput` with `stage:"verify"`; validation-command attestation / exit-code / log references carried in the existing `evidence[]` strings and the opaque `workpad_update` — NO schema change). The master schema-validates `verify.json` by reusing #46's `parse_stage_output` (via the reused `read_artifact`), and the reused, generalized **Verify Gate** (`gate_verify = gate_stage(StageId::Verify, o)`, a thin byte-analogous wrapper exactly like `gate_execute`) decides the outcome purely from the artifact's `status` + Reason Code (never the provider or the container exit code). On a clean `gate_verify` `Proceed` the master runs a NEW **Final Transition Check** (`final_transition_check`) over the persisted lane worktree + resolved artifact dir enforcing six relaxed-but-real sub-checks (a–f) before marking the job **Reviewable**; PASS → the durable `jobs.state` is set to the free-form string `"reviewable"` and the Workpad is written `WorkpadState::Verifying` with a body that reflects the reviewable outcome; FAIL → `GateOutcome::Failed(ReasonCode::InvalidStageOutput)`, job `failed`, Workpad `Failed`+reason, NOT reviewable. The Workpad + jobs row transition to `verifying` before the runner, then to the gate/final-check outcome. A real `bollard` `ubuntu:24.04` container (#47's `LaneContainer`) is wired for agent runners (`Runner::Claude|Codex|Gemini`); the proven/CI path is a provider-agnostic **shell** `verify` stage and the slice's own opt-in functional smoke. #49 does NOT open/commit/push the PR (that is #50). No `StageOutput`/`StageId`/`ReasonCode`/`StageStatus`/`WorkpadState` change; no migration; no new workspace dependency.

**Architecture:** No new module. The gate family stays in place in `plan_gate.rs` (the established #48/#46 home — `gate_stage`/`gate_plan`/`gate_execute`/`run_plan_stage`/`run_execute_stage`/`run_execute_via_container` already live there). Add `pub fn gate_verify(o) = gate_stage(StageId::Verify, o)` — a thin behaviour-only wrapper byte-analogous to the merged `gate_execute`; `gate_stage` is NOT extended (Rules 1–5 stay verbatim/byte-identical — the #48 D1 purity principle holds). Add `run_verify_stage` mirroring `run_execute_stage`'s 6 steps verbatim for the `verify` stage (job lookup → D4 worktree precondition BEFORE any state mutation → workflow load/render → `.find(|s| s.id == "verify")` → transition Workpad/job to `verifying` BEFORE the runner → `gate_verify` → explicit `Proceed → WorkpadState::Verifying / "verifying"` map, never touching `GateOutcome::workpad_state()`; `human_action(&outcome, "verify")` as-is). On `gate_verify` `Proceed`, `run_verify_stage` invokes a NEW adjacent `final_transition_check(...)` over the persisted lane worktree + resolved artifact dir; PASS marks the durable `jobs.state` `"reviewable"` (a free-form SQLite column value — NO migration, schema_version stays 3) and writes the Workpad `Verifying` with a body that reflects "verified — reviewable; master PR creation deferred to #50"; FAIL maps to `GateOutcome::Failed(ReasonCode::InvalidStageOutput)`, job `failed`, Workpad `Failed`+reason. The agent-runner path for `verify` spawns #47's `LaneContainer::run_in_ubuntu("verify", rendered_command)` and persists `container_id` via a FULL `set_job_runtime` rebuilt from the durable `JobRow` (set_job_runtime is a full overwrite) via a new `run_verify_via_container` mirroring `run_execute_via_container`. A new `verify-issue` CLI verb mirrors the `execute-issue` gh-before-runtime handler byte-for-byte in scaffolding and requires the persisted `worktree_path` from a prior `run-lane` (loud exit 2 if absent). `run-lane`/`run_plan_stage`/`run_execute_stage`/`run_execute_via_container`/`gate_plan`/`gate_execute`/`gate_stage`/`human_action` are byte-unchanged; the merged #46/#47/#48 `gate_tests`/`runner_tests`/`orchestration_tests` re-run UNCHANGED-green.

**Tech Stack:** Rust 2021, tokio (current-thread on the master CLI; `spawn_blocking` for git/io), `serde` + `serde_json` (the reused `parse_stage_output`), `rusqlite` via the existing `StateStore` (NO migration — `schema_version` stays 3, existing columns only; `"verifying"`/`"reviewable"` are free-form `jobs.state` string values, no typed DB enum), `bollard` 0.17 (#47's `LaneContainer` `ubuntu:24.04` — already a master-crate workspace dependency), `futures-util` (bollard streaming — already present), `git` shelled via `std::process::Command` in `tokio::task::spawn_blocking` (mirrors `lane.rs`/`plan_gate.rs`; the Final Transition Check's `git status --porcelain` read), `chrono`/`uuid` (timestamps/ids), `tempfile` (test fixtures), `async-trait` (the `StageRunner` trait). The verify stage talks to the filesystem (the worktree + the `.overmind/` tree) and — only on the Docker-opt-in path — to `/var/run/docker.sock` via #47's `LaneContainer`. **No new workspace dependency** (everything listed is already in `crates/master/Cargo.toml`; dev-dep `regex` already present).

**Issue:** [#49 — Phase 2a Impl 5: Verify stage evidence validation + master transition](https://github.com/Ciscodefran/overmind/issues/49) (Parent: #40; Blocked-by #48 (merged) — itself blocked-by #46 + #47, both merged; preserves #39 umbrella invariants, `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md`, and the merged #45/#46/#47/#48 contracts). Type AFK.

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Verify Stage", "Verify Gate", "Final Transition Check", "Reviewable" (+ relationships).

---

## HITL-significant decisions (read before implementing)

These are the controller-locked architecture decisions D1–D8. They are the contract the adversarial reviewer checks against — frozen here so the schema/contract is explicit, not an emergent property of the code. Any divergence found during execution is recorded in the "Execution-discovered plan defect" section, not silently changed. (Concerns the plan author has with any locked decision are flagged for the adversarial reviewer in the `## Locked-decision notes for review (D1–D8)` section at the end — they are NOT silently re-decided here.) The executor reads THIS section, not any scratch file.

### D1 — `gate_verify` wrapper + `run_verify_stage` mirror; SEPARATE `final_transition_check`; `gate_stage` stays PURE

Add `pub fn gate_verify(o: &StageOutput) -> GateOutcome { gate_stage(StageId::Verify, o) }` — a thin wrapper EXACTLY like the merged `gate_execute` (no logic, byte-analogous). `gate_stage` is **NOT** extended (Rules 1–5 stay verbatim/byte-identical — the #48 D1 purity principle holds; `gate_stage`'s body is not touched at all). The extra AC conditions live in a NEW function `final_transition_check(...)` invoked ONLY when `gate_verify` returns `Proceed`. The gate family stays in `crates/master/src/plan_gate.rs` (no new module — the #46/#48 precedent: the gate family belongs together; do NOT split modules — keep the diff focused). `run_verify_stage` mirrors `run_execute_stage`'s 6 steps verbatim for the `verify` stage: job lookup (no row → loud `Err`, never silent proceed) → D4 worktree precondition BEFORE any state mutation → workflow load/render → `.find(|s| s.id == "verify")` (never a hard-coded stage count/index) → transition Workpad/job to `verifying` BEFORE the runner → `gate_verify` → explicit `Proceed → WorkpadState::Verifying / "verifying"` map (NEVER change `GateOutcome::workpad_state()` — its `Proceed → "planning"` is plan-specific). `human_action(&outcome, "verify")` is used as-is (the merged `human_action` is already stage-parameterized — no change to it).

### D2 — "reviewable" = free-form durable `jobs.state` string `"reviewable"`; NO new `WorkpadState`; NO migration

`WorkpadState` is a closed 8-variant enum CONTEXT.md pins exactly (`claimed`/`planning`/`executing`/`verifying`/`pr_opened`/`pending`/`blocked`/`failed`). DO NOT add `Reviewable` (it breaks the invariant + CONTEXT). The Workpad transitions to `WorkpadState::Verifying` (job.state `"verifying"`) BEFORE the runner (mirrors execute → executing). On a clean `gate_verify` `Proceed` AND `final_transition_check` PASS: the durable `jobs.state` column is set to the free-form string `"reviewable"` (a SQLite free-form column — NO migration, `schema_version` stays 3, exactly #48 D2), and the Workpad is written with `WorkpadState::Verifying` and a reason/summary line that REFLECTS the reviewable outcome (the rendered body conveys "verified — reviewable; master PR creation deferred to #50"). The 8-state Workpad enum is NOT widened; the durable `jobs.state` column is the authoritative "reviewable" marker (AC2/AC5 read literally: the Workpad shows `verifying` and *reflects* the outcome in its body text). On `gate_verify` non-Proceed OR `final_transition_check` failure: the job is NOT marked reviewable; `jobs.state` + the Workpad = the gate/failure outcome (`pending`/`blocked`/`failed`) with the reason code.

### D3 — `verify-issue` CLI verb mirroring `execute-issue` exactly

New `Commands::VerifyIssue { issue_number, repo_path }` (after `ExecuteIssue`) + a `run_verify_issue` handler mirroring `run_execute_issue` byte-for-byte in scaffolding (config-load failure → exit 2; gh-before-runtime `GhWorkpadStore::from_repo_path` + `store.slug()` + `repo_default_branch` resolved synchronously BEFORE the tokio current-thread runtime; `StateStore::open`; presence-check the claimed job → exit 2 with a `claim-issue` message; worktree precondition → exit 2 with a `run-lane` message; call the verify entry point; `Ok` → exit 0 with a loud stdout line; `Err` → exit 1). Stdout label: `Proceed` prints `"verifying"` (mirror execute-issue's `Proceed → "executing"` cosmetic) PLUS a `(reviewable)` suffix when the job was marked reviewable; non-proceed prints `outcome.workpad_state()`. Exit codes identical to `execute-issue` (0 for all gate outcomes / 1 infra / 2 operator + config). `GateOutcome::workpad_state()` is UNCHANGED.

### D4 — `run_verify_via_container` mirrors `run_execute_via_container` (runner-dispatch symmetry)

The `verify-issue` entry point is `run_verify_via_container`, a mechanical mirror of `run_execute_via_container`: a shell `verify` stage → `LocalStageRunner::with_artifact_dir` then `run_verify_stage`; an agent `verify` stage (`Runner::Claude|Codex|Gemini`) → spawn #47's `LaneContainer::run_in_ubuntu("verify", rendered_command)`, persist the resulting `container_id` via a FULL `set_job_runtime` REBUILT from the durable `JobRow` (the full-overwrite footgun — carry ALL 7 runtime fields from `job`, set `container_id`, refresh `last_heartbeat_at: Some(now())`), THEN run `run_verify_stage`. Phase-2a reality is identical to #48 F1: the agent path has NO host bind mount, always fails closed; the Docker test is `OVERMIND_DOCKER_TESTS=1`-gated self-skip asserting the fail-closed `Failed(InvalidStageOutput)` + the `container_id` wiring; the proven/smoke path is `runner: shell`. `branch_name` render uses `job.branch_name.clone().unwrap_or_else(|| format!("overmind/issue-{n}"))` (the durable source of truth).

### D5 — `final_transition_check` predicate (Phase-2a relaxed-but-real)

`fn final_transition_check(worktree: &Path, artifact_dir: &str, verify_out: &StageOutput, verify_cmd: Option<&str>) -> Result<(), (ReasonCode, String)>`. On failure it yields `(ReasonCode::InvalidStageOutput, <human-readable detail>)`. Invoked ONLY on `gate_verify == Proceed`, over the persisted lane worktree + the resolved artifact dir. It enforces ALL of:

- **(a)** `verify_out.status == StageStatus::Success` and `verify_out.error.is_none()` (defensive re-assert; gate `Proceed` already implies it — include a defensive test).
- **(b)** workflow-required validation command present: if `verify_cmd` is `Some(cmd)`, at least one `verify_out.evidence[]` string must contain `cmd` as a substring (the Phase-2a convention: the verify stage emits `evidence: ["verify-command: <cmd>", ...]`). If `verify_cmd` is `None` (a skill-chain verify stage with no rendered command) this sub-check is SKIPPED (documented).
- **(c)** no self-reported non-zero exit: no `verify_out.evidence[]` string matches a non-zero exit token (case-insensitive `exit-code: N` / `exit: N` / `exit code N` / `exit code: N` with N != 0). (The shell runner already fails closed on a real non-zero exit before the gate; this catches an agent that self-reports failure while claiming success.)
- **(d)** referenced logs/evidence paths exist: for every `verify_out.evidence[]` string that contains a path token (contains `.overmind/`, OR ends with `.log`/`.json`, OR starts with the resolved `artifact_dir`), the referenced file MUST exist under `worktree` (resolve relative to `worktree`; an absolute path outside `worktree` is itself a failure). Prose strings with no path token are NOT path-checked.
- **(e)** evidence consistent with changed files + PR draft: ALL THREE of `<artifact_dir>/pr/{title,body,commit_message}.md` exist and are non-empty under `worktree`; AND `<artifact_dir>/stages/execute.json` exists and `parse_stage_output` succeeds with `stage == StageId::Execute` (verify builds on a real execute); AND `git status --porcelain` in `worktree` is NON-empty (at least one tracked change — a "success" verify with a zero change set has nothing to review → inconsistent). Phase-2a relaxed: do NOT diff exact filenames between execute evidence and git status (issue: "need not rerun every test"); assert presence + coherence of the change set + drafts, not byte-equality.
- **(f)** no blocking/pending/blocked conflict: `verify_out.follow_up_requests` contains no entry with `kind == FollowUpKind::Blocking` or `blocks_current_job == true` (defensive — a success + blocking-followup is already gate-Blocked, never reaching here; belt-and-suspenders, documented).

Sub-check (e)'s `git status --porcelain` is a brief synchronous `std::process::Command` call on the runtime (acceptable for Phase 2a — a fast read; not wrapped in `spawn_blocking`, consistent with keeping `final_transition_check` synchronous).

Any failure → return `Err((ReasonCode::InvalidStageOutput, detail))` (→ the caller maps it to `GateOutcome::Failed(ReasonCode::InvalidStageOutput)`, job `failed`, Workpad `Failed`+reason, NOT reviewable). (b)+(d) make AC4 ("missing/inconsistent evidence … block with a reason code") concrete.

### D6 — No new `ReasonCode`

All `final_transition_check` failures use the EXISTING `ReasonCode::InvalidStageOutput` (mirrors #46 absent/invalid; keeps the closed `ReasonCode` set + `kind()`/`as_str()` + the `StageOutput` schema FROZEN — #48 D1). The specific failing sub-check is conveyed in the Workpad reason `offending`/summary text + `verify.log`, not a typed code. A dedicated `InsufficientVerificationEvidence` code is explicitly OUT OF #49 SCOPE (a possible future refinement).

### D7 — No migration; `schema_version` stays 3; artifact-only + free-form `jobs.state`

Exactly #48 D2. `verify.json`/`verify.log` are file artifacts; `"verifying"`/`"reviewable"` are free-form `jobs.state` strings (no typed enum at the DB layer). `crates/master/src/state.rs` `MIGRATIONS` is untouched; `crates/master/tests/heartbeat_db.rs` still asserts `version == 3`. NO new DB column.

### D8 — `run_verify_stage` / `run_verify_via_container` return `Result<GateOutcome>` (uniform contract)

Same public contract as `run_execute_stage`/`run_execute_via_container`. On `gate_verify` `Proceed`: run `final_transition_check`; PASS → set durable `jobs.state` `"reviewable"` (+ Workpad `Verifying` reflecting reviewable) and RETURN `GateOutcome::Proceed`; FAIL → set job `failed` (+ Workpad `Failed` + reason) and RETURN `GateOutcome::Failed(ReasonCode::InvalidStageOutput)`. Non-`Proceed` gate outcomes pass through unchanged (job/Workpad = `pending`/`blocked`/`failed`; never reviewable). The "reviewable" effect is the durable `jobs.state` side-effect; the returned `GateOutcome` stays uniform/testable.

### Non-goals / scope boundary (freeze)

- #49 does NOT open/commit/push the PR (that is #50: reads `pr/{title,body,commit_message}.md` + the durable `branch_name`, does `git add`/`commit`/`push` + `gh pr create`, then builds a COMPLETE `RuntimeFields` setting `pr_number`/`pr_url`).
- #49 does NOT add the duplicate-dispatch guard (#51).
- #49 does NOT add the workflow-hash drift check (the gemini #46 deferral; it belongs to #42 reconciliation) — an explicit non-goal; the same re-load-without-hash-verify pattern as `run_plan_stage`/`run_execute_stage` is inherited deliberately.
- The `verify` stage is found by `.find(|s| s.id == "verify")` — never a hard-coded stage count/index.
- No `StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState` schema or enum change.

This contract is frozen for the slice.

---

## File map

**Create:**
- `scripts/test/slice49_e2e.sh` — opt-in (`OVERMIND_E2E=1`) end-to-end smoke (mirror `slice48_e2e.sh`): a claimed issue → `run-lane` → `execute-issue` → `verify-issue`; a passing-change run reaches `reviewable` with `verify.json` schema-valid + the final-check evidence; a negative run (verification evidence missing/inconsistent) is held `failed` with the reason and NOT reviewable; #49 opens NO PR / makes NO commit (that is #50). Asserts the no-worktree precondition (exit 2) and no-claimed-job (exit 2).

**Modify:**
- `crates/master/src/plan_gate.rs` — `gate_verify` wrapper; `run_verify_stage` (mirror `run_execute_stage`; `verifying` transitions; `Proceed → Verifying` explicit; worktree-exists precondition; the Proceed-arm `final_transition_check` seam); `final_transition_check` (sub-checks a–f) + its wiring into `run_verify_stage`'s Proceed arm; `run_verify_via_container` (agent-runner `LaneContainer` wiring + full `set_job_runtime` of `container_id`); new `gate_verify` tests in `mod gate_tests` + `run_verify_stage`/`final_transition_check`/`run_verify_via_container` tests in `mod orchestration_tests` (incl. the Docker-opt-in verify integration test). `gate_stage`/`gate_plan`/`gate_execute`/`run_plan_stage`/`run_execute_stage`/`run_execute_via_container`/`human_action` are byte-unchanged; the merged #46/#47/#48 `gate_tests`/`runner_tests`/`orchestration_tests` re-run UNCHANGED-green.
- `crates/master/src/main.rs` — `VerifyIssue` subcommand + the match arm + `run_verify_issue` handler (gh-before-runtime; mirror `run_execute_issue`; worktree-exists precondition → exit 2; Proceed prints `verifying` + `(reviewable)` suffix when marked reviewable).
- `CONTEXT.md` — Phase 2a domain terms (Verify Stage, Verify Gate, Final Transition Check, Reviewable) + relationships.

**Regression net (must stay green):** `cargo test --workspace` (baseline at this worktree's branch point: **402 passed, 1 ignored, 0 failed** — confirmed by running it in this worktree; this includes the merged #45 + #46 + #47 + #48). #49 adds NO migration and NO `JobRow`/`StageOutput`/`StageId`/`ReasonCode`/`WorkpadState` shape change, so no existing constructor/fixture needs updating to compile. `gate_stage`/`gate_plan`/`gate_execute` are byte-unchanged (the new `gate_verify` is a pure addition); `run_plan_stage`/`run_execute_stage`/`run_execute_via_container`/`human_action` are byte-unchanged. The 18 existing `gate_tests`, 11 `runner_tests`, and 16 `orchestration_tests` re-run UNCHANGED-green.

**Note: depending on the rtk hook the workspace test output is EITHER collapsed to one `cargo test: N passed, M ignored` line OR left as raw per-suite `test result:` lines; the dual recipe below reads whichever is present. The authoritative baseline is 402 passed / 1 ignored.**

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are already in an isolated worktree (`.claude/worktrees/issue-49-verify-stage-evidence`, branched fresh from `origin/main` — which **includes** the merged #45 + #46 + #47 + #48). Do **not** create a new branch.

Run: `cargo test --workspace > /tmp/t49.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t49.txt | tail -1; grep '^test result:' /tmp/t49.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `402 passed, 1 ignored` (the regression baseline this slice must preserve; whichever form the proxy emits — the rtk-collapsed `cargo test: 402 passed, 1 ignored` line, or the summed `402 passed, 1 ignored`). This is the authoritative count for every cumulative number in this plan.

Baseline = 402 passed / 1 ignored is the *code* test count; it is unaffected by the plan-doc commit (docs only). All per-task cumulative counts below are relative to this 402. The "1 ignored" is the pre-existing #48 Docker-opt-in `execute_via_lane_container_persists_container_id_when_docker_optin` test (the only `#[ignore]`-equivalent self-skip baked into the baseline as a passing skip), unchanged by this slice.

Note on the worktree-local exclude (inherited from #47, unchanged here): #47's `write_worktree_exclude` already set a genuinely per-worktree `core.excludesFile` (via `extensions.worktreeConfig=true` + `git config --worktree`, pointing at `<gitdir>/overmind-exclude`) for the resolved artifact dir. #49 only READS the already-excluded `.overmind/` tree (`execute.json`, `verify.json`, `pr/` drafts, `logs/`) and reads `git status --porcelain` in the worktree (the Final Transition Check sub-check (e)); the verify stage's command writes only INTO that already-excluded `.overmind/` tree. Exclusion / change-set presence is asserted via `git status --porcelain` (never `git check-ignore` — git 2.43 does not honor per-worktree `core.excludesFile` for `check-ignore`).

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Land the `CONTEXT.md` vocabulary so reviewers have the contract terms. No logic.

**Files:**
- Modify: `CONTEXT.md`

- [ ] **Step 1: Add the #49 domain terms**

In `CONTEXT.md`, locate the **Execute Gate** term block by content — it ends with the `_Avoid_:` line `_Avoid_: execute checker, second gate, verdict parser v2` (at plan-authoring time line 117; line numbers may have drifted — anchor by that exact `_Avoid_` string). The next non-blank line is `## Relationships`. Insert the following four term blocks immediately **after** the Execute Gate `_Avoid_` line and immediately **before** the blank line preceding `## Relationships` (as new term blocks in the domain-language section, after Execute Gate):

```markdown

**Verify Stage**:
The Phase 2a **Stage** that runs *after* the **Execute Gate** proceeds, inside the SAME single-account **Lane** worktree the **Execute Stage** ran in. It runs the workflow-required validation command(s) and writes a schema-valid `verify.json` **Stage Output** (`stage: "verify"`); the validation-command attestation, exit-code, and referenced-log strings ride in the EXISTING `evidence: Vec<String>` strings + the opaque `workpad_update` — NO schema change. The reused, generalized **Verify Gate** decides its outcome from `status` + the **Reason Code** only, never the runner provider or the container exit code. It NEVER creates the PR or runs `git commit`/`git push` — that is the master-owned PR lifecycle (#50).
_Avoid_: verify step, test phase, qa stage, review stage

**Verify Gate**:
The generalized **Plan Gate** specialized to `verify`: `gate_verify(output)` is the thin `gate_stage(StageId::Verify, output)` wrapper (behaviour-identical to `gate_plan`/`gate_execute`; Rule 1 requires `stage: "verify"`, Rules 2–5 unchanged). It is the only outcome authority for the **Verify Stage**; it derives the transition only from `status` + the **Reason Code**, never the provider, the prose, or the container exit code. `gate_stage` itself is NOT extended for #49.
_Avoid_: verify checker, third gate, evidence gate

**Final Transition Check**:
The master's post-gate evidence validation, run ONLY when the **Verify Gate** proceeds, over the persisted **Lane** worktree + resolved **Artifact Dir**. It enforces (relaxed-but-real for Phase 2a): success+no-error (defensive), the workflow-required validation command is attested in `evidence[]`, no self-reported non-zero exit token, every referenced log/evidence path exists under the worktree, the **PR Draft Artifacts** + `execute.json` are present/coherent and the worktree has a non-empty change set, and no blocking/pending/blocked follow-up conflict. A PASS gates the **Reviewable** job state; any failure is `failed`/`invalid_stage_output` (no new **Reason Code** — the failing sub-check is conveyed in the Workpad reason text + `verify.log`). It is NOT part of the pure gate (`gate_stage` stays pure).
_Avoid_: verify gate v2, evidence linter, transition guard

**Reviewable**:
The durable `jobs.state` string the master sets when the **Verify Gate** proceeds AND the **Final Transition Check** passes. It is explicitly NOT a ninth **Workpad State** — `WorkpadState` stays the closed 8-variant set; the **Overmind Workpad** stays `verifying` and *reflects* the reviewable outcome in its body text ("verified — reviewable; master PR creation deferred to #50"). It is a free-form SQLite column value (NO migration; `schema_version` stays 3). #49 marks reviewable only; creating the PR is the master-owned later slice (#50).
_Avoid_: reviewable state, ready-for-review workpad, ninth state
```

- [ ] **Step 2: Extend the `## Relationships` section**

In `CONTEXT.md`, locate the LAST relationship bullet by content — it is the line beginning `- For agent runners (\`claude\`/\`codex\`/\`gemini\`) the **Execute Stage** spawns #47's real \`ubuntu:24.04\` **Lane** container` and ending `… opt-in-tested behind \`OVERMIND_DOCKER_TESTS=1\`, mirroring #47).` (at plan-authoring time line 144; anchor by that content — the bullet immediately before the blank line preceding `## Example Dialogue`). Immediately **after** that bullet (before the blank line preceding `## Example Dialogue`), append:

```markdown
- After the **Execute Gate** proceeds, the master runs the **Verify Stage** inside the SAME single-account **Lane** worktree (the persisted `worktree_path` from a prior `run-lane`; absence is a loud operator error, never a silent proceed). The Verify Stage runs the workflow-required validation command(s) and writes a schema-valid `verify.json`; the reused generalized **Verify Gate** (`gate_stage`/`gate_verify`) transitions the **Overmind Workpad** to `verifying` and then to the gate outcome, deriving the transition only from `status` + the **Reason Code** — never the runner provider, the prose, or the container exit code.
- When the **Verify Gate** proceeds, the master runs the **Final Transition Check** over the lane worktree + **Artifact Dir** and only then sets the durable **Reviewable** `jobs.state`; any check failure holds the job `failed`/`invalid_stage_output` (no new **Reason Code**). The **Overmind Workpad** stays `verifying` and reflects the reviewable outcome in its body text — **Reviewable** is NOT a ninth **Workpad State**. #49 marks reviewable only; the master-owned PR creation (reading the **PR Draft Artifacts** + `branch_name`, doing `git add`/`commit`/`push` + `gh pr create`) stays #50. The duplicate-dispatch guard is #51.
- For agent runners (`claude`/`codex`/`gemini`) the **Verify Stage** spawns #47's real `ubuntu:24.04` **Lane** container (`LaneContainer::run_in_ubuntu("verify", …)`), persisting the resulting container id in the **Runtime Durable Record** (a full `set_job_runtime` rebuilt from the durable row); the gate still decides the outcome from `verify.json`, never from the provider or the container exit code, and always fails closed in Phase 2a (no host bind mount — that is Phase 2c). The default tests + the slice49 smoke prove the pipeline with a provider-agnostic shell `verify` stage (the container path is opt-in-tested behind `OVERMIND_DOCKER_TESTS=1`, mirroring #47/#48).
```

- [ ] **Step 3: Confirm no code compilation broke (docs-only change)**

Run: `cargo test -p overmind --test docs 2>&1 | tail -3`
Expected: PASS — the `docs` integration test stays green (it reads `Brainstorming.md`, not `CONTEXT.md`; it confirms no code or compile broke, NOT that the CONTEXT.md prose is validated — CONTEXT.md is untested by design, consistent with #46/#47/#48). No code changed, so the full suite is unaffected; the cumulative count stays **402**.

- [ ] **Step 4: Commit**

```bash
git add CONTEXT.md
git commit -m "$(cat <<'EOF'
Issue 49: scaffolding — domain language (Verify Stage, Verify Gate, Final Transition Check, Reviewable)

Add the Phase 2a #49 domain terms (Verify Stage, Verify Gate, Final
Transition Check, Reviewable) and the three relationships freezing the
D1/D2/D5 contract (gate_verify wrapper + pure gate_stage, separate
final_transition_check gating the free-form `reviewable` jobs.state,
Reviewable is NOT a 9th Workpad State, agent-runner LaneContainer wiring
fails closed in Phase 2a). No behaviour change.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: `plan_gate` — add `gate_verify` wrapper + `gate_verify` tests

Add `gate_verify` as a thin behaviour-only wrapper byte-analogous to the merged `gate_execute` (D1). `gate_stage`/`gate_plan`/`gate_execute` are byte-UNCHANGED — this is a pure addition. Pure function, no I/O.

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

> **Locating structures by content (line numbers WILL have drifted — #48 added hundreds of lines to `plan_gate.rs`):** Anchor every edit by content, NOT by the research doc's line hints. `mod gate_tests` is `#[cfg(test)]\nmod gate_tests {` (its first statement is `use super::*;` then `use crate::stage::{ FollowUpKind, FollowUpRequest, ReasonCode, StageError, StageId, StageOutput, StageStatus, };`); it already contains the `fn out(status, code) -> StageOutput` helper (builds a `StageId::Plan` output), the `fn out_exec(status, code) -> StageOutput` helper (builds a `StageId::Execute` output, added by #48), the 18 existing tests, and the #48 `gate_stage_is_id_parameterized_for_both_stages` test. Find the module's CLOSING `}` by locating the `gate_stage_is_id_parameterized_for_both_stages` test (the last `#[test]` fn in the module) and the module's own closing `}` immediately after it (the next item is `#[cfg(test)]\nmod runner_tests {`). Insert the new helper + tests right before that module-closing `}`, after the last existing `#[test]` fn — NOT at end of file, NOT inside `runner_tests`.

- [ ] **Step 1: Write the failing `gate_verify` tests**

Insert the following INSIDE `mod gate_tests`, immediately before that module's closing `}` (after the existing `gate_stage_is_id_parameterized_for_both_stages` test). Add a sibling `out_verify` helper for verify-stage outputs (mirrors the #48 `out_exec` helper byte-for-byte, only `StageId::Execute` → `StageId::Verify`):

```rust
    fn out_verify(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Verify,
            status,
            summary: "s".into(),
            evidence: vec![],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: code.map(|c| StageError {
                code: c,
                message: "m".into(),
            }),
        }
    }

    #[test]
    fn gate_verify_proceeds_on_success_with_verify_stage() {
        let g = gate_verify(&out_verify(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Proceed);
    }

    #[test]
    fn gate_verify_rejects_a_plan_artifact_as_invalid_stage_output() {
        // A misrouted plan artifact fed to the verify gate is a hard
        // failure (Rule 1 with expected = Verify), never silently
        // accepted — the mirror of gate_plan/gate_execute rejecting a
        // foreign artifact.
        let g = gate_verify(&out(StageStatus::Success, None)); // out() is StageId::Plan
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn gate_verify_rejects_an_execute_artifact_as_invalid_stage_output() {
        // Symmetric: a misrouted execute artifact fed to the verify gate
        // is also Failed(invalid_stage_output).
        let g = gate_verify(&out_exec(StageStatus::Success, None)); // out_exec() is StageId::Execute
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn gate_verify_pending_blocked_failed_carry_their_codes() {
        assert_eq!(
            gate_verify(&out_verify(
                StageStatus::Pending,
                Some(ReasonCode::AmbiguousRequirements)
            )),
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements)
        );
        assert_eq!(
            gate_verify(&out_verify(
                StageStatus::Blocked,
                Some(ReasonCode::RepoPolicyDenied)
            )),
            GateOutcome::Blocked(ReasonCode::RepoPolicyDenied)
        );
        assert_eq!(
            gate_verify(&out_verify(
                StageStatus::Failed,
                Some(ReasonCode::InvalidStageOutput)
            )),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }

    #[test]
    fn gate_verify_blocking_follow_up_forces_blocked_even_on_success() {
        let mut o = out_verify(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_verify(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn gate_stage_is_id_parameterized_for_verify_too() {
        // The generalized core extended to the third stage: a verify
        // artifact gates clean for expected=Verify and fails for
        // expected=Plan/Execute; symmetric for plan/execute artifacts
        // against expected=Verify. gate_stage itself is UNCHANGED — this
        // pins that the existing parameterization already covers Verify.
        let plan_art = out(StageStatus::Success, None);
        let exec_art = out_exec(StageStatus::Success, None);
        let verify_art = out_verify(StageStatus::Success, None);
        assert_eq!(
            gate_stage(StageId::Verify, &verify_art),
            GateOutcome::Proceed
        );
        assert_eq!(
            gate_stage(StageId::Verify, &plan_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
        assert_eq!(
            gate_stage(StageId::Verify, &exec_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
        assert_eq!(
            gate_stage(StageId::Plan, &verify_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
        assert_eq!(
            gate_stage(StageId::Execute, &verify_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib plan_gate::gate_tests::gate_verify_proceeds_on_success_with_verify_stage 2>&1 | tail -20`
Expected: FAIL — compile error: cannot find function `gate_verify` in this scope.

- [ ] **Step 3: Add `gate_verify`**

In `crates/master/src/plan_gate.rs`, locate the merged `gate_execute` function by content — it is:

```rust
/// The Execute Gate: `gate_stage` specialized to the `execute` stage
/// (D1, Issue #48). Same Rules 2–5 as the Plan Gate; Rule 1 requires
/// the artifact to be `stage: "execute"`. The Execute stage's only
/// decision authority — never the runner provider, never the container
/// exit code.
pub fn gate_execute(o: &StageOutput) -> GateOutcome {
    gate_stage(StageId::Execute, o)
}
```

Immediately AFTER `gate_execute`'s closing `}` (and before the next item — the next item in-tree is `use crate::workflow::{RenderedStage, Runner};`; inserting a `pub fn` before a module-level `use` is valid Rust — anchor by `gate_execute`'s closing `}`), insert:

```rust

/// The Verify Gate: `gate_stage` specialized to the `verify` stage (D1,
/// Issue #49). Same Rules 2–5 as the Plan/Execute Gate; Rule 1 requires
/// the artifact to be `stage: "verify"`. The Verify stage's only gate
/// decision authority — never the runner provider, never the container
/// exit code. The master's additional evidence validation lives in the
/// separate `final_transition_check` (invoked only when this returns
/// `Proceed`); `gate_stage` itself is NOT extended for #49 (it stays a
/// pure 5-rule function shared by all three stages).
pub fn gate_verify(o: &StageOutput) -> GateOutcome {
    gate_stage(StageId::Verify, o)
}
```

(`gate_stage`/`StageId`/`StageOutput`/`GateOutcome` are already in scope at the top of the module — the merged `gate_execute` uses the exact same symbols with no extra `use`. `gate_stage`/`gate_plan`/`gate_execute` are NOT touched: this is a pure additive wrapper, byte-analogous to `gate_execute`.)

- [ ] **Step 4: Run the new tests to verify they pass**

Run: `cargo test -p overmind --lib plan_gate::gate_tests 2>&1 | tail -10`
Expected: PASS — all `gate_tests` green: the **18 pre-existing #46/#48 gate_tests UNCHANGED** (they call `gate_plan`/`gate_execute`/`gate_stage` which are byte-unchanged) **+ the 6 new** (`gate_verify_proceeds_on_success_with_verify_stage`, `gate_verify_rejects_a_plan_artifact_as_invalid_stage_output`, `gate_verify_rejects_an_execute_artifact_as_invalid_stage_output`, `gate_verify_pending_blocked_failed_carry_their_codes`, `gate_verify_blocking_follow_up_forces_blocked_even_on_success`, `gate_stage_is_id_parameterized_for_verify_too`) = **24 gate_tests**.

- [ ] **Step 5: Prove the #46/#47/#48 runner_tests + orchestration_tests are UNCHANGED-green**

Run: `cargo test -p overmind --lib plan_gate::runner_tests plan_gate::orchestration_tests 2>&1 | tail -8`
Expected: PASS — the **11 `runner_tests`** + **16 `orchestration_tests`** all green, UNCHANGED (no test body edited; `gate_stage`/`gate_plan`/`gate_execute`/`run_plan_stage`/`run_execute_stage`/`run_execute_via_container` are byte-unchanged — `gate_verify` is a pure addition not yet referenced by any orchestration path). This is the D1 "every #46/#47/#48 test green UNCHANGED" gate.

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace > /tmp/t49.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t49.txt | tail -1; grep '^test result:' /tmp/t49.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `408 passed, 1 ignored` — **402 + 6 = 408** (the 6 new `gate_tests`; every existing test still passes — `gate_verify` is a pure addition and no fixture/shape changed).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 49: plan_gate — add gate_verify wrapper (byte-analogous to gate_execute)

gate_verify(o) = gate_stage(StageId::Verify, o) — a thin behaviour-only
wrapper exactly like the merged gate_execute. gate_stage is NOT extended
(Rules 1-5 byte-identical, the #48 D1 purity principle); gate_plan/
gate_execute byte-unchanged. The master's extra evidence validation
lives in a separate final_transition_check (later task), invoked only on
gate_verify Proceed. No StageOutput/StageId/ReasonCode/StageStatus
change. +6 gate_tests (verify proceeds; misrouted plan/execute artifacts
-> Failed(invalid_stage_output); pending/blocked/failed carry codes;
blocking follow-up forces Blocked; the symmetric gate_stage id test
extended to Verify). Every #46/#47/#48 gate_tests/runner_tests/
orchestration_tests green UNCHANGED.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `plan_gate` — `run_verify_stage` (mirror `run_execute_stage`; `verifying` transitions; T4 seam in the Proceed arm)

Add `run_verify_stage`, mirroring `run_execute_stage`'s 6 steps verbatim for the `verify` stage: it requires the lane worktree to already exist (the durable `worktree_path` set by a prior `run-lane`), transitions Workpad/job to `verifying` BEFORE the runner, applies `gate_verify`, and maps `Proceed → WorkpadState::Verifying` EXPLICITLY in the caller (the gate's `workpad_state()` is plan-specific and unchanged). In THIS task the `Proceed` arm sets job `"verifying"` and the test asserts `verifying`; the Proceed arm has a clearly-marked seam (a `// >>> T4 SEAM` comment) where Task 4 inserts `final_transition_check` + the `"reviewable"` outcome. The agent-runner `LaneContainer` wiring (D4) is added in Task 5; this task uses the shell path and `LocalStageRunner` in tests.

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

> **Test-ownership note (read before implementing — keeps the cumulative count exact, no double-count):** Task 3 adds 4 `orchestration_tests` and asserts `verifying` on the Proceed path (the pre-T4 behaviour). Task 4 introduces `final_transition_check` + the `"reviewable"` outcome and **mutates two Task-3 tests in place** (`verify_stage_proceeds_and_workpad_is_verifying` and `verify_stage_missing_verify_json_is_failed`) to assert the post-T4 reality, AND adds its own NEW positive/negative `final_transition_check` tests. The mutated Task-3 tests are NOT re-counted in Task 4 (they are edited, not added). Task 4's count is ONLY its net-new tests. This is called out again in Task 4 and in Self-Review §5.

> **Locating structures by content (line numbers WILL have drifted):** Anchor by content. `run_execute_stage` is `#[allow(clippy::too_many_arguments)]\npub async fn run_execute_stage(` … its body ends with `    Ok(outcome)\n}` immediately followed by the merged `run_execute_via_container` doc-comment (`/// Run the Execute stage choosing the runner from the stage's declared`). Insert `run_verify_stage` immediately AFTER `run_execute_stage`'s closing `}` and BEFORE the `run_execute_via_container` doc-comment. For the tests: `mod orchestration_tests` is `#[cfg(test)]\nmod orchestration_tests {` with `use super::*;`, `use crate::stage::{ReasonCode, StageError, StageId, StageOutput, StageStatus};`, `use crate::state::{JobRow, StateStore};`, `use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};`, `use std::io::Write;`, the `VALID_WF` const, `struct Fx`/`async fn fixture()`, `fn injected(...)`, `async fn run(...)`, `async fn workpad_json(...)`, the `EXEC_WF` const, `async fn exec_fixture()`, and the #48 execute/Docker tests. Find the module's CLOSING `}` (the file's final `}`; the last test in it is the #48 `shell_execute_path_persists_no_container_id`). Insert the new fixture + tests right before that final `}`.

- [ ] **Step 1: Write the failing orchestration tests**

Insert the following INSIDE `mod orchestration_tests`, immediately before that module's closing `}` (after the #48 `shell_execute_path_persists_no_container_id` test). Add a verify-specific fixture mirroring the #48 `exec_fixture` byte-for-byte (only the workflow constant + issue number differ — `VERIFY_WF` stages a real execute artifact + pr drafts + a tracked change, then a shell `verify` stage that writes a schema-valid `verify.json` whose evidence attests the rendered command + the verify.log path):

```rust
    /// A workflow whose `execute` stage stages a real change set + the
    /// PR drafts + execute.json, and whose `verify` shell stage runs the
    /// workflow-required validation command and writes a schema-valid
    /// verify.json whose evidence attests the command + the verify.log
    /// path (the Phase-2a evidence convention final_transition_check
    /// validates). The COMMAND owns writing the artifacts (D3 precedent);
    /// run_verify_stage / the runner never write them.
    const VERIFY_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"mkdir -p .overmind/stages .overmind/pr && echo changed > tracked.txt && printf 'T' > .overmind/pr/title.md && printf 'B' > .overmind/pr/body.md && printf 'C' > .overmind/pr/commit_message.md && printf '%s' '{\\\"stage\\\":\\\"execute\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"impl done\\\",\\\"evidence\\\":[\\\"changed-files: tracked.txt\\\"],\\\"next_action\\\":\\\"verify\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}' > .overmind/stages/execute.json\"\n  - id: verify\n    runner: shell\n    command: \"echo verifying-now\"\n---\n# docs\n";

    /// Stage the execute artifacts (change set + pr drafts +
    /// execute.json) into `wt` exactly as a prior #48 execute-issue
    /// would, so the Final Transition Check (Task 4) has real inputs.
    /// Idempotent; called by the verify fixtures + the Task-4 negatives.
    fn stage_execute_artifacts(wt: &std::path::Path) {
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/pr")).unwrap();
        std::fs::write(wt.join("tracked.txt"), "changed\n").unwrap();
        std::fs::write(wt.join(".overmind/pr/title.md"), "T").unwrap();
        std::fs::write(wt.join(".overmind/pr/body.md"), "B").unwrap();
        std::fs::write(wt.join(".overmind/pr/commit_message.md"), "C").unwrap();
        std::fs::write(
            wt.join(".overmind/stages/execute.json"),
            "{\"stage\":\"execute\",\"status\":\"success\",\"summary\":\"impl done\",\
             \"evidence\":[\"changed-files: tracked.txt\"],\"next_action\":\"verify\",\
             \"follow_up_requests\":[],\"workpad_update\":{},\"error\":null}",
        )
        .unwrap();
    }

    /// Write a schema-valid verify.json under `wt/.overmind/stages/`
    /// whose evidence attests `cmd` + the verify.log path. `status`
    /// drives the gate; `cmd`/`extra_evidence` let the Task-4 negatives
    /// perturb a single sub-check. Also touches the referenced
    /// verify.log so sub-check (d) passes on the positive path.
    fn write_verify_json(
        wt: &std::path::Path,
        status: &str,
        cmd: &str,
        extra_evidence: &[&str],
    ) {
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/logs")).unwrap();
        std::fs::write(wt.join(".overmind/logs/verify.log"), "ok\n").unwrap();
        let mut ev: Vec<String> = vec![
            format!("verify-command: {cmd}"),
            "log: .overmind/logs/verify.log".to_string(),
        ];
        for e in extra_evidence {
            ev.push((*e).to_string());
        }
        let ev_json = serde_json::to_string(&ev).unwrap();
        let err = if status == "failed" {
            "{\"code\":\"invalid_stage_output\",\"message\":\"m\"}"
        } else {
            "null"
        };
        std::fs::write(
            wt.join(".overmind/stages/verify.json"),
            format!(
                "{{\"stage\":\"verify\",\"status\":\"{status}\",\"summary\":\"verified\",\
                 \"evidence\":{ev_json},\"next_action\":\"open PR (deferred to #50)\",\
                 \"follow_up_requests\":[],\"workpad_update\":{{}},\"error\":{err}}}"
            ),
        )
        .unwrap();
    }

    /// Seed a claimed job with a REAL git worktree (so sub-check (e)'s
    /// `git status --porcelain` succeeds). Mirrors `verify_real_worktree_fixture`
    /// exactly: `git init -q -b main`, user config, OVERMIND_WORKFLOW.md +
    /// tracked.txt committed, then a lane worktree via `ensure_worktree`,
    /// `write_worktree_exclude`, and `stage_execute_artifacts` (which
    /// overwrites tracked.txt so git status is NON-empty). The JobRow is
    /// seeded with `worktree_path` pointing at the lane worktree and
    /// `branch_name: Some("overmind/issue-49")` so every positive-path
    /// test that drives a clean Proceed through `final_transition_check`
    /// (including sub-check (e)'s `git status --porcelain`) works. Returns
    /// `(state, store, lane_worktree_path, repo_dir, lane_base_dir)` —
    /// BOTH TempDirs are returned so they are not dropped early.
    async fn verify_fixture() -> (
        StateStore,
        FakeWorkpadStore,
        std::path::PathBuf,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        use std::process::Command;
        fn git(p: &std::path::Path, a: &[&str]) {
            let st = Command::new("git").args(a).current_dir(p).status().unwrap();
            assert!(st.success(), "git {a:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        std::fs::write(repo.join("tracked.txt"), "orig\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 49, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        // stage_execute_artifacts overwrites tracked.txt ("changed\n") so
        // `git status --porcelain` is NON-empty (sub-check (e) passes).
        stage_execute_artifacts(&lane.worktree_path);
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-49".into(),
            attempt_id: "job-49-1".into(),
            issue_number: 49,
            state: "executing".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "execute".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            // A prior run-lane + execute-issue persisted these.
            worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-49".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(49, "## Overmind Workpad\nexecuting")
            .await
            .unwrap();
        let wt = lane.worktree_path.clone();
        (state, store, wt, dir, base)
    }

    #[tokio::test]
    async fn verify_stage_proceeds_and_workpad_is_verifying() {
        // TASK-3 BEHAVIOUR (pre-T4): a clean gate_verify Proceed leaves
        // the Workpad/job `verifying`. Task 4 MUTATES this test in place
        // to assert the post-final-check `reviewable` reality (see the
        // Task-3 test-ownership note). The shell verify stage echoes the
        // command; this test writes a matching schema-valid verify.json
        // so the gate proceeds.
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_verify_stage(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        // Workpad is `verifying` (NOT `planning` — Proceed maps to
        // Verifying explicitly in run_verify_stage's caller-side map).
        let wp = store.find(49).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "verifying");
        assert_eq!(v["stage"], "verify");
        // Durable jobs row advanced to verifying on the verify stage
        // (Task 3 pre-T4: `verifying`; Task 4 flips this to `reviewable`).
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "verifying");
        assert_eq!(row.stage, "verify");
        // container_id stays None on the shell path.
        assert_eq!(row.container_id, None);
    }

    #[tokio::test]
    async fn verify_stage_requires_a_prior_run_lane_worktree() {
        // D4 precondition: a claimed job whose worktree_path is NULL
        // (run-lane never ran) -> loud Err, no verifying transition.
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-49".into(),
            attempt_id: "job-49-1".into(),
            issue_number: 49,
            state: "executing".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "execute".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: None, // run-lane NOT run
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = LocalStageRunner::new(repo_path.clone());
        let res = run_verify_stage(
            49,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(
            res.is_err(),
            "verify without a prior run-lane worktree must fail loudly"
        );
        let msg = format!("{:#}", res.unwrap_err());
        assert!(
            msg.contains("run-lane") || msg.contains("worktree"),
            "error must point at the missing lane worktree: {msg}"
        );
        // No verifying transition happened (precondition checked BEFORE
        // any state mutation).
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "executing", "no premature transition");
    }

    #[tokio::test]
    async fn verify_stage_no_claimed_job_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = LocalStageRunner::new(repo_path.clone());
        let res = run_verify_stage(
            778,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "verifying an unclaimed issue must fail loudly");
        assert!(store.find(778).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn verify_stage_missing_verify_json_is_failed() {
        // The verify command writes NOTHING (no verify.json). The gate
        // fails closed (Failed/invalid_stage_output); Workpad/job
        // `failed`; NOT reviewable. (Task 4 MUTATES this test in place to
        // ALSO assert the durable state is `failed` not `reviewable`
        // after final_transition_check exists — see the test-ownership
        // note. The Task-3 assertions below already hold post-T4.)
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        // Overwrite the manifest so verify writes no artifact.
        let noop_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"true\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), noop_wf).unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_verify_stage(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok (a missing artifact is a gate Failed, not an Err)");
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
        assert_ne!(row.state, "reviewable", "a failed verify is never reviewable");
        let wp = store.find(49).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "failed");
        assert_eq!(v["reason"], "invalid_stage_output");
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests::verify_stage_proceeds_and_workpad_is_verifying 2>&1 | tail -20`
Expected: FAIL — compile error: cannot find function `run_verify_stage` in this scope.

- [ ] **Step 3: Add `run_verify_stage`**

In `crates/master/src/plan_gate.rs`, immediately AFTER `run_execute_stage`'s closing `}` and BEFORE the `run_execute_via_container` doc-comment (`/// Run the Execute stage choosing the runner from the stage's declared`), insert (this is `run_execute_stage` transcribed verbatim with `execute`→`verify`, `Executing`→`Verifying`, `gate_execute`→`gate_verify`, `human_action(&outcome, "execute")`→`human_action(&outcome, "verify")`; the Proceed arm carries the explicit `// >>> T4 SEAM` marker where Task 4 inserts the Final Transition Check):

```rust
/// Run the Verify stage for a previously-claimed issue whose lane
/// worktree already exists, and apply the Verify Gate. Mirrors
/// `run_execute_stage`'s 6 steps verbatim; the differences are all
/// D1/D4-mandated:
///
/// - The lane worktree MUST already exist: the durable `JobRow`'s
///   `worktree_path` must be set by a prior `run-lane`. Absence is a
///   loud `Err` (the caller maps it to a "run `run-lane` first" exit 2),
///   never a silent proceed.
/// - The `verify` `RenderedStage` is found by id (`.find(|s| s.id ==
///   "verify")`) — the stage count is never hard-coded.
/// - The Workpad + jobs row transition to `verifying` BEFORE the runner.
/// - `gate_verify` (= `gate_stage(StageId::Verify, …)`) decides the
///   outcome from the artifact's `status` + Reason Code only.
/// - `GateOutcome::workpad_state()` is plan-specific (`Proceed →
///   "planning"`), so `Proceed` is mapped to `WorkpadState::Verifying`
///   / `"verifying"` EXPLICITLY here; Pending/Blocked/Failed map to
///   their own states. `workpad_state()` itself is NOT changed.
/// - On `gate_verify` `Proceed` the master runs the separate
///   `final_transition_check` (Task 4 wires it into the marked seam
///   below) before marking the durable job `"reviewable"`; #49 produces
///   NO PR / NO commit (that is #50).
///
/// `repo`/`default_branch` are the caller-resolved gh values (mirrors
/// `run_execute_stage`); threaded into `RenderVars` so a `{{ repo }}`
/// verify template re-renders to the SAME real slug.
///
/// Returns the `GateOutcome`. `Err` is genuine infrastructure failure
/// (no claimed job, no lane worktree, workflow regression, gh/sqlite/
/// io).
#[allow(clippy::too_many_arguments)]
pub async fn run_verify_stage(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    runner: &dyn StageRunner,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // 1. The claimed Lane Claim must exist (set by #45's claim-issue).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;

    // 1b. D4 precondition: the lane worktree must already exist (a prior
    //     `run-lane` persisted it). Absence is a loud Err BEFORE any
    //     state mutation — never a silent proceed.
    let persisted_worktree = job.worktree_path.clone().with_context(|| {
        format!("issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first")
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_worktree).is_dir(),
        "the persisted lane worktree {persisted_worktree} does not exist; \
         run `run-lane {issue_number}` first"
    );

    // 2. Re-load + re-render the manifest from the worktree (it holds
    //    the committed OVERMIND_WORKFLOW.md). RenderVars are rebuilt
    //    from the durable row + the caller-resolved slug/branch so the
    //    verify stage renders identically to claim time.
    let workflow_path = worktree_path.join("OVERMIND_WORKFLOW.md");
    let loaded = match workflow::load(&workflow_path) {
        Ok(l) => l,
        Err(WorkflowError::Io { path, source }) => {
            return Err(anyhow::Error::new(source).context(format!("reading {}", path.display())))
        }
        Err(e) => {
            return Err(anyhow::anyhow!(
                "workflow regressed since claim ({}): {}",
                e.reason_code(),
                e.detail()
            ))
        }
    };
    // The durable `JobRow.branch_name` (persisted by #45/#47 `run-lane`)
    // is the source of truth; fall back to the canonical format only if
    // it was never persisted, so the verify stage renders against the
    // ACTUAL lane branch, not a reconstructed guess.
    let branch_name = job
        .branch_name
        .clone()
        .unwrap_or_else(|| format!("overmind/issue-{issue_number}"));
    let vars = RenderVars {
        issue_number,
        repo: repo.to_string(),
        default_branch: default_branch.to_string(),
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        workflow_hash: job.workflow_hash.clone(),
        branch_name,
    };
    let rendered = workflow::render(&loaded, &vars)
        .map_err(|e| anyhow::anyhow!("workflow regressed since claim: {}", e.detail()))?;
    let verify_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "verify")
        .with_context(|| "rendered workflow has no `verify` stage (invariant)")?;

    // 3. Transition to verifying (the stage is about to run).
    state
        .set_job_state(&job.job_id, "verifying", "verify", &now())
        .await
        .context("advancing job to verifying")?;
    write_workpad(store, &job, WorkpadState::Verifying, "verify", None).await?;

    // 4. Run the verify stage via the provider-agnostic runner. For a
    //    shell stage the command writes verify.json; for an agent runner
    //    the runner reads verify.json (the LaneContainer spawn is wired
    //    in by the verify-issue handler / Task 5 — the gate still
    //    decides from the artifact).
    let output = runner
        .run_stage("verify", verify_stage)
        .await
        .context("running the verify stage")?;

    // 5. The gate decides — purely on status + Reason Code + the
    //    blocking-follow-up override (never the provider/exit code).
    let outcome = gate_verify(&output);
    // D1/D4: Proceed is verify-specific -> Verifying (NOT the plan-gate's
    // hard-coded "planning"); Pending/Blocked/Failed map to their own
    // states. `GateOutcome::workpad_state()` is left unchanged.
    let (wp_state, job_state) = match outcome {
        // >>> T4 SEAM: Task 4 replaces this `Proceed` arm body with the
        // >>> final_transition_check call (Proceed+pass -> "reviewable" +
        // >>> Workpad Verifying reflecting reviewable + return Proceed;
        // >>> fail -> Failed(InvalidStageOutput) + job failed + Workpad
        // >>> Failed+reason + return Failed). In Task 3 the Proceed arm
        // >>> sets `verifying` (pre-T4 behaviour the Task-3 tests pin).
        GateOutcome::Proceed => (WorkpadState::Verifying, "verifying"),
        GateOutcome::Pending(_) => (WorkpadState::Pending, "pending"),
        GateOutcome::Blocked(_) => (WorkpadState::Blocked, "blocked"),
        GateOutcome::Failed(_) => (WorkpadState::Failed, "failed"),
    };
    state
        .set_job_state(&job.job_id, job_state, "verify", &now())
        .await
        .with_context(|| format!("transitioning job to {job_state}"))?;
    let reason = outcome.reason().map(|code| {
        let offending = output
            .error
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| output.summary.clone());
        (code, offending, human_action(&outcome, "verify"))
    });
    write_workpad(store, &job, wp_state, "verify", reason).await?;

    Ok(outcome)
}
```

(All symbols are already in scope in this module — `run_verify_stage` uses the EXACT same symbols `run_execute_stage` uses (`Path`, `Context`/`Result`/`anyhow`, `workflow`/`RenderVars`/`WorkflowError`, `StateStore`, `WorkpadState`/`WorkpadStore`/`write_workpad`/`human_action`/`now`, `StageRunner`/`GateOutcome`) plus the new `gate_verify` added in Task 2. No new `use` is needed.)

- [ ] **Step 4: Run the new tests to verify they pass**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests 2>&1 | tail -10`
Expected: PASS — the **16 pre-existing #46/#47/#48 orchestration_tests UNCHANGED** + the **4 new** (`verify_stage_proceeds_and_workpad_is_verifying`, `verify_stage_requires_a_prior_run_lane_worktree`, `verify_stage_no_claimed_job_is_an_error`, `verify_stage_missing_verify_json_is_failed`) = **20 orchestration_tests**.

- [ ] **Step 5: Prove the merged #46/#47/#48 behaviour is preserved**

Run: `cargo test -p overmind --lib plan_gate::runner_tests plan_gate::orchestration_tests 2>&1 | tail -6`
Expected: PASS — the **11 `runner_tests`** (UNCHANGED-green) + **20 `orchestration_tests`** (the **16 pre-existing #46/#47/#48** UNCHANGED-green + the **4 new**). `run_plan_stage`/`run_execute_stage`/`run_execute_via_container`/`gate_stage`/`gate_plan`/`gate_execute`/`human_action` are byte-unchanged — the proof of preservation is the 11 runner + 16 pre-existing orchestration tests staying green. No grep of the diff is used as proof (a grep would miss semantic regressions; a passing test suite cannot).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace > /tmp/t49.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t49.txt | tail -1; grep '^test result:' /tmp/t49.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `412 passed, 1 ignored` — **408 + 4 = 412** (the 4 new `orchestration_tests`; everything else unchanged-green).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 49: plan_gate — run_verify_stage (mirror run_execute_stage; verifying)

run_verify_stage mirrors run_execute_stage's 6 steps verbatim for the
`verify` stage: requires the persisted lane worktree (D4 precondition ->
loud Err before any state mutation if run-lane wasn't run), finds the
`verify` RenderedStage by id, transitions Workpad/job to `verifying`
before the runner, applies gate_verify, and maps Proceed ->
WorkpadState::Verifying EXPLICITLY in the caller (GateOutcome::
workpad_state() left unchanged — plan-specific). human_action(&outcome,
"verify") used as-is (already parameterized). The Proceed arm carries a
clearly-marked T4 SEAM where the Final Transition Check lands next.
run_plan_stage/run_execute_stage/run_execute_via_container/gate_* /
human_action byte-unchanged. +4 orchestration_tests (proceed/verifying,
no-worktree precondition, no-claimed-job, missing-verify.json ->
Failed). The Task-3 tests assert the pre-T4 `verifying` behaviour;
Task 4 mutates two of them in place to the `reviewable` reality.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: `plan_gate` — `final_transition_check` (sub-checks a–f) + wire it into `run_verify_stage`'s Proceed arm (D5/D6/D8)

Add `final_transition_check` (the six sub-checks a–f from D5) and replace the Task-3 `// >>> T4 SEAM` Proceed-arm body so a clean `gate_verify` Proceed runs the check: PASS → durable `jobs.state` `"reviewable"` + Workpad `Verifying` reflecting reviewable + return `GateOutcome::Proceed`; FAIL → `GateOutcome::Failed(ReasonCode::InvalidStageOutput)` + job `failed` + Workpad `Failed`+reason + return that Failed. No new `ReasonCode` (D6). No schema/migration change (D7).

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

> **Test-ownership note (cumulative-count exactness):** Task 4 (1) MUTATES the Task-3 `verify_stage_proceeds_and_workpad_is_verifying` test in place — its post-T4 assertions flip `row.state`/`v["state"]` expectations to the reviewable reality; (2) MUTATES the Task-3 `verify_stage_missing_verify_json_is_failed` test in place — it already asserts `failed`/not-`reviewable`, so its Task-3 body is post-T4-correct as written and is re-confirmed (no body edit needed beyond a comment); (3) ADDS its own NEW tests (one positive + one negative per sub-check b–f, plus a defensive (a) test, plus the misrouted-execute-artifact case and the (e) execute.json/git-status cases). ONLY the net-new tests are counted in Task 4's arithmetic; the two mutated Task-3 tests are NOT re-counted (they were counted in Task 3).

> **Locating structures by content:** `run_verify_stage` is the function added in Task 3 (`pub async fn run_verify_stage(`); inside it the `// >>> T4 SEAM` comment block sits immediately before `GateOutcome::Proceed => (WorkpadState::Verifying, "verifying"),` in the `match outcome` block, followed by the shared `set_job_state` + `reason` + `write_workpad` + `Ok(outcome)` tail. Insert `final_transition_check` immediately AFTER `run_verify_stage`'s closing `}` and BEFORE the `run_execute_via_container` doc-comment. The new tests go INSIDE `mod orchestration_tests` before its closing `}`, after the Task-3 `verify_stage_missing_verify_json_is_failed` test.

- [ ] **Step 1: Add `final_transition_check`**

In `crates/master/src/plan_gate.rs`, immediately AFTER `run_verify_stage`'s closing `}` and BEFORE the `run_execute_via_container` doc-comment, insert:

```rust
/// The master's Final Transition Check (D5, Issue #49). Run ONLY when
/// `gate_verify` returns `Proceed`, over the persisted lane worktree +
/// the resolved artifact dir, BEFORE marking the durable job
/// `"reviewable"`. Phase-2a relaxed-but-real: it does NOT re-run tests;
/// it validates evidence coherence. Enforces ALL of:
///
/// - (a) success + no error (defensive re-assert; gate Proceed already
///   implies it).
/// - (b) the workflow-required validation command is attested: if
///   `verify_cmd` is `Some(cmd)`, some `evidence[]` string must contain
///   `cmd` as a substring (the Phase-2a convention `verify-command:
///   <cmd>`). `None` (skill-chain verify, no rendered command) skips
///   this sub-check.
/// - (c) no self-reported non-zero exit token in `evidence[]`
///   (case-insensitive `exit-code: N` / `exit: N` / `exit code N` /
///   `exit code: N`, N != 0) — catches an agent claiming success while
///   self-reporting failure.
/// - (d) every `evidence[]` string carrying a path token (contains
///   `.overmind/`, OR ends `.log`/`.json`, OR starts with
///   `artifact_dir`) names a file that EXISTS under `worktree` (resolve
///   relative; an absolute path outside `worktree` is itself a
///   failure). Prose strings with no path token are not path-checked.
/// - (e) evidence consistent with the change set + PR draft: all three
///   of `<artifact_dir>/pr/{title,body,commit_message}.md` exist and are
///   non-empty under `worktree`; `<artifact_dir>/stages/execute.json`
///   exists and `parse_stage_output` succeeds with `stage == Execute`;
///   and `git status --porcelain` in `worktree` is NON-empty (a
///   "success" verify with a zero change set has nothing to review).
/// - (f) no blocking/pending/blocked conflict: no `follow_up_requests`
///   entry with `kind == Blocking` or `blocks_current_job == true`
///   (defensive — already gate-Blocked, never reaches here).
///
/// Any failure → `Err((ReasonCode::InvalidStageOutput, detail))` (D6:
/// the EXISTING catch-all code; the specific sub-check is conveyed in
/// `detail`, surfaced in the Workpad reason text + verify.log — no new
/// typed code). #49 marks reviewable only; PR creation is #50.
fn final_transition_check(
    worktree: &Path,
    artifact_dir: &str,
    verify_out: &StageOutput,
    verify_cmd: Option<&str>,
) -> std::result::Result<(), (ReasonCode, String)> {
    let fail = |msg: String| Err((ReasonCode::InvalidStageOutput, msg));

    // (a) defensive: gate Proceed already implies success + no error.
    if verify_out.status != crate::stage::StageStatus::Success {
        return fail(format!(
            "final-check (a): verify status is not success ({:?})",
            verify_out.status
        ));
    }
    if verify_out.error.is_some() {
        return fail(
            "final-check (a): a success verify output must carry no error".to_string(),
        );
    }

    // (b) the workflow-required validation command must be attested in
    //     evidence[]. Skipped when the verify stage has no rendered
    //     command (a skill-chain verify stage).
    if let Some(cmd) = verify_cmd {
        let cmd = cmd.trim();
        if !cmd.is_empty()
            && !verify_out.evidence.iter().any(|e| e.contains(cmd))
        {
            return fail(format!(
                "final-check (b): no evidence[] string attests the \
                 workflow-required validation command `{cmd}` (expected a \
                 `verify-command: {cmd}` evidence entry)"
            ));
        }
    }

    // (c) no self-reported non-zero exit token in evidence[].
    for e in &verify_out.evidence {
        let lc = e.to_ascii_lowercase();
        for tok in ["exit-code:", "exit code:", "exit:", "exit code"] {
            if let Some(pos) = lc.find(tok) {
                let rest = lc[pos + tok.len()..].trim_start_matches(|c: char| c == ':' || c.is_whitespace());
                let num: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if !num.is_empty() && num.parse::<i64>().unwrap_or(0) != 0 {
                    return fail(format!(
                        "final-check (c): evidence self-reports a non-zero \
                         exit code: {e:?}"
                    ));
                }
            }
        }
    }

    // (d) every path-token evidence string must reference an existing
    //     file under `worktree`.
    for e in &verify_out.evidence {
        let has_path_token = e.contains(".overmind/")
            || e.ends_with(".log")
            || e.ends_with(".json")
            || e.contains(&format!("{artifact_dir}/"))
            || e.starts_with(artifact_dir);
        if !has_path_token {
            continue;
        }
        // Take the last whitespace-separated token as the path (handles
        // `log: .overmind/logs/verify.log` style prefixes).
        let raw = e.split_whitespace().last().unwrap_or(e.as_str());
        let p = std::path::Path::new(raw);
        let resolved = if p.is_absolute() {
            // An absolute path must still live under the worktree.
            if !p.starts_with(worktree) {
                return fail(format!(
                    "final-check (d): evidence references an absolute path \
                     outside the lane worktree: {raw}"
                ));
            }
            p.to_path_buf()
        } else {
            worktree.join(raw)
        };
        if !resolved.exists() {
            return fail(format!(
                "final-check (d): evidence references a path that does not \
                 exist under the lane worktree: {raw}"
            ));
        }
    }

    // (e) PR drafts + execute.json present/coherent + a non-empty change
    //     set. Phase-2a relaxed: presence + coherence, not byte-equality.
    for f in ["title.md", "body.md", "commit_message.md"] {
        let pr = worktree.join(artifact_dir).join("pr").join(f);
        match std::fs::metadata(&pr) {
            Ok(m) if m.len() > 0 => {}
            _ => {
                return fail(format!(
                    "final-check (e): PR draft `{artifact_dir}/pr/{f}` is \
                     missing or empty (verify is inconsistent with the PR \
                     draft)"
                ))
            }
        }
    }
    let exec_json = worktree
        .join(artifact_dir)
        .join("stages")
        .join("execute.json");
    let exec_txt = match std::fs::read_to_string(&exec_json) {
        Ok(t) => t,
        Err(_) => {
            return fail(
                "final-check (e): no execute.json — verify must build on a \
                 real execute stage"
                    .to_string(),
            )
        }
    };
    match crate::stage::parse_stage_output(&exec_txt) {
        Ok(eo) if eo.stage == StageId::Execute => {}
        Ok(_) => {
            return fail(
                "final-check (e): execute.json is not a `stage: \"execute\"` \
                 Stage Output"
                    .to_string(),
            )
        }
        Err(msg) => {
            return fail(format!(
                "final-check (e): execute.json is not schema-valid: {msg}"
            ))
        }
    }
    let porcelain = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(worktree)
        .output();
    match porcelain {
        Ok(o) if o.status.success() => {
            if String::from_utf8_lossy(&o.stdout).trim().is_empty() {
                return fail(
                    "final-check (e): the lane worktree has an empty change \
                     set — a success verify with nothing to review is \
                     inconsistent"
                        .to_string(),
                );
            }
        }
        _ => {
            return fail(
                "final-check (e): `git status --porcelain` failed in the \
                 lane worktree"
                    .to_string(),
            )
        }
    }

    // (f) defensive: no blocking/pending/blocked follow-up conflict
    //     (already gate-Blocked, never reaches here).
    if verify_out.follow_up_requests.iter().any(|f| {
        f.kind == crate::stage::FollowUpKind::Blocking || f.blocks_current_job
    }) {
        return fail(
            "final-check (f): a blocking follow-up conflicts with a \
             reviewable transition"
                .to_string(),
        );
    }

    Ok(())
}
```

- [ ] **Step 2: Wire `final_transition_check` into `run_verify_stage`'s Proceed arm**

In `run_verify_stage` (added in Task 3), the `match outcome` block currently has the `// >>> T4 SEAM` comment then `GateOutcome::Proceed => (WorkpadState::Verifying, "verifying"),` and the shared tail (`set_job_state` + `reason` + `write_workpad` + `Ok(outcome)`). The Proceed path now needs a distinct durable side-effect (the `"reviewable"` job state) and a Workpad body that reflects the reviewable outcome, while a final-check failure must convert `Proceed` into `Failed`. Replace the ENTIRE block from `// 5. The gate decides` through the function's final `Ok(outcome)\n}` (i.e. the Step-5 region of `run_verify_stage`) with:

```rust
    // 5. The gate decides — purely on status + Reason Code + the
    //    blocking-follow-up override (never the provider/exit code).
    let mut outcome = gate_verify(&output);

    // D5/D8: on a clean Verify Gate Proceed, run the master's separate
    // Final Transition Check over the persisted lane worktree + resolved
    // artifact dir BEFORE marking the durable job `"reviewable"`. A
    // check failure CONVERTS Proceed into Failed(invalid_stage_output)
    // (D6: the existing catch-all code; the failing sub-check rides in
    // the Workpad reason text + verify.log). #49 marks reviewable only —
    // NO PR / NO commit (that is #50). `verify_cmd` is the rendered
    // verify command (the workflow-required validation command); `None`
    // for a skill-chain verify stage (sub-check (b) is then skipped).
    let mut final_check_detail: Option<String> = None;
    let mut reviewable = false;
    if outcome == GateOutcome::Proceed {
        let artifact_dir = loaded.manifest.artifact_dir_resolved().to_string();
        let verify_cmd = verify_stage.rendered.as_deref();
        match final_transition_check(worktree_path, &artifact_dir, &output, verify_cmd) {
            Ok(()) => {
                reviewable = true;
            }
            Err((code, detail)) => {
                outcome = GateOutcome::Failed(code);
                final_check_detail = Some(detail);
            }
        }
    }

    // D1/D2/D4: Proceed is verify-specific. On a passing final check the
    // durable job.state is the free-form `"reviewable"` marker while the
    // Workpad stays `WorkpadState::Verifying` and REFLECTS the reviewable
    // outcome in its body text (Reviewable is NOT a 9th WorkpadState).
    // Pending/Blocked/Failed map to their own states. A final-check
    // failure is `failed`/`invalid_stage_output`, never reviewable.
    // `GateOutcome::workpad_state()` is left unchanged.
    let (wp_state, job_state) = match outcome {
        GateOutcome::Proceed => {
            debug_assert!(reviewable, "Proceed only survives a passing final check");
            (WorkpadState::Verifying, "reviewable")
        }
        GateOutcome::Pending(_) => (WorkpadState::Pending, "pending"),
        GateOutcome::Blocked(_) => (WorkpadState::Blocked, "blocked"),
        GateOutcome::Failed(_) => (WorkpadState::Failed, "failed"),
    };
    state
        .set_job_state(&job.job_id, job_state, "verify", &now())
        .await
        .with_context(|| format!("transitioning job to {job_state}"))?;
    let reason = if reviewable {
        // Clean reviewable: the Workpad stays `verifying` but its body
        // REFLECTS the reviewable outcome (D2 — AC2/AC5 read literally).
        Some((
            "reviewable",
            "verify passed the Final Transition Check".to_string(),
            "Verified — reviewable; master PR creation is deferred to #50."
                .to_string(),
        ))
    } else {
        outcome.reason().map(|code| {
            // On a final-check failure surface the failing sub-check
            // detail; otherwise the gate's offending message/summary.
            let offending = final_check_detail.clone().unwrap_or_else(|| {
                output
                    .error
                    .as_ref()
                    .map(|e| e.message.clone())
                    .unwrap_or_else(|| output.summary.clone())
            });
            (code, offending, human_action(&outcome, "verify"))
        })
    };
    write_workpad(store, &job, wp_state, "verify", reason).await?;

    Ok(outcome)
}
```

(`loaded`/`verify_stage`/`output`/`worktree_path` are all in scope from earlier in `run_verify_stage`; `artifact_dir_resolved()` is the merged `WorkflowManifest` method (default `.overmind`); `RenderedStage.rendered` is `Option<String>` so `.as_deref()` yields `Option<&str>` for `verify_cmd`. The `reason` tuple `("reviewable", offending, action)` makes `render_workpad_body` emit `**State:** \`verifying\` — reason \`reviewable\` (...). Action: ...` and the machine JSON carries `"state":"verifying"` + `"reason":"reviewable"` — the Workpad stays `verifying` and reflects the outcome (D2). `"reviewable"` here is a Workpad-body reason marker, NOT a `ReasonCode` — D6 keeps the typed `ReasonCode` set frozen; the durable side-effect is `set_job_state(.., "reviewable", ..)`.)

- [ ] **Step 3: Mutate the two Task-3 tests in place to the post-T4 reality**

In `mod orchestration_tests`, the Task-3 `verify_stage_proceeds_and_workpad_is_verifying` test asserted the pre-T4 `verifying` durable state. Replace its post-`run_verify_stage` assertion block (from `assert_eq!(g, GateOutcome::Proceed);` through the end of the test) with the post-T4 reviewable reality, and rename the test to reflect the new contract:

```rust
    #[tokio::test]
    async fn verify_stage_proceeds_and_marks_reviewable_workpad_reflects_it() {
        // Post-T4: a clean gate_verify Proceed + a passing
        // final_transition_check sets the durable job.state to the
        // free-form `"reviewable"` marker while the Workpad stays
        // `verifying` and REFLECTS the reviewable outcome in its body
        // (Reviewable is NOT a 9th WorkpadState — D2).
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_verify_stage(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        // Durable jobs row is the free-form `"reviewable"` marker (D2).
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "reviewable");
        assert_eq!(row.stage, "verify");
        assert_eq!(row.container_id, None);
        // The Workpad stays `verifying` but its body REFLECTS reviewable
        // (state still `verifying`; the reason marker is `reviewable`;
        // the summary conveys the #50 deferral). Reviewable is NOT a 9th
        // WorkpadState.
        let wp = store.find(49).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "verifying");
        assert_eq!(v["stage"], "verify");
        assert_eq!(v["reason"], "reviewable");
        assert!(
            wp.body.contains("reviewable") && wp.body.contains("#50"),
            "the Workpad body must reflect the reviewable outcome + the \
             #50 deferral: {}",
            wp.body
        );
    }
```

The Task-3 `verify_stage_missing_verify_json_is_failed` test already asserts `failed` + not-`reviewable` + Workpad `failed`/`invalid_stage_output`; that body is post-T4-correct as written (a missing verify.json → `gate_verify` Failed BEFORE the final check ever runs). Update ONLY its doc-comment first line to drop the "(Task 4 MUTATES…)" note (it is now resolved):

```rust
    async fn verify_stage_missing_verify_json_is_failed() {
        // A missing verify.json -> gate_verify Failed BEFORE the Final
        // Transition Check runs: Workpad/job `failed`, NOT reviewable.
```

(leave the rest of `verify_stage_missing_verify_json_is_failed`'s body byte-unchanged.)

- [ ] **Step 4: Write the new `final_transition_check` tests (positive + one negative per sub-check)**

Insert the following INSIDE `mod orchestration_tests`, immediately before that module's closing `}` (after `verify_stage_missing_verify_json_is_failed`). They use a real git lane-worktree fixture (mirroring the #48 `execute_artifact_dir_stays_git_excluded_tracked_change_visible` real-repo pattern) so sub-check (e)'s `git status --porcelain` has a true tracked change; the positive proves a full pass → reviewable, and one negative per sub-check (b–f) plus a defensive (a) test:

```rust
    /// A real git repo + lane worktree (the #47 per-worktree exclude in
    /// effect) seeded with the execute change set + pr drafts +
    /// execute.json + VERIFY_WF. Returns (state, store, lane worktree,
    /// the two TempDirs to keep alive).
    async fn verify_real_worktree_fixture() -> (
        StateStore,
        FakeWorkpadStore,
        std::path::PathBuf,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        use std::process::Command;
        fn git(p: &std::path::Path, a: &[&str]) {
            let st = Command::new("git").args(a).current_dir(p).status().unwrap();
            assert!(st.success(), "git {a:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        std::fs::write(repo.join("tracked.txt"), "orig\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 49, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        // The prior execute-issue staged these into the lane worktree.
        stage_execute_artifacts(&lane.worktree_path);
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-49".into(),
            attempt_id: "job-49-1".into(),
            issue_number: 49,
            state: "executing".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "execute".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-49".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(49, "## Overmind Workpad\nexecuting")
            .await
            .unwrap();
        let wt = lane.worktree_path.clone();
        (state, store, wt, dir, base)
    }

    async fn run_verify_real(
        state: &StateStore,
        store: &FakeWorkpadStore,
        wt: &std::path::Path,
    ) -> GateOutcome {
        let runner = LocalStageRunner::with_artifact_dir(wt.to_path_buf(), ".overmind");
        run_verify_stage(
            49,
            wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            store,
            state,
        )
        .await
        .expect("infra ok")
    }

    #[tokio::test]
    async fn final_check_full_pass_marks_reviewable_over_a_real_worktree() {
        // Positive: a real tracked change + pr drafts + execute.json +
        // a verify.json attesting the rendered command + an existing
        // log path -> full final-check pass -> durable `reviewable`,
        // Workpad reflects it.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Proceed);
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "reviewable");
        let wp = store.find(49).await.unwrap().unwrap();
        assert!(wp.body.contains("reviewable") && wp.body.contains("#50"));
    }

    #[tokio::test]
    async fn final_check_a_defensive_non_success_is_failed_not_reviewable() {
        // (a) defensive: a verify.json the gate would Proceed on cannot
        // be non-success (the gate already rejects that). This pins the
        // defensive re-assert by feeding final_transition_check directly
        // a non-success output (gate Proceed is structurally implied for
        // the run_verify_stage path; this exercises the (a) branch).
        let (_state, _store, wt, _d, _b) = verify_real_worktree_fixture().await;
        let bad = StageOutput {
            stage: StageId::Verify,
            status: StageStatus::Failed,
            summary: "s".into(),
            evidence: vec![],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: None,
        };
        let r = final_transition_check(&wt, ".overmind", &bad, Some("echo verifying-now"));
        let (code, detail) = r.expect_err("non-success must fail the final check");
        assert_eq!(code, ReasonCode::InvalidStageOutput);
        assert!(detail.contains("(a)"), "detail: {detail}");
    }

    #[tokio::test]
    async fn final_check_b_missing_command_attestation_is_failed() {
        // (b) negative: verify.json omits the `verify-command:` evidence
        // for the rendered command -> Failed(invalid_stage_output), job
        // failed, NOT reviewable.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        // evidence attests a DIFFERENT command than the rendered one.
        write_verify_json(&wt, "success", "some-other-command", &[]);
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
        assert_ne!(row.state, "reviewable");
        let wp = store.find(49).await.unwrap().unwrap();
        assert!(
            wp.body.contains("invalid_stage_output") && wp.body.contains("(b)"),
            "the Workpad reason must carry the failing sub-check: {}",
            wp.body
        );
    }

    #[tokio::test]
    async fn final_check_c_self_reported_nonzero_exit_is_failed() {
        // (c) negative: an evidence string self-reports `exit-code: 1`
        // while status is success -> Failed.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(
            &wt,
            "success",
            "echo verifying-now",
            &["exit-code: 1 (a sub-command failed)"],
        );
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_d_missing_referenced_log_path_is_failed() {
        // (d) negative: an evidence path token references a file that
        // does not exist under the worktree -> Failed.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(
            &wt,
            "success",
            "echo verifying-now",
            &["log: .overmind/logs/does-not-exist.log"],
        );
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_e_missing_pr_draft_is_failed() {
        // (e) negative: a PR draft is missing -> Failed (verify is
        // inconsistent with the PR draft).
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        std::fs::remove_file(wt.join(".overmind/pr/body.md")).unwrap();
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_e_missing_execute_json_is_failed() {
        // (e) negative: execute.json absent -> verify did not build on a
        // real execute -> Failed.
        let (state, store, wt, _d, _b) = verify_real_worktree_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        std::fs::remove_file(wt.join(".overmind/stages/execute.json")).unwrap();
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_e_empty_change_set_is_failed() {
        // (e) negative: a "success" verify with a zero tracked change
        // set has nothing to review -> Failed. Build a clean lane
        // worktree (no tracked modification) but still stage the
        // artifacts so only the change-set sub-check trips.
        use std::process::Command;
        fn git(p: &std::path::Path, a: &[&str]) {
            assert!(Command::new("git")
                .args(a)
                .current_dir(p)
                .status()
                .unwrap()
                .success());
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), VERIFY_WF).unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 49, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        let wt = lane.worktree_path.clone();
        // Stage the artifacts but DO NOT modify any tracked file (so
        // `git status --porcelain` is empty — only .overmind/ which is
        // excluded).
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/pr")).unwrap();
        std::fs::write(wt.join(".overmind/pr/title.md"), "T").unwrap();
        std::fs::write(wt.join(".overmind/pr/body.md"), "B").unwrap();
        std::fs::write(wt.join(".overmind/pr/commit_message.md"), "C").unwrap();
        std::fs::write(
            wt.join(".overmind/stages/execute.json"),
            "{\"stage\":\"execute\",\"status\":\"success\",\"summary\":\"s\",\
             \"evidence\":[],\"next_action\":\"verify\",\"follow_up_requests\":[],\
             \"workpad_update\":{},\"error\":null}",
        )
        .unwrap();
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-49".into(),
            attempt_id: "job-49-1".into(),
            issue_number: 49,
            state: "executing".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "execute".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(wt.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-49".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(49, "## Overmind Workpad\nexecuting")
            .await
            .unwrap();
        let g = run_verify_real(&state, &store, &wt).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }

    #[tokio::test]
    async fn final_check_f_blocking_follow_up_is_failed_defensive() {
        // (f) defensive: a success verify.json carrying a blocking
        // follow-up is gate-Blocked BEFORE the final check (so it never
        // reaches (f) via run_verify_stage). Exercise (f) directly to
        // pin the belt-and-suspenders branch.
        let (_state, _store, wt, _d, _b) = verify_real_worktree_fixture().await;
        let mut o = StageOutput {
            stage: StageId::Verify,
            status: StageStatus::Success,
            summary: "s".into(),
            evidence: vec!["verify-command: echo verifying-now".into()],
            next_action: "n".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: None,
        };
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        let r = final_transition_check(&wt, ".overmind", &o, Some("echo verifying-now"));
        let (code, detail) = r.expect_err("a blocking follow-up must fail (f)");
        assert_eq!(code, ReasonCode::InvalidStageOutput);
        assert!(detail.contains("(f)"), "detail: {detail}");
    }

    #[tokio::test]
    async fn verify_stage_misrouted_execute_artifact_is_failed() {
        // A verify run whose verify.json is actually a `stage:"execute"`
        // artifact -> gate_verify Rule 1 (expected=Verify) rejects it
        // BEFORE the final check; job/Workpad failed, NOT reviewable.
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::write(
            wt.join(".overmind/stages/verify.json"),
            "{\"stage\":\"execute\",\"status\":\"success\",\"summary\":\"x\",\
             \"evidence\":[],\"next_action\":\"n\",\"follow_up_requests\":[],\
             \"workpad_update\":{},\"error\":null}",
        )
        .unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_verify_stage(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        assert_eq!(
            state.find_job_by_issue(49).await.unwrap().unwrap().state,
            "failed"
        );
    }
```

- [ ] **Step 5: Run the verify tests to verify they pass**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests 2>&1 | tail -12`
Expected: PASS — the **16 pre-existing #46/#47/#48** UNCHANGED-green + the **4 Task-3** (one renamed to `verify_stage_proceeds_and_marks_reviewable_workpad_reflects_it` + mutated, `verify_stage_missing_verify_json_is_failed` comment-only update, the other two unchanged) + the **10 new Task-4** (`final_check_full_pass_marks_reviewable_over_a_real_worktree`, `final_check_a_defensive_non_success_is_failed_not_reviewable`, `final_check_b_missing_command_attestation_is_failed`, `final_check_c_self_reported_nonzero_exit_is_failed`, `final_check_d_missing_referenced_log_path_is_failed`, `final_check_e_missing_pr_draft_is_failed`, `final_check_e_missing_execute_json_is_failed`, `final_check_e_empty_change_set_is_failed`, `final_check_f_blocking_follow_up_is_failed_defensive`, `verify_stage_misrouted_execute_artifact_is_failed`) = **30 orchestration_tests** (20 after Task 3 + 10 net-new; the 2 mutated Task-3 tests are NOT re-counted).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace > /tmp/t49.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t49.txt | tail -1; grep '^test result:' /tmp/t49.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `422 passed, 1 ignored` — **412 + 10 = 422** (the 10 net-new `orchestration_tests`; the 2 mutated Task-3 tests are edited not added — no double-count).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 49: plan_gate — final_transition_check (a-f) + Proceed-arm wiring (D5/D6/D8)

final_transition_check(worktree, artifact_dir, verify_out, verify_cmd)
enforces the six Phase-2a relaxed-but-real sub-checks: (a) success+no
error defensive, (b) workflow-required validation command attested in
evidence[], (c) no self-reported non-zero exit token, (d) every
referenced log/evidence path exists under the worktree, (e) pr/{title,
body,commit_message}.md non-empty + execute.json schema-valid stage:
execute + a non-empty `git status --porcelain` change set, (f) no
blocking follow-up (defensive). Wired into run_verify_stage's Proceed
arm (the T4 SEAM): Proceed+pass -> durable jobs.state `"reviewable"` +
Workpad Verifying reflecting reviewable (reason marker `reviewable`, #50
deferral in the body) + return Proceed; fail -> Failed(
InvalidStageOutput) + job failed + Workpad Failed + the failing
sub-check in the reason + return Failed. No new ReasonCode (D6); no
schema/migration change (D7); Reviewable is NOT a 9th WorkpadState (D2).
+10 net-new orchestration_tests (full-pass->reviewable over a real lane
worktree; one negative per sub-check b-f incl. 3 (e) cases; defensive
(a)/(f) direct; misrouted execute artifact). 2 Task-3 tests mutated in
place to the post-T4 reality (not re-counted).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: `plan_gate` — `run_verify_via_container` (mirror `run_execute_via_container`; agent-runner LaneContainer wiring, Docker-opt-in) (D4)

Add `run_verify_via_container`, a mechanical mirror of `run_execute_via_container`: a shell `verify` stage → `LocalStageRunner` + `run_verify_stage`; an agent runner (`claude|codex|gemini`) → spawn #47's `LaneContainer::run_in_ubuntu("verify", rendered_command)`, persist `container_id` via a FULL `set_job_runtime` rebuilt from the durable `JobRow`, THEN `run_verify_stage` (whose agent arm only READS verify.json). The shell path is unaffected (container_id None). The integration is unit-tested behind `OVERMIND_DOCKER_TESTS=1` only; Phase-2a F1 reality: the agent path always fails closed (no host bind mount).

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

> **Locating structures by content:** `run_execute_via_container` is `pub async fn run_execute_via_container(` … its body ends with `    .await\n}` immediately followed by `#[cfg(test)]\nmod gate_tests {`. Insert `run_verify_via_container` immediately AFTER `run_execute_via_container`'s closing `}` and BEFORE the `#[cfg(test)]` attribute on `mod gate_tests`. The new tests go INSIDE `mod orchestration_tests` before its closing `}`. The module already has the `docker_or_skip()` helper from #48 (`fn docker_or_skip() -> bool { std::env::var("OVERMIND_DOCKER_TESTS").is_ok() }`) — reuse it, do NOT redeclare it.

- [ ] **Step 1: Write the failing shell-path + Docker-opt-in tests**

Insert the following INSIDE `mod orchestration_tests`, immediately before that module's closing `}` (after the Task-4 tests). Do NOT redeclare `docker_or_skip` (the #48 one is already in the module):

```rust
    #[tokio::test]
    async fn shell_verify_path_persists_no_container_id() {
        // D4: the shell verify path is unaffected by the agent wiring —
        // container_id stays None, the #47/#48-persisted runtime fields
        // are preserved, and a clean run reaches `reviewable`.
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        write_verify_json(&wt, "success", "echo verifying-now", &[]);
        let g = run_verify_via_container(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert_eq!(
            row.container_id, None,
            "the shell verify path spawns no container"
        );
        assert_eq!(row.state, "reviewable");
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref())
        );
        assert_eq!(row.stage_output_path.as_deref(), Some(".overmind/stages"));
    }

    #[tokio::test]
    async fn verify_via_lane_container_persists_container_id_when_docker_optin() {
        if !docker_or_skip() {
            eprintln!(
                "verify_via_lane_container_persists_container_id_when_docker_optin: \
                 skipped (set OVERMIND_DOCKER_TESTS=1 to run)"
            );
            return;
        }
        // F1 (mirrors #48): the ubuntu:24.04 lane container has
        // auto_remove=true and NO host bind mount (that is Phase 2c), so
        // the agent's verify.json never reaches the host worktree -> the
        // gate Fails closed (invalid_stage_output). This test pins the
        // container_id wiring + the honest fail-closed outcome, NOT a
        // green agent pipeline.
        let (state, store, wt, _dir, _base) = verify_fixture().await;
        // Override the verify stage to an agent runner so
        // run_verify_via_container takes the LaneContainer arm.
        let agent_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"true\"\n  - id: verify\n    runner: claude\n    prompt_template: \"echo verifying-now\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), agent_wf).unwrap();
        let g = run_verify_via_container(
            49,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &store,
            &state,
        )
        .await
        .expect("LaneContainer verify infra ok");
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        // The container_id was persisted FULL (rebuilt from the JobRow:
        // worktree_path/branch_name/stage_output_path preserved, NOT
        // cleared to NULL — set_job_runtime is a full overwrite).
        let row = state.find_job_by_issue(49).await.unwrap().unwrap();
        assert!(
            row.container_id
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            "container_id persisted from the LaneContainer run"
        );
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref()),
            "the rebuilt RuntimeFields preserved worktree_path (full overwrite, not partial)"
        );
        assert_eq!(row.branch_name.as_deref(), Some("overmind/issue-49"));
        // A fail-closed agent verify is `failed`, never `reviewable`.
        assert_eq!(row.state, "failed");
    }
```

- [ ] **Step 2: Run the shell-path test to verify it fails**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests::shell_verify_path_persists_no_container_id 2>&1 | tail -20`
Expected: FAIL — compile error: cannot find function `run_verify_via_container` in this scope.

- [ ] **Step 3: Add `run_verify_via_container`**

In `crates/master/src/plan_gate.rs`, immediately AFTER `run_execute_via_container`'s closing `}` and BEFORE the `#[cfg(test)]` on `mod gate_tests`, insert (this is `run_execute_via_container` transcribed verbatim with `execute`→`verify`, `exec_stage`→`verify_stage`, `run_execute_stage`→`run_verify_stage`):

```rust
/// Run the Verify stage choosing the runner from the stage's declared
/// Runner (D4). A shell verify stage runs via #46's LocalStageRunner in
/// the worktree (the command writes verify.json — the #46 boundary). An
/// agent runner (claude/codex/gemini) spawns #47's real ubuntu:24.04
/// LaneContainer (run_in_ubuntu("verify", rendered_command)) which
/// produces verify.json; then the SAME LocalStageRunner agent arm only
/// READS verify.json and the gate decides the outcome from the artifact
/// — NEVER from the provider or the container exit code.
///
/// On the agent path the resulting container_id is persisted via a FULL
/// set_job_runtime rebuilt from the durable JobRow: the #47/#48-persisted
/// worktree_path/branch_name/stage_output_path/pr_number/pr_url are
/// carried forward unchanged and last_heartbeat_at is refreshed to
/// now(); only container_id is added. set_job_runtime is a full
/// overwrite, so a partial would NULL the lane's fields; we rebuild the
/// complete set. On the shell path no container is spawned and
/// container_id stays whatever it was.
///
/// This is the verify-issue handler's entry point. It does NOT run any
/// git operation (#49 marks reviewable only; the PR lifecycle is #50).
pub async fn run_verify_via_container(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // Resolve the claimed job + the lane worktree precondition + the
    // verify stage's declared runner up front (loud Err on absence —
    // mirrors run_verify_stage; no premature state mutation).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;
    let persisted_worktree = job.worktree_path.clone().with_context(|| {
        format!("issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first")
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_worktree).is_dir(),
        "the persisted lane worktree {persisted_worktree} does not exist; \
         run `run-lane {issue_number}` first"
    );
    let workflow_path = worktree_path.join("OVERMIND_WORKFLOW.md");
    let loaded = workflow::load(&workflow_path)
        .map_err(|e| anyhow::anyhow!("loading workflow for verify: {}", e.detail()))?;
    let artifact_dir = loaded.manifest.artifact_dir_resolved().to_string();
    let vars = RenderVars {
        issue_number,
        repo: repo.to_string(),
        default_branch: default_branch.to_string(),
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        workflow_hash: job.workflow_hash.clone(),
        // Durable JobRow.branch_name is the source of truth (see
        // run_verify_stage); reconstruct only if it was never persisted.
        branch_name: job
            .branch_name
            .clone()
            .unwrap_or_else(|| format!("overmind/issue-{issue_number}")),
    };
    let rendered = workflow::render(&loaded, &vars)
        .map_err(|e| anyhow::anyhow!("workflow regressed since claim: {}", e.detail()))?;
    let verify_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "verify")
        .with_context(|| "rendered workflow has no `verify` stage (invariant)")?;

    // D4: for an agent runner, spawn #47's LaneContainer to actually
    // produce verify.json inside ubuntu:24.04, persist the container_id
    // FULL (rebuilt from the JobRow), THEN run the standard
    // run_verify_stage whose agent arm only READS verify.json (the gate
    // still decides from the artifact). For a shell runner there is no
    // container — run_verify_stage runs the command directly.
    if matches!(
        verify_stage.runner,
        Runner::Claude | Runner::Codex | Runner::Gemini
    ) {
        let command = verify_stage.rendered.clone().unwrap_or_default();
        // `_stage_id` is for tracing only — NEVER a provider branch for
        // the OUTCOME (D4). The container runs the agent's rendered
        // command; in production the worktree is bind-mounted (Phase 2c)
        // — Phase 2a proves the wiring + the durable container_id and
        // always fails closed (F1).
        let lc = crate::lane::LaneContainer::connect()
            .context("connecting to Docker for the verify LaneContainer")?;
        let run = lc
            .run_in_ubuntu("verify", &command)
            .await
            .context("spawning the verify LaneContainer")?;
        // FULL set_job_runtime rebuilt from the durable JobRow: the
        // #47/#48 fields are carried forward UNCHANGED, only container_id
        // is added. A partial would NULL worktree_path/branch_name etc.
        let rt = crate::state::RuntimeFields {
            worktree_path: job.worktree_path.clone(),
            container_id: Some(run.container_id.clone()),
            stage_output_path: job.stage_output_path.clone(),
            branch_name: job.branch_name.clone(),
            pr_number: job.pr_number.clone(),
            pr_url: job.pr_url.clone(),
            last_heartbeat_at: Some(now()),
        };
        state
            .set_job_runtime(&job.job_id, &rt)
            .await
            .context("persisting the verify container_id (full RuntimeFields)")?;
    }

    // Either way the SAME run_verify_stage applies (its shell arm runs
    // the command; its agent arm only READS verify.json — the
    // #46-documented LocalStageRunner boundary). The gate + the Final
    // Transition Check decide the outcome from verify.json + the lane
    // worktree, never the provider/exit code.
    let runner = LocalStageRunner::with_artifact_dir(worktree_path.to_path_buf(), &artifact_dir);
    run_verify_stage(
        issue_number,
        worktree_path,
        repo,
        default_branch,
        &runner,
        store,
        state,
    )
    .await
}
```

(All symbols are already in scope — `run_verify_via_container` uses the EXACT same symbols `run_execute_via_container` uses (`Path`, `Context`/`Result`/`anyhow`, `workflow`/`RenderVars`, `crate::lane::LaneContainer`, `crate::state::RuntimeFields`, `Runner`, `LocalStageRunner`, `now`) plus `run_verify_stage` from Task 3. No new `use` is needed. There is NO import cycle: `lane.rs` already does `use crate::plan_gate::{...}` and `plan_gate.rs` referencing `crate::lane::LaneContainer` by full path is a sibling crate-level reference — the same pattern `run_execute_via_container` already compiles with. `run_verify_via_container` has 6 params and does NOT carry `#[allow(clippy::too_many_arguments)]` — keep the attr absent, exactly like `run_execute_via_container`.)

- [ ] **Step 4: Run the shell-path test to verify it passes**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests::shell_verify_path_persists_no_container_id 2>&1 | tail -8`
Expected: PASS — the shell verify stage runs via the standard `run_verify_stage` (the `matches!` agent guard is false for `Runner::Shell`), `container_id` stays `None`, the clean run reaches `reviewable`. The Docker-opt-in test `verify_via_lane_container_persists_container_id_when_docker_optin` self-skips (passing) when `OVERMIND_DOCKER_TESTS` is unset.

- [ ] **Step 5: fmt + clippy hard gate (last code task before the smoke)**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `cargo fmt --all` produces no diff on the hand-written literal code (it was authored fmt-clean: 4-space indent, `&Path` not `&PathBuf` in signatures, `with_context(|| ...)` closures, no trailing whitespace; if `fmt` rewrites anything it is whitespace-only and is committed in this task). `clippy` is clean with `-D warnings`: `run_verify_stage` (7 args) carries `#[allow(clippy::too_many_arguments)]` exactly as `run_execute_stage` does; `run_verify_via_container` has only 6 params and does NOT carry the attr (keep it absent); `final_transition_check` has 4 params (no attr); the `matches!(verify_stage.runner, Runner::Claude | Runner::Codex | Runner::Gemini)` is idiomatic; no needless clone/borrow finding; the `final_transition_check` doc-comment is plain prose (no leading-backtick list-item that would trip `doc_lazy_continuation` — the same lint that bit #46/#48). This is the hard fmt/clippy gate (mirrors #48 Task 5).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace > /tmp/t49.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t49.txt | tail -1; grep '^test result:' /tmp/t49.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `424 passed, 1 ignored` — **422 + 2 = 424** (`shell_verify_path_persists_no_container_id` + the self-skipping `verify_via_lane_container_persists_container_id_when_docker_optin`, which counts as **passed** in CI exactly like #48's already-baseline self-skipping Docker test).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 49: plan_gate — wire LaneContainer for the agent-runner verify (D4)

run_verify_via_container (the verify-issue entry point) mirrors
run_execute_via_container: shell -> #46 LocalStageRunner + run_verify_
stage (unchanged); claude|codex|gemini -> spawn #47's real ubuntu:24.04
LaneContainer (run_in_ubuntu("verify", cmd)), persist the container_id
via a FULL set_job_runtime REBUILT from the durable JobRow (the
#47/#48-persisted worktree/branch/stage_output fields carried forward —
a partial would NULL them), THEN run run_verify_stage whose agent arm
only READS verify.json (the #46 boundary). The gate + Final Transition
Check still decide from the artifact, never the provider/exit code.
Shell path unaffected (container_id None; clean run -> reviewable). The
LaneContainer test is OVERMIND_DOCKER_TESTS=1-gated (mirrors #48) and
asserts the F1 fail-closed Failed(InvalidStageOutput) + container_id
wiring. fmt + clippy -D warnings clean.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: CLI `verify-issue` verb (gh-before-runtime, reuses `run_verify_via_container`) (D3)

Wire the `VerifyIssue` subcommand + `run_verify_issue` handler mirroring `run_execute_issue` byte-for-byte in scaffolding: gh-before-runtime `GhWorkpadStore`/slug/branch resolved before the tokio runtime, presence-check the claimed job AND its persisted `worktree_path`, then call `plan_gate::run_verify_via_container`. Proceed prints `verifying` + a `(reviewable)` suffix when the durable job was marked reviewable; non-proceed prints `outcome.workpad_state()`. Exit codes identical to `execute-issue`.

**Files:**
- Modify: `crates/master/src/main.rs`

> **Locating structures by content:** The `Commands` enum's last variant is `ExecuteIssue { issue_number, repo_path }` (its doc-comment starts `/// Phase 2a Execute stage: run the \`execute\` stage`); the enum's closing `}` is immediately after `ExecuteIssue`'s closing `},`. In `match cli.command` the last arm is the actual in-tree multi-line form (formatted by `cargo fmt`):
> ```
>         Some(Commands::ExecuteIssue {
>             issue_number,
>             repo_path,
>         }) => run_execute_issue(&cli.config, issue_number, &repo_path),
> ```
> followed by the match's closing `}`. Anchor by the `Commands::ExecuteIssue` variant + `run_execute_issue` symbols (formatted multi-line in-tree). `run_execute_issue` is `fn run_execute_issue(` and is the LAST fn in the file (its closing `}` is the file's final line). Anchor every edit by these content markers.

- [ ] **Step 1: Add the `VerifyIssue` subcommand**

In `crates/master/src/main.rs`, in the `Commands` enum, immediately AFTER the `ExecuteIssue { ... }` variant's closing `},` and BEFORE the enum's closing `}`, add:

```rust
    /// Phase 2a Verify stage: run the `verify` stage for a
    /// previously-claimed issue INSIDE its existing lane worktree (a
    /// prior `run-lane` + `execute-issue` must have prepared it). The
    /// stage runs the workflow-required validation command(s) and writes
    /// a schema-valid `.overmind/stages/verify.json`. On a clean gate +
    /// the master's Final Transition Check the durable job is marked
    /// `reviewable` (the Workpad stays `verifying` and reflects it). It
    /// does NOT create the PR or commit/push (that is #50). Workpad ->
    /// `verifying` then the gate / final-check outcome.
    VerifyIssue {
        /// Issue number whose claimed job to run the verify stage for.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md (used to
        /// resolve the GitHub repo/branch; the verify stage runs in the
        /// persisted lane worktree from the prior `run-lane`).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

- [ ] **Step 2: Route the subcommand**

In `crates/master/src/main.rs`, in the `match cli.command` block, immediately AFTER the `Commands::ExecuteIssue` arm (the multi-line `Some(Commands::ExecuteIssue { issue_number, repo_path, }) => run_execute_issue(...)` formatted form — anchor by the `Commands::ExecuteIssue` variant + `run_execute_issue` symbols) and BEFORE the match's closing `}`, add:

```rust
        Some(Commands::VerifyIssue {
            issue_number,
            repo_path,
        }) => run_verify_issue(&cli.config, issue_number, &repo_path),
```

- [ ] **Step 3: Add the handler**

In `crates/master/src/main.rs`, append at the very end of the file (after `run_execute_issue`'s closing `}` — the last line of the file; append a blank line then the new fn):

```rust

fn run_verify_issue(
    config_path: &std::path::Path,
    issue_number: u64,
    repo_path: &std::path::Path,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    // Resolve the gh-backed store synchronously BEFORE the runtime —
    // shells out to `gh` (blocking), mirroring run_execute_issue.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the resolved slug + default branch (no second `gh repo
    // view`); both shell out to `gh` (blocking), mirroring
    // run_execute_issue — they reconstruct RenderVars faithfully so the
    // verify stage renders identically to claim time.
    let repo_slug = store.slug().to_string();
    let default_branch = repo_default_branch(repo_path);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // Presence + precondition checks (operator errors -> exit 2,
        // never a silent proceed). run_verify_via_container re-reads
        // the row + re-checks the worktree itself; this gives a clear,
        // early, distinct message for each missing precondition.
        let job = match state.find_job_by_issue(issue_number as i64).await {
            Ok(Some(j)) => j,
            Ok(None) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first"
                );
                return ExitCode::from(2);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: looking up claimed job: {e:#}");
                return ExitCode::from(1);
            }
        };
        match job.worktree_path.as_deref() {
            Some(p) if std::path::Path::new(p).is_dir() => { /* lane worktree ready */ }
            _ => {
                let _ = writeln!(
                    io::stderr(),
                    "error: issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first"
                );
                return ExitCode::from(2);
            }
        }
        // The verify stage runs INSIDE the persisted lane worktree (the
        // prior run-lane created it + the per-worktree exclude; the
        // prior execute-issue staged the change set + pr drafts +
        // execute.json the Final Transition Check validates).
        let worktree = std::path::PathBuf::from(
            job.worktree_path.expect("checked Some above"),
        );
        match overmind::plan_gate::run_verify_via_container(
            issue_number,
            &worktree,
            &repo_slug,
            &default_branch,
            &store,
            &state,
        )
        .await
        {
            Ok(outcome) => {
                let reason = outcome
                    .reason()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                // On a clean Verify Gate + Final Transition Check pass
                // the durable job.state is the free-form `"reviewable"`
                // marker (D2) while the Workpad stays `verifying`. Re-read
                // the row so the CLI line surfaces the reviewable outcome
                // with a `(reviewable)` suffix; a Proceed that did NOT
                // reach reviewable is impossible (Proceed only survives a
                // passing final check) but the check is defensive.
                let reviewable = matches!(
                    outcome,
                    overmind::plan_gate::GateOutcome::Proceed
                ) && state
                    .find_job_by_issue(issue_number as i64)
                    .await
                    .ok()
                    .flatten()
                    .map(|j| j.state == "reviewable")
                    .unwrap_or(false);
                let suffix = if reviewable { " (reviewable)" } else { "" };
                println!(
                    "verify-issue {issue_number}: {}{reason}{suffix} (lane worktree; see Overmind Workpad)",
                    // Proceed prints "verifying" via the verify-accurate
                    // label (the Workpad stays `verifying` and reflects
                    // reviewable in its body); the non-proceed outcomes
                    // print their stage-agnostic workpad_state().
                    // GateOutcome::workpad_state() is left UNCHANGED (D3).
                    match outcome {
                        overmind::plan_gate::GateOutcome::Proceed => "verifying",
                        _ => outcome.workpad_state(),
                    }
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: verify-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}
```

(`GateOutcome` is re-exported through `overmind::plan_gate::GateOutcome` — the same path `run_execute_issue` uses. `outcome.workpad_state()` for `Proceed` returns the plan-specific `"planning"`; D3 requires the CLI print `verifying` for `Proceed` (the Workpad `run_verify_stage` wrote stays `verifying` and reflects reviewable in its body) + the `(reviewable)` suffix from the re-read durable `jobs.state`; non-proceed prints `workpad_state()` which is stage-agnostic for `pending`/`blocked`/`failed`. `GateOutcome::workpad_state()` itself is NOT changed, per D3.)

- [ ] **Step 4: Build + format + clippy + full suite**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff (the handler mirrors `run_execute_issue` style exactly). clippy clean: the presence/precondition match arms (`Some(p) if ...` / `_`) yield no unused-binding finding; `job.worktree_path.expect("checked Some above")` is guarded by the preceding `match`; the `matches!(...) && state.find_job_by_issue(...)...` short-circuit is idiomatic; no other finding.

Run: `cargo test --workspace > /tmp/t49.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t49.txt | tail -1; grep '^test result:' /tmp/t49.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `424 passed, 1 ignored` — unchanged (the CLI handler adds no unit tests; its behaviour is covered by Task 3/4/5's `orchestration_tests` + Task 7's e2e smoke).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 49: cli — verify-issue verb (gh-before-runtime, reuses run_verify_via_container)

`overmind verify-issue ISSUE --repo-path P` mirrors execute-issue
byte-for-byte in scaffolding: resolves GhWorkpadStore synchronously,
presence-checks the claimed job AND its persisted lane worktree
(run-lane precondition), then calls plan_gate::run_verify_via_container
with the persisted worktree as the working dir. Proceed prints
`verifying` PLUS a `(reviewable)` suffix when the durable jobs.state was
marked reviewable (re-read after the call — D2/D3); non-proceed prints
outcome.workpad_state(). proceed/pending/blocked/failed all exit 0 loud;
no claimed job -> exit 2; no lane worktree -> exit 2 with a distinct
message; infra -> 1; config -> 2. GateOutcome::workpad_state() left
unchanged (D3). fmt + clippy clean.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: e2e functional smoke, fmt/clippy/full-suite gates, Self-Review, clean tree, PR

Add the opt-in end-to-end smoke (the slice's own functional smoke evidence: claim-issue → run-lane → execute-issue → verify-issue; a passing change reaches `reviewable` with `verify.json` schema-valid + the final-check evidence; a negative run where verification evidence is missing/inconsistent is held `failed` and NOT reviewable; #49 opens NO PR / makes NO commit). Run all gates, the Self-Review pass, confirm a clean tree, and (controller-gated) open the PR.

**Files:**
- Create: `scripts/test/slice49_e2e.sh`

- [ ] **Step 1: Create the opt-in e2e smoke**

Create `scripts/test/slice49_e2e.sh` (mirror `slice48_e2e.sh` idioms exactly; mark it executable in the commit):

```bash
#!/usr/bin/env bash
# Issue 49 functional smoke: the Verify stage + the master's Final
# Transition Check end to end. `claim-issue` then `run-lane` then
# `execute-issue` then `verify-issue` for a claimed issue: the lane
# worktree is reused; a real LocalStageRunner shell `verify` stage runs
# INSIDE that worktree and writes a schema-valid
# .overmind/stages/verify.json whose evidence attests the
# workflow-required validation command + the verify.log path. On a clean
# gate + the master's Final Transition Check the durable jobs.state is
# the free-form `reviewable` marker while the Workpad stays `verifying`
# and reflects the reviewable outcome (Reviewable is NOT a 9th
# WorkpadState). A SECOND issue runs the SAME pipeline but the verify
# stage writes an INCONSISTENT verify.json (no command attestation) ->
# held `failed`/`invalid_stage_output`, NOT reviewable. #49 runs NO git
# commit/push/gh pr create (that is #50). The no-lane-worktree
# precondition (verify-issue before run-lane) and no-claimed-job both
# exit 2. Workpad I/O is stubbed by a fake `gh` on PATH (no GitHub
# access). Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice49_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice49_e2e] $*"; }
fail() { echo "[slice49_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice49_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` returns a slug/branch; `api` records the
# Workpad to a per-issue file and serves it back on find. First on PATH.
mkdir -p "$WORK/bin"
export OVERMIND_WP_FILE="$WORK/workpad.md"
export OVERMIND_GH_LOG="$WORK/gh_calls.log"
: > "$OVERMIND_GH_LOG"
cat > "$WORK/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
echo "gh $*" >> "$OVERMIND_GH_LOG"
if [[ "${1:-}" == "repo" && "${2:-}" == "view" ]]; then
  if [[ "$*" == *defaultBranchRef* ]]; then echo "main"; else echo "Ciscodefran/overmind"; fi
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

# A real git repo. The `plan` shell stage writes a success plan.json;
# `execute` modifies a TRACKED file + writes the 3 pr drafts +
# execute.json; `verify` runs the workflow-required validation command
# (`true`) and writes a schema-valid verify.json whose evidence attests
# `verify-command: true` + the verify.log path. Provider-agnostic shell
# — proving the lane/runner/gate/final-check never branch on a provider.
REPO="$WORK/repo"
mkdir -p "$REPO"
git -C "$REPO" init -q -b main
git -C "$REPO" config user.email t@t
git -C "$REPO" config user.name t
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
printf 'Issue 49: verify slice' > .overmind/pr/title.md
printf 'This PR implements + verifies the change.\n\nCloses #49.' > .overmind/pr/body.md
printf 'Issue 49: execute — worktree change + draft PR artifacts' > .overmind/pr/commit_message.md
cat > .overmind/stages/execute.json <<'J'
{"stage":"execute","status":"success","summary":"impl complete","evidence":["changed-files: src.txt","risk-notes: low; covered by tests"],"next_action":"verify","follow_up_requests":[],"workpad_update":{},"error":null}
J
EXEC
chmod +x "$REPO/.overmind-execute.sh"
# The verify stage runs the workflow-required validation command and
# writes verify.json attesting the command + the verify.log path.
# CMD is set to the literal rendered workflow command so sub-check (b)
# substring match passes: "verify-command: bash .overmind-verify.sh"
# contains "bash .overmind-verify.sh" (the rendered command). The runner
# already tees stdout/stderr to .overmind/logs/verify.log; the script
# touches it so sub-check (d) passes deterministically.
cat > "$REPO/.overmind-verify.sh" <<'VERIFY'
#!/usr/bin/env bash
set -euo pipefail
CMD="bash .overmind-verify.sh"
mkdir -p .overmind/stages .overmind/logs
: >> .overmind/logs/verify.log
if true; then ST=success; else ST=failed; fi
cat > .overmind/stages/verify.json <<J
{"stage":"verify","status":"$ST","summary":"validation run","evidence":["verify-command: $CMD","log: .overmind/logs/verify.log","exit-code: 0"],"next_action":"open the PR (deferred to #50)","follow_up_requests":[],"workpad_update":{},"error":null}
J
VERIFY
chmod +x "$REPO/.overmind-verify.sh"
echo "seed line" > "$REPO/src.txt"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "seed"

# ---------------------------------------------------------------------
# POSITIVE pipeline: issue 49 — a passing change reaches `reviewable`.
# ---------------------------------------------------------------------
ISSUE=49
: > "$OVERMIND_WP_FILE"

# Precondition guard: verify-issue BEFORE run-lane -> exit 2.
log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" \
  || fail "issue not claimed"

set +e
"$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/pre.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "verify-issue before run-lane should exit 2, got $RC"
grep -q "run-lane" "$WORK/pre.txt" || fail "expected a clear run-lane-first message"
ok "verify-issue before run-lane -> exit 2 with a clear message"

log "run-lane $ISSUE"
"$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "run-lane failed"
grep -Eq '"state":[[:space:]]*"planning"' "$OVERMIND_WP_FILE" \
  || fail "run-lane did not reach planning"

log "execute-issue $ISSUE"
"$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "execute-issue failed"
grep -Eq '"state":[[:space:]]*"executing"' "$OVERMIND_WP_FILE" \
  || fail "execute-issue did not reach executing"

log "verify-issue $ISSUE"
OUT="$("$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "verify-issue $ISSUE: verifying (reviewable)" \
  || fail "expected verify-issue verifying (reviewable), got: $OUT"
ok "verify-issue -> Workpad verifying, marked reviewable"

# The Workpad stays `verifying` and REFLECTS the reviewable outcome
# (Reviewable is NOT a 9th WorkpadState — D2).
grep -Eq '"state":[[:space:]]*"verifying"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not verifying: $(cat "$OVERMIND_WP_FILE")"
grep -Eq '"stage":[[:space:]]*"verify"' "$OVERMIND_WP_FILE" \
  || fail "Workpad stage not verify: $(cat "$OVERMIND_WP_FILE")"
grep -q "reviewable" "$OVERMIND_WP_FILE" \
  || fail "Workpad body does not reflect the reviewable outcome"
grep -q "#50" "$OVERMIND_WP_FILE" \
  || fail "Workpad body does not reflect the #50 PR deferral"
ok "Workpad stays verifying and reflects reviewable + the #50 deferral"

# Recompute the lane worktree base exactly as lane_base() does (SHA-256
# of the canonicalized git common-dir, first 4 bytes as 8 hex digits;
# resolve a relative common-dir against $REPO — the #47 Task-8 defect).
_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
WT="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}/issue-$ISSUE"
test -d "$WT" || fail "lane worktree not found at $WT"

# verify.json is schema-valid (8 keys, stage:verify, success, the
# command + log evidence the Final Transition Check validated).
test -f "$WT/.overmind/stages/verify.json" || fail "verify.json missing"
python3 - "$WT/.overmind/stages/verify.json" <<'PY' || fail "verify.json schema-invalid"
import json, sys
o = json.load(open(sys.argv[1]))
need = {"stage","status","summary","evidence","next_action","follow_up_requests","workpad_update","error"}
assert set(o.keys()) == need, f"keys != 8: {sorted(o.keys())}"
assert o["stage"] == "verify", o["stage"]
assert o["status"] == "success", o["status"]
assert any("verify-command:" in e for e in o["evidence"]), o["evidence"]
assert any("verify.log" in e for e in o["evidence"]), o["evidence"]
PY
ok "verify.json schema-valid (8 keys, stage:verify, command+log evidence)"

# The Final Transition Check's evidence inputs are present: pr drafts +
# execute.json + a non-empty tracked change set + the verify.log.
test -s "$WT/.overmind/pr/title.md" || fail "pr/title.md missing/empty"
test -s "$WT/.overmind/pr/body.md" || fail "pr/body.md missing/empty"
test -s "$WT/.overmind/pr/commit_message.md" || fail "pr/commit_message.md missing/empty"
test -f "$WT/.overmind/stages/execute.json" || fail "execute.json missing"
test -f "$WT/.overmind/logs/verify.log" || fail "verify.log missing"
PORC="$(git -C "$WT" status --porcelain)"
echo "$PORC" | grep -q "src.txt" \
  || fail "tracked change set not visible in git status: $PORC"
echo "$PORC" | grep -q ".overmind" \
  && fail "artifact dir leaked into git status: $PORC"
ok "Final Transition Check evidence present (drafts, execute.json, change set, verify.log)"

# #49 ran NO git commit/push beyond what run-lane created (draft-only —
# PR creation is #50). HEAD is still the single seed commit.
COMMITS="$(git -C "$WT" rev-list --count HEAD)"
test "$COMMITS" -eq 1 || fail "verify must not commit (#49 is reviewable-only); commits=$COMMITS"
if grep -qiE 'pr create|pr edit' "$OVERMIND_GH_LOG"; then
  fail "#49 must not create/edit a PR (deferred to #50): $(cat "$OVERMIND_GH_LOG")"
fi
ok "no git commit/push + no gh pr create/edit by #49 (reviewable-only; PR is #50)"

# Durable record: state=reviewable, branch intact, container_id NULL on
# the shell path (D2/D4).
DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, stage, container_id, branch_name FROM jobs WHERE issue_number=49").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DB" | grep -q "reviewable" || fail "durable state not reviewable: $DB"
echo "$DB" | grep -q "overmind/issue-49" || fail "durable branch_name lost: $DB"
test "$(echo "$DB" | cut -f3)" = "" || fail "container_id must be NULL on the shell path: $DB"
ok "durable record: state=reviewable, branch intact, container_id NULL (shell path)"

# Idempotent re-run: verify-issue again must not crash; still reviewable.
OUT2="$("$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT2" | grep -q "verify-issue $ISSUE: verifying (reviewable)" \
  || fail "idempotent re-run failed: $OUT2"
ok "verify-issue is idempotent on the existing lane worktree"

# ---------------------------------------------------------------------
# NEGATIVE pipeline: issue 77 — verify evidence is inconsistent (no
# command attestation) -> held `failed`/invalid_stage_output, NOT
# reviewable.
# ---------------------------------------------------------------------
NEG=77
: > "$OVERMIND_WP_FILE"
# A verify script that writes a verify.json with NO `verify-command:`
# evidence (the workflow-required command is unattested) -> the Final
# Transition Check sub-check (b) fails.
cat > "$REPO/.overmind-verify.sh" <<'BADVERIFY'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages .overmind/logs
: >> .overmind/logs/verify.log
cat > .overmind/stages/verify.json <<'J'
{"stage":"verify","status":"success","summary":"validation run","evidence":["ran some checks"],"next_action":"open the PR","follow_up_requests":[],"workpad_update":{},"error":null}
J
BADVERIFY
chmod +x "$REPO/.overmind-verify.sh"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "neg verify script"

"$BIN" --config "$CFG" claim-issue "$NEG" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue (neg) failed"
"$BIN" --config "$CFG" run-lane "$NEG" --repo-path "$REPO" >/dev/null \
  || fail "run-lane (neg) failed"
"$BIN" --config "$CFG" execute-issue "$NEG" --repo-path "$REPO" >/dev/null \
  || fail "execute-issue (neg) failed"
OUTN="$("$BIN" --config "$CFG" verify-issue "$NEG" --repo-path "$REPO")"
echo "$OUTN" | grep -q "verify-issue $NEG: failed (invalid_stage_output)" \
  || fail "expected verify-issue failed (invalid_stage_output), got: $OUTN"
echo "$OUTN" | grep -q "reviewable" \
  && fail "an inconsistent verify must NOT be marked reviewable: $OUTN"
ok "inconsistent verify evidence -> held failed (invalid_stage_output), NOT reviewable"

grep -Eq '"state":[[:space:]]*"failed"' "$OVERMIND_WP_FILE" \
  || fail "Workpad (neg) not failed: $(cat "$OVERMIND_WP_FILE")"
grep -Eq '"reason":[[:space:]]*"invalid_stage_output"' "$OVERMIND_WP_FILE" \
  || fail "Workpad (neg) reason not invalid_stage_output: $(cat "$OVERMIND_WP_FILE")"
DBN="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
print(c.execute("SELECT state FROM jobs WHERE issue_number=77").fetchone()[0])
PY
)"
test "$DBN" = "failed" || fail "durable (neg) state must be failed, got: $DBN"
test "$DBN" != "reviewable" || fail "durable (neg) state must not be reviewable"
ok "Workpad + durable record (neg): failed/invalid_stage_output, NOT reviewable"

# verify-issue on an unclaimed issue -> exit 2, clear message.
set +e
"$BIN" --config "$CFG" verify-issue 999 --repo-path "$REPO" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed verify-issue should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "verify-issue on an unclaimed issue -> exit 2 with a clear message"

echo "[slice49_e2e] ALL OK"
```

- [ ] **Step 2: Format, lint, and full test gates (hard gate before the smoke)**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff after the per-task fmt runs (if it rewrote anything it is whitespace-only — commit it in this task's commit); clippy is clean across the whole workspace with `-D warnings`. This is the hard fmt/clippy gate (mirrors #48 Task 7).

Run: `cargo test --workspace > /tmp/t49.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t49.txt | tail -1; grep '^test result:' /tmp/t49.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `424 passed, 1 ignored` — the new `gate_tests` (6), `orchestration_tests` (4 Task-3 + 10 net-new Task-4 + 2 Task-5 = 16), plus the full pre-existing #45+#46+#47+#48 suite (regression preserved at the 402 baseline; arithmetic in Self-Review §5).

- [ ] **Step 3: Run the opt-in functional smoke**

Run: `chmod +x scripts/test/slice49_e2e.sh && OVERMIND_E2E=1 bash scripts/test/slice49_e2e.sh`
Expected: ends with `[slice49_e2e] ALL OK` and exit 0 (verify-issue-before-run-lane → exit 2; the positive pipeline claim→run-lane→execute-issue→verify-issue → Workpad `verifying` + `(reviewable)`, `verify.json` 8-key schema-valid, the Final-Transition-Check evidence present, durable `state=reviewable`, NO git commit by #49, NO `gh pr create`, idempotent re-run; the negative pipeline (inconsistent verify evidence) → `failed (invalid_stage_output)`, NOT reviewable, Workpad + durable record `failed`; unclaimed → exit 2). This is the slice's functional smoke evidence (AC6); record the final lines in the PR body.

- [ ] **Step 4: Commit the e2e smoke**

```bash
git add scripts/test/slice49_e2e.sh
git update-index --chmod=+x scripts/test/slice49_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 49: e2e — slice49 functional smoke (verify stage + final transition check)

scripts/test/slice49_e2e.sh (opt-in OVERMIND_E2E=1): claim-issue then
run-lane then execute-issue then verify-issue. POSITIVE pipeline: the
shell `verify` stage runs the workflow-required validation command +
writes a schema-valid verify.json attesting the command + verify.log;
the master's Final Transition Check passes -> durable state=reviewable
while the Workpad stays `verifying` and reflects the reviewable outcome
+ the #50 deferral (Reviewable is NOT a 9th WorkpadState). NEGATIVE
pipeline: an inconsistent verify.json (no command attestation) is held
`failed`/invalid_stage_output, NOT reviewable, in both the Workpad and
the durable record. Asserts #49 makes NO git commit + NO gh pr create
(that is #50); verify.json is 8-key schema-valid; container_id NULL on
the shell path; verify-issue-before-run-lane and unclaimed both exit 2;
idempotent re-run. Fake `gh` persists+serves the Workpad (no GitHub
access).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 5: Final regression confirmation**

Run: `cargo test --workspace > /tmp/t49.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t49.txt | tail -1; grep '^test result:' /tmp/t49.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `424 passed, 1 ignored` (the 402 baseline preserved + 22 new tests; arithmetic in Self-Review §5).

- [ ] **Step 6: Self-review pass**

Re-read the `## Self-Review` section below against the diff. Confirm every Issue #49 acceptance criterion (AC1–AC6) + the 7 final-check conditions + the scope boundary maps to a landed task, the placeholder scan is clean, every referenced #45/#46/#47/#48 symbol is defined in some task or verified in-tree, and the per-task cumulative test-count arithmetic is internally consistent (starting at 402). Fix any gap before the PR.

- [ ] **Step 7: Confirm a clean tree**

Run: `git status --porcelain`
Expected: empty (everything committed). The lane worktrees the smoke creates live under the system temp dir (`overmind-lanes-*`), NOT inside this repo, and the smoke removes them; the `.overmind/` artifact dir and the `src.txt` modification only ever exist inside those out-of-repo worktrees — they never appear in this repo's `git status`. If anything is uncommitted, it is a missed gate above — resolve and amend the relevant task's commit, do not create a stray commit.

- [ ] **Step 8: Push and open the PR** *(the controller gates whether this step runs)*

**The executor MUST STOP before this step.** Do not push or open the PR until the controller explicitly authorizes Step 8.

```bash
git push -u origin "$(git rev-parse --abbrev-ref HEAD)"
gh pr create --base main --title "Issue 49: Verify stage evidence validation + master transition" --body "$(cat <<'EOF'
Closes #49. Parent #40. Blocked-by #48 (merged) — itself blocked-by #46
(merged) + #47 (merged). Preserves #39 umbrella invariants, the
workflow-extensibility decision, and the merged #45/#46/#47/#48
contracts.

Phase 2a Verify stage evidence validation + master transition:

- `plan_gate`: `gate_verify(o) = gate_stage(StageId::Verify, o)` — a
  thin behaviour-only wrapper byte-analogous to the merged
  `gate_execute`. `gate_stage` is NOT extended (Rules 1–5 byte-identical
  — the #48 D1 purity principle); `gate_plan`/`gate_execute` are
  byte-unchanged (D1).
- `plan_gate`: `run_verify_stage` mirrors `run_execute_stage`'s 6 steps
  verbatim for the `verify` stage — requires the persisted lane worktree
  (D4 precondition: loud Err / CLI exit 2 before any state mutation if
  `run-lane` wasn't run), finds the `verify` RenderedStage by id,
  transitions Workpad/job to `verifying` before the runner, applies
  `gate_verify`, and maps `Proceed → WorkpadState::Verifying` EXPLICITLY
  in the caller (`GateOutcome::workpad_state()` left unchanged — it is
  plan-specific). `human_action(&outcome, "verify")` used as-is.
  `run_plan_stage`/`run_execute_stage`/`run_execute_via_container`/
  `gate_*`/`human_action` byte-unchanged.
- `plan_gate`: `final_transition_check(worktree, artifact_dir,
  verify_out, verify_cmd)` (D5) — run ONLY on `gate_verify` Proceed —
  enforces the six Phase-2a relaxed-but-real sub-checks (a) success+no
  error defensive, (b) workflow-required validation command attested in
  `evidence[]`, (c) no self-reported non-zero exit token, (d) every
  referenced log/evidence path exists under the worktree, (e)
  pr/{title,body,commit_message}.md non-empty + execute.json
  schema-valid `stage:execute` + a non-empty `git status --porcelain`
  change set, (f) no blocking follow-up (defensive). PASS → durable
  `jobs.state` = the free-form `"reviewable"` marker + Workpad
  `Verifying` reflecting reviewable (Reviewable is NOT a 9th
  WorkpadState — D2); FAIL → `Failed(InvalidStageOutput)` + job `failed`
  + the failing sub-check in the Workpad reason (D6: no new ReasonCode).
  Uniform `Result<GateOutcome>` contract (D8).
- `plan_gate`: `run_verify_via_container` (the verify-issue entry point)
  mirrors `run_execute_via_container`: shell → #46 `LocalStageRunner` +
  `run_verify_stage`; claude|codex|gemini → spawn #47's real
  `ubuntu:24.04` `LaneContainer` (`run_in_ubuntu("verify", cmd)`),
  persist `container_id` via a FULL `set_job_runtime` REBUILT from the
  durable `JobRow` (a partial would NULL the #47/#48 fields), THEN run
  `run_verify_stage` whose agent arm only READS `verify.json`. The gate
  + final check still decide from the artifact, never the provider/exit
  code (D4). The `LaneContainer` test is `OVERMIND_DOCKER_TESTS=1`-gated
  and asserts the F1 fail-closed `Failed(InvalidStageOutput)` +
  container_id wiring (mirrors #48).
- `verify-issue` CLI verb (gh-before-runtime, mirrors `execute-issue`
  byte-for-byte in scaffolding): presence-checks the claimed job AND its
  persisted lane worktree; Proceed prints `verifying` + a `(reviewable)`
  suffix (re-read from the durable `jobs.state`); proceed/pending/
  blocked/failed all exit 0 loud; no claimed job → exit 2; no lane
  worktree → exit 2 with a distinct message; infra → 1; config → 2
  (D3). `GateOutcome::workpad_state()` left unchanged.
- No migration (D7: `schema_version` stays 3; `"verifying"`/
  `"reviewable"` are free-form `jobs.state` strings; `verify.json`/
  `verify.log` are artifact-only). No new ReasonCode (D6). No
  StageOutput/StageId/StageStatus/ReasonCode/WorkpadState change.
- Non-goals honored: NO PR create/commit/push (#50), NO duplicate-
  dispatch guard (#51), NO workflow-hash drift check (#42); no
  hard-coded stage count (`verify` found by id).

## Locked-decision notes for review (D1–D8)
`gate_verify` is a pure additive wrapper byte-analogous to `gate_execute`
— `gate_stage`/`gate_plan`/`gate_execute` are byte-unchanged, every
#46/#47/#48 gate_tests/runner_tests/orchestration_tests passes UNCHANGED
(re-proven green in Task 2 Step 5). `final_transition_check` is a
SEPARATE function invoked only on `gate_verify` Proceed — the pure gate
stays pure (D1). "Reviewable" is the free-form durable `jobs.state`
string, NOT a 9th `WorkpadState`; the Workpad stays `verifying` and
reflects the outcome in its body text (D2). No migration; `heartbeat_db`
version==3 assertion unchanged (D7). All final-check failures use the
existing `InvalidStageOutput`; the failing sub-check rides in the
Workpad reason + verify.log (D6). The agent-runner path is wiring-only
in Phase 2a and always Fails closed (no host bind mount — Phase 2c); the
Docker opt-in test asserts `Failed(InvalidStageOutput)` + the durable
container_id (F1, mirrors #48 D4). `run_verify_stage`/
`run_verify_via_container` return the uniform `Result<GateOutcome>`; the
reviewable effect is the durable side-effect (D8). #49 marks reviewable
only — PR creation is #50 (the non-goal boundary).

## Verification
- `cargo fmt --all` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace` — `cargo test: 424 passed, 1 ignored` (22
  new tests; the 402-test pre-existing #45+#46+#47+#48 suite green
  UNCHANGED)
- Functional smoke: `OVERMIND_E2E=1 bash scripts/test/slice49_e2e.sh`
  — `[slice49_e2e] ALL OK` (verify-issue-before-run-lane → exit 2;
  positive pipeline → Workpad `verifying` + `(reviewable)`, verify.json
  8-key schema-valid + the final-check evidence, durable
  `state=reviewable`, NO #49 git commit / NO `gh pr create`, idempotent;
  negative pipeline (inconsistent verify evidence) → `failed
  (invalid_stage_output)`, NOT reviewable, Workpad + durable record
  failed; unclaimed → exit 2)

## Domain language
CONTEXT.md gains: Verify Stage, Verify Gate, Final Transition Check,
Reviewable (+ 3 relationships).

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**1. Spec/AC coverage (Issue #49):**
- **AC1** "Verify stage runs the workflow-required validation commands and writes a schema-valid `verify.json`." → the `verify` stage runs INSIDE the persisted lane worktree (`run_verify_stage` takes the worktree as `worktree_path`; the `verify-issue` handler passes the durable `worktree_path`); the shell `verify` command runs the rendered validation command and writes `.overmind/stages/verify.json` (provider-agnostic, mirrors #48 — the command's job, never `run_verify_stage`/the runner). The reused `read_artifact` → `parse_stage_output` (8-key + `deny_unknown_fields`) is the single `verify.json` schema validator. Tests: `verify_stage_proceeds_and_marks_reviewable_workpad_reflects_it`, `final_check_full_pass_marks_reviewable_over_a_real_worktree` (Tasks 3/4); smoke "verify.json schema-valid (8 keys, stage:verify, command+log evidence)" (Task 7).
- **AC2** "Master final-transition check enforces every listed condition before marking the job reviewable." → `final_transition_check` (D5) runs ONLY on `gate_verify` Proceed and enforces ALL of the 7 issue-listed conditions before the durable `"reviewable"` set (mapped to the six sub-checks a–f — see "7 final-check conditions" below). PASS → `set_job_state(.., "reviewable", ..)` + Workpad `Verifying` reflecting reviewable; any failure → `Failed(InvalidStageOutput)`, never reviewable. Tests: the positive `final_check_full_pass_marks_reviewable_over_a_real_worktree` + one negative per sub-check b–f + defensive (a)/(f) (Task 4); smoke positive vs negative pipeline (Task 7).
- **AC3** "A verify result that conflicts with `pending`/`blocked`/blocking-follow-up does not advance to reviewable." → `gate_verify` (= `gate_stage(StageId::Verify, …)`, Rules 2–5 unchanged) maps `Pending`/`Blocked` + the blocking-follow-up override to non-Proceed BEFORE `final_transition_check` is ever reached; `run_verify_stage` maps those to `pending`/`blocked` job/Workpad state, never `"reviewable"`; sub-check (f) is the belt-and-suspenders re-assert. Tests: `gate_verify_pending_blocked_failed_carry_their_codes`, `gate_verify_blocking_follow_up_forces_blocked_even_on_success` (Task 2), `final_check_f_blocking_follow_up_is_failed_defensive` (Task 4).
- **AC4** "Missing/inconsistent evidence or non-success exit codes block the reviewable transition with a reason code." → sub-checks (b) command attestation, (c) self-reported non-zero exit token, (d) referenced path existence, (e) PR-draft/execute.json/change-set coherence make this concrete; any failure → `GateOutcome::Failed(ReasonCode::InvalidStageOutput)` (D6: the existing catch-all; the failing sub-check rides in the Workpad reason text + verify.log), job/Workpad `failed`, NOT reviewable. Tests: `final_check_b/c/d/e_*` negatives + `verify_stage_missing_verify_json_is_failed` + `verify_stage_misrouted_execute_artifact_is_failed` (Tasks 3/4); smoke negative pipeline asserts `failed (invalid_stage_output)` + Workpad `reason:invalid_stage_output` (Task 7).
- **AC5** "Workpad transitions to `verifying` and reflects the outcome." → `run_verify_stage` Step 3 sets `set_job_state(.., "verifying", "verify", ..)` + `write_workpad(.., WorkpadState::Verifying, "verify", None)` BEFORE the runner, then the Step-5 map: Proceed+final-pass → durable `"reviewable"` while the Workpad stays `WorkpadState::Verifying` with a body reason marker `reviewable` + the #50-deferral summary (the Workpad shows `verifying` and *reflects* the outcome — D2, AC5 read literally); Pending/Blocked/Failed → their states. `WorkpadState::Verifying` already exists (no enum change). Tests: `verify_stage_proceeds_and_marks_reviewable_workpad_reflects_it` (asserts Workpad `state:verifying` + `reason:reviewable` + body contains `reviewable`/`#50`), `verify_stage_missing_verify_json_is_failed` (Workpad/job `failed`), `verify_stage_requires_a_prior_run_lane_worktree` (no premature transition) (Tasks 3/4); smoke "Workpad stays verifying and reflects reviewable + the #50 deferral" (Task 7).
- **AC6** "Slice carries its own functional smoke evidence (a passing change advances; a change with failing/missing verification evidence is held with the right state)." → `scripts/test/slice49_e2e.sh` (opt-in `OVERMIND_E2E=1`, mirror `slice48_e2e.sh`): the POSITIVE pipeline reaches `reviewable` with `verify.json` schema-valid + the final-check evidence; the NEGATIVE pipeline (inconsistent verify.json — no command attestation) is held `failed`/`invalid_stage_output`, NOT reviewable, in both the Workpad and the durable record; #49 makes NO git commit / NO `gh pr create`; precondition (exit 2) + unclaimed (exit 2) (Task 7); plus the `orchestration_tests` integration coverage (Tasks 3/4/5).
- **The 7 final-check conditions (issue "what to build" list) → sub-checks:** "verify.json schema-valid" → reused `read_artifact`/`parse_stage_output` (the gate path; sub-check (e) also re-validates execute.json) ; "status is success" → (a); "workflow-required validation commands present" → (b); "command exit codes successful" → (c) (the shell runner already fails closed on a real non-zero exit before the gate; (c) catches a self-reported failure); "referenced logs/evidence paths exist" → (d); "stage evidence consistent with changed files and the PR draft" → (e); "success does not conflict with pending/blocked/blocking follow-up" → `gate_verify` Rules 2–5 + (f). All seven map to a landed sub-check (Task 4) with a pinning test.
- **Scope boundary** "NO PR create/commit/push (#50), NO dup-guard (#51), NO workflow-hash drift (#42); no hard-coded stage count" → `run_verify_stage`/`run_verify_via_container`/`run_verify_issue` contain ZERO git-write / `gh pr create` calls (the smoke asserts `git rev-list --count HEAD == 1` + no `pr create|pr edit` in the fake-gh log); no dup-guard; the workflow is re-loaded WITHOUT a hash-verify (the deliberate #42 inheritance, same as `run_plan_stage`/`run_execute_stage`); `verify` found via `.find(|s| s.id == "verify")` (no count). `set_job_runtime` only ever sets `container_id` (+ carries the #47/#48 fields) — `pr_number`/`pr_url` stay whatever they were (NULL — that is #50). Clean seams left for #50 (reads `pr/{title,body,commit_message}.md` + `branch_name`; does git add/commit/push + `gh pr create`; sets `pr_number`/`pr_url`) and #51 (reads `JobRow.state`/`branch_name`).

**2. Placeholder scan:** No "TBD"/"handle errors"/"similar to Task N"/"add error handling"/"write tests for the above"/"etc." in any code or step. Every code step contains complete, compilable Rust/bash; every shared test helper (`stage_execute_artifacts`, `write_verify_json`, `verify_fixture`, `verify_real_worktree_fixture`, `run_verify_real`) is transcribed in full, not referenced by name only; every run step has an exact command + expected output; every task ends in a `git add <exact files> && git commit` with the required `Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>` footer; Task 7 Step 8 is the controller-gated push + `gh pr create --base main` with a full body containing `Closes #49`.

**3. Type/signature consistency vs the verified #45/#46/#47/#48 in-tree APIs:** Verified against the actual source in this worktree at plan-authoring time:
- `plan_gate.rs`: `gate_stage(expected: StageId, o: &StageOutput) -> GateOutcome`, `gate_plan`/`gate_execute` wrappers confirmed (the `gate_execute` body is `gate_stage(StageId::Execute, o)` — `gate_verify` is byte-analogous). `GateOutcome` (`Proceed/Pending/Blocked/Failed`, `.workpad_state()` Proceed→"planning", `.reason()`) confirmed — NOT changed (D1/D3: Proceed→Verifying mapped in `run_verify_stage`'s caller; CLI special-cases Proceed→"verifying"). `run_execute_stage(issue_number:u64, worktree_path:&Path, repo:&str, default_branch:&str, runner:&dyn StageRunner, store:&dyn WorkpadStore, state:&StateStore) -> Result<GateOutcome>` with `#[allow(clippy::too_many_arguments)]` confirmed verbatim — `run_verify_stage` mirrors it exactly (same 7-arg list). `run_execute_via_container(.., store:&dyn WorkpadStore, state:&StateStore) -> Result<GateOutcome>` (6 params, NO `too_many_arguments` attr) confirmed — `run_verify_via_container` mirrors it exactly. `LocalStageRunner::new`/`with_artifact_dir`, `StageRunner::run_stage(&self, stage_id:&str, stage:&RenderedStage) -> Result<StageOutput>`, `read_artifact(workdir:&Path, artifact_root:&str, stage_id:&str) -> StageOutput` (calls `parse_stage_output`) confirmed — reused as-is for `"verify"`. `human_action(g:&GateOutcome, stage:&str) -> String` is already stage-parameterized (the merged #48 F2 form) — `human_action(&outcome, "verify")` works with NO change to `human_action`. `write_workpad(store:&dyn WorkpadStore, job:&crate::state::JobRow, state:WorkpadState, stage:&str, reason:Option<(&str,String,String)>) -> Result<()>`, `now() -> String`, `upsert_workpad` confirmed; the `reason` tuple `("reviewable", offending, action)` makes `render_workpad_body` emit `**State:** \`verifying\` — reason \`reviewable\` …` + machine JSON `"state":"verifying","reason":"reviewable"` (the Workpad stays `verifying`, reflects the outcome — D2). Test modules: `gate_tests` (`use super::*;` + `use crate::stage::{FollowUpKind, FollowUpRequest, ReasonCode, StageError, StageId, StageOutput, StageStatus};`, the `out`/`out_exec` helpers, the #48 `gate_stage_is_id_parameterized_for_both_stages`), `orchestration_tests` (`use super::*;` + the stage/state/workpad imports + `std::io::Write`, `VALID_WF`/`EXEC_WF`, `Fx`/`fixture()`, `exec_fixture()`, the `docker_or_skip()` helper from #48 — reused not redeclared) confirmed.
- `stage.rs`: `StageId{Plan,Execute,Verify}` lowercase serde — **Verify already exists** (round-trips `"verify"`), NO change. `StageOutput` 8 fields + `deny_unknown_fields`; `StageStatus{Success,Pending,Blocked,Failed}`; `StageError{code,message}`; `FollowUpKind{Blocking,NonBlocking}`/`FollowUpRequest{kind,title,body,labels,blocks_current_job}`; `ReasonCode::InvalidStageOutput` (the catch-all #49 reuses — D6); `ReasonKind`; `parse_stage_output(text:&str) -> Result<StageOutput,String>` 8-key pre-pass — all confirmed, NO change (D6/D7).
- `lane.rs`: `LaneContainer` with `connect() -> Result<Self>` + `run_in_ubuntu(&self, _stage_id:&str, command:&str) -> Result<LaneContainerOutcome>`; `LaneContainerOutcome{container_id:String, exit_code:i64}` — used by `run_verify_via_container`'s agent arm. `ensure_worktree(repo_path:&Path, issue_number:u64, base:&Path) -> Result<Lane>`, `write_worktree_exclude(worktree_path:&Path, artifact_dir:&str) -> Result<()>`, `Lane{worktree_path:PathBuf, branch_name:String}` — used by `verify_real_worktree_fixture`. NO import cycle: `lane.rs` does `use crate::plan_gate::{...}`; `plan_gate.rs` referencing `crate::lane::LaneContainer` by full path is a sibling crate-level reference — the exact pattern `run_execute_via_container` already compiles with.
- `state.rs`: `JobRow` (12 + 7 #47 runtime fields, `state: String` free-form); `RuntimeFields` 7 `Option<String>`; `set_job_state(&self, job_id:&str, state:&str, stage:&str, updated_at:&str) -> Result<()>` (free-form `state`/`stage` — `"verifying"`/`"reviewable"` need NO enum/migration); `set_job_runtime(&self, job_id:&str, rt:&RuntimeFields) -> Result<()>` is a **full overwrite** — `run_verify_via_container` rebuilds the COMPLETE `RuntimeFields` from the durable `JobRow`; `find_job_by_issue(&self, issue_number:i64) -> Result<Option<JobRow>>`; `claim_job(&self, row:&JobRow)`. NO migration (`MIGRATIONS` untouched; `schema_version` stays 3 — `heartbeat_db.rs` version==3 assertion unchanged — D7).
- `workpad.rs`: `WorkpadState::Verifying` already exists (snake_case `"verifying"`) — NO enum change (Reviewable is NOT added — D2); `WorkpadClaim` (`blocked: Option<BlockedInfo>` flatten; `BlockedInfo{reason,offending,human_action}`), `render_workpad_body(c:&WorkpadClaim) -> String` (the `Some(b)` summary arm yields `**State:** \`{state}\` — reason \`{reason}\` ({offending}). Action: {action}`), `extract_json_block`, `WorkpadStore` trait (`find`/`create`/`update`), `FakeWorkpadStore::new()`, `GhWorkpadStore::from_repo_path(&Path) -> Result<Self>` + `.slug() -> &str` — used by the `verify-issue` handler exactly as `run_execute_issue` does.
- `workflow.rs`: `Runner{Claude,Codex,Gemini,Shell}`; `RenderedStage{id:String, runner:Runner, rendered:Option<String>, skills:Vec<String>}` (`.rendered.as_deref()` is the `verify_cmd: Option<&str>` source); `RenderVars{issue_number,repo,default_branch,job_id,attempt_id,workflow_hash,branch_name}`; `render()` renders ALL stages (`run_verify_stage`/`run_verify_via_container` find `verify` by id); `WorkflowManifest::artifact_dir_resolved() -> &str` (default `.overmind`); `load(&Path) -> Result<LoadedWorkflow, WorkflowError>`, `WorkflowError` (`Io{path,source}`, `.detail()`/`.reason_code()`) reused exactly as `run_execute_stage` does.
- `main.rs`: `Commands` enum (last variant `ExecuteIssue { issue_number, repo_path }`); the match's last arm `Some(Commands::ExecuteIssue {..}) => run_execute_issue(..)`; `run_execute_issue(&Path,u64,&Path) -> ExitCode` is the last fn (file ends with its `}`); `repo_default_branch(&Path) -> String`; `GhWorkpadStore::from_repo_path`/`.slug()`/current-thread tokio/`StateStore::open`/exit-code table reused verbatim from `run_execute_issue` for `run_verify_issue`. `use std::io::{self, Write}`/`std::process::ExitCode` confirmed at the top.
- `bollard`/`futures-util` confirmed master-crate deps (used by the merged `lane.rs`); `LaneContainer` is reused, NOT reimplemented. **No new workspace dependency.**

**4. YAGNI / scope-boundary audit:** No PR create/commit/push (`run_verify_stage`/`run_verify_via_container`/`run_verify_issue` contain zero git-write / `gh pr create` calls; `pr_number`/`pr_url` are carried forward from the JobRow unchanged — that is #50). No duplicate-dispatch guard (#51). No workflow-hash drift check (the deliberate #42 inheritance — same re-load-without-verify as `run_plan_stage`/`run_execute_stage`). No `StageOutput`/`StageId`/`ReasonCode`/`StageStatus`/`WorkpadState`/schema change (D1/D6/D7; verify evidence rides in the existing `evidence[]`). No migration (D7; `schema_version` stays 3; `"verifying"`/`"reviewable"` are free-form `jobs.state` strings). No new module (the gate family + `final_transition_check` stay in `plan_gate.rs` — the #46/#48 precedent). No new `ReasonCode` (D6; `InvalidStageOutput` reused; the sub-check rides in the Workpad reason + verify.log). `gate_stage`/`gate_plan`/`gate_execute`/`run_plan_stage`/`run_execute_stage`/`run_execute_via_container`/`human_action` are byte-unchanged (`gate_verify` + `run_verify_*` + `final_transition_check` are pure additions; the only edit to a pre-existing item is the in-place mutation of 2 Task-3 tests in Task 4, which is intra-slice). No hard-coded stage count (`verify` found by id). The `LaneContainer` is reused from #47 (not reimplemented); its only new test is the Docker-opt-in one (default path never spawns a container). Reviewable is NOT a 9th `WorkpadState` (D2 — the closed enum is untouched).

**5. Per-task cumulative test-count consistency:** baseline **402 passed, 1 ignored** (whichever form the proxy emits — the rtk-collapsed `cargo test: 402 passed, 1 ignored` line or the summed `402 passed, 1 ignored`; the merged #45+#46+#47+#48 suite, which already bakes in #48's self-skipping Docker-opt-in test as a passing skip = the "1 ignored"). Task 1 = 402 (docs only, no tests). Task 2 `plan_gate::gate_tests` new = **6** (`gate_verify_proceeds_on_success_with_verify_stage`, `gate_verify_rejects_a_plan_artifact_as_invalid_stage_output`, `gate_verify_rejects_an_execute_artifact_as_invalid_stage_output`, `gate_verify_pending_blocked_failed_carry_their_codes`, `gate_verify_blocking_follow_up_forces_blocked_even_on_success`, `gate_stage_is_id_parameterized_for_verify_too`) → 402 + 6 = **408**; the 18 pre-existing #46/#48 `gate_tests` + 11 `runner_tests` + 16 `orchestration_tests` are *re-run unchanged-green*, NOT added (`gate_verify` is a pure addition; `gate_stage`/`gate_plan`/`gate_execute` byte-unchanged) — no double-count. Task 3 `plan_gate::orchestration_tests` new = **4** (`verify_stage_proceeds_and_workpad_is_verifying` [renamed+mutated in Task 4 — still ONE test], `verify_stage_requires_a_prior_run_lane_worktree`, `verify_stage_no_claimed_job_is_an_error`, `verify_stage_missing_verify_json_is_failed`) → 408 + 4 = **412**. Task 4 net-new `orchestration_tests` = **10** (`final_check_full_pass_marks_reviewable_over_a_real_worktree`, `final_check_a_defensive_non_success_is_failed_not_reviewable`, `final_check_b_missing_command_attestation_is_failed`, `final_check_c_self_reported_nonzero_exit_is_failed`, `final_check_d_missing_referenced_log_path_is_failed`, `final_check_e_missing_pr_draft_is_failed`, `final_check_e_missing_execute_json_is_failed`, `final_check_e_empty_change_set_is_failed`, `final_check_f_blocking_follow_up_is_failed_defensive`, `verify_stage_misrouted_execute_artifact_is_failed`); the 2 Task-3 tests Task 4 MUTATES in place (`verify_stage_proceeds_and_workpad_is_verifying`→`verify_stage_proceeds_and_marks_reviewable_workpad_reflects_it`, `verify_stage_missing_verify_json_is_failed` comment-only) are EDITED not ADDED — NOT re-counted → 412 + 10 = **422**. Task 5 `plan_gate::orchestration_tests` new = **2** (`shell_verify_path_persists_no_container_id`; `verify_via_lane_container_persists_container_id_when_docker_optin` — self-skips when `OVERMIND_DOCKER_TESTS` unset, counts as **passed** in CI exactly like #48's already-baseline self-skipping Docker test) → 422 + 2 = **424**. Tasks 6 & 7 add no unit tests (the CLI handler is covered by `orchestration_tests` + the opt-in `slice49_e2e.sh`). **Final = 402 + 22 = 424 passed, 1 ignored** (6 + 4 + 10 + 2 = 22 net-new; gate_tests 18→24, runner_tests 11 unchanged, orchestration_tests 16→32). The "1 ignored" is the pre-existing #48 Docker-opt-in test baked into the baseline, unchanged by this slice (the new #49 Docker-opt-in test self-skips as a *passed*, not as the ignored).

---

## Locked-decision notes for review (D1–D8)

D1: `gate_verify` is a pure additive wrapper byte-analogous to the merged `gate_execute`; `gate_stage`/`gate_plan`/`gate_execute` are byte-UNCHANGED (the #48 D1 purity principle holds — `gate_stage`'s body is not touched), so every #46/#47/#48 `gate_tests`/`runner_tests`/`orchestration_tests` passes UNCHANGED (re-proven green in Task 2 Step 5). `final_transition_check` is a SEPARATE function (D5) invoked only on `gate_verify` Proceed — the pure gate stays pure; the master's evidence validation is orthogonal to the 5 rules. D2: "Reviewable" is the free-form durable `jobs.state` string `"reviewable"`; `WorkpadState` stays the closed 8-variant set (NO `Reviewable` — the invariant + CONTEXT.md are preserved); the Workpad stays `WorkpadState::Verifying` and *reflects* the reviewable outcome in its body (reason marker `reviewable` + the #50-deferral summary) — AC2/AC5 read literally. D3: `verify-issue` mirrors `execute-issue` byte-for-byte in scaffolding; Proceed prints `verifying` + a `(reviewable)` suffix re-read from the durable `jobs.state`; `GateOutcome::workpad_state()` is left UNCHANGED (the CLI special-cases Proceed exactly as `execute-issue` special-cases Proceed→"executing"). D4: the agent path spawns #47's `LaneContainer` (reused, not reimplemented) and persists `container_id` via a FULL `set_job_runtime` rebuilt from the durable `JobRow` (a partial would NULL the #47/#48-persisted lane fields — `set_job_runtime` is a documented full overwrite); the shell path is unaffected; the gate + final check decide from `verify.json` + the lane worktree, never the provider/exit code; the `LaneContainer` test is `OVERMIND_DOCKER_TESTS=1`-gated. **Phase 2a wiring-only honest outcome (F1, mirrors #48):** the agent-runner path always Fails closed — the `ubuntu:24.04` container has `auto_remove=true` and NO host bind mount (Phase 2c), so its `verify.json` never reaches the host worktree; the Docker-opt-in test asserts `Failed(InvalidStageOutput)` + the durable `container_id`/`worktree_path`/`branch_name`, NOT a green agent pipeline. The proven green path is `Runner::Shell`. D5: the six sub-checks a–f are the Phase-2a relaxed-but-real concretization of the issue's 7 conditions (no test re-run; presence + coherence, not byte-equality — the issue's "need not rerun every test in Phase 2a"). D6: all final-check failures use the existing `ReasonCode::InvalidStageOutput`; the specific failing sub-check is conveyed in the Workpad reason `offending`/summary + verify.log — the closed `ReasonCode` set + `kind()`/`as_str()` + the `StageOutput` schema stay FROZEN; a dedicated `InsufficientVerificationEvidence` code is explicitly OUT OF #49 SCOPE. D7: NO migration; `schema_version` stays 3; `verify.json`/`verify.log` are artifact-only; `"verifying"`/`"reviewable"` are free-form `jobs.state` strings; `heartbeat_db.rs` version==3 assertion unchanged. D8: `run_verify_stage`/`run_verify_via_container` return the uniform `Result<GateOutcome>`; the "reviewable" effect is the durable `jobs.state` side-effect; the returned `GateOutcome` stays uniform/testable; non-Proceed gate outcomes pass through unchanged (never reviewable).

**Remaining concerns (flagged for the adversarial reviewer — NOT silently re-decided):**
1. **CLI stdout label vs `GateOutcome::workpad_state()` + the `(reviewable)` re-read.** The `verify-issue` handler prints `verifying` for `Proceed` and re-reads `find_job_by_issue` once more to surface the `(reviewable)` suffix from the durable `jobs.state` (one extra read on the Proceed path only). This mirrors the merged `execute-issue` special-casing Proceed→"executing" and is internally consistent (the alternative — threading the reviewable bit back through `GateOutcome` or a stage-parameterized `workpad_state(stage)` — would touch the shared `GateOutcome` API used by the plan/execute paths and `run_lane_cli`). Flagged for the reviewer to confirm the CLI-side re-read is acceptable vs a shared-API change.
2. **`run_verify_via_container` re-reads the job + re-renders the workflow that `run_verify_stage` then reads/renders again.** This is a deliberate mirror of the gh-before-runtime / presence-check duplication the merged `run_execute_issue`/`run_execute_via_container`/`run_execute_stage` already have (the precondition is checked early for a clear message; `run_verify_stage` re-reads for correctness). One extra `find_job_by_issue` + one extra `workflow::load`/`render` on the agent path only. Flagged as a known, intentional small redundancy consistent with the merged codebase's pattern.
3. **`final_transition_check` sub-check (d) path-token heuristic.** (d) treats an evidence string as a path reference when it contains `.overmind/`, ends `.log`/`.json`, or starts with/contains the resolved `artifact_dir`, and takes the last whitespace-separated token as the path (handling `log: <path>` prefixes). This is the Phase-2a relaxed convention (D5: "Prose strings with no path token are NOT path-checked"); a prose evidence string that coincidentally ends in `.json`/`.log` would be path-checked. Flagged for the reviewer to confirm the heuristic is acceptable for Phase 2a vs a stricter typed-evidence schema (explicitly OUT OF #49 SCOPE per D6 — a possible future refinement).

---

## Execution-discovered plan defect

_(Any divergence found while implementing a task is recorded here — mirroring the #45/#46/#47/#48 plans — not silently changed. Each item is detailed inline at its task; this is the consolidated index. Empty at plan-authoring time; the executor appends here if the in-tree reality diverges from a transcribed signature/anchor.)_
