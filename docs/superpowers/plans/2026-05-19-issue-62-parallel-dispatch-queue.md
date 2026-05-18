# Issue 62 — Phase 2b / Slice 4: Parallel dispatch queue with dispatch-once smoke Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a deterministic Phase-2b `dispatch-once` scheduler that enumerates GitHub `ready-for-agent` candidates with bounded API usage, reconciles each against the master DB, orders them deterministically (resumable/cooldown-wakeup jobs before newer ready issues, new issues FIFO by issue number), runs the pure `account_selector::select_account`, and for each eligible candidate atomically acquires a stage-attempt lease + records the selection audit — WITHOUT running stage containers (that handoff is #63), WITHOUT writing pending/blocked Workpads (that is #64), and WITHOUT changing any Phase-2a / #59 / #60 / #61 contract.

**Architecture:** One NEW orchestration module `crates/master/src/dispatch.rs` (a PURE deterministic planner `plan_dispatch` over PRE-READ facts + a thin async orchestrator `dispatch_once` that does the bounded GitHub list, reads DB facts, runs the planner, and executes each `Start` action by composing the EXISTING frozen primitives: `dispatch_guard::classify_dispatch` (pure exclusion) → `account_selector::select_account` (pure pick) → `state::acquire_stage_attempt_lease` (one atomic tx: stage_attempt + lease + audit) → `state::record_selection` + `state::touch_last_selected` (selection audit + LRU stamp)). A small `ReadyCandidateSource` trait (`gh issue list --label ready-for-agent` impl + a fake) mirrors the proven `WorkpadStore` trait+fake pattern. A `dispatch-once` CLI verb mirrors `select-account`/`claim-issue`. NO migration (the v6 tables already carry leases/stage_attempts/selection-audit); NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`/selector-enum; NO modification of any frozen module.

**Tech Stack:** Rust 2021, tokio (`spawn_blocking` is already inside the state primitives — `dispatch.rs`'s planner core is PURE/sync, the orchestrator is async only to `.await` the existing async primitives), the `gh` CLI shelled exactly like `workpad.rs::GhWorkpadStore` (one bounded `gh issue list` call per dispatch-once — AC7), `serde`/`serde_yml` (config only — no new config), `anyhow::Result`, the #59 `state::{acquire_stage_attempt_lease, count_active_leases, list_account_snapshots, find_job_by_issue}`, the #60 `state::active_cooldown_for` + `token_classifier::bounded_master_detail`, the #61 `account_selector::{select_account, SelectorCandidate, SelectionContext, AccountPolicy, SelectionOutcome, SelectionAudit, SelectionRecordInput, per_account_detail, sanitize_selection_summary}` + `state::{record_selection, touch_last_selected}`, the frozen pure `dispatch_guard::classify_dispatch`, `overmind::protocol::now_rfc3339()`. **No new workspace dependency.** Slice e2e offline + deterministic + shellcheck-clean (the #60 D5 CI lesson — Task 9 runs `shellcheck`).

**Issue:** [#62 — Phase 2b / Slice 4: Parallel dispatch queue with dispatch-once smoke](https://github.com/Ciscodefran/overmind/issues/62) (Parent: #41; Blocked-by #61 (merged) — builds on the #59 lease substrate + #60 cooldown eligibility + #61 selector/selection-audit and preserves them byte-for-byte). Type AFK — Phase 2b slice. **Closes #62.**

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Dispatch Once", "Ready Candidate", "Candidate Disposition", "Dispatch Plan", "Dispatch Action", "Lane Capacity", "Dispatch Summary" (+ relationships + the scheduler-only / handoff-deferred invariant).

---

## HITL-significant decisions (read before implementing)

Controller-locked D1–D10, restated verbatim-faithfully — the contract the adversarial reviewer checks against. Divergence found during execution is recorded in "Execution-discovered plan defect", not silently changed. Concerns flagged in "Locked-decision notes", NOT silently re-decided. The executor reads THIS section.

### D1 — Module placement: NEW orchestration module `crates/master/src/dispatch.rs`

Mirrors #59 D1 / #60 D1 / #61 D1. **NEW `crates/master/src/dispatch.rs`** holds (a) a PURE planner `plan_dispatch` (NO I/O, no sqlite, no tokio, no `gh`, no time) over PRE-READ facts + the closed scheduler enums + the pure `LaneCapacity` math + the pure `sanitize_dispatch_summary`; (b) the `ReadyCandidateSource` trait + `GhReadyCandidateSource` (the ONLY `gh`-shelling code, mirroring `workpad.rs::GhWorkpadStore`) + `#[cfg(test)] FakeReadyCandidateSource`; (c) the async `dispatch_once` orchestrator that does the bounded list, reads DB facts via the EXISTING `StateStore` async methods, calls the pure planner, and executes `Start` actions via the EXISTING frozen primitives. `pub mod dispatch;` is added to `crates/master/src/lib.rs` immediately after `pub mod daemon;` and before `pub mod dispatch_guard;` (`dispatch` < `dispatch_guard` lexicographically — anchor by the `pub mod dispatch_guard;` content, NOT line number). It depends only on the EXISTING public APIs of `crate::{dispatch_guard, account_selector, state, accounts, token_classifier, config, protocol}` (one-way; no cycle; every one of those modules is byte-UNCHANGED in #62). NO Phase-2a/#59/#60/#61 source file is modified except the additive `lib.rs` mod line + the additive `main.rs` verb.

### D2 — The pure planner (AC1, AC3, AC4)

```rust
pub fn plan_dispatch(input: &DispatchInput) -> DispatchPlan
```

`DispatchInput` carries PRE-READ facts the orchestrator assembled (the orchestrator did all I/O; the planner is pure + deterministic + total):

```rust
pub struct DispatchInput {
    pub now: String,                       // overmind::protocol::now_rfc3339()
    pub lane_capacity: u32,                // pure LaneCapacity::from_workers(&cfg.workers).total() result
    pub in_flight_leases: u32,             // total active leases across all accounts (state::count_active_leases summed; the lane occupancy proxy)
    pub candidates: Vec<CandidateFacts>,   // one per ready-for-agent issue (orchestrator-assembled)
    pub accounts: Vec<AccountFacts>,       // one per account snapshot (orchestrator-assembled, incl. per-account active_cooldown + active_lease_count + last_selected_at)
    pub policy: account_selector::AccountPolicy, // the workflow account policy mapped via WorkflowAccountPolicy::to_selector_policy(); AccountPolicy::default() when no manifest policy
    pub tiebreak_seed: String,             // deterministic seed (e.g. the now string) so weighted-LRU ties are reproducible
}

pub struct CandidateFacts {
    pub issue_number: u64,
    pub job: Option<JobFacts>,             // None = never claimed (a brand-new ready issue)
    pub unresolved_dependency: bool,       // a blocking-dependency signal (see D5)
    pub job_has_active_lease: bool,        // state::count_active_leases-derived for THIS issue's job (overlapping-attempt guard)
    pub parked_all_cooldown: bool,         // the job's most-recent selection audit outcome_kind == "all_cooldown" (the cooldown-wakeup signal, D4)
}

pub struct JobFacts {                      // a flattened, PRE-READ projection of state::JobRow (the planner never touches the DB)
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,                     // JobRow.state
    pub stage: String,                     // JobRow.stage (the stage a resume leases)
    pub pr_number: Option<String>,         // JobRow.pr_number (active-PR signal)
}

pub struct AccountFacts {                  // PRE-READ from state::list_account_snapshots + per-account #60/#59 reads
    pub account_id: String, pub alias: String, pub group: String, pub provider: String,
    pub enabled: bool, pub tombstoned: bool, pub weight: u32,
    pub max_concurrent_leases: u32, pub active_lease_count: u32,
    pub active_cooldown: bool, pub last_selected_at: Option<String>,
}
```

`DispatchPlan` is the deterministic, ordered result:

```rust
pub struct DispatchPlan {
    pub actions: Vec<DispatchAction>,      // in EXECUTION order (the deterministic order, D4)
    pub summary: DispatchSummary,
}

pub enum DispatchAction {
    Start {                                 // selector picked an account AND lane capacity remained
        issue_number: u64, job_id: String, attempt_id: String, stage: String,
        account_id: String, alias: String, group: String, rank: u32,
        audit: SelectionAudit,              // the #61 SelectionAudit for record_selection + per_account_detail
    },
    Skip { issue_number: u64, reason: CandidateDisposition },     // excluded BEFORE selection (guard/dep/active-lease/ambiguous)
    NoEligibleAccount { issue_number: u64, job_id: String, attempt_id: String, stage: String, outcome: NoEligibleKind, audit: SelectionAudit }, // selector returned no account (all-cooldown vs blocked) — #62 records the selection audit + leaves the issue queued; the pending/blocked Workpad WRITE is #64 (D9)
    Queued { issue_number: u64, reason: QueuedReason },           // eligible but lane/account capacity exhausted this round (NO Workpad write — D6)
}
```

`DispatchSummary { started: u32, skipped: u32, no_eligible: u32, queued: u32, lane_capacity: u32, in_flight_before: u32 }` (pure aggregate; the orchestrator returns it; `sanitize_dispatch_summary` renders the GitHub-safe one-liner — alias/group only, never raw account_id/credential, the #61 D8 chokepoint reuse). The planner is TOTAL and DETERMINISTIC (no RNG, no time read, no map-iteration order in output; ties broken by issue_number then by the #61 selector's own deterministic tiebreak).

### D3 — Closed scheduler enums (AC3; the new vocabulary is SEPARATE from the frozen sets)

In `dispatch.rs`, each `#[derive(Debug,Clone,Copy,PartialEq,Eq)]` + `as_str`/total `parse`/`pub const ALL` + an `ALL.len()` pin test (the #60/#61 `closed_enum!` macro idiom — copy the macro VERBATIM from `account_selector.rs`, which itself copied it from `token_classifier.rs`; NO serde derive; `as_str()` is the wire vocabulary):

- `CandidateDisposition` (why a candidate was Skipped, the exclusion taxonomy mirroring `dispatch_guard::DispatchVerdict` + #62's added dimensions): `ActivePr`, `ActiveJobLeased`, `WorkpadOccupied`, `AmbiguousReconcile`, `DependencyUnresolved`, `NotReadyForAgent`.
- `QueuedReason` (eligible but deferred this round): `LaneCapacityExhausted`, `AccountCapacityExhausted`.
- `NoEligibleKind` (selector returned no account — maps the #61 `SelectionOutcome` no-eligible variants): `AllCooldown`, `Blocked`.

NO new `dispatch_guard::DispatchVerdict` variant, NO new `account_selector` enum, NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`. These three enums live ONLY in `dispatch.rs` (the SEPARATE #62 scheduler vocabulary — the #61 D9 discipline, applied here).

### D4 — Deterministic ordering: resume/cooldown-wakeup before new FIFO (AC1, AC4)

`plan_dispatch` orders candidates deterministically in TWO tiers, then walks them in order spending capacity:

1. **Tier A — resumable / cooldown-wakeup jobs** (a `CandidateFacts` with `job: Some` AND NOT excluded AND NOT `job_has_active_lease`): a job that exists, is not currently leased (no overlapping attempt), and is in a resumable state — i.e. `classify_dispatch` returned `RejectActiveJob{state}` (state ∈ {claimed,planning,executing,verifying,reviewable}) with no active lease, OR the job is `parked_all_cooldown` (its last selection audit was all-cooldown and ≥1 account is now off cooldown). These are dispatched FIRST. Within Tier A, order by `issue_number` ascending (older issue first — the deterministic age proxy).
2. **Tier B — brand-new ready issues** (`job: None`, `classify_dispatch(None) == Allow`, ready-for-agent, deps resolved): ordered by `issue_number` ascending (the Phase-2b FIFO — "New issue FIFO uses issue age/number for Phase 2b; label-added time can wait for a future DB-backed queue", issue #62 design decision — verbatim).

Excluded candidates (active PR / active-leased job / pending-blocked-pr_opened Workpad-occupied / ambiguous / unresolved dependency / not-ready) become `Skip{reason: CandidateDisposition}` and are NOT ordered into the capacity walk (they consume no capacity). Eligibility/ordering is TOTAL and DETERMINISTIC. **Exclusion uses the FROZEN pure `dispatch_guard::classify_dispatch(job_facts_as_jobrow_option)` — see D7 for the JobRow bridge — layered with #62's resume/dependency/cooldown dimension; #62 does NOT modify `dispatch_guard.rs`.**

### D5 — Exclusion + the resume/dependency/cooldown layering (AC3)

Per candidate, `plan_dispatch` computes a disposition by calling the FROZEN pure `dispatch_guard::classify_dispatch(existing)` (where `existing: Option<&JobRow>` is reconstructed by the orchestrator — D7) and layering:

- `DispatchVerdict::RejectActivePr{..}` → `Skip{ActivePr}`.
- `DispatchVerdict::RejectActiveJob{state}` → if `candidate.job_has_active_lease` → `Skip{ActiveJobLeased}` (overlapping-attempt protection; also enforced atomically by `acquire_stage_attempt_lease`'s `JobAlreadyLeased`); else → **Tier A resume** (a job between stages, safe to lease its current `stage`).
- `DispatchVerdict::RejectWorkpadOccupied{state}` (state ∈ {pending,blocked,pr_opened}) → `Skip{WorkpadOccupied}` — EXCEPT a `parked_all_cooldown` pending job with ≥1 now-eligible account → **Tier A cooldown-wakeup** (the design decision "all-cooldown wakeups before newer ready issues"; #62 RESUMES it — it does NOT write/clear the Workpad; the pending-Workpad lifecycle is #64).
- `DispatchVerdict::SurfaceAmbiguous{state}` (failed/unknown) → `Skip{AmbiguousReconcile}` (AC7 fail-closed: an ambiguous prior attempt is NOT dispatched; it surfaces for reconciliation — #62 records it in the summary, does not auto-recover; recovery is Phase-2c/#42).
- `DispatchVerdict::Allow` (no prior row) → if `candidate.unresolved_dependency` → `Skip{DependencyUnresolved}`; else **Tier B new**.
- A candidate enumerated from the `ready-for-agent` list but whose `job` shows it is no longer ready (defensive; the list is the source of readiness, so in #62 this is unreachable for the gh-listed set — kept total): `Skip{NotReadyForAgent}`.

`unresolved_dependency`: Phase 2a has NO GitHub issue-dependency graph (the explorer confirmed `plan_gate.rs` only checks stage-output `blocks_current_job`/`FollowUpKind::Blocking`, not an issue graph). #62's `CandidateFacts.unresolved_dependency` is therefore a CALLER-SUPPLIED flag (Framing 3) — in #62 the orchestrator sets it `false` for all gh-listed candidates (no dependency source wired in #62; a real dependency resolver is a later slice / Phase-2c). The `DependencyUnresolved` disposition + the planner branch EXIST and are unit-tested (so #64/Phase-2c can wire the real signal without touching the planner); #62 does not synthesize the signal. Flagged concern 3.

### D6 — Capacity: pure LaneCapacity, checked SEPARATELY from account leases; queue-not-spam (AC1, design decisions)

`LaneCapacity` is a pure value computed from config: `lane_capacity = sum(w.max_lanes for w in cfg.workers if w.enabled)`. The planner walks the deterministically-ordered (Tier A then Tier B) candidates spending capacity:

- A running tally `started_this_round` begins at 0; `remaining_lane = lane_capacity.saturating_sub(in_flight_leases + started_this_round)`.
- For each ordered, non-excluded candidate: run the #61 `select_account`. If it returns `Selected{..}`: if `remaining_lane == 0` → `Queued{LaneCapacityExhausted}` (and ALL subsequent non-excluded candidates this round are also `Queued{LaneCapacityExhausted}` — capacity is monotonic; do NOT keep selecting). Else emit `Start{..}` and `started_this_round += 1`.
- Account lease limits are checked SEPARATELY and authoritatively by `acquire_stage_attempt_lease` at execution time (it returns `AccountAtCapacity{max}` / `JobAlreadyLeased`); the planner's `select_account` already excludes `LeaseCapacitySaturated` accounts via the #61 hard filter using `AccountFacts.active_lease_count >= max_concurrent_leases`, so a planned `Start` is expected to acquire — but if a race makes acquire return `AccountAtCapacity`/`JobAlreadyLeased`, the orchestrator demotes that action to `Queued{AccountCapacityExhausted}` (D8). "Account lease limits and worker/lane capacity are checked separately" — verbatim issue design decision.
- `select_account` returning `NoEligibleAllCooldown`/`NoEligibleBlocked` → `NoEligibleAccount{outcome: AllCooldown|Blocked, audit}` — #62 records the selection audit (AC6 for the decision) and leaves the issue queued for a later round; **#62 does NOT write a pending/blocked Workpad** (the #61 D9 deferral: the typed no-eligible mapping is RETURNED; the Workpad pending/blocked WRITE is #64). This is also the "leave candidates queued rather than spam Workpad pending updates" design decision (verbatim): a capacity/eligibility shortfall produces NO Workpad write.

### D7 — The JobRow bridge to the frozen pure `classify_dispatch` (AC3, AC7)

`dispatch_guard::classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict` is FROZEN and PURE. #62 must call it without modifying it. The orchestrator reads the real `state::JobRow` via the EXISTING `state::find_job_by_issue(issue as i64) -> Result<Option<JobRow>>` and passes `existing.as_ref()` straight into `classify_dispatch` — i.e. the planner's per-candidate exclusion is computed by the ORCHESTRATOR (which holds the real `Option<JobRow>`) calling the frozen `classify_dispatch`, and the resulting `DispatchVerdict` is carried into `CandidateFacts` as a pre-computed field `verdict: DispatchVerdictKind` (a #62 mirror copy of the verdict — see below) so the pure planner stays I/O-free and does not depend on the `JobRow` type. **`DispatchVerdictKind` is NOT a new `dispatch_guard` enum** — it is a #62-local plain mapping of the existing `DispatchVerdict` into `dispatch.rs`'s own value space (the orchestrator does `match classify_dispatch(existing) { DispatchVerdict::Allow => DispatchVerdictKind::Allow, … }`), so the planner is pure and the frozen enum is reused read-only. `CandidateFacts.job: Option<JobFacts>` is the flattened projection used for Tier-A ordering + the resume `stage`; the orchestrator fills BOTH `verdict` (from `classify_dispatch`) and `job` (the flattened `JobRow`) so the planner needs no DB type. (Add `verdict: DispatchVerdictKind` to `CandidateFacts` — the D2 struct list above is the conceptual shape; the Task that defines `CandidateFacts` includes `verdict`.)

### D8 — Atomic start: pure select → atomic acquire → selection audit (AC2, AC6; "Selection and active lease insert happen atomically")

For each `DispatchAction::Start`, the orchestrator executes, IN THIS ORDER:

1. `account_selector::select_account(&candidates, &policy, &ctx)` was ALREADY run in the planner (pure) and produced the `Selected{account_id, alias, group, rank, audit}` carried in the `Start` action. (No re-selection — the plan is authoritative for determinism.)
2. `state::acquire_stage_attempt_lease(&LeaseRequest{ job_id, attempt_id, issue_number: issue as i64, stage, account_id }, &now, &expires_at)` — ONE atomic tx that inserts the `stage_attempts` row + the active `account_leases` row + the `lease_acquired` `account_audit_events` row, OR rolls back all three. This IS the "selection and active lease insert happen atomically" guarantee (the selection is the pure decision; the durable lease+stage_attempt+audit is the single tx) AND the "a single job cannot have overlapping active stage attempts" guarantee (`acquire` returns `JobAlreadyLeased` if the job already has an unreleased lease). `expires_at` = `now` + the lease TTL (use the same TTL convention the codebase already uses for leases — anchor on how `acquire_stage_attempt_lease` callers/tests compute `expires_at`; if none exists, use `now` + 3600s formatted via the same RFC3339 millis helper, and document the choice).
3. Match the `LeaseAcquireOutcome`:
   - `Acquired(_)` → call `state::record_selection(&SelectionRecordInput{ job_id, attempt_id, stage, policy_name, eligible_count, excluded_count, selected_account_id: Some(account_id), selected_alias: Some(alias), selected_group: Some(group), selected_rank: Some(rank), diversity_outcome: audit.diversity_outcome.as_str().into(), outcome_kind: "selected".into(), no_selection_reason: None }, &account_selector::per_account_detail(&audit), &now)` then `state::touch_last_selected(&account_id, &now)` ("Last-used is updated at lease start/selection time" — the #61 D5 contract #61 explicitly left for #62 to call). A `record_selection`/`touch_last_selected` error AFTER a successful acquire is logged and the action is reported as `started` with an audit-incomplete note — it does NOT roll back the lease (the lease is the authoritative "started" record; the selection-audit row is explanatory; reconciliation of a lease-without-audit is Phase-2c/#42, NOT #62). Flagged concern 1.
   - `JobAlreadyLeased{..}` or `AccountAtCapacity{..}` → demote to `Queued{AccountCapacityExhausted}` (a benign race lost; not started; no Workpad write).
   - `AccountUnavailable{..}` → demote to `Skip{AmbiguousReconcile}` (the account vanished/disabled between snapshot and acquire — fail closed, surface for reconciliation, do not retry-loop in #62).
4. For `NoEligibleAccount` actions: call `state::record_selection` with `outcome_kind = "all_cooldown" | "blocked"` and `no_selection_reason = Some(reason.as_str())` (the selector audit IS recorded — AC6 covers the decision) and NO lease/Workpad write.

GitHub usage on the hot path (AC7): EXACTLY ONE `gh issue list --label ready-for-agent --state open --json number --jq '.[].number'` per `dispatch-once` invocation (the bounded enumeration). The exclusion (`classify_dispatch`) reads ONLY the master DB `JobRow` (the Workpad state is mirrored in `JobRow.state`/`pr_number` — NO per-candidate GitHub call). NO Workpad read/write anywhere in #62's hot path. Ambiguous DB conflicts (`SurfaceAmbiguous`, `AccountUnavailable`) fail closed (Skip + summary, no auto-recover).

### D9 — Scheduler results SEPARATE from Workpad; no-eligible mapping returned typed, not written (AC6 of #62, carrying the #61 D9 deferral)

`DispatchPlan`/`DispatchAction`/the three #62 enums are a distinct type tree. #62 is NEVER a `crate::stage::ReasonCode`, NEVER a `WorkpadState`, NEVER an `AuditEventKind`, NEVER a `dispatch_guard::DispatchVerdict` extension, NEVER an `account_selector` enum extension (all those closed sets are byte-UNCHANGED — the #46–#61 discipline). The #61 D9 deferral ("the ACTUAL Workpad pending/blocked WRITE is #62/#64") is RESOLVED HERE as: **#62 records the selection audit row for the no-eligible decision and leaves the issue queued; the Workpad pending/blocked WRITE remains #64** (the all-cooldown-pending slice). #62 does NOT write any Workpad. The `dispatch-once` summary is the only operator-facing surface and it goes through `sanitize_dispatch_summary` (alias/group + aggregate counts only; reuses `accounts::sanitize_detail`; NEVER a raw account_id/credential — the #61 D8 chokepoint discipline).

### D10 — Phase-2a + #59 + #60 + #61 freeze (roll-up)

`stage.rs`/`plan_gate.rs`/`pr_lifecycle.rs`/`dispatch_guard.rs`/`workpad.rs`/`claim.rs`/`lane.rs` are byte-UNCHANGED (proven by `git -C "$ROOT" diff origin/main -- …` = empty). #59 `accounts.rs`, #60 `token_classifier.rs`, #61 `account_selector.rs` are byte-UNCHANGED (their public APIs are reused, never modified). `state.rs` is byte-UNCHANGED (#62 adds NO migration and NO new `StateStore` method — it composes the EXISTING `find_job_by_issue`/`list_account_snapshots`/`count_active_leases`/`active_cooldown_for`/`acquire_stage_attempt_lease`/`record_selection`/`touch_last_selected`). `workflow.rs` is byte-UNCHANGED (the existing `WorkflowAccountPolicy::to_selector_policy()` is reused; #62 reads the manifest via the existing `workflow::load` only if a policy is wired — see Framing 2; default is `AccountPolicy::default()`). `config.rs` is byte-UNCHANGED (the existing `MasterConfig.workers` is read). The ONLY changes: NEW `crates/master/src/dispatch.rs`; the additive `pub mod dispatch;` line in `lib.rs`; the additive `DispatchOnce` verb + `run_dispatch_once` in `main.rs`; NEW `crates/master/tests/dispatch_lifecycle.rs`; NEW `scripts/test/slice62_e2e.sh`; CONTEXT.md terms; `schema_version` UNCHANGED at **6** (NO migration). NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`/`DispatchVerdict`/selector enum.

### HITL framings (stated explicitly, NOT silently re-decided)

**Framing 1 — `dispatch-once` is the SCHEDULER only; it does NOT run stage containers.** AC1–AC7 build + test the deterministic scheduling decision + the durable lease/stage_attempt/selection-audit records. #62 does NOT invoke `lane::run_lane`/`plan_gate::run_plan_stage`/any container/provider. The handoff from "leased stage attempt" to "actually running the stage with evidence + account reroute" is **#63**. Exactly as #59's leases / #60's classifier / #61's selector were substrate-only. Flagged concern 1.

**Framing 2 — the account policy is `AccountPolicy::default()` (permissive) in #62.** #62's `dispatch-once` has no per-issue workflow manifest in hand at scheduling time (the manifest is loaded inside `claim_issue`/`run_lane`, Phase-2a, frozen). #62 uses `account_selector::AccountPolicy::default()` (fully permissive — the #61 AC7 semantics). Wiring the per-issue `WorkflowAccountPolicy` into dispatch-time selection requires loading each candidate's manifest (a per-candidate file/Git read) and is deferred (a later slice / when the daemon owns the loop). The `policy` field + the `to_selector_policy()` seam EXIST and are exercised in a unit test (so the wiring is a one-line change later); #62 passes `default()`. Flagged concern 2.

**Framing 3 — `unresolved_dependency` is a caller-supplied flag, false in #62.** Phase 2a/2b has no GitHub issue-dependency graph (only stage-output `blocks_current_job`, which is post-claim, not pre-dispatch). #62's `CandidateFacts.unresolved_dependency` is a caller input; the orchestrator sets it `false` for all gh-listed candidates. The `DependencyUnresolved` disposition + planner branch EXIST and are unit-tested; #62 does not synthesize the signal (a real pre-dispatch dependency resolver is Phase-2c). Flagged concern 3.

**Framing 4 — "in-flight lane" proxy = total active leases.** Phase 2a has no per-worker lane runner (the daemon is a stub; lanes run synchronously via CLI). #62 approximates lane occupancy as the total count of active (unreleased) `account_leases` across all accounts (each active stage attempt holds exactly one lease). `lane_capacity = sum(enabled workers' max_lanes)`. This is the deterministic, DB-derived occupancy model for #62; a richer per-worker assignment is Phase-2c. Flagged concern 4.

### Non-goals / scope boundary (freeze)

- #62 does NOT run stage containers / invoke `lane::run_lane`/providers (that handoff is **#63**).
- #62 does NOT write or clear any Workpad (pending/blocked/all-cooldown Workpad lifecycle is **#64**; #61 D9 deferral resolved as "record audit + leave queued, no Workpad write").
- #62 does NOT add a migration (schema_version stays **6**; existing v6 tables carry leases/stage_attempts/selection-audit) and adds NO new `StateStore` method.
- #62 does NOT implement a daemon dispatch loop (it is the testable `dispatch-once` verb; a daemon calling the same path is a later slice — verbatim issue: "A daemon loop can later call the same path").
- #62 does NOT implement issue-dependency resolution (Framing 3) nor per-issue workflow-policy-at-dispatch (Framing 2) nor stale-lease/orphan recovery (Phase-2c/#42 — ambiguous fails closed).
- #62 introduces NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`/`DispatchVerdict`/`account_selector` enum; the only closed-set additions are the THREE new `dispatch` enums.
- #62 modifies NO Phase-2a/#59/#60/#61 source except the D10 additive set (the `lib.rs` mod line + the `main.rs` verb).

This contract is frozen for the slice.

---

## File map

**Create:**
- `crates/master/src/dispatch.rs` — the `closed_enum!` macro (copy VERBATIM from `account_selector.rs`) + `CandidateDisposition`/`QueuedReason`/`NoEligibleKind` + `DispatchVerdictKind` (the #62-local mirror of the frozen `dispatch_guard::DispatchVerdict`) + `CandidateFacts`/`JobFacts`/`AccountFacts`/`DispatchInput`/`DispatchAction`/`DispatchPlan`/`DispatchSummary`; the pure `LaneCapacity::from_config` + `plan_dispatch` + `sanitize_dispatch_summary`; the `ReadyCandidateSource` trait + `GhReadyCandidateSource` (the ONLY gh-shelling, mirroring `workpad.rs::GhWorkpadStore::gh_json`) + `#[cfg(test)] FakeReadyCandidateSource`; the async `dispatch_once` orchestrator; `#[cfg(test)] mod dispatch_tests` (exhaustive, no I/O, deterministic for the planner; the orchestrator is integration-tested in the new test file).
- `crates/master/tests/dispatch_lifecycle.rs` — integration over a real temp `StateStore` (#59 `tmp_url()` idiom): seed accounts via `state::sync_accounts`; seed a `JobRow` via `claim::claim_issue` with a `FakeWorkpadStore` (the proven claim-test fixture); `dispatch_once` with a `FakeReadyCandidateSource` yielding ≥2 ready issues + ≥2 accounts → assert N parallel leases acquired (one stage_attempt + one active account_lease + one account_selections row per started issue), Tier-A-before-Tier-B order, exclusion of an active-leased / active-PR / pending job, all-cooldown → `NoEligibleAccount` (selection audit recorded, NO lease, NO Workpad), lane-capacity-exhausted → `Queued` (no Workpad), and the Phase-2a/#59/#60/#61 freeze (the durable rows only).
- `scripts/test/slice62_e2e.sh` — opt-in (`OVERMIND_E2E=1`) offline deterministic smoke (the #61 idiom; **shellcheck-clean — D5 lesson: no `cd X && cmd … || true`; use `git -C`/`pipeline || true`**): a fake `gh` (the slice51 idiom) that answers `issue list --label ready-for-agent` with ≥2 issue numbers + `repo view`; a config with ≥2 accounts + workers totalling ≥2 lanes; run `overmind dispatch-once`; assert via python3+sqlite3 that N `account_leases` (released_at IS NULL) + N `stage_attempts` + N `account_selections` rows exist, NO raw account_id/credential in the CLI stdout, schema_version still 6, and the Phase-2a + #59 + #60 + #61 freeze diffs empty; `[slice62_e2e] ALL OK`; self-skip.

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod dispatch;` immediately BEFORE `pub mod dispatch_guard;` (anchor by content; `dispatch` < `dispatch_guard`).
- `crates/master/src/main.rs` — add a `DispatchOnce { repo_path: PathBuf }` clap verb + a `Some(Commands::DispatchOnce{repo_path}) => run_dispatch_once(&cli.config, &repo_path)` arm + a SYNC `run_dispatch_once` handler (mirror #61 `run_select_account`/`run_cooldown_clear`: config→`ExitCode::from(2)`, own current-thread runtime + `block_on`, `StateStore::open`, `overmind::protocol::now_rfc3339()`, print `sanitize_dispatch_summary`, `ExitCode::SUCCESS`/`from(1)`). Existing arms byte-UNCHANGED.
- `CONTEXT.md` — Task 1 terms + relationships + the scheduler-only / handoff-deferred invariant.

**Regression net (must stay green):** `cargo test --workspace` (baseline captured in Setup — origin/main incl. merged #45–#61, expected **555 passed, 1 ignored**; the "1 ignored" is the pre-existing Docker self-skip). #62 adds NO migration and NO `StateStore` method, so the schema-version-assertion cascade does NOT apply (a deliberate scope choice — D10). The ONLY existing files touched are the additive `lib.rs` mod line + `main.rs` verb (both compile-checked by the full build).

**Pooled-transaction note:** #62 does NOT open transactions itself — every durable write is delegated to the EXISTING `acquire_stage_attempt_lease`/`record_selection`/`touch_last_selected` (each already wraps its own `spawn_blocking` + pooled tx). The `dispatch.rs` planner is PURE/sync; the orchestrator is `async` only to `.await` those primitives + the bounded `gh` call.

**Test-count recipe (inherited):** rtk collapses `cargo test --workspace` to ONE `cargo test: N passed, M ignored` line — use it. Recipe:
```
cargo test --workspace > /tmp/t62.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t62.txt | tail -1; grep '^test result:' /tmp/t62.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }
```
All per-task cumulative counts are relative to the Setup-captured baseline.

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are in `/home/cisco/overmind/.claude/worktrees/issue-62-parallel-dispatch-queue`, branched fresh from `origin/main` (includes merged #45–#61). Do **not** create a branch.

Run: `cargo test --workspace > /tmp/t62.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t62.txt | tail -1; }`
Expected: **555 passed, 1 ignored**. Record the exact number; if it differs use the observed as baseline and note it in the Execution-discovered section.

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Docs only. **Anchor by content.**

- [ ] **Step 1: Add the Phase 2b "Language" terms** — in `CONTEXT.md` `## Language` (after the last existing term, before `## Relationships`), add verbatim:

```markdown
**Dispatch Once**:
The deterministic Phase-2b scheduler entrypoint: enumerate GitHub `ready-for-agent` candidates with bounded API usage (exactly one issue-list call), reconcile each against the master DB, order them (resumable / cooldown-wakeup jobs then new issues FIFO by issue number), run the pure **Account Selector**, and for each eligible candidate atomically acquire a stage-attempt lease + record the **Selection Audit**. It never runs a stage container and never writes a Workpad.
_Avoid_: dispatcher loop, daemon, runner

**Ready Candidate**:
One open GitHub issue carrying the `ready-for-agent` label, enumerated by the bounded candidate source. It is only a *candidate* — the **Candidate Disposition** decides whether it is started, skipped, queued, or has no eligible account.
_Avoid_: ready issue blob, queue item

**Candidate Disposition**:
The closed reason a candidate is excluded from a dispatch round: `active_pr`, `active_job_leased`, `workpad_occupied`, `ambiguous_reconcile`, `dependency_unresolved`, `not_ready_for_agent`. A separate vocabulary from **Reason Code** / **Workpad State**; #62 adds no Workpad state.
_Avoid_: skip code, exclusion blob

**Dispatch Plan**:
The deterministic, ordered result of the pure planner: a list of **Dispatch Action**s (start / skip / no-eligible / queued) plus a **Dispatch Summary**. Pure and total; no GitHub or DB I/O happens inside it.
_Avoid_: schedule blob, plan text

**Dispatch Action**:
One element of a **Dispatch Plan**: `Start` (lease + selection-audit will be written), `Skip{Candidate Disposition}`, `NoEligibleAccount{all_cooldown|blocked}` (selection audit recorded, issue left queued — the pending/blocked Workpad write is a later slice), or `Queued{lane_capacity_exhausted|account_capacity_exhausted}` (no Workpad write).
_Avoid_: action blob, dispatch verdict

**Lane Capacity**:
The pure capacity bound for a dispatch round: the sum of `max_lanes` over enabled workers. Account lease limits are a separate, independent check enforced atomically at lease-acquire time.
_Avoid_: worker pool, slot count

**Dispatch Summary**:
The append-only aggregate of one dispatch round: started / skipped / no-eligible / queued counts + the lane-capacity and in-flight figures. GitHub-facing rendering shows only sanitized alias/group and aggregate counts — never raw account ids or credentials.
_Avoid_: dispatch log, run blob
```

- [ ] **Step 2: Add the Phase 2b "Relationships"** — append to `## Relationships`:

```markdown
- **Dispatch Once** enumerates **Ready Candidate**s with one bounded GitHub call, reconciles each against the master DB via the frozen pure duplicate-dispatch classifier, layers resume / cooldown-wakeup / dependency dimensions into a **Candidate Disposition**, then runs the pure **Account Selector** and produces a deterministic **Dispatch Plan**. Resumable and all-cooldown-wakeup jobs are ordered before brand-new ready issues; new issues are FIFO by issue number.
- A **Dispatch Action** of `Start` causes exactly one atomic lease acquire (stage attempt + active lease + audit in one transaction) followed by a **Selection Audit** record and a last-used stamp; a single job can never hold two overlapping active stage attempts (the atomic acquire rejects a job that is already leased).
- **Lane Capacity** and per-account lease limits are checked separately: the planner stops emitting `Start` once lane capacity for the round is spent (further candidates become `Queued`, with no Workpad write), and the atomic acquire independently enforces each account's `max_concurrent_leases`.
- #62 is strictly additive over Phase 2a / #59 / #60 / #61: the Workpad / Stage Output / Plan Gate / PR Lifecycle / dispatch-guard / account-lease / cooldown / account-selector contracts are byte-unchanged (no new Reason Code / Workpad State / Audit Event Kind / Dispatch Verdict / selector enum); there is no new migration (schema_version stays at 6). Running the stage container is #63; the pending/blocked/all-cooldown Workpad lifecycle is #64.
```

- [ ] **Step 3: Commit**

```bash
git add CONTEXT.md
git commit -m "Issue 62: CONTEXT.md — Phase 2b parallel dispatch queue domain language"
```

(Docs only — do not run cargo test.)

---

## Task 2: `dispatch` module skeleton + closed enums + lib.rs decl

**TDD.** **Files:** Create `crates/master/src/dispatch.rs`; Modify `crates/master/src/lib.rs`.

- [ ] **Step 1: lib.rs decl** — add `pub mod dispatch;` as the line immediately BEFORE `pub mod dispatch_guard;` (anchor by the `pub mod dispatch_guard;` content; `dispatch` sorts before `dispatch_guard`).

- [ ] **Step 2: Create `dispatch.rs` with the macro + 3 closed enums + failing pin test** — copy the `closed_enum!` macro VERBATIM from `crates/master/src/account_selector.rs` (the leading no-serde comment + the `macro_rules! closed_enum { … }` block — open that file and copy bytes-exactly), then:

```rust
//! Phase 2b (#62) deterministic parallel-dispatch scheduler. The
//! `plan_dispatch` core is PURE (no I/O, no sqlite, no tokio, no gh, no
//! time); the `dispatch_once` orchestrator does the bounded GitHub list
//! + DB reads and composes the FROZEN #51/#59/#60/#61 primitives. It
//! never runs a stage container (#63) and never writes a Workpad (#64).
//! Scheduler results are a SEPARATE vocabulary from Workpad ReasonCode /
//! WorkpadState / DispatchVerdict / account_selector enums (#62 adds none).

// <paste the closed_enum! macro + its leading no-serde comment from
//  account_selector.rs VERBATIM here>

closed_enum!(CandidateDisposition {
    ActivePr => "active_pr",
    ActiveJobLeased => "active_job_leased",
    WorkpadOccupied => "workpad_occupied",
    AmbiguousReconcile => "ambiguous_reconcile",
    DependencyUnresolved => "dependency_unresolved",
    NotReadyForAgent => "not_ready_for_agent",
});

closed_enum!(QueuedReason {
    LaneCapacityExhausted => "lane_capacity_exhausted",
    AccountCapacityExhausted => "account_capacity_exhausted",
});

closed_enum!(NoEligibleKind {
    AllCooldown => "all_cooldown",
    Blocked => "blocked",
});

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(CandidateDisposition::ALL.len(), 6);
        assert_eq!(QueuedReason::ALL.len(), 2);
        assert_eq!(NoEligibleKind::ALL.len(), 2);
        for r in CandidateDisposition::ALL { assert_eq!(CandidateDisposition::parse(r.as_str()), Some(*r)); }
        for r in QueuedReason::ALL { assert_eq!(QueuedReason::parse(r.as_str()), Some(*r)); }
        for r in NoEligibleKind::ALL { assert_eq!(NoEligibleKind::parse(r.as_str()), Some(*r)); }
        assert_eq!(CandidateDisposition::parse("nope"), None);
    }
}
```

- [ ] **Step 3: Run** `cargo test -p overmind --lib dispatch_tests 2>&1 | tail -6` → `closed_sets_pinned` PASS.
- [ ] **Step 4: Full workspace** recipe → baseline + 1 = **556 passed, 1 ignored** (report actual).
- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dispatch.rs crates/master/src/lib.rs
git commit -m "Issue 62: dispatch skeleton + CandidateDisposition/QueuedReason/NoEligibleKind closed enums"
```

---

## Task 3: Pure planner data types + `LaneCapacity` + `DispatchVerdictKind`

**TDD.** **Files:** Modify `crates/master/src/dispatch.rs`.

- [ ] **Step 1: Write the failing test** (append to `mod dispatch_tests`):

```rust
#[test]
fn lane_capacity_sums_enabled_workers_only() {
    use overmind::config::{WorkerEntry, WorkerOs};
    let workers = vec![
        WorkerEntry { id: "w1".into(), host: "h".into(), ssh_user: "u".into(), os: WorkerOs::Ubuntu, max_lanes: 2, enabled: true },
        WorkerEntry { id: "w2".into(), host: "h".into(), ssh_user: "u".into(), os: WorkerOs::Ubuntu, max_lanes: 5, enabled: false },
        WorkerEntry { id: "w3".into(), host: "h".into(), ssh_user: "u".into(), os: WorkerOs::Ubuntu, max_lanes: 3, enabled: true },
    ];
    assert_eq!(LaneCapacity::from_workers(&workers).total(), 5); // 2 + 3 (w2 disabled excluded)
}
```
(NOTE: confirm the real `WorkerEntry` field set + the `WorkerOs` variant name by reading `crates/master/src/config.rs` before writing the literal — the explorer reported `WorkerEntry { id, host, ssh_user, os: WorkerOs, max_lanes: u32, enabled: bool }`; if `WorkerOs`'s `Ubuntu` variant differs, use the actual variant. The test must construct REAL `WorkerEntry` values via the public `overmind::config` types — this also proves `dispatch.rs` correctly depends on the frozen `config` module without modifying it.)

- [ ] **Step 2: Run** → fail (`LaneCapacity` undefined).

- [ ] **Step 3: Implement** the data types from D2 + D7 + `LaneCapacity`:

```rust
use crate::account_selector::{AccountPolicy, SelectionAudit};

/// #62-local mirror of the FROZEN `dispatch_guard::DispatchVerdict`
/// (the planner is pure and must not depend on `state::JobRow`). The
/// orchestrator maps the real verdict into this value space; the frozen
/// enum is reused read-only (D7 — NOT a new dispatch_guard variant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchVerdictKind {
    Allow,
    RejectActivePr,
    RejectActiveJob,
    RejectWorkpadOccupied,
    SurfaceAmbiguous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFacts {
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,
    pub stage: String,
    pub pr_number: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateFacts {
    pub issue_number: u64,
    pub verdict: DispatchVerdictKind,
    pub job: Option<JobFacts>,
    pub unresolved_dependency: bool,
    pub job_has_active_lease: bool,
    pub parked_all_cooldown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFacts {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub enabled: bool,
    pub tombstoned: bool,
    pub weight: u32,
    pub max_concurrent_leases: u32,
    pub active_lease_count: u32,
    pub active_cooldown: bool,
    pub last_selected_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchInput {
    pub now: String,
    pub lane_capacity: u32,
    pub in_flight_leases: u32,
    pub candidates: Vec<CandidateFacts>,
    pub accounts: Vec<AccountFacts>,
    pub policy: AccountPolicy,
    pub tiebreak_seed: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchAction {
    Start {
        issue_number: u64, job_id: String, attempt_id: String, stage: String,
        account_id: String, alias: String, group: String, rank: u32,
        audit: SelectionAudit,
    },
    Skip { issue_number: u64, reason: CandidateDisposition },
    NoEligibleAccount {
        issue_number: u64, job_id: String, attempt_id: String, stage: String,
        outcome: NoEligibleKind, audit: SelectionAudit,
    },
    Queued { issue_number: u64, reason: QueuedReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DispatchSummary {
    pub started: u32,
    pub skipped: u32,
    pub no_eligible: u32,
    pub queued: u32,
    pub lane_capacity: u32,
    pub in_flight_before: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchPlan {
    pub actions: Vec<DispatchAction>,
    pub summary: DispatchSummary,
}

pub struct LaneCapacity(u32);
impl LaneCapacity {
    pub fn from_workers(workers: &[crate::config::WorkerEntry]) -> Self {
        LaneCapacity(workers.iter().filter(|w| w.enabled).map(|w| w.max_lanes).sum())
    }
    pub fn total(&self) -> u32 { self.0 }
}
```

- [ ] **Step 4: Run** `cargo test -p overmind --lib dispatch_tests 2>&1 | tail -6` → PASS.
- [ ] **Step 5: Full workspace** recipe (report actual; baseline + 2 = **557 passed, 1 ignored**).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/dispatch.rs
git commit -m "Issue 62: dispatch — planner data types + LaneCapacity + DispatchVerdictKind mirror"
```

---

## Task 4: Pure `plan_dispatch` (exclusion → ordering → selection → capacity)

**TDD.** **Files:** Modify `crates/master/src/dispatch.rs`.

- [ ] **Step 1: Write the failing tests** (append to `mod dispatch_tests`) — cover, with concrete `DispatchInput` literals + exact expected `DispatchPlan`:
  - exclusion: a candidate with `verdict==RejectActivePr` → `Skip{ActivePr}`; `RejectActiveJob` + `job_has_active_lease==true` → `Skip{ActiveJobLeased}`; `RejectWorkpadOccupied` (not parked) → `Skip{WorkpadOccupied}`; `SurfaceAmbiguous` → `Skip{AmbiguousReconcile}`; `Allow` + `unresolved_dependency==true` → `Skip{DependencyUnresolved}`.
  - Tier ordering: a `RejectActiveJob` + NOT active-lease (resumable) candidate with a HIGHER issue_number is ordered BEFORE a brand-new `Allow` candidate with a LOWER issue_number (Tier A precedes Tier B); within a tier, ascending issue_number.
  - cooldown-wakeup: a `RejectWorkpadOccupied` candidate with `parked_all_cooldown==true` AND ≥1 non-cooldown eligible account → Tier A resume (NOT `Skip{WorkpadOccupied}`).
  - selection + capacity: 2 Tier-B candidates, 2 eligible accounts, `lane_capacity=2`, `in_flight_leases=0` → 2 `Start` actions (deterministic account assignment via the #61 selector); same but `lane_capacity=1` → 1 `Start` + 1 `Queued{LaneCapacityExhausted}`; `lane_capacity=0`/`in_flight>=capacity` → all `Queued{LaneCapacityExhausted}`.
  - no-eligible: a Tier-A resumable candidate where every account is `active_cooldown==true` → `NoEligibleAccount{AllCooldown, audit}` (selector returns `NoEligibleAllCooldown`); every account disabled → `NoEligibleAccount{Blocked, audit}`.
  - determinism: call `plan_dispatch` twice on the same input → `assert_eq!` the two plans.
  - summary: counts add up (`started + skipped + no_eligible + queued == candidates.len()`), `lane_capacity`/`in_flight_before` echoed.

- [ ] **Step 2: Run** → fail (`plan_dispatch` undefined).

- [ ] **Step 3: Implement** `pub fn plan_dispatch(input: &DispatchInput) -> DispatchPlan`:
  - Build `selector_candidates: Vec<account_selector::SelectorCandidate>` from `input.accounts` (map `AccountFacts` → `SelectorCandidate`: `auth_health_ok: true` (Framing 2 / #61 Framing-2), `supported_models: vec![]`, the rest 1:1).
  - For each `CandidateFacts`, compute its bucket via D5: match `verdict` + `unresolved_dependency` + `job_has_active_lease` + `parked_all_cooldown` → either an `excluded` `Skip{reason}`, a Tier-A entry, or a Tier-B entry.
  - Sort: Tier A (resumable/wakeup) before Tier B (new); within each tier ascending `issue_number`. Excluded → emitted as `Skip` (in input order; they consume no capacity).
  - Walk the ordered (A then B) non-excluded list: for each, build a `SelectionContext` (`stage`: the resume `job.stage` for Tier A, or the Phase-2a first stage `"plan"` for Tier B new issues — anchor: the workflow's first stage id is `"plan"` per `PHASE_2A_STAGE_IDS`; document the literal; `prior_stage_*`: None in #62 — no cross-stage diversity wiring yet, Framing 1; `policy_name`: `input.policy.name.clone()`; `tiebreak_seed`: `format!("{}:{}", input.tiebreak_seed, issue_number)`), call `account_selector::select_account(&selector_candidates, &input.policy, &ctx)`:
    - `SelectionOutcome::Selected{account_id,alias,group,rank,audit,..}` → if `remaining_lane == 0` → `Queued{LaneCapacityExhausted}` (and mark capacity exhausted so every subsequent eligible candidate is also `Queued{LaneCapacityExhausted}` — do NOT keep selecting once exhausted); else `Start{..}` and decrement remaining.
    - `SelectionOutcome::NoEligibleAllCooldown{audit}` → `NoEligibleAccount{AllCooldown, audit}`.
    - `SelectionOutcome::NoEligibleBlocked{audit,..}` → `NoEligibleAccount{Blocked, audit}`.
  - Assemble `actions` in EXECUTION order: all `Skip`s (input order) MAY be interleaved or grouped — LOCK: emit `Skip`s first (input order), then the ordered Tier-A-then-Tier-B `Start`/`NoEligibleAccount`/`Queued` results, so the action vector is deterministic and the capacity walk order is unambiguous.
  - Fill `DispatchSummary` (count each variant; `lane_capacity = input.lane_capacity`; `in_flight_before = input.in_flight_leases`). Return `DispatchPlan`.
  - PURE: no I/O, no `std::time`, no `HashMap` iteration into output (sort vecs).

- [ ] **Step 4: Run** `cargo test -p overmind --lib dispatch_tests 2>&1 | tail -12` → ALL pass.
- [ ] **Step 5: Full workspace** recipe (report actual).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/dispatch.rs
git commit -m "Issue 62: dispatch — pure plan_dispatch (exclusion/tier-ordering/selection/capacity)"
```

---

## Task 5: `sanitize_dispatch_summary` + `ReadyCandidateSource` trait + fake

**TDD.** **Files:** Modify `crates/master/src/dispatch.rs`.

- [ ] **Step 1: Write the failing tests** (append to `mod dispatch_tests`):
  - `sanitize_dispatch_summary(&DispatchSummary, &[DispatchAction]) -> String` produces a single line with `started=`/`skipped=`/`no_eligible=`/`queued=`/`lane_capacity=` aggregates and the sanitized selected `alias/group` of each `Start` (via `accounts::sanitize_detail`), and contains NO raw `account_id` you plant (e.g. an account_id literal `"acct-secret-7"` in a `Start` action must NOT appear; its sanitized alias MAY). No newline. Deterministic.
  - `FakeReadyCandidateSource` (a `#[cfg(test)]` struct holding a `Vec<u64>`) implements the trait and `list_ready().await` returns those numbers; a second impl returning an error surfaces it.

- [ ] **Step 2: Run** → fail.

- [ ] **Step 3: Implement**:

```rust
#[async_trait::async_trait]
pub trait ReadyCandidateSource: Send + Sync {
    /// Bounded enumeration of open `ready-for-agent` issue numbers
    /// (AC7: exactly one GitHub call per dispatch-once).
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>>;
}

/// Production source: shells `gh` exactly like `workpad.rs::GhWorkpadStore`
/// (the proven pattern). ONE bounded call:
/// `gh issue list --label ready-for-agent --state open --json number
///  --jq '.[].number'` → newline-separated u64s. Anchor the spawn_blocking
/// + Command::new("gh") + stderr/exit handling on workpad.rs's `gh_json`.
pub struct GhReadyCandidateSource { pub repo: String }

pub fn sanitize_dispatch_summary(summary: &DispatchSummary, actions: &[DispatchAction]) -> String {
    // started=.. skipped=.. no_eligible=.. queued=.. lane_capacity=.. in_flight_before=..
    // started:[alias/group,...] — each alias/group via accounts::sanitize_detail; NEVER a raw account_id
    // (mirror account_selector::sanitize_selection_summary's discipline)
}

#[cfg(test)]
pub struct FakeReadyCandidateSource { pub numbers: Vec<u64> }
#[cfg(test)]
#[async_trait::async_trait]
impl ReadyCandidateSource for FakeReadyCandidateSource {
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>> { Ok(self.numbers.clone()) }
}
```
For `GhReadyCandidateSource::list_ready`: read `crates/master/src/workpad.rs` `GhWorkpadStore::gh_json` (≈line 273) and the `from_repo_path` `gh repo view --json nameWithOwner` idiom; replicate the EXACT `tokio::task::spawn_blocking` + `std::process::Command::new("gh")` + non-zero-exit/stderr `anyhow` context shape; argv = `["issue","list","--label","ready-for-agent","--state","open","--json","number","--jq",".[].number"]`; parse stdout lines as `u64` (skip blank lines; a non-numeric line is an `anyhow` error — fail closed). `async_trait` is already a workspace dep (used by `WorkpadStore`).

- [ ] **Step 4: Run** `cargo test -p overmind --lib dispatch_tests 2>&1 | tail -10` → ALL pass.
- [ ] **Step 5: Full workspace** recipe (report actual).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/dispatch.rs
git commit -m "Issue 62: dispatch — sanitize_dispatch_summary + ReadyCandidateSource trait + Gh impl + fake"
```

---

## Task 6: The async `dispatch_once` orchestrator

**TDD via `crates/master/tests/dispatch_lifecycle.rs`.** **Files:** Modify `crates/master/src/dispatch.rs`; Create `crates/master/tests/dispatch_lifecycle.rs`.

- [ ] **Step 1: Write the failing integration tests** (`dispatch_lifecycle.rs`, the #59 `tmp_url()` idiom + the `claim::claim_issue` + `FakeWorkpadStore` fixture — read `crates/master/src/claim.rs` test module + `crates/master/tests/*lifecycle*.rs` for the exact construction):
  - `dispatch_once_starts_parallel_leases`: temp `StateStore`; `sync_accounts` 2 enabled accounts; a `FakeReadyCandidateSource` with `[101, 102]`; NO prior jobs → both are Tier-B new → `dispatch_once` returns a `DispatchSummary` with `started==2`; assert via the store: 2 `account_leases` with `released_at IS NULL`, 2 `stage_attempts`, 2 `account_selections` rows; `count_active_leases` per account reflects the split.
  - `dispatch_once_excludes_active_pr_and_leased`: seed (via `claim_issue` + a direct `acquire_stage_attempt_lease`) one issue whose job has an active lease and one whose JobRow has a `pr_number` → both `Skip` (ActiveJobLeased / ActivePr); a third fresh issue → `Start`.
  - `dispatch_once_all_cooldown_records_audit_no_lease`: 1 ready issue, the only account has an active cooldown (`record_cooldown` far-future) → `NoEligibleAccount{AllCooldown}`; assert an `account_selections` row with `outcome_kind=='all_cooldown'` exists, NO `account_leases` row, and NO Workpad write occurred (the `FakeWorkpadStore` got no `create`/`update` for that issue).
  - `dispatch_once_lane_capacity_queues`: 2 ready issues, 2 accounts, but config workers total `max_lanes==1` → 1 `Start` + 1 `Queued{LaneCapacityExhausted}`; assert exactly 1 active lease.
  - `dispatch_once_bounded_github`: a counting `FakeReadyCandidateSource` asserts `list_ready` is called EXACTLY once per `dispatch_once` (AC7).
  - freeze: assert no migration ran (schema_version still 6 via a raw conn read, the #61 idiom).

- [ ] **Step 2: Run** → fail (`dispatch_once` undefined).

- [ ] **Step 3: Implement** `pub async fn dispatch_once(cfg: &crate::config::MasterConfig, state: &crate::state::StateStore, source: &dyn ReadyCandidateSource, now: &str) -> anyhow::Result<(DispatchPlan, DispatchSummary)>`:
  - `let lane_capacity = LaneCapacity::from_workers(&cfg.workers).total();`
  - `let ready = source.list_ready().await.context("listing ready-for-agent candidates")?;` (the ONE bounded call).
  - Read account facts: `let snaps = state.list_account_snapshots().await?;` then for each snapshot build `AccountFacts` (`active_cooldown = state.active_cooldown_for(&s.account_id, now).await?.is_some()`, `active_lease_count = state.count_active_leases(&s.account_id).await? .max(0) as u32`, the rest from the snapshot).
  - `let in_flight_leases: u32 = snaps.iter().map(...).sum()` — actually compute as `the sum of count_active_leases over all accounts` (already gathered above; sum the per-account `active_lease_count`).
  - For each ready issue: `let existing = state.find_job_by_issue(n as i64).await?;` → `let verdict = match crate::dispatch_guard::classify_dispatch(existing.as_ref()) { DispatchVerdict::Allow => DispatchVerdictKind::Allow, DispatchVerdict::RejectActivePr{..} => DispatchVerdictKind::RejectActivePr, DispatchVerdict::RejectActiveJob{..} => DispatchVerdictKind::RejectActiveJob, DispatchVerdict::RejectWorkpadOccupied{..} => DispatchVerdictKind::RejectWorkpadOccupied, DispatchVerdict::SurfaceAmbiguous{..} => DispatchVerdictKind::SurfaceAmbiguous };` ; `job_has_active_lease` = (existing.map job_id → a count of active leases for that job_id > 0 — use `state::count_active_leases` is per ACCOUNT not per job; instead derive from the existing `account_leases` job-active index: add NO new state method — read it via the existing `find_job_by_issue` + a per-job active-lease check that already exists for the acquire path). **Anchor:** the acquire path checks "job has no active lease" via `SELECT lease_id FROM account_leases WHERE job_id=?1 AND released_at IS NULL LIMIT 1`. There is NO public `StateStore` method exposing that. To avoid adding a `state.rs` method (D10 freeze), derive `job_has_active_lease` conservatively from the FROZEN `classify_dispatch` verdict + JobRow.state: a job in `{planning,executing,verifying}` with NO completed-stage signal is treated as actively leased ONLY if its state indicates an in-progress stage. **LOCKED simplification:** `job_has_active_lease := matches!(jobrow.state.as_str(), "claimed"|"planning"|"executing"|"verifying"|"reviewable") && <the job has an active lease>` — and since #62 must not add a state method, treat `RejectActiveJob` as "resumable" (Tier A) UNLESS the orchestrator can prove an active lease WITHOUT a new state method. The only freeze-safe proof available is: re-use `acquire_stage_attempt_lease`'s own `JobAlreadyLeased` at execution time. Therefore: the PLANNER treats every `RejectActiveJob` (no PR) as Tier-A resumable; the ORCHESTRATOR relies on the atomic `acquire` returning `JobAlreadyLeased` to demote a truly-active job to `Queued{AccountCapacityExhausted}` (D8). Set `CandidateFacts.job_has_active_lease = false` for all candidates in #62 (the field + planner branch exist + are unit-tested for #64/Phase-2c to wire a real per-job lease read; #62's safety comes from the atomic acquire's `JobAlreadyLeased`). **Document this as Execution-locked decision E1 in the plan's Execution-discovered section at implementation time and in a `// #62 D7/E1:` code comment.**
  - `parked_all_cooldown`: read the job's most-recent `account_selections` row — but there is NO public "selection by job" reader except `get_selection(selection_id)`. To stay freeze-safe (no new state method), set `parked_all_cooldown = false` for all candidates in #62 (the planner branch exists + is unit-tested; wiring the real signal is #64, which owns the all-cooldown-pending lifecycle). Document as E1.
  - `policy = account_selector::AccountPolicy::default()` (Framing 2).
  - `let input = DispatchInput{ now: now.into(), lane_capacity, in_flight_leases, candidates, accounts, policy, tiebreak_seed: now.into() };`
  - `let plan = plan_dispatch(&input);`
  - For each `DispatchAction::Start{..}`: `acquire_stage_attempt_lease(&LeaseRequest{ job_id, attempt_id, issue_number: issue as i64, stage, account_id }, now, &expires_at)` (`expires_at`: anchor on existing lease-test `expires_at` convention; if none, `now` parsed + 3600s re-formatted via `overmind::protocol::now_rfc3339`-style — read `protocol.rs` for a duration-add helper; if absent, document a `now`-relative constant and keep it deterministic for tests by accepting `now` as the base). Match `LeaseAcquireOutcome`: `Acquired` → `record_selection(&SelectionRecordInput{… outcome_kind:"selected" …}, &per_account_detail(&audit), now)` then `touch_last_selected(&account_id, now)` (log+continue on their error — D8); `JobAlreadyLeased`/`AccountAtCapacity` → demote to `Queued{AccountCapacityExhausted}`; `AccountUnavailable` → demote to `Skip{AmbiguousReconcile}`.
  - For each `NoEligibleAccount{outcome,audit,..}`: `record_selection(&SelectionRecordInput{… outcome_kind: match outcome {AllCooldown=>"all_cooldown",Blocked=>"blocked"}, no_selection_reason: Some(<the NoSelectionReason as_str from audit or a fixed mapping>), selected_*: None …}, &per_account_detail(&audit), now)`. NO lease, NO Workpad.
  - Recompute the final `DispatchSummary` from the post-execution action list (demotions change counts) and return `(plan_with_post_exec_actions, final_summary)`.
  - Keep the orchestrator's only GitHub call the `source.list_ready()` one (AC7); the only DB writes are the existing `acquire_stage_attempt_lease`/`record_selection`/`touch_last_selected`.

- [ ] **Step 4: Run** the integration tests → pass; full workspace recipe (report actual).
- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dispatch.rs crates/master/tests/dispatch_lifecycle.rs
git commit -m "Issue 62: dispatch — async dispatch_once orchestrator (bounded gh + frozen-primitive composition)"
```

---

## Task 7: `dispatch-once` CLI verb + Phase-2a/#59/#60/#61 freeze assertion

**TDD.** **Files:** Modify `crates/master/src/main.rs`, `crates/master/tests/cli.rs`.

- [ ] **Step 1: Failing CLI test** (`cli.rs`, the #61 `select_account` CLI-test idiom — tmpdir config + a fake `gh` on PATH the slice51 way + seed accounts via `StateStore` + `sync_accounts`): `dispatch-once --repo-path <repo>` over a config with ≥2 accounts and a fake `gh` answering `issue list --label ready-for-agent` with two numbers and `repo view` → prints a sanitized dispatch summary line + exit 0; no raw account_id in stdout. (Mirror `select_account_cli_prints_summary_and_exits_0` for structure; add the fake-`gh` block from `scripts/test/slice51_e2e.sh` lines 57-100 adapted to also answer `issue list`.)

- [ ] **Step 2: Run** → fail (verb missing).

- [ ] **Step 3: Add `DispatchOnce { repo_path: PathBuf }` to `enum Commands`** (clap `#[arg(long, value_name = "PATH", default_value = ".")] repo_path: std::path::PathBuf`, mirroring `ClaimIssue`'s `repo_path`) + the arm `Some(Commands::DispatchOnce { repo_path }) => run_dispatch_once(&cli.config, &repo_path)` + the SYNC `run_dispatch_once` (mirror #61 `run_select_account` EXACTLY: config→`ExitCode::from(2)`; own current-thread runtime `block_on`; `StateStore::open`; build `GhReadyCandidateSource{ repo }` where `repo` is resolved the way `GhWorkpadStore::from_repo_path` resolves `owner/name` from `--repo-path` — reuse that public path if exposed, else `gh repo view --json nameWithOwner` via the same idiom; `now = overmind::protocol::now_rfc3339()`; `dispatch::dispatch_once(&cfg, &state, &source, &now).await`; print `dispatch::sanitize_dispatch_summary(&summary, &plan.actions)`; `ExitCode::SUCCESS`/`from(1)`).

- [ ] **Step 4: Run** CLI test → pass.

- [ ] **Step 5: Phase-2a + #59 + #60 + #61 freeze** — run and CONFIRM EMPTY:
  - `git -C "$(git rev-parse --show-toplevel)" diff --stat origin/main -- crates/master/src/stage.rs crates/master/src/plan_gate.rs crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs crates/master/src/claim.rs crates/master/src/lane.rs`
  - `git -C "$(git rev-parse --show-toplevel)" diff origin/main -- crates/master/src/accounts.rs crates/master/src/token_classifier.rs crates/master/src/account_selector.rs crates/master/src/state.rs crates/master/src/workflow.rs crates/master/src/config.rs`
  BOTH must produce ZERO output (#62 reuses, never modifies them). If anything shows, STOP and report (BLOCKED — an earlier task touched a frozen file).

- [ ] **Step 6:** `cargo fmt --all` + `cargo fmt --all -- --check` clean + `cargo clippy --workspace --all-targets -- -D warnings` zero + full workspace recipe (report actual).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "Issue 62: dispatch-once CLI verb + Phase-2a/#59/#60/#61 freeze assertion"
```

---

## Task 8: Full slice e2e, gates, Self-Review, clean tree (PR controller-gated)

**Files:** Create `scripts/test/slice62_e2e.sh`.

- [ ] **Step 1: Create `scripts/test/slice62_e2e.sh`** — mirror `scripts/test/slice61_e2e.sh` structure EXACTLY (read it: `set -Eeuo pipefail`; `OVERMIND_E2E` gate + self-skip; `mktemp -d` + trap; build `overmind`; `mk_cfg` heredoc; python3/sqlite3 asserts; wall-clock guard; `log/ok/fail`; `[slice62_e2e] ALL OK`). Add the fake-`gh` block (from `scripts/test/slice51_e2e.sh` lines 57-100) extended so `gh issue list --label ready-for-agent --state open --json number --jq .[].number` echoes two issue numbers (e.g. `201` and `202`) and `gh repo view --json nameWithOwner` echoes a slug. **shellcheck-clean (D5): NO `cd X && cmd … || true` — use `git -C "$ROOT"` and pure `pipeline || true`.** Assert: `overmind --config <cfg> dispatch-once --repo-path <repo>` exits 0 and prints a sanitized summary (`started=`/`queued=`); via python3+sqlite3 — 2 `account_leases` (released_at IS NULL) + 2 `stage_attempts` + 2 `account_selections` rows after the run; schema_version still `6`; NO raw account_id/credential in CLI stdout; a second `dispatch-once` is idempotent (the now-leased issues are excluded → `started=0`, no new leases — proves the active-lease exclusion via the atomic acquire's JobAlreadyLeased + the planner). Then the D10 freeze block VERBATIM (the `git -C "$ROOT" diff … origin/main` form from slice61_e2e.sh tail, EXTENDED to also freeze `account_selector.rs state.rs workflow.rs config.rs`): Phase-2a 7 modules empty; `accounts.rs token_classifier.rs account_selector.rs state.rs workflow.rs config.rs` empty. `[slice62_e2e] ALL OK`; self-skip.

- [ ] **Step 2:** `chmod +x` + `OVERMIND_E2E=1 bash scripts/test/slice62_e2e.sh` → `[slice62_e2e] ALL OK`; confirm bare-run self-skip.

- [ ] **Step 3: Gates** — `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` zero; **`shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh` exit 0 (CI runs this — #60 D5; the new slice62_e2e.sh must be SC2015-clean)**; full workspace recipe (report actual + `1 ignored` preserved).

- [ ] **Step 4: Self-Review** — re-read issue #62's 7 ACs vs `git diff --stat origin/main`; AC→task table; placeholder scan (no `TODO`/`unimplemented!`/`todo!`/stray `panic!` in non-test #62 code); type/name consistency across tasks. **In the AC table, explicitly mark: AC5 "fake-runner smoke = the offline `dispatch-once` over a fake `gh` proving parallel lease/dispatch; #62 does NOT run stage containers — that handoff is #63 (Framing 1, documented, not a silent cut)"; AC7 "bounded GitHub = exactly one `gh issue list` per dispatch-once; ambiguous → fail-closed Skip + summary, recovery is #42 (not auto-recovered in #62)"; and note Framings 2 (policy=default) + 3 (unresolved_dependency=false) + 4 (in-flight=total-active-leases) + E1 (job_has_active_lease/parked_all_cooldown=false, atomic-acquire is the active-job safety) so the holistic gate reviewer does not read those ACs as differently scoped.** Report the table + any gap.

- [ ] **Step 5: Clean tree** — `git status --porcelain` empty (after committing the e2e); re-run Setup recipe; confirm cumulative + `1 ignored`; confirm the Phase-2a/#59/#60/#61 freeze still empty; confirm `schema_version` unchanged at 6 (no migration).

- [ ] **Step 6: Commit the e2e**

```bash
git add scripts/test/slice62_e2e.sh
git commit -m "Issue 62: slice62_e2e — offline parallel-dispatch smoke + Phase-2a/#59/#60/#61 non-regression"
```

**STOP after Step 6. Do NOT git push / gh pr create — the controller runs the final holistic review then opens the PR (45–61 controller-gated convention).**

---

## Execution-discovered plan defect

(Executors append any defect found while implementing — symptom, root cause, the plan correction, the plan==code-sync commit. The #45–#61 convention. Note especially: the `closed_enum!` macro is copied from account_selector.rs (no serde) — verify it compiles; the `WorkerEntry`/`WorkerOs` real field set in Task 3 — read config.rs; the `gh_json` spawn_blocking/Command idiom in Task 5 — read workpad.rs ≈line 273; the `classify_dispatch` verbatim `DispatchVerdict` variants in Task 6 — read dispatch_guard.rs and match ALL arms exactly; the `LeaseRequest` field set + `LeaseAcquireOutcome` variants in Task 6/8 — read accounts.rs; the `expires_at` convention in Task 6 — read an existing lease test; **E1: `job_has_active_lease`/`parked_all_cooldown` are forced `false` in #62's orchestrator (no new `state.rs` method allowed — D10 freeze; the atomic `acquire_stage_attempt_lease`'s `JobAlreadyLeased` is the real overlapping-attempt safety, and the all-cooldown-pending wiring is #64) — record the exact code comment + this entry when implementing Task 6**; clippy `-D warnings` + the CI `shellcheck` gate (#60 D5) BOTH run before the PR; the Phase-2a + #59/#60/#61 + state.rs/workflow.rs/config.rs freeze MUST be byte-empty.)

---

## Locked-decision notes for review (for the adversarial plan reviewer)

1. **D1/D10 — #62 adds NO migration and NO `StateStore` method.** Reviewer: confirm the v6 tables (`account_leases`/`stage_attempts`/`account_selections`) genuinely carry everything `dispatch_once` needs via the EXISTING `acquire_stage_attempt_lease`/`record_selection`/`touch_last_selected`/`count_active_leases`/`list_account_snapshots`/`find_job_by_issue`/`active_cooldown_for`, so `state.rs` stays byte-frozen and the schema-version-assertion cascade does NOT apply. Flag if any required read forces a new state method.
2. **D7/E1 — `job_has_active_lease` and `parked_all_cooldown` are forced `false` in #62** (no freeze-safe public reader exists without a new `state.rs` method). The overlapping-attempt safety is delegated to the atomic `acquire_stage_attempt_lease`'s `JobAlreadyLeased` (a truly-active job's planned `Start` is demoted to `Queued{AccountCapacityExhausted}` at execution). Reviewer: confirm this is sound (no double-dispatch possible) and that leaving the planner branches in (unit-tested, unused-in-#62) for #64/Phase-2c is the right call vs adding a state reader (which would break the D10 `state.rs` freeze). This is the single biggest scope risk — scrutinize it.
3. **D8 — atomicity:** the AC "Selection and active lease insert happen atomically" is satisfied by `acquire_stage_attempt_lease` being ONE tx (stage_attempt+lease+audit); the `record_selection` selection-audit row is a SEPARATE tx ordered AFTER a successful acquire (a failed audit write logs + does not roll back the lease). Reviewer: confirm this reading of "atomically" (the lease is authoritative; lease-without-audit reconciliation is Phase-2c) vs requiring a single combined tx (which would require modifying frozen `state.rs` — not allowed).
4. **D6/Framing 4 — `in_flight_leases` = sum of per-account active lease counts** as the lane-occupancy proxy; `lane_capacity = sum(enabled workers.max_lanes)`. Reviewer: confirm this deterministic DB-derived model is acceptable for #62 (no per-worker assignment) and that "checked separately" (planner lane gate vs atomic per-account `max_concurrent_leases`) is correctly modeled.
5. **D5/Framing 3 — `unresolved_dependency` is caller-supplied, false in #62.** Reviewer: confirm leaving the `DependencyUnresolved` disposition + branch present-but-unused (unit-tested) satisfies AC3's "unresolved dependency issues" for #62's scope (no pre-dispatch dependency graph exists in the codebase) and is not a silently-cut AC.
6. **D9/Framing 1 — #62 is scheduler-only; no stage container, no Workpad write.** Reviewer: confirm AC5 ("fake runner smoke proves parallel lease/dispatch") is satisfied by the offline `dispatch-once`-produces-N-leases smoke WITHOUT running containers (the #63 handoff), and AC of "#62 records ... for every started stage attempt" is the lease+stage_attempt+selection-audit trio (not a container run).
7. **D2/D4 — action vector order:** `Skip`s first (input order), then ordered Tier-A-then-Tier-B `Start`/`NoEligibleAccount`/`Queued`. Reviewer: confirm this is unambiguous + deterministic and that the capacity walk (stop emitting `Start` once lane capacity spent; subsequent eligible → `Queued`) is correct and monotonic.
8. **Task 5 — `GhReadyCandidateSource` shells `gh` exactly like `GhWorkpadStore`.** Reviewer: confirm the single `gh issue list … --jq .[].number` call satisfies AC7 "GitHub API usage is bounded on the hot path" and that parse-fail/non-zero-exit fails closed (an error, not a silent empty list).
