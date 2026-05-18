# Issue 61 — Phase 2b / Slice 3: Account selection policy and sanitized selection audit Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a deterministic, PURE account *selector* (hard filters → best-effort stage diversity → weighted-LRU) plus workflow-policy parsing, an append-preserving *selection audit* (migration v6: a `last_selected_at` column on `accounts` + a new `account_selections` table), restricted per-account rank/exclusion detail, and sanitized GitHub-facing summaries — WITHOUT changing any Phase-2a / #59 / #60 contract and WITHOUT wiring the selector into the live dispatch/claim path (that is #62).

**Architecture:** Four strictly-additive seams, mirroring the proven #59/#60 split. (1) A NEW pure leaf module `crates/master/src/account_selector.rs` (NO I/O): the deterministic selection algorithm over PRE-READ candidate facts + the closed-enum vocabulary + the pure `sanitize_selection_summary`. (2) `crates/master/src/workflow.rs` gains an OPTIONAL `account_policy` block on the manifest (provider/model/runner-class constraints + sanitized group allow/prefer) with validation that REJECTS raw account ids / credential refs in repo workflow files. (3) `crates/master/src/state.rs` gains migration **v6** (`ALTER TABLE accounts ADD COLUMN last_selected_at TEXT` — the #47-v3 additive-column precedent — + a new `account_selections` table, no FK) plus additive `StateStore` read/write methods (`list_account_snapshots`, `count_active_leases`, `record_selection`, `touch_last_selected`, read helpers) reusing the #59 pooled-transaction pattern. (4) The restricted per-account selection detail is written to the #60 restricted dir (`<db-dir>/restricted/`, 0700/0600) referenced by id; GitHub-facing summaries reuse #59's sanitize chokepoints. Selection results are a SEPARATE vocabulary — NEVER a Workpad `ReasonCode`/`WorkpadState`; the no-eligible→pending/blocked MAPPING is returned typed and consumed by #62/#64 (NOT written to a Workpad in #61). NOTHING renders raw to GitHub; NOTHING is wired into dispatch.

**Tech Stack:** Rust 2021, tokio (`spawn_blocking` for blocking rusqlite — the #59/#60 state.rs pattern), `serde`/`serde_yml` (the workflow `account_policy` block; closed enums use `as_str`/`parse`/`ALL` WITHOUT serde-derive per the #60 MINOR-1 lesson — `as_str()` is the wire vocabulary), `rusqlite` via the existing private `StateStore` (migration **v6** appended; `conn.transaction()` the established pooled pattern), `anyhow::Result`, `uuid` (selection_id — already a workspace dep), the #59 `crate::accounts::{sanitize_detail,is_credential_like}` + the #60 `crate::token_classifier::bounded_master_detail` (for MASTER-authored audit text — the #60 D4 lesson: `sanitize_detail` is ONLY for untrusted free-text), the #60 `StateStore::active_cooldown_for` (the cooldown hard filter). **No new workspace dependency.** Slice e2e offline + deterministic + shellcheck-clean (the #60 D5 CI lesson — Task 9 runs `shellcheck`).

**Issue:** [#61 — Phase 2b / Slice 3: Account selection policy and sanitized selection audit](https://github.com/Ciscodefran/overmind/issues/61) (Parent: #41; Blocked-by #59 (merged) + #60 (merged) — builds on accounts/leases/sync (#59) + cooldown eligibility `active_cooldown_for` (#60) and preserves them byte-for-byte). Type AFK — Phase 2b slice. **Closes #61.**

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Account Selector", "Selection Outcome", "Account Policy", "Selection Audit", "Exclusion Reason", "No-Selection Reason", "Diversity Outcome" (+ relationships + the selector-≠-Workpad-state invariant).

---

## HITL-significant decisions (read before implementing)

Controller-locked D1–D10, restated verbatim-faithfully — the contract the adversarial reviewer checks against. Divergence found during execution is recorded in "Execution-discovered plan defect", not silently changed. Concerns flagged in "Locked-decision notes", NOT silently re-decided. The executor reads THIS section.

### D1 — Module placement: selector in NEW pure `account_selector.rs`, policy in `workflow.rs`, audit DB in `state.rs`

Mirrors #59 D1 / #60 D1. **NEW `crates/master/src/account_selector.rs`** is a PURE leaf (NO I/O, no sqlite, no tokio): the deterministic `select_account` over PRE-READ candidate facts, the closed enums, `SelectorCandidate`/`SelectionContext`/`AccountPolicy`/`SelectionOutcome`/`SelectionAudit`, and the pure `sanitize_selection_summary`. `pub mod account_selector;` is added to `crates/master/src/lib.rs` **as the FIRST `pub mod`, immediately before `pub mod accounts;`** (`account_selector` < `accounts` lexicographically — `_`(0x5F) < `s`(0x73) at the 8th char; anchor by content, NOT line number). It depends only on `crate::accounts::{sanitize_detail,is_credential_like}` + `crate::token_classifier::bounded_master_detail` (one-way; no cycle; those modules are byte-unchanged). The workflow `account_policy` types + parsing extend `workflow.rs` (the manifest owner). The selection-audit durable ops + migration v6 are `StateStore` methods in `state.rs`.

### D2 — The pure selector (AC1, AC3)

```rust
pub fn select_account(
    candidates: &[SelectorCandidate],
    policy: &AccountPolicy,
    ctx: &SelectionContext,
) -> SelectionOutcome
```

`SelectorCandidate` carries PRE-READ per-account facts (the caller assembles them — #61 builds+tests via fixtures/unit; wiring into live dispatch is #62):

```rust
pub struct SelectorCandidate {
    pub account_id: String,
    pub alias: String,
    pub group: String,
    pub provider: String,
    pub enabled: bool,
    pub tombstoned: bool,
    pub auth_health_ok: bool,          // caller-supplied health flag (Phase 2b: default true; real probe is Phase 2c)
    pub weight: u32,
    pub max_concurrent_leases: u32,
    pub active_lease_count: u32,       // read-only count (state::count_active_leases)
    pub active_cooldown: bool,         // from #60 active_cooldown_for
    pub supported_models: Vec<String>, // caller-supplied; empty = "no constraint advertised"
    pub last_selected_at: Option<String>, // accounts.last_selected_at (migration v6)
}
```

`SelectionContext { stage: String, requested_model: Option<String>, prior_stage_account_id: Option<String>, prior_stage_group: Option<String>, prior_stage_provider: Option<String>, policy_name: String, tiebreak_seed: String }`.

`SelectionOutcome` is a closed enum (the SEPARATE selector vocabulary — D9 NEVER a `ReasonCode`/`WorkpadState`):

```rust
pub enum SelectionOutcome {
    Selected {
        account_id: String, alias: String, group: String,
        rank: u32, diversity_outcome: DiversityOutcome,
        audit: SelectionAudit,
    },
    NoEligibleAllCooldown { audit: SelectionAudit },
    NoEligibleBlocked { reason: NoSelectionReason, audit: SelectionAudit },
}
```

`SelectionAudit { eligible_count, excluded_count, policy_name, diversity_outcome, selected_rank: Option<u32>, per_account: Vec<(account_id, alias, group, AccountDecision)> }` where `AccountDecision = Eligible{rank} | Excluded{reason: ExclusionReason}`. The selector is TOTAL and DETERMINISTIC (no RNG; ties broken by `tiebreak_seed` + `account_id` lexicographic).

### D3 — Closed enums (AC1; "Per-account excluded reasons and final no-selection reasons are closed enums")

In `account_selector.rs`, each `#[derive(Debug,Clone,Copy,PartialEq,Eq)]` + `as_str`/total `parse`/`pub const ALL` + an `ALL.len()` pin test (the #60 `closed_enum!` macro idiom — NO serde derive; `as_str()` is the wire vocabulary, #60 MINOR-1 lesson):

- `ExclusionReason` (per-account hard-filter cause): `Disabled`, `Removed` (tombstoned), `ActiveCooldown`, `InvalidAuthHealth`, `UnsupportedProvider`, `UnsupportedModel`, `UnsupportedStage`, `WorkflowPolicyDenied`, `LeaseCapacitySaturated`.
- `NoSelectionReason` (final, when nothing eligible & NOT all-cooldown): `PolicyExcludedAll`, `ConfigNoAccounts`, `AuthAllInvalid`, `CapacityAllSaturated`. (All-cooldown is its own `SelectionOutcome` variant, NOT a `NoSelectionReason`.)
- `DiversityOutcome`: `DifferentFromPriorStage`, `SamePriorStageFallback`, `NotApplicable`.

No new `AuditEventKind` (the selection audit is the new `account_selections` table — NOT an `account_audit_events` entry; #59 `accounts.rs` is byte-UNCHANGED in #61). No new `ReasonCode`/`WorkpadState`.

### D4 — Hard filters BEFORE diversity & weighted-LRU (AC1)

`select_account` applies, IN THIS ORDER, recording an `ExclusionReason` per excluded candidate in `SelectionAudit.per_account` (the FIRST matching reason wins, in this priority): (1) `!enabled` → `Disabled`; (2) `tombstoned` → `Removed`; (3) `active_cooldown` → `ActiveCooldown`; (4) `!auth_health_ok` → `InvalidAuthHealth`; (5) policy `provider_allow` non-empty AND provider ∉ it → `UnsupportedProvider`; (6) `requested_model` set AND candidate `supported_models` non-empty AND model ∉ it → `UnsupportedModel`; (7) policy `stage_allow` for `ctx.stage` denies → `UnsupportedStage`; (8) policy `group_allow` non-empty AND group ∉ it → `WorkflowPolicyDenied`; (9) `active_lease_count >= max_concurrent_leases` → `LeaseCapacitySaturated`. Survivors are "eligible". Each excluded candidate has exactly ONE `first_matching_reason` (the first rule above that fired, in that priority order). **The single, pinned all-cooldown predicate (MAJOR-1, the ONLY rule — Task 3 tests this exact wording): zero eligible AND ≥1 excluded candidate's `first_matching_reason == ActiveCooldown` AND EVERY excluded candidate's `first_matching_reason == ActiveCooldown` → `NoEligibleAllCooldown`.** Otherwise (zero eligible, mixed/other first-match reasons) → `NoEligibleBlocked{NoSelectionReason}` chosen by: no candidates at all → `ConfigNoAccounts`; else every excluded `first_matching_reason ∈ {Disabled,Removed,UnsupportedProvider,UnsupportedModel,UnsupportedStage,WorkflowPolicyDenied}` (config/policy class) → `PolicyExcludedAll`; else every excluded is `InvalidAuthHealth` → `AuthAllInvalid`; else every excluded is `LeaseCapacitySaturated` → `CapacityAllSaturated`; else (genuinely mixed) → `PolicyExcludedAll` (the catch-all blocked reason — deterministic, total). "Eligibility beats diversity" — diversity is applied ONLY among eligible accounts (D5).

### D5 — Best-effort diversity + deterministic weighted-LRU (AC3; design decisions)

Among eligible accounts: (a) **diversity (best-effort, soft):** if `ctx.prior_stage_*` is set (e.g. Verify after Execute), PARTITION eligible into "different account AND group AND provider from prior" vs "same"; prefer the different partition IF non-empty (`DiversityOutcome::DifferentFromPriorStage`), else fall back to the same partition (`SamePriorStageFallback`); no prior → `NotApplicable`. Eligibility is never sacrificed for diversity. (b) **weighted-LRU rank within the chosen partition (deterministic):** sort by, in order: least-recently-selected first (`last_selected_at` ascending; `None` = never selected = most-LRU, sorts first), then HIGHER `weight` first (larger weight ⇒ larger relative share), then FEWER `active_lease_count` first, then a deterministic tiebreak `blake3-or-stdhash(tiebreak_seed + account_id)` ascending (so tests are reproducible with a fixed seed; use the std `DefaultHasher` over `(tiebreak_seed, account_id)` — no new dep). The rank-1 account is `Selected`; `selected_rank=1`; every eligible account gets its 1-based `rank` in the audit. `last_selected_at` is updated at lease-start/selection time by the CALLER via `state::touch_last_selected` (#61 provides it; #62 calls it at lease acquire — "Last-used is updated at lease start/selection time"). Disabled is a separate state, never weight 0 (weight ≥ 1 is the #59 validation invariant).

### D6 — Workflow `account_policy` parsing; reject raw account id / credential (AC2, AC7)

Extend `workflow.rs`'s manifest with an OPTIONAL `account_policy` (serde `default`, so Phase-2a manifests without it parse unchanged → AC7):

```rust
// workflow.rs owns the SERDE manifest type `WorkflowAccountPolicy`.
// The selector's pure `account_selector::AccountPolicy` is a SEPARATE
// type; `WorkflowAccountPolicy::to_selector_policy()` maps workflow →
// selector (one-way; workflow may depend on account_selector; the leaf
// account_selector NEVER `use crate::workflow` — no cycle).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct WorkflowAccountPolicy {
    pub name: String,                 // sanitized policy label
    pub provider_allow: Vec<String>,
    pub model_allow: Vec<String>,
    pub runner_class_allow: Vec<String>,
    pub stage_allow: Vec<String>,     // empty = all stages
    pub group_allow: Vec<String>,     // empty = all groups
    pub group_prefer: Vec<String>,    // soft preference (audit-only in #61)
}
```

Validation (a new `workflow.rs` validation branch + a `WorkflowError` variant or the existing schema-invalid path — anchor on how `workflow.rs` currently surfaces validation; do NOT add a new `ReasonCode`): REJECT the manifest if ANY `account_policy` string `accounts::is_credential_like(s)` is true, OR matches the internal account-id slug grammar `^[a-z0-9][a-z0-9_-]{0,63}$` for the IDENTITY-bearing fields (`group_allow`/`group_prefer` are group names — allow them; but reject if a value equals a configured `account_id` — since #61's selector is substrate-only and has no live config at parse time, the LOCKED rule is: reject `is_credential_like` everywhere + reject any `provider_allow`/`model_allow`/`group_allow`/`group_prefer` value containing `:`/`=`/whitespace/`/` or matching a credential prefix; raw-account-id detection beyond `is_credential_like` is deferred — flagged). The point (AC2): "without allowing raw account ids or credential details in repo workflow files" — the conservative `is_credential_like` + shape rule is the #61 enforcement; a configured-account-id cross-check is #62 (when the selector is wired with live config). Phase-2a manifests (no `account_policy`) → `AccountPolicy::default()` = permissive (AC7).

### D7 — Migration v6: `accounts.last_selected_at` + `account_selections` (AC4)

Append `(6, SQL)` to `MIGRATIONS` (do NOT renumber/alter v1–v5 or their tables otherwise). `schema_version` 5→6. SQL:

```sql
ALTER TABLE accounts ADD COLUMN last_selected_at TEXT;
CREATE TABLE account_selections (
    selection_id        TEXT NOT NULL PRIMARY KEY,
    job_id              TEXT NOT NULL,
    attempt_id          TEXT NOT NULL,
    stage               TEXT NOT NULL,
    policy_name         TEXT NOT NULL,
    eligible_count      INTEGER NOT NULL,
    excluded_count      INTEGER NOT NULL,
    selected_account_id TEXT,            -- NULL when no selection
    selected_alias      TEXT,
    selected_group      TEXT,
    selected_rank       INTEGER,
    diversity_outcome   TEXT NOT NULL,
    outcome_kind        TEXT NOT NULL,   -- selected | all_cooldown | blocked
    no_selection_reason TEXT,            -- closed NoSelectionReason when blocked
    detail_ref          TEXT,            -- restricted artifact id for per-account rank/exclusion detail
    created_at          TEXT NOT NULL
);
CREATE INDEX account_selections_job_idx ON account_selections(job_id);
```

No FK (append-preserving audit must survive job cleanup — the #59 D4 / #60 D6 precedent). The `accounts.last_selected_at` ALTER is the #47-v3 additive-nullable-column precedent (existing rows unaffected; `AccountSnapshot` gains `last_selected_at: Option<String>` and every `accounts` SELECT/`get_account_snapshot`/`list_account_snapshots` reads it; the #59 `sync_accounts` INSERT/UPDATE does NOT set it — it stays NULL until a selection touches it, like the #47 runtime cols at claim). **The EIGHT existing schema-version-5 assertions bump 5→6** (verify each by content at execution time — anchor on the assertion strings, NOT line numbers): `crates/master/src/state.rs` FIVE (`"fresh DB ends at v5"`, `"re-running migrations stays at v5"`, the bare `assert_eq!(version, 5);`, the #59-migration-test `"fresh DB ends at v5 (Phase 2b cooldown)"`, the #60-migration-test `assert_eq!(v, 5, "fresh DB ends at v5 (Phase 2b cooldown)")`); `crates/master/tests/cooldown_lifecycle.rs` ONE (the #60 Task-8 AC8 `assert_eq!(version, 5, "schema_version must be 5 after migration")`); `crates/master/tests/heartbeat_db.rs` TWO (`assert_eq!(version, 5)` + the `assert_eq!(version, 5, "second run did NOT bump version")` + their `// v5 …` comments → `// v6 (Phase 2b account selection) added in Issue 61`). After the bump: `grep -rn 'version, 5\|version == 5\|v5 (Phase 2b' crates/` MUST be empty. Add a new `migration_v6_*` test (asserts v==6 + `account_selections` table + `accounts.last_selected_at` column + v1–v5 tables still present).

### D8 — Selection audit + restricted detail + sanitized GitHub summary (AC4, AC5)

`StateStore::record_selection(&self, rec: &account_selector::SelectionRecordInput, per_account_detail: &str, now: &str) -> Result<String>` (one pooled tx): write the restricted per-account detail to `<db-dir>/restricted/selection-<uuid>.txt` (0700 dir / 0600 file — the #60 pattern, INSIDE `spawn_blocking` BEFORE the DB tx per the #60 D6 orphan-safe lesson), INSERT the `account_selections` row (storing only `detail_ref` = the filename, never the per-account internal detail inline), return `selection_id`. The pure `account_selector::sanitize_selection_summary(&SelectionAudit, selected: Option<(&str,&str)>) -> String` is the GitHub-facing one-liner: shows ONLY sanitized selected `alias`/`group` (or "none"), `eligible_count`/`excluded_count` aggregates, `policy_name`, `diversity_outcome`, and the `detail_ref` id — and OMITS raw `account_id`, credential refs, per-account internal detail, billing, emails (reuse `accounts::sanitize_detail`; the per-account `account_id`s live ONLY in the restricted file). MASTER-authored audit text (the per-account detail composed from closed-enum `as_str()` + alias/group) uses `token_classifier::bounded_master_detail` NOT `sanitize_detail` (the #60 D4 lesson — `sanitize_detail`'s ≥32-char entropy-blob rule would `[redacted]` a long structured detail; `bounded_master_detail` = control-strip + ≤256 truncate, no redaction, safe because no raw provider/credential text reaches it). #61 has no live GitHub write (that is #62/#64); the columns + summary are sanitized-from-day-1 and a test asserts a raw `account_id`/credential marker never appears in the row's display columns nor `sanitize_selection_summary` (only in the restricted file).

### D9 — Selector results SEPARATE from Workpad; the no-eligible mapping is returned typed, not written (AC6)

`SelectionOutcome` is a distinct type tree. It is NEVER a `crate::stage::ReasonCode` and NEVER a new `WorkpadState` (the closed 8-`WorkpadState` + 12+1-`ReasonCode` sets are byte-UNCHANGED — the #46–#60 discipline). AC6's mapping ("all relevant accounts cooling down → pending/all-cooldown; policy/config/auth → blocked/operator-review") is EXPRESSED by the closed `SelectionOutcome` variants (`NoEligibleAllCooldown` vs `NoEligibleBlocked{NoSelectionReason}`); the ACTUAL Workpad pending/blocked WRITE is a LATER consuming slice (#62/#64). #61 returns the typed outcome + records the selection audit; it does NOT write a Workpad/ReasonCode.

### D10 — Phase-2a + #59 + #60 freeze (roll-up)

`stage.rs`/`plan_gate.rs`/`pr_lifecycle.rs`/`dispatch_guard.rs`/`workpad.rs`/`claim.rs`/`lane.rs` and every Phase-2a type/gate are byte-UNCHANGED (proven by `git diff --stat origin/main -- …` = empty). #59 `accounts.rs` is byte-UNCHANGED (NO new `AuditEventKind`). #60 `token_classifier.rs` is byte-UNCHANGED (`bounded_master_detail`/`active_cooldown_for` are reused, not modified). The ONLY `state.rs` changes: the appended `(6,…)` `MIGRATIONS` entry, the EIGHT schema-version assertion bumps 5→6, the `AccountSnapshot` struct gains `last_selected_at: Option<String>` + every `accounts` SELECT reads it (the #59 `sync_accounts` INSERT/UPDATE column lists are byte-unchanged — the new column stays NULL there, like #47-v3 runtime cols at claim), and the NEW additive selection `StateStore` methods. The ONLY `workflow.rs` change: the additive optional `account_policy` + its parsing/validation. NEW files: `account_selector.rs`, the selection integration test, `scripts/test/slice61_e2e.sh`, an optional `select-account` diagnostic CLI verb (mirror #59 `sync-accounts`/#60 `cooldown-clear` — additive). `schema_version` ends at **6**. NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`.

### HITL framings (stated explicitly, NOT silently re-decided)

**Framing 1 — selector is substrate-only in #61.** AC1–AC5 build + unit/fixture-test `select_account` + the audit; #61 does NOT assemble `SelectorCandidate` from live accounts/leases/cooldowns at dispatch nor write the Workpad. That assembly + the `last_selected_at` touch at lease-acquire + the no-eligible→Workpad write is **#62** (dispatch). Exactly as #59's lease API / #60's classifier were substrate-only. Flagged concern 1.

**Framing 2 — `auth_health_ok` is a caller-supplied flag.** Phase 2b has no live auth/health probe (Phase 2c). #61's `SelectorCandidate.auth_health_ok` is a caller input (default true in tests); the hard filter honors it but #61 does not implement the probe. Flagged concern 2.

**Framing 3 — raw-account-id-in-policy enforcement is conservative.** D6 enforces `is_credential_like` + a shape rule on `account_policy` strings; a cross-check against configured `account_id`s requires live config (only available when the selector is wired at dispatch — #62). #61's conservative rule satisfies AC2 ("without allowing raw account ids or credential details") for the repo-workflow-file threat; the exact-account-id cross-check is #62. Flagged concern 3.

### Non-goals / scope boundary (freeze)

- #61 does NOT wire the selector into dispatch/claim, nor call `touch_last_selected` at lease-acquire, nor write the Workpad pending/blocked (that is **#62**).
- #61 does NOT implement a live auth/health probe (Phase 2c) — `auth_health_ok` is a caller input.
- #61 does NOT implement the execute reroute (#63) or the all-cooldown Workpad surface / final 2b smoke (#64).
- #61 introduces NO new `ReasonCode`/`WorkpadState`/`AuditEventKind`; the only closed-set additions are the THREE new `account_selector` enums.
- #61 modifies NO Phase-2a/#59/#60 public API except the D10 additive set (migration v6, the `AccountSnapshot.last_selected_at` read field, new methods/module/workflow-policy).

This contract is frozen for the slice.

---

## File map

**Create:**
- `crates/master/src/account_selector.rs` — PURE leaf: the `closed_enum!` macro (copy the #60 `token_classifier.rs` macro verbatim — NO serde derive) + `ExclusionReason`/`NoSelectionReason`/`DiversityOutcome`; `SelectorCandidate`/`SelectionContext`/`SelectionOutcome`/`SelectionAudit`/`AccountDecision`/`SelectionRecordInput`; the deterministic `select_account` + `sanitize_selection_summary`; `#[cfg(test)] mod account_selector_tests` (exhaustive, no I/O, deterministic).
- `crates/master/tests/selection_lifecycle.rs` — integration over a real temp `StateStore` (#59 `tmp_url()` idiom): migration v6 (v==6 + `account_selections` + `accounts.last_selected_at`); `list_account_snapshots`/`count_active_leases` (sync accounts via #59 `sync_accounts`, acquire a lease via #59, assert counts); `record_selection` (row + restricted 0600 detail file + `detail_ref` only, raw account_id/cred marker absent from row + summary, present only in the file); `touch_last_selected` updates `accounts.last_selected_at` (read via `get_account_snapshot`); the no-eligible→all-cooldown vs blocked mapping; AC7 Phase-2a-absent compat.
- `scripts/test/slice61_e2e.sh` — opt-in (`OVERMIND_E2E=1`) offline deterministic smoke (the #59/#60 idiom; **shellcheck-clean — D5 lesson: no `cd X && cmd … || true`; use `git -C`/`pipeline || true`**): drive `select-account` over a config with ≥2 accounts; assert schema_version=6 + the two v6 schema changes; `cargo test --test account_selector_tests`/`--test selection_lifecycle` green; restricted detail file 0600 + raw id/cred absent from DB/CLI; a workflow manifest with a raw-account-id `account_policy` is REJECTED; Phase-2a + #59 + #60 freeze diffs empty; `[slice61_e2e] ALL OK`; self-skip.

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod account_selector;` as the FIRST `pub mod`, immediately before `pub mod accounts;` (anchor by content).
- `crates/master/src/workflow.rs` — add the optional `account_policy: AccountPolicy` (serde `default`) to the manifest struct + the `AccountPolicy` struct + the parse-time validation (reject `is_credential_like`/shape-violating policy strings) reusing the existing validation/`WorkflowError` surface (anchor on how workflow.rs currently validates; NO new `ReasonCode`). Existing manifest/`StageSpec`/`load`/`render` byte-UNCHANGED otherwise.
- `crates/master/src/state.rs` — append `(6,"<D7 SQL>")` to `MIGRATIONS`; add `last_selected_at: Option<String>` to `AccountSnapshot` + read it in `get_account_snapshot` (+ the new `list_account_snapshots`); add `list_account_snapshots`/`count_active_leases`/`record_selection`/`touch_last_selected`/`get_selection` methods; bump the EIGHT schema-version assertions 5→6. v1–v5 / `JobRow` / #59+#60 methods / the `sync_accounts` column lists byte-UNCHANGED.
- `crates/master/tests/heartbeat_db.rs` — bump the TWO `assert_eq!(version, 5 …)` → `6` + comments. `crates/master/tests/cooldown_lifecycle.rs` — bump the ONE `assert_eq!(version, 5, "schema_version must be 5 after migration")` → `6`. Nothing else in those files.
- `crates/master/src/main.rs` — add a `SelectAccount { … }` diagnostic CLI verb + a SYNC `run_select_account` handler (mirror #60 `run_cooldown_clear`: `enum Commands`, `Some(Commands::SelectAccount{..})`, own-runtime `block_on`, `ExitCode::from(2)` config errors, `overmind::protocol::now_rfc3339()`). Existing arms byte-UNCHANGED.
- `docs/examples/config.minimal.yaml` — one comment line noting workflow `account_policy` is an optional Phase-2b manifest block (no block; keep minimal).
- `CONTEXT.md` — Task 1 terms + relationships + the selector-≠-Workpad-state invariant.

**Regression net (must stay green):** `cargo test --workspace` (baseline captured in Setup — origin/main incl. merged #45–#60). #61 `ALTER`s `accounts` additively (one nullable col — #47-v3 precedent; existing rows/tests unaffected) and adds one new table. The ONLY existing-test edits are the EIGHT schema-version `5→6` bumps. The `AccountSnapshot` struct gains a field — every in-tree `AccountSnapshot { … }` constructor (if any in tests) needs the additive field (the #59-D2 struct-literal lesson — verify with `rg 'AccountSnapshot \{' crates/`; #59 reads it via `query_map` so likely no struct literals exist, but CHECK). The new workflow `account_policy` is serde-`default` so existing manifests/tests PARSE unchanged — BUT `WorkflowManifest` has no `#[derive(Default)]`, so Task 5 must also add `account_policy: WorkflowAccountPolicy::default(),` to every in-tree `WorkflowManifest { … }` struct literal (`rg 'WorkflowManifest \{' crates/` → workflow.rs ×3) or it won't compile (the #59-D2 struct-literal lesson, here for `WorkflowManifest`).

**Pooled-transaction pattern note:** the established #59/#60 form — `let mut conn = pool.lock().expect("…"); let tx = conn.transaction()?; …; tx.commit()?;` inside `spawn_blocking`; restricted-file I/O INSIDE `spawn_blocking` BEFORE the tx (the #60 D6 orphan-safe lesson). MASTER-authored audit text → `token_classifier::bounded_master_detail`; untrusted free-text → `accounts::sanitize_detail` (the #60 D4 lesson).

**Test-count recipe (inherited):** rtk collapses `cargo test --workspace` to ONE `cargo test: N passed, M ignored` line — use it. Recipe:
```
cargo test --workspace > /tmp/t61.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t61.txt | tail -1; grep '^test result:' /tmp/t61.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }
```
All per-task cumulative counts are relative to the Setup-captured baseline (the prior slice ended at **525 passed, 1 ignored**; Setup confirms; the "1 ignored" is the pre-existing Docker self-skip).

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are in `/home/cisco/overmind/.claude/worktrees/issue-61-account-selection-policy`, branched fresh from `origin/main` (includes merged #45–#60). Do **not** create a branch.

Run: `cargo test --workspace > /tmp/t61.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t61.txt | tail -1; }`
Expected: **525 passed, 1 ignored**. Record the exact number; if it differs use the observed as baseline and note it in the Execution-discovered section.

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Docs only. **Anchor by content.**

- [ ] **Step 1: Add the Phase 2b "Language" terms** — in `CONTEXT.md` `## Language` (after the last existing term, before `## Relationships`), add verbatim:

```markdown
**Account Selector**:
The deterministic PURE function that, over PRE-READ candidate facts, applies hard filters, then best-effort stage **Diversity Outcome**, then deterministic weighted-LRU ranking, and returns a **Selection Outcome**. It never calls a provider, never reads the DB itself, and never decides a Workpad **Reason Code** / **Workpad State**.
_Avoid_: scheduler, load balancer, picker

**Selection Outcome**:
The closed selector result: `Selected{rank, diversity}` / `NoEligibleAllCooldown` (every otherwise-eligible account is cooling down — maps later to pending/all-cooldown) / `NoEligibleBlocked{NoSelectionReason}` (policy/config/auth — maps later to blocked/operator-review). A separate vocabulary from operator-visible **Reason Code**s; #61 returns it typed, the Workpad write is a later slice.
_Avoid_: verdict, decision, pick result

**Account Policy**:
The OPTIONAL workflow-manifest block expressing provider/model/runner-class constraints and sanitized account-**group** allow/prefer rules. It MUST NOT carry raw account ids or credential references (rejected at parse time). Absent ⇒ permissive (Phase-2a single-account behavior unchanged).
_Avoid_: account config, policy file, ACL

**Selection Audit**:
The append-preserving `account_selections` row: job/attempt/stage, policy name, eligible/excluded counts, selected alias/group/rank, **Diversity Outcome**, outcome kind, optional **No-Selection Reason**, and a `detail_ref` to a restricted per-account rank/exclusion artifact. GitHub-facing summaries show only sanitized alias/group + aggregate counts + the restricted id — never raw account ids, credential refs, or per-account internal detail.
_Avoid_: pick log, selection record blob, audit text

**Exclusion Reason**:
The closed per-account hard-filter cause: `disabled`, `removed`, `active_cooldown`, `invalid_auth_health`, `unsupported_provider`, `unsupported_model`, `unsupported_stage`, `workflow_policy_denied`, `lease_capacity_saturated`. Never free text.
_Avoid_: skip reason, filter note

**No-Selection Reason**:
The closed final cause when nothing is eligible AND it is not all-cooldown: `policy_excluded_all`, `config_no_accounts`, `auth_all_invalid`, `capacity_all_saturated`. All-cooldown is a distinct **Selection Outcome**, not a No-Selection Reason.
_Avoid_: failure reason, blocked code

**Diversity Outcome**:
The closed best-effort stage-diversity result: `different_from_prior_stage`, `same_prior_stage_fallback`, `not_applicable`. Eligibility always beats diversity.
_Avoid_: spread result, anti-affinity
```

- [ ] **Step 2: Add the Phase 2b "Relationships"** — append to `## Relationships`:

```markdown
- The **Account Selector** applies hard filters (disabled/removed/active-cooldown/invalid-auth-health/unsupported-provider-model-stage/workflow-policy-denied/lease-capacity-saturated) BEFORE best-effort **Diversity Outcome** and deterministic weighted-LRU ranking; eligibility always beats diversity; zero eligible maps to `NoEligibleAllCooldown` (when only cooldowns blocked otherwise-eligible accounts) or `NoEligibleBlocked{NoSelectionReason}`. It is pure and deterministic; #61 returns the typed **Selection Outcome** and records a **Selection Audit** — wiring it into dispatch, touching `last_selected_at` at lease-start, and writing the Workpad are later slices.
- An **Account Policy** is an OPTIONAL workflow-manifest block; raw account ids / credential references are rejected at parse time (a repo workflow file may express provider/model/runner-class + sanitized group allow/prefer only). Absent ⇒ permissive, so Phase-2a single-account behavior is unchanged.
- A **Selection Audit** is append-preserving and never deleted; GitHub-facing Workpad/PR summaries show only sanitized alias/group + aggregate counts + a restricted `detail_ref`; raw account ids, credential refs, billing, emails, and per-account internal rank/exclusion detail live only in the restricted artifact (master-authored audit text uses the #60 bounded-detail helper, never the untrusted-input sanitizer).
- #61 is strictly additive over Phase 2a / #59 / #60: the Workpad / Stage Output / Plan Gate / PR Lifecycle / account-lease-sync / cooldown contracts are byte-unchanged (no new Reason Code / Workpad State / Audit Event Kind); the only durable change is migration v6 (an additive `accounts.last_selected_at` column + the `account_selections` table).
```

- [ ] **Step 3: Commit**

```bash
git add CONTEXT.md
git commit -m "Issue 61: CONTEXT.md — Phase 2b account selection policy + selection audit domain language"
```

(Docs only — do not run cargo test.)

---

## Task 2: `account_selector` module skeleton + closed enums + lib.rs decl

**TDD.** **Files:** Create `crates/master/src/account_selector.rs`; Modify `crates/master/src/lib.rs`.

- [ ] **Step 1: lib.rs decl** — add `pub mod account_selector;` as the FIRST `pub mod` line, immediately before `pub mod accounts;` (anchor by the `pub mod accounts;` content).

- [ ] **Step 2: Create `account_selector.rs` with the macro + 3 closed enums + failing pin test** — copy the `closed_enum!` macro VERBATIM from `crates/master/src/token_classifier.rs` (the leading no-serde comment + the macro), then:

```rust
//! Phase 2b (#61) deterministic PURE account selector + selection-audit
//! vocabulary. NO I/O, no sqlite, no tokio, no provider calls. Depends
//! only on `crate::accounts::sanitize_detail`/`is_credential_like` +
//! `crate::token_classifier::bounded_master_detail` (master-authored
//! audit text — NOT the untrusted-input sanitizer, the #60 lesson).
//! Selector results are a SEPARATE vocabulary from Workpad ReasonCode /
//! WorkpadState (#61 adds none).

// <paste the closed_enum! macro + its leading no-serde comment from
//  token_classifier.rs VERBATIM here>

closed_enum!(ExclusionReason {
    Disabled => "disabled",
    Removed => "removed",
    ActiveCooldown => "active_cooldown",
    InvalidAuthHealth => "invalid_auth_health",
    UnsupportedProvider => "unsupported_provider",
    UnsupportedModel => "unsupported_model",
    UnsupportedStage => "unsupported_stage",
    WorkflowPolicyDenied => "workflow_policy_denied",
    LeaseCapacitySaturated => "lease_capacity_saturated",
});

closed_enum!(NoSelectionReason {
    PolicyExcludedAll => "policy_excluded_all",
    ConfigNoAccounts => "config_no_accounts",
    AuthAllInvalid => "auth_all_invalid",
    CapacityAllSaturated => "capacity_all_saturated",
});

closed_enum!(DiversityOutcome {
    DifferentFromPriorStage => "different_from_prior_stage",
    SamePriorStageFallback => "same_prior_stage_fallback",
    NotApplicable => "not_applicable",
});

#[cfg(test)]
mod account_selector_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(ExclusionReason::ALL.len(), 9);
        assert_eq!(NoSelectionReason::ALL.len(), 4);
        assert_eq!(DiversityOutcome::ALL.len(), 3);
        for r in ExclusionReason::ALL { assert_eq!(ExclusionReason::parse(r.as_str()), Some(*r)); }
        for r in NoSelectionReason::ALL { assert_eq!(NoSelectionReason::parse(r.as_str()), Some(*r)); }
        for r in DiversityOutcome::ALL { assert_eq!(DiversityOutcome::parse(r.as_str()), Some(*r)); }
        assert_eq!(ExclusionReason::parse("nope"), None);
    }
}
```

- [ ] **Step 3: Run** `cargo test -p overmind --lib account_selector_tests 2>&1 | tail -6` → `closed_sets_pinned` PASS.
- [ ] **Step 4: Full workspace** recipe → baseline + 1 = **526 passed, 1 ignored** (report actual).
- [ ] **Step 5: Commit**

```bash
git add crates/master/src/account_selector.rs crates/master/src/lib.rs
git commit -m "Issue 61: account_selector skeleton + ExclusionReason/NoSelectionReason/DiversityOutcome closed enums"
```

---

## Task 3: Pure `select_account` (hard filters → diversity → weighted-LRU) + `sanitize_selection_summary`

**TDD.** **Files:** Modify `crates/master/src/account_selector.rs`.

- [ ] **Step 1: Write the failing tests** (append to `mod account_selector_tests`) — cover: hard filters applied before ranking + each `ExclusionReason`; eligibility beats diversity; deterministic weighted-LRU (LRU first, then weight, then fewer leases, then seeded tiebreak — same inputs ⇒ same output across runs); `NoEligibleAllCooldown` when only cooldown blocked otherwise-eligible accounts; `NoEligibleBlocked{ConfigNoAccounts/PolicyExcludedAll/AuthAllInvalid/CapacityAllSaturated}`; `DiversityOutcome` (different/same-fallback/not-applicable); `sanitize_selection_summary` shows alias/group+counts+detail_ref and OMITS raw account_id/credential markers. (Author concrete `SelectorCandidate`/`SelectionContext`/`AccountPolicy` literals + exact expected `SelectionOutcome` per case; assert determinism by calling `select_account` twice and `assert_eq!`.)

- [ ] **Step 2: Run** → fail (types/fn undefined).

- [ ] **Step 3: Implement** `SelectorCandidate`/`SelectionContext`/`AccountPolicy`(re-exported from workflow OR a local mirror — LOCK: `account_selector::AccountPolicy` is the pure type; `workflow::AccountPolicy` (Task 5) is the serde manifest type; the caller maps workflow→selector. To avoid a workflow→selector cycle and keep the leaf pure, **define `AccountPolicy` in `account_selector.rs` with `#[derive(Debug, Clone, Default, PartialEq, Eq)]` (MAJOR-3 — `Default` is REQUIRED: Task 7's `run_select_account` calls `account_selector::AccountPolicy::default()`; default = fully permissive = AC7 semantics; fields mirror `WorkflowAccountPolicy` minus serde)** and have `workflow.rs` (Task 5) define its own serde `WorkflowAccountPolicy` with a `to_selector_policy() -> account_selector::AccountPolicy` mapping; document this in Task 5)/`SelectionOutcome`/`SelectionAudit`/`AccountDecision`/`SelectionRecordInput` + `select_account` (D4 hard-filter order + D5 diversity + deterministic weighted-LRU using `std::collections::hash_map::DefaultHasher` over `(tiebreak_seed, account_id)` — no new dep) + `sanitize_selection_summary` (D8 — uses `accounts::sanitize_detail` for the alias/group display; the per-account detail string for the restricted file uses `token_classifier::bounded_master_detail`). Keep it PURE (no I/O).

- [ ] **Step 4: Run** `cargo test -p overmind --lib account_selector_tests 2>&1 | tail -10` → ALL pass.
- [ ] **Step 5: Full workspace** recipe (report actual).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/account_selector.rs
git commit -m "Issue 61: account_selector — deterministic select_account (hard filters/diversity/weighted-LRU) + sanitize_selection_summary"
```

---

## Task 4: Migration v6 — `accounts.last_selected_at` + `account_selections`

**TDD.** **Files:** Modify `crates/master/src/state.rs`, `crates/master/tests/heartbeat_db.rs`, `crates/master/tests/cooldown_lifecycle.rs`.

- [ ] **Step 1: Failing migration test** `migration_v6_creates_selection_schema` in `state.rs` test module: `run_migrations`; assert `version==6`; assert `account_selections` table exists; assert `accounts` has a `last_selected_at` column (`SELECT count(*) FROM pragma_table_info('accounts') WHERE name='last_selected_at'` == 1); assert v1–v5 tables (`accounts`,`stage_attempts`,`account_leases`,`account_audit_events`,`account_cooldowns`) still present.
- [ ] **Step 2: Run** → fail (v==5).
- [ ] **Step 3: Append `(6, "<D7 SQL>")`** to `MIGRATIONS` after the v5 tuple (anchor: the `account_cooldowns_account_active_idx` index line + the array close `];`).
- [ ] **Step 4: Bump the EIGHT schema-version assertions 5→6 PLUS the stale `version == 5` comments** (anchor by content, NOT line number; the Step-5 grep-gate matches `version == 5` so STALE COMMENTS count too — CRIT-1): state.rs ×5 assertions (`"fresh DB ends at v5"`, `"re-running migrations stays at v5"`, the bare `assert_eq!(version, 5);`, the #59-migration-test `"fresh DB ends at v5 (Phase 2b cooldown)"`, the #60-migration-test `assert_eq!(v, 5, …)`); `cooldown_lifecycle.rs` ×1 assertion (`assert_eq!(version, 5, "schema_version must be 5 after migration")` → `6`) **AND its stale comment immediately above it `// Explicit schema_version == 5 assertion (Task 8 AC8).` → `// Explicit schema_version == 6 assertion (Issue 61 migration v6).`** (this comment matches the grep-gate's `version == 5` alternative — if not bumped, Step 5's gate is non-empty and the slice falsely STOPs); `heartbeat_db.rs` ×2 assertions (+ their trailing `// v5 …Issue 60` comments → `// v6 (Phase 2b account selection) added in Issue 61`; bump ONLY the `5`/`v5…Issue 60` tokens — do NOT disturb the following continuation comment line, MINOR-2). Keep prior migration tests' table-existence asserts AND the `migration_v4_*` test's `jobs_cols == 19` assert (v6 ALTERs `accounts` not `jobs` — it stays true; do NOT touch it, MINOR-3) — only the version literal moves to 6.
- [ ] **Step 5: Run** the migration test + `cargo test -p overmind --test heartbeat_db` + `--test cooldown_lifecycle` → pass; `grep -rn 'version, 5\|version == 5\|v5 (Phase 2b' crates/` → MUST be empty; full workspace recipe (report actual).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/heartbeat_db.rs crates/master/tests/cooldown_lifecycle.rs
git commit -m "Issue 61: state — migration v6 (accounts.last_selected_at + account_selections); schema_version 5->6"
```

---

## Task 5: Workflow `account_policy` parsing + validation

**TDD.** **Files:** Modify `crates/master/src/workflow.rs` (+ `docs/examples/config.minimal.yaml` comment).

- [ ] **Step 1: Failing tests** in `workflow.rs` test module: a manifest WITHOUT `account_policy` parses (→ default permissive, AC7); a valid `account_policy` (provider/model/runner-class/group allow/prefer) parses; a manifest whose `account_policy` carries a credential-like string OR a shape-violating value (contains `:`/`=`/whitespace/`/`, or `is_credential_like`) is REJECTED with the workflow-validation error.
- [ ] **Step 2: Run** → fail.
- [ ] **Step 3: Implement** the serde `WorkflowAccountPolicy` struct (D6 shape; `#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)] #[serde(deny_unknown_fields, default)]`) as an optional `WorkflowManifest` field with `#[serde(default)]`, a `.to_selector_policy() -> account_selector::AccountPolicy` mapping, and the parse-time validation reusing the EXISTING `validate_shape` site (`workflow.rs`) returning `WorkflowError::Schema` (MINOR-1: reuse the existing `WorkflowError::Schema` variant — do NOT add a new `WorkflowError` variant; the existing `unknown_top_level_field_is_still_rejected` test is the established pattern; `reason_code()` stays hard-coded `"invalid_workflow"`, NO new `ReasonCode`). Reject `accounts::is_credential_like(s)` OR shape-violating (contains `:`/`=`/whitespace/`/`) on every `account_policy` string. Phase-2a manifests (no block) → `WorkflowAccountPolicy::default()`. **CRIT-2: `WorkflowManifest` has NO `#[derive(Default)]`, so `#[serde(default)]` only covers PARSING — every in-tree `WorkflowManifest { … }` Rust struct literal must add `account_policy: WorkflowAccountPolicy::default(),` or `cargo test` won't compile. Fix all of them: `rg 'WorkflowManifest \{' crates/` (the verified set: `crates/master/src/workflow.rs` ×3 — the `manifest_with` test helper + the two literals `m`/`m_none` in `manifest_round_trips_artifact_dir_through_serde`; re-verify with `rg` in case the set shifted). This is the #59-D2 struct-literal lesson, here for `WorkflowManifest`.**
- [ ] **Step 4: Run** workflow tests → pass; full workspace recipe (report actual).
- [ ] **Step 5:** `docs/examples/config.minimal.yaml` — one comment line: workflow `account_policy:` is an optional Phase-2b manifest block (no block).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/workflow.rs docs/examples/config.minimal.yaml
git commit -m "Issue 61: workflow — optional account_policy block + reject raw account-id/credential at parse time"
```

---

## Task 6: Selection-audit DB ops + restricted detail (`record_selection`/`list_account_snapshots`/`count_active_leases`/`touch_last_selected`)

**TDD via `crates/master/tests/selection_lifecycle.rs`.** **Files:** Modify `crates/master/src/state.rs`, `crates/master/src/account_selector.rs` (the `SelectionRecordInput`); Create `crates/master/tests/selection_lifecycle.rs`.

- [ ] **Step 1: Add `SelectionRecordInput` to `account_selector.rs`** (plain data: job_id/attempt_id/stage/policy_name/eligible_count/excluded_count/selected_{account_id,alias,group,rank}Option/diversity_outcome/outcome_kind/no_selection_reason Option).
- [ ] **Step 2: Add `last_selected_at: Option<String>` to `state::AccountSnapshot`** + read it in `get_account_snapshot` (extend the SELECT + the row decode with `r.get::<_, Option<String>>(idx)?` — the #60 nullable-decode lesson; the column is index after `updated_at`). The #59 `sync_accounts` INSERT/UPDATE column lists are byte-UNCHANGED (the new col stays NULL there). Fix any in-tree `AccountSnapshot { … }` struct literal (`rg 'AccountSnapshot \{' crates/` — add `last_selected_at: None,`; likely none exist since #59 decodes via `query_map`).
- [ ] **Step 3: Write failing integration tests** (`selection_lifecycle.rs`, #59 `tmp_url()` idiom): migration v6; `list_account_snapshots` (after `sync_accounts` of 2 accounts → 2 rows, fields incl. `last_selected_at: None`); `count_active_leases` (after a #59 `acquire_stage_attempt_lease` → 1 for that account, 0 for the other); `touch_last_selected(account_id, now)` → `get_account_snapshot` shows it; `record_selection` (row + restricted `<db-dir>/restricted/selection-*.txt` 0600 + `detail_ref` only; a raw account_id/credential marker placed in the per-account detail is ABSENT from every `account_selections` column AND `sanitize_selection_summary`, present only in the 0600 file); AC7 a no-accounts config still migrates to v6 + #59/#60 APIs behave.
- [ ] **Step 4: Implement** `list_account_snapshots`/`count_active_leases`/`record_selection`/`touch_last_selected`/`get_selection` (pooled-tx pattern; `record_selection` writes the restricted detail INSIDE `spawn_blocking` BEFORE the tx — the #60 D6 orphan-safe lesson; the per-account detail string composed via `token_classifier::bounded_master_detail`, NOT `sanitize_detail`). `count_active_leases(account_id)` = `SELECT count(*) FROM account_leases WHERE account_id=?1 AND released_at IS NULL`.
- [ ] **Step 5: Run** the integration tests → pass; full workspace recipe (report actual).
- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs crates/master/src/account_selector.rs crates/master/tests/selection_lifecycle.rs
git commit -m "Issue 61: state — list_account_snapshots/count_active_leases/record_selection/touch_last_selected + restricted selection detail"
```

---

## Task 7: `select-account` diagnostic CLI verb + Phase-2a/#59/#60 compatibility assertion

**TDD.** **Files:** Modify `crates/master/src/main.rs`, `crates/master/tests/cli.rs`, `crates/master/tests/selection_lifecycle.rs`.

- [ ] **Step 1: Failing CLI test** (`cli.rs`, the #59/#60 `Command::new(bin())` idiom): `select-account --issue <n> --stage execute` over a config with ≥2 accounts (seed accounts via `StateStore` + `sync_accounts` before invoking) prints a sanitized selection summary line + exit 0; on no eligible (all disabled) prints a sanitized no-selection line + exit 0.
- [ ] **Step 2: AC7 compat test** (`selection_lifecycle.rs`): a no-accounts / no-`account_policy` config still loads + migrates to v6 + #59/#60 APIs behave (`find_job_by_issue(99999_i64)`==None + `sync_accounts(&[], AuditActorKind::Master, now)` no-op + `active_cooldown_for` on unknown == None). Assert `schema_version==6` explicitly.
- [ ] **Step 3: Run** → CLI fails; compat passes.
- [ ] **Step 4: Add `SelectAccount { issue: i64, stage: String }` to `enum Commands`** (MINOR-4: `i64` deliberately matches the DB issue/job storage boundary; sibling verbs like `ClaimIssue` use `u64` — this is an intentional, documented divergence for the diagnostic verb, not an inconsistency to "fix"; clap `#[arg(long)]` for both) + `Some(Commands::SelectAccount{issue,stage}) => run_select_account(&cli.config,issue,&stage)` + the SYNC `run_select_account` handler (mirror #60 `run_cooldown_clear` EXACTLY: config→`ExitCode::from(2)`; own runtime `block_on`; `StateStore::open`; `list_account_snapshots` + per-account `active_cooldown_for`/`count_active_leases` → build `SelectorCandidate`s; `select_account` with `AccountPolicy::default()` (no live workflow in the diagnostic verb — documented); `record_selection`; print `sanitize_selection_summary`; `ExitCode::SUCCESS`/`from(1)`).
- [ ] **Step 5: Run** CLI + compat → pass.
- [ ] **Step 6: Phase-2a + #59 + #60 freeze** — `git diff --stat origin/main -- crates/master/src/{stage,plan_gate,pr_lifecycle,dispatch_guard,workpad,claim,lane}.rs` empty; `git diff origin/main -- crates/master/src/accounts.rs crates/master/src/token_classifier.rs` → EMPTY (byte-unchanged — #61 reuses, never modifies them). If anything shows, STOP and report.
- [ ] **Step 7:** `cargo fmt --all` + `cargo fmt --all -- --check` clean + `cargo clippy --workspace --all-targets -- -D warnings` zero + full workspace recipe (report actual).
- [ ] **Step 8: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs crates/master/tests/selection_lifecycle.rs
git commit -m "Issue 61: select-account diagnostic CLI verb + Phase-2a/#59/#60 compatibility assertion"
```

---

## Task 8: Full slice e2e, gates, Self-Review, clean tree (PR controller-gated)

**Files:** Create `scripts/test/slice61_e2e.sh`.

- [ ] **Step 1: Create `scripts/test/slice61_e2e.sh`** — mirror the #60 `slice60_e2e.sh` idiom EXACTLY (read it for structure: `set -Eeuo pipefail`; OVERMIND_E2E gate + self-skip; `mktemp -d` + trap; build `overmind`; `mk_cfg` heredoc; python3/sqlite3 asserts; wall-clock guard; `log/ok/fail`; `[slice61_e2e] ALL OK`). **shellcheck-clean (D5 lesson): NO `cd X && cmd … || true` — use `git -C <path>` and pure `pipeline || true`.** Assert: schema_version=6 + `account_selections` table + `accounts.last_selected_at` column; `cargo test -p overmind --test account_selector_tests`/`--test selection_lifecycle` green; `select-account` prints a sanitized summary; a workflow manifest with a raw-account-id/credential `account_policy` is rejected; restricted selection detail file 0600 + raw id/cred absent from DB + CLI stdout; AC7 no-accounts config still migrates to v6; Phase-2a + #59 + #60 freeze diffs empty; self-skip.
- [ ] **Step 2:** `chmod +x` + `OVERMIND_E2E=1 bash scripts/test/slice61_e2e.sh` → `[slice61_e2e] ALL OK`; confirm self-skip.
- [ ] **Step 3: Gates** — `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` zero; **`shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh` exit 0 (CI runs this — #60 D5; any new sliceNN_e2e.sh must be SC2015-clean)**; full workspace recipe (report actual + `1 ignored` preserved).
- [ ] **Step 4: Self-Review** — re-read issue #61's 7 ACs vs `git diff --stat origin/main`; AC→task table; placeholder scan (no TODO/unimplemented!/panic! in non-test code); type/name consistency. **In the AC table, mark AC6 explicitly as "typed-mapping satisfied (`SelectionOutcome::NoEligibleAllCooldown` vs `NoEligibleBlocked{NoSelectionReason}`); the actual Workpad pending/blocked WRITE is #62/#64 — flagged in D9/Framing 1, not a silent cut" (MINOR-5)** so the holistic gate reviewer does not read AC6 as fully closed. Report the table + any gap.
- [ ] **Step 5: Clean tree** — `git status --porcelain` empty (after committing the e2e); re-run Setup recipe; confirm cumulative + `1 ignored`; confirm `grep -rn 'version, 5' crates/` empty; Phase-2a/#59/#60 freeze still empty.
- [ ] **Step 6: Commit the e2e**

```bash
git add scripts/test/slice61_e2e.sh
git commit -m "Issue 61: slice61_e2e — offline selector/policy/audit smoke + Phase-2a/#59/#60 non-regression"
```

**STOP after Step 6. Do NOT git push / gh pr create — the controller runs the final holistic review then opens the PR (45–60 controller-gated convention).**

---

## Execution-discovered plan defect

(Executors append any defect found while implementing — symptom, root cause, the plan correction, the plan==code-sync commit. The #45–#60 convention. Note especially: the `closed_enum!` macro is copied from token_classifier.rs (no serde) — verify it compiles; the EIGHT schema-version assertions in Task 4 — `grep -rn 'version, 5'` MUST end empty; the `AccountSnapshot` struct-literal set in Task 6 — `rg 'AccountSnapshot \{' crates/`; clippy `-D warnings` + the CI `shellcheck` gate (#60 D5) BOTH run before the PR; the workflow→selector `AccountPolicy` cycle avoidance (selector owns the pure type; workflow owns the serde type + `.into()`).)

---

## Locked-decision notes for review (for the adversarial plan reviewer)

1. **D5 — deterministic tiebreak via `std::collections::hash_map::DefaultHasher`** over `(tiebreak_seed, account_id)`. Reviewer: confirm `DefaultHasher` is deterministic ACROSS runs/processes for the SAME input within a fixed Rust std (it is stable for a given std version but NOT guaranteed cross-version) — acceptable for #61's "deterministic under test" (fixed toolchain) or require an explicit stable hash (e.g. fnv-style inline, no dep)? The plan defaults to `DefaultHasher`; flag if a hand-rolled stable hash is safer for reproducibility.
2. **D3/D6 — `AccountPolicy` lives in `account_selector.rs` (pure); `workflow.rs` owns a serde `WorkflowAccountPolicy` + `.into()`** to avoid a workflow→selector dependency direction problem. Reviewer: confirm this split (vs serde-deriving the selector type directly) and that no cycle results (`account_selector` is leaf; `workflow` may depend on `account_selector`).
3. **D6 — raw-account-id-in-policy enforcement is `is_credential_like` + a shape rule** (no live config cross-check — that's #62). Reviewer: confirm the conservative rule satisfies AC2 for #61.
4. **D7 — `accounts.last_selected_at` via `ALTER TABLE accounts ADD COLUMN`** (the #47-v3 precedent) vs a separate `account_selection_state` table. Reviewer: confirm the additive-ALTER choice (the #59 D4 chose new-tables-no-ALTER for the audit tables, but that was new tables; one nullable col on an existing table is the #47-v3 pattern). Confirm `sync_accounts`' INSERT/UPDATE column lists genuinely need no change (the col defaults NULL).
5. **D7 — EIGHT schema-version assertions.** Reviewer: independently `grep -rn 'version, 5\|version == 5\|v5 (Phase 2b' crates/` and confirm the enumerated set is exactly complete (a missed one = red CI), and that re-pointing the #59/#60 migration tests' version literals to 6 (keeping their table-existence asserts) is right.
6. **D9 — `NoEligibleAllCooldown` vs `NoEligibleBlocked` mapping** is returned typed; #61 does NOT write the Workpad. Reviewer: confirm #61 must not write a Workpad/ReasonCode for the no-eligible case (that's #62/#64).
7. **D5 — diversity partition requires different account AND group AND provider.** Reviewer: confirm "AND" (strict) vs "any of" — the issue says "prefer a different account/group/provider … not a default hard requirement"; the plan uses strict-different-then-fallback (best-effort). Confirm acceptable.
