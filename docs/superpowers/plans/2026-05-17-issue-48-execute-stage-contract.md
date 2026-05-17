# Issue 48 — Execute stage worktree/commit/PR draft contract Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the **Execute Stage** to the single-account **Lane**. After `run-lane` (the merged #47) has created the worktree + the `.overmind/` Artifact Tree for a claimed issue, a new `execute-issue` CLI verb runs the `execute` stage **inside that same lane worktree**: the stage modifies tracked files and runs implementation-local checks when applicable, writes three **PR Draft Artifacts** under `.overmind/pr/` (`title.md`, `body.md`, `commit_message.md` — text drafts, NOT git operations) and a schema-valid `.overmind/stages/execute.json` (a `StageOutput` with `stage:"execute"`; changed-files / risk-notes carried in the existing `evidence[]` strings and the opaque `workpad_update` — NO schema change). The agent does **not** create the PR or commit/push (that is #50). The master schema-validates `execute.json` by reusing #46's `parse_stage_output` (via the reused `read_artifact`), and the reused, generalized **Execute Gate** decides the outcome purely from the artifact's `status` + Reason Code (never the provider or the container exit code). The Workpad + jobs row transition to `executing` before the runner and then to the gate outcome. A real `bollard` `ubuntu:24.04` container (#47's `LaneContainer`) is wired for agent runners (`Runner::Claude|Codex|Gemini`); the proven/CI path is a provider-agnostic **shell** `execute` stage and the slice's own opt-in functional smoke. No `StageOutput`/`StageId`/`ReasonCode`/`StageStatus` change; no migration; no new workspace dependency.

**Architecture:** No new module. The gate family is generalized in place in `plan_gate.rs`: `gate_plan` becomes a thin wrapper over a new `gate_stage(expected: StageId, o: &StageOutput) -> GateOutcome` (only Rule 1 — the `o.stage != expected` id check — is parameterized; Rules 2–5 were already generic), and a new `gate_execute(o) = gate_stage(StageId::Execute, o)` is added. A new `run_execute_stage` (mirroring `run_plan_stage`'s 6 steps exactly, but finding the `execute` `RenderedStage` by id, transitioning to `executing`, mapping `Proceed → WorkpadState::Executing` explicitly in the caller, and requiring the lane worktree to already exist) also lives in `plan_gate.rs` — the established home for the gate family. The agent-runner path for `execute` spawns #47's `LaneContainer::run_in_ubuntu("execute", rendered_command)` and persists the resulting `container_id` via a FULL `set_job_runtime` rebuilt from the durable `JobRow` (set_job_runtime is a full overwrite); #46's `LocalStageRunner` still only READS `.overmind/stages/execute.json` after the container produced it — the gate still decides from the artifact, never the provider/exit code. A new `execute-issue` CLI verb mirrors the `plan-issue` gh-before-runtime handler and requires the persisted `worktree_path` from a prior `run-lane` (loud exit 2 if absent). `run-lane` is byte-unchanged; `run_plan_stage` is unchanged except its single `human_action(&outcome)` call becomes `human_action(&outcome, "plan")`; the plan-path Workpad text is byte-identical (the `stage=="plan"` branch reproduces the original strings), proven by the existing green `orchestration_tests`. `gate_plan` becomes a behavior-preserving wrapper (its body shrinks to `gate_stage(StageId::Plan, o)`).

**Tech Stack:** Rust 2021, tokio (current-thread on the master CLI; `spawn_blocking` for git/io), `serde` + `serde_json` (the reused `parse_stage_output`), `rusqlite` via the existing `StateStore` (NO migration — `schema_version` stays 3, existing columns only), `bollard` 0.17 (#47's `LaneContainer` `ubuntu:24.04` — already a master-crate workspace dependency), `futures-util` (bollard streaming — already present), `git` shelled via `std::process::Command` in `tokio::task::spawn_blocking` (mirrors `lane.rs`/`plan_gate.rs`), `chrono`/`uuid` (timestamps/ids), `tempfile` (test fixtures), `async-trait` (the `StageRunner` trait). The execute stage talks to the filesystem (the worktree + the `.overmind/` tree) and — only on the Docker-opt-in path — to `/var/run/docker.sock` via #47's `LaneContainer`. **No new workspace dependency** (everything listed is already in `crates/master/Cargo.toml`; dev-dep `regex` already present).

**Issue:** [#48 — Phase 2a Impl 4: Execute stage worktree/commit/PR draft contract](https://github.com/Ciscodefran/overmind/issues/48) (Parent: #40; Blocked-by #46 (merged) + #47 (merged); preserves #39 umbrella invariants, `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md`, and the merged #45/#46/#47 contracts). Type AFK.

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Execute Stage", "PR Draft Artifacts", "Execute Gate" (+ relationships).

---

## HITL-significant decisions (read before implementing)

These are the controller-locked architecture decisions D1–D5. They are the contract the adversarial reviewer checks against — frozen here so the schema/contract is explicit, not an emergent property of the code. Any divergence found during execution is recorded in the "Execution-discovered plan defect" section, not silently changed. (Concerns the plan author has with any locked decision are flagged for the adversarial reviewer in the `## Locked-decision notes for review (D1–D5)` section at the end — they are NOT silently re-decided here.)

### D1 — Generalize the gate, don't duplicate

Refactor `plan_gate::gate_plan` into `pub fn gate_stage(expected: StageId, o: &StageOutput) -> GateOutcome`. Only **Rule 1** — the id check `o.stage != expected` (today hard-coded `o.stage != StageId::Plan`) — is parameterized; Rules 2–5 (blocking follow-up override, success-needs-no-error, pending/blocked code-family match, failed reports its code) are already generic and copied verbatim. Keep `pub fn gate_plan(o: &StageOutput) -> GateOutcome { gate_stage(StageId::Plan, o) }` as a thin wrapper so **EVERY existing #46 `gate_tests` (12) passes UNCHANGED** (the wrapper preserves behavior exactly — its body is the only thing that changes, from the inline rules to `gate_stage(StageId::Plan, o)`). Add `pub fn gate_execute(o: &StageOutput) -> GateOutcome { gate_stage(StageId::Execute, o) }`. `StageId::Execute` already exists (`crates/master/src/stage.rs:27`). NO change to `StageOutput`/`StageId`/`ReasonCode`/`StageStatus` — the existing 8-field contract already covers execute; changed-files / risk-notes are carried as `evidence: Vec<String>` strings and the opaque advisory `workpad_update`. `parse_stage_output` is reused AS-IS (the 8-key presence pre-pass) to schema-validate `execute.json` — it is reached through the reused `read_artifact(workdir, artifact_root, "execute")` exactly as the plan path reaches it for `plan.json`.

### D2 — No migration

`schema_version` stays at **3** (the #47 v3 max). #48 state is artifact-only: `.overmind/pr/{title.md,body.md,commit_message.md}` + `.overmind/stages/execute.json` + `.overmind/logs/execute.log`, plus the **existing** JobRow columns (`container_id` from the execute container; `worktree_path`/`branch_name`/`stage_output_path` already persisted by #47's `run_lane`). NO new column. `crates/master/src/state.rs` `MIGRATIONS` is untouched; `crates/master/tests/heartbeat_db.rs`'s `schema_version` assertions stay at 3 (unchanged — #47 already bumped them). NO `commit_sha` column (#48 does not commit — see D3).

### D3 — #48 produces DRAFT artifacts only; it does NOT git-commit/push/create-PR (that is #50)

The execute stage: modifies files in the lane worktree, runs impl-local checks when applicable, and writes `.overmind/pr/title.md`, `.overmind/pr/body.md`, `.overmind/pr/commit_message.md` (the draft commit message — a TEXT artifact, NOT a `git commit`), and `.overmind/stages/execute.json` (a `StageOutput` with `stage:"execute"`). #48 runs **NO** `git commit`, **NO** `git push`, **NO** `gh pr create`. The `.overmind/pr/` dir is already scaffolded empty by #47's `scaffold_artifact_tree` (`crates/master/src/lane.rs:294` — `for sub in ["stages", "logs", "pr"]`); #48 writes into it. The AC "produces a commit message" = a draft text file, not a git operation. For the **shell** path, writing the three drafts + `execute.json` is the stage *command's* job (provider-agnostic — exactly as #46/#47's shell smokes have the command write `plan.json`); `run_execute_stage` and the runner do NOT write them. For the **agent** path, the agent writes them inside the container. #49 reads the working-tree changes + `execute.json` + `execute.log`; #50 reads the `pr/*` drafts + `branch_name` and does the actual git add/commit/push + `gh pr create`. The artifact dir stays git-excluded by #47's per-worktree `core.excludesFile` — `.overmind/` (and therefore `.overmind/pr/`, `.overmind/stages/execute.json`) NEVER appears in `git status`; the file changes the stage makes to *tracked* files DO appear (asserted via `git status --porcelain` cleanliness for the excluded dir, the tracked-file change for the modification — never `git check-ignore`).

### D4 — New `execute-issue` CLI verb + `run_execute_stage`, mirroring `plan-issue`/`run_plan_stage`

`run-lane` (plan-only) is **UNCHANGED**. `run_execute_stage(issue_number, worktree_path, repo, default_branch, runner, store, state)` mirrors `run_plan_stage`'s 6 steps but: finds the `execute` `RenderedStage` (`workflow::render` already renders all stages — `.iter().find(|s| s.id == "execute")`); requires the lane worktree to already exist — the job's `worktree_path` must be persisted by a prior `run-lane` (loud `Err` "run `run-lane` first" if absent; mirrors `plan-issue`/`claim-issue` preconditions); transitions Workpad/job to `"executing"` / `WorkpadState::Executing` BEFORE the runner, then the gate outcome AFTER. `run_execute_stage` takes `worktree_path: &Path` (the persisted lane worktree) as its `repo_path` analogue and re-loads `OVERMIND_WORKFLOW.md` from there (the worktree contains the committed manifest, exactly as `run-lane` ran the plan stage with the worktree as `repo_path`). The `execute-issue` handler is gh-before-runtime (mirror `run_plan_issue`): resolve `GhWorkpadStore` synchronously before the tokio current-thread runtime, reuse `store.slug()` + `repo_default_branch`, presence-check the claimed job AND that its `worktree_path` is set (no worktree → exit 2 with a clear "run `run-lane` first" message — distinct from the no-claimed-job message), build a `LocalStageRunner::with_artifact_dir(worktree, resolved_dir)`. `GateOutcome::Proceed`'s hard-coded `workpad_state()=="planning"` is plan-specific: `run_execute_stage` maps `Proceed → WorkpadState::Executing` / `"executing"` **EXPLICITLY in the caller** (do NOT change `GateOutcome::workpad_state()`; `Pending`/`Blocked`/`Failed` still map via their typed states `Pending`/`Blocked`/`Failed`). `run_execute_stage`/`gate_stage`/`gate_execute` live in `plan_gate.rs` (the established home; the gate family belongs together; do NOT split modules — keep the diff focused). Exit codes mirror #46/#47: every gate outcome (proceed/pending/blocked/failed) → exit 0 with a loud stdout line; no-claimed-job → exit 2; no-worktree (run-lane not run) → exit 2; infrastructure failure → exit 1; config load failure → exit 2.

### D5 — Agent-runner execute via `LaneContainer`; proven/smoke path is shell

For `Runner::Shell` the execute stage runs the command in the worktree (#46's `LocalStageRunner` Shell arm — UNCHANGED) which, in the smoke, modifies a tracked file + writes the three PR drafts + `execute.json` (provider-agnostic, mirrors #46/#47 smokes — no real agent in CI). For agent runners (`Runner::Claude|Codex|Gemini`) #48 WIRES `LaneContainer` (the #47 seam, `run_in_ubuntu("execute", rendered_command)`, the `_stage_id` param now used for tracing only — NEVER to branch on provider for the OUTCOME) to actually spawn the agent in `ubuntu:24.04`; the resulting `container_id` is persisted via `set_job_runtime` (FULL `RuntimeFields` — rebuilt from the durable `JobRow` plus the new `container_id`; `set_job_runtime` is a full overwrite — see `crates/master/src/state.rs:493`). #46's `LocalStageRunner` agent arm still only READS `.overmind/stages/execute.json` after the container produced it — the container spawn is the new #48 wiring, the gate still decides the outcome from the artifact (never the provider/exit code). The `LaneContainer`-execute integration is unit-tested behind `OVERMIND_DOCKER_TESTS=1` (mirror #47's `docker_or_skip()` convention — an early `return` is a passing libtest skip) so CI without Docker stays green; the default unit tests + the slice48 e2e prove the pipeline with a shell `execute` stage. Scope boundary: NO Verify (#49), NO PR create/commit/push (#50), NO duplicate-dispatch guard (#51); no hard-coded stage count (find `execute` by id like #47 finds `plan` via `.find(|s| s.id == ...)`); `execute.json` + the three `pr/*` drafts are the only new artifacts #48 writes.

**Phase 2a wiring-only honest outcome (F1):** The agent-runner path is wiring-only in Phase 2a and always Fails closed. The `ubuntu:24.04` container has `auto_remove=true` and NO host bind mount (that is Phase 2c), so its `execute.json` never reaches the host worktree. #48's `execute_via_lane_container_persists_container_id_when_docker_optin` test therefore asserts `GateOutcome::Failed(ReasonCode::InvalidStageOutput)` — it proves the container_id wiring and the gate's fail-closed behavior, NOT a green agent pipeline. The proven green path is `Runner::Shell`. Test count unchanged (1 `passed` under the Docker opt-in, now correctly asserting fail-closed rather than the earlier incorrect `Proceed`).

This contract is frozen for the slice.

---

## File map

**Create:**
- `scripts/test/slice48_e2e.sh` — opt-in (`OVERMIND_E2E=1`) end-to-end smoke (mirror `slice47_e2e.sh`): a claimed issue → `run-lane` (lane worktree) → `execute-issue` → the shell `execute` stage modifies a tracked file + writes `.overmind/pr/{title,body,commit_message}.md` + `.overmind/stages/execute.json` inside the worktree → Workpad `executing`/proceed + the tracked file shows in `git status` + the 3 PR drafts exist with content + `execute.json` schema-valid & gates Proceed + artifact dir still git-excluded + durable `container_id` (None on the shell path). Asserts the no-worktree precondition (exit 2) and no-claimed-job (exit 2).

**Modify:**
- `crates/master/src/plan_gate.rs` — `gate_stage(expected, o)` generalization + `gate_plan` becomes the wrapper + `gate_execute`; `run_execute_stage` (mirror `run_plan_stage`; `executing` transitions; `Proceed → Executing` explicit; worktree-exists precondition; agent-runner `LaneContainer` wiring + full `set_job_runtime` of `container_id`); new `gate_execute` tests + `run_execute_stage` orchestration tests + the Docker-opt-in execute integration test. `run_plan_stage` is unchanged except its single `human_action(&outcome)` call becomes `human_action(&outcome, "plan")`; the plan-path Workpad text is byte-identical (the `stage=="plan"` branch reproduces the original strings), proven by the green `orchestration_tests`; the 12 #46 `gate_tests` + 11 `runner_tests` + 6 `orchestration_tests` re-run UNCHANGED.
- `crates/master/src/main.rs` — `ExecuteIssue` subcommand + `run_execute_issue` handler (gh-before-runtime; mirror `run_plan_issue`; worktree-exists precondition → exit 2).
- `CONTEXT.md` — Phase 2a domain terms (Execute Stage, PR Draft Artifacts, Execute Gate) + relationships.

**Regression net (must stay green):** `cargo test --workspace` (baseline at this worktree's branch point: **386 passed, 1 ignored, 0 failed** — confirmed by running it in this worktree; this includes the merged #45 + #46 + #47). #48 adds NO migration and NO `JobRow`/`StageOutput` shape change, so no existing constructor/fixture needs updating to compile. The `gate_plan → gate_stage` refactor is behaviour-preserving (the wrapper); the 12 existing `gate_tests` and 6 `orchestration_tests` that exercise `gate_plan`/`run_plan_stage` are re-run in Task 2/Task 3 and must be green UNCHANGED. `run_plan_stage` is a separate function from `run_execute_stage`; it is unchanged except its single `human_action(&outcome)` call becomes `human_action(&outcome, "plan")`; the plan-path Workpad text is byte-identical (the `stage=="plan"` branch reproduces the original strings), proven by the existing green `orchestration_tests`.

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are already in an isolated worktree (`.claude/worktrees/issue-48-execute-stage-contract`, branch `worktree-issue-48-execute-stage-contract`, branched fresh from `origin/main` — which **includes** the merged #45 + #46 + #47). Do **not** create a new branch.

Run: `cargo test --workspace 2>&1 | awk '/^test result: ok\./ {p+=$4; i+=$8} END {print "passed="p, "ignored="i}'`
Expected: `passed=386 ignored=1` (the regression baseline this slice must preserve; verified in this worktree at plan-authoring time by awk-summing every `^test result: ok\.` line's field 5/9).

Baseline = 386 passed / 1 ignored is the *code* test count; it is unaffected by the plan-doc commit (docs only). All per-task cumulative counts below are relative to this 386. The "1 ignored" is the pre-existing #45/#46/#47 ignored test, unchanged by this slice.

Note on the worktree-local exclude (inherited from #47, unchanged here): #47's `write_worktree_exclude` already set a genuinely per-worktree `core.excludesFile` (via `extensions.worktreeConfig=true` + `git config --worktree`, pointing at `<gitdir>/overmind-exclude`) for the resolved artifact dir. #48 writes only INTO that already-excluded `.overmind/` tree (the `pr/` drafts + `execute.json`); the tracked-file modification the execute stage makes is OUTSIDE `.overmind/` and DOES show in `git status`. Exclusion is asserted via `git status --porcelain` cleanliness (never `git check-ignore` — git 2.43 does not honor per-worktree `core.excludesFile` for `check-ignore`).

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Land the `CONTEXT.md` vocabulary so reviewers have the contract terms. No logic.

**Files:**
- Modify: `CONTEXT.md`

- [ ] **Step 1: Add the #48 domain terms**

In `CONTEXT.md`, the `**Runtime Durable Record**:` block ends at line 105 (`_Avoid_: lane state, job cache, recovery blob, runtime struct`) and the `## Relationships` heading is at line 107. Insert the following three term blocks immediately **after** line 105 and immediately **before** the blank line preceding `## Relationships` (i.e. as new term blocks in the domain-language section, after Runtime Durable Record):

```markdown

**Execute Stage**:
The Phase 2a **Stage** that runs *after* the **Plan Gate** proceeds, inside the same single-account **Lane** worktree the **Plan Stage** ran in. It modifies tracked files (and runs implementation-local checks when applicable), then writes the **PR Draft Artifacts** and a schema-valid `execute.json` **Stage Output** (`stage: "execute"`). It NEVER creates the PR or runs `git commit`/`git push` — that is the master-owned PR lifecycle (#50). The reused, generalized **Execute Gate** decides its outcome from `status` + the **Reason Code** only, never the runner provider or the container exit code.
_Avoid_: execute step, code-gen phase, build stage, commit stage

**PR Draft Artifacts**:
The three text files the **Execute Stage** writes under the **Artifact Dir**'s `pr/` directory: `title.md` (the PR title), `body.md` (the PR body), and `commit_message.md` (the draft commit message — a TEXT artifact, NOT a `git commit`). They are drafts only; #50 reads them and performs the actual `git add`/`commit`/`push` + `gh pr create`. They live inside the git-excluded **Artifact Tree** and are never committed by #48.
_Avoid_: the PR, the commit, pr metadata, git draft

**Execute Gate**:
The generalized **Plan Gate**: `gate_stage(expected, output)` validates that a **Stage Output**'s `stage` equals the expected id (Rule 1, parameterized) and applies the same Rules 2–5 the **Plan Gate** always did. `gate_plan` is now the thin `gate_stage(Plan, …)` wrapper (behaviour unchanged) and `gate_execute` is `gate_stage(Execute, …)`. The gate is the only outcome authority for the **Execute Stage**; it derives the transition only from `status` + the **Reason Code**, never the provider, the prose, or the container exit code.
_Avoid_: execute checker, second gate, verdict parser v2
```

- [ ] **Step 2: Extend the `## Relationships` section**

In `CONTEXT.md`, the `## Relationships` list currently ends at line 129 (`- A real Ubuntu (\`ubuntu:24.04\`) container backs agent runners inside the **Lane** ...`). Immediately **after** that line (before the blank line preceding `## Example Dialogue`), append:

```markdown
- After the **Plan Gate** proceeds, the master runs the **Execute Stage** inside the SAME single-account **Lane** worktree (the persisted `worktree_path` from a prior `run-lane`; absence is a loud operator error, never a silent proceed). The Execute Stage modifies tracked files and writes the **PR Draft Artifacts** + a schema-valid `execute.json`; the reused generalized **Execute Gate** (`gate_stage`/`gate_execute`) transitions the **Overmind Workpad** to `executing` and then to the gate outcome, deriving the transition only from `status` + the **Reason Code** — never the runner provider, the prose, or the container exit code.
- #48 produces DRAFT artifacts only: it NEVER runs `git commit`/`git push`/`gh pr create`. The actual PR lifecycle (reading the **PR Draft Artifacts** + `branch_name` and doing `git add`/`commit`/`push` + `gh pr create`) is the master-owned later slice (#50). Verify (#49) and the duplicate-dispatch guard (#51) are also later slices; the **Execute Stage** never hard-codes the stage count (it finds `execute` by id, exactly as the lane finds `plan`).
- For agent runners (`claude`/`codex`/`gemini`) the **Execute Stage** spawns #47's real `ubuntu:24.04` **Lane** container (`LaneContainer::run_in_ubuntu`), persisting the resulting container id in the **Runtime Durable Record** (a full `set_job_runtime` rebuilt from the durable row); the gate still decides the outcome from `execute.json`, never from the provider or the container exit code. The default tests + the slice48 smoke prove the pipeline with a provider-agnostic shell `execute` stage (the container path is opt-in-tested behind `OVERMIND_DOCKER_TESTS=1`, mirroring #47).
```

- [ ] **Step 3: Confirm no code compilation broke (docs-only change)**

Run: `cargo test -p overmind --test docs 2>&1 | tail -3`
Expected: PASS — `brainstorming_phase_1_references_verify` still green (the `docs` integration test reads `Brainstorming.md`, not `CONTEXT.md`; it confirms no code or compile broke, NOT that the CONTEXT.md prose is validated — CONTEXT.md is untested by design, consistent with #46/#47). No code changed, so the full suite is unaffected; the cumulative count stays **386**.

- [ ] **Step 4: Commit**

```bash
git add CONTEXT.md
git commit -m "$(cat <<'EOF'
Issue 48: scaffolding — domain language (Execute Stage, PR Draft Artifacts, Execute Gate)

Add the Phase 2a #48 domain terms (Execute Stage, PR Draft Artifacts,
Execute Gate) and the three relationships freezing the D1/D3/D5 contract
(generalized gate, draft-artifacts-only / no git ops, agent-runner
LaneContainer wiring). No behaviour change.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: `plan_gate` — generalize `gate_plan` → `gate_stage` + add `gate_execute`

Refactor the gate so the id check is parameterized, keep `gate_plan` as a behaviour-preserving wrapper (every #46 `gate_tests` green UNCHANGED), and add `gate_execute`. Pure functions, no I/O.

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Write the failing `gate_execute` tests**

Insert the following test fns INSIDE `mod gate_tests`, immediately before that module's closing `}` (the module is `mod gate_tests {` at `crates/master/src/plan_gate.rs:576`; its last test's closing `}` is line 745 and the module's own closing `}` is line **746** — insert right before that line-746 `}`, after the last existing `#[test]` fn — NOT at end of file; the next line 748 is `#[cfg(test)]`/749 `mod runner_tests {`, so do not insert there. The module already has `use super::*;` + `use crate::stage::{FollowUpKind, FollowUpRequest, ReasonCode, StageError, StageId, StageOutput, StageStatus};` and the `out(status, code)` helper which builds a `StageId::Plan` output — add a sibling `out_exec` helper for execute-stage outputs):

```rust
    fn out_exec(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Execute,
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
    fn gate_execute_proceeds_on_success_with_execute_stage() {
        let g = gate_execute(&out_exec(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Proceed);
    }

    #[test]
    fn gate_execute_rejects_a_plan_artifact_as_invalid_stage_output() {
        // A misrouted plan artifact fed to the execute gate is a hard
        // failure (Rule 1 with expected = Execute), never silently
        // accepted — the mirror of gate_plan rejecting an execute
        // artifact.
        let g = gate_execute(&out(StageStatus::Success, None)); // out() is StageId::Plan
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn gate_execute_pending_blocked_failed_carry_their_codes() {
        assert_eq!(
            gate_execute(&out_exec(
                StageStatus::Pending,
                Some(ReasonCode::AmbiguousRequirements)
            )),
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements)
        );
        assert_eq!(
            gate_execute(&out_exec(
                StageStatus::Blocked,
                Some(ReasonCode::RepoPolicyDenied)
            )),
            GateOutcome::Blocked(ReasonCode::RepoPolicyDenied)
        );
        assert_eq!(
            gate_execute(&out_exec(
                StageStatus::Failed,
                Some(ReasonCode::InvalidStageOutput)
            )),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }

    #[test]
    fn gate_execute_blocking_follow_up_forces_blocked_even_on_success() {
        let mut o = out_exec(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_execute(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn gate_plan_still_rejects_an_execute_artifact_unchanged() {
        // Regression pin for D1: the wrapper preserves gate_plan's
        // behaviour exactly — a misrouted execute artifact fed to
        // gate_plan is STILL Failed(invalid_stage_output).
        let g = gate_plan(&out_exec(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn gate_stage_is_id_parameterized_for_both_stages() {
        // The generalized core: a plan artifact gates clean for
        // expected=Plan and fails for expected=Execute; symmetric for an
        // execute artifact. Rules 2-5 are identical for both.
        let plan_art = out(StageStatus::Success, None);
        let exec_art = out_exec(StageStatus::Success, None);
        assert_eq!(gate_stage(StageId::Plan, &plan_art), GateOutcome::Proceed);
        assert_eq!(
            gate_stage(StageId::Execute, &plan_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
        assert_eq!(
            gate_stage(StageId::Execute, &exec_art),
            GateOutcome::Proceed
        );
        assert_eq!(
            gate_stage(StageId::Plan, &exec_art),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib plan_gate::gate_tests::gate_execute_proceeds_on_success_with_execute_stage 2>&1 | tail -20`
Expected: FAIL — compile error: cannot find function `gate_execute` / `gate_stage` in this scope.

- [ ] **Step 3: Generalize the gate**

In `crates/master/src/plan_gate.rs`, the current `gate_plan` is the `pub fn gate_plan(o: &StageOutput) -> GateOutcome { ... }` at line 76 (its doc-comment starts at line 60, the body ends at line 113 with the closing `}`). Replace the whole doc-comment + function (lines 60–113 inclusive — from `/// Pure Plan Gate: map a parsed Stage Output ...` through the closing `}` of `gate_plan`) with the generalized core + the two wrappers:

```rust
/// Pure Stage Gate: map a parsed Stage Output to a `GateOutcome`. No
/// I/O. The only decision authority for a stage. `expected` is the
/// stage id this artifact must carry (Rule 1) — the ONLY thing that
/// varies between the Plan and Execute gates; Rules 2–5 are identical.
///
/// Rules (fail closed):
/// 1. The artifact must be for `expected` (`stage == expected`); else
///    `Failed(invalid_stage_output)` — a misrouted artifact (e.g. a
///    Plan artifact fed to the Execute gate, or vice versa) is never
///    silently accepted.
/// 2. A `blocking` follow-up OR any `blocks_current_job` follow-up
///    forces `Blocked(blocking_dependency_unresolved)` regardless of
///    `status` — a blocking dependency is unresolved by definition.
/// 3. `success` requires `error == null`; else contract violation.
/// 4. `pending`/`blocked` require `error` present AND `error.code`'s
///    `kind()` to match the status family; else contract violation.
/// 5. `failed` requires `error` present; its code is reported as-is.
///
/// Any contract violation → `Failed(invalid_stage_output)`.
pub fn gate_stage(expected: StageId, o: &StageOutput) -> GateOutcome {
    // Rule 1: id-based validation (never provider-based). The ONLY
    // stage-specific rule — parameterized by `expected`.
    if o.stage != expected {
        return GateOutcome::Failed(ReasonCode::InvalidStageOutput);
    }
    // Rule 2: a blocking follow-up overrides everything.
    if o.follow_up_requests
        .iter()
        .any(|f| f.kind == crate::stage::FollowUpKind::Blocking || f.blocks_current_job)
    {
        return GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved);
    }
    match o.status {
        StageStatus::Success => {
            // Rule 3: success must carry no error.
            if o.error.is_some() {
                GateOutcome::Failed(ReasonCode::InvalidStageOutput)
            } else {
                GateOutcome::Proceed
            }
        }
        StageStatus::Pending => match &o.error {
            // Rule 4: pending requires a pending-family code.
            Some(e) if e.code.kind() == ReasonKind::Pending => GateOutcome::Pending(e.code),
            _ => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
        StageStatus::Blocked => match &o.error {
            // Rule 4: blocked requires a blocked-family code.
            Some(e) if e.code.kind() == ReasonKind::Blocked => GateOutcome::Blocked(e.code),
            _ => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
        StageStatus::Failed => match &o.error {
            // Rule 5: failed reports its own code as-is.
            Some(e) => GateOutcome::Failed(e.code),
            None => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
    }
}

/// The Plan Gate: `gate_stage` specialized to the `plan` stage. A thin
/// behaviour-preserving wrapper — every existing #46 `gate_tests` and
/// `run_plan_stage` call site is byte-for-byte identical in behaviour
/// (D1). The Plan stage's only decision authority.
pub fn gate_plan(o: &StageOutput) -> GateOutcome {
    gate_stage(StageId::Plan, o)
}

/// The Execute Gate: `gate_stage` specialized to the `execute` stage
/// (D1, Issue #48). Same Rules 2–5 as the Plan Gate; Rule 1 requires
/// the artifact to be `stage: "execute"`. The Execute stage's only
/// decision authority — never the runner provider, never the container
/// exit code.
pub fn gate_execute(o: &StageOutput) -> GateOutcome {
    gate_stage(StageId::Execute, o)
}
```

(`ReasonKind` and `StageStatus` are already imported at the top of the module via the `use crate::stage::{... ReasonKind ... StageStatus ...}` at `crates/master/src/plan_gate.rs:16`; `StageId` likewise. No new `use` is needed. The generalized `gate_stage` body is the verbatim Rules-2–5 code from the old `gate_plan` with only the Rule-1 literal `StageId::Plan` replaced by the `expected` parameter.)

- [ ] **Step 4: Run the new tests to verify they pass**

Run: `cargo test -p overmind --lib plan_gate::gate_tests 2>&1 | tail -10`
Expected: PASS — all `gate_tests` green: the **12 pre-existing #46 gate_tests UNCHANGED** (they call `gate_plan(&out(...))` which now delegates to `gate_stage(StageId::Plan, …)` — same behaviour) **+ the 6 new** (`gate_execute_proceeds_on_success_with_execute_stage`, `gate_execute_rejects_a_plan_artifact_as_invalid_stage_output`, `gate_execute_pending_blocked_failed_carry_their_codes`, `gate_execute_blocking_follow_up_forces_blocked_even_on_success`, `gate_plan_still_rejects_an_execute_artifact_unchanged`, `gate_stage_is_id_parameterized_for_both_stages`) = **18 gate_tests**.

- [ ] **Step 5: Prove the #46 runner_tests + orchestration_tests are UNCHANGED-green**

Run: `cargo test -p overmind --lib plan_gate::runner_tests plan_gate::orchestration_tests 2>&1 | tail -8`
Expected: PASS — the **11 `runner_tests`** + **6 `orchestration_tests`** all green, UNCHANGED (no test body edited; `run_plan_stage` calls `gate_plan` which is now the wrapper — behaviour identical, so `plannable_issue_proceeds_and_workpad_is_planning`, `absent_artifact_is_failed_invalid_stage_output`, `blocking_follow_up_forces_blocked_even_on_success`, etc. all pass exactly as before). This is the D1 "every #46 gate_tests/runner_tests/orchestration_tests green UNCHANGED" gate.

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace 2>&1 | awk '/^test result: ok\./ {p+=$4; i+=$8} END {print "passed="p, "ignored="i}'`
Expected: `passed=392 ignored=1` — **386 + 6 = 392** (the 6 new `gate_tests`; every existing test still passes — the `gate_plan` wrapper preserves behaviour exactly and no fixture/shape changed).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 48: plan_gate — generalize gate_plan -> gate_stage + gate_execute

Refactor gate_plan into gate_stage(expected: StageId, o) — only Rule 1
(the stage-id check) is parameterized; Rules 2-5 are the verbatim
generic code. gate_plan is now the thin gate_stage(Plan, o) wrapper
(behaviour-preserving: every #46 gate_tests/runner_tests/
orchestration_tests passes UNCHANGED). Add gate_execute =
gate_stage(Execute, o). No StageOutput/StageId/ReasonCode/StageStatus
change. +6 gate_tests (incl. a pin that the wrapper still rejects a
misrouted execute artifact and the symmetric gate_stage id test).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `plan_gate` — `run_execute_stage` (mirror `run_plan_stage`; `executing` transitions; worktree-exists precondition)

Add `run_execute_stage`, mirroring `run_plan_stage`'s 6 steps exactly but for the `execute` stage: it requires the lane worktree to already exist (the durable `worktree_path` set by a prior `run-lane`), transitions Workpad/job to `executing` before the runner, applies `gate_execute`, and maps `Proceed → WorkpadState::Executing` EXPLICITLY in the caller (the gate's `workpad_state()` is plan-specific and unchanged). The agent-runner `LaneContainer` wiring (D5) is added in Task 5; this task uses the shell path and the `FakeStageRunner` in tests.

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Write the failing orchestration tests**

Insert the following test fns INSIDE `mod orchestration_tests`, immediately before that module's closing `}` (the module is `mod orchestration_tests {` at `crates/master/src/plan_gate.rs:1018` and ends at the file's final `}` on line 1233, right after the existing `no_claimed_job_is_an_error_not_a_silent_proceed` test — NOT at end of file). The module already has `use super::*;`, `use crate::state::{JobRow, StateStore};`, `use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};`, `use std::io::Write;`, the `VALID_WF` const, the `Fx` struct + `fixture()` (which seeds a claimed `JobRow` with all-`None` runtime fields and a claimed Workpad), the `injected(status, code)` helper (builds a `StageId::Plan` output), and `workpad_json(fx)`. Add an execute-specific fixture seam + helpers (the `fixture()`'s `VALID_WF` already declares `plan`/`execute`/`verify` stages, and its seeded job has `worktree_path: None` — we set it to the repo_path to satisfy the precondition, exactly as a prior `run-lane` would have):

```rust
    /// A shell `execute` stage that modifies a tracked file AND writes
    /// the three PR drafts + a schema-valid execute.json under
    /// `.overmind/`. This is the provider-agnostic stand-in for what an
    /// agent does in the container (D3/D5): the COMMAND owns writing the
    /// artifacts; run_execute_stage/the runner never write them.
    const EXEC_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"mkdir -p .overmind/stages .overmind/pr && echo changed > tracked.txt && printf 'T' > .overmind/pr/title.md && printf 'B' > .overmind/pr/body.md && printf 'C' > .overmind/pr/commit_message.md && printf '%s' '{\\\"stage\\\":\\\"execute\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"impl done\\\",\\\"evidence\\\":[\\\"changed-files: tracked.txt\\\",\\\"risk-notes: none\\\"],\\\"next_action\\\":\\\"open PR\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}' > .overmind/stages/execute.json\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";

    /// Seed a claimed job whose worktree_path is already set (what a
    /// prior run-lane persists) plus a claimed Workpad, in `repo_path`
    /// (which doubles as the lane worktree for the test). EXEC_WF is the
    /// committed manifest. Returns (state, store, repo_path tempdir).
    async fn exec_fixture() -> (StateStore, FakeWorkpadStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), EXEC_WF).unwrap();
        std::fs::write(repo_path.join("tracked.txt"), "orig\n").unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-48".into(),
            attempt_id: "job-48-1".into(),
            issue_number: 48,
            state: "planning".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            // A prior run-lane persisted these (D4 precondition).
            worktree_path: Some(repo_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-48".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(48, "## Overmind Workpad\nplanning")
            .await
            .unwrap();
        (state, store, dir)
    }

    #[tokio::test]
    async fn execute_stage_proceeds_and_workpad_is_executing() {
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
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
        // Workpad is `executing` (NOT `planning` — Proceed maps to
        // Executing explicitly in run_execute_stage's caller-side map).
        let wp = store.find(48).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "executing");
        assert_eq!(v["stage"], "execute");
        assert!(v.get("reason").is_none(), "no reason on a clean proceed");
        // Durable jobs row advanced to executing on the execute stage.
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(row.state, "executing");
        assert_eq!(row.stage, "execute");
        // The execute stage modified a TRACKED file + wrote the 3 PR
        // drafts + execute.json (the COMMAND's job, D3).
        assert_eq!(
            std::fs::read_to_string(wt.join("tracked.txt")).unwrap(),
            "changed\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join(".overmind/pr/title.md")).unwrap(),
            "T"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join(".overmind/pr/body.md")).unwrap(),
            "B"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join(".overmind/pr/commit_message.md")).unwrap(),
            "C"
        );
        assert!(wt.join(".overmind/stages/execute.json").is_file());
        // container_id stays None on the shell path (D5).
        assert_eq!(row.container_id, None);
    }

    #[tokio::test]
    async fn execute_stage_requires_a_prior_run_lane_worktree() {
        // D4 precondition: a claimed job whose worktree_path is NULL
        // (run-lane never ran) -> loud Err, no executing transition.
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), EXEC_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-48".into(),
            attempt_id: "job-48-1".into(),
            issue_number: 48,
            state: "planning".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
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
        let res = run_execute_stage(
            48,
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
            "execute without a prior run-lane worktree must fail loudly"
        );
        let msg = format!("{:#}", res.unwrap_err());
        assert!(
            msg.contains("run-lane") || msg.contains("worktree"),
            "error must point at the missing lane worktree: {msg}"
        );
        // No executing transition happened (the precondition is checked
        // BEFORE any state mutation).
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(row.state, "planning", "no premature transition");
    }

    #[tokio::test]
    async fn execute_stage_no_claimed_job_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), EXEC_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = LocalStageRunner::new(repo_path.clone());
        let res = run_execute_stage(
            777,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "executing an unclaimed issue must fail loudly");
        assert!(store.find(777).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn execute_stage_missing_execute_json_is_failed_no_pr_side_effects() {
        // D3 negative: the execute command writes NOTHING (no
        // execute.json, no pr drafts). The gate fails closed
        // (Failed/invalid_stage_output); the Workpad/job are `failed`;
        // NO pr drafts exist; #48 ran no git ops.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        // Overwrite the manifest with an execute stage that does nothing.
        let noop_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"true\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), noop_wf).unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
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
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
        let wp = store.find(48).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "failed");
        assert_eq!(v["reason"], "invalid_stage_output");
        // NO PR side-effects: the pr/ drafts were never written and no
        // git commit/branch happened (#48 writes no git state).
        assert!(!wt.join(".overmind/pr/title.md").exists());
        assert!(!wt.join(".overmind/pr/body.md").exists());
        assert!(!wt.join(".overmind/pr/commit_message.md").exists());
        assert!(!wt.join(".overmind/stages/execute.json").exists());
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests::execute_stage_proceeds_and_workpad_is_executing 2>&1 | tail -20`
Expected: FAIL — compile error: cannot find function `run_execute_stage` in this scope.

- [ ] **Step 3: Add `run_execute_stage`** (also parameterizes `human_action` and updates `run_plan_stage`'s call site — **F2**)

**3a. Replace `human_action` with the stage-parameterized version.**

In `crates/master/src/plan_gate.rs`, replace the existing `human_action` function (lines 378–395, `fn human_action(g: &GateOutcome) -> String { … }`) with:

```rust
/// A short human action line for the Workpad summary on a non-proceed
/// outcome. Derived only from the typed reason code (never from prose).
/// `stage` is the stage id string ("plan", "execute", …) used to
/// parameterize the Failed arm's log reference. The Proceed arm for
/// `stage=="plan"` is byte-identical to the original string (preserving
/// the existing green `orchestration_tests`).
fn human_action(g: &GateOutcome, stage: &str) -> String {
    match g {
        GateOutcome::Proceed => {
            if stage == "plan" {
                "Plan accepted; advancing toward Execute.".to_string()
            } else {
                format!("{stage} stage accepted; advancing.")
            }
        }
        GateOutcome::Pending(c) => {
            if stage == "plan" {
                format!(
                    "Human decision required (reason `{}`): resolve and re-run the plan stage.",
                    c.as_str()
                )
            } else {
                format!(
                    "Human decision required (reason `{}`): resolve and re-run the {stage} stage.",
                    c.as_str()
                )
            }
        }
        GateOutcome::Blocked(c) => format!(
            "Blocked (reason `{}`): resolve the blocking condition before this issue can proceed.",
            c.as_str()
        ),
        GateOutcome::Failed(c) => {
            if stage == "plan" {
                format!(
                    "Plan stage produced no valid Stage Output (reason `{}`): inspect .overmind/logs/plan.log.",
                    c.as_str()
                )
            } else {
                format!(
                    "{stage} stage produced no valid Stage Output (reason `{}`): inspect .overmind/logs/{stage}.log.",
                    c.as_str()
                )
            }
        }
    }
}
```

The `stage=="plan"` branches of Proceed, Pending, and Failed reproduce the exact original strings from the real `plan_gate.rs` (`"Plan accepted; advancing toward Execute."`, `"Human decision required (reason \`{}\`): resolve and re-run the plan stage."`, and `"Plan stage produced no valid Stage Output (reason \`{}\`): inspect .overmind/logs/plan.log."`) so the existing green `orchestration_tests` stay byte-identical on the plan path. Pending is `stage`-parameterized for the same reason Proceed/Failed are (F2): a `run_execute_stage` Pending outcome must not emit a "re-run the **plan** stage" message. `Blocked` is intentionally stage-neutral ("resolve the blocking condition before this issue can proceed.") and is NOT branched.

> **Execution-discovered plan defect (Task 3, fixed):** the original 3a code block parameterized only the Proceed and Failed arms of `human_action`, leaving the Pending arm hard-coding "re-run the **plan** stage". Reached via `run_execute_stage` (`gate_execute` → `Pending`), this emits a misleading plan-flavoured operator message on the execute path — the exact class of bug adversarial-fix **F2** targeted; F2's plan implementation was incomplete. Fixed in commit `f6ed082` (separate follow-through commit after the Task 3 commit `a0719ac`): the Pending arm is now `stage`-branched identically to Proceed/Failed (plan path byte-identical → `orchestration_tests` stay green; non-plan path says "re-run the `{stage}` stage"). This 3a block is the corrected, in-sync version.

**3b. Update `run_plan_stage`'s `human_action` call site.**

In `crates/master/src/plan_gate.rs`, in `run_plan_stage`'s body (around line 568), change:

```rust
        (code, offending, human_action(&outcome))
```

to:

```rust
        (code, offending, human_action(&outcome, "plan"))
```

This is the only change to `run_plan_stage`'s body. The plan-path Workpad text is byte-identical (the `stage=="plan"` branch reproduces the original strings), proven by the existing green `orchestration_tests`.

**3c. Add `run_execute_stage`.**

In `crates/master/src/plan_gate.rs`, immediately AFTER `run_plan_stage`'s closing `}` (the function is `pub async fn run_plan_stage(...)` at line 476; its body's closing `}` is line **573**, line 574 is blank, line 575 is `#[cfg(test)]`, line 576 is `mod gate_tests {`) and BEFORE the line-575 `#[cfg(test)]` attribute (insert into the blank line 574 region — after `run_plan_stage`'s `}`, before `#[cfg(test)]`), insert:

```rust
/// Run the Execute stage for a previously-claimed issue whose lane
/// worktree already exists, and apply the Execute Gate. Mirrors
/// `run_plan_stage`'s 6 steps; the differences are all D4-mandated:
///
/// - The lane worktree MUST already exist: the durable `JobRow`'s
///   `worktree_path` must be set by a prior `run-lane`. Absence is a
///   loud `Err` (the caller maps it to a "run `run-lane` first" exit 2),
///   never a silent proceed — mirrors `run_plan_stage` requiring a
///   claimed job. `worktree_path` IS the `repo_path` analogue (the
///   worktree holds the committed `OVERMIND_WORKFLOW.md`, exactly as
///   `run-lane` ran the plan stage with the worktree as `repo_path`).
/// - The `execute` `RenderedStage` is found by id (`.find(|s| s.id ==
///   "execute")`) — the stage count is never hard-coded.
/// - The Workpad + jobs row transition to `executing` BEFORE the runner.
/// - `gate_execute` (= `gate_stage(StageId::Execute, …)`) decides the
///   outcome from the artifact's `status` + Reason Code only.
/// - `GateOutcome::workpad_state()` is plan-specific (`Proceed →
///   "planning"`), so `Proceed` is mapped to `WorkpadState::Executing`
///   / `"executing"` EXPLICITLY here; Pending/Blocked/Failed map to
///   their own states. `workpad_state()` itself is NOT changed.
///
/// #48 produces DRAFT artifacts only — it runs NO `git commit`/`push`/
/// `gh pr create`. Writing the pr drafts + `execute.json` is the stage
/// command's / agent's job (D3); this function never writes them.
///
/// `repo`/`default_branch` are the caller-resolved gh values (mirrors
/// `run_plan_stage`); they are threaded into `RenderVars` so a
/// `{{ repo }}` execute template re-renders to the SAME real slug.
///
/// Returns the `GateOutcome`. `Err` is genuine infrastructure failure
/// (no claimed job, no lane worktree, workflow regression, gh/sqlite/
/// io).
#[allow(clippy::too_many_arguments)]
pub async fn run_execute_stage(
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
        format!(
            "issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first"
        )
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_worktree).is_dir(),
        "the persisted lane worktree {persisted_worktree} does not exist; \
         run `run-lane {issue_number}` first"
    );

    // 2. Re-load + re-render the manifest from the worktree (it holds
    //    the committed OVERMIND_WORKFLOW.md). RenderVars are rebuilt
    //    from the durable row + the caller-resolved slug/branch so the
    //    execute stage renders identically to claim time.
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
    // it was never persisted, so the execute stage renders against the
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
    let execute_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "execute")
        .with_context(|| "rendered workflow has no `execute` stage (invariant)")?;

    // 3. Transition to executing (the stage is about to run).
    state
        .set_job_state(&job.job_id, "executing", "execute", &now())
        .await
        .context("advancing job to executing")?;
    write_workpad(store, &job, WorkpadState::Executing, "execute", None).await?;

    // 4. Run the execute stage via the provider-agnostic runner. For a
    //    shell stage the command writes the pr drafts + execute.json;
    //    for an agent runner the runner reads execute.json (the
    //    LaneContainer spawn is wired in by the execute-issue handler /
    //    Task 5 — the gate still decides from the artifact).
    let output = runner
        .run_stage("execute", execute_stage)
        .await
        .context("running the execute stage")?;

    // 5. The gate decides — purely on status + Reason Code + the
    //    blocking-follow-up override (never the provider/exit code).
    let outcome = gate_execute(&output);
    // D4: Proceed is execute-specific -> Executing (NOT the plan-gate's
    // hard-coded "planning"); Pending/Blocked/Failed map to their own
    // states. `GateOutcome::workpad_state()` is left unchanged.
    let (wp_state, job_state) = match outcome {
        GateOutcome::Proceed => (WorkpadState::Executing, "executing"),
        GateOutcome::Pending(_) => (WorkpadState::Pending, "pending"),
        GateOutcome::Blocked(_) => (WorkpadState::Blocked, "blocked"),
        GateOutcome::Failed(_) => (WorkpadState::Failed, "failed"),
    };
    state
        .set_job_state(&job.job_id, job_state, "execute", &now())
        .await
        .with_context(|| format!("transitioning job to {job_state}"))?;
    let reason = outcome.reason().map(|code| {
        let offending = output
            .error
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| output.summary.clone());
        (code, offending, human_action(&outcome, "execute"))
    });
    write_workpad(store, &job, wp_state, "execute", reason).await?;

    Ok(outcome)
}
```

(All symbols are already in scope in this module: `Path` via `use std::path::{Path, PathBuf};` at line 117; `Context`/`Result`/`anyhow` via line 116; `workflow`/`RenderVars`/`WorkflowError` via `use crate::workflow::{self, RenderVars, WorkflowError};` at line 365; `StateStore` via line 364; `WorkpadState`/`WorkpadStore`/`write_workpad`/`human_action`/`now` are in this module; `StageRunner`/`GateOutcome`/`gate_execute` are in this module.)

- [ ] **Step 4: Run the new tests to verify they pass**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests 2>&1 | tail -10`
Expected: PASS — the **6 pre-existing #46 orchestration_tests UNCHANGED** + the **4 new** (`execute_stage_proceeds_and_workpad_is_executing`, `execute_stage_requires_a_prior_run_lane_worktree`, `execute_stage_no_claimed_job_is_an_error`, `execute_stage_missing_execute_json_is_failed_no_pr_side_effects`) = **10 orchestration_tests**.

- [ ] **Step 5: Prove `run_plan_stage` behaviour is preserved**

Run: `cargo test -p overmind --lib plan_gate::runner_tests plan_gate::orchestration_tests 2>&1 | tail -6`
Expected: `21 passed` across the two modules — the **11 `runner_tests`** (UNCHANGED-green) + **10 `orchestration_tests`** (the **6 pre-existing #46** UNCHANGED-green + the **4 new** from Step 1 of this task). _(Plan-author note, corrected during execution: an earlier draft said `17 passed` — that was the pre-Task-3 count and is internally inconsistent with Step 1 of this same task adding 4 orchestration_tests; the proof of preservation is the 11 runner_tests + 6 pre-existing orchestration_tests staying green, which holds at 21.)_ These tests exercise `run_plan_stage` end-to-end; their green state is the proof that `run_plan_stage`'s behaviour is preserved. The only intentional change to `run_plan_stage` is the one-line `human_action(&outcome, "plan")` arg (F2); the plan-path Workpad text is byte-identical (the `stage=="plan"` branch reproduces the original strings) — verified by these same green `orchestration_tests`. No grep of the diff is used as proof (a grep would miss semantic regressions; a passing test suite cannot).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace 2>&1 | awk '/^test result: ok\./ {p+=$4; i+=$8} END {print "passed="p, "ignored="i}'`
Expected: `passed=396 ignored=1` — **392 + 4 = 396** (the 4 new `orchestration_tests`; everything else unchanged-green).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 48: plan_gate — run_execute_stage (mirror run_plan_stage; executing)

run_execute_stage mirrors run_plan_stage's 6 steps but: requires the
persisted lane worktree (D4 precondition -> loud Err before any state
mutation if run-lane wasn't run), finds the `execute` RenderedStage by
id, transitions Workpad/job to `executing` before the runner, applies
gate_execute, and maps Proceed -> WorkpadState::Executing EXPLICITLY in
the caller (GateOutcome::workpad_state() is left unchanged — it is
plan-specific). #48 writes NO git state; the shell command / agent owns
the pr drafts + execute.json. human_action parameterized (F2):
run_plan_stage unchanged except human_action(&outcome, "plan") —
plan-path text byte-identical. +4 orchestration_tests (proceed/
executing, no-worktree precondition, no-claimed-job, missing-
execute.json -> Failed + no pr side-effects).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: Pin the PR-draft-artifact contract (D3) end-to-end through the reused runner

No new production code: this task pins, via tests, that the **stage command** (not `run_execute_stage`, not the runner) is responsible for writing the three `.overmind/pr/*.md` drafts + `execute.json`, that an execute stage producing them gates `Proceed` and the drafts persist, and that the reused `parse_stage_output` (via the reused `read_artifact`) is what schema-validates `execute.json` (AC5). It also pins that the artifact dir stays git-excluded (inherited from #47) while the tracked-file change is visible.

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Write the pinning tests**

Insert the following test fns INSIDE `mod orchestration_tests`, immediately before that module's closing `}` (right after the Task-3 `execute_stage_missing_execute_json_is_failed_no_pr_side_effects` test):

```rust
    #[tokio::test]
    async fn execute_json_is_schema_validated_via_reused_parse_stage_output() {
        // AC5: master schema-validates execute.json before advancing.
        // The reused read_artifact -> parse_stage_output is the single
        // validator. A syntactically-broken execute.json (extra unknown
        // top-level key) must gate Failed/invalid_stage_output even
        // though the file exists and the command exited 0.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        // execute command writes an execute.json with an UNKNOWN extra
        // field -> parse_stage_output (deny_unknown_fields) rejects it.
        let bad_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"mkdir -p .overmind/stages && printf '%s' '{\\\"stage\\\":\\\"execute\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"x\\\",\\\"evidence\\\":[],\\\"next_action\\\":\\\"n\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null,\\\"sneaky\\\":1}' > .overmind/stages/execute.json\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), bad_wf).unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(
            g,
            GateOutcome::Failed(ReasonCode::InvalidStageOutput),
            "an unknown top-level key is rejected by the reused parse_stage_output"
        );
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
    }

    #[tokio::test]
    async fn execute_stage_misrouted_plan_artifact_is_failed() {
        // The execute command writes a VALID StageOutput but with
        // stage:"plan" -> gate_execute Rule 1 (expected=Execute) rejects
        // it as invalid_stage_output. No PR proceed on a misrouted
        // artifact.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        let wrong = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"mkdir -p .overmind/stages && printf '%s' '{\\\"stage\\\":\\\"plan\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"x\\\",\\\"evidence\\\":[],\\\"next_action\\\":\\\"n\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}' > .overmind/stages/execute.json\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), wrong).unwrap();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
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
    }

    #[tokio::test]
    async fn execute_stage_carries_changed_files_and_risk_in_evidence_no_schema_change() {
        // AC3 / D1: changed-files + risk-notes ride in the EXISTING
        // evidence[] strings (and the opaque workpad_update) — NO
        // StageOutput schema change. The proceed path's parsed output
        // round-trips them through the reused parser.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        let runner = LocalStageRunner::with_artifact_dir(wt.clone(), ".overmind");
        let g = run_execute_stage(
            48,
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
        // Re-parse the persisted execute.json with the SAME public
        // parser the gate path uses (AC5 single validator) and assert
        // the changed-files/risk-notes evidence survived round-trip.
        let txt =
            std::fs::read_to_string(wt.join(".overmind/stages/execute.json")).unwrap();
        let parsed = crate::stage::parse_stage_output(&txt).expect("schema-valid");
        assert_eq!(parsed.stage, crate::stage::StageId::Execute);
        assert!(parsed
            .evidence
            .iter()
            .any(|e| e.contains("changed-files: tracked.txt")));
        assert!(parsed.evidence.iter().any(|e| e.contains("risk-notes")));
    }

    #[tokio::test]
    async fn execute_artifact_dir_stays_git_excluded_tracked_change_visible() {
        // D3: the pr drafts + execute.json live under the #47-excluded
        // .overmind/ tree and never appear in `git status`; the tracked
        // file the execute stage modified DOES. Build a real git repo +
        // worktree so the #47 per-worktree exclude is in effect.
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
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), EXEC_WF).unwrap();
        std::fs::write(repo.join("tracked.txt"), "orig\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        // Create the lane worktree + #47 exclude exactly as run-lane
        // would, reusing the merged lane helpers.
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 48, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-48".into(),
            attempt_id: "job-48-1".into(),
            issue_number: 48,
            state: "planning".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-48".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(48, "## Overmind Workpad\nplanning")
            .await
            .unwrap();
        let runner =
            LocalStageRunner::with_artifact_dir(lane.worktree_path.clone(), ".overmind");
        let g = run_execute_stage(
            48,
            &lane.worktree_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        let porcelain = String::from_utf8_lossy(
            &Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(&lane.worktree_path)
                .output()
                .unwrap()
                .stdout,
        )
        .to_string();
        // The .overmind/ tree (pr drafts + execute.json) is excluded.
        assert!(
            !porcelain.contains(".overmind"),
            "artifact dir must stay git-excluded (status clean for it): {porcelain:?}"
        );
        // The tracked file the execute stage modified IS visible.
        assert!(
            porcelain.contains("tracked.txt"),
            "the tracked-file modification must show in git status: {porcelain:?}"
        );
        // The drafts really exist on disk (just git-excluded).
        assert!(lane.worktree_path.join(".overmind/pr/title.md").is_file());
        assert!(lane.worktree_path.join(".overmind/pr/body.md").is_file());
        assert!(lane
            .worktree_path
            .join(".overmind/pr/commit_message.md")
            .is_file());
        assert!(lane
            .worktree_path
            .join(".overmind/stages/execute.json")
            .is_file());
    }
```

- [ ] **Step 2: Run the tests to verify they pass (no production change needed)**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests 2>&1 | tail -10`
Expected: PASS — these 4 tests pass against the Task-3 `run_execute_stage` with NO new production code (they pin the existing D3 contract: the command writes the artifacts, the reused `parse_stage_output`/`read_artifact` validates `execute.json`, the #47 exclude keeps `.overmind/` out of `git status` while the tracked-file change shows). `orchestration_tests` is now **6 (#46) + 4 (Task 3) + 4 (Task 4) = 14**. If any FAIL it is a real defect in Task 3 — fix Task 3, do not weaken the pin.

- [ ] **Step 3: Full suite still green**

Run: `cargo test --workspace 2>&1 | awk '/^test result: ok\./ {p+=$4; i+=$8} END {print "passed="p, "ignored="i}'`
Expected: `passed=400 ignored=1` — **396 + 4 = 400** (the 4 new pinning `orchestration_tests`).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 48: plan_gate — pin the PR-draft-artifact + execute.json contract (D3/AC5)

+4 orchestration_tests pinning, with NO new production code: (1) the
reused parse_stage_output (via read_artifact) is the single execute.json
schema validator — an unknown top-level key gates Failed; (2) a
misrouted plan artifact fed to the execute stage is Failed
(gate_execute Rule 1); (3) changed-files + risk-notes ride in the
EXISTING evidence[] strings, NO StageOutput schema change, round-tripped
through the public parser; (4) over a real #47-excluded worktree the pr
drafts + execute.json stay out of `git status` while the tracked-file
modification IS visible.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: `plan_gate`/`lane` — wire `LaneContainer` for the agent-runner execute path (D5, Docker-opt-in tested)

Add a thin agent-runner execute path that spawns #47's `LaneContainer::run_in_ubuntu("execute", rendered_command)` then reads `execute.json` (provider-agnostic — never branches on Claude/Codex/Gemini for the OUTCOME), and persists the resulting `container_id` via a FULL `set_job_runtime` rebuilt from the durable `JobRow`. The shell path is unaffected. The integration is unit-tested behind `OVERMIND_DOCKER_TESTS=1` only.

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Write the failing Docker-opt-in test + the shell-path-unaffected test**

Insert the following INSIDE `mod orchestration_tests`, immediately before that module's closing `}` (right after the Task-4 `execute_artifact_dir_stays_git_excluded_tracked_change_visible` test). The module already imports what is needed; add the `docker_or_skip` helper (mirrors `lane::lane_tests`'s `docker_or_skip` at `crates/master/src/lane.rs:911`):

```rust
    /// Mirrors #47's `lane_tests::docker_or_skip` / `docker.rs`'s
    /// `OVERMIND_DOCKER_TESTS` env-gate convention (an early `return` is
    /// a passing libtest skip): CI/local without Docker stays green; opt
    /// in with OVERMIND_DOCKER_TESTS=1.
    fn docker_or_skip() -> bool {
        std::env::var("OVERMIND_DOCKER_TESTS").is_ok()
    }

    #[tokio::test]
    async fn execute_via_lane_container_persists_container_id_when_docker_optin() {
        if !docker_or_skip() {
            eprintln!(
                "execute_via_lane_container_persists_container_id_when_docker_optin: \
                 skipped (set OVERMIND_DOCKER_TESTS=1 to run)"
            );
            return;
        }
        // The execute stage's agent command, run inside ubuntu:24.04 via
        // #47's LaneContainer. Phase 2a: the ubuntu:24.04 lane container
        // has auto_remove=true and NO host bind mount (that is Phase 2c).
        // The agent command's execute.json never reaches the host worktree,
        // so the gate Fails closed (invalid_stage_output). This test pins
        // the container_id wiring + the honest fail-closed outcome — NOT
        // a green pipeline.
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        // An "agent" runner stage whose rendered command an agent would
        // run; here we run it via LaneContainer (the D5 seam). EXEC_WF's
        // execute stage is `shell`; override with a `claude` runner +
        // the same artifact-producing command so run_execute_via_container
        // takes the agent arm.
        let agent_wf = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"mkdir -p .overmind/stages .overmind/pr && echo changed > tracked.txt && printf 'T' > .overmind/pr/title.md && printf 'B' > .overmind/pr/body.md && printf 'C' > .overmind/pr/commit_message.md && printf '%s' '{\\\"stage\\\":\\\"execute\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"done\\\",\\\"evidence\\\":[],\\\"next_action\\\":\\\"n\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}'\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";
        std::fs::write(wt.join("OVERMIND_WORKFLOW.md"), agent_wf).unwrap();
        let g = run_execute_via_container(
            48,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &store,
            &state,
        )
        .await
        .expect("LaneContainer execute infra ok");
        // Phase 2a: the ubuntu:24.04 lane container has auto_remove=true and NO host bind mount (that is Phase 2c). The agent command's execute.json never reaches the host worktree, so the gate Fails closed (invalid_stage_output). This test pins the container_id wiring + the honest fail-closed outcome — NOT a green pipeline.
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        // The container_id was persisted FULL (rebuilt from the JobRow:
        // worktree_path/branch_name/stage_output_path preserved, NOT
        // cleared to NULL — set_job_runtime is a full overwrite).
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert!(
            row.container_id.as_deref().map(|s| !s.is_empty()).unwrap_or(false),
            "container_id persisted from the LaneContainer run"
        );
        assert!(
            row.worktree_path.is_some(),
            "the rebuilt RuntimeFields preserved worktree_path (full overwrite, not partial)"
        );
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref()),
            "the rebuilt RuntimeFields preserved worktree_path (full overwrite, not partial)"
        );
        assert_eq!(row.branch_name.as_deref(), Some("overmind/issue-48"));
    }

    #[tokio::test]
    async fn shell_execute_path_persists_no_container_id() {
        // D5: the shell path is unaffected by the agent wiring —
        // container_id stays None (re-pin of the Task-3 assertion at the
        // run_execute_via_container boundary).
        let (state, store, dir) = exec_fixture().await;
        let wt = dir.path().to_path_buf();
        let g = run_execute_via_container(
            48,
            &wt,
            "Ciscodefran/overmind",
            "main",
            &store,
            &state,
        )
        .await
        .expect("infra ok");
        assert_eq!(g, GateOutcome::Proceed);
        let row = state.find_job_by_issue(48).await.unwrap().unwrap();
        assert_eq!(
            row.container_id, None,
            "the shell execute path spawns no container"
        );
        // The rebuilt RuntimeFields preserved the #47-persisted fields.
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref())
        );
        assert_eq!(row.stage_output_path.as_deref(), Some(".overmind/stages"));
    }
```

- [ ] **Step 2: Run the shell-path test to verify it fails**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests::shell_execute_path_persists_no_container_id 2>&1 | tail -20`
Expected: FAIL — compile error: cannot find function `run_execute_via_container` in this scope.

- [ ] **Step 3: Add `run_execute_via_container`**

In `crates/master/src/plan_gate.rs`, immediately AFTER `run_execute_stage`'s closing `}` (added in Task 3) and BEFORE the `#[cfg(test)]` on the `mod gate_tests` block, insert:

```rust
/// Run the Execute stage choosing the runner from the stage's declared
/// Runner (D5). A shell execute stage runs via #46's LocalStageRunner in
/// the worktree (the command writes the pr drafts + execute.json —
/// UNCHANGED #46 behaviour). An agent runner (claude/codex/gemini) spawns
/// #47's real ubuntu:24.04 LaneContainer (run_in_ubuntu("execute",
/// rendered_command)) which produces those artifacts; then the SAME
/// LocalStageRunner agent arm only READS execute.json (the
/// #46-documented boundary) and the gate decides the outcome from the
/// artifact — NEVER from the provider or the container exit code.
///
/// On the agent path the resulting `container_id` is persisted via a
/// FULL `set_job_runtime` rebuilt from the durable `JobRow`: the
/// #47-persisted `worktree_path`/`branch_name`/`stage_output_path`/
/// `pr_number`/`pr_url` are carried forward unchanged and
/// `last_heartbeat_at` is refreshed to `now()`; only `container_id`
/// is added. `set_job_runtime` is a full overwrite, so a partial
/// would NULL the lane's fields; we rebuild the complete set.
/// On the shell path no container is spawned and `container_id` stays
/// whatever it was (NULL after #47).
///
/// This is the `execute-issue` handler's entry point. It does NOT run
/// any git operation (D3: #48 is draft-only).
pub async fn run_execute_via_container(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // Resolve the claimed job + the lane worktree precondition + the
    // execute stage's declared runner up front (loud Err on absence —
    // mirrors run_execute_stage; no premature state mutation).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;
    let persisted_worktree = job.worktree_path.clone().with_context(|| {
        format!(
            "issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first"
        )
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_worktree).is_dir(),
        "the persisted lane worktree {persisted_worktree} does not exist; \
         run `run-lane {issue_number}` first"
    );
    let workflow_path = worktree_path.join("OVERMIND_WORKFLOW.md");
    let loaded = workflow::load(&workflow_path)
        .map_err(|e| anyhow::anyhow!("loading workflow for execute: {}", e.detail()))?;
    let artifact_dir = loaded.manifest.artifact_dir_resolved().to_string();
    let vars = RenderVars {
        issue_number,
        repo: repo.to_string(),
        default_branch: default_branch.to_string(),
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        workflow_hash: job.workflow_hash.clone(),
        // Durable JobRow.branch_name is the source of truth (see
        // run_execute_stage); reconstruct only if it was never persisted.
        branch_name: job
            .branch_name
            .clone()
            .unwrap_or_else(|| format!("overmind/issue-{issue_number}")),
    };
    let rendered = workflow::render(&loaded, &vars)
        .map_err(|e| anyhow::anyhow!("workflow regressed since claim: {}", e.detail()))?;
    let exec_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "execute")
        .with_context(|| "rendered workflow has no `execute` stage (invariant)")?;

    // D5: for an agent runner, spawn #47's LaneContainer to actually
    // produce the artifacts inside ubuntu:24.04, persist the
    // container_id FULL (rebuilt from the JobRow), THEN run the standard
    // run_execute_stage whose agent arm only READS execute.json (the
    // gate still decides from the artifact). For a shell runner there is
    // no container — run_execute_stage runs the command directly.
    if matches!(
        exec_stage.runner,
        Runner::Claude | Runner::Codex | Runner::Gemini
    ) {
        let command = exec_stage.rendered.clone().unwrap_or_default();
        // `_stage_id` is for tracing only — NEVER a provider branch for
        // the OUTCOME (D5). The container runs the agent's rendered
        // command in the worktree-equivalent; in production the
        // worktree is bind-mounted (Phase 2c) — Phase 2a proves the
        // wiring + the durable container_id.
        let lc = crate::lane::LaneContainer::connect()
            .context("connecting to Docker for the execute LaneContainer")?;
        let run = lc
            .run_in_ubuntu("execute", &command)
            .await
            .context("spawning the execute LaneContainer")?;
        // FULL set_job_runtime rebuilt from the durable JobRow: the #47
        // fields are carried forward UNCHANGED, only container_id is
        // added. A partial would NULL worktree_path/branch_name etc.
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
            .context("persisting the execute container_id (full RuntimeFields)")?;
    }

    // Either way the SAME run_execute_stage applies (its shell arm runs
    // the command; its agent arm only READS execute.json — the
    // #46-documented LocalStageRunner boundary). The gate decides the
    // outcome from execute.json, never the provider/exit code.
    let runner = LocalStageRunner::with_artifact_dir(worktree_path.to_path_buf(), &artifact_dir);
    run_execute_stage(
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

(`crate::lane::LaneContainer` is the merged #47 type at `crates/master/src/lane.rs:446` with `connect() -> Result<Self>` (line 453) and `run_in_ubuntu(&self, _stage_id: &str, command: &str) -> Result<LaneContainerOutcome>` (line 486); `LaneContainerOutcome{container_id: String, exit_code: i64}` at line 433. `crate::state::RuntimeFields` is the merged #47 struct at `crates/master/src/state.rs:131` (7 `Option<String>` fields); `set_job_runtime(&str, &RuntimeFields)` at line 493 is a full overwrite. `Runner` is imported via `use crate::workflow::{RenderedStage, Runner};` at `crates/master/src/plan_gate.rs:115`. No new `use` is needed. There is NO import cycle: `lane.rs` already does `use crate::plan_gate::{run_plan_stage, GateOutcome, LocalStageRunner};` and `plan_gate.rs` referencing `crate::lane::LaneContainer` by full path is a sibling reference within the same crate — Rust resolves both at the crate level, no cycle.)

> **Execution-discovered plan defects (Task 5, fixed):** two issues in the original Step 3 doc-comment were found during execution and the doc-comment above is the corrected, in-sync version: **(1)** the original doc-comment opened with backtick-prefixed continuation lines (`` /// `Runner` (D5)… ``) that clippy's `doc_lazy_continuation` lint (run under the Step 5 `-D warnings` gate) reads as a malformed list item — the same lint that bit #46 Task 3. The first paragraph was reworded to plain prose (no leading backtick/list token; all semantic claims preserved). **(2)** the original second paragraph listed `last_heartbeat_at` among the fields "carried forward unchanged", but the Step 3 code (correctly, per the `set_job_runtime` full-overwrite contract) sets `last_heartbeat_at: Some(now())` and also carries `pr_number`/`pr_url`. The prose now accurately says `worktree_path`/`branch_name`/`stage_output_path`/`pr_number`/`pr_url` are carried forward unchanged while `last_heartbeat_at` is refreshed to `now()`. Both were committed as follow-through on top of the Task 5 commit `51742ae` (doc-only fix `313187a`); behaviour is unchanged and pinned by `shell_execute_path_persists_no_container_id` + the Docker-opt-in test.

- [ ] **Step 4: Run the shell-path test to verify it passes**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests::shell_execute_path_persists_no_container_id 2>&1 | tail -8`
Expected: PASS — the shell execute stage runs via the standard `run_execute_stage` (the `matches!` agent guard is false for `Runner::Shell`), `container_id` stays `None`, and the rebuilt-from-JobRow path is NOT taken (shell). The Docker-opt-in test `execute_via_lane_container_persists_container_id_when_docker_optin` self-skips (passing) when `OVERMIND_DOCKER_TESTS` is unset.

- [ ] **Step 5: fmt + clippy hard gate (last code task before the smoke)**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `cargo fmt --all` produces no diff on the hand-written literal code (it was authored fmt-clean: 4-space indent, `&Path` not `&PathBuf` in signatures, `with_context(|| ...)` closures, no trailing whitespace; if `fmt` rewrites anything it is whitespace-only and is committed in this task). `clippy` is clean with `-D warnings`: `run_execute_stage` (7 args) carries `#[allow(clippy::too_many_arguments)]` exactly as #46/#47's `run_plan_stage`/`run_lane` do; `run_execute_via_container` has only 6 params and does NOT carry `#[allow(clippy::too_many_arguments)]` (the attr is absent — keep it absent); the `matches!(exec_stage.runner, Runner::Claude | Runner::Codex | Runner::Gemini)` is idiomatic; no needless clone/borrow finding (every `.clone()` is on an `Option<String>`/`String` that is moved into the rebuilt `RuntimeFields` or the spawned future). This is the hard fmt/clippy gate (mirrors #46 Task 6 / #47 Task 7).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace 2>&1 | awk '/^test result: ok\./ {p+=$4; i+=$8} END {print "passed="p, "ignored="i}'`
Expected: `passed=402 ignored=1` — **400 + 2 = 402** (`shell_execute_path_persists_no_container_id` + the self-skipping `execute_via_lane_container_persists_container_id_when_docker_optin`, which counts as **passed** in CI exactly like #47's self-skipping `lane_container_runs_a_shell_in_ubuntu_when_docker_optin` already in the 386 baseline as a passing skip).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 48: plan_gate — wire LaneContainer for the agent-runner execute (D5)

run_execute_via_container (the execute-issue entry point) picks the
runner from the stage's declared Runner: shell -> #46 LocalStageRunner
(unchanged); claude|codex|gemini -> spawn #47's real ubuntu:24.04
LaneContainer (run_in_ubuntu("execute", cmd)), persist the container_id
via a FULL set_job_runtime REBUILT from the durable JobRow (the
#47-persisted worktree/branch/stage_output fields carried forward — a
partial would NULL them), THEN run run_execute_stage whose agent arm
only READS execute.json (the #46 boundary). The gate still decides from
the artifact, never the provider/exit code. Shell path unaffected
(container_id stays None). LaneContainer test is OVERMIND_DOCKER_TESTS=1
-gated (mirrors #47). fmt + clippy -D warnings clean.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: CLI `execute-issue` verb (gh-before-runtime, reuses `run_execute_via_container`)

Wire the `ExecuteIssue` subcommand + `run_execute_issue` handler following the established gh-before-runtime pattern (mirror `run_plan_issue`): resolve `GhWorkpadStore` synchronously before the runtime, reuse `store.slug()` + `repo_default_branch`, presence-check the claimed job AND its persisted `worktree_path` (run-lane precondition), then call `plan_gate::run_execute_via_container` with the persisted lane worktree as the working dir. Exit codes: proceed/pending/blocked/failed → 0 (loud stdout); no-claimed-job → 2; no-lane-worktree → 2; infra → 1; config → 2.

**Files:**
- Modify: `crates/master/src/main.rs`

- [ ] **Step 1: Add the `ExecuteIssue` subcommand**

In `crates/master/src/main.rs`, in the `Commands` enum, after the `RunLane { ... }` variant (it ends at `crates/master/src/main.rs:146` with `},`) and before the enum's closing `}` at line 147, add:

```rust
    /// Phase 2a Execute stage: run the `execute` stage for a
    /// previously-claimed issue INSIDE its existing lane worktree (a
    /// prior `run-lane` must have created it). The stage modifies
    /// tracked files and writes the PR draft artifacts
    /// (`.overmind/pr/{title,body,commit_message}.md`) + a schema-valid
    /// `.overmind/stages/execute.json`. It does NOT create the PR or
    /// commit/push (that is a later slice). Workpad -> `executing` then
    /// the gate outcome.
    ExecuteIssue {
        /// Issue number whose claimed job to run the execute stage for.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md (used to
        /// resolve the GitHub repo/branch; the execute stage runs in the
        /// persisted lane worktree from the prior `run-lane`).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

- [ ] **Step 2: Route the subcommand**

In `crates/master/src/main.rs`, in the `match cli.command` block, after the `Some(Commands::RunLane { ... }) => run_lane_cli(...)` arm (it ends at `crates/master/src/main.rs:207` with `run_lane_cli(&cli.config, issue_number, &repo_path),`) and before the closing `}` of the match at line 208, add:

```rust
        Some(Commands::ExecuteIssue {
            issue_number,
            repo_path,
        }) => run_execute_issue(&cli.config, issue_number, &repo_path),
```

- [ ] **Step 3: Add the handler**

In `crates/master/src/main.rs`, append at the very end of the file (after `run_lane_cli`, whose final `}` is the last line of the file — line **866**; append a blank line then the new fn after it):

```rust

fn run_execute_issue(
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
    // shells out to `gh` (blocking), mirroring run_plan_issue.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the resolved slug + default branch (no second `gh repo
    // view`); both shell out to `gh` (blocking), mirroring
    // run_plan_issue — they reconstruct RenderVars faithfully so the
    // execute stage renders identically to claim time.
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
        // never a silent proceed). run_execute_via_container re-reads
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
        // The execute stage runs INSIDE the persisted lane worktree (the
        // prior run-lane created it + the per-worktree exclude).
        let worktree = std::path::PathBuf::from(
            job.worktree_path.expect("checked Some above"),
        );
        match overmind::plan_gate::run_execute_via_container(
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
                println!(
                    "execute-issue {issue_number}: {}{reason} (lane worktree; see Overmind Workpad)",
                    // Proceed prints "planning" via workpad_state() — but
                    // run_execute_stage transitioned the Workpad to
                    // `executing`; print the execute-accurate label so
                    // the CLI line is not misleading.
                    match outcome {
                        overmind::plan_gate::GateOutcome::Proceed => "executing",
                        _ => outcome.workpad_state(),
                    }
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: execute-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}
```

(`GateOutcome` is re-exported through `overmind::plan_gate::GateOutcome` — the same path `run_lane_cli` already uses for `overmind::plan_gate::run_lane`/`GateOutcome` patterns. `outcome.workpad_state()` for `Proceed` returns the plan-specific `"planning"`; D4 requires the Workpad itself be `executing`, which `run_execute_stage` already wrote — the CLI's stdout line is cosmetic, so it prints `executing` for `Proceed` to match the real Workpad state, and `workpad_state()` for the non-proceed outcomes (which are `pending`/`blocked`/`failed` — correct for both stages). `GateOutcome::workpad_state()` itself is NOT changed, per D4.)

- [ ] **Step 4: Build + format + clippy + full suite**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff (the handler mirrors `run_plan_issue`/`run_lane_cli` style exactly). clippy clean: the presence/precondition match arms (`Some(p) if ...` / `_`) yield no unused-binding finding; `job.worktree_path.expect("checked Some above")` is guarded by the preceding `match` so it never panics in practice; no other finding.

Run: `cargo test --workspace 2>&1 | awk '/^test result: ok\./ {p+=$4; i+=$8} END {print "passed="p, "ignored="i}'`
Expected: `passed=402 ignored=1` — unchanged (the CLI handler adds no unit tests; its behaviour is covered by Task 3/4/5's `orchestration_tests` + Task 7's e2e smoke).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 48: cli — execute-issue verb (gh-before-runtime, reuses run_execute_via_container)

`overmind execute-issue ISSUE --repo-path P` resolves GhWorkpadStore
synchronously (mirrors plan-issue), presence-checks the claimed job AND
its persisted lane worktree (run-lane precondition), then calls
plan_gate::run_execute_via_container with the persisted worktree as the
working dir. proceed/pending/blocked/failed all exit 0 with a loud
stdout line (Proceed prints `executing` to match the real Workpad
state); no claimed job -> exit 2; no lane worktree (run-lane not run) ->
exit 2 with a distinct clear message; infra -> 1; config -> 2.
GateOutcome::workpad_state() is left unchanged (D4). fmt + clippy clean.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: e2e functional smoke, fmt/clippy/full-suite gates, Self-Review, clean tree, PR

Add the opt-in end-to-end smoke (the slice's own functional smoke evidence: a claimed issue → `run-lane` → `execute-issue`; the shell `execute` stage modifies a tracked file + writes the 3 PR drafts + `execute.json`; Workpad `executing`/proceed; artifact dir still git-excluded). Run all gates, the Self-Review pass, confirm a clean tree, and (controller-gated) open the PR.

**Files:**
- Create: `scripts/test/slice48_e2e.sh`

- [ ] **Step 1: Create the opt-in e2e smoke**

Create `scripts/test/slice48_e2e.sh` (mirror `slice47_e2e.sh`; mark it executable in the commit):

```bash
#!/usr/bin/env bash
# Issue 48 functional smoke: the Execute stage end to end. `claim-issue`
# then `run-lane` then `execute-issue` for a claimed issue: the lane
# worktree from run-lane is reused; a real LocalStageRunner shell
# `execute` stage runs INSIDE that worktree and (a) modifies a TRACKED
# file, (b) writes .overmind/pr/{title,body,commit_message}.md, (c)
# writes a schema-valid .overmind/stages/execute.json -> Workpad
# `executing` + proceed. The artifact dir (.overmind/) stays
# git-excluded (inherited from #47's per-worktree core.excludesFile):
# `git status --porcelain` in the worktree shows ONLY the tracked-file
# change, NOT .overmind/ (NOT `git check-ignore` — git 2.43
# linked-worktree limitation). #48 runs NO git commit/push/gh pr create
# (drafts only). The no-lane-worktree precondition (execute-issue before
# run-lane) and no-claimed-job both exit 2. Workpad I/O is stubbed by a
# fake `gh` on PATH (no GitHub access). Opt-in: set OVERMIND_E2E=1.
# Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice48_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice48_e2e] $*"; }
fail() { echo "[slice48_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice48_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` returns a slug/branch; `api` records the
# Workpad to a file and serves it back on find. First on PATH.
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

# A real git repo whose `plan` shell stage writes a success plan.json
# and whose `execute` shell stage modifies a TRACKED file + writes the
# 3 pr drafts + execute.json INSIDE whatever worktree it runs in. The
# commands are provider-agnostic shell — proving the lane/runner/gate
# never branch on a provider.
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
    command: "cargo test --workspace"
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
# (a) modify a TRACKED file (impl change).
echo "implemented by execute stage" >> src.txt
# (b) the 3 PR draft artifacts (TEXT — NOT git operations).
printf 'Issue 48: execute stage' > .overmind/pr/title.md
printf 'This PR implements the execute stage.\n\nCloses #48.' > .overmind/pr/body.md
printf 'Issue 48: execute — worktree change + draft PR artifacts' > .overmind/pr/commit_message.md
# (c) the schema-valid execute.json (changed-files / risk-notes ride in
# the EXISTING evidence[] strings — no schema change).
cat > .overmind/stages/execute.json <<'J'
{"stage":"execute","status":"success","summary":"impl complete","evidence":["changed-files: src.txt","risk-notes: low; covered by tests"],"next_action":"open the PR (deferred to #50)","follow_up_requests":[],"workpad_update":{},"error":null}
J
EXEC
chmod +x "$REPO/.overmind-execute.sh"
echo "seed line" > "$REPO/src.txt"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "seed"

ISSUE=48
: > "$OVERMIND_WP_FILE"

# Precondition guard: execute-issue BEFORE run-lane -> exit 2 (no lane
# worktree). Claim first so the failure is specifically the missing
# worktree, not a missing claim.
log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" \
  || fail "issue not claimed"

set +e
"$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/pre.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "execute-issue before run-lane should exit 2, got $RC"
grep -q "run-lane" "$WORK/pre.txt" || fail "expected a clear run-lane-first message"
ok "execute-issue before run-lane -> exit 2 with a clear message"

log "run-lane $ISSUE"
"$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "run-lane failed"
grep -Eq '"state":[[:space:]]*"planning"' "$OVERMIND_WP_FILE" \
  || fail "run-lane did not reach planning"

log "execute-issue $ISSUE"
OUT="$("$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "execute-issue $ISSUE: executing" \
  || fail "expected execute-issue executing, got: $OUT"
ok "execute-issue -> Workpad executing (proceed)"

# The Workpad reflects executing.
grep -Eq '"state":[[:space:]]*"executing"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not executing: $(cat "$OVERMIND_WP_FILE")"
grep -Eq '"stage":[[:space:]]*"execute"' "$OVERMIND_WP_FILE" \
  || fail "Workpad stage not execute: $(cat "$OVERMIND_WP_FILE")"

# Recompute the lane worktree base exactly as lane_base() does (SHA-256
# of the canonicalized git common-dir, first 4 bytes as 8 hex digits;
# resolve a relative common-dir against $REPO — the #47 Task-8 defect).
_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
WT="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}/issue-$ISSUE"
test -d "$WT" || fail "lane worktree not found at $WT"

# (a) the execute stage modified a TRACKED file -> shows in git status.
PORC="$(git -C "$WT" status --porcelain)"
echo "$PORC" | grep -q "src.txt" \
  || fail "tracked-file modification not visible in git status: $PORC"
grep -q "implemented by execute stage" "$WT/src.txt" \
  || fail "tracked file not actually modified"
ok "execute stage modified a tracked file (visible in git status)"

# (b) the 3 PR draft artifacts exist with content.
test -s "$WT/.overmind/pr/title.md" || fail "pr/title.md missing/empty"
test -s "$WT/.overmind/pr/body.md" || fail "pr/body.md missing/empty"
test -s "$WT/.overmind/pr/commit_message.md" || fail "pr/commit_message.md missing/empty"
grep -q "Closes #48" "$WT/.overmind/pr/body.md" \
  || fail "pr/body.md does not contain the expected draft body"
ok "the 3 PR draft artifacts written with content"

# (c) execute.json is schema-valid (re-parse with the binary's own
# parser path is covered by unit tests; here assert it is present +
# stage:execute + the evidence carries changed-files/risk-notes).
test -f "$WT/.overmind/stages/execute.json" || fail "execute.json missing"
python3 - "$WT/.overmind/stages/execute.json" <<'PY' || fail "execute.json schema-invalid"
import json, sys
o = json.load(open(sys.argv[1]))
need = {"stage","status","summary","evidence","next_action","follow_up_requests","workpad_update","error"}
assert set(o.keys()) == need, f"keys != 8: {sorted(o.keys())}"
assert o["stage"] == "execute", o["stage"]
assert o["status"] == "success", o["status"]
assert any("changed-files" in e for e in o["evidence"]), o["evidence"]
assert any("risk-notes" in e for e in o["evidence"]), o["evidence"]
PY
ok "execute.json schema-valid (8 keys, stage:execute, changed-files+risk in evidence)"

# The artifact dir stays git-excluded: `git status --porcelain` does NOT
# list .overmind/ (only the tracked src.txt change). Inherited from #47.
echo "$PORC" | grep -q ".overmind" \
  && fail "artifact dir leaked into git status: $PORC"
ok "artifact dir still git-excluded (.overmind/ absent from git status)"

# D3: #48 ran NO git commit/push/branch beyond what run-lane created.
# The worktree HEAD is still the lane branch with the seed commit only
# (the execute stage did NOT commit).
COMMITS="$(git -C "$WT" rev-list --count HEAD)"
test "$COMMITS" -eq 1 || fail "execute stage must not commit (#48 is draft-only); commits=$COMMITS"
BR="$(git -C "$WT" rev-parse --abbrev-ref HEAD)"
test "$BR" = "overmind/issue-$ISSUE" || fail "unexpected branch $BR"
ok "no git commit/push by #48 (draft-only; HEAD still the single seed commit)"

# AC4/D3: #48 must not create or edit a PR (deferred to #50).
if grep -qiE 'pr create|pr edit' "$OVERMIND_GH_LOG"; then
  fail "#48 must not create/edit a PR (deferred to #50): $(cat "$OVERMIND_GH_LOG")"
fi
ok "no gh pr create/edit by #48 (draft-only — AC4/D3)"

# Durable runtime record: container_id is None on the shell path (D5);
# the #47-persisted worktree/branch fields are intact.
DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, stage, container_id, worktree_path, branch_name FROM jobs WHERE issue_number=48").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DB" | grep -q "executing" || fail "durable state not executing: $DB"
echo "$DB" | grep -q "overmind/issue-48" || fail "durable branch_name lost: $DB"
# container_id column is empty (None) on the shell path.
test "$(echo "$DB" | cut -f3)" = "" || fail "container_id must be NULL on the shell path: $DB"
ok "durable record: state=executing, branch intact, container_id NULL (shell path, D5)"

# Idempotent re-run: execute-issue again must not crash; still proceeds.
OUT2="$("$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT2" | grep -q "execute-issue $ISSUE: executing" \
  || fail "idempotent re-run failed: $OUT2"
ok "execute-issue is idempotent on the existing lane worktree"

# execute-issue on an unclaimed issue -> exit 2, clear message.
set +e
"$BIN" --config "$CFG" execute-issue 999 --repo-path "$REPO" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed execute-issue should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "execute-issue on an unclaimed issue -> exit 2 with a clear message"

echo "[slice48_e2e] ALL OK"
```

- [ ] **Step 2: Format, lint, and full test gates (hard gate before the smoke)**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff after the per-task fmt runs (if it rewrote anything it is whitespace-only — commit it in this task's commit); clippy is clean across the whole workspace with `-D warnings`. This is the hard fmt/clippy gate (mirrors #46 Task 6 / #47 Task 8).

Run: `cargo test --workspace 2>&1 | awk '/^test result: ok\./ {p+=$4; i+=$8} END {print "passed="p, "ignored="i}'`
Expected: `passed=402 ignored=1` — the new `gate_tests` (6), `orchestration_tests` (4 Task-3 + 4 Task-4 + 2 Task-5 = 10), plus the full pre-existing #45+#46+#47 suite (regression preserved at the 386 baseline; arithmetic in Self-Review §5).

- [ ] **Step 3: Run the opt-in functional smoke**

Run: `chmod +x scripts/test/slice48_e2e.sh && OVERMIND_E2E=1 bash scripts/test/slice48_e2e.sh`
Expected: ends with `[slice48_e2e] ALL OK` and exit 0 (execute-issue-before-run-lane → exit 2; run-lane → planning; execute-issue → Workpad `executing`/`stage:execute`; the execute stage modified a tracked file visible in `git status`; the 3 PR drafts written with content incl. `Closes #48`; `execute.json` schema-valid with `stage:execute` + changed-files/risk in evidence; `.overmind/` still git-excluded; NO git commit by #48 — HEAD still the single seed commit; durable `state=executing`, branch intact, `container_id` NULL on the shell path; idempotent re-run; unclaimed → exit 2). This is the slice's functional smoke evidence (AC7); record the final lines in the PR body.

- [ ] **Step 4: Commit the e2e smoke**

```bash
git add scripts/test/slice48_e2e.sh
git update-index --chmod=+x scripts/test/slice48_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 48: e2e — slice48 functional smoke (execute stage end to end)

scripts/test/slice48_e2e.sh (opt-in OVERMIND_E2E=1): claim-issue then
run-lane then execute-issue for a claimed issue. The shell `execute`
stage modifies a TRACKED file + writes .overmind/pr/{title,body,
commit_message}.md + a schema-valid .overmind/stages/execute.json
INSIDE the lane worktree -> Workpad executing/proceed. Asserts: the
tracked-file change shows in `git status` while .overmind/ stays
git-excluded (inherited #47 exclude); execute.json is 8-key
schema-valid with stage:execute + changed-files/risk in evidence; #48
ran NO git commit (HEAD still the single seed commit — draft-only, D3);
durable state=executing, branch intact, container_id NULL on the shell
path (D5); execute-issue-before-run-lane and unclaimed both exit 2.
Fake `gh` persists+serves the single Workpad (no GitHub access).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 5: Final regression confirmation**

Run: `cargo test --workspace 2>&1 | awk '/^test result: ok\./ {p+=$4; i+=$8} END {print "passed="p, "ignored="i}'`
Expected: `passed=402 ignored=1` (the 386 baseline preserved + 16 new tests; arithmetic in Self-Review §5).

- [ ] **Step 6: Self-review pass**

Re-read the `## Self-Review` section below against the diff. Confirm every Issue #48 acceptance criterion (AC1–AC7) + the D5 scope boundary maps to a landed task, the placeholder scan is clean, every referenced #45/#46/#47 symbol is defined in some task or verified in-tree, and the per-task cumulative test-count arithmetic is internally consistent. Fix any gap before the PR.

- [ ] **Step 7: Confirm a clean tree**

Run: `git status --porcelain`
Expected: empty (everything committed). The lane worktree the smoke creates lives under the system temp dir (`overmind-lanes-*`), NOT inside this repo, and the smoke removes it; the `.overmind/` artifact dir and the `src.txt` modification only ever exist inside that out-of-repo worktree — they never appear in this repo's `git status`. If anything is uncommitted, it is a missed gate above — resolve and amend the relevant task's commit, do not create a stray commit.

- [ ] **Step 8: Push and open the PR** *(the controller gates whether this step runs)*

```bash
git push -u origin worktree-issue-48-execute-stage-contract
gh pr create --base main --title "Issue 48: Execute stage worktree/commit/PR draft contract" --body "$(cat <<'EOF'
Closes #48. Parent #40. Blocked-by #46 (merged) + #47 (merged).
Preserves #39 umbrella invariants, the workflow-extensibility decision,
and the merged #45/#46/#47 contracts.

Phase 2a Execute stage worktree/commit/PR draft contract:

- `plan_gate`: `gate_plan` generalized into `gate_stage(expected:
  StageId, o)` (only Rule 1 — the stage-id check — is parameterized;
  Rules 2–5 are the verbatim generic code). `gate_plan` is now the thin
  behaviour-preserving `gate_stage(Plan, o)` wrapper (every #46
  gate_tests/runner_tests/orchestration_tests green UNCHANGED);
  `gate_execute = gate_stage(Execute, o)`. No StageOutput/StageId/
  ReasonCode/StageStatus change (D1).
- `plan_gate`: `run_execute_stage` mirrors `run_plan_stage`'s 6 steps
  but requires the persisted lane worktree (D4 precondition — loud Err /
  CLI exit 2 if `run-lane` wasn't run, before any state mutation),
  finds the `execute` RenderedStage by id, transitions Workpad/job to
  `executing` before the runner, applies `gate_execute`, and maps
  `Proceed → WorkpadState::Executing` EXPLICITLY in the caller
  (`GateOutcome::workpad_state()` is left unchanged — it is
  plan-specific). `run_plan_stage` is unchanged except its single
  `human_action(&outcome)` call becomes `human_action(&outcome, "plan")`
  (F2); plan-path Workpad text is byte-identical. #48 produces
  DRAFT artifacts only — NO `git commit`/`push`/`gh pr create` (D3);
  the shell command / agent writes `.overmind/pr/{title,body,
  commit_message}.md` + `.overmind/stages/execute.json` (changed-files
  / risk-notes ride in the EXISTING `evidence[]` strings — no schema
  change). The reused `parse_stage_output` (via the reused
  `read_artifact`) is the single `execute.json` schema validator.
- `plan_gate`: `run_execute_via_container` (the execute-issue entry
  point) picks the runner from the stage's declared `Runner`: shell →
  #46 `LocalStageRunner` (unchanged); claude|codex|gemini → spawn #47's
  real `ubuntu:24.04` `LaneContainer` (`run_in_ubuntu("execute", cmd)`),
  persist the `container_id` via a FULL `set_job_runtime` REBUILT from
  the durable `JobRow` (the #47-persisted worktree/branch/stage_output
  fields carried forward — a partial would NULL them), THEN run
  `run_execute_stage` whose agent arm only READS `execute.json` (the
  #46 boundary). The gate still decides from the artifact, never the
  provider/exit code (D5). The `LaneContainer` test is
  `OVERMIND_DOCKER_TESTS=1`-gated (mirrors #47) so CI without Docker
  stays green.
- `execute-issue` CLI verb (gh-before-runtime, mirrors `plan-issue`):
  presence-checks the claimed job AND its persisted lane worktree;
  proceed/pending/blocked/failed all exit 0 loud (Proceed prints
  `executing`); no claimed job → exit 2; no lane worktree (run-lane not
  run) → exit 2 with a distinct message; infra → 1; config → 2.
- No migration (D2: `schema_version` stays 3; artifact-only + existing
  `container_id` column). No Verify (#49), no PR create/commit/push
  (#50), no dup-guard (#51); no hard-coded stage count.

## Locked-decision notes for review (D1–D5)
The generalized `gate_stage` keeps `gate_plan` a behaviour-preserving
wrapper so all #46 gate_tests/runner_tests/orchestration_tests pass
UNCHANGED (re-proven green in Task 2 Step 5; `run_plan_stage` is
unchanged except its single `human_action(&outcome)` call becomes
`human_action(&outcome, "plan")` (F2); plan-path Workpad text is
byte-identical, proven by the green orchestration_tests in Task 3
Step 5). `human_action` is now stage-parameterized: the `stage=="plan"`
branches preserve the exact original strings; the `execute` path emits
a stage-accurate `execute.log` reference. #48 produces DRAFT artifacts
only and runs no git operations; the per-worktree `core.excludesFile`
(#47) keeps `.overmind/` out of `git status` while the tracked-file
change is visible (asserted via `git status --porcelain`, never
`check-ignore`). The agent-runner path is wiring-only in Phase 2a
(no host bind mount) and always Fails closed; the Docker opt-in test
now correctly asserts `Failed(InvalidStageOutput)` (F1).

## Verification
- `cargo fmt --all` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace` — all pass (16 new tests; the 386-test
  pre-existing #45+#46+#47 suite green UNCHANGED)
- Functional smoke: `OVERMIND_E2E=1 bash scripts/test/slice48_e2e.sh`
  — `[slice48_e2e] ALL OK` (execute-issue-before-run-lane → exit 2;
  run-lane → planning; execute-issue → Workpad `executing`; tracked
  file modified + visible in git status; 3 PR drafts written with
  content; execute.json 8-key schema-valid + stage:execute +
  changed-files/risk in evidence; .overmind/ still git-excluded; NO
  git commit by #48; durable state=executing, container_id NULL on the
  shell path; idempotent re-run; unclaimed → exit 2)

## Domain language
CONTEXT.md gains: Execute Stage, PR Draft Artifacts, Execute Gate (+ 3
relationships).

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**1. Spec/AC coverage (Issue #48):**
- **AC1** "Execute stage modifies files in the lane worktree and runs implementation-local checks when applicable" → the `execute` stage runs INSIDE the persisted lane worktree (`run_execute_stage` takes the worktree as `worktree_path`/`repo_path`; the `execute-issue` handler passes the durable `worktree_path` from the prior `run-lane`); the shell `execute` command modifies a tracked file (impl-local checks are the command's job — provider-agnostic). Tests: `orchestration_tests::execute_stage_proceeds_and_workpad_is_executing` (asserts `tracked.txt` content changed), `execute_artifact_dir_stays_git_excluded_tracked_change_visible` (asserts the tracked change shows in `git status` over a real #47-excluded worktree) (Tasks 3/4); smoke "execute stage modified a tracked file (visible in git status)" (Task 7).
- **AC2** "Execute stage produces a commit message, PR title, and PR body draft (written under `.overmind/pr/`)" → the shell command writes `.overmind/pr/{title.md,body.md,commit_message.md}` (D3: TEXT drafts, the command's/agent's job; `run_execute_stage` never writes them); the `.overmind/pr/` dir is already scaffolded empty by #47's `scaffold_artifact_tree`. Tests: `execute_stage_proceeds_and_workpad_is_executing` (asserts all 3 drafts' content), `execute_artifact_dir_stays_git_excluded_tracked_change_visible` (asserts all 3 are files inside the worktree), the D3 negative `execute_stage_missing_execute_json_is_failed_no_pr_side_effects` (asserts NO drafts on the failure path) (Tasks 3/4); smoke "the 3 PR draft artifacts written with content" + `Closes #48` body check (Task 7).
- **AC3** "Execute stage writes a schema-valid `execute.json` (changed files, evidence, risk notes, plus the standard stage fields)" → the command writes `.overmind/stages/execute.json` as a `StageOutput` with `stage:"execute"`; changed-files/risk-notes ride in the EXISTING `evidence: Vec<String>` strings + the opaque `workpad_update` — NO `StageOutput`/`StageId`/`ReasonCode`/`StageStatus` change (D1). Tests: `execute_stage_carries_changed_files_and_risk_in_evidence_no_schema_change` (re-parses the persisted `execute.json` with the public `parse_stage_output` and asserts `stage == Execute` + changed-files/risk evidence round-trips) (Task 4); smoke python assertion (8 keys, `stage:execute`, changed-files+risk in evidence) (Task 7).
- **AC4** "The agent does not create the PR; PR creation remains deferred to the master-owned lifecycle (#50)" → D3 freezes "#48 runs NO `git commit`/`git push`/`gh pr create`"; `run_execute_stage`/`run_execute_via_container`/the `execute-issue` handler contain NO git-write call (verified: only `git`-read via #47's `lane_base`/`ensure_worktree` which `run-lane` already did, not #48). Tests: `execute_stage_missing_execute_json_is_failed_no_pr_side_effects` (no side-effects on failure); smoke "no git commit/push by #48 (draft-only; HEAD still the single seed commit)" — asserts `git rev-list --count HEAD == 1` in the worktree after `execute-issue` AND directly asserts no `gh pr create/edit` invocations in the fake-gh log (AC4/D3 direct pin, Task 7 F4).
- **AC5** "Master schema-validates `execute.json` before advancing state" → the reused `read_artifact(workdir, artifact_root, "execute")` (the merged #47-parameterized reader at `crates/master/src/plan_gate.rs:193`) calls the reused `parse_stage_output` (the merged #46 8-key-presence + `deny_unknown_fields` validator at `crates/master/src/stage.rs:182`) before `gate_execute` returns; an absent/invalid `execute.json` → `Failed(invalid_stage_output)` and the job/Workpad transition to `failed`, NOT a forward `executing`. Tests: `execute_json_is_schema_validated_via_reused_parse_stage_output` (unknown top-level key → Failed), `execute_stage_missing_execute_json_is_failed_no_pr_side_effects` (absent → Failed), `execute_stage_misrouted_plan_artifact_is_failed` (wrong `stage` → Failed via gate Rule 1) (Tasks 3/4); smoke python schema assertion (Task 7).
- **AC6** "Workpad transitions to `executing` and reflects the outcome" → `run_execute_stage` Step 3 sets `set_job_state(.., "executing", "execute", ..)` + `write_workpad(.., WorkpadState::Executing, "execute", None)` BEFORE the runner, then Step 5 maps the gate outcome (Proceed→Executing explicit; Pending/Blocked/Failed→their states) and re-writes the Workpad + jobs row. `WorkpadState::Executing` already exists (`crates/master/src/workpad.rs:23`, snake_case `"executing"`). Tests: `execute_stage_proceeds_and_workpad_is_executing` (Workpad `state:executing`, `stage:execute`, jobs row `state:executing`), `execute_stage_missing_execute_json_is_failed_no_pr_side_effects` (Workpad/job `failed`), `execute_stage_requires_a_prior_run_lane_worktree` (no premature transition) (Tasks 3/4); smoke "execute-issue → Workpad executing (proceed)" + the `"state":"executing"`/`"stage":"execute"` grep (Task 7).
- **AC7** "Slice carries its own functional smoke evidence (an issue produces a worktree change set + draft PR artifacts + valid `execute.json`)" → `scripts/test/slice48_e2e.sh` (opt-in `OVERMIND_E2E=1`, mirror `slice47_e2e.sh`): claim-issue → run-lane → execute-issue, asserting the tracked-file change set, the 3 PR drafts, the schema-valid `execute.json`, `.overmind/` still git-excluded, NO #48 git commit, durable `executing`/`container_id` NULL on the shell path, the precondition (exit 2) and unclaimed (exit 2) (Task 7); plus the `orchestration_tests` integration coverage (Tasks 3/4/5).
- **D5 scope boundary** "NO Verify (#49), NO PR create/commit/push (#50), NO dup-guard (#51); no hard-coded stage count; only `execute.json` + the 3 `pr/*` drafts are #48's new artifacts" → only the `execute` stage is run (`run_execute_stage` finds it via `.find(|s| s.id == "execute")` — no count assumption, mirroring #47's `.find(|s| s.id == "plan")`); no `verify` logic; no `git commit`/`gh pr create`; no dup-guard; `set_job_runtime` only ever sets `container_id` (+ carries the #47 fields) — `pr_number`/`pr_url` stay whatever they were (NULL — that is #50). Pinned by `execute_stage_missing_execute_json_is_failed_no_pr_side_effects` + the smoke's "no git commit by #48" and "container_id NULL" checks (Tasks 4/7). Clean seams left for #49 (Verify — needs `execute.json` + the worktree changes + `execute.log`), #50 (PR create — reads `.overmind/pr/{title,body,commit_message}.md` + `branch_name`; does the git add/commit/push + `gh pr create`), #51 (smoke/dup-guard — reads `JobRow.state`/`branch_name` via `find_job_by_issue`).

**2. Placeholder scan:** No "TBD"/"handle errors"/"similar to"/"add error handling"/"write tests for the above"/"etc." in any code or step. Every code step contains complete, compilable Rust/bash; every run step has an exact command + expected output; every task ends in a `git add <exact files> && git commit` with the required `Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>` footer; Task 7 Step 8 is the controller-gated push + `gh pr create --base main` with a full body containing `Closes #48`.

**3. Type/signature consistency vs the verified #45/#46/#47 in-tree APIs:** Verified against the actual source in this worktree at plan-authoring time:
- `plan_gate.rs`: `gate_plan(o: &StageOutput) -> GateOutcome` confirmed at `:76` (doc-comment `:60`, body ends `:113`); Rule 1 is the only stage-specific bit (`if o.stage != StageId::Plan`); Rules 2–5 (`:81`–`:112`) copied verbatim into `gate_stage`. `GateOutcome` (`Proceed/Pending/Blocked/Failed`, `.workpad_state()` Proceed→"planning" at `:39`, `.reason()` at `:50`) confirmed `:24`–`:58` — NOT changed (D4: Proceed→Executing mapped in `run_execute_stage`'s caller). `run_plan_stage(issue_number:u64, repo_path:&Path, repo:&str, default_branch:&str, runner:&dyn StageRunner, store:&dyn WorkpadStore, state:&StateStore) -> Result<GateOutcome>` confirmed verbatim `:476`–`:484` with `#[allow(clippy::too_many_arguments)]` `:475` — `run_execute_stage` mirrors it (same arg list, `worktree_path` substituted for `repo_path`). `LocalStageRunner` (`:238`) `new`/`with_artifact_dir` (`:250`/`:260`) confirmed; the Shell/Claude|Codex|Gemini arms in `run_stage` (`:283`/`:323`) are the unchanged #46 behaviour `run_execute_stage` relies on. `read_artifact(workdir:&Path, artifact_root:&str, stage_id:&str) -> StageOutput` confirmed `:193` (calls `parse_stage_output` `:217`) — reused as-is for `"execute"`. `human_action` at `:379` is replaced by the F2-parameterized `fn human_action(g: &GateOutcome, stage: &str) -> String` (Task 3 Step 3a); `write_workpad`/`now`/`upsert_workpad` confirmed `:421`/`:370`/`:400`. test modules: `gate_tests` `:576` (12 tests, ends `:749`, `out` helper `:582`), `runner_tests` `:749` (11 tests, `shell_stage` `:754`), `orchestration_tests` `:1018` (6 tests, ends file `:1233`, `VALID_WF` `:1025`, `Fx`/`fixture()` `:1027`/`:1034`, `injected` `:1078`, `workpad_json` `:1112`).
- `stage.rs`: `StageId{Plan,Execute,Verify}` lowercase serde at `:25` — **Execute already exists** (`:27`), NO change. `StageOutput` 8 fields + `deny_unknown_fields` at `:161`, `StageError{code,message}` `:124`, `FollowUpKind`/`FollowUpRequest` `:133`/`:143` — NO change. `parse_stage_output(text:&str) -> Result<StageOutput,String>` 8-key presence pre-pass at `:182` — reused as-is. `ReasonCode::InvalidStageOutput` `:72`, `ReasonKind` `:45`, `INVALID_STAGE_OUTPUT` `:18`.
- `lane.rs`: `LaneContainer` at `:446` with `connect() -> Result<Self>` `:453` and `run_in_ubuntu(&self, _stage_id:&str, command:&str) -> Result<LaneContainerOutcome>` `:486`; `LaneContainerOutcome{container_id:String, exit_code:i64}` `:433` — used by `run_execute_via_container` (agent arm). `ensure_worktree(repo_path:&Path, issue_number:u64, base:&Path) -> Result<Lane>` `:124`, `write_worktree_exclude(worktree_path:&Path, artifact_dir:&str) -> Result<()>` `:216`, `Lane{worktree_path:PathBuf, branch_name:String}` `:42` — used by the Task-4 real-worktree test. `scaffold_artifact_tree` `:287` creates `["stages","logs","pr"]` (the `pr/` dir #48 writes into) `:294`. `run-lane` (`run_lane` `:334`) UNCHANGED by #48. NO import cycle: `lane.rs:23` does `use crate::plan_gate::{...}`; `plan_gate.rs` referencing `crate::lane::LaneContainer` by full path is a sibling crate-level reference (Rust resolves the whole crate before type-checking — confirmed by the existing `crate::lane`/`crate::plan_gate` cross-references already compiling in the merged tree).
- `state.rs`: `JobRow` 19 fields (12 + 7 #47 runtime) at `:105`; `RuntimeFields` 7 `Option<String>` at `:131`; `set_job_state(&self, job_id:&str, state:&str, stage:&str, updated_at:&str) -> Result<()>` `:459`; `set_job_runtime(&self, job_id:&str, rt:&RuntimeFields) -> Result<()>` `:493` is a **full overwrite** UPDATE (`:502`) with `anyhow::ensure!(n == 1, ...)` — `run_execute_via_container` rebuilds the COMPLETE `RuntimeFields` from the durable `JobRow` so the #47 fields are not NULLed. `find_job_by_issue(&self, issue_number:i64) -> Result<Option<JobRow>>` `:409`. NO migration (`MIGRATIONS` untouched; `schema_version` stays 3 — D2).
- `workpad.rs`: `WorkpadState::Executing` at `:23` (snake_case `"executing"` `:36`); `WorkpadClaim` `:60`, `WorkpadStore` trait `:135` (`find`/`create`/`update`), `FakeWorkpadStore::new()`/`.comment_count()` `:315`/`:321`, `extract_json_block` `:115`, `GhWorkpadStore::from_repo_path(&Path) -> Result<Self>` `:152` + `.slug() -> &str` `:184` — used by the `execute-issue` handler exactly as `run_plan_issue` does.
- `workflow.rs`: `Runner{Claude,Codex,Gemini,Shell}` lowercase at `:31`; `RenderedStage{id:String, runner:Runner, rendered:Option<String>, skills:Vec<String>}` `:376`; `RenderVars{issue_number,repo,default_branch,job_id,attempt_id,workflow_hash,branch_name}` `:350`; `render()` renders ALL stages (`run_execute_stage` finds `execute` by id, `run_execute_via_container` likewise); `artifact_dir_resolved() -> &str` `:76` default `.overmind`; `load(&Path) -> Result<LoadedWorkflow, WorkflowError>` `:249`, `LoadedWorkflow{manifest,raw}` `:83`, `WorkflowError` `:96` (`Io{path,source}`/`Schema{...}`, `.detail()`/`.reason_code()` reused exactly as `run_plan_stage` does).
- `main.rs`: `Commands` enum `:31`; `ClaimIssue` `:104`, `PlanIssue` `:123`, `RunLane` ends `:146`, enum closes `:147`; match arms — `ClaimIssue` `:194`, `PlanIssue` `:200`, `RunLane => run_lane_cli` ends `:207`, match closes `:208`; `run_plan_issue(&Path,u64,&Path) -> ExitCode` `:659` (file ends `:866` with `run_lane_cli`'s final `}`); `repo_default_branch(&Path) -> String` `:640`; `GhWorkpadStore::from_repo_path`/`.slug()`/current-thread tokio/`StateStore::open`/exit-code table reused verbatim from `run_plan_issue` for `run_execute_issue`. `use std::io::{self, Write}`/`std::process::ExitCode` `:1`–`:2`.
- `bollard`/`futures-util` confirmed master-crate deps (used by the merged `lane.rs:28`–`:34`); `LaneContainer` is reused, NOT reimplemented. **No new workspace dependency.**

**4. YAGNI / scope-boundary audit:** No Verify gate (#49). No PR create/commit/push (`run_execute_stage`/`run_execute_via_container`/`run_execute_issue` contain zero git-write calls; `pr_number`/`pr_url` are carried forward from the JobRow unchanged — that is #50). No duplicate-dispatch guard (#51). No `StageOutput`/`StageId`/`ReasonCode`/`StageStatus`/schema change (D1; changed-files/risk ride in the existing `evidence[]`). No migration (D2; `schema_version` stays 3; only the existing `container_id` column is written). No new module (the gate family stays in `plan_gate.rs`, D4). `gate_plan`/`run_plan_stage` are behaviour-preserving: `gate_plan` is the wrapper proven green in Task 2 Step 5; `run_plan_stage` is unchanged except its single `human_action(&outcome)` call becomes `human_action(&outcome, "plan")` (F2), with plan-path Workpad text byte-identical, proven by the green `orchestration_tests` in Task 3 Step 5. No hard-coded stage count (`execute` found by id). The `LaneContainer` is reused from #47 (not reimplemented) and its only new test is the Docker-opt-in one — the default path never spawns a container.

**5. Per-task cumulative test-count consistency:** baseline **386 passed, 1 ignored** (verified by awk-summing `cargo test --workspace` in this worktree at plan-authoring time: `passed=386 ignored=1`; this is the merged #45+#46+#47 suite, which already includes #47's self-skipping `lane_container_runs_a_shell_in_ubuntu_when_docker_optin` as a passing skip). Task 1 = 386 (docs only, no tests). Task 2 `plan_gate::gate_tests` new = **6** (`gate_execute_proceeds_on_success_with_execute_stage`, `gate_execute_rejects_a_plan_artifact_as_invalid_stage_output`, `gate_execute_pending_blocked_failed_carry_their_codes`, `gate_execute_blocking_follow_up_forces_blocked_even_on_success`, `gate_plan_still_rejects_an_execute_artifact_unchanged`, `gate_stage_is_id_parameterized_for_both_stages`) → 386 + 6 = **392**; the 12 pre-existing #46 `gate_tests` + 11 `runner_tests` + 6 `orchestration_tests` are *re-run unchanged-green*, NOT added (the `gate_plan` wrapper preserves behaviour) — no double-count. Task 3 `plan_gate::orchestration_tests` new = **4** (`execute_stage_proceeds_and_workpad_is_executing`, `execute_stage_requires_a_prior_run_lane_worktree`, `execute_stage_no_claimed_job_is_an_error`, `execute_stage_missing_execute_json_is_failed_no_pr_side_effects`) → 392 + 4 = **396**. Task 4 `plan_gate::orchestration_tests` new = **4** (`execute_json_is_schema_validated_via_reused_parse_stage_output`, `execute_stage_misrouted_plan_artifact_is_failed`, `execute_stage_carries_changed_files_and_risk_in_evidence_no_schema_change`, `execute_artifact_dir_stays_git_excluded_tracked_change_visible`) → 396 + 4 = **400**. Task 5 `plan_gate::orchestration_tests` new = **2** (`execute_via_lane_container_persists_container_id_when_docker_optin` — self-skips when `OVERMIND_DOCKER_TESTS` unset, counts as **passed** in CI exactly like #47's already-baseline `lane_container_runs_a_shell_in_ubuntu_when_docker_optin`; `shell_execute_path_persists_no_container_id`) → 400 + 2 = **402**. Tasks 6 & 7 add no unit tests (the CLI handler is covered by `orchestration_tests` + the opt-in `slice48_e2e.sh`). **Final = 386 + 16 = 402 passed, 1 ignored** (6 + 4 + 4 + 2 = 16 new; gate_tests 12→18, runner_tests 11 unchanged, orchestration_tests 6→16). The "1 ignored" is the pre-existing #45/#46/#47 ignored test, unchanged by this slice.

---

## Plan review fixes (2026-05-17)

- **F1 (MAJOR)** Docker opt-in test asserted `GateOutcome::Proceed` — dishonest: the Phase 2a container has no host bind mount so `execute.json` never reaches the host. → Changed assertion to `GateOutcome::Failed(ReasonCode::InvalidStageOutput)`; added comment pinning the Phase 2a fail-closed outcome; kept/strengthened `container_id`/`worktree_path`/`branch_name` assertions. Added Phase 2a wiring-only paragraph to D5 and Locked-decision notes. Test count unchanged.
- **F2 (MAJOR)** `human_action` was plan-flavoured (pointed at `plan.log` for execute failures) and took no stage param. → Parameterized to `fn human_action(g: &GateOutcome, stage: &str) -> String`; `stage=="plan"` branches are byte-identical to the original strings (`"Plan accepted; advancing toward Execute."` / `"Plan stage produced no valid Stage Output (reason \`{c}\`): inspect .overmind/logs/plan.log."`); other stages use `format!("{stage} stage …")`. Updated `run_plan_stage` call to `human_action(&outcome, "plan")` and `run_execute_stage` call to `human_action(&outcome, "execute")`. Prose updated everywhere that claimed `run_plan_stage` is "byte-unchanged" to the precise statement. Added F2 note to Locked-decision notes.
- **F3 (MINOR)** Task 3 Step 5 used a `git diff | grep` to "prove" `run_plan_stage` body untouched — unsound (misses semantic regressions). → Replaced with the correct behavioural proof: `cargo test -p overmind --lib plan_gate::runner_tests plan_gate::orchestration_tests 2>&1 | tail -6` expected `17 passed`; noted the one intentional change (F2 one-liner).
- **F4 (MINOR)** Task 7 smoke did not assert AC4/D3 (no `gh pr create/edit`). → Added a `grep -qiE 'pr create|pr edit' "$OVERMIND_GH_LOG"` guard after the commit-count assertion; fails with a clear message if a PR is created/edited.
- **F5 (NIT)** `run_execute_via_container` (6 params) carried `#[allow(clippy::too_many_arguments)]` — inert (clippy only fires at 8+). → Removed the attr from `run_execute_via_container`'s literal code; kept it on the genuinely-7-arg `run_execute_stage` and `run_execute_cli`/handler. Updated Task 5 Step 5 prose.
- **F6 (NIT)** Task 1 Step 3 implied the `cargo test … docs` run validates CONTEXT.md prose. → Reworded to state it only confirms no code/compile broke (CONTEXT.md is untested by design, consistent with #46/#47).

---

## Execution-discovered plan defect

_(Any divergence found while implementing a task is recorded here — mirroring the #45/#46/#47 plans — not silently changed. Each item is detailed inline at its task; this is the consolidated index.)_

- **Task 3 — `human_action` Pending arm not parameterized (incomplete F2).** The original Step 3a code parameterized only the Proceed/Failed arms, leaving the Pending arm hard-coding "re-run the **plan** stage"; reached via `run_execute_stage` (`gate_execute → Pending`) it emitted a misleading plan-flavoured operator message on the execute path — the exact class F2 targeted. Fixed in code commit `f6ed082` (Pending now `stage`-branched: plan path byte-identical → `orchestration_tests` stay green; non-plan says "re-run the `{stage}` stage"); plan synced in `7ecc842`. Detail: inline note at Task 3 Step 3a.
- **Task 3 — Step 5 expected count internally inconsistent.** Step 5's "`17 passed`" was the pre-Task-3 count, contradicting Step 1 of the same task adding 4 `orchestration_tests`; corrected to "`21 passed`" (11 `runner_tests` + 10 `orchestration_tests`) with the preservation rationale spelled out (no behaviour impact — the preservation proof is the 11 runner + 6 pre-existing orchestration staying green). Plan synced in `7ecc842`.
- **Task 5 — Step 3 doc-comment triggered clippy `doc_lazy_continuation` + a `last_heartbeat_at` prose inaccuracy.** (1) The original doc-comment's backtick-prefixed first paragraph reads as a malformed list item under the Step 5 `-D warnings` gate (same lint as #46 Task 3) — reworded to plain prose, claims preserved. (2) It listed `last_heartbeat_at` among the fields "carried forward unchanged", but the code (correctly, per the `set_job_runtime` full-overwrite contract) refreshes it to `Some(now())` and also carries `pr_number`/`pr_url`. Fixed in code commit `313187a` (on top of Task 5 `51742ae`); plan synced in `0035aa6`. Detail: inline note before Task 5 Step 4.

- **Tasks 3 & 5 — render against the durable `JobRow.branch_name`, not a hardcoded format string (PR #55 gemini-code-assist, 2 medium, accepted).** Both `run_execute_stage` (Task 3 Step 3c) and `run_execute_via_container` (Task 5 Step 3) built `RenderVars.branch_name` via `format!("overmind/issue-{n}")` instead of the durable `JobRow.branch_name` persisted by #45/#47 `run-lane`. Use `job.branch_name` as the source of truth with the canonical format only as a `None` fallback — renders the execute stage against the ACTUAL lane branch, consistent with the plan's own durable-record-is-truth principle (the same principle the RuntimeFields full-rebuild defends). `run_plan_stage`'s branch_name is intentionally LEFT unchanged to preserve #46 behaviour-parity (D1) — aligning it belongs to a `run_plan_stage`-touching slice. Fixed + plan-synced in code commit `81a0e65`; behaviour-identical for all tests (fixtures seed `branch_name` == the format string), workspace 402/1 unchanged, clippy `-D warnings` clean. The other 4 gemini comments were evaluated and declined as out-of-#48-contract (2 HIGH = #47's run-to-completion+auto_remove `LaneContainer` reused unchanged per D5 → live container_id recovery + executing-before-container are Phase 2c concerns; 2 MEDIUM = the CLI re-check gives distinct early operator messages mirroring `run_plan_issue`, and `run_execute_stage` is the Task-3-locked self-contained reusable unit) — rationale recorded on the PR.

All five were behaviour-neutral on every pre-existing path (proven by the unchanged-green #45/#46/#47 suite + the 16 new tests), are pinned by tests, and the committed plan now byte-matches the committed code.

---

## Locked-decision notes for review (D1–D5)

The D1 generalization keeps `gate_plan` a behaviour-preserving wrapper (`gate_stage(StageId::Plan, o)`) so every existing #46 `gate_tests` (12) / `runner_tests` (11) / `orchestration_tests` (6) passes UNCHANGED — re-proven green in Task 2 Step 5; `run_plan_stage` is unchanged except its single `human_action(&outcome)` call becomes `human_action(&outcome, "plan")` (F2); the plan-path Workpad text is byte-identical (the `stage=="plan"` branch reproduces the original strings), proven by the green `orchestration_tests` (Task 3 Step 5). D2 adds no migration (`schema_version` stays 3; `heartbeat_db.rs` assertions unchanged — #47 already at 3). D3 freezes #48 as DRAFT-only: no `git commit`/`push`/`gh pr create`; the per-worktree `core.excludesFile` from #47 keeps `.overmind/` (and therefore the `pr/` drafts + `execute.json`) out of `git status` while the tracked-file modification IS visible — exclusion asserted via `git status --porcelain` cleanliness, never `git check-ignore` (git 2.43 limitation, documented in #47). D4: `Proceed` is mapped to `WorkpadState::Executing` explicitly in `run_execute_stage`'s caller because `GateOutcome::workpad_state()` is hard-coded plan-specific (`Proceed → "planning"`); changing `workpad_state()` would silently regress the plan path, so it is left unchanged and the execute caller owns the explicit map (Pending/Blocked/Failed map via their typed states, which are stage-agnostic). D5: the agent path spawns #47's `LaneContainer` (reused, not reimplemented) and persists `container_id` via a FULL `set_job_runtime` rebuilt from the durable `JobRow` (a partial would NULL the #47-persisted lane fields — `set_job_runtime` is a documented full overwrite); the shell path is unaffected; the gate decides the outcome from `execute.json`, never the provider or the container exit code; the `LaneContainer` test is `OVERMIND_DOCKER_TESTS=1`-gated so CI without Docker stays green. **Phase 2a wiring-only honest outcome (F1 resolution):** The agent-runner path is wiring-only in Phase 2a and always Fails closed — the `ubuntu:24.04` container has `auto_remove=true` and NO host bind mount (that is Phase 2c), so its `execute.json` never reaches the host worktree. #48's `execute_via_lane_container_persists_container_id_when_docker_optin` test asserts `GateOutcome::Failed(ReasonCode::InvalidStageOutput)`, proving the container_id wiring and the gate's fail-closed behavior, NOT a green agent pipeline. The proven green path is `Runner::Shell`. Test count unchanged.

**Resolved concerns (F2 resolution):** `human_action` is now stage-parameterized (`fn human_action(g: &GateOutcome, stage: &str) -> String`) — the `stage=="plan"` branches preserve the exact original strings byte-for-byte so the green `orchestration_tests` confirm the plan path is unchanged. The `run_plan_stage` call site becomes `human_action(&outcome, "plan")`; the `run_execute_stage` call site uses `human_action(&outcome, "execute")`, which emits a stage-accurate log reference in the `Failed` arm.

**Remaining concern:**
1. **CLI stdout label vs `GateOutcome::workpad_state()`.** The `execute-issue` handler prints `executing` for `Proceed` (matching the real Workpad state `run_execute_stage` wrote) but `outcome.workpad_state()` for the non-proceed outcomes. This is internally consistent (Pending/Blocked/Failed's `workpad_state()` is stage-agnostic) but means the CLI special-cases `Proceed`. The alternative — a stage-parameterized `workpad_state(stage)` — would touch the shared `GateOutcome` API used by the plan path and `run_lane_cli`. Flagged for the reviewer to confirm the CLI-side special-case is acceptable vs a shared-API change.
2. **`run_execute_via_container` re-reads the job + re-renders the workflow that `run_execute_stage` then reads/renders again.** This is a deliberate mirror of the gh-before-runtime / presence-check duplication the merged `run_plan_issue`/`run_plan_stage` already have (the precondition is checked early for a clear message; `run_execute_stage` re-reads for correctness). It is one extra `find_job_by_issue` + one extra `workflow::load`/`render` on the agent path only. Flagged as a known, intentional small redundancy consistent with the merged codebase's pattern — the reviewer should confirm it is acceptable rather than introducing a shared "resolved job + rendered execute stage" struct (which would be a larger refactor touching the plan path).
