# Issue 59 — Phase 2b / Slice 1: Account inventory and stage-attempt leases Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the Phase 2b account-inventory + stage-attempt-lease *foundation* — operator-owned account config (new optional `accounts:` config section + closed-set validation), durable DB account snapshots synced as desired-state with tombstoning (no deletes), and an atomic acquire/release stage-attempt lease API with append-only sanitized audit — WITHOUT changing any Phase 2a Workpad / stage-output / workflow / master-owned-PR-lifecycle contract.

**Architecture:** Three seams, strictly additive. (1) `crates/master/src/config.rs` gains an `AccountEntry` struct + an `accounts: Vec<AccountEntry>` field on `MasterConfig` (`#[serde(default)]` so pre-2b configs still load) and an account branch in the existing `validate()`. (2) A NEW pure leaf module `crates/master/src/accounts.rs` (no I/O) owns the closed enums (`ReleaseReason`, `AuditActorKind`, `AuditEventKind`), the row/domain structs, the single shared sanitization chokepoints (`is_credential_like`, `sanitize_detail`, `validate_account_*`), and the pure config→snapshot mapping; `config::validate` and `state::sync_accounts` both call its validators (defense-in-depth, one rule). (3) `crates/master/src/state.rs` gains migration **v4** (four new tables: `accounts`, `stage_attempts`, `account_leases`, `account_audit_events`) appended to the linear `MIGRATIONS` array, plus additive `StateStore` methods (`sync_accounts`, `acquire_stage_attempt_lease`, `release_lease`, `heartbeat_lease`, read helpers) that reuse the existing `spawn_blocking` + `pool.lock()` + `conn.transaction()` pattern so the multi-statement *select-capacity-and-create* is one atomic SQLite transaction. A thin `sync-accounts` CLI verb (mirrors the existing per-issue verbs) lets the slice e2e drive sync end-to-end. The Phase-2a `jobs.account` column is left byte-unchanged but is explicitly documented as NON-canonical for 2b — `stage_attempts`/`account_leases`/`account_audit_events` are the 2b audit source of truth. NOTHING renders to GitHub in #59.

**Tech Stack:** Rust 2021, tokio (current-thread on the master CLI; `tokio::task::spawn_blocking` for the blocking rusqlite calls — the existing `state.rs` pattern), `serde` + `serde_yml` (the `AccountEntry` derive mirrors `WorkerEntry`: `Deserialize, Serialize, #[serde(deny_unknown_fields)]`; `accounts` is `#[serde(default)]`), `rusqlite` via the existing private `StateStore { pool: Arc<Mutex<Connection>> }` (migration **v4** appended to `MIGRATIONS`; `conn.transaction()` for the atomic lease/sync — the NEW pooled-transaction pattern — see the "Pooled-transaction pattern note" in the File map; `run_migrations` is the only in-tree `conn.transaction()` user but it is not pooled), `anyhow::Result` on the new `StateStore` methods, `uuid` (already a workspace dep — used for `lease_id`/`stage_attempt_id`/`event_id` like the existing `job_id` generation). **No new workspace dependency.** git/`gh` are NOT touched (no GitHub-facing surface in #59); the slice e2e is offline + deterministic (the slice45–51 idiom, but #59's e2e needs no fake `gh` — it drives `sync-accounts` + a Rust integration harness for the lease API).

**Issue:** [#59 — Phase 2b / Slice 1: Account inventory and stage-attempt leases](https://github.com/Ciscodefran/overmind/issues/59) (Parent: #41; Blocked-by: none — can start immediately; builds on the merged #45–#51 Phase-2a contracts which it must preserve byte-for-byte). Type AFK — Phase 2b foundation slice. **Closes #59.**

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Account Inventory", "Account Snapshot", "Stage Attempt", "Account Lease", "Account Audit Event", "Release Reason", "Audit Actor Kind", "Lease Capacity" (+ relationships + the Phase-2a-contract-preservation invariant).

---

## HITL-significant decisions (read before implementing)

These are the controller-locked architecture decisions D1–D10. They are restated verbatim-faithfully so the contract is explicit, not an emergent property of the code. They are the contract the adversarial reviewer checks against. Any divergence found during execution is recorded in the "Execution-discovered plan defect" section, not silently changed. Concerns the plan author has with any locked decision are flagged in `## Locked-decision notes for review` at the end — NOT silently re-decided. The executor reads THIS section, not any scratch file.

### D1 — Module placement: config in `config.rs`, pure domain in NEW `accounts.rs`, DB ops in `state.rs`

The Phase 2b account/lease concern is split by responsibility, mirroring the #46 (`stage.rs` pure types vs `plan_gate.rs` orchestration) and #50/#51 (`pr_lifecycle.rs`/`dispatch_guard.rs` new module) precedents:

- **`config.rs`** owns the operator-facing config shape: a new `AccountEntry` struct (derive identical to `WorkerEntry`) and `accounts: Vec<AccountEntry>` on `MasterConfig` (`#[serde(default)]`). The account branch of `config::validate` delegates the *rules* to `accounts::` helpers.
- **NEW `crates/master/src/accounts.rs`** is a PURE leaf module (NO I/O, no sqlite, no tokio): the closed enums (D6), the row/domain structs (`AccountSnapshotInput`, `AccountSnapshot`, `StageAttempt`, `AccountLease`, `AccountAuditEvent`, `LeaseRequest`, `AcquiredLease`, the outcome enums), the single shared sanitization chokepoints (`is_credential_like`, `sanitize_detail`, `validate_account_id/alias/group/credential_ref/weight/max_concurrent_leases`, `find_duplicate_*`), and the pure `AccountEntry → AccountSnapshotInput` mapping. Exhaustively unit-tested without sqlite. `pub mod accounts;` is added to `crates/master/src/lib.rs` **as the first `pub mod` declaration, immediately before `pub mod amqp;`** (`accounts` < `amqp` alphabetically — anchor by content, NOT line number).
- **`state.rs`** owns the durable schema + DB ops: migration **v4** appended to the linear `MIGRATIONS` array, and additive `StateStore` methods (`sync_accounts`, `acquire_stage_attempt_lease`, `release_lease`, `heartbeat_lease`, the read helpers) that need the private `pool`/`conn.transaction()`. They take/return `accounts::` types. `state.rs` depends on `accounts::` (one direction only — `accounts.rs` is leaf and depends on neither `state` nor `config`, so there is no cycle).

No FK constraints are declared between the four new tables or to `jobs` (D4) — the audit is append-only and must survive job cleanup.

### D2 — Account inventory config schema (AC1)

```rust
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccountEntry {
    pub account_id: String,                 // internal stable slug; NEVER rendered to GitHub
    pub alias: String,                      // sanitized display snapshot
    pub group: String,                      // sanitized display snapshot
    pub provider: String,                   // e.g. "claude" / "codex" / "gemini"
    pub credential_ref: String,             // a *reference* (env:NAME / file:/path / token-name) — NEVER an inline secret
    pub enabled: bool,
    pub weight: u32,
    #[serde(default = "default_max_concurrent_leases")]
    pub max_concurrent_leases: u32,         // default 1; >1 supported
}
fn default_max_concurrent_leases() -> u32 { 1 }
```

`MasterConfig` gains `#[serde(default)] pub accounts: Vec<AccountEntry>` (default-empty so every pre-2b config — including `docs/examples/config.minimal.yaml` — still loads, and `MasterConfig`'s `#[serde(deny_unknown_fields)]` now *accepts* an `accounts:` key, which is exactly AC1; the Phase-1 "accounts rejected" comment in `config.minimal.yaml` is updated to reflect 2b). `max_concurrent_leases` is serde-defaulted to `1` so an operator may omit it. Account lease limits (`max_concurrent_leases`) and worker/lane limits (`WorkerEntry.max_lanes`) remain separate concepts (different structs, never cross-validated).

### D3 — Config validation = closed sanitization rules shared by `config::validate` AND `state::sync_accounts` (AC2)

All rules live ONCE in `accounts.rs` pure helpers and return `Result<(), String>` (the caller wraps the `String` in the EXISTING `ConfigError::Validate(msg, path)` — NO new error type; `sync_accounts` wraps it in `anyhow`). Rules (each its own helper + its own test):

- `account_id`: non-empty; matches the internal-slug grammar `^[a-z0-9][a-z0-9_-]{0,63}$` (lowercase, bounded ≤64 — it is internal-only and never rendered, so keep it boring/safe); NOT credential-like.
- `alias` / `group`: non-empty; ≤64 chars; every char `is_ascii_graphic() || == ' '` (no control/newline/tab); contains no `@` (rejects an email-shaped display string); NOT credential-like. These are the GitHub-safe display snapshots later slices render.
- `credential_ref`: non-empty; ≤256 chars; NOT credential-like (it must be a *reference*, never the secret itself); no `..` path traversal; matches the safe ref grammar `^(env:[A-Z_][A-Z0-9_]*|file:/[A-Za-z0-9_./-]+|[A-Za-z0-9_./:-]{1,256})$`.
- `is_credential_like(s) -> bool` (THE single shared heuristic, used to reject credential-like `account_id`/`alias`/`group`/`credential_ref`): true if `s` contains ASCII whitespace, OR contains `=`, OR has a known secret prefix (`sk-`, `ghp_`, `gho_`, `github_pat_`, `xox`, `AKIA`, `ASIA`, `-----BEGIN`, `Bearer `, case-insensitive), OR is a long high-entropy-ish blob (len ≥ 32 AND ≥ 32 of the chars are `[A-Za-z0-9+/=_-]` with both an ASCII letter and digit present — the length gate matches the blobish gate at 32). Conservative-but-real; documented as deliberately heuristic (a typed credential schema is out of #59 — flagged in Locked-decision notes).
- `weight`: must be `>= 1` (0 is invalid — "disabled is a separate state, not weight 0"; the issue's "invalid weights"); no explicit upper clamp (u32) but `weight == 0` is the only reject.
- `max_concurrent_leases`: must be `>= 1` (0 invalid; default 1; >1 supported).
- duplicate detection: `account_id` compared case-insensitively, `alias` compared case-insensitively — a duplicate of either across the inventory is rejected (`find_duplicate_account_id`, `find_duplicate_alias`).

`config::validate` runs these for every `cfg.accounts[i]` BEFORE the existing `Ok(())`; `sync_accounts` re-runs them (a sync path that did not go through `config::validate` still cannot persist a bad row — defense in depth).

### D4 — Migration v4: four new tables, no FKs, append-only audit (AC4)

Append exactly one entry `(4, SQL)` to the linear `MIGRATIONS` array in `state.rs` (do NOT renumber; do NOT alter `jobs`). `schema_version` goes 3→4. The SQL (one `execute_batch`, runs in its own transaction via the existing `run_migrations` loop):

```sql
CREATE TABLE accounts (
    account_id            TEXT NOT NULL PRIMARY KEY,
    alias                 TEXT NOT NULL,
    account_group         TEXT NOT NULL,
    provider              TEXT NOT NULL,
    credential_ref        TEXT NOT NULL,
    enabled               INTEGER NOT NULL,
    weight                INTEGER NOT NULL,
    max_concurrent_leases INTEGER NOT NULL,
    tombstoned            INTEGER NOT NULL DEFAULT 0,
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL
);
CREATE TABLE stage_attempts (
    stage_attempt_id TEXT NOT NULL PRIMARY KEY,
    job_id           TEXT NOT NULL,
    attempt_id       TEXT NOT NULL,
    issue_number     INTEGER NOT NULL,
    stage            TEXT NOT NULL,
    account_id       TEXT NOT NULL,
    created_at       TEXT NOT NULL
);
CREATE INDEX stage_attempts_job_idx ON stage_attempts(job_id);
CREATE TABLE account_leases (
    lease_id         TEXT NOT NULL PRIMARY KEY,
    account_id       TEXT NOT NULL,
    job_id           TEXT NOT NULL,
    attempt_id       TEXT NOT NULL,
    stage            TEXT NOT NULL,
    stage_attempt_id TEXT NOT NULL,
    account_alias    TEXT NOT NULL,
    account_group    TEXT NOT NULL,
    acquired_at      TEXT NOT NULL,
    expires_at       TEXT NOT NULL,
    heartbeat_at     TEXT,
    released_at      TEXT,
    release_reason   TEXT
);
CREATE INDEX account_leases_account_active_idx ON account_leases(account_id, released_at);
CREATE INDEX account_leases_job_active_idx ON account_leases(job_id, released_at);
CREATE TABLE account_audit_events (
    event_id         TEXT NOT NULL PRIMARY KEY,
    event_kind       TEXT NOT NULL,
    actor_kind       TEXT NOT NULL,
    actor_id         TEXT,
    account_id       TEXT,
    account_alias    TEXT,
    account_group    TEXT,
    lease_id         TEXT,
    stage_attempt_id TEXT,
    job_id           TEXT,
    detail           TEXT,
    created_at       TEXT NOT NULL
);
CREATE INDEX account_audit_events_account_idx ON account_audit_events(account_id);
```

**No FOREIGN KEY constraints** (the DB has `foreign_keys=ON`; declaring FKs would let a future `jobs` cleanup cascade-break audit history). The four tables are decoupled TEXT-keyed audit tables: an `account_leases`/`stage_attempts`/`account_audit_events` row MUST survive even if its job row is later removed (the issue: tombstone "without deleting audit history"). The one-active-lease-per-job and per-account-capacity invariants are enforced *in the acquire transaction* (D7), not by a DB constraint, because the predicate is "active" (`released_at IS NULL`) — a partial-unique index is an acceptable belt-and-suspenders but the transaction is authoritative; this plan uses the transaction (locked) and does NOT add a partial-unique index (flagged in Locked-decision notes as a possible future hardening).

The FIVE existing schema-version assertions are bumped 3→4 with comments updated (this is the ONLY change to those test files): `crates/master/tests/heartbeat_db.rs` line ~56 (`assert_eq!(version, 3)`) and line ~81 (`assert_eq!(version, 3, "second run did NOT bump version")`); `crates/master/src/state.rs` v3_tests `assert_eq!(version, 3, "fresh DB ends at v3")`, `assert_eq!(version, 3, "re-running migrations stays at v3")`, and the third `assert_eq!(version, 3)` (the partial-replay test). Anchor by content.

### D5 — Account config sync: desired-state, tombstone-not-delete, audited, atomic (AC3)

`StateStore::sync_accounts(&self, inputs: &[accounts::AccountSnapshotInput], actor: accounts::AuditActorKind, now: &str) -> Result<accounts::SyncOutcome>` — ONE transaction:

1. For each input (config = desired state): `SELECT` the existing `accounts` row by `account_id`. If absent → `INSERT` (created_at = updated_at = now, tombstoned 0) + append an `AccountCreated` audit event. If present and any mutable column differs OR it was tombstoned → `UPDATE` the mutable cols + `updated_at=now` + `tombstoned=0` + append `AccountUpdated` (or `AccountUntombstoned` when it had been tombstoned). If present and identical and not tombstoned → no write (counts as `unchanged`).
2. For each DB `accounts` row whose `account_id` is NOT in `inputs` and `tombstoned=0`: `UPDATE … SET tombstoned=1, updated_at=now` (NEVER `DELETE`) + append `AccountTombstoned`. Already-tombstoned rows absent from config are left untouched (no churn, no duplicate audit).
3. Commit. Return `SyncOutcome { created, updated, untombstoned, tombstoned, unchanged }` (counts).

`sync_accounts` re-runs the D3 validators on every input first (defense in depth) and fails the whole transaction (rolls back) on the first invalid input — partial syncs are never persisted. The pure `AccountEntry → AccountSnapshotInput` mapping + the re-validation entry point live in `accounts.rs`.

### D6 — Closed enums (AC7) in `accounts.rs`

Three closed enums, each `#[derive(Debug, Clone, Copy, PartialEq, Eq)]`, `#[serde(rename_all = "snake_case")]`, with `as_str(&self) -> &'static str`, a total `fn parse(s: &str) -> Option<Self>` (NEVER panics on an unknown string — returns `None`), and a `pub const ALL: &[Self]` with a `#[test]` pinning `ALL.len()` (the `WorkpadState` `assert_eq!(all.len(), 8)` idiom):

- `ReleaseReason` (7): `Completed`, `Failed`, `TokenExhausted`, `Superseded`, `Expired`, `OperatorReleased`, `Cancelled`.
- `AuditActorKind` (3): `Master`, `Operator`, `System`.
- `AuditEventKind` (6): `AccountCreated`, `AccountUpdated`, `AccountUntombstoned`, `AccountTombstoned`, `LeaseAcquired`, `LeaseReleased`.

Persisted as the `as_str()` snake_case string; read back via `parse` (an unknown string from a corrupt DB surfaces as a typed `anyhow` error in the read helper, never a panic).

### D7 — Lease acquire/release/heartbeat = atomic single SQLite transaction (AC5, AC6)

`StateStore::acquire_stage_attempt_lease(&self, req: &accounts::LeaseRequest, now: &str, expires_at: &str) -> Result<accounts::LeaseAcquireOutcome>` where `LeaseRequest { job_id, attempt_id, issue_number, stage, account_id }` and `LeaseAcquireOutcome` is the closed enum `Acquired(AcquiredLease) | AccountUnavailable { account_id, reason: AccountUnavailableReason } | JobAlreadyLeased { existing_lease_id } | AccountAtCapacity { account_id, max: u32 }`. In ONE `conn.transaction()` (the NEW pooled-transaction pattern — File-map note), in this order:

1. `SELECT enabled, tombstoned, alias, account_group, max_concurrent_leases FROM accounts WHERE account_id=?1`. Absent → `AccountUnavailable{Unknown}`; `tombstoned=1` → `AccountUnavailable{Tombstoned}`; `enabled=0` → `AccountUnavailable{Disabled}`.
2. `SELECT count(*) FROM account_leases WHERE job_id=?1 AND released_at IS NULL`. `> 0` → `JobAlreadyLeased{existing_lease_id}` (the AC: a job has at most one active stage-attempt lease at a time).
3. `SELECT count(*) FROM account_leases WHERE account_id=?1 AND released_at IS NULL`. `>= max_concurrent_leases` → `AccountAtCapacity{max}` (the AC: lease acquire atomically selects capacity; `max_concurrent_leases` default 1, >1 honored from the row).
4. `INSERT INTO stage_attempts` a new row (`stage_attempt_id = uuid`).
5. `INSERT INTO account_leases` an active row (`lease_id = uuid`, `released_at` NULL, `heartbeat_at = now`, `expires_at`, alias/group SNAPSHOT copied from the step-1 `accounts` row — never re-read later).
6. `INSERT INTO account_audit_events` a `LeaseAcquired` row carrying `event_kind`, `actor_kind`, `account_id`, `account_alias`/`account_group` snapshot, `lease_id`, `stage_attempt_id`, `job_id`, `created_at`, and a short sanitized `detail`.
7. `commit()`. Return `Acquired(AcquiredLease{ lease_id, stage_attempt_id, account_id, account_alias, account_group, acquired_at, expires_at })`.

**AC6 is satisfied as the UNION of two linked rows, NOT one row** (D4 deliberately keeps the audit table column set minimal — no `attempt_id`/`stage`/`expires_at`/`heartbeat_at` columns on `account_audit_events`): the `account_leases` row carries `lease_id`, `job_id`, `attempt_id`, `stage`, `stage_attempt_id`, `account_id`, `account_alias`/`account_group` snapshots, `acquired_at`, `expires_at`, `heartbeat_at`, `released_at`, `release_reason`; the `account_audit_events` row carries `lease_id`, `job_id`, `stage_attempt_id`, `account_id`, alias/group, `created_at`, sanitized `detail`. They are joined by `lease_id`. Every AC6-listed field (`lease_id`, `job_id`, `attempt_id`, `stage`, `stage_attempt_id`, internal `account_id`, display alias/group snapshots, timestamps, expiry, heartbeat, release reason, optional sanitized detail) is therefore present and is asserted populated + sanitized by the Task-7 integration test (which reads BOTH the `account_leases` row via `get_account_lease` AND the `account_audit_events` row via `latest_lease_audit_event`) and by the slice e2e.

`release_lease(&self, lease_id: &str, reason: accounts::ReleaseReason, now: &str, detail: Option<&str>) -> Result<accounts::ReleaseOutcome>` (`Released | AlreadyReleased | UnknownLease`): ONE transaction → if the lease is unknown → `UnknownLease`; if `released_at` already set → `AlreadyReleased` (no-op, NO duplicate audit — the #50 idempotency precedent); else `UPDATE … SET released_at=now, release_reason=reason.as_str()` + append a `LeaseReleased` audit event (release reason + `sanitize_detail(detail)`); commit; `Released`.

`heartbeat_lease(&self, lease_id: &str, now: &str) -> Result<accounts::HeartbeatOutcome>` (`Beat | AlreadyReleased | UnknownLease`): `UPDATE account_leases SET heartbeat_at=now WHERE lease_id=?1 AND released_at IS NULL` (the AC6 `heartbeat` field; small, no audit event — heartbeat is high-frequency). The stale-lease *reaper*/recovery that consumes `heartbeat_at`/`expires_at` is Phase 2c (OUT — D8/Non-goals).

(AC6 completeness is proven by the Task-7 integration test reading the linked `account_leases` + `account_audit_events` rows — see the "AC6 is satisfied as the UNION" paragraph above — and re-asserted by the slice e2e.)

### D8 — Phase-2a compatibility; `jobs.account` is NON-canonical for 2b; #59 is additive-only (AC8 + the issue's "stop being canonical")

#59 is the Phase 2b *foundation* and is PURELY ADDITIVE. It does NOT rewire the Phase-2a claim/dispatch path: `jobs.account` is still written at claim time exactly as today, every Phase-2a test is byte-untouched, and `crates/master/src/stage.rs` (`parse_stage_output`/`StageOutput`/`StageId`/`StageStatus`/`ReasonCode`) is byte-UNCHANGED. #59 does NOT make dispatch acquire a lease — that wiring is **#62**. "Stage attempts and leases become the audit source of truth" is satisfied *structurally*: the new tables ARE the 2b audit source of truth, and the Phase-2a `jobs.account` is explicitly documented (CONTEXT.md term + `accounts.rs` module doc) as NOT canonical for any 2b behavior. AC8 is satisfied by: (a) the `cargo test --workspace` baseline staying green (migration v4 only *adds* tables — it never `ALTER`s `jobs`; `accounts` config is optional/default-empty so every existing config + test is unaffected); (b) `stage.rs` byte-unchanged (a `git diff --stat` assertion in the final task); (c) an explicit assertion (slice e2e + a unit test) that a Phase-2a-shaped flow with NO accounts configured still works (config loads, migrations reach v4, the existing job APIs behave identically).

### D9 — Sanitization invariant (the Phase 2b hard invariant), enforced from day 1

Raw `credential_ref`, raw provider errors, emails, billing identifiers, and the internal `account_id` MUST NEVER reach any column a later slice renders to GitHub. The GitHub-facing display values are ONLY `alias`/`group` (already D3-sanitized at config time AND re-validated at sync time). `account_id` is internal-only — it is stored in `accounts`/`stage_attempts`/`account_leases`/`account_audit_events` for the audit trail but is NEVER an alias/group/detail value. `accounts::sanitize_detail(Option<&str>) -> Option<String>` is the single chokepoint for every free-text `detail` written to `account_audit_events`/the lease audit one-liner: it trims, truncates to ≤256 chars, strips control chars, and if the result `is_credential_like` it is replaced with the literal `"[redacted]"`. #59 has no GitHub-facing surface yet (that is #61/#64) but the audit columns are sanitized-from-day-1 and a test asserts a credential-like `detail` is scrubbed to `[redacted]` and that `account_id` never appears in an `alias`/`group`/`detail` column.

### D10 — No change to any Phase-2a type/enum/gate/CLI (roll-up freeze)

`JobRow` / `RuntimeFields` / `StageOutput` / `StageId` / `StageStatus` / `ReasonCode` / `WorkpadState` / `WorkpadClaim` are byte-UNCHANGED. `gate_stage`/`gate_*`/`run_*_stage`/`run_*_via_container`/`open_pr`/`compose_pr_body`/`dispatch_guard`/`claim::claim_issue`/`render_workpad_body` are byte-UNCHANGED. The ONLY `state.rs` changes are: the appended `(4, …)` `MIGRATIONS` entry, the NEW additive account/lease/audit `StateStore` methods, and the FIVE schema-version assertion bumps (3→4). The ONLY `config.rs` changes are: the additive `AccountEntry` struct, the `accounts` field + its `default_max_concurrent_leases`, and the account branch appended to `validate()`. NEW files: `crates/master/src/accounts.rs`, `scripts/test/slice59_e2e.sh`, and a thin `SyncAccounts` arm in `main.rs` (a new CLI verb mirroring `ClaimIssue` — additive; no existing arm/handler changes). `CONTEXT.md` gains the Phase 2b terms. `schema_version` ends at **4**; no enum is removed/renumbered.

### HITL framings (stated explicitly, NOT silently re-decided)

**Framing 1 — "using a SQLite transaction" with a single-process master.** AC5 wants lease acquire/release to "enforce account capacity and one active stage-attempt lease per job using a SQLite transaction". The master is a single process with one `rusqlite::Connection` behind `Arc<Mutex<Connection>>`: the Mutex serializes callers and the `conn.transaction()` provides atomicity + rollback of the multi-statement *select-capacity-and-create* (a partial failure leaves NO stage_attempt/lease/audit rows). This is the Brainstorming §7.2/§7.3-faithful model ("마스터가 단일 프로세스이므로 트랜잭션 한 번이면 두 dispatch 가 같은 계정을 동시에 잡는 race 가 원천 차단됨"). True multi-process race-proofing is not a #59 requirement (single master). Flagged as concern 1.

**Framing 2 — sync wiring scope.** AC3 wants account config sync to create/update/tombstone DB snapshots. #59 builds `sync_accounts` as a fully-tested callable API AND adds a thin `sync-accounts` CLI verb (mirroring the existing per-issue verbs) so the slice e2e drives it end-to-end and #62 daemon-wiring is trivial. Auto-syncing inside the `overmind master` daemon boot/loop is **#62** (the dispatch slice owns the daemon integration). Flagged as concern 2.

**Framing 3 — heuristic credential detection.** D3's `is_credential_like` is a conservative-but-real heuristic, not a typed credential schema. It is deliberately scoped to reject the obvious credential-shaped footguns (AC2's "credential-like ids/aliases, unsafe credential refs"); a typed/provider-aware credential model is out of #59 (it would also belong with #60's provider-aware classifier). Flagged as concern 3.

### Non-goals / scope boundary (freeze)

- #59 does NOT wire lease acquisition into dispatch/claim or the daemon loop (that is **#62**).
- #59 does NOT implement the token-exhaustion classifier or account cooldown history (that is **#60**).
- #59 does NOT implement account selection policy / weighted-LRU / selection audit (that is **#61**).
- #59 does NOT implement a stale-lease reaper, orphan-lease GC, crash replay, or any recovery that *consumes* `heartbeat_at`/`expires_at` (Phase 2c — OUT).
- #59 renders NOTHING to GitHub (no Workpad/PR/stage-output change; `stage.rs`/`workpad.rs`/`plan_gate.rs`/`pr_lifecycle.rs`/`dispatch_guard.rs` byte-UNCHANGED).
- #59 adds NO FK constraints and NO partial-unique index to the new tables (append-only audit; the acquire transaction is the authoritative invariant — D4/D7).
- #59 modifies NO Phase-2a type/enum/gate/CLI arm; the ONLY edits are the D10 additive set.

This contract is frozen for the slice.

---

## File map

**Create:**
- `crates/master/src/accounts.rs` — the PURE Phase-2b account/lease domain module (NO I/O): the closed enums `ReleaseReason`/`AuditActorKind`/`AuditEventKind` (D6) with `as_str`/`parse`/`ALL`; the structs `AccountSnapshotInput`/`AccountSnapshot`/`StageAttempt`/`AccountLease`/`AccountAuditEvent`/`LeaseRequest`/`AcquiredLease` + the outcome enums `SyncOutcome`/`LeaseAcquireOutcome`/`AccountUnavailableReason`/`ReleaseOutcome`/`HeartbeatOutcome`; the shared sanitization chokepoints `is_credential_like`/`sanitize_detail`/`validate_account_id`/`validate_alias`/`validate_group`/`validate_credential_ref`/`validate_weight`/`validate_max_concurrent_leases`/`find_duplicate_account_id`/`find_duplicate_alias`/`validate_account_entry`; the pure `AccountEntry → AccountSnapshotInput` mapping `snapshot_input_from_entry`; and `#[cfg(test)] mod accounts_tests` (exhaustive, no sqlite).
- `scripts/test/slice59_e2e.sh` — opt-in (`OVERMIND_E2E=1`) deterministic offline Phase-2b-foundation smoke (mirror the slice51 header/skip/`[slice59_e2e] ALL OK` idiom): a config with two accounts → `sync-accounts` (counts: 2 created) → re-`sync-accounts` with one account removed + one alias changed (1 updated, 1 tombstoned, audit history preserved) → a Rust integration harness (`crates/master/tests/lease_lifecycle.rs`, invoked via `cargo test`) proving acquire (capacity 1 → 2nd acquire on same account = `AccountAtCapacity`; same job 2nd acquire = `JobAlreadyLeased`; `max_concurrent_leases=2` honored), release (idempotent), and AC6 audit-field completeness + sanitization; an assertion that a NO-accounts config still loads + migrates to v4 (AC8); a wall-clock sanity guard; self-skip without `OVERMIND_E2E=1`.
- `crates/master/tests/lease_lifecycle.rs` — integration tests over a real temp `StateStore` (the `jobs_state.rs` `tmp_url()` idiom): migration reaches v4; `sync_accounts` create/update/tombstone/untombstone + audit history; `acquire_stage_attempt_lease`/`release_lease`/`heartbeat_lease` covering capacity (default 1 and >1), one-active-lease-per-job, idempotent release, unknown/disabled/tombstoned account, and full AC6 audit-field population + sanitization.

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod accounts;` as the FIRST `pub mod` declaration, immediately before `pub mod amqp;`. **Anchor by content, NOT line number.**
- `crates/master/src/config.rs` — add `AccountEntry` (after `WorkerEntry`), `default_max_concurrent_leases`, `#[serde(default)] pub accounts: Vec<AccountEntry>` on `MasterConfig`, and the account-inventory branch appended to `validate()` (delegates rules to `accounts::`). The existing `MasterConfig`/`MasterSection`/`WorkerEntry`/`validate` worker logic is byte-UNCHANGED otherwise. **Anchor by content, NOT line number.**
- `crates/master/src/state.rs` — append `(4, "<D4 SQL>")` to `MIGRATIONS`; add the `sync_accounts`/`acquire_stage_attempt_lease`/`release_lease`/`heartbeat_lease`/read-helper `StateStore` methods; bump the THREE in-file v3_tests `assert_eq!(version, 3, …)` → `4`. The existing `MIGRATIONS` v1–v3 entries, `JobRow`, `RuntimeFields`, `run_migrations`, and every existing job/worker method are byte-UNCHANGED. **Anchor by content, NOT line number.**
- `crates/master/tests/heartbeat_db.rs` — bump the TWO `assert_eq!(version, 3 …)` → `4` (+ update the `// v3 …` comment to `// v4 (Phase 2b account/lease/audit tables) added in Issue 59`). Nothing else changes. **Anchor by content, NOT line number.**
- `crates/master/src/main.rs` — add a `SyncAccounts` CLI subcommand variant + a `run_sync_accounts` handler (mirrors `ClaimIssue`/`run_claim_issue`: load config via `overmind::config::load_from_path`, `StateStore::open`, map `cfg.accounts` → `accounts::AccountSnapshotInput` via `accounts::snapshot_input_from_entry`, call `state.sync_accounts(...)`, print the `SyncOutcome` counts, exit 0; config/validate error → the existing config-error presentation + **exit 2** (the codebase config-error convention — every `load_from_path` handler returns `ExitCode::from(2)`; the Task-8 handler code uses 2)). Every existing arm/handler/the `ClaimRequest` build is byte-UNCHANGED. **Anchor by content, NOT line number.**
- `docs/examples/config.minimal.yaml` — update the header comment (the `accounts … rejected` line) to note `accounts:` is now an optional Phase-2b section; do NOT add an `accounts:` block (keep the minimal config minimal — the slice e2e supplies its own config with accounts). **Anchor by content.**
- `CONTEXT.md` — add the Phase 2b "Language" terms + "Relationships" + the Phase-2a-preservation invariant. **Anchor by content, NOT line number.**

**Regression net (must stay green):** `cargo test --workspace` (baseline at this worktree's branch point — captured in Setup; the merged #45+#46+#47+#48+#49+#50+#51). #59 adds NO `JobRow`/`RuntimeFields`/`StageOutput`/`StageId`/`StageStatus`/`ReasonCode`/`WorkpadState`/`WorkpadClaim` shape change and `ALTER`s no existing table. The ONLY existing-test edits are the FIVE schema-version `3→4` bumps (necessary — #59 *does* migrate, unlike #51). Every other existing suite (`config.rs`, `jobs_state.rs`, `cli.rs`, `verify.rs`, `gate`/`runner`/`orchestration`/`pr_lifecycle`/`claim`/`workpad` tests) re-runs UNCHANGED. The new `accounts` field is `#[serde(default)]` so YAML *parsing* of every existing config is unaffected — BUT `#[serde(default)]` does NOT make non-serde `MasterConfig { … }` **struct literals** compile: Task 4 must also add a one-line `accounts: vec![],` to every existing in-tree `MasterConfig { … }` struct-literal constructor (execution-discovered: the 5 test-helper constructors in `crates/master/src/nfs.rs`, `crates/master/src/submit.rs`, `crates/master/src/tracer.rs`, `crates/master/tests/tracer.rs`, `crates/master/tests/verify.rs` — verify the exact set with `rg 'MasterConfig \{' crates/` at execution time). These are purely additive (`accounts: vec![],`, no logic change) and MUST be staged in the Task 4 commit (extend the Step-8 `git add` accordingly).

**Pooled-transaction pattern note (read before Tasks 6 & 7):** `run_migrations(conn: &mut Connection)` is the ONLY in-tree `conn.transaction()` user and it takes `&mut Connection` **directly** — there is NO existing *pooled* (`StateStore`) transaction precedent (every existing pooled method does single-statement `conn.execute`/`conn.query_row` under `pool.lock()`). #59 introduces the first pooled transaction by holding the `pool.lock()` `MutexGuard` **mutably** inside `spawn_blocking`: `let mut conn = pool.lock().expect("…"); let tx = conn.transaction().context("…")?; …; tx.commit()?;`. This is CORRECT (std `MutexGuard<Connection>` derefs mutably to `Connection`; `Transaction::execute/query_row/prepare` take `&self`) but is a NEW pattern, not an established one. Every "transaction" mention below means this new pooled form — it is not claimed to mirror an existing pooled method.

**Test-count recipe (inherited from #49/#50/#51):** in this environment rtk collapses `cargo test --workspace` to ONE `cargo test: N passed, M ignored` line; the per-suite `^test result:` awk-sum yields `0` under rtk — **use the collapsed line as authoritative**. Keep the dual recipe:

```
cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }
```

All per-task cumulative counts below are stated relative to the Setup-captured baseline (the `## Setup` step records the exact number; the prior slice ended at **480 passed / 1 ignored** — Setup confirms it). The "1 ignored" is the pre-existing #48/#49 Docker-opt-in self-skip, unchanged by this slice (#59 adds no container path).

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are already in an isolated worktree (`/home/cisco/overmind/.claude/worktrees/issue-59-account-inventory-leases`, branched fresh from `origin/main`, which **includes** the merged #45–#51). Do **not** create a new branch.

Run: `cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: a line reporting **480 passed, 1 ignored** (the regression baseline this slice must preserve; whichever form the proxy emits — use the rtk-collapsed `cargo test: 480 passed, 1 ignored` line). Record the exact number — it is the authoritative base for every cumulative count in this plan. If it differs, use the observed number as the baseline and note it in the Execution-discovered plan defect section.

Note on the worktree-local exclude (inherited from #47, unchanged here): #47's per-worktree `core.excludesFile` is already set. #59 writes no artifacts into the worktree; the slice e2e uses its own `mktemp -d` work dir. Assert any cleanliness via `git status --porcelain`, NEVER `git check-ignore`.

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Land the `CONTEXT.md` vocabulary so reviewers have the contract terms. No logic. **Anchor every edit by content — line numbers WILL have drifted across #46–#51.**

- [ ] **Step 1: Add the Phase 2b "Language" terms**

In `CONTEXT.md`, in the `## Language` section (after the last existing term, before `## Relationships`), add these terms verbatim:

```markdown
**Account Inventory**:
The operator-owned desired-state list of LLM accounts in the master config's `accounts:` section. Each **Account Entry** carries an internal stable `account_id` slug (NEVER rendered to GitHub), a sanitized display `alias` and `group`, a `provider`, a `credential_ref` (a *reference* — env var / file / token name — NEVER an inline secret), `enabled`, `weight`, and `max_concurrent_leases` (default 1). It is desired state; dispatch reads DB current state (the **Account Snapshot**), not the config directly.
_Avoid_: account list, credentials block, provider config

**Account Snapshot**:
The durable `accounts` table row the master syncs from the **Account Inventory**: the validated account columns plus `tombstoned`, `created_at`, `updated_at`. Config is desired state; this snapshot is current state. Removed accounts are **tombstoned** (`tombstoned=1`), never deleted — audit history is preserved. The Phase-2a `jobs.account` column is explicitly NOT canonical for any Phase 2b behavior.
_Avoid_: account cache, accounts copy, synced config

**Stage Attempt**:
One audited attempt to run a stage for a job, recorded in `stage_attempts` with a fresh `stage_attempt_id`. Stage attempts (with **Account Leases**) — not `jobs.account` — are the Phase-2b audit source of truth for which account ran which stage.
_Avoid_: retry row, attempt counter, stage run

**Account Lease**:
The durable `account_leases` row a job holds for the duration of one **Stage Attempt** on one account. Acquired and released through an atomic single SQLite transaction that selects account **Lease Capacity** and creates the active lease together. A job has at most one active stage-attempt lease at a time; an account has at most `max_concurrent_leases` active leases. The lease snapshots the account `alias`/`group` at acquire time. **Account Lease** limits and worker/lane (`max_lanes`) limits are separate concepts.
_Avoid_: account lock, slot, reservation, mutex

**Lease Capacity**:
An account's `max_concurrent_leases` (default 1, `>1` supported). The atomic acquire transaction rejects with `AccountAtCapacity` when the account already has that many active (`released_at IS NULL`) leases.
_Avoid_: account limit, concurrency cap, max slots

**Account Audit Event**:
An append-only `account_audit_events` row recording an account/lease lifecycle event. `event_kind` is a closed **Audit Event Kind**; `actor_kind` is a closed **Audit Actor Kind**; free-text `detail` is sanitized (`is_credential_like` → `[redacted]`). Audit history is never deleted, including on tombstone. Raw credential refs, raw provider errors, emails, billing identifiers, and the internal `account_id` are never written to a GitHub-facing display value (only sanitized `alias`/`group` are display snapshots).
_Avoid_: audit log line, event record, history blob

**Release Reason**:
The closed enum carried on a released **Account Lease** and its `LeaseReleased` **Account Audit Event**: `completed`, `failed`, `token_exhausted`, `superseded`, `expired`, `operator_released`, `cancelled`. Never free text.
_Avoid_: release status, lease reason, end code

**Audit Actor Kind**:
The closed enum for who caused an **Account Audit Event**: `master`, `operator`, `system`. Never free text.
_Avoid_: actor type, source, who
```

- [ ] **Step 2: Add the Phase 2b "Relationships"**

In `CONTEXT.md`'s `## Relationships` section, append:

```markdown
- The master syncs the operator-owned **Account Inventory** (config desired state) into durable **Account Snapshot** rows: new accounts are inserted, changed accounts updated, and accounts absent from config are **tombstoned** (never deleted) — every change appends an **Account Audit Event**. The sync is one atomic SQLite transaction and re-validates every entry (defense in depth) so a partial/invalid sync is never persisted.
- A job acquires exactly one **Account Lease** per **Stage Attempt** through an atomic single SQLite transaction that, together, selects the account's **Lease Capacity**, asserts the job has no other active lease, creates the `stage_attempts` + `account_leases` rows, and appends a `LeaseAcquired` **Account Audit Event**. Release is idempotent and appends a `LeaseReleased` event with a closed **Release Reason**.
- Phase 2b account/lease/audit state is strictly additive over Phase 2a: `jobs.account` and the Phase-2a Workpad / **Stage Output** / **Plan Gate** / master-owned **PR Lifecycle** contracts are byte-unchanged. `jobs.account` is NOT the canonical account reference for Phase 2b — **Stage Attempt** + **Account Lease** + **Account Audit Event** are. Wiring lease acquisition into dispatch is a later slice; #59 only builds + tests the substrate.
- Raw `credential_ref`, raw provider errors, emails, billing identifiers, and the internal `account_id` are never rendered to any GitHub-facing surface; only the sanitized `alias`/`group` snapshots are display values. Sanitization (`is_credential_like` / `sanitize_detail`) is a single shared chokepoint reused by config validation and DB sync.
```

- [ ] **Step 3: Commit**

```bash
git add CONTEXT.md
git commit -m "Issue 59: CONTEXT.md — Phase 2b account inventory + lease domain language"
```

(No code yet — `cargo test --workspace` count is unchanged from the Setup baseline; do not run it for a docs-only commit.)

---

## Task 2: `accounts` module skeleton + closed enums + `lib.rs` decl

Create the pure leaf module and the three closed enums with `as_str`/`parse`/`ALL` + closed-set pin tests. **TDD.**

**Files:**
- Create: `crates/master/src/accounts.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add the module declaration**

In `crates/master/src/lib.rs`, add `pub mod accounts;` as the FIRST `pub mod` line, immediately before `pub mod amqp;` (alphabetical; anchor by the `pub mod amqp;` content):

```rust
pub mod accounts;
pub mod amqp;
```

- [ ] **Step 2: Write `accounts.rs` with the three closed enums + the failing closed-set tests**

Create `crates/master/src/accounts.rs`:

```rust
//! Phase 2b (#59) account-inventory + stage-attempt-lease domain.
//!
//! PURE leaf module: NO I/O, no sqlite, no tokio. It owns the closed
//! enums, the row/domain structs, the single shared sanitization
//! chokepoints, and the pure config→snapshot mapping. `config::validate`
//! and `state::sync_accounts` both call the validators here so the rule
//! lives once.
//!
//! Phase-2a `jobs.account` is NOT the canonical account reference for
//! Phase 2b — `stage_attempts` + `account_leases` + `account_audit_events`
//! are the 2b audit source of truth (#59 builds the substrate; wiring it
//! into dispatch is #62). Nothing here renders to GitHub; only the
//! sanitized `alias`/`group` snapshots are display values.

use serde::{Deserialize, Serialize};

/// Why an [`AccountLease`] was released. Closed set (#59 AC7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseReason {
    Completed,
    Failed,
    TokenExhausted,
    Superseded,
    Expired,
    OperatorReleased,
    Cancelled,
}

impl ReleaseReason {
    pub const ALL: &'static [ReleaseReason] = &[
        ReleaseReason::Completed,
        ReleaseReason::Failed,
        ReleaseReason::TokenExhausted,
        ReleaseReason::Superseded,
        ReleaseReason::Expired,
        ReleaseReason::OperatorReleased,
        ReleaseReason::Cancelled,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            ReleaseReason::Completed => "completed",
            ReleaseReason::Failed => "failed",
            ReleaseReason::TokenExhausted => "token_exhausted",
            ReleaseReason::Superseded => "superseded",
            ReleaseReason::Expired => "expired",
            ReleaseReason::OperatorReleased => "operator_released",
            ReleaseReason::Cancelled => "cancelled",
        }
    }

    /// Total parse — `None` on any unknown string (never panics).
    pub fn parse(s: &str) -> Option<ReleaseReason> {
        ReleaseReason::ALL
            .iter()
            .copied()
            .find(|r| r.as_str() == s)
    }
}

/// Who caused an [`AccountAuditEvent`]. Closed set (#59 AC7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditActorKind {
    Master,
    Operator,
    System,
}

impl AuditActorKind {
    pub const ALL: &'static [AuditActorKind] = &[
        AuditActorKind::Master,
        AuditActorKind::Operator,
        AuditActorKind::System,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            AuditActorKind::Master => "master",
            AuditActorKind::Operator => "operator",
            AuditActorKind::System => "system",
        }
    }

    pub fn parse(s: &str) -> Option<AuditActorKind> {
        AuditActorKind::ALL
            .iter()
            .copied()
            .find(|a| a.as_str() == s)
    }
}

/// What kind of account/lease lifecycle event. Closed set (#59 AC7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditEventKind {
    AccountCreated,
    AccountUpdated,
    AccountUntombstoned,
    AccountTombstoned,
    LeaseAcquired,
    LeaseReleased,
}

impl AuditEventKind {
    pub const ALL: &'static [AuditEventKind] = &[
        AuditEventKind::AccountCreated,
        AuditEventKind::AccountUpdated,
        AuditEventKind::AccountUntombstoned,
        AuditEventKind::AccountTombstoned,
        AuditEventKind::LeaseAcquired,
        AuditEventKind::LeaseReleased,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            AuditEventKind::AccountCreated => "account_created",
            AuditEventKind::AccountUpdated => "account_updated",
            AuditEventKind::AccountUntombstoned => "account_untombstoned",
            AuditEventKind::AccountTombstoned => "account_tombstoned",
            AuditEventKind::LeaseAcquired => "lease_acquired",
            AuditEventKind::LeaseReleased => "lease_released",
        }
    }

    pub fn parse(s: &str) -> Option<AuditEventKind> {
        AuditEventKind::ALL
            .iter()
            .copied()
            .find(|e| e.as_str() == s)
    }
}

#[cfg(test)]
mod accounts_tests {
    use super::*;

    #[test]
    fn release_reason_closed_set_pinned() {
        assert_eq!(ReleaseReason::ALL.len(), 7);
        for r in ReleaseReason::ALL {
            assert_eq!(ReleaseReason::parse(r.as_str()), Some(*r));
        }
        assert_eq!(ReleaseReason::parse("not_a_reason"), None);
    }

    #[test]
    fn audit_actor_kind_closed_set_pinned() {
        assert_eq!(AuditActorKind::ALL.len(), 3);
        for a in AuditActorKind::ALL {
            assert_eq!(AuditActorKind::parse(a.as_str()), Some(*a));
        }
        assert_eq!(AuditActorKind::parse("intern"), None);
    }

    #[test]
    fn audit_event_kind_closed_set_pinned() {
        assert_eq!(AuditEventKind::ALL.len(), 6);
        for e in AuditEventKind::ALL {
            assert_eq!(AuditEventKind::parse(e.as_str()), Some(*e));
        }
        assert_eq!(AuditEventKind::parse("account_exploded"), None);
    }
}
```

- [ ] **Step 3: Run the new tests to verify they pass (and the crate compiles)**

Run: `cargo test -p overmind --lib accounts_tests 2>&1 | tail -15`
Expected: `release_reason_closed_set_pinned`, `audit_actor_kind_closed_set_pinned`, `audit_event_kind_closed_set_pinned` all PASS (3 passed).

- [ ] **Step 4: Run the full workspace suite to confirm no regression**

Run: `cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: baseline + 3 = **483 passed, 1 ignored** (relative to the Setup-captured 480; adjust if the Setup baseline differed).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/accounts.rs crates/master/src/lib.rs
git commit -m "Issue 59: accounts module skeleton + ReleaseReason/AuditActorKind/AuditEventKind closed enums"
```

---

## Task 3: Pure sanitization + validation helpers (`accounts.rs`)

The single shared rules (D3/D9), reused by `config::validate` and `state::sync_accounts`. **TDD — write the failing tests first.**

**Files:**
- Modify: `crates/master/src/accounts.rs`

- [ ] **Step 1: Write the failing tests**

Append to `mod accounts_tests` in `crates/master/src/accounts.rs`:

```rust
    #[test]
    fn is_credential_like_flags_secret_shapes() {
        // secret-prefixed
        assert!(is_credential_like("sk-ant-api03-AAAA"));
        assert!(is_credential_like("ghp_0123456789abcdef"));
        assert!(is_credential_like("github_pat_11ABCDEF"));
        assert!(is_credential_like("xoxb-1-2-abcdef"));
        assert!(is_credential_like("AKIAIOSFODNN7EXAMPLE"));
        assert!(is_credential_like("Bearer abc.def.ghi"));
        assert!(is_credential_like("-----BEGIN PRIVATE KEY-----"));
        // whitespace / '='
        assert!(is_credential_like("has space"));
        assert!(is_credential_like("KEY=value"));
        // long high-entropy-ish blob
        assert!(is_credential_like(
            "Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8Qr9St0Uv1Wx2Yz3"
        ));
        // safe references / single-token display strings are NOT cred-like
        assert!(!is_credential_like("env:CLAUDE_TOKEN"));
        assert!(!is_credential_like("file:/run/secrets/acct-a"));
        assert!(!is_credential_like("team-alpha"));
        assert!(!is_credential_like("acct-a"));
        // `is_credential_like` flags ANY whitespace by design; a human
        // alias like "Alpha Pool" is therefore credential-like to THIS
        // raw rule — `validate_display` (Step 3) deliberately evaluates
        // the WHITESPACE-COLLAPSED value so multi-word aliases are valid.
        assert!(is_credential_like("Alpha Pool"));
    }

    #[test]
    fn validate_account_id_grammar() {
        assert!(validate_account_id("acct-a").is_ok());
        assert!(validate_account_id("a1_b-c").is_ok());
        assert!(validate_account_id("").is_err()); // empty
        assert!(validate_account_id("Acct-A").is_err()); // uppercase
        assert!(validate_account_id("-lead").is_err()); // leading '-'
        assert!(validate_account_id("acct a").is_err()); // space
        assert!(validate_account_id("sk-ant-credential-like-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_err());
        assert!(validate_account_id(&"a".repeat(65)).is_err()); // too long
    }

    #[test]
    fn validate_alias_and_group_are_github_safe() {
        assert!(validate_alias("Alpha Pool").is_ok());
        assert!(validate_group("team-alpha").is_ok());
        assert!(validate_alias("").is_err());
        assert!(validate_alias("has\nnewline").is_err());
        assert!(validate_alias("ops@example.com").is_err()); // email-shaped
        assert!(validate_alias(&"x".repeat(65)).is_err());
        assert!(validate_group("ghp_0123456789abcdef0123456789abcdef").is_err()); // credential-like
    }

    #[test]
    fn validate_credential_ref_is_a_reference_not_a_secret() {
        assert!(validate_credential_ref("env:CLAUDE_TOKEN").is_ok());
        assert!(validate_credential_ref("file:/run/secrets/acct-a").is_ok());
        assert!(validate_credential_ref("vault-acct-a").is_ok());
        assert!(validate_credential_ref("").is_err());
        assert!(validate_credential_ref("sk-ant-api03-REALSECRETLOOKINGVALUE0000").is_err());
        assert!(validate_credential_ref("file:/etc/../secrets").is_err()); // traversal
        assert!(validate_credential_ref("has space").is_err());
    }

    #[test]
    fn validate_weight_and_concurrency() {
        assert!(validate_weight(1).is_ok());
        assert!(validate_weight(100).is_ok());
        assert!(validate_weight(0).is_err());
        assert!(validate_max_concurrent_leases(1).is_ok());
        assert!(validate_max_concurrent_leases(5).is_ok());
        assert!(validate_max_concurrent_leases(0).is_err());
    }

    #[test]
    fn duplicate_detection_is_case_insensitive() {
        let ids = ["acct-a".to_string(), "ACCT-A".to_string()];
        assert_eq!(find_duplicate_account_id(&ids), Some("acct-a".to_string()));
        let aliases = ["Alpha".to_string(), "alpha".to_string()];
        assert_eq!(find_duplicate_alias(&aliases), Some("alpha".to_string()));
        let uniq = ["a".to_string(), "b".to_string()];
        assert_eq!(find_duplicate_account_id(&uniq), None);
    }

    #[test]
    fn sanitize_detail_redacts_credential_like_and_bounds_length() {
        assert_eq!(sanitize_detail(None), None);
        assert_eq!(sanitize_detail(Some("  lease ok  ")), Some("lease ok".to_string()));
        assert_eq!(
            sanitize_detail(Some("token=ghp_0123456789abcdef")),
            Some("[redacted]".to_string())
        );
        let long = "a".repeat(400);
        assert_eq!(sanitize_detail(Some(&long)).unwrap().len(), 256);
        // control chars stripped
        assert_eq!(sanitize_detail(Some("a\tb\nc")), Some("a b c".to_string()));
    }
```

- [ ] **Step 2: Run to verify the tests fail to compile (helpers undefined)**

Run: `cargo test -p overmind --lib accounts_tests 2>&1 | tail -15`
Expected: FAIL — `cannot find function ` `is_credential_like`/`validate_account_id`/… in this scope.

- [ ] **Step 3: Implement the helpers**

Append to `crates/master/src/accounts.rs` (before `#[cfg(test)]`):

```rust
const MAX_ID_LEN: usize = 64;
const MAX_DISPLAY_LEN: usize = 64;
const MAX_REF_LEN: usize = 256;
const MAX_DETAIL_LEN: usize = 256;

/// THE single shared credential-shape heuristic (D3/D9). Conservative
/// but real: rejects the obvious credential-shaped footguns. Not a typed
/// credential schema (deliberately out of #59 scope).
pub fn is_credential_like(s: &str) -> bool {
    if s.chars().any(|c| c.is_ascii_whitespace()) || s.contains('=') {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "github_pat_",
        "xox",
        "akia",
        "asia",
        "-----begin",
        "bearer ",
    ];
    if PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    if s.len() >= 32 {
        let blobish = s
            .chars()
            .filter(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-')
            })
            .count();
        let has_alpha = s.chars().any(|c| c.is_ascii_alphabetic());
        let has_digit = s.chars().any(|c| c.is_ascii_digit());
        if blobish >= 32 && has_alpha && has_digit {
            return true;
        }
    }
    false
}

/// Trim, strip control chars (→ space), bound to 256, redact if the
/// result looks credential-like. The single chokepoint for every
/// free-text `detail` written to the audit (D9).
pub fn sanitize_detail(detail: Option<&str>) -> Option<String> {
    let raw = detail?;
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed.chars().take(MAX_DETAIL_LEN).collect();
    // Free-text detail is legitimately multi-word; do NOT redact on the
    // bare whitespace rule (`is_credential_like` flags ANY space). Redact
    // only the unambiguous credential shapes (prefix / '=' / long-entropy
    // blob) evaluated on the whitespace-collapsed value (CRIT-1 fix).
    let collapsed: String = bounded.split_whitespace().collect::<Vec<_>>().join("");
    if is_credential_like(&collapsed) {
        return Some("[redacted]".to_string());
    }
    Some(bounded)
}

pub fn validate_account_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("account_id is empty".to_string());
    }
    if id.len() > MAX_ID_LEN {
        return Err(format!("account_id {id:?} exceeds {MAX_ID_LEN} chars"));
    }
    if is_credential_like(id) {
        return Err(format!("account_id {id:?} looks credential-like"));
    }
    let mut chars = id.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "account_id {id:?} must start with [a-z0-9]"
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!(
            "account_id {id:?} must match [a-z0-9][a-z0-9_-]*"
        ));
    }
    Ok(())
}

fn validate_display(field: &str, v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(format!("{field} is empty"));
    }
    if v.len() > MAX_DISPLAY_LEN {
        return Err(format!("{field} {v:?} exceeds {MAX_DISPLAY_LEN} chars"));
    }
    if !v.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
        return Err(format!(
            "{field} {v:?} has control/non-ascii-graphic chars"
        ));
    }
    if v.contains('@') {
        return Err(format!("{field} {v:?} is email-shaped"));
    }
    // Display fields may contain human spaces, so do NOT apply the
    // whitespace-rejecting `is_credential_like` to the raw value —
    // evaluate it on the whitespace-collapsed value so a multi-word
    // alias is valid while a credential prefix / '=' / long-entropy blob
    // is still rejected (the locked rule; matches `sanitize_detail`).
    let collapsed: String = v.split_whitespace().collect::<Vec<_>>().join("");
    if is_credential_like(&collapsed) {
        return Err(format!("{field} {v:?} looks credential-like"));
    }
    Ok(())
}

pub fn validate_alias(alias: &str) -> Result<(), String> {
    validate_display("alias", alias)
}

pub fn validate_group(group: &str) -> Result<(), String> {
    validate_display("group", group)
}

pub fn validate_credential_ref(cref: &str) -> Result<(), String> {
    if cref.is_empty() {
        return Err("credential_ref is empty".to_string());
    }
    if cref.len() > MAX_REF_LEN {
        return Err(format!("credential_ref exceeds {MAX_REF_LEN} chars"));
    }
    if cref.contains("..") {
        return Err(format!("credential_ref {cref:?} contains '..' traversal"));
    }
    if is_credential_like(cref) {
        return Err(format!(
            "credential_ref {cref:?} looks like an inline secret; use a reference (env:NAME / file:/path / token-name)"
        ));
    }
    let safe = if let Some(name) = cref.strip_prefix("env:") {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            && name
                .chars()
                .next()
                .map(|c| c.is_ascii_uppercase() || c == '_')
                .unwrap_or(false)
    } else if let Some(path) = cref.strip_prefix("file:/") {
        !path.is_empty()
            && path
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
    } else {
        cref.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '-'))
    };
    if !safe {
        return Err(format!(
            "credential_ref {cref:?} must match env:NAME | file:/path | a safe [A-Za-z0-9_./:-] token"
        ));
    }
    Ok(())
}

pub fn validate_weight(weight: u32) -> Result<(), String> {
    if weight == 0 {
        return Err("weight must be >= 1 (disabled is a separate state, not weight 0)".to_string());
    }
    Ok(())
}

pub fn validate_max_concurrent_leases(max: u32) -> Result<(), String> {
    if max == 0 {
        return Err("max_concurrent_leases must be >= 1".to_string());
    }
    Ok(())
}

fn first_case_insensitive_dup(values: &[String]) -> Option<String> {
    let mut seen = std::collections::HashSet::<String>::new();
    for v in values {
        let key = v.to_ascii_lowercase();
        if !seen.insert(key) {
            return Some(v.to_ascii_lowercase());
        }
    }
    None
}

pub fn find_duplicate_account_id(ids: &[String]) -> Option<String> {
    first_case_insensitive_dup(ids)
}

pub fn find_duplicate_alias(aliases: &[String]) -> Option<String> {
    first_case_insensitive_dup(aliases)
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p overmind --lib accounts_tests 2>&1 | tail -20`
Expected: all `accounts_tests` PASS (the 3 closed-enum tests from Task 2 + the 7 new Task-3 tests). The Step-1 expectations were authored CORRECT for the final Step-3 implementation: `is_credential_like("Alpha Pool")` is `true` (raw whitespace rule) AND `validate_alias("Alpha Pool")` is `Ok` (because `validate_display` evaluates the whitespace-collapsed value `"AlphaPool"`, which is not credential-like) — no contradiction, no Step-1 edit needed. The locked rule: display fields + `sanitize_detail` apply the prefix/'='/long-entropy check on the **whitespace-collapsed** value, NEVER the raw whitespace rule.

- [ ] **Step 5: Run the full workspace suite**

Run: `cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: baseline + 10 = **490 passed, 1 ignored**.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/accounts.rs
git commit -m "Issue 59: accounts — shared sanitization/validation chokepoints (is_credential_like, validate_*, sanitize_detail, dup detection)"
```

---

## Task 4: `AccountEntry` config schema + `validate()` account branch

Add the operator-facing config shape (D2) + the validation branch (D3) reusing Task-3 helpers. **TDD.**

**Files:**
- Modify: `crates/master/src/config.rs`
- Test: `crates/master/src/config.rs` (the existing in-file `mod tests`) + `crates/master/tests/config.rs`

- [ ] **Step 1: Write the failing tests**

In `crates/master/src/config.rs`'s in-file `mod tests` (anchor: the existing `mod tests {` near the file end), add:

```rust
    fn account_yaml(extra: &str) -> String {
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\naccounts:\n{extra}"
        )
    }

    #[test]
    fn accounts_section_is_optional_default_empty() {
        // A config with NO accounts: key still parses (pre-2b configs).
        let yaml = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n";
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, yaml).unwrap();
        let cfg = super::load_from_path(&p).expect("loads without accounts");
        assert!(cfg.accounts.is_empty());
    }

    #[test]
    fn valid_accounts_load_and_default_max_concurrent_leases() {
        let yaml = account_yaml(
            "  - account_id: acct-a\n    alias: \"Alpha Pool\"\n    group: team-alpha\n    provider: claude\n    credential_ref: env:ACCT_A\n    enabled: true\n    weight: 3\n",
        );
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, yaml).unwrap();
        let cfg = super::load_from_path(&p).expect("valid accounts load");
        assert_eq!(cfg.accounts.len(), 1);
        assert_eq!(cfg.accounts[0].account_id, "acct-a");
        assert_eq!(cfg.accounts[0].max_concurrent_leases, 1); // serde default
    }

    #[test]
    fn invalid_accounts_are_rejected() {
        let cases = [
            // credential-like account_id
            "  - account_id: \"sk-ant-credentialvalue000000000000000000000000\"\n    alias: A\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 1\n",
            // email-shaped alias
            "  - account_id: acct-a\n    alias: ops@example.com\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 1\n",
            // inline-secret-looking credential_ref
            "  - account_id: acct-a\n    alias: A\n    group: g\n    provider: claude\n    credential_ref: \"ghp_0123456789abcdef0123456789abcdef\"\n    enabled: true\n    weight: 1\n",
            // weight 0
            "  - account_id: acct-a\n    alias: A\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 0\n",
            // max_concurrent_leases 0
            "  - account_id: acct-a\n    alias: A\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 1\n    max_concurrent_leases: 0\n",
        ];
        for (i, body) in cases.iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("c.yaml");
            std::fs::write(&p, account_yaml(body)).unwrap();
            assert!(
                super::load_from_path(&p).is_err(),
                "case {i} should be rejected"
            );
        }
    }

    #[test]
    fn duplicate_account_id_and_alias_rejected() {
        let dup_id = account_yaml(
            "  - account_id: acct-a\n    alias: A1\n    group: g\n    provider: claude\n    credential_ref: env:X\n    enabled: true\n    weight: 1\n  - account_id: ACCT-A\n    alias: A2\n    group: g\n    provider: claude\n    credential_ref: env:Y\n    enabled: true\n    weight: 1\n",
        );
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, dup_id).unwrap();
        assert!(super::load_from_path(&p).is_err(), "dup account_id rejected");
    }
```

- [ ] **Step 2: Run to verify the tests fail (no `accounts` field / no validation)**

Run: `cargo test -p overmind --lib config::tests 2>&1 | tail -15`
Expected: FAIL — `no field `accounts` on type `&MasterConfig`` (and the parse tests fail because `deny_unknown_fields` rejects the `accounts:` key).

- [ ] **Step 3: Add `AccountEntry` + the `accounts` field**

In `crates/master/src/config.rs`, immediately after the `WorkerEntry` struct (anchor: the `pub struct WorkerEntry { … }` block and its derive), add:

```rust
/// Phase 2b (#59) operator-owned account inventory entry. Derive mirrors
/// `WorkerEntry`. `account_id` is an internal stable slug NEVER rendered
/// to GitHub; `alias`/`group` are sanitized display snapshots;
/// `credential_ref` is a *reference* (env:NAME / file:/path / token-name),
/// never an inline secret. Validated by `validate()` via `accounts::`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccountEntry {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub credential_ref: String,
    pub enabled: bool,
    pub weight: u32,
    #[serde(default = "default_max_concurrent_leases")]
    pub max_concurrent_leases: u32,
}

fn default_max_concurrent_leases() -> u32 {
    1
}
```

In `MasterConfig`, add the field after `pub workers: Vec<WorkerEntry>,` (anchor: the `pub workers` line):

```rust
    #[serde(default)]
    pub accounts: Vec<AccountEntry>,
```

- [ ] **Step 4: Add the account-inventory branch to `validate()`**

In `crates/master/src/config.rs`'s `pub fn validate(cfg: &MasterConfig, path: &Path) -> Result<(), ConfigError>`, immediately before the final `Ok(())` (anchor: the worker loop's closing `}` then `Ok(())`), add:

```rust
    // Phase 2b (#59) account inventory. Rules live ONCE in `accounts::`
    // (shared with `state::sync_accounts`). `account_id`/`alias` dups are
    // checked case-insensitively across the whole inventory.
    {
        use crate::accounts;
        for (idx, a) in cfg.accounts.iter().enumerate() {
            let ctx = |m: String| to_err(format!("accounts[{idx}]: {m}"));
            accounts::validate_account_id(&a.account_id).map_err(ctx)?;
            accounts::validate_alias(&a.alias).map_err(ctx)?;
            accounts::validate_group(&a.group).map_err(ctx)?;
            accounts::validate_credential_ref(&a.credential_ref).map_err(ctx)?;
            accounts::validate_weight(a.weight).map_err(ctx)?;
            accounts::validate_max_concurrent_leases(a.max_concurrent_leases)
                .map_err(ctx)?;
            if a.provider.trim().is_empty() {
                return Err(to_err(format!("accounts[{idx}]: provider is empty")));
            }
        }
        let ids: Vec<String> = cfg.accounts.iter().map(|a| a.account_id.clone()).collect();
        if let Some(dup) = accounts::find_duplicate_account_id(&ids) {
            return Err(to_err(format!("duplicate account_id '{dup}'")));
        }
        let aliases: Vec<String> = cfg.accounts.iter().map(|a| a.alias.clone()).collect();
        if let Some(dup) = accounts::find_duplicate_alias(&aliases) {
            return Err(to_err(format!("duplicate account alias '{dup}'")));
        }
    }
    Ok(())
}
```

(Replace the existing trailing `    Ok(())\n}` of `validate` with the block above ending in `Ok(())\n}` — the worker loop is byte-unchanged.)

- [ ] **Step 5: Run the config tests to verify they pass**

Run: `cargo test -p overmind --lib config::tests 2>&1 | tail -20`
Expected: the 5 new tests (`accounts_section_is_optional_default_empty`, `valid_accounts_load_and_default_max_concurrent_leases`, `invalid_accounts_are_rejected`, `duplicate_account_id_and_alias_rejected`) PASS; every pre-existing `config::tests` test still PASSES.

- [ ] **Step 6: Update `docs/examples/config.minimal.yaml` header comment**

Anchor: the literal three comment lines at the top of the file (lines 3–5):

```
# Only the `master` and `workers` sections are recognized in Phase 1.
# `accounts`, `projects`, `policies`, `notifications`, and worker
# `lane_resources` arrive in later phases and are rejected if present.
```

Replace exactly those three lines with (preserve the "recognized" framing — do not change it to "required"):

```yaml
# The `master` and `workers` sections are required. As of Phase 2b (#59)
# an optional `accounts:` section is also recognized (operator-owned
# account inventory). `projects`, `policies`, `notifications`, and worker
# `lane_resources` arrive in later phases and are rejected if present.
```

Do NOT add an `accounts:` block to the minimal config. (`tests/docs.rs` only greps `Brainstorming.md` and does NOT load this file, so no test depends on this comment.) Confirm the config suite is unaffected: `cargo test -p overmind --test config 2>&1 | tail -5` → PASS.

- [ ] **Step 7: Run the full workspace suite**

Run: `cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: baseline + 10 + 5 = **495 passed, 1 ignored** (the 5 new config tests; `accounts_section_is_optional_default_empty` + `valid_accounts_load_and_default_max_concurrent_leases` + `invalid_accounts_are_rejected` + `duplicate_account_id_and_alias_rejected` = 4 fns — recount precisely from the test run and record the real number).

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/config.rs docs/examples/config.minimal.yaml \
  crates/master/src/nfs.rs crates/master/src/submit.rs crates/master/src/tracer.rs \
  crates/master/tests/tracer.rs crates/master/tests/verify.rs
git commit -m "Issue 59: config — AccountEntry + accounts inventory + validate() account branch (rules via accounts::)"
```

---

## Task 5: Migration v4 — the four Phase 2b tables

Append the v4 migration (D4); bump the FIVE schema-version assertions. **TDD.**

**Files:**
- Modify: `crates/master/src/state.rs`
- Modify: `crates/master/tests/heartbeat_db.rs`

- [ ] **Step 1: Write the failing migration test**

In `crates/master/src/state.rs`'s in-file test module (anchor: the existing `mod v3_tests` / migration test module), add a new test:

```rust
    #[test]
    fn migration_v4_creates_phase2b_tables() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        super::run_migrations(&mut conn).unwrap();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 4, "fresh DB ends at v4 (Phase 2b)");
        for t in [
            "accounts",
            "stage_attempts",
            "account_leases",
            "account_audit_events",
        ] {
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "table {t} exists after v4");
        }
        // jobs table is byte-unchanged (no ALTER in v4).
        let jobs_cols: i64 = conn
            .query_row(
                "SELECT count(*) FROM pragma_table_info('jobs')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(jobs_cols, 19, "jobs still has its 19 v1+v3 columns");
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --lib migration_v4_creates_phase2b_tables 2>&1 | tail -10`
Expected: FAIL — `assertion `left == right` failed … left: 3, right: 4`.

- [ ] **Step 3: Append the v4 migration**

In `crates/master/src/state.rs`'s `const MIGRATIONS`, append a new tuple after the v3 entry (anchor: the v3 entry's closing `",` and the array's closing `];`):

```rust
    (
        4,
        // Issue #59 (Phase 2b/Slice 1): account inventory + stage-attempt
        // leases + append-only audit. ADDITIVE ONLY — no ALTER of `jobs`.
        // No FK constraints: the audit must survive job cleanup
        // (tombstone-not-delete); the one-active-lease-per-job and
        // per-account capacity invariants are enforced in the acquire
        // transaction, not by a DB constraint (the predicate is "active"
        // = released_at IS NULL).
        "CREATE TABLE accounts (
             account_id            TEXT NOT NULL PRIMARY KEY,
             alias                 TEXT NOT NULL,
             account_group         TEXT NOT NULL,
             provider              TEXT NOT NULL,
             credential_ref        TEXT NOT NULL,
             enabled               INTEGER NOT NULL,
             weight                INTEGER NOT NULL,
             max_concurrent_leases INTEGER NOT NULL,
             tombstoned            INTEGER NOT NULL DEFAULT 0,
             created_at            TEXT NOT NULL,
             updated_at            TEXT NOT NULL
         );
         CREATE TABLE stage_attempts (
             stage_attempt_id TEXT NOT NULL PRIMARY KEY,
             job_id           TEXT NOT NULL,
             attempt_id       TEXT NOT NULL,
             issue_number     INTEGER NOT NULL,
             stage            TEXT NOT NULL,
             account_id       TEXT NOT NULL,
             created_at       TEXT NOT NULL
         );
         CREATE INDEX stage_attempts_job_idx ON stage_attempts(job_id);
         CREATE TABLE account_leases (
             lease_id         TEXT NOT NULL PRIMARY KEY,
             account_id       TEXT NOT NULL,
             job_id           TEXT NOT NULL,
             attempt_id       TEXT NOT NULL,
             stage            TEXT NOT NULL,
             stage_attempt_id TEXT NOT NULL,
             account_alias    TEXT NOT NULL,
             account_group    TEXT NOT NULL,
             acquired_at      TEXT NOT NULL,
             expires_at       TEXT NOT NULL,
             heartbeat_at     TEXT,
             released_at      TEXT,
             release_reason   TEXT
         );
         CREATE INDEX account_leases_account_active_idx ON account_leases(account_id, released_at);
         CREATE INDEX account_leases_job_active_idx ON account_leases(job_id, released_at);
         CREATE TABLE account_audit_events (
             event_id         TEXT NOT NULL PRIMARY KEY,
             event_kind       TEXT NOT NULL,
             actor_kind       TEXT NOT NULL,
             actor_id         TEXT,
             account_id       TEXT,
             account_alias    TEXT,
             account_group    TEXT,
             lease_id         TEXT,
             stage_attempt_id TEXT,
             job_id           TEXT,
             detail           TEXT,
             created_at       TEXT NOT NULL
         );
         CREATE INDEX account_audit_events_account_idx ON account_audit_events(account_id);",
    ),
```

- [ ] **Step 4: Bump the three in-file v3_tests assertions 3→4**

In `crates/master/src/state.rs`'s test module, update each (anchor by the assertion string content, NOT line number):

- `assert_eq!(version, 3, "fresh DB ends at v3");` → `assert_eq!(version, 4, "fresh DB ends at v4");`
- `assert_eq!(version, 3, "re-running migrations stays at v3");` → `assert_eq!(version, 4, "re-running migrations stays at v4");`
- the partial-replay test's `assert_eq!(version, 3);` → `assert_eq!(version, 4);` (anchor: it follows the `INSERT INTO schema_version(version) VALUES (?1)` partial-seed loop in that test).

The `mod v3_tests` module name + the `*_v3_*`-named fns are INTENTIONALLY left unchanged (only the asserted *values* bump 3→4) — renaming them is out of scope and would be churn; D10's "ONLY change is the version bump" governs.

- [ ] **Step 5: Bump the two `heartbeat_db.rs` assertions 3→4**

In `crates/master/tests/heartbeat_db.rs` (anchor by content):

- `assert_eq!(version, 3); // v3 (runtime durable columns) added in Issue 47` → `assert_eq!(version, 4); // v4 (Phase 2b account/lease/audit tables) added in Issue 59`
- `assert_eq!(version, 3, "second run did NOT bump version"); // v3 …` → `assert_eq!(version, 4, "second run did NOT bump version"); // v4 (Phase 2b account/lease/audit tables) added in Issue 59`

- [ ] **Step 6: Run the migration + schema-version tests to verify they pass**

Run: `cargo test -p overmind --lib migration_v4_creates_phase2b_tables 2>&1 | tail -8 && cargo test -p overmind --test heartbeat_db 2>&1 | tail -8`
Expected: `migration_v4_creates_phase2b_tables` PASS; `heartbeat_db` suite PASS (the version assertions now expect 4).

- [ ] **Step 7: Run the full workspace suite**

Run: `cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: previous + 1 = **496 passed, 1 ignored** (the new migration test; the 5 bumped assertions are within already-counted tests).

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/heartbeat_db.rs
git commit -m "Issue 59: state — migration v4 (accounts/stage_attempts/account_leases/account_audit_events); schema_version 3->4"
```

---

## Task 6: `sync_accounts` — desired-state sync with tombstone + audit

Atomic config→DB sync (D5). **TDD via the integration test file** (`StateStore` needs a real sqlite file — use the `jobs_state.rs` `tmp_url()` idiom).

**Files:**
- Modify: `crates/master/src/accounts.rs` (the `AccountSnapshotInput` struct + `snapshot_input_from_entry` + `SyncOutcome`)
- Modify: `crates/master/src/state.rs` (the `sync_accounts` method + a `count_account_audit_events`/`get_account_snapshot` read helper)
- Create: `crates/master/tests/lease_lifecycle.rs`

- [ ] **Step 1: Add the pure types + mapping to `accounts.rs`**

Append to `crates/master/src/accounts.rs` (before `#[cfg(test)]`):

```rust
/// Validated, DB-ready account desired-state (the pure projection of an
/// `config::AccountEntry`). `state::sync_accounts` consumes a slice of
/// these; the mapping `snapshot_input_from_entry` re-validates so a sync
/// path that bypassed `config::validate` still cannot persist a bad row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSnapshotInput {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub credential_ref: String,
    pub enabled: bool,
    pub weight: u32,
    pub max_concurrent_leases: u32,
}

/// Validate every field and project. Returns the validated input or the
/// first validation error string.
// 8 scalar params mirror the validated AccountEntry fields; accounts.rs
// is a pure leaf and must not depend on crate::config (D1), so it cannot
// take &config::AccountEntry. The arity is intrinsic, not a smell.
#[allow(clippy::too_many_arguments)]
pub fn snapshot_input_from_entry(
    account_id: &str,
    alias: &str,
    group: &str,
    provider: &str,
    credential_ref: &str,
    enabled: bool,
    weight: u32,
    max_concurrent_leases: u32,
) -> Result<AccountSnapshotInput, String> {
    validate_account_id(account_id)?;
    validate_alias(alias)?;
    validate_group(group)?;
    validate_credential_ref(credential_ref)?;
    validate_weight(weight)?;
    validate_max_concurrent_leases(max_concurrent_leases)?;
    if provider.trim().is_empty() {
        return Err("provider is empty".to_string());
    }
    Ok(AccountSnapshotInput {
        account_id: account_id.to_string(),
        alias: alias.to_string(),
        group: group.to_string(),
        provider: provider.to_string(),
        credential_ref: credential_ref.to_string(),
        enabled,
        weight,
        max_concurrent_leases,
    })
}

/// Counts returned by `state::sync_accounts` (#59 AC3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub created: usize,
    pub updated: usize,
    pub untombstoned: usize,
    pub tombstoned: usize,
    pub unchanged: usize,
}
```

Add a unit test in `mod accounts_tests`:

```rust
    #[test]
    fn snapshot_input_revalidates() {
        assert!(snapshot_input_from_entry(
            "acct-a", "Alpha", "g", "claude", "env:X", true, 1, 1
        )
        .is_ok());
        assert!(snapshot_input_from_entry(
            "BAD", "Alpha", "g", "claude", "env:X", true, 1, 1
        )
        .is_err());
        assert!(snapshot_input_from_entry(
            "acct-a", "Alpha", "g", "", "env:X", true, 1, 1
        )
        .is_err());
    }
```

- [ ] **Step 2: Write the failing integration test**

Create `crates/master/tests/lease_lifecycle.rs`:

```rust
//! Issue 59 (Phase 2b/Slice 1) integration: account sync + stage-attempt
//! lease lifecycle over a real temp StateStore.

use overmind::accounts::{
    AccountSnapshotInput, AuditActorKind, ReleaseReason,
};
use overmind::state::StateStore;

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

fn input(id: &str, alias: &str, max: u32) -> AccountSnapshotInput {
    AccountSnapshotInput {
        account_id: id.to_string(),
        alias: alias.to_string(),
        group: "team-alpha".to_string(),
        provider: "claude".to_string(),
        credential_ref: "env:ACCT".to_string(),
        enabled: true,
        weight: 1,
        max_concurrent_leases: max,
    }
}

#[tokio::test]
async fn sync_creates_updates_and_tombstones_preserving_audit() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();

    // Initial sync: two accounts created.
    let o = store
        .sync_accounts(
            &[input("acct-a", "Alpha", 1), input("acct-b", "Beta", 1)],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(o.created, 2);
    assert_eq!(o.tombstoned, 0);

    // Re-sync: acct-a alias changed, acct-b removed -> tombstoned.
    let o2 = store
        .sync_accounts(
            &[input("acct-a", "Alpha Renamed", 1)],
            AuditActorKind::Master,
            "2026-05-18T01:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(o2.updated, 1);
    assert_eq!(o2.tombstoned, 1);

    // acct-b row still exists (tombstoned, not deleted) and audit
    // history is preserved (created + tombstoned events for acct-b).
    let snap_b = store.get_account_snapshot("acct-b").await.unwrap().unwrap();
    assert!(snap_b.tombstoned);
    let n_b = store.count_account_audit_events("acct-b").await.unwrap();
    assert!(n_b >= 2, "acct-b keeps created+tombstoned audit, got {n_b}");

    // Re-add acct-b -> untombstoned.
    let o3 = store
        .sync_accounts(
            &[input("acct-a", "Alpha Renamed", 1), input("acct-b", "Beta", 1)],
            AuditActorKind::Master,
            "2026-05-18T02:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(o3.untombstoned, 1);
    let snap_b2 = store.get_account_snapshot("acct-b").await.unwrap().unwrap();
    assert!(!snap_b2.tombstoned);
}
```

- [ ] **Step 3: Run to verify it fails (methods/types undefined)**

Run: `cargo test -p overmind --test lease_lifecycle 2>&1 | tail -15`
Expected: FAIL — `no method named `sync_accounts`/`get_account_snapshot`/`count_account_audit_events` found for struct `StateStore``.

- [ ] **Step 4: Add the `AccountSnapshot` read struct + the methods to `state.rs`**

In `crates/master/src/state.rs`, add a public read struct near `JobRow` (anchor: after the `RuntimeFields` struct):

```rust
/// The mutable `accounts` columns read back during `sync_accounts`
/// upsert comparison (alias, group, provider, credential_ref, enabled,
/// weight, max_concurrent_leases, tombstoned). Module-scope alias to
/// keep clippy `type_complexity` quiet (C2).
type ExistingAccountCols = (String, String, String, String, i64, i64, i64, i64);

/// A persisted `accounts` snapshot row (#59 Phase 2b). Read-only view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSnapshot {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub credential_ref: String,
    pub enabled: bool,
    pub weight: u32,
    pub max_concurrent_leases: u32,
    pub tombstoned: bool,
    pub created_at: String,
    pub updated_at: String,
}
```

Add the methods inside `impl StateStore` (anchor: after `set_job_runtime`, before the closing `}` of the impl). The `sync_accounts` body runs ONE transaction (the NEW pooled-transaction pattern — File-map note), re-validates every input via `accounts::snapshot_input_from_entry`'s field validators, upserts, tombstones config-absent rows, and appends audit events:

```rust
    /// Sync the operator-owned account inventory (desired state) into
    /// the durable `accounts` snapshot (#59 AC3). One atomic
    /// transaction: create/update present accounts, tombstone (NEVER
    /// delete) config-absent accounts, append an audit event per change.
    /// Re-validates every input (defense in depth) — a partial/invalid
    /// sync is rolled back whole.
    pub async fn sync_accounts(
        &self,
        inputs: &[crate::accounts::AccountSnapshotInput],
        actor: crate::accounts::AuditActorKind,
        now: &str,
    ) -> Result<crate::accounts::SyncOutcome> {
        use crate::accounts::{self, AuditEventKind};
        // Defence in depth: re-validate before opening the tx.
        for i in inputs {
            accounts::validate_account_id(&i.account_id).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_alias(&i.alias).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_group(&i.group).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_credential_ref(&i.credential_ref)
                .map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_weight(i.weight).map_err(|e| anyhow::anyhow!(e))?;
            accounts::validate_max_concurrent_leases(i.max_concurrent_leases)
                .map_err(|e| anyhow::anyhow!(e))?;
        }
        let pool = self.pool.clone();
        let inputs = inputs.to_vec();
        let now = now.to_string();
        let actor_s = actor.as_str().to_string();
        tokio::task::spawn_blocking(move || -> Result<accounts::SyncOutcome> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin sync_accounts tx")?;
            let mut out = accounts::SyncOutcome::default();
            let append_event = |tx: &rusqlite::Transaction,
                                kind: AuditEventKind,
                                acct: &accounts::AccountSnapshotInput|
             -> Result<()> {
                tx.execute(
                    "INSERT INTO account_audit_events
                       (event_id, event_kind, actor_kind, actor_id,
                        account_id, account_alias, account_group,
                        lease_id, stage_attempt_id, job_id, detail, created_at)
                     VALUES (?1,?2,?3,NULL,?4,?5,?6,NULL,NULL,NULL,NULL,?7)",
                    rusqlite::params![
                        uuid::Uuid::new_v4().to_string(),
                        kind.as_str(),
                        actor_s,
                        acct.account_id,
                        acct.alias,
                        acct.group,
                        now,
                    ],
                )
                .context("append account audit event")?;
                Ok(())
            };
            let config_ids: std::collections::HashSet<String> =
                inputs.iter().map(|i| i.account_id.clone()).collect();
            for i in &inputs {
                let existing: Option<ExistingAccountCols> = tx
                    .query_row(
                        "SELECT alias, account_group, provider, credential_ref,
                                enabled, weight, max_concurrent_leases, tombstoned
                         FROM accounts WHERE account_id=?1",
                        [&i.account_id],
                        |r| {
                            Ok((
                                r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?,
                                r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?,
                            ))
                        },
                    )
                    .optional()
                    .context("select existing account")?;
                match existing {
                    None => {
                        tx.execute(
                            "INSERT INTO accounts
                               (account_id, alias, account_group, provider,
                                credential_ref, enabled, weight,
                                max_concurrent_leases, tombstoned,
                                created_at, updated_at)
                             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?9)",
                            rusqlite::params![
                                i.account_id, i.alias, i.group, i.provider,
                                i.credential_ref, i.enabled as i64,
                                i.weight as i64, i.max_concurrent_leases as i64,
                                now,
                            ],
                        )
                        .context("insert account")?;
                        append_event(&tx, AuditEventKind::AccountCreated, i)?;
                        out.created += 1;
                    }
                    Some((alias, group, provider, cref, en, w, mcl, tomb)) => {
                        let was_tombstoned = tomb != 0;
                        let differs = alias != i.alias
                            || group != i.group
                            || provider != i.provider
                            || cref != i.credential_ref
                            || (en != 0) != i.enabled
                            || w != i.weight as i64
                            || mcl != i.max_concurrent_leases as i64;
                        if was_tombstoned || differs {
                            tx.execute(
                                "UPDATE accounts SET alias=?2, account_group=?3,
                                   provider=?4, credential_ref=?5, enabled=?6,
                                   weight=?7, max_concurrent_leases=?8,
                                   tombstoned=0, updated_at=?9
                                 WHERE account_id=?1",
                                rusqlite::params![
                                    i.account_id, i.alias, i.group, i.provider,
                                    i.credential_ref, i.enabled as i64,
                                    i.weight as i64,
                                    i.max_concurrent_leases as i64, now,
                                ],
                            )
                            .context("update account")?;
                            if was_tombstoned {
                                append_event(
                                    &tx,
                                    AuditEventKind::AccountUntombstoned,
                                    i,
                                )?;
                                out.untombstoned += 1;
                            } else {
                                append_event(
                                    &tx,
                                    AuditEventKind::AccountUpdated,
                                    i,
                                )?;
                                out.updated += 1;
                            }
                        } else {
                            out.unchanged += 1;
                        }
                    }
                }
            }
            // Tombstone config-absent, not-already-tombstoned accounts.
            let mut stmt = tx
                .prepare(
                    "SELECT account_id, alias, account_group FROM accounts
                     WHERE tombstoned=0",
                )
                .context("select live accounts")?;
            let live: Vec<(String, String, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .context("scan live accounts")?
                .collect::<std::result::Result<_, _>>()
                .context("collect live accounts")?;
            drop(stmt);
            for (id, alias, group) in live {
                if !config_ids.contains(&id) {
                    tx.execute(
                        "UPDATE accounts SET tombstoned=1, updated_at=?2
                         WHERE account_id=?1",
                        rusqlite::params![id, now],
                    )
                    .context("tombstone account")?;
                    let synthetic = accounts::AccountSnapshotInput {
                        account_id: id,
                        alias,
                        group,
                        provider: String::new(),
                        credential_ref: String::new(),
                        enabled: false,
                        weight: 1,
                        max_concurrent_leases: 1,
                    };
                    append_event(
                        &tx,
                        AuditEventKind::AccountTombstoned,
                        &synthetic,
                    )?;
                    out.tombstoned += 1;
                }
            }
            tx.commit().context("commit sync_accounts")?;
            Ok(out)
        })
        .await
        .context("spawn_blocking sync_accounts")?
    }

    /// Read a single account snapshot (`None` if absent).
    pub async fn get_account_snapshot(
        &self,
        account_id: &str,
    ) -> Result<Option<AccountSnapshot>> {
        let pool = self.pool.clone();
        let id = account_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<AccountSnapshot>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT account_id, alias, account_group, provider,
                            credential_ref, enabled, weight,
                            max_concurrent_leases, tombstoned,
                            created_at, updated_at
                     FROM accounts WHERE account_id=?1",
                    [&id],
                    |r| {
                        Ok(AccountSnapshot {
                            account_id: r.get(0)?,
                            alias: r.get(1)?,
                            group: r.get(2)?,
                            provider: r.get(3)?,
                            credential_ref: r.get(4)?,
                            enabled: r.get::<_, i64>(5)? != 0,
                            weight: r.get::<_, i64>(6)? as u32,
                            max_concurrent_leases: r.get::<_, i64>(7)? as u32,
                            tombstoned: r.get::<_, i64>(8)? != 0,
                            created_at: r.get(9)?,
                            updated_at: r.get(10)?,
                        })
                    },
                )
                .optional()
                .context("get_account_snapshot")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking get_account_snapshot")?
    }

    /// Count audit events for an account (audit-history-preserved check).
    pub async fn count_account_audit_events(&self, account_id: &str) -> Result<i64> {
        let pool = self.pool.clone();
        let id = account_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM account_audit_events WHERE account_id=?1",
                    [&id],
                    |r| r.get(0),
                )
                .context("count_account_audit_events")?;
            Ok(n)
        })
        .await
        .context("spawn_blocking count_account_audit_events")?
    }
```

Ensure `use rusqlite::OptionalExtension;` is in scope for `.optional()` (anchor: the top-of-file `use` block — add it if not already present; `state.rs` already uses rusqlite, confirm and add the trait import if missing).

- [ ] **Step 5: Run the sync integration test + the new unit test**

Run: `cargo test -p overmind --test lease_lifecycle sync_creates_updates_and_tombstones_preserving_audit 2>&1 | tail -15 && cargo test -p overmind --lib accounts_tests::snapshot_input_revalidates 2>&1 | tail -5`
Expected: both PASS.

- [ ] **Step 6: Run the full workspace suite**

Run: `cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: previous + 2 = **498 passed, 1 ignored** (1 new integration test fn + 1 new unit test fn).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/accounts.rs crates/master/src/state.rs crates/master/tests/lease_lifecycle.rs
git commit -m "Issue 59: state::sync_accounts — atomic desired-state sync (create/update/tombstone) + append-only audit"
```

---

## Task 7: Atomic lease acquire / release / heartbeat

The AC5/AC6 core (D7/D9). **TDD via `lease_lifecycle.rs`.**

**Files:**
- Modify: `crates/master/src/accounts.rs` (the lease request/outcome types)
- Modify: `crates/master/src/state.rs` (`acquire_stage_attempt_lease`, `release_lease`, `heartbeat_lease`, audit-row read helper)
- Modify: `crates/master/tests/lease_lifecycle.rs` (the lease tests)

- [ ] **Step 1: Add the pure lease types to `accounts.rs`**

Append to `crates/master/src/accounts.rs` (before `#[cfg(test)]`):

```rust
/// One stage-attempt lease request (#59 AC5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRequest {
    pub job_id: String,
    pub attempt_id: String,
    pub issue_number: i64,
    pub stage: String,
    pub account_id: String,
}

/// The lease handed back on a successful acquire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquiredLease {
    pub lease_id: String,
    pub stage_attempt_id: String,
    pub account_id: String,
    pub account_alias: String,
    pub account_group: String,
    pub acquired_at: String,
    pub expires_at: String,
}

/// Why an account cannot satisfy an acquire (closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountUnavailableReason {
    Unknown,
    Tombstoned,
    Disabled,
}

/// Result of `state::acquire_stage_attempt_lease` (closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseAcquireOutcome {
    Acquired(AcquiredLease),
    AccountUnavailable {
        account_id: String,
        reason: AccountUnavailableReason,
    },
    JobAlreadyLeased {
        existing_lease_id: String,
    },
    AccountAtCapacity {
        account_id: String,
        max: u32,
    },
}

/// Result of `state::release_lease` (closed, idempotent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome {
    Released,
    AlreadyReleased,
    UnknownLease,
}

/// Result of `state::heartbeat_lease` (closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatOutcome {
    Beat,
    AlreadyReleased,
    UnknownLease,
}
```

- [ ] **Step 2: Write the failing lease tests**

Append to `crates/master/tests/lease_lifecycle.rs`:

```rust
use overmind::accounts::{
    AccountUnavailableReason, HeartbeatOutcome, LeaseAcquireOutcome,
    LeaseRequest, ReleaseOutcome,
};

fn req(job: &str, account: &str) -> LeaseRequest {
    LeaseRequest {
        job_id: job.to_string(),
        attempt_id: format!("{job}-a1"),
        issue_number: 59,
        stage: "execute".to_string(),
        account_id: account.to_string(),
    }
}

#[tokio::test]
async fn lease_capacity_one_active_per_job_and_audit_completeness() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[input("acct-a", "Alpha", 1), input("acct-b", "Beta", 2)],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();

    // Acquire on acct-a (capacity 1) for job-1.
    let o = store
        .acquire_stage_attempt_lease(
            &req("job-1", "acct-a"),
            "2026-05-18T00:00:01Z",
            "2026-05-18T02:00:01Z",
        )
        .await
        .unwrap();
    let lease1 = match o {
        LeaseAcquireOutcome::Acquired(a) => a,
        other => panic!("expected Acquired, got {other:?}"),
    };
    assert_eq!(lease1.account_alias, "Alpha"); // snapshot copied

    // Same job, second acquire -> JobAlreadyLeased.
    let o2 = store
        .acquire_stage_attempt_lease(
            &req("job-1", "acct-b"),
            "2026-05-18T00:00:02Z",
            "2026-05-18T02:00:02Z",
        )
        .await
        .unwrap();
    assert!(matches!(
        o2,
        LeaseAcquireOutcome::JobAlreadyLeased { .. }
    ));

    // Different job on acct-a (capacity 1, already 1 active) -> AtCapacity.
    let o3 = store
        .acquire_stage_attempt_lease(
            &req("job-2", "acct-a"),
            "2026-05-18T00:00:03Z",
            "2026-05-18T02:00:03Z",
        )
        .await
        .unwrap();
    assert!(matches!(
        o3,
        LeaseAcquireOutcome::AccountAtCapacity { max: 1, .. }
    ));

    // acct-b has capacity 2 -> two different jobs both acquire.
    for j in ["job-3", "job-4"] {
        let r = store
            .acquire_stage_attempt_lease(
                &req(j, "acct-b"),
                "2026-05-18T00:00:04Z",
                "2026-05-18T02:00:04Z",
            )
            .await
            .unwrap();
        assert!(matches!(r, LeaseAcquireOutcome::Acquired(_)), "{j}");
    }
    // Third job on acct-b -> AtCapacity (max 2).
    let o5 = store
        .acquire_stage_attempt_lease(
            &req("job-5", "acct-b"),
            "2026-05-18T00:00:05Z",
            "2026-05-18T02:00:05Z",
        )
        .await
        .unwrap();
    assert!(matches!(
        o5,
        LeaseAcquireOutcome::AccountAtCapacity { max: 2, .. }
    ));

    // AC6: the LeaseAcquired audit row carries every required field.
    let ev = store
        .latest_lease_audit_event(&lease1.lease_id)
        .await
        .unwrap()
        .expect("lease_acquired event exists");
    assert_eq!(ev.event_kind, "lease_acquired");
    assert_eq!(ev.account_id.as_deref(), Some("acct-a"));
    assert_eq!(ev.account_alias.as_deref(), Some("Alpha"));
    assert_eq!(ev.job_id.as_deref(), Some("job-1"));
    assert_eq!(ev.stage_attempt_id.as_deref(), Some(lease1.stage_attempt_id.as_str()));
    assert!(ev.detail.is_some());
    // No credential ref ever leaks into a display/detail column.
    assert!(!ev.detail.as_deref().unwrap().contains("env:ACCT"));

    // AC6 (UNION): the linked account_leases row carries the remaining
    // required fields (attempt_id/stage/expires_at/heartbeat_at/...),
    // joined by lease_id. Together with the audit row above, every AC6
    // field is demonstrably present + sanitized.
    let lr = store
        .get_account_lease(&lease1.lease_id)
        .await
        .unwrap()
        .expect("lease row exists");
    assert_eq!(lr.job_id, "job-1");
    assert_eq!(lr.attempt_id, "job-1-a1");
    assert_eq!(lr.stage, "execute");
    assert_eq!(lr.account_id, "acct-a");
    assert_eq!(lr.account_alias, "Alpha");
    assert_eq!(lr.stage_attempt_id, lease1.stage_attempt_id);
    assert!(!lr.expires_at.is_empty());
    assert!(lr.heartbeat_at.is_some());
    assert!(lr.released_at.is_none());
    // account_id is internal — never an alias/group/detail value (D9).
    assert_ne!(ev.account_alias.as_deref(), Some("acct-a"));
    assert_ne!(ev.account_group.as_deref(), Some("acct-a"));

    // Release is idempotent.
    let rel = store
        .release_lease(&lease1.lease_id, ReleaseReason::Completed, "2026-05-18T03:00:00Z", Some("done"))
        .await
        .unwrap();
    assert_eq!(rel, ReleaseOutcome::Released);
    let rel2 = store
        .release_lease(&lease1.lease_id, ReleaseReason::Completed, "2026-05-18T03:00:01Z", None)
        .await
        .unwrap();
    assert_eq!(rel2, ReleaseOutcome::AlreadyReleased);
    assert_eq!(
        store.release_lease("no-such", ReleaseReason::Cancelled, "x", None).await.unwrap(),
        ReleaseOutcome::UnknownLease
    );

    // After release, acct-a frees up: job-2 can now acquire.
    let o6 = store
        .acquire_stage_attempt_lease(
            &req("job-2", "acct-a"),
            "2026-05-18T03:10:00Z",
            "2026-05-18T05:10:00Z",
        )
        .await
        .unwrap();
    assert!(matches!(o6, LeaseAcquireOutcome::Acquired(_)));

    // heartbeat updates the active lease; released lease -> AlreadyReleased.
    let hb = store.heartbeat_lease(&lease1.lease_id, "2026-05-18T03:20:00Z").await.unwrap();
    assert_eq!(hb, HeartbeatOutcome::AlreadyReleased);
}

#[tokio::test]
async fn acquire_rejects_unknown_disabled_tombstoned_accounts() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    assert!(matches!(
        store
            .acquire_stage_attempt_lease(&req("j", "ghost"), "t", "t2")
            .await
            .unwrap(),
        LeaseAcquireOutcome::AccountUnavailable {
            reason: AccountUnavailableReason::Unknown,
            ..
        }
    ));
    let mut disabled = input("acct-x", "X", 1);
    disabled.enabled = false;
    store
        .sync_accounts(&[disabled], AuditActorKind::Master, "t")
        .await
        .unwrap();
    assert!(matches!(
        store
            .acquire_stage_attempt_lease(&req("j", "acct-x"), "t", "t2")
            .await
            .unwrap(),
        LeaseAcquireOutcome::AccountUnavailable {
            reason: AccountUnavailableReason::Disabled,
            ..
        }
    ));
    // Tombstone it (absent from a later sync) -> Tombstoned.
    store
        .sync_accounts(&[], AuditActorKind::Master, "t2")
        .await
        .unwrap();
    assert!(matches!(
        store
            .acquire_stage_attempt_lease(&req("j", "acct-x"), "t", "t2")
            .await
            .unwrap(),
        LeaseAcquireOutcome::AccountUnavailable {
            reason: AccountUnavailableReason::Tombstoned,
            ..
        }
    ));
}

#[tokio::test]
async fn heartbeat_beats_active_lease_and_reports_unknown() {
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[input("acct-a", "Alpha", 1)],
            AuditActorKind::Master,
            "2026-05-18T00:00:00Z",
        )
        .await
        .unwrap();
    let acq = store
        .acquire_stage_attempt_lease(
            &req("job-1", "acct-a"),
            "2026-05-18T00:00:01Z",
            "2026-05-18T02:00:01Z",
        )
        .await
        .unwrap();
    let lease = match acq {
        LeaseAcquireOutcome::Acquired(a) => a,
        other => panic!("expected Acquired, got {other:?}"),
    };
    let before = store.get_account_lease(&lease.lease_id).await.unwrap().unwrap();
    let hb = store
        .heartbeat_lease(&lease.lease_id, "2026-05-18T00:30:00Z")
        .await
        .unwrap();
    assert_eq!(hb, HeartbeatOutcome::Beat);
    let after = store.get_account_lease(&lease.lease_id).await.unwrap().unwrap();
    assert_eq!(after.heartbeat_at.as_deref(), Some("2026-05-18T00:30:00Z"));
    assert_ne!(before.heartbeat_at, after.heartbeat_at);
    assert_eq!(
        store
            .heartbeat_lease("no-such-lease", "2026-05-18T00:31:00Z")
            .await
            .unwrap(),
        HeartbeatOutcome::UnknownLease
    );
}
```

- [ ] **Step 3: Run to verify it fails**

Run: `cargo test -p overmind --test lease_lifecycle 2>&1 | tail -15`
Expected: FAIL — `no method named `acquire_stage_attempt_lease`/`release_lease`/`heartbeat_lease`/`latest_lease_audit_event``.

- [ ] **Step 4: Add the audit-event read struct + the three lease methods to `state.rs`**

Add two read structs near `AccountSnapshot`:

```rust
/// A persisted `account_audit_events` row (read view, AC6 assertions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountAuditEventRow {
    pub event_id: String,
    pub event_kind: String,
    pub actor_kind: String,
    pub account_id: Option<String>,
    pub account_alias: Option<String>,
    pub account_group: Option<String>,
    pub lease_id: Option<String>,
    pub stage_attempt_id: Option<String>,
    pub job_id: Option<String>,
    pub detail: Option<String>,
    pub created_at: String,
}

/// A persisted `account_leases` row (read view, AC6-union assertions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountLeaseRow {
    pub lease_id: String,
    pub account_id: String,
    pub job_id: String,
    pub attempt_id: String,
    pub stage: String,
    pub stage_attempt_id: String,
    pub account_alias: String,
    pub account_group: String,
    pub acquired_at: String,
    pub expires_at: String,
    pub heartbeat_at: Option<String>,
    pub released_at: Option<String>,
    pub release_reason: Option<String>,
}
```

Add the methods inside `impl StateStore` (anchor: after `count_account_audit_events`):

```rust
    /// Acquire one stage-attempt lease for a job on an account, ATOMICALLY
    /// (#59 AC5): one transaction selects capacity + asserts the job has
    /// no other active lease + creates the stage_attempt + the active
    /// lease + a LeaseAcquired audit row. `max_concurrent_leases` (default
    /// 1, >1 honoured) is read from the account row.
    pub async fn acquire_stage_attempt_lease(
        &self,
        req: &crate::accounts::LeaseRequest,
        now: &str,
        expires_at: &str,
    ) -> Result<crate::accounts::LeaseAcquireOutcome> {
        use crate::accounts::{
            AccountUnavailableReason as AUR, AcquiredLease, AuditEventKind,
            LeaseAcquireOutcome as Out,
        };
        let pool = self.pool.clone();
        let req = req.clone();
        let now = now.to_string();
        let expires_at = expires_at.to_string();
        tokio::task::spawn_blocking(move || -> Result<Out> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin acquire tx")?;
            // (1) account must exist, be enabled, not tombstoned.
            let acct: Option<(String, String, i64, i64, i64)> = tx
                .query_row(
                    "SELECT alias, account_group, enabled, tombstoned,
                            max_concurrent_leases
                     FROM accounts WHERE account_id=?1",
                    [&req.account_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .context("select account for acquire")?;
            let (alias, group, enabled, tombstoned, max_leases) = match acct {
                None => {
                    return Ok(Out::AccountUnavailable {
                        account_id: req.account_id,
                        reason: AUR::Unknown,
                    })
                }
                Some(a) => a,
            };
            if tombstoned != 0 {
                return Ok(Out::AccountUnavailable {
                    account_id: req.account_id,
                    reason: AUR::Tombstoned,
                });
            }
            if enabled == 0 {
                return Ok(Out::AccountUnavailable {
                    account_id: req.account_id,
                    reason: AUR::Disabled,
                });
            }
            // (2) the job must have NO active lease.
            let existing: Option<String> = tx
                .query_row(
                    "SELECT lease_id FROM account_leases
                     WHERE job_id=?1 AND released_at IS NULL LIMIT 1",
                    [&req.job_id],
                    |r| r.get(0),
                )
                .optional()
                .context("check job active lease")?;
            if let Some(existing_lease_id) = existing {
                return Ok(Out::JobAlreadyLeased { existing_lease_id });
            }
            // (3) account capacity.
            let active: i64 = tx
                .query_row(
                    "SELECT count(*) FROM account_leases
                     WHERE account_id=?1 AND released_at IS NULL",
                    [&req.account_id],
                    |r| r.get(0),
                )
                .context("count active account leases")?;
            if active >= max_leases {
                return Ok(Out::AccountAtCapacity {
                    account_id: req.account_id,
                    max: max_leases as u32,
                });
            }
            // (4) stage_attempt + (5) active lease + (6) audit.
            let stage_attempt_id = uuid::Uuid::new_v4().to_string();
            let lease_id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO stage_attempts
                   (stage_attempt_id, job_id, attempt_id, issue_number,
                    stage, account_id, created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                rusqlite::params![
                    stage_attempt_id, req.job_id, req.attempt_id,
                    req.issue_number, req.stage, req.account_id, now,
                ],
            )
            .context("insert stage_attempt")?;
            tx.execute(
                "INSERT INTO account_leases
                   (lease_id, account_id, job_id, attempt_id, stage,
                    stage_attempt_id, account_alias, account_group,
                    acquired_at, expires_at, heartbeat_at,
                    released_at, release_reason)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?9,NULL,NULL)",
                rusqlite::params![
                    lease_id, req.account_id, req.job_id, req.attempt_id,
                    req.stage, stage_attempt_id, alias, group, now,
                    expires_at,
                ],
            )
            .context("insert account_lease")?;
            // Short human one-liner only — attempt_id/stage/expires_at/
            // heartbeat_at live as COLUMNS on account_leases/stage_attempts
            // (AC6 across rows, MAJOR-1). Keep this free of '=' and of a
            // long-entropy blob so the corrected sanitize_detail keeps it.
            let detail = crate::accounts::sanitize_detail(Some(&format!(
                "lease acquired for stage {}",
                req.stage
            )));
            tx.execute(
                "INSERT INTO account_audit_events
                   (event_id, event_kind, actor_kind, actor_id,
                    account_id, account_alias, account_group,
                    lease_id, stage_attempt_id, job_id, detail, created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    AuditEventKind::LeaseAcquired.as_str(),
                    crate::accounts::AuditActorKind::Master.as_str(),
                    req.account_id, alias, group, lease_id,
                    stage_attempt_id, req.job_id, detail, now,
                ],
            )
            .context("append lease_acquired audit")?;
            tx.commit().context("commit acquire")?;
            Ok(Out::Acquired(AcquiredLease {
                lease_id,
                stage_attempt_id,
                account_id: req.account_id,
                account_alias: alias,
                account_group: group,
                acquired_at: now,
                expires_at,
            }))
        })
        .await
        .context("spawn_blocking acquire_stage_attempt_lease")?
    }

    /// Release a lease (idempotent). Appends a LeaseReleased audit row
    /// with the closed ReleaseReason + sanitized detail.
    pub async fn release_lease(
        &self,
        lease_id: &str,
        reason: crate::accounts::ReleaseReason,
        now: &str,
        detail: Option<&str>,
    ) -> Result<crate::accounts::ReleaseOutcome> {
        use crate::accounts::{AuditEventKind, ReleaseOutcome as Out};
        let pool = self.pool.clone();
        let lease_id = lease_id.to_string();
        let now = now.to_string();
        let detail = crate::accounts::sanitize_detail(detail);
        tokio::task::spawn_blocking(move || -> Result<Out> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin release tx")?;
            let cur: Option<(Option<String>, String, String, String, String, String)> = tx
                .query_row(
                    "SELECT released_at, account_id, account_alias,
                            account_group, stage_attempt_id, job_id
                     FROM account_leases WHERE lease_id=?1",
                    [&lease_id],
                    |r| {
                        Ok((
                            r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?,
                            r.get(4)?, r.get(5)?,
                        ))
                    },
                )
                .optional()
                .context("select lease for release")?;
            let (released_at, account_id, alias, group, stage_attempt_id, job_id) =
                match cur {
                    None => return Ok(Out::UnknownLease),
                    Some(c) => c,
                };
            if released_at.is_some() {
                return Ok(Out::AlreadyReleased);
            }
            tx.execute(
                "UPDATE account_leases SET released_at=?2, release_reason=?3
                 WHERE lease_id=?1",
                rusqlite::params![lease_id, now, reason.as_str()],
            )
            .context("mark lease released")?;
            tx.execute(
                "INSERT INTO account_audit_events
                   (event_id, event_kind, actor_kind, actor_id,
                    account_id, account_alias, account_group,
                    lease_id, stage_attempt_id, job_id, detail, created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    AuditEventKind::LeaseReleased.as_str(),
                    crate::accounts::AuditActorKind::Master.as_str(),
                    account_id, alias, group, lease_id, stage_attempt_id,
                    job_id,
                    detail.map(|d| format!("{}: {}", reason.as_str(), d))
                        .or_else(|| Some(reason.as_str().to_string())),
                    now,
                ],
            )
            .context("append lease_released audit")?;
            tx.commit().context("commit release")?;
            Ok(Out::Released)
        })
        .await
        .context("spawn_blocking release_lease")?
    }

    /// Bump an active lease's heartbeat (#59 AC6 heartbeat field). The
    /// stale-lease reaper that consumes this is Phase 2c (OUT of #59).
    pub async fn heartbeat_lease(
        &self,
        lease_id: &str,
        now: &str,
    ) -> Result<crate::accounts::HeartbeatOutcome> {
        use crate::accounts::HeartbeatOutcome as Out;
        let pool = self.pool.clone();
        let lease_id = lease_id.to_string();
        let now = now.to_string();
        tokio::task::spawn_blocking(move || -> Result<Out> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let released: Option<Option<String>> = conn
                .query_row(
                    "SELECT released_at FROM account_leases WHERE lease_id=?1",
                    [&lease_id],
                    |r| r.get(0),
                )
                .optional()
                .context("select lease for heartbeat")?;
            match released {
                None => Ok(Out::UnknownLease),
                Some(Some(_)) => Ok(Out::AlreadyReleased),
                Some(None) => {
                    conn.execute(
                        "UPDATE account_leases SET heartbeat_at=?2
                         WHERE lease_id=?1 AND released_at IS NULL",
                        rusqlite::params![lease_id, now],
                    )
                    .context("update heartbeat")?;
                    Ok(Out::Beat)
                }
            }
        })
        .await
        .context("spawn_blocking heartbeat_lease")?
    }

    /// Most-recent audit event for a lease (AC6 assertions / e2e).
    pub async fn latest_lease_audit_event(
        &self,
        lease_id: &str,
    ) -> Result<Option<AccountAuditEventRow>> {
        let pool = self.pool.clone();
        let lease_id = lease_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<AccountAuditEventRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT event_id, event_kind, actor_kind, account_id,
                            account_alias, account_group, lease_id,
                            stage_attempt_id, job_id, detail, created_at
                     FROM account_audit_events WHERE lease_id=?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    [&lease_id],
                    |r| {
                        Ok(AccountAuditEventRow {
                            event_id: r.get(0)?,
                            event_kind: r.get(1)?,
                            actor_kind: r.get(2)?,
                            account_id: r.get(3)?,
                            account_alias: r.get(4)?,
                            account_group: r.get(5)?,
                            lease_id: r.get(6)?,
                            stage_attempt_id: r.get(7)?,
                            job_id: r.get(8)?,
                            detail: r.get(9)?,
                            created_at: r.get(10)?,
                        })
                    },
                )
                .optional()
                .context("latest_lease_audit_event")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking latest_lease_audit_event")?
    }

    /// Read a single `account_leases` row (AC6-union assertions / e2e).
    pub async fn get_account_lease(
        &self,
        lease_id: &str,
    ) -> Result<Option<AccountLeaseRow>> {
        let pool = self.pool.clone();
        let lease_id = lease_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<AccountLeaseRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT lease_id, account_id, job_id, attempt_id, stage,
                            stage_attempt_id, account_alias, account_group,
                            acquired_at, expires_at, heartbeat_at,
                            released_at, release_reason
                     FROM account_leases WHERE lease_id=?1",
                    [&lease_id],
                    |r| {
                        Ok(AccountLeaseRow {
                            lease_id: r.get(0)?,
                            account_id: r.get(1)?,
                            job_id: r.get(2)?,
                            attempt_id: r.get(3)?,
                            stage: r.get(4)?,
                            stage_attempt_id: r.get(5)?,
                            account_alias: r.get(6)?,
                            account_group: r.get(7)?,
                            acquired_at: r.get(8)?,
                            expires_at: r.get(9)?,
                            heartbeat_at: r.get::<_, Option<String>>(10)?,
                            released_at: r.get::<_, Option<String>>(11)?,
                            release_reason: r.get::<_, Option<String>>(12)?,
                        })
                    },
                )
                .optional()
                .context("get_account_lease")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking get_account_lease")?
    }
```

- [ ] **Step 5: Run the lease tests to verify they pass**

Run: `cargo test -p overmind --test lease_lifecycle 2>&1 | tail -15`
Expected: all `lease_lifecycle` tests PASS (`sync_creates_updates_and_tombstones_preserving_audit`, `lease_capacity_one_active_per_job_and_audit_completeness`, `acquire_rejects_unknown_disabled_tombstoned_accounts`).

- [ ] **Step 6: Run the full workspace suite**

Run: `cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: previous + 2 = **500 passed, 1 ignored** (2 new integration test fns).

- [ ] **Step 7: Commit**

```bash
git add crates/master/src/accounts.rs crates/master/src/state.rs crates/master/tests/lease_lifecycle.rs
git commit -m "Issue 59: state — atomic acquire_stage_attempt_lease/release_lease/heartbeat_lease + AC6 audit completeness"
```

---

## Task 8: `sync-accounts` CLI verb + Phase-2a compatibility assertion

Wire a thin CLI verb (Framing 2) + pin AC8. **TDD.**

**Files:**
- Modify: `crates/master/src/main.rs`
- Modify: `crates/master/tests/cli.rs` (a new CLI test) + `crates/master/tests/lease_lifecycle.rs` (the AC8 unit assertion)

- [ ] **Step 1: Write the failing CLI test**

In `crates/master/tests/cli.rs`, REUSE this file's existing harness (it uses `std::process::Command` + a `bin()` helper = `env!("CARGO_BIN_EXE_overmind")`, asserting via `String::from_utf8(out.stdout)` + `.contains(...)` — `assert_cmd`/`predicates` are NOT workspace deps; verify by anchoring on the file's existing `use std::process::Command;` and `fn bin()`). Add:

```rust
#[test]
fn sync_accounts_cli_syncs_and_reports_counts() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let cfg = dir.path().join("c.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\naccounts:\n  - account_id: acct-a\n    alias: Alpha\n    group: team-a\n    provider: claude\n    credential_ref: env:ACCT_A\n    enabled: true\n    weight: 1\n",
            db.display()
        ),
    )
    .unwrap();
    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg)
        .arg("sync-accounts")
        .output()
        .expect("spawn overmind sync-accounts");
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("created=1"), "stdout: {stdout}");
}
```

(`Command`/`bin()` are the file's existing imports — anchor on them; do NOT introduce `assert_cmd`/`predicates`.)

- [ ] **Step 2: Write the AC8 compatibility unit test**

Append to `crates/master/tests/lease_lifecycle.rs`:

```rust
#[tokio::test]
async fn phase2a_compat_no_accounts_still_migrates_and_works() {
    // No accounts synced at all: the store still opens, reaches v4, and
    // a Phase-2a-shaped job round-trips unchanged (AC8).
    let (_d, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    // sync with an empty inventory is a no-op success.
    let o = store
        .sync_accounts(&[], AuditActorKind::Master, "2026-05-18T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(o.created, 0);
    assert_eq!(o.tombstoned, 0);
    // The pre-existing job API is unaffected: find on an unknown issue
    // is still Ok(None) (no panic, no schema surprise).
    assert!(store.find_job_by_issue(99999).await.unwrap().is_none());
}
```

- [ ] **Step 3: Run to verify both fail**

Run: `cargo test -p overmind --test cli sync_accounts_cli_syncs_and_reports_counts 2>&1 | tail -10 && cargo test -p overmind --test lease_lifecycle phase2a_compat_no_accounts_still_migrates_and_works 2>&1 | tail -10`
Expected: the CLI test FAILs (`unrecognized subcommand 'sync-accounts'`); the AC8 test PASSES already (it exercises only existing+Task-6 APIs — keep it as a guard).

- [ ] **Step 4: Add the `SyncAccounts` subcommand + handler to `main.rs`**

**CRITICAL anchoring facts (verified against the real `main.rs`):** the clap enum is `enum Commands` (NOT `Command`); `fn main() -> ExitCode` is **synchronous** (no `#[tokio::main]`); arms are matched as `match cli.command { Some(Commands::ClaimIssue { .. }) => run_claim_issue(...), ... }` and every handler is a **sync** `fn ... -> ExitCode` that builds its OWN runtime (`tokio::runtime::Builder::new_current_thread().enable_all().build()` then `rt.block_on(async move { ... })` — see `run_claim_issue`); config/validate-load errors return **`ExitCode::from(2)`** (the codebase convention — `run_config_show`/`run_status`/`run_claim_issue` all use `2`); the "now" helper is **`overmind::protocol::now_rfc3339()`** (`crates/master/src/protocol.rs`; already consumed by `submit.rs`). `writeln!`/`io::stderr()` (`use std::io::{self, Write};`) are the existing stderr idiom — anchor on them.

Add a `SyncAccounts` variant to `enum Commands` (anchor: the `ClaimIssue` variant; clap derive kebab-cases it to `sync-accounts`; NO args beyond the global `--config`):

```rust
    /// Sync the operator-owned account inventory (config desired state)
    /// into the durable account snapshot (Phase 2b #59). Idempotent.
    SyncAccounts,
```

Add the dispatch arm in the `match cli.command` block (anchor: the `Some(Commands::ClaimIssue { .. }) => run_claim_issue(...)` arm — note it is SYNC, no `.await`):

```rust
        Some(Commands::SyncAccounts) => run_sync_accounts(&cli.config),
```

Add the SYNC handler (anchor: next to `run_claim_issue`; mirror its own-runtime construction + `ExitCode::from(2)` config-error convention exactly):

```rust
fn run_sync_accounts(config_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2); // codebase config-error convention
        }
    };
    let mut inputs = Vec::with_capacity(cfg.accounts.len());
    for a in &cfg.accounts {
        match overmind::accounts::snapshot_input_from_entry(
            &a.account_id,
            &a.alias,
            &a.group,
            &a.provider,
            &a.credential_ref,
            a.enabled,
            a.weight,
            a.max_concurrent_leases,
        ) {
            Ok(i) => inputs.push(i),
            Err(e) => {
                let _ = writeln!(io::stderr(), "account {:?} invalid: {e}", a.account_id);
                return ExitCode::from(2);
            }
        }
    }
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
        let state =
            match overmind::state::StateStore::open(&cfg.master.database_url).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                    return ExitCode::from(1);
                }
            };
        match state
            .sync_accounts(
                &inputs,
                overmind::accounts::AuditActorKind::Master,
                &overmind::protocol::now_rfc3339(),
            )
            .await
        {
            Ok(o) => {
                println!(
                    "sync-accounts: created={} updated={} untombstoned={} tombstoned={} unchanged={}",
                    o.created, o.updated, o.untombstoned, o.tombstoned, o.unchanged
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "sync-accounts failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}
```

NOTE: confirm `use std::io::{self, Write};` is in scope (it is — `run_claim_issue` uses `writeln!(io::stderr(), …)`). The runtime-builder block is byte-copied from `run_claim_issue`'s precedent; do NOT make `main`/the handler async. Anchor every site by content (the `Commands` enum, the `match cli.command` arm list, the `run_claim_issue` fn) — line numbers WILL have drifted.

- [ ] **Step 5: Run the CLI + AC8 tests to verify they pass**

Run: `cargo test -p overmind --test cli sync_accounts_cli_syncs_and_reports_counts 2>&1 | tail -10 && cargo test -p overmind --test lease_lifecycle phase2a_compat_no_accounts_still_migrates_and_works 2>&1 | tail -8`
Expected: both PASS.

- [ ] **Step 6: Assert the Phase-2a stage parser is byte-unchanged**

Run: `git diff --stat origin/main -- crates/master/src/stage.rs crates/master/src/plan_gate.rs crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs crates/master/src/claim.rs`
Expected: **empty output** (zero lines changed in any Phase-2a gate/stage/workpad/claim/PR/dispatch module — D8/D10). If anything shows, it is a plan violation: revert that file and re-evaluate.

- [ ] **Step 7: Run the full workspace suite**

Run: `cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }`
Expected: previous + 2 = **502 passed, 1 ignored** (the CLI test + the AC8 test).

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs crates/master/tests/lease_lifecycle.rs
git commit -m "Issue 59: sync-accounts CLI verb + Phase-2a compatibility assertion (no-accounts still migrates; gate/stage byte-unchanged)"
```

---

## Task 9: Full slice e2e, gates, Self-Review, clean tree, PR

The acceptance harness + the merge-gate hygiene.

**Files:**
- Create: `scripts/test/slice59_e2e.sh`

- [ ] **Step 1: Write `scripts/test/slice59_e2e.sh`**

Create `scripts/test/slice59_e2e.sh` (mirror the slice51 header/skip/log/`ALL OK` idiom; offline + deterministic; no fake `gh` needed — #59 has no GitHub surface):

```bash
#!/usr/bin/env bash
# Issue 59 (Phase 2b/Slice 1) smoke: account inventory + stage-attempt
# leases foundation, end-to-end, offline + deterministic.
#
# AC1/AC2: a config with two accounts loads + validates; an invalid
#   account config is rejected.
# AC3: `sync-accounts` creates snapshots; a re-sync with one account
#   removed + one alias changed updates+tombstones, audit history kept.
# AC4: the DB reaches schema_version 4 with the four Phase-2b tables.
# AC5/AC6/AC7: the Rust integration suite (cargo test -p overmind --test
#   lease_lifecycle) proves atomic acquire/release/heartbeat, capacity
#   (default 1 & >1), one-active-lease-per-job, the closed enums, and
#   full sanitized audit-field completeness.
# AC8: a NO-accounts config still loads + migrates; Phase-2a gate/stage/
#   workpad/claim/PR/dispatch modules are byte-unchanged vs origin/main.
#
# Deterministic offline harness — completes in seconds. A wall-clock
# sanity guard asserts < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice59_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice59_e2e] $*"; }
fail() { echo "[slice59_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice59_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
START_EPOCH="$(date +%s)"

BIN="$ROOT/target/debug/overmind"
[[ -x "$BIN" ]] || { log "building overmind"; (cd "$ROOT" && cargo build -p overmind --bin overmind >/dev/null 2>&1); }
[[ -x "$BIN" ]] || fail "overmind binary not built"

DB="$WORK/state.db"
mk_cfg() { # $1 = accounts yaml block (may be empty)
  cat > "$WORK/c.yaml" <<YAML
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite://$DB"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
workers:
  - id: w1
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 1
    enabled: true
${1:+accounts:
$1}
YAML
}

# --- AC1/AC3: two accounts -> created=2 ---
mk_cfg '  - account_id: acct-a
    alias: Alpha
    group: team-a
    provider: claude
    credential_ref: env:ACCT_A
    enabled: true
    weight: 2
  - account_id: acct-b
    alias: Beta
    group: team-b
    provider: claude
    credential_ref: env:ACCT_B
    enabled: true
    weight: 1'
OUT="$("$BIN" --config "$WORK/c.yaml" sync-accounts)"
echo "$OUT" | grep -q "created=2" || fail "first sync should create 2: $OUT"
ok "AC3 initial sync created=2"

# --- AC3: remove acct-b, rename acct-a -> updated=1 tombstoned=1 ---
mk_cfg '  - account_id: acct-a
    alias: AlphaRenamed
    group: team-a
    provider: claude
    credential_ref: env:ACCT_A
    enabled: true
    weight: 2'
OUT="$("$BIN" --config "$WORK/c.yaml" sync-accounts)"
echo "$OUT" | grep -q "updated=1" || fail "re-sync should update 1: $OUT"
echo "$OUT" | grep -q "tombstoned=1" || fail "re-sync should tombstone 1: $OUT"
ok "AC3 re-sync updated=1 tombstoned=1 (audit preserved)"

# --- AC4: schema_version == 4, four Phase-2b tables exist ---
V="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COALESCE(MAX(version),0) FROM schema_version").fetchone()[0])
PY
)"
[[ "$V" == "4" ]] || fail "schema_version expected 4, got $V"
for t in accounts stage_attempts account_leases account_audit_events; do
  N="$(python3 - "$DB" "$t" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?",(sys.argv[2],)).fetchone()[0])
PY
)"
  [[ "$N" == "1" ]] || fail "table $t missing"
done
# acct-b tombstoned, NOT deleted; audit history preserved.
TOMB="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT tombstoned FROM accounts WHERE account_id='acct-b'").fetchone()[0])
PY
)"
[[ "$TOMB" == "1" ]] || fail "acct-b should be tombstoned not deleted"
ok "AC4 schema_version=4, four tables present, acct-b tombstoned (kept)"

# --- AC1: an invalid account config is rejected ---
mk_cfg '  - account_id: acct-a
    alias: ops@example.com
    group: g
    provider: claude
    credential_ref: env:X
    enabled: true
    weight: 1'
if "$BIN" --config "$WORK/c.yaml" sync-accounts >/dev/null 2>&1; then
  fail "email-shaped alias should be rejected"
fi
ok "AC1/AC2 invalid account config rejected"

# --- AC8: a NO-accounts config still loads + migrates ---
rm -f "$DB"
mk_cfg ''
"$BIN" --config "$WORK/c.yaml" sync-accounts | grep -q "created=0" \
  || fail "no-accounts sync should be created=0"
V2="$(python3 - "$DB" <<'PY'
import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
print(c.execute("SELECT COALESCE(MAX(version),0) FROM schema_version").fetchone()[0])
PY
)"
[[ "$V2" == "4" ]] || fail "no-accounts DB should still reach v4"
ok "AC8 no-accounts config loads + migrates to v4"

# --- AC8: Phase-2a modules byte-unchanged vs origin/main ---
CHANGED="$(cd "$ROOT" && git diff --stat origin/main -- \
  crates/master/src/stage.rs crates/master/src/plan_gate.rs \
  crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs \
  crates/master/src/workpad.rs crates/master/src/claim.rs)"
[[ -z "$CHANGED" ]] || fail "Phase-2a modules changed: $CHANGED"
ok "AC8 Phase-2a gate/stage/workpad/claim/PR/dispatch byte-unchanged"

# --- AC5/AC6/AC7: the Rust lease integration suite ---
(cd "$ROOT" && cargo test -p overmind --test lease_lifecycle >/dev/null 2>&1) \
  || fail "lease_lifecycle integration suite failed"
ok "AC5/AC6/AC7 lease lifecycle integration suite green"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard; the true 12-min budget is a prepared-host property this offline harness does not reproduce)"
echo "[slice59_e2e] ALL OK"
```

- [ ] **Step 2: Make it executable + run it**

```bash
chmod +x scripts/test/slice59_e2e.sh
OVERMIND_E2E=1 bash scripts/test/slice59_e2e.sh
```
Expected tail: `[slice59_e2e] ALL OK`. Also confirm the self-skip: `bash scripts/test/slice59_e2e.sh` → `slice59_e2e: skipped (set OVERMIND_E2E=1 to run)` (exit 0).

- [ ] **Step 3: fmt + clippy + full suite gates**

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace > /tmp/t59.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t59.txt | tail -1; grep '^test result:' /tmp/t59.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }
```
Expected: `cargo fmt` clean; `clippy` zero warnings; the suite at the Task-8 cumulative (**~502 passed, 1 ignored** — record the exact observed number; the e2e is opt-in so it does not change the count).

- [ ] **Step 4: Self-Review (the writing-plans checklist, run by the executor before PR)**

Re-read issue #59's 8 acceptance criteria against the diff. Confirm each AC maps to a task:
- AC1 (config accepts inventory entries) → Task 4. AC2 (validation rejects credential-like/dupes/unsafe/invalid) → Task 3 + 4. AC3 (sync creates/updates/tombstones, no delete) → Task 6. AC4 (migrations add the 4 tables) → Task 5. AC5 (acquire/release enforce capacity + one-active-per-job via a SQLite tx) → Task 7. AC6 (lease audit records all listed fields) → Task 7. AC7 (release reasons + actor kinds closed enums) → Task 2 + 7. AC8 (Phase-2a tests + stage parsing compatible) → Task 8 (+ the byte-unchanged assertion).
- Placeholder scan: no `TODO`/`unimplemented!()`/`panic!()` in non-test code. Type/name consistency: the `accounts::` type names used in `state.rs`/`main.rs` match their definitions. Fix any gap inline; record it in the Execution-discovered plan defect section.

- [ ] **Step 5: Clean tree + final verification**

```bash
git status --porcelain
```
Expected: empty (everything committed). Run the Setup test-count recipe once more and confirm the final cumulative count + `1 ignored` baseline preserved.

- [ ] **Step 6: Update the plan's cumulative counts to the observed reality**

If any per-task expected count differed from the observed (test fns may differ by ±N from this plan's estimates), update the affected step's "Expected" line in THIS plan file to the observed number and `git add docs/superpowers/plans/2026-05-18-issue-59-account-inventory-leases.md && git commit -m "Issue 59: plan — sync cumulative test counts to observed"` (the plan==code convention from #45–#51).

- [ ] **Step 7: Push the branch + open the PR**

```bash
git push -u origin HEAD
gh pr create --title "Issue 59: Phase 2b/Slice 1 — account inventory + stage-attempt leases" \
  --body "$(cat <<'EOF'
## Issue
Closes #59 — Phase 2b / Slice 1: Account inventory and stage-attempt leases.

## Summary
Strictly-additive Phase 2b foundation: optional `accounts:` config inventory + closed-set validation, durable account snapshots synced as desired-state with tombstone-not-delete + append-only sanitized audit, and an atomic acquire/release/heartbeat stage-attempt lease API. NO Phase-2a contract changed (gate/stage/workpad/claim/PR/dispatch byte-unchanged vs origin/main; migration v4 only ADDs tables).

## Acceptance criteria
- AC1/AC2 — `AccountEntry` config + `accounts::` shared validators (credential-like/dupes/unsafe-ref/weight/concurrency rejected).
- AC3 — `state::sync_accounts`: atomic create/update/tombstone (never delete), audit history preserved.
- AC4 — migration v4: `accounts`,`stage_attempts`,`account_leases`,`account_audit_events`; `schema_version` 3→4.
- AC5/AC6 — `acquire_stage_attempt_lease`/`release_lease`/`heartbeat_lease`: one atomic SQLite tx enforcing per-account capacity + one active lease per job; audit rows carry every listed field, sanitized.
- AC7 — `ReleaseReason`/`AuditActorKind`/`AuditEventKind` closed enums (pinned `ALL.len()`).
- AC8 — Phase-2a tests + `parse_stage_output` byte-unchanged; no-accounts config still migrates.

## Verification
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` zero warnings.
- `cargo test --workspace`: full suite green (baseline preserved + new tests).
- `OVERMIND_E2E=1 bash scripts/test/slice59_e2e.sh` → `[slice59_e2e] ALL OK`.
- `git diff --stat origin/main -- crates/master/src/{stage,plan_gate,pr_lifecycle,dispatch_guard,workpad,claim}.rs` → empty.

## Smoke Test
Issue #59; Phase 2b/Slice 1; offline deterministic `slice59_e2e.sh` proves config→sync→migrate→lease-lifecycle→audit + Phase-2a non-regression; the true 12-min budget is a prepared-host property the offline harness does not reproduce.
EOF
)"
```

(The controller opens the PR at this step, per the #45–#51 convention. Stop here — CI + the review pipeline run next.)

---

## Execution-discovered plan defect

(Executors append any defect found while implementing — symptom, root cause, the plan correction applied, and the commit that synced plan==code. The #45–#51 convention: when execution finds the plan wrong, FIX the committed plan to match reality and record it here, do not silently diverge.)

### Pre-execution adversarial review (recorded for a complete audit trail)

Before any task ran, an adversarial plan review found and FIXED in-plan **4 CRIT + 3 MAJOR + MINORs** (committed in the plan commit "adversarial review: 4 CRIT + 3 MAJOR + MINORs applied pre-execution"): CRIT-1 `sanitize_detail`/`validate_display` whitespace-collapse (so multi-word aliases/detail are valid while credentials are still caught — the locked Task-3 rule); CRIT-2 the Task-8 CLI test rewritten to the real `Command::new(bin())` idiom (`assert_cmd`/`predicates` are not deps); CRIT-3 the Task-8 `main.rs` wiring corrected to the sync `Commands`/own-runtime/`ExitCode::from(2)` shape; CRIT-4 `overmind::protocol::now_rfc3339()`; MAJOR-1 AC6 satisfied as the lease+audit row union (+ `get_account_lease`/`AccountLeaseRow`); MAJOR-2 Task-3 TDD step ordering; MAJOR-3 the pooled-transaction "new pattern" note. These were folded into the plan code blocks pre-execution (so the as-executed plan is internally consistent); execution then found the 3 further defects below.

### D1 (Task 3) — `is_credential_like` length gate off-by-one vs the entropy test string

**Symptom:** Task 3 Step 1 asserts `is_credential_like("Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8Qr9St0Uv1Wx2Yz3")` is `true`, but the Step-3 `is_credential_like` long-entropy-blob branch was gated on `s.len() >= 40`. That string is **39 chars** (13 × 3-char groups) — one below 40 — so it had no whitespace/`=`/known-prefix and the test would FAIL. The adversarial review did not catch this off-by-one (test string length vs the `>= 40` literal).

**Root cause:** D3's prose said "len ≥ 40 AND ≥ 32 [blobish]" — the `40` was a typo/rounding inconsistent with the `blobish >= 32` companion gate and with the 39-char fixture the plan itself authored as the positive case.

**Correction (plan==code synced):** the length gate is `s.len() >= 32` (matches the `blobish >= 32` gate; strictly more conservative — catches 32–39-char high-entropy blobs too, aligning with D3/D9's safety intent). D3 prose updated to "len ≥ 32 AND ≥ 32 …". Verified: all 10 `accounts_tests` pass; the other "not credential-like" fixtures (`env:CLAUDE_TOKEN`/`vault-acct-a`/`team-alpha` are all < 32 chars; `"a".repeat(400)`→256 a's has no digit so the `has_digit` guard still excludes it) are unaffected; full workspace **490 passed, 1 ignored**.

**Synced by:** the implementer's Task-3 commit `85615bc` (code) + the plan-sync commit recorded alongside the Task-3 review.

### D2 (Task 4) — `#[serde(default)]` does not make non-serde `MasterConfig {}` struct literals compile

**Symptom:** after adding `pub accounts: Vec<AccountEntry>` to `MasterConfig`, `cargo test --workspace` failed to compile: 5 in-tree test-helper `MasterConfig { … }` struct-literal constructors (`crates/master/src/nfs.rs`, `src/submit.rs`, `src/tracer.rs`, `tests/tracer.rs`, `tests/verify.rs`) were missing the new field.

**Root cause:** the File-map "Regression net" claimed the serde-default field means "every existing `MasterConfig` constructor still compiles" — false. `#[serde(default)]` only affects *deserialization*; a Rust struct literal must name every field (no `..Default::default()` in those constructors).

**Correction (plan==code synced):** File-map "Regression net" now states the 5 struct literals each need an additive `accounts: vec![],` and the Task-4 Step-8 `git add` list extended to include them. The fixes are purely additive (one line each, no test-logic change). Verified: `config::tests` 40 passed, `--test config` 16 passed, full workspace **494 passed, 1 ignored** (plan's ~495 estimate; Step 7 already licensed an observed recount), tree clean.

**Synced by:** the implementer's Task-4 commit `d5eca36` (code + the 5 companion one-liners, all staged) + the plan-sync commit recorded alongside the Task-4 review.

### D3 (Tasks 6/7) — code-quality review found 4 defects in the verbatim plan code (commit `61a3076`) + a Task-4 rustfmt gap

The joint Tasks-6/7 code-quality review found, and these were fixed (plan==code synced below):

- **C1 (clippy `too_many_arguments`):** `snapshot_input_from_entry` has 8 scalar args (> clippy's 7) → would break Task 9's `cargo clippy -- -D warnings`. It MUST keep 8 args (taking `&config::AccountEntry` would invert the D1 leaf dependency — accounts.rs must not depend on config). Fix = `#[allow(clippy::too_many_arguments)]` + rationale comment above the fn (plan code block updated).
- **C2 (clippy `type_complexity`):** the `sync_accounts` `existing` 8-tuple `Option<(String,String,String,String,i64,i64,i64,i64)>` trips clippy. Fix = a module-scope `type ExistingAccountCols = (…);` alias (plan code block updated).
- **I1 (audit inconsistency):** `release_lease`'s `LeaseReleased` audit row wrote `NULL` for `account_group` + `stage_attempt_id` (the SELECT didn't fetch them) — inconsistent with `LeaseAcquired`. Fix = the `release_lease` SELECT also reads `account_group, stage_attempt_id` and the INSERT populates them (plan Task-7 Step-4 `release_lease` code block updated).
- **I2 (test gap):** only `HeartbeatOutcome::AlreadyReleased` was exercised; the plan's File-map says `lease_lifecycle.rs` covers `heartbeat_lease`. Fix = added `heartbeat_beats_active_lease_and_reports_unknown` (Beat + heartbeat_at advance + UnknownLease) to Task-7's test set (plan Task-7 Step-2 test list updated).
- **Task-4 rustfmt gap (separate commit):** Task 4's verbatim `config.rs` blocks were not rustfmt-clean (Task 4 has no fmt step — fmt is only gated in Task 9); `cargo fmt --all` normalized 8 lines (no logic change). Committed separately. Lesson for remaining tasks/issues: each code task's verbatim blocks may need `cargo fmt`; the Task-9 fmt gate is the safety net but normalizing per-task avoids a late surprise.

**Verified post-fix:** `cargo clippy --workspace --all-targets -- -D warnings` zero warnings; `cargo fmt --all -- --check` clean; `cargo test -p overmind --test lease_lifecycle` 4 passed; full workspace **500 passed, 1 ignored**; tree clean.

**Synced by:** implementer commit `61a3076` (C1/C2/I1/I2) + the rustfmt-normalize commit + the plan-sync commit recorded alongside this review.

---

## Locked-decision notes for review (for the adversarial plan reviewer)

Concerns the plan author flags for the adversarial reviewer (NOT silently re-decided):

1. **D7/Framing 1 — transaction vs single-process Mutex.** The atomicity guarantee rests on the single-process master + `Arc<Mutex<Connection>>` + `conn.transaction()`. A partial-unique index (`CREATE UNIQUE INDEX … WHERE released_at IS NULL`) would be belt-and-suspenders for the one-active-lease and capacity invariants. The plan deliberately does NOT add one (the transaction is authoritative; an index complicates the >1 capacity case). Reviewer: confirm the transaction-only choice is acceptable for #59, or require the partial index.
2. **D3/Framing 3 — heuristic `is_credential_like`.** It is a conservative shape heuristic, not a typed credential schema; it intentionally rejects ANY whitespace/`=`/known-prefix/long-entropy blob. Display fields work around the whitespace rule (Task 3 Step 5). Reviewer: confirm the heuristic's false-positive/negative envelope is acceptable for #59 (a stricter typed model is arguably #60's provider-aware territory).
3. **D5 — tombstone-absent audit detail.** The `AccountTombstoned` event is appended with a synthetic input carrying only the row's known `account_id`/`alias`/`group` (provider/cred blanked) since the config no longer supplies them. Reviewer: confirm blanking (vs reading the full pre-tombstone row) is acceptable for the audit.
4. **D8/Framing 2 — sync wiring scope.** `sync-accounts` is a manual CLI verb in #59; auto-sync in the daemon boot/loop is deferred to #62. Reviewer: confirm #59 should not auto-sync on `overmind master` start.
5. **D4 — no FK constraints.** Deliberate (append-only audit must survive job cleanup; `foreign_keys=ON` is set globally). Reviewer: confirm the decoupled-TEXT-keys choice over FKs.
