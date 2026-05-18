# Issue 62 — Phase 2b / Slice 4: Parallel dispatch queue with dispatch-once smoke Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a deterministic Phase-2b `dispatch-once` scheduler that enumerates GitHub `ready-for-agent` candidates with bounded API usage, reconciles each against the master DB, orders them deterministically (resumable / all-cooldown-wakeup jobs before newer ready issues, new issues FIFO by issue number), runs the pure `account_selector::select_account`, and for each eligible candidate atomically acquires a stage-attempt lease + records the selection audit — WITHOUT running stage containers (that handoff is #63), WITHOUT writing pending/blocked Workpads (that is #64), and WITHOUT changing any Phase-2a / #59 / #60 / #61 contract or any schema/migration.

**Architecture:** One NEW orchestration module `crates/master/src/dispatch.rs` (a PURE deterministic planner `plan_dispatch` over PRE-READ facts + a thin async orchestrator `dispatch_once` that does the bounded GitHub list, reads DB facts, runs the planner, and executes each `Start` action by composing the EXISTING primitives) plus TWO additive read-only `StateStore` methods (`job_has_active_lease`, `latest_selection_for_job` — non-migrating, read-only, no schema change, consistent with how #59/#60/#61 each added `StateStore` methods). A small `ReadyCandidateSource` trait (`gh issue list --label ready-for-agent` impl + a fake) mirrors the proven `WorkpadStore` trait+fake pattern. A `dispatch-once` CLI verb mirrors `select-account`/`claim-issue`. NO migration (`schema_version` stays 6 — the v6 tables already carry leases/stage_attempts/selection-audit); NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`/`DispatchVerdict`/selector-enum; NO modification of any Phase-2a/#59/#60/#61 source or any EXISTING `state.rs` method/migration/table.

**Tech Stack:** Rust 2021, tokio (`spawn_blocking` is inside the state primitives — `dispatch.rs`'s planner core is PURE/sync, the orchestrator is async only to `.await` the existing async primitives + the bounded `gh` call), the `gh` CLI shelled exactly like `workpad.rs::GhWorkpadStore::gh_json` (one bounded `gh issue list` per dispatch-once — AC7), `chrono` (already a dep — `expires_at` math, the `claim.rs:45` `to_rfc3339_opts(SecondsFormat::Millis,true)` idiom), `serde`/`serde_yml` (config only — no new config), `anyhow::Result`, the #59 `state::{acquire_stage_attempt_lease, count_active_leases, list_account_snapshots, find_job_by_issue, claim_job}`, the #60 `state::active_cooldown_for` + `token_classifier::bounded_master_detail`, the #61 `account_selector::{select_account, SelectorCandidate, SelectionContext, AccountPolicy, SelectionOutcome, SelectionAudit, SelectionRecordInput, per_account_detail, sanitize_selection_summary}` + `state::{record_selection, touch_last_selected}`, the frozen pure `dispatch_guard::classify_dispatch`, the frozen public const `workflow::PHASE_2A_STAGE_IDS`, `overmind::protocol::now_rfc3339()`. **No new workspace dependency.** Slice e2e offline + deterministic + shellcheck-clean (the #60 D5 CI lesson — Task 9 runs `shellcheck`).

**Issue:** [#62 — Phase 2b / Slice 4: Parallel dispatch queue with dispatch-once smoke](https://github.com/Ciscodefran/overmind/issues/62) (Parent: #41; Blocked-by #61 (merged) — builds on the #59 lease substrate + #60 cooldown eligibility + #61 selector/selection-audit and preserves them byte-for-byte). Type AFK — Phase 2b slice. **Closes #62.**

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Dispatch Once", "Ready Candidate", "Candidate Disposition", "Dispatch Plan", "Dispatch Action", "Lane Capacity", "Dispatch Summary" (+ relationships + the scheduler-only / handoff-deferred invariant).

---

## HITL-significant decisions (read before implementing)

Controller-locked D1–D10, restated verbatim-faithfully — the contract the adversarial reviewer checks against. Divergence found during execution is recorded in "Execution-discovered plan defect", not silently changed. Concerns flagged in "Locked-decision notes", NOT silently re-decided. The executor reads THIS section.

### D1 — Module placement: NEW `crates/master/src/dispatch.rs` + TWO additive read-only `StateStore` methods

Mirrors #59 D1 / #60 D1 / #61 D1. **NEW `crates/master/src/dispatch.rs`** holds (a) a PURE planner `plan_dispatch` (NO I/O, no sqlite, no tokio, no `gh`, no time) over PRE-READ facts + the closed scheduler enums + the pure `LaneCapacity` math + the pure `sanitize_dispatch_summary`; (b) the `ReadyCandidateSource` trait + `GhReadyCandidateSource` (the ONLY `gh`-shelling code, mirroring `workpad.rs::GhWorkpadStore`) + `#[cfg(test)] FakeReadyCandidateSource`; (c) the async `dispatch_once` orchestrator. `pub mod dispatch;` is added to `crates/master/src/lib.rs` immediately BEFORE `pub mod dispatch_guard;` (`dispatch` < `dispatch_guard` lexicographically — anchor by the `pub mod dispatch_guard;` content, NOT line number). #62 ALSO adds exactly TWO **additive, read-only, non-migrating** `StateStore` methods to `state.rs` (`job_has_active_lease`, `latest_selection_for_job` — D7); this is the established slice pattern (#59 added `acquire_stage_attempt_lease`/…, #60 added `active_cooldown_for`/…, #61 added `record_selection`/…). NO EXISTING `state.rs` method/migration/table is modified; `schema_version` is UNCHANGED at 6 (NO migration). It depends only on the EXISTING public APIs of `crate::{dispatch_guard, account_selector, state, accounts, token_classifier, config, protocol, workflow}` (one-way; no cycle; all those modules except the two additive `state.rs` reader methods are byte-UNCHANGED). NO Phase-2a/#59/#60/#61 source file is modified except: the additive `lib.rs` mod line, the additive `main.rs` verb, and the TWO additive `state.rs` reader methods.

### D2 — The pure planner (AC1, AC3, AC4)

```rust
pub fn plan_dispatch(input: &DispatchInput) -> DispatchPlan
```

`DispatchInput` carries PRE-READ facts the orchestrator assembled (the orchestrator did all I/O; the planner is pure + deterministic + total):

```rust
pub struct DispatchInput {
    pub now: String,                       // overmind::protocol::now_rfc3339()
    pub lane_capacity: u32,                // pure LaneCapacity::from_workers(&cfg.workers).total() result
    pub in_flight_leases: u32,             // sum of per-account active lease counts (the lane occupancy proxy — Framing 4)
    pub candidates: Vec<CandidateFacts>,   // one per ready-for-agent issue (orchestrator-assembled)
    pub accounts: Vec<AccountFacts>,       // one per account snapshot (orchestrator-assembled, incl. per-account active_cooldown + active_lease_count + last_selected_at)
    pub policy: account_selector::AccountPolicy, // AccountPolicy::default() in #62 (Framing 2)
    pub tiebreak_seed: String,             // deterministic seed (the now string) so weighted-LRU ties are reproducible
}

pub struct JobFacts {                      // a flattened, PRE-READ projection of state::JobRow (the planner never touches the DB)
    pub job_id: String,
    pub attempt_id: String,
    pub state: String,                     // JobRow.state
    pub stage: String,                     // JobRow.stage (the stage a resume leases)
    pub pr_number: Option<String>,         // JobRow.pr_number (active-PR signal)
}

pub struct CandidateFacts {
    pub issue_number: u64,
    pub verdict: DispatchVerdictKind,      // the orchestrator-computed result of the FROZEN classify_dispatch (D7)
    pub job: Option<JobFacts>,             // None = never claimed (a brand-new ready issue)
    pub unresolved_dependency: bool,       // caller-supplied; false in #62 (Framing 3)
    pub job_has_active_lease: bool,        // REAL: orchestrator read via the new state::job_has_active_lease (D7)
    pub parked_all_cooldown: bool,         // REAL: orchestrator read via the new state::latest_selection_for_job (D7)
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
    pub actions: Vec<DispatchAction>,      // Skips first (input order), then ordered Tier-A-then-Tier-B Start/NoEligible/Queued (D4)
    pub summary: DispatchSummary,
}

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

pub struct DispatchSummary {
    pub started: u32, pub skipped: u32, pub no_eligible: u32, pub queued: u32,
    pub lane_capacity: u32, pub in_flight_before: u32,
}                                          // #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
```

`DispatchSummary` aggregate; `sanitize_dispatch_summary` renders the GitHub-safe one-liner (alias/group only, never raw account_id/credential — the #61 D8 `accounts::sanitize_detail` chokepoint reuse). The planner is TOTAL and DETERMINISTIC (no RNG, no time read, no map-iteration order in output; ties broken by issue_number then the #61 selector's own deterministic tiebreak).

### D3 — Closed scheduler enums (AC3; the new vocabulary is SEPARATE from the frozen sets)

In `dispatch.rs`, each via the `closed_enum!` macro copied VERBATIM from `account_selector.rs` (which copied it from `token_classifier.rs`; NO serde derive; `as_str()` is the wire vocabulary; `pub const ALL` + an `ALL.len()` pin test):

- `CandidateDisposition` (why a candidate was Skipped): `ActivePr`, `ActiveJobLeased`, `WorkpadOccupied`, `AmbiguousReconcile`, `DependencyUnresolved`, `NotReadyForAgent`.
- `QueuedReason` (eligible but deferred this round): `LaneCapacityExhausted`, `AccountCapacityExhausted`.
- `NoEligibleKind` (selector returned no account — maps the #61 no-eligible variants): `AllCooldown`, `Blocked`.

NO new `dispatch_guard::DispatchVerdict` variant, NO new `account_selector` enum, NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`. These three enums live ONLY in `dispatch.rs` (the SEPARATE #62 scheduler vocabulary — the #61 D9 discipline).

### D4 — Deterministic ordering: resume / all-cooldown-wakeup before new FIFO (AC1, AC4)

`plan_dispatch` orders the non-excluded candidates deterministically in TWO tiers, then walks them spending capacity:

1. **Tier A — resumable / all-cooldown-wakeup jobs**: a `CandidateFacts` with `job: Some`, NOT excluded, AND `job_has_active_lease == false` (a job that exists and is NOT currently leased — safe to lease its current stage). This includes: a `RejectActiveJob{state}` job with no active lease (a stage finished, the next attempt not yet leased), AND a `RejectWorkpadOccupied` job that is `parked_all_cooldown == true` with ≥1 now-non-cooldown eligible account (the all-cooldown-wakeup — "Resume existing jobs and all-cooldown wakeups before starting newer ready issues", issue #62 design decision, verbatim). Within Tier A, order by `issue_number` ascending (older issue first — the deterministic age proxy → AC4 "Resumable older jobs are preferred over newer ready issues").
2. **Tier B — brand-new ready issues** (`job: None`, `verdict == Allow`, ready-for-agent, deps resolved): ordered by `issue_number` ascending (the Phase-2b FIFO — "New issue FIFO uses issue age/number for Phase 2b; label-added time can wait for a future DB-backed queue", issue #62 design decision, verbatim).

Excluded candidates (active PR / active-leased job / Workpad-occupied / ambiguous / unresolved dependency / not-ready) become `Skip{reason: CandidateDisposition}` and consume no capacity. Tier A (all entries) is fully ordered before Tier B (all entries); the capacity walk therefore *prefers* every resumable job over every brand-new issue (AC4). Eligibility/ordering is TOTAL and DETERMINISTIC.

### D5 — Exclusion + the resume/dependency/cooldown layering (AC3)

Per candidate, `plan_dispatch` decides a bucket from the pre-computed `verdict` (the orchestrator already called the FROZEN pure `dispatch_guard::classify_dispatch` — D7) + the REAL `job_has_active_lease`/`parked_all_cooldown`/`unresolved_dependency` facts:

- `verdict == RejectActivePr` → `Skip{ActivePr}`.
- `verdict == RejectActiveJob`: if `job_has_active_lease == true` → `Skip{ActiveJobLeased}` (the job is genuinely mid-stage — excluded PRE-selection; AC3 "exclude active jobs"); else → **Tier A resume** (a job between stages, safe to lease its current `stage`).
- `verdict == RejectWorkpadOccupied` (Workpad state ∈ {pending,blocked,pr_opened}): if `parked_all_cooldown == true` AND ≥1 account is not on cooldown → **Tier A all-cooldown-wakeup** (re-attempt — #62 RESUMES it; it does NOT write/clear the Workpad — the pending-Workpad lifecycle is #64); else → `Skip{WorkpadOccupied}`.
- `verdict == SurfaceAmbiguous` (failed/unknown) → `Skip{AmbiguousReconcile}` (AC7 fail-closed: an ambiguous prior attempt is NOT dispatched; it surfaces in the summary for reconciliation — #62 does not auto-recover; recovery is Phase-2c/#42).
- `verdict == Allow` (no prior row): if `unresolved_dependency == true` → `Skip{DependencyUnresolved}`; else → **Tier B new**.
- A defensively-unreachable case (a gh-listed candidate whose job shows it is not ready) → `Skip{NotReadyForAgent}` (kept for totality; the gh list is the readiness source so this is unreachable in #62 — unit-tested for totality only).

`unresolved_dependency`: Phase 2a/2b has NO pre-dispatch GitHub issue-dependency graph (the explorer confirmed `plan_gate.rs` only checks stage-output `blocks_current_job`/`FollowUpKind::Blocking`, which is post-claim). #62's `CandidateFacts.unresolved_dependency` is a CALLER-SUPPLIED flag (Framing 3) — the orchestrator sets it `false` for all gh-listed candidates. The `DependencyUnresolved` disposition + planner branch EXIST and are unit-tested (so a later slice / Phase-2c can wire the real signal without touching the planner); #62 does not synthesize the signal. Flagged concern 3.

### D6 — Capacity: pure LaneCapacity, checked SEPARATELY from account leases; queue-not-spam (AC1, design decisions)

`LaneCapacity::from_workers(&[WorkerEntry]) -> Self` is pure: `total = sum(w.max_lanes for w in workers if w.enabled)`. The planner walks the deterministically-ordered (Tier A then Tier B) non-excluded candidates spending capacity:

- `remaining_lane` starts at `lane_capacity.saturating_sub(in_flight_leases)`; a per-walk `started_this_round` counter decrements it.
- For each ordered candidate: run the #61 `select_account`. If `Selected{..}`: if `remaining_lane == 0` → `Queued{LaneCapacityExhausted}` AND set a `capacity_exhausted` flag so EVERY subsequent eligible candidate this round is also `Queued{LaneCapacityExhausted}` (capacity is monotonic — do NOT keep selecting). Else emit `Start{..}` and `remaining_lane -= 1`.
- Account lease limits are checked SEPARATELY and authoritatively by `acquire_stage_attempt_lease` at execution time (`AccountAtCapacity{max}` / `JobAlreadyLeased`); the planner's `select_account` already excludes `LeaseCapacitySaturated` accounts via the #61 hard filter using `AccountFacts.active_lease_count >= max_concurrent_leases`. "Account lease limits and worker/lane capacity are checked separately" — verbatim issue design decision. The capacity walk ALSO decrements the SELECTED account's working `active_lease_count` intra-round on each emitted `Start`, so a subsequent same-round candidate sees that account `LeaseCapacitySaturated` (the #61 hard filter) — this makes multi-account parallel dispatch fully utilize eligible account slots DETERMINISTICALLY (AC1/AC2); the static pre-round snapshot alone would let two same-round candidates re-pick one account and under-utilize.
- `select_account` → `NoEligibleAllCooldown` / `NoEligibleBlocked` → `NoEligibleAccount{outcome}` — #62 records the selection audit (AC6 for the decision) and leaves the issue queued for a later round; **#62 writes NO pending/blocked Workpad** (the #61 D9 deferral resolved at D9; the "leave candidates queued rather than spam Workpad pending updates" design decision, verbatim).

### D7 — The frozen `classify_dispatch` bridge + the TWO additive read-only state methods (AC3, AC4, AC7)

`dispatch_guard::classify_dispatch(existing: Option<&JobRow>) -> DispatchVerdict` is FROZEN and PURE; #62 calls it WITHOUT modifying it. The orchestrator reads the real `state::JobRow` via the EXISTING `state::find_job_by_issue(issue as i64)` and maps the verdict into a #62-local mirror so the pure planner does not depend on `state::JobRow`:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchVerdictKind { Allow, RejectActivePr, RejectActiveJob, RejectWorkpadOccupied, SurfaceAmbiguous }
// orchestrator: match crate::dispatch_guard::classify_dispatch(existing.as_ref()) {
//   DispatchVerdict::Allow => DispatchVerdictKind::Allow,
//   DispatchVerdict::RejectActivePr{..} => DispatchVerdictKind::RejectActivePr,
//   DispatchVerdict::RejectActiveJob{..} => DispatchVerdictKind::RejectActiveJob,
//   DispatchVerdict::RejectWorkpadOccupied{..} => DispatchVerdictKind::RejectWorkpadOccupied,
//   DispatchVerdict::SurfaceAmbiguous{..} => DispatchVerdictKind::SurfaceAmbiguous, }
```
(`DispatchVerdictKind` is a #62-local plain enum — NOT a `dispatch_guard` modification. All FIVE real `DispatchVerdict` variants — verified `dispatch_guard.rs` `Allow`/`RejectActivePr{number,url}`/`RejectActiveJob{state}`/`RejectWorkpadOccupied{state}`/`SurfaceAmbiguous{state}` — are covered 1:1; the `{..}` arms ignore the payload fields.)

`job_has_active_lease` is computed by a NEW **additive, read-only, non-migrating** `StateStore` method (D1/D10 — this is the established slice pattern, NOT a freeze violation; it adds NO table/column/migration and modifies NO existing method):

```rust
/// #62 (Slice 4): does `job_id` currently hold an active (unreleased)
/// account lease? Read-only; the exact predicate the acquire tx's
/// "job has no other active lease" check uses (state.rs ~line 933).
pub async fn job_has_active_lease(&self, job_id: &str) -> Result<bool> {
    // spawn_blocking; pool.lock; conn.query_row(
    //   "SELECT lease_id FROM account_leases WHERE job_id=?1 AND released_at IS NULL LIMIT 1",
    //   [job_id], |r| r.get::<_,String>(0)).optional()?.is_some()
}
```

`parked_all_cooldown` is computed by a NEW **additive, read-only, non-migrating** `StateStore` method returning the job's most-recent `account_selections` row:

```rust
/// #62 (Slice 4): the most-recent account_selections row for `job_id`
/// (read-only). The orchestrator sets `parked_all_cooldown` =
/// row.map(|r| r.outcome_kind == "all_cooldown").unwrap_or(false).
pub async fn latest_selection_for_job(&self, job_id: &str) -> Result<Option<SelectionRow>> {
    // spawn_blocking; pool.lock; conn.query_row(
    //   "SELECT <the 16 SelectionRow columns> FROM account_selections
    //    WHERE job_id=?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
    //   [job_id], <the existing get_selection row decoder>).optional()
    // Reuse the EXACT SelectionRow column list + decoder get_selection already uses
    // (anchor on state::get_selection — same SelectionRow type, only the WHERE/ORDER differ).
}
```

Both wrap EXISTING v6 tables with the EXISTING `spawn_blocking`/`pool.lock().expect(...)`/`.optional()`/`.context(...)` idiom; neither opens a write tx, adds a table/column, or touches a migration. `SelectionRow` is the EXISTING #61 type (state.rs). The orchestrator fills `CandidateFacts.job_has_active_lease`/`parked_all_cooldown` from these reads; the planner stays pure.

### D8 — Atomic start: pure select → atomic acquire → selection audit (AC2, AC6; "Selection and active lease insert happen atomically")

For each `DispatchAction::Start`, the orchestrator executes, IN THIS ORDER:

1. `account_selector::select_account` was ALREADY run in the planner (pure) and produced the `Selected{account_id, alias, group, rank, audit}` carried in the `Start`. (No re-selection — the plan is authoritative for determinism.)
2. Compute `expires_at` from the passed-in `now` (DETERMINISTIC, Millis RFC3339 — the #60 lexical-compare contract): `let base = chrono::DateTime::parse_from_rfc3339(now).context("parse now for expires_at")?; let expires_at = (base + chrono::Duration::seconds(3600)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);` (chrono is a workspace dep; this mirrors the `claim.rs:45` `to_rfc3339_opts(SecondsFormat::Millis,true)` idiom; the 3600s lease TTL is a #62 constant `const LEASE_TTL_SECS: i64 = 3600;` — document it; deterministic because derived from `now`, so `slice62_e2e.sh`/integration tests are reproducible).
3. `state::acquire_stage_attempt_lease(&LeaseRequest{ job_id, attempt_id, issue_number: issue as i64, stage, account_id }, now, &expires_at)` — ONE atomic tx inserting `stage_attempts` + active `account_leases` + the `lease_acquired` `account_audit_events` row OR rolling back all three. This IS "selection and active lease insert happen atomically" (the selection is the pure decision; the durable lease+stage_attempt+audit is the single tx) AND "a single job cannot have overlapping active stage attempts" (`acquire` returns `JobAlreadyLeased` when the job already has an unreleased lease — verified state.rs:933, keyed on `job_id`).
4. Match `LeaseAcquireOutcome` (verified variants: `Acquired(AcquiredLease)` / `AccountUnavailable{account_id,reason}` / `JobAlreadyLeased{existing_lease_id}` / `AccountAtCapacity{account_id,max}`):
   - `Acquired(_)` → `state::record_selection(&SelectionRecordInput{ job_id, attempt_id, stage, policy_name, eligible_count, excluded_count, selected_account_id: Some(account_id), selected_alias: Some(alias), selected_group: Some(group), selected_rank: Some(rank), diversity_outcome: audit.diversity_outcome.as_str().to_string(), outcome_kind: "selected".to_string(), no_selection_reason: None }, &account_selector::per_account_detail(&audit), now)` then `state::touch_last_selected(&account_id, now)` ("Last-used is updated at lease start/selection time" — the #61 D5 contract #61 left for #62). A `record_selection`/`touch_last_selected` error AFTER a successful acquire is logged and the action is reported as `started` with an audit-incomplete note — it does NOT roll back the lease (the lease is the authoritative "started" record; lease-without-audit reconciliation is Phase-2c/#42, NOT #62). Flagged concern 1.
   - `JobAlreadyLeased{..}` or `AccountAtCapacity{..}` → demote to `Queued{AccountCapacityExhausted}` (a benign race lost; not started; no Workpad write).
   - `AccountUnavailable{..}` → demote to `Skip{AmbiguousReconcile}` (the account vanished/disabled between snapshot and acquire — fail closed, surface for reconciliation, do not retry-loop in #62).
5. For each `NoEligibleAccount{outcome,audit,..}`: `state::record_selection(&SelectionRecordInput{ … selected_*: None, diversity_outcome: audit.diversity_outcome.as_str().to_string(), outcome_kind: match outcome { NoEligibleKind::AllCooldown => "all_cooldown", NoEligibleKind::Blocked => "blocked" }.to_string(), no_selection_reason: match outcome { NoEligibleKind::AllCooldown => None, NoEligibleKind::Blocked => Some(<the NoSelectionReason as_str>) } }, &account_selector::per_account_detail(&audit), now)`. **`no_selection_reason` is `None` for AllCooldown** (the `SelectionOutcome::NoEligibleAllCooldown{audit}` variant has NO `reason` field — verified `account_selector.rs`; mirrors the frozen `run_select_account` main.rs handler exactly) and `Some(reason.as_str())` for Blocked (carried from `SelectionOutcome::NoEligibleBlocked{reason,audit}` — the planner must thread the `NoSelectionReason` into the `NoEligibleAccount` action for the Blocked case: add a `no_selection_reason: Option<String>` field to the `NoEligibleAccount` variant, set `Some(reason.as_str().to_string())` for Blocked and `None` for AllCooldown when the planner constructs it). NO lease, NO Workpad.

GitHub usage on the hot path (AC7): EXACTLY ONE `gh issue list -R <repo> --label ready-for-agent --state open --json number --jq '.[].number'` per `dispatch-once`. Exclusion (`classify_dispatch`) reads ONLY the master DB `JobRow` (Workpad state is mirrored in `JobRow.state`/`pr_number` — NO per-candidate GitHub call). NO Workpad read/write anywhere in #62's hot path. Ambiguous DB conflicts (`SurfaceAmbiguous`, `AccountUnavailable`) fail closed (Skip + summary, no auto-recover).

### D9 — Scheduler results SEPARATE from Workpad; no-eligible mapping returned typed, not written (AC6 of #62, carrying the #61 D9 deferral)

`DispatchPlan`/`DispatchAction`/the three #62 enums are a distinct type tree. #62 is NEVER a `crate::stage::ReasonCode`, NEVER a `WorkpadState`, NEVER an `AuditEventKind`, NEVER a `dispatch_guard::DispatchVerdict` extension, NEVER an `account_selector` enum extension (all those closed sets byte-UNCHANGED — the #46–#61 discipline). The #61 D9 deferral ("the ACTUAL Workpad pending/blocked WRITE is #62/#64") is RESOLVED HERE as: **#62 records the selection audit row for the no-eligible decision and leaves the issue queued; the Workpad pending/blocked WRITE remains #64** (the all-cooldown-pending slice). #62 writes NO Workpad. The `dispatch-once` summary is the only operator-facing surface and goes through `sanitize_dispatch_summary` (alias/group + aggregate counts only; reuses `accounts::sanitize_detail`; NEVER a raw account_id/credential — the #61 D8 chokepoint discipline).

### D10 — Phase-2a + #59 + #60 + #61 freeze (roll-up)

`stage.rs`/`plan_gate.rs`/`pr_lifecycle.rs`/`dispatch_guard.rs`/`workpad.rs`/`claim.rs`/`lane.rs` are byte-UNCHANGED (proven by `git -C "$ROOT" diff origin/main -- …` = empty). #59 `accounts.rs`, #60 `token_classifier.rs`, #61 `account_selector.rs`, `workflow.rs`, `config.rs` are byte-UNCHANGED (their public APIs are reused, never modified). `state.rs` is changed ONLY by the TWO additive read-only methods `job_has_active_lease`/`latest_selection_for_job` + their `#[cfg(test)]` unit tests — NO migration (`schema_version` UNCHANGED at **6**), NO new/changed table/column, NO modification of any EXISTING `state.rs` method or the `MIGRATIONS` array (the freeze assertion for `state.rs` is: `schema_version` stays 6 AND the `git diff origin/main -- crates/master/src/state.rs` contains ONLY the two additive methods + their tests — NO hunk inside any existing fn / the `MIGRATIONS` array / a migration test). The ONLY other changes: NEW `crates/master/src/dispatch.rs`; the additive `pub mod dispatch;` line in `lib.rs`; the additive `DispatchOnce` verb + `run_dispatch_once` in `main.rs`; NEW `crates/master/tests/dispatch_lifecycle.rs`; NEW `scripts/test/slice62_e2e.sh`; CONTEXT.md terms. NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`/`DispatchVerdict`/selector enum.

### HITL framings (stated explicitly, NOT silently re-decided)

**Framing 1 — `dispatch-once` is the SCHEDULER only; it does NOT run stage containers.** AC1–AC7 build + test the deterministic scheduling decision + the durable lease/stage_attempt/selection-audit records. #62 does NOT invoke `lane::run_lane`/`plan_gate::run_plan_stage`/any container/provider. "Resume" in #62 = ordering a prior non-leased job's issue ahead of brand-new issues AND acquiring a fresh stage-attempt lease for the job's current `stage`; the actual stage RUN with evidence + account reroute is **#63**. (A resumable job's `Start` re-leases its current stage — there is no resume-evidence logic in #62; that is #63. This is honest scope, not a silent cut: AC4 "resumable older preferred over newer" is satisfied as "every non-leased prior job is ordered Tier-A, ahead of every Tier-B new issue, and gets a stage-attempt lease before new issues consume capacity".) Flagged concern 1.

**Framing 2 — the account policy is `AccountPolicy::default()` (permissive) in #62.** #62's `dispatch-once` has no per-issue workflow manifest in hand at scheduling time (the manifest is loaded inside `claim_issue`/`run_lane`, Phase-2a, frozen). #62 uses `account_selector::AccountPolicy::default()` (fully permissive — the #61 AC7 semantics). Per-issue `WorkflowAccountPolicy`-at-dispatch is deferred (a later slice). The `policy` field + the `to_selector_policy()` seam EXIST; #62 passes `default()`. Flagged concern 2.

**Framing 3 — `unresolved_dependency` is a caller-supplied flag, false in #62.** Phase 2a/2b has no pre-dispatch GitHub issue-dependency graph (only post-claim stage-output `blocks_current_job`). #62's `CandidateFacts.unresolved_dependency` is a caller input; the orchestrator sets it `false` for all gh-listed candidates. The `DependencyUnresolved` disposition + planner branch EXIST and are unit-tested; #62 does not synthesize the signal (a real pre-dispatch dependency resolver is Phase-2c). Flagged concern 3.

**Framing 4 — "in-flight lane" proxy = total active leases.** Phase 2a has no per-worker lane runner (the daemon is a stub; lanes run synchronously via CLI). #62 approximates lane occupancy as the total count of active (unreleased) `account_leases` across all accounts (each active stage attempt holds exactly one lease). `lane_capacity = sum(enabled workers' max_lanes)`. Deterministic, DB-derived; a richer per-worker assignment is Phase-2c. Flagged concern 4.

### Non-goals / scope boundary (freeze)

- #62 does NOT run stage containers / invoke `lane::run_lane`/providers (that handoff is **#63**).
- #62 does NOT write or clear any Workpad (pending/blocked/all-cooldown Workpad lifecycle is **#64**; #61 D9 deferral resolved as "record audit + leave queued, no Workpad write").
- #62 does NOT add a migration (`schema_version` stays **6**) and adds NO new table/column and modifies NO EXISTING `state.rs` method — only TWO additive read-only methods.
- #62 does NOT implement a daemon dispatch loop (it is the testable `dispatch-once` verb; "A daemon loop can later call the same path" — verbatim issue).
- #62 does NOT implement issue-dependency resolution (Framing 3) nor per-issue workflow-policy-at-dispatch (Framing 2) nor stale-lease/orphan recovery (Phase-2c/#42 — ambiguous fails closed).
- #62 introduces NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`/`DispatchVerdict`/`account_selector` enum; the only closed-set additions are the THREE new `dispatch` enums.

This contract is frozen for the slice.

---

## File map

**Create:**
- `crates/master/src/dispatch.rs` — the `closed_enum!` macro (copy VERBATIM from `account_selector.rs`) + `CandidateDisposition`/`QueuedReason`/`NoEligibleKind` + `DispatchVerdictKind` + `CandidateFacts`/`JobFacts`/`AccountFacts`/`DispatchInput`/`DispatchAction`/`DispatchPlan`/`DispatchSummary`; the pure `LaneCapacity::from_workers` + `plan_dispatch` + `sanitize_dispatch_summary`; the `ReadyCandidateSource` trait + `GhReadyCandidateSource` (the ONLY gh-shelling, mirroring `workpad.rs::GhWorkpadStore::gh_json`) + `#[cfg(test)] FakeReadyCandidateSource`; the async `dispatch_once`; `#[cfg(test)] mod dispatch_tests` (exhaustive, no I/O, deterministic for the planner).
- `crates/master/tests/dispatch_lifecycle.rs` — integration over a real temp `StateStore` (the proven `jobs_state.rs` idiom: `tmp_url()` + `StateStore::open` + `store.claim_job(&JobRow{..})` + `store.sync_accounts(&[AccountSnapshotInput..], AuditActorKind::Master, ts)` + a direct `acquire_stage_attempt_lease` for the "already-leased" case — **NOT** `claim::claim_issue`/`FakeWorkpadStore`, which are `#[cfg(test)]`-gated and invisible to `tests/`). Covers parallel leases, Tier-A-before-Tier-B (a prior non-leased job on a LOWER issue beats a brand-new HIGHER issue under capacity 1 — the real AC4 demonstration through the orchestrator), exclusion of an active-leased / active-PR / Workpad-occupied job, all-cooldown → `NoEligibleAccount` (audit row, NO lease, NO Workpad), lane-capacity-exhausted → `Queued`, bounded-gh (the fake source's `list_ready` called exactly once), and the no-migration freeze (schema_version still 6 via raw conn).
- `scripts/test/slice62_e2e.sh` — opt-in (`OVERMIND_E2E=1`) offline deterministic smoke (the #61 idiom; **shellcheck-clean — D5: no `cd X && cmd … || true`; use `git -C`/`pipeline || true`**): a fake `gh` (the slice51 idiom) answering `issue list -R … --label ready-for-agent` with ≥2 numbers + `repo view`; a config with ≥2 accounts + workers totalling ≥2 lanes; `overmind dispatch-once`; assert N `account_leases`+`stage_attempts`+`account_selections` rows, NO raw account_id/credential in stdout, a 2nd dispatch-once is idempotent (now-leased issues excluded via `job_has_active_lease`→`Skip{ActiveJobLeased}`), schema_version still 6, the freeze diffs empty; `[slice62_e2e] ALL OK`; self-skip.

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod dispatch;` immediately BEFORE `pub mod dispatch_guard;` (anchor by content).
- `crates/master/src/state.rs` — add ONLY the TWO additive read-only methods `job_has_active_lease`/`latest_selection_for_job` (D7) + their `#[cfg(test)]` unit tests. NO migration, NO existing method/table/migration touched.
- `crates/master/src/main.rs` — add `DispatchOnce { repo_path: PathBuf }` verb + arm + SYNC `run_dispatch_once` (mirror #61 `run_select_account`). Existing arms byte-UNCHANGED.
- `CONTEXT.md` — Task 1 terms + relationships + the scheduler-only / handoff-deferred invariant.

**Regression net (must stay green):** `cargo test --workspace --no-fail-fast` (the `--no-fail-fast` is REQUIRED — `crates/master/tests/heartbeat_db.rs::run_reaper_ticks_at_configured_interval` is a PRE-EXISTING load-sensitive timing flake that intermittently fails under full parallel test load and aborts a plain fail-fast `cargo test --workspace`; under `--no-fail-fast` the true baseline is **555 passed, 0 failed (or 1 transient reaper failure that passes on isolated re-run), 1 ignored**). #62 adds NO migration so the schema-version-assertion cascade does NOT apply. The ONLY existing files touched: the additive `lib.rs` mod line, the two additive `state.rs` reader methods, the `main.rs` verb (all compile-checked by the full build).

**Pooled-transaction note:** the two new `state.rs` readers use the EXISTING `spawn_blocking` + `pool.lock().expect("state store mutex poisoned")` + `conn.query_row(...).optional()` + `.context(...)` idiom (READ-ONLY — no `conn.transaction()`); every durable WRITE is delegated to the EXISTING `acquire_stage_attempt_lease`/`record_selection`/`touch_last_selected`. The `dispatch.rs` planner is PURE/sync; the orchestrator is `async` only to `.await` those primitives + the bounded `gh` call.

**Test-count recipe (inherited):** rtk collapses `cargo test --workspace --no-fail-fast` to ONE `cargo test: N passed, M ignored` line — use it. Recipe:
```
cargo test --workspace --no-fail-fast > /tmp/t62.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t62.txt | tail -1; grep '^test result:' /tmp/t62.txt | awk '{p+=$4;f+=$6;i+=$8} END{if(NR>0) print p" passed, "f" failed, "i" ignored"}'; }
```
If the ONLY failure is `run_reaper_ticks_at_configured_interval`, re-run `cargo test -p overmind --test heartbeat_db run_reaper_ticks_at_configured_interval` once in isolation; if it passes, treat the workspace count as green (the pre-existing flake, NOT a #62 regression — note it once in Execution-discovered). All per-task cumulative counts are relative to the Setup-captured baseline.

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are in `/home/cisco/overmind/.claude/worktrees/issue-62-parallel-dispatch-queue`, branched fresh from `origin/main` (includes merged #45–#61). Do **not** create a branch.

Run: `cargo test --workspace --no-fail-fast > /tmp/t62.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t62.txt | tail -1; }`
Expected: **555 passed, 1 ignored** (the "1 ignored" is the pre-existing Docker self-skip). If `run_reaper_ticks_at_configured_interval` shows as failed, re-run it in isolation (`cargo test -p overmind --test heartbeat_db run_reaper_ticks_at_configured_interval`) — it passes alone (a pre-existing load flake; NOT a #62 concern). Record the exact baseline; if it differs use the observed and note it in the Execution-discovered section.

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Docs only. **Anchor by content.**

- [ ] **Step 1: Add the Phase 2b "Language" terms** — in `CONTEXT.md` `## Language` (after the last existing term, before `## Relationships`), add verbatim:

```markdown
**Dispatch Once**:
The deterministic Phase-2b scheduler entrypoint: enumerate GitHub `ready-for-agent` candidates with bounded API usage (exactly one issue-list call), reconcile each against the master DB, order them (resumable / all-cooldown-wakeup jobs then new issues FIFO by issue number), run the pure **Account Selector**, and for each eligible candidate atomically acquire a stage-attempt lease + record the **Selection Audit**. It never runs a stage container and never writes a Workpad.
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
The aggregate of one dispatch round: started / skipped / no-eligible / queued counts + the lane-capacity and in-flight figures. GitHub-facing rendering shows only sanitized alias/group and aggregate counts — never raw account ids or credentials.
_Avoid_: dispatch log, run blob
```

- [ ] **Step 2: Add the Phase 2b "Relationships"** — append to `## Relationships`:

```markdown
- **Dispatch Once** enumerates **Ready Candidate**s with one bounded GitHub call, reconciles each against the master DB via the frozen pure duplicate-dispatch classifier plus a per-job active-lease read, layers resume / all-cooldown-wakeup / dependency dimensions into a **Candidate Disposition**, then runs the pure **Account Selector** and produces a deterministic **Dispatch Plan**. Resumable and all-cooldown-wakeup jobs are ordered before brand-new ready issues; new issues are FIFO by issue number.
- A **Dispatch Action** of `Start` causes exactly one atomic lease acquire (stage attempt + active lease + audit in one transaction) followed by a **Selection Audit** record and a last-used stamp; a single job can never hold two overlapping active stage attempts (the atomic acquire rejects a job that is already leased).
- **Lane Capacity** and per-account lease limits are checked separately: the planner stops emitting `Start` once lane capacity for the round is spent (further candidates become `Queued`, with no Workpad write), and the atomic acquire independently enforces each account's `max_concurrent_leases`.
- #62 is strictly additive over Phase 2a / #59 / #60 / #61: the Workpad / Stage Output / Plan Gate / PR Lifecycle / dispatch-guard / account-lease / cooldown / account-selector contracts are byte-unchanged (no new Reason Code / Workpad State / Audit Event Kind / Dispatch Verdict / selector enum); there is no new migration (schema_version stays 6) — only two additive read-only state queries. Running the stage container is #63; the pending/blocked/all-cooldown Workpad lifecycle is #64.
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
//! Phase 2b (#62) deterministic parallel-dispatch scheduler. The `plan_dispatch`
//! core is PURE (no I/O, no sqlite, no tokio, no gh, no time); the
//! `dispatch_once` orchestrator does the bounded GitHub list + DB reads and
//! composes the FROZEN #51/#59/#60/#61 primitives plus two additive read-only
//! state queries. It never runs a stage container (issue #63) and never writes a
//! Workpad (issue #64). Scheduler results are a SEPARATE vocabulary from Workpad
//! ReasonCode / WorkpadState / DispatchVerdict / account_selector enums
//! (issue #62 adds none).
// EXEC-DISCOVERED D2: clippy `doc_markdown` under `-D warnings` treats a
// `(#NN)` token at the START of a wrapped `//!` line as a markdown list/anchor
// → write `(issue #NN)` and keep no `(#NN)` at a line start (Task 2 ran only
// `cargo test`, not clippy, so this surfaced in Task 3's clippy gate).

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
- [ ] **Step 4: Full workspace** recipe → baseline + 1 = **556 passed, 1 ignored** (report actual; reaper-flake caveat applies).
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
    use crate::config::{WorkerEntry, WorkerOs};   // EXEC-DISCOVERED D1: lib `#[cfg(test)]` modules reference the crate via `crate::`, NOT `overmind::` (the crate's own external name is not in scope inside its own lib tests)
    let workers = vec![
        WorkerEntry { id: "w1".into(), host: "h".into(), ssh_user: "u".into(), os: WorkerOs::Ubuntu, max_lanes: 2, enabled: true },
        WorkerEntry { id: "w2".into(), host: "h".into(), ssh_user: "u".into(), os: WorkerOs::Ubuntu, max_lanes: 5, enabled: false },
        WorkerEntry { id: "w3".into(), host: "h".into(), ssh_user: "u".into(), os: WorkerOs::Ubuntu, max_lanes: 3, enabled: true },
    ];
    assert_eq!(LaneCapacity::from_workers(&workers).total(), 5); // 2 + 3 (w2 disabled excluded)
}
```
(VERIFIED against `crates/master/src/config.rs`: `WorkerEntry { id, host, ssh_user, os: WorkerOs, max_lanes: u32, enabled: bool }` (config.rs:64-71) and `WorkerOs { Ubuntu, Macos }` (config.rs:~132) — the literal compiles as written. This test also proves `dispatch.rs` correctly depends on the frozen `config` module without modifying it.)

- [ ] **Step 2: Run** → fail (`LaneCapacity` undefined).

- [ ] **Step 3: Implement** the data types from D2 + D7 + `LaneCapacity` (NOTE: the `NoEligibleAccount` variant carries `no_selection_reason: Option<String>` per D8 — include it):

```rust
use crate::account_selector::{AccountPolicy, SelectionAudit};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchVerdictKind { Allow, RejectActivePr, RejectActiveJob, RejectWorkpadOccupied, SurfaceAmbiguous }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFacts { pub job_id: String, pub attempt_id: String, pub state: String, pub stage: String, pub pr_number: Option<String> }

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
    pub account_id: String, pub alias: String, pub group: String, pub provider: String,
    pub enabled: bool, pub tombstoned: bool, pub weight: u32,
    pub max_concurrent_leases: u32, pub active_lease_count: u32,
    pub active_cooldown: bool, pub last_selected_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchInput {
    pub now: String, pub lane_capacity: u32, pub in_flight_leases: u32,
    pub candidates: Vec<CandidateFacts>, pub accounts: Vec<AccountFacts>,
    pub policy: AccountPolicy, pub tiebreak_seed: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchAction {
    Start { issue_number: u64, job_id: String, attempt_id: String, stage: String,
            account_id: String, alias: String, group: String, rank: u32, audit: SelectionAudit },
    Skip { issue_number: u64, reason: CandidateDisposition },
    NoEligibleAccount { issue_number: u64, job_id: String, attempt_id: String, stage: String,
                        outcome: NoEligibleKind, no_selection_reason: Option<String>, audit: SelectionAudit },
    Queued { issue_number: u64, reason: QueuedReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DispatchSummary {
    pub started: u32, pub skipped: u32, pub no_eligible: u32, pub queued: u32,
    pub lane_capacity: u32, pub in_flight_before: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchPlan { pub actions: Vec<DispatchAction>, pub summary: DispatchSummary }

pub struct LaneCapacity(u32);
impl LaneCapacity {
    pub fn from_workers(workers: &[crate::config::WorkerEntry]) -> Self {
        LaneCapacity(workers.iter().filter(|w| w.enabled).map(|w| w.max_lanes).sum())
    }
    pub fn total(&self) -> u32 { self.0 }
}
```

- [ ] **Step 4: Run** `cargo test -p overmind --lib dispatch_tests 2>&1 | tail -6` → PASS.
- [ ] **Step 5: Full workspace** recipe (report actual; baseline + 2 = **557 passed, 1 ignored**; reaper caveat).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/dispatch.rs
git commit -m "Issue 62: dispatch — planner data types + LaneCapacity + DispatchVerdictKind mirror"
```

---

## Task 4: Pure `plan_dispatch` (exclusion → ordering → selection → capacity)

**TDD.** **Files:** Modify `crates/master/src/dispatch.rs`.

- [ ] **Step 1: Write the failing tests** (append to `mod dispatch_tests`) — concrete `DispatchInput` literals + exact expected `DispatchPlan`:
  - exclusion: `verdict==RejectActivePr` → `Skip{ActivePr}`; `RejectActiveJob` + `job_has_active_lease==true` → `Skip{ActiveJobLeased}`; `RejectWorkpadOccupied` (not parked) → `Skip{WorkpadOccupied}`; `SurfaceAmbiguous` → `Skip{AmbiguousReconcile}`; `Allow` + `unresolved_dependency==true` → `Skip{DependencyUnresolved}`.
  - **AC4 ordering (the real demonstration):** a `RejectActiveJob` + `job_has_active_lease==false` (resumable) candidate with issue_number=200 AND a brand-new `Allow` candidate with issue_number=100; 2 eligible accounts; `lane_capacity=1`, `in_flight_leases=0` → the resumable issue 200 gets the single `Start` (Tier A precedes Tier B even though its issue number is higher), the new issue 100 → `Queued{LaneCapacityExhausted}`.
  - within a tier: ascending issue_number.
  - all-cooldown-wakeup: a `RejectWorkpadOccupied` candidate with `parked_all_cooldown==true` AND ≥1 non-cooldown eligible account → Tier A resume (NOT `Skip{WorkpadOccupied}`); same candidate with EVERY account on cooldown → `NoEligibleAccount{AllCooldown, no_selection_reason: None}`.
  - selection + capacity: 2 Tier-B candidates, 2 eligible accounts, `lane_capacity=2` → 2 `Start`; `lane_capacity=1` → 1 `Start` + 1 `Queued{LaneCapacityExhausted}`; `in_flight_leases>=lane_capacity` → all `Queued{LaneCapacityExhausted}`.
  - no-eligible: every account disabled → `NoEligibleAccount{Blocked, no_selection_reason: Some(...) }` (thread the `NoSelectionReason::as_str()` from `SelectionOutcome::NoEligibleBlocked{reason,..}`).
  - determinism: call `plan_dispatch` twice → `assert_eq!`.
  - summary: `started+skipped+no_eligible+queued == candidates.len()`; `lane_capacity`/`in_flight_before` echoed.

- [ ] **Step 2: Run** → fail (`plan_dispatch` undefined).

- [ ] **Step 3: Implement** `pub fn plan_dispatch(input: &DispatchInput) -> DispatchPlan`:
  - Build `selector_candidates: Vec<account_selector::SelectorCandidate>` from `input.accounts` (`auth_health_ok: true` — Framing 2; `supported_models: vec![]`; rest 1:1).
  - Per `CandidateFacts`, bucket via D5 from `verdict` + `job_has_active_lease` + `parked_all_cooldown` + `unresolved_dependency` → excluded `Skip{reason}`, Tier-A, or Tier-B.
  - Sort: Tier A before Tier B; within each, ascending `issue_number`. Excluded → `Skip` (input order; consume no capacity).
  - Walk ordered (A then B) non-excluded: build `SelectionContext{ stage: <Tier-A: job.stage; Tier-B: crate::workflow::PHASE_2A_STAGE_IDS[0].to_string() (= "plan", the frozen public const — NOT a literal)>, requested_model: None, prior_stage_account_id: None, prior_stage_group: None, prior_stage_provider: None, policy_name: input.policy.name.clone(), tiebreak_seed: format!("{}:{}", input.tiebreak_seed, issue_number) }`, call `account_selector::select_account(&selector_candidates, &input.policy, &ctx)`:
    - `Selected{account_id,alias,group,rank,audit,..}` → if `remaining_lane == 0` (or `capacity_exhausted` flag set) → `Queued{LaneCapacityExhausted}` + set the flag (do NOT keep selecting once exhausted); else `Start{..}` and `remaining_lane -= 1`.
    - `NoEligibleAllCooldown{audit}` → `NoEligibleAccount{outcome: AllCooldown, no_selection_reason: None, audit, ..}`.
    - `NoEligibleBlocked{reason,audit}` → `NoEligibleAccount{outcome: Blocked, no_selection_reason: Some(reason.as_str().to_string()), audit, ..}`.
  - Assemble `actions`: all `Skip`s first (input order), then the ordered Tier-A-then-Tier-B `Start`/`NoEligibleAccount`/`Queued` (deterministic, unambiguous capacity-walk order — D2/D4).
  - Fill `DispatchSummary` (count each variant; echo `lane_capacity`/`in_flight_before`). Return `DispatchPlan`.
  - PURE: no I/O, no `std::time`, no `HashMap` iteration into output (sort vecs).

- [ ] **Step 4: Run** `cargo test -p overmind --lib dispatch_tests 2>&1 | tail -12` → ALL pass.
- [ ] **Step 5: Full workspace** recipe (report actual; reaper caveat).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/dispatch.rs
git commit -m "Issue 62: dispatch — pure plan_dispatch (exclusion/tier-ordering/selection/capacity)"
```

---

## Task 5: `sanitize_dispatch_summary` + `ReadyCandidateSource` trait + fake

**TDD.** **Files:** Modify `crates/master/src/dispatch.rs`.

- [ ] **Step 1: Write the failing tests** (append to `mod dispatch_tests`):
  - `sanitize_dispatch_summary(&DispatchSummary, &[DispatchAction]) -> String`: single line, `started=`/`skipped=`/`no_eligible=`/`queued=`/`lane_capacity=`/`in_flight_before=` aggregates + the sanitized selected `alias/group` of each `Start` (via `accounts::sanitize_detail`); a planted raw `account_id` literal (e.g. `"acct-secret-7"` in a `Start`) does NOT appear; no newline; deterministic (call twice → equal).
  - `FakeReadyCandidateSource{ numbers: Vec<u64> }` implements `ReadyCandidateSource`; `list_ready().await` returns the numbers; an error-variant fake surfaces the error.

- [ ] **Step 2: Run** → fail.

- [ ] **Step 3: Implement**:

```rust
#[async_trait::async_trait]
pub trait ReadyCandidateSource: Send + Sync {
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>>;
}

pub struct GhReadyCandidateSource { pub repo: String }

pub fn sanitize_dispatch_summary(summary: &DispatchSummary, actions: &[DispatchAction]) -> String {
    // "started=N skipped=N no_eligible=N queued=N lane_capacity=N in_flight_before=N started:[alias/group,...]"
    // each alias/group via accounts::sanitize_detail; NEVER a raw account_id (mirror
    // account_selector::sanitize_selection_summary's discipline). Single line, deterministic.
}

#[cfg(test)]
pub struct FakeReadyCandidateSource { pub numbers: Vec<u64> }
#[cfg(test)]
#[async_trait::async_trait]
impl ReadyCandidateSource for FakeReadyCandidateSource {
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>> { Ok(self.numbers.clone()) }
}
```
For `GhReadyCandidateSource::list_ready`: read `crates/master/src/workpad.rs` `GhWorkpadStore::gh_json` (≈line 273) — replicate the EXACT `tokio::task::spawn_blocking` + `std::process::Command::new("gh")` + non-zero-exit/stderr `anyhow` context shape; argv = `["issue","list","-R",&self.repo,"--label","ready-for-agent","--state","open","--json","number","--jq",".[].number"]` (the `-R <repo>` scopes the call — do NOT rely on cwd); parse stdout lines as `u64` (skip blanks; a non-numeric line is an `anyhow` error — fail closed, NOT a silent empty list). `async_trait` is already a workspace dep (used by `WorkpadStore`).

- [ ] **Step 4: Run** `cargo test -p overmind --lib dispatch_tests 2>&1 | tail -10` → ALL pass.
- [ ] **Step 5: Full workspace** recipe (report actual; reaper caveat).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/dispatch.rs
git commit -m "Issue 62: dispatch — sanitize_dispatch_summary + ReadyCandidateSource trait + Gh impl + fake"
```

---

## Task 6: Two additive read-only `StateStore` methods (`job_has_active_lease` + `latest_selection_for_job`)

**TDD.** **Files:** Modify `crates/master/src/state.rs` (additive only — no migration, no existing-method change).

- [ ] **Step 1: Write the failing tests** in the `state.rs` `#[cfg(test)] mod tests` (anchor: the existing `#[tokio::test]` lease/selection tests; reuse the in-module `tmp_url()`/`StateStore::open` idiom — read a nearby lease test for the exact helper names):
  - `job_has_active_lease_true_after_acquire_false_after_release`: open temp store; `sync_accounts` 1 account; `claim_job(&JobRow{ ... issue_number, state:"claimed", ... })` (anchor: the existing `JobRow` literal used by other state tests); `acquire_stage_attempt_lease` for that job → `job_has_active_lease(job_id)` == `true`; `release_lease` it → `false`; an unknown job_id → `false`.
  - `latest_selection_for_job_returns_most_recent`: after two `record_selection` calls for the same `job_id` (different `now`, different `outcome_kind`), `latest_selection_for_job(job_id)` returns the row with the LATER `created_at` (assert `outcome_kind`); an unknown job_id → `None`.

- [ ] **Step 2: Run** → fail (methods undefined).

- [ ] **Step 3: Implement** the two methods (placement: next to the existing lease/selection readers — anchor on `count_active_leases`/`get_selection`):

```rust
/// #62 (Slice 4): does `job_id` currently hold an active (unreleased)
/// account lease? Read-only; the exact predicate the acquire tx uses.
pub async fn job_has_active_lease(&self, job_id: &str) -> Result<bool> {
    let pool = self.pool.clone();
    let job_id = job_id.to_string();
    tokio::task::spawn_blocking(move || -> Result<bool> {
        let conn = pool.lock().expect("state store mutex poisoned");
        let found: Option<String> = conn
            .query_row(
                "SELECT lease_id FROM account_leases WHERE job_id=?1 AND released_at IS NULL LIMIT 1",
                [&job_id], |r| r.get(0),
            )
            .optional()
            .context("job_has_active_lease query")?;
        Ok(found.is_some())
    })
    .await
    .context("spawn_blocking job_has_active_lease")?
}

/// #62 (Slice 4): the most-recent account_selections row for `job_id`
/// (read-only). `None` when the job has no recorded selection.
pub async fn latest_selection_for_job(&self, job_id: &str) -> Result<Option<SelectionRow>> {
    // Mirror `get_selection` EXACTLY (same SelectionRow column list + the same
    // row decoder closure); only the WHERE/ORDER differ:
    //   "SELECT <get_selection's columns> FROM account_selections
    //    WHERE job_id=?1 ORDER BY created_at DESC, rowid DESC LIMIT 1"
    // spawn_blocking + pool.lock + query_row(...).optional() + .context(...).
}
```
(Read `state::get_selection` and copy its SelectionRow column list + decoder verbatim so `latest_selection_for_job` cannot drift. `.optional()` is the existing `rusqlite::OptionalExtension` already imported in state.rs. NO `conn.transaction()` — read-only. NO migration, NO existing-method/table/migration change.)

- [ ] **Step 4: Run** the two new tests + `cargo test -p overmind --lib 2>&1 | tail -6` → pass.
- [ ] **Step 5: Freeze self-check** — `git diff origin/main -- crates/master/src/state.rs` shows ONLY the two new methods + their two `#[cfg(test)]` tests; NO hunk inside any existing fn / the `MIGRATIONS` array / a migration test; `grep -n 'fn run_migrations\|MIGRATIONS\|schema_version' ` regions untouched; `cargo test -p overmind --lib migration 2>&1 | tail -4` still green (schema_version still 6). Full workspace recipe (report actual; reaper caveat).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs
git commit -m "Issue 62: state — additive read-only job_has_active_lease + latest_selection_for_job (no migration)"
```

---

## Task 7: The async `dispatch_once` orchestrator

**TDD via `crates/master/tests/dispatch_lifecycle.rs`.** **Files:** Modify `crates/master/src/dispatch.rs`; Create `crates/master/tests/dispatch_lifecycle.rs`.

- [ ] **Step 1: Write the failing integration tests** (`dispatch_lifecycle.rs`, the proven `crates/master/tests/jobs_state.rs` idiom — read it for `tmp_url()` + `JobRow` `sample()` + `store.claim_job(&...)` + `store.sync_accounts(&[AccountSnapshotInput..], AuditActorKind::Master, ts)`; for the "already-leased" job seed call `store.acquire_stage_attempt_lease(...)` directly; NEVER use `claim::claim_issue` or `FakeWorkpadStore` — they are `#[cfg(test)]`-gated and invisible to `crates/master/tests/`):
  - `dispatch_once_starts_parallel_leases`: 2 accounts; `FakeReadyCandidateSource{numbers:[101,102]}`; NO prior jobs (both Tier-B new) → `dispatch_once` summary `started==2`; assert 2 `account_leases` (released_at IS NULL), 2 `stage_attempts`, 2 `account_selections` rows; per-account `count_active_leases` reflects the split.
  - `dispatch_once_ac4_resumable_preferred_over_new`: seed a prior job for issue 100 (`claim_job(&JobRow{state:"executing", stage:"execute", pr_number:None, ...})`, NO lease acquired) and present a fresh issue 200 in the fake source; config workers total `max_lanes==1` → assert the resumable issue 100 got the `Start` (a new `account_leases`+`stage_attempts`+`account_selections` for job 100's `execute` stage) and issue 200 → `Queued{LaneCapacityExhausted}` (THE real AC4 demonstration through the orchestrator).
  - `dispatch_once_excludes_active_pr_and_leased`: seed issue 300 with a JobRow that has `pr_number=Some(..)` → `Skip{ActivePr}`; seed issue 301 with a JobRow + a directly-acquired active lease → `job_has_active_lease`==true → `Skip{ActiveJobLeased}`; a fresh issue 302 → `Start`.
  - `dispatch_once_all_cooldown_records_audit_no_lease`: 1 fresh issue, the only account has an active cooldown (`record_cooldown` far-future) → `NoEligibleAccount{AllCooldown}`; assert an `account_selections` row `outcome_kind=='all_cooldown'` exists, NO `account_leases` row for it (#62 writes no Workpad — there is no Workpad store in the dispatch path at all; assert by absence of any lease/stage_attempt for that issue).
  - `dispatch_once_lane_capacity_queues`: 2 fresh issues, 2 accounts, workers total `max_lanes==1` → 1 `Start` + 1 `Queued{LaneCapacityExhausted}`; exactly 1 active lease.
  - `dispatch_once_bounded_github`: a counting `FakeReadyCandidateSource` (an `AtomicUsize`) asserts `list_ready` called EXACTLY once per `dispatch_once` (AC7).
  - freeze: schema_version still 6 (raw conn read, the existing migration-test idiom).

- [ ] **Step 2: Run** → fail (`dispatch_once` undefined).

- [ ] **Step 3: Implement** `pub async fn dispatch_once(cfg: &crate::config::MasterConfig, state: &crate::state::StateStore, source: &dyn ReadyCandidateSource, now: &str) -> anyhow::Result<(DispatchPlan, DispatchSummary)>`:
  - `let lane_capacity = LaneCapacity::from_workers(&cfg.workers).total();`
  - `let ready = source.list_ready().await.context("listing ready-for-agent candidates")?;` (the ONE bounded GitHub call).
  - `let snaps = state.list_account_snapshots().await?;` → build `Vec<AccountFacts>`: `active_cooldown = state.active_cooldown_for(&s.account_id, now).await?.is_some()`, `active_lease_count = state.count_active_leases(&s.account_id).await?.max(0) as u32`, rest 1:1.
  - `let in_flight_leases: u32 = accounts.iter().map(|a| a.active_lease_count).sum();`
  - For each `n` in `ready`: `let existing = state.find_job_by_issue(n as i64).await?;` `let verdict = match crate::dispatch_guard::classify_dispatch(existing.as_ref()) { crate::dispatch_guard::DispatchVerdict::Allow => DispatchVerdictKind::Allow, ::RejectActivePr{..} => DispatchVerdictKind::RejectActivePr, ::RejectActiveJob{..} => DispatchVerdictKind::RejectActiveJob, ::RejectWorkpadOccupied{..} => DispatchVerdictKind::RejectWorkpadOccupied, ::SurfaceAmbiguous{..} => DispatchVerdictKind::SurfaceAmbiguous };` (match ALL FIVE real `DispatchVerdict` variants — read `dispatch_guard.rs` and match the exact variant names/payload shapes). `let job = existing.as_ref().map(|j| JobFacts{ job_id:j.job_id.clone(), attempt_id:j.attempt_id.clone(), state:j.state.clone(), stage:j.stage.clone(), pr_number:j.pr_number.clone() });` `let job_has_active_lease = match &job { Some(jf) => state.job_has_active_lease(&jf.job_id).await?, None => false };` `let parked_all_cooldown = match &job { Some(jf) => state.latest_selection_for_job(&jf.job_id).await?.map(|r| r.outcome_kind == "all_cooldown").unwrap_or(false), None => false };` `unresolved_dependency: false` (Framing 3). Push `CandidateFacts{ issue_number:n, verdict, job, unresolved_dependency:false, job_has_active_lease, parked_all_cooldown }`.
  - `let input = DispatchInput{ now: now.to_string(), lane_capacity, in_flight_leases, candidates, accounts, policy: account_selector::AccountPolicy::default(), tiebreak_seed: now.to_string() };` `let plan = plan_dispatch(&input);`
  - Execute (D8): clone `plan.actions` into a mutable post-exec vec. For each `Start`: compute `expires_at` per D8 (`chrono::DateTime::parse_from_rfc3339(now)? + chrono::Duration::seconds(LEASE_TTL_SECS)`, `to_rfc3339_opts(Millis,true)`; `const LEASE_TTL_SECS: i64 = 3600;`); `state.acquire_stage_attempt_lease(&crate::accounts::LeaseRequest{ job_id, attempt_id, issue_number: issue_number as i64, stage, account_id }, now, &expires_at).await?` (read `accounts.rs` for the EXACT `LeaseRequest` field set + `LeaseAcquireOutcome` variants and match ALL); match: `Acquired(_)` → `state.record_selection(&account_selector::SelectionRecordInput{ … outcome_kind:"selected".into(), no_selection_reason:None, selected_*:Some(..) }, &account_selector::per_account_detail(&audit), now).await` (log+continue on Err — D8) then `state.touch_last_selected(&account_id, now).await` (log+continue on Err); `JobAlreadyLeased{..}`/`AccountAtCapacity{..}` → replace the action with `Queued{AccountCapacityExhausted}`; `AccountUnavailable{..}` → replace with `Skip{AmbiguousReconcile}`. For each `NoEligibleAccount{outcome,no_selection_reason,audit,..}`: `state.record_selection(&SelectionRecordInput{ … selected_*:None, outcome_kind: match outcome { AllCooldown=>"all_cooldown", Blocked=>"blocked" }.into(), no_selection_reason }, &per_account_detail(&audit), now).await` (log+continue on Err). NO lease/Workpad.
  - Recompute the final `DispatchSummary` from the post-exec action vec (demotions change counts). Return `(DispatchPlan{ actions: post_exec, summary: final_summary }, final_summary)`.
  - The ONLY GitHub call is `source.list_ready()` (AC7); the ONLY DB writes are the existing `acquire_stage_attempt_lease`/`record_selection`/`touch_last_selected`.

- [ ] **Step 4: Run** the integration tests → pass; full workspace recipe (report actual; reaper caveat).
- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dispatch.rs crates/master/tests/dispatch_lifecycle.rs
git commit -m "Issue 62: dispatch — async dispatch_once orchestrator (bounded gh + frozen-primitive composition)"
```

---

## Task 8: `dispatch-once` CLI verb + Phase-2a/#59/#60/#61 freeze assertion

**TDD.** **Files:** Modify `crates/master/src/main.rs`, `crates/master/tests/cli.rs`.

- [ ] **Step 1: Failing CLI test** (`cli.rs`, the #61 `select_account` CLI-test idiom — tmpdir config + a fake `gh` on PATH the slice51 way + seed accounts via `StateStore` + `sync_accounts`): `dispatch-once --repo-path <repo>` over a config with ≥2 accounts + a fake `gh` answering `issue list … --label ready-for-agent` with two numbers and `repo view --json nameWithOwner` → prints a sanitized dispatch summary line + exit 0; no raw account_id in stdout. (Mirror `select_account_cli_prints_summary_and_exits_0`; add the fake-`gh` block from `scripts/test/slice51_e2e.sh` lines 57-100 adapted to also answer `issue list`.)

- [ ] **Step 2: Run** → fail (verb missing).

- [ ] **Step 3: Add `DispatchOnce { repo_path: PathBuf }` to `enum Commands`** (`#[arg(long, value_name="PATH", default_value=".")] repo_path: std::path::PathBuf`, mirroring `ClaimIssue`'s `repo_path`) + `Some(Commands::DispatchOnce { repo_path }) => run_dispatch_once(&cli.config, &repo_path)` + SYNC `run_dispatch_once` (mirror #61 `run_select_account` EXACTLY: config→`ExitCode::from(2)`; own current-thread runtime `block_on`; `StateStore::open`; resolve the repo slug the way `GhWorkpadStore::from_repo_path` does (`gh repo view --json nameWithOwner` via the same idiom, scoped to `--repo-path`) → `GhReadyCandidateSource{ repo }`; `now = overmind::protocol::now_rfc3339()`; `dispatch::dispatch_once(&cfg,&state,&source,&now).await`; print `dispatch::sanitize_dispatch_summary(&summary,&plan.actions)`; `ExitCode::SUCCESS`/`from(1)`).

- [ ] **Step 4: Run** CLI test → pass.

- [ ] **Step 5: Phase-2a + #59 + #60 + #61 freeze** — run and CONFIRM:
  - `git -C "$(git rev-parse --show-toplevel)" diff --stat origin/main -- crates/master/src/stage.rs crates/master/src/plan_gate.rs crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs crates/master/src/claim.rs crates/master/src/lane.rs crates/master/src/accounts.rs crates/master/src/token_classifier.rs crates/master/src/account_selector.rs crates/master/src/workflow.rs crates/master/src/config.rs` → MUST be EMPTY (these are byte-frozen).
  - `git -C "$(git rev-parse --show-toplevel)" diff origin/main -- crates/master/src/state.rs` → NON-empty but ONLY the two additive methods + their `#[cfg(test)]` tests; verify NO hunk touches an existing fn / the `MIGRATIONS` array / a migration test (grep the diff for `MIGRATIONS`/`fn run_migrations`/`schema_version` context lines = none changed). If a frozen file shows OR state.rs shows a non-additive hunk, STOP and report (BLOCKED).

- [ ] **Step 6:** `cargo fmt --all` + `cargo fmt --all -- --check` clean + `cargo clippy --workspace --all-targets -- -D warnings` zero + full workspace recipe (report actual; reaper caveat).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs
git commit -m "Issue 62: dispatch-once CLI verb + Phase-2a/#59/#60/#61 freeze assertion"
```

---

## Task 9: Full slice e2e, gates, Self-Review, clean tree (PR controller-gated)

**Files:** Create `scripts/test/slice62_e2e.sh`.

- [ ] **Step 1: Create `scripts/test/slice62_e2e.sh`** — mirror `scripts/test/slice61_e2e.sh` structure EXACTLY (read it: `set -Eeuo pipefail`; `OVERMIND_E2E` gate + self-skip; `mktemp -d` + trap; build `overmind`; `mk_cfg` heredoc; python3/sqlite3 asserts; wall-clock guard; `log/ok/fail`; `[slice62_e2e] ALL OK`). Add the fake-`gh` block (from `scripts/test/slice51_e2e.sh` lines 57-100) extended so `gh issue list … --label ready-for-agent … --jq .[].number` echoes two issue numbers (e.g. `201`,`202`) and `gh repo view --json nameWithOwner` echoes a slug. **shellcheck-clean (D5): NO `cd X && cmd … || true` — use `git -C "$ROOT"` and pure `pipeline || true`.** Assert: `overmind --config <cfg> dispatch-once --repo-path <repo>` exits 0 + prints a sanitized summary (`started=`/`queued=`); via python3+sqlite3 — 2 `account_leases` (released_at IS NULL) + 2 `stage_attempts` + 2 `account_selections` after the run; schema_version still `6`; NO raw account_id/credential in CLI stdout; a 2nd `dispatch-once` is idempotent (`started=0`, no new leases — proves the `job_has_active_lease`→`Skip{ActiveJobLeased}` exclusion). Then the D10 freeze block (the `git -C "$ROOT" diff … origin/main` form from slice61_e2e.sh tail, EXTENDED): Phase-2a 7 modules + `accounts.rs token_classifier.rs account_selector.rs workflow.rs config.rs` empty; `state.rs` diff present but `grep -q 'MIGRATIONS\|fn run_migrations'` on the diff = absent (no migration touched) and schema_version==6. `[slice62_e2e] ALL OK`; self-skip.

- [ ] **Step 2:** `chmod +x` + `OVERMIND_E2E=1 bash scripts/test/slice62_e2e.sh` → `[slice62_e2e] ALL OK`; confirm bare-run self-skip.

- [ ] **Step 3: Gates** — `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` zero; **`shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh` exit 0 (CI runs this — #60 D5; the new slice62_e2e.sh must be SC2015-clean)**; full workspace recipe (report actual + `1 ignored` preserved; reaper caveat).

- [ ] **Step 4: Self-Review** — re-read issue #62's 7 ACs vs `git diff --stat origin/main`; AC→task table; placeholder scan (no `TODO`/`unimplemented!`/`todo!`/stray `panic!` in non-test #62 code); type/name consistency across tasks. **In the AC table, explicitly mark: AC4 "demonstrated end-to-end by `dispatch_once_ac4_resumable_preferred_over_new` (a prior non-leased lower-issue job beats a brand-new higher issue under capacity 1) — genuine, not synthetic"; AC5 "fake-runner smoke = offline `dispatch-once` over a fake `gh` producing real leases/stage_attempts/selections; #62 does NOT run stage containers — #63 (Framing 1, documented, not a silent cut)"; AC7 "bounded GitHub = exactly one `gh issue list` per dispatch-once; ambiguous → fail-closed Skip + summary, recovery is #42"; and note Framings 2 (policy=default) + 3 (unresolved_dependency=false) + 4 (in-flight=total-active-leases).** Report the table + any gap.

- [ ] **Step 5: Clean tree** — `git status --porcelain` empty (after committing the e2e); re-run Setup recipe; confirm cumulative + `1 ignored`; confirm the Phase-2a/#59/#60/#61 freeze still empty; confirm `state.rs` diff is additive-only + `schema_version` unchanged at 6.

- [ ] **Step 6: Commit the e2e**

```bash
git add scripts/test/slice62_e2e.sh
git commit -m "Issue 62: slice62_e2e — offline parallel-dispatch smoke + Phase-2a/#59/#60/#61 non-regression"
```

**STOP after Step 6. Do NOT git push / gh pr create — the controller runs the final holistic review then opens the PR (45–61 controller-gated convention).**

---

## Execution-discovered plan defect

**D1 (Task 3, fixed + plan-synced):** the Task 3 test snippet used `use overmind::config::{WorkerEntry, WorkerOs}` — invalid inside the crate's OWN lib `#[cfg(test)]` module (the crate's external name is not in scope there). Root cause: plan authored the snippet as if it were an integration test. Fix: `use crate::config::{WorkerEntry, WorkerOs}` (semantically identical, correctly scoped). Plan synced (Task 3 Step 1 snippet). LESSON for Tasks 4/5/6: any lib `#[cfg(test)] mod` reference to a sibling module uses `crate::`, NOT `overmind::` (integration tests in `crates/master/tests/` DO use `overmind::`).

**D2 (Task 2 latent, surfaced Task 3, fixed + plan-synced):** the Task 2 `//!` module-doc block had `(#63)`/`(#64)`/`(#62)`; clippy `doc_markdown` under `-D warnings` treats a `(#NN)` at the start of a wrapped `//!` line as markdown → 4 clippy errors. Task 2 ran only `cargo test` (not clippy) so it passed Task 2 and surfaced at Task 3's clippy gate. Fix: reflow to `(issue #NN)` with no `(#NN)` at any line start (meaning-preserving; the macro + 3 enums byte-unchanged — re-verified macro byte-identical to account_selector.rs post-fix). Plan synced (Task 2 doc block). LESSON: every task that adds Rust runs the clippy gate at its OWN step or the next task inherits the failure.

**D3 (Task 4, fixed + plan-synced):** the compose snippets used bare `account_selector::select_account`/`SelectorCandidate`/`SelectionContext`/`SelectionOutcome` (and similarly `account_selector::SelectionRecordInput`/`per_account_detail` in Task 7/D8). Inside `crates/master/src/dispatch.rs` a bare `account_selector::` does NOT resolve (it is a crate-root sibling, not in local scope; the file only `use crate::account_selector::{AccountPolicy, SelectionAudit};`). Fix: use the fully-qualified `crate::account_selector::...` path everywhere in `dispatch.rs` (frozen `account_selector.rs` untouched; purely a path qualifier, no semantic change). LESSON for Task 7: the orchestrator likewise references `crate::account_selector::{SelectionRecordInput, per_account_detail}`, `crate::accounts::LeaseRequest`, `crate::dispatch_guard::{classify_dispatch, DispatchVerdict}`, `crate::config::MasterConfig`, `crate::state::StateStore` via `crate::` (or a local `use`), NEVER `overmind::` / bare module names.

**D4 (Task 7, fixed + plan-synced):** `FakeReadyCandidateSource` is declared `#[cfg(test)] pub struct` in `dispatch.rs` (Task 5) → it compiles ONLY for the crate's own lib unit tests, NOT for the external integration-test crate `crates/master/tests/dispatch_lifecycle.rs` (a separate crate-consumer; `#[cfg(test)]` items are invisible there — same class as the MAJOR-1 `FakeWorkpadStore` finding). Fix: the integration test file defines its OWN tiny test-local `struct FakeReadyCandidateSource{numbers:Vec<u64>}` + a 4-line `#[async_trait::async_trait] impl ReadyCandidateSource` (Task 5's `#[cfg(test)]` gating left UNCHANGED — frozen). This is consistent with the plan's own prescription of a test-local `ReadyCandidateSource` impl for `dispatch_once_bounded_github`. `async-trait` is a normal (non-dev) dep so it is available to integration tests. LESSON: any `#[cfg(test)]` helper in `dispatch.rs` (incl. `FakeReadyCandidateSource`) is NOT usable from `crates/master/tests/*.rs` — integration tests roll their own ~4-line impl.

**D5 (Task 4/9, fixed + plan-synced):** plan_dispatch's selector_candidates was immutable across the same-round capacity walk → two equal candidates could both select one account (under-utilization + wall-clock-nondeterministic `started`), violating AC1/AC2. Fix: working-copy `selector_candidates` is mutable; each emitted `Start` `active_lease_count.saturating_add(1)` on the chosen account so the #61 LeaseCapacitySaturated hard filter excludes it for the next same-round candidate. Strengthened: 2 new dispatch_tests (distinct-account parallel start + single-account intra-round saturation) + slice62_e2e now uses 2 accounts asserting count(DISTINCT account_id)==2. The adversarial review's Locked-note #4 ("checked separately") did not catch this intra-round-accounting gap; Task-9 e2e construction did.

(Executors append any defect found while implementing — symptom, root cause, the plan correction, the plan==code-sync commit. The #45–#61 convention. Note especially: the `closed_enum!` macro is copied from account_selector.rs (no serde) — verify it compiles; the `WorkerEntry`/`WorkerOs` real field set in Task 3 — VERIFIED config.rs:64-71 + `WorkerOs{Ubuntu,Macos}`; the `gh_json` spawn_blocking/Command idiom in Task 5 — read workpad.rs ≈line 273; the `classify_dispatch` `DispatchVerdict` variants in Task 7 — read dispatch_guard.rs, match ALL 5 exactly; the `LeaseRequest` field set + `LeaseAcquireOutcome` variants in Task 7 — read accounts.rs; the `expires_at` construction PINNED in D8 (`chrono::DateTime::parse_from_rfc3339(now)? + Duration::seconds(3600)` → `to_rfc3339_opts(Millis,true)`, `LEASE_TTL_SECS=3600`); the two state readers are ADDITIVE read-only (no migration/no existing-method change) — Task 6 Step 5 self-check + Task 8 Step 5 freeze; the PRE-EXISTING `run_reaper_ticks_at_configured_interval` flake — use `--no-fail-fast` + isolated re-run, NOT a #62 regression; clippy `-D warnings` + the CI `shellcheck` gate (#60 D5) BOTH run before the PR; the Phase-2a + #59/#60/#61 + workflow.rs/config.rs freeze MUST be byte-empty and state.rs additive-only.)

---

## Locked-decision notes for review (for the adversarial plan reviewer)

1. **D1/D7/D10 — #62 adds exactly TWO additive read-only `StateStore` methods (`job_has_active_lease`, `latest_selection_for_job`), NO migration, NO existing-method/table/migration change.** This REPLACES an earlier over-conservative "state.rs byte-frozen" idea that would have forced an unsound workaround (forcing `job_has_active_lease=false`, which degraded AC3/AC4). Reviewer: confirm (a) both methods are genuinely read-only wrappers over EXISTING v6 tables (`account_leases`, `account_selections`) using the EXISTING idiom (no tx, no schema change), (b) this is consistent with the established slice pattern (#59/#60/#61 each added `StateStore` methods), and (c) `schema_version` truly stays 6 (no `MIGRATIONS` change) and no EXISTING method is modified. This is the single biggest scope/correctness decision — scrutinize it.
2. **AC3/AC4 are now genuinely demonstrated, not deferred.** With the real `job_has_active_lease`, the planner excludes a truly-active job PRE-selection (`Skip{ActiveJobLeased}`, AC3) and orders a resumable non-leased prior job ahead of brand-new issues (Tier A before Tier B, AC4), proven END-TO-END by `dispatch_once_ac4_resumable_preferred_over_new` (Task 7 Step 1) and `dispatch_once_excludes_active_pr_and_leased`. Reviewer: confirm the AC4 integration test (resumable lower-issue beats new higher-issue under capacity 1) genuinely demonstrates the AC through the orchestrator (not a synthetic planner-only input), and that the atomic `acquire`'s `JobAlreadyLeased` remains a correct second-line guard (a race demotes to `Queued{AccountCapacityExhausted}`) — i.e. no double-dispatch path exists.
3. **D8 — atomicity + `expires_at` + `no_selection_reason`.** "Selection and active lease insert happen atomically" = `acquire_stage_attempt_lease` is ONE tx (stage_attempt+lease+audit); `record_selection` is a SEPARATE tx ordered AFTER a successful acquire (lease authoritative; lease-without-audit reconciliation is Phase-2c). `expires_at` is PINNED (chrono parse of `now` + `Duration::seconds(3600)` + Millis RFC3339 — deterministic, the #60 lexical contract). `no_selection_reason` is `None` for AllCooldown (the `NoEligibleAllCooldown` variant has no `reason` field — mirrors frozen `run_select_account`) and `Some(reason.as_str())` for Blocked. Reviewer: confirm these readings + that the planner threads the `NoSelectionReason` into `NoEligibleAccount` only for Blocked.
4. **MAJOR-3 — the regression recipe uses `--no-fail-fast`** because `run_reaper_ticks_at_configured_interval` is a PRE-EXISTING load-sensitive timing flake (not a #62 regression). Reviewer: confirm `--no-fail-fast` + the isolated-re-run note is the right handling (so per-task count gates are enforceable) and that the true baseline is 555/1.
5. **D5/Framing 3 — `unresolved_dependency` caller-supplied, false in #62.** Reviewer: confirm leaving the `DependencyUnresolved` disposition + branch present-but-unused (unit-tested) satisfies AC3's "unresolved dependency issues" for #62's scope (no pre-dispatch dependency graph exists in the codebase) and is not a silently-cut AC.
6. **D9/Framing 1 — #62 scheduler-only; no stage container, no Workpad write.** Reviewer: confirm AC5 ("fake runner smoke proves parallel lease/dispatch") is satisfied by the offline `dispatch-once`-produces-N-leases smoke WITHOUT running containers (#63 handoff), and that "resume" = "Tier-A ordering + re-lease the job's current stage" is honestly framed (not a silent cut of AC4).
7. **D2/D4 — action vector order:** `Skip`s first (input order), then ordered Tier-A-then-Tier-B `Start`/`NoEligibleAccount`/`Queued`; capacity walk stops emitting `Start` once lane capacity spent (subsequent eligible → `Queued`, monotonic). Reviewer: confirm unambiguous + deterministic.
8. **Task 5 — `GhReadyCandidateSource` shells `gh` with `-R <repo>`** exactly like `GhWorkpadStore`. Reviewer: confirm the single `gh issue list -R <repo> … --jq .[].number` call satisfies AC7 "bounded GitHub on the hot path" and that parse-fail/non-zero-exit fails closed (an error, not a silent empty list).
9. **MAJOR-1 — integration tests use the `jobs_state.rs` `claim_job`/`sync_accounts`/`tmp_url` idiom**, NOT `claim::claim_issue`/`FakeWorkpadStore` (which are `#[cfg(test)]`-gated and invisible to `crates/master/tests/`). Reviewer: confirm the seeding idiom is correct and that "no Workpad write" is asserted by the dispatch path having no Workpad store at all (not by inspecting a fake store).
