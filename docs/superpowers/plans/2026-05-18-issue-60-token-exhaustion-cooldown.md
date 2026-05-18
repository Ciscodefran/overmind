# Issue 60 — Phase 2b / Slice 2: Token exhaustion classifier and cooldown history Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a provider-neutral, PURE token-exhaustion *classifier* (structured-parse → provider reset/retry hint → conservative fallback patterns → explicit ambiguous / non-exhaustion) and an append-preserving *cooldown history* (migration v5 + lazy eligibility + manual clear + sanitized summaries + restricted raw-evidence reference), so Overmind can later temporarily exclude exhausted accounts WITHOUT misclassifying ordinary failures — and WITHOUT changing any Phase-2a contract or any #59 account/lease/sync contract.

**Architecture:** Three strictly-additive seams, mirroring #59's proven split. (1) A NEW pure leaf module `crates/master/src/token_classifier.rs` (NO I/O) owns the provider-neutral classifier, its closed-enum vocabulary, and the pure `resolve_cooldown_until` reset-hint-precedence/sanity-clamp logic. (2) `crates/master/src/state.rs` gains migration **v5** (one new `account_cooldowns` table) appended to `MIGRATIONS`, plus additive `StateStore` cooldown methods (`record_cooldown`, `active_cooldown_for` [LAZY eligibility, no sweeper], `clear_cooldown`, read helpers) reusing the #59 pooled-transaction pattern. (3) `crates/master/src/config.rs` gains an optional `token_cooldown:` policy section (`#[serde(default)]`, the #59 `accounts` precedent incl. the companion struct-literal lesson). The only edit to #59's `accounts.rs` is the additive `AuditEventKind::{CooldownStarted,CooldownCleared}` variants (closed-set grows 6→8). Raw provider evidence is written ONLY to a restricted master-side artifact referenced by `raw_evidence_ref`; operator-visible summaries reuse #59's `accounts::sanitize_detail`/`is_credential_like` chokepoints. Classifier results are a SEPARATE vocabulary — NEVER a Workpad `ReasonCode` and NEVER a new `WorkpadState`. NOTHING is wired into the live Execute failure path or dispatch in #60 (that is #62/#63/#64) and NOTHING renders to GitHub.

**Tech Stack:** Rust 2021, tokio (`spawn_blocking` for blocking rusqlite — the #59 state.rs pattern), `serde`/`serde_yml` (the `TokenCooldownConfig` section mirrors #59 `accounts`: `#[serde(default)]`), `rusqlite` via the existing private `StateStore { pool: Arc<Mutex<Connection>> }` (migration **v5** appended; `conn.transaction()` the #59 pooled pattern), `anyhow::Result`, `uuid` (cooldown_id/event_id — already a workspace dep), the #59 `crate::accounts::{sanitize_detail, is_credential_like, AuditActorKind, AuditEventKind}`. **No new workspace dependency.** The slice e2e is offline + deterministic + fixture-driven (no live provider calls — AC2).

**Issue:** [#60 — Phase 2b / Slice 2: Token exhaustion classifier and cooldown history](https://github.com/Ciscodefran/overmind/issues/60) (Parent: #41; Blocked-by #59 (merged) — builds on #59's accounts.rs/migration-v4/audit-events/sanitize chokepoints and preserves them byte-for-byte). Type AFK — Phase 2b slice. **Closes #60.**

**Domain language:** [`CONTEXT.md`](../../../CONTEXT.md) — new terms added in Task 1: "Token Exhaustion Classifier", "Classification", "Cooldown Record", "Cooldown Eligibility", "Cooldown Policy", "Restricted Raw Evidence" (+ relationships + the classifier-≠-ReasonCode invariant).

---

## HITL-significant decisions (read before implementing)

Controller-locked decisions D1–D10, restated verbatim-faithfully — the contract the adversarial reviewer checks against. Any divergence found during execution is recorded in "Execution-discovered plan defect", not silently changed. Concerns are flagged in "Locked-decision notes for review", NOT silently re-decided. The executor reads THIS section.

### D1 — Module placement: classifier in NEW pure `token_classifier.rs`, cooldown DB in `state.rs`, policy in `config.rs`

Mirrors the #59 D1 split. **NEW `crates/master/src/token_classifier.rs`** is a PURE leaf (NO I/O, no sqlite, no tokio): the provider-neutral classifier, its closed enums, `ClassifierInput`/`Classification`/`ResetHint`/`CooldownPolicy`, and the pure `resolve_cooldown_until`. `pub mod token_classifier;` is added to `crates/master/src/lib.rs` at the content-anchored alphabetical site **between `pub mod submit;` and `pub mod tracer;`** (`token_classifier` sorts after `submit`, before `tracer`; anchor by content, NOT line number). The cooldown DURABLE ops (`record_cooldown`/`active_cooldown_for`/`clear_cooldown`/read helpers + migration v5) are `StateStore` methods in `state.rs` (need the private pool/transaction). The cooldown POLICY is a config section in `config.rs`. `token_classifier.rs` depends on `crate::accounts::{sanitize_detail,is_credential_like}` only (one-way; accounts.rs stays leaf and is byte-unchanged except the D3 additive enum variants). No cycle.

### D2 — Provider-neutral classifier (AC1, AC2)

The pure entry point:

```rust
pub fn classify_token_exhaustion(input: &ClassifierInput) -> Classification
```

`ClassifierInput` (provider-neutral; assembled by the CALLER — #60 builds+fixture-tests it; wiring it into the live Execute failure path is #63):

```rust
pub struct ClassifierInput {
    pub provider: String,                       // "claude" / "codex" / "gemini" / …
    pub structured_code: Option<String>,        // a provider error code if the runner surfaced one
    pub http_status: Option<u16>,               // e.g. 429
    pub retry_after_seconds: Option<u64>,       // Retry-After header / provider hint
    pub reset_at_rfc3339: Option<String>,       // explicit reset timestamp hint
    pub headers: Vec<(String, String)>,         // already lowercased keys
    pub stdout_tail: String,                    // bounded tail (caller truncates)
    pub stderr_tail: String,                    // bounded tail (caller truncates)
    pub nonzero_exit: bool,
}
```

`Classification` is a closed enum (the SEPARATE classifier vocabulary — D9 NEVER a `ReasonCode`):

```rust
pub enum Classification {
    ExhaustedParsed  { reason: ClassifierReason, confidence: Confidence, source: ClassificationSource, reset_hint: Option<ResetHint> },
    ExhaustedFallback{ reason: ClassifierReason, confidence: Confidence, source: ClassificationSource },
    AmbiguousProviderFailure { reason: ClassifierReason, source: ClassificationSource },
    NotExhaustion    { cause: NonExhaustionCause },
}
```

Order of evaluation (parse-first, fallback-second, ambiguous-hold): (1) a recognized **non-exhaustion** signal (D4) → `NotExhaustion`; (2) a recognized **structured** exhaustion signal (provider code / `http_status==429`+rate-limit header / explicit reset/retry hint) → `ExhaustedParsed` (with `reset_hint` if a reset/retry hint is present); (3) else a **conservative fallback** stdout/stderr pattern (a small, documented, high-precision allowlist of exhaustion phrases) → `ExhaustedFallback`; (4) else, if the failure looks provider-side but unrecognized → `AmbiguousProviderFailure`; (5) else `NotExhaustion{ Other }`. ONLY `ExhaustedParsed`/`ExhaustedFallback` may later create an automatic cooldown; `AmbiguousProviderFailure` is the operator-review hold (NO automatic cooldown); `NotExhaustion` never cools down. Classifier results are SEPARATE from operator-visible Workpad reason codes (D9) — #60 introduces NO new `ReasonCode`/`WorkpadState`.

### D3 — Closed enums (AC1) + the additive `AuditEventKind` variants

In `token_classifier.rs`, each `#[derive(Debug,Clone,Copy,PartialEq,Eq)]` + `#[serde(rename_all="snake_case")]` with `as_str`/total `parse`/`pub const ALL` + an `ALL.len()` pin test (the #59 idiom):

- `ClassifierReason` (closed): `RateLimited`, `QuotaExhausted`, `CreditExhausted`, `ConcurrencyLimited`, `ProviderUnavailable`, `Unknown`.
- `Confidence` (closed): `High`, `Medium`, `Low`.
- `ClassificationSource` (closed): `StructuredCode`, `HttpStatus`, `Header`, `ResetHint`, `FallbackPattern`, `None`.
- `NonExhaustionCause` (closed, the AC3 set): `TestFailure`, `CompileFailure`, `GithubApiFailure`, `RunnerFailure`, `MissingAuth`, `Timeout`, `MalformedResponse`, `ModelUnavailable`, `Other`.

In `crates/master/src/accounts.rs` the ONLY change is appending two variants to the EXISTING closed `AuditEventKind`: `CooldownStarted`, `CooldownCleared` (+ their `ALL` entries + `as_str` arms `cooldown_started`/`cooldown_cleared`); the `accounts_tests` pin updates `AuditEventKind::ALL.len()` 6→8. NO other accounts.rs change (the #59 enums/validators/sync/lease API are byte-unchanged).

### D4 — Known non-exhaustion causes never auto-cooldown (AC3)

The classifier MUST map each of the 8 named causes to `NotExhaustion{cause}` (NEVER `Exhausted*`), via high-precision signals: `TestFailure` (test-runner failure markers), `CompileFailure` (compiler error markers), `GithubApiFailure` (gh/GitHub API error markers), `RunnerFailure` (container/lane runner failure), `MissingAuth` (auth/credential-missing markers — distinct from quota), `Timeout` (deadline/timeout markers), `MalformedResponse` (JSON/parse errors of the agent artifact), `ModelUnavailable` (model-not-found/unavailable — distinct from quota). Conservatism rule (locked): when an exhaustion signal is NOT clearly present, prefer `AmbiguousProviderFailure` (operator review) over a false-positive `Exhausted*`; a false cooldown is worse than an operator review. AC3 is proven by a dedicated fixture set (Task 4) asserting each of the 8 → `NotExhaustion` and NO cooldown.

### D5 — Cooldown policy config + reset-hint precedence + sanity clamp (AC5)

New optional config section, `#[serde(default)] pub token_cooldown: TokenCooldownConfig` on `MasterConfig` (the #59 `accounts` serde-default precedent — INCLUDING the #59-D2 lesson that every existing in-tree `MasterConfig { … }` struct literal needs an additive `token_cooldown: Default::default(),`/explicit field; verify the set with `rg 'MasterConfig \{' crates/` at execution time):

```rust
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TokenCooldownConfig {
    #[serde(default = "default_cooldown_seconds")]      pub default_cooldown_seconds: u64,   // 7200 (2h, Brainstorming §7.4)
    #[serde(default = "default_min_cooldown_seconds")]  pub min_cooldown_seconds: u64,       // 60
    #[serde(default = "default_max_cooldown_seconds")]  pub max_cooldown_seconds: u64,       // 86400 (24h)
}
impl Default for TokenCooldownConfig { fn default() -> Self { Self { default_cooldown_seconds: 7200, min_cooldown_seconds: 60, max_cooldown_seconds: 86400 } } }
```

`config::validate` rejects `min > max`, `default < min`, `default > max`, any zero (a new `accounts::`-style branch — reuse the existing `to_err`; NO new `ConfigError` variant). The PURE precedence/clamp in `token_classifier.rs`:

```rust
pub fn resolve_cooldown_until(c: &Classification, policy: &CooldownPolicy, now_rfc3339: &str) -> Result<ResolvedCooldown, String>
// ResolvedCooldown { cooldown_until_rfc3339: String, clamp_evidence: Option<String> }
```

A provider **reset hint** (`reset_hint.retry_after_seconds` or `reset_hint.reset_at_rfc3339`) takes PRECEDENCE over `default_cooldown_seconds`, but the resulting duration is sanity-clamped to `[min,max]`; when clamping changes the hinted value, `clamp_evidence = Some("provider hint <raw> clamped to <clamped> by [min,max]")` (a sanitized one-liner via `accounts::sanitize_detail`) is recorded for the cooldown row's audit. No reset hint → `default_cooldown_seconds` (already within [min,max] by config validation). `CooldownPolicy` is the pure projection of `TokenCooldownConfig` (token_classifier.rs stays config-independent — D1 leaf; the caller projects `TokenCooldownConfig`→`CooldownPolicy`).

### D6 — Migration v5: append-preserving `account_cooldowns` (AC4)

Append exactly `(5, SQL)` to `MIGRATIONS` (do NOT renumber/alter v1–v4 or `jobs`/`accounts`/`account_leases`/`account_audit_events`/`stage_attempts`). `schema_version` 4→5. SQL:

```sql
CREATE TABLE account_cooldowns (
    cooldown_id         TEXT NOT NULL PRIMARY KEY,
    account_id          TEXT NOT NULL,
    account_alias       TEXT NOT NULL,
    account_group       TEXT NOT NULL,
    provider            TEXT NOT NULL,
    classifier_reason   TEXT NOT NULL,
    confidence          TEXT NOT NULL,
    source              TEXT NOT NULL,
    scope               TEXT NOT NULL,        -- always 'account_wide' in Phase 2b (metadata for future narrowing)
    stage_attempt_id    TEXT,                 -- affected attempt (nullable)
    cooldown_started_at TEXT NOT NULL,
    cooldown_until      TEXT NOT NULL,
    cleared_at          TEXT,
    cleared_by          TEXT,
    clear_reason        TEXT,
    raw_evidence_ref    TEXT,                 -- restricted master artifact id/path; NEVER raw evidence inline
    created_at          TEXT NOT NULL
);
CREATE INDEX account_cooldowns_account_active_idx ON account_cooldowns(account_id, cleared_at, cooldown_until);
```

No FK (append-preserving audit must survive account/job cleanup — the #59 D4 precedent). **Append-preserving** = a historical cooldown row's identity columns are never UPDATEd/DELETEd; manual clear only sets `cleared_at`/`cleared_by`/`clear_reason` on the active row. The FIVE+ existing schema-version assertions must bump 4→5. **They are (verify each by content at execution time — anchor on the assertion strings, NOT line numbers):** `crates/master/tests/heartbeat_db.rs` ×2 (`assert_eq!(version, 4 …)` + the `// v4 …` comments → `// v5 (Phase 2b cooldown history) added in Issue 60`); `crates/master/src/state.rs` v3_tests-style ×3 (`"fresh DB ends at v4"`, `"re-running migrations stays at v4"`, the bare `assert_eq!(version, 4);`); AND the #59-added `migration_v4_creates_phase2b_tables` test's `assert_eq!(version, 4, "fresh DB ends at v4 (Phase 2b)")` — that test asserts version on a FRESH DB which is now 5: change its version assertion to `5` (keep its v4-table existence checks; ADD the v5 table check in the new Task-6 `migration_v5_*` test) — so SIX assertions total bump 4→5. Run `grep -rn 'version, 4\|version == 4\|v4 (Phase 2b' crates/` after the bump → MUST be empty.

### D7 — Lazy cooldown eligibility, NO sweeper (design decision)

`StateStore::active_cooldown_for(&self, account_id: &str, now_rfc3339: &str) -> Result<Option<ActiveCooldown>>` computes eligibility LAZILY at query time: the most-recent row for `account_id` where `cleared_at IS NULL AND cooldown_until > ?now` (order by `cooldown_started_at DESC, rowid DESC LIMIT 1`). NO background sweeper/reaper/GC (Phase 2c — OUT). #60 only PROVIDES this query (+ tests it); dispatch *consuming* it to exclude an account is #62/#64 (OUT of #60). `ActiveCooldown` carries the sanitized display fields + `cooldown_until` + `raw_evidence_ref` (the ref, not the evidence).

### D8 — Restricted raw evidence; sanitized summaries (design decision, AC7)

Raw provider evidence (the stderr/stdout/headers that triggered a classification) is written ONLY to a restricted master-side artifact: a file `<restricted_evidence_dir>/cooldown-<cooldown_id>.txt`, where `<restricted_evidence_dir>` defaults to `<dir-of(database_url)>/restricted/` (created `0700`, files `0600`, the #59 state-DB `0640` defence-in-depth precedent). The cooldown row stores ONLY `raw_evidence_ref` (the relative artifact path/id) — NEVER the raw bytes, NEVER in Workpad/PR/stage-output/display columns. `token_classifier::sanitize_cooldown_summary(&ActiveCooldown) -> String` produces the operator-visible one-liner reusing `accounts::sanitize_detail`/`is_credential_like`: it shows sanitized `account_alias`/`account_group`, `classifier_reason`, `confidence`, `cooldown_until`, and the `raw_evidence_ref` ID — and OMITS raw errors, credential refs, billing, emails, and the raw internal `account_id`. #60 has no GitHub surface (that is #61/#64); the columns + summary are sanitized-from-day-1 and a test asserts a credential-like raw evidence string never appears in any display column/summary (only in the restricted file).

### D9 — Classifier results are SEPARATE from Workpad reason codes; no new ReasonCode/WorkpadState

The `Classification` vocabulary is a distinct type tree in `token_classifier.rs`. It is NEVER converted to a `crate::stage::ReasonCode` and NEVER a new `WorkpadState` (the closed 8-variant set + the 12+1 `ReasonCode` set are byte-UNCHANGED — the #46–#59 "no new ReasonCode" discipline). `AmbiguousProviderFailure` "enters pending/operator-review flow" means: a LATER consuming slice (#63/#64) maps it onto an EXISTING pending Workpad path; #60 only classifies + records, it does NOT write a Workpad/ReasonCode. The ONLY closed-set growth in #60 is `AuditEventKind` +2 (D3), which is an audit vocabulary, not a Workpad ReasonCode.

### D10 — Phase-2a + #59 freeze (roll-up)

`stage.rs`/`plan_gate.rs`/`pr_lifecycle.rs`/`dispatch_guard.rs`/`workpad.rs`/`claim.rs`/`lane.rs` and every Phase-2a type/enum/gate are byte-UNCHANGED (proven by `git diff --stat origin/main -- crates/master/src/{stage,plan_gate,pr_lifecycle,dispatch_guard,workpad,claim,lane}.rs` = empty). #59's `accounts.rs` is byte-UNCHANGED EXCEPT the additive `AuditEventKind::{CooldownStarted,CooldownCleared}` (+ALL +as_str + the pin 6→8). #59's migration v4 / `sync_accounts` / lease API / `AccountSnapshot` etc. are byte-UNCHANGED. The ONLY `state.rs` changes: the appended `(5,…)` `MIGRATIONS` entry, the SIX schema-version assertion bumps 4→5, and the NEW additive cooldown `StateStore` methods. The ONLY `config.rs` changes: the additive `TokenCooldownConfig` + `token_cooldown` field + `default_*` fns + the `validate()` branch + the companion `MasterConfig{}` struct-literal one-liners (#59-D2 lesson). NEW files: `token_classifier.rs`, the Task-4 fixtures, `scripts/test/slice60_e2e.sh`, the cooldown integration test, the cooldown CLI verb in `main.rs`. `schema_version` ends at **5**.

### HITL framings (stated explicitly, NOT silently re-decided)

**Framing 1 — classifier is substrate-only in #60.** AC1/AC2 build + fixture-test the classifier; #60 does NOT assemble `ClassifierInput` from the live Execute runner or wire `Classification`→cooldown→dispatch-exclusion. That assembly is #63 (execute handoff/reroute) and the dispatch exclusion is #62/#64 — exactly as #59's lease API was built+tested but not wired into dispatch. #60 ships: the pure classifier + the cooldown DB substrate + manual clear + the lazy-eligibility query + sanitized summaries. Flagged concern 1.

**Framing 2 — "restricted master artifact/state".** #60 defines the restricted-evidence directory convention (default `<db-dir>/restricted/`, 0700/0600) + a thin synchronous writer. Configurable override is a `token_cooldown` sub-field. True artifact retention/GC + multi-host restricted-state replication are Phase 2c. Flagged concern 2.

**Framing 3 — account-wide scope only.** Phase 2b cooldowns are account-wide; the `scope` column is always `account_wide` in #60 but `provider`/`classifier_reason`/`source` metadata is recorded so a future slice can narrow per-provider without a migration. #60 does NOT implement per-provider narrowing. Flagged concern 3.

### Non-goals / scope boundary (freeze)

- #60 does NOT wire the classifier into the live Execute failure path (#63) nor cooldown→dispatch exclusion (#62/#64).
- #60 does NOT implement a sweeper/reaper/GC (lazy eligibility only — Phase 2c owns any GC).
- #60 does NOT implement per-provider cooldown narrowing, the account selection policy (#61), the execute reroute (#63), or any GitHub-facing rendering (#61/#64).
- #60 introduces NO new `ReasonCode`/`WorkpadState`; the ONLY closed-set growth is `AuditEventKind` +2.
- #60 modifies NO Phase-2a type/gate and NO #59 account/lease/sync API except the additive `AuditEventKind` variants + the additive cooldown migration/methods/config.

This contract is frozen for the slice.

---

## File map

**Create:**
- `crates/master/src/token_classifier.rs` — PURE leaf: the closed enums (`ClassifierReason`/`Confidence`/`ClassificationSource`/`NonExhaustionCause`) with `as_str`/`parse`/`ALL`; `ClassifierInput`/`Classification`/`ResetHint`/`CooldownPolicy`/`ResolvedCooldown`/`ActiveCooldown`; the pure `classify_token_exhaustion` + `resolve_cooldown_until` + `sanitize_cooldown_summary`; `#[cfg(test)] mod token_classifier_tests` (exhaustive, no I/O).
- `crates/master/tests/cooldown_fixtures/` — realistic provider fixture inputs (text files: a structured-parse case, a fallback-pattern case, an ambiguous case, and one file per AC3 non-exhaustion cause) consumed by Task-4 tests; NO live calls.
- `crates/master/tests/cooldown_lifecycle.rs` — integration tests over a real temp `StateStore` (the #59 `tmp_url()` idiom): migration reaches v5; `record_cooldown` (insert + restricted-evidence file written + `CooldownStarted` audit); `active_cooldown_for` lazy eligibility (active / expired / cleared); `clear_cooldown` (idempotent + `CooldownCleared` audit); reset-hint precedence + clamp evidence; sanitized-summary + no-leak assertions.
- `scripts/test/slice60_e2e.sh` — opt-in (`OVERMIND_E2E=1`) offline deterministic Phase-2b smoke (the #59 slice idiom): drive the cooldown CLI verb(s) over a config with accounts; assert schema_version=5 + the `account_cooldowns` table; classifier fixture round-trips (parse-first/fallback/ambiguous-hold/non-exhaustion via `cargo test --test cooldown_*`); restricted evidence file exists + is `0600` + is NOT referenced inline; sanitized summary omits raw/cred/account_id; Phase-2a + #59 freeze diff empty; `[slice60_e2e] ALL OK`; self-skip.

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod token_classifier;` between `pub mod submit;` and `pub mod tracer;` (anchor by content).
- `crates/master/src/accounts.rs` — append ONLY `CooldownStarted`/`CooldownCleared` to `AuditEventKind` (+ `ALL` + `as_str` + the pin test 6→8). Nothing else.
- `crates/master/src/config.rs` — add `TokenCooldownConfig` + `default_cooldown_seconds`/`default_min_cooldown_seconds`/`default_max_cooldown_seconds` + `#[serde(default)] pub token_cooldown: TokenCooldownConfig` on `MasterConfig` + the `validate()` token-cooldown branch + the companion `MasterConfig{}` struct-literal one-liners (#59-D2 lesson — find them with `rg 'MasterConfig \{' crates/`). Existing config logic byte-UNCHANGED.
- `crates/master/src/state.rs` — append `(5, "<D6 SQL>")` to `MIGRATIONS`; add `record_cooldown`/`active_cooldown_for`/`clear_cooldown` + read helpers (`get_cooldown`/`count_account_audit_events` already exists from #59; reuse it) + the restricted-evidence writer; bump the SIX schema-version assertions 4→5. v1–v4 / `JobRow` / #59 methods byte-UNCHANGED.
- `crates/master/tests/heartbeat_db.rs` — bump the TWO `assert_eq!(version, 4 …)` → `5` + update the `// v4 …` comments. Nothing else.
- `crates/master/src/main.rs` — add a `CooldownClear` CLI subcommand variant + a SYNC `run_cooldown_clear` handler (mirror #59's `run_sync_accounts`: `enum Commands`, `Some(Commands::CooldownClear { account_id })`, own-runtime `tokio::runtime::Builder…block_on`, `ExitCode::from(2)` config errors, `overmind::protocol::now_rfc3339()`). Existing arms byte-UNCHANGED.
- `docs/examples/config.minimal.yaml` — one comment line noting `token_cooldown:` is an optional Phase-2b section (do NOT add a block; keep minimal).
- `CONTEXT.md` — Task 1 domain terms + relationships + the classifier-≠-ReasonCode invariant.

**Regression net (must stay green):** `cargo test --workspace` (baseline captured in Setup — origin/main incl. the merged #45–#59; **502 passed, 1 ignored**). #60 adds NO Phase-2a/`#59` shape change and `ALTER`s no existing table. The ONLY existing-test edits are the SIX schema-version `4→5` bumps + the `AuditEventKind::ALL.len()` pin `6→8` (necessary — #60 migrates + grows the audit enum). The new `token_cooldown` field is serde-defaulted BUT (the #59-D2 lesson) every existing `MasterConfig { … }` struct literal needs the additive field — Task 5 fixes them and stages them. Every other suite re-runs UNCHANGED.

**Pooled-transaction pattern note:** identical to #59 — `let mut conn = pool.lock().expect("…"); let tx = conn.transaction()?; …; tx.commit()?;` inside `spawn_blocking` (now an established #59 in-tree precedent — `sync_accounts`/`acquire_stage_attempt_lease`/`release_lease`). Every "transaction" below means this form.

**Test-count recipe (inherited from #59):** rtk collapses `cargo test --workspace` to ONE `cargo test: N passed, M ignored` line; the per-suite awk-sum yields `0` under rtk — use the collapsed line. Recipe:

```
cargo test --workspace > /tmp/t60.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t60.txt | tail -1; grep '^test result:' /tmp/t60.txt | awk '{p+=$4;i+=$8} END{if(NR>0) print p" passed, "i" ignored"}'; }
```

All per-task cumulative counts are relative to the Setup-captured baseline (**502 passed, 1 ignored** — Setup confirms; the "1 ignored" is the pre-existing Docker self-skip, unchanged).

---

## Setup

- [ ] **Confirm the worktree + clean baseline**

We are in `/home/cisco/overmind/.claude/worktrees/issue-60-token-exhaustion-cooldown`, branched fresh from `origin/main` (includes merged #45–#59). Do **not** create a branch.

Run: `cargo test --workspace > /tmp/t60.txt 2>&1; { grep -oE 'cargo test: [0-9]+ passed, [0-9]+ ignored' /tmp/t60.txt | tail -1; }`
Expected: **502 passed, 1 ignored**. Record the exact number; if it differs use the observed as baseline and note it in the Execution-discovered section.

---

## Task 1: Domain language + scope freeze (CONTEXT.md)

Docs only. **Anchor by content.**

- [ ] **Step 1: Add the Phase 2b "Language" terms**

In `CONTEXT.md` `## Language` (after the last existing term, before `## Relationships`), add verbatim:

```markdown
**Token Exhaustion Classifier**:
The provider-neutral PURE function that maps a failed stage attempt's evidence (provider code/headers/reset hint, then conservative stdout/stderr patterns) to a **Classification**. It prefers structured parse, then a conservative fallback allowlist, then holds ambiguous provider failures for operator review. It NEVER decides a Workpad **Reason Code** and NEVER calls a provider.
_Avoid_: error parser, retry detector, provider shim

**Classification**:
The closed classifier outcome: `exhausted_parsed` / `exhausted_fallback` (the only two that may create an automatic **Cooldown Record**), `ambiguous_provider_failure` (operator-review hold — NO automatic cooldown), or `not_exhaustion` (a known ordinary failure — never cools down). It is a separate vocabulary from operator-visible **Reason Code**s.
_Avoid_: verdict, error kind, reason code

**Cooldown Record**:
An append-preserving `account_cooldowns` row: account_id + sanitized alias/group snapshots, provider, classifier reason/confidence/source, scope (`account_wide` in Phase 2b), affected `stage_attempt_id`, `cooldown_started_at`/`cooldown_until`, optional `cleared_at`/`cleared_by`, and a `raw_evidence_ref` to **Restricted Raw Evidence**. History is never deleted; manual clear only sets the clear columns + appends an **Account Audit Event**.
_Avoid_: cooldown flag, ban row, penalty

**Cooldown Eligibility**:
Computed LAZILY at query time — an account is cooling down iff its most-recent non-cleared **Cooldown Record** has `cooldown_until` in the future. There is NO sweeper. #60 only provides the query; dispatch consuming it is a later slice.
_Avoid_: cooldown sweep, expiry job, reaper

**Cooldown Policy**:
The operator-owned `token_cooldown:` config (default/min/max cooldown seconds). A provider reset hint takes precedence over the default but is sanity-clamped to [min,max] with recorded clamp evidence.
_Avoid_: backoff config, retry policy

**Restricted Raw Evidence**:
The raw provider stderr/stdout/headers that triggered a **Classification**, written ONLY to a restricted master-side artifact (`<db-dir>/restricted/cooldown-<id>.txt`, 0700/0600) and referenced by `raw_evidence_ref`. It is NEVER inlined into a **Cooldown Record** display column, the **Overmind Workpad**, a PR, or **Stage Output**. Operator-visible summaries are sanitized (no raw errors, credential refs, billing, emails, or raw internal account ids).
_Avoid_: error blob, raw log column, evidence text
```

- [ ] **Step 2: Add the Phase 2b "Relationships"**

Append to `## Relationships`:

```markdown
- The **Token Exhaustion Classifier** maps a failed stage attempt's evidence to a **Classification** preferring structured provider signals, then a conservative fallback allowlist, then an ambiguous-hold; only `exhausted_parsed`/`exhausted_fallback` may create an automatic **Cooldown Record**, `ambiguous_provider_failure` is an operator-review hold (no automatic cooldown), and the 8 known non-exhaustion causes never cool down. Classifier results are SEPARATE from operator-visible **Reason Code**s — #60 adds no new Reason Code or Workpad State.
- A **Cooldown Record** is append-preserving: history is never deleted; **Cooldown Eligibility** is computed lazily (no sweeper); a manual clear sets the clear columns and appends a `cooldown_cleared` **Account Audit Event** (start appends `cooldown_started`). A provider reset hint takes precedence over the **Cooldown Policy** default but is sanity-clamped to [min,max] with recorded clamp evidence.
- **Restricted Raw Evidence** never reaches GitHub-facing surfaces; the **Cooldown Record** stores only a `raw_evidence_ref`, and operator-visible cooldown summaries reuse the #59 sanitization chokepoints (`sanitize_detail`/`is_credential_like`) — no raw errors, credential refs, billing, emails, or raw internal account ids.
- #60 is strictly additive over Phase 2a and #59: the Workpad / **Stage Output** / **Plan Gate** / **PR Lifecycle** contracts and the #59 account/lease/sync API are byte-unchanged (the only #59 touch is the additive `cooldown_started`/`cooldown_cleared` **Audit Event Kind** variants). Wiring the classifier into the live Execute path and cooldown into dispatch are later slices.
```

- [ ] **Step 3: Commit**

```bash
git add CONTEXT.md
git commit -m "Issue 60: CONTEXT.md — Phase 2b token-exhaustion classifier + cooldown domain language"
```

(Docs only — do not run cargo test.)

---

## Task 2: `token_classifier` module skeleton + closed enums + `AuditEventKind` +2 + lib.rs decl

**TDD.**

**Files:** Create `crates/master/src/token_classifier.rs`; Modify `crates/master/src/lib.rs`, `crates/master/src/accounts.rs`.

- [ ] **Step 1: lib.rs module decl**

In `crates/master/src/lib.rs` add `pub mod token_classifier;` between `pub mod submit;` and `pub mod tracer;` (anchor by the `pub mod submit;`/`pub mod tracer;` lines).

- [ ] **Step 2: Append the two `AuditEventKind` variants (accounts.rs)**

In `crates/master/src/accounts.rs`, in the EXISTING `pub enum AuditEventKind { … }` add `CooldownStarted,` and `CooldownCleared,` after the last variant; add their `ALL` entries (`AuditEventKind::CooldownStarted, AuditEventKind::CooldownCleared`) and `as_str` arms (`AuditEventKind::CooldownStarted => "cooldown_started"`, `AuditEventKind::CooldownCleared => "cooldown_cleared"`). In `mod accounts_tests`, update the `audit_event_kind_closed_set_pinned` test's `assert_eq!(AuditEventKind::ALL.len(), 6);` → `8`. Nothing else in accounts.rs changes.

- [ ] **Step 3: Create `token_classifier.rs` with the four closed enums + failing pin tests**

Create `crates/master/src/token_classifier.rs`:

```rust
//! Phase 2b (#60) provider-neutral token-exhaustion classifier + the
//! pure cooldown-duration resolution.
//!
//! PURE leaf module: NO I/O, no sqlite, no tokio, no provider calls. It
//! depends only on `crate::accounts::{sanitize_detail, is_credential_like}`
//! for the sanitized operator summary. Classifier results are a SEPARATE
//! vocabulary from operator-visible Workpad `ReasonCode`s (#60 adds no
//! new ReasonCode / WorkpadState).

// No serde derive on these closed enums: #60 persists them via `as_str()`
// only (the authoritative wire vocabulary, e.g. `none`). A serde
// `rename_all="snake_case"` would make `NoneSource` serialize as
// `"none_source"`, silently diverging from `as_str()=="none"` (MINOR-1).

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

closed_enum!(ClassifierReason {
    RateLimited => "rate_limited",
    QuotaExhausted => "quota_exhausted",
    CreditExhausted => "credit_exhausted",
    ConcurrencyLimited => "concurrency_limited",
    ProviderUnavailable => "provider_unavailable",
    Unknown => "unknown",
});

closed_enum!(Confidence {
    High => "high",
    Medium => "medium",
    Low => "low",
});

closed_enum!(ClassificationSource {
    StructuredCode => "structured_code",
    HttpStatus => "http_status",
    Header => "header",
    ResetHint => "reset_hint",
    FallbackPattern => "fallback_pattern",
    NoneSource => "none",
});

closed_enum!(NonExhaustionCause {
    TestFailure => "test_failure",
    CompileFailure => "compile_failure",
    GithubApiFailure => "github_api_failure",
    RunnerFailure => "runner_failure",
    MissingAuth => "missing_auth",
    Timeout => "timeout",
    MalformedResponse => "malformed_response",
    ModelUnavailable => "model_unavailable",
    Other => "other",
});

#[cfg(test)]
mod token_classifier_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(ClassifierReason::ALL.len(), 6);
        assert_eq!(Confidence::ALL.len(), 3);
        assert_eq!(ClassificationSource::ALL.len(), 6);
        assert_eq!(NonExhaustionCause::ALL.len(), 9);
        for r in ClassifierReason::ALL { assert_eq!(ClassifierReason::parse(r.as_str()), Some(*r)); }
        for c in Confidence::ALL { assert_eq!(Confidence::parse(c.as_str()), Some(*c)); }
        for s in ClassificationSource::ALL { assert_eq!(ClassificationSource::parse(s.as_str()), Some(*s)); }
        for n in NonExhaustionCause::ALL { assert_eq!(NonExhaustionCause::parse(n.as_str()), Some(*n)); }
        assert_eq!(ClassifierReason::parse("nope"), None);
    }
}
```

(Note: `NoneSource => "none"` — the Rust variant cannot be `None`; the wire string is `"none"`.)

- [ ] **Step 4: Run the new tests + the updated accounts pin**

Run: `cargo test -p overmind --lib token_classifier_tests 2>&1 | tail -8 && cargo test -p overmind --lib accounts_tests::audit_event_kind_closed_set_pinned 2>&1 | tail -5`
Expected: `closed_sets_pinned` PASS; `audit_event_kind_closed_set_pinned` PASS (now 8).

- [ ] **Step 5: Full workspace**

Run the Setup recipe. Expected: baseline 502 + 1 (`closed_sets_pinned`; the accounts pin test already counted) = **503 passed, 1 ignored**. Report the actual number.

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/token_classifier.rs crates/master/src/lib.rs crates/master/src/accounts.rs
git commit -m "Issue 60: token_classifier skeleton + closed enums; AuditEventKind +cooldown_started/cooldown_cleared"
```

---

## Task 3: Pure classifier + reset-hint/clamp resolution

**TDD.** **Files:** Modify `crates/master/src/token_classifier.rs`.

- [ ] **Step 1: Write the failing tests**

Append to `mod token_classifier_tests`:

```rust
    fn base(provider: &str) -> ClassifierInput {
        ClassifierInput {
            provider: provider.into(),
            structured_code: None,
            http_status: None,
            retry_after_seconds: None,
            reset_at_rfc3339: None,
            headers: vec![],
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            nonzero_exit: true,
        }
    }

    #[test]
    fn parse_first_structured_rate_limit() {
        let mut i = base("claude");
        i.http_status = Some(429);
        i.headers = vec![("retry-after".into(), "120".into())];
        i.retry_after_seconds = Some(120);
        match classify_token_exhaustion(&i) {
            Classification::ExhaustedParsed { reason, source, reset_hint, .. } => {
                assert_eq!(reason, ClassifierReason::RateLimited);
                assert!(matches!(source, ClassificationSource::HttpStatus | ClassificationSource::Header | ClassificationSource::ResetHint));
                assert!(reset_hint.is_some());
            }
            other => panic!("expected ExhaustedParsed, got {other:?}"),
        }
    }

    #[test]
    fn fallback_second_when_no_structured_signal() {
        let mut i = base("codex");
        i.stderr_tail = "Error: you have exceeded your current quota, please check your plan".into();
        match classify_token_exhaustion(&i) {
            Classification::ExhaustedFallback { reason, source, .. } => {
                assert_eq!(source, ClassificationSource::FallbackPattern);
                assert_eq!(reason, ClassifierReason::QuotaExhausted);
            }
            other => panic!("expected ExhaustedFallback, got {other:?}"),
        }
    }

    #[test]
    fn ambiguous_hold_for_unrecognized_provider_failure() {
        let mut i = base("gemini");
        i.stderr_tail = "the model returned an unexpected internal error xyz".into();
        assert!(matches!(
            classify_token_exhaustion(&i),
            Classification::AmbiguousProviderFailure { .. }
        ));
    }

    #[test]
    fn known_non_exhaustion_causes_never_cooldown() {
        let cases = [
            ("test result: FAILED. 3 passed; 1 failed", NonExhaustionCause::TestFailure),
            ("error[E0382]: borrow of moved value", NonExhaustionCause::CompileFailure),
            ("gh: API rate limit? no — GraphQL: Could not resolve to a Repository", NonExhaustionCause::GithubApiFailure),
            ("docker: Error response from daemon: OCI runtime create failed", NonExhaustionCause::RunnerFailure),
            ("error: missing ANTHROPIC_API_KEY / not logged in", NonExhaustionCause::MissingAuth),
            ("operation timed out after 600 seconds", NonExhaustionCause::Timeout),
            ("unexpected end of JSON input while parsing stage output", NonExhaustionCause::MalformedResponse),
            ("model `claude-x-not-real` is unavailable or does not exist", NonExhaustionCause::ModelUnavailable),
        ];
        for (txt, want) in cases {
            let mut i = base("claude");
            i.stderr_tail = txt.into();
            match classify_token_exhaustion(&i) {
                Classification::NotExhaustion { cause } => assert_eq!(cause, want, "txt={txt:?}"),
                other => panic!("txt={txt:?} expected NotExhaustion({want:?}), got {other:?}"),
            }
        }
    }

    #[test]
    fn resolve_cooldown_reset_hint_precedence_and_clamp() {
        let policy = CooldownPolicy { default_seconds: 7200, min_seconds: 60, max_seconds: 86400 };
        // no hint -> default
        let c = Classification::ExhaustedFallback { reason: ClassifierReason::QuotaExhausted, confidence: Confidence::Medium, source: ClassificationSource::FallbackPattern };
        let r = resolve_cooldown_until(&c, &policy, "2026-05-18T00:00:00Z").unwrap();
        assert_eq!(r.cooldown_until_rfc3339, "2026-05-18T02:00:00.000Z");
        assert!(r.clamp_evidence.is_none());
        // hint below min -> clamped up, evidence recorded WITH CONTENT
        // (MAJOR-1: must NOT be "[redacted]").
        let c2 = Classification::ExhaustedParsed { reason: ClassifierReason::RateLimited, confidence: Confidence::High, source: ClassificationSource::ResetHint, reset_hint: Some(ResetHint { retry_after_seconds: Some(5), reset_at_rfc3339: None }) };
        let r2 = resolve_cooldown_until(&c2, &policy, "2026-05-18T00:00:00Z").unwrap();
        assert_eq!(r2.cooldown_until_rfc3339, "2026-05-18T00:01:00.000Z"); // clamped to min 60s
        let e2 = r2.clamp_evidence.as_deref().expect("clamp evidence");
        assert_ne!(e2, "[redacted]", "clamp evidence must carry content");
        assert!(e2.contains("clamped to 60s"), "evidence={e2:?}");
        assert!(e2.contains("retry_after 5s"), "evidence={e2:?}");
        // hint above max -> clamped down
        let c3 = Classification::ExhaustedParsed { reason: ClassifierReason::QuotaExhausted, confidence: Confidence::High, source: ClassificationSource::ResetHint, reset_hint: Some(ResetHint { retry_after_seconds: Some(999999), reset_at_rfc3339: None }) };
        let r3 = resolve_cooldown_until(&c3, &policy, "2026-05-18T00:00:00Z").unwrap();
        assert_eq!(r3.cooldown_until_rfc3339, "2026-05-19T00:00:00.000Z"); // clamped to max 86400s
        let e3 = r3.clamp_evidence.as_deref().expect("clamp evidence");
        assert_ne!(e3, "[redacted]");
        assert!(e3.contains("clamped to 86400s"), "evidence={e3:?}");
    }
```

- [ ] **Step 2: Run — verify it fails (types/fns undefined).**

Run: `cargo test -p overmind --lib token_classifier_tests 2>&1 | tail -8` → FAIL (cannot find `ClassifierInput`/`classify_token_exhaustion`/`resolve_cooldown_until`/`CooldownPolicy`/`ResetHint`).

- [ ] **Step 3: Implement the input/output structs + classifier + resolver**

Append to `crates/master/src/token_classifier.rs` (before `#[cfg(test)]`):

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifierInput {
    pub provider: String,
    pub structured_code: Option<String>,
    pub http_status: Option<u16>,
    pub retry_after_seconds: Option<u64>,
    pub reset_at_rfc3339: Option<String>,
    pub headers: Vec<(String, String)>,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub nonzero_exit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetHint {
    pub retry_after_seconds: Option<u64>,
    pub reset_at_rfc3339: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classification {
    ExhaustedParsed {
        reason: ClassifierReason,
        confidence: Confidence,
        source: ClassificationSource,
        reset_hint: Option<ResetHint>,
    },
    ExhaustedFallback {
        reason: ClassifierReason,
        confidence: Confidence,
        source: ClassificationSource,
    },
    AmbiguousProviderFailure {
        reason: ClassifierReason,
        source: ClassificationSource,
    },
    NotExhaustion {
        cause: NonExhaustionCause,
    },
}

impl Classification {
    /// Only these two may create an automatic cooldown (#60 design).
    pub fn may_auto_cooldown(&self) -> bool {
        matches!(
            self,
            Classification::ExhaustedParsed { .. } | Classification::ExhaustedFallback { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CooldownPolicy {
    pub default_seconds: u64,
    pub min_seconds: u64,
    pub max_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCooldown {
    pub cooldown_until_rfc3339: String,
    pub clamp_evidence: Option<String>,
}

// Conservative, high-precision fallback exhaustion phrases. Deliberately
// small — a miss becomes AmbiguousProviderFailure (operator review),
// never a false NotExhaustion or a false cooldown.
const EXHAUSTION_FALLBACK: &[(&str, ClassifierReason)] = &[
    ("exceeded your current quota", ClassifierReason::QuotaExhausted),
    ("quota exceeded", ClassifierReason::QuotaExhausted),
    ("insufficient credit", ClassifierReason::CreditExhausted),
    ("billing hard limit", ClassifierReason::CreditExhausted),
    ("rate limit exceeded", ClassifierReason::RateLimited),
    ("too many requests", ClassifierReason::RateLimited),
    ("overloaded_error", ClassifierReason::ProviderUnavailable),
];

// High-precision non-exhaustion markers (AC3). Checked FIRST so an
// ordinary failure is never mistaken for exhaustion.
const NON_EXHAUSTION: &[(&str, NonExhaustionCause)] = &[
    ("test result: failed", NonExhaustionCause::TestFailure),
    ("test failed", NonExhaustionCause::TestFailure),
    ("error[e", NonExhaustionCause::CompileFailure),
    ("could not compile", NonExhaustionCause::CompileFailure),
    ("could not resolve to a repository", NonExhaustionCause::GithubApiFailure),
    ("gh: ", NonExhaustionCause::GithubApiFailure),
    ("oci runtime create failed", NonExhaustionCause::RunnerFailure),
    ("error response from daemon", NonExhaustionCause::RunnerFailure),
    ("not logged in", NonExhaustionCause::MissingAuth),
    ("missing anthropic_api_key", NonExhaustionCause::MissingAuth),
    ("timed out", NonExhaustionCause::Timeout),
    ("deadline exceeded", NonExhaustionCause::Timeout),
    ("unexpected end of json", NonExhaustionCause::MalformedResponse),
    ("invalid json", NonExhaustionCause::MalformedResponse),
    ("is unavailable or does not exist", NonExhaustionCause::ModelUnavailable),
    ("model not found", NonExhaustionCause::ModelUnavailable),
];

fn hay(i: &ClassifierInput) -> String {
    format!("{}\n{}", i.stdout_tail, i.stderr_tail).to_ascii_lowercase()
}

fn reset_hint_of(i: &ClassifierInput) -> Option<ResetHint> {
    if i.retry_after_seconds.is_some() || i.reset_at_rfc3339.is_some() {
        Some(ResetHint {
            retry_after_seconds: i.retry_after_seconds,
            reset_at_rfc3339: i.reset_at_rfc3339.clone(),
        })
    } else {
        None
    }
}

pub fn classify_token_exhaustion(i: &ClassifierInput) -> Classification {
    let h = hay(i);
    // (1) known non-exhaustion FIRST (AC3) — never cooldown these.
    for (m, cause) in NON_EXHAUSTION {
        if h.contains(m) {
            return Classification::NotExhaustion { cause: *cause };
        }
    }
    // (2) structured exhaustion: provider code / 429 / rate-limit header
    //     / explicit reset hint -> ExhaustedParsed.
    let has_rl_header = i
        .headers
        .iter()
        .any(|(k, _)| k == "retry-after" || k == "x-ratelimit-remaining" || k == "ratelimit-reset");
    let structured = i.structured_code.as_deref().map(|c| {
        let cl = c.to_ascii_lowercase();
        if cl.contains("rate") { ClassifierReason::RateLimited }
        else if cl.contains("quota") { ClassifierReason::QuotaExhausted }
        else if cl.contains("credit") || cl.contains("billing") { ClassifierReason::CreditExhausted }
        else if cl.contains("overloaded") || cl.contains("unavailable") { ClassifierReason::ProviderUnavailable }
        else { ClassifierReason::Unknown }
    });
    if let Some(reason) = structured {
        if reason != ClassifierReason::Unknown {
            return Classification::ExhaustedParsed {
                reason,
                confidence: Confidence::High,
                source: ClassificationSource::StructuredCode,
                reset_hint: reset_hint_of(i),
            };
        }
    }
    if i.http_status == Some(429) || has_rl_header {
        return Classification::ExhaustedParsed {
            reason: ClassifierReason::RateLimited,
            confidence: Confidence::High,
            source: if i.http_status == Some(429) {
                ClassificationSource::HttpStatus
            } else {
                ClassificationSource::Header
            },
            reset_hint: reset_hint_of(i),
        };
    }
    if reset_hint_of(i).is_some() {
        return Classification::ExhaustedParsed {
            reason: ClassifierReason::RateLimited,
            confidence: Confidence::Medium,
            source: ClassificationSource::ResetHint,
            reset_hint: reset_hint_of(i),
        };
    }
    // (3) conservative fallback patterns -> ExhaustedFallback.
    for (m, reason) in EXHAUSTION_FALLBACK {
        if h.contains(m) {
            return Classification::ExhaustedFallback {
                reason: *reason,
                confidence: Confidence::Medium,
                source: ClassificationSource::FallbackPattern,
            };
        }
    }
    // (4) provider-side but unrecognized -> ambiguous hold (NO cooldown).
    if i.nonzero_exit {
        return Classification::AmbiguousProviderFailure {
            reason: ClassifierReason::Unknown,
            source: ClassificationSource::NoneSource,
        };
    }
    // (5) nothing failure-like -> not exhaustion.
    Classification::NotExhaustion {
        cause: NonExhaustionCause::Other,
    }
}

fn parse_rfc3339_to_epoch(s: &str) -> Option<i64> {
    // Minimal: rely on chrono (already a workspace dep via protocol.rs).
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp())
}

fn epoch_to_rfc3339(epoch: i64) -> String {
    // SecondsFormat::Millis to match `protocol::now_rfc3339()` and every
    // peer timestamp in the codebase, so a raw SQLite string compare of
    // `cooldown_until` vs `now` is byte-correct (MAJOR-2; the
    // `mark_stale` strftime precedent's intent, kept format-consistent).
    chrono::DateTime::<chrono::Utc>::from_timestamp(epoch, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

pub fn resolve_cooldown_until(
    c: &Classification,
    policy: &CooldownPolicy,
    now_rfc3339: &str,
) -> Result<ResolvedCooldown, String> {
    let now = parse_rfc3339_to_epoch(now_rfc3339)
        .ok_or_else(|| format!("bad now timestamp {now_rfc3339:?}"))?;
    let reset_hint = match c {
        Classification::ExhaustedParsed { reset_hint, .. } => reset_hint.clone(),
        _ => None,
    };
    let (hinted_secs, raw_desc): (Option<u64>, Option<String>) = match &reset_hint {
        Some(ResetHint { retry_after_seconds: Some(s), .. }) => {
            // NOTE: no '=' in this string — `accounts::is_credential_like`
            // flags any '=' and `sanitize_detail` would redact the whole
            // clamp evidence to "[redacted]" (MAJOR-1). Use a space.
            (Some(*s), Some(format!("retry_after {s}s")))
        }
        Some(ResetHint { reset_at_rfc3339: Some(ts), .. }) => {
            let secs = parse_rfc3339_to_epoch(ts)
                .map(|e| (e - now).max(0) as u64)
                .ok_or_else(|| format!("bad reset_at {ts:?}"))?;
            // `ts` is the only externally-influenced component. Sanitize
            // ONLY that token (short → the blob heuristic won't false-
            // positive; a real secret-shaped token → "[redacted]" for
            // that token only). The rest is master-authored.
            let safe_ts = crate::accounts::sanitize_detail(Some(ts))
                .unwrap_or_else(|| "[redacted]".to_string());
            (Some(secs), Some(format!("reset_at {safe_ts}")))
        }
        _ => (None, None),
    };
    let chosen = hinted_secs.unwrap_or(policy.default_seconds);
    let clamped = chosen.clamp(policy.min_seconds, policy.max_seconds);
    // The clamp evidence is MASTER-AUTHORED structured text built only
    // from a fixed phrase + integers + the already-sanitized `raw_desc`
    // — it cannot contain a credential. It is deliberately NOT re-run
    // through `sanitize_detail`: that sanitizer's >=32-char entropy-blob
    // rule (on the whitespace-collapsed value) would FALSELY redact this
    // long human sentence to "[redacted]", hollowing AC5's audit
    // evidence (the deeper MAJOR-1 root cause — sanitize_detail is for
    // short UNTRUSTED input, not master-composed structured strings).
    let clamp_evidence = if clamped != chosen {
        Some(format!(
            "provider hint {} ({}s) clamped to {}s by min {} max {}",
            raw_desc.as_deref().unwrap_or("none"),
            chosen,
            clamped,
            policy.min_seconds,
            policy.max_seconds
        ))
    } else {
        None
    };
    Ok(ResolvedCooldown {
        cooldown_until_rfc3339: epoch_to_rfc3339(now + clamped as i64),
        clamp_evidence,
    })
}
```

- [ ] **Step 4: Run — all `token_classifier_tests` pass.**

Run: `cargo test -p overmind --lib token_classifier_tests 2>&1 | tail -10`
Expected: all PASS (`closed_sets_pinned` + `parse_first_structured_rate_limit` + `fallback_second_when_no_structured_signal` + `ambiguous_hold_for_unrecognized_provider_failure` + `known_non_exhaustion_causes_never_cooldown` + `resolve_cooldown_reset_hint_precedence_and_clamp`). If `chrono::DateTime::from_timestamp` is unavailable in the pinned chrono, use `chrono::TimeZone`/`Utc.timestamp_opt` — anchor on however `crates/master/src/protocol.rs` already uses chrono and mirror it (do NOT add a chrono dependency; it is already transitively available — verify with `grep -rn 'use chrono' crates/master/src`).

- [ ] **Step 5: Full workspace** — Setup recipe. Expected: baseline + the new test fns (≈ **503 + 5 = 508 passed, 1 ignored**; recount precisely & report actual).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/token_classifier.rs
git commit -m "Issue 60: token_classifier — pure classify_token_exhaustion (parse-first/fallback/ambiguous/non-exhaustion) + resolve_cooldown_until clamp"
```

---

## Task 4: Realistic provider fixture set (AC2, AC3)

Prove parse-first / fallback-second / ambiguous-hold / the 8 non-exhaustion causes from realistic fixture files, no live calls. **TDD.**

**Files:** Create `crates/master/tests/cooldown_fixtures/*.txt`; Create `crates/master/tests/classifier_fixtures.rs`.

- [ ] **Step 1: Create the fixture files**

Create `crates/master/tests/cooldown_fixtures/` with realistic provider-output text files (verbatim content the executor copies):

- `claude_429_ratelimit.txt`:
```
{"type":"error","error":{"type":"rate_limit_error","message":"Number of requests has exceeded your rate limit"}}
HTTP/2 429
retry-after: 90
```
- `codex_quota_fallback.txt`:
```
Error: You exceeded your current quota, please check your plan and billing details.
```
- `gemini_ambiguous.txt`:
```
The model returned an unexpected internal error (reference id 7f3a). Please try again later.
```
- `non_exhaustion_test_failure.txt`:
```
test result: FAILED. 12 passed; 1 failed; 0 ignored
```
- `non_exhaustion_compile_failure.txt`:
```
error[E0382]: borrow of moved value: `x`
error: could not compile `overmind` due to previous error
```
- `non_exhaustion_github_api.txt`:
```
gh: Could not resolve to a Repository with the name 'x/y'.
```
- `non_exhaustion_runner_failure.txt`:
```
docker: Error response from daemon: OCI runtime create failed.
```
- `non_exhaustion_missing_auth.txt`:
```
error: not logged in. Run `claude login` (missing ANTHROPIC_API_KEY).
```
- `non_exhaustion_timeout.txt`:
```
operation timed out after 600 seconds (deadline exceeded)
```
- `non_exhaustion_malformed.txt`:
```
unexpected end of JSON input while parsing stage output
```
- `non_exhaustion_model_unavailable.txt`:
```
model `claude-not-real` is unavailable or does not exist
```

- [ ] **Step 2: Write the fixture-driven test**

Create `crates/master/tests/classifier_fixtures.rs`:

```rust
//! Issue 60 (AC2/AC3) — realistic provider fixtures prove parse-first,
//! fallback-second, ambiguous-hold, and the 8 non-exhaustion causes,
//! with NO live provider calls.

use overmind::token_classifier::{
    classify_token_exhaustion, Classification, ClassifierInput, NonExhaustionCause,
};

fn fixture(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cooldown_fixtures")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {p:?}: {e}"))
}

fn input_from(provider: &str, body: &str) -> ClassifierInput {
    // Derive a realistic structured signal only when the fixture itself
    // carries one (the 429 fixture). Everything else is pure text.
    let http_status = if body.contains("429") { Some(429) } else { None };
    let retry_after = body
        .lines()
        .find_map(|l| l.strip_prefix("retry-after: ").map(|v| v.trim().parse().ok()))
        .flatten();
    ClassifierInput {
        provider: provider.into(),
        structured_code: None,
        http_status,
        retry_after_seconds: retry_after,
        reset_at_rfc3339: None,
        headers: match retry_after {
            Some(v) => vec![("retry-after".into(), v.to_string())],
            None => vec![],
        },
        stdout_tail: String::new(),
        stderr_tail: body.into(),
        nonzero_exit: true,
    }
}

#[test]
fn parse_first_claude_429() {
    let c = classify_token_exhaustion(&input_from("claude", &fixture("claude_429_ratelimit.txt")));
    assert!(matches!(c, Classification::ExhaustedParsed { .. }), "got {c:?}");
}

#[test]
fn fallback_second_codex_quota() {
    let c = classify_token_exhaustion(&input_from("codex", &fixture("codex_quota_fallback.txt")));
    assert!(matches!(c, Classification::ExhaustedFallback { .. }), "got {c:?}");
}

#[test]
fn ambiguous_hold_gemini() {
    let c = classify_token_exhaustion(&input_from("gemini", &fixture("gemini_ambiguous.txt")));
    assert!(matches!(c, Classification::AmbiguousProviderFailure { .. }), "got {c:?}");
}

#[test]
fn the_eight_non_exhaustion_causes_never_cooldown() {
    let cases = [
        ("non_exhaustion_test_failure.txt", NonExhaustionCause::TestFailure),
        ("non_exhaustion_compile_failure.txt", NonExhaustionCause::CompileFailure),
        ("non_exhaustion_github_api.txt", NonExhaustionCause::GithubApiFailure),
        ("non_exhaustion_runner_failure.txt", NonExhaustionCause::RunnerFailure),
        ("non_exhaustion_missing_auth.txt", NonExhaustionCause::MissingAuth),
        ("non_exhaustion_timeout.txt", NonExhaustionCause::Timeout),
        ("non_exhaustion_malformed.txt", NonExhaustionCause::MalformedResponse),
        ("non_exhaustion_model_unavailable.txt", NonExhaustionCause::ModelUnavailable),
    ];
    for (f, want) in cases {
        let c = classify_token_exhaustion(&input_from("claude", &fixture(f)));
        match c {
            Classification::NotExhaustion { cause } => {
                assert_eq!(cause, want, "fixture {f}");
                assert!(!Classification::NotExhaustion { cause }.may_auto_cooldown());
            }
            other => panic!("fixture {f}: expected NotExhaustion({want:?}), got {other:?}"),
        }
    }
}
```

- [ ] **Step 3: Run — all 4 fixture tests pass.**

Run: `cargo test -p overmind --test classifier_fixtures 2>&1 | tail -8`
Expected: 4 PASS. If a fixture text does not trigger the intended branch, FIX the classifier pattern allowlist in `token_classifier.rs` (the realistic fixture is authoritative — adjust `EXHAUSTION_FALLBACK`/`NON_EXHAUSTION` minimally and re-run; record any such adjustment in the Execution-discovered section since it changes Task-3 code).

- [ ] **Step 4: Full workspace** — Setup recipe. Expected: previous + 4 = report actual.

- [ ] **Step 5: Commit**

```bash
git add crates/master/tests/cooldown_fixtures crates/master/tests/classifier_fixtures.rs
git commit -m "Issue 60: realistic provider fixtures — parse-first/fallback-second/ambiguous-hold + 8 non-exhaustion causes (no live calls)"
```

---

## Task 5: `TokenCooldownConfig` + `validate()` + companion struct-literals

**TDD.** **Files:** Modify `crates/master/src/config.rs` (+ the companion `MasterConfig{}` literals), `docs/examples/config.minimal.yaml`.

- [ ] **Step 1: Failing tests** — in `config.rs` `mod tests` add:

```rust
    #[test]
    fn token_cooldown_defaults_when_absent() {
        let yaml = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n";
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, yaml).unwrap();
        let cfg = super::load_from_path(&p).expect("loads without token_cooldown");
        assert_eq!(cfg.token_cooldown.default_cooldown_seconds, 7200);
        assert_eq!(cfg.token_cooldown.min_cooldown_seconds, 60);
        assert_eq!(cfg.token_cooldown.max_cooldown_seconds, 86400);
    }

    #[test]
    fn token_cooldown_invalid_rejected() {
        let bad = "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite:///tmp/s.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\ntoken_cooldown:\n  default_cooldown_seconds: 30\n  min_cooldown_seconds: 60\n  max_cooldown_seconds: 86400\n";
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, bad).unwrap();
        assert!(super::load_from_path(&p).is_err(), "default<min must be rejected");
    }
```

- [ ] **Step 2: Run — fails (no `token_cooldown`).**

- [ ] **Step 3: Add `TokenCooldownConfig` + field + defaults** (verbatim from D5) after `AccountEntry`/its defaults in `config.rs`; add `#[serde(default)] pub token_cooldown: TokenCooldownConfig` on `MasterConfig` after the `accounts` field.

- [ ] **Step 4: Add the `validate()` branch** — insert the inner `{ … }` block BETWEEN the `}` that closes the #59 accounts block and the existing final `Ok(())` of `validate()`; do NOT duplicate the trailing `Ok(())`/`}` (the block below ends with the function's existing `Ok(())\n}` shown only for placement context — keep exactly ONE `Ok(())` and ONE closing `}`):

```rust
    {
        let tc = &cfg.token_cooldown;
        if tc.min_cooldown_seconds == 0 || tc.default_cooldown_seconds == 0 || tc.max_cooldown_seconds == 0 {
            return Err(to_err("token_cooldown.* seconds must be > 0".to_string()));
        }
        if tc.min_cooldown_seconds > tc.max_cooldown_seconds {
            return Err(to_err(format!(
                "token_cooldown.min_cooldown_seconds ({}) > max_cooldown_seconds ({})",
                tc.min_cooldown_seconds, tc.max_cooldown_seconds
            )));
        }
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

- [ ] **Step 5: Companion struct-literals** — `rg 'MasterConfig \{' crates/` and add `token_cooldown: Default::default(),` to every in-tree `MasterConfig { … }` struct literal that does not use `..` (the #59-D2 set was `nfs.rs`/`submit.rs`/`tracer.rs`/`tests/tracer.rs`/`tests/verify.rs` — re-verify; the set may differ now that #59 added `accounts`). `TokenCooldownConfig: Default` exists (D5), so `Default::default()` works.

- [ ] **Step 6: minimal.yaml** — add one comment line noting `token_cooldown:` is an optional Phase-2b section (no block).

- [ ] **Step 7: Run** `cargo test -p overmind --lib config::tests 2>&1 | tail` (new + existing pass) then the full workspace recipe (report actual; expect previous + 2).

- [ ] **Step 8: Commit**

```bash
git add crates/master/src/config.rs docs/examples/config.minimal.yaml <the companion files from Step 5>
git commit -m "Issue 60: config — TokenCooldownConfig (default/min/max) + validate() + companion MasterConfig literals"
```

---

## Task 6: Migration v5 — `account_cooldowns`

**TDD.** **Files:** Modify `crates/master/src/state.rs`, `crates/master/tests/heartbeat_db.rs`.

- [ ] **Step 1: Failing migration test** — in `state.rs` test module add `migration_v5_creates_cooldown_table`:

```rust
    #[test]
    fn migration_v5_creates_cooldown_table() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        super::run_migrations(&mut conn).unwrap();
        let v: i64 = conn.query_row("SELECT COALESCE(MAX(version),0) FROM schema_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 5, "fresh DB ends at v5 (Phase 2b cooldown)");
        let n: i64 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name='account_cooldowns'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        // v4 tables still present (additive).
        for t in ["accounts","stage_attempts","account_leases","account_audit_events"] {
            let m: i64 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1", [t], |r| r.get(0)).unwrap();
            assert_eq!(m, 1, "table {t} still present");
        }
    }
```

- [ ] **Step 2: Run — fails (v==4).**

- [ ] **Step 3: Append the `(5, …)` migration** (verbatim D6 SQL) after the v4 tuple in `MIGRATIONS` (anchor: the `account_audit_events_account_idx` index line + the array close `];`).

- [ ] **Step 4: Bump the SIX schema-version assertions 4→5** (anchor by content): `heartbeat_db.rs` ×2 (+ comment → `// v5 (Phase 2b cooldown history) added in Issue 60`); `state.rs` v3_tests-style ×3 (`"fresh DB ends at v4"`→`v5`, `"re-running migrations stays at v4"`→`v5`, bare `assert_eq!(version, 4);`→`5`); the #59 `migration_v4_creates_phase2b_tables` test's `assert_eq!(version, 4, "fresh DB ends at v4 (Phase 2b)")` → `assert_eq!(version, 5, "fresh DB ends at v5 (Phase 2b cooldown)")` (KEEP its v4-table existence asserts — they are still true; the version on a fresh DB is now 5). After: `grep -rn 'version, 4\|version == 4\|v4 (Phase 2b' crates/` MUST be empty.

- [ ] **Step 5: Run** the migration tests + `heartbeat_db` → pass; then full workspace recipe (report actual; previous + 1 new test).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/heartbeat_db.rs
git commit -m "Issue 60: state — migration v5 (account_cooldowns); schema_version 4->5"
```

---

## Task 7: Cooldown DB ops + restricted evidence + sanitized summary

**TDD via `crates/master/tests/cooldown_lifecycle.rs`.** **Files:** Modify `crates/master/src/state.rs`, `crates/master/src/token_classifier.rs` (the `ActiveCooldown` + `sanitize_cooldown_summary`); Create `crates/master/tests/cooldown_lifecycle.rs`.

- [ ] **Step 1: Add `ActiveCooldown` + `sanitize_cooldown_summary` to `token_classifier.rs`**

```rust
/// A lazily-resolved active cooldown (read view; sanitized fields only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCooldown {
    pub cooldown_id: String,
    pub account_id: String,        // internal — NEVER rendered to operator
    pub account_alias: String,     // sanitized display snapshot
    pub account_group: String,     // sanitized display snapshot
    pub provider: String,
    pub classifier_reason: String,
    pub confidence: String,
    pub cooldown_until: String,
    pub raw_evidence_ref: Option<String>,
}

/// Operator-visible one-liner: alias/group/reason/confidence/until +
/// the restricted-evidence REF id only. Omits raw errors, credential
/// refs, billing, emails, and the raw internal account_id (D8/AC7).
pub fn sanitize_cooldown_summary(a: &ActiveCooldown) -> String {
    let alias = crate::accounts::sanitize_detail(Some(&a.account_alias)).unwrap_or_else(|| "[redacted]".into());
    let group = crate::accounts::sanitize_detail(Some(&a.account_group)).unwrap_or_else(|| "[redacted]".into());
    format!(
        "account {alias} (group {group}) cooling down: {} ({}) until {} [evidence:{}]",
        a.classifier_reason,
        a.confidence,
        a.cooldown_until,
        a.raw_evidence_ref.as_deref().unwrap_or("none")
    )
}
```

- [ ] **Step 2: Write the failing integration tests** (`cooldown_lifecycle.rs`) covering: `record_cooldown` inserts a row + writes a restricted evidence file (0600) + appends a `cooldown_started` audit event + the row stores only `raw_evidence_ref` (a credential-like raw evidence string does NOT appear in any cooldown column or in `sanitize_cooldown_summary`); `active_cooldown_for` returns the row while `cooldown_until>now` & not cleared, `None` once expired, `None` once cleared; `clear_cooldown` sets clear cols + appends `cooldown_cleared` audit + is idempotent (`NoActiveCooldown` second call); the reset-hint clamp evidence is persisted.

(Full test code: mirror the #59 `lease_lifecycle.rs` shape — `tmp_url()`, a synced account via `sync_accounts`, then exercise the cooldown methods; assert via the read helpers + `sanitize_cooldown_summary`. The executor writes the assertions to match the Step-3 method signatures exactly.)

- [ ] **Step 3: Implement the `StateStore` cooldown methods + restricted-evidence writer** (in `state.rs`, one pooled transaction each, the #59 pattern):

- `pub async fn record_cooldown(&self, rec: &token_classifier::CooldownRecordInput, raw_evidence: Option<&str>, now: &str) -> Result<String>` — resolve the restricted dir (`<dir-of(self.path)>/restricted/`, create 0700), if `raw_evidence` is `Some` write `cooldown-<uuid>.txt` (0600) and set `raw_evidence_ref` to the relative name, INSERT the `account_cooldowns` row (alias/group snapshot copied from the `accounts` row by `account_id`; classifier_reason/confidence/source/scope `account_wide`; cooldown_started_at/until; `clamp_evidence`-derived `clear_reason`-style note via `sanitize_detail` is NOT stored in a display col — store the clamp note only inside the restricted file or a sanitized `audit` detail), append a `cooldown_started` `account_audit_events` row (sanitized detail, `AuditActorKind::Master`), commit, return `cooldown_id`. (`CooldownRecordInput` is a small struct in `token_classifier.rs`: account_id, provider, classifier_reason/confidence/source `&str` (from the enums' `as_str()`), stage_attempt_id Option, cooldown_started_at, cooldown_until, clamp_evidence Option.)
- `pub async fn active_cooldown_for(&self, account_id: &str, now: &str) -> Result<Option<token_classifier::ActiveCooldown>>` — the D7 lazy query (`cleared_at IS NULL AND cooldown_until > ?now`, latest).
- `pub async fn clear_cooldown(&self, account_id: &str, cleared_by: accounts::AuditActorKind, now: &str, reason: Option<&str>) -> Result<CooldownClearOutcome>` — one tx: if an active (`cleared_at IS NULL AND cooldown_until > now`) row exists set `cleared_at`/`cleared_by`/`clear_reason=sanitize_detail(reason)` + append `cooldown_cleared` audit + commit → `Cleared`; else `NoActiveCooldown` (idempotent, no dup audit). `CooldownClearOutcome` closed enum in `token_classifier.rs`.
- a `get_cooldown(&self, cooldown_id)` read helper for assertions.

The restricted dir/file perms use the #59 `#[cfg(unix)] PermissionsExt` precedent (0700 dir, 0600 file). NEVER write `raw_evidence` into any `account_cooldowns` column or audit detail — only the file; the row gets the ref.

- [ ] **Step 4: Run** the cooldown integration tests → pass; then full workspace recipe (report actual).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/state.rs crates/master/src/token_classifier.rs crates/master/tests/cooldown_lifecycle.rs
git commit -m "Issue 60: state — record_cooldown/active_cooldown_for/clear_cooldown + restricted evidence + sanitized summary"
```

---

## Task 8: `cooldown-clear` CLI verb + Phase-2a/#59 compatibility assertion

**TDD.** **Files:** Modify `crates/master/src/main.rs`, `crates/master/tests/cli.rs`, `crates/master/tests/cooldown_lifecycle.rs`.

- [ ] **Step 1: Failing CLI test** (`cli.rs`, the #59 `Command::new(bin())` idiom): a `cooldown-clear --account <id>` invocation over a config + a pre-seeded cooldown prints a sanitized `cleared`/`no active cooldown` line and exits 0; reuse the file's `bin()`.
- [ ] **Step 2: AC8 compat test** (`cooldown_lifecycle.rs`): a NO-`token_cooldown` config still loads + migrates to v5 + the #59 lease/sync APIs still behave (a `find_job_by_issue(99999_i64)`==None guard — note the signature is `find_job_by_issue(&self, issue_number: i64)`, pass an `i64` literal — + a `sync_accounts(&[], AuditActorKind::Master, now)` no-op).
- [ ] **Step 3: Run — CLI fails (no subcommand); compat passes (guard).**
- [ ] **Step 4: Add `CooldownClear { account_id }` to `enum Commands` + `Some(Commands::CooldownClear { account_id }) => run_cooldown_clear(&cli.config, &account_id)` + the SYNC `run_cooldown_clear` handler** (mirror #59 `run_sync_accounts` exactly: config `load_from_path`→`ExitCode::from(2)` on error; own `tokio::runtime::Builder…block_on`; `StateStore::open`; call `clear_cooldown(account_id, AuditActorKind::Operator, &overmind::protocol::now_rfc3339(), None)`; print the sanitized outcome; `ExitCode::SUCCESS`/`from(1)`). `use std::io::{self, Write};` already in scope.
- [ ] **Step 5: Run** CLI + compat tests → pass.
- [ ] **Step 6: Phase-2a + #59 freeze** — `git diff --stat origin/main -- crates/master/src/stage.rs crates/master/src/plan_gate.rs crates/master/src/pr_lifecycle.rs crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs crates/master/src/claim.rs crates/master/src/lane.rs` → MUST be empty. Also `git diff origin/main -- crates/master/src/accounts.rs | grep -E '^\+' | grep -vE 'CooldownStarted|CooldownCleared|cooldown_started|cooldown_cleared|^\+\+\+|ALL.len\(\), 8'` → MUST be empty (the ONLY accounts.rs additions are the 2 audit variants + the pin bump).
- [ ] **Step 7: Run** `cargo fmt --all` then `cargo fmt --all -- --check` (clean) + `cargo clippy --workspace --all-targets -- -D warnings` (zero) + full workspace recipe (report actual).
- [ ] **Step 8: Commit**

```bash
git add crates/master/src/main.rs crates/master/tests/cli.rs crates/master/tests/cooldown_lifecycle.rs
git commit -m "Issue 60: cooldown-clear CLI verb + Phase-2a/#59 compatibility assertion"
```

---

## Task 9: Full slice e2e, gates, Self-Review, clean tree (PR controller-gated)

**Files:** Create `scripts/test/slice60_e2e.sh`.

- [ ] **Step 1: Create `scripts/test/slice60_e2e.sh`** — mirror the #59 `slice59_e2e.sh` header/skip/`ALL OK` idiom (OVERMIND_E2E=1 gate + self-skip; `mktemp -d`; build `overmind`; a config with one account + `sync-accounts`). Assert: (AC4) schema_version=5 + `account_cooldowns` table present; (AC2/AC3) `cargo test -p overmind --test classifier_fixtures` green (parse-first/fallback/ambiguous/8-non-exhaustion); (AC4/AC6) seed a cooldown via the cooldown integration test path, then `cooldown-clear --account <id>` prints a sanitized line + appends a `cooldown_cleared` audit; (AC7/D8) the restricted evidence file exists with mode `0600`, is under `<db-dir>/restricted/`, and its content does NOT appear in any `account_cooldowns` column nor in the CLI output (grep the DB + stdout for a credential-like marker → absent); (AC1) `cargo test -p overmind --test cooldown_lifecycle` green; AC8 a no-`token_cooldown` config still migrates to v5; Phase-2a + #59 freeze diffs empty; wall-clock guard; `[slice60_e2e] ALL OK`; self-skip without the env var. (The executor writes the exact bash mirroring slice59_e2e.sh structure; keep all asserts python3/sqlite3 like #59.)

- [ ] **Step 2:** `chmod +x` + `OVERMIND_E2E=1 bash scripts/test/slice60_e2e.sh` → `[slice60_e2e] ALL OK`; confirm self-skip.

- [ ] **Step 3: Gates** — `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` zero; **`shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh` exit 0 (CI runs this — D5: any new `sliceNN_e2e.sh` must be SC2015-clean; avoid `cd X && cmd … || true`, use `git -C`/`pipeline || true`)**; full workspace recipe (report actual count + the `1 ignored` preserved).

- [ ] **Step 4: Self-Review** — re-read issue #60's 7 ACs vs `git diff --stat origin/main`; map each AC→task; placeholder scan (no TODO/unimplemented!/panic! in non-test code); type/name consistency (the `token_classifier::`/`accounts::` names used in state.rs/main.rs match definitions). Report the AC→task table + any gap.

- [ ] **Step 5: Clean tree** — `git status --porcelain` empty; re-run the Setup recipe; confirm the cumulative count + `1 ignored` preserved; confirm `grep -rn 'version, 4' crates/` empty and `AuditEventKind::ALL.len(), 8` present.

- [ ] **Step 6: Commit the e2e**

```bash
git add scripts/test/slice60_e2e.sh
git commit -m "Issue 60: slice60_e2e — offline cooldown/classifier smoke + Phase-2a/#59 non-regression"
```

**STOP after Step 6. The controller runs the final holistic review then opens the PR (45–51 controller-gated convention).**

---

## Execution-discovered plan defect

### D1 (Task 4) — verbatim test code tripped clippy `unnecessary_unwrap` under `-D warnings`

**Symptom:** the plan's Task-4 Step-2 `input_from` used `if retry_after.is_some() { vec![(.., retry_after.unwrap()..)] } else { vec![] }`; `cargo clippy --workspace --all-targets -- -D warnings` (a D-level gate) rejected `retry_after.unwrap()` as `clippy::unnecessary_unwrap`.

**Root cause:** the plan authored an `is_some()`+`unwrap()` idiom; clippy requires the pattern-match form. (Same defect class as #59's clippy-vs-verbatim-plan defects.)

**Correction (plan==code synced):** Task-4 Step-2 `headers:` now uses `match retry_after { Some(v) => vec![(.., v.to_string())], None => vec![] }` — semantically identical, clippy-clean. No test semantics changed; Task 4 = **512 passed, 1 ignored**, fmt/clippy clean.

**Synced by:** implementer Task-4 commit `b01ea08` (code) + the plan-sync commit recorded alongside the Task-4 review.

### D2 (Task 7) — code-quality review found 4 defects in the implemented cooldown DB ops (commit `5b24e88`)

Task-7 Step-3 was descriptive (not a verbatim code block), so these are code fixes recorded here (no literal plan-block to re-sync; the design clarifications below are now the contract):

- **I-1 (must-fix, robustness):** `clear_cooldown`'s active-row SELECT decoded the nullable `stage_attempt_id` as `r.get::<_, String>(3).unwrap_or_default()` and discarded it (`_stage_attempt_id`) — `rusqlite get::<String>` on SQL NULL returns `Err`, so `unwrap_or_default()` masked decode errors as `""`. **Locked design clarification:** `clear_cooldown`'s active-row lookup SELECTs only `cooldown_id, account_alias, account_group` (the unused `stage_attempt_id` is dropped from the query); any nullable TEXT column elsewhere is decoded `Option<String>` (the #59 `latest_lease_audit_event`/`get_cooldown` precedent), never `get::<String>().unwrap_or_default()`.
- **M-1 (D9 security coverage):** the no-leak test only checked the `account_cooldowns` row + summary, not `account_audit_events.detail`. **Locked:** a small additive PUBLIC `StateStore::latest_audit_detail_for_account(account_id) -> Result<Option<String>>` (mirrors #59 `latest_lease_audit_event`) exists, and the Task-7 no-leak test asserts the seeded credential marker is absent from the latest audit detail too (D9 = "absent from ALL DB columns").
- **M-2 (clarity):** `clear_cooldown` double-`sanitize_detail`'d (sanitized `clear_reason` then sanitized again for the audit detail). **Locked:** the DB `clear_reason` column = `sanitize_detail(reason)` once; the audit `detail` = `sanitize_detail(original reason or "manual clear")` once — each sink sanitized exactly once from the original input.
- **M-4 (doc):** the restricted-evidence file is written BEFORE the DB tx; a one-line "orphan-safe (file unreferenced if tx rolls back — never the dangerous inverse)" comment is required at the `std::fs::write` site.
- **M-5 (declined):** `account_wide` bare literal — single use, plan locks the scope; a named const is deferred (not worth the churn; revisit if a 2nd scope INSERT appears).

**Verified post-fix:** clippy `-D warnings` zero; fmt clean; `cooldown_lifecycle` 7 pass (incl. strengthened no-leak); full workspace **522 passed, 1 ignored**; tree clean.

**Synced by:** implementer commits `c2678c5` (Task 7) + `5b24e88` (the I-1/M-1/M-2/M-4 fixes) + the plan-sync commit recorded alongside this review.

### D3 (Task 9) — `grep -vE` invert-filter exits 1 under `set -Eeuo pipefail`

**Symptom:** the slice60_e2e accounts.rs freeze check ends in `… | grep -vE '<allowed-additions>'`; when ALL lines are filtered (the expected pass case — only the allowed additive lines exist) `grep -v` exits 1, which `set -Eeuo pipefail` treats as fatal, aborting the e2e on success.

**Root cause:** `grep -v` exits 1 on "no lines selected"; under `pipefail` that aborts. (Plan Task-9 Step-1 is descriptive bash, not a verbatim block — this is a bash-idiom fix within the task, recorded for the audit trail.)

**Correction:** append `|| true` to that pipeline — empty output = zero unexpected additions = pass; assertion semantics identical. e2e tail `[slice60_e2e] ALL OK`; no plan logic changed.

**Synced by:** implementer Task-9 commit `353f081`.

### D4 (final holistic review) — I-1: clamp evidence re-redacted to `[redacted]` at the persistence sink (AC5 gap)

**Symptom:** the MAJOR-1 fix was correctly applied in `token_classifier::resolve_cooldown_until` (clamp evidence master-composed, NOT through `sanitize_detail`), but `state::record_cooldown` then re-wrapped the `cooldown_started` audit detail (which embeds the clamp evidence) in `accounts::sanitize_detail` — whose ≥32-char entropy-blob rule deterministically redacts a realistic clamp string to `"[redacted]"`. `rec.clamp_evidence` is persisted ONLY in that audit detail, so AC5's "sanity-clamped WITH audit evidence" was hollowed; the prior clamp test gave false confidence (only checked a separately-supplied `raw_evidence` arg).

**Root cause / locked design clarification:** there are TWO classes of audit text and they need different handling — **untrusted free-text** (operator `clear_cooldown` reason, anything non-master) → `accounts::sanitize_detail` (redaction is correct); **master-authored** text (closed-enum `as_str()` + the `resolve_cooldown_until` clamp string; NO raw provider evidence ever reaches an audit `detail` — raw evidence goes ONLY to the restricted 0600 file) → the new pure `token_classifier::bounded_master_detail(&str)` (control-strip + ≤256 truncate, NO entropy/credential redaction). `record_cooldown`'s `cooldown_started` detail uses `bounded_master_detail`; every other sink keeps `sanitize_detail`. accounts.rs stays frozen (the helper lives in the pure leaf `token_classifier.rs`).

**Correction (plan==code synced):** `bounded_master_detail` added to `token_classifier.rs`; `record_cooldown` uses it for the `cooldown_started` detail; regression test `clamp_evidence_audit_detail_survives_un_redacted` (records a genuinely-clamping cooldown via `resolve_cooldown_until`, reads back `latest_audit_detail_for_account`, asserts the detail contains `"clamped to"`, is `!= "[redacted]"`, and is still credential-marker-free) + the existing clamp test strengthened to read the persisted detail. M-1 (token_classifier.rs:5 doc dropped the unused `is_credential_like`) and N-1 (Millis-format caller-contract doc on `record_cooldown`/`active_cooldown_for`) also applied.

**Verified post-fix:** clippy `-D warnings` zero; fmt clean; `cooldown_lifecycle` 8 pass (incl. the new regression + the still-green D9 no-leak); e2e `[slice60_e2e] ALL OK`; full workspace **525 passed, 1 ignored**; tree clean.

**Synced by:** implementer commit `93887ef` + the plan-sync commit recorded alongside the final holistic review.

### D5 (post-PR CI) — CI shellcheck (`scripts/test/*.sh`) flagged SC2015 in slice60_e2e.sh; local Task-9 gates didn't run shellcheck

**Symptom:** PR #66 CI job `lint + cargo + cidr` failed in 13s at the `shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh` step: SC2015 (`A && B || C` is not if-then-else) on `slice60_e2e.sh:214` — the D3 `|| true` line had the form `$(cd "$ROOT" && git diff … | grep | grep || true)`, i.e. `cd && git … || true`.

**Root cause:** the plan's Task-9 gates were `cargo fmt`/`clippy`/`cargo test` only — CI ALSO runs `shellcheck` over `scripts/test/*.sh`, which the local per-task pipeline never executed. (#59's slice59_e2e.sh happened to be SC2015-clean; #60's D3 `cd && … || true` introduced it.)

**Correction:** rewrote the line as `$(git -C "$ROOT" diff … | grep | grep || true)` — using `git -C` instead of `cd "$ROOT" &&` makes it a pure `pipeline || true` (no `A && B || C`), SC2015-clean. Verified: the full CI command `shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh` exits 0; `OVERMIND_E2E=1 bash scripts/test/slice60_e2e.sh` still `[slice60_e2e] ALL OK`.

**Reusable lesson (for #61–#64):** Task-9's gate set MUST include `shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh` (exit 0) BEFORE the controller opens the PR — and any new `sliceNN_e2e.sh` must avoid `cd X && cmd … || true` (use `git -C`/`pipeline || true`). Future slice plans add a shellcheck step to Task 9 Step 3.

**Synced by:** the post-PR shellcheck-fix commit (slice60_e2e.sh + this plan entry).

### D6 (post-CI PR review — gemini, ACCEPTED & APPLIED per the /goal "개선" step)

**Finding (gemini-code-assist, high):** `record_cooldown` performed blocking FS I/O (`restricted_dir()` → `create_dir_all`+`set_permissions`, and `std::fs::write` of the evidence file) directly in the `async fn` body, OUTSIDE `spawn_blocking`, blocking the async executor thread.

**Evaluation:** genuine, behavior-identical, correctness/perf-correct, and aligns with the established codebase pattern (#59 runs all blocking rusqlite/FS in `spawn_blocking`). Per the [[issue-45-51-workflow]] "개선" lesson (apply genuine behavior-identical improvements post-CI; decline only out-of-scope), APPLIED.

**Correction:** the restricted-dir resolution + `create_dir_all`/`set_permissions(0700)` + `std::fs::write`/`set_permissions(0600)` moved INTO the existing `spawn_blocking` closure, still BEFORE `conn.transaction()` (orphan-safe ordering preserved within the blocking task — a tx rollback leaves at most an unreferenced file, never a dangling `raw_evidence_ref`). Restricted dir computed as pure non-blocking path math (`self.path.parent().join("restricted")`) before the closure; the now-dead `restricted_dir()` helper removed. Behavior byte-identical (same dir/perms/filename/ref/audit/return).

**Verified:** clippy `-D warnings` zero; fmt clean; `cooldown_lifecycle` 8 pass; shellcheck exit 0; e2e `[slice60_e2e] ALL OK`; full workspace **525 passed, 1 ignored** (unchanged — behavior-identical). Replied on PR #66.

**Synced by:** implementer commit `b2ea81d` + this plan-sync commit.

(Executors append any defect found while implementing — symptom, root cause, the plan correction, the plan==code-sync commit. The #45–#59 convention: when execution finds the plan wrong, FIX the committed plan and record it here; do not silently diverge. Note especially: the chrono API surface in Task 3 — anchor on `crates/master/src/protocol.rs`'s actual chrono usage; the companion `MasterConfig{}` struct-literal set in Task 5 — verify with `rg`, the #59 set may have shifted; the SIX schema-version assertions in Task 6 — `grep -rn 'version, 4'` must end empty.)

---

## Locked-decision notes for review (for the adversarial plan reviewer)

1. **D2/D4 — fallback/non-exhaustion allowlists are conservative heuristics**, not exhaustive. Deliberate: a miss → `AmbiguousProviderFailure` (operator review), never a false cooldown or false non-exhaustion. Reviewer: confirm the allowlist envelope + the "non-exhaustion checked FIRST" ordering is acceptable for #60 (a provider-specific adapter is arguably #63 territory).
2. **D5/D8 — chrono usage.** Task 3 uses `chrono` for RFC3339↔epoch (already a transitive dep via `protocol.rs`). Reviewer: confirm `chrono::DateTime::from_timestamp`/`parse_from_rfc3339` are available in the pinned chrono, else the executor mirrors `protocol.rs`'s exact API (recorded as a plan defect).
3. **D8 — restricted evidence dir** defaults to `<db-dir>/restricted/`. Reviewer: confirm this location + 0700/0600 (the #59 0640 precedent) is acceptable vs a configurable `token_cooldown.restricted_evidence_dir` (the plan keeps the default-only lock; a config field is a possible add).
4. **D6 — six schema-version assertions** (incl. the #59 `migration_v4` test). Reviewer: confirm the enumerated set is complete (a missed `==4` = red CI) and that re-pointing the #59 migration_v4 test's version assertion to 5 (keeping its table-existence checks) is the right call vs adding a parallel test.
5. **D9 — `AmbiguousProviderFailure` → pending/operator-review** is deferred to the consuming slice (#63/#64); #60 only classifies+records. Reviewer: confirm #60 must NOT write a Workpad/ReasonCode for it.
6. **D3 — `AuditEventKind` grows 6→8** (the only #59 accounts.rs change). Reviewer: confirm growing the #59 closed audit enum (vs a separate cooldown-audit enum) is the right call.
