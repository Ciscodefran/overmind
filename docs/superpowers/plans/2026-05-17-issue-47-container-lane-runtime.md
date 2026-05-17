# Issue 47 — Single-account container lane runtime + artifact collection Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a single-account, single-lane **Lane** runtime that owns a git **worktree**, a resolved **Artifact Dir**, and a **Runtime Durable Record**. The lane creates the worktree + branch `overmind/issue-<N>`, writes a worktree-local git-exclude for the resolved artifact dir, scaffolds the full `.overmind/` **Artifact Tree** skeleton (`issue.json`, `workflow.json`, empty `stages/`, `logs/`, `pr/` dirs), persists all 12 durable-state fields (7 new columns added by migration v3), and runs **#46's `run_plan_stage` unchanged** inside the worktree against real artifacts/logs. A real `bollard` `ubuntu:24.04` container backing for agent runners is implemented and unit-tested but gated behind `OVERMIND_DOCKER_TESTS=1`; the default unit tests + the slice47 functional smoke prove the worktree+artifact+durable+exclude pipeline with a provider-agnostic **shell** stage (no real agent in CI). No provider branches anywhere: the lane and container depend only on the stage id + the `StageRunner` contract, never on `Runner::Claude` vs `Runner::Codex` to decide an outcome.

**Architecture:** One new master module, `lane`, behind a small interface, plus an additive durable-state migration and a workflow manifest field. `lane` owns `Lane` (the worktree path + resolved artifact dir + the seven runtime durable fields), `lane_base` (computes the collision-safe worktree base dir: `SHA-256(canonical git common-dir)` → 8-hex-digit suffix under `TMPDIR`; shared by `ensure_worktree` and the CLI handler so neither can diverge), `ensure_worktree` (idempotent `git worktree add` with a deterministic path + branch; best-effort `git worktree prune` before add clears stale admin entries; a stale non-worktree dir at the path is `remove_dir_all`'d before `worktree add` — no `-f/--force` to avoid clobbering live worktrees), `write_worktree_exclude` (a genuinely per-worktree `core.excludesFile` via `extensions.worktreeConfig` + `git config --worktree` → a per-worktree `<gitdir>/overmind-exclude` file, for the resolved artifact dir — never the shared `.git/info/exclude` which git commondir-redirects for linked worktrees, never the tracked `.gitignore`), `scaffold_artifact_tree` (writes `issue.json` + `workflow.json`, creates the empty `stages/`,`logs/`,`pr/` dirs — it does NOT write `execute.json`/`verify.json`/`pr/*` contents; those are #48/#49/#50), and `LaneContainer` (a provider-agnostic `bollard` `ubuntu:24.04` spawner for agent runners, opt-in-tested only). `state` gains migration v3 (7 nullable `TEXT` columns: `worktree_path, container_id, stage_output_path, branch_name, pr_number, pr_url, last_heartbeat_at`), `JobRow` gains the 7 matching `Option<String>` fields with NULL-safe read/write, and a focused `set_job_runtime` setter (the existing `set_job_state` signature is untouched). `workflow` gains `pub artifact_dir: Option<String>` (keeping `deny_unknown_fields`, default resolving to `.overmind`). #46's `LocalStageRunner` is parameterized by an artifact-root (`with_artifact_dir`, keeping `new` defaulting to `.overmind`) so every #46 test stays green unchanged, and `run_plan_stage` is reused — not reimplemented — inside the lane. A `run-lane` CLI verb mirrors the `plan-issue` gh-before-runtime handler.

**Tech Stack:** Rust 2021, tokio (current-thread on the master), `serde` + `serde_json` (the `issue.json`/`workflow.json` artifacts + the manifest field), `serde_yml` (the manifest), `rusqlite` via the existing `StateStore` (the additive v3 migration), `bollard` 0.17 (the `ubuntu:24.04` agent-runner container — already a master-crate workspace dependency, used by the worker `DockerSpawner`), `futures-util` (bollard streaming — already a master-crate dependency), `sha2` 0.10 (`lane_base`: SHA-256 of the canonicalized git common-dir for collision-safe worktree base naming — already a master-crate workspace dependency), `git` shelled via `std::process::Command` in `tokio::task::spawn_blocking` (mirrors `state.rs`/`GhWorkpadStore`/`repo_default_branch`), `chrono`/`uuid` (timestamps/ids), `tempfile` (test fixtures). The lane talks to the filesystem (the worktree + the `.overmind/` tree + the per-worktree exclude), to `git` (worktree add/branch), to SQLite (the durable record), and — only on the Docker-opt-in path — to `/var/run/docker.sock`. **No new workspace dependencies** (`bollard`/`futures-util`/`sha2`/`tempfile`/`async-trait`/`serde`/`serde_json`/`serde_yml`/`rusqlite`/`anyhow`/`chrono`/`uuid` are all already in `crates/master/Cargo.toml`; dev-dep `regex` already present).

**Issue:** [#47 — Phase 2a Impl 3: Single-account container lane runtime + artifact collection](https://github.com/Ciscodefran/overmind/issues/47) (Parent: #40; Blocked-by #45 (merged) + #46 (merged); preserves #39 umbrella invariants and `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md`). Type AFK.

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Lane", "Artifact Tree", "Artifact Dir", "Runtime Durable Record".

---

## HITL-significant decisions (read before implementing)

These are the controller-locked architecture decisions D1–D5. They are the contract the adversarial reviewer checks against — frozen here so the schema/contract is explicit, not an emergent property of the code. Any divergence found during execution is recorded in the "Execution-discovered plan defect" section, not silently changed.

### D1 — `Lane` abstraction; Docker-backed agent runner is opt-in-tested; the proven path is shell

`Lane` owns the worktree path, the resolved artifact dir, and the seven runtime durable fields. Stage execution happens **inside the lane's worktree** (the `repo_path` passed to `run_plan_stage` is the worktree path, not the original checkout). A real `bollard` `ubuntu:24.04` container (`LaneContainer`) IS implemented for agent runners (AC1: "Ubuntu container ... hosts stage execution") and unit-tested, but **gated behind `OVERMIND_DOCKER_TESTS=1`** exactly mirroring the worker `docker.rs` convention (`fn docker_or_skip()`), so CI without Docker stays green. The default unit tests + the `slice47_e2e.sh` functional smoke prove the lane+worktree+artifact+durable+exclude pipeline using a **shell** stage executed by #46's `LocalStageRunner` inside the created worktree (provider-agnostic, exactly mirroring #46's smoke). No real Claude/Codex/Gemini agent is spawned in CI. `LaneContainer` is provider-agnostic: it depends on the stage id + the `StageRunner` contract; it never branches on the provider to decide an outcome (its `match` is only over shell-vs-agent for *how the artifact is obtained*, exactly as #46's `LocalStageRunner` already does).

### D2 — Migration v3 (additive, backward-safe)

Migration v3 appends one `MIGRATIONS` tuple `(3, "ALTER TABLE jobs ADD COLUMN ...")` adding **seven nullable columns**: `worktree_path, container_id, stage_output_path, branch_name, pr_number, pr_url, last_heartbeat_at`, all `TEXT NULL` (no `NOT NULL`, no default — existing rows get SQL `NULL`). `JobRow` gains the seven matching `pub <name>: Option<String>` fields (appended after `updated_at`, preserving field order). `claim_job` writes them (always `NULL` at claim time — the lane sets them later); `find_job_by_issue` reads them NULL-safely (`row.get::<_, Option<String>>(idx)?`). A focused `set_job_runtime(job_id, &RuntimeFields)` setter persists the seven fields in one `UPDATE`; **`set_job_state`'s signature is NOT changed**. `schema_version` max goes 2→3. `crates/master/tests/heartbeat_db.rs` asserts the version at two spots (line 56 `assert_eq!(version, 2)` and line 81 `assert_eq!(version, 2, ...)`) → both must become `3`. The `account`/`lane` durable requirement is already satisfied by the existing `account`/`lane` columns; `workflow snapshot hash` by `workflow_hash`; `Workpad comment id` by `workpad_comment_id`; `current stage` by `stage`; `job_id`/`attempt_id`/`issue number` by their existing columns. Only the seven above are new — that is the full 12-field durable record (5 pre-existing-mapped + 7 new). Migration ordering: v3 applies only when `3 > current` (the existing `run_migrations` loop already gates this); opening an already-v3 DB is a no-op; a v2 DB upgrades to v3; a fresh DB runs v1→v2→v3.

### D3 — `artifact_dir` workflow override (default `.overmind`), `LocalStageRunner` parameterized by artifact-root

Add `pub artifact_dir: Option<String>` to `WorkflowManifest` (top-level), with `#[serde(default, skip_serializing_if = "Option::is_none")]`, **keeping `#[serde(deny_unknown_fields)]`** (the field is added explicitly, so a manifest naming `artifact_dir` is accepted and any *other* unknown field is still rejected — strictness preserved). It resolves via `WorkflowManifest::artifact_dir_resolved() -> &str` returning `self.artifact_dir.as_deref().unwrap_or(".overmind")`. #46's `LocalStageRunner` is parameterized by an artifact-root: a new field `artifact_root: PathBuf` plus a new constructor `LocalStageRunner::with_artifact_dir(workdir: PathBuf, artifact_dir: &str) -> Self`; the existing `LocalStageRunner::new(workdir)` is kept and defaults `artifact_root` to `".overmind"` so **every existing #46 test stays green unchanged**. The two hard-coded `const STAGE_JSON_REL: &str = ".overmind/stages"` / `const STAGE_LOG_REL: &str = ".overmind/logs"` usages are replaced by instance methods that join the artifact-root with `stages`/`logs`; `read_artifact` becomes a method (or takes the artifact-root) so the parameterized root is threaded. `run_plan_stage` is unchanged in signature (it already takes `&dyn StageRunner` — the caller decides which runner to build); the lane constructs `LocalStageRunner::with_artifact_dir(worktree_path, resolved_dir)`. The resolved artifact dir is ALWAYS git-excluded (the worktree-local exclude line is written for whatever the resolved dir is) and never committed.

### D4 — `run-lane <issue-number> --repo-path P` CLI verb (gh-before-runtime, reuses `run_plan_stage`)

`run-lane` mirrors `plan-issue`/`claim-issue` exactly: resolve `GhWorkpadStore::from_repo_path` synchronously before the tokio current-thread runtime (it shells `gh`, blocking); reuse `store.slug()` + `repo_default_branch(repo_path)`; build the runtime; open `StateStore`; find the claimed `JobRow` (presence check — `run_plan_stage` re-reads it); compute the collision-safe worktree base via `lane::lane_base(repo_path)` (SHA-256 of canonicalized git common-dir, identical formula to `ensure_worktree` — the single source of truth so CLI and library cannot diverge); create the git worktree + branch `overmind/issue-<N>`; write the worktree-local `info/exclude` for the resolved artifact dir; scaffold the artifact tree (`issue.json` + `workflow.json` + empty `stages/`,`logs/`,`pr/`); persist the runtime durable fields via `set_job_runtime`; then run the **plan** stage inside the lane via #46's `run_plan_stage` (REUSED, not reimplemented), passing the **worktree path** as `repo_path` and a `LocalStageRunner::with_artifact_dir(worktree, resolved_dir)`. Loud exit, mirroring #46: every gate outcome (proceed/pending/blocked/failed) → exit 0 with a loud stdout line; no-claimed-job → exit 2 with a clear message; infrastructure failure (gh/sqlite/git/io) → exit 1; config load failure → exit 2. Execute/Verify/PR are #48/#49/#50 — only the plan stage proves the lane.

### D5 — Scope boundary

#47 does NOT implement Execute or Verify stage logic (#48/#49), PR create/update (#50), or the duplicate-dispatch guard (#51). It does NOT write `execute.json`/`verify.json`/`pr/title.md`/`pr/body.md` *contents* — `scaffold_artifact_tree` only creates the empty `stages/`,`logs/`,`pr/` directories plus `issue.json` and `workflow.json`. The stage count is NOT hard-coded anywhere (the lane derives the plan stage from the rendered workflow exactly as #46 does, via `.iter().find(|s| s.id == "plan")`; it never assumes "3 stages"). Clean seams are left for #48 (Execute — needs the worktree + `pr/` dir, fills `LocalStageRunner`'s agent-spawn use via `LaneContainer`), #49 (Verify — needs `logs/`/`stages/` writable + the exclude), #50 (PR create — reads the persisted `branch_name`; sets `pr_number`/`pr_url` via `set_job_runtime`), #51 (smoke + dup-guard — reads `JobRow.state`/`branch_name`/`pr_url` via `find_job_by_issue`).

This contract is frozen for the slice.

---

## File map

**Create:**
- `crates/master/src/lane.rs` — `Lane`, `RuntimeFields`, `lane_base` (collision-safe worktree base via SHA-256 of git common-dir), `ensure_worktree` (idempotent worktree+branch; prune-then-add recovery), `write_worktree_exclude` (per-worktree `core.excludesFile` → `<gitdir>/overmind-exclude`, not the commondir-shared `info/exclude`), `scaffold_artifact_tree` (`issue.json`/`workflow.json` + empty `stages/`,`logs/`,`pr/`), `run_lane` orchestration (reuses `run_plan_stage`), `LaneContainer` (provider-agnostic `bollard` `ubuntu:24.04`, `OVERMIND_DOCKER_TESTS=1`-gated test only).
- `scripts/test/slice47_e2e.sh` — opt-in (`OVERMIND_E2E=1`) end-to-end smoke (mirror `slice46_e2e.sh`): a plannable issue → lane worktree created + branch + per-worktree exclude written + artifact tree scaffolded + a shell `plan` stage runs inside the worktree → Workpad `planning`/proceed + durable runtime fields persisted + `git status` clean (artifact dir excluded).

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod lane;` (alphabetical: after `job_transport`, before `nfs`).
- `crates/master/src/state.rs` — migration v3 (7 nullable `TEXT` columns); `JobRow` + 7 `Option<String>` fields; `RuntimeFields` struct; NULL-safe `find_job_by_issue` read + `claim_job` write of the new columns; `set_job_runtime` setter; v3 idempotency unit test.
- `crates/master/src/workflow.rs` — `pub artifact_dir: Option<String>` on `WorkflowManifest` (deny_unknown_fields preserved); `artifact_dir_resolved()`; tests.
- `crates/master/src/plan_gate.rs` — `LocalStageRunner` `artifact_root` field + `with_artifact_dir` constructor; `new` keeps `.overmind` default; the two `STAGE_JSON_REL`/`STAGE_LOG_REL` consts become instance-rooted; `read_artifact` threads the root. No #46 test changes.
- `crates/master/src/main.rs` — `RunLane` subcommand + `run_lane` handler (gh-before-runtime; mirror `run_plan_issue`).
- `crates/master/tests/heartbeat_db.rs` — bump the two `schema_version` assertions 2→3 (lines 56 and 81).
- `crates/master/src/claim.rs` — `JobRow { ... }` constructor at line 176 gains the 7 new fields (all `None` at claim time).
- `crates/master/tests/jobs_state.rs` — the `sample()` `JobRow` fixture (line 13) gains the 7 new fields.
- `CONTEXT.md` — Phase 2a domain terms (Lane, Artifact Tree, Artifact Dir, Runtime Durable Record) + relationships.

**Regression net (must stay green):** `cargo test --workspace` (baseline at branch point: **361 passed, 1 ignored, 0 failed** — confirmed by running it in this worktree; this includes the merged #45 + #46). The migration is additive and backward-safe; `JobRow`'s `PartialEq, Eq` derives mean every existing `JobRow {...}` constructor/fixture across the workspace must add the 7 new fields so the suite compiles (enumerated: `crates/master/src/claim.rs:176`, `crates/master/src/plan_gate.rs:954` (orchestration test), `crates/master/tests/jobs_state.rs:13`; the two read sites `crates/master/src/state.rs:391` and the production `claim_job` write are updated in Task 2 itself).

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are already in an isolated worktree (`.claude/worktrees/issue-47-container-lane-runtime`, branch `worktree-issue-47-container-lane-runtime`, branched fresh from `origin/main` — which **includes** the merged #45 + #46). Do **not** create a new branch.

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **361 passed, 1 ignored, 0 failed** (the regression baseline this slice must preserve; verified in this worktree at plan-authoring time).

Baseline = 361 passed / 1 ignored is the *code* test count; it is unaffected by the plan-doc commit (docs only). All per-task cumulative counts below are relative to this 361.

Note on the worktree-local exclude: Task 5 uses **per-worktree config `core.excludesFile`** (via `extensions.worktreeConfig=true`) to git-exclude the resolved artifact dir for this linked worktree only — NOT `$GIT_DIR/info/exclude`, which git 2.43 treats as commondir-shared for linked worktrees (see _Execution-discovered plan defect_ section at the end). The pattern is written to a custom `<per-worktree-gitdir>/overmind-exclude` file (an arbitrary filename directly under `.git/worktrees/<name>/` — genuinely per-worktree and not redirected). On **git 2.43** (confirmed: `git --version` = `git version 2.43.0`), `git check-ignore` does NOT honor per-worktree `core.excludesFile`; exclusion is asserted via `git status --porcelain` cleanliness instead.

---

## Task 1: Domain language + module scaffolding

Land the docs and compile-only scaffolding so later tasks have a stable module path and the `CONTEXT.md` vocabulary is the contract reviewers check against. No logic yet.

**Files:**
- Modify: `CONTEXT.md`
- Modify: `crates/master/src/lib.rs`
- Create: `crates/master/src/lane.rs`

- [ ] **Step 1: Extend `CONTEXT.md` with the #47 domain language**

In `CONTEXT.md`, insert the following four term blocks immediately **after** the `**Reason Code**:` block's `_Avoid_:` line (line 89, `_Avoid_: error string, status message, free-text reason`) and immediately **before** the `## Relationships` heading (line 91):

```markdown
**Lane**:
A single-account, single-lane runtime that owns a git **worktree**, a resolved **Artifact Dir**, and a **Runtime Durable Record**. The Plan **Stage** runs *inside* the lane's worktree via the provider-agnostic **Stage Runner**. Phase 2a is one account / one lane / Ubuntu only; the lane never branches on the runner provider to decide an outcome.
_Avoid_: container session, sandbox, executor, slot

**Artifact Tree**:
The `.overmind/` (or workflow-overridden) directory the lane scaffolds inside the worktree: `issue.json`, `workflow.json`, and the empty `stages/`, `logs/`, `pr/` directories. Stages write `stages/<id>.json` + `logs/<id>.log` at run time; #47 only writes `issue.json`/`workflow.json` and creates the empty dirs (Execute/Verify/PR contents are later slices).
_Avoid_: workspace, output folder, scratch dir, .overmind blob

**Artifact Dir**:
The single directory the **Artifact Tree** lives under. Workflow-provided (`artifact_dir` in the **Workflow Manifest**), defaulting to `.overmind`. Always git-excluded via per-worktree config `core.excludesFile` (never the shared `info/exclude`) and never committed; the **Stage Runner** is parameterized by it.
_Avoid_: artifact path, .overmind constant, output root

**Runtime Durable Record**:
The master's durable row for a job's runtime: the existing **Lane Claim** columns plus the seven runtime fields `worktree_path`, `container_id`, `stage_output_path`, `branch_name`, `pr_number`, `pr_url`, `last_heartbeat_at`. Persists all twelve PRD-listed fields for Phase 2c recovery (Phase 2a only writes the record; it does not auto-recover from it).
_Avoid_: lane state, job cache, recovery blob, runtime struct
```

- [ ] **Step 2: Extend the `## Relationships` section of `CONTEXT.md`**

At the end of the `## Relationships` list in `CONTEXT.md` (after the line beginning `- #46 only parses follow_up_requests; ...`, line 110), append:

```markdown
- The master runs the Plan **Stage** inside a single-account **Lane** that owns a git **worktree**, the resolved **Artifact Dir**, and the **Runtime Durable Record**; the lane reuses the provider-agnostic **Stage Runner** + **Plan Gate** unchanged, passing the worktree as the working directory — it never reimplements the gate and never branches on the runner provider.
- The **Lane** scaffolds the **Artifact Tree** (`issue.json`, `workflow.json`, empty `stages/`,`logs/`,`pr/`), git-excludes the **Artifact Dir** via per-worktree config `core.excludesFile` pointing at a genuinely per-worktree `<gitdir>/overmind-exclude` file (enabled by `extensions.worktreeConfig=true`; never the shared `.git/info/exclude`, never the tracked `.gitignore`), and persists the **Runtime Durable Record** before the stage runs. Execute/Verify/PR artifact contents are later slices (#48/#49/#50).
- A real Ubuntu (`ubuntu:24.04`) container backs agent runners inside the **Lane** (implemented + opt-in-tested behind `OVERMIND_DOCKER_TESTS=1`); the default tests and the slice47 smoke prove the lane pipeline with a provider-agnostic shell stage, mirroring #46.
```

- [ ] **Step 3: Declare the module**

In `crates/master/src/lib.rs`, the module list is currently:

```rust
pub mod amqp;
pub mod bootstrap;
pub mod claim;
pub mod config;
pub mod daemon;
pub mod heartbeat;
pub mod job_transport;
pub mod nfs;
pub mod plan_gate;
pub mod protocol;
pub mod registry;
pub mod stage;
pub mod state;
pub mod submit;
pub mod tracer;
pub mod verify;
pub mod workflow;
pub mod workpad;
```

Change it to (keep alphabetical ordering — `lane` after `job_transport`, before `nfs`):

```rust
pub mod amqp;
pub mod bootstrap;
pub mod claim;
pub mod config;
pub mod daemon;
pub mod heartbeat;
pub mod job_transport;
pub mod lane;
pub mod nfs;
pub mod plan_gate;
pub mod protocol;
pub mod registry;
pub mod stage;
pub mod state;
pub mod submit;
pub mod tracer;
pub mod verify;
pub mod workflow;
pub mod workpad;
```

- [ ] **Step 4: Create the module file with a compile-only doc-comment stub**

Create `crates/master/src/lane.rs`:

```rust
//! Lane — Issue #47.
//!
//! The single-account, single-lane runtime. A `Lane` owns a git
//! worktree, a resolved Artifact Dir, and the Runtime Durable Record.
//! It creates the worktree + branch `overmind/issue-<N>`, writes a
//! genuinely per-worktree exclude for the resolved artifact dir via
//! per-worktree config `core.excludesFile` (never the shared
//! `.git/info/exclude` — which is commondir-redirected on git 2.43 for
//! linked worktrees — and never the tracked `.gitignore`), scaffolds
//! the `.overmind/` Artifact Tree (`issue.json`, `workflow.json`, empty
//! `stages/`,`logs/`,`pr/`), persists the seven runtime durable fields,
//! then runs the Plan stage INSIDE the worktree by REUSING #46's
//! `plan_gate::run_plan_stage` (never reimplemented). A real `bollard`
//! `ubuntu:24.04` container (`LaneContainer`) backs agent runners; it
//! is provider-agnostic (depends on the stage id + the StageRunner
//! contract, never on the provider) and its test is gated behind
//! `OVERMIND_DOCKER_TESTS=1` (mirroring the worker `docker.rs`
//! convention) so CI without Docker stays green — the default tests +
//! the slice47 smoke prove the pipeline with a shell stage.
//! Execute/Verify/PR are #48/#49/#50.
//! See `docs/superpowers/plans/2026-05-17-issue-47-container-lane-runtime.md`.
```

- [ ] **Step 5: Verify it compiles and the suite is still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — still **361 passed, 1 ignored** (the new module is an empty doc-comment file; no behavior change).

- [ ] **Step 6: Commit**

```bash
git add CONTEXT.md crates/master/src/lib.rs crates/master/src/lane.rs
git commit -m "$(cat <<'EOF'
Issue 47: scaffolding — domain language + lane module

Add Phase 2a domain terms (Lane, Artifact Tree, Artifact Dir, Runtime
Durable Record) and relationships to CONTEXT.md. Declare the empty
lane module (bollard/futures-util already master deps). No behavior
change.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: `state` — migration v3 + 7 `JobRow` runtime fields + `set_job_runtime`

Append migration v3 (7 nullable `TEXT` columns), add the 7 `Option<String>` `JobRow` fields with NULL-safe read/write, add a focused `set_job_runtime` setter (leaving `set_job_state` untouched), update every `JobRow {...}` constructor/fixture across the workspace so the suite compiles, and bump the `heartbeat_db.rs` version assertions 2→3. Pure additive persistence.

**Files:**
- Modify: `crates/master/src/state.rs`
- Modify: `crates/master/src/claim.rs`
- Modify: `crates/master/src/plan_gate.rs`
- Modify: `crates/master/tests/jobs_state.rs`
- Modify: `crates/master/tests/heartbeat_db.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/state.rs` (at the end of the file, after `run_migrations`):

```rust
#[cfg(test)]
mod v3_tests {
    use super::*;

    fn row(issue: i64, job: &str) -> JobRow {
        JobRow {
            job_id: job.to_string(),
            attempt_id: format!("{job}-att-1"),
            issue_number: issue,
            state: "claimed".to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-1".to_string(),
            lane: "lane-0".to_string(),
            stage: "plan".to_string(),
            workpad_comment_id: "1001".to_string(),
            created_at: "2026-05-17T00:00:00Z".to_string(),
            updated_at: "2026-05-17T00:00:00Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    #[test]
    fn fresh_db_runs_v1_v2_v3_and_jobs_has_runtime_columns() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 3, "fresh DB ends at v3");
        let mut cols = conn
            .prepare("SELECT name FROM pragma_table_info('jobs') ORDER BY cid")
            .unwrap();
        let names: Vec<String> = cols
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for c in [
            "worktree_path",
            "container_id",
            "stage_output_path",
            "branch_name",
            "pr_number",
            "pr_url",
            "last_heartbeat_at",
        ] {
            assert!(names.contains(&c.to_string()), "jobs has column {c}: {names:?}");
        }
    }

    #[test]
    fn v3_is_idempotent_across_reruns() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        run_migrations(&mut conn).unwrap();
        run_migrations(&mut conn).unwrap();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 3, "re-running migrations stays at v3");
    }

    #[test]
    fn v2_db_upgrades_to_v3_preserving_rows() {
        // Build a v2-only DB by running just the first two migrations,
        // insert a v2-shape row, then run the full set: v3 must apply
        // additively and the pre-existing row must survive with NULL
        // runtime columns.
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_version (version INTEGER NOT NULL PRIMARY KEY);",
        )
        .unwrap();
        for (v, sql) in &MIGRATIONS[..2] {
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_version(version) VALUES (?1)", [v])
                .unwrap();
        }
        conn.execute(
            "INSERT INTO jobs (job_id, attempt_id, issue_number, state,
               workflow_ref, workflow_hash, account, lane, stage,
               workpad_comment_id, created_at, updated_at)
             VALUES ('j','j-1',47,'claimed','w@h','hash','a','0','plan',
               '1001','t','t')",
            [],
        )
        .unwrap();
        run_migrations(&mut conn).unwrap();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 3);
        let (state, worktree): (String, Option<String>) = conn
            .query_row(
                "SELECT state, worktree_path FROM jobs WHERE job_id='j'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "claimed", "pre-v3 row survived");
        assert_eq!(worktree, None, "new column is NULL for old rows");
    }

    #[tokio::test]
    async fn set_job_runtime_persists_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store.claim_job(&row(47, "job-a")).await.unwrap();
        // Claimed row has NULL runtime fields.
        let before = store.find_job_by_issue(47).await.unwrap().unwrap();
        assert_eq!(before.worktree_path, None);
        assert_eq!(before.branch_name, None);
        // set_job_runtime persists all seven; set_job_state is untouched.
        let rt = RuntimeFields {
            worktree_path: Some("/tmp/wt/issue-47".into()),
            container_id: Some("ctr-abc".into()),
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-47".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T01:00:00Z".into()),
        };
        store.set_job_runtime("job-a", &rt).await.unwrap();
        let after = store.find_job_by_issue(47).await.unwrap().unwrap();
        assert_eq!(after.worktree_path.as_deref(), Some("/tmp/wt/issue-47"));
        assert_eq!(after.container_id.as_deref(), Some("ctr-abc"));
        assert_eq!(after.stage_output_path.as_deref(), Some(".overmind/stages"));
        assert_eq!(after.branch_name.as_deref(), Some("overmind/issue-47"));
        assert_eq!(after.pr_number, None);
        assert_eq!(after.pr_url, None);
        assert_eq!(
            after.last_heartbeat_at.as_deref(),
            Some("2026-05-17T01:00:00Z")
        );
        // State columns untouched by set_job_runtime.
        assert_eq!(after.state, "claimed");
        assert_eq!(after.stage, "plan");
    }

    #[tokio::test]
    async fn set_job_runtime_is_a_full_overwrite_clearing_prior_values() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store.claim_job(&row(47, "job-a")).await.unwrap();
        // First call sets worktree_path/branch_name; pr_number stays NULL.
        let first = RuntimeFields {
            worktree_path: Some("/tmp/wt/issue-47".into()),
            container_id: Some("ctr-1".into()),
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-47".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T01:00:00Z".into()),
        };
        store.set_job_runtime("job-a", &first).await.unwrap();
        // Second call (the #50-style partial mistake): only pr_number/pr_url
        // set, the rest left None. The documented contract is a FULL
        // overwrite, so the previously-set fields MUST be cleared to NULL.
        let second = RuntimeFields {
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: Some("123".into()),
            pr_url: Some("https://github.com/x/y/pull/123".into()),
            last_heartbeat_at: None,
        };
        store.set_job_runtime("job-a", &second).await.unwrap();
        let after = store.find_job_by_issue(47).await.unwrap().unwrap();
        // Prior values cleared (full-overwrite contract, documented on
        // set_job_runtime) — pins the #50 partial-update footgun.
        assert_eq!(after.worktree_path, None, "prior worktree_path cleared");
        assert_eq!(after.container_id, None);
        assert_eq!(after.branch_name, None);
        assert_eq!(after.last_heartbeat_at, None);
        // The fields set in the second call persisted.
        assert_eq!(after.pr_number.as_deref(), Some("123"));
        assert_eq!(
            after.pr_url.as_deref(),
            Some("https://github.com/x/y/pull/123")
        );
        // State columns still untouched by set_job_runtime.
        assert_eq!(after.state, "claimed");
        assert_eq!(after.stage, "plan");
    }

    #[tokio::test]
    async fn set_job_runtime_on_missing_job_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let rt = RuntimeFields {
            worktree_path: Some("/tmp/x".into()),
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        let err = store.set_job_runtime("nope", &rt).await;
        assert!(err.is_err(), "updating a non-existent job must fail loudly");
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib state::v3_tests 2>&1 | tail -20`
Expected: FAIL — compile error: `RuntimeFields` not defined; `JobRow` has no field `worktree_path`; `set_job_runtime` not defined.

- [ ] **Step 3: Add the 7 `JobRow` fields**

In `crates/master/src/state.rs`, change the `JobRow` struct (currently ending with `pub updated_at: String,`) to append the 7 runtime fields:

```rust
/// One Lane Claim row (jobs table, migration v2) plus the runtime
/// durable fields (migration v3, Issue #47). The seven runtime fields
/// are `NULL` at claim time and set by the lane via `set_job_runtime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub state: String,
    pub workflow_ref: String,
    pub workflow_hash: String,
    pub account: String,
    pub lane: String,
    pub stage: String,
    pub workpad_comment_id: String,
    pub created_at: String,
    pub updated_at: String,
    // Runtime durable fields (migration v3, Issue #47). NULL until the
    // lane sets them; pr_number/pr_url stay NULL until #50.
    pub worktree_path: Option<String>,
    pub container_id: Option<String>,
    pub stage_output_path: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub last_heartbeat_at: Option<String>,
}

/// The seven runtime durable fields the lane sets after creating the
/// worktree/branch (and #50 sets pr_number/pr_url). A focused payload
/// for `set_job_runtime` so `set_job_state`'s signature is untouched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeFields {
    pub worktree_path: Option<String>,
    pub container_id: Option<String>,
    pub stage_output_path: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub last_heartbeat_at: Option<String>,
}
```

- [ ] **Step 4: NULL-safe write in `claim_job`**

In `crates/master/src/state.rs`, change `claim_job`'s `INSERT` so it writes the new columns (always `NULL` at claim time — the lane fills them later). Replace the `conn.execute(...)` body inside `claim_job` with:

```rust
            conn.execute(
                "INSERT INTO jobs
                   (job_id, attempt_id, issue_number, state, workflow_ref,
                    workflow_hash, account, lane, stage, workpad_comment_id,
                    created_at, updated_at,
                    worktree_path, container_id, stage_output_path,
                    branch_name, pr_number, pr_url, last_heartbeat_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,
                         ?13,?14,?15,?16,?17,?18,?19)",
                params![
                    r.job_id,
                    r.attempt_id,
                    r.issue_number,
                    r.state,
                    r.workflow_ref,
                    r.workflow_hash,
                    r.account,
                    r.lane,
                    r.stage,
                    r.workpad_comment_id,
                    r.created_at,
                    r.updated_at,
                    r.worktree_path,
                    r.container_id,
                    r.stage_output_path,
                    r.branch_name,
                    r.pr_number,
                    r.pr_url,
                    r.last_heartbeat_at
                ],
            )
            .with_context(|| format!("claiming job {}", r.job_id))?;
```

(`rusqlite`'s `ToSql` impl maps `Option<String>` to SQL `NULL` for `None` — no extra handling needed.)

- [ ] **Step 5: NULL-safe read in `find_job_by_issue`**

In `crates/master/src/state.rs`, change `find_job_by_issue`'s `SELECT` + the row closure to read the new columns NULL-safely. Replace the `prepare(...)` SQL and the `query_map` closure with:

```rust
            let mut stmt = conn
                .prepare(
                    "SELECT job_id, attempt_id, issue_number, state, workflow_ref,
                            workflow_hash, account, lane, stage, workpad_comment_id,
                            created_at, updated_at,
                            worktree_path, container_id, stage_output_path,
                            branch_name, pr_number, pr_url, last_heartbeat_at
                     FROM jobs WHERE issue_number = ?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                )
                .context("preparing find_job_by_issue")?;
            let mut rows = stmt
                .query_map([issue_number], |row| {
                    Ok(JobRow {
                        job_id: row.get(0)?,
                        attempt_id: row.get(1)?,
                        issue_number: row.get(2)?,
                        state: row.get(3)?,
                        workflow_ref: row.get(4)?,
                        workflow_hash: row.get(5)?,
                        account: row.get(6)?,
                        lane: row.get(7)?,
                        stage: row.get(8)?,
                        workpad_comment_id: row.get(9)?,
                        created_at: row.get(10)?,
                        updated_at: row.get(11)?,
                        worktree_path: row.get::<_, Option<String>>(12)?,
                        container_id: row.get::<_, Option<String>>(13)?,
                        stage_output_path: row.get::<_, Option<String>>(14)?,
                        branch_name: row.get::<_, Option<String>>(15)?,
                        pr_number: row.get::<_, Option<String>>(16)?,
                        pr_url: row.get::<_, Option<String>>(17)?,
                        last_heartbeat_at: row.get::<_, Option<String>>(18)?,
                    })
                })
                .context("running find_job_by_issue")?;
```

- [ ] **Step 6: Add the `set_job_runtime` setter**

In `crates/master/src/state.rs`, immediately after the `set_job_state` method (which ends with the `.context("spawn_blocking set_job_state")?` line and its closing `}`), add:

```rust
    /// Persist the seven runtime durable fields (migration v3, Issue
    /// #47). Focused setter so `set_job_state`'s signature is untouched;
    /// the lane calls this after creating the worktree/branch, #50 sets
    /// pr_number/pr_url here too. A `None` field is written as SQL NULL
    /// (clears any prior value — this is a full overwrite of the seven,
    /// which is the lane's intent: it builds the complete RuntimeFields).
    pub async fn set_job_runtime(
        &self,
        job_id: &str,
        rt: &RuntimeFields,
    ) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let job_id = job_id.to_string();
        let rt = rt.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n = conn
                .execute(
                    "UPDATE jobs SET
                        worktree_path=?2, container_id=?3,
                        stage_output_path=?4, branch_name=?5,
                        pr_number=?6, pr_url=?7, last_heartbeat_at=?8
                     WHERE job_id=?1",
                    params![
                        job_id,
                        rt.worktree_path,
                        rt.container_id,
                        rt.stage_output_path,
                        rt.branch_name,
                        rt.pr_number,
                        rt.pr_url,
                        rt.last_heartbeat_at
                    ],
                )
                .with_context(|| format!("set_job_runtime {job_id}"))?;
            anyhow::ensure!(n == 1, "set_job_runtime: job {job_id} not found");
            Ok(())
        })
        .await
        .context("spawn_blocking set_job_runtime")?
    }
```

- [ ] **Step 7: Append migration v3**

In `crates/master/src/state.rs`, change the `MIGRATIONS` constant to append the v3 tuple. The array currently ends with the v2 tuple's `),`; change the constant to:

```rust
const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        "CREATE TABLE workers (
             id            TEXT NOT NULL PRIMARY KEY,
             last_seen_at  TEXT NOT NULL,
             last_payload  TEXT NOT NULL,
             stale         INTEGER NOT NULL DEFAULT 0
         );",
    ),
    (
        2,
        "CREATE TABLE jobs (
             job_id             TEXT NOT NULL PRIMARY KEY,
             attempt_id         TEXT NOT NULL,
             issue_number       INTEGER NOT NULL,
             state              TEXT NOT NULL,
             workflow_ref       TEXT NOT NULL,
             workflow_hash      TEXT NOT NULL,
             account            TEXT NOT NULL,
             lane               TEXT NOT NULL,
             stage              TEXT NOT NULL,
             workpad_comment_id TEXT NOT NULL,
             created_at         TEXT NOT NULL,
             updated_at         TEXT NOT NULL
         );
         CREATE INDEX jobs_issue_idx ON jobs(issue_number);",
    ),
    (
        3,
        // Issue #47: the seven runtime durable columns. Additive +
        // backward-safe: ALTER TABLE ADD COLUMN, all TEXT NULL with no
        // default, so existing rows get NULL. Applied once (the
        // run_migrations loop gates on `v > current`); a v2 DB upgrades,
        // an already-v3 DB is a no-op, a fresh DB runs v1->v2->v3.
        "ALTER TABLE jobs ADD COLUMN worktree_path TEXT;
         ALTER TABLE jobs ADD COLUMN container_id TEXT;
         ALTER TABLE jobs ADD COLUMN stage_output_path TEXT;
         ALTER TABLE jobs ADD COLUMN branch_name TEXT;
         ALTER TABLE jobs ADD COLUMN pr_number TEXT;
         ALTER TABLE jobs ADD COLUMN pr_url TEXT;
         ALTER TABLE jobs ADD COLUMN last_heartbeat_at TEXT;",
    ),
];
```

(`run_migrations` is unchanged: it already applies any `(v, sql)` with `v > current` in array order, each in its own transaction with the `schema_version` insert — so v3 is idempotent and ordered automatically.)

- [ ] **Step 8: Update every other `JobRow {...}` constructor/fixture so the suite compiles**

`JobRow` derives `PartialEq, Eq`; the new fields make every existing struct literal incomplete. Update the three remaining sites (the two `state.rs` sites were updated in Steps 4/5; the `v3_tests` fixture in Step 1 already includes them):

1. `crates/master/src/claim.rs` — the `.claim_job(&JobRow { ... })` literal (around line 176). After the `updated_at: ts,` line and before the closing `})`, add:

```rust
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
```

(At claim time the runtime fields are always `NULL`; the lane sets them in Task 5.)

2. `crates/master/src/plan_gate.rs` — the `orchestration_tests` fixture `let row = JobRow { ... };` (around line 954). After the `updated_at: "2026-05-17T00:00:00Z".into(),` line and before the closing `};`, add:

```rust
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
```

3. `crates/master/tests/jobs_state.rs` — the `fn sample(issue: i64, job: &str) -> JobRow { JobRow { ... } }` fixture (around line 13). After the `updated_at: "2026-05-16T00:00:00Z".to_string(),` line and before the closing `}`, add:

```rust
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: None,
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
```

- [ ] **Step 9: Bump the `heartbeat_db.rs` schema_version assertions 2→3**

In `crates/master/tests/heartbeat_db.rs`:

- Line 56, change `assert_eq!(version, 2); // v2 (jobs table) added in Issue 45` to:

```rust
    assert_eq!(version, 3); // v3 (runtime durable columns) added in Issue 47
```

- Line 81, change `assert_eq!(version, 2, "second run did NOT bump version"); // v2 (jobs table) added in Issue 45` to:

```rust
    assert_eq!(version, 3, "second run did NOT bump version"); // v3 (runtime durable columns) added in Issue 47
```

- [ ] **Step 10: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib state::v3_tests 2>&1 | tail -20`
Expected: PASS — all 6 `v3_tests` green.

Run: `cargo test -p overmind --test jobs_state --test heartbeat_db 2>&1 | tail -10`
Expected: PASS — the #45 `jobs_state` integration tests + `heartbeat_db` (now asserting v3) all green (the v2 fixtures now compile with the 7 new `None` fields; the version assertions match v3).

- [ ] **Step 11: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **361 + 6 = 367 passed, 1 ignored** (the 6 new `state::v3_tests`; every existing test still passes — the migration is additive and the constructors were updated; `heartbeat_db`'s two version assertions now expect 3).

- [ ] **Step 12: Commit**

```bash
git add crates/master/src/state.rs crates/master/src/claim.rs crates/master/src/plan_gate.rs crates/master/tests/jobs_state.rs crates/master/tests/heartbeat_db.rs
git commit -m "$(cat <<'EOF'
Issue 47: state — migration v3 + 7 runtime JobRow fields + set_job_runtime

Append migration v3 (ALTER TABLE jobs ADD COLUMN x7, all TEXT NULL):
worktree_path, container_id, stage_output_path, branch_name, pr_number,
pr_url, last_heartbeat_at. Additive + backward-safe (existing rows get
NULL; v2->v3 upgrades, already-v3 is a no-op, fresh runs v1->v2->v3).
JobRow gains the 7 Option<String> fields; claim_job writes them (NULL
at claim), find_job_by_issue reads them NULL-safely. New focused
set_job_runtime setter persists the 7; set_job_state's signature is
untouched. Every JobRow{...} constructor/fixture across the workspace
updated; heartbeat_db.rs version assertions bumped 2->3.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `workflow` — `artifact_dir` manifest override (deny_unknown_fields preserved)

Add `pub artifact_dir: Option<String>` to `WorkflowManifest` and an `artifact_dir_resolved()` accessor defaulting to `.overmind`, keeping `deny_unknown_fields` strict. Pure schema + resolver.

**Files:**
- Modify: `crates/master/src/workflow.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/workflow.rs`, at the very end of the file (after `mod render_tests`):

```rust
#[cfg(test)]
mod artifact_dir_tests {
    use super::*;
    use std::io::Write;

    fn write_tmp(body: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().expect("tempfile");
        f.write_all(body.as_bytes()).expect("write");
        f.flush().expect("flush");
        f
    }

    const WITHOUT: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";

    const WITH_OVERRIDE: &str = "---\nversion: 1\nartifact_dir: \".om-out\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";

    #[test]
    fn absent_artifact_dir_resolves_to_overmind_default() {
        let f = write_tmp(WITHOUT);
        let loaded = load(f.path()).expect("valid manifest");
        assert_eq!(loaded.manifest.artifact_dir, None);
        assert_eq!(loaded.manifest.artifact_dir_resolved(), ".overmind");
    }

    #[test]
    fn present_artifact_dir_is_used_verbatim() {
        let f = write_tmp(WITH_OVERRIDE);
        let loaded = load(f.path()).expect("valid manifest with override");
        assert_eq!(loaded.manifest.artifact_dir.as_deref(), Some(".om-out"));
        assert_eq!(loaded.manifest.artifact_dir_resolved(), ".om-out");
    }

    #[test]
    fn unknown_top_level_field_is_still_rejected() {
        // deny_unknown_fields must stay strict: adding artifact_dir as an
        // explicit known field must NOT loosen rejection of other keys.
        let f = write_tmp(
            "---\nversion: 1\nartifact_dir: \".om\"\nbogus: 1\nstages: []\n---\n",
        );
        let err = load(f.path()).expect_err("unknown field still rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(detail.contains("bogus"), "names the field: {detail}");
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn manifest_round_trips_artifact_dir_through_serde() {
        let m = WorkflowManifest {
            version: 1,
            artifact_dir: Some(".custom".to_string()),
            stages: vec![],
        };
        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(json["artifact_dir"], serde_json::json!(".custom"));
        // None is skipped on serialize (skip_serializing_if).
        let m_none = WorkflowManifest {
            version: 1,
            artifact_dir: None,
            stages: vec![],
        };
        let json_none = serde_json::to_value(&m_none).unwrap();
        assert!(
            json_none.get("artifact_dir").is_none(),
            "None artifact_dir is skipped: {json_none}"
        );
    }

    // M1 code-review: safety-validation tests — artifact_dir must be a
    // relative path inside the worktree (no absolute, no `..`, no empty).
    // PathBuf::join on an absolute component silently discards the base.

    #[test]
    fn absolute_artifact_dir_is_rejected() {
        let body = "---\nversion: 1\nartifact_dir: \"/etc\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let err = load(f.path()).expect_err("absolute artifact_dir must be rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(detail.contains("artifact_dir"), "detail names artifact_dir: {detail}");
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn parent_escaping_artifact_dir_is_rejected() {
        let body = "---\nversion: 1\nartifact_dir: \"../escape\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let err = load(f.path()).expect_err(".. artifact_dir must be rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(detail.contains("artifact_dir"), "detail names artifact_dir: {detail}");
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn empty_artifact_dir_is_rejected() {
        let body = "---\nversion: 1\nartifact_dir: \"\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let err = load(f.path()).expect_err("empty artifact_dir must be rejected");
        match &err {
            WorkflowError::Schema { detail, .. } => {
                assert!(detail.contains("artifact_dir"), "detail names artifact_dir: {detail}");
            }
            other => panic!("expected Schema, got {other:?}"),
        }
    }

    #[test]
    fn nested_relative_artifact_dir_is_accepted() {
        let body = "---\nversion: 1\nartifact_dir: \".overmind/sub\"\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test\"\n---\n# docs\n";
        let f = write_tmp(body);
        let loaded = load(f.path()).expect("nested relative artifact_dir is valid");
        assert_eq!(loaded.manifest.artifact_dir_resolved(), ".overmind/sub");
    }
}
```

- [ ] **Step 1b: Add the `artifact_dir` safety validation in `validate_shape`**

In `crates/master/src/workflow.rs`, inside `validate_shape`, after the per-stage one-action check, add a guard that rejects unsafe `artifact_dir` values before any lane caller can use them. The check runs inside `validate_shape` (called from `load`) so every consumer (lane, runner) is protected at the manifest boundary. Use `WorkflowError::Schema` (the same variant the one-action violation uses) with a detail naming `artifact_dir`:

```rust
    // M1: validate artifact_dir is a safe relative path inside the
    // worktree. PathBuf::join on an absolute component silently discards
    // the base, so an absolute or `..`-containing path would escape the
    // worktree. Reject before any caller (lane or runner) can misuse it.
    if let Some(d) = &m.artifact_dir {
        let p = std::path::Path::new(d);
        let is_bad = d.is_empty()
            || p.is_absolute()
            || d.starts_with('~')
            || p.components().any(|c| c == std::path::Component::ParentDir);
        if is_bad {
            return Err(WorkflowError::Schema {
                path: path.to_path_buf(),
                detail: format!(
                    "artifact_dir must be a relative path inside the worktree \
                     (no absolute path, no `..`): {d:?}"
                ),
            });
        }
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib workflow::artifact_dir_tests 2>&1 | tail -20`
Expected: FAIL — compile error: `WorkflowManifest` has no field `artifact_dir`; no method `artifact_dir_resolved`.

- [ ] **Step 3: Add the field + resolver**

In `crates/master/src/workflow.rs`, change the `WorkflowManifest` struct to add the field explicitly (so `deny_unknown_fields` keeps rejecting *other* unknown keys) and add the resolver:

```rust
/// The parsed Workflow Manifest frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowManifest {
    pub version: u32,
    /// Issue #47: optional override for the Artifact Dir the lane
    /// scaffolds the `.overmind/` tree under. Added as an explicit
    /// known field so `deny_unknown_fields` stays strict (a manifest
    /// naming `artifact_dir` is accepted; any *other* unknown key is
    /// still rejected). Absent → `.overmind` (see
    /// `artifact_dir_resolved`). Always git-excluded, never committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_dir: Option<String>,
    pub stages: Vec<StageSpec>,
}

impl WorkflowManifest {
    /// The resolved Artifact Dir: the workflow override if present,
    /// else the `.overmind` default. The single source of truth for
    /// the artifact root (the lane parameterizes the Stage Runner with
    /// this and writes the per-worktree exclude line for it).
    pub fn artifact_dir_resolved(&self) -> &str {
        self.artifact_dir.as_deref().unwrap_or(".overmind")
    }
}
```

(Note: the existing `manifest_with(...)` helper in `mod render_tests` constructs `WorkflowManifest { version: 1, stages: vec![...] }`. Adding a field requires updating that literal too — see Step 4.)

- [ ] **Step 4: Update the existing `render_tests` manifest literal**

In `crates/master/src/workflow.rs`, in `mod render_tests`, the `manifest_with` helper builds `WorkflowManifest { version: 1, stages: vec![ ... ] }`. Add the new field so it compiles. Change the struct literal opening from:

```rust
        WorkflowManifest {
            version: 1,
            stages: vec![
```

to:

```rust
        WorkflowManifest {
            version: 1,
            artifact_dir: None,
            stages: vec![
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib workflow:: 2>&1 | tail -20`
Expected: PASS — the 4 new `artifact_dir_tests` plus all existing `load_tests`/`render_tests` green (the `manifest_with` literal now compiles with `artifact_dir: None`).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **367 + 8 = 375 passed, 1 ignored** (the 8 new `workflow::artifact_dir_tests` — 4 original + 4 new M1 safety-validation tests; existing workflow tests still pass — the field is additive with `#[serde(default)]`).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/workflow.rs
git commit -m "$(cat <<'EOF'
Issue 47: workflow — artifact_dir manifest override (default .overmind)

Add pub artifact_dir: Option<String> to WorkflowManifest as an explicit
known field with #[serde(default, skip_serializing_if=Option::is_none)]
so deny_unknown_fields stays strict (other unknown keys still rejected).
artifact_dir_resolved() returns the override or the .overmind default —
the single source of truth for the Artifact Dir the lane scaffolds and
git-excludes. Pure schema + resolver; no I/O.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: `plan_gate` — parameterize `LocalStageRunner` by the artifact-root

Add an `artifact_root: PathBuf` field + a `with_artifact_dir(workdir, artifact_dir)` constructor to #46's `LocalStageRunner`, keeping `new(workdir)` defaulting to `.overmind` so **every existing #46 test stays green unchanged**. Replace the two hard-coded `STAGE_JSON_REL`/`STAGE_LOG_REL` const usages with instance-rooted joins and thread the root through `read_artifact`. `run_plan_stage`'s signature is unchanged (it already takes `&dyn StageRunner`; the caller picks the runner).

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Write the failing test**

Insert the following `#[tokio::test]` fn(s) INSIDE `mod runner_tests`, immediately before that module's closing `}` (right after the existing `fake_runner_returns_injected_output` test) — NOT at end of file (they need `super::*`/`shell_stage` in scope). The `runner_tests` module already imports `super::*`, `crate::stage::{ReasonCode, StageId, StageStatus}`, `crate::workflow::{RenderedStage, Runner}` and has the `shell_stage(cmd: &str)` helper — reuse them.

```rust
    #[tokio::test]
    async fn with_artifact_dir_uses_a_custom_root_for_stages_and_logs() {
        // The runner parameterized by a custom artifact dir must read
        // its artifact from <dir>/stages/<id>.json and write the log to
        // <dir>/logs/<id>.log — NOT the hard-coded `.overmind/`. This is
        // the #47 D3 seam; the default-rooted #46 tests above still
        // exercise `.overmind/` unchanged via `new`.
        let dir = tempfile::tempdir().unwrap();
        let workdir = dir.path().to_path_buf();
        let json = r#"{"stage":"plan","status":"success","summary":"ok",
            "evidence":[],"next_action":"go","follow_up_requests":[],
            "workpad_update":{},"error":null}"#;
        let cmd = format!(
            "mkdir -p .om-out/stages && printf '%s' '{json}' > .om-out/stages/plan.json"
        );
        let runner = LocalStageRunner::with_artifact_dir(workdir.clone(), ".om-out");
        let out = runner
            .run_stage("plan", &shell_stage(&cmd))
            .await
            .expect("runner ok");
        assert_eq!(out.stage, StageId::Plan);
        assert_eq!(out.status, StageStatus::Success);
        assert!(
            workdir.join(".om-out/stages/plan.json").is_file(),
            "artifact under the custom root"
        );
        assert!(
            workdir.join(".om-out/logs/plan.log").is_file(),
            "log under the custom root"
        );
        // The default `.overmind/` was NOT created by the custom-rooted
        // runner.
        assert!(
            !workdir.join(".overmind").exists(),
            "custom root must not touch the .overmind default"
        );
    }

    #[tokio::test]
    async fn new_still_defaults_to_overmind_root() {
        // Regression pin for D3: `new` is unchanged behaviourally —
        // still `.overmind/`. (The pre-existing #46 runner_tests already
        // assert `.overmind/stages|logs`; this makes the default
        // explicit alongside the custom-root test.)
        let dir = tempfile::tempdir().unwrap();
        let workdir = dir.path().to_path_buf();
        let json = r#"{"stage":"plan","status":"success","summary":"ok",
            "evidence":[],"next_action":"go","follow_up_requests":[],
            "workpad_update":{},"error":null}"#;
        let cmd = format!(
            "mkdir -p .overmind/stages && printf '%s' '{json}' > .overmind/stages/plan.json"
        );
        let runner = LocalStageRunner::new(workdir.clone());
        let out = runner
            .run_stage("plan", &shell_stage(&cmd))
            .await
            .expect("runner ok");
        assert_eq!(out.status, StageStatus::Success);
        assert!(workdir.join(".overmind/stages/plan.json").is_file());
        assert!(workdir.join(".overmind/logs/plan.log").is_file());
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --lib plan_gate::runner_tests::with_artifact_dir_uses_a_custom_root_for_stages_and_logs 2>&1 | tail -20`
Expected: FAIL — compile error: no function `with_artifact_dir` on `LocalStageRunner`.

- [ ] **Step 3: Parameterize `LocalStageRunner` by the artifact-root**

In `crates/master/src/plan_gate.rs`:

(a) The two consts (currently `const STAGE_JSON_REL: &str = ".overmind/stages";` and `const STAGE_LOG_REL: &str = ".overmind/logs";`) become the relative sub-dir names only. Replace those two `const` lines with:

```rust
/// The artifact sub-dirs under the resolved artifact-root. #46 kept
/// `.overmind/` hard-coded; #47 (D3) parameterizes the root so the
/// workflow `artifact_dir` override is honored. The default root stays
/// `.overmind` (see `LocalStageRunner::new`), so every #46 test is
/// unchanged.
const STAGES_SUBDIR: &str = "stages";
const LOGS_SUBDIR: &str = "logs";
/// The default Artifact Dir when the runner is built via `new` (the
/// `.overmind` literal, matching #46 behaviour and the workflow
/// `artifact_dir` default).
const DEFAULT_ARTIFACT_DIR: &str = ".overmind";
```

(b) `read_artifact` currently takes `(workdir: &Path, stage_id: &str)` and joins `STAGE_JSON_REL`/`STAGE_LOG_REL`. Change its signature to also take the artifact-root and join it. Replace the whole `fn read_artifact(...) -> StageOutput { ... }` with:

```rust
/// Read + parse `<artifact_root>/stages/<stage>.json` under `workdir`.
/// Absent, unreadable, or schema-invalid → `invalid_stage_output` (the
/// log, if any, is scanned for a sentinel purely to enrich the
/// message). `artifact_root` is relative to `workdir` (e.g. `.overmind`
/// or the workflow override) — the single place the parameterized root
/// is joined for reads.
fn read_artifact(workdir: &Path, artifact_root: &str, stage_id: &str) -> StageOutput {
    let artifact = workdir
        .join(artifact_root)
        .join(STAGES_SUBDIR)
        .join(format!("{stage_id}.json"));
    let log_path = workdir
        .join(artifact_root)
        .join(LOGS_SUBDIR)
        .join(format!("{stage_id}.log"));
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    let hint = || match sentinel_hint(&log) {
        Some(s) => format!(" ({SENTINEL_HINT_FRAMING}{s})"),
        None => String::new(),
    };
    let text = match std::fs::read_to_string(&artifact) {
        Ok(t) => t,
        Err(e) => {
            return invalid_stage_output(format!(
                "no readable {} ({e}){}",
                artifact.display(),
                hint()
            ))
        }
    };
    match parse_stage_output(&text) {
        Ok(o) => o,
        Err(e) => invalid_stage_output(format!(
            "{} is not a valid Stage Output: {e}{}",
            artifact.display(),
            hint()
        )),
    }
}
```

(c) Add the `artifact_root` field + the new constructor, keeping `new` defaulting to `.overmind`. Replace the `pub struct LocalStageRunner { workdir: PathBuf }` block and its `impl LocalStageRunner { pub fn new(...) }` with (M2 code-review: the struct doc-comment is de-hardcoded from `.overmind` to the resolved artifact-root):

```rust
/// Production Stage Runner. A `shell` stage is run as a local
/// subprocess in `workdir` (it is responsible for producing
/// `<artifact_root>/stages/<stage>.json`); its combined stdout+stderr
/// is captured to `<artifact_root>/logs/<stage>.log`, where
/// `artifact_root` defaults to `.overmind` (#46) or the workflow
/// `artifact_dir` override (#47 D3). For agent runners
/// (`claude`/`codex`/`gemini`) #46 only READS an already-present
/// artifact — spawning the agent/container is #47. Either way the
/// runner is provider-agnostic: it never branches on the provider to
/// decide the outcome, only on shell-vs-agent for *how it obtains* the
/// artifact.
pub struct LocalStageRunner {
    workdir: PathBuf,
    /// The Artifact Dir relative to `workdir` (e.g. `.overmind` or the
    /// workflow `artifact_dir` override). #47 D3: the lane builds this
    /// from the resolved manifest dir; `new` keeps the `.overmind`
    /// default so every #46 test stays green unchanged.
    artifact_root: String,
}

impl LocalStageRunner {
    /// #46-compatible constructor: defaults the Artifact Dir to
    /// `.overmind` (behaviour unchanged from #46).
    pub fn new(workdir: PathBuf) -> Self {
        Self {
            workdir,
            artifact_root: DEFAULT_ARTIFACT_DIR.to_string(),
        }
    }

    /// #47 D3: build a runner rooted at a resolved Artifact Dir (the
    /// workflow `artifact_dir` override, or `.overmind`). The lane uses
    /// this with the worktree path + `manifest.artifact_dir_resolved()`.
    pub fn with_artifact_dir(workdir: PathBuf, artifact_dir: &str) -> Self {
        Self {
            workdir,
            artifact_root: artifact_dir.to_string(),
        }
    }
}
```

(d) In `impl StageRunner for LocalStageRunner`'s `run_stage`, the body currently captures `let workdir = self.workdir.clone();` and joins `STAGE_LOG_REL` for `log_path` and calls `read_artifact(&workdir, &stage_id)`. Thread the root through. Replace the `run_stage` method body with (I1 code-review: use a single `log_dir` binding — referenced twice — and restore the dynamic path in the `with_context` message, consistent with every other `with_context` in this fn):

```rust
    async fn run_stage(&self, stage_id: &str, stage: &RenderedStage) -> Result<StageOutput> {
        let workdir = self.workdir.clone();
        let stage_id = stage_id.to_string();
        let runner = stage.runner;
        let rendered = stage.rendered.clone();
        let artifact_root = self.artifact_root.clone();
        tokio::task::spawn_blocking(move || -> Result<StageOutput> {
            // Only the log dir is pre-created; a shell stage owns
            // creating its own artifact stages dir.
            let log_dir = workdir.join(std::path::Path::new(&artifact_root).join(LOGS_SUBDIR));
            std::fs::create_dir_all(&log_dir)
                .with_context(|| format!("creating {} under work dir", log_dir.display()))?;
            let log_path = log_dir.join(format!("{stage_id}.log"));
            match runner {
                Runner::Shell => {
                    let cmd = rendered.unwrap_or_default();
                    // Run the stage command in the work dir; capture
                    // combined output to the stage log. A non-zero exit
                    // is NOT an Err — the gate fails closed via the
                    // (absent) artifact + the captured log.
                    let out = std::process::Command::new("sh")
                        .arg("-c")
                        .arg(&cmd)
                        .current_dir(&workdir)
                        .output()
                        .with_context(|| format!("spawning shell stage `{cmd}`"))?;
                    let mut log = Vec::new();
                    log.extend_from_slice(&out.stdout);
                    log.extend_from_slice(&out.stderr);
                    std::fs::write(&log_path, &log)
                        .with_context(|| format!("writing {}", log_path.display()))?;
                    let parsed = read_artifact(&workdir, &artifact_root, &stage_id);
                    // If the command failed AND no valid artifact, make
                    // the non-zero exit visible in the diagnostic (still
                    // invalid_stage_output — fallback enrichment only).
                    if !out.status.success() && parsed.status == StageStatus::Failed {
                        let code = out.status.code().unwrap_or(-1);
                        // Preserve the sentinel-enriched diagnostic
                        // read_artifact already built (fallback hint);
                        // the non-zero exit only PREPENDS context, it
                        // never changes the outcome.
                        let enriched = parsed
                            .error
                            .as_ref()
                            .map(|e| e.message.clone())
                            .unwrap_or_default();
                        return Ok(invalid_stage_output(format!(
                            "shell stage exited {code}; see {}; {enriched}",
                            log_path.display()
                        )));
                    }
                    Ok(parsed)
                }
                Runner::Claude | Runner::Codex | Runner::Gemini => {
                    // #46 boundary: the agent/container that produces the
                    // artifact is #47's LaneContainer. Here we only read
                    // the artifact it is expected to have left. Ensure
                    // the log file exists so read_artifact's sentinel
                    // scan is uniform.
                    if !log_path.exists() {
                        std::fs::write(&log_path, b"")
                            .with_context(|| format!("touching {}", log_path.display()))?;
                    }
                    Ok(read_artifact(&workdir, &artifact_root, &stage_id))
                }
            }
        })
        .await
        .context("spawn_blocking run_stage")?
    }
```

(Note: `std::path::Path` is already imported at module scope via `use std::path::{Path, PathBuf};` in #46's code — no new import. The `Runner::Claude|Codex|Gemini` doc-comment changes "#47" wording to "#47's LaneContainer" — behaviour-neutral.)

- [ ] **Step 4: Run the new tests + the FULL #46 plan_gate test set to prove no regression**

Run: `cargo test -p overmind --lib plan_gate:: 2>&1 | tail -20`
Expected: PASS — the 2 new `runner_tests` (`with_artifact_dir_uses_a_custom_root_for_stages_and_logs`, `new_still_defaults_to_overmind_root`) plus **every existing #46 `plan_gate` test unchanged**: `gate_tests` (12), `runner_tests` (the original 9 + 2 new = 11), `orchestration_tests` (6). The `.overmind/`-rooted #46 tests pass because `new` still defaults to `.overmind` and `read_artifact`'s default root is identical to the old hard-coded path.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **375 + 2 = 377 passed, 1 ignored** (the 2 new `plan_gate::runner_tests`; every #45/#46 test still green — `LocalStageRunner::new` is behaviourally unchanged).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 47: plan_gate — parameterize LocalStageRunner by artifact-root

Add LocalStageRunner.artifact_root + with_artifact_dir(workdir,
artifact_dir); new(workdir) keeps the .overmind default so every #46
test stays green unchanged. The two hard-coded .overmind/stages|logs
consts become stages/logs sub-dirs joined under the resolved root;
read_artifact + run_stage thread the parameterized root. run_plan_stage
is unchanged (it takes &dyn StageRunner; the caller picks the runner).
Full #46 plan_gate suite re-run, no regression.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: `lane` — worktree + exclude + artifact-tree + durable record + `run_lane` (reuses `run_plan_stage`)

The heart of #47: `Lane`, `RuntimeFields` re-export, `ensure_worktree` (idempotent), `write_worktree_exclude` (per-worktree config `core.excludesFile` via `extensions.worktreeConfig`; NOT `info/exclude` — see defect section), `scaffold_artifact_tree` (`issue.json`/`workflow.json` + empty `stages/`,`logs/`,`pr/`), and `run_lane` orchestration that creates the lane, persists the runtime durable fields via `set_job_runtime`, then **reuses #46's `run_plan_stage` unchanged** with the worktree path + a `LocalStageRunner::with_artifact_dir`. Tested with tempfile + a temp git repo + temp sqlite (no Docker).

**Files:**
- Modify: `crates/master/src/lane.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/lane.rs` (after the module doc-comment):

```rust
#[cfg(test)]
mod lane_tests {
    use super::*;
    use crate::state::StateStore;
    use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
    use std::process::Command;

    const WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"mkdir -p .overmind/stages && printf '%s' '{\\\"stage\\\":\\\"plan\\\",\\\"status\\\":\\\"success\\\",\\\"summary\\\":\\\"ok\\\",\\\"evidence\\\":[],\\\"next_action\\\":\\\"go\\\",\\\"follow_up_requests\\\":[],\\\"workpad_update\\\":{},\\\"error\\\":null}' > .overmind/stages/plan.json\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# e2e\n";

    fn git(repo: &std::path::Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git runs");
        assert!(st.success(), "git {args:?} failed");
    }

    /// A real (main, non-worktree) git repo with a committed
    /// OVERMIND_WORKFLOW.md, so `git worktree add` works against it.
    fn temp_git_repo(wf: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"]);
        git(p, &["config", "user.email", "t@t"]);
        git(p, &["config", "user.name", "t"]);
        std::fs::write(p.join("OVERMIND_WORKFLOW.md"), wf).unwrap();
        std::fs::write(p.join("README.md"), "seed\n").unwrap();
        git(p, &["add", "-A"]);
        git(p, &["commit", "-q", "-m", "seed"]);
        dir
    }

    async fn seed_claimed_job(state: &StateStore, issue: i64) {
        let row = crate::state::JobRow {
            job_id: format!("job-{issue}"),
            attempt_id: format!("job-{issue}-1"),
            issue_number: issue,
            state: "claimed".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "plan".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        state.claim_job(&row).await.unwrap();
    }

    #[test]
    fn ensure_worktree_is_idempotent_and_deterministic() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let l1 = ensure_worktree(repo.path(), 47, base.path()).expect("create");
        assert!(l1.worktree_path.is_dir(), "worktree dir exists");
        assert_eq!(l1.branch_name, "overmind/issue-47");
        assert!(l1.worktree_path.join("OVERMIND_WORKFLOW.md").is_file());
        // Re-running with a pre-existing worktree+branch must NOT crash
        // and must resolve to the SAME path/branch (recovery is #42; #47
        // must be idempotent so the smoke can re-run).
        let l2 = ensure_worktree(repo.path(), 47, base.path()).expect("idempotent");
        assert_eq!(l1.worktree_path, l2.worktree_path);
        assert_eq!(l1.branch_name, l2.branch_name);
    }

    #[test]
    fn write_worktree_exclude_is_per_worktree_and_idempotent() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let lane = ensure_worktree(repo.path(), 47, base.path()).unwrap();
        write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        // Re-running does not error and does not duplicate the pattern line
        // (idempotent).
        write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();

        // --- Contract 1: worktree git status sees NO .overmind/ ---
        // Create .overmind/x inside the worktree and assert git status is
        // clean (the per-worktree exclude is honoured).
        let wt_overmind = lane.worktree_path.join(".overmind");
        std::fs::create_dir_all(wt_overmind.join("x")).unwrap();
        std::fs::write(wt_overmind.join("x/file.txt"), b"content").unwrap();
        let wt_st = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&lane.worktree_path)
            .output()
            .unwrap();
        let wt_porcelain = String::from_utf8_lossy(&wt_st.stdout);
        assert!(
            !wt_porcelain.contains(".overmind"),
            "worktree git status must not list .overmind (per-worktree exclude active): {wt_porcelain:?}"
        );

        // --- Contract 2: MAIN checkout git status STILL sees .overmind/ ---
        // This proves the shared .git/info/exclude was NOT polluted and the
        // main checkout / other worktrees are unaffected.
        let main_overmind = repo.path().join(".overmind");
        std::fs::create_dir_all(main_overmind.join("y")).unwrap();
        std::fs::write(main_overmind.join("y/file.txt"), b"main content").unwrap();
        let main_st = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let main_porcelain = String::from_utf8_lossy(&main_st.stdout);
        assert!(
            main_porcelain.contains(".overmind"),
            "main checkout git status must still list .overmind (no shared pollution): {main_porcelain:?}"
        );

        // --- Contract 3: no tracked .gitignore in the worktree ---
        assert!(
            !lane.worktree_path.join(".gitignore").exists(),
            "must not write a tracked .gitignore"
        );

        // --- Contract 4: idempotent — exactly one pattern line in the
        // per-worktree overmind-exclude file ---
        let gitdir_raw = Command::new("git")
            .args(["rev-parse", "--git-dir"])
            .current_dir(&lane.worktree_path)
            .output()
            .unwrap();
        let gitdir = String::from_utf8_lossy(&gitdir_raw.stdout).trim().to_string();
        let gitdir_path = if std::path::Path::new(&gitdir).is_absolute() {
            std::path::PathBuf::from(&gitdir)
        } else {
            lane.worktree_path.join(&gitdir)
        };
        let exclude_file = gitdir_path.join("overmind-exclude");
        let body = std::fs::read_to_string(&exclude_file).unwrap();
        assert_eq!(
            body.matches(".overmind/").count(),
            1,
            "exactly one .overmind/ line in overmind-exclude (idempotent): {body:?}"
        );
    }

    #[test]
    fn scaffold_artifact_tree_writes_only_the_47_skeleton() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let lane = ensure_worktree(repo.path(), 47, base.path()).unwrap();
        scaffold_artifact_tree(&lane.worktree_path, ".overmind", 47, b"---\nversion: 1\n---\n")
            .unwrap();
        let root = lane.worktree_path.join(".overmind");
        assert!(root.join("issue.json").is_file(), "issue.json written");
        assert!(root.join("workflow.json").is_file(), "workflow.json written");
        assert!(root.join("stages").is_dir(), "stages/ dir created");
        assert!(root.join("logs").is_dir(), "logs/ dir created");
        assert!(root.join("pr").is_dir(), "pr/ dir created");
        // D5 scope boundary: #47 does NOT write Execute/Verify/PR
        // contents.
        assert!(
            !root.join("stages/execute.json").exists(),
            "execute.json is #48, not #47"
        );
        assert!(
            !root.join("stages/verify.json").exists(),
            "verify.json is #49, not #47"
        );
        assert!(
            !root.join("pr/title.md").exists() && !root.join("pr/body.md").exists(),
            "pr/* contents are #50, not #47"
        );
        // issue.json carries the issue number; workflow.json the manifest
        // text (UTF-8; from_utf8_lossy) the lane was given.
        let issue: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("issue.json")).unwrap()).unwrap();
        assert_eq!(issue["issue_number"], serde_json::json!(47));
    }

    #[tokio::test]
    async fn run_lane_creates_lane_persists_runtime_and_proceeds() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", db.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        seed_claimed_job(&state, 47).await;
        let store = FakeWorkpadStore::new();
        store.create(47, "## Overmind Workpad\nclaimed").await.unwrap();

        let outcome = run_lane(
            47,
            repo.path(),
            "Ciscodefran/overmind",
            "main",
            base.path(),
            &store,
            &state,
        )
        .await
        .expect("lane infra ok");
        // The shell plan stage wrote a success plan.json INSIDE the
        // worktree → the reused gate proceeds.
        assert_eq!(
            outcome,
            crate::plan_gate::GateOutcome::Proceed,
            "shell plan stage inside the lane proceeds"
        );
        // Durable runtime fields persisted.
        let job = state.find_job_by_issue(47).await.unwrap().unwrap();
        let wt = job.worktree_path.expect("worktree_path persisted");
        assert!(
            std::path::Path::new(&wt).is_dir(),
            "persisted worktree path is real"
        );
        assert_eq!(job.branch_name.as_deref(), Some("overmind/issue-47"));
        assert_eq!(job.stage_output_path.as_deref(), Some(".overmind/stages"));
        assert_eq!(job.state, "planning", "reused run_plan_stage proceeded");
        // The Workpad reflects planning (the reused gate wrote it).
        let wp = store.find(47).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "planning");
        // The plan artifact really exists inside the worktree.
        let artifact = std::path::Path::new(&wt).join(".overmind/stages/plan.json");
        assert!(artifact.is_file(), "plan.json produced inside the lane");
        // The artifact dir is git-excluded: `git status --porcelain` in
        // the worktree is clean (NOT check-ignore — git 2.43 linked-
        // worktree limitation; assert via status cleanliness).
        let st = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&wt)
            .output()
            .unwrap();
        let porcelain = String::from_utf8_lossy(&st.stdout);
        assert!(
            !porcelain.contains(".overmind"),
            "the artifact dir must be git-excluded (status clean): {porcelain:?}"
        );
    }

    #[tokio::test]
    async fn run_lane_no_claimed_job_is_an_error() {
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", db.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        // Issue 999 was never claimed → loud Err, no Workpad.
        let res = run_lane(
            999,
            repo.path(),
            "Ciscodefran/overmind",
            "main",
            base.path(),
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "running a lane for an unclaimed issue must fail loudly");
        assert!(store.find(999).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn run_lane_works_when_repo_path_is_itself_a_worktree() {
        // The repo_path may itself be a linked worktree (the smoke / a
        // re-entry). `git worktree add` must still succeed from there.
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        // Create an intermediate worktree and treat IT as the repo_path.
        let mid = ensure_worktree(repo.path(), 100, base.path()).unwrap();
        let db = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", db.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        seed_claimed_job(&state, 47).await;
        let store = FakeWorkpadStore::new();
        store.create(47, "## Overmind Workpad\nclaimed").await.unwrap();
        let outcome = run_lane(
            47,
            &mid.worktree_path,
            "Ciscodefran/overmind",
            "main",
            base.path(),
            &store,
            &state,
        )
        .await
        .expect("lane infra ok from a worktree repo_path");
        assert_eq!(outcome, crate::plan_gate::GateOutcome::Proceed);
    }

    #[test]
    fn ensure_worktree_recovers_from_deleted_dir_with_stale_admin_entry() {
        // B1/B2 regression: create the worktree, then rm -rf the worktree
        // dir (leaving git's admin entry + the branch), then call
        // ensure_worktree again. Must return Ok with the same deterministic
        // path and the branch must be checked out.
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let l1 = ensure_worktree(repo.path(), 55, base.path()).expect("first create");
        // Delete the worktree dir, leaving git's admin entry + branch.
        std::fs::remove_dir_all(&l1.worktree_path).expect("rm worktree dir");
        assert!(!l1.worktree_path.exists(), "dir removed");
        // Recovery via prune-then-add must succeed and return the SAME path.
        let l2 = ensure_worktree(repo.path(), 55, base.path())
            .expect("recover after deleted dir with stale admin entry");
        assert_eq!(l1.worktree_path, l2.worktree_path, "same deterministic path");
        assert_eq!(l2.branch_name, "overmind/issue-55");
        // The recovered worktree has the branch checked out.
        let head = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&l2.worktree_path)
            .output()
            .unwrap();
        let branch = String::from_utf8_lossy(&head.stdout).trim().to_string();
        assert_eq!(
            branch, "overmind/issue-55",
            "recovered worktree is on the right branch"
        );
    }

    #[test]
    fn ensure_worktree_succeeds_over_a_stale_non_worktree_dir() {
        // B1 regression: pre-create the deterministic worktree path as a
        // plain dir containing a junk file (no git admin entry). ensure_worktree
        // must remove it and create a real worktree in its place.
        let repo = temp_git_repo(WF);
        let base = tempfile::tempdir().unwrap();
        let worktree_path = base.path().join("issue-56");
        std::fs::create_dir_all(&worktree_path).unwrap();
        std::fs::write(worktree_path.join("junk.txt"), b"not a git repo").unwrap();
        // The path exists but is not a git worktree.
        assert!(worktree_path.exists());
        let lane = ensure_worktree(repo.path(), 56, base.path())
            .expect("ensure_worktree over a plain dir must succeed");
        assert_eq!(lane.worktree_path, worktree_path);
        // The path is now a real worktree.
        let inside = Command::new("git")
            .args(["rev-parse", "--is-inside-work-tree"])
            .current_dir(&lane.worktree_path)
            .status()
            .unwrap();
        assert!(inside.success(), "path is now a real git worktree");
        // The junk file is gone (the dir was replaced).
        assert!(
            !lane.worktree_path.join("junk.txt").exists(),
            "stale non-worktree dir was cleaned up"
        );
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib lane::lane_tests 2>&1 | tail -20`
Expected: FAIL — compile error: `ensure_worktree`/`write_worktree_exclude`/`scaffold_artifact_tree`/`run_lane`/`Lane` not defined.

- [ ] **Step 3: Implement the lane**

Insert into `crates/master/src/lane.rs`, immediately after the module doc-comment (before `#[cfg(test)] mod lane_tests`):

```rust
use crate::plan_gate::{run_plan_stage, GateOutcome, LocalStageRunner};
use crate::state::{RuntimeFields, StateStore};
use crate::workpad::WorkpadStore;
use crate::workflow;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// A single-account, single-lane runtime: the worktree it owns, the
/// resolved Artifact Dir, and the deterministic branch name. The
/// Runtime Durable Record is persisted via `StateStore::set_job_runtime`
/// in `run_lane`; this struct is the in-memory view the lane builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    /// Absolute path to the git worktree the stage runs inside.
    pub worktree_path: PathBuf,
    /// The deterministic branch name `overmind/issue-<N>`.
    pub branch_name: String,
}

/// RFC3339 millis, matching the crate's other timestamp producers
/// (protocol.rs / plan_gate.rs / claim.rs) so durable timestamps are
/// uniform.
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Run `git <args>` in `cwd`; `Err` (with stderr) on non-zero exit.
/// Used for the worktree/branch plumbing (mirrors `repo_default_branch`
/// / `GhWorkpadStore` shelling out via std::process).
fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("running `git {}`", args.join(" ")))?;
    if !out.status.success() {
        anyhow::bail!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Compute the deterministic worktree base dir for `repo_path`,
/// namespaced by a SHA-256 of the canonicalized git common-dir so
/// distinct repos sharing a basename (or smoke re-runs of the same
/// repo) never collide. Used by both `ensure_worktree` and the CLI
/// handler so neither can diverge.
///
/// Formula: `<TMPDIR>/overmind-lanes-<hex8>` where `<hex8>` is the
/// first 8 hex digits of `SHA-256(canonical path of git common-dir)`.
pub fn lane_base(repo_path: &Path) -> Result<std::path::PathBuf> {
    use sha2::{Digest, Sha256};
    let common_dir_raw = git(repo_path, &["rev-parse", "--git-common-dir"])
        .context("resolving git common-dir for lane_base")?;
    let common_dir = {
        let p = std::path::Path::new(&common_dir_raw);
        if p.is_absolute() {
            std::fs::canonicalize(p)
                .with_context(|| format!("canonicalizing {}", p.display()))?
        } else {
            std::fs::canonicalize(repo_path.join(p))
                .with_context(|| format!("canonicalizing {}", repo_path.join(p).display()))?
        }
    };
    let mut hasher = Sha256::new();
    hasher.update(common_dir.to_string_lossy().as_bytes());
    let hash = hasher.finalize();
    // 4 bytes → 8 hex digits; sufficient to be collision-safe in practice.
    let hex8 = format!("{:02x}{:02x}{:02x}{:02x}", hash[0], hash[1], hash[2], hash[3]);
    Ok(std::env::temp_dir().join(format!("overmind-lanes-{hex8}")))
}

/// Create (or recover) the git worktree + branch `overmind/issue-<N>`
/// for `issue_number`. Deterministic path: `<base>/issue-<N>`.
/// Idempotent: if the worktree path already exists and is a valid live
/// worktree, it is reused; if the branch exists but the worktree dir
/// was deleted (stale admin entry), a best-effort `git worktree prune`
/// clears the stale registration and the dir is re-created fresh — so
/// `git worktree add` never hits "already registered" for a dead path.
/// Works whether `repo_path` is the main checkout or itself a linked
/// worktree (`git worktree add` resolves the common dir either way).
///
/// Recovery contract: prune-then-add.
/// 1. `git worktree prune` (best-effort; error ignored) clears stale
///    administrative entries.
/// 2. If the path exists but is NOT a live worktree (the
///    `--is-inside-work-tree` probe fails), `remove_dir_all` clears
///    it so `git worktree add` starts clean (no `-f/--force` — that
///    would clobber a live worktree).
pub fn ensure_worktree(
    repo_path: &Path,
    issue_number: u64,
    base: &Path,
) -> Result<Lane> {
    let branch_name = format!("overmind/issue-{issue_number}");
    let worktree_path = base.join(format!("issue-{issue_number}"));
    std::fs::create_dir_all(base)
        .with_context(|| format!("creating worktree base {}", base.display()))?;

    // Best-effort prune: clears stale admin entries so a subsequent
    // `git worktree add` on a formerly-deleted path does not die with
    // "missing but already registered worktree".
    let _ = git(repo_path, &["worktree", "prune"]);

    // Already a valid live worktree at the deterministic path → reuse it
    // (idempotent re-entry; #42 owns true reconciliation).
    if worktree_path.is_dir()
        && git(&worktree_path, &["rev-parse", "--is-inside-work-tree"]).is_ok()
    {
        return Ok(Lane {
            worktree_path,
            branch_name,
        });
    }

    // Path exists but is NOT a live worktree (e.g. a plain dir left by
    // a previous partial run, or a non-git dir). Remove it so
    // `git worktree add` starts clean — no -f/--force (that would
    // clobber a live worktree).
    if worktree_path.exists() {
        std::fs::remove_dir_all(&worktree_path)
            .with_context(|| format!("removing stale non-worktree dir {}", worktree_path.display()))?;
    }

    // Does the branch already exist (a prior partial run)? If so, add
    // the worktree on the existing branch; else create the branch with
    // `-b`. `git worktree add` is resolved against the common dir, so
    // it works whether `repo_path` is the main checkout or a worktree.
    let branch_exists = git(
        repo_path,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch_name}"),
        ],
    )
    .is_ok();
    let wt_str = worktree_path.to_string_lossy().to_string();
    if branch_exists {
        git(
            repo_path,
            &["worktree", "add", "--quiet", &wt_str, &branch_name],
        )
        .with_context(|| format!("adding worktree on existing branch {branch_name}"))?;
    } else {
        git(
            repo_path,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                &branch_name,
                &wt_str,
            ],
        )
        .with_context(|| format!("adding worktree + branch {branch_name}"))?;
    }
    Ok(Lane {
        worktree_path,
        branch_name,
    })
}

/// Git-exclude `artifact_dir` for THIS worktree only via genuinely
/// per-worktree config (`extensions.worktreeConfig` +
/// `core.excludesFile`). The exclude pattern is written to a custom
/// `<per-worktree-gitdir>/overmind-exclude` file (an arbitrary filename
/// directly under `.git/worktrees/<name>/` — NOT under `info/`, which
/// is commondir-redirected on git 2.43 for linked worktrees). The
/// per-worktree `config.worktree` is then pointed at that file via
/// `git config --worktree core.excludesFile <abs-path>`.
///
/// This is the ONLY git mechanism that excludes paths for one linked
/// worktree without touching the shared `.git/info/exclude`, the main
/// checkout, other worktrees, or a tracked `.gitignore`.
///
/// Idempotent: if the pattern line is already present in the exclude
/// file and `core.excludesFile` is already set, repeated calls are
/// no-ops (git config --worktree overwrites idempotently, and the file
/// write is skipped when the line is already present). Does NOT touch
/// the shared `.git/info/exclude`, the primary checkout, or a tracked
/// `.gitignore`.
///
/// Asserted via `git status --porcelain` cleanliness (not
/// `check-ignore`), because `check-ignore` does not honor per-worktree
/// `core.excludesFile` on all git versions.
pub fn write_worktree_exclude(worktree_path: &Path, artifact_dir: &str) -> Result<()> {
    let gitdir_raw = git(worktree_path, &["rev-parse", "--git-dir"])
        .context("resolving the worktree git-dir")?;
    // `--git-dir` may be relative to the worktree when the worktree
    // is itself a linked worktree (returns the absolute path to
    // `.git/worktrees/<name>`); resolve against the worktree path in
    // the relative case.
    let gitdir_path = {
        let p = Path::new(&gitdir_raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            worktree_path.join(p)
        }
    };

    // 1. Enable per-worktree config (benign capability flag; git writes
    //    `extensions.worktreeConfig = true` into the shared config and
    //    then also reads each worktree's own `config.worktree`).
    //    We call this from the worktree (no --git-dir required; git
    //    resolves the common-dir from inside the linked worktree).
    git(
        worktree_path,
        &["config", "extensions.worktreeConfig", "true"],
    )
    .context("enabling extensions.worktreeConfig")?;

    // 2. Write the pattern to a genuinely per-worktree file directly
    //    under the per-worktree gitdir (NOT under info/ — that is
    //    commondir-redirected on git 2.43).
    let exclude_file = gitdir_path.join("overmind-exclude");
    let line = format!("{}/", artifact_dir.trim_end_matches('/'));
    let existing = std::fs::read_to_string(&exclude_file).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == line) {
        let mut body = existing;
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&line);
        body.push('\n');
        std::fs::write(&exclude_file, body)
            .with_context(|| format!("writing per-worktree exclude {}", exclude_file.display()))?;
    }

    // 3. Point this worktree's core.excludesFile at our file (absolute
    //    path; `--worktree` writes into the per-worktree config.worktree,
    //    not the shared config — requires extensions.worktreeConfig=true).
    let abs_exclude = exclude_file
        .canonicalize()
        .with_context(|| format!("canonicalizing {}", exclude_file.display()))?;
    git(
        worktree_path,
        &[
            "config",
            "--worktree",
            "core.excludesFile",
            &abs_exclude.to_string_lossy(),
        ],
    )
    .context("setting per-worktree core.excludesFile")?;

    Ok(())
}

/// Scaffold the #47 Artifact Tree skeleton under
/// `<worktree>/<artifact_dir>`: write `issue.json` (the issue number)
/// and `workflow.json` (the raw manifest snapshot bytes the lane was
/// given), and create the empty `stages/`, `logs/`, `pr/` directories.
/// D5 scope boundary: it does NOT write `execute.json`/`verify.json`
/// or `pr/title.md`/`pr/body.md` contents (those are #48/#49/#50); the
/// stage count is never hard-coded.
pub fn scaffold_artifact_tree(
    worktree_path: &Path,
    artifact_dir: &str,
    issue_number: u64,
    workflow_raw: &[u8],
) -> Result<()> {
    let root = worktree_path.join(artifact_dir);
    for sub in ["stages", "logs", "pr"] {
        std::fs::create_dir_all(root.join(sub))
            .with_context(|| format!("creating {}/{sub}", root.display()))?;
    }
    let issue = serde_json::json!({
        "issue_number": issue_number,
        "created_at": now(),
    });
    std::fs::write(
        root.join("issue.json"),
        serde_json::to_vec_pretty(&issue).context("serializing issue.json")?,
    )
    .with_context(|| format!("writing {}/issue.json", root.display()))?;
    // workflow.json is the manifest text (UTF-8; `from_utf8_lossy` —
    // lossy only for non-UTF-8 bytes) wrapped as a JSON string so the
    // file is valid JSON and #50/#51 can read it back deterministically.
    let wf = serde_json::json!({
        "raw": String::from_utf8_lossy(workflow_raw),
    });
    std::fs::write(
        root.join("workflow.json"),
        serde_json::to_vec_pretty(&wf).context("serializing workflow.json")?,
    )
    .with_context(|| format!("writing {}/workflow.json", root.display()))?;
    Ok(())
}

/// Run the lane for a previously-claimed issue: create/recover the
/// worktree + branch, write the per-worktree exclude for the resolved
/// Artifact Dir, scaffold the Artifact Tree skeleton, persist the seven
/// runtime durable fields, then run the **plan** stage INSIDE the
/// worktree by REUSING #46's `run_plan_stage` (never reimplemented),
/// passing the worktree path as `repo_path` and a
/// `LocalStageRunner::with_artifact_dir`. Returns the `GateOutcome`.
/// `Err` is genuine infrastructure failure (no claimed job, git,
/// sqlite, io, workflow regression).
///
/// `base` is the deterministic worktree base dir (the CLI defaults it
/// to a `.overmind`-sibling temp dir; tests pass a tempdir).
#[allow(clippy::too_many_arguments)]
pub async fn run_lane(
    issue_number: u64,
    repo_path: &Path,
    repo: &str,
    default_branch: &str,
    base: &Path,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<GateOutcome> {
    // 1. The claimed Lane Claim must exist (set by #45's claim-issue).
    //    Loud Err on absence — never a silent proceed (mirrors #46).
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue` first")
        })?;

    // 2. Resolve the Artifact Dir from the manifest (D3 default
    //    `.overmind`). The manifest is loaded once here for the
    //    artifact-dir + the raw snapshot; `run_plan_stage` re-loads it
    //    itself (it owns the render) — we do NOT reimplement that.
    let workflow_path = repo_path.join("OVERMIND_WORKFLOW.md");
    let loaded = workflow::load(&workflow_path).map_err(|e| {
        anyhow::anyhow!("loading workflow for the lane: {}", e.detail())
    })?;
    let artifact_dir = loaded.manifest.artifact_dir_resolved().to_string();
    let workflow_raw = loaded.raw.clone();

    // 3. Create (or recover) the worktree + branch.
    let lane = {
        let repo_path = repo_path.to_path_buf();
        let base = base.to_path_buf();
        tokio::task::spawn_blocking(move || {
            ensure_worktree(&repo_path, issue_number, &base)
        })
        .await
        .context("spawn_blocking ensure_worktree")??
    };

    // 4. Git-exclude the resolved Artifact Dir for THIS worktree only,
    //    then scaffold the Artifact Tree skeleton inside the worktree.
    {
        let wt = lane.worktree_path.clone();
        let dir = artifact_dir.clone();
        let raw = workflow_raw.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            write_worktree_exclude(&wt, &dir)?;
            scaffold_artifact_tree(&wt, &dir, issue_number, &raw)?;
            Ok(())
        })
        .await
        .context("spawn_blocking exclude+scaffold")??;
    }

    // 5. Persist the seven runtime durable fields (D2). pr_number/
    //    pr_url stay NULL (that is #50). stage_output_path is the
    //    resolved artifact `stages` dir the plan stage writes into.
    let stage_output_path = format!(
        "{}/stages",
        artifact_dir.trim_end_matches('/')
    );
    let rt = RuntimeFields {
        worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
        container_id: None,
        stage_output_path: Some(stage_output_path),
        branch_name: Some(lane.branch_name.clone()),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: Some(now()),
    };
    state
        .set_job_runtime(&job.job_id, &rt)
        .await
        .context("persisting the runtime durable record")?;

    // 6. Run the PLAN stage INSIDE the worktree by REUSING #46's
    //    run_plan_stage unchanged — the worktree IS the repo_path, and
    //    the runner is rooted at the resolved Artifact Dir (D3). Only
    //    the plan stage proves the lane (Execute/Verify are #48/#49).
    let runner =
        LocalStageRunner::with_artifact_dir(lane.worktree_path.clone(), &artifact_dir);
    let outcome = run_plan_stage(
        issue_number,
        &lane.worktree_path,
        repo,
        default_branch,
        &runner,
        store,
        state,
    )
    .await
    .context("running the plan stage inside the lane")?;
    Ok(outcome)
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib lane::lane_tests 2>&1 | tail -20`
Expected: PASS — all 8 `lane_tests` green (`ensure_worktree_is_idempotent_and_deterministic`, `write_worktree_exclude_is_per_worktree_and_idempotent`, `scaffold_artifact_tree_writes_only_the_47_skeleton`, `run_lane_creates_lane_persists_runtime_and_proceeds`, `run_lane_no_claimed_job_is_an_error`, `run_lane_works_when_repo_path_is_itself_a_worktree`, `ensure_worktree_recovers_from_deleted_dir_with_stale_admin_entry`, `ensure_worktree_succeeds_over_a_stale_non_worktree_dir`). These use a real temp git repo + temp sqlite + tempfile — no Docker.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **377 + 8 = 385 passed, 1 ignored** (the 8 new `lane::lane_tests`; everything else unchanged — the lane is purely additive and reuses `run_plan_stage`).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/lane.rs
git commit -m "$(cat <<'EOF'
Issue 47: lane — worktree + exclude + artifact-tree + durable + run_lane

Lane owns the worktree + deterministic branch overmind/issue-<N>.
ensure_worktree is idempotent (reuses a pre-existing worktree/branch;
works whether repo_path is the main checkout or itself a worktree).
write_worktree_exclude uses per-worktree config
(extensions.worktreeConfig + core.excludesFile -> a genuinely
per-worktree <gitdir>/overmind-exclude file) because git 2.43 treats
$GIT_DIR/info/exclude as commondir-shared for linked worktrees; the
worktree's git status is clean while the main checkout is unaffected.
B1/B2 recovery + the rest of Task 5 unchanged. scaffold_artifact_tree
writes only issue.json + workflow.json + empty stages/,logs/,pr/ (D5:
no execute/verify/pr contents; no hard-coded stage count). run_lane
persists the 7 runtime durable fields via set_job_runtime then REUSES
#46's run_plan_stage unchanged with the worktree as repo_path + a
with_artifact_dir runner. Tested with temp git repo + temp sqlite +
tempfile (no Docker).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: `lane` — `LaneContainer` (provider-agnostic `bollard` `ubuntu:24.04`, Docker-opt-in test only)

Add a real `bollard` `ubuntu:24.04` container backing for agent runners inside the lane. Provider-agnostic (depends on the stage id + the runner contract, never branches on the provider to decide an outcome). The default unit-test path is unaffected; the container is exercised only by an `OVERMIND_DOCKER_TESTS=1`-gated test (mirroring the worker `docker.rs` convention) so CI without Docker stays green.

**Files:**
- Modify: `crates/master/src/lane.rs`

- [ ] **Step 1: Write the Docker-opt-in test**

Append to `crates/master/src/lane.rs`, inside `mod lane_tests` (immediately before its closing `}`):

```rust
    /// Mirrors `docker.rs`'s `OVERMIND_DOCKER_TESTS` env-gate convention
    /// (an early `return` is a passing skip in libtest): workstations
    /// without Docker aren't broken; CI/local with Docker exports
    /// OVERMIND_DOCKER_TESTS=1 to opt in.
    fn docker_or_skip() -> bool {
        std::env::var("OVERMIND_DOCKER_TESTS").is_ok()
    }

    #[tokio::test]
    async fn lane_container_runs_a_shell_in_ubuntu_when_docker_optin() {
        if !docker_or_skip() {
            eprintln!(
                "lane_container_runs_a_shell_in_ubuntu_when_docker_optin: \
                 skipped (set OVERMIND_DOCKER_TESTS=1 to run)"
            );
            return;
        }
        let lc = match LaneContainer::connect() {
            Ok(lc) => lc,
            Err(e) => {
                eprintln!("skipped: cannot connect to docker.sock: {e:#}");
                return;
            }
        };
        // Provider-agnostic: the call takes a stage id + a command, NOT
        // a provider. It returns the container id + exit code; the
        // outcome of the STAGE is still decided by the gate from the
        // artifact (#46), never by branching on a provider here.
        let out = lc
            .run_in_ubuntu("plan", "echo overmind-lane-ok")
            .await
            .expect("ubuntu:24.04 container runs the command");
        assert_eq!(out.exit_code, 0, "the shell ran in ubuntu:24.04");
        assert!(
            !out.container_id.is_empty(),
            "a real container id was returned"
        );
    }
```

- [ ] **Step 2: Run the test to verify it fails (compile)**

Run: `cargo test -p overmind --lib lane::lane_tests::lane_container_runs_a_shell_in_ubuntu_when_docker_optin 2>&1 | tail -20`
Expected: FAIL — compile error: `LaneContainer` not defined. (Without `OVERMIND_DOCKER_TESTS=1` the test body self-skips at runtime, but it must first **compile**, which requires `LaneContainer`.)

- [ ] **Step 3: Implement `LaneContainer`**

Append to `crates/master/src/lane.rs`, immediately before `#[cfg(test)] mod lane_tests` (after `run_lane`). Add the bollard imports to the existing module-scope `use` block region (these are disjoint from the Task 5 imports — add them as new lines after `use std::path::{Path, PathBuf};`):

```rust
use bollard::container::{Config, CreateContainerOptions, StartContainerOptions, WaitContainerOptions};
use bollard::image::CreateImageOptions;
use bollard::models::HostConfig;
use bollard::Docker;
use futures_util::StreamExt;

/// The Ubuntu image agent-runner stages execute inside. Phase 2a is
/// Ubuntu-only (PRD #40). An immutable-ish pinned tag; bollard's pull
/// is a cheap manifest check when the local digest is current (mirrors
/// the worker `DockerSpawner::ensure_image` rationale).
pub const LANE_IMAGE: &str = "ubuntu:24.04";

/// The outcome of one container run: the id (persisted as the durable
/// `container_id`) + the exit code.
#[derive(Debug, Clone)]
pub struct LaneContainerOutcome {
    pub container_id: String,
    pub exit_code: i64,
}

/// A provider-agnostic `bollard` `ubuntu:24.04` backing for agent
/// runners inside the lane. It depends ONLY on the stage id + a command
/// (the StageRunner contract boundary); it NEVER branches on
/// Claude/Codex/Gemini to decide an outcome — the gate decides the
/// stage outcome from the artifact (#46). Implemented + opt-in-tested
/// (`OVERMIND_DOCKER_TESTS=1`); the default lane path uses the shell
/// `LocalStageRunner` so CI without Docker stays green. #48 wires this
/// into the agent-runner stage; #47 only proves it spawns Ubuntu.
pub struct LaneContainer {
    client: Docker,
}

impl LaneContainer {
    /// Connect to the local Docker daemon (`/var/run/docker.sock`),
    /// mirroring the worker `DockerSpawner::connect`.
    pub fn connect() -> Result<Self> {
        let client = Docker::connect_with_unix_defaults()
            .context("connecting to /var/run/docker.sock")?;
        Ok(Self { client })
    }

    async fn ensure_image(&self) -> Result<()> {
        // Pull is a cheap manifest check when the local digest is
        // current (LAN/local). Always attempt — mirrors the worker
        // ensure_image rationale for mutable-ish tags.
        let opts = CreateImageOptions {
            from_image: LANE_IMAGE.to_string(),
            ..Default::default()
        };
        let mut stream = self.client.create_image(Some(opts), None, None);
        while let Some(chunk) = stream.next().await {
            chunk.with_context(|| format!("pulling image {LANE_IMAGE}"))?;
        }
        Ok(())
    }

    /// Run `command` (as `sh -c`) inside a fresh `ubuntu:24.04`
    /// container and wait for it to exit. `_stage_id` is reserved for
    /// #48 tracing — it is NOT used to branch on a provider. Returns
    /// the container id + exit code; the STAGE outcome is still the
    /// gate's call from the artifact (#46), never decided here.
    ///
    /// The container is ephemeral: `HostConfig.auto_remove = true` so
    /// the Docker daemon removes it on exit (mirrors the worker
    /// `DockerSpawner` `run` path — no dead containers leaked per run).
    /// The `wait_container` stream is subscribed BEFORE `start_container`
    /// (the documented bollard pattern) so the ordering is preserved even
    /// with auto_remove.
    pub async fn run_in_ubuntu(
        &self,
        _stage_id: &str,
        command: &str,
    ) -> Result<LaneContainerOutcome> {
        self.ensure_image().await?;
        let config = Config::<String> {
            image: Some(LANE_IMAGE.to_string()),
            cmd: Some(vec![
                "sh".to_string(),
                "-c".to_string(),
                command.to_string(),
            ]),
            host_config: Some(HostConfig {
                auto_remove: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        let created = self
            .client
            .create_container::<String, String>(
                None::<CreateContainerOptions<String>>,
                config,
            )
            .await
            .context("creating ubuntu:24.04 lane container")?;
        let container_id = created.id;
        // Subscribe to wait BEFORE start so a fast exit is not missed
        // (the documented bollard pattern, as in the worker wrapper).
        let mut wait_stream = self
            .client
            .wait_container::<String>(&container_id, None::<WaitContainerOptions<String>>);
        self.client
            .start_container::<String>(&container_id, None::<StartContainerOptions<String>>)
            .await
            .context("starting lane container")?;
        let msg = wait_stream
            .next()
            .await
            .context("wait_container stream closed before a result")?
            .context("waiting for lane container exit")?;
        Ok(LaneContainerOutcome {
            container_id,
            exit_code: msg.status_code,
        })
    }
}
```

- [ ] **Step 4: Run the test (skips without Docker, must compile + pass)**

Run: `cargo test -p overmind --lib lane::lane_tests 2>&1 | tail -20`
Expected: PASS — all `lane_tests` green; `lane_container_runs_a_shell_in_ubuntu_when_docker_optin` self-skips (prints the skip line, returns) since `OVERMIND_DOCKER_TESTS` is unset, exactly like the worker `docker_tests`. It still **compiled** (proving `LaneContainer` is real). No new test counts toward the green total (a self-skipping test that returns early still counts as "passed" — same as the worker docker tests, which are part of the 361 baseline as passing skips).

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **385 + 1 = 386 passed, 1 ignored** (the 1 new `lane::lane_tests::lane_container_runs_a_shell_in_ubuntu_when_docker_optin` self-skips and counts as passed, matching the worker docker-test convention; no Docker required in CI).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/lane.rs
git commit -m "$(cat <<'EOF'
Issue 47: lane — LaneContainer (provider-agnostic bollard ubuntu:24.04)

Real bollard ubuntu:24.04 backing for agent runners inside the lane.
Provider-agnostic: run_in_ubuntu takes a stage id + command, never
branches on Claude/Codex/Gemini to decide an outcome (the gate decides
from the artifact, #46). Mirrors the worker DockerSpawner (connect /
ensure_image / wait-before-start). The test is gated behind
OVERMIND_DOCKER_TESTS=1 (worker docker.rs convention) so CI without
Docker stays green; the default lane path uses the shell
LocalStageRunner. #48 wires this into the agent-runner stage.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: CLI `run-lane` verb (gh-before-runtime, reuses `run_lane`)

Wire the `RunLane` subcommand + `run_lane` handler following the established gh-before-runtime pattern (mirror `run_plan_issue`): resolve `GhWorkpadStore` synchronously before the runtime, reuse `store.slug()` + `repo_default_branch`, build the runtime, presence-check the claimed job, then call `lane::run_lane`. Exit codes mirror #46: proceed/pending/blocked/failed → 0 (loud stdout); no-claimed-job → 2; infra → 1; config → 2.

**Files:**
- Modify: `crates/master/src/main.rs`

- [ ] **Step 1: Add the `RunLane` subcommand**

In `crates/master/src/main.rs`, in the `Commands` enum, after the `PlanIssue { ... }` variant (it ends at line 131 with `},`) and before the enum's closing `}` at line 132, add:

```rust
    /// Phase 2a lane runtime: create the single-account lane (git
    /// worktree + branch `overmind/issue-<N>`), git-exclude the
    /// resolved artifact dir, scaffold the `.overmind/` artifact tree,
    /// persist the runtime durable record, and run the `plan` stage
    /// INSIDE the lane (reusing #46's gate). The issue must already be
    /// claimed (`claim-issue`). Execute/Verify/PR are later slices.
    RunLane {
        /// Issue number whose claimed job to run a lane for.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md (may be
        /// the main checkout or itself a worktree).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

- [ ] **Step 2: Route the subcommand**

In `crates/master/src/main.rs`, in the `match cli.command` block, after the `Some(Commands::PlanIssue { ... }) => run_plan_issue(...)` arm (it ends at line 188 with `run_plan_issue(&cli.config, issue_number, &repo_path),`) and before the closing `}` of the match at line 189, add:

```rust
        Some(Commands::RunLane {
            issue_number,
            repo_path,
        }) => run_lane_cli(&cli.config, issue_number, &repo_path),
```

- [ ] **Step 3: Add the handler**

In `crates/master/src/main.rs`, append at the end of the file (after `run_plan_issue`, which ends the file at line 741 with its closing `}`):

```rust

fn run_lane_cli(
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
    // shells out to `gh` (blocking), mirroring run_plan_issue. Keeps no
    // blocking subprocess on the current-thread runtime.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the resolved slug + default branch (no second `gh repo
    // view`); both shell out to `gh` (blocking), mirroring
    // run_plan_issue — they reconstruct RenderVars faithfully inside
    // run_plan_stage so the plan stage renders identically to claim
    // time (a `{{ repo }}` template re-renders to the SAME real slug).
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
    let repo_path = repo_path.to_path_buf();
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        // No claimed job is an operator error (config-class): exit 2
        // with a clear message, never a silent proceed. Presence-only
        // check — lane::run_lane re-reads the row itself.
        match state.find_job_by_issue(issue_number as i64).await {
            Ok(Some(_)) => { /* proceed */ }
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
        }
        // Deterministic worktree base: namespaced by SHA-256 of the
        // canonicalized git common-dir so repos sharing a basename and
        // smoke re-runs never collide. `lane_base` is the single source
        // of truth (also used by ensure_worktree internally); they
        // cannot diverge. Recovery/reuse is idempotent (ensure_worktree).
        let base = match overmind::lane::lane_base(&repo_path) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: computing lane base dir: {e:#}");
                return ExitCode::from(1);
            }
        };
        match overmind::lane::run_lane(
            issue_number,
            &repo_path,
            &repo_slug,
            &default_branch,
            &base,
            &store,
            &state,
        )
        .await
        {
            Ok(outcome) => {
                // All gate outcomes exit 0 with a loud stdout line (no
                // silent fallback) — the Workpad carries the detail.
                let reason = outcome
                    .reason()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                println!(
                    "run-lane {issue_number}: {}{reason} (lane created; see Overmind Workpad)",
                    outcome.workpad_state()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: run-lane infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}
```

- [ ] **Step 4: Build + format + clippy + full suite**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff (run `cargo fmt --all` first, then clippy; if `fmt` rewrote anything it is whitespace-only and will be committed in this task's commit). clippy is clean: `run_lane`/`run_lane_cli` carry no too-many-arguments finding under the threshold (7 args on `run_lane` is exactly at clippy's default limit of 7 — but to be safe `run_lane` already carries `#[allow(clippy::too_many_arguments)]` from Task 5); the presence-only no-claimed-job check (`Ok(Some(_)) => { /* proceed */ }`) yields no unused-binding finding. No other finding is expected.

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — still **386 passed, 1 ignored** (the CLI handler adds no unit tests; its behavior is covered by Task 5's `lane_tests` and Task 8's e2e smoke).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 47: cli — run-lane verb (gh-before-runtime, reuses run_lane)

`overmind run-lane ISSUE --repo-path P` resolves GhWorkpadStore
synchronously (mirrors plan-issue/claim-issue), presence-checks the
claimed job, then calls lane::run_lane with a deterministic temp
worktree base. proceed/pending/blocked/failed all exit 0 with a loud
stdout line (the Workpad carries the detail); no claimed job -> exit 2
with a clear message; infra -> 1; config -> 2. fmt + clippy clean.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 8: e2e functional smoke, fmt/clippy/full-suite gates, Self-Review, clean tree, PR

Add the opt-in end-to-end smoke (the slice's own functional smoke evidence: a lane is created, a shell `plan` stage runs inside it, artifacts + the durable record are produced, and the artifact dir is git-excluded — asserted via `git status` cleanliness, not `check-ignore`). Run all gates, the Self-Review pass, confirm a clean tree, and (controller-gated) open the PR.

**Files:**
- Create: `scripts/test/slice47_e2e.sh`

- [ ] **Step 1: Create the opt-in e2e smoke**

Create `scripts/test/slice47_e2e.sh` (mirror `slice46_e2e.sh`; mark it executable in the commit):

```bash
#!/usr/bin/env bash
# Issue 47 functional smoke: the single-account lane runtime end to
# end. `claim-issue` then `run-lane` for a plannable issue: a git
# worktree + branch overmind/issue-<N> is created, the `.overmind/`
# artifact dir is git-excluded via the genuinely per-worktree
# info/exclude, the artifact tree skeleton is scaffolded, the runtime
# durable record is persisted, and a real LocalStageRunner shell `plan`
# stage runs INSIDE the worktree -> Workpad `planning` + proceed. The
# artifact dir is excluded: `git status --porcelain` inside the
# worktree is clean (NOT `git check-ignore` — git 2.43 does not honor a
# linked worktree's $GIT_DIR/info/exclude for check-ignore, only
# $GIT_COMMON_DIR's; `git status` DOES honor it). Workpad I/O is
# stubbed by a fake `gh` on PATH (no GitHub access). Opt-in: set
# OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice47_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice47_e2e] $*"; }
fail() { echo "[slice47_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice47_e2e] OK: $*"; }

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
# INSIDE whatever worktree it runs in. The command is provider-agnostic
# shell — proving the lane/runner/gate never branch on a provider.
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
    runner: claude
    prompt_template: "do {{ issue_number }}"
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
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "seed"

ISSUE=47
: > "$OVERMIND_WP_FILE"
log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"
grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" \
  || fail "issue not claimed"

log "run-lane $ISSUE"
OUT="$("$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "run-lane $ISSUE: planning" \
  || fail "expected run-lane planning, got: $OUT"
ok "run-lane -> Workpad planning (proceed)"

# The Workpad reflects planning.
grep -Eq '"state":[[:space:]]*"planning"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not planning: $(cat "$OVERMIND_WP_FILE")"

# The deterministic worktree was created with the right branch.
# Compute the lane_base the same way lane_base() does: SHA-256 of the
# canonicalized git common-dir, first 4 bytes as 8 hex digits.
_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
WT_BASE="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}"
WT="$WT_BASE/issue-$ISSUE"
test -d "$WT" || fail "worktree dir not created at $WT"
BR="$(git -C "$WT" rev-parse --abbrev-ref HEAD)"
test "$BR" = "overmind/issue-$ISSUE" || fail "wrong branch: $BR"
ok "worktree + branch overmind/issue-$ISSUE created"

# The artifact tree skeleton was scaffolded inside the worktree.
test -f "$WT/.overmind/issue.json" || fail "issue.json missing"
test -f "$WT/.overmind/workflow.json" || fail "workflow.json missing"
test -d "$WT/.overmind/stages" || fail "stages/ missing"
test -d "$WT/.overmind/logs" || fail "logs/ missing"
test -d "$WT/.overmind/pr" || fail "pr/ missing"
# D5: no Execute/Verify/PR contents.
test ! -f "$WT/.overmind/stages/execute.json" || fail "execute.json must NOT exist (#48)"
test ! -f "$WT/.overmind/stages/verify.json" || fail "verify.json must NOT exist (#49)"
test ! -f "$WT/.overmind/pr/title.md" || fail "pr/title.md must NOT exist (#50)"
# The plan stage actually ran inside the lane.
test -f "$WT/.overmind/stages/plan.json" || fail "plan.json not produced in the lane"
ok "artifact tree scaffolded + plan stage ran inside the lane"

# The artifact dir is git-excluded: status clean inside the worktree
# (NOT check-ignore — git 2.43 linked-worktree limitation).
PORC="$(git -C "$WT" status --porcelain)"
echo "$PORC" | grep -q ".overmind" \
  && fail "artifact dir leaked into git status: $PORC"
ok "artifact dir git-excluded (git status --porcelain clean)"

# The runtime durable record was persisted.
WT_DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT worktree_path, branch_name, stage_output_path, state FROM jobs WHERE issue_number=47").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$WT_DB" | grep -q "overmind/issue-47" \
  || fail "durable branch_name not persisted: $WT_DB"
echo "$WT_DB" | grep -q ".overmind/stages" \
  || fail "durable stage_output_path not persisted: $WT_DB"
echo "$WT_DB" | grep -q "planning" \
  || fail "durable state not advanced to planning: $WT_DB"
ok "runtime durable record persisted (worktree/branch/stage_output/state)"

# Idempotent re-run: run-lane again must not crash (pre-existing
# worktree + branch); still proceeds.
OUT2="$("$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO")"
echo "$OUT2" | grep -q "run-lane $ISSUE: planning" \
  || fail "idempotent re-run failed: $OUT2"
ok "run-lane is idempotent on a pre-existing worktree"

# run-lane on an unclaimed issue -> exit 2, clear message.
set +e
"$BIN" --config "$CFG" run-lane 999 --repo-path "$REPO" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed run-lane should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "run-lane on an unclaimed issue -> exit 2 with a clear message"

# Third run: fully remove the worktree (simulating a crash/cleanup),
# then run-lane a third time and assert it recovers via the
# prune-then-add contract and still reports planning.
git -C "$REPO" worktree remove --force "$WT" 2>/dev/null || true
OUT3="$("$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO")"
echo "$OUT3" | grep -q "run-lane $ISSUE: planning" \
  || fail "third run (post worktree-remove recovery) failed: $OUT3"
grep -Eq '"state":[[:space:]]*"planning"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not planning after third run: $(cat "$OVERMIND_WP_FILE")"
ok "run-lane recovers from a fully-removed worktree (third run)"

echo "[slice47_e2e] ALL OK"
```

- [ ] **Step 2: Format, lint, and full test gates (hard gate before the smoke)**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff after the per-task fmt runs (if it rewrote anything it is whitespace-only — commit it in this task's commit); clippy is clean across the whole workspace with `-D warnings`. This is the hard fmt/clippy gate (mirrors #46 Task 6).

Run: `cargo test --workspace 2>&1 | tail -8`
Expected: all tests PASS — **386 passed, 1 ignored** including the new `state::v3_tests` (6), `workflow::artifact_dir_tests` (8 — 4 original + 4 new M1 safety-validation), `plan_gate::runner_tests` (the 2 new), `lane::lane_tests` (8 + the 1 self-skipping Docker test), plus the full pre-existing #45+#46 suite (regression preserved at the 361 baseline).

- [ ] **Step 3: Run the opt-in functional smoke**

Run: `chmod +x scripts/test/slice47_e2e.sh && OVERMIND_E2E=1 bash scripts/test/slice47_e2e.sh`
Expected: ends with `[slice47_e2e] ALL OK` and exit 0 (lane created → worktree + branch `overmind/issue-47`; artifact tree scaffolded; plan stage ran inside the lane → Workpad `planning`; artifact dir git-excluded via `git status` cleanliness; runtime durable record persisted; idempotent re-run; unclaimed → exit 2; third run after `git worktree remove --force` → recovers and still proceeds with `planning`). This is the slice's functional smoke evidence; record the final lines in the PR body.

- [ ] **Step 4: Commit the e2e smoke**

```bash
git add scripts/test/slice47_e2e.sh
git update-index --chmod=+x scripts/test/slice47_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 47: e2e — slice47 functional smoke (lane runtime end to end)

scripts/test/slice47_e2e.sh (opt-in OVERMIND_E2E=1): claim-issue then
run-lane for a plannable issue -> a git worktree + branch
overmind/issue-47 is created, the .overmind/ artifact tree skeleton is
scaffolded, the runtime durable record (worktree/branch/stage_output/
state) is persisted, and a real LocalStageRunner shell `plan` stage
runs INSIDE the worktree -> Workpad planning/proceed. The artifact dir
is git-excluded asserted via `git status --porcelain` cleanliness (NOT
check-ignore — git 2.43 linked-worktree limitation, documented).
Idempotent re-run + unclaimed -> exit 2 also covered. Fake `gh`
persists+serves the single Workpad (no GitHub access).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 5: Final regression confirmation**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **386 passed, 1 ignored, 0 failed** (the 361 baseline preserved + 25 new tests; arithmetic in Self-Review §5).

- [ ] **Step 6: Self-review pass**

Re-read the `## Self-Review` section below against the diff. Confirm every Issue #47 acceptance criterion (AC1–AC6) maps to a landed task, the placeholder scan is clean, every referenced #45/#46 symbol is defined in some task or verified in-tree, and the per-task cumulative test-count arithmetic is internally consistent. Fix any gap before the PR.

- [ ] **Step 7: Confirm a clean tree**

Run: `git status --porcelain`
Expected: empty (everything committed). The created worktree lives under the system temp dir (`overmind-lanes-*`), NOT inside this repo, and the smoke removes it; the `.overmind/` artifact dir only ever exists inside that out-of-repo worktree (and is excluded there anyway) — it never appears in this repo's `git status`. If anything is uncommitted, it is a missed gate above — resolve and amend the relevant task's commit, do not create a stray commit.

- [ ] **Step 8: Push and open the PR** *(the controller gates whether this step runs)*

```bash
git push -u origin worktree-issue-47-container-lane-runtime
gh pr create --base main --title "Issue 47: Single-account container lane runtime + artifact collection" --body "$(cat <<'EOF'
Closes #47. Parent #40. Blocked-by #45 (merged) + #46 (merged).
Preserves #39 umbrella invariants and the workflow-extensibility
decision.

Phase 2a single-account lane runtime + artifact collection:

- `lane`: `Lane` owns the git worktree + deterministic branch
  `overmind/issue-<N>`. `ensure_worktree` is idempotent (recovers a
  pre-existing worktree/branch; works whether `repo_path` is the main
  checkout or itself a worktree). `write_worktree_exclude` writes a
  genuinely per-worktree `core.excludesFile` (`extensions.worktreeConfig`
  + `git config --worktree` → a per-worktree `<gitdir>/overmind-exclude`
  file) for the resolved Artifact Dir (never the shared
  `.git/info/exclude` — git commondir-redirects it for linked worktrees
  — never a tracked `.gitignore`). `scaffold_artifact_tree` writes only `issue.json` +
  `workflow.json` + the empty `stages/`,`logs/`,`pr/` dirs (D5: no
  Execute/Verify/PR contents; the stage count is never hard-coded).
  `run_lane` persists the seven runtime durable fields via
  `set_job_runtime`, then REUSES #46's `run_plan_stage` unchanged with
  the worktree as `repo_path` + a `LocalStageRunner::with_artifact_dir`
  — the gate is never reimplemented. `LaneContainer` is a real,
  provider-agnostic `bollard` `ubuntu:24.04` backing for agent runners
  (implemented + unit-tested behind `OVERMIND_DOCKER_TESTS=1`,
  mirroring the worker `docker.rs` convention so CI without Docker
  stays green; the default path + smoke use the shell runner).
- `state`: migration v3 (`ALTER TABLE jobs ADD COLUMN` x7, all
  `TEXT NULL`) — `worktree_path`, `container_id`, `stage_output_path`,
  `branch_name`, `pr_number`, `pr_url`, `last_heartbeat_at`. Additive +
  backward-safe (existing rows get NULL; v2→v3 upgrades, already-v3 is
  a no-op, fresh runs v1→v2→v3). `JobRow` gains the 7 `Option<String>`
  fields; NULL-safe read/write; a focused `set_job_runtime` setter
  (`set_job_state`'s signature is untouched). The full 12-field PRD
  durable record = the 5 pre-existing-mapped columns
  (`job_id`/`attempt_id`/`issue_number`/`workflow_hash`/`stage` +
  `account`/`lane`/`workpad_comment_id`) + the 7 new.
- `workflow`: `pub artifact_dir: Option<String>` on `WorkflowManifest`
  added as an explicit known field so `deny_unknown_fields` stays
  strict; `artifact_dir_resolved()` defaults to `.overmind`.
- `plan_gate`: `LocalStageRunner` parameterized by an artifact-root
  (`with_artifact_dir`); `new` keeps the `.overmind` default so every
  #46 test stays green unchanged. `run_plan_stage`'s signature is
  unchanged (it takes `&dyn StageRunner`; the lane picks the runner).
- `run-lane` CLI verb (gh-before-runtime, mirrors `plan-issue`;
  proceed/pending/blocked/failed all exit 0 loud; no claimed job →
  exit 2; infra → 1; config → 2).

## Locked-decision notes for review (D1–D5)
The container-backed agent runner (D1) is implemented + opt-in-tested
only; the proven path is a provider-agnostic shell stage via #46's
`LocalStageRunner` inside the worktree. The Artifact Dir is always
git-excluded via per-worktree config `core.excludesFile` (NOT
`info/exclude` — see the execution-discovered defect section); exclusion
is asserted via `git status --porcelain` cleanliness, NOT `git
check-ignore` (git 2.43 does not honor per-worktree `core.excludesFile`
for `check-ignore`; this is documented in the lane module and CONTEXT.md).

## Verification
- `cargo fmt --all` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace` — all pass (25 new tests; the 361-test
  pre-existing #45+#46 suite green)
- Functional smoke: `OVERMIND_E2E=1 bash scripts/test/slice47_e2e.sh`
  — `[slice47_e2e] ALL OK` (lane created → worktree + branch; artifact
  tree scaffolded; plan stage ran inside the lane → Workpad
  `planning`; artifact dir git-excluded; durable record persisted;
  idempotent re-run; unclaimed → exit 2; third run after
  `git worktree remove --force` → recovers via prune-then-add and
  still proceeds with `planning`)

## Domain language
CONTEXT.md gains: Lane, Artifact Tree, Artifact Dir, Runtime Durable
Record (+ relationships).

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**1. Spec/AC coverage (Issue #47):**
- **AC1** "One account / one lane Ubuntu container + worktree runtime hosts stage execution" → `lane::Lane` + `ensure_worktree` create the single-account/single-lane worktree (Task 5); the plan stage runs *inside* the worktree (`run_lane` passes `lane.worktree_path` as `run_plan_stage`'s `repo_path`); `lane::LaneContainer` is the real `bollard` `ubuntu:24.04` backing for agent runners (Task 6), provider-agnostic, unit-tested behind `OVERMIND_DOCKER_TESTS=1` (mirroring `docker.rs`'s `OVERMIND_DOCKER_TESTS` env-gate convention — an early `return` is a passing skip in libtest — so CI stays green); the default proven path is the shell `LocalStageRunner` inside the worktree (D1). Tests: `lane_tests::run_lane_creates_lane_persists_runtime_and_proceeds`, `lane_tests::run_lane_works_when_repo_path_is_itself_a_worktree`, `lane_tests::lane_container_runs_a_shell_in_ubuntu_when_docker_optin` (Tasks 5/6); smoke Step "worktree + branch ... created" (Task 8).
- **AC2** "`.overmind/` artifact tree created with the documented layout and git-excluded via worktree-local exclude" → `scaffold_artifact_tree` writes `issue.json` + `workflow.json` + the empty `stages/`,`logs/`,`pr/` dirs (Task 5); `write_worktree_exclude` uses per-worktree config `core.excludesFile` (via `extensions.worktreeConfig=true`) pointing at a genuinely per-worktree `<gitdir>/overmind-exclude` file for the resolved dir, idempotent, never the shared `.git/info/exclude`, never a tracked `.gitignore` (Task 5; see execution-discovered defect section for the corrected mechanism); exclusion asserted via `git status --porcelain` cleanliness (the worktree is clean AND the main checkout still sees `.overmind/`, proving no shared pollution). Tests: `lane_tests::scaffold_artifact_tree_writes_only_the_47_skeleton`, `lane_tests::write_worktree_exclude_is_per_worktree_and_idempotent` (asserts worktree clean + main still dirty + no `.gitignore` + idempotent single pattern line), `lane_tests::run_lane_creates_lane_persists_runtime_and_proceeds` (asserts `git status` clean) (Task 5); smoke "artifact tree scaffolded" + "artifact dir git-excluded (git status --porcelain clean)" (Task 8).
- **AC3** "Workflow-provided artifact-directory override supported; default remains excluded `.overmind/`; artifact dir not committed" → `WorkflowManifest::artifact_dir` (explicit field, `deny_unknown_fields` preserved) + `artifact_dir_resolved()` default `.overmind` (Task 3); `LocalStageRunner::with_artifact_dir` threads the resolved root, `new` keeps the `.overmind` default (Task 4); `run_lane` resolves it once from the manifest and uses it for the exclude line, the scaffold, the durable `stage_output_path`, and the runner (Task 5). Tests: `workflow::artifact_dir_tests` (4) (Task 3), `plan_gate::runner_tests::with_artifact_dir_uses_a_custom_root_for_stages_and_logs` + `new_still_defaults_to_overmind_root` (Task 4); the resolved dir is the one excluded so it is never committed (`git status` clean test, Task 5).
- **AC4** "Master durable-state record persists: job_id, attempt_id, issue number, workflow snapshot hash, current stage, worktree path, container/lane session id, stage output path, Workpad comment id, branch name, PR number/url, last heartbeat, claimed account/lane" → migration v3 adds the 7 missing columns; the 5 others are pre-existing (`job_id`/`attempt_id`/`issue_number`/`workflow_hash`/`stage` + `account`/`lane`/`workpad_comment_id`), so all 12 PRD fields persist; `JobRow` + the 7 `Option<String>` fields + `RuntimeFields` + `set_job_runtime` (Task 2); `run_lane` persists `worktree_path`/`branch_name`/`stage_output_path`/`last_heartbeat_at` (pr_* stay NULL — that is #50) (Task 5). Tests: `state::v3_tests` (6 — fresh v1→v2→v3, idempotent, v2→v3 preserving rows, `set_job_runtime` round-trip, `set_job_runtime` full-overwrite/NULL-clearing, missing-job error) (Task 2), `lane_tests::run_lane_creates_lane_persists_runtime_and_proceeds` (asserts persisted fields) (Task 5); smoke "runtime durable record persisted" (Task 8).
- **AC5** "The #46 stage runner executes inside the lane against real artifacts/logs" → `run_lane` REUSES `plan_gate::run_plan_stage` unchanged (not reimplemented), passing `lane.worktree_path` as `repo_path` + a `LocalStageRunner::with_artifact_dir(worktree, resolved_dir)`; the shell `plan` stage really writes `<artifact_dir>/stages/plan.json` + `<artifact_dir>/logs/plan.log` inside the worktree and the reused #46 gate transitions the Workpad + jobs row (Task 5). Tests: `lane_tests::run_lane_creates_lane_persists_runtime_and_proceeds` (asserts the real `plan.json` inside the worktree + `state == "planning"` + Workpad `state == "planning"`) (Task 5); smoke "plan stage ran inside the lane" (Task 8).
- **AC6** "Slice carries its own functional smoke evidence (lane created, a stage runs inside it, artifacts + durable state produced and git-excluded)" → `scripts/test/slice47_e2e.sh` (opt-in `OVERMIND_E2E=1`, mirror `slice46_e2e.sh`): claim-issue → run-lane → asserts worktree+branch, artifact tree scaffolded, plan stage ran inside the lane → Workpad `planning`, durable record persisted, artifact dir git-excluded (`git status` clean), idempotent re-run, unclaimed → exit 2, third run after `git worktree remove --force` → recovers via prune-then-add and still proceeds with `planning` (Task 8); plus the `lane_tests` integration coverage including the two B1/B2 regression tests (Task 5).
- **D5 scope boundary** "NO Execute/Verify stage logic, NO PR create/update, NO duplicate-dispatch guard; do NOT write execute.json/verify.json/pr/*.md contents; do NOT hard-code the stage count" → only the plan stage is run (`run_lane` reuses `run_plan_stage`, which finds the `plan` stage via `.iter().find(|s| s.id == "plan")` — no count assumption); `scaffold_artifact_tree` writes only `issue.json`/`workflow.json` + empty dirs; `pr_number`/`pr_url` stay NULL (left for #50); no `gh issue create`/no dup-guard. Pinned by `lane_tests::scaffold_artifact_tree_writes_only_the_47_skeleton` (asserts execute.json/verify.json/pr/*.md do NOT exist) (Task 5) and the smoke's D5 negative checks (Task 8). Clean seams left for #48 (worktree + pr/ dir + `LaneContainer` agent-spawn use), #49 (logs/stages writable + exclude), #50 (persisted branch_name; sets pr_* via `set_job_runtime`), #51 (reads JobRow.state/branch_name/pr_url via `find_job_by_issue`).

**2. Placeholder scan:** No "TBD"/"handle errors"/"similar to"/"add error handling"/"write tests for the above"/"etc." in any code or step. Every code step contains complete, compilable Rust/bash; every run step has an exact command + expected output; every task ends in a `git add <exact files> && git commit` with the required `Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>` footer; Task 8 Step 8 is the controller-gated push + `gh pr create --base main` with a full body containing `Closes #47`.

**3. Type/signature consistency vs the verified #45/#46 in-tree APIs:** Verified against the actual source in this worktree:
- `state.rs`: `JobRow` (verbatim 12 fields confirmed at `crates/master/src/state.rs:103`; the 7 new appended after `updated_at`, derives `PartialEq, Eq` — every constructor enumerated & updated: `claim.rs:176`, `plan_gate.rs:954` orchestration test, `tests/jobs_state.rs:13`, plus the two `state.rs` read/write sites in Task 2 itself, plus the new `v3_tests` fixture). `MIGRATIONS: &[(i64, &str)]` (confirmed `state.rs:455`; v3 appended; `run_migrations` loop unchanged — gates `*v > current`, one tx per migration + `schema_version` insert, so v3 is idempotent/ordered automatically). `claim_job`/`find_job_by_issue` SQL updated for the 19-column shape with `Option<String>` (rusqlite `ToSql`/`get::<_, Option<String>>` map `NULL`↔`None`). `set_job_state(&str,&str,&str,&str)` signature **untouched**; new `set_job_runtime(&str,&RuntimeFields)` added after it (mirrors `set_job_state`'s `spawn_blocking` + `anyhow::ensure!(n == 1, ...)` pattern). `RuntimeFields` is a new pub struct (derives `Default` for ergonomic `None` construction). `tests/heartbeat_db.rs` version assertions at lines 56 + 81 bumped 2→3 (verified those are the only two `assert_eq!(version, 2 ...)` sites; the other two `schema_version` mentions are SQL `SELECT MAX(version)` strings, unchanged).
- `workflow.rs`: `WorkflowManifest` (confirmed `version: u32, stages: Vec<StageSpec>`, `#[serde(deny_unknown_fields)]`, derives `Debug, Clone, PartialEq, Eq, Deserialize, Serialize` at `workflow.rs:56`); `artifact_dir: Option<String>` added as an **explicit** field with `#[serde(default, skip_serializing_if = "Option::is_none")]` so `deny_unknown_fields` still rejects *other* unknown keys; `artifact_dir_resolved()` accessor added; the existing `mod render_tests` `manifest_with` literal (`WorkflowManifest { version: 1, stages: vec![...] }` at `workflow.rs:550`) updated to add `artifact_dir: None`. `workflow::load(&Path) -> Result<LoadedWorkflow, WorkflowError>` and `LoadedWorkflow{manifest,raw,hash}` confirmed (`workflow.rs:64,231`) — `run_lane` uses `loaded.manifest.artifact_dir_resolved()` + `loaded.raw`.
- `plan_gate.rs`: `LocalStageRunner` (confirmed `pub struct LocalStageRunner { workdir: PathBuf }` + `pub fn new(workdir: PathBuf) -> Self` at `plan_gate.rs:223`); the two consts `STAGE_JSON_REL`/`STAGE_LOG_REL` (confirmed `plan_gate.rs:122-123`) replaced by `STAGES_SUBDIR`/`LOGS_SUBDIR`/`DEFAULT_ARTIFACT_DIR`; `read_artifact(&Path,&str)` (confirmed `plan_gate.rs:184`) → `read_artifact(&Path,&str,&str)` (root threaded); `run_stage` body re-rooted; `new` behaviourally unchanged (defaults `artifact_root` to `.overmind`) so all #46 `runner_tests`/`orchestration_tests` (which use `LocalStageRunner::new` + `.overmind/...`) stay green. `pub async fn run_plan_stage(issue_number:u64, repo_path:&Path, repo:&str, default_branch:&str, runner:&dyn StageRunner, store:&dyn WorkpadStore, state:&StateStore) -> Result<GateOutcome>` confirmed verbatim at `plan_gate.rs:437-446` with `#[allow(clippy::too_many_arguments)]` — **signature unchanged**; `run_lane` calls it with `&lane.worktree_path` as `repo_path` and `LocalStageRunner::with_artifact_dir(...)` as the `&dyn StageRunner`. `GateOutcome` (`Proceed/Pending/Blocked/Failed`, `.workpad_state()`, `.reason()`) confirmed `plan_gate.rs:24,39,50` — `run_lane` returns it and the CLI maps it to a loud exit 0.
- `workpad.rs`: `WorkpadStore` trait (`find/create/update`), `FakeWorkpadStore::new()`/`.comment_count()`, `WorkpadComment{id,body}`, `extract_json_block(&str)->Option<String>`, `GhWorkpadStore::from_repo_path(&Path)->Result<Self>` + `.slug()->&str` all confirmed (`workpad.rs:135,152,184,308,115,122`) — used by the `lane_tests` fixtures and the CLI handler exactly as `run_plan_issue` does.
- `main.rs`: `Commands` enum (confirmed `enum Commands` at `main.rs:31`; `ClaimIssue` ends ~117, `PlanIssue` `{issue_number:u64, repo_path:PathBuf}` ends at line 131, enum closes line 132); the `match cli.command` arms (last is `Some(Commands::PlanIssue{...}) => run_plan_issue(...)` at 185-188, match closes 189); `run_plan_issue(&Path,u64,&Path)->ExitCode` (542? no — confirmed `fn run_plan_issue` at `main.rs:640`, file ends 741) + `repo_default_branch(&Path)->String` (confirmed `main.rs:621`) + `GhWorkpadStore::from_repo_path`/`.slug()` reuse pattern (confirmed `main.rs:656,669`) + `use std::io::{self, Write}` / `std::process::ExitCode` (confirmed `main.rs:1-2`) — `run_lane_cli` mirrors `run_plan_issue` exactly (same gh-before-runtime, same exit-code table) and `RunLane{issue_number:u64,repo_path:PathBuf}` matches `run_lane_cli(&Path,u64,&Path)`. `overmind::lane::lane_base(&Path)->Result<PathBuf>` called in `run_lane_cli` to compute the collision-safe worktree base (the CLI and library share the same computation — they cannot diverge).
- `bollard`/`futures-util` confirmed master-crate deps (`crates/master/Cargo.toml:19,22`; workspace `Cargo.toml:8,11`); `LaneContainer` mirrors the worker `DockerSpawner` API verified in `crates/worker/src/docker.rs` (`Docker::connect_with_unix_defaults`, `create_image` stream, `wait_container` subscribed before `start_container`, `CreateImageOptions`/`Config::<String>`/`CreateContainerOptions`/`StartContainerOptions`/`WaitContainerOptions`); the `OVERMIND_DOCKER_TESTS` env gate matches `docker.rs:406`'s `docker_or_skip()` convention. **No new workspace dependency.**

**4. YAGNI / scope-boundary audit:** No Execute/Verify gate (only the plan stage, via reused `run_plan_stage`). No PR create/update (`pr_number`/`pr_url` stay NULL; `pr/` dir is empty). No duplicate-dispatch guard. No `gh issue create`. No multi-stage loop. No hard-coded stage count (the plan stage is found by id in #46's reused code). `scaffold_artifact_tree` writes ONLY `issue.json`/`workflow.json` + empty dirs (no execute/verify/pr contents — pinned by a negative test + smoke checks). Migration is purely additive (`ALTER TABLE ADD COLUMN`, all `TEXT NULL`, no default — no data migration, no row rewrite). `set_job_state`'s signature is untouched (a *new* `set_job_runtime` is added, not a widened existing setter). `LocalStageRunner::new` is behaviourally unchanged (the parameterization is opt-in via `with_artifact_dir`). The container is implemented but its only test is the Docker-opt-in one — the default path never spawns a container. `lane_base` is the minimal collision-safe helper (sha2 of canonical git common-dir) — no new workspace dependency (`sha2` already present in `crates/master/Cargo.toml`).

**5. Per-task cumulative test-count consistency:** baseline **361 passed, 1 ignored** (verified by running `cargo test --workspace` in this worktree at plan-authoring time). Task 1 = 361 (scaffolding only, no tests). Task 2 `state::v3_tests` = **6** (3 sync migration + 3 async `set_job_runtime`: round-trip, full-overwrite/NULL-clearing, missing-job error) → 361 + 6 = **367**; the #45 `jobs_state` + `heartbeat_db` tests are *modified, not added* (constructors gain `None` fields; the two `heartbeat_db` version assertions flip 2→3) — count unchanged, so no double-count. Task 3 `workflow::artifact_dir_tests` = **8** (4 original + 4 new M1 safety-validation: `absolute_artifact_dir_is_rejected`, `parent_escaping_artifact_dir_is_rejected`, `empty_artifact_dir_is_rejected`, `nested_relative_artifact_dir_is_accepted`) → 367 + 8 = **375**. Task 4 `plan_gate::runner_tests` new = **2** (`with_artifact_dir_uses_a_custom_root_for_stages_and_logs`, `new_still_defaults_to_overmind_root`) → 375 + 2 = **377**; the existing #46 `runner_tests` (9) / `gate_tests` (12) / `orchestration_tests` (6) are unchanged and re-run green (regression preserved). Task 5 `lane::lane_tests` = **8** (3 sync: ensure_worktree, write_worktree_exclude, scaffold; 3 async: run_lane proceed, run_lane no-claimed-job err, run_lane from a worktree repo_path; 2 sync B1/B2 regressions: ensure_worktree_recovers_from_deleted_dir_with_stale_admin_entry, ensure_worktree_succeeds_over_a_stale_non_worktree_dir) → 377 + 8 = **385**. Task 6 `lane::lane_tests` Docker-opt-in = **1** (`lane_container_runs_a_shell_in_ubuntu_when_docker_optin` — self-skips when `OVERMIND_DOCKER_TESTS` unset; counts as **passed** in CI exactly like the pre-existing worker `docker_tests` that are already part of the 361 baseline as passing skips) → 385 + 1 = **386**. Tasks 7 & 8 add no unit tests (CLI behavior is covered by `lane_tests` + the opt-in `slice47_e2e.sh`). **Final = 361 + 25 = 386 passed, 1 ignored** (6 + 8 + 2 + 8 + 1 = 25 new). The "1 ignored" is the pre-existing #45/#46 ignored test, unchanged by this slice.

---

## Plan review fixes (2026-05-17)

- **B1** (BLOCKER) Worktree base used `file_name()` of `repo_path`, colliding across repos sharing a basename and across smoke re-runs → replaced with `fn lane_base(repo_path: &Path) -> Result<PathBuf>` in `lane.rs` that hashes the canonicalized `git rev-parse --git-common-dir` via `sha2::{Sha256,Digest}` and produces `<TMPDIR>/overmind-lanes-<8hex>`; both `ensure_worktree` and the CLI handler call `lane_base` — they cannot diverge. `sha2` was already a `crates/master` workspace dependency.
- **B2** (BLOCKER) Recovery `git worktree add` on a branch with a deleted dir would die with "missing but already registered worktree" → added best-effort `let _ = git(repo_path, &["worktree", "prune"]);` immediately after `create_dir_all(base)` and before the live-worktree probe; also added `remove_dir_all(&worktree_path)` (propagated with context) for the fall-through where the path exists but is not a live worktree — no `-f/--force`. Updated `ensure_worktree` doc-comment to state the prune-then-add recovery contract.
- **M1** (MAJOR) No regression tests for the B1/B2 contracts, and no third-run smoke proof → added two `#[test]` fns to Task 5 `lane_tests` (`ensure_worktree_recovers_from_deleted_dir_with_stale_admin_entry`, `ensure_worktree_succeeds_over_a_stale_non_worktree_dir`); updated all per-task cumulative counts (+2: Task 5 +6→+8, Task 6 378→380+1=381, Tasks 7/8/Self-Review all updated; final = **381 passed, 1 ignored**); added a third-run step to `slice47_e2e.sh` after `git worktree remove --force "$WT"` to assert recovery and `planning` Workpad state; updated the e2e `WT_BASE` derivation to match the new `lane_base` formula (sha256sum of `realpath` of common-dir).
- **m1** (MINOR) Task 4 insertion point "immediately before mod runner_tests's closing }" was ambiguous (could be interpreted as end-of-file) → replaced with the unambiguous single sentence: "Insert … INSIDE `mod runner_tests`, immediately before that module's closing `}` (right after the existing `fake_runner_returns_injected_output` test) — NOT at end of file (they need `super::*`/`shell_stage` in scope)."
- **m2** (polish) Task 6 docker helper doc-comment said "matches `docker.rs`'s `docker_or_skip()` convention" (imprecise) → softened to "mirrors `docker.rs`'s `OVERMIND_DOCKER_TESTS` env-gate convention (an early `return` is a passing skip in libtest)"; same wording applied to AC1 in the Self-Review.
- **n1** (polish) `run_in_ubuntu` had unused `stage_id: &str` param suppressed by `let _ = stage_id;` → renamed to `_stage_id: &str`, deleted `let _ = stage_id;`, updated doc-comment to note `_stage_id` is reserved for #48 tracing.
- **n2** (polish) `scaffold_artifact_tree` comment said "raw manifest snapshot bytes verbatim" (imprecise; `from_utf8_lossy` is lossy) → tightened to "the manifest text (UTF-8; `from_utf8_lossy` — lossy only for non-UTF-8 bytes)"; same wording applied in the test assertion comment and the `workflow.json` inline comment in the implementation block.
- Code-review (Task 2 quality): added `set_job_runtime_is_a_full_overwrite_clearing_prior_values` pinning the documented full-overwrite/NULL-clearing contract (a latent #50 partial-update footgun); v3_tests 5→6, cumulative counts cascaded +1 (final 381→382).
- Code-review I1: restored dynamic path in `create_dir_all` `with_context` (diagnostic + style consistency with every other `with_context` call in `run_stage`); kept the single `log_dir` binding refactor (referenced twice: in `create_dir_all` and in `log_path`); plan Task 4 Step 3(d) code block synced.
- Code-review M1: `artifact_dir` must be a safe relative path — `workflow.rs` `validate_shape` rejects absolute / `..`-escaping / empty `artifact_dir` before the Task 5 lane caller (worktree-escape footgun: `PathBuf::join(absolute)` silently discards the base); uses `WorkflowError::Schema` variant, detail names `artifact_dir`; +4 workflow tests (`absolute_artifact_dir_is_rejected`, `parent_escaping_artifact_dir_is_rejected`, `empty_artifact_dir_is_rejected`, `nested_relative_artifact_dir_is_accepted`); cumulative counts cascaded +4 (Task 3: 367+4=371→367+8=375; final 382→386); plan Task 3 Step 1 block synced + Step 1b added.
- Code-review M2: `LocalStageRunner` struct doc-comment de-hardcoded from `.overmind` to the resolved artifact-root (`<artifact_root>/stages/<stage>.json`, `<artifact_root>/logs/<stage>.log`, defaults to `.overmind` (#46) or workflow `artifact_dir` override (#47 D3)); plan Task 4 Step 3(c) block synced.
- Code-review (gemini-code-assist, Task 6): LaneContainer now sets HostConfig.auto_remove=true (mirrors the worker DockerSpawner) so the ephemeral ubuntu:24.04 container is not leaked; no test-count change.

---

## Execution-discovered plan defect

_(Any divergence found while implementing a task is recorded here — mirroring the #45/#46 plans — not silently changed.)_

## Execution-discovered plan defect (Task 5, 2026-05-17)

**The plan's per-worktree `info/exclude` premise was factually wrong for git 2.43.**

**What the plan claimed:** `write_worktree_exclude` should write the artifact-dir pattern to `$(git -C <worktree> rev-parse --git-dir)/info/exclude` (i.e. the per-worktree gitdir's `info/exclude`), asserting that git's linked worktree `git status` would honor this as a per-worktree exclude and the worktree's `git status --porcelain` would be clean.

**What actually happens on git 2.43 (confirmed via strace by a prior agent):** For a linked worktree, `git -C <worktree> rev-parse --git-dir` returns the absolute path to `.git/worktrees/<name>/`. However, `info/` is a **commondir-redirected** namespace in git's design: git resolves `$GIT_DIR/info/exclude` for a linked worktree by following the `commondir` pointer back to the shared `.git/info/exclude`. The `info/` directory under `.git/worktrees/<name>/` is never consulted. Writing to it has no effect on `git status`. Result: the artifact dir was NOT excluded, and `run_lane_creates_lane_persists_runtime_and_proceeds` failed with `?? .overmind/` in the worktree's porcelain output.

**Resolution: per-worktree config `core.excludesFile` via `extensions.worktreeConfig=true`.**

The ONLY git mechanism that excludes paths for ONE linked worktree without touching the shared `.git/info/exclude`, the main checkout, or other worktrees is:

1. `git -C <worktree> config extensions.worktreeConfig true` — enables per-worktree config; git writes `extensions.worktreeConfig = true` into the shared config and also reads each worktree's own `config.worktree` file. Benign capability flag; does NOT hide anything.
2. Write the exclude pattern (`<artifact_dir>/`) to a custom file directly under the per-worktree gitdir: `<per-worktree-gitdir>/overmind-exclude` (an arbitrary filename directly in `.git/worktrees/<name>/` — NOT under `info/` — genuinely per-worktree and not commondir-redirected).
3. `git -C <worktree> config --worktree core.excludesFile <ABSOLUTE path to overmind-exclude>` — writes into the per-worktree `config.worktree`, not the shared config; requires `extensions.worktreeConfig=true`.

**Prototype verification (throwaway temp git repo, git 2.43.0):**

```
# Minimal commands verified:
git -C <worktree> config extensions.worktreeConfig true
echo ".overmind/" > <per-worktree-gitdir>/overmind-exclude
git -C <worktree> config --worktree core.excludesFile <abs-path-to-overmind-exclude>

# Worktree status (after mkdir .overmind/x inside worktree):
git -C <worktree> status --porcelain  →  (empty — CLEAN)

# Main checkout status (after mkdir .overmind/y in main repo):
git -C <main-repo> status --porcelain  →  ?? .overmind/  (STILL DIRTY — no shared pollution)

# Idempotent: re-running config --worktree is a no-op; re-running exclude file write
# skips the write if line already present; git status is still clean.
```

**`core.worktree`/`core.bare` migration caveat:** The documented caveat (git requires moving `core.worktree` and `core.bare` into `config.worktree` when enabling `extensions.worktreeConfig` if they are set in the shared config) did NOT trigger for freshly `git init`'d repos used in tests. `core.bare = false` was present (a git default) but did NOT cause an error when enabling the extension. No migration code was needed.

**Affected test rewritten:** `write_worktree_exclude_is_per_worktree_and_idempotent` previously checked the contents of the `info/exclude` file (wrong mechanism). It is now rewritten to assert the real contract:
- After `write_worktree_exclude(&lane.worktree_path, ".overmind")` and creating `<worktree>/.overmind/x`, `git -C <worktree> status --porcelain` does NOT contain `.overmind` (worktree is clean).
- Creating `.overmind/y` in the main repo: `git -C <repo> status --porcelain` DOES still contain `.overmind` (proves no shared pollution).
- No tracked `.gitignore` was created in the worktree (`!worktree.join(".gitignore").exists()`).
- Idempotent: calling `write_worktree_exclude` twice does not error and the per-worktree `overmind-exclude` file has exactly one `.overmind/` line.

**Idempotency/safety for repos that already have `extensions.worktreeConfig` or a pre-set `core.excludesFile`:** `git config extensions.worktreeConfig true` is idempotent (setting an already-true value is a no-op). `git config --worktree core.excludesFile <path>` overwrites the existing value idempotently — no error. The `overmind-exclude` file write is skipped if the pattern line is already present. So repeated calls and repos with pre-existing worktree config are safe.

**B1/B2 + other tasks:** Unchanged. The other 7 lane_tests (ensure_worktree_is_idempotent_and_deterministic, scaffold_artifact_tree_writes_only_the_47_skeleton, run_lane_creates_lane_persists_runtime_and_proceeds, run_lane_no_claimed_job_is_an_error, run_lane_works_when_repo_path_is_itself_a_worktree, ensure_worktree_recovers_from_deleted_dir_with_stale_admin_entry, ensure_worktree_succeeds_over_a_stale_non_worktree_dir) are unaffected.

**Cumulative test counts:** Unchanged (still 8 lane_tests for Task 5 → final 385 passed for the workspace at Task 5 commit; Task 6 adds 1 more → 386 total). The count stays correct because the rewritten test is a 1-for-1 replacement of the original test.

## Execution-discovered plan defect (Task 8, 2026-05-17)

The plan's Task 8 smoke literal recomputed the lane worktree base by `realpath`-ing the raw `git rev-parse --git-common-dir` output directly: `COMMON_DIR="$(realpath "$(git -C "$REPO" rev-parse --git-common-dir)")"`. However, `git rev-parse --git-common-dir` returns a path that is relative to `$REPO` (not to the script's CWD) when the repo is a linked worktree; running `realpath` from the script's CWD resolved it against the wrong directory and produced a hash that did not match the binary's `lane_base()` → the WT-path assertion would false-fail. Resolved by mirroring `lane_base()`'s logic in the smoke: check whether the raw common-dir is absolute; if not, resolve it against `$REPO` before calling `realpath`, then pipe through `sha256sum | cut -c1-8` as before. Test-infrastructure only; no product code changed; no test-count change (the smoke is opt-in shell, not a unit test); all 8 smoke assertions + `ALL OK` pass. Plan Task 8 Step 1 literal corrected so plan==code.
