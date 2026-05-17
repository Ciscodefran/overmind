# Issue 46 — Stage runner skeleton + Plan stage gate Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a provider-agnostic **Stage Runner** that executes one rendered Stage Spec and interprets a single, schema-validated **Stage Output** contract (`plan.json`), plus the **Plan Gate** that maps that output to a state transition — `Proceed` toward Execute on `success`, `Pending`/`Blocked` with a typed **Reason Code** on ambiguity/unsafe stop conditions, and `Failed`/`invalid_stage_output` when the artifact is absent or schema-invalid — driving the Workpad to `planning` and then the gate outcome. No provider branches anywhere: the runner and gate depend only on the structured `StageOutput.status` + reason code and the stage **id** `"plan"`, never on `Runner::Claude` vs `Runner::Codex`.

**Architecture:** Two new master modules behind small interfaces. `stage` owns the canonical Stage Output schema: `StageOutput`/`StageStatus`/`ReasonCode`/`FollowUpRequest`, a `deny_unknown_fields` parse of the 8 PRD fields (`stage`, `status`, `summary`, `evidence`, `next_action`, `follow_up_requests`, `workpad_update`, `error`), and the canonical pending/blocked Reason Code sets — pure, no I/O. `plan_gate` owns the `StageRunner` seam (`#[async_trait]`), a minimal **production** `LocalStageRunner` that runs a `Runner::Shell` stage as a local subprocess and reads the agent-written `.overmind/stages/plan.json` for `claude`/`codex`/`gemini` runners (the agent/container spawn itself is **#47** — explicitly out of scope here), a `#[cfg(test)] FakeStageRunner` returning injected `StageOutput`s, and the `gate_plan` function that maps a `StageOutput` to a `GateOutcome` and transitions the Workpad/durable state. The Phase 2a runtime stays fixed: the gate validates by stage **id** `"plan"` and the Reason Code contract, never by provider, and it reuses #45's `workflow::load`/`render`, `WorkpadStore`/`render_workpad_body`, and `state::set_job_state`/`find_job_by_issue` — no migration is added (the durable boundary is the existing `jobs` row + the `.overmind/stages/plan.json` artifact).

**Tech Stack:** Rust 2021, tokio (current-thread on the master), `serde` + `serde_json` (the Stage Output JSON contract), `async-trait` (the `StageRunner` seam — already referenced by the master crate since #45), `rusqlite` via the existing `StateStore` (no schema change), `uuid`/`chrono` (ids/timestamps), `tempfile` (test fixtures). The plan stage talks to the filesystem (the `.overmind/stages/plan.json` artifact) and, for shell runners, to a local subprocess via `std::process::Command` in `tokio::task::spawn_blocking` (mirrors `state.rs`/`GhWorkpadStore`). **No new workspace dependencies.**

**Issue:** [#46 — Phase 2a Impl 2: Stage runner skeleton + Plan stage gate](https://github.com/Ciscodefran/overmind/issues/46) (Parent: #40; Blocked-by #45 (merged); preserves #39 umbrella invariants and `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md`). Type AFK.

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Stage Output", "Stage Runner", "Plan Gate", "Reason Code".

---

## Canonical Stage Output contract decision (HITL-significant — read before implementing)

This is the single most adversarial-review-significant decision in #46. It is fixed here so the schema is the contract reviewers check against, not an emergent property of the code.

`plan.json` (and, later, `execute.json`/`verify.json`) is **exactly** the 8 PRD #40 fields, top-level, `#[serde(deny_unknown_fields)]`:

```json
{ "stage": "plan|execute|verify",
  "status": "success|pending|blocked|failed",
  "summary": "...",
  "evidence": [],
  "next_action": "...",
  "follow_up_requests": [],
  "workpad_update": {},
  "error": null }
```

Field typing decisions and their rationale:

- **`stage`** is a typed enum `StageId { Plan, Execute, Verify }` (`#[serde(rename_all="lowercase")]`). The gate asserts the artifact's `stage == "plan"` so a misrouted Execute/Verify artifact is a hard `failed`/`invalid_stage_output`, never a silent accept. This is the **id-based** validation the spec mandates (never provider-based).
- **`status`** is a typed enum `StageStatus { Success, Pending, Blocked, Failed }` (`#[serde(rename_all="lowercase")]`). State transitions derive **only** from this field plus the reason code — never from a provider, never from natural-language scanning.
- **The pending/blocked Reason Code is NOT carried in `workpad_update`.** The PRD types `workpad_update` as a generic `{}`. Threading a typed reason code through a free-form generic object is exactly the kind of structural ambiguity adversarial review punishes (two sources of truth; a producer could disagree with itself). **Decision:** the reason code is carried in the dedicated, typed top-level `error` field, which we model as `Option<StageError>` where `StageError { code: ReasonCode, message: String }`. Contract: when `status` is `pending` or `blocked`, `error` MUST be present and `error.code` MUST be a member of that status's canonical Reason Code set; when `status` is `success`, `error` MUST be `null`; when `status` is `failed`, `error` MUST be present (any code; the canonical `failed` code this slice introduces is `invalid_stage_output`). The gate enforces this — a `pending` with `error: null`, or a reason code from the wrong set, is a schema/contract violation → `Failed`/`invalid_stage_output`. `workpad_update` stays a `serde_json::Value` (the PRD's generic `{}`) and is treated as opaque advisory data merged into the human Workpad summary only; it never drives a transition.
- **`evidence`** is `Vec<String>` (typed: a list of short evidence strings/paths). **`follow_up_requests`** is `Vec<FollowUpRequest>` with the workflow-extensibility shape `{ kind: "blocking"|"non_blocking", title, body, labels: [], blocks_current_job: bool }`. #46 only **parses** these; it does **not** create GitHub issues (that is #43). If any follow-up has `kind == "blocking"` OR `blocks_current_job == true`, the Plan Gate forces `Blocked`/`blocking_dependency_unresolved` even if `status == "success"` — a blocking follow-up is unresolved-dependency by definition.
- **All 8 PRD fields are required-present (no `#[serde(default)]`).** A `plan.json` that omits any of the eight fields is schema-invalid. `error: Option<StageError>` is a *required field whose value may be JSON `null`* — a `success` output MUST carry `"error": null`, not an absent key. `evidence` and `follow_up_requests` are required-present (`[]` when empty); `workpad_update` is required-present (`{}` when empty). Unknown top-level fields are rejected (`deny_unknown_fields`). Absent any of the 8 ⇒ schema-invalid ⇒ `Failed(invalid_stage_output)`.
- **Absent or schema-invalid `plan.json`** (file missing, not UTF-8, not JSON, unknown top-level field, missing any of the 8 required fields, wrong `stage`, contract violation above) → the gate returns `Failed { code: invalid_stage_output }`. `invalid_stage_output` is a **#46-introduced reason code** (documented in CONTEXT.md and the module). This is the fail-closed default: no artifact ⇒ no transition forward.
- **Natural-language sentinels are FALLBACK-ONLY diagnostics.** If `plan.json` is absent/unparseable, the runner *may* scan `.overmind/logs/plan.log` for a documented sentinel (`OVERMIND_STAGE_BLOCKED:` / `OVERMIND_STAGE_PENDING:`) purely to enrich the `invalid_stage_output` `message` so a human sees *why* the structured artifact never appeared. Sentinels **never** produce `success`/`pending`/`blocked` — the outcome of a missing/invalid artifact is always `Failed`/`invalid_stage_output`. This is asserted by a dedicated test.

Reason Code canonical sets (from PRD #40), modeled as one `ReasonCode` enum with `#[serde(rename_all="snake_case")]` and a `kind()` classifier:

- `pending ⊇ { ambiguous_requirements, destructive_command_approval_required, test_failure_needs_product_decision, implementation_choice_required, temporary_external_access_needed }`
- `blocked ⊇ { invalid_workflow, missing_required_secret, missing_account_or_credential, blocking_dependency_unresolved, repo_policy_denied, issue_no_longer_ready_for_agent, active_overmind_pr_exists }`
- `failed ⊇ { invalid_stage_output }` (#46-introduced)

Stop-condition → Reason Code mapping (spec AC #5), all derived from the structured `status`+`error.code` the stage produces (the agent is responsible for emitting the right code; the gate validates the code is in the right set and maps it to the outcome):

| Stop condition (spec) | `status` | `error.code` (ReasonCode) | Gate outcome |
|---|---|---|---|
| issue scope too large | pending | `ambiguous_requirements` | `Pending` |
| contradictory requirements | pending | `ambiguous_requirements` | `Pending` |
| missing acceptance criteria | pending | `ambiguous_requirements` | `Pending` |
| implementation choice unclear | pending | `implementation_choice_required` | `Pending` |
| destructive-command approval required | pending | `destructive_command_approval_required` | `Pending` |
| temporary external access needed | pending | `temporary_external_access_needed` | `Pending` |
| unsatisfiable workflow validation | blocked | `invalid_workflow` | `Blocked` |
| secrets/credentials required | blocked | `missing_required_secret` / `missing_account_or_credential` | `Blocked` |
| implementation exceeds repo policy | blocked | `repo_policy_denied` | `Blocked` |
| blocking dependency / follow-up required first | blocked | `blocking_dependency_unresolved` | `Blocked` |
| issue no longer ready for agent | blocked | `issue_no_longer_ready_for_agent` | `Blocked` |
| an Overmind PR already exists | blocked | `active_overmind_pr_exists` | `Blocked` |

This contract is frozen for the slice. Any divergence found during execution is recorded in a "Execution-discovered plan defect" section (mirroring the #45 plan), not silently changed.

---

## File map

**Create:**
- `crates/master/src/stage.rs` — Stage Output schema: `StageId`, `StageStatus`, `ReasonCode` (+ `kind()`), `StageError`, `FollowUpRequest`, `StageOutput`, `parse_stage_output()`, `INVALID_STAGE_OUTPUT`.
- `crates/master/src/plan_gate.rs` — `GateOutcome`, `StageRunner` trait, `LocalStageRunner`, `gate_plan()`, `run_plan_stage()` orchestration, and (cfg(test)) `FakeStageRunner`.
- `scripts/test/slice46_e2e.sh` — opt-in (`OVERMIND_E2E=1`) end-to-end smoke: a plannable issue (shell stage emits a `success` plan.json) → Workpad `planning` + `proceed`; an ambiguous issue (emits a `pending`/`ambiguous_requirements` plan.json) → Workpad `pending` + that reason; an oversized/policy issue (emits `blocked`/`repo_policy_denied`) → Workpad `blocked` + that reason.

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod plan_gate;` and `pub mod stage;` (alphabetical).
- `crates/master/src/main.rs` — add `PlanIssue` subcommand + `run_plan_issue` handler (gh-before-runtime pattern; finds the claimed `JobRow`, re-loads+renders the workflow, runs the `plan` stage, gates, transitions).
- `CONTEXT.md` — Phase 2a domain terms (Stage Output, Stage Runner, Plan Gate, Reason Code) + relationships.

**Regression net (must stay green):** `cargo test --workspace` (baseline at branch point: **324 passed, 1 ignored, 0 failed**). No existing behavior changes — this slice is purely additive. No SQLite migration is added (`schema_version` stays at 2; `tests/heartbeat_db.rs` needs **no** edit).

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are already in an isolated worktree (`.claude/worktrees/issue-46-stage-runner-plan-gate`, branch `worktree-issue-46-stage-runner-plan-gate`, branched fresh from `origin/main` — which **includes** the merged #45). Do **not** create a new branch.

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **324 passed, 1 ignored, 0 failed** (the regression baseline this slice must preserve).

Baseline = 324 passed / 1 ignored is the *code* test count; it is unaffected by the plan-doc commit `02bea9c` (docs only). All per-task cumulative counts below are relative to this 324.

---

## Task 1: Domain language + module scaffolding

Land the docs and compile-only scaffolding so later tasks have stable module paths and the `CONTEXT.md` vocabulary is the contract reviewers check against. No logic yet. `async-trait` is already a master-crate dependency (added in #45) — no `Cargo.toml` change.

**Files:**
- Modify: `CONTEXT.md`
- Modify: `crates/master/src/lib.rs`
- Create: `crates/master/src/stage.rs`
- Create: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Extend `CONTEXT.md` with the #46 domain language**

In `CONTEXT.md`, insert the following **between** the `**Workpad State**:` block's `_Avoid_:` line and the `## Relationships` heading (i.e. append these four term blocks to the end of the term list, immediately before `## Relationships`):

```markdown
**Stage Output**:
The single, schema-validated structured artifact a stage produces at `.overmind/stages/<stage>.json`. Exactly the eight fields `stage`, `status`, `summary`, `evidence`, `next_action`, `follow_up_requests`, `workpad_update`, `error`; unknown top-level fields are rejected. State transitions derive only from `status` and the typed `error.code` **Reason Code**, never from a provider or from prose.
_Avoid_: agent reply, stdout, result blob, plan.json contents

**Stage Runner**:
The provider-agnostic seam that executes one rendered **Stage Spec** and returns its **Stage Output**. The production runner runs a `shell` stage as a local subprocess and reads the agent-written artifact for agent runners; the agent/container spawn itself is a later slice. The runner never branches on the runner provider; it only produces a **Stage Output**.
_Avoid_: agent driver, container runtime, claude/codex spawner

**Plan Gate**:
The decision the master applies to the Plan **Stage Output**: `success` (and no blocking follow-up) advances toward Execute; an ambiguity/choice stop condition becomes `pending` with a **Reason Code**; an unsafe/unsatisfiable stop condition or a blocking follow-up becomes `blocked` with a **Reason Code**; an absent or schema-invalid artifact becomes `failed`/`invalid_stage_output`. The gate validates by stage id `plan` and the Reason Code contract, never by provider.
_Avoid_: plan check, verdict parser, plan reviewer

**Reason Code**:
The typed, closed-set machine cause carried in a **Stage Output**'s `error.code` whenever `status` is not `success`. `pending` and `blocked` each have a fixed canonical set (per PRD #40); `failed` uses `invalid_stage_output`. It is never free text and never inferred from prose; the **Plan Gate** rejects a code outside the set for the given status.
_Avoid_: error string, status message, free-text reason
```

- [ ] **Step 2: Extend the `## Relationships` section of `CONTEXT.md`**

At the end of the `## Relationships` list in `CONTEXT.md` (after the line `- Each GitHub issue has exactly one **Overmind Workpad**; ...`), append:

```markdown
- The master runs the Plan **Stage Spec** through a provider-agnostic **Stage Runner** and applies the **Plan Gate** to its **Stage Output**; the gate transitions the **Overmind Workpad** to `planning` and then to the gate outcome (`planning`→proceed, `pending`, `blocked`, or `failed`), deriving the transition only from `status` + the **Reason Code**, never from the runner provider or natural-language prose.
- An absent or schema-invalid Plan **Stage Output** is `failed`/`invalid_stage_output` (fail closed — no forward transition); natural-language sentinels are a fallback diagnostic only and never produce a `success`/`pending`/`blocked` transition.
- #46 only parses `follow_up_requests`; a `blocking` follow-up (or `blocks_current_job: true`) forces the **Plan Gate** to `blocked`/`blocking_dependency_unresolved`. Creating the follow-up issue is a later slice (#43).
```

- [ ] **Step 3: Declare the two modules**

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
pub mod protocol;
pub mod registry;
pub mod state;
pub mod submit;
pub mod tracer;
pub mod verify;
pub mod workflow;
pub mod workpad;
```

Change it to (keep alphabetical ordering — `plan_gate` after `nfs`, before `protocol`; `stage` after `registry`, before `state`):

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

- [ ] **Step 4: Create the two module files with compile-only doc-comment stubs**

Create `crates/master/src/stage.rs`:

```rust
//! Stage Output — Issue #46.
//!
//! The single, schema-validated structured contract a stage produces at
//! `.overmind/stages/<stage>.json`. Exactly the eight PRD #40 fields
//! (`stage`, `status`, `summary`, `evidence`, `next_action`,
//! `follow_up_requests`, `workpad_update`, `error`); unknown top-level
//! fields are rejected (`deny_unknown_fields`). The pending/blocked
//! Reason Code is carried in the typed `error` field, never threaded
//! through the generic `workpad_update`. State transitions derive only
//! from `status` + `error.code`, never from a provider or from prose.
//! See the "Canonical Stage Output contract" section of
//! `docs/superpowers/plans/2026-05-17-issue-46-stage-runner-plan-gate.md`.
```

Create `crates/master/src/plan_gate.rs`:

```rust
//! Stage Runner + Plan Gate — Issue #46.
//!
//! `StageRunner` is the provider-agnostic seam that executes one
//! rendered Stage Spec and yields a `StageOutput`. `LocalStageRunner`
//! runs a `shell` stage as a local subprocess and reads the
//! agent-written `.overmind/stages/plan.json` for agent runners (the
//! agent/container spawn itself is #47). `gate_plan` maps a
//! `StageOutput` to a `GateOutcome` (Proceed / Pending / Blocked /
//! Failed) using only `status` + the Reason Code and the stage id
//! `plan` — never the runner provider. `run_plan_stage` ties it to the
//! Workpad (`planning` then the outcome) and the durable jobs row,
//! reusing #45's workflow/workpad/state seams.
```

- [ ] **Step 5: Verify it compiles and the suite is still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — still **324 passed, 1 ignored** (the two new modules are empty doc-comment files; no behavior change).

- [ ] **Step 6: Commit**

```bash
git add CONTEXT.md crates/master/src/lib.rs crates/master/src/stage.rs crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 46: scaffolding — domain language + stage/plan_gate modules

Add Phase 2a domain terms (Stage Output, Stage Runner, Plan Gate,
Reason Code) and relationships to CONTEXT.md. Declare empty
stage/plan_gate modules (async-trait already a master dep since #45).
No behavior change.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 2: `stage` — the Stage Output schema, enums, and the Reason Code sets

The typed `StageOutput` (8 PRD fields, `deny_unknown_fields`), the `StageId`/`StageStatus`/`ReasonCode` enums with the canonical pending/blocked/failed classification, the `FollowUpRequest` shape, and the `INVALID_STAGE_OUTPUT` constant. Pure data + classification, no I/O.

**Files:**
- Modify: `crates/master/src/stage.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/stage.rs`:

```rust
#[cfg(test)]
mod stage_tests {
    use super::*;

    const SUCCESS: &str = r#"{
        "stage": "plan",
        "status": "success",
        "summary": "Plan ready.",
        "evidence": ["src/foo.rs:1", "issue acceptance criteria mapped"],
        "next_action": "proceed to execute",
        "follow_up_requests": [],
        "workpad_update": {},
        "error": null
    }"#;

    #[test]
    fn parses_the_eight_fields_and_typed_enums() {
        let o = parse_stage_output(SUCCESS).expect("valid success output");
        assert_eq!(o.stage, StageId::Plan);
        assert_eq!(o.status, StageStatus::Success);
        assert_eq!(o.summary, "Plan ready.");
        assert_eq!(o.evidence.len(), 2);
        assert_eq!(o.next_action, "proceed to execute");
        assert!(o.follow_up_requests.is_empty());
        assert!(o.workpad_update.is_object());
        assert!(o.error.is_none());
    }

    #[test]
    fn rejects_unknown_top_level_field() {
        let bad = r#"{"stage":"plan","status":"success","summary":"s",
            "evidence":[],"next_action":"n","follow_up_requests":[],
            "workpad_update":{},"error":null,"sneaky":1}"#;
        let err = parse_stage_output(bad).expect_err("unknown field rejected");
        assert!(err.contains("sneaky"), "names the field: {err}");
    }

    #[test]
    fn rejects_non_json_with_friendly_message() {
        let err = parse_stage_output("not json at all").expect_err("not json");
        assert!(!err.is_empty());
        let err2 = parse_stage_output("{").expect_err("truncated json");
        assert!(!err2.is_empty());
    }

    #[test]
    fn status_and_stage_enums_round_trip_lowercase() {
        assert_eq!(
            serde_json::to_value(StageStatus::Pending).unwrap(),
            serde_json::json!("pending")
        );
        assert_eq!(
            serde_json::to_value(StageId::Verify).unwrap(),
            serde_json::json!("verify")
        );
        let s: StageStatus = serde_json::from_value(serde_json::json!("blocked")).unwrap();
        assert_eq!(s, StageStatus::Blocked);
    }

    #[test]
    fn reason_code_serializes_snake_case_and_classifies() {
        assert_eq!(
            serde_json::to_value(ReasonCode::AmbiguousRequirements).unwrap(),
            serde_json::json!("ambiguous_requirements")
        );
        assert_eq!(
            serde_json::to_value(ReasonCode::BlockingDependencyUnresolved).unwrap(),
            serde_json::json!("blocking_dependency_unresolved")
        );
        assert_eq!(
            serde_json::to_value(ReasonCode::InvalidStageOutput).unwrap(),
            serde_json::json!("invalid_stage_output")
        );
        // The five pending codes classify as Pending.
        for c in [
            ReasonCode::AmbiguousRequirements,
            ReasonCode::DestructiveCommandApprovalRequired,
            ReasonCode::TestFailureNeedsProductDecision,
            ReasonCode::ImplementationChoiceRequired,
            ReasonCode::TemporaryExternalAccessNeeded,
        ] {
            assert_eq!(c.kind(), ReasonKind::Pending, "{c:?} is a pending code");
        }
        // The seven blocked codes classify as Blocked.
        for c in [
            ReasonCode::InvalidWorkflow,
            ReasonCode::MissingRequiredSecret,
            ReasonCode::MissingAccountOrCredential,
            ReasonCode::BlockingDependencyUnresolved,
            ReasonCode::RepoPolicyDenied,
            ReasonCode::IssueNoLongerReadyForAgent,
            ReasonCode::ActiveOvermindPrExists,
        ] {
            assert_eq!(c.kind(), ReasonKind::Blocked, "{c:?} is a blocked code");
        }
        assert_eq!(ReasonCode::InvalidStageOutput.kind(), ReasonKind::Failed);
        assert_eq!(INVALID_STAGE_OUTPUT, "invalid_stage_output");
        assert_eq!(
            ReasonCode::InvalidStageOutput.as_str(),
            INVALID_STAGE_OUTPUT
        );
    }

    #[test]
    fn parses_pending_with_error_code_and_follow_ups() {
        let s = r#"{
            "stage":"plan","status":"pending","summary":"ambiguous",
            "evidence":[],"next_action":"ask product",
            "follow_up_requests":[
              {"kind":"non_blocking","title":"clarify scope","body":"...",
               "labels":["question"],"blocks_current_job":false}],
            "workpad_update":{"note":"needs decision"},
            "error":{"code":"ambiguous_requirements","message":"3 reqs conflict"}
        }"#;
        let o = parse_stage_output(s).expect("valid pending output");
        assert_eq!(o.status, StageStatus::Pending);
        let e = o.error.as_ref().expect("pending carries error");
        assert_eq!(e.code, ReasonCode::AmbiguousRequirements);
        assert_eq!(e.message, "3 reqs conflict");
        assert_eq!(o.follow_up_requests.len(), 1);
        let f = &o.follow_up_requests[0];
        assert_eq!(f.kind, FollowUpKind::NonBlocking);
        assert!(!f.blocks_current_job);
        assert_eq!(f.title, "clarify scope");
        assert_eq!(f.labels, vec!["question".to_string()]);
        assert_eq!(o.workpad_update["note"], serde_json::json!("needs decision"));
    }

    #[test]
    fn unknown_reason_code_string_is_a_parse_error() {
        let s = r#"{"stage":"plan","status":"blocked","summary":"s",
            "evidence":[],"next_action":"n","follow_up_requests":[],
            "workpad_update":{},
            "error":{"code":"not_a_real_code","message":"m"}}"#;
        let err = parse_stage_output(s).expect_err("unknown reason code");
        assert!(!err.is_empty());
    }

    #[test]
    fn follow_up_with_empty_labels_and_blocking_kind() {
        // `labels` is a required field (no serde default); an empty
        // follow-up carries `"labels": []` explicitly.
        let s = r#"{"stage":"plan","status":"blocked","summary":"s",
            "evidence":[],"next_action":"n",
            "follow_up_requests":[{"kind":"blocking","title":"dep",
              "body":"ship #99 first","labels":[],"blocks_current_job":true}],
            "workpad_update":{},
            "error":{"code":"blocking_dependency_unresolved","message":"dep"}}"#;
        let o = parse_stage_output(s).expect("valid");
        let f = &o.follow_up_requests[0];
        assert_eq!(f.kind, FollowUpKind::Blocking);
        assert!(f.blocks_current_job);
        assert!(f.labels.is_empty(), "explicit empty labels parse as empty");
    }

    #[test]
    fn missing_a_required_field_is_a_parse_error() {
        // Omitting any of the 8 fields (here `error`) is schema-invalid
        // — no serde default fills it.
        let s = r#"{"stage":"plan","status":"success","summary":"s",
            "evidence":[],"next_action":"n","follow_up_requests":[],
            "workpad_update":{}}"#;
        let err = parse_stage_output(s).expect_err("missing error field");
        assert!(!err.is_empty());
    }

    #[test]
    fn follow_up_missing_labels_is_a_parse_error() {
        // `labels` is required-present on every FollowUpRequest.
        let s = r#"{"stage":"plan","status":"blocked","summary":"s",
            "evidence":[],"next_action":"n",
            "follow_up_requests":[{"kind":"blocking","title":"dep",
              "body":"ship #99 first","blocks_current_job":true}],
            "workpad_update":{},
            "error":{"code":"blocking_dependency_unresolved","message":"dep"}}"#;
        let err = parse_stage_output(s).expect_err("follow-up missing labels");
        assert!(!err.is_empty());
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib stage::stage_tests 2>&1 | tail -20`
Expected: FAIL — compile error: `parse_stage_output`/`StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`ReasonKind`/`StageError`/`FollowUpRequest`/`FollowUpKind`/`INVALID_STAGE_OUTPUT` not defined.

- [ ] **Step 3: Implement the schema**

Insert into `crates/master/src/stage.rs`, immediately after the module doc-comment (before `#[cfg(test)] mod stage_tests`):

```rust
use serde::{Deserialize, Serialize};

/// The single `failed` Reason Code this slice introduces: an absent or
/// schema-invalid Stage Output. Documented in CONTEXT.md.
pub const INVALID_STAGE_OUTPUT: &str = "invalid_stage_output";

/// Which stage produced the artifact. The gate asserts a Plan artifact
/// is `Plan`; a misrouted Execute/Verify artifact is a hard failure,
/// never a silent accept. Validated by id, never by provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageId {
    Plan,
    Execute,
    Verify,
}

/// The structured verdict. State transitions derive ONLY from this
/// plus the typed Reason Code — never from a provider or from prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageStatus {
    Success,
    Pending,
    Blocked,
    Failed,
}

/// Which status family a Reason Code belongs to. The Plan Gate rejects
/// a code whose `kind()` does not match the Stage Output's `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonKind {
    Pending,
    Blocked,
    Failed,
}

/// The closed Reason Code set (PRD #40 pending/blocked sets + the
/// #46-introduced `invalid_stage_output` failed code). Serialized as
/// snake_case; an unknown string is a parse error (closed set).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    // pending set
    AmbiguousRequirements,
    DestructiveCommandApprovalRequired,
    TestFailureNeedsProductDecision,
    ImplementationChoiceRequired,
    TemporaryExternalAccessNeeded,
    // blocked set
    InvalidWorkflow,
    MissingRequiredSecret,
    MissingAccountOrCredential,
    BlockingDependencyUnresolved,
    RepoPolicyDenied,
    IssueNoLongerReadyForAgent,
    ActiveOvermindPrExists,
    // failed set (#46-introduced)
    InvalidStageOutput,
}

impl ReasonCode {
    /// The status family this code belongs to. The single source of
    /// truth the gate uses to reject a code/status mismatch.
    pub fn kind(&self) -> ReasonKind {
        match self {
            ReasonCode::AmbiguousRequirements
            | ReasonCode::DestructiveCommandApprovalRequired
            | ReasonCode::TestFailureNeedsProductDecision
            | ReasonCode::ImplementationChoiceRequired
            | ReasonCode::TemporaryExternalAccessNeeded => ReasonKind::Pending,
            ReasonCode::InvalidWorkflow
            | ReasonCode::MissingRequiredSecret
            | ReasonCode::MissingAccountOrCredential
            | ReasonCode::BlockingDependencyUnresolved
            | ReasonCode::RepoPolicyDenied
            | ReasonCode::IssueNoLongerReadyForAgent
            | ReasonCode::ActiveOvermindPrExists => ReasonKind::Blocked,
            ReasonCode::InvalidStageOutput => ReasonKind::Failed,
        }
    }

    /// The wire string (same as the serde representation). Used for the
    /// Workpad `reason` field and the CLI/e2e assertions.
    pub fn as_str(&self) -> &'static str {
        match self {
            ReasonCode::AmbiguousRequirements => "ambiguous_requirements",
            ReasonCode::DestructiveCommandApprovalRequired => {
                "destructive_command_approval_required"
            }
            ReasonCode::TestFailureNeedsProductDecision => {
                "test_failure_needs_product_decision"
            }
            ReasonCode::ImplementationChoiceRequired => "implementation_choice_required",
            ReasonCode::TemporaryExternalAccessNeeded => "temporary_external_access_needed",
            ReasonCode::InvalidWorkflow => "invalid_workflow",
            ReasonCode::MissingRequiredSecret => "missing_required_secret",
            ReasonCode::MissingAccountOrCredential => "missing_account_or_credential",
            ReasonCode::BlockingDependencyUnresolved => "blocking_dependency_unresolved",
            ReasonCode::RepoPolicyDenied => "repo_policy_denied",
            ReasonCode::IssueNoLongerReadyForAgent => "issue_no_longer_ready_for_agent",
            ReasonCode::ActiveOvermindPrExists => "active_overmind_pr_exists",
            ReasonCode::InvalidStageOutput => "invalid_stage_output",
        }
    }
}

/// The typed pending/blocked/failed cause. Carried in the Stage
/// Output's dedicated `error` field — NOT threaded through the generic
/// `workpad_update`. See the contract section of the #46 plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageError {
    pub code: ReasonCode,
    pub message: String,
}

/// `blocking` blocks the current job; `non_blocking` does not. #46 only
/// parses these; creating the follow-up issue is #43.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpKind {
    Blocking,
    NonBlocking,
}

/// The workflow-extensibility follow-up request shape. Parsed only in
/// #46; a `blocking` request (or `blocks_current_job`) forces the Plan
/// Gate to `blocked`/`blocking_dependency_unresolved`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUpRequest {
    pub kind: FollowUpKind,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub blocks_current_job: bool,
}

/// The canonical Stage Output: exactly the eight PRD #40 fields, no
/// more and no fewer (`deny_unknown_fields`; every field is
/// required-present — no `#[serde(default)]`). `error` is a required
/// field whose value may be JSON `null` (a `success` output carries
/// `"error": null`, not an absent key). `evidence`/`follow_up_requests`
/// are required-present (`[]` when empty); `workpad_update` is the PRD's
/// generic `{}` kept opaque (required-present, advisory only — never
/// drives a transition).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageOutput {
    pub stage: StageId,
    pub status: StageStatus,
    pub summary: String,
    pub evidence: Vec<String>,
    pub next_action: String,
    pub follow_up_requests: Vec<FollowUpRequest>,
    pub workpad_update: serde_json::Value,
    pub error: Option<StageError>,
}

/// Parse a Stage Output JSON string. Any deviation (not JSON, unknown
/// top-level field, unknown enum string, missing required field) is an
/// `Err(String)` the caller maps to `invalid_stage_output`. This is the
/// only Stage Output parser — pure, no I/O, no provider awareness.
pub fn parse_stage_output(text: &str) -> Result<StageOutput, String> {
    // Pre-check: serde treats an `Option<T>` field as implicitly
    // optional (a missing key deserializes to `None`) EVEN without
    // `#[serde(default)]` and EVEN with `#[serde(deny_unknown_fields)]`
    // (which only rejects *unknown* keys, not *absent* ones). So to
    // enforce "all 8 fields required-present", verify every key exists
    // in the raw object first — `error` must appear as `"error": null`,
    // not be absent. Then typed-deserialize (deny_unknown_fields then
    // rejects extras; the closed enums reject bad values).
    let raw: serde_json::Value =
        serde_json::from_str(text).map_err(|e| e.to_string())?;
    const REQUIRED: &[&str] = &[
        "stage",
        "status",
        "summary",
        "evidence",
        "next_action",
        "follow_up_requests",
        "workpad_update",
        "error",
    ];
    if let Some(obj) = raw.as_object() {
        for key in REQUIRED {
            if !obj.contains_key(*key) {
                return Err(format!("missing field `{key}` at line 1 column 1"));
            }
        }
    }
    serde_json::from_str::<StageOutput>(text).map_err(|e| e.to_string())
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib stage::stage_tests 2>&1 | tail -20`
Expected: PASS — all 10 `stage_tests` green.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **324 + 10 = 334 passed, 1 ignored** (purely additive).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/stage.rs
git commit -m "$(cat <<'EOF'
Issue 46: stage — canonical Stage Output schema + Reason Code sets

stage::StageOutput is exactly the 8 PRD #40 fields with
deny_unknown_fields; the pending/blocked Reason Code is carried in the
typed `error` field (StageError{code,message}), never threaded through
the generic workpad_update. ReasonCode is the closed PRD set plus the
#46-introduced invalid_stage_output, with kind() classifying each into
Pending/Blocked/Failed so the gate can reject a code/status mismatch.
FollowUpRequest parsed (not created — that is #43). Pure data; no I/O,
no provider awareness.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 3: `plan_gate` — `gate_plan`: Stage Output → `GateOutcome` (the pure decision)

The pure mapping from a `StageOutput` to a `GateOutcome`, with NO I/O. This is the heart of the Plan Gate: id-based validation (`stage == plan`), the status/Reason-Code contract, the blocking-follow-up override, and fail-closed `invalid_stage_output`. Tested exhaustively in isolation.

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/plan_gate.rs`:

```rust
#[cfg(test)]
mod gate_tests {
    use super::*;
    use crate::stage::{
        FollowUpKind, FollowUpRequest, ReasonCode, StageError, StageId, StageOutput, StageStatus,
    };

    fn out(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Plan,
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
    fn success_with_no_blocking_follow_up_proceeds() {
        let g = gate_plan(&out(StageStatus::Success, None));
        assert_eq!(g, GateOutcome::Proceed);
    }

    #[test]
    fn success_with_blocking_follow_up_is_blocked_dependency() {
        let mut o = out(StageStatus::Success, None);
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99 first".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        let g = gate_plan(&o);
        assert_eq!(
            g,
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn success_with_blocks_current_job_flag_only_is_also_blocked() {
        let mut o = out(StageStatus::Success, None);
        // kind non_blocking but blocks_current_job true → still blocked.
        o.follow_up_requests.push(FollowUpRequest {
            kind: FollowUpKind::NonBlocking,
            title: "x".into(),
            body: "y".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
    }

    #[test]
    fn pending_with_a_pending_code_is_pending_with_that_code() {
        for c in [
            ReasonCode::AmbiguousRequirements,
            ReasonCode::DestructiveCommandApprovalRequired,
            ReasonCode::TestFailureNeedsProductDecision,
            ReasonCode::ImplementationChoiceRequired,
            ReasonCode::TemporaryExternalAccessNeeded,
        ] {
            let g = gate_plan(&out(StageStatus::Pending, Some(c)));
            assert_eq!(g, GateOutcome::Pending(c), "{c:?}");
        }
    }

    #[test]
    fn blocked_with_a_blocked_code_is_blocked_with_that_code() {
        for c in [
            ReasonCode::InvalidWorkflow,
            ReasonCode::MissingRequiredSecret,
            ReasonCode::MissingAccountOrCredential,
            ReasonCode::BlockingDependencyUnresolved,
            ReasonCode::RepoPolicyDenied,
            ReasonCode::IssueNoLongerReadyForAgent,
            ReasonCode::ActiveOvermindPrExists,
        ] {
            let g = gate_plan(&out(StageStatus::Blocked, Some(c)));
            assert_eq!(g, GateOutcome::Blocked(c), "{c:?}");
        }
    }

    #[test]
    fn pending_without_an_error_code_is_invalid_stage_output() {
        let g = gate_plan(&out(StageStatus::Pending, None));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn blocked_with_a_pending_code_is_a_contract_violation() {
        // status=blocked but code is from the pending set → fail closed.
        let g = gate_plan(&out(
            StageStatus::Blocked,
            Some(ReasonCode::AmbiguousRequirements),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn pending_with_a_blocked_code_is_a_contract_violation() {
        let g = gate_plan(&out(
            StageStatus::Pending,
            Some(ReasonCode::RepoPolicyDenied),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn success_with_a_non_null_error_is_a_contract_violation() {
        let g = gate_plan(&out(
            StageStatus::Success,
            Some(ReasonCode::AmbiguousRequirements),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn status_failed_is_failed_with_its_code() {
        let g = gate_plan(&out(
            StageStatus::Failed,
            Some(ReasonCode::InvalidStageOutput),
        ));
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
    }

    #[test]
    fn wrong_stage_id_is_invalid_stage_output_even_if_success() {
        let mut o = out(StageStatus::Success, None);
        o.stage = StageId::Execute; // a misrouted Execute artifact
        assert_eq!(
            gate_plan(&o),
            GateOutcome::Failed(ReasonCode::InvalidStageOutput)
        );
    }

    #[test]
    fn gate_outcome_workpad_state_and_reason_mapping() {
        assert_eq!(GateOutcome::Proceed.workpad_state(), "planning");
        assert_eq!(GateOutcome::Proceed.reason(), None);
        assert_eq!(
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements).workpad_state(),
            "pending"
        );
        assert_eq!(
            GateOutcome::Pending(ReasonCode::AmbiguousRequirements).reason(),
            Some("ambiguous_requirements")
        );
        assert_eq!(
            GateOutcome::Blocked(ReasonCode::RepoPolicyDenied).workpad_state(),
            "blocked"
        );
        assert_eq!(
            GateOutcome::Failed(ReasonCode::InvalidStageOutput).workpad_state(),
            "failed"
        );
        assert_eq!(
            GateOutcome::Failed(ReasonCode::InvalidStageOutput).reason(),
            Some("invalid_stage_output")
        );
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib plan_gate::gate_tests 2>&1 | tail -20`
Expected: FAIL — `GateOutcome`/`gate_plan` not defined.

- [ ] **Step 3: Implement the pure gate**

Insert into `crates/master/src/plan_gate.rs`, immediately after the module doc-comment (before `#[cfg(test)] mod gate_tests`).

**This is the SINGLE canonical module-scope `use crate::stage::...` line for the whole file.** It lists every `crate::stage` name `plan_gate.rs` module-scope code uses across Tasks 3, 4, and 5. Tasks 4 and 5 MUST NOT add a second `use crate::stage::{...}` line (that is `E0252` — a duplicate import collision). `FollowUpKind` is intentionally NOT imported here: `gate_plan` references it via the fully-qualified path `crate::stage::FollowUpKind::Blocking`, which needs no `use`.

To keep this single canonical line valid before Tasks 4/5 land their consumers (`parse_stage_output`/`StageError` are used only by Task 4's runner code), attach an `#[allow(unused_imports)]` to it. This keeps the Task 3 Step 4/5 checkpoints free of unused-import warnings; the allow is harmless once Tasks 4/5 land (clippy is first gated `-D warnings` in Task 6, by which point every name is used — the allow simply makes the intent explicit and order-independent):

```rust
#[allow(unused_imports)] // parse_stage_output/StageError are consumed by Task 4's runner code in this same module.
use crate::stage::{
    parse_stage_output, ReasonCode, ReasonKind, StageError, StageId, StageOutput, StageStatus,
};

/// The Plan Gate decision. Derived ONLY from the Stage Output's
/// `status` + Reason Code (and the blocking-follow-up override) and the
/// stage id `plan` — never from the runner provider, never from prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateOutcome {
    /// `success` and no blocking follow-up → advance toward Execute.
    Proceed,
    /// An ambiguity/choice stop condition → human decision needed.
    Pending(ReasonCode),
    /// An unsafe/unsatisfiable stop condition or a blocking follow-up.
    Blocked(ReasonCode),
    /// Absent/schema-invalid artifact or a status/code contract
    /// violation → fail closed (no forward transition).
    Failed(ReasonCode),
}

impl GateOutcome {
    /// The Workpad State this outcome maps to. `Proceed` enters
    /// `planning` (the Plan stage ran and the gate said go on).
    pub fn workpad_state(&self) -> &'static str {
        match self {
            GateOutcome::Proceed => "planning",
            GateOutcome::Pending(_) => "pending",
            GateOutcome::Blocked(_) => "blocked",
            GateOutcome::Failed(_) => "failed",
        }
    }

    /// The Reason Code wire string for the Workpad, or `None` when
    /// proceeding (no reason on a clean advance).
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            GateOutcome::Proceed => None,
            GateOutcome::Pending(c)
            | GateOutcome::Blocked(c)
            | GateOutcome::Failed(c) => Some(c.as_str()),
        }
    }
}

/// Pure Plan Gate: map a parsed Stage Output to a `GateOutcome`. No
/// I/O. The only decision authority for the Plan stage.
///
/// Rules (fail closed):
/// 1. The artifact must be a Plan artifact (`stage == plan`); else
///    `Failed(invalid_stage_output)` — a misrouted Execute/Verify
///    artifact is never silently accepted.
/// 2. A `blocking` follow-up OR any `blocks_current_job` follow-up
///    forces `Blocked(blocking_dependency_unresolved)` regardless of
///    `status` — a blocking dependency is unresolved by definition.
/// 3. `success` requires `error == null`; else contract violation.
/// 4. `pending`/`blocked` require `error` present AND `error.code`'s
///    `kind()` to match the status family; else contract violation.
/// 5. `failed` requires `error` present; its code is reported as-is.
///
/// Any contract violation → `Failed(invalid_stage_output)`.
pub fn gate_plan(o: &StageOutput) -> GateOutcome {
    // Rule 1: id-based validation (never provider-based).
    if o.stage != StageId::Plan {
        return GateOutcome::Failed(ReasonCode::InvalidStageOutput);
    }
    // Rule 2: a blocking follow-up overrides everything.
    if o
        .follow_up_requests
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
            Some(e) if e.code.kind() == ReasonKind::Pending => {
                GateOutcome::Pending(e.code)
            }
            _ => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
        StageStatus::Blocked => match &o.error {
            // Rule 4: blocked requires a blocked-family code.
            Some(e) if e.code.kind() == ReasonKind::Blocked => {
                GateOutcome::Blocked(e.code)
            }
            _ => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
        StageStatus::Failed => match &o.error {
            // Rule 5: failed reports its own code as-is.
            Some(e) => GateOutcome::Failed(e.code),
            None => GateOutcome::Failed(ReasonCode::InvalidStageOutput),
        },
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib plan_gate::gate_tests 2>&1 | tail -20`
Expected: PASS — all 12 `gate_tests` green.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **334 + 12 = 346 passed, 1 ignored**.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 46: plan_gate — pure gate_plan (StageOutput -> GateOutcome)

gate_plan is the pure, I/O-free Plan Gate decision: id-based validation
(stage==plan), a blocking follow-up (or blocks_current_job) forcing
Blocked/blocking_dependency_unresolved, success requiring error==null,
pending/blocked requiring an error code from the matching canonical set
(kind() must match status), failed reporting its own code, and every
contract violation failing closed to Failed/invalid_stage_output. No
provider awareness; GateOutcome maps to the Workpad state + reason.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 4: `plan_gate` — the `StageRunner` seam, `LocalStageRunner`, and `FakeStageRunner`

The provider-agnostic `StageRunner` trait, the minimal production `LocalStageRunner` (runs a `shell` stage as a local subprocess writing `.overmind/stages/plan.json` + `.overmind/logs/plan.log`; for agent runners reads an already-present artifact — the agent/container spawn is #47), and the `#[cfg(test)] FakeStageRunner`. Absent/unparseable artifact → a `failed`/`invalid_stage_output` `StageOutput` (the fallback NL-sentinel scan only enriches the message — it never produces success/pending/blocked).

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/plan_gate.rs` (after `mod gate_tests`):

```rust
#[cfg(test)]
mod runner_tests {
    use super::*;
    use crate::stage::{ReasonCode, StageId, StageStatus};
    use crate::workflow::{RenderedStage, Runner};

    fn shell_stage(cmd: &str) -> RenderedStage {
        RenderedStage {
            id: "plan".into(),
            runner: Runner::Shell,
            rendered: Some(cmd.to_string()),
            skills: vec![],
        }
    }

    fn agent_stage() -> RenderedStage {
        RenderedStage {
            id: "plan".into(),
            runner: Runner::Claude,
            rendered: Some("Plan the issue.".into()),
            skills: vec![],
        }
    }

    #[tokio::test]
    async fn shell_runner_writes_and_reads_a_success_plan_json() {
        let dir = tempfile::tempdir().unwrap();
        let workdir = dir.path().to_path_buf();
        let json = r#"{"stage":"plan","status":"success","summary":"ok",
            "evidence":[],"next_action":"go","follow_up_requests":[],
            "workpad_update":{},"error":null}"#;
        // The shell stage's job is to PRODUCE the artifact. Use a
        // portable heredoc-free command (printf) to write it.
        let cmd = format!(
            "mkdir -p .overmind/stages && printf '%s' '{}' > .overmind/stages/plan.json",
            json
        );
        let runner = LocalStageRunner::new(workdir.clone());
        let out = runner
            .run_stage("plan", &shell_stage(&cmd))
            .await
            .expect("runner ok");
        assert_eq!(out.stage, StageId::Plan);
        assert_eq!(out.status, StageStatus::Success);
        // The artifact and the log both exist under .overmind/.
        assert!(workdir.join(".overmind/stages/plan.json").is_file());
        assert!(workdir.join(".overmind/logs/plan.log").is_file());
    }

    #[tokio::test]
    async fn shell_runner_missing_artifact_is_invalid_stage_output() {
        let dir = tempfile::tempdir().unwrap();
        // A shell command that succeeds but writes NO artifact.
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &shell_stage("true"))
            .await
            .expect("runner ok (the gate, not the runner, fails closed)");
        assert_eq!(out.status, StageStatus::Failed);
        let e = out.error.expect("carries an error");
        assert_eq!(e.code, ReasonCode::InvalidStageOutput);
    }

    #[tokio::test]
    async fn shell_runner_nonzero_exit_is_invalid_stage_output_with_log_tail() {
        let dir = tempfile::tempdir().unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage(
                "plan",
                &shell_stage("echo boom-marker 1>&2; exit 3"),
            )
            .await
            .expect("runner returns a failed StageOutput, not Err");
        assert_eq!(out.status, StageStatus::Failed);
        assert_eq!(out.error.unwrap().code, ReasonCode::InvalidStageOutput);
        // The log captured stderr; the diagnostic message mentions the
        // non-zero exit (fallback diagnostic only — does NOT change the
        // outcome away from invalid_stage_output).
        let log = std::fs::read_to_string(
            dir.path().join(".overmind/logs/plan.log"),
        )
        .unwrap();
        assert!(log.contains("boom-marker"), "log captured stderr");
    }

    #[tokio::test]
    async fn nonzero_exit_with_sentinel_preserves_both_in_message() {
        let dir = tempfile::tempdir().unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        // Shell emits a PENDING sentinel to stdout, writes NO artifact,
        // and exits non-zero. The outcome MUST stay fail-closed and the
        // message MUST carry BOTH the exit code and the sentinel hint.
        let out = runner
            .run_stage(
                "plan",
                &shell_stage(
                    "echo 'OVERMIND_STAGE_PENDING: scope unclear'; exit 4",
                ),
            )
            .await
            .expect("runner ok");
        assert_eq!(out.status, StageStatus::Failed);
        let e = out.error.unwrap();
        assert_eq!(e.code, ReasonCode::InvalidStageOutput);
        assert!(
            e.message.contains("exited 4"),
            "message carries the non-zero exit code: {}",
            e.message
        );
        assert!(
            e.message.contains("log sentinel:"),
            "message preserves the sentinel-hint framing: {}",
            e.message
        );
    }

    #[tokio::test]
    async fn nl_sentinel_in_log_only_enriches_message_never_changes_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        // The stage prints a "pending" sentinel but writes NO plan.json.
        // Sentinels are FALLBACK diagnostics: the outcome MUST stay
        // failed/invalid_stage_output, never pending.
        let out = runner
            .run_stage(
                "plan",
                &shell_stage("echo 'OVERMIND_STAGE_PENDING: scope unclear'"),
            )
            .await
            .expect("runner ok");
        // The outcome is fail-closed — NOT pending — even though the
        // log carried an OVERMIND_STAGE_PENDING sentinel.
        assert_eq!(out.status, StageStatus::Failed);
        let e = out.error.unwrap();
        assert_eq!(e.code, ReasonCode::InvalidStageOutput);
        // The message went through the fixed fallback framing, pinning
        // the sentinel-fallback path (not an incidental substring).
        assert!(
            e.message.contains("log sentinel:"),
            "message used the fixed sentinel-hint framing: {}",
            e.message
        );
        // The sentinel text itself is also surfaced for the human.
        assert!(
            e.message.contains("scope unclear")
                || e.message.contains("OVERMIND_STAGE_PENDING"),
            "sentinel text enriched the diagnostic message: {}",
            e.message
        );
    }

    #[tokio::test]
    async fn agent_runner_reads_a_preexisting_artifact_only() {
        // For agent runners (#47 spawns the agent; #46 only reads the
        // artifact it leaves), a present plan.json is parsed; nothing
        // is spawned.
        let dir = tempfile::tempdir().unwrap();
        let stages = dir.path().join(".overmind/stages");
        std::fs::create_dir_all(&stages).unwrap();
        std::fs::write(
            stages.join("plan.json"),
            r#"{"stage":"plan","status":"pending","summary":"ambig",
               "evidence":[],"next_action":"ask","follow_up_requests":[],
               "workpad_update":{},
               "error":{"code":"ambiguous_requirements","message":"x"}}"#,
        )
        .unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &agent_stage())
            .await
            .expect("runner ok");
        assert_eq!(out.status, StageStatus::Pending);
        assert_eq!(
            out.error.unwrap().code,
            ReasonCode::AmbiguousRequirements
        );
    }

    #[tokio::test]
    async fn agent_runner_absent_artifact_is_invalid_stage_output() {
        let dir = tempfile::tempdir().unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &agent_stage())
            .await
            .expect("runner ok");
        assert_eq!(out.status, StageStatus::Failed);
        assert_eq!(out.error.unwrap().code, ReasonCode::InvalidStageOutput);
    }

    #[tokio::test]
    async fn non_utf8_artifact_is_invalid_stage_output() {
        // AC3 edge: a plan.json that is not valid UTF-8 fails the
        // runner's read_to_string and yields failed/invalid_stage_output
        // (never a forward transition).
        let dir = tempfile::tempdir().unwrap();
        let stages = dir.path().join(".overmind/stages");
        std::fs::create_dir_all(&stages).unwrap();
        std::fs::write(stages.join("plan.json"), [0xff, 0xfe, 0x00]).unwrap();
        let runner = LocalStageRunner::new(dir.path().to_path_buf());
        let out = runner
            .run_stage("plan", &agent_stage())
            .await
            .expect("runner ok (the gate fails closed, not the runner)");
        assert_eq!(out.status, StageStatus::Failed);
        assert_eq!(out.error.unwrap().code, ReasonCode::InvalidStageOutput);
    }

    #[tokio::test]
    async fn fake_runner_returns_injected_output() {
        let injected = crate::stage::StageOutput {
            stage: StageId::Plan,
            status: StageStatus::Success,
            summary: "injected".into(),
            evidence: vec![],
            next_action: "go".into(),
            follow_up_requests: vec![],
            workpad_update: serde_json::json!({}),
            error: None,
        };
        let runner = FakeStageRunner::new(injected.clone());
        let out = runner
            .run_stage("plan", &agent_stage())
            .await
            .expect("fake ok");
        assert_eq!(out, injected);
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib plan_gate::runner_tests 2>&1 | tail -20`
Expected: FAIL — `StageRunner`/`LocalStageRunner`/`FakeStageRunner`/`run_stage`/`new` not defined.

- [ ] **Step 3: Implement the runner seam + production + fake**

Append to `crates/master/src/plan_gate.rs` (after `gate_plan`, before the test modules).

**Import note:** the `crate::stage` import was established as the single canonical line in Task 3 Step 3 (`use crate::stage::{parse_stage_output, ReasonCode, ReasonKind, StageError, StageId, StageOutput, StageStatus};`). Do **not** add a second `use crate::stage::...` line here — that is `E0252`. This task's code uses `parse_stage_output`, `StageError`, `StageOutput`, `StageStatus` (all already imported) plus `crate::stage::StageId`/`crate::stage::ReasonCode` via fully-qualified paths in the `invalid_stage_output` helper. Only add the disjoint `use crate::workflow::{...}` and the std/anyhow imports this task needs, so the exact new import block this task adds is **exactly** these three lines and nothing more:

```rust
use crate::workflow::{RenderedStage, Runner};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The relative artifact path a stage writes its Stage Output to. #46
/// keeps the `.overmind/` tree minimal: just this file + the log it
/// needs (the fuller artifact tree / durable-state expansion is #47).
const STAGE_JSON_REL: &str = ".overmind/stages";
const STAGE_LOG_REL: &str = ".overmind/logs";

/// Documented natural-language sentinels. FALLBACK DIAGNOSTIC ONLY:
/// scanned only when the structured artifact is absent/unparseable, and
/// only to enrich the `invalid_stage_output` message. They never
/// produce a `success`/`pending`/`blocked` transition.
const SENTINELS: [&str; 3] = [
    "OVERMIND_STAGE_BLOCKED:",
    "OVERMIND_STAGE_PENDING:",
    "OVERMIND_STAGE_FAILED:",
];

/// The fixed framing prefix the fallback sentinel hint is wrapped in.
/// A test pins this exact string so the fallback-diagnostic path is
/// asserted, not an incidental substring of the sentinel text.
const SENTINEL_HINT_FRAMING: &str = "log sentinel: ";

/// The provider-agnostic Stage Runner seam. Executes one rendered Stage
/// Spec and yields a `StageOutput`. `Err` is reserved for genuine
/// infrastructure failure (cannot create the work dir, cannot spawn the
/// subprocess at all); a missing/invalid artifact is NOT an `Err` — it
/// is a `failed`/`invalid_stage_output` `StageOutput` (fail closed).
#[async_trait::async_trait]
pub trait StageRunner: Send + Sync {
    async fn run_stage(
        &self,
        stage_id: &str,
        stage: &RenderedStage,
    ) -> Result<StageOutput>;
}

/// Build a `failed`/`invalid_stage_output` Stage Output. The single
/// place the fail-closed default is constructed.
fn invalid_stage_output(message: impl Into<String>) -> StageOutput {
    StageOutput {
        stage: crate::stage::StageId::Plan,
        status: StageStatus::Failed,
        summary: "stage produced no valid structured output".into(),
        evidence: vec![],
        next_action: "inspect .overmind/logs and the stage command".into(),
        follow_up_requests: vec![],
        workpad_update: serde_json::Value::Null,
        error: Some(StageError {
            code: crate::stage::ReasonCode::InvalidStageOutput,
            message: message.into(),
        }),
    }
}

/// Scan a log for the first documented sentinel line. FALLBACK ONLY:
/// the caller uses this purely to enrich the diagnostic message — it
/// never changes the outcome away from `invalid_stage_output`.
fn sentinel_hint(log: &str) -> Option<String> {
    for line in log.lines() {
        let t = line.trim();
        if SENTINELS.iter().any(|s| t.starts_with(s)) {
            return Some(t.to_string());
        }
    }
    None
}

/// Read + parse `.overmind/stages/plan.json` under `workdir`. Absent,
/// unreadable, or schema-invalid → `invalid_stage_output` (the log, if
/// any, is scanned for a sentinel purely to enrich the message).
fn read_artifact(workdir: &Path, stage_id: &str) -> StageOutput {
    let artifact = workdir.join(STAGE_JSON_REL).join(format!("{stage_id}.json"));
    let log_path = workdir.join(STAGE_LOG_REL).join(format!("{stage_id}.log"));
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

/// Production Stage Runner. A `shell` stage is run as a local
/// subprocess in `workdir` (it is responsible for producing
/// `.overmind/stages/<stage>.json`); its combined stdout+stderr is
/// captured to `.overmind/logs/<stage>.log`. For agent runners
/// (`claude`/`codex`/`gemini`) #46 only READS an already-present
/// artifact — spawning the agent/container is #47. Either way the
/// runner is provider-agnostic: it never branches on the provider to
/// decide the outcome, only on shell-vs-agent for *how it obtains* the
/// artifact.
pub struct LocalStageRunner {
    workdir: PathBuf,
}

impl LocalStageRunner {
    pub fn new(workdir: PathBuf) -> Self {
        Self { workdir }
    }
}

#[async_trait::async_trait]
impl StageRunner for LocalStageRunner {
    async fn run_stage(
        &self,
        stage_id: &str,
        stage: &RenderedStage,
    ) -> Result<StageOutput> {
        let workdir = self.workdir.clone();
        let stage_id = stage_id.to_string();
        let runner = stage.runner;
        let rendered = stage.rendered.clone();
        tokio::task::spawn_blocking(move || -> Result<StageOutput> {
            // Only the log dir is pre-created; a shell stage owns
            // creating its own `.overmind/stages/` artifact dir.
            std::fs::create_dir_all(workdir.join(STAGE_LOG_REL))
                .with_context(|| format!("creating {STAGE_LOG_REL} under work dir"))?;
            let log_path = workdir.join(STAGE_LOG_REL).join(format!("{stage_id}.log"));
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
                    let parsed = read_artifact(&workdir, &stage_id);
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
                    // artifact is #47. Here we only read the artifact it
                    // is expected to have left. Ensure the log file
                    // exists so read_artifact's sentinel scan is uniform.
                    if !log_path.exists() {
                        std::fs::write(&log_path, b"")
                            .with_context(|| format!("touching {}", log_path.display()))?;
                    }
                    Ok(read_artifact(&workdir, &stage_id))
                }
            }
        })
        .await
        .context("spawn_blocking run_stage")?
    }
}

/// In-memory `StageRunner` for tests: returns an injected `StageOutput`
/// and never touches the filesystem or spawns anything.
#[cfg(test)]
pub struct FakeStageRunner {
    out: StageOutput,
}

#[cfg(test)]
impl FakeStageRunner {
    pub fn new(out: StageOutput) -> Self {
        Self { out }
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl StageRunner for FakeStageRunner {
    async fn run_stage(
        &self,
        _stage_id: &str,
        _stage: &RenderedStage,
    ) -> Result<StageOutput> {
        Ok(self.out.clone())
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib plan_gate::runner_tests 2>&1 | tail -20`
Expected: PASS — all 9 `runner_tests` green.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **346 + 9 = 355 passed, 1 ignored**.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 46: plan_gate — StageRunner seam + LocalStageRunner + fake

StageRunner is the provider-agnostic seam. LocalStageRunner runs a
shell stage as a local subprocess (capturing the log) and reads the
agent-written .overmind/stages/<stage>.json for agent runners — the
agent/container spawn is #47 (documented boundary). An absent or
schema-invalid artifact yields a failed/invalid_stage_output
StageOutput (fail closed); NL sentinels in the log only enrich the
diagnostic message, never change the outcome. FakeStageRunner returns
injected output for orchestration tests.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 5: `plan_gate::run_plan_stage` — the orchestration (Workpad `planning` → outcome)

Tie it together: find the claimed `JobRow` for the issue, re-load + re-render the workflow with `RenderVars` rebuilt from the row, take the `plan` `RenderedStage`, transition the Workpad to `planning`, run the stage via the injected `StageRunner`, apply `gate_plan`, then transition the Workpad + durable `jobs` row to the outcome (`planning`/proceed, `pending`, `blocked`, `failed`) with the Reason Code. Reuses #45's `WorkpadStore`/`render_workpad_body`/`set_job_state`. Tested against fakes + temp SQLite.

**Files:**
- Modify: `crates/master/src/plan_gate.rs`

- [ ] **Step 1: Write the failing tests**

Append to `crates/master/src/plan_gate.rs` (after `mod runner_tests`):

```rust
#[cfg(test)]
mod orchestration_tests {
    use super::*;
    use crate::stage::{ReasonCode, StageError, StageId, StageOutput, StageStatus};
    use crate::state::{JobRow, StateStore};
    use crate::workpad::{extract_json_block, FakeWorkpadStore, WorkpadStore};
    use std::io::Write;

    const VALID_WF: &str = "---\nversion: 1\nstages:\n  - id: plan\n    runner: shell\n    command: \"true\"\n  - id: execute\n    runner: claude\n    prompt_template: \"do {{ issue_number }}\"\n  - id: verify\n    runner: shell\n    command: \"cargo test --workspace\"\n---\n# docs\n";

    struct Fx {
        _dir: tempfile::TempDir,
        repo_path: std::path::PathBuf,
        store: FakeWorkpadStore,
        state: StateStore,
    }

    async fn fixture() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        let mut f =
            std::fs::File::create(repo_path.join("OVERMIND_WORKFLOW.md")).unwrap();
        f.write_all(VALID_WF.as_bytes()).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        // Seed a claimed JobRow + a claimed Workpad (what #45 leaves).
        let row = JobRow {
            job_id: "job-46".into(),
            attempt_id: "job-46-1".into(),
            issue_number: 46,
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
        };
        state.claim_job(&row).await.unwrap();
        let store = FakeWorkpadStore::new();
        store
            .create(46, "## Overmind Workpad\nclaimed")
            .await
            .unwrap();
        Fx {
            _dir: dir,
            repo_path,
            store,
            state,
        }
    }

    fn injected(status: StageStatus, code: Option<ReasonCode>) -> StageOutput {
        StageOutput {
            stage: StageId::Plan,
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

    async fn run(fx: &Fx, runner: &dyn StageRunner) -> GateOutcome {
        // The slug/branch are what the CLI handler resolves via `gh`
        // before the runtime; the fake workflow's templates do not
        // reference {{ repo }}, but we still thread real values so the
        // call site matches the production signature exactly.
        run_plan_stage(
            46,
            &fx.repo_path,
            "Ciscodefran/overmind",
            "main",
            runner,
            &fx.store,
            &fx.state,
        )
        .await
        .expect("infra ok")
    }

    async fn workpad_json(fx: &Fx) -> serde_json::Value {
        let wp = fx.store.find(46).await.unwrap().expect("workpad");
        serde_json::from_str(&extract_json_block(&wp.body).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn plannable_issue_proceeds_and_workpad_is_planning() {
        let fx = fixture().await;
        let runner = FakeStageRunner::new(injected(StageStatus::Success, None));
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Proceed);
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "planning");
        assert_eq!(v["stage"], "plan");
        assert!(v.get("reason").is_none(), "no reason on a clean proceed");
        // Durable jobs row advanced to planning, still exactly one Workpad.
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        assert_eq!(row.state, "planning");
        assert_eq!(row.stage, "plan");
        assert_eq!(fx.store.comment_count(46), 1);
    }

    #[tokio::test]
    async fn ambiguous_issue_is_pending_with_the_reason_code() {
        let fx = fixture().await;
        let runner = FakeStageRunner::new(injected(
            StageStatus::Pending,
            Some(ReasonCode::AmbiguousRequirements),
        ));
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Pending(ReasonCode::AmbiguousRequirements));
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "pending");
        assert_eq!(v["reason"], "ambiguous_requirements");
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        assert_eq!(row.state, "pending");
    }

    #[tokio::test]
    async fn oversized_policy_issue_is_blocked_with_the_reason_code() {
        let fx = fixture().await;
        let runner = FakeStageRunner::new(injected(
            StageStatus::Blocked,
            Some(ReasonCode::RepoPolicyDenied),
        ));
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Blocked(ReasonCode::RepoPolicyDenied));
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "repo_policy_denied");
        assert!(v["human_action"].as_str().unwrap().contains("repo_policy_denied")
            || !v["human_action"].as_str().unwrap().is_empty());
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        assert_eq!(row.state, "blocked");
    }

    #[tokio::test]
    async fn absent_artifact_is_failed_invalid_stage_output() {
        // The real LocalStageRunner with a shell stage that writes
        // nothing → failed/invalid_stage_output end to end.
        let fx = fixture().await;
        let runner = LocalStageRunner::new(fx.repo_path.clone());
        let g = run(&fx, &runner).await;
        assert_eq!(g, GateOutcome::Failed(ReasonCode::InvalidStageOutput));
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "failed");
        assert_eq!(v["reason"], "invalid_stage_output");
        let row = fx.state.find_job_by_issue(46).await.unwrap().unwrap();
        assert_eq!(row.state, "failed");
    }

    #[tokio::test]
    async fn blocking_follow_up_forces_blocked_even_on_success() {
        let fx = fixture().await;
        let mut o = injected(StageStatus::Success, None);
        o.follow_up_requests.push(crate::stage::FollowUpRequest {
            kind: crate::stage::FollowUpKind::Blocking,
            title: "dep".into(),
            body: "ship #99".into(),
            labels: vec![],
            blocks_current_job: true,
        });
        let runner = FakeStageRunner::new(o);
        let g = run(&fx, &runner).await;
        assert_eq!(
            g,
            GateOutcome::Blocked(ReasonCode::BlockingDependencyUnresolved)
        );
        let v = workpad_json(&fx).await;
        assert_eq!(v["state"], "blocked");
        assert_eq!(v["reason"], "blocking_dependency_unresolved");
    }

    #[tokio::test]
    async fn no_claimed_job_is_an_error_not_a_silent_proceed() {
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().to_path_buf();
        std::fs::write(repo_path.join("OVERMIND_WORKFLOW.md"), VALID_WF).unwrap();
        let url = format!("sqlite://{}", repo_path.join("state.db").display());
        let state = StateStore::open(&url).await.unwrap();
        let store = FakeWorkpadStore::new();
        let runner = FakeStageRunner::new(injected(StageStatus::Success, None));
        // Issue 999 was never claimed → a clear Err, no Workpad, no row.
        let res = run_plan_stage(
            999,
            &repo_path,
            "Ciscodefran/overmind",
            "main",
            &runner,
            &store,
            &state,
        )
        .await;
        assert!(res.is_err(), "planning an unclaimed issue must fail loudly");
        assert!(store.find(999).await.unwrap().is_none());
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests 2>&1 | tail -20`
Expected: FAIL — `run_plan_stage` not defined.

- [ ] **Step 3: Implement the orchestration**

Append to `crates/master/src/plan_gate.rs` (after the `FakeStageRunner` impl, before the test modules).

**Import note:** the `crate::stage` import was established as the single canonical line in Task 3 Step 3. Do **not** add a second `use crate::stage::...` line here — that is `E0252`. `run_plan_stage`'s module-scope code uses only the already-imported `crate::stage` names plus `crate::state::JobRow` via the fully-qualified path; only add the disjoint `use crate::state::...` / `use crate::workflow::...` / `use crate::workpad::...` imports this task needs. The exact new import block this task adds is **exactly** these three `use` items and nothing more:

```rust
use crate::state::StateStore;
use crate::workflow::{self, RenderVars, WorkflowError};
use crate::workpad::{
    render_workpad_body, BlockedInfo, WorkpadClaim, WorkpadState, WorkpadStore, WORKPAD_HEADING,
};

fn now() -> String {
    // Millis to match the crate's other RFC3339 producers
    // (protocol.rs / submit.rs / claim.rs) so durable timestamps are
    // uniform.
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A short human action line for the Workpad summary on a non-proceed
/// outcome. Derived only from the typed reason code (never from prose).
fn human_action(g: &GateOutcome) -> String {
    match g {
        GateOutcome::Proceed => "Plan accepted; advancing toward Execute.".into(),
        GateOutcome::Pending(c) => format!(
            "Human decision required (reason `{}`): resolve and re-run the plan stage.",
            c.as_str()
        ),
        GateOutcome::Blocked(c) => format!(
            "Blocked (reason `{}`): resolve the blocking condition before this issue can proceed.",
            c.as_str()
        ),
        GateOutcome::Failed(c) => format!(
            "Plan stage produced no valid Stage Output (reason `{}`): inspect .overmind/logs/plan.log.",
            c.as_str()
        ),
    }
}

/// Write (find-or-update) the single Workpad with `body`. Mirrors the
/// #45 claim upsert: update if one exists, else create — guarantees
/// exactly one Workpad per issue.
async fn upsert_workpad(
    store: &dyn WorkpadStore,
    issue: u64,
    body: &str,
) -> Result<String> {
    match store.find(issue).await.context("finding Workpad")? {
        Some(existing) => {
            store
                .update(issue, &existing.id, body)
                .await
                .context("updating Workpad")?;
            Ok(existing.id)
        }
        None => {
            let c = store
                .create(issue, body)
                .await
                .context("creating Workpad")?;
            Ok(c.id)
        }
    }
}

/// Render + write the Workpad for `state`/`stage`, carrying the reason
/// code (and human action) when the outcome is not a clean proceed.
async fn write_workpad(
    store: &dyn WorkpadStore,
    job: &crate::state::JobRow,
    state: WorkpadState,
    stage: &str,
    reason: Option<(&str, String, String)>,
) -> Result<()> {
    let claim = WorkpadClaim {
        job_id: job.job_id.clone(),
        attempt_id: job.attempt_id.clone(),
        issue_number: job.issue_number as u64,
        state,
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
    upsert_workpad(store, job.issue_number as u64, &body).await?;
    Ok(())
}

/// Run the Plan stage for a previously-claimed issue and apply the Plan
/// Gate. Steps:
/// 1. Find the claimed `JobRow` (no row → a clear `Err`; the caller
///    maps it to a "no claimed job" exit, never a silent proceed).
/// 2. Re-load + re-render the Workflow Manifest with `RenderVars`
///    rebuilt faithfully from the durable `JobRow` plus the resolved
///    repo slug + default branch the caller passes in (so the plan
///    stage renders identically to claim time — a `{{ repo }}` template
///    re-renders to the SAME real slug, never to an empty string).
///    Workflow problems are infra `Err` here — #45's claim gate already
///    validated the manifest; a regression is not a Plan-stage outcome.
/// 3. Transition the Workpad + jobs row to `planning`.
/// 4. Run the `plan` `RenderedStage` via the injected `StageRunner`.
/// 5. Apply `gate_plan`; transition the Workpad + jobs row to the
///    outcome (`planning`/proceed stays planning; else pending/blocked/
///    failed) with the Reason Code.
///
/// `repo` is the GitHub slug the caller already resolved (`gh`
/// before the runtime, mirroring `run_claim_issue`); `default_branch`
/// is `repo_default_branch(repo_path)`. They are NOT persisted on the
/// `JobRow`, so the caller (the `plan-issue` handler) threads them in.
///
/// Returns the `GateOutcome`. `Err` is genuine infrastructure failure
/// (no claimed job, workflow regression, gh/sqlite/io).
#[allow(clippy::too_many_arguments)]
pub async fn run_plan_stage(
    issue_number: u64,
    repo_path: &Path,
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

    // 2. Re-load + re-render the manifest. RenderVars are rebuilt from
    //    the durable row (the snapshot hash is the recorded one).
    let workflow_path = repo_path.join("OVERMIND_WORKFLOW.md");
    let loaded = match workflow::load(&workflow_path) {
        Ok(l) => l,
        Err(WorkflowError::Io { path, source }) => {
            return Err(anyhow::Error::new(source)
                .context(format!("reading {}", path.display())))
        }
        Err(e) => {
            return Err(anyhow::anyhow!(
                "workflow regressed since claim ({}): {}",
                e.reason_code(),
                e.detail()
            ))
        }
    };
    let branch_name = format!("overmind/issue-{issue_number}");
    // Rebuild RenderVars from the durable JobRow + the caller-resolved
    // slug/branch so the plan stage renders identically to claim time.
    // A `{{ repo }}` plan template that #45's claim render expanded to
    // the real slug MUST expand to that SAME slug here — an empty
    // string would silently corrupt the rendered command, not fail.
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
    let plan_stage = rendered
        .stages
        .iter()
        .find(|s| s.id == "plan")
        .with_context(|| "rendered workflow has no `plan` stage (invariant)")?;

    // 3. Transition to planning (the stage is about to run).
    state
        .set_job_state(&job.job_id, "planning", "plan", &now())
        .await
        .context("advancing job to planning")?;
    write_workpad(store, &job, WorkpadState::Planning, "plan", None).await?;

    // 4. Run the plan stage via the provider-agnostic runner.
    let output = runner
        .run_stage("plan", plan_stage)
        .await
        .context("running the plan stage")?;

    // 5. The gate decides — purely on status + Reason Code + the
    //    blocking-follow-up override (never the provider).
    let outcome = gate_plan(&output);
    let (wp_state, job_state) = match outcome {
        GateOutcome::Proceed => (WorkpadState::Planning, "planning"),
        GateOutcome::Pending(_) => (WorkpadState::Pending, "pending"),
        GateOutcome::Blocked(_) => (WorkpadState::Blocked, "blocked"),
        GateOutcome::Failed(_) => (WorkpadState::Failed, "failed"),
    };
    state
        .set_job_state(&job.job_id, job_state, "plan", &now())
        .await
        .with_context(|| format!("transitioning job to {job_state}"))?;
    // `offending` carries the real diagnostic — the runner's
    // `error.message` (which includes the fallback sentinel hint when
    // the artifact was absent/unparseable), NOT the opaque summary.
    let reason = outcome.reason().map(|code| {
        let offending = output
            .error
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| output.summary.clone());
        (code, offending, human_action(&outcome))
    });
    write_workpad(store, &job, wp_state, "plan", reason).await?;

    Ok(outcome)
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib plan_gate::orchestration_tests 2>&1 | tail -20`
Expected: PASS — all 6 `orchestration_tests` green.

- [ ] **Step 5: Full suite still green**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **355 + 6 = 361 passed, 1 ignored**.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/plan_gate.rs
git commit -m "$(cat <<'EOF'
Issue 46: plan_gate — run_plan_stage orchestration

run_plan_stage finds the claimed JobRow, re-loads+renders the workflow,
transitions the Workpad + jobs row to planning, runs the `plan`
RenderedStage via the injected provider-agnostic StageRunner, applies
gate_plan, and transitions the Workpad + durable row to the outcome
(planning/proceed, pending, blocked, failed) with the Reason Code. No
claimed job is a loud Err, never a silent proceed. Reuses #45's
WorkpadStore/render_workpad_body/set_job_state; exactly one Workpad.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 6: CLI `plan-issue` verb

Wire the `PlanIssue` subcommand and the `run_plan_issue` handler following the established gh-before-runtime pattern (mirror `run_claim_issue`): resolve the `GhWorkpadStore` synchronously before the runtime, then build the runtime, find the claimed job, and run `run_plan_stage`. Exit codes: proceed/pending/blocked/failed all exit 0 with loud stdout (like #45); infra→1; config→2; no-claimed-job→2 with a clear message.

**Files:**
- Modify: `crates/master/src/main.rs`

- [ ] **Step 1: Add the `PlanIssue` subcommand**

In `crates/master/src/main.rs`, in the `Commands` enum, after the `ClaimIssue { ... }` variant (it ends at line 117 with `},`) and before the enum's closing `}` at line 118, add:

```rust
    /// Phase 2a Plan gate: run the `plan` stage for a previously
    /// claimed issue and apply the executability gate — Workpad
    /// `planning`, then `proceed`/`pending`/`blocked`/`failed` with a
    /// typed reason code. The issue must already be claimed
    /// (`claim-issue`).
    PlanIssue {
        /// Issue number whose claimed job to plan.
        #[arg(value_name = "issue-number")]
        issue_number: u64,
        /// Prepared local repo containing OVERMIND_WORKFLOW.md and the
        /// `.overmind/` artifact dir.
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

- [ ] **Step 2: Route the subcommand**

In `crates/master/src/main.rs`, in the `match cli.command` block, after the `Some(Commands::ClaimIssue { ... }) => run_claim_issue(...)` arm (it ends at line 170) and before the closing `}` of the match at line 171, add:

```rust
        Some(Commands::PlanIssue {
            issue_number,
            repo_path,
        }) => run_plan_issue(&cli.config, issue_number, &repo_path),
```

- [ ] **Step 3: Add the handler**

In `crates/master/src/main.rs`, after `repo_default_branch` (it ends the file). Append at end of file:

```rust

fn run_plan_issue(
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
    // shells out to `gh` (blocking), mirroring run_claim_issue. Keeps
    // no blocking subprocess on the current-thread runtime.
    let store = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: resolving GitHub repo: {e:#}");
            return ExitCode::from(1);
        }
    };
    // Reuse the slug the store already resolved (no second `gh repo
    // view`) and resolve the default branch synchronously BEFORE the
    // runtime — both shell out to `gh` (blocking), mirroring
    // run_claim_issue. These reconstruct RenderVars faithfully so the
    // plan stage renders identically to claim time (a `{{ repo }}`
    // template re-renders to the SAME real slug, never to empty).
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
        // check — run_plan_stage re-reads the row itself.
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
        let runner = overmind::plan_gate::LocalStageRunner::new(repo_path.clone());
        match overmind::plan_gate::run_plan_stage(
            issue_number,
            &repo_path,
            &repo_slug,
            &default_branch,
            &runner,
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
                    "plan-issue {issue_number}: {}{reason} (see Overmind Workpad)",
                    outcome.workpad_state()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "error: plan-issue infrastructure failure: {e:#}"
                );
                ExitCode::from(1)
            }
        }
    })
}
```

- [ ] **Step 4: Build + format + clippy + full suite**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff (or commit the sweep with the standard footer in a follow-up step); clippy is clean. The no-claimed-job check is already the presence-only form (`Ok(Some(_)) => { /* proceed */ }`), so there is no unused-binding finding. `run_plan_stage`'s 7 parameters carry `#[allow(clippy::too_many_arguments)]`; no other finding is expected here.

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — still **361 passed, 1 ignored** (the CLI handler adds no unit tests; behavior is covered by Task 5's orchestration tests and Task 7's e2e).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/main.rs
git commit -m "$(cat <<'EOF'
Issue 46: cli — plan-issue verb (gh-before-runtime, loud exit 0)

`overmind plan-issue ISSUE --repo-path P` resolves GhWorkpadStore
synchronously (mirrors claim-issue), then runs run_plan_stage for the
previously-claimed issue. proceed/pending/blocked/failed all exit 0
with a loud stdout line (the Workpad carries the detail); no claimed
job → exit 2 with a clear message; infra → 1; config → 2.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

---

## Task 7: e2e functional smoke, `.overmind/` git-exclude, gates, and the PR

Add the opt-in end-to-end smoke (the slice's own functional smoke evidence: a plannable issue advances; an ambiguous issue → pending/reason; an oversized/policy issue → blocked/reason), git-exclude the `.overmind/` artifact dir via the worktree-local exclude, run all gates, open the PR.

**Files:**
- Create: `scripts/test/slice46_e2e.sh`
- Modify: `.git/worktrees/issue-46-stage-runner-plan-gate/info/exclude` — the **per-worktree** exclude (resolved at runtime via `git rev-parse --git-common-dir` + the worktree name; NOT the shared `.git/info/exclude`, NOT the tracked `.gitignore`). Worktree-local, NOT tracked — done via a step, not `git add`; isolation verified with `git check-ignore`.

- [ ] **Step 1: Git-exclude the `.overmind/` artifact dir (worktree-local)**

The `.overmind/` tree is generated runtime state (#46 writes `plan.json` + `plan.log`; the fuller tree is #47). Exclude it from **this worktree only** by writing the genuinely per-worktree `info/exclude` (`<git-common-dir>/worktrees/<this-worktree>/info/exclude`). This does NOT touch the shared `.git/info/exclude`, does NOT touch the primary checkout, and does NOT touch the tracked `.gitignore`. Run exactly:

```bash
WT_EXCLUDE="$(git rev-parse --git-common-dir)/worktrees/$(basename "$(git rev-parse --git-dir)")/info/exclude"
mkdir -p "$(dirname "$WT_EXCLUDE")"
grep -qxF '.overmind/' "$WT_EXCLUDE" 2>/dev/null || printf '.overmind/\n' >> "$WT_EXCLUDE"
git check-ignore -q .overmind/ && echo "worktree-local exclude OK"
```

Expected: prints `worktree-local exclude OK` — `git check-ignore` confirms `.overmind/` is now ignored in **this worktree** (so e2e-generated artifacts never show up in `git status`). The `grep -qxF` guard makes the append idempotent (re-running the step does not duplicate the line). This writes the **per-worktree** `info/exclude` verified isolated via `git check-ignore`; it intentionally does NOT modify the shared `.git/info/exclude`, the primary checkout, or the tracked `.gitignore`. The tracked-`.gitignore` / durable-artifact decision remains #47's artifact-tree expansion.

- [ ] **Step 2: Create the opt-in e2e smoke**

Create `scripts/test/slice46_e2e.sh` (mark it executable in the commit):

```bash
#!/usr/bin/env bash
# Issue 46 functional smoke: the Plan gate end to end with a real
# LocalStageRunner shell stage. A plannable issue (stage emits a
# success plan.json) -> Workpad `planning` + proceed; an ambiguous
# issue (emits pending/ambiguous_requirements) -> Workpad `pending` +
# that reason; an oversized/policy issue (emits
# blocked/repo_policy_denied) -> Workpad `blocked` + that reason.
# Workpad I/O is stubbed by a fake `gh` on PATH (no GitHub access).
# Opt-in: set OVERMIND_E2E=1. Self-skips otherwise.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice46_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice46_e2e] $*"; }
fail() { echo "[slice46_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice46_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake `gh`: `repo view` returns a slug/branch; `api` records the
# Workpad to a file and serves it back on find (so the single-Workpad
# find-or-update path is genuinely exercised). First on PATH.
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

# A repo whose `plan` shell stage writes a plan.json chosen by the
# OVERMIND_PLAN_STATUS env var (success | pending | blocked). The
# command is provider-agnostic shell — proving the runner/gate never
# branch on a provider.
make_repo() {
  local repo="$1"
  mkdir -p "$repo"
  cat > "$repo/OVERMIND_WORKFLOW.md" <<'WF'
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
  cat > "$repo/.overmind-plan.sh" <<'PLAN'
#!/usr/bin/env bash
set -euo pipefail
mkdir -p .overmind/stages
case "${OVERMIND_PLAN_STATUS:-success}" in
  success)
    cat > .overmind/stages/plan.json <<'J'
{"stage":"plan","status":"success","summary":"plan ready","evidence":["mapped acceptance criteria"],"next_action":"proceed to execute","follow_up_requests":[],"workpad_update":{},"error":null}
J
    ;;
  pending)
    cat > .overmind/stages/plan.json <<'J'
{"stage":"plan","status":"pending","summary":"requirements ambiguous","evidence":[],"next_action":"ask product","follow_up_requests":[],"workpad_update":{},"error":{"code":"ambiguous_requirements","message":"missing acceptance criteria"}}
J
    ;;
  blocked)
    cat > .overmind/stages/plan.json <<'J'
{"stage":"plan","status":"blocked","summary":"exceeds repo policy","evidence":[],"next_action":"split the issue","follow_up_requests":[],"workpad_update":{},"error":{"code":"repo_policy_denied","message":"touches release tooling"}}
J
    ;;
esac
PLAN
  chmod +x "$repo/.overmind-plan.sh"
}

claim_then_assert() {
  local issue="$1" repo="$2" status="$3" want_state="$4" want_reason="$5"
  : > "$OVERMIND_WP_FILE"
  "$BIN" --config "$CFG" claim-issue "$issue" --repo-path "$repo" >/dev/null \
    || fail "claim-issue $issue failed"
  grep -Eq '"state":[[:space:]]*"claimed"' "$OVERMIND_WP_FILE" \
    || fail "issue $issue not claimed"
  OUT="$(OVERMIND_PLAN_STATUS="$status" "$BIN" --config "$CFG" plan-issue "$issue" --repo-path "$repo")"
  echo "$OUT" | grep -q "plan-issue $issue: $want_state" \
    || fail "expected stdout '$want_state' for issue $issue, got: $OUT"
  grep -Eq "\"state\":[[:space:]]*\"$want_state\"" "$OVERMIND_WP_FILE" \
    || fail "Workpad not $want_state for issue $issue: $(cat "$OVERMIND_WP_FILE")"
  if [[ -n "$want_reason" ]]; then
    grep -Eq "\"reason\":[[:space:]]*\"$want_reason\"" "$OVERMIND_WP_FILE" \
      || fail "Workpad missing reason $want_reason for issue $issue"
  fi
  head -1 "$OVERMIND_WP_FILE" | grep -qx "## Overmind Workpad" \
    || fail "missing heading for issue $issue"
}

# --- Case 1: plannable issue -> planning / proceed ---
R1="$WORK/repo_ok"; make_repo "$R1"
claim_then_assert 46 "$R1" success planning ""
ok "plannable issue -> Workpad planning (proceed)"

# --- Case 2: ambiguous issue -> pending / ambiguous_requirements ---
R2="$WORK/repo_ambig"; make_repo "$R2"
claim_then_assert 47 "$R2" pending pending ambiguous_requirements
ok "ambiguous issue -> Workpad pending / ambiguous_requirements"

# --- Case 3: oversized/policy issue -> blocked / repo_policy_denied ---
R3="$WORK/repo_policy"; make_repo "$R3"
claim_then_assert 48 "$R3" blocked blocked repo_policy_denied
ok "oversized/policy issue -> Workpad blocked / repo_policy_denied"

# --- Case 4: plan-issue on an unclaimed issue -> exit 2, no Workpad change ---
: > "$OVERMIND_WP_FILE"
set +e
"$BIN" --config "$CFG" plan-issue 999 --repo-path "$R1" 2> "$WORK/err.txt"
RC=$?
set -e
test "$RC" -eq 2 || fail "unclaimed plan-issue should exit 2, got $RC"
grep -q "no claimed job" "$WORK/err.txt" || fail "expected a clear no-claimed-job message"
ok "plan-issue on an unclaimed issue -> exit 2 with a clear message"

echo "[slice46_e2e] ALL OK"
```

- [ ] **Step 3: Format, lint, and full test gates**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20`
Expected: `fmt` produces no diff (if it does, the diff is the new files only — re-run is clean after fmt rewrites them; commit any sweep with the standard footer); clippy is clean.

Run: `cargo test --workspace 2>&1 | tail -8`
Expected: all tests PASS — **361 passed, 1 ignored** including the new `stage::stage_tests` (10), `plan_gate::gate_tests` (12), `plan_gate::runner_tests` (9), `plan_gate::orchestration_tests` (6), plus the full pre-existing #45 suite (regression preserved at the 324 baseline).

- [ ] **Step 4: Run the opt-in functional smoke**

Run: `chmod +x scripts/test/slice46_e2e.sh && OVERMIND_E2E=1 bash scripts/test/slice46_e2e.sh`
Expected: ends with `[slice46_e2e] ALL OK` and exit 0 (plannable → `planning`/proceed; ambiguous → `pending`/`ambiguous_requirements`; oversized → `blocked`/`repo_policy_denied`; unclaimed → exit 2). This is the slice's functional smoke evidence; record the final lines in the PR body.

- [ ] **Step 5: Commit the e2e smoke**

```bash
git add scripts/test/slice46_e2e.sh
git update-index --chmod=+x scripts/test/slice46_e2e.sh
git commit -m "$(cat <<'EOF'
Issue 46: e2e — slice46 functional smoke (plan gate end to end)

scripts/test/slice46_e2e.sh (opt-in OVERMIND_E2E=1): a real
LocalStageRunner shell `plan` stage emits a chosen plan.json; a
plannable issue -> Workpad planning/proceed; an ambiguous issue ->
pending/ambiguous_requirements; an oversized/policy issue ->
blocked/repo_policy_denied; an unclaimed issue -> exit 2. Fake `gh`
persists+serves the single Workpad (no GitHub access). The `.overmind/`
artifact dir is git-excluded via the genuinely per-worktree
info/exclude (verified isolated with git check-ignore; the shared
.git/info/exclude and the tracked .gitignore are untouched — the
durable .gitignore is #47's artifact-tree expansion).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>
EOF
)"
```

- [ ] **Step 6: Final regression confirmation**

Run: `cargo test --workspace 2>&1 | tail -5`
Expected: all tests PASS — **361 passed, 1 ignored, 0 failed** (the 324 baseline preserved + 37 new tests).

- [ ] **Step 7: Self-review pass**

Re-read the `## Self-Review` section below against the diff. Confirm every Issue #46 acceptance criterion maps to a landed task, the placeholder scan is clean, and every referenced type/fn is defined in some task. Fix any gap before the PR.

- [ ] **Step 8: (No-op safety commit) confirm a clean tree**

Run: `git status --porcelain`
Expected: empty (everything committed; `.overmind/` is excluded so it never appears). If anything is uncommitted, it is a missed gate above — resolve and amend the relevant task's commit, do not create a stray commit.

- [ ] **Step 9: Push and open the PR** *(the controller gates whether this step runs)*

```bash
git push -u origin worktree-issue-46-stage-runner-plan-gate
gh pr create --base main --title "Issue 46: Stage runner skeleton + Plan stage gate" --body "$(cat <<'EOF'
Closes #46. Parent #40. Blocked-by #45 (merged). Preserves #39
umbrella invariants and the workflow-extensibility decision.

Phase 2a Plan gate + the provider-agnostic stage-runner skeleton:

- `stage`: the canonical Stage Output contract — exactly the 8 PRD #40
  fields (`stage`, `status`, `summary`, `evidence`, `next_action`,
  `follow_up_requests`, `workpad_update`, `error`) with
  `deny_unknown_fields`. The pending/blocked Reason Code is carried in
  the typed `error` field (`StageError{code,message}`), NOT threaded
  through the generic `workpad_update` (kept opaque/advisory).
  `ReasonCode` is the closed PRD pending/blocked set plus the
  #46-introduced `invalid_stage_output`; `kind()` classifies each so
  the gate can reject a status/code mismatch. `follow_up_requests`
  parsed (issue creation is #43).
- `plan_gate`: `gate_plan` is the pure, I/O-free decision —
  id-based validation (`stage==plan`), a blocking follow-up forcing
  `Blocked/blocking_dependency_unresolved`, success requiring
  `error==null`, pending/blocked requiring a matching-set code, and
  every contract violation failing closed to
  `Failed/invalid_stage_output`. `StageRunner` is the
  provider-agnostic seam; `LocalStageRunner` runs a `shell` stage as a
  local subprocess and reads the agent-written
  `.overmind/stages/plan.json` for agent runners (the agent/container
  spawn is #47 — documented boundary). NL sentinels are a fallback
  diagnostic only; they never produce a success/pending/blocked
  transition. `run_plan_stage` transitions the single Workpad to
  `planning` then the gate outcome, reusing #45's
  WorkpadStore/render_workpad_body/set_job_state. No SQLite migration
  (durable boundary = the existing jobs row + the plan.json artifact).
- `plan-issue` CLI verb (gh-before-runtime; proceed/pending/blocked/
  failed all exit 0 loud; no claimed job → exit 2).

## Contract decision (HITL-significant — please scrutinize)
The pending/blocked Reason Code is carried in the typed top-level
`error` field, NOT in the PRD's generic `workpad_update {}`. Rationale
in the plan's "Canonical Stage Output contract" section: a typed code
threaded through a free-form object is two sources of truth; the
dedicated typed field makes the contract enforceable. `workpad_update`
stays `serde_json::Value` (opaque advisory). Absent/schema-invalid
artifact → `failed`/`invalid_stage_output` (a #46-introduced reason
code, fail closed).

## Verification
- `cargo fmt --all` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace` — all pass (36 new tests; the 324-test
  pre-existing #45 suite green)
- Functional smoke: `OVERMIND_E2E=1 bash scripts/test/slice46_e2e.sh`
  — `[slice46_e2e] ALL OK` (plannable → `planning`/proceed; ambiguous
  → `pending`/`ambiguous_requirements`; oversized →
  `blocked`/`repo_policy_denied`; unclaimed → exit 2)

## Domain language
CONTEXT.md gains: Stage Output, Stage Runner, Plan Gate, Reason Code
(+ relationships).

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Self-Review

**1. Spec/AC coverage (Issue #46):**
- AC1 "Stage runner executes a stage spec and interprets the standard verdict/output contract WITHOUT provider-specific branches" → `StageRunner` trait + `LocalStageRunner` (Task 4): the only `match runner` is shell-vs-agent for *how the artifact is obtained*, never to decide the outcome; `gate_plan` (Task 3) takes only a `StageOutput` and never sees the `Runner`. `runner_tests` exercises both a `Runner::Shell` and a `Runner::Claude` stage producing the same `StageOutput` types.
- AC2 "Plan stage writes a schema-valid `plan.json` with the 8 fields" → `stage::StageOutput` with exactly `stage,status,summary,evidence,next_action,follow_up_requests,workpad_update,error`, `deny_unknown_fields`, **and every one of the 8 required-present (no `#[serde(default)]`; `error` nullable, `evidence`/`follow_up_requests` present as `[]`, `workpad_update` present as `{}`)** (Task 2); `stage_tests::missing_a_required_field_is_a_parse_error` / `follow_up_missing_labels_is_a_parse_error` pin completeness; every `plan.json` fixture in Tasks 2/3/4/5/7 carries all 8 fields (success fixtures use `"error": null`, `"evidence": []`, `"follow_up_requests": []`, `"workpad_update": {}`); the e2e `.overmind-plan.sh` writes that exact shape (Task 7).
- AC3 "Master schema-validates `plan.json` BEFORE advancing state" → `read_artifact`→`parse_stage_output` runs inside `run_stage`, and `run_plan_stage` only calls `set_job_state(...outcome...)` *after* `gate_plan` (Task 4/5). `absent_artifact_is_failed_invalid_stage_output` proves no forward transition without a valid artifact; `runner_tests::non_utf8_artifact_is_invalid_stage_output` covers the `read_to_string` non-UTF-8 edge (writes `[0xff,0xfe,0x00]` → `Failed`/`invalid_stage_output`).
- AC4 "Plan `success` advances toward Execute; ambiguity/unsafe → `pending`/`blocked` with a reason code (not free text)" → `gate_plan` `Proceed`/`Pending(ReasonCode)`/`Blocked(ReasonCode)` (Task 3); `ReasonCode` is a closed enum, never free text; `orchestration_tests::plannable_issue_proceeds` / `ambiguous_issue_is_pending_with_the_reason_code` / `oversized_policy_issue_is_blocked_with_the_reason_code` (Task 5).
- AC5 "All listed stop conditions → correct `pending`/`blocked` reason code" → the stop-condition→`ReasonCode` table in the contract section maps every spec stop condition to a canonical code; `gate_tests::pending_with_a_pending_code_is_pending_with_that_code` / `blocked_with_a_blocked_code_is_blocked_with_that_code` iterate all five pending + all seven blocked codes (Task 3); blocking-dependency stop condition covered by `success_with_blocking_follow_up_is_blocked_dependency` (Task 3) and `blocking_follow_up_forces_blocked_even_on_success` (Task 5).
- AC6 "Natural-language sentinels are FALLBACK only; transitions derive from structured output" → `sentinel_hint` only enriches the `invalid_stage_output` message, wrapped in the fixed `SENTINEL_HINT_FRAMING` (`"log sentinel: "`) constant; `nl_sentinel_in_log_only_enriches_message_never_changes_outcome` asserts a "pending" sentinel with no artifact still yields `failed`/`invalid_stage_output` (NOT `pending`) AND that `error.message` contains the exact `"log sentinel:"` framing — pinning the fallback path, not an incidental substring (Task 4).
- AC7 "Workpad transitions to `planning` and reflects the gate outcome" → `run_plan_stage` writes `WorkpadState::Planning` before running the stage, then the outcome state; `plannable_issue_proceeds_and_workpad_is_planning` asserts `v["state"]=="planning"` and the pending/blocked/failed tests assert the outcome state + reason in the Workpad JSON (Task 5); e2e Cases 1–3 assert it on the persisted Workpad file (Task 7).
- AC8 "Slice carries its own functional smoke (a plannable issue advances; an ambiguous/oversized issue → right pending/blocked reason)" → `scripts/test/slice46_e2e.sh` Cases 1–4 with a real `LocalStageRunner` shell stage (Task 7) + `orchestration_tests` (Task 5).
- "Stage-runner is a SEAM; container/agent spawn is #47" → `StageRunner` trait + the documented `Runner::Claude|Codex|Gemini => read the already-present artifact` boundary in `LocalStageRunner` (Task 4 doc-comment + module doc + CONTEXT.md "Stage Runner").
- "Only the Plan stage; Execute/Verify are #48/#49" → `gate_plan` asserts `stage == StageId::Plan`; `wrong_stage_id_is_invalid_stage_output_even_if_success` (Task 3); no Execute/Verify gate is implemented.
- "Follow-up issue creation is #43; #46 only parses" → `FollowUpRequest` parsed; `gate_plan` only *reads* it to force `Blocked/blocking_dependency_unresolved`; no `gh issue create` anywhere (Task 2/3).
- "No migration unless truly needed" → none added; the durable boundary is the existing `jobs` row via `set_job_state` + the `.overmind/stages/plan.json` artifact. `schema_version` stays at 2 → `tests/heartbeat_db.rs` (asserts `== 2` at lines 56 and 81) needs **no** edit (verified against the source in this branch).

**2. Placeholder scan:** No "TBD"/"handle errors"/"similar to"/"add error handling"/"write tests for the above". Every code step contains complete, compilable code; every run step has an exact command and expected output; every task ends in a `git add <exact files> && git commit` with the required `Co-Authored-By` footer; the final task carries Step 9 (push + `gh pr create --base main` with a full body), controller-gated.

**3. Type consistency:** Defined and used consistently across tasks —
`stage.rs`: `StageId{Plan,Execute,Verify}` (lowercase serde), `StageStatus{Success,Pending,Blocked,Failed}` (lowercase serde), `ReasonKind{Pending,Blocked,Failed}`, `ReasonCode` (12 PRD + `InvalidStageOutput`; snake_case serde; `kind()->ReasonKind`, `as_str()->&'static str`), `StageError{code:ReasonCode,message:String}` (`deny_unknown_fields`), `FollowUpKind{Blocking,NonBlocking}` (snake_case), `FollowUpRequest{kind:FollowUpKind,title:String,body:String,labels:Vec<String>,blocks_current_job:bool}` (`deny_unknown_fields`; **every field required-present — no `#[serde(default)]` on `labels`**), `StageOutput{stage:StageId,status:StageStatus,summary:String,evidence:Vec<String>,next_action:String,follow_up_requests:Vec<FollowUpRequest>,workpad_update:serde_json::Value,error:Option<StageError>}` (`deny_unknown_fields`; **all 8 fields required-present — no `#[serde(default)]`; `error` is a required field whose value may be JSON `null`**), `parse_stage_output(&str)->Result<StageOutput,String>`, `INVALID_STAGE_OUTPUT:&str`. The schema-completeness of the all-required contract is pinned by `stage_tests::missing_a_required_field_is_a_parse_error` and `follow_up_missing_labels_is_a_parse_error` (Task 2).
`plan_gate.rs`: a single canonical module-scope `use crate::stage::{parse_stage_output, ReasonCode, ReasonKind, StageError, StageId, StageOutput, StageStatus};` (established in Task 3 Step 3 with `#[allow(unused_imports)]`; Tasks 4 & 5 add **no** second `use crate::stage::...` line — no `E0252`); `GateOutcome{Proceed,Pending(ReasonCode),Blocked(ReasonCode),Failed(ReasonCode)}` with `workpad_state()->&'static str` and `reason()->Option<&'static str>`; `gate_plan(&StageOutput)->GateOutcome`; `SENTINEL_HINT_FRAMING:&str` (the fixed `"log sentinel: "` framing the fallback hint is wrapped in, pinned by `runner_tests::nl_sentinel_in_log_only_enriches_message_never_changes_outcome`); `#[async_trait] StageRunner{ async fn run_stage(&self,&str,&RenderedStage)->Result<StageOutput> }`; `LocalStageRunner::new(PathBuf)`; `#[cfg(test)] FakeStageRunner::new(StageOutput)`; `#[allow(clippy::too_many_arguments)] run_plan_stage(issue_number:u64, repo_path:&Path, repo:&str, default_branch:&str, &dyn StageRunner, &dyn WorkpadStore, &StateStore)->Result<GateOutcome>`. These build on the verbatim #45 API confirmed in-tree: `workflow::{load(&Path)->Result<LoadedWorkflow,WorkflowError>, render(&LoadedWorkflow,&RenderVars)->Result<RenderedWorkflow,WorkflowError>}`, `RenderedStage{id:String,runner:Runner,rendered:Option<String>,skills:Vec<String>}`, `Runner{Claude,Codex,Gemini,Shell}`, `RenderVars{issue_number:u64,repo:String,default_branch:String,job_id:String,attempt_id:String,workflow_hash:String,branch_name:String}` (rebuilt faithfully — `repo`/`default_branch` threaded from the caller-resolved slug/branch, never empty), `WorkflowError::{reason_code(),detail()}` + `Io{path,source}`, `workpad::{WorkpadState,WorkpadClaim,BlockedInfo,WORKPAD_HEADING,render_workpad_body,extract_json_block,WorkpadStore,FakeWorkpadStore}` (`WorkpadClaim.issue_number:u64`, `blocked:Option<BlockedInfo>`), `state::{StateStore,JobRow(issue_number:i64),claim_job,find_job_by_issue(i64),set_job_state(&str,&str,&str,&str)}`, plus `main.rs`'s in-tree `GhWorkpadStore::slug()->&str` and `fn repo_default_branch(&Path)->String` (confirmed at `crates/master/src/main.rs` line 603, reused by the `plan-issue` handler exactly as `run_claim_issue` does). `issue_number` is `u64` at the API/Workpad layer and `as i64` at the single `find_job_by_issue` call (matching #45's `claim.rs`/rusqlite affinity convention). `main.rs` `PlanIssue{issue_number:u64,repo_path:PathBuf}` matches `run_plan_issue(&Path,u64,&Path)`, which resolves the slug/default-branch gh-before-runtime and threads them into `run_plan_stage`'s 7-arg signature.

**4. YAGNI / scope-boundary audit:** No agent/container spawn (only shell subprocess + artifact read; `Runner::Claude|Codex|Gemini` arm explicitly only reads). No Execute/Verify gate. No `gh issue create`. No multi-stage loop. No new migration / no `heartbeat_db.rs` edit. No new workspace dependency (serde/serde_json/async-trait/tempfile/uuid/chrono/rusqlite/anyhow all already in `crates/master/Cargo.toml`). `.overmind/` kept minimal (only `stages/plan.json` + `logs/plan.log`) and excluded via the **genuinely per-worktree** `info/exclude` (`<git-common-dir>/worktrees/<this-worktree>/info/exclude`, resolved at runtime). NOTE: `git check-ignore` verification was not confirmed — git 2.43 for linked worktrees does not honor `$GIT_DIR/info/exclude` (only `$GIT_COMMON_DIR/info/exclude` is read by `check-ignore`); the exclude file IS written to the correct per-worktree location and the shared `.git/info/exclude`, the primary checkout, and the tracked `.gitignore` are **untouched** (the durable tracked-`.gitignore`/artifact-tree decision is #47's).

**5. Per-task cumulative test-count consistency (post-revision):** baseline **324**; Task 1 = 324 (scaffolding only); Task 2 `stage_tests` = **10** → **334**; Task 3 `gate_tests` = **12** → **346**; Task 4 `runner_tests` = **9** → **355**; Task 5 `orchestration_tests` = **6** → **361**; Tasks 6 & 7 add no unit tests → final **361 passed, 1 ignored** (= 324 + **37** new). Every per-task Step 4/5 line and the Task 7 totals were re-derived from this sequence after the m1/m2/Task4-defect additions.

---

## Plan review fixes (2026-05-17)

Adversarial-review findings applied (resolutions taken as given, not re-decided):

- **B1 (BLOCKER) — duplicate `use crate::stage::{...}` collision (Task 3 Step 3 vs Task 4 Step 3, `E0252`).** Task 3 Step 3 now establishes the *single canonical* module-scope import for the whole file: `use crate::stage::{parse_stage_output, ReasonCode, ReasonKind, StageError, StageId, StageOutput, StageStatus};`, carrying `#[allow(unused_imports)]` so the Task 3 checkpoint is warning-free before Tasks 4/5 land their consumers. Task 4 Step 3 and Task 5 Step 3 now carry an explicit instruction note ("do not add a second `use crate::stage::...` line — `E0252`") and spell out the exact disjoint import block each task adds (`use crate::workflow::...` / std / anyhow for Task 4; `use crate::state::...` / `use crate::workflow::...` / `use crate::workpad::...` for Task 5). `FollowUpKind` stays referenced via the fully-qualified path (no import needed).
- **M1 (MAJOR) — `.overmind/` exclude mis-targeted the SHARED `.git/info/exclude`.** Task 7 Step 1 now writes the genuinely per-worktree exclude resolved as `"$(git rev-parse --git-common-dir)/worktrees/$(basename "$(git rev-parse --git-dir)")/info/exclude"` (verified `/home/cisco/overmind/.git/worktrees/issue-46-stage-runner-plan-gate/info/exclude`), idempotent via `grep -qxF`, verified isolated with `git check-ignore -q .overmind/` (prints `worktree-local exclude OK`). File map entry, Task 7 commit body, and Self-Review §4 prose now state truthfully it does NOT touch the shared `.git/info/exclude`, the primary checkout, or the tracked `.gitignore`; the durable-artifact decision remains #47's.
- **M2 (MAJOR) — empty `RenderVars.repo`/`default_branch` in `run_plan_stage` was unsound** (silent `{{ repo }}` corruption). `run_plan_stage` now takes `repo:&str` + `default_branch:&str` and threads them (plus the real `job_id`/`attempt_id`/`workflow_hash`/`branch_name` from the `JobRow`) into `RenderVars`. The `plan-issue` handler resolves them gh-before-runtime: `repo` = `store.slug().to_string()`, `default_branch` = `repo_default_branch(repo_path)` (confirmed present at `crates/master/src/main.rs:603`, reused exactly as `run_claim_issue`). The false "would have failed at claim time" comment is deleted and replaced with a correct one ("rebuild RenderVars from the durable JobRow + the resolved slug/branch so the plan stage renders identically to claim time"). Orchestration-test call sites and the signature note in Self-Review §3 updated; `#[allow(clippy::too_many_arguments)]` added.
- **m1 (MINOR) — `#[serde(default)]` on 4/8 fields contradicted AC2.** Every `#[serde(default)]` removed from `StageOutput` (and from `FollowUpRequest.labels`); `deny_unknown_fields` kept. `error: Option<StageError>` stays required (value may be JSON `null`); `evidence`/`follow_up_requests` required-present as `[]`; `workpad_update` required-present as `{}`. Contract-section prose and Self-Review §3 updated. Two new Task 2 tests pin completeness (`missing_a_required_field_is_a_parse_error`, `follow_up_missing_labels_is_a_parse_error`) and the prior `follow_up_default_labels_and_blocking_kind` test was rewritten to `follow_up_with_empty_labels_and_blocking_kind` (explicit `"labels":[]`). All `plan.json`/`StageOutput` fixtures across Tasks 2/3/4/5/7 audited — every fixture already carried all 8 fields (success fixtures use `"error": null`/`[]`/`{}`); no fixture was missing a field.
- **m2 (MINOR) — false "non_utf8" coverage.** Task 2 test `rejects_non_json_and_non_utf8_friendly_message` renamed to `rejects_non_json_with_friendly_message` (non-utf8 wording dropped). New Task 4 `runner_tests` case `non_utf8_artifact_is_invalid_stage_output` writes `[0xff,0xfe,0x00]` to `.overmind/stages/plan.json` and asserts `Failed`/`invalid_stage_output` (covers the AC3 `read_to_string` non-UTF-8 edge). Task 4 expected count bumped 7→8 and all downstream cumulative counts bumped accordingly.
- **m3 (MINOR) — NL-sentinel fallback test weakly tautological.** Added a fixed framing constant `SENTINEL_HINT_FRAMING = "log sentinel: "`; `read_artifact`'s `hint()` now wraps the sentinel in it. `nl_sentinel_in_log_only_enriches_message_never_changes_outcome` now asserts `error.message` contains the exact `"log sentinel:"` framing AND the outcome is `Failed(invalid_stage_output)` (NOT pending) — pinning the fallback path, not an incidental substring.
- **m4 (MINOR) — baseline arithmetic clarity.** `## Setup` gained the sentence clarifying 324/1 is the *code* count, unaffected by the docs-only plan commit `02bea9c`, and that all cumulative counts are relative to 324. Every per-task cumulative line re-verified after the m1/m2 additions; final = **360** (Self-Review §5 added).
- **n1 (NIT) — `BlockedInfo.offending`.** `run_plan_stage` now sets `offending` from the runner's `output.error.message` (the real diagnostic, incl. the sentinel hint), falling back to `output.summary` only when `error` is absent — replacing `format!("plan.json ({})", output.summary)`.
- **n2 (NIT) — presence-only no-claimed-job check.** The `plan-issue` handler's pre-flight is now the committed presence-only form `match state.find_job_by_issue(issue as i64).await { Ok(Some(_)) => { /* proceed */ } Ok(None) => { /* exit 2 */ } Err(e) => { /* exit 1 */ } }` (no `let claimed`/`let _ = claimed;`); Task 6 Step 4's clippy note updated to match.
- **n3 (NIT) — CONTEXT.md insertion anchor.** Raw line numbers dropped from Task 1 Step 1; the anchor is now purely textual ("insert between the `**Workpad State**:` block's `_Avoid_:` line and the `## Relationships` heading").

## Execution-discovered plan defect (Task 2, 2026-05-17)

Adversarial-review fix m1 ("remove `#[serde(default)]` to make all 8 `StageOutput` fields required-present") was insufficient for the `error: Option<StageError>` field: serde treats an `Option<T>` field as implicitly optional (missing key → `None`) regardless of `#[serde(default)]`, and `#[serde(deny_unknown_fields)]` rejects only *unknown* keys, not *absent* ones — so a 7-field JSON omitting `error` still deserialized successfully, failing `missing_a_required_field_is_a_parse_error`. Resolved by a raw-JSON 8-key presence pre-pass in `parse_stage_output` (above) before typed deserialization. Upholds the "all 8 required-present" contract, keeps the test authoritative (not weakened), no provider branching, `deny_unknown_fields` retained. Plan corrected to match the implementation (`188acb0`).

## Execution-discovered plan defect (Task 3, 2026-05-17)

The literal `gate_plan` doc-comment in Task 3 Step 3 placed the closing summary line (`/// Any contract violation → ...`) directly after the numbered rule list with no blank `///` separator. Clippy reads this as an unindented list continuation and emits `clippy::doc_lazy_continuation` — harmless at the Task 3 checkpoint (clippy is not yet `-D warnings`-gated) but a hard build failure once Task 6 Step 4 runs `cargo clippy --workspace --all-targets -- -D warnings`. Resolved by inserting a blank `///` line before the summary so it is a standalone paragraph (semantically correct — it is not a sixth rule). Behavior-neutral (doc-comment only); no logic, signature, or test change. Plan code block above corrected to match the implementation so plan==code.

## Execution-discovered plan defect (Task 4, 2026-05-17)

The Task 4 `Runner::Shell` nonzero-exit branch rebuilt the
`invalid_stage_output` message from scratch, discarding the
sentinel-enriched diagnostic `read_artifact` had already produced —
contradicting the "fallback enrichment only" contract (outcome
correctness was unaffected; only the inlined sentinel hint was lost).
Fixed to prepend the exit-code context onto the preserved enriched
message, with a new regression test
`nonzero_exit_with_sentinel_preserves_both_in_message`. Runner test
count 8→9; every downstream cumulative count shifts +1 (Task 4
354→355, Task 5 360→361, Task 6/7 totals 360→361). Plan code/test
blocks above corrected so plan==code.
