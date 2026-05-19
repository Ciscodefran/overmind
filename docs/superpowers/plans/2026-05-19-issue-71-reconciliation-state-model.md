# Reconciliation State Model (Phase 2c Slice 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a durable, additive reconciliation state model — two new SQLite tables (migration v8), four closed enums (`JobClaimState`, `LaneState`, `ReconciliationDecision`, `RecoveryAction`), validated transition helpers that preserve the fixed Plan→Execute→Verify runtime, and read/write persistence — WITHOUT modifying any Phase 2a/2b module or runtime behavior.

**Architecture:** Issue #71 is the Phase 2c Slice 1 *state-model substrate only*. It defines + persists the closed state sets and the transition helpers that issues #72–#77 will consume; it implements NO reconciliation execution, dispatch wiring, restart recovery, or worker recovery. All new code lives in ONE new module (`crates/master/src/reconciliation.rs`) plus strictly-additive surface in `crates/master/src/state.rs` (one new migration tuple, new row structs, four new async `StateStore` methods). The `jobs` table, `JobRow`, `RuntimeFields`, `claim_job`, `set_job_runtime`, `dispatch_guard.rs`, `plan_gate.rs`, `workpad.rs`, and every Phase 2a/2b module are BYTE-FROZEN.

**Tech Stack:** Rust workspace (master crate), rusqlite linear migrations, serde (snake_case enums), tokio (`spawn_blocking` over an `Arc<Mutex<Connection>>`), `uuid` v4 ids, `tempfile`, bash e2e + shellcheck.

---

## Design Decisions

These are LOCKED. Implement them exactly — every concrete value (enum variant, snake_case string, SQL, transition edge, file path) is normative.

### D1 — New module, no churn in existing modules

Create `crates/master/src/reconciliation.rs` and register it in `crates/master/src/lib.rs` with `pub mod reconciliation;`. The verified neighbors in `lib.rs` (read at plan-authoring time) are:

```rust
pub mod pr_lifecycle;
pub mod protocol;
pub mod registry;
```

`pub mod reconciliation;` is placed **alphabetically between `pub mod protocol;` and `pub mod registry;`** (i.e. the new line goes immediately after `pub mod protocol;` and before `pub mod registry;`). Do NOT modify the `jobs` table, `JobRow`, `RuntimeFields`, `claim_job`, `set_job_runtime`, `dispatch_guard.rs`, `plan_gate.rs`, `workpad.rs`, or any Phase 2a/2b module. All durable reconciliation state lives in TWO NEW tables only.

### D2 — Migration v8 (two new tables, NO ALTER on jobs)

Append exactly one tuple `(8, "<sql>")` to the END of the `MIGRATIONS: &[(i64, &str)]` array in `crates/master/src/state.rs` (the array currently ends at the `(7, …)` handoff tuple). The SQL is one `execute_batch` string:

```sql
CREATE TABLE reconciliation_state (
    job_id              TEXT NOT NULL PRIMARY KEY,
    attempt_id          TEXT NOT NULL,
    issue_number        INTEGER NOT NULL,
    claim_state         TEXT NOT NULL,
    lane_state          TEXT NOT NULL,
    decision            TEXT NOT NULL,
    recovery_action     TEXT NOT NULL,
    stage               TEXT NOT NULL,
    stage_attempt_id    TEXT,
    lease_id            TEXT,
    cooldown_id         TEXT,
    workpad_comment_id  TEXT,
    branch_name         TEXT,
    pr_number           TEXT,
    pr_url              TEXT,
    worktree_path       TEXT,
    container_id        TEXT,
    session_id          TEXT,
    reconciled_at       TEXT NOT NULL,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX reconciliation_state_issue_idx ON reconciliation_state(issue_number);
CREATE TABLE reconciliation_decisions (
    decision_id         TEXT NOT NULL PRIMARY KEY,
    job_id              TEXT NOT NULL,
    attempt_id          TEXT NOT NULL,
    issue_number        INTEGER NOT NULL,
    from_claim_state    TEXT,
    to_claim_state      TEXT NOT NULL,
    from_lane_state     TEXT,
    to_lane_state       TEXT NOT NULL,
    decision            TEXT NOT NULL,
    recovery_action     TEXT NOT NULL,
    stage               TEXT NOT NULL,
    stage_attempt_id    TEXT,
    rationale           TEXT NOT NULL,
    created_at          TEXT NOT NULL
);
CREATE INDEX reconciliation_decisions_job_idx ON reconciliation_decisions(job_id);
```

`reconciliation_state.reconciled_at` IS the AC1 "last reconciled timestamp" — durable, no `jobs` column needed. **Test-edit scope (restated):** bumping `MIGRATIONS` to v8 requires updating the seven in-module `state.rs` `v3_tests` asserts **+ the 8 integration-test schema-version assertions in 5 `crates/master/tests/*.rs` files (cooldown_lifecycle, heartbeat_db ×2, selection_lifecycle ×3, handoff_lifecycle, dispatch_lifecycle) — see Task 1 Step 3b** (these construct a real `StateStore`, which always migrates to the highest tuple). **Phase 2c sanitization invariant (restated):** `rationale` text is operator-safe only — NEVER raw account ids, credentials, provider errors, emails, billing/quota, or logs. The persistence function does NOT transform the rationale (it stores the caller-supplied string verbatim); the type doc states the operator-safe contract and a Task-6 test fixture demonstrates operator-safe usage and pins that the stored value is byte-identical to the input (no silent mutation, no silent redaction — the caller owns sanitization, exactly the #59/#60/#61 `detail`-author contract).

### D3 — `JobClaimState` enum (AC2)

In `reconciliation.rs`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobClaimState {
    Active,
    Pending,
    Blocked,
    PrOpened,
    Done,
    Failed,
    Stale,
    Ambiguous,
    RecoveryNeeded,
}
```

plus `pub fn as_str(&self) -> &'static str` returning the snake_case wire strings `active` / `pending` / `blocked` / `pr_opened` / `done` / `failed` / `stale` / `ambiguous` / `recovery_needed`, and `impl FromStr` (Err on any unknown string — closed set). It is ADDITIVE and SEPARATE from `WorkpadState` (the closed 8 in `workpad.rs`: `claimed`/`planning`/`executing`/`verifying`/`pr_opened`/`pending`/`blocked`/`failed`) and from the free-form `jobs.state` string — do NOT modify or replace either. Add a pure classifier:

```rust
pub fn classify_job(jobs_state: &str, has_pr: bool) -> JobClaimState
```

mapping the existing durable `jobs.state` values: `has_pr == true` OR `jobs_state == "pr_opened"` → `PrOpened`; `"claimed"|"planning"|"executing"|"verifying"|"reviewable"` → `Active`; `"pending"` → `Pending`; `"blocked"` → `Blocked`; `"failed"` → `Failed`; anything else → `Ambiguous`. **`Stale`, `RecoveryNeeded`, and `Done` are reconciliation-derived states — they are NEVER produced by this pure `jobs.state` map** (documented in the fn doc).

### D4 — `LaneState` enum (AC3)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneState {
    Running,
    Pending,
    Crashed,
    Stuck,
    Done,
    Failed,
    Retryable,
    AttachNeeded,
}
```

snake_case serde + `as_str` (`running`/`pending`/`crashed`/`stuck`/`done`/`failed`/`retryable`/`attach_needed`) + `FromStr` (Err on unknown).

### D5 — `ReconciliationDecision` + `RecoveryAction` enums

The AC1 durable decision + recovery action, consumed by #72–#77:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationDecision {
    Proceed,
    Resume,
    Requeue,
    PendingAttach,
    Blocked,
    Failed,
    Done,
}
```

snake_case `as_str` (`proceed`/`resume`/`requeue`/`pending_attach`/`blocked`/`failed`/`done`) + `FromStr`.

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    None,
    WaitRetry,
    ResumeSameWorker,
    Requeue,
    AttachManually,
    Cancel,
    MarkFailed,
}
```

snake_case `as_str` (`none`/`wait_retry`/`resume_same_worker`/`requeue`/`attach_manually`/`cancel`/`mark_failed`) + `FromStr`.

### D6 — Transition helpers (AC4)

A typed error:

```rust
#[derive(Debug, PartialEq)]
pub struct InvalidTransition {
    pub from: String,
    pub to: String,
    pub kind: &'static str,
}
```

**`JobClaimState` transition graph (closed):**

| From | Allowed `to` set |
|---|---|
| `Active` | `Active`, `Stale`, `RecoveryNeeded`, `PrOpened`, `Done`, `Failed`, `Pending`, `Blocked`, `Ambiguous` |
| `Pending` | `Pending`, `Active`, `RecoveryNeeded`, `Failed`, `Ambiguous`, `Done` |
| `Blocked` | `Blocked`, `Active`, `Failed`, `Ambiguous`, `RecoveryNeeded` |
| `PrOpened` | `PrOpened`, `Done`, `Failed`, `Ambiguous` |
| `Stale` | `Stale`, `RecoveryNeeded`, `Active`, `Failed`, `Ambiguous`, `Done` |
| `Ambiguous` | `Ambiguous`, `RecoveryNeeded`, `Failed` |
| `RecoveryNeeded` | `RecoveryNeeded`, `Active`, `Pending`, `Blocked`, `Failed`, `Done`, `Ambiguous` |
| `Done` | (terminal — empty) |
| `Failed` | (terminal — empty) |

Self-transitions are allowed only where listed (re-classification idempotency). **KEY rejections pinned by tests:** `Done`→anything, `Failed`→anything, `PrOpened`→`Active`, `Ambiguous`→`Active` (duplicate-run safety: an ambiguous or PR-opened job must never silently resume as `Active`).

**`LaneState` transition graph (closed):**

| From | Allowed `to` set |
|---|---|
| `Running` | `Running`, `Stuck`, `Crashed`, `Done`, `Failed`, `AttachNeeded` |
| `Pending` | `Pending`, `Running`, `Failed`, `AttachNeeded` |
| `Crashed` | `Crashed`, `Retryable`, `Failed`, `AttachNeeded` |
| `Stuck` | `Stuck`, `Retryable`, `Failed`, `AttachNeeded`, `Running` |
| `Retryable` | `Retryable`, `Running`, `Pending`, `Failed`, `AttachNeeded` |
| `AttachNeeded` | `AttachNeeded`, `Running`, `Failed`, `Done` |
| `Done` | (terminal — empty) |
| `Failed` | (terminal — empty) |

Both enums get `pub fn can_transition_to(self, next: Self) -> bool` and `pub fn try_transition(self, next: Self) -> Result<Self, InvalidTransition>`. `try_transition` returns `Ok(next)` when allowed, else `Err(InvalidTransition { from: self.as_str().into(), to: next.as_str().into(), kind: "<job_claim_state|lane_state>_transition" })`.

**Fixed-runtime preservation (this is HOW AC4 "preserve the fixed Plan → Execute → Verify runtime" is enforced at the state-model layer):**

```rust
pub fn stage_rank(stage: &str) -> Option<u8>
```

→ `plan` = 0, `execute` = 1, `verify` = 2, case-insensitive on the exact lowercase tokens `"plan"`/`"execute"`/`"verify"` that `jobs.stage` stores; `None` for any other token.

```rust
pub fn assert_forward_stage(from: &str, to: &str) -> Result<(), InvalidTransition>
```

rejects any reconciliation stage move where `to_rank < from_rank` (recovery may stay on the same stage or move forward only — NEVER reorder Plan→Execute→Verify). An unknown stage token → `Err` with `kind: "unknown_stage"`. A backward move → `Err` with `kind: "stage_backward"`.

### D7 — state.rs row types + persistence (AC1/AC5/AC7)

In `state.rs` add (mirroring the existing `CooldownRow`/`SelectionRow` read-view + `record_selection` conventions). The new code uses `use crate::reconciliation::{JobClaimState, LaneState, ReconciliationDecision, RecoveryAction};` at the top of the new code block (or fully-qualified paths) and `use std::str::FromStr;` where parsing.

- `pub struct ReconciliationStateRow` with all AC5 reference fields nullable: `job_id: String`, `attempt_id: String`, `issue_number: i64`, `claim_state: JobClaimState`, `lane_state: LaneState`, `decision: ReconciliationDecision`, `recovery_action: RecoveryAction`, `stage: String`, `stage_attempt_id: Option<String>`, `lease_id: Option<String>`, `cooldown_id: Option<String>`, `workpad_comment_id: Option<String>`, `branch_name: Option<String>`, `pr_number: Option<String>`, `pr_url: Option<String>`, `worktree_path: Option<String>`, `container_id: Option<String>`, `session_id: Option<String>`, `reconciled_at: String`, `created_at: String`, `updated_at: String`.
- `pub struct ReconciliationDecisionInput`: `job_id: String`, `attempt_id: String`, `issue_number: i64`, `from_claim_state: Option<JobClaimState>`, `to_claim_state: JobClaimState`, `from_lane_state: Option<LaneState>`, `to_lane_state: LaneState`, `decision: ReconciliationDecision`, `recovery_action: RecoveryAction`, `stage: String`, `stage_attempt_id: Option<String>`, `rationale: String`.
- `pub struct ReconciliationDecisionRow`: `decision_id: String`, then the same fields as `ReconciliationDecisionInput`, then `created_at: String`.
- Async `StateStore` methods, each using the verified peer idiom (`let pool = self.pool.clone();` → `tokio::task::spawn_blocking(move || -> Result<…> { let conn = pool.lock().expect("state store mutex poisoned"); … }).await.context("spawn_blocking <name>")?`; writes open `conn.transaction()`):
  - `upsert_reconciliation_state(&self, r: &ReconciliationStateRow) -> Result<()>` — `INSERT OR REPLACE` on the `job_id` PK; store enums via `.as_str()`.
  - `get_reconciliation_state(&self, job_id: &str) -> Result<Option<ReconciliationStateRow>>` — parse stored strings back via `FromStr`; an unparseable stored enum is a loud `Err`, NOT a silent default.
  - `record_reconciliation_decision(&self, d: &ReconciliationDecisionInput, now: &str) -> Result<String>` — generate `decision_id` via `uuid::Uuid::new_v4()`, append the row, return the id.
  - `list_reconciliation_decisions(&self, job_id: &str) -> Result<Vec<ReconciliationDecisionRow>>` — ordered `created_at ASC, rowid ASC`.

### D8 — CONTEXT.md + e2e smoke + plan tracking

- Add 5 glossary terms to `CONTEXT.md` following the existing `**Term**:` + body + `_Avoid_:` format, in the `## Language` section: **Reconciliation State**, **Job Claim State**, **Lane State**, **Reconciliation Decision**, **Recovery Action**. They state these are Phase 2c additive and DO NOT replace **Workpad State** / **Reason Code**. (Note: an OLD "Reconciliation State" entry exists at the Phase-2a `#51` line — Task 7 REPLACES that single term's body with the Phase-2c durable definition; the surrounding terms are untouched.)
- Create `scripts/test/slice71_e2e.sh` following the EXACT idiom of `scripts/test/slice64_e2e.sh`: `set -Eeuo pipefail`, `OVERMIND_E2E=1` opt-in gate, `[slice71_e2e]` `log`/`ok`/`fail` helpers, `ROOT="$(git rev-parse --show-toplevel)"`. It asserts (a) the new reconciliation tests pass (`cargo test -p overmind reconciliation`), (b) a fresh DB reaches `schema_version == 8` with both new tables present + empty (the new lib migration test), (c) Phase 2a/2b non-regression by chaining the prior `slice64_e2e.sh` exactly as `slice64` chained `slice51`, (d) freeze check: `git diff --stat origin/main -- crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs` is EMPTY. Shellcheck-clean (CI runs `shellcheck` on all `.sh`).
- Track the plan doc: the #64 plan's final task did `git add -A` (which sweeps in the plan file) at commit time; replicate — Task 8's final commit `git add -A` includes this plan file. There is no separate plan index file in this repo.

---

## File Structure

| File | Create/Modify | Responsibility |
|---|---|---|
| `crates/master/src/reconciliation.rs` | **Create** | The entire reconciliation state model: `JobClaimState`, `LaneState`, `ReconciliationDecision`, `RecoveryAction` enums (serde snake_case + `as_str` + `FromStr`), `classify_job`, `InvalidTransition`, `can_transition_to`/`try_transition` for both state enums, `stage_rank`, `assert_forward_stage`, and the module's `#[cfg(test)]` unit tests. |
| `crates/master/src/lib.rs` | **Modify** | One additive line: `pub mod reconciliation;` between `pub mod protocol;` and `pub mod registry;`. |
| `crates/master/src/state.rs` | **Modify (additive only)** | One new `(8, sql)` migration tuple appended to `MIGRATIONS`; one new lib migration test in the `v3_tests` module (the seven in-module `v3_tests` asserts are bumped `7`→`8` here); the three new row structs; one new `impl StateStore` block with the four async persistence methods; a new `#[cfg(test)]` test module for the persistence round-trips. NO change to `jobs`/`JobRow`/`RuntimeFields`/`claim_job`/`set_job_runtime` or any existing migration tuple. |
| `crates/master/tests/*.rs` | **Modify (test-only)** | 8 schema-version `7`→`8` assertion bumps (Task 1 Step 3b) in 5 files: `cooldown_lifecycle`, `heartbeat_db` ×2, `selection_lifecycle` ×3, `handoff_lifecycle`, `dispatch_lifecycle` — these construct a real `StateStore` which always migrates to the highest tuple. |
| `CONTEXT.md` | **Modify** | Replace the Phase-2a "Reconciliation State" glossary body with the Phase-2c durable definition + add 4 new terms (Job Claim State, Lane State, Reconciliation Decision, Recovery Action). |
| `scripts/test/slice71_e2e.sh` | **Create** | The opt-in offline Phase-2c Slice-1 smoke: new tests green + schema v8 + both tables present/empty + Phase-2a/2b non-regression via `slice64_e2e.sh` + the 3-file freeze diff. |

---

## Tasks

### Task 1: Migration v8 — two new reconciliation tables

**Files:**
- Modify: `crates/master/src/state.rs` — append the `(8, sql)` tuple to `MIGRATIONS` (the array currently ends with the `(7, …)` handoff tuple, closing `];` immediately after); add one lib test in the existing `mod v3_tests`.

- [ ] **Step 1: Write the failing migration test**

Append this test to the `mod v3_tests` module in `crates/master/src/state.rs`, immediately after the existing `fn migration_v7_creates_handoff_schema_additively() { … }` test (before the `// ── #62 (Slice 4) ──` comment line):

```rust
    #[test]
    fn migration_v8_creates_reconciliation_schema_additively() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        super::run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 8, "fresh DB ends at v8 (Phase 2c reconciliation state)");
        // both new tables present and empty
        for t in ["reconciliation_state", "reconciliation_decisions"] {
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "table {t} exists after v8");
            let rows: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 0, "table {t} is empty on a fresh DB");
        }
        // both new indexes present
        for ix in [
            "reconciliation_state_issue_idx",
            "reconciliation_decisions_job_idx",
        ] {
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='index' AND name=?1",
                    [ix],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "index {ix} exists after v8");
        }
        // jobs table is BYTE-UNCHANGED: still its 19 v1+v3 columns (no ALTER in v8).
        let jobs_cols: i64 = conn
            .query_row("SELECT count(*) FROM pragma_table_info('jobs')", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(jobs_cols, 19, "jobs still has its 19 v1+v3 columns (no v8 ALTER)");
        // v1-v7 tables still present (strictly additive).
        for t in [
            "workers",
            "jobs",
            "accounts",
            "stage_attempts",
            "account_leases",
            "account_audit_events",
            "account_cooldowns",
            "account_selections",
            "handoff_events",
        ] {
            let m: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(m, 1, "table {t} still present after v8");
        }
    }

    #[test]
    fn migration_v8_is_idempotent_across_three_reruns() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        super::run_migrations(&mut conn).unwrap();
        super::run_migrations(&mut conn).unwrap();
        super::run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 8, "re-running migrations stays at v8");
    }

    #[test]
    fn v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows() {
        // Hand-build a v7 DB (apply MIGRATIONS[..7]), seed Phase-2/2a/2b
        // rows, then run_migrations to v8 and assert every old row is
        // still readable AND the new tables exist (AC7).
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE schema_version (version INTEGER NOT NULL PRIMARY KEY);")
            .unwrap();
        for (v, sql) in &super::MIGRATIONS[..7] {
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_version(version) VALUES (?1)", [v])
                .unwrap();
        }
        // Seed a jobs row (v2 shape).
        conn.execute(
            "INSERT INTO jobs (job_id, attempt_id, issue_number, state,
               workflow_ref, workflow_hash, account, lane, stage,
               workpad_comment_id, created_at, updated_at)
             VALUES ('j71','j71-att-1',71,'executing','w@h','hash','acct-1',
               'lane-0','plan','9001','t0','t0')",
            [],
        )
        .unwrap();
        // Seed an accounts row (v4 shape).
        conn.execute(
            "INSERT INTO accounts (account_id, alias, account_group, provider,
               credential_ref, enabled, weight, max_concurrent_leases,
               tombstoned, created_at, updated_at)
             VALUES ('acct-1','alias-a','group-a','prov','env:TOK',1,1,1,0,'t0','t0')",
            [],
        )
        .unwrap();
        // Seed a stage_attempts row (v4 shape).
        conn.execute(
            "INSERT INTO stage_attempts (stage_attempt_id, job_id, attempt_id,
               issue_number, stage, account_id, created_at)
             VALUES ('sa-1','j71','j71-att-1',71,'plan','acct-1','t0')",
            [],
        )
        .unwrap();
        // Seed an account_leases row (v4 shape).
        conn.execute(
            "INSERT INTO account_leases (lease_id, account_id, job_id,
               attempt_id, stage, stage_attempt_id, account_alias,
               account_group, acquired_at, expires_at)
             VALUES ('le-1','acct-1','j71','j71-att-1','plan','sa-1',
               'alias-a','group-a','t0','t9')",
            [],
        )
        .unwrap();
        // Upgrade to v8.
        super::run_migrations(&mut conn).unwrap();
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 8, "v7 DB upgraded to v8");
        // Every seeded old row still readable.
        let (jstate, jstage): (String, String) = conn
            .query_row(
                "SELECT state, stage FROM jobs WHERE job_id='j71'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(jstate, "executing", "pre-v8 jobs row survived");
        assert_eq!(jstage, "plan");
        let alias: String = conn
            .query_row(
                "SELECT alias FROM accounts WHERE account_id='acct-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(alias, "alias-a", "pre-v8 accounts row survived");
        let sa: String = conn
            .query_row(
                "SELECT stage FROM stage_attempts WHERE stage_attempt_id='sa-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sa, "plan", "pre-v8 stage_attempts row survived");
        let le: String = conn
            .query_row(
                "SELECT account_alias FROM account_leases WHERE lease_id='le-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(le, "alias-a", "pre-v8 account_leases row survived");
        // New tables present and empty.
        for t in ["reconciliation_state", "reconciliation_decisions"] {
            let m: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(m, 1, "new table {t} present after v7->v8 upgrade");
            let rows: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 0, "new table {t} empty after upgrade");
        }
    }
```

Also update the THREE existing fresh-DB version assertions so the suite stays internally consistent (these currently assert `7`; v8 makes a fresh DB end at 8 — these are existing tests in `mod v3_tests`):
- in `fn fresh_db_runs_v1_v2_v3_and_jobs_has_runtime_columns`: change `assert_eq!(version, 7, "fresh DB ends at v7");` → `assert_eq!(version, 8, "fresh DB ends at v8");`
- in `fn v3_is_idempotent_across_reruns`: change `assert_eq!(version, 7, "re-running migrations stays at v7");` → `assert_eq!(version, 8, "re-running migrations stays at v8");`
- in `fn v2_db_upgrades_to_v3_preserving_rows`: change `assert_eq!(version, 7);` → `assert_eq!(version, 8);`
- in `fn migration_v4_creates_phase2b_tables`: change `assert_eq!(version, 7, "fresh DB ends at v7 (Phase 2b execute handoff)");` → `assert_eq!(version, 8, "fresh DB ends at v8 (Phase 2c reconciliation state)");`
- in `fn migration_v5_creates_cooldown_table`: change `assert_eq!(v, 7, "fresh DB ends at v7 (Phase 2b execute handoff)");` → `assert_eq!(v, 8, "fresh DB ends at v8 (Phase 2c reconciliation state)");`
- in `fn migration_v6_creates_selection_schema`: change `assert_eq!(v, 7, "fresh DB ends at v7 (Phase 2b execute handoff)");` → `assert_eq!(v, 8, "fresh DB ends at v8 (Phase 2c reconciliation state)");`
- in `fn migration_v7_creates_handoff_schema_additively`: change `assert_eq!(v, 7, "fresh DB ends at v7 (Phase 2b execute handoff)");` → `assert_eq!(v, 8, "fresh DB ends at v8 (Phase 2c reconciliation state)");`

(All seven were verified at plan-authoring time: they live in `mod v3_tests` in `state.rs`. The schema-version `7` literal needing a bump appears in seven in-module `state.rs` `v3_tests` asserts (these) + eight integration-test asserts in 5 `crates/master/tests/*.rs` files (cooldown_lifecycle, heartbeat_db ×2, selection_lifecycle ×3, handoff_lifecycle, dispatch_lifecycle) — see Task 1 Step 3b; all fifteen are enumerated.)

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --lib state::v3_tests::migration_v8_creates_reconciliation_schema_additively`

Expected: FAIL — `assert_eq!(v, 8, …)` panics with `left: 7, right: 8` (the v8 tuple does not exist yet, so a fresh DB still ends at v7).

- [ ] **Step 3: Append the v8 migration tuple**

In `crates/master/src/state.rs`, locate the end of the `MIGRATIONS: &[(i64, &str)]` array (it currently ends with the `(7, …handoff…)` tuple followed by `];` on its own line). Insert this tuple immediately after the closing `,` of the `(7, …)` tuple and before the `];`:

```rust
    (
        8,
        // Issue #71 (Phase 2c/Slice 1): durable reconciliation state model.
        // ADDITIVE ONLY — NO ALTER of `jobs` or any prior table (the
        // #59 D4 / #60 D6 / #61 v6 / #63 v7 precedent). Two new tables:
        // `reconciliation_state` (one row per job, INSERT-OR-REPLACE on the
        // job_id PK — `reconciled_at` IS the AC1 last-reconciled timestamp,
        // so NO jobs column is needed) and the append-only
        // `reconciliation_decisions` transition log. No FK: the decision
        // log must survive job cleanup (tombstone-not-delete). `rationale`
        // is operator-safe text only (Phase 2c invariant) — the caller
        // owns sanitization; persistence stores it verbatim.
        "CREATE TABLE reconciliation_state (
             job_id              TEXT NOT NULL PRIMARY KEY,
             attempt_id          TEXT NOT NULL,
             issue_number        INTEGER NOT NULL,
             claim_state         TEXT NOT NULL,
             lane_state          TEXT NOT NULL,
             decision            TEXT NOT NULL,
             recovery_action     TEXT NOT NULL,
             stage               TEXT NOT NULL,
             stage_attempt_id    TEXT,
             lease_id            TEXT,
             cooldown_id         TEXT,
             workpad_comment_id  TEXT,
             branch_name         TEXT,
             pr_number           TEXT,
             pr_url              TEXT,
             worktree_path       TEXT,
             container_id        TEXT,
             session_id          TEXT,
             reconciled_at       TEXT NOT NULL,
             created_at          TEXT NOT NULL,
             updated_at          TEXT NOT NULL
         );
         CREATE INDEX reconciliation_state_issue_idx ON reconciliation_state(issue_number);
         CREATE TABLE reconciliation_decisions (
             decision_id         TEXT NOT NULL PRIMARY KEY,
             job_id              TEXT NOT NULL,
             attempt_id          TEXT NOT NULL,
             issue_number        INTEGER NOT NULL,
             from_claim_state    TEXT,
             to_claim_state      TEXT NOT NULL,
             from_lane_state     TEXT,
             to_lane_state       TEXT NOT NULL,
             decision            TEXT NOT NULL,
             recovery_action     TEXT NOT NULL,
             stage               TEXT NOT NULL,
             stage_attempt_id    TEXT,
             rationale           TEXT NOT NULL,
             created_at          TEXT NOT NULL
         );
         CREATE INDEX reconciliation_decisions_job_idx ON reconciliation_decisions(job_id);",
    ),
```

- [ ] **Step 3b: Bump the 8 schema-version assertions in the integration-test suite (they open a real StateStore and observe the new highest migration)**

These are test-only assertion bumps in the `crates/master/tests/*.rs` integration suite. They are SEPARATE from the seven in-module `state.rs` `v3_tests` asserts already handled in Step 1 (leave those as written). Migration v8 makes a fresh DB report `schema_version == 8`; these integration tests construct a real `StateStore` (which always migrates to the highest tuple) and currently assert `7`, so CI (`cargo test --locked --workspace`) would FAIL on them without this step. Make EXACTLY these edits (old → new, verbatim):

1. `crates/master/tests/cooldown_lifecycle.rs:530`
   - OLD: `    assert_eq!(version, 7, "schema_version must be 7 after migration");`
   - NEW: `    assert_eq!(version, 8, "schema_version must be 8 after migration");`
2. `crates/master/tests/heartbeat_db.rs:56`
   - OLD: `    assert_eq!(version, 7); // v7 (Phase 2b execute handoff) added in Issue 63`
   - NEW: `    assert_eq!(version, 8); // v8 (Phase 2c reconciliation state) added in Issue 71`
3. `crates/master/tests/heartbeat_db.rs:81`
   - OLD: `    assert_eq!(version, 7, "second run did NOT bump version"); // v7 (Phase 2b execute handoff) added in Issue 63`
   - NEW: `    assert_eq!(version, 8, "second run did NOT bump version"); // v8 (Phase 2c reconciliation state) added in Issue 71`
4. `crates/master/tests/selection_lifecycle.rs` lines 73–77, the multi-line assert:
   - OLD (verbatim, 5 lines):
     ```
         assert_eq!(
             schema_version(&db_path),
             7,
             "schema_version must be 7 after migration"
         );
     ```
   - NEW:
     ```
         assert_eq!(
             schema_version(&db_path),
             8,
             "schema_version must be 8 after migration"
         );
     ```
5. `crates/master/tests/selection_lifecycle.rs` lines 322–326, same multi-line shape:
   - OLD: `7,` literal + message `"schema_version must be 7 even with no accounts"`
   - NEW: `8,` literal + message `"schema_version must be 8 even with no accounts"`
6. `crates/master/tests/selection_lifecycle.rs` lines 362–366, same multi-line shape:
   - OLD: `7,` literal + message `"schema_version must be 7 with no accounts/policy config"`
   - NEW: `8,` literal + message `"schema_version must be 8 with no accounts/policy config"`
   - (NOTE: the enclosing test fn was originally `no_accounts_or_policy_config_still_v7_and_apis_behave`; per gemini review item 4 it was renamed to `no_accounts_or_policy_config_still_at_current_version_and_apis_behave` for accuracy.)
7. `crates/master/tests/handoff_lifecycle.rs` lines 728–731:
   - OLD (verbatim):
     ```
         // schema is v7.
         assert_eq!(
             count(&db, "SELECT COALESCE(MAX(version),0) FROM schema_version"),
             7
         );
     ```
   - NEW:
     ```
         // schema is v8.
         assert_eq!(
             count(&db, "SELECT COALESCE(MAX(version),0) FROM schema_version"),
             8
         );
     ```
8. `crates/master/tests/dispatch_lifecycle.rs` lines 486–490, the multi-line assert:
   - OLD:
     ```
         assert_eq!(
             schema_version(&db),
             7,
             "dispatch_once must not migrate the schema"
     ```
     (followed by `    );` — only the `7,` literal changes)
   - NEW: change `        7,` → `        8,` (leave the message string `"dispatch_once must not migrate the schema"`; the fn was originally `dispatch_once_no_migration_schema_stays_v7` and its doc comment at line 473 — per gemini review item 2 the fn was renamed to `dispatch_once_no_migration_schema_stays_at_current_version` and the doc comment updated to say "current schema version (v8)" for accuracy).

These are test-only assertion bumps (not frozen runtime modules); they are required because these integration tests construct a real `StateStore` which always migrates to the highest tuple.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib state::v3_tests`

Expected: PASS — all `v3_tests` (including `migration_v8_creates_reconciliation_schema_additively`, `migration_v8_is_idempotent_across_three_reruns`, `v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows`, and the seven updated `v3..v7` version asserts) green, `0 failed`.

Then ALSO run (the 5 files patched in Step 3b — the per-task `--lib` gate alone would NOT catch these integration tests):

`cargo test -p overmind --test cooldown_lifecycle --test heartbeat_db --test selection_lifecycle --test handoff_lifecycle --test dispatch_lifecycle`

Expected: all pass, `0 failed`.

- [ ] **Step 5: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add crates/master/src/state.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model commit -m "Issue 71: state — migration v8 (reconciliation_state + reconciliation_decisions; schema_version 7->8) (Task 1)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

### Task 2: reconciliation.rs skeleton + lib registration + `JobClaimState`

**Files:**
- Create: `crates/master/src/reconciliation.rs`
- Modify: `crates/master/src/lib.rs` — add `pub mod reconciliation;` between `pub mod protocol;` and `pub mod registry;`
- Test: inline `#[cfg(test)] mod tests` in `reconciliation.rs`

- [ ] **Step 1: Write the failing test**

Create `crates/master/src/reconciliation.rs` with ONLY the test module first (so the test fails to compile / fails for the right reason). Write the whole file:

```rust
//! Issue #71 (Phase 2c / Slice 1): the durable reconciliation state model.
//!
//! This module defines + (via `state.rs`) persists the CLOSED state sets
//! and the validated transition helpers that Phase 2c reconciliation
//! (#72-#77) will consume. It implements NO reconciliation execution,
//! NO dispatch wiring, NO restart/worker recovery, and NO change to any
//! Phase 2a/2b runtime behaviour — it is purely additive substrate.
//!
//! These types are ADDITIVE and SEPARATE from the Phase-2 `WorkpadState`
//! (workpad.rs, the closed 8) and the free-form durable `jobs.state`
//! string; they do NOT replace `WorkpadState` or `stage::ReasonCode`.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The reconciliation view of a job's claim lifecycle (AC2). ADDITIVE
/// and SEPARATE from `crate::workpad::WorkpadState` and the free-form
/// `jobs.state` string — it never replaces either. `Stale`,
/// `RecoveryNeeded`, and `Done` are reconciliation-DERIVED states: they
/// are never produced by the pure [`classify_job`] `jobs.state` map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobClaimState {
    Active,
    Pending,
    Blocked,
    PrOpened,
    Done,
    Failed,
    Stale,
    Ambiguous,
    RecoveryNeeded,
}

impl JobClaimState {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            JobClaimState::Active => "active",
            JobClaimState::Pending => "pending",
            JobClaimState::Blocked => "blocked",
            JobClaimState::PrOpened => "pr_opened",
            JobClaimState::Done => "done",
            JobClaimState::Failed => "failed",
            JobClaimState::Stale => "stale",
            JobClaimState::Ambiguous => "ambiguous",
            JobClaimState::RecoveryNeeded => "recovery_needed",
        }
    }
}

impl FromStr for JobClaimState {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "active" => Ok(JobClaimState::Active),
            "pending" => Ok(JobClaimState::Pending),
            "blocked" => Ok(JobClaimState::Blocked),
            "pr_opened" => Ok(JobClaimState::PrOpened),
            "done" => Ok(JobClaimState::Done),
            "failed" => Ok(JobClaimState::Failed),
            "stale" => Ok(JobClaimState::Stale),
            "ambiguous" => Ok(JobClaimState::Ambiguous),
            "recovery_needed" => Ok(JobClaimState::RecoveryNeeded),
            other => Err(format!("unknown JobClaimState: {other:?}")),
        }
    }
}

/// Pure classifier from the existing durable `jobs.state` string (+ a
/// "has a PR" hint) to a [`JobClaimState`]. Total: any unrecognised
/// `jobs.state` maps to `Ambiguous` (never a panic). `Stale`,
/// `RecoveryNeeded`, and `Done` are reconciliation-derived and are
/// NEVER produced here.
pub fn classify_job(jobs_state: &str, has_pr: bool) -> JobClaimState {
    if has_pr || jobs_state == "pr_opened" {
        return JobClaimState::PrOpened;
    }
    match jobs_state {
        "claimed" | "planning" | "executing" | "verifying" | "reviewable" => JobClaimState::Active,
        "pending" => JobClaimState::Pending,
        "blocked" => JobClaimState::Blocked,
        "failed" => JobClaimState::Failed,
        _ => JobClaimState::Ambiguous,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_claim_state_round_trips_as_snake_case() {
        let all = [
            (JobClaimState::Active, "active"),
            (JobClaimState::Pending, "pending"),
            (JobClaimState::Blocked, "blocked"),
            (JobClaimState::PrOpened, "pr_opened"),
            (JobClaimState::Done, "done"),
            (JobClaimState::Failed, "failed"),
            (JobClaimState::Stale, "stale"),
            (JobClaimState::Ambiguous, "ambiguous"),
            (JobClaimState::RecoveryNeeded, "recovery_needed"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(JobClaimState::from_str(s).unwrap(), v, "FromStr {s}");
            // serde JSON uses the same snake_case wire string.
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: JobClaimState = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
    }

    #[test]
    fn job_claim_state_from_str_rejects_unknown() {
        assert!(JobClaimState::from_str("nope").is_err());
        assert!(JobClaimState::from_str("").is_err());
        assert!(JobClaimState::from_str("Active").is_err(), "case-sensitive closed set");
    }

    #[test]
    fn classify_job_maps_jobs_state_values() {
        // has_pr OR pr_opened -> PrOpened
        assert_eq!(classify_job("executing", true), JobClaimState::PrOpened);
        assert_eq!(classify_job("pr_opened", false), JobClaimState::PrOpened);
        assert_eq!(classify_job("anything", true), JobClaimState::PrOpened);
        // active family
        for s in ["claimed", "planning", "executing", "verifying", "reviewable"] {
            assert_eq!(classify_job(s, false), JobClaimState::Active, "{s} -> Active");
        }
        assert_eq!(classify_job("pending", false), JobClaimState::Pending);
        assert_eq!(classify_job("blocked", false), JobClaimState::Blocked);
        assert_eq!(classify_job("failed", false), JobClaimState::Failed);
        // unknown -> Ambiguous (total, never a panic)
        assert_eq!(classify_job("weird-unknown", false), JobClaimState::Ambiguous);
        assert_eq!(classify_job("", false), JobClaimState::Ambiguous);
    }

    #[test]
    fn workpad_state_and_reason_code_are_untouched() {
        // Compile-time proof these Phase-2 closed sets still exist
        // unchanged and JobClaimState is a SEPARATE additive vocabulary.
        let _w = crate::workpad::WorkpadState::PrOpened;
        assert_eq!(crate::workpad::WorkpadState::PrOpened.as_str(), "pr_opened");
        let _r = crate::stage::ReasonCode::InvalidStageOutput;
        assert_eq!(
            crate::stage::ReasonCode::InvalidStageOutput.as_str(),
            "invalid_stage_output"
        );
        // The two vocabularies share the "pr_opened" wire token but are
        // distinct Rust types — this line only compiles if both exist.
        assert_eq!(
            JobClaimState::PrOpened.as_str(),
            crate::workpad::WorkpadState::PrOpened.as_str()
        );
    }
}
```

Then register the module: in `crates/master/src/lib.rs`, between the lines `pub mod protocol;` and `pub mod registry;`, insert `pub mod reconciliation;` so the block reads:

```rust
pub mod pr_lifecycle;
pub mod protocol;
pub mod reconciliation;
pub mod registry;
```

- [ ] **Step 2: Run the test to verify it fails — then passes once the module compiles**

Run: `cargo test -p overmind --lib reconciliation::tests`

Expected on FIRST run before `lib.rs` is edited: FAIL to compile (`unresolved module`). After the `lib.rs` edit in Step 1, this Step's command should be re-run. The implementation in Step 1 is already complete (this task's "test" and "impl" are co-written because the enum + classifier are small and the test references them), so the expected result after the `lib.rs` edit is: PASS — `4 passed; 0 failed`.

- [ ] **Step 3: (Implementation already written in Step 1)**

No additional code. The enum, `as_str`, `FromStr`, and `classify_job` were written alongside the tests in Step 1 (the module is too small to split a meaningfully-failing red step from the impl; the red signal is the compile error before `lib.rs` registration).

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib reconciliation::tests`

Expected: PASS — `test result: ok. 4 passed; 0 failed`.

- [ ] **Step 5: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add crates/master/src/reconciliation.rs crates/master/src/lib.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model commit -m "Issue 71: reconciliation — JobClaimState enum + classify_job + lib.rs registration (Task 2)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

### Task 3: `LaneState` enum

**Files:**
- Modify: `crates/master/src/reconciliation.rs` — add `LaneState` after `classify_job`; add tests to the existing `mod tests`.

- [ ] **Step 1: Write the failing test**

Add this test to the `#[cfg(test)] mod tests` in `crates/master/src/reconciliation.rs` (after `fn workpad_state_and_reason_code_are_untouched`):

```rust
    #[test]
    fn lane_state_round_trips_as_snake_case() {
        let all = [
            (LaneState::Running, "running"),
            (LaneState::Pending, "pending"),
            (LaneState::Crashed, "crashed"),
            (LaneState::Stuck, "stuck"),
            (LaneState::Done, "done"),
            (LaneState::Failed, "failed"),
            (LaneState::Retryable, "retryable"),
            (LaneState::AttachNeeded, "attach_needed"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(LaneState::from_str(s).unwrap(), v, "FromStr {s}");
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: LaneState = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
    }

    #[test]
    fn lane_state_from_str_rejects_unknown() {
        assert!(LaneState::from_str("nope").is_err());
        assert!(LaneState::from_str("").is_err());
        assert!(LaneState::from_str("Running").is_err(), "case-sensitive closed set");
        assert!(LaneState::from_str("attachneeded").is_err(), "exact snake_case only");
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --lib reconciliation::tests::lane_state_round_trips_as_snake_case`

Expected: FAIL to compile — `cannot find type 'LaneState' in this scope`.

- [ ] **Step 3: Write the implementation**

In `crates/master/src/reconciliation.rs`, immediately after the `classify_job` function (before the `#[cfg(test)] mod tests`), add:

```rust
/// The reconciliation view of a lane's runtime liveness (AC3). ADDITIVE
/// substrate consumed by Phase-2c worker/lane recovery (#72-#77); it
/// does not change any Phase-2a/2b lane behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneState {
    Running,
    Pending,
    Crashed,
    Stuck,
    Done,
    Failed,
    Retryable,
    AttachNeeded,
}

impl LaneState {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            LaneState::Running => "running",
            LaneState::Pending => "pending",
            LaneState::Crashed => "crashed",
            LaneState::Stuck => "stuck",
            LaneState::Done => "done",
            LaneState::Failed => "failed",
            LaneState::Retryable => "retryable",
            LaneState::AttachNeeded => "attach_needed",
        }
    }
}

impl FromStr for LaneState {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "running" => Ok(LaneState::Running),
            "pending" => Ok(LaneState::Pending),
            "crashed" => Ok(LaneState::Crashed),
            "stuck" => Ok(LaneState::Stuck),
            "done" => Ok(LaneState::Done),
            "failed" => Ok(LaneState::Failed),
            "retryable" => Ok(LaneState::Retryable),
            "attach_needed" => Ok(LaneState::AttachNeeded),
            other => Err(format!("unknown LaneState: {other:?}")),
        }
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib reconciliation::tests`

Expected: PASS — `6 passed; 0 failed` (the 4 from Task 2 + `lane_state_round_trips_as_snake_case` + `lane_state_from_str_rejects_unknown`).

- [ ] **Step 5: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add crates/master/src/reconciliation.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model commit -m "Issue 71: reconciliation — LaneState enum (as_str/FromStr/serde, 8 variants) (Task 3)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

### Task 4: `ReconciliationDecision` + `RecoveryAction` enums

**Files:**
- Modify: `crates/master/src/reconciliation.rs` — add both enums after `LaneState`; add tests to `mod tests`.

- [ ] **Step 1: Write the failing test**

Add this test to the `#[cfg(test)] mod tests` in `crates/master/src/reconciliation.rs` (after `fn lane_state_from_str_rejects_unknown`):

```rust
    #[test]
    fn reconciliation_decision_round_trips_as_snake_case() {
        let all = [
            (ReconciliationDecision::Proceed, "proceed"),
            (ReconciliationDecision::Resume, "resume"),
            (ReconciliationDecision::Requeue, "requeue"),
            (ReconciliationDecision::PendingAttach, "pending_attach"),
            (ReconciliationDecision::Blocked, "blocked"),
            (ReconciliationDecision::Failed, "failed"),
            (ReconciliationDecision::Done, "done"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(ReconciliationDecision::from_str(s).unwrap(), v, "FromStr {s}");
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: ReconciliationDecision = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
        assert!(ReconciliationDecision::from_str("nope").is_err());
        assert!(ReconciliationDecision::from_str("").is_err());
        assert!(ReconciliationDecision::from_str("Proceed").is_err());
    }

    #[test]
    fn recovery_action_round_trips_as_snake_case() {
        let all = [
            (RecoveryAction::None, "none"),
            (RecoveryAction::WaitRetry, "wait_retry"),
            (RecoveryAction::ResumeSameWorker, "resume_same_worker"),
            (RecoveryAction::Requeue, "requeue"),
            (RecoveryAction::AttachManually, "attach_manually"),
            (RecoveryAction::Cancel, "cancel"),
            (RecoveryAction::MarkFailed, "mark_failed"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(RecoveryAction::from_str(s).unwrap(), v, "FromStr {s}");
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: RecoveryAction = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
        assert!(RecoveryAction::from_str("nope").is_err());
        assert!(RecoveryAction::from_str("").is_err());
        assert!(RecoveryAction::from_str("None").is_err());
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --lib reconciliation::tests::reconciliation_decision_round_trips_as_snake_case`

Expected: FAIL to compile — `cannot find type 'ReconciliationDecision' in this scope`.

- [ ] **Step 3: Write the implementation**

In `crates/master/src/reconciliation.rs`, immediately after the `LaneState` block (the `impl FromStr for LaneState` block, before `#[cfg(test)] mod tests`), add:

```rust
/// The durable reconciliation decision for a job (AC1). Recorded in
/// `reconciliation_state.decision` / `reconciliation_decisions.decision`
/// and consumed by Phase-2c (#72-#77); #71 only defines + persists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationDecision {
    Proceed,
    Resume,
    Requeue,
    PendingAttach,
    Blocked,
    Failed,
    Done,
}

impl ReconciliationDecision {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            ReconciliationDecision::Proceed => "proceed",
            ReconciliationDecision::Resume => "resume",
            ReconciliationDecision::Requeue => "requeue",
            ReconciliationDecision::PendingAttach => "pending_attach",
            ReconciliationDecision::Blocked => "blocked",
            ReconciliationDecision::Failed => "failed",
            ReconciliationDecision::Done => "done",
        }
    }
}

impl FromStr for ReconciliationDecision {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "proceed" => Ok(ReconciliationDecision::Proceed),
            "resume" => Ok(ReconciliationDecision::Resume),
            "requeue" => Ok(ReconciliationDecision::Requeue),
            "pending_attach" => Ok(ReconciliationDecision::PendingAttach),
            "blocked" => Ok(ReconciliationDecision::Blocked),
            "failed" => Ok(ReconciliationDecision::Failed),
            "done" => Ok(ReconciliationDecision::Done),
            other => Err(format!("unknown ReconciliationDecision: {other:?}")),
        }
    }
}

/// The durable recovery action a reconciliation decision selects (AC1).
/// Recorded in `reconciliation_state.recovery_action` and consumed by
/// Phase-2c worker/lane recovery (#72-#77); #71 only defines + persists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    None,
    WaitRetry,
    ResumeSameWorker,
    Requeue,
    AttachManually,
    Cancel,
    MarkFailed,
}

impl RecoveryAction {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            RecoveryAction::None => "none",
            RecoveryAction::WaitRetry => "wait_retry",
            RecoveryAction::ResumeSameWorker => "resume_same_worker",
            RecoveryAction::Requeue => "requeue",
            RecoveryAction::AttachManually => "attach_manually",
            RecoveryAction::Cancel => "cancel",
            RecoveryAction::MarkFailed => "mark_failed",
        }
    }
}

impl FromStr for RecoveryAction {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(RecoveryAction::None),
            "wait_retry" => Ok(RecoveryAction::WaitRetry),
            "resume_same_worker" => Ok(RecoveryAction::ResumeSameWorker),
            "requeue" => Ok(RecoveryAction::Requeue),
            "attach_manually" => Ok(RecoveryAction::AttachManually),
            "cancel" => Ok(RecoveryAction::Cancel),
            "mark_failed" => Ok(RecoveryAction::MarkFailed),
            other => Err(format!("unknown RecoveryAction: {other:?}")),
        }
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib reconciliation::tests`

Expected: PASS — `8 passed; 0 failed` (6 prior + `reconciliation_decision_round_trips_as_snake_case` + `recovery_action_round_trips_as_snake_case`).

- [ ] **Step 5: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add crates/master/src/reconciliation.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model commit -m "Issue 71: reconciliation — ReconciliationDecision + RecoveryAction enums (Task 4)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

### Task 5: Transition helpers — `InvalidTransition`, `can_transition_to`/`try_transition`, `stage_rank`, `assert_forward_stage`

**Files:**
- Modify: `crates/master/src/reconciliation.rs` — add `InvalidTransition`, the two `impl` transition blocks, `stage_rank`, `assert_forward_stage`; add tests to `mod tests`.

- [ ] **Step 1: Write the failing test**

Add these tests to the `#[cfg(test)] mod tests` in `crates/master/src/reconciliation.rs` (after `fn recovery_action_round_trips_as_snake_case`):

```rust
    // Helper: every variant of JobClaimState (for exhaustive matrix tests).
    const JCS_ALL: [JobClaimState; 9] = [
        JobClaimState::Active,
        JobClaimState::Pending,
        JobClaimState::Blocked,
        JobClaimState::PrOpened,
        JobClaimState::Done,
        JobClaimState::Failed,
        JobClaimState::Stale,
        JobClaimState::Ambiguous,
        JobClaimState::RecoveryNeeded,
    ];
    const LS_ALL: [LaneState; 8] = [
        LaneState::Running,
        LaneState::Pending,
        LaneState::Crashed,
        LaneState::Stuck,
        LaneState::Done,
        LaneState::Failed,
        LaneState::Retryable,
        LaneState::AttachNeeded,
    ];

    fn jcs_allowed(from: JobClaimState) -> &'static [JobClaimState] {
        use JobClaimState::*;
        match from {
            Active => &[Active, Stale, RecoveryNeeded, PrOpened, Done, Failed, Pending, Blocked, Ambiguous],
            Pending => &[Pending, Active, RecoveryNeeded, Failed, Ambiguous, Done],
            Blocked => &[Blocked, Active, Failed, Ambiguous, RecoveryNeeded],
            PrOpened => &[PrOpened, Done, Failed, Ambiguous],
            Stale => &[Stale, RecoveryNeeded, Active, Failed, Ambiguous, Done],
            Ambiguous => &[Ambiguous, RecoveryNeeded, Failed],
            RecoveryNeeded => &[RecoveryNeeded, Active, Pending, Blocked, Failed, Done, Ambiguous],
            Done => &[],
            Failed => &[],
        }
    }

    fn ls_allowed(from: LaneState) -> &'static [LaneState] {
        use LaneState::*;
        match from {
            Running => &[Running, Stuck, Crashed, Done, Failed, AttachNeeded],
            Pending => &[Pending, Running, Failed, AttachNeeded],
            Crashed => &[Crashed, Retryable, Failed, AttachNeeded],
            Stuck => &[Stuck, Retryable, Failed, AttachNeeded, Running],
            Retryable => &[Retryable, Running, Pending, Failed, AttachNeeded],
            AttachNeeded => &[AttachNeeded, Running, Failed, Done],
            Done => &[],
            Failed => &[],
        }
    }

    #[test]
    fn job_claim_state_transition_matrix_is_exactly_the_closed_graph() {
        for from in JCS_ALL {
            let allowed = jcs_allowed(from);
            for to in JCS_ALL {
                let expect = allowed.contains(&to);
                assert_eq!(
                    from.can_transition_to(to),
                    expect,
                    "{from:?}->{to:?} can_transition_to mismatch (expect {expect})"
                );
                match from.try_transition(to) {
                    Ok(got) => {
                        assert!(expect, "{from:?}->{to:?} unexpectedly Ok");
                        assert_eq!(got, to, "try_transition returns the next state");
                    }
                    Err(e) => {
                        assert!(!expect, "{from:?}->{to:?} unexpectedly Err");
                        assert_eq!(e.from, from.as_str());
                        assert_eq!(e.to, to.as_str());
                        assert_eq!(e.kind, "job_claim_state_transition");
                    }
                }
            }
        }
    }

    #[test]
    fn job_claim_state_key_rejections_are_pinned() {
        // Terminal states reject everything (including self).
        for to in JCS_ALL {
            assert!(!JobClaimState::Done.can_transition_to(to), "Done->{to:?} must reject");
            assert!(!JobClaimState::Failed.can_transition_to(to), "Failed->{to:?} must reject");
        }
        // Duplicate-run safety: a PR-opened or ambiguous job must never
        // silently resume as Active.
        assert!(!JobClaimState::PrOpened.can_transition_to(JobClaimState::Active));
        assert!(!JobClaimState::Ambiguous.can_transition_to(JobClaimState::Active));
        assert!(JobClaimState::PrOpened.try_transition(JobClaimState::Active).is_err());
        assert!(JobClaimState::Ambiguous.try_transition(JobClaimState::Active).is_err());
    }

    #[test]
    fn lane_state_transition_matrix_is_exactly_the_closed_graph() {
        for from in LS_ALL {
            let allowed = ls_allowed(from);
            for to in LS_ALL {
                let expect = allowed.contains(&to);
                assert_eq!(
                    from.can_transition_to(to),
                    expect,
                    "{from:?}->{to:?} can_transition_to mismatch (expect {expect})"
                );
                match from.try_transition(to) {
                    Ok(got) => {
                        assert!(expect, "{from:?}->{to:?} unexpectedly Ok");
                        assert_eq!(got, to);
                    }
                    Err(e) => {
                        assert!(!expect, "{from:?}->{to:?} unexpectedly Err");
                        assert_eq!(e.from, from.as_str());
                        assert_eq!(e.to, to.as_str());
                        assert_eq!(e.kind, "lane_state_transition");
                    }
                }
            }
        }
    }

    #[test]
    fn lane_state_terminal_states_reject_everything() {
        for to in LS_ALL {
            assert!(!LaneState::Done.can_transition_to(to), "Done->{to:?} must reject");
            assert!(!LaneState::Failed.can_transition_to(to), "Failed->{to:?} must reject");
        }
    }

    #[test]
    fn stage_rank_is_plan_execute_verify_only() {
        assert_eq!(stage_rank("plan"), Some(0));
        assert_eq!(stage_rank("execute"), Some(1));
        assert_eq!(stage_rank("verify"), Some(2));
        // case-insensitive
        assert_eq!(stage_rank("PLAN"), Some(0));
        assert_eq!(stage_rank("Execute"), Some(1));
        assert_eq!(stage_rank("VeRiFy"), Some(2));
        // anything else -> None
        assert_eq!(stage_rank("review"), None);
        assert_eq!(stage_rank(""), None);
        assert_eq!(stage_rank("plan2"), None);
    }

    #[test]
    fn assert_forward_stage_is_forward_only_and_rejects_unknown() {
        // same stage Ok (recovery may stay)
        assert!(assert_forward_stage("plan", "plan").is_ok());
        assert!(assert_forward_stage("verify", "verify").is_ok());
        // forward Ok
        assert!(assert_forward_stage("plan", "execute").is_ok());
        assert!(assert_forward_stage("plan", "verify").is_ok());
        assert!(assert_forward_stage("execute", "verify").is_ok());
        // backward rejected (never reorder Plan->Execute->Verify)
        let e = assert_forward_stage("verify", "execute").unwrap_err();
        assert_eq!(e.kind, "stage_backward");
        assert_eq!(e.from, "verify");
        assert_eq!(e.to, "execute");
        assert!(assert_forward_stage("execute", "plan").is_err());
        assert!(assert_forward_stage("verify", "plan").is_err());
        // unknown stage token -> Err with kind "unknown_stage"
        let u = assert_forward_stage("plan", "review").unwrap_err();
        assert_eq!(u.kind, "unknown_stage");
        assert!(assert_forward_stage("bogus", "execute").is_err());
        assert_eq!(
            assert_forward_stage("bogus", "execute").unwrap_err().kind,
            "unknown_stage"
        );
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --lib reconciliation::tests::stage_rank_is_plan_execute_verify_only`

Expected: FAIL to compile — `cannot find function 'stage_rank' in this scope` (and the matrix tests fail to compile on `can_transition_to`/`try_transition`/`InvalidTransition`).

- [ ] **Step 3: Write the implementation**

In `crates/master/src/reconciliation.rs`, immediately after the `impl FromStr for RecoveryAction` block (before `#[cfg(test)] mod tests`), add:

```rust
/// A rejected reconciliation transition. `kind` is a stable, closed
/// machine tag (`job_claim_state_transition` / `lane_state_transition`
/// / `stage_backward` / `unknown_stage`) — never free-text prose.
#[derive(Debug, PartialEq)]
pub struct InvalidTransition {
    pub from: String,
    pub to: String,
    pub kind: &'static str,
}

impl JobClaimState {
    /// `true` iff `next` is in this state's closed allowed set (D6).
    /// `Done`/`Failed` are terminal (reject everything, incl. self).
    pub fn can_transition_to(self, next: JobClaimState) -> bool {
        use JobClaimState::*;
        let allowed: &[JobClaimState] = match self {
            Active => &[Active, Stale, RecoveryNeeded, PrOpened, Done, Failed, Pending, Blocked, Ambiguous],
            Pending => &[Pending, Active, RecoveryNeeded, Failed, Ambiguous, Done],
            Blocked => &[Blocked, Active, Failed, Ambiguous, RecoveryNeeded],
            PrOpened => &[PrOpened, Done, Failed, Ambiguous],
            Stale => &[Stale, RecoveryNeeded, Active, Failed, Ambiguous, Done],
            Ambiguous => &[Ambiguous, RecoveryNeeded, Failed],
            RecoveryNeeded => &[RecoveryNeeded, Active, Pending, Blocked, Failed, Done, Ambiguous],
            Done => &[],
            Failed => &[],
        };
        allowed.contains(&next)
    }

    /// `Ok(next)` when [`Self::can_transition_to`] allows it, else a
    /// typed [`InvalidTransition`] (`kind = "job_claim_state_transition"`).
    pub fn try_transition(self, next: JobClaimState) -> Result<JobClaimState, InvalidTransition> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(InvalidTransition {
                from: self.as_str().to_string(),
                to: next.as_str().to_string(),
                kind: "job_claim_state_transition",
            })
        }
    }
}

impl LaneState {
    /// `true` iff `next` is in this state's closed allowed set (D6).
    /// `Done`/`Failed` are terminal (reject everything, incl. self).
    pub fn can_transition_to(self, next: LaneState) -> bool {
        use LaneState::*;
        let allowed: &[LaneState] = match self {
            Running => &[Running, Stuck, Crashed, Done, Failed, AttachNeeded],
            Pending => &[Pending, Running, Failed, AttachNeeded],
            Crashed => &[Crashed, Retryable, Failed, AttachNeeded],
            Stuck => &[Stuck, Retryable, Failed, AttachNeeded, Running],
            Retryable => &[Retryable, Running, Pending, Failed, AttachNeeded],
            AttachNeeded => &[AttachNeeded, Running, Failed, Done],
            Done => &[],
            Failed => &[],
        };
        allowed.contains(&next)
    }

    /// `Ok(next)` when [`Self::can_transition_to`] allows it, else a
    /// typed [`InvalidTransition`] (`kind = "lane_state_transition"`).
    pub fn try_transition(self, next: LaneState) -> Result<LaneState, InvalidTransition> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(InvalidTransition {
                from: self.as_str().to_string(),
                to: next.as_str().to_string(),
                kind: "lane_state_transition",
            })
        }
    }
}

/// Rank of the fixed Phase-2a runtime stages: `plan`=0, `execute`=1,
/// `verify`=2. Case-insensitive over the exact lowercase tokens
/// `jobs.stage` stores; any other token is `None`. This is the
/// state-model encoding of the FIXED Plan -> Execute -> Verify runtime.
pub fn stage_rank(stage: &str) -> Option<u8> {
    match stage.to_ascii_lowercase().as_str() {
        "plan" => Some(0),
        "execute" => Some(1),
        "verify" => Some(2),
        _ => None,
    }
}

/// Enforce the FIXED Plan -> Execute -> Verify runtime at the
/// state-model layer (AC4): a reconciliation stage move may stay on the
/// same stage or move FORWARD only; it may NEVER reorder the runtime.
/// An unknown stage token on either side is a hard error
/// (`kind = "unknown_stage"`); a backward move is `kind =
/// "stage_backward"`.
pub fn assert_forward_stage(from: &str, to: &str) -> Result<(), InvalidTransition> {
    let from_rank = stage_rank(from).ok_or_else(|| InvalidTransition {
        from: from.to_string(),
        to: to.to_string(),
        kind: "unknown_stage",
    })?;
    let to_rank = stage_rank(to).ok_or_else(|| InvalidTransition {
        from: from.to_string(),
        to: to.to_string(),
        kind: "unknown_stage",
    })?;
    if to_rank < from_rank {
        return Err(InvalidTransition {
            from: from.to_string(),
            to: to.to_string(),
            kind: "stage_backward",
        });
    }
    Ok(())
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib reconciliation::tests`

Expected: PASS — `14 passed; 0 failed` (8 prior + the 6 added here: `job_claim_state_transition_matrix_is_exactly_the_closed_graph`, `job_claim_state_key_rejections_are_pinned`, `lane_state_transition_matrix_is_exactly_the_closed_graph`, `lane_state_terminal_states_reject_everything`, `stage_rank_is_plan_execute_verify_only`, `assert_forward_stage_is_forward_only_and_rejects_unknown`).

- [ ] **Step 5: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add crates/master/src/reconciliation.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model commit -m "Issue 71: reconciliation — InvalidTransition + can/try_transition + stage_rank/assert_forward_stage (AC4) (Task 5)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

### Task 6: state.rs row structs + 4 persistence methods

**Files:**
- Modify: `crates/master/src/state.rs` — add the three row structs (near the other read-view structs, e.g. after `HandoffEventRow`), a new `impl StateStore { … }` block (after the existing impl blocks, near the bottom before the `MIGRATIONS` const), and a new `#[cfg(test)] mod recon_tests` (sibling to `mod v3_tests`).

- [ ] **Step 1: Write the failing test**

Add a new test module at the END of `crates/master/src/state.rs` (after the closing `}` of `mod v3_tests`):

```rust
#[cfg(test)]
mod recon_tests {
    use super::*;
    use crate::reconciliation::{
        JobClaimState, LaneState, ReconciliationDecision, RecoveryAction,
    };

    fn full_row(job: &str) -> ReconciliationStateRow {
        ReconciliationStateRow {
            job_id: job.to_string(),
            attempt_id: format!("{job}-att-1"),
            issue_number: 71,
            claim_state: JobClaimState::Active,
            lane_state: LaneState::Running,
            decision: ReconciliationDecision::Proceed,
            recovery_action: RecoveryAction::None,
            stage: "plan".to_string(),
            stage_attempt_id: Some("sa-1".to_string()),
            lease_id: Some("le-1".to_string()),
            cooldown_id: Some("cd-1".to_string()),
            workpad_comment_id: Some("9001".to_string()),
            branch_name: Some("overmind/issue-71".to_string()),
            pr_number: Some("123".to_string()),
            pr_url: Some("https://github.com/x/y/pull/123".to_string()),
            worktree_path: Some("/tmp/wt/issue-71".to_string()),
            container_id: Some("ctr-abc".to_string()),
            session_id: Some("sess-xyz".to_string()),
            reconciled_at: "2026-05-19T00:00:00.000Z".to_string(),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
        }
    }

    #[tokio::test]
    async fn upsert_then_get_round_trips_all_ac5_reference_fields() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let r = full_row("job-a");
        store.upsert_reconciliation_state(&r).await.unwrap();
        let got = store
            .get_reconciliation_state("job-a")
            .await
            .unwrap()
            .expect("row present");
        assert_eq!(got.job_id, "job-a");
        assert_eq!(got.attempt_id, "job-a-att-1");
        assert_eq!(got.issue_number, 71);
        assert_eq!(got.claim_state, JobClaimState::Active);
        assert_eq!(got.lane_state, LaneState::Running);
        assert_eq!(got.decision, ReconciliationDecision::Proceed);
        assert_eq!(got.recovery_action, RecoveryAction::None);
        assert_eq!(got.stage, "plan");
        assert_eq!(got.stage_attempt_id.as_deref(), Some("sa-1"));
        assert_eq!(got.lease_id.as_deref(), Some("le-1"));
        assert_eq!(got.cooldown_id.as_deref(), Some("cd-1"));
        assert_eq!(got.workpad_comment_id.as_deref(), Some("9001"));
        assert_eq!(got.branch_name.as_deref(), Some("overmind/issue-71"));
        assert_eq!(got.pr_number.as_deref(), Some("123"));
        assert_eq!(
            got.pr_url.as_deref(),
            Some("https://github.com/x/y/pull/123")
        );
        assert_eq!(got.worktree_path.as_deref(), Some("/tmp/wt/issue-71"));
        assert_eq!(got.container_id.as_deref(), Some("ctr-abc"));
        assert_eq!(got.session_id.as_deref(), Some("sess-xyz"));
        assert_eq!(got.reconciled_at, "2026-05-19T00:00:00.000Z");
    }

    #[tokio::test]
    async fn upsert_then_get_round_trips_with_all_optional_fields_none() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let mut r = full_row("job-b");
        r.stage_attempt_id = None;
        r.lease_id = None;
        r.cooldown_id = None;
        r.workpad_comment_id = None;
        r.branch_name = None;
        r.pr_number = None;
        r.pr_url = None;
        r.worktree_path = None;
        r.container_id = None;
        r.session_id = None;
        r.claim_state = JobClaimState::RecoveryNeeded;
        r.lane_state = LaneState::AttachNeeded;
        r.decision = ReconciliationDecision::PendingAttach;
        r.recovery_action = RecoveryAction::AttachManually;
        store.upsert_reconciliation_state(&r).await.unwrap();
        let got = store
            .get_reconciliation_state("job-b")
            .await
            .unwrap()
            .expect("row present");
        assert_eq!(got.claim_state, JobClaimState::RecoveryNeeded);
        assert_eq!(got.lane_state, LaneState::AttachNeeded);
        assert_eq!(got.decision, ReconciliationDecision::PendingAttach);
        assert_eq!(got.recovery_action, RecoveryAction::AttachManually);
        assert_eq!(got.stage_attempt_id, None);
        assert_eq!(got.lease_id, None);
        assert_eq!(got.cooldown_id, None);
        assert_eq!(got.workpad_comment_id, None);
        assert_eq!(got.branch_name, None);
        assert_eq!(got.pr_number, None);
        assert_eq!(got.pr_url, None);
        assert_eq!(got.worktree_path, None);
        assert_eq!(got.container_id, None);
        assert_eq!(got.session_id, None);
    }

    #[tokio::test]
    async fn upsert_reconciliation_state_is_idempotent_preserving_created_at() {
        // (per gemini review item 1: renamed from upsert_is_insert_or_replace_on_job_id_pk
        // and extended to assert created_at preservation; SQL changed to ON CONFLICT DO UPDATE)
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let mut r1 = full_row("job-c");
        r1.created_at = "2026-05-19T00:00:00.000Z".to_string();
        r1.updated_at = "2026-05-19T00:00:00.000Z".to_string();
        store.upsert_reconciliation_state(&r1).await.unwrap();
        let mut r2 = full_row("job-c");
        r2.claim_state = JobClaimState::Stale;
        r2.lane_state = LaneState::Crashed;
        r2.decision = ReconciliationDecision::Requeue;
        r2.reconciled_at = "2026-05-19T01:00:00.000Z".to_string();
        r2.created_at = "2026-05-19T99:00:00.000Z".to_string(); // intentionally "later"
        r2.updated_at = "2026-05-19T01:00:00.000Z".to_string();
        store.upsert_reconciliation_state(&r2).await.unwrap();
        let got = store
            .get_reconciliation_state("job-c")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.claim_state, JobClaimState::Stale, "upsert, not duplicate");
        assert_eq!(got.lane_state, LaneState::Crashed);
        assert_eq!(got.decision, ReconciliationDecision::Requeue);
        assert_eq!(got.reconciled_at, "2026-05-19T01:00:00.000Z");
        assert_eq!(got.updated_at, "2026-05-19T01:00:00.000Z");
        assert_eq!(got.created_at, "2026-05-19T00:00:00.000Z",
            "created_at must be preserved from the first upsert");
        // Exactly one row for the PK.
        let n = store
            .list_reconciliation_decisions("job-c")
            .await
            .unwrap()
            .len();
        assert_eq!(n, 0, "upsert never writes a decision row");
    }

    #[tokio::test]
    async fn get_missing_job_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        assert!(store
            .get_reconciliation_state("nope")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn record_then_list_decisions_in_created_then_rowid_order() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let mk = |to_claim: JobClaimState, to_lane: LaneState| ReconciliationDecisionInput {
            job_id: "job-d".to_string(),
            attempt_id: "job-d-att-1".to_string(),
            issue_number: 71,
            from_claim_state: Some(JobClaimState::Active),
            to_claim_state: to_claim,
            from_lane_state: Some(LaneState::Running),
            to_lane_state: to_lane,
            decision: ReconciliationDecision::Proceed,
            recovery_action: RecoveryAction::None,
            stage: "plan".to_string(),
            stage_attempt_id: Some("sa-1".to_string()),
            // Operator-safe rationale ONLY (Phase 2c invariant): no raw
            // account id, no credential, no provider error, no email,
            // no billing/quota, no logs.
            rationale: "lane heartbeat fresh; proceeding".to_string(),
        };
        // Same `now` so ordering must fall back to rowid ASC.
        let now = "2026-05-19T00:00:00.000Z";
        let id1 = store
            .record_reconciliation_decision(&mk(JobClaimState::Stale, LaneState::Stuck), now)
            .await
            .unwrap();
        let id2 = store
            .record_reconciliation_decision(
                &mk(JobClaimState::RecoveryNeeded, LaneState::Retryable),
                now,
            )
            .await
            .unwrap();
        assert_ne!(id1, id2, "each decision gets a fresh uuid");
        let rows = store.list_reconciliation_decisions("job-d").await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].decision_id, id1, "created_at ASC, rowid ASC");
        assert_eq!(rows[1].decision_id, id2);
        assert_eq!(rows[0].to_claim_state, JobClaimState::Stale);
        assert_eq!(rows[0].to_lane_state, LaneState::Stuck);
        assert_eq!(rows[0].from_claim_state, Some(JobClaimState::Active));
        assert_eq!(rows[0].from_lane_state, Some(LaneState::Running));
        assert_eq!(rows[0].decision, ReconciliationDecision::Proceed);
        assert_eq!(rows[0].recovery_action, RecoveryAction::None);
        assert_eq!(rows[0].stage, "plan");
        assert_eq!(rows[0].stage_attempt_id.as_deref(), Some("sa-1"));
        // Operator-safe rationale is stored VERBATIM (no silent
        // transform / redaction — the caller owns sanitization).
        assert_eq!(rows[0].rationale, "lane heartbeat fresh; proceeding");
        assert_eq!(rows[0].created_at, now);
        assert_eq!(rows[1].to_claim_state, JobClaimState::RecoveryNeeded);
        assert_eq!(rows[1].to_lane_state, LaneState::Retryable);
        // None from-states round-trip too.
        let mut none_from = mk(JobClaimState::Failed, LaneState::Failed);
        none_from.from_claim_state = None;
        none_from.from_lane_state = None;
        store
            .record_reconciliation_decision(&none_from, "2026-05-19T02:00:00.000Z")
            .await
            .unwrap();
        let rows2 = store.list_reconciliation_decisions("job-d").await.unwrap();
        assert_eq!(rows2.len(), 3);
        assert_eq!(rows2[2].from_claim_state, None);
        assert_eq!(rows2[2].from_lane_state, None);
    }

    #[tokio::test]
    async fn get_with_unparseable_stored_enum_is_a_loud_err_not_a_silent_default() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let r = full_row("job-e");
        store.upsert_reconciliation_state(&r).await.unwrap();
        // Corrupt the stored claim_state to an out-of-set token using a
        // separate raw connection on the same DB file.
        {
            let conn = rusqlite::Connection::open(dir.path().join("state.db")).unwrap();
            conn.execute(
                "UPDATE reconciliation_state SET claim_state='not_a_state' WHERE job_id='job-e'",
                [],
            )
            .unwrap();
        }
        let err = store.get_reconciliation_state("job-e").await;
        assert!(
            err.is_err(),
            "an unparseable stored enum must be a loud Err, never a silent default"
        );
    }

    #[tokio::test]
    async fn ac7_phase2_seeded_rows_coexist_with_reconciliation_rows() {
        // A v8 DB (StateStore::open runs all migrations) with a Phase-2
        // jobs row AND a reconciliation_state row for the SAME job — both
        // readable, neither corrupts the other (AC7).
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        let jr = JobRow {
            job_id: "job-f".to_string(),
            attempt_id: "job-f-att-1".to_string(),
            issue_number: 71,
            state: "executing".to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-1".to_string(),
            lane: "lane-0".to_string(),
            stage: "plan".to_string(),
            workpad_comment_id: "9001".to_string(),
            created_at: "2026-05-19T00:00:00Z".to_string(),
            updated_at: "2026-05-19T00:00:00Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        };
        store.claim_job(&jr).await.unwrap();
        store
            .upsert_reconciliation_state(&full_row("job-f"))
            .await
            .unwrap();
        // The Phase-2 jobs row is unchanged and still readable.
        let back = store.find_job_by_issue(71).await.unwrap().unwrap();
        assert_eq!(back.job_id, "job-f");
        assert_eq!(back.state, "executing");
        assert_eq!(back.stage, "plan");
        // The reconciliation row is independently readable.
        let rec = store
            .get_reconciliation_state("job-f")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rec.job_id, "job-f");
        assert_eq!(rec.claim_state, JobClaimState::Active);
    }
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p overmind --lib recon_tests::upsert_then_get_round_trips_all_ac5_reference_fields`

Expected: FAIL to compile — `cannot find type 'ReconciliationStateRow' in this scope` / `no method named 'upsert_reconciliation_state'`.

- [ ] **Step 3: Write the implementation**

**3a — the three row structs.** In `crates/master/src/state.rs`, immediately after the `pub struct HandoffEventRow { … }` definition (the last read-view struct before `impl StateStore {`), add:

```rust
/// A persisted `reconciliation_state` row (#71 Phase 2c / Slice 1).
/// One row per job (job_id PK; INSERT-OR-REPLACE). All AC5 reference
/// fields are nullable — `reconciled_at` IS the AC1 last-reconciled
/// timestamp. Enums are stored via their `.as_str()` and parsed back
/// via `FromStr` (an unparseable stored token is a loud read error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationStateRow {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub claim_state: crate::reconciliation::JobClaimState,
    pub lane_state: crate::reconciliation::LaneState,
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub stage: String,
    pub stage_attempt_id: Option<String>,
    pub lease_id: Option<String>,
    pub cooldown_id: Option<String>,
    pub workpad_comment_id: Option<String>,
    pub branch_name: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub worktree_path: Option<String>,
    pub container_id: Option<String>,
    pub session_id: Option<String>,
    pub reconciled_at: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Input to [`StateStore::record_reconciliation_decision`] — one
/// append-only `reconciliation_decisions` transition-log row. `decision_id`
/// and `created_at` are assigned by the store. `rationale` is
/// operator-safe text ONLY (Phase 2c invariant): never raw account ids,
/// credentials, provider errors, emails, billing/quota, or logs. The
/// store does NOT transform it — the caller owns sanitization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationDecisionInput {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub from_claim_state: Option<crate::reconciliation::JobClaimState>,
    pub to_claim_state: crate::reconciliation::JobClaimState,
    pub from_lane_state: Option<crate::reconciliation::LaneState>,
    pub to_lane_state: crate::reconciliation::LaneState,
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub stage: String,
    pub stage_attempt_id: Option<String>,
    pub rationale: String,
}

/// A persisted `reconciliation_decisions` row (read view, #71 AC1/AC6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationDecisionRow {
    pub decision_id: String,
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub from_claim_state: Option<crate::reconciliation::JobClaimState>,
    pub to_claim_state: crate::reconciliation::JobClaimState,
    pub from_lane_state: Option<crate::reconciliation::LaneState>,
    pub to_lane_state: crate::reconciliation::LaneState,
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery_action: crate::reconciliation::RecoveryAction,
    pub stage: String,
    pub stage_attempt_id: Option<String>,
    pub rationale: String,
    pub created_at: String,
}
```

**3b — the four async methods.** In `crates/master/src/state.rs`, add a NEW `impl StateStore` block immediately before `const MIGRATIONS: &[(i64, &str)] = &[` (state.rs:2454), after the last existing `impl StateStore` block (do not split an existing impl block). The block:

```rust
impl StateStore {
    /// #71 (Phase 2c / Slice 1): upsert the single reconciliation-state
    /// row for a job. Enums are stored via `.as_str()`. `reconciled_at` IS
    /// the AC1 last-reconciled timestamp (no `jobs` column needed). Strictly
    /// additive — touches only the v8 `reconciliation_state` table.
    ///
    /// Uses `INSERT … ON CONFLICT(job_id) DO UPDATE` to preserve the
    /// original `created_at` on every subsequent upsert (consistent with
    /// the repo idiom in `upsert_worker` / `sync_accounts`).
    pub async fn upsert_reconciliation_state(
        &self,
        r: &ReconciliationStateRow,
    ) -> Result<()> {
        use rusqlite::params;
        let pool = self.pool.clone();
        let r = r.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn
                .transaction()
                .context("begin upsert_reconciliation_state tx")?;
            tx.execute(
                "INSERT INTO reconciliation_state
                   (job_id, attempt_id, issue_number, claim_state,
                    lane_state, decision, recovery_action, stage,
                    stage_attempt_id, lease_id, cooldown_id,
                    workpad_comment_id, branch_name, pr_number, pr_url,
                    worktree_path, container_id, session_id,
                    reconciled_at, created_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,
                         ?15,?16,?17,?18,?19,?20,?21)
                 ON CONFLICT(job_id) DO UPDATE SET
                   attempt_id=excluded.attempt_id,
                   issue_number=excluded.issue_number,
                   claim_state=excluded.claim_state,
                   lane_state=excluded.lane_state,
                   decision=excluded.decision,
                   recovery_action=excluded.recovery_action,
                   stage=excluded.stage,
                   stage_attempt_id=excluded.stage_attempt_id,
                   lease_id=excluded.lease_id,
                   cooldown_id=excluded.cooldown_id,
                   workpad_comment_id=excluded.workpad_comment_id,
                   branch_name=excluded.branch_name,
                   pr_number=excluded.pr_number,
                   pr_url=excluded.pr_url,
                   worktree_path=excluded.worktree_path,
                   container_id=excluded.container_id,
                   session_id=excluded.session_id,
                   reconciled_at=excluded.reconciled_at,
                   updated_at=excluded.updated_at",
                params![
                    r.job_id,
                    r.attempt_id,
                    r.issue_number,
                    r.claim_state.as_str(),
                    r.lane_state.as_str(),
                    r.decision.as_str(),
                    r.recovery_action.as_str(),
                    r.stage,
                    r.stage_attempt_id,
                    r.lease_id,
                    r.cooldown_id,
                    r.workpad_comment_id,
                    r.branch_name,
                    r.pr_number,
                    r.pr_url,
                    r.worktree_path,
                    r.container_id,
                    r.session_id,
                    r.reconciled_at,
                    r.created_at,
                    r.updated_at,
                ],
            )
            .context("insert reconciliation_state row")?;
            tx.commit().context("commit upsert_reconciliation_state")?;
            Ok(())
        })
        .await
        .context("spawn_blocking upsert_reconciliation_state")?
    }

    /// #71: read the single reconciliation-state row for `job_id`
    /// (`None` if absent). Stored enum strings are parsed back via
    /// `FromStr`; an unparseable stored token is a LOUD `Err` (never a
    /// silent default).
    pub async fn get_reconciliation_state(
        &self,
        job_id: &str,
    ) -> Result<Option<ReconciliationStateRow>> {
        use crate::reconciliation::{
            JobClaimState, LaneState, ReconciliationDecision, RecoveryAction,
        };
        use std::str::FromStr;
        let pool = self.pool.clone();
        let id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<ReconciliationStateRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            // Decode the raw string columns first, then parse the four
            // enum tokens with `?`-propagated, contextual errors.
            type Raw = (
                String, String, i64, String, String, String, String, String,
                Option<String>, Option<String>, Option<String>, Option<String>,
                Option<String>, Option<String>, Option<String>, Option<String>,
                Option<String>, Option<String>, String, String, String,
            );
            let raw: Option<Raw> = conn
                .query_row(
                    "SELECT job_id, attempt_id, issue_number, claim_state,
                            lane_state, decision, recovery_action, stage,
                            stage_attempt_id, lease_id, cooldown_id,
                            workpad_comment_id, branch_name, pr_number,
                            pr_url, worktree_path, container_id, session_id,
                            reconciled_at, created_at, updated_at
                     FROM reconciliation_state WHERE job_id=?1",
                    [&id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get::<_, Option<String>>(8)?,
                            r.get::<_, Option<String>>(9)?,
                            r.get::<_, Option<String>>(10)?,
                            r.get::<_, Option<String>>(11)?,
                            r.get::<_, Option<String>>(12)?,
                            r.get::<_, Option<String>>(13)?,
                            r.get::<_, Option<String>>(14)?,
                            r.get::<_, Option<String>>(15)?,
                            r.get::<_, Option<String>>(16)?,
                            r.get::<_, Option<String>>(17)?,
                            r.get(18)?,
                            r.get(19)?,
                            r.get(20)?,
                        ))
                    },
                )
                .optional()
                .context("get_reconciliation_state query")?;
            let Some(t) = raw else {
                return Ok(None);
            };
            let claim_state = JobClaimState::from_str(&t.3)
                .map_err(|e| anyhow::anyhow!("decoding reconciliation_state.claim_state: {e}"))?;
            let lane_state = LaneState::from_str(&t.4)
                .map_err(|e| anyhow::anyhow!("decoding reconciliation_state.lane_state: {e}"))?;
            let decision = ReconciliationDecision::from_str(&t.5)
                .map_err(|e| anyhow::anyhow!("decoding reconciliation_state.decision: {e}"))?;
            let recovery_action = RecoveryAction::from_str(&t.6).map_err(|e| {
                anyhow::anyhow!("decoding reconciliation_state.recovery_action: {e}")
            })?;
            Ok(Some(ReconciliationStateRow {
                job_id: t.0,
                attempt_id: t.1,
                issue_number: t.2,
                claim_state,
                lane_state,
                decision,
                recovery_action,
                stage: t.7,
                stage_attempt_id: t.8,
                lease_id: t.9,
                cooldown_id: t.10,
                workpad_comment_id: t.11,
                branch_name: t.12,
                pr_number: t.13,
                pr_url: t.14,
                worktree_path: t.15,
                container_id: t.16,
                session_id: t.17,
                reconciled_at: t.18,
                created_at: t.19,
                updated_at: t.20,
            }))
        })
        .await
        .context("spawn_blocking get_reconciliation_state")?
    }

    /// #71: append one `reconciliation_decisions` transition-log row
    /// (generate a v4 uuid `decision_id`, return it). Append-only — the
    /// log is never mutated. `rationale` is stored VERBATIM (operator-safe
    /// contract is the caller's; the store does not transform it).
    pub async fn record_reconciliation_decision(
        &self,
        d: &ReconciliationDecisionInput,
        now: &str,
    ) -> Result<String> {
        use rusqlite::params;
        let decision_id = uuid::Uuid::new_v4().to_string();
        let pool = self.pool.clone();
        let d = d.clone();
        let now = now.to_string();
        let decision_id_clone = decision_id.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn
                .transaction()
                .context("begin record_reconciliation_decision tx")?;
            tx.execute(
                "INSERT INTO reconciliation_decisions
                   (decision_id, job_id, attempt_id, issue_number,
                    from_claim_state, to_claim_state, from_lane_state,
                    to_lane_state, decision, recovery_action, stage,
                    stage_attempt_id, rationale, created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    decision_id_clone,
                    d.job_id,
                    d.attempt_id,
                    d.issue_number,
                    d.from_claim_state.map(|s| s.as_str()),
                    d.to_claim_state.as_str(),
                    d.from_lane_state.map(|s| s.as_str()),
                    d.to_lane_state.as_str(),
                    d.decision.as_str(),
                    d.recovery_action.as_str(),
                    d.stage,
                    d.stage_attempt_id,
                    d.rationale,
                    now,
                ],
            )
            .context("insert reconciliation_decisions row")?;
            tx.commit()
                .context("commit record_reconciliation_decision")?;
            Ok(())
        })
        .await
        .context("spawn_blocking record_reconciliation_decision")??;
        Ok(decision_id)
    }

    /// #71: all `reconciliation_decisions` rows for `job_id`, ordered
    /// `created_at ASC, rowid ASC` (the append order). Stored enum
    /// tokens are parsed via `FromStr`; an unparseable token is a loud
    /// `Err`.
    pub async fn list_reconciliation_decisions(
        &self,
        job_id: &str,
    ) -> Result<Vec<ReconciliationDecisionRow>> {
        use crate::reconciliation::{
            JobClaimState, LaneState, ReconciliationDecision, RecoveryAction,
        };
        use std::str::FromStr;
        let pool = self.pool.clone();
        let id = job_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Vec<ReconciliationDecisionRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT decision_id, job_id, attempt_id, issue_number,
                            from_claim_state, to_claim_state, from_lane_state,
                            to_lane_state, decision, recovery_action, stage,
                            stage_attempt_id, rationale, created_at
                     FROM reconciliation_decisions WHERE job_id=?1
                     ORDER BY created_at ASC, rowid ASC",
                )
                .context("prepare list_reconciliation_decisions")?;
            type Raw = (
                String, String, String, i64, Option<String>, String,
                Option<String>, String, String, String, String,
                Option<String>, String, String,
            );
            let rows = stmt
                .query_map([&id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, String>(12)?,
                        r.get::<_, String>(13)?,
                    ))
                })
                .context("query_map list_reconciliation_decisions")?;
            let mut out = Vec::new();
            for row in rows {
                let t: Raw = row.context("decode reconciliation_decisions row")?;
                let from_claim_state = match t.4 {
                    None => None,
                    Some(s) => Some(JobClaimState::from_str(&s).map_err(|e| {
                        anyhow::anyhow!("decoding reconciliation_decisions.from_claim_state: {e}")
                    })?),
                };
                let to_claim_state = JobClaimState::from_str(&t.5).map_err(|e| {
                    anyhow::anyhow!("decoding reconciliation_decisions.to_claim_state: {e}")
                })?;
                let from_lane_state = match t.6 {
                    None => None,
                    Some(s) => Some(LaneState::from_str(&s).map_err(|e| {
                        anyhow::anyhow!("decoding reconciliation_decisions.from_lane_state: {e}")
                    })?),
                };
                let to_lane_state = LaneState::from_str(&t.7).map_err(|e| {
                    anyhow::anyhow!("decoding reconciliation_decisions.to_lane_state: {e}")
                })?;
                let decision = ReconciliationDecision::from_str(&t.8).map_err(|e| {
                    anyhow::anyhow!("decoding reconciliation_decisions.decision: {e}")
                })?;
                let recovery_action = RecoveryAction::from_str(&t.9).map_err(|e| {
                    anyhow::anyhow!("decoding reconciliation_decisions.recovery_action: {e}")
                })?;
                out.push(ReconciliationDecisionRow {
                    decision_id: t.0,
                    job_id: t.1,
                    attempt_id: t.2,
                    issue_number: t.3,
                    from_claim_state,
                    to_claim_state,
                    from_lane_state,
                    to_lane_state,
                    decision,
                    recovery_action,
                    stage: t.10,
                    stage_attempt_id: t.11,
                    rationale: t.12,
                    created_at: t.13,
                });
            }
            Ok(out)
        })
        .await
        .context("spawn_blocking list_reconciliation_decisions")?
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib recon_tests`

Expected: PASS — `test result: ok. 7 passed; 0 failed` (`upsert_then_get_round_trips_all_ac5_reference_fields`, `upsert_then_get_round_trips_with_all_optional_fields_none`, `upsert_reconciliation_state_is_idempotent_preserving_created_at`, `get_missing_job_is_none`, `record_then_list_decisions_in_created_then_rowid_order`, `get_with_unparseable_stored_enum_is_a_loud_err_not_a_silent_default`, `ac7_phase2_seeded_rows_coexist_with_reconciliation_rows`).

- [ ] **Step 5: Run the full lib + clippy gate**

Run: `cargo test -p overmind --lib reconciliation:: ; cargo test -p overmind --lib recon_tests ; cargo test -p overmind --lib state::v3_tests ; cargo clippy -p overmind --all-targets -- -D warnings`

Expected: all green; clippy exits 0 (no `unused_imports`, no `clippy::type_complexity` — the `type Raw = (...)` aliases pre-empt the tuple-complexity lint; no `clippy::doc_markdown`/`doc_lazy_continuation` — every new doc line is prose, no line starts with `+ `/`- `/`* `, and `(#NN)`/`#71` only appears mid-sentence). Fix any lint inline and re-run until exit 0.

- [ ] **Step 6: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add crates/master/src/state.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model commit -m "Issue 71: state — Reconciliation*Row structs + 4 async persistence methods (upsert/get/record/list) (Task 6)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

### Task 7: CONTEXT.md glossary terms

**Files:**
- Modify: `CONTEXT.md` — replace the Phase-2a "Reconciliation State" body; add 4 new terms.

- [ ] **Step 1: Replace the stale "Reconciliation State" term body**

In `CONTEXT.md`, the existing `**Reconciliation State**:` header is at **line 159**. Its body paragraph is **line 160** (starts `The existing durable **Runtime Durable Record** (\`JobRow\` …` and ends `… NO \`reconciliation\` type.`) and its `_Avoid_` line is **line 161**, verbatim:

```
_Avoid_: recovery state, reconcile table, replay log, durable checkpoint
```

This is the Phase-2a `#51` definition that #71 now supersedes. Replace EXACTLY the line-160 body paragraph AND the line-161 `_Avoid_` line (quoted above, verbatim) with the new body + new `_Avoid_` below — keep the `**Reconciliation State**:` header on line 159 unchanged. **Do NOT modify line 158 (the preceding **Dispatch Verdict** term's `_Avoid_:` line, which ends `… allow flag`) or line 163 (the following **Workpad Liveness Exposure** term).** The surrounding terms to leave untouched are the preceding **Dispatch Verdict** (line 158) and the following **Workpad Liveness Exposure** (line 163). The replacement is:

```markdown
**Reconciliation State**:
The Phase-2c durable per-job reconciliation record (`reconciliation_state` table, migration v8): job/attempt/issue identity, a **Job Claim State**, a **Lane State**, a **Reconciliation Decision**, a **Recovery Action**, the current stage, and the available AC5 references (stage attempt, account lease, cooldown, Workpad comment id, branch, PR number/url, worktree, container/session ids — all nullable). Its `reconciled_at` IS the durable "last reconciled timestamp". It is ADDITIVE Phase-2c substrate consumed by reconciliation/recovery (#72-#77); it does NOT replace the Phase-2a **Runtime Durable Record** (`JobRow`), the **Workpad State**, or the **Reason Code**, and #71 wires NO reconciliation execution, dispatch, or recovery — it only defines + persists the closed state sets and the validated transition helpers. The `reconciliation_decisions` table is the append-only transition log; its `rationale` is operator-safe text only (never raw account ids, credentials, provider errors, emails, billing/quota, or logs).
_Avoid_: recovery state, replay log, durable checkpoint, reconcile cache
```

- [ ] **Step 2: Add the 4 new terms**

In `CONTEXT.md`, immediately AFTER the (now-replaced) **Reconciliation State** term's `_Avoid_:` line and before the next term, insert:

```markdown
**Job Claim State**:
The reconciliation view of a job's claim lifecycle (`reconciliation::JobClaimState`): one of `active`, `pending`, `blocked`, `pr_opened`, `done`, `failed`, `stale`, `ambiguous`, `recovery_needed`. ADDITIVE Phase-2c substrate, SEPARATE from and never replacing the Phase-2 **Workpad State** (the closed 8) or the free-form durable `jobs.state` string. The pure `classify_job(jobs_state, has_pr)` maps existing `jobs.state` values into it; `stale`, `recovery_needed`, and `done` are reconciliation-derived and never produced by that pure map. Transitions are a closed graph; `done`/`failed` are terminal and a `pr_opened`/`ambiguous` job may never silently resume `active`.
_Avoid_: job status, workpad state, claim phase

**Lane State**:
The reconciliation view of a lane's runtime liveness (`reconciliation::LaneState`): one of `running`, `pending`, `crashed`, `stuck`, `done`, `failed`, `retryable`, `attach_needed`. ADDITIVE Phase-2c substrate consumed by worker/lane recovery (#72-#77); it changes no Phase-2a/2b lane behaviour. Transitions are a closed graph with `done`/`failed` terminal.
_Avoid_: lane status, worker state, runtime flag

**Reconciliation Decision**:
The durable decision a reconciliation pass records for a job (`reconciliation::ReconciliationDecision`): one of `proceed`, `resume`, `requeue`, `pending_attach`, `blocked`, `failed`, `done`. Stored on the **Reconciliation State** row and in each `reconciliation_decisions` log row; #71 only defines + persists it (the deciding logic is #72-#77). It is a separate vocabulary from **Reason Code** / **Workpad State**.
_Avoid_: verdict, reconcile result, decision blob

**Recovery Action**:
The durable recovery action a **Reconciliation Decision** selects (`reconciliation::RecoveryAction`): one of `none`, `wait_retry`, `resume_same_worker`, `requeue`, `attach_manually`, `cancel`, `mark_failed`. Recorded on the **Reconciliation State** row; consumed by Phase-2c recovery (#72-#77). #71 only defines + persists it; it never executes recovery.
_Avoid_: recovery step, remediation, action blob
```

- [ ] **Step 3: Confirm the unrelated docs test still passes, then verify the term header is unique**

First run: `cargo test -p overmind --test docs`

Expected: PASS, `0 failed`. NOTE: `crates/master/tests/docs.rs` contains exactly one test (`brainstorming_phase_1_references_verify`) which reads `Brainstorming.md` and does NOT read or validate `CONTEXT.md` at all. This step only confirms the unrelated `Brainstorming.md` doc test still passes — `docs.rs` does NOT validate `CONTEXT.md`, so it is NOT a guard on this task's edit.

Then run the REAL uniqueness guard (from the worktree root):

`grep -c '^\*\*Reconciliation State\*\*:' CONTEXT.md`

Expected: prints exactly `1`. If it prints `2`, the Step-1 replace accidentally duplicated the `**Reconciliation State**:` header (instead of replacing only the line-160 body + line-161 `_Avoid_`) — fix CONTEXT.md so there is exactly one occurrence before the commit.

- [ ] **Step 4: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add CONTEXT.md
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model commit -m "Issue 71: CONTEXT.md — Phase-2c Reconciliation State + Job Claim/Lane State + Decision/Recovery terms (Task 7)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

### Task 8: scripts/test/slice71_e2e.sh + plan-doc tracking + full-suite validation

**Files:**
- Create: `scripts/test/slice71_e2e.sh`
- Modify (committed in the final step): the plan doc (`git add -A` sweeps it in, the #64 precedent)

- [ ] **Step 1: Write the e2e smoke script**

Create `scripts/test/slice71_e2e.sh` with EXACTLY this content (mirrors `slice64_e2e.sh`'s idiom: `set -Eeuo pipefail`, `OVERMIND_E2E=1` gate, `[slice71_e2e]` helpers, `ROOT="$(git rev-parse --show-toplevel)"`, `if ! ( cd "$ROOT" && cmd ); then fail; fi` subshells — SC2015-clean, no `cd X && cmd || true`):

```bash
#!/usr/bin/env bash
# Issue 71 (Phase 2c / Slice 1) — Reconciliation state model smoke.
# Purely-additive substrate: two new tables (migration v8), four closed
# enums + validated transition helpers + persistence. NO reconciliation
# execution, dispatch wiring, or recovery (those are #72-#77). Phase
# 2a/2b runtime is byte-frozen.
#
# AC1: migration v8 adds reconciliation_state + reconciliation_decisions
#   (the durable claim/lane state, decision, recovery action, and the
#   reconciled_at last-reconciled timestamp).
# AC2: JobClaimState distinguishes active/pending/blocked/pr_opened/done/
#   failed/stale/ambiguous/recovery_needed without replacing WorkpadState.
# AC3: LaneState covers running/pending/crashed/stuck/done/failed/
#   retryable/attach_needed.
# AC4: transition helpers reject impossible transitions and preserve the
#   fixed Plan -> Execute -> Verify runtime (stage_rank/assert_forward_stage).
# AC5: reconciliation_state references stage attempt, lease, cooldown,
#   Workpad comment id, branch, PR, worktree, container/session ids.
# AC6: unit tests cover serialization, migration compatibility, and
#   invalid-transition rejection.
# AC7: existing Phase-2a/2b rows remain readable (v7->v8 upgrade test +
#   the Phase-2a/2b non-regression chain).
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice71_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice71_e2e] $*"; }
fail() { echo "[slice71_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice71_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC2-AC6: the reconciliation module unit tests (enums, classify_job,
# transition matrix, stage_rank/assert_forward_stage) + the state.rs
# persistence round-trips (upsert/get/record/list, unparseable-loud-err,
# AC7 coexistence). The `reconciliation` filter matches the module tests
# AND the state.rs recon_tests + the v8 migration tests by name.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "reconciliation unit/integration tests failed (AC2-AC6)"
fi
ok "AC2-AC6 reconciliation enums + transitions + persistence green"

# --- AC1 + AC7 (schema): a fresh migrated DB reaches schema_version == 8
# with reconciliation_state + reconciliation_decisions present & empty,
# and a hand-built v7 DB with Phase-2/2a/2b rows upgrades preserving them.
if ! ( cd "$ROOT" && \
    cargo test -p overmind --lib state::v3_tests::migration_v8_creates_reconciliation_schema_additively >/dev/null 2>&1 && \
    cargo test -p overmind --lib state::v3_tests::v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows >/dev/null 2>&1 ); then
  fail "migration v8 schema/compat test failed (schema_version must be 8; v7 rows must survive)"
fi
ok "AC1/AC7 schema_version == 8; reconciliation tables present/empty; v7 rows survive"

# --- AC7 + freeze: the three named files MUST be byte-unchanged vs
# origin/main (the slice scope boundary: no dispatch/claim/lane runtime).
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (dispatch_guard/plan_gate/workpad changed): $CHANGED"
ok "AC7 freeze dispatch_guard.rs/plan_gate.rs/workpad.rs byte-unchanged"

# state.rs must be ADDITIVE-only: no destructive change; v8 IS added
# (this slice's whole point) but no prior migration tuple is renumbered
# and no jobs ALTER is introduced.
STDIFF="$(git -C "$ROOT" diff origin/main -- crates/master/src/state.rs)"
if echo "$STDIFF" | grep -qE 'DROP TABLE|DROP COLUMN|DELETE FROM|ALTER TABLE jobs'; then
  fail "state.rs has a DESTRUCTIVE or jobs-ALTER change (must be additive only)"
fi
ok "freeze state.rs additive-only (no destructive change, no jobs ALTER)"

# --- AC7 Phase-2a/2b non-regression: chain the prior FINAL Phase-2b
# smoke exactly as slice64_e2e chained slice51_e2e (re-use, no new
# mechanism). slice64_e2e itself runs the #62/#63/#64 integration
# suites + slice51_e2e (the Phase-2a reviewable-PR + dispatch-guard
# authoritative gate).
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice64_e2e.sh >/dev/null 2>&1 ); then
  fail "slice64_e2e (Phase-2a/2b final smoke) regressed (AC7)"
fi
ok "AC7 Phase-2a/2b slice64_e2e still green (full prior-slice non-regression)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice71_e2e] ALL OK"
```

- [ ] **Step 2: Mark executable + run it**

Run: `chmod +x /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model/scripts/test/slice71_e2e.sh && ( cd /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model && OVERMIND_E2E=1 bash scripts/test/slice71_e2e.sh )`

Expected: ends with `[slice71_e2e] ALL OK`, exit 0.

> NOTE on the AC7 non-regression chain: `slice64_e2e.sh` (and the suites it chains) is run against the WORKTREE source. There is ONE pre-existing failure on `origin/main` independent of #71 — `crates/master/tests/handoff_lifecycle.rs::token_exhaustion_safe_handoff_reroutes_to_different_account` (panics at `handoff_lifecycle.rs:419` `2nd call short-circuits: Proceed`). It is a #63 handoff-idempotency integration test; #71 does NOT touch `execute_handoff.rs`, `reroute_or_pend`, or the handoff path (the freeze diff proves it byte-unchanged), so #71 cannot cause/fix it. `slice64_e2e.sh` runs `--test handoff_lifecycle` only as part of its AC5 combined `dispatch_lifecycle --test handoff_lifecycle --test all_cooldown_lifecycle` line; if that line is the SOLE failure and it fails identically on a clean `origin/main` checkout, it is a pre-existing baseline condition, NOT a #71 regression — record it in `## Validation` and proceed. Any OTHER `slice64_e2e` failure IS a real regression and must be fixed before continuing.

- [ ] **Step 3: The EXACT CI shellcheck command**

Run: `( cd /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model && shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh )`

Expected: exit 0, EMPTY output. (The new script has no `cd X && cmd … || true`; every `cd` is inside an `if ! ( cd "$ROOT" && cmd ); then fail; fi` subshell — SC2015-clean.)

- [ ] **Step 4: `cargo fmt --check` (authoritative — per-task gates do NOT run fmt)**

Run: `( cd /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model && cargo fmt --check )`

Expected: exit 0, EMPTY. If it reports diffs, run `cargo fmt` from the worktree, re-run `cargo fmt --check` (exit 0), then `git add -A` the reformatted files (`reconciliation.rs`/`state.rs`) before the final commit.

- [ ] **Step 5: Workspace clippy (`-D warnings`)**

Run: `( cd /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model && cargo clippy --workspace --all-targets -- -D warnings )`

Expected: exit 0. (No unused `use`; no `clippy::doc_lazy_continuation` — no doc line starts with `+ `/`- `/`* `; no `clippy::doc_markdown`; no `clippy::type_complexity` — the `type Raw = (...)` aliases pre-empt it.) Fix any reported lint inline, re-run until exit 0.

- [ ] **Step 6: Full workspace test + record the baseline**

Run: `( cd /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model && cargo test --locked --workspace --no-fail-fast )`

Expected: green except the documented pre-existing `handoff_lifecycle::token_exhaustion_safe_handoff_reroutes_to_different_account` failure (see `## Validation`). This repo proxies `cargo test` through `rtk`, which collapses the run to one line of the form `cargo test: N passed, M ignored (...)`. Read THAT summary line. The plan-authoring baseline (captured by running `cargo test --workspace --no-fail-fast` once on the clean `origin/main` worktree before any #71 code) was **613 passed, 1 failed (pre-existing `handoff_lifecycle` #63 idempotency test, unrelated to #71), 1 ignored**. After #71 the count must be **strictly greater on `passed`** (≈ 613 + the new reconciliation/state tests: 14 module tests + 7 recon_tests + 3 v8 migration tests = +24, i.e. ≈ **637 passed**) with the SAME single pre-existing failure and SAME 1 ignored — no NEW failures. If the only failure is still that one `handoff_lifecycle` test and `passed` increased by ≥24, this is GREEN for #71's purposes.

- [ ] **Step 7: Freeze-proof must be EMPTY**

Run: `git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model --no-pager diff origin/main --stat -- crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs crates/master/src/dispatch.rs crates/master/src/claim.rs crates/master/src/lane.rs crates/master/src/accounts.rs crates/master/src/account_selector.rs crates/master/src/token_classifier.rs crates/master/src/execute_handoff.rs crates/master/src/workflow.rs crates/master/src/stage.rs crates/master/src/pr_lifecycle.rs`

Expected: EMPTY output (zero frozen files changed — #71 only touches `reconciliation.rs` [new], `lib.rs` [1 line], `state.rs` [additive], `CONTEXT.md`, the new e2e script). If non-empty, REVERT the unintended change before the final commit.

- [ ] **Step 8: Final commit (also tracks the plan doc via `git add -A`)**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add scripts/test/slice71_e2e.sh
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model add -A
git -C /home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model commit -m "Issue 71: slice71_e2e smoke + plan doc + ALL gates green + freeze-proof + Phase-2a/2b non-regression (Task 8)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Self-Review

**Spec coverage — every AC maps to a Task:**

| AC | Requirement | Task(s) |
|---|---|---|
| AC1 | DB migrations add durable reconciliation fields/tables for job claim state, lane state, decision, recovery action, last reconciled timestamp | **Task 1** (migration v8: `reconciliation_state` + `reconciliation_decisions`; `reconciled_at` IS the last-reconciled timestamp) + **Task 6** (`decision`/`recovery_action`/`claim_state`/`lane_state` columns persisted) |
| AC2 | Job claim states distinguish active/pending/blocked/pr_opened/done/failed/stale/ambiguous/recovery-needed WITHOUT replacing Phase-2 Workpad state names | **Task 2** (`JobClaimState` 9-variant enum + `classify_job` + the explicit `workpad_state_and_reason_code_are_untouched` compile-time non-regression test) |
| AC3 | Lane state model covers running/pending/crashed/stuck/done/failed/retryable/attach-needed | **Task 3** (`LaneState` 8-variant enum + round-trip tests over all 8) |
| AC4 | Transition helpers reject impossible transitions and preserve the fixed Plan→Execute→Verify runtime | **Task 5** (`can_transition_to`/`try_transition` closed graphs incl. terminal + `PrOpened/Ambiguous→Active` rejection; `stage_rank` + `assert_forward_stage` forward-only / unknown-stage = the state-model encoding of the fixed runtime) |
| AC5 | Reconciliation state references stage attempts, account leases/cooldowns, Workpad comment id, branch, PR, worktree, container/session ids where available | **Task 1** (the nullable columns) + **Task 6** (`ReconciliationStateRow` carries all of them; `upsert_then_get_round_trips_all_ac5_reference_fields` populates AND `..._with_all_optional_fields_none` proves nullable) |
| AC6 | Unit tests cover state serialization, migration compatibility, and invalid transition rejection | **Task 2/3/4** (serde + `as_str` + `FromStr` round-trips, unknown-string Err), **Task 1** (`migration_v8_*` + `v7_db_*` compatibility), **Task 5** (full matrix + key-rejection tests), **Task 6** (persistence round-trips + unparseable-loud-Err) |
| AC7 | Existing Phase-2a/2b compatible rows remain readable | **Task 1** (`v7_db_with_phase2_rows_upgrades_to_v8_preserving_all_rows` seeds jobs/accounts/stage_attempts/account_leases and asserts each survives) + **Task 6** (`ac7_phase2_seeded_rows_coexist_with_reconciliation_rows`) + **Task 8** (freeze-proof + `slice64_e2e` non-regression chain) |

**Scope-boundary check:** PASS. No reconciliation execution, dispatch/claim/lane wiring, restart recovery, or worker recovery anywhere — only closed state sets, transition helpers, and persistence. The freeze-proof step (Task 8 Step 7) pins `dispatch_guard.rs`/`plan_gate.rs`/`workpad.rs`/`dispatch.rs`/`claim.rs`/`lane.rs`/etc. byte-unchanged; `jobs`/`JobRow`/`RuntimeFields`/`claim_job`/`set_job_runtime` are never modified (Task 1's `migration_v8_*` test asserts `jobs` still has its 19 columns and no v8 ALTER).

**Placeholder scan:** PASS. No `TODO`/`...`/"similar to Task N"/"add error handling"/`unimplemented!`/`todo!`. Every code step contains the COMPLETE Rust/SQL/bash. The DB-access idiom (`pool.clone()` → `spawn_blocking(move || { pool.lock().expect("state store mutex poisoned"); … })` → `.await.context("spawn_blocking <name>")?`, writes via `conn.transaction()`, reads via `.query_row(...).optional()` / `.prepare(...).query_map(...)` + `for row in rows { out.push(row.context(...)?); }`) is copied VERBATIM from the verified peers `record_selection` / `get_selection` / `latest_selection_for_job` / `list_active_cooldowns` / `touch_last_selected` in `state.rs`. `uuid::Uuid::new_v4().to_string()`, `use rusqlite::OptionalExtension` (already imported at `state.rs:14`), `use std::str::FromStr`, and the `serde::{Deserialize, Serialize}` snake_case derive all match existing in-repo usage (`record_selection` uuid, `WorkpadState`/`ReasonCode` serde). All deps (`uuid`, `rusqlite`, `serde`, `serde_json`, `tokio`, `tempfile`, `anyhow`) are present in `crates/master/Cargo.toml`.

**Type consistency:** PASS.
- `JobClaimState` / `LaneState` / `ReconciliationDecision` / `RecoveryAction` — defined once in `reconciliation.rs`, each with `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")]`, an `as_str(&self) -> &'static str`, and `impl FromStr (Err = String)`; referenced identically in `state.rs` row structs (`crate::reconciliation::JobClaimState` etc.) and the `recon_tests`.
- `InvalidTransition { from: String, to: String, kind: &'static str }` with `#[derive(Debug, PartialEq)]` — produced by `try_transition` (`kind` = `"job_claim_state_transition"` / `"lane_state_transition"`) and `assert_forward_stage` (`"stage_backward"` / `"unknown_stage"`); the Task-5 tests assert exactly these `kind` strings.
- `stage_rank(&str) -> Option<u8>` (plan=0/execute=1/verify=2, case-insensitive) and `assert_forward_stage(&str,&str) -> Result<(), InvalidTransition>` — names + signatures identical across the impl and every test.
- `ReconciliationStateRow` / `ReconciliationDecisionInput` / `ReconciliationDecisionRow` field names + types are identical between the struct defs (Task 6 Step 3a), the four method bodies (Step 3b), and `recon_tests` (Step 1). The four async methods — `upsert_reconciliation_state(&self,&ReconciliationStateRow)->Result<()>`, `get_reconciliation_state(&self,&str)->Result<Option<ReconciliationStateRow>>`, `record_reconciliation_decision(&self,&ReconciliationDecisionInput,&str)->Result<String>`, `list_reconciliation_decisions(&self,&str)->Result<Vec<ReconciliationDecisionRow>>` — are called with exactly these signatures in the tests and `slice71_e2e.sh`.
- `MIGRATIONS` stays `&[(i64, &str)]`; the new tuple is `(8, "<execute_batch sql>")` appended at the end (the `run_migrations` loop `for (v, sql) in MIGRATIONS { if *v > current { … } }` applies it unchanged — no runner change).

**Under-specified spots in the LOCKED design and the concrete choice made (called out per the delivery contract):**
1. `InvalidTransition` has no `Display`/`std::error::Error` impl in the spec and `Err = ` type for `FromStr` is unspecified. Chosen: `FromStr::Err = String` (matches no existing in-repo `FromStr` since there are none; `String` keeps the closed-set Err message simple and `anyhow`-wrappable in `state.rs` via `map_err(|e| anyhow::anyhow!(...))`); `InvalidTransition` derives only `Debug, PartialEq` exactly as the spec dictates (tests use `is_err()`/field asserts, never `Display`).
2. The `assert_forward_stage` backward-move error `kind` was unspecified (spec only fixed `"unknown_stage"` for unknown tokens). Chosen: `kind: "stage_backward"` for a `to_rank < from_rank` rejection (distinct, stable, machine-tagged; pinned by the Task-5 test).
3. The `get_reconciliation_state` decode strategy (rusqlite closure cannot early-return a typed enum-parse error cleanly). Chosen: decode all columns into a `type Raw = (...)` tuple inside the `query_row` closure, then parse the four enum tokens AFTER `.optional()?` with `?`-propagated `anyhow` context — this keeps the "unparseable stored enum = loud Err" contract while staying within the verified peer idiom, and the `type Raw` alias pre-empts `clippy::type_complexity`.
4. The stale `CONTEXT.md` "Reconciliation State" #51 term. The spec says "add glossary terms … reference that these are Phase 2c additive and DO NOT replace Workpad State / Reason Code" but a same-named term already exists. Chosen: REPLACE only that one term's body+`_Avoid_` with the Phase-2c definition (a glossary cannot hold two `**Reconciliation State**:` headers) and ADD the 4 genuinely-new terms — the surrounding terms (preceding **Dispatch Verdict** line 158, following **Workpad Liveness Exposure** line 163) are untouched. NOTE: `crates/master/tests/docs.rs` does NOT validate `CONTEXT.md` (its sole test reads `Brainstorming.md`), so it is NOT a guard here. The real guard is Task 7 Step 3's `grep -c '^\*\*Reconciliation State\*\*:' CONTEXT.md` uniqueness check (must print `1` — proves the replace did not duplicate the header); the `cargo test -p overmind --test docs` run only confirms the unrelated `Brainstorming.md` doc test still passes.
5. Where to place the new `impl StateStore` block / row structs in `state.rs`. Chosen: row structs immediately after `HandoffEventRow` (the last read-view struct, grouping with its peers `CooldownRow`/`SelectionRow`/`HandoffEventRow`); the new `impl StateStore` block immediately before `const MIGRATIONS: &[(i64, &str)] = &[` (state.rs:2454), after the last existing `impl StateStore` block (do not split an existing impl block) — both are additive, compile-order-irrelevant placements that keep the diff localized and reviewable.

## Validation

Run, from the worktree root `/home/cisco/overmind/.claude/worktrees/issue-71-reconciliation-state-model`:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --locked --workspace --no-fail-fast
OVERMIND_E2E=1 bash scripts/test/slice71_e2e.sh
shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh
git --no-pager diff origin/main --stat -- crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs
```

**Expected green signal:**
- `cargo fmt --check` → exit 0, empty.
- `cargo clippy --workspace --all-targets -- -D warnings` → exit 0.
- `cargo test --workspace --no-fail-fast` → this repo proxies `cargo test` through `rtk`, which prints ONE summary line of the form `cargo test: N passed, M ignored (...)`. **Read THAT line.** The plan-authoring baseline (captured by running `cargo test --workspace --no-fail-fast` once on the clean `origin/main` worktree at plan time) is **613 passed, 1 failed, 1 ignored**. The single pre-existing failure is `crates/master/tests/handoff_lifecycle.rs::token_exhaustion_safe_handoff_reroutes_to_different_account` (panics at line 419, `2nd call short-circuits: Proceed`) — a #63 handoff-idempotency integration test that exists on `origin/main` independently of #71; #71 touches neither `execute_handoff.rs` nor the handoff path (freeze-proof confirms it byte-unchanged), so it cannot cause or fix it. After #71 the expected result is **≈ 637 passed, 1 failed (the SAME pre-existing `handoff_lifecycle` test only), 1 ignored** — i.e. `passed` increases by ≈24 (14 `reconciliation::tests` + 7 `recon_tests` + 3 `state::v3_tests::migration_v8_*`/`v7_db_*`), NO new failures, the ignored count unchanged. GREEN for #71 = `passed` strictly increased by ≥24 AND the only failure is still that one pre-existing `handoff_lifecycle` test. This +24/1-failure expectation HOLDS ONLY IF Task 1 Step 3b (the 8 integration-test schema bumps) was applied; without it expect 6–8 NEW failures in cooldown_lifecycle/heartbeat_db/selection_lifecycle/handoff_lifecycle/dispatch_lifecycle.
- `OVERMIND_E2E=1 bash scripts/test/slice71_e2e.sh` → ends `[slice71_e2e] ALL OK`, exit 0.
- `shellcheck …` → exit 0, empty.
- `git --no-pager diff origin/main --stat -- crates/master/src/dispatch_guard.rs crates/master/src/plan_gate.rs crates/master/src/workpad.rs` → EMPTY (the three named freeze files byte-unchanged).
