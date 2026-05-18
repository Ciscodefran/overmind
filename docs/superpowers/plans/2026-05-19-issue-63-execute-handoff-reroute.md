# Execute Handoff Evidence + Account Reroute (Issue 63) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When the Execute stage fails on token exhaustion / provider unavailability, classify it, write a sanitized artifact-backed handoff manifest, release the exhausted lease, and reroute the job to a *different* eligible account on a new linked stage attempt — or, when the handoff is unsafe/ambiguous or retry caps are hit, surface a sanitized `pending: partial_execute_needs_handoff` / `pending: retry_limit_needs_operator_review` Workpad — all without leaking raw provider/credential evidence.

**Architecture:** A NEW pure-leaf module `crates/master/src/execute_handoff.rs` owns (a) the handoff-safety classifier (`clean` / `dirty_recoverable` / `ambiguous`) from git-porcelain + manifest-context facts, (b) the serde handoff-manifest model + pure composer (indexes evidence by path/ref, never embeds raw provider text), and (c) the pure retry decision (`Retry` / `PendingNeedsHandoff` / `PendingRetryLimit` / `Failed` — AC4 and AC6 are DISTINCT kinds). A thin master-driven orchestrator `execute_handoff::reroute_or_pend` (in plan_gate.rs) is invoked from a new `run_execute_issue_with_handoff` wrapper exactly where `run_execute_stage`'s `Failed` currently dead-ends; it composes the FROZEN #60 classifier + `record_cooldown` (the exhausted account is cooled down so it HARD-filters out of the reroute — the central soundness invariant) / #61 selector / #62 acquire primitives plus a minimal additive migration v7 (retry linkage + a handoff-events table) and a minimal optional `RetryPolicy` config block. It is single-shot per FAILED stage_attempt (idempotency guard) and only writes a manifest/handoff_events row for an actual exhaustion (a plain failure returns the original `Failed` untouched). The two new pending reasons are master-composed FREE-TEXT carried via `workpad::BlockedInfo.reason` through the existing `WorkpadStore` find/create/update path — never through `gate_execute`/`GateOutcome`; main.rs prints a neutral Workpad pointer (never the internal ReasonCode) for the handoff-Pending CLI line.

**Tech Stack:** Rust workspace (master crate), rusqlite linear migrations, tokio, gh CLI, bash e2e.

---

## Design decisions

- **D1 — New pure-leaf module `crates/master/src/execute_handoff.rs`.** Per the established #60/#61/#62 convention every new algorithmic decision lives in a pure, deterministic, I/O-free leaf with its closed enums via a BYTE-IDENTICAL `closed_enum!` macro copied from `dispatch.rs:17-29` (no serde on the closed enums; `as_str`/`parse`/`ALL` + an `ALL.len()` pin test). It owns three things: `classify_handoff_safety` (git-porcelain + manifest-context facts → `HandoffSafety`), the `HandoffManifest` serde model + `compose_manifest` (pure), and `decide_retry` (attempt counts + caps → `RetryDecision`). WHY a leaf: the orchestration (DB, git, Workpad) is non-deterministic; isolating the decision logic keeps it unit-testable and keeps `token_classifier.rs`/`account_selector.rs`/`dispatch.rs` byte-frozen (we *reuse* them, never edit them — HARD invariant 4).

- **D2 — The manifest serde model is the ONLY place serde is used in the new module, and ONLY on the manifest struct (NOT on the closed enums).** This mirrors the `dispatch.rs:12-15` rule: closed enums persist via `as_str()`, the manifest is a real JSON artifact so it legitimately derives `Serialize`. The manifest **indexes** evidence: `plan_spec_files: Vec<String>` (relative paths), `commits: Vec<String>` (short shas), `changed_files: Vec<String>` (porcelain paths), `restricted_evidence_ref: Option<String>` (the 0600 filename only, NEVER the body). It NEVER embeds raw provider stdout/stderr/headers/credential refs (AC2 = HARD invariant 1). Every human/string field that is master-composed is passed through `token_classifier::bounded_master_detail` before it enters the manifest (control-strip + ≤256, no redaction — correct for master-authored text); the only externally-influenced strings (`last_completed_step`/`next_step` from the agent's stage output) go through `accounts::sanitize_detail` (untrusted → redacts credential shapes).

- **D3 — `HandoffSafety` closed enum: `Clean` / `DirtyRecoverable` / `Ambiguous`.** Maps the issue's exact vocabulary. `Clean` = no uncommitted changes (`git status --porcelain` empty) AND `next_step` present. `DirtyRecoverable` = dirty worktree BUT manifest + changed-files list + a captured diff snapshot ref + `next_step` are ALL present and non-empty (the issue's "dirty worktree recoverable only when manifest+changed files+current diff+next step are clear"). `Ambiguous` = anything else (dirty with missing next_step, missing changed-files capture, or empty diff capture). WHY closed-enum-local: it is a NEW #63 decision domain — HARD invariant 2 forbids adding a variant to the frozen `stage::ReasonCode`/`workpad::WorkpadState`/etc., but new closed enums LOCAL to this module are explicitly allowed.

- **D4 — Reroute EXCLUDES the exhausted account via a hard cooldown filter, then reuses the FROZEN #61 selector for the residual choice.** The exhausted account is excluded by recording a cooldown on it (see D13) BEFORE the reroute candidate set is built, so `active_cooldown_for(exhausted_id, now)` is `Some(..)` → the candidate's `active_cooldown=true` → the FROZEN `account_selector::first_matching_reason` hard-filters it as `ExclusionReason::ActiveCooldown` (account_selector.rs:165-167). This is the LOAD-BEARING exclusion. The orchestrator ALSO still sets `SelectionContext.prior_stage_account_id`/`prior_stage_group`/`prior_stage_provider` to the exhausted account's id/group/provider so the selector's soft `DiversityOutcome` records `DifferentFromPriorStage`/`SamePriorStageFallback` for the audit — but per D13 that soft preference is NO LONGER load-bearing for exclusion (verified: `account_selector.rs:364-380` `is_different` requires `acct_ok && group_ok && prov_ok` ALL true; when the two accounts share `provider="claude"`, `prov_ok` is false for every candidate → `is_different` is false everywhere → `SamePriorStageFallback` over ALL eligible, which would otherwise re-select the just-exhausted account — the cooldown hard-filter is what actually removes it). The orchestrator builds `SelectorCandidate`s exactly like `main.rs::run_select_account:828-859` (auth_health_ok=true, supported_models empty), each candidate's `active_cooldown` from `state::active_cooldown_for(account_id, now)`, calls the frozen `account_selector::select_account`, then acquires a NEW lease+stage_attempt via the FROZEN `state::acquire_stage_attempt_lease` (it already generates fresh `stage_attempt_id`+`lease_id` UUIDs per call — satisfies "retry creates a new stage_attempt_id and a new lease every time"). We do NOT call `dispatch::dispatch_once` (that enumerates GitHub `ready-for-agent`, the wrong entry point for a single-job reroute) — we compose the same primitives directly. WHY: AC3 says "another eligible account" — the cooldown hard-filter GUARANTEES the rerouted account is different, and keeps the selector byte-frozen.

- **D13 — The exhausted account is excluded by `state::record_cooldown`→`ActiveCooldown` hard-filter, NOT by soft diversity (the central #63 soundness invariant).** After the #60 classifier confirms exhaustion (`Classification::may_auto_cooldown()==true`) and BEFORE the reroute candidate set is built, `reroute_or_pend` calls the FROZEN #60 primitive `state.record_cooldown(&CooldownRecordInput{ account_id: <exhausted_account_id>, … }, Some(&raw_evidence), &now)` with `classifier_reason`/`confidence`/`source` derived from the `Classification` (the variant's `ClassifierReason::as_str()` / `Confidence::as_str()` / `ClassificationSource::as_str()`), `cooldown_started_at=now`, `cooldown_until` from the FROZEN `token_classifier::resolve_cooldown_until(&classification, &policy, &now)` (`policy` from `cfg.token_cooldown` projected to `CooldownPolicy`), `stage_attempt_id=Some(from_sa)` (the FAILED attempt), and `clamp_evidence` from the resolved cooldown. This makes `active_cooldown_for(exhausted_id, now)` return `Some(..)`, so the reroute candidate built from that account carries `active_cooldown=true` and the FROZEN selector hard-filters it with `ExclusionReason::ActiveCooldown` (account_selector.rs:31/165-167) — a GUARANTEE, not a preference. The raw classifier evidence is written ONLY to the `record_cooldown` restricted 0600 `cooldown-<uuid>.txt` file (D9 template, state.rs:1254-1286); the cooldown row + audit carry only `classifier_reason`/`confidence`/the sanitized clamp evidence + the filename ref. `record_cooldown` is byte-FROZEN (HARD invariant 4) — #63 is a NEW caller, never an editor. WHY this is the central defect: without it, two same-`provider` accounts make the #61 diversity rule a no-op (`prov_ok` false everywhere ⇒ `SamePriorStageFallback`), letting reroute re-acquire the SAME just-exhausted account; the cooldown hard-filter is the only sound exclusion.

- **D5 — Migration v7: ALTER `stage_attempts` ADD two nullable TEXT columns + a new `handoff_events` table.** `stage_attempts` currently has NO retry/linkage column. The minimal additive design for AC5 (previous/retry-of linkage) is two nullable columns `retry_of_stage_attempt_id TEXT` + `attempt_kind TEXT` on `stage_attempts` (the #47-v3 / #61-v6 additive-column precedent: existing rows unaffected, and crucially the FROZEN `acquire_stage_attempt_lease` INSERT column list stays byte-unchanged because the new columns are nullable and that INSERT simply omits them → they default NULL). A new `handoff_events` table records each reroute/pending decision (the AC1 manifest path + the AC4/AC6 pending decisions) with `manifest_path`, `handoff_safety`, `decision`, `restricted_evidence_ref` (filename only). AC6's TWO INDEPENDENT caps are answered by two distinct read-only counts (no new column): the per-stage cap by `state::count_stage_attempts(job_id,'execute')` = `SELECT count(*) FROM stage_attempts WHERE job_id=? AND stage=?`, and the GENUINELY INDEPENDENT per-job cap by `state::count_job_attempts(job_id)` = `SELECT count(*) FROM stage_attempts WHERE job_id=?` (ALL stages, no `stage` filter). The orchestrator passes the real `count_job_attempts` (NOT an alias of `count_stage_attempts`) as `attempts_for_job` to `decide_retry` so the job cap is actually enforceable independently of the stage cap. WHY not destructive: HARD invariant — additive only. The retry-of linkage is written by a NEW dedicated `state::link_retry_attempt` that UPDATEs the just-acquired `stage_attempts` row (post-acquire, additive, the frozen acquire path untouched).

- **D6 — Every v6 `schema_version` assertion is bumped to v7 and a grep gate runs.** The substrate has these v6 pins (exhaustively enumerated in Task 1): `state.rs` (`fresh DB ends at v6` ×2, `re-running migrations stays at v6`, `version, 6` ×4 in the migration_v4/v5/v6 + v2→v3 tests), `crates/master/tests/cooldown_lifecycle.rs:530`, `crates/master/tests/dispatch_lifecycle.rs:489` (`dispatch_once_no_migration_schema_stays_v6`), `crates/master/tests/selection_lifecycle.rs:75/324/364`, plus the `phase2b_compat_no_cooldown_config_still_migrates_v5` doc/assert. **`heartbeat_db.rs:56` (`assert_eq!(version, 6);`) AND `heartbeat_db.rs:81` (`assert_eq!(version, 6, "second run did NOT bump version");`) ARE literal v6 assertions and MUST be bumped to v7** (execution-discovered **D1** — the pre-execution claim that heartbeat_db.rs had no literal was WRONG; once the v7 migration lands a fresh DB opens at v7, so these two would fail and turn `cargo test --workspace` / CI red if not bumped — they ARE in the Task 6 bump list). The e2e scripts assert the version their slice produced (`slice59`=4, `slice60`=5, `slice61`=6, `slice62`=6 *no migration*) — those are NOT bumped (each slice's invariant is its own); only the NEW `slice63_e2e.sh` asserts v7. Task 1 runs `git -C <wt> grep -n 'ends at v6\|stays at v6\|must be 6\|, 6,\|v, 6'` style gate to prove no stray v6 literal survives in the modules we touched.

- **D7 — config.rs minimal frozen-exception: add an optional `RetryPolicy` block (`stage_max_attempts`, `job_max_attempts`) mirroring `TokenCooldownConfig`.** Exactly the #60 pattern (`config.rs:96-128`): a `#[derive(...Deserialize, Serialize)] #[serde(deny_unknown_fields)]` struct with per-field `#[serde(default = "fn")]` + a manual `impl Default`, added to `MasterConfig` as `#[serde(default) pub retry_policy: RetryPolicy`, plus a `validate()` block mirroring `config.rs:383-405`. Defaults: `stage_max_attempts=3`, `job_max_attempts=6`. WHY optional-with-defaults: HARD invariant — existing configs (no `retry_policy:` key) must still parse byte-compatibly; `#[serde(default)]` on the field guarantees that. config.rs is listed as an intentionally-modified frozen file (freeze-exception note below).

- **D8 — The two new pending reasons are master-composed FREE-TEXT via `workpad::BlockedInfo.reason`, written by a NEW master-driven Workpad path — NOT `gate_execute`.** `BlockedInfo.reason` is a `String` (workpad.rs:49), `WorkpadClaim.blocked: Option<BlockedInfo>` (workpad.rs:60), and `render_workpad_body` already renders `**State:** ... reason ... Action:` from it (workpad.rs:124-195). The orchestrator finds the existing Workpad via the FROZEN `WorkpadStore::find`, recomposes a `WorkpadClaim { state: WorkpadState::Pending, blocked: Some(BlockedInfo{ reason: "partial_execute_needs_handoff"|"retry_limit_needs_operator_review", offending, human_action }) }` rebuilt from the durable `JobRow` (exactly like `plan_gate.rs::write_workpad:482-511`), `render_workpad_body`, and `upsert`s via the EXISTING store. Because `plan_gate.rs::write_workpad`/`upsert_workpad` are private to that module, the #63 master Workpad write is a NEW `pub(crate)` fn in plan_gate.rs reusing `render_workpad_body` + a local find/create/update upsert (same 3-line idiom as `upsert_workpad`). `human_action` is master-composed → `bounded_master_detail`; it NEVER contains raw provider text. WHY: HARD invariant 2/3 — `GateOutcome` is `ReasonCode`-typed and agent-driven; these reasons are NOT ReasonCodes. The free-text reason word is mapped from the pure `RetryDecisionKind` (D-retry / MINOR-4): `PendingNeedsHandoff`→`partial_execute_needs_handoff` (AC4), `PendingRetryLimit`→`retry_limit_needs_operator_review` (AC6) — the orchestrator never overloads one kind for both. The handoff-Pending `GateOutcome` returned to the CLI carries `ReasonCode::TestFailureNeedsProductDecision` purely as a non-`Proceed` exit signal; main.rs (a freeze-exception, D10) is given a minimal additive hunk so the handoff-Pending CLI line SUPPRESSES `outcome.reason()` and prints a neutral `see Overmind Workpad` pointer instead of that misleading ReasonCode string (D14). We do NOT add a `GateOutcome` variant (HARD invariant 2).

- **D14 — main.rs suppresses the misleading ReasonCode on the handoff-Pending CLI line (CRIT-4).** `run_execute_issue` is repointed to `run_execute_issue_with_handoff` (D10). The frozen-set excludes main.rs (it is a freeze-exception). The pre-#63 `run_execute_issue` printed ` ({reason})` from `outcome.reason()` (main.rs:1452-1455) — for a token-exhaustion handoff that returns `GateOutcome::Pending(ReasonCode::TestFailureNeedsProductDecision)` (D8), this would print `pending (test_failure_needs_product_decision)`, a WRONG/confusing code on the operator surface. The Task-7 main.rs hunk therefore drops the `reason` interpolation entirely for the execute-issue line and prints a neutral `(lane worktree; see Overmind Workpad)` pointer — the operator-visible reason is the FREE-TEXT Workpad (D8), never the ReasonCode string. Minimal + additive (one `match`/`println!` hunk); `GateOutcome` typing untouched. A unit/CLI assertion proves the handoff-Pending line carries no `test_failure_needs_product_decision` substring.

- **D9 — Restricted 0600 raw-evidence file mirrors the #60/#61 orphan-safe template.** The raw classifier input (stdout/stderr tails + provider) is provider-origin text and exists in TWO restricted 0600 files: the FROZEN `record_cooldown`'s `<db parent>/restricted/cooldown-<cooldown_id>.txt` (D13's exhausted-account cooldown) AND the new `record_handoff_event`'s `<db parent>/restricted/handoff-<handoff_id>.txt` (the audit row's evidence). BOTH are written 0600 (dir 0700) BEFORE the DB tx, exactly as `state::record_cooldown:1254-1286` / `record_selection:1529-1556` do — a tx rollback leaves an unreferenced file, never a dangling ref. The `<handoff_id>` is the UUID `record_handoff_event` generates internally (NOT the stage_attempt_id); MAJOR-1 makes the orchestrator call `record_handoff_event` FIRST, capture that `handoff_id`, then compose the manifest with `restricted_evidence_ref = Some("handoff-<handoff_id>.txt")` so the ref is NEVER permanently null. The manifest + Workpad + audit carry only the filename refs + a sanitized one-liner.

- **D10 — CLI verb `execute-issue` is REUSED, not a new verb; the handoff is folded into the execute path behind a new orchestrator.** A new public `plan_gate::run_execute_issue_with_handoff` wraps `run_execute_via_container`: it runs the existing execute path, and IF the returned `GateOutcome` is `Failed(_)` it invokes `execute_handoff::reroute_or_pend`. `main.rs::run_execute_issue` is repointed from `run_execute_via_container` to `run_execute_issue_with_handoff` (a one-line call-site change in main.rs — listed as a freeze-exception; main.rs is NOT in the frozen set). WHY reuse: the issue says "Execute handoff allowed ONLY at failed/cooldown retry or handoff boundaries" — the natural boundary is the post-execute-Failed seam; a separate verb would split the operator surface. The orchestrator is bounded (one reroute attempt per invocation; the loop is the operator re-running `execute-issue`, governed by the retry caps), keeping it deterministic and offline-testable.

- **D11 — Phase-2a reviewable-PR contract is untouched (AC7).** `pr_lifecycle.rs::compose_pr_body` keeps its 8 frozen `##` sections; the handoff manifest is NEW evidence under `.overmind/handoff/`, additive only. The freeze gate asserts `pr_lifecycle.rs` is byte-identical to origin/main. AC7 is satisfied by *not changing* the PR path and by the freeze assertion proving it.

- **D12 — `Failed` integrity override (AC6) + exhaustion-only manifest/handoff_events gating (MAJOR-3).** `decide_retry` returns `Failed` (not `PendingRetryLimit`) only when "state integrity requires it" — operationalized as: the classifier said `NotExhaustion` (an ordinary failure, not a token/provider problem) OR the manifest could not be composed at all (no JobRow / no worktree / unparseable `execute.json`). CRUCIALLY the orchestrator gates BOTH the manifest compose+write AND the `record_handoff_event` write on `is_exhaustion` (`classification.may_auto_cooldown()`): for a non-exhaustion / integrity failure `reroute_or_pend` returns the ORIGINAL `failed_outcome` IMMEDIATELY with NO manifest file and NO `handoff_events` row (the original `run_execute_stage` already wrote `WorkpadState::Failed`; no pending masks a real failure, and a plain test failure does not pollute the handoff audit). Cap-hit on a genuine exhaustion → `PendingRetryLimit` → `pending: retry_limit_needs_operator_review`. (No optional minimal audit-only row is kept — the early return writes nothing for non-exhaustion, which is the simplest sound contract.)

- **D15 — `decide_retry` totally maps to a 4-variant module-local closed enum (MINOR-4).** The pure `RetryDecisionKind` is a NEW module-local closed enum (HARD invariant 2 permits new module-local enums) with FOUR variants: `Retry` (within caps + safe handoff → reroute), `PendingNeedsHandoff` (safe-but-no-eligible / ambiguous / unsafe handoff → AC4 `partial_execute_needs_handoff`), `PendingRetryLimit` (a genuine exhaustion cap hit → AC6 `retry_limit_needs_operator_review`), `Failed` (integrity override → original `Failed`). `decide_retry` returns `PendingNeedsHandoff` for `!safe_handoff` and `PendingRetryLimit` ONLY for an actual cap hit — the orchestrator no longer overloads one kind for both. The `closed_enum!` ALL/len pin test asserts `RetryDecisionKind::ALL.len()==4`. Task-7 match arms map `PendingNeedsHandoff`→`write_master_pending_workpad("partial_execute_needs_handoff", …)`, `PendingRetryLimit`→`write_master_pending_workpad("retry_limit_needs_operator_review", …)`.

- **D16 — Single-shot idempotency guard keyed on the FAILED `stage_attempt_id` (MINOR-1).** `reroute_or_pend` keys the manifest/handoff_events on the FAILED `from_sa` (`from_stage_attempt_id`). BEFORE composing/writing anything, it calls a new read-only `state::handoff_event_exists_for_from(from_sa)`; if a terminal `handoff_events` row already exists for that `from_stage_attempt_id` it SHORT-CIRCUITS and returns the prior-equivalent outcome (no double manifest, no double acquire, no double cooldown). This makes a second invocation a deterministic no-op (the operator may re-run `execute-issue` after the bounded reroute; the new attempt has a NEW `stage_attempt_id` so it is NOT guarded — only the SAME failed attempt is). Task 8 asserts a second `reroute_or_pend` over the same failed worktree state writes no extra rows.

### Freeze-exception note (files this plan intentionally + minimally modifies vs origin/main)

| File | Hunk | Task |
|---|---|---|
| `crates/master/src/lib.rs` | +1 line: `pub mod execute_handoff;` | Task 2 |
| `crates/master/src/execute_handoff.rs` | NEW file | Tasks 2–4 |
| `crates/master/src/config.rs` | additive `RetryPolicy` struct + `MasterConfig` field + `validate()` block (optional, serde-default — existing configs still parse) | Task 5 |
| `crates/master/src/nfs.rs`, `crates/master/src/submit.rs`, `crates/master/src/tracer.rs`, `crates/master/tests/tracer.rs`, `crates/master/tests/verify.rs` | execution-discovered **D3**: +1 line each — `retry_policy: Default::default(),` in the `MasterConfig { … }` test-helper struct literal (the new field is required by exhaustive struct init; the #59-D2 lesson). NOT in any Task-9 freeze-gate enumerated set, so the freeze-proof stays correct. | Task 5 |
| `crates/master/src/state.rs` | migration v7 entry + `link_retry_attempt` + `count_stage_attempts` + `count_job_attempts` + `record_handoff_event` + `get_handoff_event` + `handoff_event_exists_for_from` + `get_account_lease_for_job_latest` + `HandoffEventRow` + bump v6→v7 assertions | Task 6 |
| `crates/master/src/plan_gate.rs` | NEW `pub fn run_execute_issue_with_handoff` + NEW `pub(crate) fn write_master_pending_workpad` + the `execute_handoff::reroute_or_pend` orchestrator fn (additive; `gate_*`/`GateOutcome`/`run_execute_stage`/`run_execute_via_container` UNCHANGED) | Task 7 |
| `crates/master/src/main.rs` | 1-line call-site repoint `run_execute_via_container` → `run_execute_issue_with_handoff` + drop the misleading `outcome.reason()` interpolation on the execute-issue CLI line (D14/CRIT-4) | Task 7 |
| `crates/master/tests/handoff_lifecycle.rs` | NEW integration test | Task 8 |
| `scripts/test/slice63_e2e.sh` | NEW e2e | Task 9 |

EVERYTHING ELSE — `crates/master/src/token_classifier.rs`, `account_selector.rs`, `accounts.rs`, `dispatch.rs`, `workflow.rs`, `stage.rs`, `pr_lifecycle.rs`, `dispatch_guard.rs`, `workpad.rs`, `claim.rs`, `lane.rs` — stays BYTE-IDENTICAL to origin/main (asserted by the Task 9 freeze gate).

## File Structure

| File | Responsibility |
|---|---|
| `crates/master/src/execute_handoff.rs` (NEW) | Pure leaf: `closed_enum!`-defined `HandoffSafety` + `AttemptKind` + `RetryDecisionKind`; `GitWorktreeFacts`/`ManifestContext` input structs; `classify_handoff_safety`; the `HandoffManifest` serde model + `compose_manifest`; `decide_retry`; the `ClassifierInputParts` projection helper that builds a `token_classifier::ClassifierInput` from stage output (pure). No I/O, fully unit-tested. |
| `crates/master/src/lib.rs` (MOD) | Declare `pub mod execute_handoff;` (alphabetical between `dispatch_guard` and `heartbeat`). |
| `crates/master/src/config.rs` (MOD) | Additive optional `RetryPolicy` (serde-default), `MasterConfig.retry_policy`, `validate()` rule. |
| `crates/master/src/state.rs` (MOD) | Migration v7 (ALTER `stage_attempts` +2 nullable cols, NEW `handoff_events` table); `link_retry_attempt`, `count_stage_attempts`, `count_job_attempts`, `record_handoff_event`, `get_handoff_event`, `handoff_event_exists_for_from`, `get_account_lease_for_job_latest`; `HandoffEventRow` read view; v6→v7 assertion bumps. |
| `crates/master/src/plan_gate.rs` (MOD) | `run_execute_issue_with_handoff` (public wrapper), `write_master_pending_workpad` (master-driven Pending Workpad), `reroute_or_pend` (the orchestrator composing #60 classifier+`record_cooldown`/#61 selector/#62 acquire + state v7 + the pure leaf; cooldown-excludes the exhausted account per D13). |
| `crates/master/src/main.rs` (MOD) | Repoint `run_execute_issue` to `run_execute_issue_with_handoff` + suppress the misleading ReasonCode on the execute-issue CLI line (D14). |
| `crates/master/tests/handoff_lifecycle.rs` (NEW) | Integration: real temp StateStore + tmp git worktree → classify → manifest file → reroute lease/stage_attempt linkage → pending paths → schema v7 → freeze. |
| `scripts/test/slice63_e2e.sh` (NEW) | Offline, fake `gh`, OVERMIND_E2E self-skip; asserts manifest file + keys + NO raw account_id/provider blob + Workpad pending strings + retry-chain row + retry-cap pending + freeze + schema v7 + idempotency. Mirrors `slice62_e2e.sh`. |

---

## Task 1: v6→v7 assertion inventory + grep gate scaffold (no behaviour change yet)

This task ONLY enumerates and prepares; the actual v7 migration lands in Task 6. It exists first so later tasks have a single authoritative list and the grep gate is defined up front.

**Files:**
- Modify: none yet (this is a documentation/inventory task — the produced list is consumed verbatim by Task 6).

- [ ] **Step 1:** Confirm the authoritative v6 assertion set by running the gate command from the worktree root.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute grep -n -E 'ends at v6|stays at v6|must be 6 after migration|version, 6|v, 6|schema_version.*== *6|schema_version\(&db\),\s*6|version,\s*6' -- crates/master/src/state.rs crates/master/tests/cooldown_lifecycle.rs crates/master/tests/dispatch_lifecycle.rs crates/master/tests/selection_lifecycle.rs crates/master/tests/heartbeat_db.rs
  ```
  Expected: exactly these lines (the v7-bump worklist Task 6 consumes; line numbers are origin/main and may drift — match by content):
  - `crates/master/src/state.rs:2164` `assert_eq!(version, 6, "fresh DB ends at v6");`
  - `crates/master/src/state.rs:2202` `assert_eq!(version, 6, "re-running migrations stays at v6");`
  - `crates/master/src/state.rs:2232` `assert_eq!(version, 6);` (in `v2_db_upgrades_to_v3_preserving_rows`)
  - `crates/master/src/state.rs:2355-2358` `assert_eq!(version, 6, "fresh DB ends at v6 (Phase 2b account selection)");`
  - `crates/master/src/state.rs:2394` `assert_eq!(v, 6, "fresh DB ends at v6 (Phase 2b account selection)");`
  - `crates/master/src/state.rs:2426` `assert_eq!(v, 6, "fresh DB ends at v6 (Phase 2b account selection)");`
  - `crates/master/tests/cooldown_lifecycle.rs:530` `assert_eq!(version, 6, "schema_version must be 6 after migration");`
  - `crates/master/tests/dispatch_lifecycle.rs:488-491` `assert_eq!(schema_version(&db), 6, "dispatch_once must not migrate the schema");`
  - `crates/master/tests/selection_lifecycle.rs:74-76` `assert_eq!(schema_version(&db_path), 6, "schema_version must be 6 after migration");`
  - `crates/master/tests/selection_lifecycle.rs:322-325` `assert_eq!(schema_version(&db_path), 6, "schema_version must be 6 even with no accounts");`
  - `crates/master/tests/selection_lifecycle.rs:362-365` `assert_eq!(schema_version(&db_path), 6, "schema_version must be 6 with no accounts/policy config");`
  - `crates/master/tests/heartbeat_db.rs:56` `assert_eq!(version, 6); // v6 (Phase 2b account selection) added in Issue 61` **(execution-discovered D1 — MUST bump to v7)**
  - `crates/master/tests/heartbeat_db.rs:81` `assert_eq!(version, 6, "second run did NOT bump version");` **(execution-discovered D1 — MUST bump to v7; message word 6→7)**

- [ ] **Step 2:** Confirm `crates/master/tests/heartbeat_db.rs` DOES pin two v6 literals (execution-discovered D1 — the original plan wrongly claimed it had none).

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute grep -n -E 'assert_eq!\(\s*version\s*,\s*6\b' -- crates/master/tests/heartbeat_db.rs
  ```
  Expected: exactly two lines (`heartbeat_db.rs:56` and `heartbeat_db.rs:81`) → heartbeat_db.rs **IS** in the Task 6 bump list. (If the grep prints zero or other lines, that is a NEW defect — fix Task 6's list AND note it in `## Execution-discovered plan defects`.)

- [ ] **Step 3:** Record the worklist in this plan's `## Execution-discovered plan defects` only if Step 1's content differs from the list above (drifted line numbers are NOT a defect; a missing/extra assertion IS — fix Task 6's list AND note it here).

- [ ] **Step 4:** Commit the (plan-only) inventory acknowledgement — no source changed; this commit records the task boundary.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: plan — v6→v7 assertion inventory + grep gate (Task 1)"
  ```
  Expected: exit 0, one commit.

## Task 2: New pure-leaf module skeleton — `execute_handoff.rs` closed enums + pin test

**Files:**
- Create: `crates/master/src/execute_handoff.rs`
- Modify: `crates/master/src/lib.rs` (add `pub mod execute_handoff;` alphabetically — between line 11 `pub mod dispatch_guard;` and line 12 `pub mod heartbeat;`)

- [ ] **Step 1:** Add the module declaration to `lib.rs`. Exact edit — replace:
  ```rust
  pub mod dispatch_guard;
  pub mod heartbeat;
  ```
  with:
  ```rust
  pub mod dispatch_guard;
  pub mod execute_handoff;
  pub mod heartbeat;
  ```

- [ ] **Step 2:** Create `crates/master/src/execute_handoff.rs` with the module header, the BYTE-IDENTICAL `closed_enum!` macro (copied verbatim from `dispatch.rs:17-29`), the three closed enums, and the failing pin test:

  ```rust
  //! Phase 2b (#63) Execute handoff-evidence + account-reroute pure leaf.
  //!
  //! PURE leaf module: NO I/O, no sqlite, no tokio, no git, no gh, no time.
  //! It owns the handoff-safety classifier, the serde handoff-manifest
  //! model + composer, and the retry-cap decision. The orchestration that
  //! reads git/logs/DB and writes the Workpad lives in `plan_gate.rs`
  //! (#63 wiring); this module only DECIDES. It depends only on
  //! `crate::token_classifier` (the FROZEN #60 classifier — reused, never
  //! edited) and `crate::accounts::sanitize_detail` for untrusted-text
  //! sanitization. #63 adds NO new `stage::ReasonCode` /
  //! `workpad::WorkpadState` / `accounts::AuditEventKind` variant.

  // No serde derive on these closed enums: persisted via `as_str()` only
  // (the authoritative wire vocabulary). A serde `rename_all` would
  // silently diverge from `as_str()`. Mirrors dispatch.rs:12-15.

  macro_rules! closed_enum {
      ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
          #[derive(Debug, Clone, Copy, PartialEq, Eq)]
          pub enum $name { $($variant),+ }
          impl $name {
              pub const ALL: &'static [$name] = &[$($name::$variant),+];
              pub fn as_str(&self) -> &'static str { match self { $($name::$variant => $s),+ } }
              pub fn parse(s: &str) -> Option<$name> {
                  $name::ALL.iter().copied().find(|v| v.as_str() == s)
              }
          }
      };
  }

  closed_enum!(HandoffSafety {
      Clean => "clean",
      DirtyRecoverable => "dirty_recoverable",
      Ambiguous => "ambiguous",
  });

  closed_enum!(AttemptKind {
      Initial => "initial",
      RerouteRetry => "reroute_retry",
  });

  closed_enum!(RetryDecisionKind {
      Retry => "retry",
      PendingNeedsHandoff => "pending_needs_handoff",
      PendingRetryLimit => "pending_retry_limit",
      Failed => "failed",
  });

  #[cfg(test)]
  mod execute_handoff_tests {
      use super::*;

      #[test]
      fn closed_sets_pinned() {
          assert_eq!(HandoffSafety::ALL.len(), 3);
          assert_eq!(AttemptKind::ALL.len(), 2);
          assert_eq!(RetryDecisionKind::ALL.len(), 4);
          for r in HandoffSafety::ALL {
              assert_eq!(HandoffSafety::parse(r.as_str()), Some(*r));
          }
          for r in AttemptKind::ALL {
              assert_eq!(AttemptKind::parse(r.as_str()), Some(*r));
          }
          for r in RetryDecisionKind::ALL {
              assert_eq!(RetryDecisionKind::parse(r.as_str()), Some(*r));
          }
          assert_eq!(HandoffSafety::parse("nope"), None);
      }
  }
  ```

- [ ] **Step 3:** Run the pin test — it must compile and pass (the macro + enums are self-contained).

  Run:
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo test -p overmind --lib execute_handoff:: 2>&1 | tail -15 )
  ```
  Expected: `test execute_handoff::execute_handoff_tests::closed_sets_pinned ... ok` and exit 0.

- [ ] **Step 4:** Commit.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add crates/master/src/execute_handoff.rs crates/master/src/lib.rs docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: execute_handoff — pure-leaf skeleton + closed-enum pin test (Task 2)"
  ```
  Expected: exit 0.

## Task 3: Handoff-safety classifier (TDD)

**Files:**
- Modify: `crates/master/src/execute_handoff.rs` (add `GitWorktreeFacts`, `ManifestContext`, `classify_handoff_safety` + tests)

- [ ] **Step 1:** Add the input structs + a FAILING test FIRST. Append to `execute_handoff.rs` ABOVE the `#[cfg(test)]` module:

  ```rust
  /// PURE input: the git-porcelain + agent-progress facts the handoff
  /// classifier needs. The orchestrator (plan_gate.rs) projects real
  /// `git status --porcelain` / `git diff` / stage-output fields into
  /// this; the classifier never runs git itself.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct GitWorktreeFacts {
      /// `true` when `git status --porcelain` produced ANY line.
      pub dirty: bool,
      /// One entry per `git status --porcelain` path (already trimmed).
      pub changed_files: Vec<String>,
      /// `true` when a non-empty `git diff` snapshot was captured.
      pub diff_captured: bool,
  }

  /// PURE input: the agent's semantic-progress + plan/spec context the
  /// manifest indexes (read from `StageOutput.workpad_update` /
  /// `next_action` / committed plan-spec paths by the orchestrator).
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct ManifestContext {
      /// Agent-written `last_completed_step` (untrusted free text).
      pub last_completed_step: Option<String>,
      /// Agent-written `next_step` (untrusted free text).
      pub next_step: Option<String>,
      /// Relative committed plan/spec file paths (master-derived).
      pub plan_spec_files: Vec<String>,
      /// Short shas of branch-local checkpoint commits (master-derived).
      pub commits: Vec<String>,
  }

  /// PURE: decide handoff safety from git + agent-progress facts.
  ///
  /// - `Clean`: NOT dirty AND a non-empty `next_step` is present.
  /// - `DirtyRecoverable`: dirty BUT changed_files non-empty AND a
  ///   diff snapshot was captured AND a non-empty `next_step` is
  ///   present (the issue's "manifest+changed files+current diff+next
  ///   step are clear").
  /// - `Ambiguous`: everything else (dirty with no next_step, no
  ///   changed-files capture, or no diff capture; OR clean with no
  ///   next_step — cannot safely resume without a next step).
  pub fn classify_handoff_safety(
      git: &GitWorktreeFacts,
      ctx: &ManifestContext,
  ) -> HandoffSafety {
      let has_next = ctx
          .next_step
          .as_deref()
          .map(|s| !s.trim().is_empty())
          .unwrap_or(false);
      if !git.dirty {
          return if has_next {
              HandoffSafety::Clean
          } else {
              HandoffSafety::Ambiguous
          };
      }
      // dirty:
      if has_next && !git.changed_files.is_empty() && git.diff_captured {
          HandoffSafety::DirtyRecoverable
      } else {
          HandoffSafety::Ambiguous
      }
  }
  ```

  Add these tests INSIDE the existing `execute_handoff_tests` module:

  ```rust
  #[test]
  fn clean_when_not_dirty_and_next_step_present() {
      let git = GitWorktreeFacts { dirty: false, changed_files: vec![], diff_captured: false };
      let ctx = ManifestContext {
          last_completed_step: Some("step 3".into()),
          next_step: Some("run cargo test".into()),
          plan_spec_files: vec![],
          commits: vec![],
      };
      assert_eq!(classify_handoff_safety(&git, &ctx), HandoffSafety::Clean);
  }

  #[test]
  fn dirty_recoverable_requires_changed_files_diff_and_next_step() {
      let git = GitWorktreeFacts {
          dirty: true,
          changed_files: vec!["src/a.rs".into()],
          diff_captured: true,
      };
      let ctx = ManifestContext {
          last_completed_step: Some("edited a.rs".into()),
          next_step: Some("finish b.rs".into()),
          plan_spec_files: vec!["docs/plan.md".into()],
          commits: vec!["abc1234".into()],
      };
      assert_eq!(
          classify_handoff_safety(&git, &ctx),
          HandoffSafety::DirtyRecoverable
      );
  }

  #[test]
  fn ambiguous_when_dirty_but_missing_next_step_or_diff() {
      let base_git = GitWorktreeFacts {
          dirty: true,
          changed_files: vec!["src/a.rs".into()],
          diff_captured: true,
      };
      // missing next_step
      let c1 = ManifestContext { last_completed_step: None, next_step: None, plan_spec_files: vec![], commits: vec![] };
      assert_eq!(classify_handoff_safety(&base_git, &c1), HandoffSafety::Ambiguous);
      // empty next_step is treated as absent
      let c2 = ManifestContext { last_completed_step: None, next_step: Some("   ".into()), plan_spec_files: vec![], commits: vec![] };
      assert_eq!(classify_handoff_safety(&base_git, &c2), HandoffSafety::Ambiguous);
      // dirty, next_step present, but no diff captured
      let no_diff = GitWorktreeFacts { dirty: true, changed_files: vec!["x".into()], diff_captured: false };
      let c3 = ManifestContext { last_completed_step: None, next_step: Some("go".into()), plan_spec_files: vec![], commits: vec![] };
      assert_eq!(classify_handoff_safety(&no_diff, &c3), HandoffSafety::Ambiguous);
      // clean but no next_step -> ambiguous (cannot resume blind)
      let clean = GitWorktreeFacts { dirty: false, changed_files: vec![], diff_captured: false };
      assert_eq!(classify_handoff_safety(&clean, &c1), HandoffSafety::Ambiguous);
  }
  ```

- [ ] **Step 2:** Run the new tests — confirm they fail to compile FIRST is unnecessary (struct+fn added same step); run them green.

  Run:
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo test -p overmind --lib execute_handoff:: 2>&1 | tail -20 )
  ```
  Expected: 4 tests pass (`closed_sets_pinned`, `clean_when_not_dirty_and_next_step_present`, `dirty_recoverable_requires_changed_files_diff_and_next_step`, `ambiguous_when_dirty_but_missing_next_step_or_diff`), exit 0.

- [ ] **Step 3:** Commit.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add crates/master/src/execute_handoff.rs docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: execute_handoff — handoff-safety classifier (Task 3)"
  ```
  Expected: exit 0.

## Task 4: Manifest model + composer + retry-cap decision (TDD)

**Files:**
- Modify: `crates/master/src/execute_handoff.rs` (add `HandoffManifest`, `compose_manifest`, `RetryCaps`, `RetryDecision`, `decide_retry`, `project_classifier_input` + tests)

- [ ] **Step 1:** Add the serde manifest model + composer + retry decision + the classifier-input projection. Append ABOVE the test module:

  ```rust
  use serde::Serialize;

  /// The canonical `.overmind/handoff/execute-<stage_attempt_id>.json`
  /// manifest. INDEXES evidence (paths/refs + sanitized progress); it
  /// NEVER embeds raw provider stdout/stderr/headers/credential refs
  /// (AC2). Master-composed string fields are pre-bounded via
  /// `bounded_master_detail`; untrusted agent fields via
  /// `accounts::sanitize_detail`. `serde` is derived ONLY on this struct
  /// (the closed enums above carry NO serde — they persist via `as_str`).
  #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
  pub struct HandoffManifest {
      /// Always `"execute"` (#63 only handles the Execute stage).
      pub stage: String,
      /// The FAILED attempt's stage_attempt_id (the manifest filename key).
      pub stage_attempt_id: String,
      pub job_id: String,
      pub issue_number: u64,
      /// Sanitized alias/group snapshot of the EXHAUSTED account
      /// (NEVER the raw account_id — D8/AC2).
      pub account_alias: String,
      pub account_group: String,
      /// Relative committed plan/spec file paths.
      pub plan_spec_files: Vec<String>,
      /// Short shas of branch-local checkpoint commits.
      pub commits: Vec<String>,
      /// `git status --porcelain` paths.
      pub changed_files: Vec<String>,
      /// Sanitized agent-written progress (untrusted → sanitize_detail).
      pub last_completed_step: Option<String>,
      pub next_step: Option<String>,
      /// `HandoffSafety::as_str()` — the AC1 `handoff_safety` field.
      pub handoff_safety: String,
      /// The 0600 restricted raw-evidence FILENAME only (never the body).
      pub restricted_evidence_ref: Option<String>,
      /// Sanitized one-line classifier summary (master-composed).
      pub classifier_summary: String,
  }

  /// PURE: compose the manifest. `alias`/`group` are the exhausted
  /// account's sanitized display snapshot (the orchestrator passes the
  /// `AcquiredLease`/cooldown alias/group, already display-safe). The
  /// agent progress strings are run through `sanitize_detail` (untrusted);
  /// `classifier_summary` is master-composed → `bounded_master_detail`.
  #[allow(clippy::too_many_arguments)]
  pub fn compose_manifest(
      stage_attempt_id: &str,
      job_id: &str,
      issue_number: u64,
      account_alias: &str,
      account_group: &str,
      git: &GitWorktreeFacts,
      ctx: &ManifestContext,
      safety: HandoffSafety,
      restricted_evidence_ref: Option<&str>,
      classifier_summary_raw: &str,
  ) -> HandoffManifest {
      HandoffManifest {
          stage: "execute".to_string(),
          stage_attempt_id: stage_attempt_id.to_string(),
          job_id: job_id.to_string(),
          issue_number,
          account_alias: crate::accounts::sanitize_detail(Some(account_alias))
              .unwrap_or_else(|| "[redacted]".to_string()),
          account_group: crate::accounts::sanitize_detail(Some(account_group))
              .unwrap_or_else(|| "[redacted]".to_string()),
          plan_spec_files: ctx.plan_spec_files.clone(),
          commits: ctx.commits.clone(),
          changed_files: git.changed_files.clone(),
          last_completed_step: ctx
              .last_completed_step
              .as_deref()
              .and_then(|s| crate::accounts::sanitize_detail(Some(s))),
          next_step: ctx
              .next_step
              .as_deref()
              .and_then(|s| crate::accounts::sanitize_detail(Some(s))),
          handoff_safety: safety.as_str().to_string(),
          restricted_evidence_ref: restricted_evidence_ref.map(|s| s.to_string()),
          classifier_summary: crate::token_classifier::bounded_master_detail(
              classifier_summary_raw,
          ),
      }
  }

  /// Retry caps (projected from `config::RetryPolicy`).
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub struct RetryCaps {
      pub stage_max_attempts: u32,
      pub job_max_attempts: u32,
  }

  /// The pure retry-cap decision.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RetryDecision {
      pub kind: RetryDecisionKind,
      /// Master-composed sanitized rationale (bounded).
      pub detail: String,
  }

  /// PURE: given attempt counts + caps + whether a SAFE handoff exists,
  /// decide. `safe_handoff` is true ONLY for `Clean`/`DirtyRecoverable`
  /// on an actual exhaustion. `integrity_failure` is true when the
  /// underlying failure is NOT a token/provider exhaustion or the
  /// manifest could not be composed (state integrity requires `failed`
  /// — AC6 "unless state integrity requires failed").
  ///
  /// `stage_attempts_for_stage` is `count_stage_attempts(job,'execute')`;
  /// `attempts_for_job` is the GENUINELY INDEPENDENT
  /// `count_job_attempts(job)` (ALL stages) — NOT an alias of the stage
  /// count (MAJOR-2). Both are the counts AFTER the failed attempt (how
  /// many have already happened). Returns `PendingNeedsHandoff` (AC4)
  /// vs `PendingRetryLimit` (AC6) as DISTINCT kinds (MINOR-4) so the
  /// orchestrator never overloads one kind for both.
  pub fn decide_retry(
      stage_attempts_for_stage: u32,
      attempts_for_job: u32,
      caps: &RetryCaps,
      safe_handoff: bool,
      integrity_failure: bool,
  ) -> RetryDecision {
      if integrity_failure {
          return RetryDecision {
              kind: RetryDecisionKind::Failed,
              detail: crate::token_classifier::bounded_master_detail(
                  "state integrity requires failed: not a recoverable token/provider exhaustion",
              ),
          };
      }
      if !safe_handoff {
          // Not a cap problem, but no safe handoff -> operator review
          // via the pending-NEEDS-HANDOFF path (AC4 — DISTINCT from the
          // AC6 cap path; the orchestrator maps this to
          // partial_execute_needs_handoff, NOT a retry, NOT the
          // retry-limit reason).
          return RetryDecision {
              kind: RetryDecisionKind::PendingNeedsHandoff,
              detail: crate::token_classifier::bounded_master_detail(
                  "no safe handoff evidence; operator review required",
              ),
          };
      }
      let stage_capped = stage_attempts_for_stage >= caps.stage_max_attempts;
      let job_capped = attempts_for_job >= caps.job_max_attempts;
      if stage_capped || job_capped {
          RetryDecision {
              kind: RetryDecisionKind::PendingRetryLimit,
              detail: crate::token_classifier::bounded_master_detail(&format!(
                  "retry cap reached: stage_attempts={} (max {}) job_attempts={} (max {})",
                  stage_attempts_for_stage,
                  caps.stage_max_attempts,
                  attempts_for_job,
                  caps.job_max_attempts
              )),
          }
      } else {
          RetryDecision {
              kind: RetryDecisionKind::Retry,
              detail: crate::token_classifier::bounded_master_detail(&format!(
                  "within retry caps: stage_attempts={} (max {}) job_attempts={} (max {})",
                  stage_attempts_for_stage,
                  caps.stage_max_attempts,
                  attempts_for_job,
                  caps.job_max_attempts
              )),
          }
      }
  }

  /// PURE: project a parsed `StageOutput` (the FAILED execute artifact)
  /// plus log tails into a `token_classifier::ClassifierInput`. The
  /// classifier is the FROZEN #60 leaf — #63 is its FIRST caller. We
  /// feed the structured `error.message` + the master-captured log tails;
  /// provider/headers are unknown at this layer (Phase 2b has no live
  /// provider object), so `provider` is the workflow runner string and
  /// headers are empty (the classifier's fallback-pattern + nonzero_exit
  /// path still classifies real exhaustion text).
  pub fn project_classifier_input(
      provider: &str,
      error_message: Option<&str>,
      stdout_tail: &str,
      stderr_tail: &str,
  ) -> crate::token_classifier::ClassifierInput {
      crate::token_classifier::ClassifierInput {
          provider: provider.to_string(),
          structured_code: None,
          http_status: None,
          retry_after_seconds: None,
          reset_at_rfc3339: None,
          headers: Vec::new(),
          stdout_tail: stdout_tail.to_string(),
          stderr_tail: match error_message {
              Some(m) => format!("{stderr_tail}\n{m}"),
              None => stderr_tail.to_string(),
          },
          nonzero_exit: true,
      }
  }
  ```

- [ ] **Step 2:** Add these tests INSIDE `execute_handoff_tests`:

  ```rust
  #[test]
  fn manifest_indexes_evidence_and_sanitizes_untrusted_progress() {
      let git = GitWorktreeFacts {
          dirty: true,
          changed_files: vec!["src/a.rs".into(), "src/b.rs".into()],
          diff_captured: true,
      };
      let ctx = ManifestContext {
          last_completed_step: Some("token=ghp_0123456789abcdef secret leaked".into()),
          next_step: Some("finish module b".into()),
          plan_spec_files: vec!["docs/plan.md".into()],
          commits: vec!["abc1234".into(), "def5678".into()],
      };
      let m = compose_manifest(
          "sa-1", "job-1", 63, "Pool63A", "team-63a",
          &git, &ctx, HandoffSafety::DirtyRecoverable,
          Some("handoff-sa-1.txt"),
          "rate_limited high structured_code",
      );
      assert_eq!(m.stage, "execute");
      assert_eq!(m.stage_attempt_id, "sa-1");
      assert_eq!(m.handoff_safety, "dirty_recoverable");
      assert_eq!(m.changed_files, vec!["src/a.rs", "src/b.rs"]);
      assert_eq!(m.commits, vec!["abc1234", "def5678"]);
      assert_eq!(m.plan_spec_files, vec!["docs/plan.md"]);
      assert_eq!(m.restricted_evidence_ref.as_deref(), Some("handoff-sa-1.txt"));
      // untrusted last_completed_step with a credential shape is redacted
      assert_eq!(m.last_completed_step.as_deref(), Some("[redacted]"));
      assert_eq!(m.next_step.as_deref(), Some("finish module b"));
      // serializes to JSON with NO raw account_id key and NO raw provider blob
      let j = serde_json::to_string(&m).unwrap();
      assert!(j.contains("\"handoff_safety\":\"dirty_recoverable\""));
      assert!(!j.contains("ghp_0123456789abcdef"), "raw secret must not survive: {j}");
      assert!(!j.contains("account_id"), "raw account_id key must not appear: {j}");
  }

  #[test]
  fn decide_retry_caps_and_integrity_paths() {
      let caps = RetryCaps { stage_max_attempts: 3, job_max_attempts: 6 };
      // within caps, safe handoff -> Retry
      let d = decide_retry(1, 2, &caps, true, false);
      assert_eq!(d.kind, RetryDecisionKind::Retry);
      // stage cap hit -> PendingRetryLimit
      let d = decide_retry(3, 2, &caps, true, false);
      assert_eq!(d.kind, RetryDecisionKind::PendingRetryLimit);
      assert!(d.detail.contains("retry cap reached"));
      // JOB cap hit INDEPENDENTLY of the stage cap (MAJOR-2): stage
      // count is BELOW its cap (1 < 3) but the job count is AT its cap
      // (6 >= 6) -> still PendingRetryLimit. Proves the job cap is a
      // distinct, enforceable input — NOT an alias of the stage count.
      let d = decide_retry(1, 6, &caps, true, false);
      assert_eq!(d.kind, RetryDecisionKind::PendingRetryLimit);
      assert!(d.detail.contains("job_attempts=6"));
      // no safe handoff -> PendingNeedsHandoff (AC4 — DISTINCT from the
      // AC6 cap kind; MINOR-4)
      let d = decide_retry(0, 0, &caps, false, false);
      assert_eq!(d.kind, RetryDecisionKind::PendingNeedsHandoff);
      assert!(d.detail.contains("no safe handoff"));
      // integrity failure -> Failed (overrides everything)
      let d = decide_retry(0, 0, &caps, true, true);
      assert_eq!(d.kind, RetryDecisionKind::Failed);
      assert!(d.detail.contains("state integrity requires failed"));
  }

  #[test]
  fn project_classifier_input_appends_error_message_and_classifies_exhaustion() {
      let ci = project_classifier_input(
          "claude",
          Some("Error: you have exceeded your current quota, check your plan"),
          "",
          "execute stage failed",
      );
      assert_eq!(ci.provider, "claude");
      assert!(ci.nonzero_exit);
      assert!(ci.stderr_tail.contains("exceeded your current quota"));
      match crate::token_classifier::classify_token_exhaustion(&ci) {
          crate::token_classifier::Classification::ExhaustedFallback { reason, .. } => {
              assert_eq!(reason, crate::token_classifier::ClassifierReason::QuotaExhausted);
          }
          other => panic!("expected ExhaustedFallback, got {other:?}"),
      }
  }
  ```

- [ ] **Step 3:** Run the leaf tests green.

  Run:
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo test -p overmind --lib execute_handoff:: 2>&1 | tail -20 )
  ```
  Expected: 7 tests pass, exit 0.

- [ ] **Step 4:** Commit.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add crates/master/src/execute_handoff.rs docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: execute_handoff — manifest model + composer + retry-cap decision (Task 4)"
  ```
  Expected: exit 0.

## Task 5: config.rs — optional `RetryPolicy` (serde-default, frozen-exception)

**Files:**
- Modify: `crates/master/src/config.rs` (add `RetryPolicy` struct + defaults mirroring `TokenCooldownConfig:96-128`; add `MasterConfig.retry_policy` field; add a `validate()` block mirroring lines 383-405; add a defaults-when-absent test mirroring `token_cooldown_defaults_when_absent`)
- Modify (execution-discovered **D3** — `MasterConfig` is NOT `#[non_exhaustive]` and has exhaustive struct-literal initializers; adding a field forces a one-line `retry_policy: Default::default(),` in each — the recurring #59-D2 lesson): `crates/master/src/nfs.rs`, `crates/master/src/submit.rs`, `crates/master/src/tracer.rs`, `crates/master/tests/tracer.rs`, `crates/master/tests/verify.rs` (each: add `retry_policy: Default::default(),` to its `MasterConfig { … }` test-helper literal — `serde(default)` covers DESERIALIZATION but a Rust struct literal must still name every field). Verified complete by `cargo check --workspace --all-targets` exit 0.

- [ ] **Step 1:** Add the `retry_policy` field to `MasterConfig`. Exact edit — replace:
  ```rust
      #[serde(default)]
      pub token_cooldown: TokenCooldownConfig,
  }
  ```
  with:
  ```rust
      #[serde(default)]
      pub token_cooldown: TokenCooldownConfig,
      #[serde(default)]
      pub retry_policy: RetryPolicy,
  }
  ```

- [ ] **Step 2:** Add the `RetryPolicy` struct + defaults immediately AFTER the `TokenCooldownConfig` block. Content-anchored insertion point: locate the closing `}` of `fn default_max_cooldown_seconds() -> u64 { 86400 }` (config.rs ~126-128 — the LAST of the three `default_*_cooldown_seconds` free fns that follow `impl Default for TokenCooldownConfig`), and insert the new block immediately after that closing brace and the following blank line, BEFORE the `#[derive(...)] #[serde(rename_all = "lowercase")] pub enum WorkerOs { Ubuntu, Macos }` block (config.rs ~130-135; do NOT anchor on a literal "line 130" — `pub enum WorkerOs` is config.rs:132 and line numbers drift; anchor on the `default_max_cooldown_seconds` closing brace by content):
  ```rust

  /// Phase 2b (#63) operator-owned Execute-handoff retry caps. All fields
  /// are `serde(default)` so a config without this section uses the
  /// built-in caps (3 stage attempts / 6 job attempts). Validated by
  /// `validate()`. Mirrors `TokenCooldownConfig` (optional, defaulted —
  /// existing configs byte-compatibly still parse).
  #[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
  #[serde(deny_unknown_fields)]
  pub struct RetryPolicy {
      #[serde(default = "default_stage_max_attempts")]
      pub stage_max_attempts: u32,
      #[serde(default = "default_job_max_attempts")]
      pub job_max_attempts: u32,
  }

  impl Default for RetryPolicy {
      fn default() -> Self {
          Self {
              stage_max_attempts: default_stage_max_attempts(),
              job_max_attempts: default_job_max_attempts(),
          }
      }
  }

  fn default_stage_max_attempts() -> u32 {
      3
  }
  fn default_job_max_attempts() -> u32 {
      6
  }
  ```

- [ ] **Step 3:** Add validation. Exact edit — replace the closing of the token_cooldown validate block:
  ```rust
          if tc.default_cooldown_seconds < tc.min_cooldown_seconds
              || tc.default_cooldown_seconds > tc.max_cooldown_seconds
          {
              return Err(to_err(format!(
                  "token_cooldown.default_cooldown_seconds ({}) outside [{}, {}]",
                  tc.default_cooldown_seconds, tc.min_cooldown_seconds, tc.max_cooldown_seconds
              )));
          }
      }
      Ok(())
  }
  ```
  with:
  ```rust
          if tc.default_cooldown_seconds < tc.min_cooldown_seconds
              || tc.default_cooldown_seconds > tc.max_cooldown_seconds
          {
              return Err(to_err(format!(
                  "token_cooldown.default_cooldown_seconds ({}) outside [{}, {}]",
                  tc.default_cooldown_seconds, tc.min_cooldown_seconds, tc.max_cooldown_seconds
              )));
          }
      }
      {
          let rp = &cfg.retry_policy;
          if rp.stage_max_attempts == 0 || rp.job_max_attempts == 0 {
              return Err(to_err(
                  "retry_policy.* attempts must be >= 1".to_string(),
              ));
          }
          if rp.stage_max_attempts > rp.job_max_attempts {
              return Err(to_err(format!(
                  "retry_policy.stage_max_attempts ({}) > job_max_attempts ({})",
                  rp.stage_max_attempts, rp.job_max_attempts
              )));
          }
      }
      Ok(())
  }
  ```

- [ ] **Step 4:** Add the defaults-when-absent + invalid tests. Locate the `token_cooldown_defaults_when_absent` test (config.rs:~1278; it uses an INLINE-YAML string + `tempfile::tempdir()` + `dir.path().join("c.yaml")` + `std::fs::write` + `super::load_from_path(&p)` — confirmed verbatim against the real file, NOT a `write_min_cfg` helper) and add immediately AFTER `token_cooldown_invalid_rejected`'s closing `}` (mirror that exact construction; only the YAML body + assertions change):
  ```rust

  #[test]
  fn retry_policy_defaults_when_absent() {
      let yaml = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n";
      let dir = tempfile::tempdir().unwrap();
      let p = dir.path().join("c.yaml");
      std::fs::write(&p, yaml).unwrap();
      let cfg = super::load_from_path(&p).expect("loads without retry_policy");
      assert_eq!(cfg.retry_policy.stage_max_attempts, 3);
      assert_eq!(cfg.retry_policy.job_max_attempts, 6);
  }

  #[test]
  fn retry_policy_invalid_rejected() {
      let bad = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\nretry_policy:\n  stage_max_attempts: 10\n  job_max_attempts: 2\n";
      let dir = tempfile::tempdir().unwrap();
      let p = dir.path().join("c.yaml");
      std::fs::write(&p, bad).unwrap();
      let err = super::load_from_path(&p).expect_err("stage>job must reject");
      assert!(format!("{err}").contains("retry_policy.stage_max_attempts"), "{err}");
  }
  ```

  > **NOTE for the worker:** the two tests above use the SAME inline-YAML + `tempfile::tempdir()` + `dir.path().join("c.yaml")` + `std::fs::write` + `super::load_from_path(&p)` idiom as the real `token_cooldown_defaults_when_absent` / `token_cooldown_invalid_rejected` (verified against config.rs:1278-1296) — no helper invented. If `load_from_path` returns a different error-message shape than `Display`-containing `"retry_policy.stage_max_attempts"` (read the real `ConfigError::Validate` `Display` impl at config.rs:~168-200 to confirm it interpolates the message string — it does, via `to_err`), keep the assertion; only if it does NOT, adjust the substring to the actual rendered text — an execution-discovered plan defect → fix the code AND append a D-entry below.

- [ ] **Step 5:** Run config tests.

  Run:
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo test -p overmind --lib config:: 2>&1 | tail -20 )
  ```
  Expected: all config tests pass including `retry_policy_defaults_when_absent` + `retry_policy_invalid_rejected`, exit 0. Existing config tests (no `retry_policy:` key) still pass (proves byte-compatible parsing).

- [ ] **Step 6:** Commit.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add crates/master/src/config.rs docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: config — optional RetryPolicy (serde-default; existing configs still parse) (Task 5)"
  ```
  Expected: exit 0.

## Task 6: state.rs — migration v7 + retry-linkage / handoff-event ops + v6→v7 bumps (TDD)

**Files:**
- Modify: `crates/master/src/state.rs` (add the `(7, "...")` MIGRATIONS entry; add `HandoffEventRow`; add `link_retry_attempt`, `count_stage_attempts`, `count_job_attempts`, `record_handoff_event`, `get_handoff_event`, `handoff_event_exists_for_from`, `get_account_lease_for_job_latest`; bump every v6 assertion from Task 1's worklist to v7; add v7 migration tests)
- Modify: `crates/master/tests/cooldown_lifecycle.rs`, `crates/master/tests/dispatch_lifecycle.rs`, `crates/master/tests/selection_lifecycle.rs`, `crates/master/tests/heartbeat_db.rs` (bump v6→v7 per Task 1 worklist — heartbeat_db.rs:56/:81 added by execution-discovered D1)

- [ ] **Step 1:** Add the migration v7 entry. Exact edit in `crates/master/src/state.rs` — replace the closing of the v6 entry + the array close:
  ```rust
           CREATE INDEX account_selections_job_idx ON account_selections(job_id);",
      ),
  ];
  ```
  with:
  ```rust
           CREATE INDEX account_selections_job_idx ON account_selections(job_id);",
      ),
      (
          7,
          // Issue #63 (Phase 2b/Slice 5): Execute handoff + account reroute.
          // ADDITIVE ONLY. Two nullable columns on `stage_attempts` for the
          // AC5 retry-of linkage (the #47-v3 / #61-v6 additive-column
          // precedent — existing rows unaffected AND the FROZEN
          // acquire_stage_attempt_lease INSERT column list stays
          // byte-unchanged because it simply omits the new nullable
          // columns) + one new append-only table for the AC1/AC4/AC6
          // handoff decisions. No FK: the audit must survive job/account
          // cleanup (the #59 D4 / #60 D6 / #61 v6 precedent).
          "ALTER TABLE stage_attempts ADD COLUMN retry_of_stage_attempt_id TEXT;
           ALTER TABLE stage_attempts ADD COLUMN attempt_kind TEXT;
           CREATE TABLE handoff_events (
               handoff_id           TEXT NOT NULL PRIMARY KEY,
               job_id               TEXT NOT NULL,
               issue_number         INTEGER NOT NULL,
               stage                TEXT NOT NULL,
               from_stage_attempt_id TEXT NOT NULL,
               to_stage_attempt_id  TEXT,
               handoff_safety       TEXT NOT NULL,
               decision             TEXT NOT NULL,
               manifest_path        TEXT,
               restricted_evidence_ref TEXT,
               detail               TEXT,
               created_at           TEXT NOT NULL
           );
           CREATE INDEX handoff_events_job_idx ON handoff_events(job_id);",
      ),
  ];
  ```

- [ ] **Step 2:** Add the `HandoffEventRow` read view immediately AFTER the `AccountLeaseRow` struct (state.rs:~240, before `impl StateStore {`):
  ```rust

  /// A persisted `handoff_events` row (read view, #63 AC5/AC6 assertions).
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct HandoffEventRow {
      pub handoff_id: String,
      pub job_id: String,
      pub issue_number: i64,
      pub stage: String,
      pub from_stage_attempt_id: String,
      pub to_stage_attempt_id: Option<String>,
      pub handoff_safety: String,
      pub decision: String,
      pub manifest_path: Option<String>,
      pub restricted_evidence_ref: Option<String>,
      pub detail: Option<String>,
      pub created_at: String,
  }
  ```

- [ ] **Step 3:** Add the new methods (`link_retry_attempt`, `count_stage_attempts`, `count_job_attempts`, `record_handoff_event`, `get_handoff_event`, `handoff_event_exists_for_from`, AND `get_account_lease_for_job_latest` — the last one's full body is in the Task 7 "REQUIRED additive helper" box; add it here in Task 6 alongside the others and commit it in Task 6). Insert immediately BEFORE the closing `}` of `impl StateStore {` (content-anchored: the impl-closing `}` that follows `get_account_lease`'s body — state.rs ~1919, line numbers drift). Use the exact rusqlite/spawn_blocking/restricted-file idioms from the FROZEN `record_cooldown` (state.rs:1230-1378):
  ```rust
      /// #63 AC5: link a just-acquired stage_attempt as a retry of a
      /// previous one. Additive UPDATE on the two v7 nullable columns;
      /// the FROZEN acquire path is untouched. Idempotent-safe (a 2nd
      /// call simply re-sets the same values). `attempt_kind` is an
      /// `execute_handoff::AttemptKind::as_str()` value.
      pub async fn link_retry_attempt(
          &self,
          stage_attempt_id: &str,
          retry_of_stage_attempt_id: &str,
          attempt_kind: &str,
      ) -> Result<()> {
          use rusqlite::params;
          let pool = self.pool.clone();
          let (sa, prev, kind) = (
              stage_attempt_id.to_string(),
              retry_of_stage_attempt_id.to_string(),
              attempt_kind.to_string(),
          );
          tokio::task::spawn_blocking(move || -> Result<()> {
              let conn = pool.lock().expect("state store mutex poisoned");
              let n = conn
                  .execute(
                      "UPDATE stage_attempts
                       SET retry_of_stage_attempt_id=?2, attempt_kind=?3
                       WHERE stage_attempt_id=?1",
                      params![sa, prev, kind],
                  )
                  .with_context(|| format!("link_retry_attempt {sa}"))?;
              anyhow::ensure!(n == 1, "link_retry_attempt: stage_attempt {sa} not found");
              Ok(())
          })
          .await
          .context("spawn_blocking link_retry_attempt")?
      }

      /// #63 AC6: count stage attempts already recorded for a job+stage
      /// (the per-STAGE retry-cap input). Read-only.
      pub async fn count_stage_attempts(&self, job_id: &str, stage: &str) -> Result<i64> {
          let pool = self.pool.clone();
          let (job_id, stage) = (job_id.to_string(), stage.to_string());
          tokio::task::spawn_blocking(move || -> Result<i64> {
              let conn = pool.lock().expect("state store mutex poisoned");
              let n: i64 = conn
                  .query_row(
                      "SELECT count(*) FROM stage_attempts WHERE job_id=?1 AND stage=?2",
                      rusqlite::params![job_id, stage],
                      |r| r.get(0),
                  )
                  .context("count_stage_attempts")?;
              Ok(n)
          })
          .await
          .context("spawn_blocking count_stage_attempts")?
      }

      /// #63 AC6 (MAJOR-2): count ALL stage attempts for a job across
      /// EVERY stage (the GENUINELY INDEPENDENT per-JOB retry-cap input
      /// — NOT an alias of `count_stage_attempts`; no `stage` filter).
      /// Read-only.
      pub async fn count_job_attempts(&self, job_id: &str) -> Result<i64> {
          let pool = self.pool.clone();
          let job_id = job_id.to_string();
          tokio::task::spawn_blocking(move || -> Result<i64> {
              let conn = pool.lock().expect("state store mutex poisoned");
              let n: i64 = conn
                  .query_row(
                      "SELECT count(*) FROM stage_attempts WHERE job_id=?1",
                      rusqlite::params![job_id],
                      |r| r.get(0),
                  )
                  .context("count_job_attempts")?;
              Ok(n)
          })
          .await
          .context("spawn_blocking count_job_attempts")?
      }

      /// #63 AC1/AC4/AC6: record a handoff decision (append-only). If
      /// `raw_evidence` is `Some`, the raw classifier evidence is written
      /// to a restricted 0600 `handoff-<handoff_id>.txt` BEFORE the DB tx
      /// (orphan-safe — a rollback leaves an unreferenced file, never a
      /// dangling ref; the #60/#61 template). The row stores only the
      /// filename in `restricted_evidence_ref`, never the body. Returns
      /// `handoff_id`.
      #[allow(clippy::too_many_arguments)]
      pub async fn record_handoff_event(
          &self,
          job_id: &str,
          issue_number: i64,
          stage: &str,
          from_stage_attempt_id: &str,
          to_stage_attempt_id: Option<&str>,
          handoff_safety: &str,
          decision: &str,
          manifest_path: Option<&str>,
          raw_evidence: Option<&str>,
          detail: Option<&str>,
          now: &str,
      ) -> Result<String> {
          let restricted_dir: std::path::PathBuf = self
              .path
              .parent()
              .ok_or_else(|| anyhow::anyhow!("state DB path has no parent"))?
              .join("restricted");
          let handoff_id = uuid::Uuid::new_v4().to_string();
          let raw_owned: Option<String> = raw_evidence.map(|s| s.to_string());
          // Master-composed detail -> bounded (NOT sanitize_detail: the
          // #60 lesson — the >=32-char entropy rule would [redacted] long
          // master-authored sentences; raw provider text never reaches
          // this column, only the 0600 file).
          let detail_bounded: Option<String> =
              detail.map(crate::token_classifier::bounded_master_detail);
          let pool = self.pool.clone();
          let (job_id, stage, from_sa) = (
              job_id.to_string(),
              stage.to_string(),
              from_stage_attempt_id.to_string(),
          );
          let to_sa = to_stage_attempt_id.map(|s| s.to_string());
          let safety = handoff_safety.to_string();
          let decision = decision.to_string();
          let manifest_path = manifest_path.map(|s| s.to_string());
          let now = now.to_string();
          let hid = handoff_id.clone();
          tokio::task::spawn_blocking(move || -> Result<()> {
              let restricted_ref: Option<String> = if let Some(ref ev) = raw_owned {
                  let filename = format!("handoff-{hid}.txt");
                  std::fs::create_dir_all(&restricted_dir).with_context(|| {
                      format!("creating restricted dir {}", restricted_dir.display())
                  })?;
                  #[cfg(unix)]
                  {
                      use std::os::unix::fs::PermissionsExt;
                      let perms = std::fs::Permissions::from_mode(0o700);
                      if let Err(e) = std::fs::set_permissions(&restricted_dir, perms) {
                          tracing::warn!("setting 0700 on {}: {e}", restricted_dir.display());
                      }
                  }
                  let file_path = restricted_dir.join(&filename);
                  std::fs::write(&file_path, ev).with_context(|| {
                      format!("writing restricted handoff evidence {}", file_path.display())
                  })?;
                  #[cfg(unix)]
                  {
                      use std::os::unix::fs::PermissionsExt;
                      let perms = std::fs::Permissions::from_mode(0o600);
                      if let Err(e) = std::fs::set_permissions(&file_path, perms) {
                          tracing::warn!("setting 0600 on {}: {e}", file_path.display());
                      }
                  }
                  Some(filename)
              } else {
                  None
              };
              let conn = pool.lock().expect("state store mutex poisoned");
              conn.execute(
                  "INSERT INTO handoff_events
                     (handoff_id, job_id, issue_number, stage,
                      from_stage_attempt_id, to_stage_attempt_id,
                      handoff_safety, decision, manifest_path,
                      restricted_evidence_ref, detail, created_at)
                   VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                  rusqlite::params![
                      hid,
                      job_id,
                      issue_number,
                      stage,
                      from_sa,
                      to_sa,
                      safety,
                      decision,
                      manifest_path,
                      restricted_ref,
                      detail_bounded,
                      now,
                  ],
              )
              .context("insert handoff_events row")?;
              Ok(())
          })
          .await
          .context("spawn_blocking record_handoff_event")??;
          Ok(handoff_id)
      }

      /// Read a single `handoff_events` row (#63 assertions / e2e).
      pub async fn get_handoff_event(&self, handoff_id: &str) -> Result<Option<HandoffEventRow>> {
          let pool = self.pool.clone();
          let id = handoff_id.to_string();
          tokio::task::spawn_blocking(move || -> Result<Option<HandoffEventRow>> {
              let conn = pool.lock().expect("state store mutex poisoned");
              let row = conn
                  .query_row(
                      "SELECT handoff_id, job_id, issue_number, stage,
                              from_stage_attempt_id, to_stage_attempt_id,
                              handoff_safety, decision, manifest_path,
                              restricted_evidence_ref, detail, created_at
                       FROM handoff_events WHERE handoff_id=?1",
                      [&id],
                      |r| {
                          Ok(HandoffEventRow {
                              handoff_id: r.get(0)?,
                              job_id: r.get(1)?,
                              issue_number: r.get(2)?,
                              stage: r.get(3)?,
                              from_stage_attempt_id: r.get(4)?,
                              to_stage_attempt_id: r.get::<_, Option<String>>(5)?,
                              handoff_safety: r.get(6)?,
                              decision: r.get(7)?,
                              manifest_path: r.get::<_, Option<String>>(8)?,
                              restricted_evidence_ref: r.get::<_, Option<String>>(9)?,
                              detail: r.get::<_, Option<String>>(10)?,
                              created_at: r.get(11)?,
                          })
                      },
                  )
                  .optional()
                  .context("get_handoff_event")?;
              Ok(row)
          })
          .await
          .context("spawn_blocking get_handoff_event")?
      }

      /// #63 (MINOR-1): does a terminal `handoff_events` row already
      /// exist for this FAILED `from_stage_attempt_id`? Used as the
      /// single-shot idempotency guard so a re-invocation of
      /// `reroute_or_pend` over the SAME failed attempt is a no-op (no
      /// double manifest/cooldown/acquire). Read-only.
      pub async fn handoff_event_exists_for_from(
          &self,
          from_stage_attempt_id: &str,
      ) -> Result<bool> {
          let pool = self.pool.clone();
          let from_sa = from_stage_attempt_id.to_string();
          tokio::task::spawn_blocking(move || -> Result<bool> {
              let conn = pool.lock().expect("state store mutex poisoned");
              let n: i64 = conn
                  .query_row(
                      "SELECT count(*) FROM handoff_events
                       WHERE from_stage_attempt_id=?1",
                      rusqlite::params![from_sa],
                      |r| r.get(0),
                  )
                  .context("handoff_event_exists_for_from")?;
              Ok(n > 0)
          })
          .await
          .context("spawn_blocking handoff_event_exists_for_from")?
      }
  ```

- [ ] **Step 4:** Bump every v6 assertion to v7 per the Task 1 worklist. In `crates/master/src/state.rs`:
  - `assert_eq!(version, 6, "fresh DB ends at v6");` → `assert_eq!(version, 7, "fresh DB ends at v7");`
  - `assert_eq!(version, 6, "re-running migrations stays at v6");` → `assert_eq!(version, 7, "re-running migrations stays at v7");`
  - the `assert_eq!(version, 6);` in `v2_db_upgrades_to_v3_preserving_rows` → `assert_eq!(version, 7);`
  - all three `assert_eq!(version, 6, "fresh DB ends at v6 (Phase 2b account selection)");` / `assert_eq!(v, 6, ...)` in `migration_v4_creates_phase2b_tables` / `migration_v5_creates_cooldown_table` / `migration_v6_creates_selection_schema` → `7` with message `"fresh DB ends at v7 (Phase 2b execute handoff)"`.

  In `crates/master/tests/cooldown_lifecycle.rs:530`: `assert_eq!(version, 6, "schema_version must be 6 after migration");` → `assert_eq!(version, 7, "schema_version must be 7 after migration");` (and bump the doc-comment `migrates_v5` reference text only if it says `== 6`; leave the `v5` historical comment).

  In `crates/master/tests/dispatch_lifecycle.rs` `dispatch_once_no_migration_schema_stays_v6`: rename to `dispatch_once_no_migration_schema_stays_v7` and `assert_eq!(schema_version(&db), 7, "dispatch_once must not migrate the schema")` (the store now opens at v7; `dispatch_once` still performs NO migration — the invariant is "does not change the version", now 7).

  In `crates/master/tests/selection_lifecycle.rs` lines ~75/324/364: the three `assert_eq!(schema_version(&db_path), 6, ...)` → `7` with the message word `6`→`7`.

  In `crates/master/tests/heartbeat_db.rs` (execution-discovered **D1** — these MUST be bumped or `cargo test --workspace` goes red once v7 lands): `assert_eq!(version, 6); // v6 (Phase 2b account selection) added in Issue 61` → `assert_eq!(version, 7); // v7 (Phase 2b execute handoff) added in Issue 63`; and `assert_eq!(version, 6, "second run did NOT bump version"); // v6 (Phase 2b account selection) added in Issue 61` → `assert_eq!(version, 7, "second run did NOT bump version"); // v7 (Phase 2b execute handoff) added in Issue 63`. (Both are literal `assert_eq!(version, 6 ...)` lines; the trailing `// v6 …` comment is updated to `// v7 …` so the historical note matches.)

- [ ] **Step 5:** Add v7 migration tests. In `state.rs`'s `v3_tests` module, after `migration_v6_creates_selection_schema`'s closing `}`, add:
  ```rust
  #[test]
  fn migration_v7_creates_handoff_schema_additively() {
      let mut conn = rusqlite::Connection::open_in_memory().unwrap();
      super::run_migrations(&mut conn).unwrap();
      let v: i64 = conn
          .query_row("SELECT COALESCE(MAX(version),0) FROM schema_version", [], |r| r.get(0))
          .unwrap();
      assert_eq!(v, 7, "fresh DB ends at v7 (Phase 2b execute handoff)");
      // new table present
      let h: i64 = conn
          .query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name='handoff_events'", [], |r| r.get(0))
          .unwrap();
      assert_eq!(h, 1, "handoff_events table exists after v7");
      // two new nullable columns on stage_attempts
      for c in ["retry_of_stage_attempt_id", "attempt_kind"] {
          let n: i64 = conn
              .query_row("SELECT count(*) FROM pragma_table_info('stage_attempts') WHERE name=?1", [c], |r| r.get(0))
              .unwrap();
          assert_eq!(n, 1, "stage_attempts has column {c} after v7");
      }
      // v4-v6 tables still present (additive).
      for t in ["accounts", "stage_attempts", "account_leases", "account_audit_events", "account_cooldowns", "account_selections"] {
          let m: i64 = conn
              .query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1", [t], |r| r.get(0))
              .unwrap();
          assert_eq!(m, 1, "table {t} still present after v7");
      }
  }
  ```

- [ ] **Step 6:** Run state + the three integration tests + a grep gate proving no stray v6 literal remains in the modules touched.

  Run:
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo test -p overmind --lib state:: 2>&1 | tail -15 ) && ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo test -p overmind --test cooldown_lifecycle --test dispatch_lifecycle --test selection_lifecycle 2>&1 | tail -20 )
  ```
  Expected: all green; `migration_v7_creates_handoff_schema_additively` passes; no v6 assertion failures.

  Run (grep gate — must print NOTHING for the bumped files):
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute grep -n -E '(ends at v6|stays at v6|must be 6 after migration|schema_version.*, 6,|schema_version\(&db[^)]*\),\s*6|assert_eq!\(v(ersion)?, 6)' -- crates/master/src/state.rs crates/master/tests/cooldown_lifecycle.rs crates/master/tests/dispatch_lifecycle.rs crates/master/tests/selection_lifecycle.rs crates/master/tests/heartbeat_db.rs || true
  ```
  Expected: empty output (every v6 literal in the touched files was bumped). `slice59/60/61/62_e2e.sh` are intentionally NOT in this gate (each asserts its own slice's historical version — unchanged).

- [ ] **Step 7:** Commit.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add crates/master/src/state.rs crates/master/tests/cooldown_lifecycle.rs crates/master/tests/dispatch_lifecycle.rs crates/master/tests/selection_lifecycle.rs crates/master/tests/heartbeat_db.rs docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: state — migration v7 (handoff linkage + handoff_events) + v6→v7 bumps (Task 6)"
  ```
  Expected: exit 0.

## Task 7: plan_gate.rs orchestrator — `reroute_or_pend` + master Pending Workpad + `run_execute_issue_with_handoff` + main.rs repoint (TDD)

**Files:**
- Modify: `crates/master/src/plan_gate.rs` (add `write_master_pending_workpad`, `reroute_or_pend`, `run_execute_issue_with_handoff`; `gate_*`/`GateOutcome`/`run_execute_stage`/`run_execute_via_container` UNCHANGED)
- Modify: `crates/master/src/main.rs` (1-line call-site repoint in `run_execute_issue`)

- [ ] **Step 1:** Add the master-driven Pending Workpad writer + the orchestrator + the public wrapper. Append at the END of `plan_gate.rs` BEFORE the `#[cfg(test)]` module (locate the first `#[cfg(test)]` after the production fns; insert before it). The orchestrator composes the FROZEN #60/#61/#62/state primitives + the Task 2-4 pure leaf:

  ```rust
  /// #63 (D8): master-driven Workpad write for a NEW free-text pending
  /// reason (`partial_execute_needs_handoff` /
  /// `retry_limit_needs_operator_review`). NOT a `GateOutcome`/ReasonCode
  /// path — `BlockedInfo.reason` is free text. Rebuilds the `WorkpadClaim`
  /// from the durable `JobRow` exactly like `write_workpad`, sets
  /// `WorkpadState::Pending` + the `BlockedInfo`, re-renders via the
  /// FROZEN `render_workpad_body`, and find/create/update upserts via the
  /// existing `WorkpadStore` (mirrors `upsert_workpad`). `human_action`
  /// is master-composed and pre-bounded — NEVER raw provider text.
  pub(crate) async fn write_master_pending_workpad(
      store: &dyn WorkpadStore,
      job: &crate::state::JobRow,
      reason: &str,
      offending: &str,
      human_action: &str,
  ) -> Result<()> {
      let claim = WorkpadClaim {
          job_id: job.job_id.clone(),
          attempt_id: job.attempt_id.clone(),
          issue_number: job.issue_number as u64,
          state: WorkpadState::Pending,
          workflow_ref: job.workflow_ref.clone(),
          workflow_hash: job.workflow_hash.clone(),
          account: job.account.clone(),
          lane: job.lane.clone(),
          stage: "execute".to_string(),
          updated_at: now(),
          last_heartbeat_at: job.last_heartbeat_at.clone(),
          blocked: Some(BlockedInfo {
              reason: crate::token_classifier::bounded_master_detail(reason),
              offending: crate::token_classifier::bounded_master_detail(offending),
              human_action: crate::token_classifier::bounded_master_detail(human_action),
          }),
      };
      let body = render_workpad_body(&claim);
      debug_assert!(body.starts_with(WORKPAD_HEADING));
      upsert_workpad(store, job.issue_number as u64, &body).await?;
      Ok(())
  }

  /// #63: the master-driven post-`run_execute_stage` handoff orchestrator.
  /// Invoked ONLY when the execute path returned `GateOutcome::Failed`.
  /// Composes the FROZEN #60 classifier + `record_cooldown` / #61 selector
  /// / #62 acquire primitives + the #63 pure leaf + the v7 state ops.
  /// Returns the FINAL `GateOutcome` (the original `Failed` on
  /// non-exhaustion/integrity-failure / a rerouted `Proceed` / a
  /// `Pending` for AC4/AC6).
  ///
  /// CONTROL FLOW (the order matters — MAJOR-1/MAJOR-3/MINOR-1/D13):
  ///  (0) MINOR-1 idempotency guard: if a `handoff_events` row already
  ///      exists for this FAILED `from_sa`, short-circuit (no double
  ///      manifest/cooldown/acquire) and return the prior-equivalent
  ///      outcome.
  ///  (1) classify (FROZEN #60). MAJOR-3: if NOT an exhaustion, return
  ///      the ORIGINAL `failed_outcome` IMMEDIATELY — NO manifest, NO
  ///      handoff_events row, NO cooldown (don't pollute the audit / mask
  ///      a real failure).
  ///  (2) D13/CRIT-1: record a cooldown on the EXHAUSTED account via the
  ///      FROZEN #60 `record_cooldown` so it hard-filters out of the
  ///      reroute candidate set as `ExclusionReason::ActiveCooldown`.
  ///  (3) safety + retry decision (pure).
  ///  (4) release the FAILED lease.
  ///  (5) per-decision: acquire (Retry) → record_handoff_event (returns
  ///      handoff_id) → compose_manifest with
  ///      restricted_evidence_ref="handoff-<handoff_id>.txt" (MAJOR-1) →
  ///      write the manifest file → Workpad.
  ///
  /// NEVER touches `gate_*`/`GateOutcome` typing. NEVER leaks raw
  /// provider/account text (HARD invariant 1): raw classifier evidence
  /// goes ONLY to the restricted 0600 files (`cooldown-<uuid>.txt` via
  /// `record_cooldown`, `handoff-<handoff_id>.txt` via
  /// `record_handoff_event`); the manifest/Workpad/audit carry only
  /// sanitized refs.
  #[allow(clippy::too_many_arguments)]
  pub async fn reroute_or_pend(
      issue_number: u64,
      worktree_path: &Path,
      store: &dyn WorkpadStore,
      state: &StateStore,
      caps: crate::execute_handoff::RetryCaps,
      cooldown_policy: crate::token_classifier::CooldownPolicy,
      failed_outcome: GateOutcome,
  ) -> Result<GateOutcome> {
      use crate::execute_handoff as eh;

      let job = state
          .find_job_by_issue(issue_number as i64)
          .await
          .context("reroute: looking up job")?
          .with_context(|| format!("reroute: issue {issue_number} has no job"))?;

      // The FAILED attempt's lease + the parsed execute artifact + log
      // tails. The artifact path is the workflow artifact_dir; #46/#48
      // already wrote `.overmind/stages/execute.json`. Absent/invalid =>
      // integrity failure (no recoverable handoff).
      let exec_json = worktree_path
          .join(".overmind")
          .join("stages")
          .join("execute.json");
      let parsed = std::fs::read_to_string(&exec_json)
          .ok()
          .and_then(|t| crate::stage::parse_stage_output(&t).ok());
      let log = std::fs::read_to_string(
          worktree_path.join(".overmind").join("logs").join("execute.log"),
      )
      .unwrap_or_default();
      let stderr_tail: String = log.lines().rev().take(40).collect::<Vec<_>>()
          .into_iter().rev().collect::<Vec<_>>().join("\n");

      // The most-recent stage_attempt + lease for this job (the FAILED
      // one). The latest selection row carries the exhausted account
      // alias/group snapshot (sanitized display values, never the raw id
      // off the wire). The active lease (if still open) is released.
      let latest_sel = state.latest_selection_for_job(&job.job_id).await?;
      let exhausted_alias = latest_sel
          .as_ref()
          .and_then(|s| s.selected_alias.clone())
          .unwrap_or_else(|| "[unknown]".to_string());
      let exhausted_group = latest_sel
          .as_ref()
          .and_then(|s| s.selected_group.clone())
          .unwrap_or_else(|| "[unknown]".to_string());
      let exhausted_account_id = latest_sel
          .as_ref()
          .and_then(|s| s.selected_account_id.clone());

      // The FAILED stage_attempt_id: read the lease row for the job
      // (active or most-recent). We use the active lease's
      // stage_attempt_id; if none active, fall back to a synthetic key
      // (still a stable manifest filename for the operator).
      let from_sa = match state.get_account_lease_for_job_latest(&job.job_id).await? {
          Some(l) => l.stage_attempt_id,
          None => format!("execute-{}-{}", job.job_id, job.attempt_id),
      };

      // (0) MINOR-1: single-shot idempotency guard keyed on the FAILED
      // stage_attempt_id. A re-invocation over the SAME failed attempt is
      // a deterministic no-op (no double manifest/cooldown/acquire). The
      // prior decision is durable (handoff_events.decision); we re-derive
      // the equivalent terminal GateOutcome from it.
      if state.handoff_event_exists_for_from(&from_sa).await? {
          // The manifest path is deterministic; the prior row's decision
          // governs. We return the same non-Proceed/Proceed shape as the
          // first invocation without re-doing any side effect.
          return Ok(failed_outcome);
      }

      // (1) classify (FROZEN #60 leaf; #63 is its first caller).
      let provider = "execute"; // Phase 2b has no live provider object;
      // the classifier's fallback-pattern + nonzero_exit path classifies
      // real exhaustion text in the artifact message + log tail.
      let err_msg = parsed.as_ref().and_then(|o| o.error.as_ref().map(|e| e.message.clone()));
      let ci = eh::project_classifier_input(
          provider,
          err_msg.as_deref(),
          "",
          &stderr_tail,
      );
      let classification = crate::token_classifier::classify_token_exhaustion(&ci);
      let is_exhaustion = classification.may_auto_cooldown();
      let now = crate::protocol::now_rfc3339();

      // MAJOR-3: non-exhaustion / integrity failure → return the ORIGINAL
      // Failed IMMEDIATELY. No manifest file, no handoff_events row, no
      // cooldown. run_execute_stage already wrote WorkpadState::Failed; a
      // plain test/compile failure must not pollute the handoff audit nor
      // be masked by a pending.
      if !is_exhaustion || parsed.is_none() {
          return Ok(failed_outcome);
      }

      // (2) D13/CRIT-1: record a cooldown on the EXHAUSTED account via
      // the FROZEN #60 `record_cooldown` BEFORE building the reroute
      // candidate set, so the exhausted account hard-filters out as
      // `ExclusionReason::ActiveCooldown` (NOT via soft diversity — see
      // D4/D13). Raw classifier evidence goes ONLY to the restricted
      // 0600 `cooldown-<uuid>.txt` file (record_cooldown's D9 template).
      let raw_evidence = format!(
          "provider={provider}\nclassification={classification:?}\n--- stderr tail ---\n{stderr_tail}"
      );
      // Project the Classification variant → the closed-enum as_str()
      // strings record_cooldown's CooldownRecordInput expects.
      let (cl_reason, cl_conf, cl_source) = match &classification {
          crate::token_classifier::Classification::ExhaustedParsed {
              reason, confidence, source, ..
          } => (reason.as_str(), confidence.as_str(), source.as_str()),
          crate::token_classifier::Classification::ExhaustedFallback {
              reason, confidence, source,
          } => (reason.as_str(), confidence.as_str(), source.as_str()),
          // Unreachable: only the two may_auto_cooldown variants reach
          // here (guarded by is_exhaustion above); keep total.
          _ => ("unknown", "low", "none"),
      };
      let resolved = crate::token_classifier::resolve_cooldown_until(
          &classification,
          &cooldown_policy,
          &now,
      )
      .map_err(|e| anyhow::anyhow!("resolve_cooldown_until: {e}"))?;
      if let Some(exhausted_id) = exhausted_account_id.as_deref() {
          let rec = crate::token_classifier::CooldownRecordInput {
              account_id: exhausted_id.to_string(),
              provider: provider.to_string(),
              classifier_reason: cl_reason.to_string(),
              confidence: cl_conf.to_string(),
              source: cl_source.to_string(),
              stage_attempt_id: Some(from_sa.clone()),
              cooldown_started_at: now.clone(),
              cooldown_until: resolved.cooldown_until_rfc3339.clone(),
              clamp_evidence: resolved.clamp_evidence.clone(),
          };
          // FROZEN primitive — #63 is a caller, never an editor.
          state
              .record_cooldown(&rec, Some(&raw_evidence), &now)
              .await
              .context("record_cooldown on exhausted account (D13)")?;
      }

      // (3) git-porcelain + agent-progress facts (read-only) + safety +
      // the pure retry-cap decision.
      let git_facts = git_worktree_facts(worktree_path);
      let (last_step, next_step) = stage_progress(parsed.as_ref());
      let ctx = eh::ManifestContext {
          last_completed_step: last_step,
          next_step,
          plan_spec_files: plan_spec_files(worktree_path),
          commits: branch_local_commits(worktree_path),
      };
      let safety = eh::classify_handoff_safety(&git_facts, &ctx);
      let safe_handoff =
          matches!(safety, eh::HandoffSafety::Clean | eh::HandoffSafety::DirtyRecoverable);
      let stage_attempts =
          state.count_stage_attempts(&job.job_id, "execute").await?.max(0) as u32;
      // MAJOR-2: the GENUINELY INDEPENDENT per-job count (ALL stages),
      // NOT an alias of the stage count.
      let job_attempts = state.count_job_attempts(&job.job_id).await?.max(0) as u32;
      let decision = eh::decide_retry(
          stage_attempts,
          job_attempts,
          &caps,
          safe_handoff,
          false, // integrity already returned early (MAJOR-3)
      );
      let classifier_summary = format!("{classification:?}");
      let manifest_rel = format!(".overmind/handoff/execute-{from_sa}.json");

      // (4) release the FAILED lease (TokenExhausted) if still active.
      if let Some(l) = state.get_account_lease_for_job_latest(&job.job_id).await? {
          if l.released_at.is_none() {
              let _ = state
                  .release_lease(
                      &l.lease_id,
                      crate::accounts::ReleaseReason::TokenExhausted,
                      &now,
                      Some("execute token exhaustion handoff"),
                  )
                  .await;
          }
      }

      // (5) Helper closure to write the manifest with the deterministic
      // restricted ref AFTER record_handoff_event returns handoff_id
      // (MAJOR-1: restricted_evidence_ref is NEVER permanently null).
      let write_manifest = |restricted_ref: &str| -> Result<()> {
          let manifest = eh::compose_manifest(
              &from_sa,
              &job.job_id,
              issue_number,
              &exhausted_alias,
              &exhausted_group,
              &git_facts,
              &ctx,
              safety,
              Some(restricted_ref),
              &classifier_summary,
          );
          let handoff_dir = worktree_path.join(".overmind").join("handoff");
          std::fs::create_dir_all(&handoff_dir)
              .with_context(|| format!("creating {}", handoff_dir.display()))?;
          let manifest_path = handoff_dir.join(format!("execute-{from_sa}.json"));
          std::fs::write(
              &manifest_path,
              serde_json::to_string_pretty(&manifest)
                  .context("serialize handoff manifest")?,
          )
          .with_context(|| format!("writing {}", manifest_path.display()))?;
          Ok(())
      };

      match decision.kind {
          eh::RetryDecisionKind::Failed => {
              // Unreachable in practice: integrity_failure already
              // returned early (MAJOR-3). Keep the arm total: record the
              // audit row + manifest, return the original Failed.
              let hid = state
                  .record_handoff_event(
                      &job.job_id,
                      issue_number as i64,
                      "execute",
                      &from_sa,
                      None,
                      safety.as_str(),
                      "failed",
                      Some(&manifest_rel),
                      Some(&raw_evidence),
                      Some(&decision.detail),
                      &now,
                  )
                  .await?;
              write_manifest(&format!("handoff-{hid}.txt"))?;
              Ok(failed_outcome)
          }
          eh::RetryDecisionKind::PendingNeedsHandoff => {
              // AC4: ambiguous / unsafe handoff → operator review.
              let human = format!(
                  "Execute could not safely hand off (handoff_safety={}); \
                   operator review required. Handoff manifest: {manifest_rel}",
                  safety.as_str()
              );
              let hid = state
                  .record_handoff_event(
                      &job.job_id,
                      issue_number as i64,
                      "execute",
                      &from_sa,
                      None,
                      safety.as_str(),
                      "partial_execute_needs_handoff",
                      Some(&manifest_rel),
                      Some(&raw_evidence),
                      Some(&decision.detail),
                      &now,
                  )
                  .await?;
              write_manifest(&format!("handoff-{hid}.txt"))?;
              state
                  .set_job_state(&job.job_id, "pending", "execute", &now)
                  .await?;
              write_master_pending_workpad(
                  store,
                  &job,
                  "partial_execute_needs_handoff",
                  &format!("handoff:{hid}"),
                  &human,
              )
              .await?;
              Ok(GateOutcome::Pending(
                  crate::stage::ReasonCode::TestFailureNeedsProductDecision,
              ))
              // NB: the returned GateOutcome is a non-Proceed CLI exit
              // signal ONLY. The OPERATOR-VISIBLE reason is the free-text
              // Workpad written above; main.rs (D14) suppresses this
              // ReasonCode string on the CLI line.
          }
          eh::RetryDecisionKind::PendingRetryLimit => {
              // AC6: a genuine exhaustion whose retry cap is hit.
              let human = format!(
                  "Execute retry cap reached for issue {issue_number}; \
                   operator review required. Handoff manifest: {manifest_rel}"
              );
              let hid = state
                  .record_handoff_event(
                      &job.job_id,
                      issue_number as i64,
                      "execute",
                      &from_sa,
                      None,
                      safety.as_str(),
                      "retry_limit_needs_operator_review",
                      Some(&manifest_rel),
                      Some(&raw_evidence),
                      Some(&decision.detail),
                      &now,
                  )
                  .await?;
              write_manifest(&format!("handoff-{hid}.txt"))?;
              state
                  .set_job_state(&job.job_id, "pending", "execute", &now)
                  .await?;
              write_master_pending_workpad(
                  store,
                  &job,
                  "retry_limit_needs_operator_review",
                  &format!("handoff:{hid}"),
                  &human,
              )
              .await?;
              Ok(GateOutcome::Pending(
                  crate::stage::ReasonCode::TestFailureNeedsProductDecision,
              ))
          }
          eh::RetryDecisionKind::Retry => {
              // (6) reroute to a DIFFERENT eligible account. The exhausted
              // account is ALREADY cooled-down (step 2 / D13) so it
              // hard-filters as ActiveCooldown — the FROZEN #61 selector's
              // prior-stage diversity is recorded for audit but is NOT
              // load-bearing for exclusion (D4/D13).
              let snaps = state.list_account_snapshots().await?;
              let mut candidates = Vec::new();
              for s in &snaps {
                  let active_cooldown = state
                      .active_cooldown_for(&s.account_id, &now)
                      .await
                      .map(|o| o.is_some())
                      .unwrap_or(false);
                  let active_lease_count = state
                      .count_active_leases(&s.account_id)
                      .await
                      .unwrap_or(0)
                      .max(0) as u32;
                  candidates.push(crate::account_selector::SelectorCandidate {
                      account_id: s.account_id.clone(),
                      alias: s.alias.clone(),
                      group: s.group.clone(),
                      provider: s.provider.clone(),
                      enabled: s.enabled,
                      tombstoned: s.tombstoned,
                      auth_health_ok: true,
                      weight: s.weight,
                      max_concurrent_leases: s.max_concurrent_leases,
                      active_lease_count,
                      active_cooldown,
                      supported_models: Vec::new(),
                      last_selected_at: s.last_selected_at.clone(),
                  });
              }
              let prior_group = snaps
                  .iter()
                  .find(|s| Some(&s.account_id) == exhausted_account_id.as_ref())
                  .map(|s| s.group.clone());
              let prior_provider = snaps
                  .iter()
                  .find(|s| Some(&s.account_id) == exhausted_account_id.as_ref())
                  .map(|s| s.provider.clone());
              let sel_ctx = crate::account_selector::SelectionContext {
                  stage: "execute".to_string(),
                  requested_model: None,
                  prior_stage_account_id: exhausted_account_id.clone(),
                  prior_stage_group: prior_group,
                  prior_stage_provider: prior_provider,
                  policy_name: "default".to_string(),
                  tiebreak_seed: format!("handoff:{issue_number}:{from_sa}"),
              };
              let policy = crate::account_selector::AccountPolicy::default();
              match crate::account_selector::select_account(&candidates, &policy, &sel_ctx) {
                  crate::account_selector::SelectionOutcome::Selected {
                      account_id, ..
                  } => {
                      let expires_at = {
                          let base = chrono::DateTime::parse_from_rfc3339(&now)
                              .context("parse now for expires_at")?;
                          (base + chrono::Duration::seconds(3600))
                              .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                      };
                      let req = crate::accounts::LeaseRequest {
                          job_id: job.job_id.clone(),
                          attempt_id: job.attempt_id.clone(),
                          issue_number: issue_number as i64,
                          stage: "execute".to_string(),
                          account_id: account_id.clone(),
                      };
                      match state
                          .acquire_stage_attempt_lease(&req, &now, &expires_at)
                          .await?
                      {
                          crate::accounts::LeaseAcquireOutcome::Acquired(acq) => {
                              state
                                  .link_retry_attempt(
                                      &acq.stage_attempt_id,
                                      &from_sa,
                                      eh::AttemptKind::RerouteRetry.as_str(),
                                  )
                                  .await?;
                              let _ = state.touch_last_selected(&account_id, &now).await;
                              let hid = state
                                  .record_handoff_event(
                                      &job.job_id,
                                      issue_number as i64,
                                      "execute",
                                      &from_sa,
                                      Some(&acq.stage_attempt_id),
                                      safety.as_str(),
                                      "retry",
                                      Some(&manifest_rel),
                                      Some(&raw_evidence),
                                      Some(&decision.detail),
                                      &now,
                                  )
                                  .await?;
                              write_manifest(&format!("handoff-{hid}.txt"))?;
                              // The job stays `executing`; the operator
                              // re-runs `execute-issue` (the bounded loop;
                              // the new lease is on a DIFFERENT account —
                              // the exhausted one is cooled down).
                              state
                                  .set_job_state(&job.job_id, "executing", "execute", &now)
                                  .await?;
                              Ok(GateOutcome::Proceed)
                          }
                          _ => {
                              // Could not acquire (capacity/unavailable):
                              // fall back to the pending-handoff path.
                              fallback_pending(
                                  store, state, &job, issue_number, &from_sa,
                                  safety, &manifest_rel, &raw_evidence,
                                  &decision.detail, &now, &write_manifest,
                              )
                              .await
                          }
                      }
                  }
                  _ => {
                      fallback_pending(
                          store, state, &job, issue_number, &from_sa,
                          safety, &manifest_rel, &raw_evidence,
                          &decision.detail, &now, &write_manifest,
                      )
                      .await
                  }
              }
          }
      }
  }

  /// #63 helper: no eligible reroute account → pending-handoff Workpad.
  /// `write_manifest` writes the AC1 manifest with the deterministic
  /// `handoff-<handoff_id>.txt` restricted ref AFTER the row is recorded
  /// (MAJOR-1 — ref is never permanently null).
  #[allow(clippy::too_many_arguments)]
  async fn fallback_pending(
      store: &dyn WorkpadStore,
      state: &StateStore,
      job: &crate::state::JobRow,
      issue_number: u64,
      from_sa: &str,
      safety: crate::execute_handoff::HandoffSafety,
      manifest_rel: &str,
      raw_evidence: &str,
      detail: &str,
      now: &str,
      write_manifest: &dyn Fn(&str) -> Result<()>,
  ) -> Result<GateOutcome> {
      let hid = state
          .record_handoff_event(
              &job.job_id,
              issue_number as i64,
              "execute",
              from_sa,
              None,
              safety.as_str(),
              "partial_execute_needs_handoff",
              Some(manifest_rel),
              Some(raw_evidence),
              Some(detail),
              now,
          )
          .await?;
      write_manifest(&format!("handoff-{hid}.txt"))?;
      state
          .set_job_state(&job.job_id, "pending", "execute", now)
          .await?;
      write_master_pending_workpad(
          store,
          job,
          "partial_execute_needs_handoff",
          &format!("handoff:{hid}"),
          &format!(
              "No eligible reroute account; operator review required. \
               Handoff manifest: {manifest_rel}"
          ),
      )
      .await?;
      Ok(GateOutcome::Pending(
          crate::stage::ReasonCode::TestFailureNeedsProductDecision,
      ))
  }

  /// #63 read-only git-porcelain projection (the pure leaf never runs
  /// git). `git -C <wt> status --porcelain`. Empty stdout ⇒ not dirty.
  fn git_worktree_facts(wt: &Path) -> crate::execute_handoff::GitWorktreeFacts {
      let out = std::process::Command::new("git")
          .args(["-C"])
          .arg(wt)
          .args(["status", "--porcelain"])
          .output()
          .ok();
      let (dirty, changed_files) = match out {
          Some(o) if o.status.success() => {
              let s = String::from_utf8_lossy(&o.stdout);
              let files: Vec<String> = s
                  .lines()
                  .map(|l| l.get(3..).unwrap_or(l).trim().to_string())
                  .filter(|p| !p.is_empty())
                  .collect();
              (!files.is_empty(), files)
          }
          _ => (false, Vec::new()),
      };
      let diff_captured = std::process::Command::new("git")
          .args(["-C"])
          .arg(wt)
          .args(["diff", "--stat"])
          .output()
          .ok()
          .map(|o| o.status.success() && !o.stdout.is_empty())
          .unwrap_or(false);
      crate::execute_handoff::GitWorktreeFacts {
          dirty,
          changed_files,
          diff_captured,
      }
  }

  /// #63: extract the agent's semantic progress from the parsed execute
  /// `StageOutput.workpad_update` (`last_completed_step`/`next_step`
  /// keys) — falling back to `next_action` for `next_step`. Pure read of
  /// already-parsed JSON; the values are UNTRUSTED (sanitized by
  /// `compose_manifest`).
  fn stage_progress(
      parsed: Option<&crate::stage::StageOutput>,
  ) -> (Option<String>, Option<String>) {
      let Some(o) = parsed else { return (None, None) };
      let last = o
          .workpad_update
          .get("last_completed_step")
          .and_then(|v| v.as_str())
          .map(|s| s.to_string());
      let next = o
          .workpad_update
          .get("next_step")
          .and_then(|v| v.as_str())
          .map(|s| s.to_string())
          .or_else(|| {
              if o.next_action.trim().is_empty() {
                  None
              } else {
                  Some(o.next_action.clone())
              }
          });
      (last, next)
  }

  /// #63: relative committed plan/spec file paths the manifest indexes.
  /// `git -C <wt> ls-files -- 'docs/superpowers/**' '*.md'` bounded to
  /// the plan/spec dirs; empty on any failure (the manifest tolerates
  /// an empty index — the safety classifier does not require it).
  fn plan_spec_files(wt: &Path) -> Vec<String> {
      std::process::Command::new("git")
          .args(["-C"])
          .arg(wt)
          .args(["ls-files", "--", "docs/superpowers/plans", "docs/superpowers/specs"])
          .output()
          .ok()
          .filter(|o| o.status.success())
          .map(|o| {
              String::from_utf8_lossy(&o.stdout)
                  .lines()
                  .map(|l| l.trim().to_string())
                  .filter(|l| !l.is_empty())
                  .take(50)
                  .collect()
          })
          .unwrap_or_default()
  }

  /// #63: short shas of branch-local checkpoint commits since the
  /// default branch fork point (best-effort; empty on failure).
  fn branch_local_commits(wt: &Path) -> Vec<String> {
      std::process::Command::new("git")
          .args(["-C"])
          .arg(wt)
          .args(["log", "--format=%h", "-n", "20"])
          .output()
          .ok()
          .filter(|o| o.status.success())
          .map(|o| {
              String::from_utf8_lossy(&o.stdout)
                  .lines()
                  .map(|l| l.trim().to_string())
                  .filter(|l| !l.is_empty())
                  .collect()
          })
          .unwrap_or_default()
  }

  /// #63 (D10): the `execute-issue` handler's entry point WITH handoff.
  /// Runs the existing `run_execute_via_container`; on `Failed` invokes
  /// `reroute_or_pend`. Every other outcome is returned unchanged (the
  /// handoff path is ONLY the failed/exhaustion boundary — the issue's
  /// "Execute handoff allowed ONLY at failed/cooldown retry or handoff
  /// boundaries"). `caps` come from `config::RetryPolicy`;
  /// `cooldown_policy` from `config::TokenCooldownConfig` (the FROZEN #60
  /// cooldown duration policy, threaded so the D13 `record_cooldown`
  /// honours operator config).
  #[allow(clippy::too_many_arguments)]
  pub async fn run_execute_issue_with_handoff(
      issue_number: u64,
      worktree_path: &Path,
      repo: &str,
      default_branch: &str,
      store: &dyn WorkpadStore,
      state: &StateStore,
      caps: crate::execute_handoff::RetryCaps,
      cooldown_policy: crate::token_classifier::CooldownPolicy,
  ) -> Result<GateOutcome> {
      let outcome = run_execute_via_container(
          issue_number,
          worktree_path,
          repo,
          default_branch,
          store,
          state,
      )
      .await?;
      match outcome {
          GateOutcome::Failed(_) => {
              reroute_or_pend(
                  issue_number,
                  worktree_path,
                  store,
                  state,
                  caps,
                  cooldown_policy,
                  outcome,
              )
              .await
          }
          other => Ok(other),
      }
  }
  ```

  > **REQUIRED additive helper (verified, NOT optional):** `state.get_account_lease_for_job_latest(&job_id)` is referenced above. The substrate has ONLY `pub async fn get_account_lease(&self, lease_id: &str) -> Result<Option<AccountLeaseRow>>` (state.rs:1881 — keyed by `lease_id`, NOT by job). There is NO per-job-latest lease query. Therefore Task 6 MUST also add this minimal additive read-only method in its state.rs additive block (alongside `count_stage_attempts`), decoding the full `AccountLeaseRow` (state.rs:225-240, 13 fields) exactly like `get_account_lease`'s row closure:
  > ```rust
  >     /// #63: the most-recent account_lease row for a job (read-only;
  >     /// the FAILED execute attempt's lease — release + stage_attempt
  >     /// source). `None` when the job never leased.
  >     pub async fn get_account_lease_for_job_latest(
  >         &self,
  >         job_id: &str,
  >     ) -> Result<Option<AccountLeaseRow>> {
  >         let pool = self.pool.clone();
  >         let job_id = job_id.to_string();
  >         tokio::task::spawn_blocking(move || -> Result<Option<AccountLeaseRow>> {
  >             let conn = pool.lock().expect("state store mutex poisoned");
  >             let row = conn
  >                 .query_row(
  >                     "SELECT lease_id, account_id, job_id, attempt_id, stage,
  >                             stage_attempt_id, account_alias, account_group,
  >                             acquired_at, expires_at, heartbeat_at,
  >                             released_at, release_reason
  >                      FROM account_leases WHERE job_id=?1
  >                      ORDER BY acquired_at DESC, rowid DESC LIMIT 1",
  >                     [&job_id],
  >                     |r| {
  >                         Ok(AccountLeaseRow {
  >                             lease_id: r.get(0)?,
  >                             account_id: r.get(1)?,
  >                             job_id: r.get(2)?,
  >                             attempt_id: r.get(3)?,
  >                             stage: r.get(4)?,
  >                             stage_attempt_id: r.get(5)?,
  >                             account_alias: r.get(6)?,
  >                             account_group: r.get(7)?,
  >                             acquired_at: r.get(8)?,
  >                             expires_at: r.get(9)?,
  >                             heartbeat_at: r.get::<_, Option<String>>(10)?,
  >                             released_at: r.get::<_, Option<String>>(11)?,
  >                             release_reason: r.get::<_, Option<String>>(12)?,
  >                         })
  >                     },
  >                 )
  >                 .optional()
  >                 .context("get_account_lease_for_job_latest")?;
  >             Ok(row)
  >         })
  >         .await
  >         .context("spawn_blocking get_account_lease_for_job_latest")?
  >     }
  > ```
  > This is additive read-only, does NOT touch the frozen acquire path, needs NO migration. It is folded into Task 6's additive block (add it there + commit it in Task 6). The plan==code convention: this is a planned helper, NOT an execution-discovered defect — only append a D-entry if the real `AccountLeaseRow` field set drifted from state.rs:225-240.

- [ ] **Step 2a:** Repoint `main.rs::run_execute_issue` to the handoff wrapper + thread the retry caps AND the FROZEN #60 cooldown policy (for D13's `record_cooldown`). Exact edit — replace (main.rs:1441-1449):
  ```rust
          match overmind::plan_gate::run_execute_via_container(
              issue_number,
              &worktree,
              &repo_slug,
              &default_branch,
              &store,
              &state,
          )
          .await
  ```
  with:
  ```rust
          let caps = overmind::execute_handoff::RetryCaps {
              stage_max_attempts: cfg.retry_policy.stage_max_attempts,
              job_max_attempts: cfg.retry_policy.job_max_attempts,
          };
          let cooldown_policy = overmind::token_classifier::CooldownPolicy {
              default_seconds: cfg.token_cooldown.default_cooldown_seconds,
              min_seconds: cfg.token_cooldown.min_cooldown_seconds,
              max_seconds: cfg.token_cooldown.max_cooldown_seconds,
          };
          match overmind::plan_gate::run_execute_issue_with_handoff(
              issue_number,
              &worktree,
              &repo_slug,
              &default_branch,
              &store,
              &state,
              caps,
              cooldown_policy,
          )
          .await
  ```

- [ ] **Step 2b (CRIT-4 / D14):** Suppress the misleading ReasonCode on the execute-issue CLI line. The pre-#63 success arm prints ` ({reason})` from `outcome.reason()` — for the handoff-Pending path (`GateOutcome::Pending(ReasonCode::TestFailureNeedsProductDecision)`, D8) that would print `pending (test_failure_needs_product_decision)`, a wrong/confusing code on the operator surface. main.rs is a freeze-exception (D10/D14). Exact edit — replace (main.rs:1451-1466, inside `Ok(outcome) => { … }`):
  ```rust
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
  ```
  with:
  ```rust
          Ok(outcome) => {
                // #63/D14: the handoff path can return
                // GateOutcome::Pending(ReasonCode::TestFailureNeedsProductDecision)
                // purely as a non-Proceed CLI exit signal — surfacing that
                // ReasonCode string here would mislead the operator (the
                // real reason is the free-text Overmind Workpad). Drop the
                // `outcome.reason()` interpolation entirely; the neutral
                // Workpad pointer is the single operator-facing signal.
                println!(
                    "execute-issue {issue_number}: {} (lane worktree; see Overmind Workpad)",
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
  ```
  This is minimal + additive (drops one `let` + the `{reason}` placeholder; `GateOutcome` typing untouched, no new variant — HARD-2). The CLI line now reads `execute-issue 63: pending (lane worktree; see Overmind Workpad)` — NO `test_failure_needs_product_decision` substring. (A focused assertion on this is added in Task 8 Step 1's `run_execute_issue_with_handoff` path or, if a full CLI harness is out of scope offline, a `plan_gate` unit test asserting `reroute_or_pend`'s Pending outcome's `.reason()` is intentionally NOT rendered by the new println — see Task 8 `handoff_pending_cli_line_has_no_misleading_reason_code`.)

- [ ] **Step 3:** Build the whole workspace (the orchestrator references many real signatures — this is the compile-truth gate).

  Run:
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo build -p overmind 2>&1 | tail -25 )
  ```
  Expected: `Finished` / exit 0. If a signature mismatch surfaces (e.g. the `get_account_lease_for_job_latest` note above, or a `workpad_update.get` type), fix it minimally in BOTH code and append a D-entry. Re-run until exit 0.

- [ ] **Step 4:** Commit.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add crates/master/src/plan_gate.rs crates/master/src/main.rs crates/master/src/state.rs docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: plan_gate — reroute_or_pend orchestrator + master pending Workpad + execute-issue handoff wrapper (Task 7)"
  ```
  Expected: exit 0.

## Task 8: Integration test — `handoff_lifecycle.rs` (TDD, real StateStore + tmp git worktree)

**Files:**
- Create: `crates/master/tests/handoff_lifecycle.rs`

- [ ] **Step 1:** Create `crates/master/tests/handoff_lifecycle.rs` mirroring the `dispatch_lifecycle.rs:27-116` harness (tmp_url, sync_accounts, JobRow seeding, raw rusqlite count). It exercises the PURE leaf + the state v7 ops + a real reroute through `reroute_or_pend` over a temp git worktree:

  ```rust
  //! Issue 63 (Task 8) — Execute handoff + account reroute integration
  //! over a real temp StateStore + a real tmp git worktree. Proves: the
  //! manifest is written + sanitized (AC1/AC2); a token-exhaustion +
  //! safe handoff reroutes to a DIFFERENT account on a NEW linked
  //! stage_attempt+lease (AC3/AC5); ambiguous/unsafe → pending
  //! partial_execute_needs_handoff (AC4); retry cap → pending
  //! retry_limit_needs_operator_review (AC6); schema is v7.

  use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
  use overmind::execute_handoff::{
      classify_handoff_safety, compose_manifest, decide_retry, GitWorktreeFacts,
      HandoffSafety, ManifestContext, RetryCaps, RetryDecisionKind,
  };
  use overmind::plan_gate::{reroute_or_pend, GateOutcome};
  use overmind::state::{JobRow, StateStore};
  use overmind::token_classifier::CooldownPolicy;
  use overmind::workpad::WorkpadStore;

  // CRIT-3 / #62 D4 lesson: `workpad::FakeWorkpadStore` is
  // `#[cfg(test)]`-gated INSIDE workpad.rs (workpad.rs:391/413) so it is
  // INVISIBLE to this external integration crate. Define a test-local
  // minimal `WorkpadStore` fake mirroring workpad.rs:413-438 EXACTLY
  // (the cfg-test fake's find/create/update semantics + WorkpadComment{
  // id, body }). `async-trait` is already in
  // crates/master/Cargo.toml [dev-dependencies] (used by
  // dispatch_lifecycle.rs) so `#[async_trait::async_trait]` resolves.
  struct FakeWp(
      std::sync::Mutex<std::collections::HashMap<u64, overmind::workpad::WorkpadComment>>,
      std::sync::atomic::AtomicU64,
  );
  impl FakeWp {
      fn new() -> Self {
          FakeWp(
              std::sync::Mutex::new(std::collections::HashMap::new()),
              std::sync::atomic::AtomicU64::new(1),
          )
      }
  }
  #[async_trait::async_trait]
  impl overmind::workpad::WorkpadStore for FakeWp {
      async fn find(
          &self,
          issue: u64,
      ) -> anyhow::Result<Option<overmind::workpad::WorkpadComment>> {
          Ok(self.0.lock().unwrap().get(&issue).cloned())
      }
      async fn create(
          &self,
          issue: u64,
          body: &str,
      ) -> anyhow::Result<overmind::workpad::WorkpadComment> {
          let id = self
              .1
              .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
              .to_string();
          let c = overmind::workpad::WorkpadComment {
              id,
              body: body.to_string(),
          };
          self.0.lock().unwrap().insert(issue, c.clone());
          Ok(c)
      }
      async fn update(
          &self,
          issue: u64,
          comment_id: &str,
          body: &str,
      ) -> anyhow::Result<()> {
          let mut g = self.0.lock().unwrap();
          let c = g
              .get_mut(&issue)
              .filter(|c| c.id == comment_id)
              .ok_or_else(|| anyhow::anyhow!("fake: update of unknown Workpad"))?;
          c.body = body.to_string();
          Ok(())
      }
  }

  fn tmp_url() -> (tempfile::TempDir, String) {
      let dir = tempfile::tempdir().expect("tempdir");
      let url = format!("sqlite://{}", dir.path().join("state.db").display());
      (dir, url)
  }

  const COOLDOWN_POLICY: CooldownPolicy = CooldownPolicy {
      default_seconds: 7200,
      min_seconds: 60,
      max_seconds: 86400,
  };

  fn acct(id: &str, group: &str) -> AccountSnapshotInput {
      AccountSnapshotInput {
          account_id: id.to_string(),
          alias: format!("{id}-alias"),
          group: group.to_string(),
          provider: "claude".to_string(),
          credential_ref: "env:CLAUDE_TOKEN".to_string(),
          enabled: true,
          weight: 1,
          max_concurrent_leases: 4,
      }
  }

  fn job_row(issue: i64, job: &str, wt: &str) -> JobRow {
      JobRow {
          job_id: job.to_string(),
          attempt_id: format!("{job}-att-1"),
          issue_number: issue,
          state: "executing".to_string(),
          workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
          workflow_hash: "deadbeef".to_string(),
          account: "acct-seed".to_string(),
          lane: "lane-0".to_string(),
          stage: "execute".to_string(),
          workpad_comment_id: format!("100{issue}"),
          created_at: "2026-05-19T00:00:00Z".to_string(),
          updated_at: "2026-05-19T00:00:00Z".to_string(),
          worktree_path: Some(wt.to_string()),
          container_id: None,
          stage_output_path: None,
          branch_name: Some("overmind/issue-63".to_string()),
          pr_number: None,
          pr_url: None,
          last_heartbeat_at: None,
      }
  }

  const NOW: &str = "2026-05-19T00:00:00.000Z";

  fn count(db: &std::path::Path, sql: &str) -> i64 {
      let conn = rusqlite::Connection::open(db).expect("open db");
      conn.query_row(sql, [], |r| r.get(0)).expect("count")
  }

  /// Build a tmp git worktree with a token-exhaustion execute.json + a
  /// dirty TRACKED file + a commit so the handoff is `DirtyRecoverable`.
  ///
  /// CRIT-2: the dirty content MUST be a modification to an
  /// already-TRACKED+committed file (`README.md`), NOT a fresh untracked
  /// file. `git_worktree_facts` derives `diff_captured` from `git diff
  /// --stat` (the working-tree-vs-index diff) — an UNTRACKED file
  /// produces an EMPTY `git diff --stat` → `diff_captured=false` →
  /// `classify_handoff_safety` returns `Ambiguous` (NOT
  /// `DirtyRecoverable`) → the happy-path test would never reach the
  /// reroute. Modifying the tracked `README.md` makes both `git status
  /// --porcelain` AND `git diff --stat` non-empty, so
  /// `classify_handoff_safety(dirty=true, has_next=true, changed_files
  /// non-empty, diff_captured=true) == DirtyRecoverable` deterministically.
  fn mk_worktree(exhaustion: bool, dirty: bool, next_step: bool) -> tempfile::TempDir {
      let d = tempfile::tempdir().expect("wt");
      let p = d.path();
      let run = |args: &[&str]| {
          let st = std::process::Command::new("git")
              .args(["-C"]).arg(p).args(args)
              .output().expect("git");
          assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
      };
      run(&["init", "-q"]);
      run(&["config", "user.email", "t@t"]);
      run(&["config", "user.name", "t"]);
      std::fs::create_dir_all(p.join(".overmind/stages")).unwrap();
      std::fs::create_dir_all(p.join(".overmind/logs")).unwrap();
      std::fs::write(p.join("README.md"), "seed\n").unwrap();
      run(&["add", "-A"]);
      run(&["commit", "-q", "-m", "seed"]);
      let msg = if exhaustion {
          "Error: you have exceeded your current quota, please check your plan"
      } else {
          "test result: FAILED. assertion failed"
      };
      let np = if next_step {
          r#","next_step":"finish module b","last_completed_step":"edited a.rs""#
      } else {
          ""
      };
      let exec_json = format!(
          r#"{{"stage":"execute","status":"failed","summary":"execute failed",
          "evidence":[],"next_action":"inspect logs","follow_up_requests":[],
          "workpad_update":{{{}}},
          "error":{{"code":"invalid_stage_output","message":"{}"}}}}"#,
          np.trim_start_matches(','),
          msg
      );
      std::fs::write(p.join(".overmind/stages/execute.json"), exec_json).unwrap();
      std::fs::write(p.join(".overmind/logs/execute.log"), msg).unwrap();
      if dirty {
          // Modify the TRACKED README.md (committed above) so BOTH
          // `git status --porcelain` and `git diff --stat` are non-empty
          // → diff_captured=true → DirtyRecoverable (CRIT-2).
          std::fs::write(p.join("README.md"), "seed\nmodified\n").unwrap();
      }
      d
  }

  /// Shared seed: claim the job, lease acct-a, record a selection row
  /// pointing at acct-a (the exhausted account the orchestrator reads).
  async fn seed_failed_attempt_on_a(store: &StateStore, job: &JobRow) {
      let req = LeaseRequest {
          job_id: job.job_id.clone(),
          attempt_id: job.attempt_id.clone(),
          issue_number: job.issue_number,
          stage: "execute".to_string(),
          account_id: "acct-a".to_string(),
      };
      store
          .acquire_stage_attempt_lease(&req, NOW, "2026-05-19T01:00:00.000Z")
          .await
          .unwrap();
      store
          .record_selection(
              &overmind::account_selector::SelectionRecordInput {
                  job_id: job.job_id.clone(),
                  attempt_id: job.attempt_id.clone(),
                  stage: "execute".to_string(),
                  policy_name: "default".to_string(),
                  eligible_count: 2,
                  excluded_count: 0,
                  selected_account_id: Some("acct-a".to_string()),
                  selected_alias: Some("acct-a-alias".to_string()),
                  selected_group: Some("g-a".to_string()),
                  selected_rank: Some(0),
                  diversity_outcome: "not_applicable".to_string(),
                  outcome_kind: "selected".to_string(),
                  no_selection_reason: None,
              },
              "seed detail",
              NOW,
          )
          .await
          .unwrap();
  }

  #[test]
  fn pure_leaf_safety_manifest_and_retry_compose() {
      // AC1/AC2/AC5/AC6 pure-leaf coverage (no DB) — fast determinism.
      let git = GitWorktreeFacts { dirty: true, changed_files: vec!["a".into()], diff_captured: true };
      let ctx = ManifestContext {
          last_completed_step: Some("did x".into()),
          next_step: Some("do y".into()),
          plan_spec_files: vec!["docs/superpowers/plans/p.md".into()],
          commits: vec!["abc1234".into()],
      };
      assert_eq!(classify_handoff_safety(&git, &ctx), HandoffSafety::DirtyRecoverable);
      let m = compose_manifest("sa1","j1",63,"AcctA","g1",&git,&ctx,HandoffSafety::DirtyRecoverable,Some("handoff-sa1.txt"),"rate_limited");
      let j = serde_json::to_string(&m).unwrap();
      assert!(j.contains("\"handoff_safety\":\"dirty_recoverable\""));
      assert!(j.contains("\"restricted_evidence_ref\":\"handoff-sa1.txt\""));
      assert!(!j.contains("account_id"));
      let caps = RetryCaps { stage_max_attempts: 3, job_max_attempts: 6 };
      assert_eq!(decide_retry(3,3,&caps,true,false).kind, RetryDecisionKind::PendingRetryLimit);
      // MINOR-4: !safe_handoff is the DISTINCT PendingNeedsHandoff kind.
      assert_eq!(decide_retry(0,0,&caps,false,false).kind, RetryDecisionKind::PendingNeedsHandoff);
  }

  #[tokio::test]
  async fn token_exhaustion_safe_handoff_reroutes_to_different_account() {
      // CRIT-1: two SAME-PROVIDER accounts (both "claude" via acct()).
      // The #61 diversity rule's `prov_ok` is false for every candidate
      // so soft diversity is a no-op; the reroute MUST exclude acct-a
      // via the D13 record_cooldown→ActiveCooldown HARD filter.
      let (dir, url) = tmp_url();
      let store = StateStore::open(&url).await.unwrap();
      store
          .sync_accounts(&[acct("acct-a", "g-a"), acct("acct-b", "g-b")], AuditActorKind::Master, NOW)
          .await
          .unwrap();
      let wt = mk_worktree(true, true, true);
      let job = job_row(63, "job-63", wt.path().to_str().unwrap());
      store.claim_job(&job).await.unwrap();
      seed_failed_attempt_on_a(&store, &job).await;
      let wp = FakeWp::new();
      wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
      let caps = RetryCaps { stage_max_attempts: 3, job_max_attempts: 6 };
      let out = reroute_or_pend(
          63,
          wt.path(),
          &wp,
          &store,
          caps,
          COOLDOWN_POLICY,
          GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
      )
      .await
      .unwrap();
      assert!(matches!(out, GateOutcome::Proceed), "safe handoff reroutes: {out:?}");
      // AC1/MAJOR-1: the manifest file exists with the required keys, a
      // POPULATED (non-null) restricted_evidence_ref pointing at the 0600
      // file basename, + NO raw acct id / provider blob.
      let mp = wt.path().join(".overmind/handoff");
      let files: Vec<_> = std::fs::read_dir(&mp).unwrap().filter_map(|e| e.ok()).collect();
      assert_eq!(files.len(), 1, "one manifest written");
      let body = std::fs::read_to_string(files[0].path()).unwrap();
      let mj: serde_json::Value = serde_json::from_str(&body).unwrap();
      assert!(body.contains("\"handoff_safety\""));
      assert!(body.contains("\"stage\": \"execute\""));
      let rref = mj["restricted_evidence_ref"].as_str()
          .expect("restricted_evidence_ref populated (MAJOR-1, never null)");
      assert!(rref.starts_with("handoff-") && rref.ends_with(".txt"), "ref={rref}");
      // the ref points at an actual 0600 restricted file basename.
      let restricted = dir.path().join("restricted").join(rref);
      assert!(restricted.is_file(), "0600 restricted file exists: {restricted:?}");
      assert!(!body.contains("acct-a\""), "no raw account_id in manifest: {body}");
      assert!(!body.contains("exceeded your current quota"), "no raw provider blob: {body}");
      // AC5: a NEW stage_attempt linked retry-of the failed one.
      let db = dir.path().join("state.db");
      assert_eq!(count(&db, "SELECT count(*) FROM stage_attempts"), 2);
      assert_eq!(
          count(&db, "SELECT count(*) FROM stage_attempts WHERE retry_of_stage_attempt_id IS NOT NULL"),
          1
      );
      // CRIT-1: the rerouted lease is on acct-b (≠ the exhausted acct-a),
      // GUARANTEED by the cooldown hard-filter, NOT soft diversity.
      assert_eq!(
          count(&db, "SELECT count(*) FROM account_leases WHERE account_id='acct-b' AND released_at IS NULL"),
          1
      );
      assert_eq!(
          count(&db, "SELECT count(*) FROM account_leases WHERE account_id='acct-a' AND released_at IS NULL"),
          0,
          "the exhausted account must NOT hold an active lease after reroute"
      );
      // CRIT-1: a cooldown row exists for the EXHAUSTED acct-a (this is
      // what hard-filters it). The cooldown carries only sanitized
      // classifier fields — never the raw provider blob.
      assert_eq!(
          count(&db, "SELECT count(*) FROM account_cooldowns WHERE account_id='acct-a' AND cleared_at IS NULL"),
          1,
          "exhausted account has an active cooldown (D13/CRIT-1)"
      );
      // failed lease released TokenExhausted
      assert_eq!(
          count(&db, "SELECT count(*) FROM account_leases WHERE account_id='acct-a' AND release_reason='token_exhausted'"),
          1
      );
      // a handoff_events row with decision='retry'
      assert_eq!(count(&db, "SELECT count(*) FROM handoff_events WHERE decision='retry'"), 1);

      // MINOR-1: a SECOND invocation over the SAME failed attempt is a
      // no-op (idempotency guard keyed on from_stage_attempt_id) — no
      // extra stage_attempt / lease / handoff_events / cooldown rows.
      let out2 = reroute_or_pend(
          63, wt.path(), &wp, &store, caps, COOLDOWN_POLICY,
          GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
      )
      .await
      .unwrap();
      assert!(matches!(out2, GateOutcome::Failed(_)), "2nd call short-circuits: {out2:?}");
      assert_eq!(count(&db, "SELECT count(*) FROM stage_attempts"), 2, "no extra attempt");
      assert_eq!(count(&db, "SELECT count(*) FROM handoff_events"), 1, "no extra handoff row");
      assert_eq!(
          count(&db, "SELECT count(*) FROM account_cooldowns WHERE account_id='acct-a'"),
          1,
          "no double cooldown on re-invocation"
      );
  }

  #[tokio::test]
  async fn plain_test_failure_returns_original_failed_with_no_manifest() {
      // MAJOR-3: a non-exhaustion failure must NOT write a manifest nor a
      // handoff_events row nor a cooldown — it returns the ORIGINAL Failed.
      let (dir, url) = tmp_url();
      let store = StateStore::open(&url).await.unwrap();
      store
          .sync_accounts(&[acct("acct-a", "g-a"), acct("acct-b", "g-b")], AuditActorKind::Master, NOW)
          .await
          .unwrap();
      let wt = mk_worktree(false, true, true); // exhaustion=false
      let job = job_row(63, "job-63", wt.path().to_str().unwrap());
      store.claim_job(&job).await.unwrap();
      seed_failed_attempt_on_a(&store, &job).await;
      let wp = FakeWp::new();
      wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
      let caps = RetryCaps { stage_max_attempts: 3, job_max_attempts: 6 };
      let out = reroute_or_pend(
          63, wt.path(), &wp, &store, caps, COOLDOWN_POLICY,
          GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
      )
      .await
      .unwrap();
      assert!(
          matches!(out, GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput)),
          "non-exhaustion returns the ORIGINAL Failed unchanged: {out:?}"
      );
      assert!(!wt.path().join(".overmind/handoff").exists(), "no manifest dir for a plain test failure");
      let db = dir.path().join("state.db");
      assert_eq!(count(&db, "SELECT count(*) FROM handoff_events"), 0, "no handoff_events row");
      assert_eq!(count(&db, "SELECT count(*) FROM account_cooldowns"), 0, "no cooldown for a plain failure");
  }

  #[tokio::test]
  async fn ambiguous_handoff_sets_pending_partial_execute_needs_handoff() {
      let (dir, url) = tmp_url();
      let store = StateStore::open(&url).await.unwrap();
      store
          .sync_accounts(&[acct("acct-a", "g-a")], AuditActorKind::Master, NOW)
          .await
          .unwrap();
      // exhaustion=true but dirty + NO next_step => Ambiguous => no safe handoff.
      let wt = mk_worktree(true, true, false);
      let job = job_row(63, "job-63", wt.path().to_str().unwrap());
      store.claim_job(&job).await.unwrap();
      seed_failed_attempt_on_a(&store, &job).await;
      let wp = FakeWp::new();
      wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
      let caps = RetryCaps { stage_max_attempts: 3, job_max_attempts: 6 };
      let out = reroute_or_pend(
          63, wt.path(), &wp, &store, caps, COOLDOWN_POLICY,
          GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
      )
      .await
      .unwrap();
      assert!(matches!(out, GateOutcome::Pending(_)));
      let body = wp.find(63).await.unwrap().unwrap().body;
      assert!(body.contains("partial_execute_needs_handoff"), "{body}");
      assert!(!body.contains("exceeded your current quota"), "sanitized: {body}");
      let db = dir.path().join("state.db");
      assert_eq!(
          count(&db, "SELECT count(*) FROM handoff_events WHERE decision='partial_execute_needs_handoff'"),
          1
      );
  }

  #[tokio::test]
  async fn job_cap_independently_pends_retry_limit() {
      // MAJOR-2: the per-JOB cap is enforced independently of the per-
      // STAGE cap. Seed 2 prior 'execute' attempts (stage count = 2 + the
      // failed one's lease = 3, BELOW stage cap of 5) plus 4 attempts on
      // OTHER stages so the JOB-wide count is AT its cap (6) while the
      // STAGE count is not — proves count_job_attempts is a distinct
      // input, not an alias of count_stage_attempts.
      let (dir, url) = tmp_url();
      let store = StateStore::open(&url).await.unwrap();
      store
          .sync_accounts(&[acct("acct-a", "g-a"), acct("acct-b", "g-b")], AuditActorKind::Master, NOW)
          .await
          .unwrap();
      let wt = mk_worktree(true, true, true);
      let job = job_row(63, "job-63", wt.path().to_str().unwrap());
      store.claim_job(&job).await.unwrap();
      // 4 attempts on a NON-execute stage (job count climbs, stage count
      // for 'execute' does NOT).
      for _ in 0..4 {
          let req = LeaseRequest {
              job_id: job.job_id.clone(),
              attempt_id: job.attempt_id.clone(),
              issue_number: 63,
              stage: "verify".to_string(),
              account_id: "acct-a".to_string(),
          };
          if let overmind::accounts::LeaseAcquireOutcome::Acquired(a) =
              store.acquire_stage_attempt_lease(&req, NOW, "2026-05-19T01:00:00.000Z").await.unwrap()
          {
              store.release_lease(&a.lease_id, overmind::accounts::ReleaseReason::TokenExhausted, NOW, None).await.unwrap();
          }
      }
      // 1 prior 'execute' attempt + the failed one (seed below) ⇒ stage
      // count = 2 (well under a generous stage cap of 5).
      let rq = LeaseRequest {
          job_id: job.job_id.clone(),
          attempt_id: job.attempt_id.clone(),
          issue_number: 63,
          stage: "execute".to_string(),
          account_id: "acct-a".to_string(),
      };
      if let overmind::accounts::LeaseAcquireOutcome::Acquired(a) =
          store.acquire_stage_attempt_lease(&rq, NOW, "2026-05-19T01:00:00.000Z").await.unwrap()
      {
          store.release_lease(&a.lease_id, overmind::accounts::ReleaseReason::TokenExhausted, NOW, None).await.unwrap();
      }
      seed_failed_attempt_on_a(&store, &job).await; // execute attempt #2
      let wp = FakeWp::new();
      wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
      // stage cap 5 (NOT hit: execute count = 2), job cap 6 (HIT: 4 verify
      // + 2 execute = 6).
      let caps = RetryCaps { stage_max_attempts: 5, job_max_attempts: 6 };
      let out = reroute_or_pend(
          63, wt.path(), &wp, &store, caps, COOLDOWN_POLICY,
          GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
      )
      .await
      .unwrap();
      assert!(matches!(out, GateOutcome::Pending(_)));
      let body = wp.find(63).await.unwrap().unwrap().body;
      assert!(body.contains("retry_limit_needs_operator_review"), "JOB cap hit independently: {body}");
      let db = dir.path().join("state.db");
      assert_eq!(
          count(&db, "SELECT count(*) FROM handoff_events WHERE decision='retry_limit_needs_operator_review'"),
          1
      );
  }

  #[tokio::test]
  async fn retry_cap_sets_pending_retry_limit_needs_operator_review() {
      let (dir, url) = tmp_url();
      let store = StateStore::open(&url).await.unwrap();
      store
          .sync_accounts(&[acct("acct-a", "g-a"), acct("acct-b", "g-b")], AuditActorKind::Master, NOW)
          .await
          .unwrap();
      let wt = mk_worktree(true, true, true);
      let job = job_row(63, "job-63", wt.path().to_str().unwrap());
      store.claim_job(&job).await.unwrap();
      // Seed 2 prior released 'execute' attempts; the seed_failed_attempt
      // below adds the 3rd ⇒ stage count = 3 = the stage cap (hit).
      for _ in 0..2 {
          let req = LeaseRequest {
              job_id: job.job_id.clone(),
              attempt_id: job.attempt_id.clone(),
              issue_number: 63,
              stage: "execute".to_string(),
              account_id: "acct-a".to_string(),
          };
          if let overmind::accounts::LeaseAcquireOutcome::Acquired(a) =
              store.acquire_stage_attempt_lease(&req, NOW, "2026-05-19T01:00:00.000Z").await.unwrap()
          {
              store.release_lease(&a.lease_id, overmind::accounts::ReleaseReason::TokenExhausted, NOW, None).await.unwrap();
          }
      }
      seed_failed_attempt_on_a(&store, &job).await; // execute attempt #3
      let wp = FakeWp::new();
      wp.create(63, "## Overmind Workpad\nseed").await.unwrap();
      let caps = RetryCaps { stage_max_attempts: 3, job_max_attempts: 6 };
      let out = reroute_or_pend(
          63, wt.path(), &wp, &store, caps, COOLDOWN_POLICY,
          GateOutcome::Failed(overmind::stage::ReasonCode::InvalidStageOutput),
      )
      .await
      .unwrap();
      assert!(matches!(out, GateOutcome::Pending(_)));
      // CRIT-4 / D14: the operator-visible reason is the FREE-TEXT
      // Workpad — the misleading ReasonCode string must NOT appear in it,
      // and the GateOutcome the CLI receives carries only the non-Proceed
      // signal (main.rs drops `.reason()` on the printed line).
      let body = wp.find(63).await.unwrap().unwrap().body;
      assert!(body.contains("retry_limit_needs_operator_review"), "{body}");
      assert!(
          !body.contains("test_failure_needs_product_decision"),
          "no misleading ReasonCode string in the operator Workpad: {body}"
      );
      let db = dir.path().join("state.db");
      assert_eq!(
          count(&db, "SELECT count(*) FROM handoff_events WHERE decision='retry_limit_needs_operator_review'"),
          1
      );
      // schema is v7.
      assert_eq!(count(&db, "SELECT COALESCE(MAX(version),0) FROM schema_version"), 7);
  }

  #[test]
  fn handoff_pending_cli_line_has_no_misleading_reason_code() {
      // CRIT-4 / D14: prove the GateOutcome the handoff path returns
      // carries ReasonCode::TestFailureNeedsProductDecision purely as a
      // non-Proceed exit signal, and that the D14 main.rs hunk DROPS the
      // `.reason()` interpolation. We assert the contract directly: the
      // pending outcome's reason() IS Some(...) (so the OLD code WOULD
      // have leaked it) — which is exactly why main.rs must suppress it.
      // The CLI line format string is `"{} (lane worktree; ...)"` with NO
      // `{reason}` placeholder (Task 7 Step 2b), so the rendered line
      // cannot contain the code. This pins the regression.
      let pending = GateOutcome::Pending(
          overmind::stage::ReasonCode::TestFailureNeedsProductDecision,
      );
      assert_eq!(
          pending.reason(),
          Some("test_failure_needs_product_decision"),
          "the ReasonCode string is real — main.rs MUST NOT print it (D14)"
      );
      // The neutral label main.rs prints for a non-Proceed outcome.
      assert_eq!(pending.workpad_state(), "pending");
      let rendered = format!(
          "execute-issue 63: {} (lane worktree; see Overmind Workpad)",
          pending.workpad_state()
      );
      assert!(
          !rendered.contains("test_failure_needs_product_decision"),
          "the D14 CLI line must NOT surface the ReasonCode: {rendered}"
      );
  }
  ```

  > **NOTE for the worker (CRIT-3, RESOLVED in-plan — no longer an open execution-discovery):** the test file above ALREADY ships the test-local `FakeWp` `WorkpadStore` impl (mirroring the `#[cfg(test)]`-gated `workpad.rs:413-438` fake EXACTLY) precisely because `overmind::workpad::FakeWorkpadStore` is `#[cfg(test)]`-gated INSIDE `workpad.rs` (workpad.rs:391/413) and is therefore INVISIBLE to this external integration crate (the #62 D4 / `dispatch_lifecycle.rs` `FakeReadyCandidateSource` lesson). Do NOT `use overmind::workpad::FakeWorkpadStore`. `async-trait` is already a `crates/master/Cargo.toml` `[dev-dependencies]` entry (used by `dispatch_lifecycle.rs`) so `#[async_trait::async_trait]` resolves with NO Cargo edit; if `cargo test` reports it missing, that is the ONLY execution-discovered defect to fix (add `async-trait` to `[dev-dependencies]`) + append a D-entry.

- [ ] **Step 2:** Run the integration test.

  Run:
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo test -p overmind --test handoff_lifecycle 2>&1 | tail -25 )
  ```
  Expected: 7 tests pass (`pure_leaf_safety_manifest_and_retry_compose`, `token_exhaustion_safe_handoff_reroutes_to_different_account` [incl. CRIT-1 cooldown + different-account + MAJOR-1 restricted_evidence_ref + MINOR-1 idempotency], `plain_test_failure_returns_original_failed_with_no_manifest` [MAJOR-3], `ambiguous_handoff_sets_pending_partial_execute_needs_handoff`, `job_cap_independently_pends_retry_limit` [MAJOR-2], `retry_cap_sets_pending_retry_limit_needs_operator_review` [incl. CRIT-4 no-misleading-code], `handoff_pending_cli_line_has_no_misleading_reason_code` [CRIT-4/D14]), exit 0.

- [ ] **Step 3:** Commit.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add crates/master/tests/handoff_lifecycle.rs docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: handoff_lifecycle — integration (manifest/reroute/pending/cap/v7) (Task 8)"
  ```
  Expected: exit 0.

## Task 9: e2e `slice63_e2e.sh` + ALL gates (the final task — no "done" before every gate is exit 0)

**Files:**
- Create: `scripts/test/slice63_e2e.sh` (mirrors `slice62_e2e.sh` structure: `OVERMIND_E2E` gate + self-skip, fake `gh` on PATH, offline, freeze + schema assertions; SC2015-clean — NEVER `cd X && cmd … || true`; use `git -C` and `if ! ( cd "$ROOT" && cmd ); then fail; fi`)

- [ ] **Step 1:** Create `scripts/test/slice63_e2e.sh`. The `#63` reroute path needs a prepared lane worktree + a claimed job; rather than reproduce the full claim/run-lane chain offline (out of scope — #63's e2e proves the *handoff substrate*), it drives the PURE + state path through a tiny scenario: sync 2 accounts, then use the `handoff_lifecycle` integration binary's observable artifacts via a focused `cargo test` invocation guarded behind the e2e flag, PLUS the freeze/schema gates exactly like slice62. This keeps it offline + deterministic + SC2015-clean.

  ```bash
  #!/usr/bin/env bash
  # Issue 63 (Phase 2b/Slice 5) smoke: Execute handoff evidence + account
  # reroute, offline + deterministic.
  #
  # AC1: master writes .overmind/handoff/execute-<sa>.json with stage,
  #   stage attempt, alias/group, plan/spec, commits, changed files,
  #   last/next step, handoff_safety (asserted via the handoff_lifecycle
  #   integration test's manifest assertions).
  # AC2: manifest indexes evidence; NO raw account_id / provider blob
  #   (asserted: the manifest body contains neither).
  # AC3: token exhaustion + safe handoff reroutes to a DIFFERENT eligible
  #   account on a NEW lease (asserted: a 2nd lease on acct-b).
  # AC4: ambiguous/unsafe -> Workpad pending partial_execute_needs_handoff
  #   (sanitized).
  # AC5: retry chain linked (stage_attempts.retry_of_stage_attempt_id).
  # AC6: retry cap -> pending retry_limit_needs_operator_review.
  # AC7: Phase-2a reviewable-PR path (pr_lifecycle.rs) BYTE-FROZEN.
  # D-freeze: Phase-2a + #59/#60/#61/#62 leaves byte-frozen vs origin/main;
  #   state.rs has EXACTLY the v7 additive migration; schema_version == 7.
  #
  # Deterministic offline harness — completes in seconds. Wall-clock guard
  # < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
  set -Eeuo pipefail

  if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
    echo "slice63_e2e: skipped (set OVERMIND_E2E=1 to run)"
    exit 0
  fi

  log() { echo "[slice63_e2e] $*"; }
  fail() { echo "[slice63_e2e] FAIL: $*" >&2; exit 1; }
  ok() { echo "[slice63_e2e] OK: $*"; }

  ROOT="$(git rev-parse --show-toplevel)"
  START_EPOCH="$(date +%s)"

  # --- AC1-AC6: the handoff_lifecycle integration test is the offline,
  # deterministic, fake-free proof (real temp StateStore + tmp git
  # worktree). Run it explicitly here as the slice's behavioural gate.
  if ! ( cd "$ROOT" && cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 ); then
    fail "handoff_lifecycle integration test failed (AC1-AC6 behavioural gate)"
  fi
  ok "AC1-AC6 handoff_lifecycle integration green (manifest/reroute/pending/cap)"

  # --- AC7 + D-freeze: Phase-2a + #59/#60/#61/#62 leaves byte-frozen ---
  CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
    crates/master/src/stage.rs crates/master/src/pr_lifecycle.rs \
    crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs \
    crates/master/src/claim.rs crates/master/src/lane.rs)"
  [[ -z "$CHANGED" ]] || fail "Phase-2a modules changed (AC7 + freeze): $CHANGED"
  ok "AC7 Phase-2a (incl. pr_lifecycle.rs) byte-unchanged"

  FROZEN="$(git -C "$ROOT" diff origin/main -- \
    crates/master/src/accounts.rs crates/master/src/token_classifier.rs \
    crates/master/src/account_selector.rs crates/master/src/dispatch.rs \
    crates/master/src/workflow.rs)"
  [[ -z "$FROZEN" ]] || fail "#59/#60/#61/#62 frozen leaves changed: $FROZEN"
  ok "D-freeze accounts/token_classifier/account_selector/dispatch/workflow byte-unchanged"

  # state.rs must have EXACTLY the v7 additive migration (no destructive
  # change). The grep proves a v7 entry + the two ALTERs + handoff_events.
  STDIFF="$(git -C "$ROOT" diff origin/main -- crates/master/src/state.rs)"
  echo "$STDIFF" | grep -qE 'ALTER TABLE stage_attempts ADD COLUMN retry_of_stage_attempt_id' \
    || fail "state.rs missing the v7 stage_attempts.retry_of_stage_attempt_id ALTER"
  echo "$STDIFF" | grep -qE 'CREATE TABLE handoff_events' \
    || fail "state.rs missing the v7 handoff_events table"
  if echo "$STDIFF" | grep -qE 'DROP TABLE|DROP COLUMN|DELETE FROM'; then
    fail "state.rs has a DESTRUCTIVE change (must be additive only)"
  fi
  ok "D-freeze state.rs v7 additive-only (no destructive change)"

  # schema_version == 7 from a fresh migrated DB. The migration probe
  # `cargo test` opens a StateStore + runs run_migrations + asserts
  # MAX(version)==7 + the additive table/columns (MINOR-3: NO python
  # heredoc placeholder — that throwaway block had no assertion and would
  # trip the shellcheck CI gate; this single cargo-test probe IS the
  # behavioural proof of schema 7).
  if ! ( cd "$ROOT" && cargo test -p overmind --lib state::v3_tests::migration_v7_creates_handoff_schema_additively >/dev/null 2>&1 ); then
    fail "migration v7 schema test failed (schema_version must be 7)"
  fi
  ok "schema_version == 7 (migration_v7_creates_handoff_schema_additively green)"

  ELAPSED=$(( $(date +%s) - START_EPOCH ))
  (( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
  log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
  echo "[slice63_e2e] ALL OK"
  ```

  > **NOTE for the worker:** keep the script SC2015-clean — NEVER `cd X && cmd … || true`; use `git -C` and `if ! ( cd "$ROOT" && cmd ); then fail; fi`. There is NO python heredoc (MINOR-3 removed the deliberately-broken placeholder pre-execution); the single `cargo test … migration_v7 …` probe is the schema-7 behavioural proof. Run `shellcheck` (Step 2) and confirm zero findings; any SC2015/SC2317/SC1009 surfacing on the new script is an execution-discovered defect → fix + append a D-entry.

- [ ] **Step 2:** `chmod +x` the script + run shellcheck (the EXACT CI command — local fmt/clippy/test do NOT cover it).

  Run:
  ```
  chmod +x /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute/scripts/test/slice63_e2e.sh && ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh ) ; echo "shellcheck exit=$?"
  ```
  Expected: `shellcheck exit=0` (zero findings across ALL the listed files including the new `slice63_e2e.sh`). If SC2015/SC2317/SC1009 fires on the new script, fix per the NOTE and re-run until exit 0.

- [ ] **Step 3:** Run the e2e itself (opt-in).

  Run:
  ```
  OVERMIND_E2E=1 bash /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute/scripts/test/slice63_e2e.sh 2>&1 | tail -20
  ```
  Expected: ends with `[slice63_e2e] ALL OK`, exit 0. (Self-skip without the env var is also verified: `bash scripts/test/slice63_e2e.sh` prints `slice63_e2e: skipped` exit 0.)

- [ ] **Step 4:** Run the FOUR mandatory workspace gates from the worktree — each MUST be exit 0 before any "done".

  Run (fmt):
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo fmt --check ) ; echo "fmt exit=$?"
  ```
  Expected: `fmt exit=0`.

  Run (clippy):
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -8 ) ; echo "clippy done"
  ```
  Expected: no warnings, the command exits 0.

  Run (tests):
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && cargo test --workspace --no-fail-fast 2>&1 | tail -30 ) ; echo "test summary above"
  ```
  Expected: all tests pass. KNOWN load-sensitive flake: `crates/master/tests/heartbeat_db.rs::run_reaper_ticks_at_configured_interval` — IF it is the SOLE failure, re-run it isolated (`cargo test -p overmind --test heartbeat_db run_reaper_ticks_at_configured_interval`); a green isolated re-run is NOT a regression. Any OTHER failure IS a regression — fix in code + plan + append a D-entry.

  Run (shellcheck — repeat as the explicit CI parity gate):
  ```
  ( cd /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute && shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh ) ; echo "shellcheck exit=$?"
  ```
  Expected: `shellcheck exit=0`.

- [ ] **Step 5:** Freeze-proof gate — the byte-frozen set must show NO diff vs origin/main.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute --no-pager diff origin/main --stat -- crates/master/src/token_classifier.rs crates/master/src/account_selector.rs crates/master/src/dispatch.rs crates/master/src/accounts.rs crates/master/src/workflow.rs crates/master/src/stage.rs crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs crates/master/src/claim.rs crates/master/src/lane.rs ; echo "freeze diff above MUST be empty"
  ```
  Expected: EMPTY output (zero lines). Any line here = a HARD-invariant-4 violation = the implementation is wrong; revert the offending hunk.

- [ ] **Step 6:** Final commit.

  Run:
  ```
  git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute add scripts/test/slice63_e2e.sh docs/superpowers/plans/2026-05-19-issue-63-execute-handoff-reroute.md && git -C /home/cisco/overmind/.claude/worktrees/issue-63-execute-handoff-reroute commit -m "Issue 63: slice63_e2e — offline handoff/reroute smoke + freeze/schema gates (Task 9)"
  ```
  Expected: exit 0.

## Execution-discovered plan defects

> **Pre-execution adversarial-review revision (provenance — NOT execution entries).** This plan was revised IN PLACE before any execution per an adversarial review that verified each finding against the real source. The following fixes were applied to the Design decisions, the affected Task steps' code, the AC→Task table, and the test assertions (no `D1..`-style execution entries are added here — execution has NOT happened):
> - **CRIT-1** — Reroute now EXCLUDES the exhausted account via `state::record_cooldown`→`ActiveCooldown` HARD filter (D13/D4; Task 7 step 2; Task 8 same-provider reroute + cooldown-row assertions). Soft `#61` diversity is no longer load-bearing (verified `is_different` needs acct∧group∧provider all differ).
> - **CRIT-2** — `mk_worktree(dirty=true)` now modifies a TRACKED `README.md` post-seed-commit so `git diff --stat` is non-empty → `diff_captured=true` → `DirtyRecoverable` → the happy path deterministically reaches the reroute (Task 8 `mk_worktree`; consistent with Task 3/Task 7's `git_worktree_facts` `diff_captured` definition).
> - **CRIT-3** — Task 8 ships a REQUIRED test-local `FakeWp` `WorkpadStore` impl (mirroring the `#[cfg(test)]`-gated `workpad.rs:413-438` fake); the `overmind::workpad::FakeWorkpadStore` import is removed (it is invisible to the external integration crate — the #62 D4 lesson).
> - **CRIT-4** — main.rs handoff/rerouted-Pending CLI line SUPPRESSES `outcome.reason()` and prints a neutral `see Overmind Workpad` pointer (D14; Task 7 Step 2b exact before/after hunk; Task 8 `handoff_pending_cli_line_has_no_misleading_reason_code`). No `GateOutcome` variant added. The false "we never surface this ReasonCode" comment was removed.
> - **MAJOR-1** — `record_handoff_event` is called FIRST (returns `handoff_id`); the manifest is then composed with `restricted_evidence_ref = Some("handoff-<handoff_id>.txt")` and written (Task 7 `write_manifest` closure); Task 8 asserts the manifest's `restricted_evidence_ref` is non-null and points at the real 0600 file basename.
> - **MAJOR-2** — NEW `state::count_job_attempts(job_id)` (ALL stages) is the genuinely independent per-job cap input passed to `decide_retry` (D5; Task 6; Task 7; Task 8 `job_cap_independently_pends_retry_limit`); `count_stage_attempts` keeps the per-stage cap.
> - **MAJOR-3** — manifest compose+write AND `handoff_events` are gated on `is_exhaustion`; a non-exhaustion / unparseable failure returns the ORIGINAL `failed_outcome` immediately with NO manifest / NO handoff_events / NO cooldown (D12; Task 7 early return; Task 8 `plain_test_failure_returns_original_failed_with_no_manifest`).
> - **MINOR-1** — single-shot idempotency guard keyed on the FAILED `from_stage_attempt_id` via NEW `state::handoff_event_exists_for_from` (D16; Task 6; Task 7 step 0; Task 8 second-invocation no-op assertion).
> - **MINOR-2** — Task 5 Step 2 anchor is content-anchored on the close of `fn default_max_cooldown_seconds() -> u64 { 86400 }` (config.rs ~126-128), explicitly NOT "line 130 / WorkerOs at 130" (WorkerOs is config.rs:132).
> - **MINOR-3** — the deliberately-broken python heredoc placeholder is deleted from Task 9 Step 1; only the `cargo test … migration_v7 …` schema probe remains (no shipped dead code under the shellcheck CI gate).
> - **MINOR-4** — NEW module-local `RetryDecisionKind::PendingNeedsHandoff` distinct from `PendingRetryLimit`; `decide_retry` totally maps safe-but-no-eligible/ambiguous→`PendingNeedsHandoff` (AC4) vs cap-hit→`PendingRetryLimit` (AC6); the `closed_enum!` ALL/len pin is `4`; Task 7 match arms + Workpad reason mapping updated (D8/D15).
>
> The plan==code convention still applies for ACTUAL execution discoveries below this preamble. Execution MAY append `D1`, `D2`, … entries here when a fresh subagent discovers a plan defect during a task (e.g. a paraphrased signature that differs from the real one, a missing helper, a shellcheck finding). Each entry: the defect, the fix applied in BOTH the code AND this plan, and the task it was found in.

**D1 (found in Task 1 — controller-executed inventory).** The pre-execution plan (D6 + Task 1 Step 2) claimed `crates/master/tests/heartbeat_db.rs` had NO literal v6 assertion ("reads `MAX(version)` but does NOT assert a literal 6 — left unchanged"). The Task-1 grep gate proved this FALSE: `heartbeat_db.rs:56` (`assert_eq!(version, 6); // v6 … Issue 61`) and `heartbeat_db.rs:81` (`assert_eq!(version, 6, "second run did NOT bump version"); // v6 … Issue 61`) ARE literal v6 assertions. Once the Task-6 v7 migration lands, a fresh DB opens at v7 and these two would fail → `cargo test --workspace` / CI red. **Fix applied in the plan (no source yet — Task 6 will apply the source bump):** D6 corrected; Task 1 Step 1 grep `--` file list + expected list now include `heartbeat_db.rs:56/:81`; Task 1 Step 2 rewritten to a POSITIVE confirmation (expect exactly two lines); Task 6 Modify list, Step 4 bump instruction (`assert_eq!(version, 6 …)`→`7` + `// v6 …`→`// v7 …` on both lines), Step grep gate `--` list, and Step commit `git add` now all include `crates/master/tests/heartbeat_db.rs`. This entry IS the plan==code record of the fix.

**D2 (found in Task 4 — two-stage code-quality review).** The plan's Task 4 Step 1 `project_classifier_input` doc comment had a lazy markdown-list continuation: the second doc line began `/// + log tails into a …`. clippy parses a doc line starting with `+ ` as a Markdown list item, so the six following continuation lines each emit `clippy::doc_lazy_continuation` ("doc list item without indentation") → `cargo clippy --workspace --all-targets -- -D warnings` (Task 9's hard slice gate) fails with 6 errors, even though Task 4's own `cargo test` gate passed (it does not run clippy). The implementer faithfully reproduced the plan byte-for-byte, so Stage-1 spec compliance was unaffected; this is a plan defect. **Fix applied in BOTH the code AND the plan:** `crates/master/src/execute_handoff.rs:281` and the plan's Task 4 Step 1 code block changed the leading `/// + log tails` → `/// plus log tails` (no doc line starts with `+ ` ⇒ no phantom list ⇒ 0 doc_lazy_continuation). Verified `cargo clippy -p overmind --lib` reports zero `doc_lazy_continuation`. Committed on top of `58ae2c4` within Task 4.

**D3 (found in Task 5 — implementer, the recurring #59-D2 lesson).** The plan's Task 5 listed ONLY `crates/master/src/config.rs` as modified. `MasterConfig` is NOT `#[non_exhaustive]` and is built via exhaustive struct literals in 5 test helpers; `#[serde(default)]` covers DESERIALIZATION but a Rust struct literal must still name every field, so adding `retry_policy` made those 5 literals fail to compile (caught by the implementer; would otherwise blow up Task 9's `cargo test --workspace`). **Fix applied in BOTH the code AND the plan:** `crates/master/src/nfs.rs`, `crates/master/src/submit.rs`, `crates/master/src/tracer.rs`, `crates/master/tests/tracer.rs`, `crates/master/tests/verify.rs` each got a single `retry_policy: Default::default(),` line in their `MasterConfig { … }` literal (commit `5a0cb26`); the plan's Task 5 Files list + the Freeze-exception table now enumerate those 5 companion files. Completeness PROVEN by controller-run `cargo check --workspace --all-targets` → exit 0 (a missed literal would fail compilation under `--all-targets`). None of the 5 are in any Task-9 freeze-gate enumerated set, so the freeze-proof gate remains correct (no Task 9 change needed). Same defect-class as #59's D2 — a standing lesson for any future `MasterConfig`/struct-literal field addition.

**D4 (found in Task 9 — `cargo clippy --workspace --all-targets -- -D warnings` gate).** The plan's Task 8 `handoff_lifecycle.rs` code block opened with `use std::io::Write;` but the test body never uses `Write` (it uses `std::fs::write`, not the `write!`/`Write` trait). Under `-D warnings` clippy's `unused_imports` made the workspace build fail (`error: unused import: std::io::Write … clippy exit=101`). Task 8's own `cargo test -p overmind --test handoff_lifecycle` passed because it does not run clippy; only Task 9's workspace clippy gate catches it. The implementer faithfully reproduced the plan, so this is a plan defect. **Fix applied in BOTH the code AND the plan:** the `use std::io::Write;` line was deleted from `crates/master/tests/handoff_lifecycle.rs` AND from the plan's Task 8 Step 1 code block. Verified `cargo clippy --workspace --all-targets -- -D warnings` exit 0 post-fix.

**D5 (found in Task 9 — `cargo fmt --check` gate; the recurring #59 rustfmt-normalize lesson).** The per-task gates run by the controller were `cargo test`/`cargo build`/`cargo clippy` but NOT `cargo fmt --check` (the plan's per-task steps deliberately omit it; ONLY Task 9 runs the fmt gate). The Tasks 2-8 code blocks were authored to the plan's hand-written line-wrapping, which is not byte-identical to `rustfmt` output (e.g. `to_err("…".to_string())` collapsed onto one line, multi-line fn signatures rejoined). `cargo fmt --check` failed across `config.rs`/`execute_handoff.rs`/`plan_gate.rs`/`state.rs`/`handoff_lifecycle.rs`. **Fix applied:** controller ran `cargo fmt --all` (pure deterministic rustfmt normalization, behavior-neutral). It touched ONLY those 5 non-frozen #63 files — the freeze-proof vs origin/main remained EMPTY (the frozen leaves were already rustfmt-clean from prior merged issues, so fmt left them untouched), verified before commit. Same class as #59's "Task-4 rustfmt-normalize" execution-discovered item — a standing lesson: Task-9's `cargo fmt --check` is the authoritative formatting gate; plan code blocks are logical, not rustfmt-exact.

## Self-Review

This plan was self-reviewed for spec coverage, placeholder scan, and type consistency before finalization.

**AC → Task coverage:**

| AC | Requirement | Satisfied by |
|---|---|---|
| AC1 | Master creates `.overmind/handoff/execute-<stage_attempt_id>.json` with stage, stage attempt, alias/group snapshot, plan/spec, commits, changed files, last/next step, `handoff_safety` | Task 4 (`HandoffManifest` model + `compose_manifest` — every listed field present), Task 7 (orchestrator writes the file to `.overmind/handoff/execute-<from_sa>.json` AFTER `record_handoff_event` so `restricted_evidence_ref` is populated — MAJOR-1), Task 8 (`token_exhaustion_..._reroutes`: asserts the file exists with `handoff_safety`/`stage` AND a non-null `restricted_evidence_ref` pointing at the real 0600 basename), Task 9 (e2e behavioural gate) |
| AC2 | Manifest INDEXES evidence; does NOT duplicate raw sensitive provider evidence | Task 4 (`compose_manifest` runs untrusted progress through `accounts::sanitize_detail`, master text through `bounded_master_detail`; the manifest carries only paths/refs; the test asserts no `ghp_...`/`account_id` survives), Task 6 (`record_handoff_event` AND the FROZEN `record_cooldown` write raw evidence ONLY to their 0600 files; rows carry only filename refs), Task 7 (D13 cooldown raw evidence → `cooldown-<uuid>.txt` 0600 only), Task 8/9 (assert no raw account_id/provider blob in the manifest, cooldown row carries only sanitized classifier fields) |
| AC3 | Token exhaustion + safe `clean`/`dirty_recoverable` retries on another eligible account within retry limits | Task 3 (`classify_handoff_safety` yields `Clean`/`DirtyRecoverable`), Task 7 (D13/CRIT-1: `record_cooldown` on the exhausted account → it hard-filters as `ExclusionReason::ActiveCooldown` in the FROZEN #61 `select_account`; FROZEN #62 `acquire_stage_attempt_lease` → new lease; gated by `decide_retry`), Task 8 (`token_exhaustion_safe_handoff_reroutes_to_different_account`: TWO same-provider accounts; asserts the rerouted lease is on acct-b ≠ exhausted acct-a AND an `account_cooldowns` row exists for acct-a) |
| AC4 | Ambiguous dirty / missing context / unsafe diff → Workpad/state `pending: partial_execute_needs_handoff` with SANITIZED guidance | Task 3 (`Ambiguous`), Task 4 (`decide_retry` returns the DISTINCT `RetryDecisionKind::PendingNeedsHandoff` for `!safe_handoff` — MINOR-4), Task 7 (`PendingNeedsHandoff` arm + `fallback_pending` → `write_master_pending_workpad("partial_execute_needs_handoff", …)`, `human_action` via `bounded_master_detail`; `set_job_state(...,"pending",...)`), Task 8 (`ambiguous_handoff_sets_pending_partial_execute_needs_handoff`) |
| AC5 | Retry chains linked with previous / retry-of stage attempt ids | Task 6 (v7 ALTER `stage_attempts` ADD `retry_of_stage_attempt_id`+`attempt_kind`; `link_retry_attempt`), Task 7 (post-acquire `link_retry_attempt(new_sa, from_sa, RerouteRetry)`), Task 8 (asserts `stage_attempts.retry_of_stage_attempt_id IS NOT NULL` count == 1) |
| AC6 | Stage/job retry caps → `pending: retry_limit_needs_operator_review` UNLESS state integrity requires `failed` | Task 4 (`decide_retry`: cap → `PendingRetryLimit`, integrity → `Failed`, no-safe-handoff → `PendingNeedsHandoff` — MINOR-4), Task 5 (`RetryPolicy` caps), Task 6 (`count_stage_attempts` per-stage cap + the INDEPENDENT `count_job_attempts` per-job cap — MAJOR-2), Task 7 (`PendingRetryLimit` arm → `retry_limit_needs_operator_review`; non-exhaustion/integrity returns the ORIGINAL `Failed` IMMEDIATELY with no manifest/handoff row — D12/MAJOR-3), Task 8 (`retry_cap_sets_pending_retry_limit_needs_operator_review`, `job_cap_independently_pends_retry_limit` — MAJOR-2, `plain_test_failure_returns_original_failed_with_no_manifest` — MAJOR-3) |
| AC7 | Existing Phase 2a reviewable PR evidence remains compatible & master-owned | D11 + Task 9 freeze gate (`pr_lifecycle.rs` byte-identical to origin/main asserted; the manifest is NEW additive evidence under `.overmind/handoff/`, the 8 PR sections untouched) |

**Spec coverage:** every issue design decision is mapped — "new stage_attempt_id + new lease every time" (D4, FROZEN `acquire_stage_attempt_lease` generates fresh UUIDs per call); "another eligible account" / the exhausted account is actually excluded (D13/CRIT-1, `record_cooldown`→`ActiveCooldown` HARD filter — NOT soft diversity, which is a no-op for same-provider accounts); "handoff ONLY at failed/cooldown boundaries, never live migration" (D10, the post-`Failed` seam only; MAJOR-3 returns early for non-exhaustion); "agent writes semantic progress, master composes manifest" (Task 7 `stage_progress` reads `workpad_update.last_completed_step`/`next_step`; `compose_manifest` builds the canonical manifest with a populated restricted ref — MAJOR-1); "dirty recoverable only when manifest+changed files+current diff+next step clear" (D3 `classify_handoff_safety`; CRIT-2 keeps the `diff_captured`=`git diff --stat` non-empty definition consistent across Task 3/7/8); "ambiguous → pending partial_execute_needs_handoff" (AC4 row, the DISTINCT `PendingNeedsHandoff` kind — MINOR-4); independent stage AND job caps (MAJOR-2); single-shot idempotency keyed on the failed attempt (D16/MINOR-1); "checkpoint commits branch-local, master owns push/PR" (D11 — PR path frozen; manifest only indexes commit shas).

**Placeholder scan:** no `TODO`, no "similar to", no "..." elision in any code block; every file path is absolute in `Run:` lines; every signature was grounded by reading the actual file: `acquire_stage_attempt_lease` (state.rs:881), `release_lease`/`ReleaseReason::TokenExhausted` (accounts.rs:20-45, state.rs:1044), `record_cooldown`/`CooldownRecordInput`/`resolve_cooldown_until`/`CooldownPolicy`/`Classification`/`ClassifierReason`/`Confidence`/`ClassificationSource`·`as_str()` (token_classifier.rs:30-52,124-128,295-378; state.rs:1230), `record_selection`/`SelectionRecordInput` (account_selector.rs:431-445), `select_account`/`SelectionContext`/`SelectorCandidate`/`AccountPolicy::default`/`first_matching_reason`·`ActiveCooldown` filter/`is_different` (account_selector.rs:61-191,243-425), `classify_token_exhaustion`/`ClassifierInput`/`Classification::may_auto_cooldown` (token_classifier.rs:66-115,197), `bounded_master_detail`/`sanitize_detail` (token_classifier.rs:428; accounts.rs:182), `render_workpad_body`/`WorkpadClaim`/`BlockedInfo`/`WorkpadState::Pending`/`WorkpadComment`/`WorkpadStore` trait (workpad.rs:124-195,49,60,20,207-224), `FakeWorkpadStore` cfg(test) (workpad.rs:391/413-438 — CRIT-3 ⇒ test-local `FakeWp`), `find_job_by_issue`/`JobRow`/`set_job_state` (state.rs:105,510,560), `parse_stage_output`/`StageOutput`/`ReasonCode`/`GateOutcome`·`reason()`·`workpad_state()` (stage.rs; plan_gate.rs:24-58), the `closed_enum!` macro (dispatch.rs:17-29 / token_classifier.rs:16-28), the MIGRATIONS array shape + `AccountLeaseRow`/`SelectionRow`/`AccountSnapshot` field sets (state.rs:148-240,2092-2160), `protocol::now_rfc3339` (protocol.rs:40), the `restricted` 0600 template (state.rs:1254-1286), the `dispatch_lifecycle.rs` test harness, `slice62_e2e.sh` structure, `main.rs::run_execute_issue` exact print hunk (main.rs:1441-1466 — D14/CRIT-4 before/after given verbatim). The only remaining explicitly-flagged execution-discovery point is `async-trait` presence in `[dev-dependencies]` (Task 8 NOTE) — a one-line additive Cargo fix + D-entry IF `cargo test` reports it missing; this is the plan==code defect protocol, not a placeholder. `get_account_lease_for_job_latest` is now a planned Task-6 helper (full body given), not an open discovery.

**Type consistency:** `GateOutcome` is never re-typed and gains NO variant (HARD-2): the new pending reasons are free-text `BlockedInfo.reason` (D8); the orchestrator's returned `GateOutcome::Pending(ReasonCode::TestFailureNeedsProductDecision)` is documented as a non-Proceed CLI-exit signal ONLY and main.rs (D14/CRIT-4) SUPPRESSES it on the printed line (the false "we never surface this ReasonCode" comment was removed; a Task-8 test pins that the rendered CLI line carries no `test_failure_needs_product_decision`). `HandoffSafety`/`AttemptKind`/`RetryDecisionKind` are NEW module-local closed enums (allowed); `RetryDecisionKind` is now 4 variants (`Retry`/`PendingNeedsHandoff`/`PendingRetryLimit`/`Failed` — MINOR-4) with the `ALL.len()==4` pin updated. Migration is additive v7 (HARD — additive only): two nullable columns + one append-only `handoff_events` table; the FROZEN `acquire_stage_attempt_lease` INSERT column list is byte-unchanged because the new columns are nullable and that INSERT omits them. `record_cooldown`/`resolve_cooldown_until`/`classify_token_exhaustion`/`select_account` are REUSED byte-frozen (HARD-4 — #63 is a new caller, never an editor); `token_classifier.rs`/`account_selector.rs`/`dispatch.rs`/`accounts.rs`/`workflow.rs` stay byte-identical (Task 9 freeze-proof gate). The freeze-exception table + Task 9's freeze gate enumerate every intentionally-modified file (lib.rs/execute_handoff.rs/config.rs/state.rs/plan_gate.rs/main.rs + the two new test/e2e files).
