# Issue 50 — Master-owned PR lifecycle + PR body evidence Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the master-owned **PR Lifecycle** to the single-account **Lane**. After `verify-issue` (the merged #49) marks a job `reviewable` (durable `jobs.state=="reviewable"`; the persisted lane worktree carries the execute change set + the #48 **PR Draft Artifacts** `pr/{title,body,commit_message}.md` + schema-valid `execute.json`/`verify.json`; #49 made NO commit/push/PR), a new `open-pr-issue` CLI verb drives the master-owned PR lifecycle in a NEW `crates/master/src/pr_lifecycle.rs` module: it re-asserts the D11 preconditions (claimed job, worktree dir, durable `state=="reviewable"`), classifies every `FollowUpRequest` across `plan.json`/`execute.json`/`verify.json` `blocking` vs `non_blocking` (ANY blocking → NO PR: parent `jobs.state="blocked"` + Workpad `Blocked`/`blocking_dependency_unresolved` + return `BlockedByFollowUp` — a DEFENSIVE path, the #49 verify gate already filtered verify.json blocking follow-ups before reviewable), detects a duplicate PR durable-first (`JobRow.pr_number.is_some()` → `AlreadyOpen`, no git/gh) then gh-authoritative (`git add -A`/commit/push then `gh pr list --head <branch> --state all` → adopt if present, never a second `gh pr create`), composes the final PR body FRESH from the structured stage outputs into EXACTLY the 8 frozen `##` sections (`Issue`, `Plan`, `Changes`, `Verification`, `Smoke Test`, `Risk`, `Follow-ups`, `Overmind Evidence`) via a pure `compose_pr_body` (no I/O — inputs are pre-read structs/strings) so it is exhaustively unit-tested without git/gh, runs `gh pr create --body-file <tmp> --head <branch> --base <default_branch>`, then persists the FULL `set_job_runtime` rebuilt from the durable `JobRow` (carry worktree_path/container_id/stage_output_path/branch_name, set `pr_number`/`pr_url` Some, refresh `last_heartbeat_at`) + `set_job_state(job_id, "pr_opened", "verify", &now())` + `write_workpad(.. WorkpadState::PrOpened ..)` (the Workpad transitions to `pr_opened` — AC2). #50 does NOT create follow-up GitHub issues / dependency labels (that stays #43 — the frozen prior contract); it classifies + sets parent state + renders non-blocking follow-ups as PR-body links. No `StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState` change; no migration (`schema_version` stays 3); no new workspace dependency; `plan_gate.rs` / the `gate_*` / `run_*_stage` / `run_*_via_container` family are byte-UNCHANGED.

**Architecture:** A NEW module `crates/master/src/pr_lifecycle.rs` (+ `pub mod pr_lifecycle;` added to `crates/master/src/lib.rs` at the content-anchored module-decl site). The PR lifecycle is master-owned and is NOT a stage gate — it runs AFTER durable `jobs.state=="reviewable"`, returns no `GateOutcome`, reuses no `StageRunner`/`gate_*`/`run_*_stage`/`run_*_via_container`; putting it in its own module keeps the gate family pure and prevents further bloat in `plan_gate.rs` (2900+ lines), mirroring the #47 precedent of a dedicated module (`lane.rs`) for a distinct master concern. `plan_gate.rs` is byte-UNCHANGED by #50. The public entry point is `pub async fn open_pr(issue_number: u64, worktree_path: &Path, repo: &str, default_branch: &str, store: &dyn WorkpadStore, state: &StateStore) -> Result<PrOutcome>` (the exact D12 signature — 6 params, NO `#[allow(clippy::too_many_arguments)]`, mirroring `run_verify_via_container`'s arg shape) returning `pub enum PrOutcome { Opened { number, url }, AlreadyOpen { number, url }, BlockedByFollowUp(ReasonCode) }`. `compose_pr_body` is a SEPARATE pure helper (inputs are pre-read structs/strings — `IssueMeta`, the parsed plan/execute/verify `Option<StageOutput>`, the durable `JobRow`, the `git show --stat` text, the `pr/body.md` prose, the smoke-command line) so it is exhaustively unit-tested without git/gh. git/gh run as synchronous `std::process::Command` calls in the persisted lane worktree (the `final_transition_check` precedent — acceptable Phase 2a, documented in the module doc-comment; NO `LaneContainer`). A new `open-pr-issue` CLI verb (`Commands::OpenPrIssue { issue_number, repo_path }` + `run_open_pr_issue`) mirrors `run_verify_issue` byte-for-byte in scaffolding (config→exit2; gh-before-runtime `GhWorkpadStore`/`slug`/`repo_default_branch` BEFORE the tokio current-thread runtime; `StateStore::open`; presence-check claimed job → exit2; worktree precondition → exit2; NEW reviewable precondition → exit2; call `pr_lifecycle::open_pr`; Ok→exit0 loud stdout; Err→exit1). The merged #45/#46/#47/#48/#49 `gate_tests`/`runner_tests`/`orchestration_tests` re-run UNCHANGED-green; `crates/master/tests/heartbeat_db.rs` `schema_version==3` assertion stays green.

**Tech Stack:** Rust 2021, tokio (current-thread on the master CLI), `serde` + `serde_json` (the reused `crate::stage::parse_stage_output` for the stage JSONs), `rusqlite` via the existing `StateStore` (NO migration — `schema_version` stays 3, existing `pr_number`/`pr_url` TEXT columns from #47 v3 only; `"pr_opened"`/`"blocked"` are free-form `jobs.state` strings, no typed DB enum), `chrono` (`now()` RFC3339 millis — reuse the `plan_gate::now()` convention via a local helper), `git`/`gh` shelled via synchronous `std::process::Command` in the persisted lane worktree (the `final_transition_check` `git status --porcelain` precedent; acceptable for Phase 2a — short/fast — documented in the module doc-comment), `tempfile` (the `--body-file` temp file at runtime + test fixtures). The PR lifecycle talks to the filesystem (the lane worktree + the `.overmind/` artifact tree), git, and `gh`. **No new workspace dependency** (everything listed is already in `crates/master/Cargo.toml`; dev-dep `tempfile` already present). `bollard`/`LaneContainer` are NOT used by #50 (D10).

**Issue:** [#50 — Phase 2a Impl 6: Master-owned PR create/update + PR body evidence](https://github.com/Ciscodefran/overmind/issues/50) (Parent: #40; Blocked-by #48 (merged) + #49 (merged) — #48 itself blocked-by #46 + #47, all merged; preserves #39 umbrella invariants, `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md`, and the merged #45/#46/#47/#48/#49 contracts). Type AFK. **Closes #50.**

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "PR Lifecycle", "PR Body Evidence", "Blocking Follow-up", "Non-Blocking Follow-up" (+ relationships).

---

## HITL-significant decisions (read before implementing)

These are the controller-locked architecture decisions D1–D12 (frozen in `/tmp/overmind-50/locked-decisions.md`; restated here verbatim-faithfully so the contract is explicit, not an emergent property of the code). They are the contract the adversarial reviewer checks against. Any divergence found during execution is recorded in the "Execution-discovered plan defect" section, not silently changed. (Concerns the plan author has with any locked decision are flagged for the adversarial reviewer in the `## Locked-decision notes for review (D1–D12)` section at the end — they are NOT silently re-decided here.) The executor reads THIS section, not any scratch file.

### D1 — New module `crates/master/src/pr_lifecycle.rs` (NOT in `plan_gate.rs`)

The PR lifecycle is master-owned and is NOT a stage gate (no `GateOutcome`, runs AFTER durable `jobs.state=="reviewable"`, no `StageRunner`/`gate_*` reuse). It lives in a NEW `crates/master/src/pr_lifecycle.rs`; add `pub mod pr_lifecycle;` to `crates/master/src/lib.rs` next to the existing module decls (verify the exact lib.rs module-decl site by content — see Task 1). This keeps the gate family pure and prevents further bloat in `plan_gate.rs` (2900+ lines); it mirrors the #47 precedent of a dedicated module (`lane.rs`) for a distinct master concern. `plan_gate.rs` / `gate_*` / `run_*_stage` / `run_*_via_container` are byte-UNCHANGED by #50.

### D2 — CLI verb `open-pr-issue` (mirror the `{verb}-issue` pattern)

New `Commands::OpenPrIssue { issue_number, repo_path }` (after `VerifyIssue`) + a `run_open_pr_issue` handler in `main.rs` mirroring `run_verify_issue`'s scaffolding byte-for-byte: config-load failure → exit 2; gh-before-runtime `GhWorkpadStore::from_repo_path` + `store.slug()` + `repo_default_branch` resolved synchronously BEFORE the tokio current-thread runtime; `StateStore::open`; presence-check the claimed job → exit 2 with a `claim-issue` message; worktree precondition → exit 2 with a `run-lane` message; **NEW** reviewable precondition → exit 2 with a `verify-issue first (issue {n} is not reviewable (state: {state}))` message; call `pr_lifecycle::open_pr`; `Ok` → exit 0 with a loud stdout line; `Err` → exit 1. Exit codes identical to `verify-issue` (0 for all outcomes including `BlockedByFollowUp` / 1 infra / 2 operator + config).

### D3 — Duplicate-PR detection: durable-first then gh-authoritative (both layers)

`open_pr` detects an existing PR in this order, BEFORE any git mutation: **(1)** if durable `JobRow.pr_number.is_some()` → it is an `AlreadyOpen` (idempotent; do NO `git add`/`commit`/`push`, NO `gh pr create`; re-print the persisted number/url; ensure the Workpad is `PrOpened`; return `AlreadyOpen`). **(2)** Else commit+push the branch (so the remote branch exists), then `gh pr list --head <branch_name> --state all --json number,url` — if it returns a PR, ADOPT it (persist its number/url via the FULL `set_job_runtime` rebuild, Workpad `PrOpened`, return `AlreadyOpen` — never a second `gh pr create`; this is the partial-failure-recovery path: the PR exists on GitHub but a prior run crashed before persisting). **(3)** Else `gh pr create` then persist. AC6 ("a duplicate PR … does not create a second PR") is satisfied by BOTH (1) the durable short-circuit and (2) the gh-list adopt. The branch name is the durable `job.branch_name` (source of truth) with `format!("overmind/issue-{n}")` only as a `None` fallback (the #48/#49 pattern).

### D4 — Commit + push + PR in one master-owned handler (single CLI invocation)

`open_pr` performs, in the persisted lane worktree (`job.worktree_path`), as synchronous `std::process::Command` git/gh calls (acceptable for Phase 2a — fast; the same precedent as `final_transition_check`'s synchronous `git status`; documented in the module doc-comment):

1. `git -C <wt> add -A` — the #47 per-worktree `core.excludesFile` (`extensions.worktreeConfig=true` + `git config --worktree core.excludesFile`) AUTOMATICALLY excludes `.overmind/`; the commit contains ONLY the execute stage's tracked-file change set. NEVER stage `.overmind/` explicitly; assert exclusion via `git status --porcelain`, NEVER `git check-ignore`.
2. Commit ONLY if there is something to commit: if `git -C <wt> status --porcelain` (tracked) is empty AND a prior overmind commit already exists on the branch, SKIP the commit (idempotent re-run); else `git -C <wt> commit -F <worktree>/<artifact_dir>/pr/commit_message.md` (the #48 draft commit message — a real commit now). A truly empty change set when no prior commit exists is a defensive `Err` (a reviewable job must have a change set — #49 final-check (e) guaranteed it; re-assert).
3. `git -C <wt> push -u origin <branch_name>` (idempotent — "Everything up-to-date" on a re-push is success).
4. Duplicate-detect (D3 step 2) then `gh pr create --title <pr/title.md text> --body-file <composed-body-file> --head <branch_name> --base <default_branch>` (compose the body per D5; write it to a temp file; use `--body-file`). Use `--head`/`--base` explicitly.
5. Persist: FULL `set_job_runtime` REBUILT from the durable `JobRow` (carry `worktree_path`/`container_id`/`stage_output_path`/`branch_name` forward, set `pr_number: Some(<n>)`, `pr_url: Some(<url>)`, refresh `last_heartbeat_at: Some(now())`) — the `set_job_runtime` full-overwrite footgun. Then `set_job_state(job_id, "pr_opened", "verify", &now())` (free-form durable string, mirrors #49's `"reviewable"` — NO migration). Then `write_workpad(store, &job, WorkpadState::PrOpened, "verify", None)` — the Workpad transitions to `pr_opened` (AC2). #50 does NOT change `GateOutcome::workpad_state()` (it does not use it).

### D5 — PR body composed FRESH from stage outputs (the 8 sections); `pr/title.md` is the title; `pr/body.md` prose is embedded in `Changes`

The master composes the final body from the structured stage JSONs + durable `JobRow` + the lane worktree, NOT by trusting `pr/body.md` as the whole body (the issue says "final PR body composition from stage outputs"). A pure helper `compose_pr_body(...)` (in `pr_lifecycle.rs`, unit-testable, NO I/O — takes already-read inputs) emits, in order, EXACTLY these 8 `##` sections:

- `## Issue` — `#<issue_number>` + the issue title (from `gh issue view <n> --json title -q .title`; fallback to the `pr/title.md` text if gh fails) + a literal `Closes #<issue_number>` line (issue linkage — AC1).
- `## Plan` — plan.json `summary` + bulleted `evidence[]` (read `<wt>/<artifact_dir>/stages/plan.json` via the reused `crate::stage::parse_stage_output`; if absent/invalid the section says `(plan stage output unavailable)` — do NOT fail the PR for a missing plan.json since the #46 plan stage may not persist one in every workflow; but `execute.json`+`verify.json` MUST be present — they were guaranteed by #49 final-check (e)).
- `## Changes` — execute.json `evidence[]` lines beginning `changed-files:` + a fenced `git -C <wt> show --stat HEAD` (the just-created commit's stat) + the verbatim `pr/body.md` prose (the agent's human narrative) under a `> ` quote / sub-paragraph.
- `## Verification` — verify.json `summary` + bulleted `evidence[]` + the line `Final Transition Check: passed (job marked reviewable by #49)`.
- `## Smoke Test` — the AC4 minimum-fields block (a compact key/value list): issue number; workflow ref (`JobRow.workflow_ref`) + hash (`JobRow.workflow_hash`); Plan→Execute→Verify completion status (each stage json `status`, or `n/a` if that stage json absent); time-to-PR (`JobRow.created_at` → `now()`, a human duration); final Workpad state (`pr_opened`); pending/blocking reason code (the durable reason if any, else `none`). Representative path: for an intermediate slice PR this is "that slice's own functional smoke" → render the smoke command line `OVERMIND_E2E=1 bash scripts/test/sliceNN_e2e.sh` for the slice if discoverable, else state `issue → reviewable-PR pipeline (claim → run-lane → execute → verify → open-pr)`.
- `## Risk` — execute.json `evidence[]` lines beginning `risk-notes:` (else `none reported`).
- `## Follow-ups` — every `FollowUpRequest` from plan.json+execute.json+verify.json, each rendered as `- [<blocking|non_blocking>] <title> — <body> (labels: …)`; if none, `none`. This is the Phase-2a "linked follow-up" rendering (D6).
- `## Overmind Evidence` — `JobRow.workflow_ref` + `workflow_hash`; the artifact paths (`<artifact_dir>/stages/{plan,execute,verify}.json`, `<artifact_dir>/logs/*.log`); the per-stage status digest; the lane branch name. A machine-auditable trailer.

The section set + order is FROZEN and AC3/AC4-pinned by tests + the smoke (assert all 8 `## ` headings are present, in order, and the Smoke Test minimum fields).

### D6 — Follow-ups: CLASSIFY + parent-state + PR-body render in #50; actual `gh issue create` stays DEFERRED to #43 (the frozen prior contract)

`stage.rs:130` (`/// … #46 only parses these; creating the follow-up issue is #43.`) + `CONTEXT.md` (the `## Relationships` bullet "Creating the follow-up issue is a later slice (#43).") explicitly defer follow-up GitHub *issue creation* to #43; that is a frozen prior decision the autonomous run must NOT silently override. #50's AC5 obligation is satisfied WITHOUT creating GitHub issues:

- **(a)** classify every `FollowUpRequest` across the stage outputs `blocking` vs `non_blocking` (by `kind == FollowUpKind::Blocking || blocks_current_job`);
- **(b)** if ANY blocking follow-up is present in a stage output that #50 reads → #50 does NOT open the PR: it marks the parent job `blocked` (durable `jobs.state="blocked"`, Workpad `WorkpadState::Blocked` with reason `ReasonCode::BlockingDependencyUnresolved` — the EXISTING gate Rule-2 code, NO new `ReasonCode`) and returns a `BlockedByFollowUp(ReasonCode::BlockingDependencyUnresolved)` outcome (CLI exits 0, loud — gate-outcome style; "excluded from dispatch" = the durable `blocked` state, the #51 dispatch guard reads it);
- **(c)** non_blocking follow-ups → the parent continues to PR, each rendered in the PR body `## Follow-ups` section as a linked follow-up entry (the "linked follow-up" the issue describes — a PR-body link, not a GitHub issue).

"Agents do not create GitHub issues" holds (no agent code path creates issues; #50 also does not — deferred to #43). **The #43-vs-#50 tension, explicit:** #50's issue text says "The master owns GitHub issue creation, dependency linking, …"; the frozen prior contract (`stage.rs:130` + CONTEXT) defers GitHub follow-up *issue* creation + dependency-label linking to #43. This plan resolves the tension by framing #50 as **"classify + parent-state + PR-body link; GitHub follow-up *issue* creation + dependency-label linking remains #43"** — #50 satisfies AC5 ("classified … and handled per the workflow-extensibility spec; agents do not create GitHub issues") via classification + parent-state transition + the PR-body `## Follow-ups` link, and creates ZERO GitHub issues. This is restated on the PR (citing `stage.rs:130`/CONTEXT and the #50 AC text). NOTE: by the time `open-pr-issue` runs the job is `"reviewable"`, and `gate_verify` Rule 2 + #49 final-check (f) already blocked a blocking follow-up in verify.json BEFORE reviewable — so the #50 blocking path is **DEFENSIVE** (a blocking follow-up surfacing only in plan.json/execute.json that the verify gate didn't see); it MUST be implemented + tested anyway.

### D7 — No migration; `schema_version` stays 3

`pr_number`/`pr_url` TEXT columns already exist (#47 v3). `"pr_opened"`/`"blocked"` are free-form `jobs.state` strings. `crates/master/src/state.rs` `MIGRATIONS` is byte-UNCHANGED; `crates/master/tests/heartbeat_db.rs` still asserts `version == 3`. Mirrors #48 D2 / #49 D7.

### D8 — No new `ReasonCode`

Duplicate-PR detection is idempotent SUCCESS (`AlreadyOpen`), NOT an error/blocked — no code needed. The only blocked path (the defensive blocking follow-up, D6) reuses the EXISTING `ReasonCode::BlockingDependencyUnresolved` (the gate Rule-2 code). `ActiveOvermindPrExists` is NOT used by #50 (it is a claim/gate concern, not #50's idempotency). No `StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState` schema or enum change.

### D9 — No new `WorkpadState`; `PrOpened` exists

On open/adopt → Workpad `WorkpadState::PrOpened` + durable `jobs.state="pr_opened"`. On the defensive blocking follow-up → Workpad `WorkpadState::Blocked` + `jobs.state="blocked"`. Precondition failures → loud `Err` / CLI exit 2 (no Workpad/state mutation before the precondition passes — mirror #49 D4 ordering). `WorkpadState::PrOpened` already exists as the 5th variant (`workpad.rs`: `WorkpadState::PrOpened => "pr_opened"`) — NO enum change.

### D10 — No `LaneContainer`; git/gh are synchronous `std::process::Command`

The PR lifecycle is master-owned, not a stage runner. No container. git/gh run as synchronous `std::process::Command` (the `final_transition_check` precedent; acceptable Phase-2a, documented in the module doc-comment). The async `open_pr` may call them directly (short, fast) — consistent with the merged code. `bollard`/`crate::lane::LaneContainer` are NOT referenced by `pr_lifecycle.rs`.

### D11 — Precondition ordering (loud BEFORE any mutation/side-effect, mirror #49 D4)

`open_pr` (and the CLI handler) check, BEFORE any git/gh/state mutation: claimed job exists (else `Err`/exit 2 "claim-issue first"); `worktree_path` `Some` + `is_dir` (else `Err`/exit 2 "run-lane first"); durable `job.state == "reviewable"` (else `Err`/exit 2 "verify-issue first — issue {n} is not reviewable (state: {state})"). Only after these pass does any `git add`/`commit`/`push`/`gh` happen. The CLI handler does these as early exit-2 checks (mirror `verify-issue`'s worktree check); `open_pr` re-asserts defensively (loud `Err`).

**Ordering of D3-step-1 vs the reviewable check (reconciled with D3):** the durable short-circuit (D3 step 1 — `pr_number.is_some()` → `AlreadyOpen`) is checked AFTER the worktree checks but BEFORE the `reviewable` check, because a successfully-opened job's durable `state` is `"pr_opened"` (NOT `"reviewable"`). So the `reviewable` precondition gates only the FRESH-PR path; for an already-`pr_opened` job the durable short-circuit is the idempotent terminal — its idempotent Workpad re-affirmation is NOT a premature side-effect (the job already passed all preconditions in the prior run, and D3 explicitly makes the durable short-circuit "the cheapest dup detection" with NO git/gh). Were the `reviewable` check placed before the short-circuit, an idempotent re-run on a `pr_opened` job would erroneously `Err` instead of returning `AlreadyOpen` (the `open_pr_idempotent_when_pr_number_already_persisted` test pins this). The fresh-path precondition guarantee (`open_pr_not_reviewable_is_an_error_before_any_side_effect`, `open_pr_preconditions_run_before_follow_up_classification`) is unaffected: those jobs have `pr_number == None`, so the short-circuit is skipped and the `reviewable` check still fires before any classification/side-effect.

### D12 — `open_pr` signature + outcome enum (uniform, testable)

`pub async fn open_pr(issue_number: u64, worktree_path: &Path, repo: &str, default_branch: &str, store: &dyn WorkpadStore, state: &StateStore) -> Result<PrOutcome>` (mirror `run_verify_via_container`'s arg shape — 6 params, NO `#[allow(clippy::too_many_arguments)]`). `pub enum PrOutcome { Opened { number: String, url: String }, AlreadyOpen { number: String, url: String }, BlockedByFollowUp(ReasonCode) }` (derive `Debug/Clone/PartialEq/Eq`). `Err` = genuine infra (git/gh/sqlite/io) OR a defensive precondition violation (the CLI pre-catches no-claimed/no-worktree/not-reviewable as exit 2 exactly like `verify-issue`; an infra `Err` it didn't pre-catch maps to exit 1). CLI stdout: `open-pr-issue {n}: pr_opened (#<num> <url>)` | `... already_open (#<num> <url>)` | `... blocked (blocking_dependency_unresolved)`. `compose_pr_body` is a SEPARATE pure fn (no I/O — inputs are pre-read structs/strings) so it is exhaustively unit-tested without git/gh.

### Non-goals / scope boundary (freeze)

- #50 does NOT create follow-up GitHub issues / dependency labels (that stays #43 — D6).
- #50 does NOT add the duplicate-DISPATCH guard (that is #51 — #50 only prevents a duplicate PR at PR-creation).
- #50 does NOT add the workflow-hash drift check (the gemini #46 deferral → #42); the re-load-without-hash-verify pattern is inherited deliberately.
- #50 does NOT modify `plan_gate.rs` / `gate_*` / `run_*_stage` / `run_*_via_container` / `GateOutcome` / `workpad_state()` / any `StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState` definition. No migration.
- The PR #50 opens for an arbitrary issue is the product feature; #50's OWN slice PR (the deliverable of this work) is opened by the controller at Task 6 Step 8 as usual.

This contract is frozen for the slice.

---

## File map

**Create:**
- `crates/master/src/pr_lifecycle.rs` — the master-owned PR Lifecycle module: `PrOutcome`, the pure `compose_pr_body`, the supporting pure helpers + their input structs, and `open_pr` (D11 preconditions; D6 follow-up classification + the defensive `BlockedByFollowUp` path; D3 durable-first then gh-authoritative duplicate detection; D4 `git add -A`/commit/push + `gh pr create --body-file`; the FULL `set_job_runtime` rebuild + `set_job_state` `"pr_opened"` + Workpad `PrOpened`). All git/gh are synchronous `std::process::Command` (D10). Includes `#[cfg(test)] mod pr_lifecycle_tests` (exhaustive `compose_pr_body` unit tests + the `open_pr` tests over a real-git lane-worktree fixture mirroring #49's `verify_real_worktree_fixture` + a PATH-shim fake `gh`/`git push` remote).
- `scripts/test/slice50_e2e.sh` — opt-in (`OVERMIND_E2E=1`) end-to-end smoke (mirror `slice49_e2e.sh` idioms): a claimed issue → `run-lane` → `execute-issue` → `verify-issue` → `open-pr-issue`; the fake `gh` now HANDLES `gh pr create` (log + return number/url), `gh pr list --head` (empty then existing), `gh issue view --json title` (a title); the smoke ASSERTS the inverse of #48/#49 — `gh pr create` IS in `$OVERMIND_GH_LOG`, the PR body file contains all 8 `## ` sections + the Smoke Test minimum fields, durable `jobs.state=pr_opened` + Workpad `pr_opened` + persisted `pr_number`/`pr_url`; a SECOND `open-pr-issue` does NOT create a second PR (dup detected, idempotent); a blocking-follow-up issue is held `blocked` with no PR; the precondition (open-pr before verify / not-reviewable) exits 2.

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod pr_lifecycle;` at the content-anchored module-decl site (alphabetical, after `pub mod plan_gate;`, before `pub mod protocol;`). **Anchor by content, NOT line number.**
- `crates/master/src/main.rs` — add `Commands::OpenPrIssue { issue_number, repo_path }` (after `VerifyIssue`), the match arm, and the `run_open_pr_issue` handler (gh-before-runtime; mirror `run_verify_issue` byte-for-byte in scaffolding; the NEW reviewable precondition → exit 2; loud `pr_opened`/`already_open`/`blocked (...)` stdout). **Anchor by content, NOT line number.** `run_verify_issue`/`run_execute_issue`/`repo_default_branch`/`init_tracing`/the existing `Commands` variants/the existing match arms are byte-UNCHANGED.
- `CONTEXT.md` — Phase 2a domain terms (PR Lifecycle, PR Body Evidence, Blocking Follow-up, Non-Blocking Follow-up) + relationships. **Anchor by content, NOT line number.**

**Regression net (must stay green):** `cargo test --workspace` (baseline at this worktree's branch point: **424 passed, 1 ignored, 0 failed** — the merged #45+#46+#47+#48+#49). #50 adds NO migration and NO `JobRow`/`StageOutput`/`StageId`/`ReasonCode`/`WorkpadState`/`RuntimeFields` shape change, so no existing constructor/fixture needs updating to compile. `plan_gate.rs` / `gate_*` / `run_*_stage` / `run_*_via_container` are byte-UNCHANGED (`pr_lifecycle` is a brand-new module not referenced by any existing path until the new CLI verb wires it). The existing `gate_tests` / `runner_tests` / `orchestration_tests` and `heartbeat_db.rs` (`version == 3`) re-run UNCHANGED-green.

**Note on the dual test-count recipe (inherited from #49):** depending on the rtk hook the workspace test output is EITHER collapsed to one `cargo test: N passed, M ignored` line OR left as raw per-suite `test result:` lines. In this environment rtk collapses `cargo test --workspace` to ONE `cargo test: N passed, M ignored` line; the per-suite `^test result:` awk-sum yields `0 passed, 0 ignored` under rtk (rtk compressed the raw output) — **use the collapsed line as authoritative**. Keep the dual recipe so the plan reads whichever the proxy emits:

```
cargo test --workspace > /tmp/t50.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t50.txt | tail -1; grep '^test result:' /tmp/t50.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }
```

The authoritative baseline is **424 passed, 1 ignored**. All per-task cumulative counts below are relative to this 424. The "1 ignored" is the pre-existing #48/#49 Docker-opt-in self-skip baked into the baseline as a passing skip, unchanged by this slice.

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are already in an isolated worktree (`/home/cisco/overmind/.claude/worktrees/issue-50-master-pr-lifecycle`, branched fresh from a base that **includes** the merged #45 + #46 + #47 + #48 + #49). Do **not** create a new branch.

Run: `cargo test --workspace > /tmp/t50.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t50.txt | tail -1; grep '^test result:' /tmp/t50.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `424 passed, 1 ignored` (the regression baseline this slice must preserve; whichever form the proxy emits — the rtk-collapsed `cargo test: 424 passed, 1 ignored` line, or the summed `424 passed, 1 ignored`; under rtk the awk-sum is `0 passed, 0 ignored` — use the collapsed line). This is the authoritative count for every cumulative number in this plan.

Baseline = 424 passed / 1 ignored is the *code* test count; it is unaffected by the plan-doc commit (docs only). All per-task cumulative counts below are relative to this 424. The "1 ignored" is the pre-existing #48/#49 Docker-opt-in self-skip baked into the baseline as a passing skip, unchanged by this slice.

Note on the worktree-local exclude (inherited from #47, unchanged here): #47's `write_worktree_exclude` already set a genuinely per-worktree `core.excludesFile` (via `extensions.worktreeConfig=true` + `git config --worktree`, pointing at `<gitdir>/overmind-exclude`) for the resolved artifact dir. #50 runs `git -C <wt> add -A` in that lane worktree — `.overmind/` is AUTOMATICALLY excluded (the commit contains only the execute tracked-file change set). Exclusion / change-set presence is asserted via `git status --porcelain` (NEVER `git check-ignore` — git 2.43 does not honor per-worktree `core.excludesFile` for `check-ignore`).

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Land the `CONTEXT.md` vocabulary so reviewers have the contract terms. No logic. **Anchor every edit by content — line numbers WILL have drifted across #46–#49.**

**Files:**
- Modify: `CONTEXT.md`

- [ ] **Step 1: Add the #50 domain terms**

In `CONTEXT.md`, locate the **Reviewable** term block by content — it is the term whose `_Avoid_` line is exactly `_Avoid_: reviewable state, ready-for-review workpad, ninth state` (the LAST term block in the domain-language section, immediately before the blank line preceding `## Relationships`). Insert the following four term blocks immediately **after** that `_Avoid_: reviewable state, ready-for-review workpad, ninth state` line and immediately **before** the blank line preceding `## Relationships` (as new term blocks, after Reviewable):

```markdown

**PR Lifecycle**:
The master-owned boundary that runs ONLY when the durable `jobs.state == "reviewable"` (set by #49): branch push, duplicate-PR detection, PR create/update, issue linkage (`Closes #<n>`), the **Overmind Workpad** `pr_opened` transition, and final **PR Body Evidence** composition from the structured **Stage Output**s. It is master-owned and is NOT a stage gate — it returns no gate outcome, reuses no **Plan Gate**/**Stage Runner**, and lives in its own `pr_lifecycle` module (the gate family stays pure). git/`gh` run as synchronous subprocesses in the persisted **Lane** worktree (the **Final Transition Check** precedent). It does NOT create follow-up GitHub issues or dependency labels — that stays #43.
_Avoid_: pr gate, finalize stage, pr runner, fourth gate

**PR Body Evidence**:
The master-composed final PR body, derived FRESH from the structured **Stage Output**s + the **Runtime Durable Record** + the **Lane** worktree (NOT by trusting the agent's `pr/body.md` draft as the whole body). It is the eight FROZEN `##` sections, in this exact order: `Issue`, `Plan`, `Changes`, `Verification`, `Smoke Test`, `Risk`, `Follow-ups`, `Overmind Evidence`. The `Smoke Test` section carries the AC4 minimum fields (issue number; workflow ref + hash; Plan→Execute→Verify completion status; time-to-PR or pending/blocking; final Workpad state; pending/blocking reason code when applicable) and the representative path appropriate to the PR. Composition is a pure function (no I/O — inputs are pre-read) so it is exhaustively unit-tested without git/`gh`.
_Avoid_: pr template, body builder, the eight headings, evidence blob

**Blocking Follow-up**:
A `FollowUpRequest` whose `kind == FollowUpKind::Blocking` or `blocks_current_job == true`. When #50 reads one in any **Stage Output** it opens NO PR: the parent **Lane Claim** is held `blocked` (durable `jobs.state="blocked"`, **Overmind Workpad** `blocked`/`blocking_dependency_unresolved` — the EXISTING gate Rule-2 **Reason Code**, no new code) and excluded from dispatch (the #51 guard reads the durable `blocked` state) until the dependency resolves. By open-pr time the job is `reviewable`, so the **Verify Gate** Rule 2 + the **Final Transition Check** already filtered a blocking follow-up in `verify.json` — the #50 path is DEFENSIVE (a blocking follow-up surfacing only in `plan.json`/`execute.json`). #50 classifies + sets parent state; it does NOT create the GitHub follow-up issue or dependency label (that stays #43).
_Avoid_: blocker, hard dependency, blocked followup issue

**Non-Blocking Follow-up**:
A `FollowUpRequest` whose `kind == FollowUpKind::NonBlocking` and `blocks_current_job == false`. The parent continues to its PR; each non-blocking follow-up is rendered as a linked follow-up entry in the **PR Body Evidence** `## Follow-ups` section (a PR-body link, not a GitHub issue — agents do not create GitHub issues, and #50 also does not; GitHub follow-up *issue* creation + dependency-label linking remains #43).
_Avoid_: soft followup, non_blocking issue, deferred task issue
```

- [ ] **Step 2: Extend the `## Relationships` section**

In `CONTEXT.md`, locate the LAST relationship bullet by content — it is the bullet beginning `- For agent runners (\`claude\`/\`codex\`/\`gemini\`) the **Verify Stage** spawns #47's real \`ubuntu:24.04\` **Lane** container (\`LaneContainer::run_in_ubuntu("verify", …)\`)` and ending `… (the container path is opt-in-tested behind \`OVERMIND_DOCKER_TESTS=1\`, mirroring #47/#48).` (the bullet immediately before the blank line preceding `## Example Dialogue`; anchor by that content). Immediately **after** that bullet (before the blank line preceding `## Example Dialogue`), append:

```markdown
- When the durable `jobs.state` is `reviewable` (set by #49), the master runs the **PR Lifecycle** in its own `pr_lifecycle` module (NOT the gate family) over the persisted **Lane** worktree: it re-asserts the preconditions (claimed job, worktree dir, `reviewable`) loudly BEFORE any side-effect, owns the commit (using the **PR Draft Artifacts**' `commit_message.md`), `git push -u origin <branch_name>`, and `gh pr create --body-file <composed body> --head <branch> --base <default branch>`, then transitions the **Overmind Workpad** to `pr_opened` (durable `jobs.state="pr_opened"`) and persists `pr_number`/`pr_url` in the **Runtime Durable Record** (a full `set_job_runtime` rebuilt from the durable row — the full-overwrite footgun). git/`gh` are synchronous subprocesses (the **Final Transition Check** precedent); no container is spawned. No migration; `schema_version` stays 3.
- A duplicate PR for the same issue is detected and NEVER creates a second PR: durable-first (`JobRow.pr_number.is_some()` → idempotent `already_open`, no git/`gh`) then gh-authoritative (after commit+push, `gh pr list --head <branch> --state all` → adopt the existing PR, persist + Workpad `pr_opened`, never a second `gh pr create`). The **PR Body Evidence** is composed FRESH from the structured **Stage Output**s into the eight FROZEN sections (`Issue`, `Plan`, `Changes`, `Verification`, `Smoke Test`, `Risk`, `Follow-ups`, `Overmind Evidence`), with the `Smoke Test` minimum fields; `plan.json` may be absent (tolerated) but `execute.json`/`verify.json` are guaranteed by the **Final Transition Check**.
- Structured follow-up requests across `plan.json`/`execute.json`/`verify.json` are classified **Blocking Follow-up** vs **Non-Blocking Follow-up**: ANY blocking follow-up holds the parent `blocked`/`blocking_dependency_unresolved` (the EXISTING gate Rule-2 **Reason Code**) and opens NO PR — a DEFENSIVE path (the **Verify Gate** + **Final Transition Check** already filtered a blocking `verify.json` follow-up before `reviewable`); non-blocking follow-ups let the parent continue to PR and are rendered as linked entries in the `## Follow-ups` section. GitHub follow-up *issue* creation + dependency-label linking remains #43 (the frozen `stage.rs:130`/CONTEXT contract — #50 classifies + sets parent state + renders the PR-body link only; agents do not create GitHub issues, and #50 also does not). The duplicate-*dispatch* guard is #51.
```

- [ ] **Step 3: Confirm no code compilation broke (docs-only change)**

Run: `cargo test -p overmind --test docs 2>&1 | tail -3`
Expected: PASS — the `docs` integration test stays green (it reads `Brainstorming.md`, not `CONTEXT.md`; it confirms no code or compile broke, NOT that the CONTEXT.md prose is validated — CONTEXT.md is untested by design, consistent with #46/#47/#48/#49). No code changed, so the full suite is unaffected; the cumulative count stays **424**.

- [ ] **Step 4: Commit**

```bash
git add CONTEXT.md
git commit -m "$(cat <<'EOF'
Issue 50: scaffolding — domain language (PR Lifecycle, PR Body Evidence, Blocking/Non-Blocking Follow-up)

Add the Phase 2a #50 domain terms (PR Lifecycle, PR Body Evidence,
Blocking Follow-up, Non-Blocking Follow-up) and the three relationships
freezing the D1/D3/D5/D6 contract: the master-owned PR lifecycle runs
only on a `reviewable` job in its own pr_lifecycle module (the gate
family stays pure); duplicate-PR detection is durable-first then
gh-authoritative and never creates a second PR; the PR body is composed
FRESH from the stage outputs into the 8 frozen sections + the Smoke Test
minimum fields; a blocking follow-up holds the parent
blocked/blocking_dependency_unresolved (DEFENSIVE — the verify gate
already filtered verify.json) and GitHub follow-up issue creation +
dependency linking stays #43. No behaviour change.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: `pr_lifecycle` module skeleton + `PrOutcome` + pure `compose_pr_body` + exhaustive unit tests

Create the new module with the public `PrOutcome` enum (D12), the input structs `compose_pr_body` takes, and the PURE `compose_pr_body` (no I/O — inputs are pre-read structs/strings, D5/D12) so it is exhaustively unit-tested without git/gh. `open_pr` itself is Task 3/4. This task wires `pub mod pr_lifecycle;` into `lib.rs`.

**Files:**
- Modify: `crates/master/src/lib.rs`
- Create: `crates/master/src/pr_lifecycle.rs`

> **Anchor every edit by content — line numbers WILL have drifted across #46–#49.**

- [ ] **Step 1: Wire the module into `lib.rs`**

In `crates/master/src/lib.rs`, locate the module-decl block by content — it is the contiguous run of `pub mod <name>;` lines (alphabetical). Find the exact line `pub mod plan_gate;` and the line immediately after it `pub mod protocol;`. Insert `pub mod pr_lifecycle;` BETWEEN them (alphabetical order: `plan_gate` < `pr_lifecycle` < `protocol`):

```rust
pub mod plan_gate;
pub mod pr_lifecycle;
pub mod protocol;
```

- [ ] **Step 2: Create the module skeleton with `PrOutcome` + the input structs + a stub `compose_pr_body`**

Create `crates/master/src/pr_lifecycle.rs` with this exact content (the stub `compose_pr_body` returns `String::new()` so Step 4's tests compile-and-fail; Task 3 fills `open_pr`):

```rust
//! The master-owned **PR Lifecycle** (Issue #50). This is NOT a stage
//! gate: it runs ONLY after the durable `jobs.state == "reviewable"`
//! (set by #49), returns no `GateOutcome`, and reuses no
//! `StageRunner`/`gate_*`/`run_*_stage`/`run_*_via_container` (those
//! stay byte-unchanged in `plan_gate.rs`). It lives in its own module
//! to keep the gate family pure and prevent further bloat in
//! `plan_gate.rs` (the #47 `lane.rs` precedent for a distinct
//! master-owned concern).
//!
//! `open_pr` (D12) re-asserts the D11 preconditions, classifies the
//! stage outputs' follow-ups (D6 — a blocking follow-up holds the
//! parent `blocked` and opens NO PR; this is DEFENSIVE since the #49
//! Verify Gate + Final Transition Check already filtered a blocking
//! `verify.json` follow-up before `reviewable`), detects a duplicate PR
//! durable-first then gh-authoritative (D3), commits/pushes the lane
//! branch + runs `gh pr create --body-file` (D4), and persists the FULL
//! `set_job_runtime` rebuild + `set_job_state("pr_opened", …)` +
//! Workpad `PrOpened` (D4/D9). git/`gh` run as synchronous
//! `std::process::Command` calls in the persisted lane worktree (the
//! `final_transition_check` precedent — acceptable for Phase 2a: short,
//! fast; NO `LaneContainer` — D10). #50 creates NO follow-up GitHub
//! issues or dependency labels — that stays #43 (`stage.rs` line
//! `#46 only parses these; creating the follow-up issue is #43.` +
//! CONTEXT); #50 classifies + sets parent state + renders non-blocking
//! follow-ups as PR-body links only (AC5; agents do not create GitHub
//! issues, and #50 also does not).

use anyhow::{Context, Result};
use std::path::Path;

use crate::stage::{FollowUpKind, FollowUpRequest, ReasonCode, StageOutput};
use crate::state::{JobRow, StateStore};
use crate::workpad::{
    render_workpad_body, BlockedInfo, WorkpadClaim, WorkpadState, WorkpadStore, WORKPAD_HEADING,
};

/// The uniform PR-lifecycle outcome (D12). `Opened` = a fresh
/// `gh pr create`; `AlreadyOpen` = the durable short-circuit OR the
/// `gh pr list --head` adopt (idempotent — never a second create, D3);
/// `BlockedByFollowUp` = a DEFENSIVE blocking follow-up in a stage
/// output #50 read (D6 — the parent is held `blocked`, NO PR).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrOutcome {
    Opened { number: String, url: String },
    AlreadyOpen { number: String, url: String },
    BlockedByFollowUp(ReasonCode),
}

/// The issue identity for the `## Issue` section. Pre-read by `open_pr`
/// (via `gh issue view <n> --json title -q .title`, with the
/// `pr/title.md` text as the fallback) so `compose_pr_body` stays pure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueMeta {
    pub number: u64,
    pub title: String,
}

/// Every input `compose_pr_body` needs, ALL pre-read by `open_pr` so
/// the body composition is a PURE function (no git/gh/sqlite/fs — D5/
/// D12) and is exhaustively unit-testable.
#[derive(Debug, Clone)]
pub struct PrBodyInputs<'a> {
    pub issue: IssueMeta,
    /// Parsed `plan.json` (None when absent/invalid — tolerated, D5).
    pub plan: Option<StageOutput>,
    /// Parsed `execute.json` (guaranteed present by #49 final-check (e)).
    pub execute: Option<StageOutput>,
    /// Parsed `verify.json` (guaranteed present by #49 final-check (e)).
    pub verify: Option<StageOutput>,
    /// The durable job row (workflow ref/hash, branch, created_at, …).
    pub job: &'a JobRow,
    /// The verbatim `pr/body.md` prose (the agent's human narrative).
    pub pr_body_prose: String,
    /// `git -C <wt> show --stat HEAD` of the just-created commit (or an
    /// explanatory placeholder when no commit was made / it failed).
    pub diffstat: String,
    /// The resolved artifact dir (e.g. `.overmind`) for evidence paths.
    pub artifact_dir: String,
    /// The final Workpad state string for the Smoke Test field
    /// (`pr_opened` on the open/adopt path).
    pub final_workpad_state: String,
    /// The durable pending/blocking reason code for the Smoke Test
    /// field (`none` when not applicable).
    pub reason_code: String,
    /// The representative-path line for the Smoke Test section (the
    /// slice's own smoke command if discoverable, else the pipeline
    /// description).
    pub representative_path: String,
    /// `now()` (RFC3339) so time-to-PR = created_at → now is pure.
    pub now_rfc3339: String,
}

/// Classify a slice of `FollowUpRequest`s: `true` if ANY is blocking
/// (`kind == FollowUpKind::Blocking || blocks_current_job`) — the SAME
/// predicate the merged `gate_stage` Rule 2 + `final_transition_check`
/// sub-check (f) use (D6). Pure.
pub fn has_blocking_follow_up(reqs: &[FollowUpRequest]) -> bool {
    reqs.iter()
        .any(|f| f.kind == FollowUpKind::Blocking || f.blocks_current_job)
}

/// Render one `FollowUpRequest` as a `## Follow-ups` bullet (D5). Pure.
fn render_follow_up(f: &FollowUpRequest) -> String {
    let kind = match f.kind {
        FollowUpKind::Blocking => "blocking",
        FollowUpKind::NonBlocking => "non_blocking",
    };
    let labels = if f.labels.is_empty() {
        "none".to_string()
    } else {
        f.labels.join(", ")
    };
    format!(
        "- [{kind}] {} — {} (labels: {labels})",
        f.title, f.body
    )
}

/// A coarse human duration between two RFC3339 instants (created_at →
/// now). Falls back to a literal note if either is unparseable. Pure
/// (no clock read — `now_rfc3339` is passed in).
fn human_duration(created_at: &str, now_rfc3339: &str) -> String {
    let parse = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
    match (parse(created_at), parse(now_rfc3339)) {
        (Some(a), Some(b)) => {
            let secs = (b - a).num_seconds().max(0);
            if secs < 60 {
                format!("{secs}s")
            } else if secs < 3600 {
                format!("{}m{}s", secs / 60, secs % 60)
            } else {
                format!("{}h{}m", secs / 3600, (secs % 3600) / 60)
            }
        }
        _ => "(unavailable)".to_string(),
    }
}

/// Status string for a stage's json, `n/a` when that stage output is
/// absent (D5 — plan.json may be absent). Pure.
fn stage_status(o: &Option<StageOutput>) -> &'static str {
    match o {
        Some(s) => match s.status {
            crate::stage::StageStatus::Success => "success",
            crate::stage::StageStatus::Pending => "pending",
            crate::stage::StageStatus::Blocked => "blocked",
            crate::stage::StageStatus::Failed => "failed",
        },
        None => "n/a",
    }
}

/// Compose the FINAL PR body FRESH from the structured stage outputs +
/// the durable job + the lane-derived strings (D5). EXACTLY the eight
/// frozen `##` sections, in this order: Issue, Plan, Changes,
/// Verification, Smoke Test, Risk, Follow-ups, Overmind Evidence.
///
/// PURE — no I/O (no git/gh/sqlite/fs). Every input is pre-read by
/// `open_pr`. This is why it is exhaustively unit-testable (D12).
pub fn compose_pr_body(i: &PrBodyInputs) -> String {
    let _ = i;
    // Task 2 stub — Step 3 replaces this with the real composition so
    // Step 4's tests fail first (TDD).
    String::new()
}

#[cfg(test)]
mod pr_lifecycle_tests {
    use super::*;
    use crate::stage::{StageError, StageId, StageStatus};

    fn job_row() -> JobRow {
        JobRow {
            job_id: "job-50".into(),
            attempt_id: "job-50-1".into(),
            issue_number: 50,
            state: "reviewable".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:10:00Z".into(),
            worktree_path: Some("/tmp/wt".into()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-50".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:10:00Z".into()),
        }
    }

    fn so(
        stage: StageId,
        status: StageStatus,
        summary: &str,
        evidence: &[&str],
        follow_ups: Vec<FollowUpRequest>,
    ) -> StageOutput {
        StageOutput {
            stage,
            status,
            summary: summary.into(),
            evidence: evidence.iter().map(|s| s.to_string()).collect(),
            next_action: "n".into(),
            follow_up_requests: follow_ups,
            workpad_update: serde_json::json!({}),
            error: if status == StageStatus::Failed {
                Some(StageError {
                    code: ReasonCode::InvalidStageOutput,
                    message: "m".into(),
                })
            } else {
                None
            },
        }
    }

    fn fu(kind: FollowUpKind, title: &str, body: &str, labels: &[&str], blocks: bool) -> FollowUpRequest {
        FollowUpRequest {
            kind,
            title: title.into(),
            body: body.into(),
            labels: labels.iter().map(|s| s.to_string()).collect(),
            blocks_current_job: blocks,
        }
    }

    fn full_inputs(job: &JobRow) -> PrBodyInputs {
        PrBodyInputs {
            issue: IssueMeta { number: 50, title: "Master-owned PR lifecycle".into() },
            plan: Some(so(
                StageId::Plan,
                StageStatus::Success,
                "plan ready",
                &["mapped acceptance criteria", "identified seams"],
                vec![],
            )),
            execute: Some(so(
                StageId::Execute,
                StageStatus::Success,
                "impl complete",
                &["changed-files: crates/master/src/pr_lifecycle.rs", "risk-notes: low; covered by tests"],
                vec![],
            )),
            verify: Some(so(
                StageId::Verify,
                StageStatus::Success,
                "validation run",
                &["verify-command: cargo test", "log: .overmind/logs/verify.log"],
                vec![],
            )),
            job,
            pr_body_prose: "This PR implements the master-owned PR lifecycle.\n\nCloses #50.".into(),
            diffstat: " crates/master/src/pr_lifecycle.rs | 200 ++++++\n 1 file changed".into(),
            artifact_dir: ".overmind".into(),
            final_workpad_state: "pr_opened".into(),
            reason_code: "none".into(),
            representative_path: "OVERMIND_E2E=1 bash scripts/test/slice50_e2e.sh".into(),
            now_rfc3339: "2026-05-17T00:12:30Z".into(),
        }
    }

    #[test]
    fn the_eight_sections_are_present_in_the_frozen_order() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let headings: Vec<&str> = body
            .lines()
            .filter(|l| l.starts_with("## "))
            .collect();
        assert_eq!(
            headings,
            vec![
                "## Issue",
                "## Plan",
                "## Changes",
                "## Verification",
                "## Smoke Test",
                "## Risk",
                "## Follow-ups",
                "## Overmind Evidence",
            ],
            "exactly the 8 frozen sections in order; got: {body}"
        );
    }

    #[test]
    fn issue_section_has_number_title_and_a_closes_line() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        assert!(body.contains("#50"), "issue number: {body}");
        assert!(body.contains("Master-owned PR lifecycle"), "issue title: {body}");
        assert!(body.contains("Closes #50"), "issue linkage AC1: {body}");
    }

    #[test]
    fn plan_section_renders_summary_and_evidence() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        assert!(body.contains("plan ready"), "plan summary: {body}");
        assert!(body.contains("mapped acceptance criteria"), "plan evidence: {body}");
        assert!(body.contains("identified seams"), "plan evidence: {body}");
    }

    #[test]
    fn missing_plan_json_is_tolerated_with_a_placeholder() {
        // D5: plan.json may be absent; the section says so, the PR is
        // NOT failed. execute/verify still present.
        let job = job_row();
        let mut inp = full_inputs(&job);
        inp.plan = None;
        let body = compose_pr_body(&inp);
        assert!(
            body.contains("(plan stage output unavailable)"),
            "missing plan tolerated: {body}"
        );
        // The 8 sections are STILL all present + ordered.
        let headings: Vec<&str> = body.lines().filter(|l| l.starts_with("## ")).collect();
        assert_eq!(headings.len(), 8, "still 8 sections: {body}");
        assert_eq!(headings[0], "## Issue");
        assert_eq!(headings[7], "## Overmind Evidence");
    }

    #[test]
    fn changes_section_has_changed_files_diffstat_and_the_prose() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        assert!(
            body.contains("changed-files: crates/master/src/pr_lifecycle.rs"),
            "execute changed-files evidence: {body}"
        );
        assert!(body.contains("1 file changed"), "diffstat embedded: {body}");
        assert!(
            body.contains("This PR implements the master-owned PR lifecycle."),
            "pr/body.md prose embedded in Changes: {body}"
        );
    }

    #[test]
    fn verification_section_has_summary_evidence_and_the_final_check_line() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        assert!(body.contains("validation run"), "verify summary: {body}");
        assert!(body.contains("verify-command: cargo test"), "verify evidence: {body}");
        assert!(
            body.contains("Final Transition Check: passed (job marked reviewable by #49)"),
            "final-check attestation line: {body}"
        );
    }

    #[test]
    fn smoke_test_section_has_all_minimum_fields() {
        // AC4: issue number; workflow ref + hash; Plan->Execute->Verify
        // completion status; time-to-PR; final Workpad state; reason code.
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let smoke = body
            .split("## Smoke Test")
            .nth(1)
            .expect("Smoke Test section present")
            .split("## Risk")
            .next()
            .expect("Smoke Test ends before Risk");
        assert!(smoke.contains("issue number: 50"), "issue number: {smoke}");
        assert!(
            smoke.contains("OVERMIND_WORKFLOW.md@deadbee"),
            "workflow ref: {smoke}"
        );
        assert!(
            smoke.contains("deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
            "workflow hash: {smoke}"
        );
        assert!(
            smoke.contains("plan=success") && smoke.contains("execute=success") && smoke.contains("verify=success"),
            "Plan->Execute->Verify completion status: {smoke}"
        );
        assert!(smoke.contains("time-to-PR:"), "time-to-PR field: {smoke}");
        assert!(
            smoke.contains("final workpad state: pr_opened"),
            "final workpad state: {smoke}"
        );
        assert!(
            smoke.contains("pending/blocking reason code: none"),
            "reason code field: {smoke}"
        );
        assert!(
            smoke.contains("OVERMIND_E2E=1 bash scripts/test/slice50_e2e.sh"),
            "representative path: {smoke}"
        );
    }

    #[test]
    fn smoke_test_completion_status_marks_absent_stage_as_na() {
        let job = job_row();
        let mut inp = full_inputs(&job);
        inp.plan = None;
        let body = compose_pr_body(&inp);
        let smoke = body
            .split("## Smoke Test")
            .nth(1)
            .unwrap()
            .split("## Risk")
            .next()
            .unwrap();
        assert!(smoke.contains("plan=n/a"), "absent plan -> n/a: {smoke}");
        assert!(smoke.contains("execute=success"), "{smoke}");
        assert!(smoke.contains("verify=success"), "{smoke}");
    }

    #[test]
    fn smoke_test_reason_code_is_surfaced_when_applicable() {
        let job = job_row();
        let mut inp = full_inputs(&job);
        inp.reason_code = "blocking_dependency_unresolved".into();
        inp.final_workpad_state = "blocked".into();
        let body = compose_pr_body(&inp);
        let smoke = body
            .split("## Smoke Test")
            .nth(1)
            .unwrap()
            .split("## Risk")
            .next()
            .unwrap();
        assert!(
            smoke.contains("pending/blocking reason code: blocking_dependency_unresolved"),
            "reason code surfaced: {smoke}"
        );
        assert!(smoke.contains("final workpad state: blocked"), "{smoke}");
    }

    #[test]
    fn risk_section_renders_risk_notes_else_none() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let risk = body
            .split("## Risk")
            .nth(1)
            .unwrap()
            .split("## Follow-ups")
            .next()
            .unwrap();
        assert!(
            risk.contains("low; covered by tests"),
            "risk-notes from execute evidence: {risk}"
        );
        // No risk-notes anywhere -> "none reported".
        let mut inp = full_inputs(&job);
        inp.execute = Some(so(
            StageId::Execute,
            StageStatus::Success,
            "impl",
            &["changed-files: a.rs"],
            vec![],
        ));
        let body2 = compose_pr_body(&inp);
        let risk2 = body2
            .split("## Risk")
            .nth(1)
            .unwrap()
            .split("## Follow-ups")
            .next()
            .unwrap();
        assert!(risk2.contains("none reported"), "no risk-notes -> none reported: {risk2}");
    }

    #[test]
    fn follow_ups_section_renders_each_classified_request() {
        let job = job_row();
        let mut inp = full_inputs(&job);
        inp.plan = Some(so(
            StageId::Plan,
            StageStatus::Success,
            "plan",
            &[],
            vec![fu(
                FollowUpKind::NonBlocking,
                "Add metrics",
                "wire prometheus later",
                &["enhancement", "observability"],
                false,
            )],
        ));
        inp.verify = Some(so(
            StageId::Verify,
            StageStatus::Success,
            "v",
            &[],
            vec![fu(
                FollowUpKind::NonBlocking,
                "Doc the verb",
                "add to README",
                &[],
                false,
            )],
        ));
        let body = compose_pr_body(&inp);
        let fups = body
            .split("## Follow-ups")
            .nth(1)
            .unwrap()
            .split("## Overmind Evidence")
            .next()
            .unwrap();
        assert!(
            fups.contains("- [non_blocking] Add metrics — wire prometheus later (labels: enhancement, observability)"),
            "non-blocking follow-up from plan rendered: {fups}"
        );
        assert!(
            fups.contains("- [non_blocking] Doc the verb — add to README (labels: none)"),
            "non-blocking follow-up from verify rendered, empty labels -> none: {fups}"
        );
    }

    #[test]
    fn follow_ups_section_says_none_when_there_are_no_requests() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let fups = body
            .split("## Follow-ups")
            .nth(1)
            .unwrap()
            .split("## Overmind Evidence")
            .next()
            .unwrap();
        assert!(fups.contains("none"), "no follow-ups -> none: {fups}");
    }

    #[test]
    fn overmind_evidence_section_has_ref_hash_paths_digest_branch() {
        let job = job_row();
        let body = compose_pr_body(&full_inputs(&job));
        let ev = body
            .split("## Overmind Evidence")
            .nth(1)
            .unwrap();
        assert!(ev.contains("OVERMIND_WORKFLOW.md@deadbee"), "workflow ref: {ev}");
        assert!(
            ev.contains("deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
            "workflow hash: {ev}"
        );
        assert!(ev.contains(".overmind/stages/execute.json"), "artifact path: {ev}");
        assert!(ev.contains(".overmind/stages/verify.json"), "artifact path: {ev}");
        assert!(ev.contains(".overmind/logs/"), "logs path: {ev}");
        assert!(
            ev.contains("plan=success") && ev.contains("execute=success") && ev.contains("verify=success"),
            "per-stage status digest: {ev}"
        );
        assert!(ev.contains("overmind/issue-50"), "lane branch name: {ev}");
    }

    #[test]
    fn has_blocking_follow_up_predicate_matches_gate_rule_2() {
        // Same predicate as gate_stage Rule 2 / final_transition_check
        // sub-check (f): kind==Blocking OR blocks_current_job.
        assert!(!has_blocking_follow_up(&[]));
        assert!(!has_blocking_follow_up(&[fu(
            FollowUpKind::NonBlocking,
            "t",
            "b",
            &[],
            false
        )]));
        assert!(has_blocking_follow_up(&[fu(
            FollowUpKind::Blocking,
            "t",
            "b",
            &[],
            false
        )]));
        assert!(has_blocking_follow_up(&[fu(
            FollowUpKind::NonBlocking,
            "t",
            "b",
            &[],
            true
        )]));
    }
}
```

- [ ] **Step 3: Run the new tests to verify they fail**

Run: `cargo test -p overmind --lib pr_lifecycle::pr_lifecycle_tests::the_eight_sections_are_present_in_the_frozen_order 2>&1 | tail -20`
Expected: FAIL — the stub `compose_pr_body` returns `String::new()`, so `headings` is empty and the `assert_eq!` against the 8-section vector fails (the test compiles — `PrOutcome`, `PrBodyInputs`, `IssueMeta`, `has_blocking_follow_up`, `compose_pr_body` all resolve).

- [ ] **Step 4: Implement the real `compose_pr_body`**

In `crates/master/src/pr_lifecycle.rs`, replace the stub `compose_pr_body` body (the `let _ = i;` + `String::new()` lines, inside the `pub fn compose_pr_body(i: &PrBodyInputs) -> String {` … `}` you wrote in Step 2 — anchor by the `// Task 2 stub` comment) with the real composition:

```rust
pub fn compose_pr_body(i: &PrBodyInputs) -> String {
    use std::fmt::Write as _;
    let mut b = String::new();

    // ## Issue
    let _ = writeln!(b, "## Issue");
    let _ = writeln!(b, "#{} — {}", i.issue.number, i.issue.title);
    let _ = writeln!(b);
    let _ = writeln!(b, "Closes #{}", i.issue.number);
    let _ = writeln!(b);

    // ## Plan (plan.json may be absent — tolerate, D5)
    let _ = writeln!(b, "## Plan");
    match &i.plan {
        Some(p) => {
            let _ = writeln!(b, "{}", p.summary);
            let _ = writeln!(b);
            for e in &p.evidence {
                let _ = writeln!(b, "- {e}");
            }
        }
        None => {
            let _ = writeln!(b, "(plan stage output unavailable)");
        }
    }
    let _ = writeln!(b);

    // ## Changes
    let _ = writeln!(b, "## Changes");
    if let Some(e) = &i.execute {
        for line in e.evidence.iter().filter(|s| s.starts_with("changed-files:")) {
            let _ = writeln!(b, "- {line}");
        }
    }
    let _ = writeln!(b);
    let _ = writeln!(b, "```");
    let _ = writeln!(b, "{}", i.diffstat.trim_end());
    let _ = writeln!(b, "```");
    let _ = writeln!(b);
    for line in i.pr_body_prose.trim().lines() {
        let _ = writeln!(b, "> {line}");
    }
    let _ = writeln!(b);

    // ## Verification
    let _ = writeln!(b, "## Verification");
    if let Some(v) = &i.verify {
        let _ = writeln!(b, "{}", v.summary);
        let _ = writeln!(b);
        for e in &v.evidence {
            let _ = writeln!(b, "- {e}");
        }
        let _ = writeln!(b);
    }
    let _ = writeln!(
        b,
        "Final Transition Check: passed (job marked reviewable by #49)"
    );
    let _ = writeln!(b);

    // ## Smoke Test (AC4 minimum fields + representative path)
    let _ = writeln!(b, "## Smoke Test");
    let _ = writeln!(b, "- issue number: {}", i.issue.number);
    let _ = writeln!(
        b,
        "- workflow ref/hash: {} / {}",
        i.job.workflow_ref, i.job.workflow_hash
    );
    let _ = writeln!(
        b,
        "- completion status: plan={} execute={} verify={}",
        stage_status(&i.plan),
        stage_status(&i.execute),
        stage_status(&i.verify)
    );
    let _ = writeln!(
        b,
        "- time-to-PR: {}",
        human_duration(&i.job.created_at, &i.now_rfc3339)
    );
    let _ = writeln!(b, "- final workpad state: {}", i.final_workpad_state);
    let _ = writeln!(
        b,
        "- pending/blocking reason code: {}",
        i.reason_code
    );
    let _ = writeln!(b, "- representative path: {}", i.representative_path);
    let _ = writeln!(b);

    // ## Risk
    let _ = writeln!(b, "## Risk");
    let risk: Vec<&String> = i
        .execute
        .as_ref()
        .map(|e| {
            e.evidence
                .iter()
                .filter(|s| s.starts_with("risk-notes:"))
                .collect()
        })
        .unwrap_or_default();
    if risk.is_empty() {
        let _ = writeln!(b, "none reported");
    } else {
        for r in risk {
            let _ = writeln!(b, "- {r}");
        }
    }
    let _ = writeln!(b);

    // ## Follow-ups (every request across plan+execute+verify, D5/D6)
    let _ = writeln!(b, "## Follow-ups");
    let mut any = false;
    for stage in [&i.plan, &i.execute, &i.verify] {
        if let Some(s) = stage {
            for f in &s.follow_up_requests {
                let _ = writeln!(b, "{}", render_follow_up(f));
                any = true;
            }
        }
    }
    if !any {
        let _ = writeln!(b, "none");
    }
    let _ = writeln!(b);

    // ## Overmind Evidence (machine-auditable trailer)
    let _ = writeln!(b, "## Overmind Evidence");
    let _ = writeln!(b, "- workflow ref: {}", i.job.workflow_ref);
    let _ = writeln!(b, "- workflow hash: {}", i.job.workflow_hash);
    let _ = writeln!(
        b,
        "- artifacts: {ad}/stages/plan.json, {ad}/stages/execute.json, {ad}/stages/verify.json, {ad}/logs/*.log",
        ad = i.artifact_dir
    );
    let _ = writeln!(
        b,
        "- status digest: plan={} execute={} verify={}",
        stage_status(&i.plan),
        stage_status(&i.execute),
        stage_status(&i.verify)
    );
    let _ = writeln!(
        b,
        "- lane branch: {}",
        i.job
            .branch_name
            .clone()
            .unwrap_or_else(|| format!("overmind/issue-{}", i.issue.number))
    );

    b
}
```

- [ ] **Step 5: Run the `compose_pr_body` tests to verify they pass**

Run: `cargo test -p overmind --lib pr_lifecycle::pr_lifecycle_tests 2>&1 | tail -10`
Expected: PASS — all **14** `pr_lifecycle_tests` green (`the_eight_sections_are_present_in_the_frozen_order`, `issue_section_has_number_title_and_a_closes_line`, `plan_section_renders_summary_and_evidence`, `missing_plan_json_is_tolerated_with_a_placeholder`, `changes_section_has_changed_files_diffstat_and_the_prose`, `verification_section_has_summary_evidence_and_the_final_check_line`, `smoke_test_section_has_all_minimum_fields`, `smoke_test_completion_status_marks_absent_stage_as_na`, `smoke_test_reason_code_is_surfaced_when_applicable`, `risk_section_renders_risk_notes_else_none`, `follow_ups_section_renders_each_classified_request`, `follow_ups_section_says_none_when_there_are_no_requests`, `overmind_evidence_section_has_ref_hash_paths_digest_branch`, `has_blocking_follow_up_predicate_matches_gate_rule_2`).

- [ ] **Step 6: Prove `plan_gate.rs` + the merged suites are UNCHANGED-green**

Run: `cargo test -p overmind --lib plan_gate 2>&1 | tail -6`
Expected: PASS — every merged `plan_gate` `gate_tests`/`runner_tests`/`orchestration_tests` green, UNCHANGED (`pr_lifecycle` is a brand-new module not referenced by any `plan_gate` path; `plan_gate.rs` is byte-unchanged — D1).

- [ ] **Step 7: Full suite still green**

Run: `cargo test --workspace > /tmp/t50.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t50.txt | tail -1; grep '^test result:' /tmp/t50.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `438 passed, 1 ignored` — **424 + 14 = 438** (the 14 new `pr_lifecycle_tests`; every existing test still passes — `pr_lifecycle` is a pure addition and no fixture/shape changed).

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/pr_lifecycle.rs
git commit -m "$(cat <<'EOF'
Issue 50: pr_lifecycle — module skeleton, PrOutcome, pure compose_pr_body

New crates/master/src/pr_lifecycle.rs (+ pub mod pr_lifecycle; in
lib.rs, alphabetical between plan_gate and protocol). PrOutcome
{ Opened, AlreadyOpen, BlockedByFollowUp(ReasonCode) } (Debug/Clone/
PartialEq/Eq — D12). compose_pr_body is a SEPARATE PURE fn (no I/O —
inputs are the pre-read PrBodyInputs structs/strings, D5/D12) emitting
EXACTLY the 8 frozen ## sections in order (Issue/Plan/Changes/
Verification/Smoke Test/Risk/Follow-ups/Overmind Evidence) with the AC4
Smoke Test minimum fields; plan.json absence is tolerated
("(plan stage output unavailable)"); has_blocking_follow_up matches the
gate Rule-2 predicate (D6). +14 exhaustive compose_pr_body unit tests
(8-section presence/order, each section's contents, missing-plan
tolerance, Smoke Test minimum fields incl. n/a + reason-code, follow-up
classification rendering). plan_gate.rs byte-UNCHANGED (D1); the merged
suites + heartbeat_db version==3 stay green.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `open_pr` — D11 preconditions, durable-first dup-detect (D3 step 1), FULL set_job_runtime rebuild, Workpad PrOpened, the BlockedByFollowUp defensive path (D6)

Add `open_pr` with the EXACT D12 signature. THIS task implements: the D11 precondition re-asserts (loud `Err` BEFORE any side-effect), the D6 follow-up classification + the DEFENSIVE `BlockedByFollowUp` path, the D3 step-1 durable short-circuit (`JobRow.pr_number.is_some()` → `AlreadyOpen`, NO git/gh), and the persist path (FULL `set_job_runtime` rebuild + `set_job_state("pr_opened", …)` + Workpad `PrOpened`). The git commit/push + `gh pr create` + the `gh pr list --head` adopt path (D3 step 2/3) are a CLEARLY-MARKED seam (`// >>> T4 SEAM`) filled in Task 4 — in THIS task that seam returns a deterministic placeholder `Opened` so the persist path + tests are exercised end-to-end without git/gh. The fixture mirrors #49's `verify_real_worktree_fixture` exactly (real git repo + lane worktree + #47 exclude + staged execute artifacts + a reviewable JobRow).

**Files:**
- Modify: `crates/master/src/pr_lifecycle.rs`

> **Anchor every edit by content — line numbers WILL have drifted.** `mod pr_lifecycle_tests` is `#[cfg(test)]\nmod pr_lifecycle_tests {` with `use super::*;` then `use crate::stage::{StageError, StageId, StageStatus};` and the `job_row`/`so`/`fu`/`full_inputs` helpers + the 14 Task-2 tests. Insert the new fixture + tests right before that module's closing `}` (the file's final `}`; the last Task-2 test is `has_blocking_follow_up_predicate_matches_gate_rule_2`). Insert `open_pr` (and its private helpers) at MODULE scope (NOT inside the test module) — immediately AFTER the real `compose_pr_body`'s closing `}` and BEFORE the `#[cfg(test)]\nmod pr_lifecycle_tests {` line. Anchor `open_pr`'s insertion by the `pub fn compose_pr_body(i: &PrBodyInputs) -> String {` … its body ends with a lone `    b\n}` (the `b` return) immediately followed by `\n#[cfg(test)]\nmod pr_lifecycle_tests {`.

> **Test-ownership note (read before implementing — keeps the cumulative count exact, no double-count):** Task 3 adds the fixture + **9** net-new tests asserting the Task-3 behaviour: **1** `write_pr_workpad` helper test (`write_pr_workpad_upserts_through_the_public_workpad_seam`) + **8** `open_pr` tests (preconditions, durable short-circuit, the defensive blocking path, and the persist path through the placeholder T4 seam). Task 4 fills the `// >>> T4 SEAM` with the real git/gh commit/push/create/adopt and **mutates two Task-3 tests in place** (`open_pr_fresh_creates_and_persists_pr_opened` and `open_pr_idempotent_when_pr_number_already_persisted`) to assert the post-T4 reality (a real `gh pr create` via the PATH shim, a real adopt), AND adds its own NEW commit/push/adopt/idempotent tests. The mutated Task-3 tests are NOT re-counted in Task 4 (they are edited, not added). This is restated in Task 4 and Self-Review §5.

- [ ] **Step 1: Write the failing `open_pr` tests + the real-git fixture**

Insert the following INSIDE `mod pr_lifecycle_tests`, immediately before that module's closing `}` (after the Task-2 `has_blocking_follow_up_predicate_matches_gate_rule_2` test). The `pr_fixture` mirrors #49's `verify_real_worktree_fixture` byte-for-byte (only the issue number + workflow constant differ): a real `git init` repo, OVERMIND_WORKFLOW.md committed, a lane worktree via `crate::lane::ensure_worktree` + `crate::lane::write_worktree_exclude`, the execute artifacts staged (a tracked change + `pr/{title,body,commit_message}.md` + `execute.json`) plus `plan.json`+`verify.json`, and a `reviewable` `JobRow`. A PATH shim makes `gh` deterministic and `git push` target a local bare remote (so Task 4's real push/create work over the SAME fixture without network):

```rust
    use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
    use std::process::Command;

    fn git(p: &std::path::Path, a: &[&str]) {
        let st = Command::new("git").args(a).current_dir(p).status().unwrap();
        assert!(st.success(), "git {a:?}");
    }

    const PR_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: shell\n    command: \"true\"\n  - id: verify\n    runner: shell\n    command: \"true\"\n---\n# docs\n";

    /// Stage exactly what a prior #48 execute-issue + #49 verify-issue
    /// leave in the lane worktree: a tracked change, the 3 pr drafts,
    /// and schema-valid plan/execute/verify.json. `verify_followups`
    /// lets the defensive-blocking test inject a blocking follow-up into
    /// verify.json without touching the happy path.
    fn stage_reviewable_artifacts(wt: &std::path::Path, verify_followups: &str) {
        std::fs::create_dir_all(wt.join(".overmind/stages")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/pr")).unwrap();
        std::fs::create_dir_all(wt.join(".overmind/logs")).unwrap();
        std::fs::write(wt.join("tracked.txt"), "changed\n").unwrap();
        std::fs::write(wt.join(".overmind/pr/title.md"), "Issue 50: PR lifecycle").unwrap();
        std::fs::write(
            wt.join(".overmind/pr/body.md"),
            "This PR implements the master-owned PR lifecycle.\n\nCloses #50.",
        )
        .unwrap();
        std::fs::write(
            wt.join(".overmind/pr/commit_message.md"),
            "Issue 50: execute — worktree change + draft PR artifacts",
        )
        .unwrap();
        std::fs::write(wt.join(".overmind/logs/verify.log"), "ok\n").unwrap();
        std::fs::write(
            wt.join(".overmind/stages/plan.json"),
            "{\"stage\":\"plan\",\"status\":\"success\",\"summary\":\"plan ready\",\
             \"evidence\":[\"mapped acceptance criteria\"],\"next_action\":\"execute\",\
             \"follow_up_requests\":[],\"workpad_update\":{},\"error\":null}",
        )
        .unwrap();
        std::fs::write(
            wt.join(".overmind/stages/execute.json"),
            "{\"stage\":\"execute\",\"status\":\"success\",\"summary\":\"impl complete\",\
             \"evidence\":[\"changed-files: tracked.txt\",\"risk-notes: low\"],\
             \"next_action\":\"verify\",\"follow_up_requests\":[],\"workpad_update\":{},\
             \"error\":null}",
        )
        .unwrap();
        std::fs::write(
            wt.join(".overmind/stages/verify.json"),
            format!(
                "{{\"stage\":\"verify\",\"status\":\"success\",\"summary\":\"validation run\",\
                 \"evidence\":[\"verify-command: cargo test\",\"log: .overmind/logs/verify.log\"],\
                 \"next_action\":\"open PR\",\"follow_up_requests\":[{verify_followups}],\
                 \"workpad_update\":{{}},\"error\":null}}"
            ),
        )
        .unwrap();
    }

    /// Install a PATH-first `gh` shim (logs to OVERMIND_GH_LOG;
    /// `repo view` → slug/branch; `issue view --json title` → a title;
    /// `pr list --head` → empty unless OVERMIND_PR_EXISTS set, then a
    /// PR; `pr create` → log + emit a number/url) and a local bare
    /// remote so `git push -u origin <branch>` works offline. Returns
    /// (bin_dir TempDir, gh_log path) — keep the TempDir alive.
    fn install_pr_shims(repo: &std::path::Path) -> (tempfile::TempDir, std::path::PathBuf) {
        let bin = tempfile::tempdir().unwrap();
        let gh_log = bin.path().join("gh_calls.log");
        std::fs::write(&gh_log, "").unwrap();
        let gh = bin.path().join("gh");
        std::fs::write(
            &gh,
            "#!/usr/bin/env bash\nset -euo pipefail\necho \"gh $*\" >> \"$OVERMIND_GH_LOG\"\n\
             if [[ \"${1:-}\" == \"repo\" && \"${2:-}\" == \"view\" ]]; then\n\
             if [[ \"$*\" == *defaultBranchRef* ]]; then echo main; else echo Ciscodefran/overmind; fi; exit 0\n\
             fi\n\
             if [[ \"${1:-}\" == \"issue\" && \"${2:-}\" == \"view\" ]]; then echo \"Master-owned PR lifecycle\"; exit 0; fi\n\
             if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"list\" ]]; then\n\
             if [[ \"${OVERMIND_PR_EXISTS:-0}\" == \"1\" ]]; then echo '[{\"number\":424,\"url\":\"https://github.com/Ciscodefran/overmind/pull/424\"}]'; else echo '[]'; fi; exit 0\n\
             fi\n\
             if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi\n\
             exit 0\n",
        )
        .unwrap();
        let mut perm = std::fs::metadata(&gh).unwrap().permissions();
        use std::os::unix::fs::PermissionsExt;
        perm.set_mode(0o755);
        std::fs::set_permissions(&gh, perm).unwrap();
        // A local bare remote so `git push -u origin <branch>` is offline.
        let remote = bin.path().join("remote.git");
        Command::new("git")
            .args(["init", "-q", "--bare", remote.to_str().unwrap()])
            .status()
            .unwrap();
        git(repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        (bin, gh_log)
    }

    /// (state, store, lane_worktree, repo TempDir, lane base TempDir,
    /// bin-shim TempDir, gh_log). Mirrors #49 verify_real_worktree_fixture.
    async fn pr_fixture(
        verify_followups: &str,
    ) -> (
        StateStore,
        FakeWorkpadStore,
        std::path::PathBuf,
        tempfile::TempDir,
        tempfile::TempDir,
        tempfile::TempDir,
        std::path::PathBuf,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "t@t"]);
        git(repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("OVERMIND_WORKFLOW.md"), PR_WF).unwrap();
        std::fs::write(repo.join("tracked.txt"), "orig\n").unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "seed"]);
        let (bin, gh_log) = install_pr_shims(repo);
        let base = tempfile::tempdir().unwrap();
        let lane = crate::lane::ensure_worktree(repo, 50, base.path()).unwrap();
        crate::lane::write_worktree_exclude(&lane.worktree_path, ".overmind").unwrap();
        stage_reviewable_artifacts(&lane.worktree_path, verify_followups);
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let row = JobRow {
            job_id: "job-50".into(),
            attempt_id: "job-50-1".into(),
            issue_number: 50,
            state: "reviewable".into(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
            workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
                .into(),
            account: "acct-1".into(),
            lane: "lane-0".into(),
            stage: "verify".into(),
            workpad_comment_id: "1001".into(),
            created_at: "2026-05-17T00:00:00Z".into(),
            updated_at: "2026-05-17T00:00:00Z".into(),
            worktree_path: Some(lane.worktree_path.to_string_lossy().to_string()),
            container_id: None,
            stage_output_path: Some(".overmind/stages".into()),
            branch_name: Some("overmind/issue-50".into()),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some("2026-05-17T00:00:00Z".into()),
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(50, "## Overmind Workpad\nverifying")
            .await
            .unwrap();
        let wt = lane.worktree_path.clone();
        (state, store, wt, dir, base, bin, gh_log)
    }

    /// Serialises all calls that mutate the process PATH and any
    /// shim-control env vars (all shared across threads). `tokio::sync::Mutex`
    /// is async-aware and safe to hold across an `.await` point; it avoids
    /// the `clippy::await_holding_lock` lint that `std::sync::Mutex` would
    /// trigger. Each test holds the lock for the duration of `open_pr` so
    /// that PATH / OVERMIND_GH_LOG / shim-control vars are consistent.
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Run open_pr with the PATH shim active (so `gh`/`git push`
    /// resolve to the offline fixtures). `extra_env` is a list of
    /// `(key, Some(value))` / `(key, None)` pairs set/restored within
    /// the lock; use it for shim-control vars (OVERMIND_PR_EXISTS,
    /// OVERMIND_PR_BODY_OUT) that must not bleed between concurrent tests.
    /// Also restores `OVERMIND_GH_LOG` and `PATH` after the call.
    async fn run_open_pr_env(
        state: &StateStore,
        store: &FakeWorkpadStore,
        wt: &std::path::Path,
        bin: &tempfile::TempDir,
        gh_log: &std::path::Path,
        extra_env: &[(&str, Option<&str>)],
    ) -> Result<PrOutcome> {
        let _guard = ENV_LOCK.lock().await;
        let prev_path = std::env::var("PATH").unwrap_or_default();
        let prev_gh_log = std::env::var("OVERMIND_GH_LOG").ok();
        // Snapshot and set extra env vars within the lock.
        let prev_extras: Vec<(&str, Option<String>)> = extra_env
            .iter()
            .map(|(k, v)| {
                let prev = std::env::var(k).ok();
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
                (*k, prev)
            })
            .collect();
        std::env::set_var("PATH", format!("{}:{prev_path}", bin.path().display()));
        std::env::set_var("OVERMIND_GH_LOG", gh_log);
        let r = open_pr(50, wt, "Ciscodefran/overmind", "main", store, state).await;
        // Restore PATH and OVERMIND_GH_LOG.
        std::env::set_var("PATH", prev_path);
        match prev_gh_log {
            Some(v) => std::env::set_var("OVERMIND_GH_LOG", v),
            None => std::env::remove_var("OVERMIND_GH_LOG"),
        }
        // Restore extra env vars in reverse order.
        for (k, prev) in prev_extras.into_iter().rev() {
            match prev {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        r
    }

    /// Convenience wrapper: run_open_pr_env with no extra env vars.
    async fn run_open_pr(
        state: &StateStore,
        store: &FakeWorkpadStore,
        wt: &std::path::Path,
        bin: &tempfile::TempDir,
        gh_log: &std::path::Path,
    ) -> Result<PrOutcome> {
        run_open_pr_env(state, store, wt, bin, gh_log, &[]).await
    }

    #[tokio::test]
    async fn open_pr_no_claimed_job_is_an_error() {
        // D11: no claimed job -> loud Err, no side-effect.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("s.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let res = open_pr(
            909,
            dir.path(),
            "Ciscodefran/overmind",
            "main",
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "no claimed job must fail loudly");
        let msg = format!("{:#}", res.unwrap_err());
        assert!(msg.contains("claim-issue"), "points at claim-issue: {msg}");
    }

    #[tokio::test]
    async fn open_pr_not_reviewable_is_an_error_before_any_side_effect() {
        // D11: durable state != "reviewable" -> loud Err mentioning the
        // actual state + verify-issue; NO Workpad/state mutation, NO PR.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        state
            .set_job_state("job-50", "verifying", "verify", "2026-05-17T00:01:00Z")
            .await
            .unwrap();
        let res = run_open_pr(&state, &store, &wt, &bin, &gh_log).await;
        assert!(res.is_err(), "a non-reviewable job must fail loudly");
        let msg = format!("{:#}", res.unwrap_err());
        assert!(msg.contains("reviewable"), "names the precondition: {msg}");
        assert!(msg.contains("verifying"), "names the actual state: {msg}");
        // No PR attempt, no state change.
        assert!(
            !std::fs::read_to_string(&gh_log).unwrap().contains("pr create"),
            "no gh pr create before the precondition passes"
        );
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "verifying", "no premature transition");
        assert_eq!(row.pr_number, None, "no pr_number persisted");
    }

    #[tokio::test]
    async fn open_pr_blocking_follow_up_holds_blocked_and_opens_no_pr() {
        // D6 DEFENSIVE path: a blocking follow-up surfacing in
        // verify.json (the verify gate did not see it in this synthetic
        // fixture) -> BlockedByFollowUp, parent durable `blocked`,
        // Workpad `blocked`/blocking_dependency_unresolved, NO PR.
        let blocking = "{\"kind\":\"blocking\",\"title\":\"ship #99 first\",\"body\":\"hard dep\",\"labels\":[],\"blocks_current_job\":true}";
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture(blocking).await;
        let out = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("a blocking follow-up is an outcome, not an Err");
        assert_eq!(
            out,
            PrOutcome::BlockedByFollowUp(ReasonCode::BlockingDependencyUnresolved)
        );
        // NO PR created.
        assert!(
            !std::fs::read_to_string(&gh_log).unwrap().contains("pr create"),
            "a blocking follow-up opens NO PR"
        );
        // Durable parent state = blocked; NO pr_number.
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "blocked");
        assert_eq!(row.pr_number, None);
        // Workpad blocked + blocking_dependency_unresolved (existing code).
        let wp = store.find(50).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "blocking_dependency_unresolved");
    }

    #[tokio::test]
    async fn open_pr_durable_pr_number_short_circuits_to_already_open() {
        // D3 step 1: a durable pr_number -> AlreadyOpen with NO git/gh
        // at all (idempotent; the cheapest dup detection).
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        let rt = crate::state::RuntimeFields {
            worktree_path: row.worktree_path.clone(),
            container_id: row.container_id.clone(),
            stage_output_path: row.stage_output_path.clone(),
            branch_name: row.branch_name.clone(),
            pr_number: Some("123".into()),
            pr_url: Some("https://github.com/Ciscodefran/overmind/pull/123".into()),
            last_heartbeat_at: Some("2026-05-17T00:05:00Z".into()),
        };
        state.set_job_runtime("job-50", &rt).await.unwrap();
        let out = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("durable short-circuit is success");
        assert_eq!(
            out,
            PrOutcome::AlreadyOpen {
                number: "123".into(),
                url: "https://github.com/Ciscodefran/overmind/pull/123".into()
            }
        );
        // NO git/gh at all on the durable short-circuit.
        let log = std::fs::read_to_string(&gh_log).unwrap();
        assert!(
            !log.contains("pr create") && !log.contains("pr list"),
            "durable short-circuit does NO git/gh: {log}"
        );
        // Workpad ensured pr_opened (idempotent).
        let wp = store.find(50).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "pr_opened");
    }

    #[tokio::test]
    async fn open_pr_fresh_creates_and_persists_pr_opened() {
        // Happy-path integration: the real `gh pr create` (PATH shim ->
        // PR #777) is invoked; persist runs the FULL set_job_runtime
        // rebuild + set_job_state("pr_opened") + Workpad PrOpened.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let out = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("fresh open succeeds");
        match out {
            PrOutcome::Opened { number, url } => {
                assert!(!number.is_empty(), "a PR number");
                assert!(url.contains("github.com"), "a PR url: {url}");
            }
            other => panic!("expected Opened, got {other:?}"),
        }
        // Durable: state=pr_opened, pr_number/pr_url Some, the #47/#48
        // runtime fields carried forward UNCHANGED (full-overwrite
        // footgun handled).
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened");
        assert_eq!(row.stage, "verify");
        assert!(row.pr_number.is_some(), "pr_number persisted");
        assert!(row.pr_url.is_some(), "pr_url persisted");
        assert_eq!(
            row.worktree_path.as_deref(),
            Some(wt.to_string_lossy().as_ref()),
            "worktree_path carried forward (not NULLed)"
        );
        assert_eq!(
            row.branch_name.as_deref(),
            Some("overmind/issue-50"),
            "branch_name carried forward (not NULLed)"
        );
        assert_eq!(
            row.stage_output_path.as_deref(),
            Some(".overmind/stages"),
            "stage_output_path carried forward (not NULLed)"
        );
        // Workpad pr_opened (AC2).
        let wp = store.find(50).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "pr_opened");
        assert_eq!(v["stage"], "verify");
    }

    #[tokio::test]
    async fn open_pr_idempotent_when_pr_number_already_persisted() {
        // Run once, then again: the SECOND run hits the D3 step-1
        // durable short-circuit (pr_number now Some) -> AlreadyOpen, no
        // second create. Task 4 MUTATES this in place to also assert the
        // gh log has exactly ONE `pr create` across both runs.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let _first = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("first open");
        let second = run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("second open is idempotent");
        assert!(
            matches!(second, PrOutcome::AlreadyOpen { .. }),
            "second run -> AlreadyOpen (durable short-circuit), got {second:?}"
        );
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened", "still pr_opened after re-run");
    }

    #[tokio::test]
    async fn open_pr_preconditions_run_before_follow_up_classification() {
        // Ordering (D11 before D6): a not-reviewable job with a blocking
        // follow-up still fails the precondition FIRST (Err), it is NOT
        // reported as BlockedByFollowUp.
        let blocking = "{\"kind\":\"blocking\",\"title\":\"dep\",\"body\":\"x\",\"labels\":[],\"blocks_current_job\":true}";
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture(blocking).await;
        state
            .set_job_state("job-50", "executing", "execute", "2026-05-17T00:01:00Z")
            .await
            .unwrap();
        let res = run_open_pr(&state, &store, &wt, &bin, &gh_log).await;
        assert!(res.is_err(), "precondition fails before classification");
        let msg = format!("{:#}", res.unwrap_err());
        assert!(msg.contains("reviewable"), "the precondition, not the follow-up: {msg}");
    }

    #[tokio::test]
    async fn open_pr_missing_worktree_dir_is_an_error() {
        // D11: claimed + reviewable but worktree_path points nowhere ->
        // loud Err naming run-lane; no side-effect.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("s.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let mut row = job_row();
        row.worktree_path = Some("/no/such/lane/worktree".into());
        state.claim_job(&row).await.unwrap();
        let res = open_pr(
            50,
            std::path::Path::new("/no/such/lane/worktree"),
            "Ciscodefran/overmind",
            "main",
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "missing worktree dir must fail loudly");
        let msg = format!("{:#}", res.unwrap_err());
        assert!(msg.contains("run-lane"), "points at run-lane: {msg}");
    }

    #[tokio::test]
    async fn write_pr_workpad_upserts_through_the_public_workpad_seam() {
        // The module-private write_pr_workpad mirrors the SHAPE of
        // plan_gate::write_workpad but is built ONLY on the PUBLIC
        // `workpad` API (WorkpadClaim + render_workpad_body +
        // WORKPAD_HEADING + the WorkpadStore find/create/update
        // contract) — NO plan_gate reach-in (D1: plan_gate.rs is
        // byte-UNCHANGED). Asserts the documented exactly-one contract:
        // find-None -> create; find-Some -> update (one comment, body
        // changed); the body starts with WORKPAD_HEADING; and a blocked
        // reason tuple is carried into the claim.
        let store = FakeWorkpadStore::new();
        let job = job_row(); // issue_number == 50

        // find returned None -> create exactly one Workpad.
        write_pr_workpad(&store, &job, WorkpadState::PrOpened, "verify", None)
            .await
            .expect("first write creates");
        assert_eq!(store.comment_count(50), 1, "exactly one Workpad created");
        let first = store.find(50).await.unwrap().unwrap();
        assert!(
            first.body.starts_with(WORKPAD_HEADING),
            "the rendered body starts with WORKPAD_HEADING"
        );
        let v1: serde_json::Value =
            serde_json::from_str(&extract_json_block(&first.body).unwrap()).unwrap();
        assert_eq!(v1["state"], "pr_opened");
        assert_eq!(v1["stage"], "verify");
        assert_eq!(v1["issue_number"], 50);
        assert!(v1.get("reason").is_none(), "no blocked block on a clean write");

        // find returned Some -> UPDATE in place (still exactly one
        // comment, same id, body now reflects the blocked reason tuple).
        write_pr_workpad(
            &store,
            &job,
            WorkpadState::Blocked,
            "verify",
            Some((
                ReasonCode::BlockingDependencyUnresolved.as_str(),
                "a blocking follow-up request".to_string(),
                "Resolve the blocking dependency.".to_string(),
            )),
        )
        .await
        .expect("second write updates");
        assert_eq!(store.comment_count(50), 1, "still exactly one Workpad (updated, not duplicated)");
        let second = store.find(50).await.unwrap().unwrap();
        assert_eq!(second.id, first.id, "updated the SAME comment (exactly-one contract)");
        assert!(second.body.starts_with(WORKPAD_HEADING));
        let v2: serde_json::Value =
            serde_json::from_str(&extract_json_block(&second.body).unwrap()).unwrap();
        assert_eq!(v2["state"], "blocked");
        assert_eq!(v2["reason"], "blocking_dependency_unresolved");
        assert_eq!(v2["offending"], "a blocking follow-up request");
        assert_eq!(v2["human_action"], "Resolve the blocking dependency.");
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib pr_lifecycle::pr_lifecycle_tests::open_pr_durable_pr_number_short_circuits_to_already_open 2>&1 | tail -20`
Expected: FAIL — compile error: cannot find function `open_pr` in this scope.

- [ ] **Step 3: Add `open_pr` (Task-3 scope: preconditions + classification + durable short-circuit + persist; T4 seam placeholder)**

In `crates/master/src/pr_lifecycle.rs`, immediately AFTER the real `compose_pr_body`'s closing `}` (anchor: its body ends `\n    b\n}`) and BEFORE the `#[cfg(test)]\nmod pr_lifecycle_tests {` line, insert:

```rust
fn now() -> String {
    // Millis to match the crate's other RFC3339 producers
    // (plan_gate::now / claim.rs) so durable timestamps are uniform.
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Read + parse one stage json under `<wt>/<artifact_dir>/stages/`.
/// `None` when absent OR not schema-valid (the D5 plan.json tolerance;
/// execute/verify absence is caught by the defensive change-set / D11
/// path, not here). Reuses the #46 `parse_stage_output` — no second
/// schema parser.
fn read_stage(
    worktree: &Path,
    artifact_dir: &str,
    stage_id: &str,
) -> Option<StageOutput> {
    let p = worktree
        .join(artifact_dir)
        .join("stages")
        .join(format!("{stage_id}.json"));
    let txt = std::fs::read_to_string(&p).ok()?;
    crate::stage::parse_stage_output(&txt).ok()
}

/// Render + write the single Workpad through the PUBLIC `workpad` seam
/// — NO `plan_gate` reach-in (D1: `plan_gate.rs` is byte-UNCHANGED). This
/// mirrors the SHAPE of `plan_gate::write_workpad` (the same 11
/// `WorkpadClaim` fields, the same `render_workpad_body` +
/// find-or-(create|update) upsert) but is built ENTIRELY on the public
/// `workpad` API: `WorkpadClaim`/`BlockedInfo`/`render_workpad_body`/
/// `WORKPAD_HEADING` (all `pub`) + the `WorkpadStore` trait's documented
/// exactly-one `find`/`create`/`update` contract. The PR lifecycle is
/// master-owned and writes its Workpad through the intended public
/// module boundary, not by widening a private gate-family fn. `reason`
/// is `Some((code, offending, human_action))` on the defensive blocked
/// path, `None` on a clean `pr_opened` transition.
async fn write_pr_workpad(
    store: &dyn WorkpadStore,
    job: &JobRow,
    wp_state: WorkpadState,
    stage: &str,
    reason: Option<(&str, String, String)>,
) -> Result<()> {
    let claim = WorkpadClaim {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: job.issue_number as u64,
        state: wp_state,
        workflow_ref: job.workflow_ref.clone(),
        workflow_hash: job.workflow_hash.clone(),
        account: job.account.clone(),
        lane: job.lane.clone(),
        stage: stage.to_string(),
        updated_at: now(),
        blocked: reason.map(|(code, offending, action)| BlockedInfo {
            reason: code.to_string(),
            offending,
            human_action: action,
        }),
    };
    let body = render_workpad_body(&claim);
    debug_assert!(body.starts_with(WORKPAD_HEADING));
    // The `WorkpadStore` trait's doc-comment specifies the exactly-one
    // contract: `find` returns the single Workpad comment; `create` is
    // called only when `find` returned `None`; otherwise `update`.
    let issue = job.issue_number as u64;
    match store
        .find(issue)
        .await
        .context("finding the Workpad")?
    {
        Some(c) => store
            .update(issue, &c.id, &body)
            .await
            .context("updating the Workpad")?,
        None => {
            store
                .create(issue, &body)
                .await
                .context("creating the Workpad")?;
        }
    }
    Ok(())
}

/// Persist the open/adopt result: FULL `set_job_runtime` REBUILT from
/// the durable `JobRow` (the full-overwrite footgun — carry
/// worktree_path/container_id/stage_output_path/branch_name forward,
/// set pr_number/pr_url, refresh last_heartbeat_at), then
/// `set_job_state(job_id, "pr_opened", "verify", now)`, then Workpad
/// `PrOpened` (AC2). Re-reads the row so the rebuild is from the latest
/// durable truth (D4 step 5).
async fn persist_pr_opened(
    state: &StateStore,
    store: &dyn WorkpadStore,
    job_id: &str,
    issue_number: u64,
    number: &str,
    url: &str,
) -> Result<()> {
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("re-reading the job for the runtime rebuild")?
        .with_context(|| format!("issue {issue_number} job vanished mid-open"))?;
    let rt = crate::state::RuntimeFields {
        worktree_path: job.worktree_path.clone(),
        container_id: job.container_id.clone(),
        stage_output_path: job.stage_output_path.clone(),
        branch_name: job.branch_name.clone(),
        pr_number: Some(number.to_string()),
        pr_url: Some(url.to_string()),
        last_heartbeat_at: Some(now()),
    };
    state
        .set_job_runtime(job_id, &rt)
        .await
        .context("persisting pr_number/pr_url (full RuntimeFields rebuild)")?;
    state
        .set_job_state(job_id, "pr_opened", "verify", &now())
        .await
        .context("setting durable jobs.state = pr_opened")?;
    write_pr_workpad(store, &job, WorkpadState::PrOpened, "verify", None)
        .await
        .context("writing the pr_opened Workpad")?;
    Ok(())
}

/// The master-owned PR Lifecycle entry point (D12). Runs ONLY for a
/// durable `reviewable` job; re-asserts the D11 preconditions loudly
/// BEFORE any side-effect; classifies stage-output follow-ups (D6 — a
/// blocking follow-up holds the parent `blocked` and opens NO PR; this
/// is DEFENSIVE — the #49 Verify Gate + Final Transition Check already
/// filtered a blocking `verify.json` follow-up before `reviewable`);
/// detects a duplicate PR durable-first then gh-authoritative (D3);
/// commits/pushes the lane branch + `gh pr create --body-file` (D4 —
/// the T4 seam); persists the FULL set_job_runtime rebuild +
/// `set_job_state("pr_opened")` + Workpad `PrOpened` (D4/D9).
///
/// git/`gh` are synchronous `std::process::Command` in the persisted
/// lane worktree (the `final_transition_check` precedent — Phase 2a;
/// NO `LaneContainer` — D10). `Err` = genuine infra (git/gh/sqlite/io)
/// OR a defensive precondition violation.
pub async fn open_pr(
    issue_number: u64,
    worktree_path: &Path,
    repo: &str,
    default_branch: &str,
    store: &dyn WorkpadStore,
    state: &StateStore,
) -> Result<PrOutcome> {
    // ---- D11 preconditions: loud Err BEFORE any side-effect ----
    let job = state
        .find_job_by_issue(issue_number as i64)
        .await
        .context("looking up the claimed job")?
        .with_context(|| {
            format!("issue {issue_number} has no claimed job; run `claim-issue {issue_number}` first")
        })?;
    let persisted_wt = job.worktree_path.clone().with_context(|| {
        format!("issue {issue_number} has no lane worktree; run `run-lane {issue_number}` first")
    })?;
    anyhow::ensure!(
        std::path::Path::new(&persisted_wt).is_dir(),
        "the persisted lane worktree {persisted_wt} does not exist; \
         run `run-lane {issue_number}` first"
    );

    // ---- D3 step 1: durable short-circuit (cheapest dup detection) ----
    // Runs BEFORE the reviewable state check so idempotent re-runs on an
    // already-pr_opened job (pr_number.is_some()) short-circuit cleanly.
    // NO git/gh mutation. The Workpad is kept pr_opened (idempotent).
    if let (Some(n), Some(u)) = (job.pr_number.clone(), job.pr_url.clone()) {
        write_pr_workpad(store, &job, WorkpadState::PrOpened, "verify", None)
            .await
            .context("ensuring the Workpad is pr_opened (durable short-circuit)")?;
        return Ok(PrOutcome::AlreadyOpen { number: n, url: u });
    }

    // D11 (continued): durable state == "reviewable" (checked after the
    // durable short-circuit above so idempotent re-runs don't fail here).
    anyhow::ensure!(
        job.state == "reviewable",
        "issue {issue_number} is not reviewable (state: {}); \
         run `verify-issue {issue_number}` first",
        job.state
    );

    let artifact_dir = {
        let wf = worktree_path.join("OVERMIND_WORKFLOW.md");
        crate::workflow::load(&wf)
            .map(|l| l.manifest.artifact_dir_resolved().to_string())
            .unwrap_or_else(|_| ".overmind".to_string())
    };
    let branch_name = job
        .branch_name
        .clone()
        .unwrap_or_else(|| format!("overmind/issue-{issue_number}"));

    // ---- Read the stage outputs ONCE (pure inputs downstream) ----
    let plan = read_stage(worktree_path, &artifact_dir, "plan");
    let execute = read_stage(worktree_path, &artifact_dir, "execute");
    let verify = read_stage(worktree_path, &artifact_dir, "verify");

    // ---- D6: classify follow-ups across plan+execute+verify ----
    // ANY blocking follow-up (kind==Blocking OR blocks_current_job) in a
    // stage output #50 reads -> NO PR, parent durable `blocked`, Workpad
    // Blocked + the EXISTING ReasonCode::BlockingDependencyUnresolved
    // (no new code, D8). DEFENSIVE: by open-pr time the job is
    // `reviewable`, so gate_verify Rule 2 + #49 final-check (f) already
    // filtered a blocking verify.json follow-up; this catches one that
    // surfaced only in plan.json/execute.json.
    let any_blocking = [&plan, &execute, &verify].iter().any(|o| {
        o.as_ref()
            .map(|s| has_blocking_follow_up(&s.follow_up_requests))
            .unwrap_or(false)
    });
    if any_blocking {
        state
            .set_job_state(&job.job_id, "blocked", "verify", &now())
            .await
            .context("holding the parent blocked for a blocking follow-up")?;
        write_pr_workpad(
            store,
            &job,
            WorkpadState::Blocked,
            "verify",
            Some((
                ReasonCode::BlockingDependencyUnresolved.as_str(),
                "a blocking follow-up request".to_string(),
                "Resolve the blocking dependency (the follow-up issue is \
                 created by #43); re-run open-pr-issue once unblocked."
                    .to_string(),
            )),
        )
        .await
        .context("writing the blocked Workpad")?;
        return Ok(PrOutcome::BlockedByFollowUp(
            ReasonCode::BlockingDependencyUnresolved,
        ));
    }

    // ---- D3 step 2/3 + D4: commit/push/create/adopt ----
    // >>> T4 SEAM: Task 4 replaces this block with the real synchronous
    // git add -A / commit -F pr/commit_message.md / push -u origin
    // <branch> + `gh pr list --head <branch> --state all` adopt +
    // `gh pr create --body-file <composed>` (D3 step 2/3, D4 steps
    // 1-4). Task 3 returns a deterministic placeholder so the persist
    // path + tests run end-to-end without git/gh. The placeholder uses
    // `repo`/`default_branch`/`branch_name` so they are not "unused" and
    // the seam's real call site is obvious.
    let (pr_number, pr_url) = {
        let _ = (repo, default_branch, &branch_name);
        (
            "0".to_string(),
            "https://github.com/Ciscodefran/overmind/pull/0".to_string(),
        )
    };

    // ---- D4 step 5: persist (FULL rebuild + state + Workpad) ----
    persist_pr_opened(
        state,
        store,
        &job.job_id,
        issue_number,
        &pr_number,
        &pr_url,
    )
    .await?;

    Ok(PrOutcome::Opened {
        number: pr_number,
        url: pr_url,
    })
}
```

This references the module-private `write_pr_workpad` helper (added at module scope alongside `persist_pr_opened` in Step 3 above) — it renders + upserts the single Workpad ENTIRELY through the PUBLIC `workpad` seam (`WorkpadClaim`/`BlockedInfo`/`render_workpad_body`/`WORKPAD_HEADING` + the `WorkpadStore` trait's documented exactly-one `find`/`create`/`update` contract). There is NO `plan_gate` reach-in: `crates/master/src/plan_gate.rs` is touched ZERO bytes by #50, and `lib.rs` gains ONLY the `pub mod pr_lifecycle;` decl (no shim). The PR lifecycle is master-owned and writes its Workpad through the intended public module boundary.

- [ ] **Step 4: Run the `open_pr` tests to verify they pass**

Run: `cargo test -p overmind --lib pr_lifecycle::pr_lifecycle_tests 2>&1 | tail -12`
Expected: PASS — all **23** `pr_lifecycle_tests` green (the 14 Task-2 `compose_pr_body` tests + the **9** new Task-3 tests: the **1** `write_pr_workpad` helper test `write_pr_workpad_upserts_through_the_public_workpad_seam` + the **8** `open_pr` tests `open_pr_no_claimed_job_is_an_error`, `open_pr_not_reviewable_is_an_error_before_any_side_effect`, `open_pr_blocking_follow_up_holds_blocked_and_opens_no_pr`, `open_pr_durable_pr_number_short_circuits_to_already_open`, `open_pr_fresh_creates_and_persists_pr_opened`, `open_pr_idempotent_when_pr_number_already_persisted`, `open_pr_preconditions_run_before_follow_up_classification`, `open_pr_missing_worktree_dir_is_an_error`; the fixture/helper-only items `pr_fixture`/`stage_reviewable_artifacts`/`install_pr_shims`/`run_open_pr`/`git` are NOT tests).

- [ ] **Step 5: Prove `plan_gate.rs` + the merged suites + `heartbeat_db` are UNCHANGED-green**

Run: `cargo test -p overmind --lib plan_gate 2>&1 | tail -6 && cargo test -p overmind --test heartbeat_db 2>&1 | tail -4`
Expected: PASS — every merged `plan_gate` test green UNCHANGED; `crates/master/src/plan_gate.rs` is touched ZERO bytes by #50 (`pr_lifecycle` writes the Workpad through the PUBLIC `workpad` seam — no `plan_gate` reach-in, no visibility widening, no lib.rs shim — D1); `heartbeat_db` `version == 3` assertion green (D7 — no migration).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace > /tmp/t50.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t50.txt | tail -1; grep '^test result:' /tmp/t50.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `447 passed, 1 ignored` — **438 + 9 = 447** (the 1 new `write_pr_workpad` helper test + the 8 new Task-3 `open_pr` tests; every existing test still passes — `pr_lifecycle` is a pure addition, `plan_gate.rs` is byte-UNCHANGED and no fixture/shape changed).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/pr_lifecycle.rs
git commit -m "$(cat <<'EOF'
Issue 50: pr_lifecycle — open_pr preconditions, follow-up classify, durable dup, persist

open_pr (exact D12 signature: 6 params, no too_many_arguments). D11:
re-asserts claimed-job / worktree-dir / durable state=="reviewable"
loudly BEFORE any side-effect. D6: classifies follow-ups across
plan+execute+verify; ANY blocking -> NO PR, parent durable `blocked` +
Workpad Blocked + the EXISTING ReasonCode::BlockingDependencyUnresolved
(no new code, D8) + return BlockedByFollowUp (DEFENSIVE — the #49 verify
gate already filtered verify.json). D3 step 1: durable
JobRow.pr_number.is_some() -> AlreadyOpen with NO git/gh (idempotent).
Persist: FULL set_job_runtime REBUILT from the durable JobRow
(worktree/container/stage_output/branch carried forward — the
full-overwrite footgun) + set_job_state("pr_opened","verify") + Workpad
PrOpened (AC2). The git commit/push + gh pr create + gh pr list adopt
is a marked // >>> T4 SEAM (placeholder Opened in Task 3). The single
Workpad write goes through the PUBLIC workpad seam (WorkpadClaim +
render_workpad_body + the WorkpadStore find/create/update contract) via
the module-private write_pr_workpad helper — ZERO bytes of plan_gate.rs
are touched and lib.rs gains ONLY `pub mod pr_lifecycle;` (no shim, no
pub(crate) widening — D1). +9 tests (write_pr_workpad helper + 8 open_pr)
over a real-git lane fixture mirroring #49 verify_real_worktree_fixture +
a PATH-shim gh/offline bare remote. No migration; heartbeat_db
version==3 green (D7).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: `open_pr` — fill the T4 seam: real git commit/push + `gh pr create` + the `gh pr list --head` adopt path (D3 step 2/3) + idempotent re-run

Replace the `// >>> T4 SEAM` placeholder with the real synchronous git/gh (D4 steps 1–4 + D3 step 2/3). This is the heart of AC1/AC6. The fixture + PATH shim from Task 3 already make `gh`/`git push` offline-deterministic, so the same `pr_fixture` drives real assertions.

**Files:**
- Modify: `crates/master/src/pr_lifecycle.rs`

> **Anchor every edit by content — line numbers WILL have drifted.** Find the seam by the exact comment block starting `    // >>> T4 SEAM: Task 4 replaces this block` inside `pub async fn open_pr(`; replace the whole `let (pr_number, pr_url) = { … };` block (from `// >>> T4 SEAM` through the closing `};` of that `let`) with the real implementation below. The `persist_pr_opened(...)` call + the `Ok(PrOutcome::Opened { … })` tail that follow it are UNCHANGED.

> **Test-ownership note (no double-count):** Task 4 MUTATES two Task-3 tests in place — `open_pr_fresh_creates_and_persists_pr_opened` (now asserts the real `gh pr create` URL `#777` via the PATH shim) and `open_pr_idempotent_when_pr_number_already_persisted` (now asserts exactly ONE `pr create` across both runs) — and adds 6 NET-NEW tests. The 2 mutated tests are EDITED, not added — NOT re-counted. Task 4's count is ONLY the 6 net-new.

- [ ] **Step 1: Replace the T4 seam with the real git/gh**

In `crates/master/src/pr_lifecycle.rs`, replace the entire seam block:

```rust
    // >>> T4 SEAM: Task 4 replaces this block with the real synchronous
    // git add -A / commit -F pr/commit_message.md / push -u origin
    // <branch> + `gh pr list --head <branch> --state all` adopt +
    // `gh pr create --body-file <composed>` (D3 step 2/3, D4 steps
    // 1-4). Task 3 returns a deterministic placeholder so the persist
    // path + tests run end-to-end without git/gh. The placeholder uses
    // `repo`/`default_branch`/`branch_name` so they are not "unused" and
    // the seam's real call site is obvious.
    let (pr_number, pr_url) = {
        let _ = (repo, default_branch, &branch_name);
        (
            "0".to_string(),
            "https://github.com/Ciscodefran/overmind/pull/0".to_string(),
        )
    };
```

with:

```rust
    // ---- D4 step 1: git add -A in the lane worktree ----
    // The #47 per-worktree core.excludesFile auto-excludes .overmind/;
    // NEVER stage it explicitly; assert via `git status --porcelain`,
    // never `git check-ignore` (git 2.43 ignores per-worktree
    // core.excludesFile for check-ignore).
    let wt = std::path::Path::new(&persisted_wt);
    run_git(wt, &["add", "-A"]).context("git add -A in the lane worktree")?;

    // ---- D4 step 2: commit ONLY if there is something to commit ----
    // Idempotent re-run: empty tracked porcelain AND a prior overmind
    // commit on the branch -> SKIP the commit. Empty change set with NO
    // prior commit -> defensive Err (a reviewable job MUST have a change
    // set; #49 final-check (e) guaranteed it).
    //
    // `lane_commits` = commits the lane added above `default_branch`
    // (two-dot range). In the fixture: main..HEAD is 0 before the
    // overmind commit and 1 after. In production it counts only the
    // lane's own commits above the default-branch fork point. An
    // unresolvable `default_branch` ref resolves to 0 -> loud defensive
    // Err (fail-closed, the safe direction).
    let porcelain = run_git(wt, &["status", "--porcelain"])
        .context("git status --porcelain in the lane worktree")?;
    let tracked_dirty = !porcelain.trim().is_empty();
    let lane_commits: u64 = run_git(
        wt,
        &["rev-list", "--count", &format!("{default_branch}..HEAD")],
    )
    .ok()
    .and_then(|s| s.trim().parse().ok())
    .unwrap_or(0);
    if tracked_dirty {
        let msg_file = wt.join(&artifact_dir).join("pr").join("commit_message.md");
        anyhow::ensure!(
            msg_file.is_file(),
            "the PR draft commit message {} is missing (the #48 \
             execute stage must have written it)",
            msg_file.display()
        );
        run_git(wt, &["commit", "-F", msg_file.to_str().unwrap()])
            .context("git commit -F pr/commit_message.md")?;
    } else {
        anyhow::ensure!(
            lane_commits > 0,
            "the lane worktree has an empty change set and no prior \
             overmind commit — a reviewable job must have a change set \
             (defensive; #49 final-check (e) guaranteed it)"
        );
        // Empty + a prior commit exists -> idempotent re-run, skip.
    }

    // ---- D4 step 3: push -u origin <branch> (idempotent) ----
    // "Everything up-to-date" on a re-push is success (run_git treats a
    // zero exit as Ok; git prints that to stderr on a no-op push).
    run_git(
        wt,
        &["push", "-u", "origin", &branch_name],
    )
    .with_context(|| format!("git push -u origin {branch_name}"))?;

    // ---- D3 step 2: gh-authoritative adopt (partial-failure recovery)
    // The remote branch now exists; if a PR for it already exists on
    // GitHub (a prior run crashed after create but before persisting)
    // ADOPT it — persist + Workpad pr_opened + return AlreadyOpen, NEVER
    // a second `gh pr create`. This is the second AC6 layer.
    let list_out = run_gh(
        wt,
        &[
            "pr",
            "list",
            "--head",
            &branch_name,
            "--state",
            "all",
            "--json",
            "number,url",
        ],
    )
    .context("gh pr list --head for duplicate detection")?;
    if let Some((n, u)) = first_pr_from_list(&list_out) {
        persist_pr_opened(state, store, &job.job_id, issue_number, &n, &u).await?;
        return Ok(PrOutcome::AlreadyOpen { number: n, url: u });
    }

    // ---- D3 step 3 + D4 step 4: compose the body + gh pr create ----
    let issue_title = run_gh(
        wt,
        &[
            "issue",
            "view",
            &issue_number.to_string(),
            "--json",
            "title",
            "-q",
            ".title",
        ],
    )
    .ok()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| {
        std::fs::read_to_string(wt.join(&artifact_dir).join("pr").join("title.md"))
            .unwrap_or_else(|_| format!("Issue {issue_number}"))
            .trim()
            .to_string()
    });
    let pr_body_prose = std::fs::read_to_string(
        wt.join(&artifact_dir).join("pr").join("body.md"),
    )
    .unwrap_or_default();
    let diffstat = run_git(wt, &["show", "--stat", "HEAD"])
        .unwrap_or_else(|_| "(diffstat unavailable)".to_string());
    let representative_path = {
        let candidate = format!("scripts/test/slice{issue_number}_e2e.sh");
        if wt.join(&candidate).is_file() {
            format!("OVERMIND_E2E=1 bash {candidate}")
        } else {
            "issue → reviewable-PR pipeline (claim → run-lane → execute \
             → verify → open-pr)"
                .to_string()
        }
    };
    let title_text = std::fs::read_to_string(wt.join(&artifact_dir).join("pr").join("title.md"))
        .ok()
        .and_then(|s| {
            s.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(|l| l.to_string())
        })
        .unwrap_or_else(|| format!("Issue {issue_number}"));
    let body = compose_pr_body(&PrBodyInputs {
        issue: IssueMeta {
            number: issue_number,
            title: issue_title,
        },
        plan: plan.clone(),
        execute: execute.clone(),
        verify: verify.clone(),
        job: &job,
        pr_body_prose,
        diffstat,
        artifact_dir: artifact_dir.clone(),
        final_workpad_state: "pr_opened".to_string(),
        reason_code: "none".to_string(),
        representative_path,
        now_rfc3339: now(),
    });
    let body_file = tempfile::Builder::new()
        .prefix("overmind-pr-body-")
        .suffix(".md")
        .tempfile()
        .context("creating the PR body temp file")?;
    std::fs::write(body_file.path(), &body).context("writing the PR body temp file")?;
    let create_out = run_gh(
        wt,
        &[
            "pr",
            "create",
            "--title",
            &title_text,
            "--body-file",
            body_file.path().to_str().unwrap(),
            "--head",
            &branch_name,
            "--base",
            default_branch,
        ],
    )
    .context("gh pr create")?;
    let pr_url = create_out
        .lines()
        .rev()
        .find(|l| l.contains("github.com"))
        .map(|s| s.trim().to_string())
        .with_context(|| format!("gh pr create returned no PR URL: {create_out}"))?;
    let pr_number = pr_url
        .rsplit('/')
        .next()
        .unwrap_or("0")
        .to_string();
    let _ = repo; // repo is the slug for context only (D3 branch is the key)
    let (pr_number, pr_url) = (pr_number, pr_url);
```

- [ ] **Step 2: Add the synchronous git/gh helpers**

In `crates/master/src/pr_lifecycle.rs`, immediately AFTER the `fn now() -> String { … }` helper (anchor by `chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)\n}`) and BEFORE `fn read_stage(`, insert:

```rust
/// Run a synchronous `git -C <wt> <args>` (the `final_transition_check`
/// precedent — Phase 2a; NO container, NO async). Returns stdout on a
/// zero exit; a non-zero exit is an `Err` with stderr (a no-op push
/// prints "Everything up-to-date" to stderr but still exits 0 — that is
/// success, idempotent re-run, D4 step 3).
fn run_git(wt: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(wt)
        .args(args)
        .output()
        .with_context(|| format!("spawning git {args:?}"))?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Run a synchronous `gh <args>` with `current_dir(wt)` (so `gh`
/// resolves the repo from the lane worktree's `origin`). Returns stdout
/// on a zero exit; a non-zero exit is an `Err` with stderr.
fn run_gh(wt: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("gh")
        .args(args)
        .current_dir(wt)
        .output()
        .with_context(|| format!("spawning gh {args:?}"))?;
    anyhow::ensure!(
        out.status.success(),
        "gh {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Parse the first `{number,url}` PR object from `gh pr list --json
/// number,url` output (a JSON array). `None` when the array is empty /
/// unparseable (no existing PR). Pure.
fn first_pr_from_list(json: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    let arr = v.as_array()?;
    let first = arr.first()?;
    let number = first.get("number")?;
    let number = number
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| number.as_str().map(|s| s.to_string()))?;
    let url = first.get("url")?.as_str()?.to_string();
    Some((number, url))
}
```

- [ ] **Step 3: Upgrade the test harness for concurrency safety + mutate the two Task-3 tests in place + add the 6 net-new Task-4 tests**

In `crates/master/src/pr_lifecycle.rs`, inside `mod pr_lifecycle_tests`:

> **Execution-discovered concurrency fix (see "Execution-discovered plan defect" section):** Before mutating or inserting tests, upgrade the `run_open_pr` helper to be concurrency-safe. The original `run_open_pr` restored `PATH` but left `OVERMIND_GH_LOG` and shim-control vars (`OVERMIND_PR_EXISTS`, `OVERMIND_PR_BODY_OUT`) set globally — once the T4 seam spawns the real PATH-shim `gh`, parallel `cargo test` threads race on the global process env, causing consistent test failures. Fix: (1) add `static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());` immediately before the helpers, (2) introduce `async fn run_open_pr_env(state, store, wt, bin, gh_log, extra_env: &[(&str, Option<&str>)])` that acquires the lock, snapshots+sets PATH/OVERMIND_GH_LOG/each extra_env var, runs `open_pr`, then restores all (extras in reverse order), (3) make `run_open_pr` a thin wrapper: `run_open_pr_env(state, store, wt, bin, gh_log, &[]).await`. The Task-3 `run_open_pr` code block (plan Step 1) has already been synced to this corrected form. The 3 test bodies below that set shim-control vars now use the `extra_env` parameter instead of global `std::env::set_var`/`remove_var`.

(a) Locate `async fn open_pr_fresh_creates_and_persists_pr_opened()` by content. REPLACE the `match out { PrOutcome::Opened { number, url } => { … } other => panic!(…) }` block (the part asserting a non-empty number / github url) with the post-T4 assertion (anchor by `assert!(!number.is_empty(), "a PR number");`):

```rust
        match out {
            PrOutcome::Opened { number, url } => {
                // The PATH-shim `gh pr create` returns PR #777.
                assert_eq!(number, "777", "the created PR number from the gh shim");
                assert_eq!(
                    url, "https://github.com/Ciscodefran/overmind/pull/777",
                    "the created PR url from the gh shim"
                );
            }
            other => panic!("expected Opened, got {other:?}"),
        }
        // A real `gh pr create` was invoked, with --body-file.
        let log = std::fs::read_to_string(&gh_log).unwrap();
        assert!(log.contains("pr create"), "gh pr create invoked: {log}");
        assert!(log.contains("--body-file"), "used --body-file: {log}");
        assert!(log.contains("--head overmind/issue-50"), "explicit --head: {log}");
        assert!(log.contains("--base main"), "explicit --base: {log}");
        // A real commit landed (HEAD advanced past the single seed).
        let commits = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "rev-list", "--count", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(
            commits.trim().parse::<u64>().unwrap() >= 2,
            "an overmind commit landed on top of the seed: {commits}"
        );
```

(b) Locate `async fn open_pr_idempotent_when_pr_number_already_persisted()` by content. REPLACE its body's final assertion block (anchor by `assert_eq!(row.state, "pr_opened", "still pr_opened after re-run");`) with:

```rust
        assert_eq!(row.state, "pr_opened", "still pr_opened after re-run");
        // Exactly ONE `gh pr create` across BOTH runs (the 2nd run hit
        // the durable short-circuit — D3 step 1 — and never created).
        let log = std::fs::read_to_string(&gh_log).unwrap();
        let creates = log.matches("pr create").count();
        assert_eq!(creates, 1, "exactly one gh pr create across two runs: {log}");
```

(c) Insert these 6 NET-NEW tests immediately before `mod pr_lifecycle_tests`' closing `}` (after `open_pr_missing_worktree_dir_is_an_error`):

```rust
    #[tokio::test]
    async fn open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second() {
        // D3 step 2 (AC6 layer 2): pr_number NOT persisted (a prior run
        // crashed after create) but `gh pr list --head` returns a PR ->
        // ADOPT it, persist, Workpad pr_opened, NEVER a 2nd create.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let out = run_open_pr_env(
            &state,
            &store,
            &wt,
            &bin,
            &gh_log,
            &[("OVERMIND_PR_EXISTS", Some("1"))],
        )
        .await;
        let out = out.expect("adopt is success");
        assert_eq!(
            out,
            PrOutcome::AlreadyOpen {
                number: "424".into(),
                url: "https://github.com/Ciscodefran/overmind/pull/424".into()
            },
            "adopted the existing PR #424 from gh pr list"
        );
        let log = std::fs::read_to_string(&gh_log).unwrap();
        assert!(log.contains("pr list"), "gh pr list ran: {log}");
        assert!(
            !log.contains("pr create"),
            "adopt path NEVER runs gh pr create: {log}"
        );
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened");
        assert_eq!(row.pr_number.as_deref(), Some("424"));
        assert_eq!(
            row.pr_url.as_deref(),
            Some("https://github.com/Ciscodefran/overmind/pull/424")
        );
        let wp = store.find(50).await.unwrap().unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap();
        assert_eq!(v["state"], "pr_opened");
    }

    #[tokio::test]
    async fn open_pr_commits_using_the_draft_commit_message_and_pushes() {
        // D4 steps 1-3: git add -A excludes .overmind (per-worktree
        // exclude), commits with pr/commit_message.md, pushes to the
        // offline bare remote (origin now has the branch).
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("open ok");
        // The commit's subject is the draft commit message's first line.
        let subj = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "log", "-1", "--pretty=%s"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(
            subj.contains("Issue 50: execute — worktree change + draft PR artifacts"),
            "commit used pr/commit_message.md: {subj}"
        );
        // .overmind/ is NOT in the commit (per-worktree exclude).
        let files = String::from_utf8(
            Command::new("git")
                .args([
                    "-C",
                    wt.to_str().unwrap(),
                    "show",
                    "--name-only",
                    "--pretty=format:",
                    "HEAD",
                ])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(files.contains("tracked.txt"), "tracked change committed: {files}");
        assert!(
            !files.contains(".overmind"),
            "the artifact dir is NOT committed: {files}"
        );
        // The branch was pushed to the offline bare remote.
        let remote_branches = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "branch", "-r"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(
            remote_branches.contains("origin/overmind/issue-50"),
            "branch pushed to origin: {remote_branches}"
        );
    }

    #[tokio::test]
    async fn open_pr_re_run_after_create_skips_the_commit_and_does_not_create_again() {
        // D4 step 2 idempotency + D3 step 2 adopt (partial-failure
        // recovery): exercises the D4 empty-porcelain SKIP branch + the
        // gh-list adopt path in a single realistic scenario.
        //
        // Scenario: first run succeeds (commit + push + pr create +
        // persist). Then a simulated crash-after-create-before-persist
        // clears durable pr_number/pr_url (-> None) and resets state ->
        // "reviewable". The second run must therefore BYPASS the D3
        // step-1 short-circuit (pr_number None) AND the reviewable
        // precondition (state == reviewable again), reach D4 step 2 with
        // an EMPTY porcelain (nothing new to stage), find the existing PR
        // via gh pr list (gh shim OVERMIND_PR_EXISTS=1), and return
        // AlreadyOpen WITHOUT creating a second commit or a second PR.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;

        // ---- Step 1: first run -> real commit + push + gh pr create + persist ----
        run_open_pr(&state, &store, &wt, &bin, &gh_log)
            .await
            .expect("first open succeeds");

        // ---- Step 2: simulate crash-after-create-before-persist ----
        // Durably clear pr_number/pr_url (-> None) via a FULL
        // set_job_runtime rebuild, carrying all other fields forward.
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        let rt = crate::state::RuntimeFields {
            worktree_path: row.worktree_path.clone(),
            container_id: row.container_id.clone(),
            stage_output_path: row.stage_output_path.clone(),
            branch_name: row.branch_name.clone(),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: Some(now()),
        };
        state.set_job_runtime("job-50", &rt).await.unwrap();
        // Reset durable state -> "reviewable" so neither the D3-step-1
        // short-circuit (pr_number None now) NOR the reviewable
        // precondition Err fires on the 2nd run.
        state
            .set_job_state("job-50", "reviewable", "verify", &now())
            .await
            .unwrap();

        // Capture commit count BEFORE the 2nd run.
        let commits_before = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "rev-list", "--count", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap();

        // ---- Step 3: second run with OVERMIND_PR_EXISTS=1 ----
        // The gh shim's `pr list --head` returns the existing PR #424 so
        // the adopt path fires; gh pr create must NOT be called again.
        let second = run_open_pr_env(
            &state,
            &store,
            &wt,
            &bin,
            &gh_log,
            &[("OVERMIND_PR_EXISTS", Some("1"))],
        )
        .await
        .expect("second run (adopt) is success");

        // ---- Assertions ----
        // D3 step 2 adopt: AlreadyOpen with the adopted PR's number/url.
        assert_eq!(
            second,
            PrOutcome::AlreadyOpen {
                number: "424".into(),
                url: "https://github.com/Ciscodefran/overmind/pull/424".into()
            },
            "2nd run adopts via gh pr list, got {second:?}"
        );

        // D4 else skip branch ran: commit count is UNCHANGED (empty
        // porcelain + lane_commits > 0 -> no new commit).
        let commits_after = String::from_utf8(
            Command::new("git")
                .args(["-C", wt.to_str().unwrap(), "rev-list", "--count", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap();
        assert_eq!(
            commits_before, commits_after,
            "D4 else skip: no second commit on the 2nd run"
        );

        // Exactly ONE gh pr create across BOTH runs.
        let log = std::fs::read_to_string(&gh_log).unwrap();
        let creates = log.matches("pr create").count();
        assert_eq!(
            creates, 1,
            "exactly one gh pr create across both runs (adopt not create): {log}"
        );

        // Durable state = pr_opened after the adopt.
        let row2 = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row2.state, "pr_opened", "state -> pr_opened after adopt");
    }

    #[test]
    fn first_pr_from_list_parses_a_present_pr_and_tolerates_empty() {
        assert_eq!(first_pr_from_list("[]"), None, "empty list -> None");
        assert_eq!(first_pr_from_list("not json"), None, "garbage -> None");
        assert_eq!(
            first_pr_from_list(
                "[{\"number\":424,\"url\":\"https://github.com/o/r/pull/424\"}]"
            ),
            Some(("424".to_string(), "https://github.com/o/r/pull/424".to_string())),
            "numeric number"
        );
        assert_eq!(
            first_pr_from_list(
                "[{\"number\":\"77\",\"url\":\"https://x/pull/77\"}]"
            ),
            Some(("77".to_string(), "https://x/pull/77".to_string())),
            "string number tolerated"
        );
    }

    #[tokio::test]
    async fn open_pr_body_file_contains_all_eight_sections() {
        // The composed body written to --body-file has the 8 frozen
        // sections (the integration-side AC3 pin; compose_pr_body is
        // unit-pinned in Task 2). Capture the body via a gh shim that
        // copies --body-file aside.
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture("").await;
        let saved = bin.path().join("captured_body.md");
        // Re-point the gh shim's `pr create` arm to also copy the body.
        let gh = bin.path().join("gh");
        let mut s = std::fs::read_to_string(&gh).unwrap();
        s = s.replace(
            "if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi",
            "if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then for ((k=1;k<=$#;k++)); do if [[ \"${!k}\" == \"--body-file\" ]]; then n=$((k+1)); cp \"${!n}\" \"$OVERMIND_PR_BODY_OUT\"; fi; done; echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi",
        );
        std::fs::write(&gh, s).unwrap();
        run_open_pr_env(
            &state,
            &store,
            &wt,
            &bin,
            &gh_log,
            &[("OVERMIND_PR_BODY_OUT", Some(saved.to_str().unwrap()))],
        )
        .await
        .expect("open ok");
        let body = std::fs::read_to_string(&saved).expect("body captured");
        for h in [
            "## Issue",
            "## Plan",
            "## Changes",
            "## Verification",
            "## Smoke Test",
            "## Risk",
            "## Follow-ups",
            "## Overmind Evidence",
        ] {
            assert!(body.contains(h), "PR body missing {h}: {body}");
        }
        assert!(body.contains("Closes #50"), "issue linkage in the real body");
        assert!(
            body.contains("- issue number: 50"),
            "Smoke Test minimum field present in the real body"
        );
    }

    #[tokio::test]
    async fn open_pr_non_blocking_follow_up_continues_to_pr_and_links_it() {
        // D6 (c): a NON-blocking follow-up does NOT block; the PR is
        // created and the follow-up is rendered in `## Follow-ups`.
        let nb = "{\"kind\":\"non_blocking\",\"title\":\"Add metrics\",\"body\":\"later\",\"labels\":[\"enhancement\"],\"blocks_current_job\":false}";
        let (state, store, wt, _d, _b, bin, gh_log) = pr_fixture(nb).await;
        let saved = bin.path().join("captured_body2.md");
        let gh = bin.path().join("gh");
        let mut s = std::fs::read_to_string(&gh).unwrap();
        s = s.replace(
            "if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi",
            "if [[ \"${1:-}\" == \"pr\" && \"${2:-}\" == \"create\" ]]; then for ((k=1;k<=$#;k++)); do if [[ \"${!k}\" == \"--body-file\" ]]; then n=$((k+1)); cp \"${!n}\" \"$OVERMIND_PR_BODY_OUT\"; fi; done; echo 'https://github.com/Ciscodefran/overmind/pull/777'; exit 0; fi",
        );
        std::fs::write(&gh, s).unwrap();
        let out = run_open_pr_env(
            &state,
            &store,
            &wt,
            &bin,
            &gh_log,
            &[("OVERMIND_PR_BODY_OUT", Some(saved.to_str().unwrap()))],
        )
        .await
        .expect("non-blocking continues to PR");
        assert!(matches!(out, PrOutcome::Opened { .. }), "got {out:?}");
        let body = std::fs::read_to_string(&saved).unwrap();
        assert!(
            body.contains("- [non_blocking] Add metrics — later (labels: enhancement)"),
            "non-blocking follow-up linked in the PR body: {body}"
        );
        let row = state.find_job_by_issue(50).await.unwrap().unwrap();
        assert_eq!(row.state, "pr_opened", "non-blocking -> PR opened, not blocked");
    }
```

- [ ] **Step 4: Run the `open_pr` tests to verify they pass**

Run: `cargo test -p overmind --lib pr_lifecycle::pr_lifecycle_tests 2>&1 | tail -12`
Expected: PASS — all **29** `pr_lifecycle_tests` green (14 Task-2 + 9 Task-3 [1 `write_pr_workpad` helper + 8 `open_pr`; 2 of the `open_pr` mutated in place — still 9] + 6 net-new Task-4: `open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second`, `open_pr_commits_using_the_draft_commit_message_and_pushes`, `open_pr_re_run_after_create_skips_the_commit_and_does_not_create_again`, `first_pr_from_list_parses_a_present_pr_and_tolerates_empty`, `open_pr_body_file_contains_all_eight_sections`, `open_pr_non_blocking_follow_up_continues_to_pr_and_links_it`).

- [ ] **Step 5: Prove the merged suites + `heartbeat_db` are UNCHANGED-green**

Run: `cargo test -p overmind --lib plan_gate 2>&1 | tail -6 && cargo test -p overmind --test heartbeat_db 2>&1 | tail -4`
Expected: PASS — every merged `plan_gate` test green UNCHANGED (`crates/master/src/plan_gate.rs` is touched ZERO bytes by #50 — the Workpad write goes through the PUBLIC `workpad` seam, D1); `heartbeat_db` `version == 3` green (D7).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace > /tmp/t50.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t50.txt | tail -1; grep '^test result:' /tmp/t50.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `453 passed, 1 ignored` — **447 + 6 = 453** (the 6 net-new Task-4 tests; the 2 mutated Task-3 tests are edited not added; every existing test still passes).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/pr_lifecycle.rs
git commit -m "$(cat <<'EOF'
Issue 50: pr_lifecycle — real git commit/push + gh pr create + gh pr list adopt (D3/D4)

Fill the T4 seam with the real synchronous std::process::Command git/gh
(the final_transition_check precedent, D10): git add -A (the #47
per-worktree core.excludesFile auto-excludes .overmind/ — asserted via
git status --porcelain, never check-ignore); commit -F
pr/commit_message.md ONLY when tracked-dirty (idempotent re-run skips
when empty + a prior overmind commit exists; empty + no prior commit is
a defensive Err); push -u origin <branch> (idempotent); `gh pr list
--head <branch> --state all` -> ADOPT an existing PR (D3 step 2, the
partial-failure recovery, the 2nd AC6 layer — persist + Workpad
pr_opened + AlreadyOpen, NEVER a 2nd create); else compose the body
FRESH (compose_pr_body) -> `gh pr create --title <pr/title.md>
--body-file <tmp> --head <branch> --base <default_branch>`. run_git/
run_gh/first_pr_from_list helpers. Mutated 2 Task-3 tests in place
(real #777 create / exactly-one-create idempotency) + 6 net-new
(gh-list adopt never 2nd create; commit-msg + .overmind exclusion +
push; idempotent no-2nd-commit; first_pr_from_list parsing; body-file
has all 8 sections; non-blocking follow-up continues + links). No
plan_gate.rs change; heartbeat_db version==3 green (D7).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: CLI `open-pr-issue` verb (D2) — gh-before-runtime, mirrors `run_verify_issue` byte-for-byte in scaffolding

Add `Commands::OpenPrIssue { issue_number, repo_path }` + the match arm + `run_open_pr_issue`, mirroring `run_verify_issue`'s scaffolding byte-for-byte and adding the NEW reviewable precondition exit-2 check (D2/D11). Covered by the orchestration tests (Tasks 3/4) + the opt-in `slice50_e2e.sh` (Task 6) — no new unit test here (mirrors #49 where the CLI handler is covered by `orchestration_tests` + the smoke).

**Files:**
- Modify: `crates/master/src/main.rs`

> **Anchor every edit by content — line numbers WILL have drifted across #46–#49.** `run_verify_issue` is the LAST fn in `main.rs` (the file ends with its closing `}` then EOF). The `Commands` enum's last variant is `VerifyIssue { issue_number, repo_path }` (preceded by its doc-comment). The match's last arm is `Some(Commands::VerifyIssue { issue_number, repo_path }) => run_verify_issue(&cli.config, issue_number, &repo_path),` immediately followed by the match's closing `}` and the function's closing `}`. `repo_default_branch`/`init_tracing`/all other variants/arms/handlers are byte-UNCHANGED.

- [ ] **Step 1: Add the `OpenPrIssue` subcommand variant**

In `crates/master/src/main.rs`, locate the `Commands` enum's last variant `VerifyIssue { … }` by content — it ends with its closing `},` immediately before the enum's closing `}`. Immediately AFTER that `VerifyIssue { … },` closing brace+comma and BEFORE the enum's closing `}`, insert:

```rust
    /// Phase 2a PR Lifecycle: open (or adopt) the GitHub PR for a
    /// previously-`reviewable` issue. A prior `claim-issue` +
    /// `run-lane` + `execute-issue` + `verify-issue` must have left the
    /// durable job `reviewable` with the persisted lane worktree
    /// carrying the execute change set + the #48 PR Draft Artifacts +
    /// schema-valid execute.json/verify.json. The master commits the
    /// change set (using pr/commit_message.md), pushes the lane branch,
    /// composes the PR body FRESH from the stage outputs (the 8 frozen
    /// sections), runs `gh pr create` (or adopts an existing PR — never
    /// a second one), persists pr_number/pr_url, and transitions the
    /// Workpad to `pr_opened`. A blocking follow-up in a stage output
    /// holds the parent `blocked` and opens NO PR (DEFENSIVE — the
    /// verify gate already filtered verify.json). It creates NO
    /// follow-up GitHub issues (that stays #43).
    OpenPrIssue {
        /// Issue number whose `reviewable` job to open the PR for.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md (used to
        /// resolve the GitHub repo/branch; the PR lifecycle runs in the
        /// persisted lane worktree from the prior `run-lane`).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

- [ ] **Step 2: Add the match arm**

In `crates/master/src/main.rs`, locate the match's last arm by content — `Some(Commands::VerifyIssue {` … `}) => run_verify_issue(&cli.config, issue_number, &repo_path),`. Immediately AFTER that arm (it is the last arm before the match's closing `}`), insert:

```rust
        Some(Commands::OpenPrIssue {
            issue_number,
            repo_path,
        }) => run_open_pr_issue(&cli.config, issue_number, &repo_path),
```

- [ ] **Step 3: Add the `run_open_pr_issue` handler**

In `crates/master/src/main.rs`, at END OF FILE (immediately AFTER `run_verify_issue`'s closing `}` — `run_verify_issue` is the last fn; anchor by its final `    })\n}` and append after it), insert (this is `run_verify_issue` transcribed verbatim with `verify`→`open_pr`, plus the NEW reviewable precondition exit-2 check gated on `&& job.pr_number.is_none()` (D11/D3 reconciliation — see WHY comment in code; a bare `state != "reviewable"` would preempt `open_pr`'s D3-step-1 idempotent short-circuit on a `pr_opened` job) and the three-outcome stdout):

```rust

fn run_open_pr_issue(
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
    // shells out to `gh` (blocking), mirroring run_verify_issue.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the resolved slug + default branch (no second `gh repo
    // view`); both shell out to `gh` (blocking), mirroring
    // run_verify_issue.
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
        // never a silent proceed). pr_lifecycle::open_pr re-asserts all
        // three itself (loud Err); this gives a clear, early, distinct
        // exit-2 message for each missing precondition (mirrors
        // verify-issue, plus the NEW reviewable check — D2/D11).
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
        // D11 / D3 reconciliation: this mirrors `open_pr`'s D3-step-1
        // durable short-circuit, which precedes its own internal
        // `reviewable` `ensure!`. An idempotent re-run on an
        // already-opened job has durable `state == "pr_opened"` (not
        // `"reviewable"`), so a bare `state != "reviewable"` exit-2
        // would wrongly block the idempotent `already_open`.
        // `pr_number`/`pr_url` are set atomically by `persist_pr_opened`
        // (one `set_job_runtime` rebuild before the `pr_opened`
        // `set_job_state`), so `pr_number.is_none()` correctly
        // distinguishes the fresh path (still exit 2 "verify-issue
        // first" for a genuine not-reviewable job with no PR) from the
        // idempotent path (defer to `open_pr`'s D3-step-1 short-circuit,
        // which returns `already_open`).
        if job.state != "reviewable" && job.pr_number.is_none() {
            let _ = writeln!(
                io::stderr(),
                "error: issue {issue_number} is not reviewable (state: {}); run `verify-issue {issue_number}` first",
                job.state
            );
            return ExitCode::from(2);
        }
        // The PR lifecycle runs INSIDE the persisted lane worktree (the
        // prior run-lane created it + the per-worktree exclude; the
        // prior execute-issue staged the change set + pr drafts +
        // execute.json; the prior verify-issue marked it reviewable).
        let worktree = std::path::PathBuf::from(
            job.worktree_path.expect("checked Some above"),
        );
        match overmind::pr_lifecycle::open_pr(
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
                use overmind::pr_lifecycle::PrOutcome;
                match outcome {
                    PrOutcome::Opened { number, url } => println!(
                        "open-pr-issue {issue_number}: pr_opened (#{number} {url}) (lane worktree; see Overmind Workpad)"
                    ),
                    PrOutcome::AlreadyOpen { number, url } => println!(
                        "open-pr-issue {issue_number}: already_open (#{number} {url}) (lane worktree; see Overmind Workpad)"
                    ),
                    PrOutcome::BlockedByFollowUp(code) => println!(
                        "open-pr-issue {issue_number}: blocked ({}) (lane worktree; see Overmind Workpad)",
                        code.as_str()
                    ),
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: open-pr-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}
```

(`overmind::pr_lifecycle::open_pr`, `PrOutcome`, `ReasonCode::as_str()` are all public from Tasks 2–4; `use overmind::pr_lifecycle::PrOutcome;` is a local `use` inside the `Ok` arm, mirroring how `run_verify_issue` references `overmind::plan_gate::GateOutcome` by path. `repo_default_branch`/`init_tracing`/`GhWorkpadStore::from_repo_path`/`.slug()`/the current-thread tokio/`StateStore::open`/the exit-code table are reused verbatim from `run_verify_issue` with NO change to those.)

- [ ] **Step 4: Confirm it compiles + the CLI verb is wired**

Run: `cargo build -p overmind 2>&1 | tail -5 && ./target/debug/overmind open-pr-issue --help 2>&1 | tail -8`
Expected: builds clean; `open-pr-issue --help` prints the new subcommand's help (the doc-comment + `<issue-number>` arg + `--repo-path`), proving the verb is wired into clap.

- [ ] **Step 5: Prove the merged suites + `heartbeat_db` are UNCHANGED-green**

Run: `cargo test -p overmind --lib plan_gate 2>&1 | tail -6 && cargo test -p overmind --test heartbeat_db 2>&1 | tail -4`
Expected: PASS — every merged `plan_gate` test green UNCHANGED; `heartbeat_db` `version == 3` green (D7). The new CLI handler is a pure addition (no existing handler/variant/arm touched).

- [ ] **Step 6: Full suite still green**

Run: `cargo test --workspace > /tmp/t50.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t50.txt | tail -1; grep '^test result:' /tmp/t50.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `453 passed, 1 ignored` — **453 + 0 = 453** (the CLI handler adds NO unit test; it is covered by the Task-3/4 `pr_lifecycle_tests` + the opt-in `slice50_e2e.sh` in Task 6 — exactly the #49 precedent where `run_verify_issue` carries no extra unit test).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 50: cli — open-pr-issue verb (gh-before-runtime, mirrors run_verify_issue)

Commands::OpenPrIssue { issue_number, repo_path } (after VerifyIssue) +
the match arm + run_open_pr_issue, mirroring run_verify_issue's
scaffolding byte-for-byte: config-load -> exit 2; gh-before-runtime
GhWorkpadStore::from_repo_path + slug + repo_default_branch resolved
BEFORE the current-thread tokio runtime; StateStore::open; presence
checks -> exit 2 (no claimed job: claim-issue; no lane worktree:
run-lane) PLUS the NEW reviewable precondition -> exit 2 (not
reviewable: verify-issue first, names the actual state — D2/D11); call
pr_lifecycle::open_pr; Ok prints one of pr_opened/already_open/blocked
(...) loud and exits 0; infra Err -> exit 1. repo_default_branch /
init_tracing / every other variant/arm/handler byte-UNCHANGED. No new
unit test (covered by pr_lifecycle_tests + the opt-in slice50 smoke —
the #49 precedent). heartbeat_db version==3 green (D7).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: e2e functional smoke, fmt/clippy/full-suite gates, Self-Review, clean tree, PR

Add the opt-in end-to-end smoke (the slice's own functional smoke evidence: claim-issue → run-lane → execute-issue → verify-issue → open-pr-issue; stage outputs compose into a reviewable 8-section PR body; a duplicate-PR attempt is detected and prevented; a blocking follow-up holds the parent `blocked` with NO PR; the precondition exits 2). Run all gates, the Self-Review pass, confirm a clean tree, and (controller-gated) open the PR. The smoke INVERTS the #48/#49 assertion: `gh pr create` IS in `$OVERMIND_GH_LOG`.

**Files:**
- Create: `scripts/test/slice50_e2e.sh`

- [ ] **Step 1: Create the opt-in e2e smoke**

Create `scripts/test/slice50_e2e.sh` (mirror `slice49_e2e.sh` idioms exactly; the fake `gh` now ALSO handles `gh pr create`/`gh pr list --head`/`gh issue view --json title`; mark it executable in the commit):

```bash
#!/usr/bin/env bash
# Issue 50 functional smoke: the master-owned PR Lifecycle end to end.
# `claim-issue` then `run-lane` then `execute-issue` then `verify-issue`
# then `open-pr-issue` for a claimed issue: the lane worktree is reused;
# the master commits the execute change set (using
# pr/commit_message.md), pushes the lane branch to an offline bare
# remote, composes the PR body FRESH from the stage outputs (the 8
# frozen sections + the Smoke Test minimum fields), runs `gh pr create
# --body-file`, persists pr_number/pr_url, and transitions the Workpad
# to `pr_opened` (durable jobs.state=pr_opened). A SECOND open-pr-issue
# detects the duplicate (durable pr_number) and does NOT create a second
# PR (idempotent). A SECOND issue whose verify.json carries a blocking
# follow-up is held `blocked`/blocking_dependency_unresolved with NO PR.
# open-pr-issue BEFORE verify-issue (not reviewable) exits 2. Unlike
# #48/#49 this smoke ASSERTS `gh pr create` IS in $OVERMIND_GH_LOG.
# Workpad + gh I/O is stubbed by a fake `gh` on PATH (no GitHub
# access); `git push` targets an offline bare remote. Opt-in: set
# OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice50_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice50_e2e] $*"; }
fail() { echo "[slice50_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice50_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` -> slug/branch; `issue view --json title` ->
# a title; `pr list --head` -> [] unless OVERMIND_PR_EXISTS=1 then an
# existing PR; `pr create` -> log + emit a PR url, copying --body-file
# aside to $OVERMIND_PR_BODY for assertions; `api` -> persist+serve the
# Workpad. First on PATH. All calls logged to $OVERMIND_GH_LOG.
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
  echo "Master-owned PR lifecycle"; exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "list" ]]; then
  if [[ "${OVERMIND_PR_EXISTS:-0}" == "1" ]]; then
    echo '[{"number":424,"url":"https://github.com/Ciscodefran/overmind/pull/424"}]'
  else
    echo '[]'
  fi
  exit 0
fi
if [[ "${1:-}" == "pr" && "${2:-}" == "create" ]]; then
  for ((k=1;k<=$#;k++)); do
    if [[ "${!k}" == "--body-file" ]]; then n=$((k+1)); cp "${!n}" "$OVERMIND_PR_BODY"; fi
  done
  echo "https://github.com/Ciscodefran/overmind/pull/777"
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
printf 'Issue 50: PR lifecycle' > .overmind/pr/title.md
printf 'This PR implements the master-owned PR lifecycle.\n\nCloses #50.' > .overmind/pr/body.md
printf 'Issue 50: execute — worktree change + draft PR artifacts' > .overmind/pr/commit_message.md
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

# ---------------------------------------------------------------------
# POSITIVE pipeline: issue 50 — stage outputs compose into a reviewable
# 8-section PR; `gh pr create` IS invoked (the #48/#49 inversion).
# ---------------------------------------------------------------------
ISSUE=50
: > "$OVERMIND_WP_FILE"

log "claim-issue $ISSUE"
"$BIN" --config "$CFG" claim-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "claim-issue failed"

# Precondition guard: open-pr-issue BEFORE verify-issue -> exit 2.
set +e
"$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/pre.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "open-pr-issue before run-lane should exit 2, got $RC"
grep -q "run-lane" "$WORK/pre.txt" || fail "expected a clear run-lane-first message"
ok "open-pr-issue before run-lane -> exit 2"

log "run-lane $ISSUE"
"$BIN" --config "$CFG" run-lane "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "run-lane failed"

# open-pr-issue after run-lane but before verify (not reviewable) -> 2.
"$BIN" --config "$CFG" execute-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "execute-issue failed"
set +e
"$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO" 2> "$WORK/pre2.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "open-pr-issue before verify-issue should exit 2, got $RC"
grep -q "not reviewable" "$WORK/pre2.txt" \
  || fail "expected a clear not-reviewable message: $(cat "$WORK/pre2.txt")"
grep -q "verify-issue" "$WORK/pre2.txt" \
  || fail "expected the message to name verify-issue"
ok "open-pr-issue before verify-issue (not reviewable) -> exit 2 with a clear message"

log "verify-issue $ISSUE"
"$BIN" --config "$CFG" verify-issue "$ISSUE" --repo-path "$REPO" >/dev/null \
  || fail "verify-issue failed"

log "open-pr-issue $ISSUE"
OUT="$("$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT" | grep -q "open-pr-issue $ISSUE: pr_opened (#777 https://github.com/Ciscodefran/overmind/pull/777)" \
  || fail "expected open-pr-issue pr_opened (#777 …), got: $OUT"
ok "open-pr-issue -> pr_opened (#777)"

# The #48/#49 INVERSION: `gh pr create` IS in the gh log.
grep -qiE 'gh pr create' "$OVERMIND_GH_LOG" \
  || fail "#50 MUST run gh pr create: $(cat "$OVERMIND_GH_LOG")"
grep -qiE 'gh pr create.*--body-file' "$OVERMIND_GH_LOG" \
  || fail "gh pr create must use --body-file"
grep -qiE 'gh pr create.*--head overmind/issue-50' "$OVERMIND_GH_LOG" \
  || fail "gh pr create must pass --head overmind/issue-50"
grep -qiE 'gh pr create.*--base main' "$OVERMIND_GH_LOG" \
  || fail "gh pr create must pass --base main"
ok "gh pr create IS invoked with --body-file/--head/--base (the #48/#49 inversion)"

# The composed PR body has ALL 8 frozen sections + Smoke Test minimum
# fields (AC3/AC4).
test -s "$OVERMIND_PR_BODY" || fail "PR body file not captured"
for H in "## Issue" "## Plan" "## Changes" "## Verification" "## Smoke Test" "## Risk" "## Follow-ups" "## Overmind Evidence"; do
  grep -qF "$H" "$OVERMIND_PR_BODY" || fail "PR body missing section: $H"
done
grep -qF "Closes #50" "$OVERMIND_PR_BODY" || fail "PR body missing issue linkage Closes #50"
grep -qF -- "- issue number: 50" "$OVERMIND_PR_BODY" || fail "Smoke Test missing issue number"
grep -qF "OVERMIND_WORKFLOW.md@" "$OVERMIND_PR_BODY" || fail "Smoke Test missing workflow ref"
grep -qE "completion status: plan=success execute=success verify=success" "$OVERMIND_PR_BODY" \
  || fail "Smoke Test missing Plan->Execute->Verify completion status"
grep -qF "time-to-PR:" "$OVERMIND_PR_BODY" || fail "Smoke Test missing time-to-PR"
grep -qF "final workpad state: pr_opened" "$OVERMIND_PR_BODY" || fail "Smoke Test missing final workpad state"
grep -qF "pending/blocking reason code: none" "$OVERMIND_PR_BODY" || fail "Smoke Test missing reason code field"
# The 8 headings appear in the FROZEN order.
ORDER="$(grep -oE '^## (Issue|Plan|Changes|Verification|Smoke Test|Risk|Follow-ups|Overmind Evidence)$' "$OVERMIND_PR_BODY" | tr '\n' '|')"
test "$ORDER" = "## Issue|## Plan|## Changes|## Verification|## Smoke Test|## Risk|## Follow-ups|## Overmind Evidence|" \
  || fail "PR body sections out of frozen order: $ORDER"
ok "PR body has all 8 frozen sections in order + the Smoke Test minimum fields"

# The Workpad transitioned to pr_opened (AC2) + durable state/pr_number.
grep -Eq '"state":[[:space:]]*"pr_opened"' "$OVERMIND_WP_FILE" \
  || fail "Workpad not pr_opened: $(cat "$OVERMIND_WP_FILE")"
ok "Workpad transitioned to pr_opened (AC2)"

_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
WT="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}/issue-$ISSUE"
test -d "$WT" || fail "lane worktree not found at $WT"

# A real overmind commit landed (HEAD > the single seed), .overmind/ is
# NOT committed (the #47 per-worktree exclude), branch pushed to origin.
COMMITS="$(git -C "$WT" rev-list --count HEAD)"
test "$COMMITS" -ge 2 || fail "expected an overmind commit on top of the seed; commits=$COMMITS"
git -C "$WT" show --name-only --pretty=format: HEAD | grep -q "src.txt" \
  || fail "tracked change not committed"
git -C "$WT" show --name-only --pretty=format: HEAD | grep -q ".overmind" \
  && fail "the artifact dir leaked into the commit"
git -C "$WORK/remote.git" rev-parse --verify -q "refs/heads/overmind/issue-$ISSUE" >/dev/null \
  || fail "lane branch not pushed to origin"
ok "real commit (pr/commit_message.md) + .overmind excluded + branch pushed"

DB="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, pr_number, pr_url, branch_name, worktree_path FROM jobs WHERE issue_number=50").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DB" | grep -q "pr_opened" || fail "durable state not pr_opened: $DB"
echo "$DB" | grep -q "777" || fail "durable pr_number not persisted: $DB"
echo "$DB" | grep -q "overmind/issue-50" || fail "durable branch_name lost (full-overwrite footgun!): $DB"
test -n "$(echo "$DB" | cut -f5)" || fail "durable worktree_path NULLed (full-overwrite footgun!): $DB"
ok "durable record: state=pr_opened, pr_number/pr_url set, branch+worktree carried forward"

# Idempotent / duplicate-PR detection: a SECOND open-pr-issue must NOT
# create a second PR (durable short-circuit — AC6 layer 1).
CREATES_BEFORE="$(grep -c 'pr create' "$OVERMIND_GH_LOG" || true)"
OUT2="$("$BIN" --config "$CFG" open-pr-issue "$ISSUE" --repo-path "$REPO")"
echo "$OUT2" | grep -q "open-pr-issue $ISSUE: already_open (#777" \
  || fail "second open-pr-issue should be already_open, got: $OUT2"
CREATES_AFTER="$(grep -c 'pr create' "$OVERMIND_GH_LOG" || true)"
test "$CREATES_BEFORE" = "$CREATES_AFTER" \
  || fail "a duplicate PR was created (creates $CREATES_BEFORE -> $CREATES_AFTER)"
ok "duplicate-PR detected: second open-pr-issue is already_open, NO second gh pr create (AC6)"

# ---------------------------------------------------------------------
# NEGATIVE pipeline: issue 88 — verify.json carries a BLOCKING
# follow-up -> held `blocked`/blocking_dependency_unresolved, NO PR.
# ---------------------------------------------------------------------
NEG=88
: > "$OVERMIND_WP_FILE"
cat > "$REPO/.overmind-verify.sh" <<'BADVERIFY'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages .overmind/logs
: >> .overmind/logs/verify.log
cat > .overmind/stages/verify.json <<'J'
{"stage":"verify","status":"success","summary":"validation run","evidence":["verify-command: bash .overmind-verify.sh","log: .overmind/logs/verify.log"],"next_action":"open the PR","follow_up_requests":[{"kind":"non_blocking","title":"placeholder","body":"keeps verify gate green","labels":[],"blocks_current_job":false}],"workpad_update":{},"error":null}
J
BADVERIFY
chmod +x "$REPO/.overmind-verify.sh"
git -C "$REPO" add -A
git -C "$REPO" commit -q -m "neg verify (non-blocking so verify gate proceeds)"

"$BIN" --config "$CFG" claim-issue "$NEG" --repo-path "$REPO" >/dev/null || fail "claim (neg) failed"
"$BIN" --config "$CFG" run-lane "$NEG" --repo-path "$REPO" >/dev/null || fail "run-lane (neg) failed"
"$BIN" --config "$CFG" execute-issue "$NEG" --repo-path "$REPO" >/dev/null || fail "execute (neg) failed"
"$BIN" --config "$CFG" verify-issue "$NEG" --repo-path "$REPO" >/dev/null || fail "verify (neg) failed"
# Now inject a BLOCKING follow-up into the persisted verify.json (the
# DEFENSIVE D6 path: a blocking follow-up the verify gate did not see).
_CDR="$(git -C "$REPO" rev-parse --git-common-dir)"
if [[ "$_CDR" = /* ]]; then COMMON_DIR="$(realpath "$_CDR")"
else COMMON_DIR="$(realpath "$REPO/$_CDR")"; fi
HEX8="$(printf '%s' "$COMMON_DIR" | sha256sum | cut -c1-8)"
NWT="${TMPDIR:-/tmp}/overmind-lanes-${HEX8}/issue-$NEG"
cat > "$NWT/.overmind/stages/verify.json" <<'J'
{"stage":"verify","status":"success","summary":"validation run","evidence":["verify-command: bash .overmind-verify.sh"],"next_action":"open the PR","follow_up_requests":[{"kind":"blocking","title":"ship #99 first","body":"hard dependency","labels":["blocked-by"],"blocks_current_job":true}],"workpad_update":{},"error":null}
J
CREATES_PRE="$(grep -c 'pr create' "$OVERMIND_GH_LOG" || true)"
OUTN="$("$BIN" --config "$CFG" open-pr-issue "$NEG" --repo-path "$REPO")"
echo "$OUTN" | grep -q "open-pr-issue $NEG: blocked (blocking_dependency_unresolved)" \
  || fail "expected open-pr-issue blocked (blocking_dependency_unresolved), got: $OUTN"
CREATES_POST="$(grep -c 'pr create' "$OVERMIND_GH_LOG" || true)"
test "$CREATES_PRE" = "$CREATES_POST" \
  || fail "a blocking follow-up must open NO PR (creates $CREATES_PRE -> $CREATES_POST)"
grep -Eq '"state":[[:space:]]*"blocked"' "$OVERMIND_WP_FILE" \
  || fail "Workpad (neg) not blocked: $(cat "$OVERMIND_WP_FILE")"
grep -Eq '"reason":[[:space:]]*"blocking_dependency_unresolved"' "$OVERMIND_WP_FILE" \
  || fail "Workpad (neg) reason not blocking_dependency_unresolved"
DBN="$(python3 - "$WORK/state.db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
r = c.execute("SELECT state, pr_number FROM jobs WHERE issue_number=88").fetchone()
print("\t".join("" if x is None else str(x) for x in r))
PY
)"
echo "$DBN" | grep -q "blocked" || fail "durable (neg) state must be blocked: $DBN"
test -z "$(echo "$DBN" | cut -f2)" || fail "a blocked job must have NO pr_number: $DBN"
ok "blocking follow-up -> held blocked/blocking_dependency_unresolved, NO PR (D6 defensive)"

# open-pr-issue on an unclaimed issue -> exit 2, clear message.
set +e
"$BIN" --config "$CFG" open-pr-issue 999 --repo-path "$REPO" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed open-pr-issue should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "open-pr-issue on an unclaimed issue -> exit 2 with a clear message"

echo "[slice50_e2e] ALL OK"
```

- [ ] **Step 2: Format, lint, and full test gates (hard gate before the smoke)**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff after the per-task fmt runs (if it rewrote anything it is whitespace-only — commit it in this task's commit); clippy is clean across the whole workspace with `-D warnings`. This is the hard fmt/clippy gate (mirrors #48/#49 Task 7).

Run: `cargo test --workspace > /tmp/t50.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t50.txt | tail -1; grep '^test result:' /tmp/t50.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `453 passed, 1 ignored` — the new `pr_lifecycle_tests` (14 Task-2 + 9 Task-3 + 6 Task-4 = 29) plus the full pre-existing #45+#46+#47+#48+#49 suite (regression preserved at the 424 baseline; arithmetic in Self-Review §5).

- [ ] **Step 3: Run the opt-in functional smoke**

Run: `chmod +x scripts/test/slice50_e2e.sh && OVERMIND_E2E=1 bash scripts/test/slice50_e2e.sh`
Expected: ends with `[slice50_e2e] ALL OK` and exit 0 (open-pr-issue-before-run-lane → exit 2; open-pr-issue-before-verify (not reviewable) → exit 2; the positive pipeline claim→run-lane→execute-issue→verify-issue→open-pr-issue → `pr_opened (#777 …)`, `gh pr create` IS invoked with `--body-file`/`--head`/`--base`, the composed PR body has all 8 frozen sections in order + the Smoke Test minimum fields + `Closes #50`, Workpad `pr_opened`, durable `state=pr_opened`+`pr_number`/`pr_url` set + branch/worktree carried forward, a real commit using `pr/commit_message.md` with `.overmind/` excluded + the branch pushed; the SECOND open-pr-issue → `already_open` with NO second `gh pr create` (AC6); the negative pipeline (a blocking follow-up injected into verify.json) → `blocked (blocking_dependency_unresolved)` with NO PR, Workpad+durable record `blocked`; unclaimed → exit 2). This is the slice's functional smoke evidence (AC7); record the final lines in the PR body.

- [ ] **Step 4: Commit the e2e smoke**

```bash
git add scripts/test/slice50_e2e.sh
git update-index --chmod=+x scripts/test/slice50_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 50: e2e — slice50 functional smoke (master-owned PR lifecycle)

scripts/test/slice50_e2e.sh (opt-in OVERMIND_E2E=1): claim-issue then
run-lane then execute-issue then verify-issue then open-pr-issue.
POSITIVE: the master commits the change set (pr/commit_message.md),
pushes the lane branch to an offline bare remote, composes the PR body
FRESH (the 8 frozen sections in order + the Smoke Test minimum fields +
Closes #50), runs `gh pr create --body-file --head --base` (the
#48/#49 INVERSION — gh pr create IS asserted present), persists
pr_number/pr_url, Workpad -> pr_opened, durable state=pr_opened with
branch/worktree carried forward (the full-overwrite footgun). A SECOND
open-pr-issue is already_open with NO second gh pr create (AC6).
NEGATIVE: a blocking follow-up injected into the persisted verify.json
(the DEFENSIVE D6 path) -> blocked/blocking_dependency_unresolved, NO
PR, Workpad+durable record blocked. open-pr-issue before run-lane and
before verify (not reviewable) both exit 2; unclaimed exits 2. Fake
`gh` persists+serves the Workpad and stubs pr create/list/issue view
(no GitHub access); git push targets an offline bare remote.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 5: Final regression confirmation**

Run: `cargo test --workspace > /tmp/t50.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t50.txt | tail -1; grep '^test result:' /tmp/t50.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting `453 passed, 1 ignored` (the 424 baseline preserved + 29 new tests; arithmetic in Self-Review §5).

- [ ] **Step 6: Self-review pass**

Re-read the `## Self-Review` section below against the diff. Confirm every Issue #50 acceptance criterion (AC1–AC7) maps to a landed task, the 8 frozen PR-body sections (+ ordering + test-pin) and the AC4 Smoke Test minimum fields are all present, the placeholder scan is clean, every referenced #45/#46/#47/#48/#49 symbol is defined in some task or verified in-tree, the type/signature consistency holds (`open_pr` exact D12 signature, `PrOutcome` variants, `compose_pr_body` pure/no-I/O, the FULL 7-field `set_job_runtime` rebuild, free-form `set_job_state` string, `WorkpadState::PrOpened`), and the per-task cumulative test-count arithmetic is internally consistent (starting at 424). Fix any gap before the PR.

- [ ] **Step 7: Confirm a clean tree**

Run: `git status --porcelain`
Expected: empty (everything committed). The lane worktrees the smoke creates live under the system temp dir (`overmind-lanes-*`), NOT inside this repo, and the smoke removes them; the `.overmind/` artifact dir and the `src.txt` modification only ever exist inside those out-of-repo worktrees — they never appear in this repo's `git status`. If anything is uncommitted, it is a missed gate above — resolve and amend the relevant task's commit, do not create a stray commit.

- [ ] **Step 8: Push and open the PR** *(the controller gates whether this step runs)*

**The executor MUST STOP before this step.** Do not push or open the PR until the controller explicitly authorizes Step 8.

```bash
git push -u origin "$(git rev-parse --abbrev-ref HEAD)"
gh pr create --base main --title "Issue 50: Master-owned PR create/update + PR body evidence" --body "$(cat <<'EOF'
Closes #50. Parent #40. Blocked-by #48 (merged) + #49 (merged) — #48
itself blocked-by #46 (merged) + #47 (merged). Preserves #39 umbrella
invariants, the workflow-extensibility decision, and the merged
#45/#46/#47/#48/#49 contracts.

Phase 2a master-owned PR lifecycle + PR body evidence:

- `pr_lifecycle` (NEW module — D1): the PR lifecycle is master-owned
  and is NOT a stage gate (no `GateOutcome`, runs AFTER durable
  `jobs.state=="reviewable"`, no `StageRunner`/`gate_*` reuse). It lives
  in `crates/master/src/pr_lifecycle.rs` (+ `pub mod pr_lifecycle;` in
  lib.rs) to keep the gate family pure (the #47 `lane.rs` precedent).
  `plan_gate.rs`/`gate_*`/`run_*_stage`/`run_*_via_container` are
  byte-UNCHANGED — #50 touches ZERO bytes of
  `crates/master/src/plan_gate.rs` and `lib.rs` gains ONLY the
  `pub mod pr_lifecycle;` decl. The single Workpad write goes through
  the PUBLIC `workpad` seam (`WorkpadClaim` + `render_workpad_body` +
  `WORKPAD_HEADING` + the `WorkpadStore` trait's documented exactly-one
  `find`/`create`/`update` contract) via the module-private
  `write_pr_workpad` helper — the intended module boundary for the
  master-owned PR lifecycle; NO `plan_gate` reach-in, NO `pub(crate)`
  widening, NO lib.rs shim.
- `open_pr` (exact D12 signature: `pub async fn open_pr(issue_number:
  u64, worktree_path: &Path, repo: &str, default_branch: &str, store:
  &dyn WorkpadStore, state: &StateStore) -> Result<PrOutcome>` — 6
  params, NO `#[allow(clippy::too_many_arguments)]`). `PrOutcome
  { Opened { number, url }, AlreadyOpen { number, url },
  BlockedByFollowUp(ReasonCode) }` (Debug/Clone/PartialEq/Eq).
- D11 preconditions (loud Err BEFORE any side-effect): claimed job /
  worktree dir / durable `state=="reviewable"`; the CLI pre-catches
  each as a distinct exit 2; `open_pr` re-asserts defensively.
- D6 follow-up classification: ANY blocking follow-up
  (`kind==Blocking || blocks_current_job`) across plan/execute/verify
  json -> NO PR, parent durable `blocked` + Workpad `Blocked` + the
  EXISTING `ReasonCode::BlockingDependencyUnresolved` (NO new code) +
  return `BlockedByFollowUp`. This is DEFENSIVE: by open-pr time the
  job is `reviewable`, so `gate_verify` Rule 2 + #49 final-check (f)
  already filtered a blocking `verify.json` follow-up before
  `reviewable`; #50 catches one surfacing only in plan/execute json
  (tested anyway). Non-blocking follow-ups -> the parent continues to
  PR and each is rendered as a `## Follow-ups` linked entry.
- **#43-vs-#50 tension (explicit):** `stage.rs` (`#46 only parses
  these; creating the follow-up issue is #43.`) + CONTEXT defer
  follow-up GitHub *issue* creation + dependency-label linking to #43;
  #50's issue text says "the master owns GitHub issue creation,
  dependency linking". This PR resolves it as **"#50 classifies + sets
  parent state + renders the PR-body link; GitHub follow-up *issue*
  creation + dependency-label linking remains #43"**. #50 creates ZERO
  GitHub issues (no agent path does, and #50 also does not — AC5's
  "agents do not create GitHub issues" holds), satisfying AC5 via
  classification + parent-state + the PR-body `## Follow-ups` link.
- D3 duplicate detection (both AC6 layers): (1) durable
  `JobRow.pr_number.is_some()` -> `AlreadyOpen`, NO git/gh; (2) else
  commit+push then `gh pr list --head <branch> --state all` -> ADOPT
  an existing PR (persist + Workpad pr_opened + `AlreadyOpen`, NEVER a
  2nd `gh pr create` — the partial-failure recovery); (3) else `gh pr
  create`. Branch = durable `job.branch_name` with
  `overmind/issue-{n}` only as a None fallback.
- D4 (single CLI invocation, synchronous std::process::Command in the
  lane worktree — the `final_transition_check` precedent, NO
  LaneContainer): `git add -A` (the #47 per-worktree
  `core.excludesFile` auto-excludes `.overmind/` — asserted via `git
  status --porcelain`, never `check-ignore`); commit `-F
  pr/commit_message.md` only when tracked-dirty (idempotent re-run
  skips when empty + a prior overmind commit; empty + no prior commit
  is a defensive Err); `git push -u origin <branch>` (idempotent);
  `gh pr create --title <pr/title.md> --body-file <composed> --head
  <branch> --base <default_branch>`; then the FULL `set_job_runtime`
  REBUILT from the durable `JobRow` (carry worktree/container/
  stage_output/branch forward, set pr_number/pr_url, refresh
  last_heartbeat_at — the full-overwrite footgun) + `set_job_state(.,
  "pr_opened", "verify", .)` + `write_workpad(.. WorkpadState::PrOpened
  ..)` (Workpad -> `pr_opened` — AC2).
- D5 PR Body Evidence: `compose_pr_body` is a SEPARATE PURE fn (no I/O
  — pre-read inputs) emitting EXACTLY the 8 frozen `##` sections in
  order — `Issue` (`#<n>` + title + `Closes #<n>`), `Plan` (summary +
  evidence; `(plan stage output unavailable)` when plan.json absent —
  tolerated; execute.json+verify.json guaranteed by #49 final-check
  (e)), `Changes` (execute `changed-files:` + fenced `git show --stat
  HEAD` + the `pr/body.md` prose), `Verification` (verify summary +
  evidence + the `Final Transition Check: passed …` line), `Smoke
  Test` (the AC4 minimum fields: issue number; workflow ref/hash;
  Plan→Execute→Verify completion status; time-to-PR; final Workpad
  state; pending/blocking reason code; + the representative path),
  `Risk` (execute `risk-notes:` else `none reported`), `Follow-ups`
  (every classified request else `none`), `Overmind Evidence` (ref/
  hash + artifact paths + status digest + lane branch). Exhaustively
  unit-tested without git/gh.
- `open-pr-issue` CLI verb (D2; gh-before-runtime, mirrors
  `run_verify_issue` byte-for-byte in scaffolding): presence-checks the
  claimed job AND the lane worktree AND the NEW durable `reviewable`
  precondition; prints `pr_opened`/`already_open`/`blocked (...)` loud;
  all outcomes exit 0; no claimed job/no worktree/not-reviewable each
  exit 2 with a distinct message; infra -> 1; config -> 2.
- No migration (D7: `schema_version` stays 3; `"pr_opened"`/`"blocked"`
  are free-form `jobs.state` strings; `pr_number`/`pr_url` are the
  existing #47 v3 TEXT columns; `heartbeat_db` version==3 unchanged).
  No new `ReasonCode` (D8). No new `WorkpadState` (D9 — `PrOpened`
  exists). No `LaneContainer` (D10). No
  StageOutput/StageId/StageStatus/ReasonCode/WorkpadState change.
- Non-goals honored: NO follow-up GitHub issue / dependency-label
  creation (#43), NO duplicate-DISPATCH guard (#51), NO workflow-hash
  drift check (#42; the re-load-without-verify pattern is inherited
  deliberately).

## Locked-decision notes for review (D1–D12)
`pr_lifecycle` is a brand-new module; the gate family + `plan_gate.rs`
are byte-UNCHANGED — #50 touches ZERO bytes of
`crates/master/src/plan_gate.rs` and `lib.rs` gains ONLY the
`pub mod pr_lifecycle;` decl. The single Workpad write is done through
the PUBLIC `workpad` seam (`WorkpadClaim`/`BlockedInfo`/
`render_workpad_body`/`WORKPAD_HEADING` + the `WorkpadStore` trait's
documented exactly-one `find`/`create`/`update` contract) via the
module-private `write_pr_workpad` helper — this is the intended module
boundary for the master-owned PR lifecycle; there is NO `plan_gate`
reach-in, NO `pub(crate)` widening, NO lib.rs shim, and NO exception
to D1 (D1). `open_pr` is the
exact D12 signature (6 params, no `too_many_arguments`); `PrOutcome`
has exactly the 3 D12 variants; `compose_pr_body` is pure (no I/O —
every input pre-read) so it is exhaustively unit-tested (D12). The
`set_job_runtime` full-overwrite footgun is handled by re-reading the
durable `JobRow` and rebuilding ALL 7 `RuntimeFields` (worktree/
container/stage_output/branch carried forward, only pr_number/pr_url/
last_heartbeat_at set — D4); `set_job_state(job_id, "pr_opened",
"verify", now)` is a free-form durable string (NO migration, mirrors
#49 "reviewable" — D7); the Workpad is `WorkpadState::PrOpened` (the
existing 5th variant — D9). Duplicate detection is durable-first then
gh-authoritative; AC6 holds via BOTH the durable short-circuit AND the
`gh pr list --head` adopt (NEVER a 2nd create — D3). The blocking-
follow-up path is DEFENSIVE (the #49 Verify Gate Rule 2 + Final
Transition Check (f) already filter a blocking `verify.json` follow-up
before `reviewable`); it reuses the EXISTING
`ReasonCode::BlockingDependencyUnresolved` (no new code — D6/D8) and is
tested anyway. git/`gh` are synchronous `std::process::Command` in the
lane worktree (the `final_transition_check` precedent — Phase 2a; NO
container — D10). #50 creates NO follow-up GitHub issues / dependency
labels (#43 — the frozen `stage.rs`/CONTEXT contract); the #43-vs-#50
tension is resolved as classify + parent-state + PR-body link only.
The CLI verb mirrors `run_verify_issue` byte-for-byte (D2) plus the new
reviewable exit-2 check (D11). #50 does NOT add the duplicate-dispatch
guard (#51) or the workflow-hash drift check (#42) — the non-goal
boundary.

## Verification
- `cargo fmt --all --check` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace` — `cargo test: 453 passed, 1 ignored` (29
  new tests; the 424-test pre-existing #45+#46+#47+#48+#49 suite green
  UNCHANGED; `crates/master/src/plan_gate.rs` byte-UNCHANGED;
  `heartbeat_db` version==3 unchanged)
- Functional smoke: `OVERMIND_E2E=1 bash scripts/test/slice50_e2e.sh`
  — `[slice50_e2e] ALL OK` (open-pr-issue before run-lane → exit 2;
  open-pr-issue before verify (not reviewable) → exit 2; positive
  pipeline → `pr_opened (#777 …)`, `gh pr create` IS invoked with
  `--body-file`/`--head`/`--base` (the #48/#49 inversion), the PR body
  has all 8 frozen sections in order + the Smoke Test minimum fields +
  `Closes #50`, Workpad `pr_opened`, durable `state=pr_opened`+
  `pr_number`/`pr_url` set + branch/worktree carried forward, a real
  commit using `pr/commit_message.md` with `.overmind/` excluded + the
  branch pushed; second open-pr-issue → `already_open`, NO second
  `gh pr create` (AC6); negative pipeline (blocking follow-up in
  verify.json) → `blocked (blocking_dependency_unresolved)`, NO PR,
  Workpad + durable record blocked; unclaimed → exit 2)

## Domain language
CONTEXT.md gains: PR Lifecycle, PR Body Evidence, Blocking Follow-up,
Non-Blocking Follow-up (+ 3 relationships).

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**1. Spec/AC coverage (Issue #50):**
- **AC1** "Master owns branch push, duplicate-PR detection, PR create/update, and issue linkage." → `open_pr` (Tasks 3/4) owns `git push -u origin <branch>` (D4 step 3), the durable-first + gh-authoritative duplicate detection (D3, Task 4), `gh pr create --head/--base/--body-file` (D4 step 4), and issue linkage via the `## Issue` section's `Closes #<n>` line (D5, Task 2). The CLI verb `open-pr-issue` (Task 5) is the master-owned single entry point. Tests: `open_pr_commits_using_the_draft_commit_message_and_pushes`, `open_pr_fresh_creates_and_persists_pr_opened`, `open_pr_durable_pr_number_short_circuits_to_already_open`, `open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second`, `issue_section_has_number_title_and_a_closes_line` (Tasks 2/3/4); smoke "gh pr create IS invoked with --body-file/--head/--base", "real commit … + branch pushed", "PR body … Closes #50" (Task 6).
- **AC2** "Workpad transitions to `pr_opened` on PR creation." → `persist_pr_opened` (Task 3) calls the module-private `write_pr_workpad(store, &job, WorkpadState::PrOpened, "verify", None)` (which renders + upserts the single Workpad through the PUBLIC `workpad` seam — `WorkpadClaim` + `render_workpad_body` + the `WorkpadStore` `find`/`create`/`update` contract — NO `plan_gate` reach-in, D1) after the FULL `set_job_runtime` rebuild + `set_job_state(job_id, "pr_opened", "verify", now)`; the adopt path and the durable short-circuit also call `write_pr_workpad` to ensure the Workpad is `PrOpened`. `WorkpadState::PrOpened` already exists (D9 — no enum change). Tests: `write_pr_workpad_upserts_through_the_public_workpad_seam` (find-None→create / find-Some→update / body starts with `WORKPAD_HEADING` / blocked tuple carried), `open_pr_fresh_creates_and_persists_pr_opened` (Workpad `state:pr_opened`), `open_pr_durable_pr_number_short_circuits_to_already_open`, `open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second` (Tasks 3/4); smoke "Workpad transitioned to pr_opened (AC2)" (Task 6).
- **AC3** "PR body is composed from stage outputs and contains all required sections." → `compose_pr_body` (D5, Task 2) is a PURE fn emitting EXACTLY the 8 frozen `##` sections (`Issue`, `Plan`, `Changes`, `Verification`, `Smoke Test`, `Risk`, `Follow-ups`, `Overmind Evidence`) in order, FROM the parsed `plan/execute/verify.json` `StageOutput`s + the durable `JobRow` + the lane-derived strings (NOT by trusting `pr/body.md` as the whole body). `open_pr` (Task 4) reads the stage outputs via the reused `crate::stage::parse_stage_output`, builds `PrBodyInputs`, calls `compose_pr_body`, and writes the result to `--body-file`. Tests: `the_eight_sections_are_present_in_the_frozen_order` + per-section tests (Task 2), `open_pr_body_file_contains_all_eight_sections` (Task 4); smoke "PR body has all 8 frozen sections in order + the Smoke Test minimum fields" (Task 6).
- **AC4** "`Smoke Test` section includes all minimum fields and the representative path appropriate to the PR." → the `## Smoke Test` arm of `compose_pr_body` (Task 2) emits ALL the AC4 minimum fields — issue number; workflow ref + hash (`JobRow.workflow_ref`/`workflow_hash`); Plan→Execute→Verify completion status (each stage json `status`, `n/a` when absent); time-to-PR (`created_at` → `now`, a human duration); final Workpad state (`pr_opened`); pending/blocking reason code (`none` unless applicable) — plus the representative-path line (the slice's own `OVERMIND_E2E=1 bash scripts/test/sliceNN_e2e.sh` if discoverable, else the pipeline description; resolved in `open_pr`, Task 4). Tests: `smoke_test_section_has_all_minimum_fields`, `smoke_test_completion_status_marks_absent_stage_as_na`, `smoke_test_reason_code_is_surfaced_when_applicable` (Task 2); smoke asserts each minimum field (Task 6).
- **AC5** "Structured follow-up requests are classified `blocking` vs `non_blocking` and handled per the workflow-extensibility spec; agents do not create GitHub issues." → `has_blocking_follow_up` (Task 2 — the SAME predicate as `gate_stage` Rule 2 / `final_transition_check` (f): `kind == FollowUpKind::Blocking || blocks_current_job`) classifies; `open_pr` (Tasks 3/4): ANY blocking → `BlockedByFollowUp`, parent durable `blocked`, Workpad `Blocked`/`blocking_dependency_unresolved` (the EXISTING code — D6/D8), NO PR; non-blocking → continue to PR + render in `## Follow-ups`. #50 creates ZERO GitHub issues (D6 — no `gh issue create` anywhere; the #43-vs-#50 tension is resolved explicitly in the locked-decision section + on the PR as "classify + parent-state + PR-body link; GitHub follow-up *issue* creation + dependency-label linking remains #43"). Tests: `has_blocking_follow_up_predicate_matches_gate_rule_2`, `follow_ups_section_renders_each_classified_request`, `open_pr_blocking_follow_up_holds_blocked_and_opens_no_pr`, `open_pr_non_blocking_follow_up_continues_to_pr_and_links_it` (Tasks 2/3/4); smoke negative pipeline "blocking follow-up -> held blocked … NO PR" (Task 6).
- **AC6** "A duplicate PR for the same issue is detected and does not create a second PR." → D3 BOTH layers: (1) durable `JobRow.pr_number.is_some()` → `AlreadyOpen` with NO git/gh (Task 3); (2) after commit+push, `gh pr list --head <branch> --state all` → ADOPT, persist + Workpad `pr_opened` + `AlreadyOpen`, NEVER a 2nd `gh pr create` (Task 4). Tests: `open_pr_durable_pr_number_short_circuits_to_already_open`, `open_pr_idempotent_when_pr_number_already_persisted` (exactly ONE `pr create` across two runs), `open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second`, `open_pr_re_run_after_create_skips_the_commit_and_does_not_create_again` (Tasks 3/4); smoke "duplicate-PR detected: second open-pr-issue is already_open, NO second gh pr create (AC6)" (Task 6).
- **AC7** "Slice carries its own functional smoke evidence (stage outputs compose into a reviewable PR body; duplicate-PR attempt is prevented)." → `scripts/test/slice50_e2e.sh` (opt-in `OVERMIND_E2E=1`, mirror `slice49_e2e.sh`): the POSITIVE pipeline composes stage outputs into a reviewable 8-section PR body (asserted section-by-section + ordered + Smoke Test fields + `Closes #50`), `gh pr create` IS invoked (the #48/#49 inversion); the SECOND open-pr-issue is `already_open` with NO second `gh pr create`; the NEGATIVE pipeline (a blocking follow-up in verify.json) is held `blocked`/`blocking_dependency_unresolved` with NO PR; the precondition (open-pr before verify / not reviewable) + unclaimed both exit 2 (Task 6); plus the `pr_lifecycle_tests` integration coverage (Tasks 3/4).
- **The 8 frozen PR-body sections (Issue/Plan/Changes/Verification/Smoke Test/Risk/Follow-ups/Overmind Evidence) → present + ordered + test-pinned:** all 8 emitted in this exact order by `compose_pr_body` (Task 2); pinned by `the_eight_sections_are_present_in_the_frozen_order` (unit, asserts the exact ordered vector), `open_pr_body_file_contains_all_eight_sections` (integration, Task 4), and the smoke's `ORDER` assertion against the exact `## Issue|## Plan|…|## Overmind Evidence|` string (Task 6). The AC4 Smoke Test minimum fields are pinned by `smoke_test_section_has_all_minimum_fields` + the smoke's per-field `grep`s.
- **Scope boundary** "NO follow-up GitHub issue/dependency-label creation (#43), NO duplicate-DISPATCH guard (#51), NO workflow-hash drift (#42); plan_gate.rs/gate_*/run_*_stage/run_*_via_container/GateOutcome/workpad_state()/all enums/MIGRATIONS byte-UNCHANGED" → `pr_lifecycle.rs` contains ZERO `gh issue create`; no dispatch guard; the workflow is loaded WITHOUT a hash-verify (the deliberate #42 inheritance); `crates/master/src/plan_gate.rs` is touched ZERO bytes (the single Workpad write is done through the PUBLIC `workpad` seam via the module-private `write_pr_workpad` helper — NO `plan_gate` reach-in, NO `pub(crate)` widening, NO lib.rs shim); `lib.rs` gains ONLY the `pub mod pr_lifecycle;` decl; no `gate_*`/`run_*_stage`/`run_*_via_container`/`GateOutcome`/`workpad_state()` touched; no `StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState` definition changed; `state.rs` `MIGRATIONS` byte-UNCHANGED (`heartbeat_db` `version == 3` re-run green every task). Clean seam left for #51 (reads `JobRow.state`/`branch_name`) and #43 (the follow-up GitHub issue + dependency-label creation).

**2. Placeholder scan:** No "TBD"/"handle errors"/"similar to Task N"/"add error handling"/"write tests for the above"/"etc." in any code or step. Every code step contains complete, compilable Rust/bash; every shared test helper (`pr_fixture`, `stage_reviewable_artifacts`, `install_pr_shims`, `run_open_pr`, `job_row`, `so`, `fu`, `full_inputs`) is transcribed in full, not referenced by name only; every run step has an exact command + expected output; every task ends in a `git add <exact files> && git commit` with the required `Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>` footer; Task 6 Step 8 is the controller-gated push + `gh pr create --base main` with a full body containing `Closes #50`, the #43 tension, a Verification block (`cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo test: 453 passed, 1 ignored` / `OVERMIND_E2E=1 bash scripts/test/slice50_e2e.sh` → `[slice50_e2e] ALL OK`), a Domain-language line, and the `🤖 Generated with [Claude Code](https://claude.com/claude-code)` footer. The T3→T4 seam placeholder is explicitly a transient TDD seam (marked `// >>> T4 SEAM`, replaced wholesale in Task 4 Step 1, with a test-ownership note in BOTH tasks) — it is NOT a plan placeholder (the final code has no seam).

**3. Type/signature consistency vs the verified #45/#46/#47/#48/#49 in-tree APIs:** Verified against the actual source in this worktree at plan-authoring time:
- `pr_lifecycle.rs` (new): `open_pr(issue_number: u64, worktree_path: &Path, repo: &str, default_branch: &str, store: &dyn WorkpadStore, state: &StateStore) -> Result<PrOutcome>` — EXACTLY the D12 signature (6 params, NO `#[allow(clippy::too_many_arguments)]`, the `run_verify_via_container` arg shape confirmed in-tree: `pub async fn run_verify_via_container(issue_number: u64, worktree_path: &Path, repo: &str, default_branch: &str, store: &dyn WorkpadStore, state: &StateStore) -> Result<GateOutcome>`). `PrOutcome { Opened { number: String, url: String }, AlreadyOpen { number: String, url: String }, BlockedByFollowUp(ReasonCode) }` derive `Debug, Clone, PartialEq, Eq`. `compose_pr_body(&PrBodyInputs) -> String` is pure (no I/O — every input pre-read; the only non-pure deps are `chrono` parse + `std::fmt::Write` into a `String`, both pure). `has_blocking_follow_up(&[FollowUpRequest]) -> bool` uses `f.kind == FollowUpKind::Blocking || f.blocks_current_job` (the EXACT `gate_stage` Rule 2 / `final_transition_check` (f) predicate verified in-tree).
- `state.rs`: `JobRow` (12 + 7 #47 runtime fields incl. `pr_number`/`pr_url: Option<String>` — TEXT, `state: String` free-form) — confirmed verbatim (the Task-2/3 fixtures construct it field-for-field). `RuntimeFields` 7 `Option<String>` (`#[derive(Debug, Clone, Default, PartialEq, Eq)]`) — `persist_pr_opened` rebuilds the COMPLETE struct from a re-read `JobRow` (the documented full-overwrite footgun; `set_job_runtime` UPDATEs all 7). `set_job_state(&self, job_id: &str, state: &str, stage: &str, updated_at: &str) -> Result<()>` (free-form `state`/`stage` — `"pr_opened"`/`"blocked"` need NO enum/migration); `set_job_runtime(&self, job_id: &str, rt: &RuntimeFields) -> Result<()>`; `find_job_by_issue(&self, issue_number: i64) -> Result<Option<JobRow>>`; `claim_job(&self, row: &JobRow)`; `StateStore::open(&str)` — all confirmed. `MIGRATIONS` byte-UNCHANGED; `schema_version` stays 3 (`heartbeat_db.rs` asserts `version == 3`, twice — D7).
- `stage.rs`: `StageOutput` 8 fields + `deny_unknown_fields`; `StageId{Plan,Execute,Verify}` lowercase serde; `StageStatus{Success,Pending,Blocked,Failed}` lowercase; `StageError{code: ReasonCode, message: String}` `deny_unknown_fields`; `FollowUpKind{Blocking,NonBlocking}` snake_case (`Copy`); `FollowUpRequest{kind,title,body,labels,blocks_current_job}` `deny_unknown_fields`; `ReasonCode::BlockingDependencyUnresolved` (snake_case wire `"blocking_dependency_unresolved"`, `.as_str()`) — the EXISTING gate Rule-2 code reused (NO new code, D8); `parse_stage_output(&str) -> Result<StageOutput, String>` 8-key pre-pass — REUSED for plan/execute/verify json (no second schema parser). NO change to any of these (D8).
- `workpad.rs`: `WorkpadState::PrOpened` already the 5th variant (`WorkpadState::PrOpened => "pr_opened"`, snake_case serde, pinned by `workpad_tests`) — NO enum change (D9); `WorkpadStore` trait (`find`/`create`/`update`); `FakeWorkpadStore::new()`/`extract_json_block`/`GhWorkpadStore::from_repo_path(&Path)`/`.slug() -> &str` — reused by the fixture + the CLI handler exactly as `run_verify_issue` does.
- `plan_gate.rs`: `write_workpad(store: &dyn WorkpadStore, job: &crate::state::JobRow, state: WorkpadState, stage: &str, reason: Option<(&str, String, String)>) -> Result<()>` confirmed PRIVATE in-tree (doc-comment `/// Render + write the Workpad for \`state\`/\`stage\``). #50 does NOT touch it: `crates/master/src/plan_gate.rs` is byte-UNCHANGED (ZERO bytes). Instead, `pr_lifecycle` adds the module-private `write_pr_workpad(store: &dyn WorkpadStore, job: &JobRow, wp_state: WorkpadState, stage: &str, reason: Option<(&str, String, String)>) -> Result<()>` that MIRRORS `write_workpad`'s shape (the same 11 `WorkpadClaim` fields, the same `render_workpad_body` + find-or-(create|update) upsert) built ENTIRELY on the PUBLIC `workpad` API — `WorkpadClaim`/`BlockedInfo` (pub structs), `render_workpad_body` (pub fn, workpad.rs:85), `WORKPAD_HEADING` (pub const, workpad.rs:15), and the `WorkpadStore` trait's documented exactly-one `find`/`create`/`update` contract (workpad.rs:135-138, the doc-comment specifies it). This is the intended public module boundary for the master-owned PR lifecycle, NOT a duplication of a private internal. NO `plan_gate` reach-in, NO `pub(crate)` widening, NO lib.rs shim. `run_verify_via_container`/`run_verify_stage`/`final_transition_check`/`gate_stage`/`gate_plan`/`gate_execute`/`gate_verify`/`human_action`/`now`/`upsert_workpad`/`write_workpad` byte-UNCHANGED. `plan_gate::now()` is private; `pr_lifecycle` defines its OWN identical `now()` (the millis RFC3339 convention — `chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)`, identical to `plan_gate::now`/`crate::protocol::now_rfc3339`/`claim.rs`/`lane.rs` so durable timestamps stay uniform), so `write_pr_workpad`'s `updated_at` uses the same in-tree timestamp format with no cross-module dependency.
- `main.rs`: `Commands` enum (last variant `VerifyIssue { issue_number, repo_path }`); the match's last arm `Some(Commands::VerifyIssue { .. }) => run_verify_issue(&cli.config, issue_number, &repo_path),`; `run_verify_issue(&Path, u64, &Path) -> ExitCode` is the LAST fn (file ends with its `}`); `repo_default_branch(&Path) -> String`; `init_tracing`; `GhWorkpadStore::from_repo_path`/`.slug()`/current-thread tokio/`StateStore::open`/the exit-code table reused verbatim from `run_verify_issue` for `run_open_pr_issue` (PLUS the new `job.state != "reviewable"` exit-2 check — D2/D11). `use std::io::{self, Write}`/`std::process::ExitCode` confirmed at the top. Every other variant/arm/handler byte-UNCHANGED.
- `lane.rs`: `ensure_worktree(repo_path: &Path, issue_number: u64, base: &Path) -> Result<Lane>`, `write_worktree_exclude(worktree_path: &Path, artifact_dir: &str) -> Result<()>`, `Lane{worktree_path: PathBuf, branch_name: String}` — used by `pr_fixture` exactly as #49's `verify_real_worktree_fixture` uses them. `LaneContainer` is NOT referenced by `pr_lifecycle.rs` (D10).
- `workflow.rs`: `crate::workflow::load(&Path) -> Result<LoadedWorkflow, WorkflowError>`, `WorkflowManifest::artifact_dir_resolved() -> &str` (default `.overmind`) — used by `open_pr` to resolve the artifact dir (tolerant: `.overmind` fallback if load fails, since the PR body must still compose).
- `chrono`/`serde_json`/`tempfile` confirmed master-crate deps; **no new workspace dependency** (`tempfile` is a dev-dep used in tests + a runtime dep already present for the `--body-file` temp file — VERIFY at exec time it is a non-dev dep; if `tempfile` is dev-only, use `std::env::temp_dir()` + a uuid-named file via the already-present `uuid` crate and a manual cleanup, recorded in Execution-discovered plan defect — but the in-tree `crates/master/Cargo.toml` lists `tempfile` as a normal dependency, so `tempfile::Builder` at runtime is valid).

**4. YAGNI / scope-boundary audit:** `pr_lifecycle.rs` contains zero `gh issue create` / dependency-label code (that is #43 — the #43-vs-#50 tension is resolved explicitly, not silently overridden). No duplicate-DISPATCH guard (#51 — #50 only prevents a duplicate PR at creation, via the durable short-circuit + the gh-list adopt). No workflow-hash drift check (the deliberate #42 inheritance — `workflow::load` without a hash-verify, same as `run_verify_stage`). No `StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState`/schema change (D8/D9; the PR-body evidence rides in the existing parsed fields). No migration (D7; `schema_version` stays 3; `"pr_opened"`/`"blocked"` are free-form `jobs.state` strings; `pr_number`/`pr_url` are the existing #47 v3 columns). No new `ReasonCode` (D8; the EXISTING `BlockingDependencyUnresolved` reused). No new `WorkpadState` (D9; `PrOpened` exists). No `LaneContainer` / `bollard` (D10; git/gh are synchronous `std::process::Command` — the `final_transition_check` precedent). `crates/master/src/plan_gate.rs`/`gate_*`/`run_*_stage`/`run_*_via_container`/`GateOutcome`/`workpad_state()` are touched ZERO bytes; #50 makes NO exception to D1. The single Workpad write is done through the PUBLIC `workpad` seam (`WorkpadClaim`/`BlockedInfo`/`render_workpad_body`/`WORKPAD_HEADING` + the `WorkpadStore` trait's documented exactly-one `find`/`create`/`update` contract) via the module-private `write_pr_workpad` helper — this is the intended public module boundary for the master-owned PR lifecycle (the trait's own doc-comment specifies the find/create/update contract; using it is its documented purpose, not a duplication of a private internal), so there is NO DRY violation, NO `plan_gate` reach-in, NO `pub(crate)` widening, and NO lib.rs shim. `lib.rs` gains ONLY the `pub mod pr_lifecycle;` decl. `compose_pr_body` is pure (no I/O) — the only reason it is a separate fn is exhaustive unit-testability (D12), not speculation. The PATH-shim `gh`/offline bare remote in the fixture is the minimal robust unit approach (no network, deterministic) — the e2e in Task 6 is the authoritative integration proof.

**5. Per-task cumulative test-count consistency:** baseline **424 passed, 1 ignored** (whichever form the proxy emits — the rtk-collapsed `cargo test: 424 passed, 1 ignored` line is authoritative; under rtk the per-suite awk-sum is `0 passed, 0 ignored`; the merged #45+#46+#47+#48+#49 suite, which already bakes in the #48/#49 self-skipping Docker-opt-in test as a passing skip = the "1 ignored"). All new tests live in the single new `pr_lifecycle::pr_lifecycle_tests` module; the merged `plan_gate`/`heartbeat_db`/etc. suites are re-run unchanged-green, NOT added (`pr_lifecycle` is a brand-new module — no double-count; `crates/master/src/plan_gate.rs` is byte-UNCHANGED — no test touched, no widening).

- **Task 1** = 424 (docs only, no tests).
- **Task 2** net-new = **14** `compose_pr_body`/predicate tests (`the_eight_sections_are_present_in_the_frozen_order`, `issue_section_has_number_title_and_a_closes_line`, `plan_section_renders_summary_and_evidence`, `missing_plan_json_is_tolerated_with_a_placeholder`, `changes_section_has_changed_files_diffstat_and_the_prose`, `verification_section_has_summary_evidence_and_the_final_check_line`, `smoke_test_section_has_all_minimum_fields`, `smoke_test_completion_status_marks_absent_stage_as_na`, `smoke_test_reason_code_is_surfaced_when_applicable`, `risk_section_renders_risk_notes_else_none`, `follow_ups_section_renders_each_classified_request`, `follow_ups_section_says_none_when_there_are_no_requests`, `overmind_evidence_section_has_ref_hash_paths_digest_branch`, `has_blocking_follow_up_predicate_matches_gate_rule_2`) → 424 + 14 = **438**.
- **Task 3** net-new = **9** tests — exactly these named `#[tokio::test]`/`#[test]` items (the helpers `pr_fixture`/`stage_reviewable_artifacts`/`install_pr_shims`/`run_open_pr`/`git` are NOT tests): the **1** `write_pr_workpad` helper test `write_pr_workpad_upserts_through_the_public_workpad_seam` (find-None→create / find-Some→update / body starts with `WORKPAD_HEADING` / blocked reason tuple carried into the claim) + the **8** `open_pr` tests `open_pr_no_claimed_job_is_an_error`, `open_pr_not_reviewable_is_an_error_before_any_side_effect`, `open_pr_blocking_follow_up_holds_blocked_and_opens_no_pr`, `open_pr_durable_pr_number_short_circuits_to_already_open`, `open_pr_fresh_creates_and_persists_pr_opened` (mutated in Task 4 — still ONE test), `open_pr_idempotent_when_pr_number_already_persisted` (mutated in Task 4 — still ONE test), `open_pr_preconditions_run_before_follow_up_classification`, `open_pr_missing_worktree_dir_is_an_error` → 438 + 9 = **447**.
- **Task 4** net-new = **6** (`open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second`, `open_pr_commits_using_the_draft_commit_message_and_pushes`, `open_pr_re_run_after_create_skips_the_commit_and_does_not_create_again`, `first_pr_from_list_parses_a_present_pr_and_tolerates_empty`, `open_pr_body_file_contains_all_eight_sections`, `open_pr_non_blocking_follow_up_continues_to_pr_and_links_it`); the 2 Task-3 tests Task 4 MUTATES in place (`open_pr_fresh_creates_and_persists_pr_opened`, `open_pr_idempotent_when_pr_number_already_persisted`) are EDITED not ADDED — NOT re-counted → 447 + 6 = **453**.
- **Task 5** = 453 (the CLI handler adds NO unit test — covered by `pr_lifecycle_tests` + the opt-in `slice50_e2e.sh`, the #49 precedent where `run_verify_issue` carries no extra unit test).
- **Task 6** = 453 (the opt-in `slice50_e2e.sh` is `OVERMIND_E2E=1`-gated, NOT a `cargo test` item).

**Final = 424 + 29 = 453 passed, 1 ignored** (14 + 9 + 6 = 29 net-new `pr_lifecycle_tests`; the 2 Task-3 tests Task 4 mutates are edited not added; #50 adds NO Docker-opt-in test — D10, no container — so the "1 ignored" is unchanged: the pre-existing #48/#49 Docker-opt-in self-skip, untouched by this slice). The per-task `cargo test --workspace` expecteds are: Task 1 → 424, Task 2 → 438, Task 3 → 447, Task 4 → 453, Task 5 → 453, Task 6 → 453. These are internally consistent with every Step "Expected" line in Tasks 2–6.

---

## Locked-decision notes for review (D1–D12)

D1: `pr_lifecycle` is a brand-new module (`crates/master/src/pr_lifecycle.rs` + `pub mod pr_lifecycle;` in `lib.rs`, alphabetical between `plan_gate` and `protocol`); the PR lifecycle is master-owned and is NOT a stage gate (no `GateOutcome`, runs AFTER durable `jobs.state=="reviewable"`, no `StageRunner`/`gate_*`/`run_*_stage`/`run_*_via_container` reuse) — the #47 `lane.rs` precedent for a distinct master concern. `crates/master/src/plan_gate.rs`/`gate_*`/`run_*_stage`/`run_*_via_container`/`GateOutcome`/`workpad_state()` are byte-UNCHANGED (ZERO bytes touched); `lib.rs` gains ONLY the `pub mod pr_lifecycle;` decl. The single Workpad write is done through the PUBLIC `workpad` seam (`WorkpadClaim`/`BlockedInfo`/`render_workpad_body`/`WORKPAD_HEADING` + the `WorkpadStore` trait's documented exactly-one `find`/`create`/`update` contract) via the module-private `write_pr_workpad` helper — the intended public module boundary for the master-owned PR lifecycle; there is NO `plan_gate` reach-in, NO `pub(crate)` widening, NO lib.rs shim, and NO exception to D1. D2: `open-pr-issue` mirrors `run_verify_issue` byte-for-byte in scaffolding plus the NEW reviewable exit-2 precondition; stdout is one of `pr_opened`/`already_open`/`blocked (...)`; exit codes identical to verify-issue (0 all outcomes / 1 infra / 2 operator+config). D3: duplicate detection is durable-first (`JobRow.pr_number.is_some()` → `AlreadyOpen`, NO git/gh) then gh-authoritative (after commit+push, `gh pr list --head <branch> --state all` → ADOPT, persist + Workpad `pr_opened` + `AlreadyOpen`, NEVER a 2nd `gh pr create`); AC6 holds via BOTH layers; branch = durable `job.branch_name` with `overmind/issue-{n}` only as a `None` fallback. D4: a single CLI invocation does synchronous `std::process::Command` `git add -A` (the #47 per-worktree `core.excludesFile` auto-excludes `.overmind/` — asserted via `git status --porcelain`, never `check-ignore`) + commit `-F pr/commit_message.md` (only when tracked-dirty; idempotent skip when empty + a prior overmind commit; empty + no prior commit is a defensive `Err`) + `git push -u origin <branch>` (idempotent) + `gh pr create --title <pr/title.md> --body-file <composed> --head <branch> --base <default_branch>`, then the FULL `set_job_runtime` REBUILT from the durable `JobRow` (carry worktree/container/stage_output/branch forward; set pr_number/pr_url; refresh last_heartbeat_at — the full-overwrite footgun) + `set_job_state(job_id, "pr_opened", "verify", now)` + `write_pr_workpad(.. WorkpadState::PrOpened ..)` (the module-private helper writing through the PUBLIC `workpad` seam; Workpad → `pr_opened` — AC2); `GateOutcome::workpad_state()` is NOT changed (#50 does not use it). D5: `compose_pr_body` is a SEPARATE PURE fn (no I/O — every input pre-read) emitting EXACTLY the 8 frozen `##` sections in order with the D5-specified contents; `plan.json` absence is tolerated (`(plan stage output unavailable)`); `execute.json`/`verify.json` are guaranteed present by #49 final-check (e); the FROZEN section set + order + the Smoke Test minimum fields are AC3/AC4-pinned by unit + integration + smoke tests. D6: classify `FollowUpRequest` blocking vs non_blocking across plan/execute/verify json via the EXACT `gate_stage` Rule-2 predicate; ANY blocking → NO PR, parent durable `jobs.state="blocked"` + Workpad `Blocked` + the EXISTING `ReasonCode::BlockingDependencyUnresolved` (NO new code) + return `BlockedByFollowUp` (CLI exits 0, loud — gate-outcome style; "excluded from dispatch" = the durable `blocked` state the #51 guard reads); non_blocking → continue to PR + render in `## Follow-ups`; NO `gh issue create` anywhere (#43 — the frozen `stage.rs`/CONTEXT contract; the #43-vs-#50 tension is resolved as "classify + parent-state + PR-body link; GitHub follow-up *issue* creation + dependency-label linking remains #43", stated here + on the PR, citing `stage.rs` line `#46 only parses these; creating the follow-up issue is #43.` + CONTEXT + the #50 AC text). By open-pr time the job is `reviewable`, so `gate_verify` Rule 2 + #49 final-check (f) already filtered a blocking `verify.json` follow-up before `reviewable` — the #50 blocking path is DEFENSIVE (a blocking follow-up surfacing only in plan/execute json) but is implemented + tested anyway. D7: NO migration; `schema_version` stays 3; `"pr_opened"`/`"blocked"` are free-form `jobs.state` strings; `pr_number`/`pr_url` are the existing #47 v3 TEXT columns; `state.rs` `MIGRATIONS` byte-UNCHANGED; `heartbeat_db.rs` `version == 3` re-run green every task. D8: NO new `ReasonCode` (duplicate detection is idempotent SUCCESS `AlreadyOpen`, not an error; the only blocked path reuses the EXISTING `BlockingDependencyUnresolved`; `ActiveOvermindPrExists` is NOT used by #50). D9: NO new `WorkpadState` (`PrOpened` is the existing 5th variant; open/adopt → `PrOpened`, the defensive blocking path → `Blocked`, precondition failures → loud `Err`/exit 2 with NO Workpad/state mutation before the precondition passes — the #49 D4 ordering). D10: NO `LaneContainer` (the PR lifecycle is master-owned, not a stage runner; git/gh run as synchronous `std::process::Command` — the `final_transition_check` precedent; documented in the module doc-comment). D11: precondition ordering (claimed job → worktree dir → durable `state=="reviewable"`) checked BEFORE any git/gh/state mutation; the CLI does these as early exit-2 checks (mirroring verify-issue plus the new reviewable check), `open_pr` re-asserts defensively (loud `Err`). The D3-step-1 durable short-circuit is checked AFTER the worktree checks but BEFORE the `reviewable` check (a `pr_opened` job's durable state is no longer `"reviewable"`, so the `reviewable` precondition gates only the FRESH-PR path; the idempotent short-circuit is the terminal for an already-opened job — see the D11 "Ordering of D3-step-1 vs the reviewable check" paragraph; pinned by `open_pr_idempotent_when_pr_number_already_persisted`). D12: `open_pr` is the EXACT signature (6 params, NO `#[allow(clippy::too_many_arguments)]`, the `run_verify_via_container` arg shape); `PrOutcome` has exactly the 3 variants deriving `Debug/Clone/PartialEq/Eq`; `Err` = genuine infra OR a defensive precondition violation (the CLI pre-catches the operator preconditions as exit 2); `compose_pr_body` is a SEPARATE pure fn so it is exhaustively unit-tested without git/gh.

**Remaining concerns (flagged for the adversarial reviewer — NOT silently re-decided):**
1. **The Workpad write goes through the PUBLIC `workpad` seam (NO `plan_gate.rs` change — D1 fully honored).** `crates/master/src/plan_gate.rs` is touched ZERO bytes. The single Workpad write is done by the module-private `write_pr_workpad` helper, which mirrors the SHAPE of `plan_gate::write_workpad` (the same 11 `WorkpadClaim` fields, the same `render_workpad_body` + find-or-(create|update) upsert) but is built ENTIRELY on the PUBLIC `workpad` API: the `pub` `WorkpadClaim`/`BlockedInfo` structs, the `pub fn render_workpad_body` (workpad.rs:85), the `pub const WORKPAD_HEADING` (workpad.rs:15), and the `WorkpadStore` trait whose own doc-comment specifies the exactly-one `find`/`create`/`update` contract (workpad.rs:135-138). This is the intended public module boundary for the master-owned PR lifecycle — using the trait per its documented contract is its purpose, NOT a duplication of a private internal and NOT a DRY violation (the body-render single source of truth is `render_workpad_body`, which `write_pr_workpad` calls, not re-implements). There is NO `pub(crate)` widening, NO crate-root shim, NO exception to D1. The `updated_at` timestamp uses `pr_lifecycle`'s own `now()` (`chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)` — byte-identical to `plan_gate::now`/`crate::protocol::now_rfc3339`/`claim.rs`/`lane.rs`, the in-tree uniform RFC3339-millis convention), so the durable timestamp format is unchanged with no cross-module dependency. Recorded here so the reviewer can confirm the public-seam approach (vs the previously-considered `pub(crate)` widening, now rejected) cleanly satisfies D1.
2. **`compose_pr_body`'s `now_rfc3339` + the time-to-PR human duration.** Time-to-PR = `created_at` → `now()` rendered as a coarse `Ns`/`NmNs`/`NhNm` human string; an unparseable timestamp yields `(unavailable)`. The clock read happens in `open_pr` (impure) and is passed in (so `compose_pr_body` stays pure + unit-testable). Flagged for the reviewer to confirm the coarse human duration is acceptable for the Phase-2a Smoke Test field vs a precise duration or an ISO interval (the AC4 minimum field is "time to PR or pending/blocking" — a human duration satisfies it; precision is not specified).
3. **The PATH-shim `gh` + offline bare remote in the unit fixture.** Task 3/4's `pr_fixture` installs a PATH-first `gh` script + a local `--bare` git remote so the unit tests exercise the REAL `open_pr` git/gh path offline-deterministically (vs mocking the subprocess boundary). The opt-in `slice50_e2e.sh` is the authoritative integration proof with its own (richer) fake `gh`. Flagged for the reviewer to confirm the PATH-shim approach is acceptable for the unit lane (it tests the real `std::process::Command` call sites, not a mock) vs a trait-abstracted git/gh seam (a larger surface #50's scope does not require — the synchronous `std::process::Command` direct-call is the `final_transition_check`/D10 precedent).

---

## Execution-discovered plan defect

_(Any divergence found while implementing a task is recorded here — mirroring the #45/#46/#47/#48/#49 plans — not silently changed. Each item is detailed inline at its task; this is the consolidated index. Empty at plan-authoring time; the executor appends here if the in-tree reality diverges from a transcribed signature/anchor.)_

### Task 3 — D3-step-1 durable short-circuit was ordered AFTER the `reviewable` precondition (contradicted the plan's own idempotency test)

**Defect:** As authored, Task 3 Step 3's `open_pr` placed the `anyhow::ensure!(job.state == "reviewable")` precondition at position 3 (right after the worktree `is_dir` check) and the D3-step-1 durable short-circuit (`pr_number.is_some()` → `AlreadyOpen`) at position 6 (AFTER the D6 blocking-follow-up classification). A successfully-opened job's durable `state` is `"pr_opened"` (set by `persist_pr_opened`), NOT `"reviewable"`. So an idempotent re-run on an already-`pr_opened` job hit the `reviewable` `ensure!` and returned `Err` BEFORE ever reaching the durable short-circuit — which made the plan's own `open_pr_idempotent_when_pr_number_already_persisted` test (it does `run_open_pr` twice and `.expect("second open is idempotent")` + asserts `AlreadyOpen`) impossible to pass with the literal transcribed ordering. The adversarial plan review did not trace the second-run state transition (`reviewable` → `pr_opened`) through the ordering, so it slipped past.

**Resolution (plan==code):** the D3-step-1 durable short-circuit is moved to AFTER the worktree checks but BEFORE the `reviewable` check (the `reviewable` precondition gates only the FRESH-PR path; an already-`pr_opened` job's idempotent short-circuit — NO git/gh, only the idempotent Workpad re-affirmation D3 already mandates — is its terminal). This honors D3 ("durable-first … the cheapest dup detection", idempotent), D11 (no premature side-effect: a `pr_opened` job legitimately passed all preconditions in the prior run; fresh jobs have `pr_number == None` so the short-circuit is skipped and the `reviewable` check still fires before any classification/side-effect — pinned by `open_pr_not_reviewable_is_an_error_before_any_side_effect` and `open_pr_preconditions_run_before_follow_up_classification`), and AC6 (idempotent dup prevention). The committed plan's Task 3 `open_pr` code block, the D11 section (new "Ordering of D3-step-1 vs the reviewable check" paragraph), and the D11 line in "Locked-decision notes for review" were synced to the implemented-and-verified code (commit 3e9d1c6; all 23 `pr_lifecycle_tests` green, workspace `447 passed, 1 ignored`). No locked decision is weakened — D3 and D11 are reconciled, not re-decided.

### Task 4 — Test-harness env-hygiene / concurrency defect: `run_open_pr` raced on the global process environment

**Defect:** The plan's Task 4 test harness — specifically the `run_open_pr` helper introduced in Task 3 and relied on by all Task-4 tests — was not concurrency-safe once Task 4 filled the T4 seam with the real PATH-shim `gh`. The original `run_open_pr` restored `PATH` on exit but left `OVERMIND_GH_LOG` and the shim-control vars (`OVERMIND_PR_EXISTS`, `OVERMIND_PR_BODY_OUT`) set as global process environment for the duration of `open_pr`. It also performed no serialisation: with `#[tokio::test]` running tests on a shared thread-pool, parallel invocations raced on the global `PATH`/env → the PATH-shim `gh` resolved to a test-specific bin directory that had already been torn down or was being mutated by another test → consistent failures. The Task-3 code-quality review noted (as a forward-note) that the env-mutation pattern was unsafe once Task 4 introduced real `git`/`gh` invocations; that warning materialised during Task 4 execution and caused the suite to fail until the harness was upgraded.

**Resolution (plan==code):** Three targeted changes to `mod pr_lifecycle_tests` (test-infrastructure only — `open_pr` / the seam logic / every locked decision / `plan_gate.rs` byte-unchanged):

1. Added `static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());` — an async-aware mutex (`tokio::sync::Mutex`, not `std::sync::Mutex`) so it is safe to hold across an `.await` point without triggering `clippy::await_holding_lock`. Each test holds the lock for the full duration of `open_pr`, serialising all env mutations.
2. Added `async fn run_open_pr_env(state, store, wt, bin, gh_log, extra_env: &[(&str, Option<&str>)]) -> Result<PrOutcome>`: acquires `ENV_LOCK`; snapshots + sets `PATH`/`OVERMIND_GH_LOG` and each `extra_env` var within the lock; runs `open_pr`; restores `PATH` and `OVERMIND_GH_LOG` (properly: `Some(v) => set_var` / `None => remove_var` for `OVERMIND_GH_LOG`); restores `extra_env` vars in reverse order. This replaces the ad-hoc `set_var`/`remove_var` pattern scattered across test bodies.
3. Made `run_open_pr` a thin wrapper: `run_open_pr_env(state, store, wt, bin, gh_log, &[]).await` — signature unchanged, all existing call sites unmodified.
4. The 3 test bodies that previously set `OVERMIND_PR_EXISTS`/`OVERMIND_PR_BODY_OUT` via global `std::env::set_var` + manual `remove_var` now pass them via the `extra_env` parameter: `open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second` (passes `&[("OVERMIND_PR_EXISTS", Some("1"))]`), `open_pr_body_file_contains_all_eight_sections` (passes `&[("OVERMIND_PR_BODY_OUT", Some(saved.to_str().unwrap()))]`), `open_pr_non_blocking_follow_up_continues_to_pr_and_links_it` (same). This is a test-infrastructure fix only: no change to `open_pr`, no change to the seam logic, no change to any locked decision (D1–D12 all preserved), `plan_gate.rs` byte-unchanged, cumulative test count `453 passed, 1 ignored` unchanged (the 2 mutated + 6 net-new Task-4 tally is unaffected — the harness change is infrastructure, not new tests). Synced to committed code e3fc891 (workspace `453 passed, 1 ignored`, `plan_gate.rs` byte-unchanged, fmt+clippy clean). The Task-3 `run_open_pr` code block (plan Step 1) and the three Task-4 test bodies in Step 3(c) were updated to match byte-faithfully.

### Task 4 — D4-step-2 commit-skip detection: `git rev-list --count HEAD` counted the entire base-branch history, making the defensive Err permanently dead

**Defect:** The plan's Task 4 D4-step-2 block used `git rev-list --count HEAD` (counts ALL commits reachable from HEAD, i.e. the entire base-branch history) with the guard `prior_commits > 1`. In any real repo — and in the fixture, where `main` already has at least one seed commit — this count is always ≥ 2, so the `anyhow::ensure!(prior_commits > 1, …)` guard was permanently satisfied and the defensive Err ("empty change set AND no prior overmind commit") could never fire. The intent was to distinguish "lane branch already has an overmind commit → idempotent skip" from "lane branch has NO overmind commit and an empty porcelain → defensive Err (a reviewable job must have staged something)". The `rev-list HEAD` count does not achieve this — it counts the base-branch history, not the lane's own commits above the fork point. The #47 workflow forks the lane branch from the prepared repo HEAD (= the default branch), so `rev-list HEAD` before any lane commit is already ≥ 2, permanently bypassing the defensive guard. Additionally, the companion test `open_pr_re_run_after_create_skips_the_commit_and_does_not_create_again` (as authored) ran a simple second `run_open_pr` call that hit the D3-step-1 durable short-circuit (`pr_number Some` → `AlreadyOpen`) BEFORE ever reaching D4 step 2 — so the D4 empty-porcelain `else` skip branch was never actually exercised by the test suite. The [MAJ] was plan-verbatim (faithfully transcribed from the authored plan) and was caught by the Task-4 code-quality review.

**Resolution (plan==code):** The D4-step-2 block was corrected to count only lane-local commits via `git rev-list --count <default_branch>..HEAD` (two-dot range), stored as `lane_commits: u64`, with the guard changed to `lane_commits > 0`. Semantics: in the fixture, `main..HEAD` = 0 before the overmind commit and 1 after; in production it counts only the lane's own commits above the default-branch fork point. An unresolvable `default_branch` ref returns a non-zero exit → `run_git` returns `Err` → `.ok()` gives `None` → `.unwrap_or(0)` → 0 → loud defensive `Err` (fail-closed, the safe direction). `open_pr_re_run_after_create_skips_the_commit_and_does_not_create_again` was mutated in place to genuinely exercise the D4 empty-porcelain `else` skip branch: after the first run (commit + push + pr create + persist), a simulated crash-after-create-before-persist clears durable `pr_number`/`pr_url` (→ `None`) via a FULL `set_job_runtime` rebuild and resets state → `"reviewable"`, so the second run bypasses the D3-step-1 short-circuit (`pr_number None`) AND satisfies the `reviewable` precondition, reaches D4 step 2 with an empty porcelain, finds the existing PR via `gh pr list` (gh shim `OVERMIND_PR_EXISTS=1`), and returns `AlreadyOpen` without creating a second commit or PR. Additional fixes in the same commit: first-non-empty-line-only PR title (`title_text` via `.ok().and_then(|s| s.lines()…find…)`) instead of a whole-file `.trim()`; representative-path existence check via `wt.join(&candidate).is_file()` (worktree-relative) instead of `std::path::Path::new(&candidate).is_file()` (process-cwd-relative); stale "Task-3 behaviour (pre-T4)…Task 4 MUTATES" comment in `open_pr_fresh_creates_and_persists_pr_opened` replaced with accurate happy-path comment; added `row.pr_url.as_deref() == Some(…)` assert in `open_pr_adopts_an_existing_pr_from_gh_list_never_creating_a_second`. This is the seam-logic correctness + test-coverage class (distinct from the Task-3 ordering defect and the Task-4 test-harness-concurrency defect). No locked decision weakened (D3/D4/D10/D1 intact, `plan_gate.rs` byte-unchanged); cumulative `453 passed, 1 ignored` unchanged (in-place test mutation, no net test-count change). Synced to committed code a960fc0 (workspace `453 passed, 1 ignored`, `plan_gate.rs` byte-unchanged, fmt+clippy clean).

### Task 5 — `run_open_pr_issue` reviewable exit-2 preempted `open_pr`'s D3-step-1 idempotent short-circuit

**Defect:** The plan-verbatim CLI handler `run_open_pr_issue` used `if job.state != "reviewable"` as the reviewable exit-2 precondition. After a successful first `open-pr-issue`, the durable `job.state` is `"pr_opened"` (set by `persist_pr_opened`), not `"reviewable"`. So an idempotent second `open-pr-issue` call hit this bare `state != "reviewable"` guard and exited 2 ("not reviewable — run verify-issue first") BEFORE ever reaching `open_pr`, which houses the D3-step-1 durable short-circuit (`pr_number.is_some()` → `AlreadyOpen`). This broke AC6/AC7 idempotency at the CLI layer. The defect is the exact CLI analog of the Task-3 D3-step-1-before-reviewable ordering defect; the Task-5 combined review's blind spot (it reviewed the scaffold and precondition ordering but did not trace the second-run state transition `reviewable` → `pr_opened` through the CLI guard). Caught by the Task-6 `slice50_e2e.sh` idempotency assertion (second `open-pr-issue` must print `already_open`, not exit 2). The defect was plan-verbatim (faithfully transcribed from the authored plan).

**Resolution (plan==code):** Gate the reviewable exit-2 on `&& job.pr_number.is_none()`: `if job.state != "reviewable" && job.pr_number.is_none()`. With a ~12-line WHY comment directly above it (see `run_open_pr_issue` in `crates/master/src/main.rs` post-2ea3f39): a `pr_opened` job has `pr_number Some`, so it falls through this guard and calls `open_pr`, which hits its own D3-step-1 durable short-circuit and returns `AlreadyOpen`. A genuine fresh not-reviewable job with no PR (e.g. `claimed` or `worktree_ready` state, `pr_number None`) still exits 2 "verify-issue first" — D2/D11 preserved. `pr_number`/`pr_url` are set atomically by `persist_pr_opened` (one `set_job_runtime` rebuild before the `pr_opened` `set_job_state`), so the `pr_number.is_none()` discriminant is reliable. No locked decision weakened (D2/D11 honored — the early operator exit-2 still fires for the real not-reviewable case; reconciled with D3 exactly as Task-3 reconciled `open_pr`'s internal ordering); `plan_gate.rs`/`pr_lifecycle.rs` byte-UNCHANGED; cumulative `453 passed, 1 ignored` unchanged (no new tests — the fix is covered by the slice50 e2e idempotency assertion). Committed 2ea3f39. Plan synced: Task-5 Step 3 code block (`run_open_pr_issue`) updated to include the WHY comment + refined condition byte-identical to the committed code; Step 3 prose updated to note the `&& pr_number.is_none()` refinement and WHY.

### Task 6 — `slice50_e2e.sh` grep option-vs-pattern portability failure on GNU grep 3.11

**Defect:** The plan-verbatim `slice50_e2e.sh` used `grep -qF "- issue number: 50"` to assert the Smoke Test minimum field in the composed PR body. On GNU grep 3.11 a pattern beginning with `-` is parsed as an option (not a literal string), causing grep to fail with a "invalid option" error regardless of the file contents. This broke the e2e script unconditionally on the CI host. The only grep in the script whose pattern starts with `-` is this one (line 237 in the committed script; all other `grep -qF` patterns start with `"` enclosing a non-`-` character). The defect was plan-verbatim (faithfully transcribed from the authored plan) and was caught during Task-6 e2e execution.

**Resolution (plan==code):** `grep -qF -- "- issue number: 50"` (POSIX `--` end-of-options marker before the pattern; the `--` instructs grep to treat everything following as a non-option argument). Test-script-only change; no `open_pr` / `plan_gate.rs` / `pr_lifecycle.rs` / locked-decision change. No new unit tests (the e2e is opt-in `OVERMIND_E2E=1`). Committed 5479e42; cumulative `453 passed, 1 ignored` unchanged. Plan synced: Task-6 Step 1 code block (`slice50_e2e.sh`) updated to `grep -qF -- "- issue number: 50"` byte-identical to the committed script.
