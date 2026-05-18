# All-Cooldown Pending State + Final 2b Smoke (Issue 64) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Surface an all-accounts-cooling-down pending state on the Workpad (sanitized per-account summaries + earliest cooldown + `next_retry_at` + operator options) with a distinct blocked reason when no account is eligible for non-cooldown reasons, add minimal manual account operations (clear-cooldown already exists; add disable / enable / reset-health), and ship the final Phase-2b smoke proving account-aware parallelism + cooldown resilience while keeping the Phase-2a reviewable-PR contract byte-frozen.

**Architecture:** #64 is almost entirely WIRING of frozen primitives. The all-cooldown vs blocked decision is ALREADY made by the FROZEN #61 `account_selector::select_account` and surfaced by the FROZEN #62 `dispatch_once` as `DispatchAction::NoEligibleAccount{outcome:NoEligibleKind::AllCooldown|Blocked}`. We add three additive read-only state queries + one additive `set_account_enabled` write op (no v8 migration — `accounts.enabled` already exists; reset-health is a composite of clear-cooldown + enable), three manual CLI verbs mirroring `run_cooldown_clear` verbatim, and ONE new `pub async fn` orchestrator in `plan_gate.rs` that runs `dispatch_once` then post-processes any `NoEligibleAccount{AllCooldown}` action into a `WorkpadState::Pending` Workpad via the existing `pub(crate) write_master_pending_workpad`. **`dispatch.rs` stays byte-FROZEN — AC2 is pure WIRING + the pending transition `write_all_cooldown_pending` writes, NOT a dispatch edit.** The TRUE AC2 chain (verified against the real `dispatch.rs`/`dispatch_guard.rs`): Round-1 a freshly-(re)claimed `executing` all-cooldown job is `RejectActiveJob` + `!job_has_active_lease` → the Tier-A path (dispatch.rs:228-244) → its `select_account` returns `NoEligibleAllCooldown` ⇒ `NoEligibleKind::AllCooldown` (dispatch.rs:391-401), recorded as an `account_selections` row with `outcome_kind="all_cooldown"` (dispatch.rs:779-784). `write_all_cooldown_pending`'s `set_job_state(job,"pending",<stage>,now)` (its LOAD-BEARING transition) is what makes Round-2 map `pending` → `RejectWorkpadOccupied` (dispatch_guard.rs:97-99); the FROZEN `parked_all_cooldown && any_account_not_cooldown` gate (dispatch.rs:245-258 — `parked_all_cooldown` is that prior `outcome_kind=="all_cooldown"` selection re-read at dispatch.rs:648-655) then promotes it Tier-A so the FROZEN Tier-A-before-Tier-B ordered walk (dispatch.rs:295-307) resumes the older pending before a newer ready issue. #64 only surfaces `next_retry_at` into the Workpad and performs that pending transition; the exclude/re-evaluate/resume logic is entirely the FROZEN dispatch.

**Tech Stack:** Rust workspace (master crate), rusqlite linear migrations, tokio, gh CLI, bash e2e.

---

## Design decisions

- **D1 — NO v8 migration (reuse `accounts.enabled`, composite reset-health).** Schema MAX `schema_version` stays **7**. `set_account_enabled` is a pure `UPDATE accounts SET enabled=?, updated_at=?` + an `AccountUpdated` audit row on the existing v4 `accounts`/`account_audit_events` tables. "reset account health" maps to a composite `clear_cooldown` (existing) **then** `set_account_enabled(true)` because there is NO `auth_health` column and Phase-2b deliberately hardcodes `auth_health_ok=true` in the FROZEN `dispatch::plan_dispatch` (dispatch.rs:208) — adding an `auth_health` column would be a v8 migration AND would require touching the frozen `select_account`/`plan_dispatch` to consume it, which #64 must not do. Phase-2c adds the live auth probe. WHY: the substrate constraint "STRONGLY PREFER NO v8" + "Phase-2b hardcodes auth_health_ok=true; Phase-2c adds the live probe"; avoiding v8 also avoids the entire v7-literal assertion inventory bump (state.rs:2507/2545/2575/2698/2734/2766/2813, tests/cooldown_lifecycle.rs:530, tests/selection_lifecycle.rs:76/325/365, scripts/test/slice63_e2e.sh). No assertion in that inventory is touched by this plan.

- **D2 — all-cooldown is FREE-TEXT, NOT a closed-domain variant.** The Workpad `BlockedInfo.reason` is the literal string `"all_accounts_cooling_down"` (the #63 pattern: `write_master_pending_workpad(reason, …)` runs it through `token_classifier::bounded_master_detail`). NO new `stage::ReasonCode` / `workpad::WorkpadState` (use the existing `Pending`) / `accounts::AuditEventKind` / `accounts::AuditActorKind` / `dispatch`/`account_selector`/`token_classifier` enum variant. WHY: HARD invariant 2 + the spec ("`all_accounts_cooling_down` is FREE-TEXT `workpad::BlockedInfo.reason`, NOT a ReasonCode").

- **D3 — the all-cooldown → Workpad write lives in a NEW `pub async fn` in `plan_gate.rs`, NOT in frozen `dispatch.rs`.** `dispatch.rs` is BYTE-FROZEN and its `dispatch_once` will not call new code; `write_master_pending_workpad` is `pub(crate)` so a new caller must live in the `overmind` crate. We add `plan_gate::write_all_cooldown_pending(store, state, job, now)` (builds the D11 sanitized AGGREGATE `offending` + the ~194-char `human_action` from `state.list_active_cooldowns(now)` — alias/group via the FROZEN `accounts::sanitize_detail`, the same fields `token_classifier::sanitize_cooldown_summary` renders — + `state.earliest_active_cooldown_until(now)` = `next_retry_at` + `state.list_disabled_snapshot_count()`, all capped ≤ the FROZEN 256, then calls the EXISTING `write_master_pending_workpad` + `set_job_state(job,"pending",job.stage,now)`) and a `pub async fn dispatch_once_with_pending(cfg,state,source,store,now)` orchestrator that calls the FROZEN `dispatch::dispatch_once`, then for each returned `DispatchAction::NoEligibleAccount{outcome:NoEligibleKind::AllCooldown,..}` looks up the job and calls `write_all_cooldown_pending`. This mirrors `run_execute_issue_with_handoff` wrapping `run_execute_via_container` (plan_gate.rs:2098). **The `set_job_state(job,"pending",job.stage,now)` transition inside `write_all_cooldown_pending` is LOAD-BEARING for AC2 (MAJOR-1):** it is the ONLY thing that flips the durable job out of `executing`; without it the next dispatch round still classifies the job `RejectActiveJob` (active state, dispatch_guard.rs:91-96) and it can never reach the `pending`→`RejectWorkpadOccupied`→`parked_all_cooldown` Tier-A resume path — the job would be stranded `executing` forever and AC2 would silently fail. `dispatch.rs` stays byte-FROZEN; AC2 is wiring + this transition, NOT a dispatch edit. WHY: spec's "Pick (a)" + the freeze list (dispatch.rs frozen) + the substrate recommendation.

- **D4 — AC3 (blocked-distinct) is REUSED from the FROZEN #61/#62, not re-implemented.** When every exclusion is `ActiveCooldown` the FROZEN `select_account` returns `NoEligibleAllCooldown` → `dispatch_once` emits `NoEligibleKind::AllCooldown`. When any exclusion is `Disabled`/`Removed`/`InvalidAuthHealth`/policy/capacity the FROZEN ladder returns `NoEligibleBlocked{reason}` → `dispatch_once` emits `NoEligibleKind::Blocked` with `no_selection_reason`. `dispatch_once_with_pending` writes the all-cooldown Workpad ONLY for `AllCooldown`; for `Blocked` it does NOT write an all-cooldown Workpad (it leaves the existing `dispatch_once` `account_selections` audit row with `outcome_kind="blocked"` + `no_selection_reason`, the distinct operator-review signal). WHY: HARD invariant 3 + spec AC3.

- **D5 — `next_retry_at` = earliest active `cooldown_until`.** `earliest_active_cooldown_until(now)` returns `MIN(cooldown_until)` over `account_cooldowns WHERE cleared_at IS NULL AND cooldown_until > now` (the v5 `account_cooldowns_account_active_idx` covers `(account_id, cleared_at, cooldown_until)`; the query filters `cleared_at`/`cooldown_until` so the index assists). It is the earliest moment a currently-excluded-only-by-cooldown account can become usable, exactly the spec's "`next_retry_at` = earliest relevant cooldown expiration". WHY: spec design decisions + the spec's recommended signatures.

- **D6 — disabled / auth-invalid shown as hard exclusions, separately from all-cooldown.** The all-cooldown Workpad's `offending` line is the D11 sanitized AGGREGATE: distinct-sorted alias/group sets over `list_active_cooldowns` (each via the FROZEN `accounts::sanitize_detail` — the SAME fields `sanitize_cooldown_summary` would render) + an aggregate `disabled=<n>` token from `list_disabled_snapshot_count()` (`SELECT count(*) FROM accounts WHERE enabled=0 AND tombstoned=0`) — never per-account-id, never auth detail. By D4 the all-cooldown Workpad is only written when the selector said `AllCooldown` (i.e. every exclusion was cooldown), so disabled accounts that existed are reported as a non-blocking informational count, satisfying "disabled/auth-invalid accounts shown separately as hard exclusions". WHY: spec design decisions + HARD invariant 1 (see D11 for the 256-cap-driven aggregate redesign).

- **D7 — manual CLI verb names: `account-disable` / `account-enable` / `account-reset-health` (kebab, mirroring the existing `cooldown-clear`).** Each is a clap `Commands` variant with a single `--account <ACCOUNT_ID>` arg and a `run_*` sync wrapper byte-mirroring `run_cooldown_clear` (config err → `ExitCode::from(2)`; runtime/StateStore err → `from(1)`; success → `SUCCESS`; `AuditActorKind::Operator`; `now_rfc3339()`). WHY: spec ("pick names consistent with existing kebab style; the existing is `cooldown-clear`") + the main.rs verb idiom.

- **D8 — manual-op audit detail carries sanitized reason + old/new state, via the FROZEN sanitizer chokepoints.** `set_account_enabled` writes an `AccountUpdated` audit row whose `detail` is `accounts::sanitize_detail(Some(&format!("operator set enabled {old}->{new}{reason_suffix}")))` where `reason_suffix` is `""` when `reason` is `None` (CLI passes `None`, matching `run_cooldown_clear`). The composed detail contains no `=`, no whitespace-collapsed credential shape, no `..`, so `sanitize_detail` returns it verbatim (bounded to 256). WHY: AC4 ("append audit events with closed actor kind, optional actor id, timestamp, old/new state, and sanitized reason") + HARD invariant 1 (untrusted free-text via `accounts::sanitize_detail`).

- **D9 — NO new struct field on any exhaustive-literal struct.** `set_account_enabled` returns a NEW closed enum `AccountEnableOutcome` defined LOCAL to `state.rs` (mirroring `CooldownClearOutcome`'s shape but local — not added to the frozen `accounts.rs`/`token_classifier.rs`); it is constructed only in `set_account_enabled`. No field is added to `JobRow`/`AccountSnapshot`/`MasterConfig`/`AccountFacts`/`SelectionAudit`/`WorkpadClaim` etc., so the recurring defect (a) (update ALL companion exhaustive literals) has zero call sites to fan out to here — but the Task steps still grep to PROVE it. WHY: recurring defect (a) (#59-D2/#63-D3 lesson) + HARD invariant 2 (new closed enums LOCAL to a new #64 surface are allowed).

- **D10 — the new state ops/queries get a NEW `state.rs` `impl StateStore` block + a NEW `v3_tests` sibling unit test set; `plan_gate.rs` gets new `pub` fns + a new `#[cfg(test)]` test set; main.rs gets additive clap variants + wrappers; one NEW integration test `all_cooldown_lifecycle.rs`; one NEW `scripts/test/slice64_e2e.sh`.** `state.rs` is a freeze-EXCEPTION (additive read-only + the one manual-op write). `dispatch.rs`, `account_selector.rs`, `token_classifier.rs`, `accounts.rs`, `workpad.rs`, `pr_lifecycle.rs`, `stage.rs`, `workflow.rs`, `dispatch_guard.rs`, `claim.rs`, `lane.rs`, `execute_handoff.rs` are BYTE-FROZEN. WHY: the freeze list + plan==code convention.

- **D11 — AC1's all-cooldown Workpad carries a sanitized AGGREGATE, NOT the full per-account summary join (CRIT-1/CRIT-2; the documented AC1 contract).** `write_master_pending_workpad` runs every `BlockedInfo` field through the FROZEN `token_classifier::bounded_master_detail` — a HARD `t.chars().take(256).collect()` 256-char cap (token_classifier.rs:427-435) that I CANNOT change and that does NOT collapse runs of spaces. A `summaries.join(" ; ")` of ~161-char `sanitize_cooldown_summary` lines + a prefix overflows 256 for the spec's OWN ≥2-account scenario, silently dropping account-B; a 344-char `human_action` truncated `account-enable`/`cooldown-clear` past the cap so Task-5 AC1 could never reach GREEN. Therefore `offending` is a CONCISE AGGREGATE — `stage=<job.stage> attempt=<attempt|none> cooling=<n> earliest_until=<earliest_cooldown_until> next_retry_at=<next_retry_at> disabled=<n> groups=<sorted,distinct,sanitized> aliases=<sorted,distinct,sanitized, cap+`(+<k> more)`>` — every alias/group sanitized via `accounts::sanitize_detail` (the SAME fields `sanitize_cooldown_summary` renders), the alias/group lists capped so the WHOLE line ≤256 with an explicit `(+<k> more)` overflow marker (NEVER a silent drop); and `human_action` is the ~194-char string (full string survives 256 unchanged; CRIT-1 arithmetic in Task 4 + Task 5). The FULL per-account `sanitize_cooldown_summary` detail remains durable in the DB (`account_cooldowns` rows + the `account_selections` selection-audit) + the restricted 0600 artifacts — the Workpad carries the sanitized AGGREGATE. For the spec's 2-account case (24-char timestamps + a `job-NN-att-1` attempt id) the line is exactly 189 chars — well under the FROZEN 256 — so BOTH aliases + BOTH groups survive with NO overflow marker (Task 5 regression `all_cooldown_keeps_both_aliases_for_two_accounts` proves it). WHY: the FROZEN 256-cap is non-negotiable; the content must fit while still satisfying AC1 ("sanitized alias/group cooldown summaries, earliest cooldown_until, next_retry_at, operator options") + HARD invariant 1 (no per-account-id; aggregate disabled count).

- **D12 — AC1's "current stage / stage attempt" is delivered via the `offending` free-text prefix, NOT the structured WorkpadClaim stage (MAJOR-2; honest #63 deferral).** The FROZEN #63 `write_master_pending_workpad` HARDCODES `WorkpadClaim.stage = "execute"` (plan_gate.rs:1484 — FROZEN, out of #64 scope) so the rendered STRUCTURED stage is always `execute` regardless of `job.stage`. AC1's "current stage" is therefore carried by the `stage=<job.stage>` token of the `offending` line; AC1's "stage attempt" is `attempt=<job.attempt_id>` when the job has a durable attempt, and honestly `attempt=none` when the job NEVER leased (a never-leased all-cooldown job has no stage_attempt — stated plainly, not silently cut). Task 5 proves this with a `stage="plan"` job asserting the post-bound `offending` contains `stage=plan` (so AC1's stage requirement is genuinely proven, not coincidentally green from an at-`execute` test job). The structured-claim-stage hardcode is the FROZEN #63 behaviour deferred to a future issue — an honest deferral documented here, NOT a silent scope cut. WHY: the #63 freeze + AC1 still requiring current-stage/stage-attempt evidence somewhere visible on the Workpad.

### Freeze-exception note

This plan intentionally + minimally modifies these files vs `origin/main`:

| File | Modification | Why minimal |
|---|---|---|
| `crates/master/src/state.rs` | ADD 3 read-only queries (`list_active_cooldowns`, `earliest_active_cooldown_until`, `list_disabled_snapshot_summaries`), ADD 1 write op (`set_account_enabled`) + a LOCAL `AccountEnableOutcome` enum, ADD `v3_tests` siblings. NO migration, NO ALTER, NO change to any existing fn/SQL/v7-literal assertion. | additive-only; freeze-proof greps prove no destructive change + v7 unchanged |
| `crates/master/src/plan_gate.rs` | ADD `write_all_cooldown_pending` (calls the existing `pub(crate) write_master_pending_workpad`), ADD `dispatch_once_with_pending` orchestrator, ADD `#[cfg(test)]` tests. NO change to `write_master_pending_workpad`/`reroute_or_pend`/gate fns/the 8 PR sections. | new `pub` fns only; existing fns byte-unchanged |
| `crates/master/src/main.rs` | ADD 3 clap `Commands` variants + 3 `run_*` wrappers + 3 `main()` match arms; OPTIONALLY route `dispatch-once` through `dispatch_once_with_pending` is **NOT done** (kept additive — see D3 note in Task 4). | mirrors `run_cooldown_clear` verbatim |
| `crates/master/tests/all_cooldown_lifecycle.rs` | NEW integration test (AC1-AC4/AC6). | new file |
| `crates/master/tests/cli.rs` | ADD 3 CLI-verb tests mirroring `cooldown_clear_*`. | additive test block |
| `scripts/test/slice64_e2e.sh` | NEW final Phase-2b smoke mirroring `slice63_e2e.sh`. | new file |

**BYTE-FROZEN vs origin/main (Task 6 freeze-proof asserts these `git diff` EMPTY):**
`crates/master/src/account_selector.rs`, `token_classifier.rs`, `accounts.rs`, `dispatch.rs`, `execute_handoff.rs`, `workflow.rs`, `stage.rs`, `pr_lifecycle.rs`, `workpad.rs`, `dispatch_guard.rs`, `claim.rs`, `lane.rs`.

## File Structure

| File | Responsibility |
|---|---|
| `crates/master/src/state.rs` | (freeze-exception, additive) `list_active_cooldowns(now)->Result<Vec<ActiveCooldown>>`, `earliest_active_cooldown_until(now)->Result<Option<String>>`, `list_disabled_snapshot_count()->Result<i64>` aggregate count, `set_account_enabled(account_id,enabled,actor,now,reason)->Result<AccountEnableOutcome>`, LOCAL `AccountEnableOutcome` enum, unit tests in `mod v3_tests`. |
| `crates/master/src/plan_gate.rs` | (freeze-exception, additive) `write_all_cooldown_pending(store,state,job,now)` + `dispatch_once_with_pending(cfg,state,source,store,now)` orchestrator + `#[cfg(test)]` tests. |
| `crates/master/src/main.rs` | (freeze-exception, additive) `AccountDisable`/`AccountEnable`/`AccountResetHealth` clap variants + `run_account_disable`/`run_account_enable`/`run_account_reset_health` + `main()` arms. |
| `crates/master/tests/all_cooldown_lifecycle.rs` | NEW integration test: ≥2 accounts all-cooled → pending Workpad with `next_retry_at`+sanitized summaries (AC1); blocked-distinct via disabled account (AC3); manual ops audit (AC4); no-leak asserts (AC6). |
| `crates/master/tests/cli.rs` | ADD `account_disable_*`/`account_enable_*`/`account_reset_health_*` CLI tests (AC4). |
| `scripts/test/slice64_e2e.sh` | NEW final Phase-2b smoke + ALL gates + freeze-proof + Phase-2a/2b non-regression (AC5/AC7). |

---

## Task 1: NEW read-only cooldown/exclusion queries in `state.rs`

**Files:**
- Modify `crates/master/src/state.rs` — ADD an `impl StateStore` block AFTER the existing `active_cooldown_for` method (currently ends at state.rs:1758, before `clear_cooldown` at :1765); ADD unit tests inside the existing `#[cfg(test)] mod v3_tests` (begins state.rs:2468–2469) AFTER the last existing test (file ends ~state.rs:3026).

- [ ] **Step 1 — write the failing unit tests.** Inside `mod v3_tests` (after the last existing `#[tokio::test]`/`#[test]`, before the closing `}` of the module), add:

```rust
    #[tokio::test]
    async fn list_active_cooldowns_and_earliest_until() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(
                &[
                    crate::accounts::AccountSnapshotInput {
                        account_id: "acct-a".to_string(),
                        alias: "Alpha".to_string(),
                        group: "team-a".to_string(),
                        provider: "claude".to_string(),
                        credential_ref: "env:A".to_string(),
                        enabled: true,
                        weight: 1,
                        max_concurrent_leases: 2,
                    },
                    crate::accounts::AccountSnapshotInput {
                        account_id: "acct-b".to_string(),
                        alias: "Bravo".to_string(),
                        group: "team-b".to_string(),
                        provider: "claude".to_string(),
                        credential_ref: "env:B".to_string(),
                        enabled: true,
                        weight: 1,
                        max_concurrent_leases: 2,
                    },
                ],
                crate::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        // acct-a expires earlier than acct-b; an already-cleared row is excluded.
        store
            .record_cooldown(
                &crate::token_classifier::CooldownRecordInput {
                    account_id: "acct-a".to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: "2026-05-19T00:00:00.000Z".to_string(),
                    cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                    clamp_evidence: None,
                },
                None,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        store
            .record_cooldown(
                &crate::token_classifier::CooldownRecordInput {
                    account_id: "acct-b".to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "quota_exhausted".to_string(),
                    confidence: "high".to_string(),
                    source: "fallback_pattern".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: "2026-05-19T00:00:00.000Z".to_string(),
                    cooldown_until: "2099-06-01T00:00:00.000Z".to_string(),
                    clamp_evidence: None,
                },
                None,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        let active = store
            .list_active_cooldowns("2026-05-19T00:00:00.000Z")
            .await
            .unwrap();
        assert_eq!(active.len(), 2, "both cooldowns active");
        let earliest = store
            .earliest_active_cooldown_until("2026-05-19T00:00:00.000Z")
            .await
            .unwrap();
        assert_eq!(
            earliest.as_deref(),
            Some("2099-01-01T00:00:00.000Z"),
            "next_retry_at = MIN(cooldown_until)"
        );
        // After both expire (now in the far future) nothing is active.
        let none_active = store
            .list_active_cooldowns("2099-12-31T00:00:00.000Z")
            .await
            .unwrap();
        assert!(none_active.is_empty(), "all expired -> none active");
        assert_eq!(
            store
                .earliest_active_cooldown_until("2099-12-31T00:00:00.000Z")
                .await
                .unwrap(),
            None,
            "no active cooldown -> None"
        );
    }

    #[tokio::test]
    async fn list_disabled_snapshot_count_excludes_enabled_and_tombstoned() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(
                &[crate::accounts::AccountSnapshotInput {
                    account_id: "acct-a".to_string(),
                    alias: "Alpha".to_string(),
                    group: "team-a".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:A".to_string(),
                    enabled: false,
                    weight: 1,
                    max_concurrent_leases: 2,
                }],
                crate::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        assert_eq!(
            store.list_disabled_snapshot_count().await.unwrap(),
            1,
            "one disabled, not tombstoned -> count 1"
        );
    }
```

- [ ] **Step 2 — run the failing tests.**
  - Run: `cargo test -p overmind --lib state::v3_tests::list_active_cooldowns_and_earliest_until state::v3_tests::list_disabled_snapshot_count_excludes_enabled_and_tombstoned`
  - Expected: FAILS to COMPILE (`no method named list_active_cooldowns`/`earliest_active_cooldown_until`/`list_disabled_snapshot_count`).

- [ ] **Step 3 — add the three read-only queries.** Insert a NEW `impl StateStore { … }` block (a fresh impl block is fine — the file already uses multiple) immediately AFTER the `active_cooldown_for` method's closing (the line `.context("spawn_blocking active_cooldown_for")?` then `}` then `}` at state.rs:1757–1758) and BEFORE the `/// Clear the most-recent active cooldown` doc at state.rs:1760. Paste exactly:

```rust
impl StateStore {
    /// All currently-active cooldowns (AC1/D5): rows where
    /// `cleared_at IS NULL AND cooldown_until > now`, decoded into the
    /// FROZEN [`crate::token_classifier::ActiveCooldown`] read view
    /// (mirrors `active_cooldown_for`'s decoder exactly). Ordered by
    /// `cooldown_until` ascending so the Workpad lists soonest-first.
    ///
    /// Callers MUST pass a Millis-format RFC3339 `now` (e.g.
    /// `overmind::protocol::now_rfc3339()`) so the lexical
    /// `cooldown_until > ?now` compare is byte-correct (the D7 contract).
    pub async fn list_active_cooldowns(
        &self,
        now: &str,
    ) -> Result<Vec<crate::token_classifier::ActiveCooldown>> {
        use crate::token_classifier::ActiveCooldown;
        let pool = self.pool.clone();
        let now = now.to_string();
        tokio::task::spawn_blocking(move || -> Result<Vec<ActiveCooldown>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT cooldown_id, account_id, account_alias, account_group,
                            provider, classifier_reason, confidence, cooldown_until,
                            raw_evidence_ref
                     FROM account_cooldowns
                     WHERE cleared_at IS NULL
                       AND cooldown_until > ?1
                     ORDER BY cooldown_until ASC, rowid ASC",
                )
                .context("prepare list_active_cooldowns")?;
            let rows = stmt
                .query_map(rusqlite::params![now], |r| {
                    Ok(ActiveCooldown {
                        cooldown_id: r.get(0)?,
                        account_id: r.get(1)?,
                        account_alias: r.get(2)?,
                        account_group: r.get(3)?,
                        provider: r.get(4)?,
                        classifier_reason: r.get(5)?,
                        confidence: r.get(6)?,
                        cooldown_until: r.get(7)?,
                        raw_evidence_ref: r.get::<_, Option<String>>(8)?,
                    })
                })
                .context("query_map list_active_cooldowns")?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.context("decode active cooldown row")?);
            }
            Ok(out)
        })
        .await
        .context("spawn_blocking list_active_cooldowns")?
    }

    /// `next_retry_at` (AC1/AC2/D5): the earliest `cooldown_until` over
    /// all currently-active cooldowns, or `None` when none is active.
    /// The earliest moment a cooldown-only-excluded account can become
    /// usable again. Same Millis-format `now` contract as
    /// `list_active_cooldowns`.
    pub async fn earliest_active_cooldown_until(
        &self,
        now: &str,
    ) -> Result<Option<String>> {
        let pool = self.pool.clone();
        let now = now.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let v: Option<String> = conn
                .query_row(
                    "SELECT MIN(cooldown_until)
                     FROM account_cooldowns
                     WHERE cleared_at IS NULL
                       AND cooldown_until > ?1",
                    rusqlite::params![now],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()
                .context("earliest_active_cooldown_until")?
                .flatten();
            Ok(v)
        })
        .await
        .context("spawn_blocking earliest_active_cooldown_until")?
    }

    /// AC1/D6: count of accounts that are a HARD exclusion because they
    /// are operator-disabled (and not tombstoned). An aggregate count
    /// only — NEVER a per-account id (HARD invariant 1).
    pub async fn list_disabled_snapshot_count(&self) -> Result<i64> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM accounts
                     WHERE enabled=0 AND tombstoned=0",
                    [],
                    |r| r.get(0),
                )
                .context("list_disabled_snapshot_count")?;
            Ok(n)
        })
        .await
        .context("spawn_blocking list_disabled_snapshot_count")?
    }
}
```

- [ ] **Step 4 — run the tests; expect PASS.**
  - Run: `cargo test -p overmind --lib state::v3_tests::list_active_cooldowns_and_earliest_until state::v3_tests::list_disabled_snapshot_count_excludes_enabled_and_tombstoned`
  - Expected: `test result: ok. 2 passed`.

- [ ] **Step 5 — defect (a) provenance check (no exhaustive-literal struct touched).** Run: `cargo build -p overmind` — Expected: exit 0, no `missing field` / `pattern does not mention field` errors (no struct field added; this step documents the recurring #59-D2/#63-D3 lesson is N/A here because Task 1 adds no struct field).

- [ ] **Step 6 — commit.**
  - Run: `git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke add crates/master/src/state.rs && git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke commit -m "Issue 64: state — additive read-only all-cooldown queries (list_active_cooldowns/earliest/disabled-count) (Task 1)"`

## Task 2: NEW `set_account_enabled` manual-op write + `AccountEnableOutcome` in `state.rs`

**Files:**
- Modify `crates/master/src/state.rs` — ADD a LOCAL `AccountEnableOutcome` enum near the other read-view structs (immediately AFTER `pub struct CooldownRow { … }` which ends at state.rs:183, before `pub struct SelectionRow` at :188 — any spot among the top-level type defs is fine; place it right after the `CooldownRow` block). ADD the `set_account_enabled` method to the NEW impl block created in Task 1 (append it inside that block, after `list_disabled_snapshot_count`). ADD unit tests to `mod v3_tests`.

- [ ] **Step 1 — write the failing unit test.** Inside `mod v3_tests`, after the Task-1 tests, add:

```rust
    #[tokio::test]
    async fn set_account_enabled_flips_state_and_appends_audit() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(
                &[crate::accounts::AccountSnapshotInput {
                    account_id: "acct-a".to_string(),
                    alias: "Alpha".to_string(),
                    group: "team-a".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:A".to_string(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 2,
                }],
                crate::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00.000Z",
            )
            .await
            .unwrap();
        // disable: true -> false, audit appended
        let out = store
            .set_account_enabled(
                "acct-a",
                false,
                crate::accounts::AuditActorKind::Operator,
                "2026-05-19T00:00:01.000Z",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out, AccountEnableOutcome::Changed);
        let snap = store.get_account_snapshot("acct-a").await.unwrap().unwrap();
        assert!(!snap.enabled, "account disabled");
        let detail = store
            .latest_audit_detail_for_account("acct-a")
            .await
            .unwrap()
            .expect("an audit detail");
        assert!(
            detail.contains("enabled true->false"),
            "old/new state in detail: {detail:?}"
        );
        assert_ne!(detail, "[redacted]", "operator-composed detail not redacted");
        // re-disable is idempotent -> Unchanged, no flip
        let out2 = store
            .set_account_enabled(
                "acct-a",
                false,
                crate::accounts::AuditActorKind::Operator,
                "2026-05-19T00:00:02.000Z",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out2, AccountEnableOutcome::Unchanged);
        // enable again: false -> true
        let out3 = store
            .set_account_enabled(
                "acct-a",
                true,
                crate::accounts::AuditActorKind::Operator,
                "2026-05-19T00:00:03.000Z",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out3, AccountEnableOutcome::Changed);
        assert!(
            store.get_account_snapshot("acct-a").await.unwrap().unwrap().enabled,
            "account re-enabled"
        );
        // unknown account -> NotFound (no panic, no audit)
        let out4 = store
            .set_account_enabled(
                "nope",
                true,
                crate::accounts::AuditActorKind::Operator,
                "2026-05-19T00:00:04.000Z",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out4, AccountEnableOutcome::NotFound);
    }
```

- [ ] **Step 2 — run; expect compile failure.**
  - Run: `cargo test -p overmind --lib state::v3_tests::set_account_enabled_flips_state_and_appends_audit`
  - Expected: FAILS to COMPILE (`cannot find type AccountEnableOutcome`, `no method named set_account_enabled`).

- [ ] **Step 3 — add the LOCAL `AccountEnableOutcome` enum.** Immediately AFTER the `pub struct CooldownRow { … created_at: String, }` block's closing `}` (state.rs:183), insert:

```rust
/// Result of [`StateStore::set_account_enabled`] (closed, idempotent).
/// LOCAL to `state.rs` — NOT added to the FROZEN `accounts.rs`/
/// `token_classifier.rs` (HARD invariant 2: a new closed enum may live
/// in a new #64 surface). Constructed ONLY by `set_account_enabled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountEnableOutcome {
    /// The `enabled` flag flipped and an `AccountUpdated` audit was written.
    Changed,
    /// The account already had the requested `enabled` value (no flip,
    /// no audit — idempotent).
    Unchanged,
    /// No `accounts` row for `account_id` (no flip, no audit).
    NotFound,
}
```

- [ ] **Step 4 — add `set_account_enabled`.** Append inside the Task-1 impl block (after `list_disabled_snapshot_count`'s closing `}`, before that impl block's final `}`):

```rust
    /// AC4: minimal manual account op — set `accounts.enabled` and append
    /// an `AccountUpdated` audit row with the closed actor kind, optional
    /// actor id (NULL — operator CLIs pass none, mirroring
    /// `clear_cooldown`), timestamp, the old->new state, and the
    /// sanitized reason. Idempotent: a no-op flip writes NO audit and
    /// returns `Unchanged`; an unknown account returns `NotFound`.
    ///
    /// `reason` is UNTRUSTED free text → the audit `detail` goes through
    /// the FROZEN `accounts::sanitize_detail` chokepoint (HARD invariant
    /// 1). Pure `UPDATE accounts.enabled` — NO migration, NO ALTER (D1).
    pub async fn set_account_enabled(
        &self,
        account_id: &str,
        enabled: bool,
        actor: crate::accounts::AuditActorKind,
        now: &str,
        reason: Option<&str>,
    ) -> Result<AccountEnableOutcome> {
        use crate::accounts::AuditEventKind;
        let pool = self.pool.clone();
        let account_id = account_id.to_string();
        let now = now.to_string();
        let actor_s = actor.as_str().to_string();
        let reason_owned: Option<String> = reason.map(|s| s.to_string());
        tokio::task::spawn_blocking(move || -> Result<AccountEnableOutcome> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin set_account_enabled tx")?;
            // Current state (also resolves alias/group for the audit row).
            let cur: Option<(i64, String, String)> = tx
                .query_row(
                    "SELECT enabled, alias, account_group
                     FROM accounts WHERE account_id=?1",
                    [&account_id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()
                .context("select account for set_account_enabled")?;
            let (cur_enabled, alias, group) = match cur {
                None => return Ok(AccountEnableOutcome::NotFound),
                Some(v) => v,
            };
            let old_enabled = cur_enabled != 0;
            if old_enabled == enabled {
                return Ok(AccountEnableOutcome::Unchanged);
            }
            tx.execute(
                "UPDATE accounts SET enabled=?2, updated_at=?3 WHERE account_id=?1",
                rusqlite::params![account_id, enabled as i64, now],
            )
            .context("update accounts.enabled")?;
            // AC4 audit detail: master-composed phrase + old/new state +
            // the sanitized untrusted reason. No '=' / whitespace-blob /
            // '..' so sanitize_detail returns it verbatim (D8).
            let reason_suffix = match reason_owned.as_deref() {
                Some(r) if !r.trim().is_empty() => format!(" reason: {}", r.trim()),
                _ => String::new(),
            };
            let composed = format!(
                "operator set enabled {old_enabled}->{enabled}{reason_suffix}"
            );
            let detail = crate::accounts::sanitize_detail(Some(&composed));
            tx.execute(
                "INSERT INTO account_audit_events
                   (event_id, event_kind, actor_kind, actor_id,
                    account_id, account_alias, account_group,
                    lease_id, stage_attempt_id, job_id, detail, created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,NULL,NULL,NULL,?7,?8)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    AuditEventKind::AccountUpdated.as_str(),
                    actor_s,
                    account_id,
                    alias,
                    group,
                    detail,
                    now,
                ],
            )
            .context("append account_updated audit")?;
            tx.commit().context("commit set_account_enabled")?;
            Ok(AccountEnableOutcome::Changed)
        })
        .await
        .context("spawn_blocking set_account_enabled")?
    }
```

- [ ] **Step 5 — run; expect PASS.**
  - Run: `cargo test -p overmind --lib state::v3_tests::set_account_enabled_flips_state_and_appends_audit`
  - Expected: `test result: ok. 1 passed`.

- [ ] **Step 6 — defect (a) provenance check.** `AccountEnableOutcome` is a NEW enum constructed ONLY in `set_account_enabled`; it is matched exhaustively only in the tests and (Task 3) the CLI wrappers. Run: `cargo build -p overmind` — Expected: exit 0. (No existing exhaustive `match`/literal references it; the recurring defect (a) has no fan-out here.)

- [ ] **Step 7 — commit.**
  - Run: `git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke add crates/master/src/state.rs && git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke commit -m "Issue 64: state — additive set_account_enabled + AccountEnableOutcome + AccountUpdated audit (Task 2)"`

## Task 3: manual CLI verbs `account-disable` / `account-enable` / `account-reset-health`

**Files:**
- Modify `crates/master/src/main.rs` — ADD 3 clap `Commands` variants AFTER the `DispatchOnce { … }` variant (the last variant, main.rs:237–241, before the enum's closing `}` at :242). ADD 3 `main()` match arms AFTER the `Some(Commands::DispatchOnce { repo_path }) => …` arm (main.rs:320, before the closing `}` at :321). ADD 3 `run_*` wrappers AFTER `run_cooldown_clear` (ends main.rs:792).
- Modify `crates/master/tests/cli.rs` — APPEND a test block at the END of the file (after the last test in `crates/master/tests/cli.rs`; the file is ~1605 lines — end-of-file is the unambiguous correct spot).

- [ ] **Step 1 — write the failing CLI tests.** Append at the END of `crates/master/tests/cli.rs` (after the last test in the file — the unambiguous correct spot):

```rust
// ===== Issue 64 Task 3: manual account CLI verbs =====

fn seed_one_account_cfg(dir: &std::path::Path, account_id: &str) -> std::path::PathBuf {
    let db = dir.join("state.db");
    let cfg_path = dir.join("c.yaml");
    let db_url = format!("sqlite://{}", db.display());
    std::fs::write(
        &cfg_path,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{db}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers: []\naccounts:\n  - account_id: {account_id}\n    alias: Seed\n    group: team-seed\n    provider: claude\n    credential_ref: env:SEED\n    enabled: true\n    weight: 1\n",
            db = db.display(),
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let aid = account_id.to_string();
    rt.block_on(async move {
        let store = overmind::state::StateStore::open(&db_url).await.unwrap();
        store
            .sync_accounts(
                &[overmind::accounts::AccountSnapshotInput {
                    account_id: aid,
                    alias: "Seed".to_string(),
                    group: "team-seed".to_string(),
                    provider: "claude".to_string(),
                    credential_ref: "env:SEED".to_string(),
                    enabled: true,
                    weight: 1,
                    max_concurrent_leases: 1,
                }],
                overmind::accounts::AuditActorKind::Master,
                "2026-05-19T00:00:00Z",
            )
            .await
            .unwrap();
    });
    cfg_path
}

#[test]
fn account_disable_then_enable_exit_0_with_lines() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = seed_one_account_cfg(dir.path(), "seed-acct");

    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("account-disable")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind account-disable");
    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("disabled"), "stdout: {s:?}");

    let out2 = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("account-enable")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind account-enable");
    assert!(out2.status.success());
    let s2 = String::from_utf8(out2.stdout).unwrap();
    assert!(s2.contains("enabled"), "stdout: {s2:?}");
}

#[test]
fn account_disable_idempotent_unchanged_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = seed_one_account_cfg(dir.path(), "seed-acct");
    // enable on an already-enabled account -> Unchanged, exit 0.
    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("account-enable")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind account-enable");
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("unchanged"), "stdout: {s:?}");
}

#[test]
fn account_reset_health_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = seed_one_account_cfg(dir.path(), "seed-acct");
    let out = Command::new(bin())
        .arg("--config")
        .arg(&cfg_path)
        .arg("account-reset-health")
        .arg("--account")
        .arg("seed-acct")
        .output()
        .expect("spawn overmind account-reset-health");
    assert!(
        out.status.success(),
        "expected exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("reset-health"), "stdout: {s:?}");
}
```

- [ ] **Step 2 — run; expect failure.**
  - Run: `cargo test -p overmind --test cli account_disable_then_enable_exit_0_with_lines account_disable_idempotent_unchanged_exits_0 account_reset_health_exits_0`
  - Expected: FAILS (clap rejects the unknown subcommands → non-zero exit; the asserts on `out.status.success()` fail).

- [ ] **Step 3 — add the clap variants.** In `crates/master/src/main.rs`, immediately AFTER the `DispatchOnce { … }` variant's closing `},` (main.rs:241) and BEFORE the enum closing `}` (main.rs:242), insert:

```rust
    /// Phase 2b (#64): operator op — disable an account (it becomes a
    /// HARD selection exclusion). Idempotent; appends an audit event.
    AccountDisable {
        /// Account identity to disable.
        #[arg(long, value_name = "ACCOUNT_ID")]
        account: String,
    },
    /// Phase 2b (#64): operator op — re-enable a disabled account.
    /// Idempotent; appends an audit event.
    AccountEnable {
        /// Account identity to enable.
        #[arg(long, value_name = "ACCOUNT_ID")]
        account: String,
    },
    /// Phase 2b (#64): operator op — reset an account's health: clear
    /// any active token-exhaustion cooldown AND re-enable it (Phase-2b
    /// has no live auth probe — that is Phase-2c — so reset-health is a
    /// composite of cooldown-clear + enable, not an auth_health column).
    /// Idempotent; appends audit events for whatever it changed.
    AccountResetHealth {
        /// Account identity whose health to reset.
        #[arg(long, value_name = "ACCOUNT_ID")]
        account: String,
    },
```

- [ ] **Step 4 — add the `main()` match arms.** In `main.rs`, immediately AFTER `Some(Commands::DispatchOnce { repo_path }) => run_dispatch_once(&cli.config, &repo_path),` (main.rs:320) and BEFORE the closing `}` of the `match cli.command` (main.rs:321), insert:

```rust
        Some(Commands::AccountDisable { account }) => {
            run_account_disable(&cli.config, &account)
        }
        Some(Commands::AccountEnable { account }) => {
            run_account_enable(&cli.config, &account)
        }
        Some(Commands::AccountResetHealth { account }) => {
            run_account_reset_health(&cli.config, &account)
        }
```

- [ ] **Step 5 — add the `run_*` wrappers.** In `main.rs`, immediately AFTER `run_cooldown_clear`'s closing `}` (the function ends at main.rs:792, the `})` then `}` then a blank line at :793) and BEFORE `fn run_select_account` (main.rs:794), insert:

```rust
fn run_set_account_enabled(
    config_path: &std::path::Path,
    account_id: &str,
    enabled: bool,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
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
    let verb = if enabled { "account-enable" } else { "account-disable" };
    rt.block_on(async move {
        let state = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        match state
            .set_account_enabled(
                account_id,
                enabled,
                overmind::accounts::AuditActorKind::Operator,
                &overmind::protocol::now_rfc3339(),
                None,
            )
            .await
        {
            Ok(overmind::state::AccountEnableOutcome::Changed) => {
                let what = if enabled { "enabled" } else { "disabled" };
                println!("{verb}: {what} account={account_id}");
                ExitCode::SUCCESS
            }
            Ok(overmind::state::AccountEnableOutcome::Unchanged) => {
                let what = if enabled { "enabled" } else { "disabled" };
                println!("{verb}: unchanged (already {what}) account={account_id}");
                ExitCode::SUCCESS
            }
            Ok(overmind::state::AccountEnableOutcome::NotFound) => {
                let _ = writeln!(io::stderr(), "{verb}: unknown account={account_id}");
                ExitCode::from(1)
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "{verb} failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}

fn run_account_disable(config_path: &std::path::Path, account_id: &str) -> ExitCode {
    run_set_account_enabled(config_path, account_id, false)
}

fn run_account_enable(config_path: &std::path::Path, account_id: &str) -> ExitCode {
    run_set_account_enabled(config_path, account_id, true)
}

fn run_account_reset_health(config_path: &std::path::Path, account_id: &str) -> ExitCode {
    // Phase-2b reset-health = composite clear-cooldown + enable (D1: no
    // auth_health column; Phase-2c adds the live probe). Both ops are
    // idempotent so this is safe to re-run.
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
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
        let now = overmind::protocol::now_rfc3339();
        let cleared = match state
            .clear_cooldown(
                account_id,
                overmind::accounts::AuditActorKind::Operator,
                &now,
                None,
            )
            .await
        {
            Ok(overmind::token_classifier::CooldownClearOutcome::Cleared) => "cleared",
            Ok(overmind::token_classifier::CooldownClearOutcome::NoActiveCooldown) => "none",
            Err(e) => {
                let _ = writeln!(io::stderr(), "account-reset-health (clear) failed: {e:#}");
                return ExitCode::from(1);
            }
        };
        let enabled = match state
            .set_account_enabled(
                account_id,
                true,
                overmind::accounts::AuditActorKind::Operator,
                &now,
                None,
            )
            .await
        {
            Ok(overmind::state::AccountEnableOutcome::Changed) => "enabled",
            Ok(overmind::state::AccountEnableOutcome::Unchanged) => "already-enabled",
            Ok(overmind::state::AccountEnableOutcome::NotFound) => {
                let _ = writeln!(
                    io::stderr(),
                    "account-reset-health: unknown account={account_id}"
                );
                return ExitCode::from(1);
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "account-reset-health (enable) failed: {e:#}");
                return ExitCode::from(1);
            }
        };
        println!(
            "account-reset-health: account={account_id} cooldown={cleared} {enabled}"
        );
        ExitCode::SUCCESS
    })
}
```

- [ ] **Step 6 — run; expect PASS.**
  - Run: `cargo test -p overmind --test cli account_disable_then_enable_exit_0_with_lines account_disable_idempotent_unchanged_exits_0 account_reset_health_exits_0`
  - Expected: `test result: ok. 3 passed`.

- [ ] **Step 7 — recurring-defect sweep.** defect (b): the new doc comments above the clap variants do NOT start a line with `+ `/`- `/`* ` and use `(#64)`/`(Phase-2b)` not a bare `(#64)` at a wrapped-line start (verify by eye in the inserted blocks — they begin "Phase 2b (#64): …" on the first line, never wrapped). defect (c): no unused `use` added (the wrappers reference fully-qualified `overmind::…` paths; no new `use`). Run: `cargo build -p overmind` — Expected: exit 0.

- [ ] **Step 8 — commit.**
  - Run: `git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke add crates/master/src/main.rs crates/master/tests/cli.rs && git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke commit -m "Issue 64: main — account-disable/enable/reset-health verbs + CLI tests (Task 3)"`

## Task 4: `plan_gate.rs` — `write_all_cooldown_pending` + `dispatch_once_with_pending` orchestrator

**Files:**
- Modify `crates/master/src/plan_gate.rs` — ADD two `pub async fn` AFTER `run_execute_issue_with_handoff` (ends plan_gate.rs:2132) and BEFORE `#[cfg(test)] mod gate_tests` (plan_gate.rs:2134). ADD a `#[cfg(test)]` test module at end-of-file (after the last existing test module). The imports `crate::state::StateStore`, `crate::workpad::{… WorkpadStore}` already exist (plan_gate.rs:397–401); `write_master_pending_workpad` is `pub(crate)` in the same module (plan_gate.rs:1468) and is callable directly.

- [ ] **Step 1 — write the failing test.** At END of `crates/master/src/plan_gate.rs`, append:

```rust
#[cfg(test)]
mod all_cooldown_pending_tests {
    use super::*;
    use crate::accounts::{AccountSnapshotInput, AuditActorKind};
    use crate::state::{JobRow, StateStore};
    use crate::token_classifier::CooldownRecordInput;
    // MINOR-3: `WorkpadStore` is already in scope via `use super::*;`
    // (plan_gate.rs imports it module-wide) — import ONLY the
    // test-only `extract_json_block`/`FakeWorkpadStore`.
    use crate::workpad::{extract_json_block, FakeWorkpadStore};

    fn acct(id: &str, group: &str) -> AccountSnapshotInput {
        AccountSnapshotInput {
            account_id: id.to_string(),
            alias: format!("{id}-alias"),
            group: group.to_string(),
            provider: "claude".to_string(),
            credential_ref: "env:CLAUDE_TOKEN".to_string(),
            enabled: true,
            weight: 1,
            max_concurrent_leases: 2,
        }
    }

    fn job_row(issue: i64) -> JobRow {
        JobRow {
            job_id: format!("job-{issue}"),
            attempt_id: format!("job-{issue}-att-1"),
            issue_number: issue,
            state: "executing".to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-seed".to_string(),
            lane: "lane-0".to_string(),
            stage: "execute".to_string(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    const NOW: &str = "2026-05-19T00:00:00.000Z";

    #[tokio::test]
    async fn write_all_cooldown_pending_renders_sanitized_pending_workpad() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(
                &[acct("acct-a", "team-a"), acct("acct-b", "team-b")],
                AuditActorKind::Master,
                NOW,
            )
            .await
            .unwrap();
        for (a, until) in [
            ("acct-a", "2099-01-01T00:00:00.000Z"),
            ("acct-b", "2099-06-01T00:00:00.000Z"),
        ] {
            store
                .record_cooldown(
                    &CooldownRecordInput {
                        account_id: a.to_string(),
                        provider: "claude".to_string(),
                        classifier_reason: "rate_limited".to_string(),
                        confidence: "high".to_string(),
                        source: "http_status".to_string(),
                        stage_attempt_id: None,
                        cooldown_started_at: NOW.to_string(),
                        cooldown_until: until.to_string(),
                        clamp_evidence: None,
                    },
                    None,
                    NOW,
                )
                .await
                .unwrap();
        }
        let job = job_row(64);
        store.claim_job(&job).await.unwrap();
        let wp = FakeWorkpadStore::new();
        write_all_cooldown_pending(&wp, &store, &job, NOW)
            .await
            .unwrap();
        let comment = wp.find(64).await.unwrap().expect("a workpad");
        let body = comment.body;
        assert!(body.starts_with(WORKPAD_HEADING));
        let json = extract_json_block(&body).expect("json block");
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["state"], "pending");
        assert_eq!(v["reason"], "all_accounts_cooling_down");
        // CRIT-1: next_retry_at = earliest cooldown_until surfaced in
        // human_action (full ~194-char string survives the FROZEN 256
        // bound unchanged).
        assert!(
            v["human_action"].as_str().unwrap().contains("2099-01-01T00:00:00.000Z"),
            "human_action carries next_retry_at: {body}"
        );
        // CRIT-2: the AGGREGATE offending — both sanitized aliases +
        // both groups survive the 256 bound for the 2-account case (no
        // silent drop, no overflow marker at this size); NO raw
        // account_id.
        let offending = v["offending"].as_str().unwrap();
        assert!(offending.len() <= 256, "offending within FROZEN 256 bound: {}", offending.len());
        assert!(offending.contains("acct-a-alias"), "alias A shown: {offending}");
        assert!(offending.contains("acct-b-alias"), "alias B shown (no silent drop): {offending}");
        assert!(offending.contains("team-a") && offending.contains("team-b"), "both groups: {offending}");
        assert!(offending.contains("stage=execute"), "AC1 current stage: {offending}");
        assert!(
            offending.contains("next_retry_at=2099-01-01T00:00:00.000Z"),
            "AC1 next_retry_at in offending head: {offending}"
        );
        assert!(
            !offending.contains("(+") && !offending.contains(" more)"),
            "no overflow marker for the 2-account case: {offending}"
        );
        assert!(
            !offending.contains("\"account_id\"") && !body.contains("acct-a\","),
            "raw account_id absent (AC6): {body}"
        );
        assert!(offending.contains("disabled=0"), "disabled count shown: {offending}");
        // job row advanced to pending.
        let j = store.find_job_by_issue(64).await.unwrap().unwrap();
        assert_eq!(j.state, "pending");
        assert_eq!(j.stage, "execute", "stage preserved");
    }

    #[tokio::test]
    async fn dispatch_once_with_pending_writes_workpad_only_for_all_cooldown() {
        use std::io::Write as _;
        // Two issues already claimed (existing jobs), the single account
        // far-future cooled -> dispatch_once emits NoEligibleAccount
        // {AllCooldown} for each; the orchestrator writes a pending
        // Workpad per issue.
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let store = StateStore::open(&url).await.unwrap();
        store
            .sync_accounts(&[acct("acct-a", "team-a")], AuditActorKind::Master, NOW)
            .await
            .unwrap();
        store
            .record_cooldown(
                &CooldownRecordInput {
                    account_id: "acct-a".to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: NOW.to_string(),
                    cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                    clamp_evidence: None,
                },
                None,
                NOW,
            )
            .await
            .unwrap();
        let j1 = job_row(91);
        let j2 = job_row(92);
        store.claim_job(&j1).await.unwrap();
        store.claim_job(&j2).await.unwrap();

        // tmp MasterConfig YAML with one enabled worker (max_lanes:
        // 4 — lanes are not the binding constraint here; the single
        // account being cooled is, so both issues go all-cooldown).
        let body = r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: 4
    enabled: true
"#;
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(body.as_bytes()).unwrap();
        let cfg = crate::config::load_from_path(f.path()).unwrap();

        struct Src(Vec<u64>);
        #[async_trait::async_trait]
        impl crate::dispatch::ReadyCandidateSource for Src {
            async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
                Ok(self.0.clone())
            }
        }
        let src = Src(vec![91, 92]);
        let wp = FakeWorkpadStore::new();
        let (plan, _summary) =
            dispatch_once_with_pending(&cfg, &store, &src, &wp, NOW)
                .await
                .unwrap();
        // both are NoEligibleAccount{AllCooldown}.
        let all_cd = plan
            .actions
            .iter()
            .filter(|a| {
                matches!(
                    a,
                    crate::dispatch::DispatchAction::NoEligibleAccount {
                        outcome: crate::dispatch::NoEligibleKind::AllCooldown,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(all_cd, 2, "both issues all-cooldown: {plan:?}");
        for issue in [91u64, 92u64] {
            let c = wp.find(issue).await.unwrap().expect("workpad");
            let j = extract_json_block(&c.body).unwrap();
            let v: serde_json::Value = serde_json::from_str(&j).unwrap();
            assert_eq!(v["state"], "pending");
            assert_eq!(v["reason"], "all_accounts_cooling_down");
        }
    }
}
```

- [ ] **Step 2 — run; expect compile failure.**
  - Run: `cargo test -p overmind --lib plan_gate::all_cooldown_pending_tests`
  - Expected: FAILS to COMPILE (`cannot find function write_all_cooldown_pending`/`dispatch_once_with_pending`).

- [ ] **Step 3 — add the two orchestrator functions.** In `crates/master/src/plan_gate.rs`, immediately AFTER `run_execute_issue_with_handoff`'s closing `}` (plan_gate.rs:2132) and BEFORE `#[cfg(test)]` `mod gate_tests` (plan_gate.rs:2134), insert:

```rust
/// #64 (AC1/AC2/AC6): write the all-accounts-cooling-down PENDING
/// Workpad. `BlockedInfo.reason` is the FREE-TEXT literal
/// `"all_accounts_cooling_down"` (the #63 free-text pattern — NOT a
/// ReasonCode / new WorkpadState; uses the existing `Pending`).
///
/// CRIT-1/CRIT-2 (FROZEN 256-cap fit): `write_master_pending_workpad`
/// runs every `BlockedInfo` field through the FROZEN
/// `token_classifier::bounded_master_detail` (a HARD 256-char
/// `t.chars().take(256).collect()` cap, token_classifier.rs:427-435 —
/// it does NOT collapse runs of spaces). `offending`/`human_action`
/// here are therefore master-composed to fit ≤256 AFTER bounding so
/// EVERY token AC1/AC2 assert on survives (arithmetic stated below +
/// restated in Task 5). AC1's full per-account
/// `sanitize_cooldown_summary` detail is NOT carried on the Workpad
/// (it would overflow the 256-cap for the spec's own ≥2-account
/// scenario, silently dropping account-B); it stays in the DB
/// (`account_cooldowns` rows + the `account_selections` selection-
/// audit) + the restricted artifacts — the Workpad carries the
/// sanitized AGGREGATE line below. This IS the documented AC1
/// contract (see D11/D12).
///
/// MAJOR-2 (AC1 "current stage / stage attempt"): the FROZEN #63
/// `write_master_pending_workpad` HARDCODES `WorkpadClaim.stage =
/// "execute"` (plan_gate.rs:1484 — an honest #63 deferral, out of #64
/// scope), so AC1's "current stage" is delivered via the
/// `stage=<job.stage>` prefix of THIS `offending` line, NOT the
/// structured claim stage. A never-leased all-cooldown job has NO
/// stage_attempt, so AC1 "stage attempt" is honestly `attempt=none`
/// for the never-leased case and the durable `job.attempt_id`
/// otherwise; "current stage" is always carried as `job.stage`.
///
/// MAJOR-1 (AC2 LOAD-BEARING transition): the final
/// `set_job_state(&job.job_id,"pending",&job.stage,now)` is LOAD-
/// BEARING for AC2's Tier-A resume. dispatch.rs stays byte-FROZEN; the
/// AC2 chain is pure WIRING + this pending transition, NOT a dispatch
/// edit: a freshly (re)claimed `executing` all-cooldown job is Round-1
/// `RejectActiveJob` + `!job_has_active_lease` → Tier-A
/// (dispatch.rs:228-244) → its `select_account` returns
/// `NoEligibleAllCooldown` ⇒ `NoEligibleKind::AllCooldown`
/// (dispatch.rs:391-401), recorded as an `account_selections`
/// `outcome_kind="all_cooldown"` row (dispatch.rs:779-784). Flipping
/// the durable job to `pending` HERE makes the NEXT round map
/// `pending` → `RejectWorkpadOccupied` (dispatch_guard.rs:97-99) and
/// the `parked_all_cooldown && any_account_not_cooldown` gate
/// (dispatch.rs:245-258 — `parked_all_cooldown` is the prior
/// `outcome_kind=="all_cooldown"` selection re-read at
/// dispatch.rs:648-655) then promotes it Tier-A to "resume older
/// pending before newer ready" (the Tier-A-before-Tier-B ordered walk,
/// dispatch.rs:295-307). If this transition were dropped the job would
/// stay `executing` → `RejectActiveJob` forever and never resume —
/// AC2 would silently fail.
///
/// `next_retry_at` is the FROZEN-query
/// `state.earliest_active_cooldown_until(now)` (= earliest
/// `cooldown_until`). Disabled accounts are surfaced ONLY as an
/// aggregate `disabled=<n>` count (HARD invariant 1 — no per-account
/// id); per-account alias/group are the SAME sanitized fields the
/// FROZEN #60 `token_classifier::sanitize_cooldown_summary` renders
/// (alias/group already sanitized via `accounts::sanitize_detail`;
/// NEVER raw account_id/provider/quota).
pub async fn write_all_cooldown_pending(
    store: &dyn WorkpadStore,
    state: &StateStore,
    job: &crate::state::JobRow,
    now: &str,
) -> Result<()> {
    let active = state
        .list_active_cooldowns(now)
        .await
        .context("all-cooldown: listing active cooldowns")?;
    let next_retry_at = state
        .earliest_active_cooldown_until(now)
        .await
        .context("all-cooldown: earliest cooldown_until")?
        .unwrap_or_else(|| "unknown".to_string());
    let earliest_until = next_retry_at.clone();
    let disabled = state
        .list_disabled_snapshot_count()
        .await
        .context("all-cooldown: disabled count")?;
    // CRIT-2: a CONCISE AGGREGATE — distinct, sorted, sanitized GROUP
    // set + distinct, sorted, sanitized ALIAS set + aggregate counts —
    // NOT the full per-account `sanitize_cooldown_summary` join (that
    // ~161-char/row line would overflow the FROZEN 256-cap for the
    // spec's own >=2-account scenario, silently dropping account-B).
    // alias/group are the SAME fields `sanitize_cooldown_summary`
    // renders (already sanitized via `accounts::sanitize_detail`); the
    // FULL per-account detail stays in the DB + restricted artifacts.
    let mut groups: Vec<String> = active
        .iter()
        .map(|c| {
            crate::accounts::sanitize_detail(Some(&c.account_group))
                .unwrap_or_else(|| "[redacted]".to_string())
        })
        .collect();
    groups.sort();
    groups.dedup();
    let mut aliases: Vec<String> = active
        .iter()
        .map(|c| {
            crate::accounts::sanitize_detail(Some(&c.account_alias))
                .unwrap_or_else(|| "[redacted]".to_string())
        })
        .collect();
    aliases.sort();
    aliases.dedup();
    // MAJOR-2: a never-leased all-cooldown job has NO stage_attempt;
    // carry `job.stage` for AC1 "current stage" + the durable
    // `attempt_id` (or `none`) for AC1 "stage attempt". The FROZEN #63
    // writer hardcodes the STRUCTURED claim stage to "execute"
    // (plan_gate.rs:1484) — AC1's stage requirement is met by THIS
    // free-text prefix, not the claim stage (D11/D12).
    let attempt = if job.attempt_id.trim().is_empty() {
        "none".to_string()
    } else {
        job.attempt_id.clone()
    };
    // The fixed scaffold (stage label + counts + the two 24-char
    // RFC3339 timestamps + the `attempt=` token + the literal
    // ` groups=` / ` aliases=` labels) is well under 256; the group +
    // alias lists are capped so the WHOLE line stays <=256 AFTER
    // `bounded_master_detail`, appending `(+<k> more)` when truncated
    // — NEVER a silent drop. For the spec's 2-account scenario the
    // full line is exactly 189 chars (24-char timestamps + a
    // `job-NN-att-1` attempt id) so BOTH aliases + BOTH groups survive
    // with NO overflow marker (Task 5
    // `all_cooldown_keeps_both_aliases_for_two_accounts` regression
    // proves it; the arithmetic is in that step).
    let head = format!(
        "stage={} attempt={} cooling={} earliest_until={} next_retry_at={} disabled={}",
        job.stage,
        attempt,
        active.len(),
        earliest_until,
        next_retry_at,
        disabled,
    );
    // Reserve the literal ` groups=` / ` aliases=` labels; cap so
    // `head + " groups=" + G + " aliases=" + A` is <= 256 (the FROZEN
    // bound). `cap_list` joins greedily and appends `(+<k> more)` for
    // any omitted distinct entry (overflow marker, never silent drop).
    fn cap_list(items: &[String], budget: usize) -> String {
        let mut out: Vec<&str> = Vec::new();
        let mut used = 0usize;
        for it in items {
            let sep = if out.is_empty() { 0 } else { 1 };
            if used + sep + it.len() <= budget {
                if !out.is_empty() {
                    used += 1;
                }
                used += it.len();
                out.push(it.as_str());
            } else {
                break;
            }
        }
        let mut dropped = items.len() - out.len();
        if dropped == 0 {
            return out.join(",");
        }
        // Shrink until the joined list + the overflow marker fits.
        loop {
            let marker = format!("(+{dropped} more)");
            let joined = out.join(",");
            let sep = if out.is_empty() { 0 } else { 1 };
            if out.is_empty() || joined.len() + sep + marker.len() <= budget {
                let prefix = if out.is_empty() {
                    String::new()
                } else {
                    format!("{joined},")
                };
                return format!("{prefix}{marker}");
            }
            out.pop();
            dropped = items.len() - out.len();
        }
    }
    const CAP: usize = 256;
    let overhead = head.len() + " groups=".len() + " aliases=".len();
    let budget_total = CAP.saturating_sub(overhead);
    let g_budget = budget_total / 2;
    let groups_s = cap_list(&groups, g_budget);
    let a_budget = budget_total.saturating_sub(groups_s.len());
    let aliases_s = cap_list(&aliases, a_budget);
    let offending = format!("{head} groups={groups_s} aliases={aliases_s}");
    // CRIT-1: this `human_action` is ~194 chars with the fixed 24-char
    // RFC3339 `next_retry_at` substituted (full string UNCHANGED by
    // `bounded_master_detail` — 194 <= 256, no run of spaces). Post-
    // bound token offsets (0-based, with the test's
    // `2099-01-01T00:00:00.000Z`): `next_retry_at` @27-40, the
    // timestamp @41-65, `cooldown-clear` @103-117, `account-enable`
    // @146-160 — ALL well inside the 256 cap. Task 5 AC1 asserts these
    // exact tokens; the arithmetic is restated in Task 5 Step 1.
    let human_action = format!(
        "All accounts cooling down. next_retry_at {next_retry_at}. \
Resumes automatically; or `overmind cooldown-clear --account <id>` / \
`overmind account-enable --account <id>` to resume sooner."
    );
    write_master_pending_workpad(
        store,
        job,
        "all_accounts_cooling_down",
        &offending,
        &human_action,
    )
    .await
    .context("all-cooldown: writing master pending workpad")?;
    // MAJOR-1: this `pending` transition is LOAD-BEARING for AC2's
    // Tier-A resume (see the fn doc). Dropping it strands the job in
    // `executing`->`RejectActiveJob` forever; dispatch.rs stays FROZEN.
    state
        .set_job_state(&job.job_id, "pending", &job.stage, now)
        .await
        .context("all-cooldown: advancing job to pending")?;
    Ok(())
}

/// #64 (AC1/AC2/AC3): the `dispatch-once`-with-Workpad orchestrator.
/// Calls the FROZEN `dispatch::dispatch_once` (which records the
/// selection audit AND, in a LATER round, performs the Tier-A "resume
/// older pending before newer ready" promotion — but ONLY once the job
/// is durably `pending`, which is exactly what `write_all_cooldown_
/// pending`'s LOAD-BEARING `set_job_state(...,"pending",...)` does;
/// see MAJOR-1 in that fn's doc), then post-processes ONLY
/// `DispatchAction::NoEligibleAccount{outcome:AllCooldown}` actions
/// into a PENDING all-cooldown Workpad via `write_all_cooldown_pending`
/// (which both writes the Workpad AND performs that pending
/// transition). A `NoEligibleKind::Blocked` action is DELIBERATELY
/// left as-is (its `account_selections` row already carries
/// `outcome_kind="blocked"` + `no_selection_reason` — the AC3 distinct
/// operator-review signal; NO all-cooldown Workpad). dispatch.rs stays
/// byte-FROZEN. Mirrors `run_execute_issue_with_handoff` wrapping
/// `run_execute_via_container`. Returns the unchanged
/// `(DispatchPlan, DispatchSummary)` from `dispatch_once`.
pub async fn dispatch_once_with_pending(
    cfg: &crate::config::MasterConfig,
    state: &StateStore,
    source: &dyn crate::dispatch::ReadyCandidateSource,
    store: &dyn WorkpadStore,
    now: &str,
) -> Result<(crate::dispatch::DispatchPlan, crate::dispatch::DispatchSummary)> {
    let (plan, summary) = crate::dispatch::dispatch_once(cfg, state, source, now)
        .await
        .context("dispatch_once_with_pending: dispatch_once")?;
    for action in &plan.actions {
        if let crate::dispatch::DispatchAction::NoEligibleAccount {
            issue_number,
            outcome: crate::dispatch::NoEligibleKind::AllCooldown,
            ..
        } = action
        {
            let job = state
                .find_job_by_issue(*issue_number as i64)
                .await
                .with_context(|| {
                    format!("all-cooldown: looking up job for issue {issue_number}")
                })?;
            match job {
                Some(j) => {
                    write_all_cooldown_pending(store, state, &j, now)
                        .await
                        .with_context(|| {
                            format!(
                                "all-cooldown: writing pending workpad for issue {issue_number}"
                            )
                        })?;
                }
                None => {
                    // A brand-new (Tier-B) all-cooldown candidate has no
                    // JobRow yet — there is nothing durable to mark
                    // pending; the dispatch audit row already records it.
                    tracing::info!(
                        "dispatch_once_with_pending: issue {issue_number} all-cooldown with no claimed job (audit-only)"
                    );
                }
            }
        }
    }
    Ok((plan, summary))
}
```

- [ ] **Step 4 — run; expect PASS.**
  - Run: `cargo test -p overmind --lib plan_gate::all_cooldown_pending_tests`
  - Expected: `test result: ok. 2 passed`.

- [ ] **Step 5 — recurring-defect sweep.** defect (a): no struct field added (greps N/A). defect (b): the new doc comments do NOT begin a line with `+ `/`- `/`* `; `(#64)`/`(#63)`/`(#60)` only appear mid-sentence, never at a wrapped-line start (verify by eye). defect (c): no new `use` at module scope (the new fns use fully-qualified `crate::…` paths; `WorkpadStore`/`StateStore`/`Context`/`Result` already imported at plan_gate.rs:397–401 + the `use anyhow::{Context, Result}` at :149). Run: `cargo build -p overmind` — Expected: exit 0.

- [ ] **Step 6 — commit.**
  - Run: `git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke add crates/master/src/plan_gate.rs && git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke commit -m "Issue 64: plan_gate — write_all_cooldown_pending + dispatch_once_with_pending orchestrator (Task 4)"`

## Task 5: integration test `all_cooldown_lifecycle.rs` (AC1/AC2/AC3/AC4/AC6)

**Files:**
- Create `crates/master/tests/all_cooldown_lifecycle.rs` — NEW integration test over a real temp `StateStore` + a tmp `MasterConfig` + a test-local `WorkpadStore`/`ReadyCandidateSource` fake (the #62-D4/#63-CRIT-3 lesson: the crate's `#[cfg(test)]` fakes are INVISIBLE to integration crates — ship test-local fakes).

- [ ] **Step 1 — write the integration test file.** Create `crates/master/tests/all_cooldown_lifecycle.rs` with EXACTLY:

```rust
//! Issue 64 (Task 5) — all-accounts-cooling-down pending state + manual
//! account ops, over a real temp StateStore + a tmp MasterConfig + a
//! test-local WorkpadStore/ReadyCandidateSource fake. Proves:
//! - AC1: all-cooldown -> WorkpadState::Pending with current stage,
//!   stage attempt, sanitized alias/group summaries, earliest
//!   cooldown_until (= next_retry_at), and operator options.
//! - AC2: dispatch excludes the cooled job (zero leases) and, once one
//!   cooldown is cleared, the FROZEN Tier-A promotion resumes the OLDER
//!   pending job before a NEWER ready issue.
//! - AC3: a HARD non-cooldown exclusion (disabled account) produces a
//!   DISTINCT blocked outcome (account_selections.outcome_kind='blocked'
//!   + no_selection_reason) and NO all-cooldown Workpad.
//! - AC4: manual account ops update DB state + append AccountUpdated
//!   audit with closed actor kind, NULL actor id, timestamp, old/new
//!   state, sanitized reason.
//! - AC6: no raw account_id / credential_ref / provider blob / email /
//!   billing in the Workpad body.

use std::io::Write as _;

use overmind::accounts::{AccountSnapshotInput, AuditActorKind};
use overmind::dispatch::{DispatchAction, NoEligibleKind, ReadyCandidateSource};
use overmind::plan_gate::{dispatch_once_with_pending, write_all_cooldown_pending};
use overmind::state::{AccountEnableOutcome, JobRow, StateStore};
use overmind::token_classifier::CooldownRecordInput;
use overmind::workpad::{extract_json_block, WorkpadComment, WorkpadStore};

// CRIT-3 / #62 D4 lesson: workpad::FakeWorkpadStore is #[cfg(test)] inside
// workpad.rs so INVISIBLE here. Ship a test-local fake mirroring
// workpad.rs:413-438 exactly. async-trait is a workspace dep
// (dispatch_lifecycle.rs/handoff_lifecycle.rs already use it).
struct FakeWp(
    std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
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
impl WorkpadStore for FakeWp {
    async fn find(&self, issue: u64) -> anyhow::Result<Option<WorkpadComment>> {
        Ok(self.0.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> anyhow::Result<WorkpadComment> {
        let id = self
            .1
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.0.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> anyhow::Result<()> {
        let mut g = self.0.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .ok_or_else(|| anyhow::anyhow!("fake: update of unknown Workpad"))?;
        c.body = body.to_string();
        Ok(())
    }
}

struct Src(Vec<u64>);
#[async_trait::async_trait]
impl ReadyCandidateSource for Src {
    async fn list_ready(&self) -> anyhow::Result<Vec<u64>> {
        Ok(self.0.clone())
    }
}

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn mk_cfg(max_lanes: u32) -> (tempfile::NamedTempFile, overmind::config::MasterConfig) {
    let body = format!(
        r#"
master:
  bind_addr: "0.0.0.0:8080"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"
  nfs_export: "/srv/overmind"
  nfs_host: "localhost"
workers:
  - id: worker-01
    host: localhost
    ssh_user: overmind
    os: ubuntu
    max_lanes: {max_lanes}
    enabled: true
"#
    );
    let mut f = tempfile::NamedTempFile::new().expect("tmp yaml");
    f.write_all(body.as_bytes()).expect("write yaml");
    let cfg = overmind::config::load_from_path(f.path()).expect("load cfg");
    (f, cfg)
}

fn acct(id: &str, group: &str, enabled: bool) -> AccountSnapshotInput {
    AccountSnapshotInput {
        account_id: id.to_string(),
        alias: format!("{id}-alias"),
        group: group.to_string(),
        provider: "claude".to_string(),
        credential_ref: "env:CLAUDE_TOKEN".to_string(),
        enabled,
        weight: 1,
        max_concurrent_leases: 2,
    }
}

fn job_row(issue: i64, created_at: &str) -> JobRow {
    JobRow {
        job_id: format!("job-{issue}"),
        attempt_id: format!("job-{issue}-att-1"),
        issue_number: issue,
        state: "executing".to_string(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-seed".to_string(),
        lane: "lane-0".to_string(),
        stage: "execute".to_string(),
        workpad_comment_id: format!("100{issue}"),
        created_at: created_at.to_string(),
        updated_at: created_at.to_string(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: None,
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

// MAJOR-2: a job at a NON-execute stage, to prove AC1's "current
// stage" rides the `offending` free-text prefix (the FROZEN #63
// `WorkpadClaim.stage` is always "execute" — plan_gate.rs:1484).
fn job_row_stage(issue: i64, created_at: &str, stage: &str) -> JobRow {
    JobRow {
        stage: stage.to_string(),
        ..job_row(issue, created_at)
    }
}

const NOW: &str = "2026-05-19T00:00:00.000Z";

fn count(db: &std::path::Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).expect("open db");
    conn.query_row(sql, [], |r| r.get(0)).expect("count")
}

/// AC1 + AC6: two cooled accounts, one claimed job -> Pending Workpad
/// with sanitized summaries, next_retry_at, operator options; no leak.
#[tokio::test]
async fn all_cooldown_writes_sanitized_pending_workpad() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "team-a", true), acct("acct-b", "team-b", true)],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    for (a, until) in [
        ("acct-a", "2099-01-01T00:00:00.000Z"),
        ("acct-b", "2099-06-01T00:00:00.000Z"),
    ] {
        store
            .record_cooldown(
                &CooldownRecordInput {
                    account_id: a.to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: NOW.to_string(),
                    cooldown_until: until.to_string(),
                    clamp_evidence: None,
                },
                // raw evidence -> restricted file only, NOT a column.
                Some("raw provider 429 quota=999 billing acct=secret"),
                NOW,
            )
            .await
            .unwrap();
    }
    let job = job_row(64, NOW);
    store.claim_job(&job).await.unwrap();
    let wp = FakeWp::new();
    write_all_cooldown_pending(&wp, &store, &job, NOW)
        .await
        .unwrap();
    let c = wp.find(64).await.unwrap().expect("workpad");
    let v: serde_json::Value =
        serde_json::from_str(&extract_json_block(&c.body).unwrap()).unwrap();
    assert_eq!(v["state"], "pending");
    assert_eq!(v["reason"], "all_accounts_cooling_down");
    let off = v["offending"].as_str().unwrap();
    // CRIT-2: the AGGREGATE offending fits the FROZEN 256 bound and
    // carries BOTH sanitized aliases + BOTH groups (no silent drop, no
    // overflow marker — 2-account line is exactly 189 chars). D11.
    assert!(off.len() <= 256, "AC1/D11 offending <=256: {}", off.len());
    assert!(off.contains("acct-a-alias"), "AC1 sanitized alias A: {off}");
    assert!(off.contains("acct-b-alias"), "AC1 sanitized alias B (no silent drop): {off}");
    assert!(off.contains("team-a") && off.contains("team-b"), "AC1 both groups: {off}");
    assert!(
        !off.contains("(+") && !off.contains(" more)"),
        "no overflow marker for 2 accounts: {off}"
    );
    assert!(off.contains("stage=execute"), "AC1 current stage: {off}");
    assert!(
        off.contains(&format!("attempt={}", job.attempt_id)),
        "AC1 stage attempt: {off}"
    );
    assert!(
        off.contains("next_retry_at=2099-01-01T00:00:00.000Z"),
        "AC1 next_retry_at in offending head (= earliest cooldown_until): {off}"
    );
    // CRIT-1: the ~194-char human_action survives the FROZEN 256 bound
    // UNCHANGED (no run of spaces); the asserted tokens land (0-based,
    // with `2099-01-01T00:00:00.000Z`): `next_retry_at` @27-40,
    // timestamp @41-65, `cooldown-clear` @103-117, `account-enable`
    // @146-160 — ALL well inside 256. (Arithmetic also in Task 4.)
    let ha = v["human_action"].as_str().unwrap();
    assert!(ha.len() <= 256, "CRIT-1 human_action <=256 post-bound: {}", ha.len());
    assert!(
        ha.contains("2099-01-01T00:00:00.000Z"),
        "AC1 next_retry_at = earliest cooldown_until: {ha}"
    );
    assert!(
        ha.contains("account-enable") && ha.contains("cooldown-clear"),
        "AC1 operator options listed (both survive the 256 cap): {ha}"
    );
    // AC6: no raw account_id / credential / provider-blob / billing.
    for leak in [
        "\"account_id\"",
        "env:CLAUDE_TOKEN",
        "quota=999",
        "billing acct=secret",
        "raw provider 429",
    ] {
        assert!(!c.body.contains(leak), "AC6 leak {leak:?} in: {}", c.body);
    }
}

/// CRIT-2 regression: the spec's OWN >=2-account scenario MUST keep
/// BOTH per-account sanitized aliases (+ both groups) in the
/// post-bound `offending` — the old `summaries.join(" ; ")` design
/// silently truncated account-B past the FROZEN 256-cap. Arithmetic
/// for job_row(66) (attempt "job-66-att-1", stage "execute", both
/// 24-char RFC3339 timestamps, groups team-a,team-b, aliases
/// acct-a-alias,acct-b-alias): the full aggregate line is exactly 189
/// chars <= 256 ⇒ NOTHING dropped, NO `(+k more)` marker (D11).
#[tokio::test]
async fn all_cooldown_keeps_both_aliases_for_two_accounts() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "team-a", true), acct("acct-b", "team-b", true)],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    for (a, until) in [
        ("acct-a", "2099-01-01T00:00:00.000Z"),
        ("acct-b", "2099-06-01T00:00:00.000Z"),
    ] {
        store
            .record_cooldown(
                &CooldownRecordInput {
                    account_id: a.to_string(),
                    provider: "claude".to_string(),
                    classifier_reason: "rate_limited".to_string(),
                    confidence: "high".to_string(),
                    source: "http_status".to_string(),
                    stage_attempt_id: None,
                    cooldown_started_at: NOW.to_string(),
                    cooldown_until: until.to_string(),
                    clamp_evidence: None,
                },
                None,
                NOW,
            )
            .await
            .unwrap();
    }
    let job = job_row(66, NOW);
    store.claim_job(&job).await.unwrap();
    let wp = FakeWp::new();
    write_all_cooldown_pending(&wp, &store, &job, NOW)
        .await
        .unwrap();
    let c = wp.find(66).await.unwrap().expect("workpad");
    let v: serde_json::Value =
        serde_json::from_str(&extract_json_block(&c.body).unwrap()).unwrap();
    let off = v["offending"].as_str().unwrap();
    assert!(off.len() <= 256, "D11 offending <=256: {} ({off})", off.len());
    assert!(off.contains("acct-a-alias"), "CRIT-2 alias A kept: {off}");
    assert!(
        off.contains("acct-b-alias"),
        "CRIT-2 alias B kept (regression: was silently truncated): {off}"
    );
    assert!(
        off.contains("team-a") && off.contains("team-b"),
        "CRIT-2 both groups kept: {off}"
    );
    assert!(
        !off.contains("(+") && !off.contains(" more)"),
        "CRIT-2 no overflow marker — both fit at 2 accounts: {off}"
    );
}

/// MAJOR-2: AC1's "current stage" rides the `offending` free-text
/// `stage=<job.stage>` prefix, NOT the FROZEN-#63
/// `WorkpadClaim.stage="execute"` hardcode (plan_gate.rs:1484). Prove
/// it with a job whose stage is "plan" (NOT "execute") so the
/// requirement is genuinely exercised, not coincidentally green from
/// an at-execute test job (D12).
#[tokio::test]
async fn all_cooldown_offending_carries_non_execute_stage() {
    let (_dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a", "team-a", true)], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    store
        .record_cooldown(
            &CooldownRecordInput {
                account_id: "acct-a".to_string(),
                provider: "claude".to_string(),
                classifier_reason: "rate_limited".to_string(),
                confidence: "high".to_string(),
                source: "http_status".to_string(),
                stage_attempt_id: None,
                cooldown_started_at: NOW.to_string(),
                cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                clamp_evidence: None,
            },
            None,
            NOW,
        )
        .await
        .unwrap();
    let job = job_row_stage(67, NOW, "plan");
    store.claim_job(&job).await.unwrap();
    let wp = FakeWp::new();
    write_all_cooldown_pending(&wp, &store, &job, NOW)
        .await
        .unwrap();
    let c = wp.find(67).await.unwrap().expect("workpad");
    let v: serde_json::Value =
        serde_json::from_str(&extract_json_block(&c.body).unwrap()).unwrap();
    let off = v["offending"].as_str().unwrap();
    assert!(off.len() <= 256, "D11 offending <=256: {}", off.len());
    assert!(
        off.contains("stage=plan"),
        "MAJOR-2: AC1 current stage carried via offending prefix (NOT the frozen execute hardcode): {off}"
    );
    assert!(
        !off.contains("stage=execute"),
        "MAJOR-2: offending stage is the job's stage, not the frozen claim stage: {off}"
    );
    // The job DID lease (claimed) so AC1 "stage attempt" is the
    // durable attempt id, not "none".
    assert!(
        off.contains(&format!("attempt={}", job.attempt_id)),
        "AC1 stage attempt carried: {off}"
    );
}

/// AC2: cooled job is excluded (zero leases); after clearing ONE
/// cooldown the FROZEN Tier-A promotion resumes the OLDER pending job
/// (issue 81, claimed earlier) before the NEWER ready issue (82).
#[tokio::test]
async fn dispatch_resumes_older_pending_before_newer_ready_after_clear() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a", "team-a", true)], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    store
        .record_cooldown(
            &CooldownRecordInput {
                account_id: "acct-a".to_string(),
                provider: "claude".to_string(),
                classifier_reason: "rate_limited".to_string(),
                confidence: "high".to_string(),
                source: "http_status".to_string(),
                stage_attempt_id: None,
                cooldown_started_at: NOW.to_string(),
                cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                clamp_evidence: None,
            },
            None,
            NOW,
        )
        .await
        .unwrap();
    // issue 81 is the OLDER claimed job; it becomes all-cooldown pending.
    let j81 = job_row(81, "2026-05-19T00:00:00.000Z");
    store.claim_job(&j81).await.unwrap();
    let (_f, cfg) = mk_cfg(1);
    let wp = FakeWp::new();
    // Round 1: only issue 81 ready, account cooled -> all-cooldown
    // pending, zero leases (AC2 exclude).
    let src1 = Src(vec![81]);
    let (plan1, _s1) = dispatch_once_with_pending(&cfg, &store, &src1, &wp, NOW)
        .await
        .unwrap();
    assert!(
        plan1.actions.iter().any(|a| matches!(
            a,
            DispatchAction::NoEligibleAccount {
                issue_number: 81,
                outcome: NoEligibleKind::AllCooldown,
                ..
            }
        )),
        "issue 81 all-cooldown: {plan1:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM account_leases"),
        0,
        "AC2: zero leases while all-cooled"
    );
    assert_eq!(
        store.find_job_by_issue(81).await.unwrap().unwrap().state,
        "pending",
        "issue 81 parked pending"
    );
    // Clear the cooldown; later round has BOTH the older pending 81 and
    // a newer ready 82. The FROZEN Tier-A promotion (parked_all_cooldown
    // && any_account_not_cooldown) must Start 81 before 82 with one lane.
    store
        .clear_cooldown("acct-a", AuditActorKind::Operator, NOW, None)
        .await
        .unwrap();
    let later = "2026-05-19T02:00:00.000Z";
    let src2 = Src(vec![81, 82]);
    let (plan2, _s2) = dispatch_once_with_pending(&cfg, &store, &src2, &wp, later)
        .await
        .unwrap();
    let started_81 = plan2.actions.iter().any(|a| {
        matches!(a, DispatchAction::Start { issue_number: 81, .. })
    });
    let started_82 = plan2.actions.iter().any(|a| {
        matches!(a, DispatchAction::Start { issue_number: 82, .. })
    });
    assert!(started_81, "AC2: older pending issue 81 resumed first: {plan2:?}");
    assert!(
        !started_82,
        "AC2: newer ready 82 NOT started before the resumed pending 81 (one lane): {plan2:?}"
    );
}

/// AC3: a HARD non-cooldown exclusion (the only account disabled) is a
/// DISTINCT blocked outcome — account_selections.outcome_kind='blocked'
/// with a no_selection_reason, and NO all-cooldown Workpad written.
#[tokio::test]
async fn disabled_account_is_blocked_not_all_cooldown() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(
            &[acct("acct-a", "team-a", false)],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
    let j = job_row(70, NOW);
    store.claim_job(&j).await.unwrap();
    let (_f, cfg) = mk_cfg(4);
    let wp = FakeWp::new();
    let src = Src(vec![70]);
    let (plan, _s) = dispatch_once_with_pending(&cfg, &store, &src, &wp, NOW)
        .await
        .unwrap();
    assert!(
        plan.actions.iter().any(|a| matches!(
            a,
            DispatchAction::NoEligibleAccount {
                issue_number: 70,
                outcome: NoEligibleKind::Blocked,
                ..
            }
        )),
        "AC3: disabled-only -> Blocked, not AllCooldown: {plan:?}"
    );
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_selections WHERE outcome_kind='blocked' AND no_selection_reason IS NOT NULL"
        ),
        1,
        "AC3: a distinct blocked selection audit row with a reason"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_selections WHERE outcome_kind='all_cooldown'"
        ),
        0,
        "AC3: NOT recorded as all_cooldown"
    );
    // AC3: NO all-cooldown Workpad for the blocked case.
    let c = wp.find(70).await.unwrap();
    let has_all_cd = c
        .map(|c| c.body.contains("all_accounts_cooling_down"))
        .unwrap_or(false);
    assert!(!has_all_cd, "AC3: no all-cooldown Workpad for a blocked exclusion");
}

/// AC4: manual account ops flip DB state + append an AccountUpdated
/// audit (closed actor kind, NULL actor id, timestamp, old/new state,
/// sanitized reason). reset-health is a composite clear-cooldown+enable.
#[tokio::test]
async fn manual_ops_update_state_and_append_audit() {
    let (dir, url) = tmp_url();
    let store = StateStore::open(&url).await.unwrap();
    store
        .sync_accounts(&[acct("acct-a", "team-a", true)], AuditActorKind::Master, NOW)
        .await
        .unwrap();
    // disable
    assert_eq!(
        store
            .set_account_enabled("acct-a", false, AuditActorKind::Operator, NOW, None)
            .await
            .unwrap(),
        AccountEnableOutcome::Changed
    );
    assert!(!store.get_account_snapshot("acct-a").await.unwrap().unwrap().enabled);
    let detail = store
        .latest_audit_detail_for_account("acct-a")
        .await
        .unwrap()
        .expect("detail");
    assert!(detail.contains("enabled true->false"), "AC4 old/new: {detail:?}");
    assert_ne!(detail, "[redacted]");
    let db = dir.path().join("state.db");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM account_audit_events WHERE event_kind='account_updated' AND actor_kind='operator' AND actor_id IS NULL"
        ),
        1,
        "AC4: AccountUpdated audit, operator actor, NULL actor id"
    );
    // reset-health composite (cooldown then enable). Seed a cooldown so
    // clear has something to do.
    store
        .record_cooldown(
            &CooldownRecordInput {
                account_id: "acct-a".to_string(),
                provider: "claude".to_string(),
                classifier_reason: "rate_limited".to_string(),
                confidence: "high".to_string(),
                source: "http_status".to_string(),
                stage_attempt_id: None,
                cooldown_started_at: NOW.to_string(),
                cooldown_until: "2099-01-01T00:00:00.000Z".to_string(),
                clamp_evidence: None,
            },
            None,
            NOW,
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .clear_cooldown("acct-a", AuditActorKind::Operator, NOW, None)
            .await
            .unwrap(),
        overmind::token_classifier::CooldownClearOutcome::Cleared
    ));
    assert_eq!(
        store
            .set_account_enabled("acct-a", true, AuditActorKind::Operator, NOW, None)
            .await
            .unwrap(),
        AccountEnableOutcome::Changed
    );
    assert!(store.get_account_snapshot("acct-a").await.unwrap().unwrap().enabled);
    assert!(
        store
            .active_cooldown_for("acct-a", NOW)
            .await
            .unwrap()
            .is_none(),
        "AC4: reset-health cleared the cooldown"
    );
}
```

- [ ] **Step 2 — run; expect PASS.**
  - Run: `cargo test -p overmind --test all_cooldown_lifecycle`
  - Expected: `test result: ok. 6 passed` (`all_cooldown_writes_sanitized_pending_workpad`, `all_cooldown_keeps_both_aliases_for_two_accounts` [CRIT-2 regression], `all_cooldown_offending_carries_non_execute_stage` [MAJOR-2], `dispatch_resumes_older_pending_before_newer_ready_after_clear`, `disabled_account_is_blocked_not_all_cooldown`, `manual_ops_update_state_and_append_audit`).

- [ ] **Step 3 — recurring-defect sweep.** defect (c): every `use` at the top of the new test file is referenced (`AccountEnableOutcome`, `DispatchAction`, `NoEligibleKind`, `ReadyCandidateSource`, `dispatch_once_with_pending`, `write_all_cooldown_pending`, `JobRow`, `StateStore`, `CooldownRecordInput`, `extract_json_block`, `WorkpadComment`, `WorkpadStore`, `AccountSnapshotInput`, `AuditActorKind`, `Write`). Run: `cargo clippy -p overmind --test all_cooldown_lifecycle -- -D warnings` — Expected: exit 0 (no unused import).

- [ ] **Step 4 — commit.**
  - Run: `git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke add crates/master/tests/all_cooldown_lifecycle.rs && git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke commit -m "Issue 64: all_cooldown_lifecycle integration — AC1/AC2/AC3/AC4/AC6 (Task 5)"`

## Task 6: `scripts/test/slice64_e2e.sh` final 2b smoke + ALL gates + freeze-proof

**Files:**
- Create `scripts/test/slice64_e2e.sh` — NEW, mirroring `scripts/test/slice63_e2e.sh` verbatim in structure (`set -Eeuo pipefail`, `OVERMIND_E2E` gate + self-skip, the integration tests as behavioural proof via `if ! ( cd "$ROOT" && cargo test … ); then fail; fi`, the frozen-file `git -C "$ROOT" diff --stat origin/main` freeze-proof, the `cargo test … schema …` v7 probe, wall-clock <720s, `[slice64_e2e] ALL OK`). SC2015-clean: NEVER `cd X && cmd … || true`; use `git -C` and `if ! ( cd "$ROOT" && cmd ); then fail; fi`.

- [ ] **Step 1 — write the script.** Create `scripts/test/slice64_e2e.sh` with EXACTLY:

```bash
#!/usr/bin/env bash
# Issue 64 (Phase 2b/Slice 6) — FINAL Phase-2b smoke: all-accounts-
# cooling-down pending state, sanitized Workpad evidence, minimal manual
# account ops, account-aware parallelism + cooldown resilience, with the
# Phase-2a reviewable-PR contract byte-frozen. Deterministic + offline.
#
# AC1: all-cooldown -> WorkpadState::Pending w/ stage, stage attempt,
#   sanitized alias/group summaries, earliest cooldown_until,
#   next_retry_at, operator options (all_cooldown_lifecycle integration).
# AC2: dispatch excludes the cooled job (zero leases); after clearing a
#   cooldown the FROZEN Tier-A promotion resumes the OLDER pending job
#   before the NEWER ready issue (all_cooldown_lifecycle integration).
# AC3: a HARD non-cooldown exclusion (disabled account) -> DISTINCT
#   blocked outcome, NOT all-cooldown (all_cooldown_lifecycle).
# AC4: manual account ops update DB state + append AccountUpdated audit
#   (closed actor kind, NULL actor id, ts, old/new state, sanitized
#   reason) — all_cooldown_lifecycle + the cli.rs verb tests.
# AC5: account-aware parallelism + token-exhaustion reroute + safe
#   handoff + all-cooldown pending proven by the #62 dispatch_lifecycle
#   + #63 handoff_lifecycle + #64 all_cooldown_lifecycle integration
#   suites run together here as the behavioural proof.
# AC6: no raw account_id / credential_ref / provider blob / billing /
#   email in the Workpad body (all_cooldown_lifecycle AC6 asserts).
# AC7: Phase-2a reviewable-PR path byte-frozen + #59/#60/#61/#62/#63
#   leaves frozen; state.rs additive-only; schema_version == 7.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice64_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice64_e2e] $*"; }
fail() { echo "[slice64_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice64_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1-AC6: the all_cooldown_lifecycle integration test is the
# offline, deterministic, fake-free behavioural proof (real temp
# StateStore + tmp MasterConfig + test-local Workpad fake).
if ! ( cd "$ROOT" && cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "all_cooldown_lifecycle integration test failed (AC1-AC4/AC6 behavioural gate)"
fi
ok "AC1-AC6 all_cooldown_lifecycle integration green (pending/exclude/blocked/manual-ops/no-leak)"

# --- AC4: the manual account CLI verbs (real overmind binary).
# (cargo test accepts one TESTNAME filter; run the three verbs sequentially)
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test cli account_disable_then_enable_exit_0_with_lines >/dev/null 2>&1 && \
    cargo test -p overmind --test cli account_disable_idempotent_unchanged_exits_0 >/dev/null 2>&1 && \
    cargo test -p overmind --test cli account_reset_health_exits_0 >/dev/null 2>&1 ); then
  fail "manual account CLI verb tests failed (AC4)"
fi
ok "AC4 manual account CLI verbs green (account-disable/enable/reset-health)"

# --- AC5: account-aware parallelism + cooldown reroute + safe handoff +
# all-cooldown pending — the #62/#63/#64 integration suites together.
if ! ( cd "$ROOT" && cargo test -p overmind --test dispatch_lifecycle --test handoff_lifecycle --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "combined dispatch+handoff+all-cooldown integration failed (AC5)"
fi
ok "AC5 account-aware parallelism + reroute/handoff + all-cooldown resilience green"

# --- AC7 + freeze: Phase-2a reviewable-PR + #59/#60/#61/#62/#63 leaves
# byte-frozen vs origin/main.
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/stage.rs crates/master/src/pr_lifecycle.rs \
  crates/master/src/dispatch_guard.rs crates/master/src/workpad.rs \
  crates/master/src/claim.rs crates/master/src/lane.rs)"
[[ -z "$CHANGED" ]] || fail "Phase-2a modules changed (AC7 + freeze): $CHANGED"
ok "AC7 Phase-2a (incl. pr_lifecycle.rs) byte-unchanged"

FROZEN="$(git -C "$ROOT" diff origin/main -- \
  crates/master/src/accounts.rs crates/master/src/token_classifier.rs \
  crates/master/src/account_selector.rs crates/master/src/dispatch.rs \
  crates/master/src/execute_handoff.rs crates/master/src/workflow.rs)"
[[ -z "$FROZEN" ]] || fail "#59/#60/#61/#62/#63 frozen leaves changed: $FROZEN"
ok "freeze accounts/token_classifier/account_selector/dispatch/execute_handoff/workflow byte-unchanged"

# state.rs must be ADDITIVE-only — no DROP/DELETE and the schema stays
# at v7 (NO v8 migration; #64 reuses accounts.enabled — see plan D1).
STDIFF="$(git -C "$ROOT" diff origin/main -- crates/master/src/state.rs)"
if echo "$STDIFF" | grep -qE 'DROP TABLE|DROP COLUMN|DELETE FROM'; then
  fail "state.rs has a DESTRUCTIVE change (must be additive only)"
fi
if echo "$STDIFF" | grep -qE 'MIGRATIONS.*\(\s*8\s*,|\(\s*8\s*,\s*$'; then
  fail "state.rs added a v8 migration (plan D1: NO v8 — reuse accounts.enabled)"
fi
ok "freeze state.rs additive-only (no destructive change, no v8 migration)"

# schema_version == 7 from a fresh migrated DB (the #63 v7 probe is
# unchanged by #64; this single cargo-test probe IS the schema proof).
if ! ( cd "$ROOT" && cargo test -p overmind --lib state::v3_tests::migration_v7_creates_handoff_schema_additively >/dev/null 2>&1 ); then
  fail "migration v7 schema test failed (schema_version must be 7)"
fi
ok "schema_version == 7 (migration_v7_creates_handoff_schema_additively green)"

# Phase-2a non-regression: slice51_e2e is the authoritative Phase-2a
# dispatch-guard + reviewable-PR smoke (slice45_e2e pre-dates the
# dispatch_guard added in Issue #51 and its case-3 re-claim check is
# superseded by slice51 AC3; slice51 is the canonical gate).
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard contract preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice64_e2e] ALL OK"
```

- [ ] **Step 2 — mark executable + run it.**
  - Run: `chmod +x /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke/scripts/test/slice64_e2e.sh && ( cd /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke && OVERMIND_E2E=1 bash scripts/test/slice64_e2e.sh )`
  - Expected: ends with `[slice64_e2e] ALL OK`, exit 0.

- [ ] **Step 3 — the EXACT CI shellcheck command (the local per-task gates miss it).**
  - Run: `( cd /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke && shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh )`
  - Expected: exit 0, EMPTY output. (The new script has no `cd X && cmd … || true`; every `cd` is inside an `if ! ( cd "$ROOT" && cmd ); then fail; fi` subshell — SC2015-clean.)

- [ ] **Step 4 — `cargo fmt --check` (authoritative — per-task gates do NOT run fmt; defect (d)).**
  - Run: `( cd /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke && cargo fmt --check )`
  - Expected: exit 0, EMPTY. If it reports diffs, run `cargo fmt` from the worktree, re-run `cargo fmt --check` (exit 0), then `git add -A` the reformatted files (state.rs/main.rs/plan_gate.rs/tests) before the final commit.

- [ ] **Step 5 — workspace clippy (`-D warnings`; defect (c)/(d) — per-task gates miss workspace clippy).**
  - Run: `( cd /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke && cargo clippy --workspace --all-targets -- -D warnings )`
  - Expected: exit 0. (No unused `use`; no `clippy::doc_lazy_continuation` — no doc line starts with `+ `/`- `/`* `; no `clippy::doc_markdown` — `(#NN)` appears only mid-sentence, never at a wrapped-line start.) Fix any reported lint inline, re-run until exit 0.

- [ ] **Step 6 — full workspace test (the load-sensitive flake caveat).**
  - Run: `( cd /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke && cargo test --workspace --no-fail-fast )`
  - Expected: all green. KNOWN load-sensitive flake `crates/master/tests/heartbeat_db.rs::run_reaper_ticks_at_configured_interval` — if it is the SOLE failure, re-run it isolated: `( cd /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke && cargo test -p overmind --test heartbeat_db run_reaper_ticks_at_configured_interval )`; a green isolated re-run is NOT a regression. Any OTHER failure is a real regression — fix before proceeding.

- [ ] **Step 7 — freeze-proof must be EMPTY.**
  - Run: `git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke --no-pager diff origin/main --stat -- crates/master/src/account_selector.rs crates/master/src/token_classifier.rs crates/master/src/accounts.rs crates/master/src/dispatch.rs crates/master/src/execute_handoff.rs crates/master/src/workflow.rs crates/master/src/stage.rs crates/master/src/pr_lifecycle.rs crates/master/src/workpad.rs crates/master/src/dispatch_guard.rs crates/master/src/claim.rs crates/master/src/lane.rs`
  - Expected: EMPTY output (zero frozen files changed). If non-empty, REVERT the unintended change before the final commit — the plan is wrong if any frozen file differs.

- [ ] **Step 8 — final commit.**
  - Run: `git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke add scripts/test/slice64_e2e.sh && git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke add -A && git -C /home/cisco/overmind/.claude/worktrees/issue-64-all-cooldown-final-smoke commit -m "Issue 64: slice64_e2e final 2b smoke + ALL gates green + freeze-proof + Phase-2a non-regression (Task 6)"`

## Execution-discovered plan defects

This plan was authored against the real `origin/main` (`cf02514`) source — every signature, line ref, SQL idiom, and test-harness shape below was grounded by reading the actual files (state.rs, dispatch.rs, plan_gate.rs, dispatch_guard.rs, account_selector.rs, token_classifier.rs, accounts.rs, workpad.rs, main.rs, the integration harnesses, slice63_e2e.sh). Pre-execution adversarial-review provenance:

> **Pre-execution adversarial-review revision (provenance — NOT execution entries).** This plan was revised IN PLACE before any execution per an adversarial review that verified each finding against the real source. The following fixes were applied to the Design decisions, the affected Task steps' code, the AC→Task table, and the test assertions (no `D1..`-style execution entries are added here — execution has NOT happened):
> - **CRIT-1** — the FROZEN `bounded_master_detail` hard 256-cap (token_classifier.rs:427-435) truncated the old 344-char `human_action` past `account-enable`/`cooldown-clear`, so Task-5 AC1 could never reach GREEN. `human_action` rewritten to the ~194-char form ("All accounts cooling down. next_retry_at <ts>. Resumes automatically; or `overmind cooldown-clear --account <id>` / `overmind account-enable --account <id>` to resume sooner.") — full string survives 256 UNCHANGED; post-bound offsets (with `2099-01-01T00:00:00.000Z`): `next_retry_at`@27-40, ts@41-65, `cooldown-clear`@103-117, `account-enable`@146-160. Applied to Design D11, Task 4 (code + fn doc + comment with the arithmetic), Task 5 AC1 assertion.
> - **CRIT-2** — the old `summaries.join(" ; ")` of ~161-char `sanitize_cooldown_summary` lines + a ~58-char prefix overflowed the 256-cap for the spec's OWN ≥2-account scenario (account-B silently dropped). `offending` redesigned to a CONCISE AGGREGATE `stage=.. attempt=.. cooling=.. earliest_until=.. next_retry_at=.. disabled=.. groups=<sorted,distinct,sanitized> aliases=<sorted,distinct,sanitized,cap+(+k more)>` (2-account line exactly 189 chars ⇒ both aliases+groups survive, NO marker); cap appends an explicit `(+k more)` overflow marker, NEVER a silent drop; full per-account detail stays in the DB + restricted artifacts. Applied to Design D11, Task 4 (code + fn doc + comment), Task 5 AC1 assertion + the NEW regression `all_cooldown_keeps_both_aliases_for_two_accounts`.
> - **MAJOR-1** — corrected the AC2 mechanism/line citations against the real `dispatch.rs`/`dispatch_guard.rs`: Round-1 `RejectActiveJob`+`!job_has_active_lease`→Tier-A (dispatch.rs:228-244)→`NoEligibleAllCooldown`⇒`NoEligibleKind::AllCooldown` (dispatch.rs:391-401), audited `outcome_kind="all_cooldown"` (dispatch.rs:779-784); the LOAD-BEARING `set_job_state(...,"pending",...)` makes Round-2 `pending`→`RejectWorkpadOccupied` (dispatch_guard.rs:97-99); the `parked_all_cooldown && any_account_not_cooldown` gate (dispatch.rs:245-258, prior selection re-read at dispatch.rs:648-655) + Tier-A-before-Tier-B walk (dispatch.rs:295-307) resume older pending first. Applied to Architecture (line ~7), Design D3 + the new fn doc (explicit LOAD-BEARING sentence: drop ⇒ stuck `executing`→`RejectActiveJob` forever; dispatch.rs stays byte-FROZEN), the Execution-discovered REUSE bullet, Self-Review AC2.
> - **MAJOR-2** — the FROZEN #63 `WorkpadClaim.stage="execute"` hardcode (plan_gate.rs:1484) means AC1's "current stage / stage attempt" must ride the `offending` free-text prefix (`stage=<job.stage>` + `attempt=<id|none>`; a never-leased job honestly has `attempt=none`). Documented as an honest #63 deferral (NOT a silent cut). Applied to Design D12, Task 4 (fn doc + `attempt`/`stage` prefix code), the NEW Task-5 test `all_cooldown_offending_carries_non_execute_stage` (asserts post-bound `offending` contains `stage=plan` for a `stage="plan"` job).
> - **MINOR-1** — Task 3 Files line ref changed from "AFTER `cooldown_clear_no_active_cooldown_exits_0` (ends ~cli.rs:1310)" / "place after the last `cooldown_clear_*`" to "APPEND at the END of `crates/master/tests/cli.rs` (~1605 lines — end-of-file is unambiguous)". Applied to Task 3 Files + Step 1.
> - **MINOR-2** — Task 4 test #2's comment "one enabled worker (1 lane)" contradicted the YAML `max_lanes: 4`; the comment now states `max_lanes: 4` and that lanes are not the binding constraint (the single cooled account is). Applied to Task 4 Step 1.
> - **MINOR-3** — dropped the redundant `WorkpadStore` from the Task-4 test `use crate::workpad::{…}` (already in scope via `use super::*;`); the import is now `{extract_json_block, FakeWorkpadStore}`. Applied to Task 4 Step 1.
>
> The plan==code convention still applies for ACTUAL execution discoveries below. Execution MAY append `D1`, `D2`, … entries when a fresh subagent finds a plan defect during a task; each entry: the defect, the fix applied in BOTH the code AND this plan, and the task it was found in.

- The all-cooldown vs blocked decision is REUSED from the FROZEN #61 `account_selector::select_account` (account_selector.rs:243-417 — `NoEligibleAllCooldown` at :299, `NoEligibleBlocked` at :339) + #62 `dispatch_once`, which maps `SelectionOutcome::NoEligibleAllCooldown`/`NoEligibleBlocked` to `DispatchAction::NoEligibleAccount{outcome:NoEligibleKind::AllCooldown|Blocked}` at dispatch.rs:391-411 and records the `account_selections` audit row (`outcome_kind` "all_cooldown"/"blocked") at dispatch.rs:758-797 — NOT re-implemented (HARD invariant 3).
- The all-cooldown→Workpad write reuses the EXISTING `pub(crate) write_master_pending_workpad` (plan_gate.rs:1468) via a NEW `pub` caller in the same crate (D3), because dispatch.rs is byte-frozen and the writer is `pub(crate)`.
- NO v8 migration: `accounts.enabled` already exists (v4 DDL state.rs:2298); reset-health is composite clear-cooldown+enable; the entire v7-literal assertion inventory is untouched (D1).
- Recurring-defect pre-emption is baked into the task steps: **(a)** no struct field is added to any exhaustive-literal struct (a new LOCAL `AccountEnableOutcome` enum is the only new type; Tasks 1/2/4 include an explicit `cargo build` provenance check); **(b)** every new doc comment was authored so no line starts with `+ `/`- `/`* ` and `(#NN)` only appears mid-sentence (Task 6 Step 5 is the authoritative clippy gate); **(c)** new test files reference every `use` (Task 5 Step 3 + Task 6 Step 5 enforce); **(d)** code blocks here are LOGICAL not rustfmt-exact — Task 6's `cargo fmt --check` (Step 4) + workspace clippy (Step 5) are authoritative, the per-task gates deliberately do NOT run fmt/workspace-clippy.

Execution MAY append `D1..` entries below as real execution-discovered defects are found and fixed (with the fix folded back into the relevant Task step so plan==code stays true).

- **D1 (Task 6, Step 1/Step 2 — controller-found):** the plan's AC4 gate passed THREE positional test-name filters to a single `cargo test -p overmind --test cli name1 name2 name3` invocation. `cargo test` accepts only ONE `TESTNAME` filter — multiple positionals are rejected with `error: unexpected argument '<name2>' found`, so the gate would always `fail` even with all three verb tests green. Fix (applied in BOTH the committed `scripts/test/slice64_e2e.sh` AND this plan's Task 6 Step 1 code block): run the three verb tests as three sequential `cargo test` invocations chained with `&&` inside the `if ! ( cd "$ROOT" && … ); then fail; fi` subshell. (The same cargo limitation was independently hit during Task 1 controller-verification.)
- **D2 (Task 6, Step 1/Step 7 — controller-verified):** the plan's AC7 non-regression gate ran `scripts/test/slice45_e2e.sh`. `slice45_e2e` was authored PRE-Issue-#51; its case-3 re-runs `claim-issue 77` a second time and asserts a second claim succeeds. Merged Issue #51 added `dispatch_guard`, which CORRECTLY rejects the second claim with `RejectActiveJob` (`error: not starting a new lane: issue 77 already has an active job`). So `slice45_e2e` is ALREADY red on `origin/main` independent of #64 — proven (i) logically: the slice45 claim/PR path is governed entirely by the 12 byte-frozen files (`dispatch_guard.rs`/`claim.rs`/`stage.rs`/`pr_lifecycle.rs`), which #64's freeze-proof confirms byte-identical to `origin/main`, so #64 cannot regress it; and (ii) empirically: on the #64 branch `slice45_e2e` fails at exactly the #51 `RejectActiveJob` guard while `slice51_e2e` — the #51-era successor whose AC3 explicitly validates that corrected dispatch_guard double-claim rejection — runs `[slice51_e2e] ALL OK` green. Fix (applied in BOTH the committed script AND this plan's Task 6 Step 1 code block + the AC7 Self-Review/AC-table references): the authoritative Phase-2a reviewable-PR + dispatch-guard non-regression smoke is `slice51_e2e.sh` (with an explanatory comment that slice45's case-3 re-claim is superseded by slice51 AC3).

## Self-Review

**Spec-coverage:** PASS.
- AC1 (all-cooldown Workpad: current stage, stage attempt, sanitized alias/group summaries, earliest `cooldown_until`, `next_retry_at`, operator options) → Task 4 `write_all_cooldown_pending`: the `offending` line is a CONCISE sanitized AGGREGATE (D11) — `stage=<job.stage>` (AC1 current stage, D12 — the FROZEN #63 `WorkpadClaim.stage="execute"` hardcode is honestly deferred) / `attempt=<id|none>` (AC1 stage attempt; `none` when never leased) / `earliest_until=` / `next_retry_at=` / `disabled=` counts / `groups=` distinct-sorted-sanitized / `aliases=` distinct-sorted-sanitized with a `(+k more)` overflow marker (no silent drop) — every alias/group via `accounts::sanitize_detail`, the whole line ≤ the FROZEN 256-cap; `human_action` is the ~194-char string carrying `next_retry_at` + both operator options (survives the 256-cap UNCHANGED — CRIT-1). The FULL per-account `sanitize_cooldown_summary` detail stays durable in the DB + restricted artifacts (D11 documented contract). Proven Task 5 `all_cooldown_writes_sanitized_pending_workpad` + the CRIT-2 regression `all_cooldown_keeps_both_aliases_for_two_accounts` + the MAJOR-2 `all_cooldown_offending_carries_non_execute_stage`.
- AC2 (exclude until `next_retry_at`, then lazily re-evaluate + resume older pending before newer ready) → the FROZEN dispatch chain (Round-1 `RejectActiveJob`+`!job_has_active_lease`→Tier-A dispatch.rs:228-244 → `NoEligibleAllCooldown`⇒`NoEligibleKind::AllCooldown` dispatch.rs:391-401 → `account_selections` `outcome_kind="all_cooldown"` dispatch.rs:779-784) + the LOAD-BEARING `set_job_state(...,"pending",...)` in Task 4 `write_all_cooldown_pending` (makes Round-2 `pending`→`RejectWorkpadOccupied` dispatch_guard.rs:97-99; the `parked_all_cooldown && any_account_not_cooldown` gate dispatch.rs:245-258, prior selection re-read at dispatch.rs:648-655, promotes Tier-A; Tier-A-before-Tier-B ordered walk dispatch.rs:295-307 resumes older pending first), surfaced via Task 4 `dispatch_once_with_pending`; dispatch.rs stays byte-FROZEN; proven Task 5 `dispatch_resumes_older_pending_before_newer_ready_after_clear`.
- AC3 (no-eligible-due-to-policy/config/auth → DISTINCT blocked, not all-cooldown) → D4 reuse of FROZEN selector ladder; Task 4 only writes all-cooldown Workpad for `AllCooldown`; proven Task 5 `disabled_account_is_blocked_not_all_cooldown`.
- AC4 (manual ops update DB + append audit with closed actor kind, optional actor id, ts, old/new state, sanitized reason) → Task 2 `set_account_enabled` (+ `AccountUpdated`, `actor_id` NULL, old→new in detail, `sanitize_detail`) + Task 3 CLI verbs; proven Task 5 `manual_ops_update_state_and_append_audit` + Task 3 cli tests.
- AC5 (final smoke: ≥2 accounts, parallel ready issues/stage attempts within lease limits, selection audit, token-exhaustion cooldown + reroute or safe handoff, all-cooldown pending, sanitized evidence, unchanged Phase-2a sections) → Task 6 `slice64_e2e.sh` runs `dispatch_lifecycle`+`handoff_lifecycle`+`all_cooldown_lifecycle` together + freeze-proof.
- AC6 (no raw account ids/cred refs/raw provider errors/emails/billing/quota in Workpad/PR/stage-output) → the `offending` alias/group go through the FROZEN `accounts::sanitize_detail` chokepoint + the aggregate `disabled=<n>` count (never a per-account id); `write_master_pending_workpad` additionally bounds every `BlockedInfo` field through the FROZEN `bounded_master_detail`; raw evidence stays in the restricted 0600 files (HARD invariant 1); proven Task 5 AC6 leak asserts (`"account_id"`/`env:CLAUDE_TOKEN`/`quota=999`/billing/raw-provider absent).
- AC7 (Phase-2a E2E continues to pass) → Task 6 freeze-proof (12 byte-frozen files EMPTY) + `slice51_e2e.sh` non-regression run (D2: slice45_e2e pre-dates #51's dispatch_guard and is superseded by slice51 AC3 — slice51 is the canonical Phase-2a smoke) + `pr_lifecycle.rs` unchanged.

**Placeholder-scan:** PASS. No `TODO`/`...`/"similar to"/"placeholder"/`unimplemented!`/`todo!` anywhere; every code block is complete and grounded against real signatures (state.rs `active_cooldown_for`/`clear_cooldown`/`sync_accounts`/`get_account_snapshot`/`latest_audit_detail_for_account`/`set_job_state(job_id,state,stage,updated_at)`; dispatch.rs `DispatchAction`/`NoEligibleKind`/`dispatch_once`/`ReadyCandidateSource`; dispatch_guard.rs `classify_dispatch` pending→`RejectWorkpadOccupied`; plan_gate.rs `write_master_pending_workpad`/imports/the FROZEN `WorkpadClaim.stage="execute"` hardcode; token_classifier.rs `ActiveCooldown{account_alias,account_group,...}`/`sanitize_cooldown_summary`/`bounded_master_detail` hard 256-cap; accounts.rs `sanitize_detail(Option<&str>)->Option<String>`; workpad.rs `WorkpadStore`/`WorkpadComment{id,body}`/`extract_json_block`/`WORKPAD_HEADING`; main.rs `Commands`/`run_cooldown_clear`; integration harness `tmp_url`/`count`/`job_row_stage` struct-update/test-local fakes). The CRIT-1/CRIT-2 char-count arithmetic (human_action ≈194, 2-account offending exactly 189, both ≤256 post-bound) is stated in Task 4 comments + Task 5 steps.

**Type-consistency:** PASS.
- `list_active_cooldowns(now:&str)->Result<Vec<token_classifier::ActiveCooldown>>`, `earliest_active_cooldown_until(now:&str)->Result<Option<String>>`, `list_disabled_snapshot_count()->Result<i64>`, `set_account_enabled(&str,bool,AuditActorKind,&str,Option<&str>)->Result<AccountEnableOutcome>` — all `async`, all use the `pool.clone()`+`spawn_blocking`+`.context(...)` idiom verbatim from peers; rusqlite param/decoder shapes mirror `active_cooldown_for`/`clear_cooldown`.
- `AccountEnableOutcome` is `#[derive(Debug,Clone,Copy,PartialEq,Eq)]` (matches `CooldownClearOutcome`), exported from `state` (used as `overmind::state::AccountEnableOutcome` in main.rs/tests — consistent with `overmind::token_classifier::CooldownClearOutcome` usage).
- `write_all_cooldown_pending(&dyn WorkpadStore,&StateStore,&JobRow,&str)->Result<()>` and `dispatch_once_with_pending(&MasterConfig,&StateStore,&dyn ReadyCandidateSource,&dyn WorkpadStore,&str)->Result<(DispatchPlan,DispatchSummary)>` — return types match `dispatch_once`'s `(DispatchPlan,DispatchSummary)`; `BlockedInfo.reason` is the free-text `"all_accounts_cooling_down"` string (no enum); `WorkpadState::Pending` reused; no new closed-domain variant anywhere.
- CLI wrappers return `ExitCode` with the exact `from(2)`/`from(1)`/`SUCCESS` convention of `run_cooldown_clear`; clap variants are unit-payload structs with one `--account` arg like `CooldownClear`.

**AC → Task coverage table:**

| AC | Task(s) |
|---|---|
| AC1 all-cooldown Workpad (current stage/attempt/sanitized aggregate alias+group/earliest/next_retry_at/options; D11 256-fit, D12 stage-via-prefix) | Task 4 (impl), Task 1 (next_retry_at query), Task 5 (`all_cooldown_writes_sanitized_pending_workpad` + CRIT-2 regression `all_cooldown_keeps_both_aliases_for_two_accounts` + MAJOR-2 `all_cooldown_offending_carries_non_execute_stage`) |
| AC2 exclude until next_retry_at then resume older pending before newer ready | Task 4 (`dispatch_once_with_pending` surfaces the FROZEN dispatch chain + the LOAD-BEARING `set_job_state(...,"pending",...)`; dispatch.rs byte-FROZEN), Task 5 (proof) |
| AC3 distinct blocked vs all-cooldown | Task 4 (D4 reuse of FROZEN selector ladder), Task 5 (proof) |
| AC4 manual ops update DB + audit (actor kind/id/ts/old-new/sanitized reason) | Task 2 (state op), Task 3 (CLI verbs), Task 5 + Task 3 (proof) |
| AC5 final smoke (parallelism + cooldown reroute/handoff + all-cooldown + sanitized + Phase-2a unchanged) | Task 6 (slice64_e2e.sh) |
| AC6 no raw ids/creds/errors/emails/billing/quota leak | Task 1/Task 4 (sanitize chokepoints + aggregate counts), Task 5 (AC6 leak asserts) |
| AC7 Phase-2a E2E still passes | Task 6 (freeze-proof + slice51_e2e non-regression [D2] + pr_lifecycle frozen) |
