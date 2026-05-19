# Stage Output Trust and Stale Detection Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a master-owned stage-output trust classifier that decides whether a job's structured stage-output artifact is trusted ground truth (advance recovery without rerunning completed work) or must fail closed (stale / contradictory / invalid / missing / attach-needed), recording the decision durably via the existing #71 reconciliation persistence.

**Architecture:** A new `crates/master/src/stage_output_trust.rs` module mirroring the merged `worker_recovery.rs` (#74) split EXACTLY: a PURE total deterministic fail-closed `classify_stage_output_trust(&StageOutputTrustEvidence) -> StageOutputTrustOutcome` core (no I/O, no time, no randomness; exhaustively unit-tested) plus a thin async `verify_stage_outputs` orchestrator that reuses `list_non_terminal_jobs`, pre-reads the stage-output artifact + `get_reconciliation_state` + `get_account_lease_for_job_latest`, does all time math, reduces to evidence, calls the pure core, and RECORDS via #71's `record_reconciliation_decision` + `upsert_reconciliation_state` (per-job degrade on an #71-impossible transition; only infra `?` aborts the pass). A new `VerifyStageOutputs` CLI verb plus an additive `verify_stage_outputs` call in `run_dispatch_once` immediately after #74's `recover_workers`. `state.rs` is BYTE-FROZEN for #75 (D6 — both reads already exist).

**Tech Stack:** Rust 2021, `tokio` (current-thread runtime), `rusqlite` via the existing `StateStore`, `serde`/`serde_json`, `chrono` (orchestrator time math only), `anyhow` (orchestrator error context), `clap` (CLI verb), `tempfile` (tests). Bash for the `slice75_e2e.sh` smoke.

---

## Investigation Findings (real code, cited file:line — quoted, re-verified on this worktree)

The worktree HEAD == `origin/main` == `e5499caa6094ce96f08a091266a5c31ebe9d999b` (`git merge-base HEAD origin/main` == HEAD). `git diff origin/main -- crates/master/src/state.rs` is **empty** (state.rs already byte-identical to origin/main — D6 byte-freeze is trivially satisfiable). Baseline `rtk proxy cargo test --workspace` = **731 passed, 1 ignored, 0 failed**.

### Context-map drift corrected

1. **`StageId`/`StageStatus` serde rename is `lowercase`, NOT `snake_case`.** The context map said "`StageId`{Plan,Execute,Verify}" without the rename detail; verified `crates/master/src/stage.rs:23-29`:
   ```rust
   #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
   #[serde(rename_all = "lowercase")]
   pub enum StageId {
       Plan,
       Execute,
       Verify,
   }
   ```
   So a parsed `StageOutput.stage` serializes/deserializes as `"plan"`/`"execute"`/`"verify"` (lowercase, single-word — `lowercase` == `snake_case` for these tokens, but the plan uses the verified `lowercase` attribute and `serde_json::to_value(...).as_str()` to get the wire token, never a hand-rolled map). `StageStatus` (`crates/master/src/stage.rs:33-40`) is also `#[serde(rename_all = "lowercase")]` with `Success, Pending, Blocked, Failed` → `"success"`/`"pending"`/`"blocked"`/`"failed"`.

2. **`JobRow.stage_output_path` is a DIRECTORY, not a file.** `crates/master/src/lane.rs:387-394`:
   ```rust
   // 5. Persist the seven runtime durable fields (D2). pr_number/
   //    pr_url stay NULL (that is #50). stage_output_path is the
   //    resolved artifact `stages` dir the plan stage writes into.
   let stage_output_path = format!("{}/stages", artifact_dir.trim_end_matches('/'));
   ```
   The per-stage artifact file is `<stage_output_path>/<stage>.json` (the `stages` subdir already in the path; `<stage>` ∈ `plan|execute|verify`). The plan's orchestrator joins exactly `<stage_output_path>/<job.stage>.json`.

3. **The D8 read precedent is `plan_gate.rs::read_artifact`, and #72 explicitly DEFERS the FS read to #75.** `crates/master/src/reconcile_guard.rs:436-439`:
   ```rust
   // ---- 3. stage-output status from the durable JobRow (no FS read in
   // the guard — #75 is the stage-output trust classifier; here we only
   // surface a coarse coherence hint from the persisted job state).
   let stage_output_status: Option<String> = None;
   ```
   The established master read idiom for the artifact is `crates/master/src/plan_gate.rs:226-258` `read_artifact` (`std::fs::read_to_string` then `parse_stage_output`). #75 mirrors that read idiom (read-only) but in the new module's orchestrator.

### Verified signatures / enums / allowed-sets (quoted)

**`crates/master/src/lib.rs:24-25`** (module registration position — `stage_output_trust` sorts AFTER `stage` and BEFORE `state`, both alphabetical):
```rust
pub mod stage;
pub mod state;
```

**`crates/master/src/stage.rs:159-205`** — the canonical structured output + the ONLY parser:
```rust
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
// ...
pub fn parse_stage_output(text: &str) -> Result<StageOutput, String> { /* deny_unknown_fields + all-keys-present */ }
```

**`crates/master/src/plan_gate.rs:157-172`** — the fallback NL sentinels (#75 keeps STRICTLY subordinate per D4; the constant is FROZEN and #75 does NOT re-import it — see D4 design note):
```rust
const STAGES_SUBDIR: &str = "stages";
const LOGS_SUBDIR: &str = "logs";
// ...
const SENTINELS: [&str; 3] = [
    "OVERMIND_STAGE_BLOCKED:",
    "OVERMIND_STAGE_PENDING:",
    "OVERMIND_STAGE_FAILED:",
];
```

**`crates/master/src/reconciliation.rs:92-103`** — `LaneState` (closed):
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneState {
    Running, Pending, Crashed, Stuck, Done, Failed, Retryable, AttachNeeded,
}
```

**`crates/master/src/reconciliation.rs:141-197`** — `ReconciliationDecision` / `RecoveryAction` (closed):
```rust
pub enum ReconciliationDecision { Proceed, Resume, Requeue, PendingAttach, Blocked, Failed, Done }
pub enum RecoveryAction { None, WaitRetry, ResumeSameWorker, Requeue, AttachManually, Cancel, MarkFailed }
```

**`crates/master/src/reconciliation.rs:22-34`** — `JobClaimState` (closed): `Active, Pending, Blocked, PrOpened, Done, Failed, Stale, Ambiguous, RecoveryNeeded`.

**`crates/master/src/reconciliation.rs:76-87`** — `classify_job`:
```rust
pub fn classify_job(jobs_state: &str, has_pr: bool) -> JobClaimState {
    if has_pr || jobs_state == "pr_opened" { return JobClaimState::PrOpened; }
    match jobs_state {
        "claimed" | "planning" | "executing" | "verifying" | "reviewable" => JobClaimState::Active,
        "pending" => JobClaimState::Pending,
        "blocked" => JobClaimState::Blocked,
        "failed" => JobClaimState::Failed,
        _ => JobClaimState::Ambiguous,
    }
}
```

**`crates/master/src/reconciliation.rs:295-323`** — `LaneState::can_transition_to` / `try_transition` (the closed allowed-sets the D7 mapping MUST respect):
```rust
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
// try_transition: Ok(next) when allowed, else Err(InvalidTransition{from,to,kind:"lane_state_transition"})
```

**`crates/master/src/reconciliation.rs:328-359`** — `stage_rank` / `assert_forward_stage`:
```rust
pub fn stage_rank(stage: &str) -> Option<u8> {
    if stage.eq_ignore_ascii_case("plan") { return Some(0); }
    if stage.eq_ignore_ascii_case("execute") { return Some(1); }
    if stage.eq_ignore_ascii_case("verify") { return Some(2); }
    None
}
pub fn assert_forward_stage(from: &str, to: &str) -> Result<(), InvalidTransition> {
    let mk_err = |kind: &'static str| InvalidTransition { from: from.to_string(), to: to.to_string(), kind };
    let from_rank = stage_rank(from).ok_or_else(|| mk_err("unknown_stage"))?;
    let to_rank = stage_rank(to).ok_or_else(|| mk_err("unknown_stage"))?;
    if to_rank < from_rank { return Err(mk_err("stage_backward")); }
    Ok(())
}
```

**`crates/master/src/reconciliation.rs:233-238`** — `InvalidTransition`:
```rust
#[derive(Debug, PartialEq)]
pub struct InvalidTransition { pub from: String, pub to: String, pub kind: &'static str }
```

**`crates/master/src/state.rs:105-125`** — `JobRow` (carries `stage`, `stage_output_path: Option<String>`, `attempt_id`, `pr_number`, etc. — used DIRECTLY from the enumerated rows, no re-read):
```rust
pub struct JobRow {
    pub job_id: String, pub attempt_id: String, pub issue_number: i64, pub state: String,
    pub workflow_ref: String, pub workflow_hash: String, pub account: String, pub lane: String,
    pub stage: String, pub workpad_comment_id: String, pub created_at: String, pub updated_at: String,
    pub worktree_path: Option<String>, pub container_id: Option<String>,
    pub stage_output_path: Option<String>, pub branch_name: Option<String>,
    pub pr_number: Option<String>, pub pr_url: Option<String>, pub last_heartbeat_at: Option<String>,
}
```

**`crates/master/src/state.rs:241-255`** — `AccountLeaseRow` (D6 attempt-identity evidence — **exposes `stage`, `stage_attempt_id`, `acquired_at`** — D6 is SATISFIED, NO PLAN BLOCKER):
```rust
pub struct AccountLeaseRow {
    pub lease_id: String, pub account_id: String, pub job_id: String, pub attempt_id: String,
    pub stage: String, pub stage_attempt_id: String, pub account_alias: String,
    pub account_group: String, pub acquired_at: String, pub expires_at: String,
    pub heartbeat_at: Option<String>, pub released_at: Option<String>, pub release_reason: Option<String>,
}
```

**`crates/master/src/state.rs:2298-2339`** — `get_account_lease_for_job_latest` (the LATEST lease row by `acquired_at DESC, rowid DESC`, released or not — D6 reads it for attempt identity):
```rust
pub async fn get_account_lease_for_job_latest(&self, job_id: &str) -> Result<Option<AccountLeaseRow>> { /* SELECT ... FROM account_leases WHERE job_id=?1 ORDER BY acquired_at DESC, rowid DESC LIMIT 1 */ }
```

**`crates/master/src/state.rs:296-318`** — `ReconciliationStateRow` (prior reconcile row; `stage_attempt_id: Option<String>`, `stage`, `lane_state`, `claim_state`, `created_at`, `session_id`):
```rust
pub struct ReconciliationStateRow { pub job_id: String, pub attempt_id: String, pub issue_number: i64,
    pub claim_state: crate::reconciliation::JobClaimState, pub lane_state: crate::reconciliation::LaneState,
    pub decision: crate::reconciliation::ReconciliationDecision, pub recovery_action: crate::reconciliation::RecoveryAction,
    pub stage: String, pub stage_attempt_id: Option<String>, pub lease_id: Option<String>,
    pub cooldown_id: Option<String>, pub workpad_comment_id: Option<String>, pub branch_name: Option<String>,
    pub pr_number: Option<String>, pub pr_url: Option<String>, pub worktree_path: Option<String>,
    pub container_id: Option<String>, pub session_id: Option<String>, pub reconciled_at: String,
    pub created_at: String, pub updated_at: String }
```

**`crates/master/src/state.rs:327-340`** — `ReconciliationDecisionInput`; **`:686-699`** `list_non_terminal_jobs(&self) -> Result<Vec<JobRow>>`; **`:2743-2746`** `get_reconciliation_state(&self, job_id: &str) -> Result<Option<ReconciliationStateRow>>`; **`:2862-2866`** `record_reconciliation_decision(&self, d: &ReconciliationDecisionInput, now: &str) -> Result<String>`; **`:2916-2919`** `list_reconciliation_decisions(&self, job_id: &str) -> Result<Vec<ReconciliationDecisionRow>>`; `upsert_reconciliation_state(&self, &ReconciliationStateRow) -> Result<()>` (the #74 orchestrator at `worker_recovery.rs:593-626` is the exact call template).

**`crates/master/src/protocol.rs:40-42`** — `pub fn now_rfc3339() -> String` (RFC3339 UTC, ms precision). **`crates/master/src/config.rs:493-495`** — `pub fn heartbeat_settings(&self) -> HeartbeatConfig` (`.stale_threshold_seconds: u64`).

**`crates/master/src/main.rs`** anchors (verified): `RecoverWorkers` clap verb def at `:285-290`; the command match arm at `:400-402`; `run_dispatch_once` at `:1183` with the #73 call at `:1242-1251` and the **#74 `recover_workers` call at `:1265-1276`** (the #75 call inserts immediately AFTER `:1276` and BEFORE `let source = ...` at `:1277`); `run_recover_workers` exit-code template at `:1471-1554`.

**`crates/master/tests/cli.rs:1728`** `fn install_fake_gh(dir) -> (PathBuf, PathBuf)`; the `recover_workers_*` exit-code tests at `:2052-2184` (the exact mirror for the `verify_stage_outputs_*` CLI tests). **`crates/master/tests/docs.rs:64-100`** `context_defines_worker_session_recovery_after_master_restart_recovery` (the exact mirror for the #75 guard). **`crates/master/tests/worker_recovery_lifecycle.rs`** (the exact mirror for `stage_output_trust_lifecycle.rs`). **`scripts/test/slice74_e2e.sh`** (the exact mirror for `slice75_e2e.sh`); `scripts/test/slice51_e2e.sh` exists (the authoritative Phase-2a chain target).

**`crates/master/src/accounts.rs:401-407`** `LeaseRequest { job_id, attempt_id, issue_number, stage, account_id }`; `crates/master/src/state.rs:1059` `acquire_stage_attempt_lease(&self, &LeaseRequest, acquired_at, expires_at)` (the test-fixture lease seeder).

### PLAN BLOCKER

**None.** D6's `get_account_lease_for_job_latest` returns `Option<AccountLeaseRow>` and `AccountLeaseRow` exposes `stage` (state.rs:246), `stage_attempt_id` (state.rs:247), and `acquired_at` (state.rs:250). Both reads (`get_account_lease_for_job_latest`, `get_reconciliation_state`) already exist on this worktree → #75 adds NO new `state.rs` read → `state.rs` is byte-frozen (already byte-identical to origin/main; the slice75_e2e freeze check is trivially green).

---

## File Structure

| Action | Path | Responsibility |
| --- | --- | --- |
| Create | `crates/master/src/stage_output_trust.rs` | The new module: `StageOutputTrust` closed enum, `StageOutputTrustEvidence` (+ closed sub-enums), `StageOutputTrustOutcome`/`TrustedStageOutput`/`StageOutputTrustReport`, the PURE `classify_stage_output_trust` core, the async `verify_stage_outputs` orchestrator, and the in-module unit/orchestrator test modules. |
| Modify | `crates/master/src/lib.rs:24-25` | Add `pub mod stage_output_trust;` between `pub mod stage;` and `pub mod state;` (alphabetical). |
| Modify | `crates/master/src/main.rs` (verb def ~`:285`, match arm ~`:402`, `run_dispatch_once` after `:1276`, new `run_verify_stage_outputs` fn) | New `VerifyStageOutputs` clap verb + match arm + `run_verify_stage_outputs` (0/2/1 exit) + the additive `verify_stage_outputs` call in `run_dispatch_once` after #74. |
| Modify | `CONTEXT.md` (after `_Avoid_:` of `**Worker Session Recovery**:` line 189, before `**Workpad Liveness Exposure**:` line 191) | New `**Stage Output Trust**:` glossary term + its `_Avoid_:` line. |
| Test | `crates/master/tests/stage_output_trust_lifecycle.rs` | AC7 integration over a real temp `StateStore`: missing / malformed / stale / mismatched-attempt / contradictory / trusted across Plan, Execute, Verify; AC5 records-a-decision; operator-safe rationale. |
| Modify (test) | `crates/master/tests/docs.rs` (append after line 100) | The `context_defines_stage_output_trust_after_worker_session_recovery` guard. |
| Modify (test) | `crates/master/tests/cli.rs` (append) | The `verify_stage_outputs_*` exit-code tests + the #72/#73/#74 verb non-regression + the dispatch-once no-op regression. |
| Create | `scripts/test/slice75_e2e.sh` | The AC1-AC7 offline smoke mirroring `slice74_e2e.sh` (OVERMIND_E2E gate, freeze checks incl. state.rs, direct #71-#74 + Phase-2b non-regression, chain ONLY `slice51_e2e.sh`, wall-clock guard). |

### Frozen byte-unchanged (the D9 set — `slice75_e2e.sh` asserts each is byte-identical to `origin/main`)

`crates/master/src/dispatch_guard.rs`, `crates/master/src/plan_gate.rs`, `crates/master/src/workpad.rs`, `crates/master/src/reconciliation.rs`, `crates/master/src/reconcile_guard.rs`, `crates/master/src/restart_recovery.rs`, `crates/master/src/worker_recovery.rs`, `crates/master/src/stage.rs`, `crates/master/src/token_classifier.rs`, `crates/master/src/dispatch.rs`, `crates/master/src/daemon.rs`, **and `crates/master/src/state.rs` (D6 byte-frozen — stronger than #73/#74's additive-only; #75 adds NO state.rs read)**.

---

## Design boundaries (D5 / D7 / D8 — stated explicitly)

### D5 — `Trusted` is narrow; everything else fails closed

`classify_stage_output_trust` is a PURE total deterministic function. `StageOutputTrust::Trusted` is produced **ONLY** when ALL hold:
1. parse evidence is `Parsed { claimed_stage, status }` (a structurally valid `StageOutput`), AND
2. `claimed_stage` is consistent with `job_stage`: either equal, OR an `assert_forward_stage(job_stage, claimed_stage)`-LEGAL forward move (same-or-forward in the FIXED plan→execute→verify runtime), AND
3. `status` is consistent (`"success"` for an advance; `"pending"`/`"blocked"`/`"failed"` are NOT trusted-advance — they are `Ignored` because they do not advance completed work, see the precedence table), AND
4. attempt identity is `AttemptIdentity::Match`, AND
5. lease/account metadata is `LeaseConsistency::Consistent` OR `LeaseConsistency::NotApplicable` (Phase-2b lease absent — "where 2b is enabled"), AND
6. `!db_pr_contradiction`, AND
7. timestamp freshness is NOT `Timeliness::Stale` **UNLESS** attempt identity is a positive `AttemptIdentity::Match` (a positive `Match` is the AUTHORITATIVE current-attempt evidence; a valid current-attempt artifact is written ONCE and then persists unmodified for the whole duration of every later stage, so its mtime is EXPECTED to be far older than a heartbeat-scale freshness boundary — treating that as `Stale` would requeue completed work and be an AC6 denial-of-recovery; the timeliness clause is therefore `e.timeliness != Stale || e.attempt == Match`), AND
8. `evidence_paths_wellformed` (SYNTACTIC — D8), AND
9. NOT `nl_sentinel_only` (D4 — irrelevant when parse succeeded, but asserted defensively).

**Freshness model (the corrected staleness authority):** attempt identity — NOT mtime-vs-heartbeat-threshold — is the authoritative staleness signal. AC4 ("stale output from a previous attempt cannot advance") is enforced PRIMARILY by the `AttemptIdentity::Mismatch ⇒ Stale` path (the prior reconcile row's `stage_attempt_id` differs from the current lease's — a provably superseded attempt). A `Stale` timestamp only fails closed (early-returns `Stale`) when attempt identity is NOT a positive `Match` (`Unknown` — no corroborating current-attempt evidence); when attempt IS `Match` the stale mtime is expected and the output stays `Trusted`. The mtime check is corroborating, never the primary authority.

Specific closed buckets (the locked D5 mapping, exhaustively tested):
- `ParseEvidence::FileMissing` ⇒ `Missing`.
- `ParseEvidence::MalformedSchema` ⇒ `Invalid`.
- `AttemptIdentity::Mismatch` (output from a prior/superseded attempt — the AUTHORITATIVE previous-attempt signal and the PRIMARY enforcement of AC4) ⇒ `Stale` (must NOT advance).
- `Timeliness::Stale` AND attempt is NOT a positive `Match` (`Unknown` — no corroborating current-attempt evidence) ⇒ `Stale` (mtime is a corroborating signal only; a positive `Match` makes a stale mtime expected and is NOT `Stale`).
- claimed stage is a BACKWARD move vs `job_stage` (`assert_forward_stage` → `stage_backward`) OR `db_pr_contradiction` OR parsed-but-internally-contradictory (e.g. `status=="success"` while `error` present — represented by the orchestrator-reduced `internally_contradictory` flag) ⇒ `Contradictory` (AC5 — record + fail closed).
- a structurally valid output that is simply not relevant/superseded but NOT contradictory (e.g. valid but `status` is non-advancing `pending`/`blocked`/`failed`, or claimed stage equals job stage but attempt is `Unknown` with no contradiction) ⇒ `Ignored`.
- anything not provably one of the above ⇒ `AttachNeeded` (the fail-closed default — the #74 "no magical recovery from unknown state" analog).

The core never panics, is total over the full evidence matrix, and produces an operator-safe `rationale` (only job/issue/state/stage/trust tokens + booleans — NEVER raw account/provider/credential), proven by a `total_never_panics_*` oracle mirroring `worker_recovery.rs:981-1044`.

### D7 — #75 DECIDES + RECORDS only (AC6 satisfied without #75 moving the stage)

#75 never mutates `JobRow.stage`/`jobs.state`, never creates a PR/lease/worker, never touches git/docker, never writes the Workpad (Workpad rendering is #76). On `Trusted`, the orchestrator durably RECORDS via the EXISTING #71 `record_reconciliation_decision` + `upsert_reconciliation_state` that the stage output is trusted ground truth, so the already-merged #72/#73/#74 passes (which read `get_reconciliation_state`) do not re-run completed work — that is how AC6 "advance without rerunning" is satisfied.

The `StageOutputTrust → (ReconciliationDecision, RecoveryAction, target LaneState)` mapping (each target validated #71-`try_transition`-LEGAL from the prior reconcile row's `lane_state`; an #71-impossible transition is degraded PER-JOB — `needs_attention++`, durable `lane_state` HELD, pass CONTINUES; only infra `?` aborts):

| `StageOutputTrust` | `ReconciliationDecision` | `RecoveryAction` | desired `LaneState` |
| --- | --- | --- | --- |
| `Trusted` | `Proceed` | `None` | `Running` |
| `Stale` | `Requeue` | `Requeue` | `Retryable` |
| `Ignored` | `Proceed` | `None` | `Running` |
| `Contradictory` | `PendingAttach` | `AttachManually` | `AttachNeeded` |
| `Invalid` | `PendingAttach` | `AttachManually` | `AttachNeeded` |
| `Missing` | `PendingAttach` | `AttachManually` | `AttachNeeded` |
| `AttachNeeded` | `PendingAttach` | `AttachManually` | `AttachNeeded` |

`needs_attention++` for every `Contradictory`/`Invalid`/`Missing`/`AttachNeeded` (the CLI exit-2 trigger) AND for any per-job #71-impossible-transition degrade. `Trusted`/`Ignored` with desired `Running`: when the prior reconcile row's `lane_state` cannot transition to `Running` (e.g. prior is terminal `Done`/`Failed`, or `Crashed` whose allowed set excludes `Running`), the per-job degrade holds the durable `lane_state` and surfaces `needs_attention` — fail-closed, the pass CONTINUES (lesson 8b). The recorded `claim_state` is `classify_job(&job.state, job.pr_number.is_some())` (mirrors `worker_recovery.rs:554`), and a `Trusted` `to_claim_state` stays the pure classifier value (no #75 jobs.state move). `assert_forward_stage(job_stage, claimed_stage)` legality is folded into the PURE classifier's `Trusted` predicate (a backward claimed stage is `Contradictory`), so the recorded `stage` stays `job.stage` (#75 never moves the stage).

### D8 — Read boundary (the #75 analog of #74's AC4 "where durable evidence permits")

#75 reads the structured stage-output artifact read-only via `JobRow.stage_output_path` joined with `<job.stage>.json` (the established master read precedent is `plan_gate.rs:226-258 read_artifact`; #72 `reconcile_guard.rs:436-439` explicitly DEFERS this FS read to #75). #75 does NOT stat/glob/open arbitrary `evidence[]` paths, does NOT touch the worktree/git/docker. "Referenced evidence paths" (AC2) is validated **SYNTACTICALLY/PURELY only** by the orchestrator reducing `StageOutput.evidence` to a single `evidence_paths_wellformed: bool` (well-formed = every entry non-empty and not absolute-outside, and non-empty list when `status=="success"`; a string-only check — no FS stat). Full artifact-existence is explicitly OUT (a worker-side / future concern), documented in the module doc + the CONTEXT term + an inline code comment, exactly as #74 documented its AC4 boundary and deferral.

### D4 — Sentinel subordination (AC3)

Precedence is structured-output-FIRST. The PURE classifier checks parse evidence FIRST: when `ParseEvidence::Parsed`, the structured output is canonical and `nl_sentinel_only` is structurally irrelevant (a defensive assertion proves a `Parsed` input with `nl_sentinel_only==true` still never yields `Trusted`). `nl_sentinel_only==true` can ONLY meaningfully occur with `ParseEvidence::MalformedSchema`/`FileMissing` (no valid structured output); it NEVER yields `Trusted` and can never advance the job — at most it informs the `Invalid`/`Missing`/`AttachNeeded` bucket. #75 does NOT re-import the FROZEN `plan_gate::SENTINELS`; the orchestrator computes `nl_sentinel_only` purely from the parse-failure shape (it is `true` when parse failed/file-missing — a compatibility-only fallback flag), keeping the FROZEN sentinel constant untouched.

---

## Task 1: Module skeleton + lib.rs registration + closed types + freeze-confirm

**Files:**
- Create: `crates/master/src/stage_output_trust.rs`
- Modify: `crates/master/src/lib.rs:24-25`

- [ ] **Step 1: Confirm the freeze baseline (state.rs already byte-identical to origin/main)**

Run:
```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust diff --stat origin/main -- crates/master/src/state.rs crates/master/src/reconciliation.rs crates/master/src/worker_recovery.rs crates/master/src/stage.rs
```
Expected: NO output (empty — all four are byte-identical to origin/main; #75 starts from a clean freeze set).

- [ ] **Step 2: Write the failing type/registration test (in the new module)**

Create `crates/master/src/stage_output_trust.rs` with ONLY the module doc + the closed types + a `#[cfg(test)]` smoke that pins the enum wire strings and `FromStr`. (The classifier/orchestrator come in T2/T3.)

```rust
//! Issue #75 (Phase 2c / Slice 5) — stage output trust & stale detection.
//!
//! Decides whether a job's structured stage-output artifact is TRUSTED
//! ground truth (advance recovery to the next fixed stage / final PR
//! state WITHOUT rerunning completed work) or must FAIL CLOSED
//! (`stale`/`contradictory`/`invalid`/`missing`/`attach_needed`/
//! `ignored`). It is the stage-output-trust analogue of #74's
//! `worker_recovery` lane-liveness pass.
//!
//! Structure mirrors #74 EXACTLY: a PURE total deterministic fail-closed
//! [`classify_stage_output_trust`] core over a pre-read
//! [`StageOutputTrustEvidence`] (NO I/O, NO time, NO randomness;
//! exhaustively unit-tested) plus a thin async [`verify_stage_outputs`]
//! orchestrator that does ALL I/O (the read-only stage-output artifact
//! read via `JobRow.stage_output_path`, `get_reconciliation_state`,
//! `get_account_lease_for_job_latest`) + the timestamp-freshness time
//! math, reduces it to [`StageOutputTrustEvidence`], calls the pure
//! core, then RECORDS via #71's EXISTING persistence
//! (`record_reconciliation_decision` + `upsert_reconciliation_state`),
//! degrading an #71-impossible `LaneState::try_transition` PER-JOB
//! (lesson 8b — never whole-pass abort on one job's #71-illegal
//! transition).
//!
//! D4 — sentinel subordination: precedence is structured-output-FIRST.
//! When the artifact parses, the structured output is canonical and the
//! natural-language sentinel signal (`nl_sentinel_only`) is irrelevant
//! and can NEVER yield `Trusted`. The FROZEN `plan_gate::SENTINELS`
//! constant is NOT re-imported; `nl_sentinel_only` is derived purely
//! from the parse-failure shape (a compatibility-only fallback flag).
//!
//! D6 — attempt identity uses ONLY EXISTING reads
//! (`get_account_lease_for_job_latest` + `get_reconciliation_state`);
//! the stage-output JSON carries no stage_attempt_id. `state.rs` is
//! BYTE-FROZEN for #75 (NO new read). Attempt identity — NOT the
//! artifact mtime vs the heartbeat-scale freshness boundary — is the
//! AUTHORITATIVE staleness signal: AC4 ("stale output from a previous
//! attempt cannot advance") is enforced PRIMARILY by
//! `AttemptIdentity::Mismatch ⇒ Stale`. A positive
//! `AttemptIdentity::Match` is authoritative current-attempt evidence
//! that permits `Trusted` REGARDLESS of the artifact mtime age (a
//! valid current-attempt artifact is written once and then persists
//! unmodified through every later stage, so an old mtime is EXPECTED);
//! a `Stale` timestamp only fails closed when attempt is NOT a
//! positive `Match`. The mtime check is corroborating, never the
//! primary authority.
//!
//! D7 — #75 DECIDES + RECORDS ONLY. It NEVER mutates
//! `JobRow.stage`/`jobs.state`, NEVER creates a PR/lease/worker, NEVER
//! touches git/docker, NEVER writes the GitHub Workpad (Workpad
//! rendering of pending/attach guidance is #76 / the #42-family).
//! `Trusted` is RECORDED via #71 so the merged #72/#73/#74 passes (which
//! read `get_reconciliation_state`) do not re-run completed work — that
//! is how AC6 "advance without rerunning" is satisfied WITHOUT #75
//! moving the stage itself.
//!
//! D8 — read boundary: #75 reads ONLY the structured artifact
//! (`<JobRow.stage_output_path>/<stage>.json`, read-only — the
//! `plan_gate::read_artifact` precedent). "Referenced evidence paths"
//! (AC2) is validated SYNTACTICALLY/PURELY (well-formed, non-empty when
//! status=success) — full artifact-existence is OUT (a worker-side /
//! future concern), exactly as #74 documented its AC4 deferral.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The CLOSED stage-output trust outcome (AC1 — exactly seven variants,
/// none collapsed). Mirrors #71's closed-enum idiom in
/// `reconciliation.rs` EXACTLY: snake_case serde, `as_str` ->
/// &'static str, `FromStr` with `Err = String`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageOutputTrust {
    Trusted,
    Stale,
    Ignored,
    Contradictory,
    Invalid,
    Missing,
    AttachNeeded,
}

impl StageOutputTrust {
    /// The snake_case wire string (same as the serde representation).
    pub fn as_str(&self) -> &'static str {
        match self {
            StageOutputTrust::Trusted => "trusted",
            StageOutputTrust::Stale => "stale",
            StageOutputTrust::Ignored => "ignored",
            StageOutputTrust::Contradictory => "contradictory",
            StageOutputTrust::Invalid => "invalid",
            StageOutputTrust::Missing => "missing",
            StageOutputTrust::AttachNeeded => "attach_needed",
        }
    }
}

impl FromStr for StageOutputTrust {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "trusted" => Ok(StageOutputTrust::Trusted),
            "stale" => Ok(StageOutputTrust::Stale),
            "ignored" => Ok(StageOutputTrust::Ignored),
            "contradictory" => Ok(StageOutputTrust::Contradictory),
            "invalid" => Ok(StageOutputTrust::Invalid),
            "missing" => Ok(StageOutputTrust::Missing),
            "attach_needed" => Ok(StageOutputTrust::AttachNeeded),
            other => Err(format!("unknown StageOutputTrust: {other:?}")),
        }
    }
}

/// Parse-result evidence (D3) — reduced by the orchestrator from the
/// read-only stage-output artifact read. The PURE core never reads a
/// file. `Parsed` carries the wire-string `claimed_stage`
/// (`plan`/`execute`/`verify`) and `status`
/// (`success`/`pending`/`blocked`/`failed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseEvidence {
    Parsed { claimed_stage: String, status: String },
    MalformedSchema,
    FileMissing,
}

/// Attempt-identity evidence (D6) — reduced by the orchestrator from
/// `get_account_lease_for_job_latest` vs `get_reconciliation_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptIdentity {
    /// A current lease exists whose stage == the claimed stage AND (no
    /// prior reconcile row OR prior stage_attempt_id == the current
    /// lease's stage_attempt_id).
    Match,
    /// The prior reconcile row's stage_attempt_id differs from the
    /// current lease's for the same stage (a superseded attempt — AC4).
    Mismatch,
    /// Fail-closed: neither provable.
    Unknown,
}

/// Lease/account-metadata consistency evidence (D3) — `NotApplicable`
/// when the Phase-2b lease is absent ("where 2b is enabled").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseConsistency {
    Consistent,
    Inconsistent,
    NotApplicable,
}

/// Timestamp-freshness evidence (D3) — the orchestrator does the time
/// math; fail-closed `Unknown` on an unparseable timestamp (mirror #74
/// `stale_boundary`). The PURE core never compares times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timeliness {
    Fresh,
    Stale,
    Unknown,
}

/// The pre-read durable evidence for ONE job (D3). Built entirely by the
/// orchestrator; the PURE [`classify_stage_output_trust`] core consumes
/// only this — NO I/O, NO time, NO randomness. Derives mirror #74
/// `LaneEvidence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOutputTrustEvidence {
    pub parse: ParseEvidence,
    /// The fixed runtime stage the job is on (`plan`/`execute`/`verify`).
    pub job_stage: String,
    /// The free-form durable `jobs.state` string.
    pub job_state: String,
    pub attempt: AttemptIdentity,
    pub lease: LeaseConsistency,
    pub timeliness: Timeliness,
    /// SYNTACTIC only (D8): well-formed + non-empty when status=success.
    pub evidence_paths_wellformed: bool,
    /// The parsed output contradicts durable Workpad/DB/PR state (AC5).
    pub db_pr_contradiction: bool,
    /// The parsed output is internally contradictory (e.g.
    /// status==success while a typed `error` is present) (AC5).
    pub internally_contradictory: bool,
    /// D4 compatibility-only fallback: a natural-language sentinel was
    /// the ONLY signal (parse failed/file missing). NEVER overrides a
    /// parsed canonical output.
    pub nl_sentinel_only: bool,
}

/// The PURE classification result for one job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOutputTrustOutcome {
    pub trust: StageOutputTrust,
    /// Operator-safe (D7): ONLY job/issue/state/stage/trust tokens +
    /// booleans — NEVER a raw account_id/provider/credential.
    pub rationale: String,
}

/// One per-job line in the verify report (D8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedStageOutput {
    pub issue_number: i64,
    pub job_id: String,
    pub trust: StageOutputTrust,
    pub decision: crate::reconciliation::ReconciliationDecision,
    pub recovery: crate::reconciliation::RecoveryAction,
    pub from_lane_state: Option<crate::reconciliation::LaneState>,
    pub to_lane_state: crate::reconciliation::LaneState,
    pub rationale: String,
}

/// The typed verify report (D8) with aggregate counts. Mirrors #74's
/// `WorkerRecoveryReport` shape. The per-trust counters
/// (`trusted`/`stale`/`ignored`/…/`attach_needed`) reflect the PURE
/// classification outcome, while `needs_attention` reflects
/// operator-action-required — INCLUDING per-job lesson-8b degrades — so
/// a job whose `Trusted`/`Ignored` classification is degraded by an
/// #71-impossible `LaneState::try_transition` is counted in BOTH its
/// pure-classification trust bucket AND `needs_attention` (the counters
/// are deliberately not mutually exclusive).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StageOutputTrustReport {
    pub jobs: Vec<VerifiedStageOutput>,
    pub total: usize,
    pub trusted: usize,
    pub stale: usize,
    pub ignored: usize,
    pub contradictory: usize,
    pub invalid: usize,
    pub missing: usize,
    pub attach_needed: usize,
    /// Jobs that need operator attention — the CLI exit-2 trigger: any
    /// `Contradictory`/`Invalid`/`Missing`/`AttachNeeded` outcome OR a
    /// job whose recovery `LaneState::try_transition` from a prior
    /// reconcile row's lane_state was #71-impossible (degraded PER-JOB
    /// — durable lane_state LEFT UNCHANGED, the pass CONTINUES;
    /// lesson 8b).
    pub needs_attention: usize,
}

#[cfg(test)]
mod type_tests {
    use super::*;

    #[test]
    fn stage_output_trust_round_trips_as_snake_case() {
        let all = [
            (StageOutputTrust::Trusted, "trusted"),
            (StageOutputTrust::Stale, "stale"),
            (StageOutputTrust::Ignored, "ignored"),
            (StageOutputTrust::Contradictory, "contradictory"),
            (StageOutputTrust::Invalid, "invalid"),
            (StageOutputTrust::Missing, "missing"),
            (StageOutputTrust::AttachNeeded, "attach_needed"),
        ];
        for (v, s) in all {
            assert_eq!(v.as_str(), s, "as_str for {v:?}");
            assert_eq!(StageOutputTrust::from_str(s).unwrap(), v, "FromStr {s}");
            let json = serde_json::to_string(&v).unwrap();
            assert_eq!(json, format!("\"{s}\""), "serde wire for {v:?}");
            let back: StageOutputTrust = serde_json::from_str(&json).unwrap();
            assert_eq!(back, v, "serde round-trip {v:?}");
        }
        assert!(StageOutputTrust::from_str("nope").is_err());
        assert!(StageOutputTrust::from_str("").is_err());
        assert!(
            StageOutputTrust::from_str("Trusted").is_err(),
            "case-sensitive closed set"
        );
    }
}
```

- [ ] **Step 3: Register the module in lib.rs (alphabetical, between `stage` and `state`)**

In `crates/master/src/lib.rs`, change:
```rust
pub mod stage;
pub mod state;
```
to:
```rust
pub mod stage;
pub mod stage_output_trust;
pub mod state;
```

- [ ] **Step 4: Run the type test — verify it passes**

Run: `rtk proxy cargo test -p overmind --lib stage_output_trust::type_tests -- --nocapture`
Expected: PASS (`1 passed`).

- [ ] **Step 5: clippy + fmt**

Run: `rtk proxy cargo clippy -p overmind --lib -- -D warnings && rtk proxy cargo fmt -p overmind -- --check`
Expected: clean (no warnings; fmt clean). If fmt complains, run `rtk proxy cargo fmt -p overmind` and re-check.

- [ ] **Step 6: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust add crates/master/src/stage_output_trust.rs crates/master/src/lib.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust commit -m "Issue 75: stage_output_trust module skeleton — closed StageOutputTrust enum + evidence/report types + lib.rs reg (D1/D2)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: PURE `classify_stage_output_trust` precedence core + exhaustive unit tests

**Files:**
- Modify: `crates/master/src/stage_output_trust.rs`

- [ ] **Step 1: Write the failing classifier unit tests (append a `classify_tests` module)**

Append to `crates/master/src/stage_output_trust.rs` (after the `type_tests` module):

```rust
#[cfg(test)]
mod classify_tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn ev(
        parse: ParseEvidence,
        job_stage: &str,
        job_state: &str,
        attempt: AttemptIdentity,
        lease: LeaseConsistency,
        timeliness: Timeliness,
        paths_ok: bool,
        db_pr_contra: bool,
        internal_contra: bool,
        sentinel_only: bool,
    ) -> StageOutputTrustEvidence {
        StageOutputTrustEvidence {
            parse,
            job_stage: job_stage.to_string(),
            job_state: job_state.to_string(),
            attempt,
            lease,
            timeliness,
            evidence_paths_wellformed: paths_ok,
            db_pr_contradiction: db_pr_contra,
            internally_contradictory: internal_contra,
            nl_sentinel_only: sentinel_only,
        }
    }

    fn parsed(stage: &str, status: &str) -> ParseEvidence {
        ParseEvidence::Parsed {
            claimed_stage: stage.to_string(),
            status: status.to_string(),
        }
    }

    // --- D5: the narrow Trusted predicate (Plan/Execute/Verify). ---

    #[test]
    fn trusted_when_all_consistent_plan() {
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Trusted);
    }

    #[test]
    fn trusted_when_lease_not_applicable_execute() {
        // "where 2b is enabled": no lease => NotApplicable is still trusted.
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Match,
            LeaseConsistency::NotApplicable,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Trusted);
    }

    #[test]
    fn trusted_legal_forward_stage_verify() {
        // job on execute, output claims verify (a #71-legal forward) =>
        // trusted (advance to the next fixed stage without rerunning).
        let o = classify_stage_output_trust(&ev(
            parsed("verify", "success"),
            "execute",
            "executing",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Unknown,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Trusted);
    }

    // --- D5: closed buckets. ---

    #[test]
    fn file_missing_is_missing() {
        let o = classify_stage_output_trust(&ev(
            ParseEvidence::FileMissing,
            "plan",
            "planning",
            AttemptIdentity::Unknown,
            LeaseConsistency::NotApplicable,
            Timeliness::Unknown,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Missing);
    }

    #[test]
    fn malformed_schema_is_invalid() {
        let o = classify_stage_output_trust(&ev(
            ParseEvidence::MalformedSchema,
            "execute",
            "executing",
            AttemptIdentity::Unknown,
            LeaseConsistency::NotApplicable,
            Timeliness::Unknown,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Invalid);
    }

    #[test]
    fn mismatched_attempt_is_stale_ac4() {
        // AC4: output from a prior/superseded attempt must NOT advance.
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Mismatch,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Stale);
    }

    #[test]
    fn stale_timestamp_without_match_is_stale() {
        // A Stale timestamp fails closed ONLY when attempt identity is
        // NOT a positive current-attempt Match (here: Unknown — no
        // corroborating current-attempt evidence). A Match artifact's
        // old mtime is expected (see `trusted_when_match_even_if_timestamp_stale`).
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Unknown,
            LeaseConsistency::Consistent,
            Timeliness::Stale,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Stale);
    }

    #[test]
    fn trusted_when_match_even_if_timestamp_stale() {
        // AC6 production case: a legitimately-completed CURRENT-attempt
        // (Match) artifact persists unmodified through every later
        // stage, so its mtime is far older than a heartbeat-scale
        // freshness boundary. A positive AttemptIdentity::Match is the
        // authoritative current-attempt evidence — the artifact is
        // Trusted regardless of the stale mtime; requeuing it here would
        // be a denial-of-recovery (break AC6).
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Stale,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Trusted);
    }

    #[test]
    fn backward_claimed_stage_is_contradictory_ac5() {
        // AC5: job on verify, output claims plan (a BACKWARD move) =>
        // Contradictory (record + fail closed).
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "verify",
            "verifying",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Contradictory);
    }

    #[test]
    fn db_pr_contradiction_is_contradictory_ac5() {
        let o = classify_stage_output_trust(&ev(
            parsed("verify", "success"),
            "verify",
            "verifying",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            true,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Contradictory);
    }

    #[test]
    fn internally_contradictory_is_contradictory_ac5() {
        // status==success while a typed error is present.
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            true,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Contradictory);
    }

    #[test]
    fn valid_but_non_advancing_status_is_ignored() {
        // Structurally valid, same stage, but status=pending => does not
        // advance completed work and is not contradictory => Ignored.
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "pending"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Ignored);
    }

    #[test]
    fn valid_unknown_attempt_no_contradiction_is_ignored() {
        // Parsed, consistent stage/status, but attempt Unknown and no
        // contradiction => not provably Trusted, not contradictory,
        // not stale => Ignored (superseded/not-relevant, fail-soft).
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Unknown,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::Ignored);
    }

    #[test]
    fn inconsistent_lease_is_attach_needed() {
        // Parsed + Match + Fresh but lease metadata Inconsistent and not
        // a contradiction/stale => fail-closed AttachNeeded.
        let o = classify_stage_output_trust(&ev(
            parsed("execute", "success"),
            "execute",
            "executing",
            AttemptIdentity::Match,
            LeaseConsistency::Inconsistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::AttachNeeded);
    }

    #[test]
    fn malformed_evidence_paths_is_attach_needed() {
        // Everything Trusted-shaped except evidence paths not wellformed
        // (D8 syntactic check failed) => fail-closed AttachNeeded.
        let o = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            false,
            false,
            false,
            false,
        ));
        assert_eq!(o.trust, StageOutputTrust::AttachNeeded);
    }

    // --- D4: sentinel subordination (AC3). ---

    #[test]
    fn sentinel_cannot_override_parsed_canonical_output() {
        // AC3/D4: a Parsed input with nl_sentinel_only==true is STILL
        // canonical-first — the sentinel is irrelevant and the result is
        // exactly what it would be without the sentinel (Trusted here),
        // proving the sentinel never overrides parsed structured output.
        let with = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            true,
        ));
        let without = classify_stage_output_trust(&ev(
            parsed("plan", "success"),
            "plan",
            "planning",
            AttemptIdentity::Match,
            LeaseConsistency::Consistent,
            Timeliness::Fresh,
            true,
            false,
            false,
            false,
        ));
        assert_eq!(with.trust, StageOutputTrust::Trusted);
        assert_eq!(
            with.trust, without.trust,
            "a parsed canonical output is unaffected by nl_sentinel_only"
        );
    }

    #[test]
    fn sentinel_only_with_no_structured_output_never_trusted() {
        // No valid structured output + sentinel => at most informs
        // Missing/Invalid; NEVER Trusted, NEVER advances.
        let m = classify_stage_output_trust(&ev(
            ParseEvidence::FileMissing,
            "plan",
            "planning",
            AttemptIdentity::Unknown,
            LeaseConsistency::NotApplicable,
            Timeliness::Unknown,
            false,
            false,
            false,
            true,
        ));
        assert_ne!(m.trust, StageOutputTrust::Trusted);
        assert_eq!(m.trust, StageOutputTrust::Missing);
        let i = classify_stage_output_trust(&ev(
            ParseEvidence::MalformedSchema,
            "execute",
            "executing",
            AttemptIdentity::Unknown,
            LeaseConsistency::NotApplicable,
            Timeliness::Unknown,
            false,
            false,
            false,
            true,
        ));
        assert_ne!(i.trust, StageOutputTrust::Trusted);
        assert_eq!(i.trust, StageOutputTrust::Invalid);
    }

    // --- D5: total / never-panics / operator-safe full-matrix oracle
    // (mirror worker_recovery.rs total_never_panics_*). ---

    #[test]
    fn total_never_panics_over_the_full_matrix_and_rationale_is_operator_safe() {
        let parses = [
            ParseEvidence::FileMissing,
            ParseEvidence::MalformedSchema,
            ParseEvidence::Parsed {
                claimed_stage: "plan".into(),
                status: "success".into(),
            },
            ParseEvidence::Parsed {
                claimed_stage: "execute".into(),
                status: "pending".into(),
            },
            ParseEvidence::Parsed {
                claimed_stage: "verify".into(),
                status: "failed".into(),
            },
            ParseEvidence::Parsed {
                claimed_stage: "bogus".into(),
                status: "weird".into(),
            },
        ];
        for parse in &parses {
            for js in ["plan", "execute", "verify", "bogus", ""] {
                for jst in ["planning", "executing", "verifying", "pr_opened", "garbage", ""] {
                    for at in [
                        AttemptIdentity::Match,
                        AttemptIdentity::Mismatch,
                        AttemptIdentity::Unknown,
                    ] {
                        for lc in [
                            LeaseConsistency::Consistent,
                            LeaseConsistency::Inconsistent,
                            LeaseConsistency::NotApplicable,
                        ] {
                            for tl in [Timeliness::Fresh, Timeliness::Stale, Timeliness::Unknown] {
                                for p in [false, true] {
                                    for d in [false, true] {
                                        for ic in [false, true] {
                                            for so in [false, true] {
                                                let o = classify_stage_output_trust(&ev(
                                                    parse.clone(),
                                                    js,
                                                    jst,
                                                    at,
                                                    lc,
                                                    tl,
                                                    p,
                                                    d,
                                                    ic,
                                                    so,
                                                ));
                                                // operator-safe: never a raw account/provider/credential token
                                                assert!(
                                                    !o.rationale.contains("acct-"),
                                                    "rationale leaked account: {}",
                                                    o.rationale
                                                );
                                                assert!(
                                                    !o.rationale
                                                        .to_lowercase()
                                                        .contains("credential"),
                                                    "rationale leaked credential: {}",
                                                    o.rationale
                                                );
                                                assert!(
                                                    !o.rationale.contains("claude"),
                                                    "rationale leaked provider: {}",
                                                    o.rationale
                                                );
                                                // rationale names the trust outcome
                                                assert!(
                                                    o.rationale.contains(o.trust.as_str()),
                                                    "rationale must name the trust outcome: {}",
                                                    o.rationale
                                                );
                                                // D4 invariant: a Parsed input is NEVER
                                                // Missing (Missing is the file-absent
                                                // bucket only) and a Parsed-but-sentinel
                                                // input never silently becomes Trusted
                                                // via the sentinel.
                                                if let ParseEvidence::Parsed { .. } = parse {
                                                    assert_ne!(
                                                        o.trust,
                                                        StageOutputTrust::Missing,
                                                        "a parsed output is never Missing"
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
```

- [ ] **Step 2: Run the tests — verify they fail (no `classify_stage_output_trust`)**

Run: `rtk proxy cargo test -p overmind --lib stage_output_trust::classify_tests 2>&1 | tail -5`
Expected: FAIL — `cannot find function 'classify_stage_output_trust' in this scope`.

- [ ] **Step 3: Write the minimal PURE classifier (insert BEFORE the `#[cfg(test)] mod type_tests` block)**

Insert this function in `crates/master/src/stage_output_trust.rs` immediately after the `StageOutputTrustReport` struct and BEFORE `#[cfg(test)] mod type_tests`:

```rust
/// The PURE, total, deterministic, fail-closed stage-output trust
/// classifier (D3/D5). NO I/O, NO time, NO randomness — the orchestrator
/// pre-reduces all evidence (the read-only artifact parse, the
/// attempt-identity derivation, the lease/account consistency, the
/// timestamp-freshness time math, the syntactic evidence-path check)
/// into [`StageOutputTrustEvidence`]. Precedence is structured-output-
/// FIRST (D4): the parse shape is examined before anything else, so a
/// natural-language sentinel can NEVER override a parsed canonical
/// output. `Trusted` is NARROW (D5): produced ONLY when the output
/// parsed, the claimed stage is same-or-#71-legal-forward vs the job
/// stage, status is the advancing `success`, attempt is `Match`,
/// lease/account is `Consistent` or `NotApplicable`, there is no DB/PR
/// or internal contradiction, the evidence paths are syntactically
/// well-formed, and the timestamp is not `Stale` UNLESS attempt is a
/// positive `Match`. Attempt identity — NOT the artifact mtime vs the
/// heartbeat-scale freshness boundary — is the AUTHORITATIVE staleness
/// signal: AC4 is enforced PRIMARILY by `AttemptIdentity::Mismatch ⇒
/// Stale`; a positive `Match` is authoritative current-attempt
/// evidence that permits `Trusted` REGARDLESS of mtime age (a valid
/// current-attempt artifact is written once and persists unmodified
/// through every later stage, so an old mtime is EXPECTED); a `Stale`
/// timestamp only fails closed when attempt is NOT a positive `Match`
/// (corroborating, never the primary authority). Everything else fails
/// closed into the locked closed buckets; anything not provably one of
/// them is the fail-closed default `AttachNeeded` (the #74 "no magical
/// recovery from unknown state" analog). The `rationale` is operator-
/// safe (D7): only job/issue/state/stage/trust tokens + booleans —
/// NEVER a raw account_id/provider/credential.
pub fn classify_stage_output_trust(e: &StageOutputTrustEvidence) -> StageOutputTrustOutcome {
    let mk = |trust: StageOutputTrust, why: &str| -> StageOutputTrustOutcome {
        StageOutputTrustOutcome {
            trust,
            rationale: format!(
                "stage output trust: trust={} job_stage={:?} job_state={:?} \
                 attempt={:?} lease={:?} timeliness={:?} paths_ok={} \
                 db_pr_contradiction={} internally_contradictory={} \
                 nl_sentinel_only={} — {}",
                trust.as_str(),
                e.job_stage,
                e.job_state,
                e.attempt,
                e.lease,
                e.timeliness,
                e.evidence_paths_wellformed,
                e.db_pr_contradiction,
                e.internally_contradictory,
                e.nl_sentinel_only,
                why,
            ),
        }
    };

    // --- D4: structured-output-FIRST. Examine the parse shape before
    // anything else; the natural-language sentinel is NEVER consulted to
    // upgrade trust and can never override a parsed canonical output. ---
    let (claimed_stage, status) = match &e.parse {
        ParseEvidence::FileMissing => {
            return mk(
                StageOutputTrust::Missing,
                "no readable stage-output artifact (fail-closed: cannot advance)",
            );
        }
        ParseEvidence::MalformedSchema => {
            return mk(
                StageOutputTrust::Invalid,
                "stage-output artifact present but schema-invalid (fail-closed)",
            );
        }
        ParseEvidence::Parsed {
            claimed_stage,
            status,
        } => (claimed_stage.as_str(), status.as_str()),
    };

    // The parsed canonical output exists. From here the sentinel is
    // structurally irrelevant (D4) — it is never read again.

    // AC5: a parsed-but-internally-contradictory or DB/PR-contradictory
    // output records a reconciliation decision and fails closed. A
    // BACKWARD claimed stage vs the job stage is the canonical
    // contradiction (it would reorder the FIXED plan->execute->verify).
    let backward = match crate::reconciliation::assert_forward_stage(&e.job_stage, claimed_stage) {
        Ok(()) => false,
        Err(it) => it.kind == "stage_backward",
    };
    let stage_unknown =
        crate::reconciliation::stage_rank(&e.job_stage).is_none()
            || crate::reconciliation::stage_rank(claimed_stage).is_none();
    if backward || e.db_pr_contradiction || e.internally_contradictory {
        return mk(
            StageOutputTrust::Contradictory,
            "parsed output contradicts Workpad/DB/PR or itself, or claims a \
             backward stage (record reconciliation decision; fail closed)",
        );
    }

    // AC4: output from a prior/superseded attempt cannot advance the
    // current job.
    if e.attempt == AttemptIdentity::Mismatch {
        return mk(
            StageOutputTrust::Stale,
            "output is from a superseded prior stage attempt (must not advance)",
        );
    }

    // A stale timestamp corroborates AC4 ONLY when attempt identity is
    // not a positive Match. A valid CURRENT-attempt artifact (Match)
    // legitimately persists unmodified for the whole duration of every
    // later stage, so its mtime is expected to be far older than a
    // heartbeat-scale freshness boundary; treating that as Stale would
    // requeue completed work and break AC6. Attempt-identity Mismatch
    // (handled just above) is the authoritative previous-attempt signal;
    // a Stale timestamp only fails closed when attempt is NOT a Match
    // (Unknown / no corroborating current-attempt evidence).
    if e.timeliness == Timeliness::Stale && e.attempt != AttemptIdentity::Match {
        return mk(
            StageOutputTrust::Stale,
            "stage-output timestamp older than the freshness boundary and \
             attempt identity is not a positive current-attempt match \
             (must not advance)",
        );
    }

    // --- D5: the NARROW Trusted predicate. ---
    let lease_ok = matches!(
        e.lease,
        LeaseConsistency::Consistent | LeaseConsistency::NotApplicable
    );
    let status_advances = status == "success";
    let stage_consistent = !stage_unknown
        && (claimed_stage.eq_ignore_ascii_case(&e.job_stage)
            || crate::reconciliation::assert_forward_stage(&e.job_stage, claimed_stage).is_ok());
    if status_advances
        && stage_consistent
        && e.attempt == AttemptIdentity::Match
        && lease_ok
        && !e.db_pr_contradiction
        && !e.internally_contradictory
        // No timeliness conjunct here BY DESIGN (I1). This gate already
        // requires `e.attempt == AttemptIdentity::Match` (above), and the
        // `timeliness == Stale && attempt != Match => Stale` early return
        // (above) already fails closed for the ONLY dangerous (non-Match)
        // direction. Given attempt is Match here, a positive current-
        // attempt artifact is trusted REGARDLESS of mtime age (it is
        // written once and persists unmodified through every later stage,
        // so an old mtime is EXPECTED — requeuing it would break AC6). A
        // `timeliness` disjunct here would be a tautology given the
        // required Match conjunct (clippy `overly_complex_bool_expr`,
        // deny-by-default): the I1 invariant is enforced by the early
        // return + the Match conjunct, never a redundant gate clause.
        && e.evidence_paths_wellformed
        // D4/AC3: `nl_sentinel_only` is NOT a Trusted-gate conjunct. When
        // the artifact PARSED, the structured output is canonical and the
        // sentinel is structurally irrelevant — it can never *yield*
        // Trusted (it is only ever set in the parse-failure shape, which
        // returned early as Missing/Invalid above), and it must never
        // *block*/downgrade a parsed-canonical Trusted either (that would
        // be the sentinel OVERRIDING canonical structured output, exactly
        // what AC3 forbids). So a parsed canonical output's trust is
        // determined solely by the structured evidence; the sentinel flag
        // has no effect once the output parsed.
    {
        return mk(
            StageOutputTrust::Trusted,
            "parsed canonical output is consistent, current-attempt, fresh, \
             and forward-legal — trusted ground truth (advance without rerun)",
        );
    }

    // A structurally valid output that is simply not relevant/superseded
    // but NOT contradictory (non-advancing status, or attempt Unknown
    // with no contradiction, or a same-stage output that does not
    // advance completed work) => Ignored, PROVIDED the remaining
    // evidence is otherwise self-consistent (paths well-formed, lease
    // not Inconsistent). Otherwise it falls to the fail-closed default.
    if e.evidence_paths_wellformed && e.lease != LeaseConsistency::Inconsistent && !stage_unknown {
        return mk(
            StageOutputTrust::Ignored,
            "structurally valid output that does not advance completed work \
             and is not contradictory (superseded/not-relevant; no rerun, no advance)",
        );
    }

    // Anything not provably one of the above — fail closed.
    mk(
        StageOutputTrust::AttachNeeded,
        "fail-closed: unprovable/ inconsistent stage-output evidence — \
         no magical recovery from unknown state",
    )
}
```

- [ ] **Step 4: Run the classifier + type tests — verify they pass**

Run: `rtk proxy cargo test -p overmind --lib stage_output_trust 2>&1 | tail -5`
Expected: PASS — all `type_tests` + `classify_tests` green (the full-matrix oracle exercises ~78k combinations and must not panic).

- [ ] **Step 5: clippy + fmt**

Run: `rtk proxy cargo clippy -p overmind --lib -- -D warnings && rtk proxy cargo fmt -p overmind -- --check`
Expected: clean. (`cargo fmt -p overmind` then re-check if needed.)

- [ ] **Step 6: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust add crates/master/src/stage_output_trust.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust commit -m "Issue 75: PURE classify_stage_output_trust precedence core + exhaustive unit tests (D3/D4/D5; AC1/AC3/AC4/AC5)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: The async `verify_stage_outputs` orchestrator + orchestrator tests

**Files:**
- Modify: `crates/master/src/stage_output_trust.rs`

- [ ] **Step 1: Write the failing orchestrator tests (append an `orchestrator_tests` module)**

Append to `crates/master/src/stage_output_trust.rs` (after the `classify_tests` module):

```rust
#[cfg(test)]
mod orchestrator_tests {
    use super::*;
    use crate::reconciliation::{
        JobClaimState, LaneState, ReconciliationDecision, RecoveryAction,
    };
    use crate::state::{JobRow, ReconciliationStateRow, StateStore};

    const NOW: &str = "2026-05-19T12:00:00.000Z";

    async fn store() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("state.db").display());
        let s = StateStore::open(&url).await.unwrap();
        (dir, s)
    }

    fn job(issue: i64, id: &str, state: &str, stage: &str) -> JobRow {
        JobRow {
            job_id: id.to_string(),
            attempt_id: format!("{id}-1"),
            issue_number: issue,
            state: state.to_string(),
            workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
            workflow_hash: "deadbeef".to_string(),
            account: "acct-seed".to_string(),
            lane: "lane-0".to_string(),
            stage: stage.to_string(),
            workpad_comment_id: format!("100{issue}"),
            created_at: "2026-05-19T00:00:00.000Z".to_string(),
            updated_at: "2026-05-19T00:00:00.000Z".to_string(),
            worktree_path: None,
            container_id: None,
            stage_output_path: None,
            branch_name: Some(format!("overmind/issue-{issue}")),
            pr_number: None,
            pr_url: None,
            last_heartbeat_at: None,
        }
    }

    /// Write `<dir>/stages/<stage>.json` and return the `stages` dir
    /// path (exactly the `JobRow.stage_output_path` shape lane.rs sets).
    fn write_artifact(base: &std::path::Path, stage: &str, json: &str) -> String {
        let stages = base.join("stages");
        std::fs::create_dir_all(&stages).unwrap();
        std::fs::write(stages.join(format!("{stage}.json")), json).unwrap();
        stages.to_string_lossy().to_string()
    }

    fn ok_output(stage: &str) -> String {
        format!(
            r#"{{"stage":"{stage}","status":"success","summary":"done",
               "evidence":["src/x.rs:1"],"next_action":"proceed",
               "follow_up_requests":[],"workpad_update":{{}},"error":null}}"#
        )
    }

    #[tokio::test]
    async fn empty_db_is_clean_zero_report() {
        let (_d, s) = store().await;
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.total, 0);
        assert_eq!(rep.jobs.len(), 0);
        assert_eq!(rep.needs_attention, 0);
    }

    #[tokio::test]
    async fn missing_artifact_is_missing_and_recorded() {
        let (_d, s) = store().await;
        let mut j = job(80, "job-80", "executing", "execute");
        j.stage_output_path = Some("/no/such/stages".into());
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.total, 1);
        let v = &rep.jobs[0];
        assert_eq!(v.trust, StageOutputTrust::Missing);
        assert_eq!(v.recovery, RecoveryAction::AttachManually);
        assert!(rep.needs_attention >= 1);
        let decs = s.list_reconciliation_decisions("job-80").await.unwrap();
        assert_eq!(decs.len(), 1, "AC5: a decision is durably recorded");
        let st = s.get_reconciliation_state("job-80").await.unwrap().unwrap();
        assert_eq!(st.decision, ReconciliationDecision::PendingAttach);
        assert!(
            !v.rationale.contains("acct-seed") && !v.rationale.contains("claude"),
            "operator-safe rationale: {}",
            v.rationale
        );
    }

    #[tokio::test]
    async fn malformed_artifact_is_invalid() {
        let (d, s) = store().await;
        let base = d.path().join("wt-81");
        let p = write_artifact(&base, "plan", "{ not valid json");
        let mut j = job(81, "job-81", "planning", "plan");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.jobs[0].trust, StageOutputTrust::Invalid);
        assert!(rep.needs_attention >= 1);
    }

    #[tokio::test]
    async fn trusted_when_consistent_and_lease_matches() {
        use crate::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
        let (d, s) = store().await;
        s.sync_accounts(
            &[AccountSnapshotInput {
                account_id: "acct-seed".into(),
                alias: "acct-seed-alias".into(),
                group: "team-alpha".into(),
                provider: "claude".into(),
                credential_ref: "env:CLAUDE_TOKEN".into(),
                enabled: true,
                weight: 1,
                max_concurrent_leases: 4,
            }],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
        let base = d.path().join("wt-82");
        let p = write_artifact(&base, "execute", &ok_output("execute"));
        let mut j = job(82, "job-82", "executing", "execute");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        // A current lease on the SAME stage with no prior reconcile row
        // => AttemptIdentity::Match.
        s.acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-82".into(),
                attempt_id: "job-82-1".into(),
                issue_number: 82,
                stage: "execute".into(),
                account_id: "acct-seed".into(),
            },
            NOW,
            "2026-05-19T13:00:00.000Z",
        )
        .await
        .unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        let v = &rep.jobs[0];
        assert_eq!(v.trust, StageOutputTrust::Trusted);
        assert_eq!(v.decision, ReconciliationDecision::Proceed);
        assert_eq!(rep.trusted, 1);
        assert_eq!(rep.needs_attention, 0);
        // AC6: Trusted is RECORDED so #72/#73/#74 don't re-run the work.
        let st = s.get_reconciliation_state("job-82").await.unwrap().unwrap();
        assert_eq!(st.decision, ReconciliationDecision::Proceed);
        assert_eq!(st.stage, "execute", "#75 never moves the stage");
    }

    #[tokio::test]
    async fn mismatched_attempt_is_stale_ac4() {
        use crate::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
        let (d, s) = store().await;
        s.sync_accounts(
            &[AccountSnapshotInput {
                account_id: "acct-seed".into(),
                alias: "acct-seed-alias".into(),
                group: "team-alpha".into(),
                provider: "claude".into(),
                credential_ref: "env:CLAUDE_TOKEN".into(),
                enabled: true,
                weight: 1,
                max_concurrent_leases: 4,
            }],
            AuditActorKind::Master,
            NOW,
        )
        .await
        .unwrap();
        let base = d.path().join("wt-83");
        let p = write_artifact(&base, "execute", &ok_output("execute"));
        let mut j = job(83, "job-83", "executing", "execute");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        s.acquire_stage_attempt_lease(
            &LeaseRequest {
                job_id: "job-83".into(),
                attempt_id: "job-83-1".into(),
                issue_number: 83,
                stage: "execute".into(),
                account_id: "acct-seed".into(),
            },
            NOW,
            "2026-05-19T13:00:00.000Z",
        )
        .await
        .unwrap();
        // Seed a prior reconcile row whose stage_attempt_id differs from
        // the current lease's (a superseded attempt on the same stage).
        s.upsert_reconciliation_state(&ReconciliationStateRow {
            job_id: "job-83".into(),
            attempt_id: "job-83-1".into(),
            issue_number: 83,
            claim_state: JobClaimState::Active,
            lane_state: LaneState::Running,
            decision: ReconciliationDecision::Resume,
            recovery_action: RecoveryAction::ResumeSameWorker,
            stage: "execute".into(),
            stage_attempt_id: Some("stale-attempt-xyz".into()),
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            worktree_path: None,
            container_id: None,
            session_id: None,
            reconciled_at: "2026-05-19T11:00:00.000Z".into(),
            created_at: "2026-05-19T11:00:00.000Z".into(),
            updated_at: "2026-05-19T11:00:00.000Z".into(),
        })
        .await
        .unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        let v = &rep.jobs[0];
        assert_eq!(
            v.trust,
            StageOutputTrust::Stale,
            "AC4: a superseded prior attempt's output must not advance"
        );
        assert_eq!(v.recovery, RecoveryAction::Requeue);
    }

    #[tokio::test]
    async fn contradictory_backward_stage_records_decision_ac5() {
        let (d, s) = store().await;
        let base = d.path().join("wt-84");
        // The job is on `verify`, so the orchestrator reads
        // <stages>/verify.json. We write that file with a body that
        // CLAIMS `plan` — a BACKWARD move vs the job stage — so the
        // PURE classifier (via assert_forward_stage) returns
        // Contradictory. `write_artifact(base, "verify", body)` writes
        // exactly <base>/stages/verify.json with `body`.
        let p = write_artifact(&base, "verify", &ok_output("plan"));
        let mut j = job(84, "job-84", "verifying", "verify");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        let v = &rep.jobs[0];
        assert_eq!(v.trust, StageOutputTrust::Contradictory);
        assert_eq!(v.decision, ReconciliationDecision::PendingAttach);
        // AC5: the contradiction is durably recorded.
        let decs = s.list_reconciliation_decisions("job-84").await.unwrap();
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].to_lane_state, LaneState::AttachNeeded);
    }

    #[tokio::test]
    async fn one_bad_job_does_not_starve_the_pass_lesson_8b() {
        // Seed a prior reconcile row for job-85 whose lane_state is
        // terminal `Done` (#71 rejects every transition). A Trusted
        // output wants Running; Done->Running is #71-impossible => the
        // job is degraded PER-JOB (needs_attention++, durable lane_state
        // held at Done, the rest of the row rewritten) and job-86 is
        // STILL processed.
        let (d, s) = store().await;
        let base85 = d.path().join("wt-85");
        let p85 = write_artifact(&base85, "execute", &ok_output("execute"));
        let mut j85 = job(85, "job-85", "executing", "execute");
        j85.stage_output_path = Some(p85);
        s.claim_job(&j85).await.unwrap();
        let base86 = d.path().join("wt-86");
        let p86 = write_artifact(&base86, "plan", &ok_output("plan"));
        let mut j86 = job(86, "job-86", "planning", "plan");
        j86.stage_output_path = Some(p86);
        s.claim_job(&j86).await.unwrap();
        s.upsert_reconciliation_state(&ReconciliationStateRow {
            job_id: "job-85".into(),
            attempt_id: "job-85-1".into(),
            issue_number: 85,
            claim_state: JobClaimState::Done,
            lane_state: LaneState::Done, // terminal — rejects everything
            decision: ReconciliationDecision::Done,
            recovery_action: RecoveryAction::None,
            stage: "execute".into(),
            stage_attempt_id: None,
            lease_id: None,
            cooldown_id: None,
            workpad_comment_id: None,
            branch_name: None,
            pr_number: None,
            pr_url: None,
            worktree_path: None,
            container_id: None,
            session_id: None,
            reconciled_at: "2026-05-19T00:00:00.000Z".into(),
            created_at: "2026-05-19T00:00:00.000Z".into(),
            updated_at: "2026-05-19T00:00:00.000Z".into(),
        })
        .await
        .unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.total, 2, "one bad job must not abort the pass");
        let bad = rep.jobs.iter().find(|v| v.issue_number == 85).unwrap();
        assert!(
            bad.rationale.to_lowercase().contains("impossible")
                && bad.rationale.to_lowercase().contains("operator"),
            "bad job carries impossible-transition operator guidance: {}",
            bad.rationale
        );
        let st85 = s.get_reconciliation_state("job-85").await.unwrap().unwrap();
        assert_eq!(
            st85.lane_state,
            LaneState::Done,
            "fail-closed: impossible transition leaves the durable lane_state unchanged"
        );
        assert!(rep.needs_attention >= 1);
        assert!(rep.jobs.iter().any(|v| v.issue_number == 86));
    }

    #[tokio::test]
    async fn idempotent_second_pass_is_safe() {
        let (d, s) = store().await;
        let base = d.path().join("wt-87");
        let p = write_artifact(&base, "execute", &ok_output("execute"));
        let mut j = job(87, "job-87", "executing", "execute");
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        let r1 = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        let r2 = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(r1.total, r2.total);
        assert_eq!(
            r1.jobs[0].to_lane_state, r2.jobs[0].to_lane_state,
            "a second pass over an already-verified job is a safe no-op"
        );
    }

    #[tokio::test]
    async fn two_nonterminal_rows_same_issue_are_each_processed() {
        // I3 regression: iterate the enumerated list_non_terminal_jobs
        // rows DIRECTLY (no find_job_by_issue per-issue re-read). Two
        // claims with the same issue but distinct job_id => two rows =>
        // each processed exactly once, no duplicate decisions.
        let (d, s) = store().await;
        let pa = write_artifact(&d.path().join("wt-88a"), "plan", &ok_output("plan"));
        let pb = write_artifact(&d.path().join("wt-88b"), "plan", &ok_output("plan"));
        let mut a = job(88, "job-88a", "planning", "plan");
        a.stage_output_path = Some(pa);
        let mut b = job(88, "job-88b", "planning", "plan");
        b.stage_output_path = Some(pb);
        s.claim_job(&a).await.unwrap();
        s.claim_job(&b).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.total, 2, "no per-issue collapse, no N× inflation");
        let ids: std::collections::BTreeSet<_> =
            rep.jobs.iter().map(|v| v.job_id.clone()).collect();
        assert_eq!(
            ids,
            ["job-88a".to_string(), "job-88b".to_string()]
                .into_iter()
                .collect()
        );
        assert_eq!(
            s.list_reconciliation_decisions("job-88a")
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            s.list_reconciliation_decisions("job-88b")
                .await
                .unwrap()
                .len(),
            1
        );
    }
}
```

- [ ] **Step 2: Run the orchestrator tests — verify they fail (no `verify_stage_outputs`)**

Run: `rtk proxy cargo test -p overmind --lib stage_output_trust::orchestrator_tests 2>&1 | tail -5`
Expected: FAIL — `cannot find function 'verify_stage_outputs' in this scope`.

- [ ] **Step 3: Write the time helpers + the async `verify_stage_outputs` orchestrator**

Insert the following into `crates/master/src/stage_output_trust.rs` immediately after `classify_stage_output_trust` and BEFORE `#[cfg(test)] mod type_tests`. The two extra syntactic flags (`paths_ok`, `internal_contra`) and the D4 compatibility-only `nl_sentinel_only` flag are derived in the orchestrator and carried on `StageOutputTrustEvidence` — there is NO helper-enum threading and NO placeholder. This is the COMPLETE, compiling implementation (paste verbatim):

```rust
/// Subtract `stale_threshold_seconds` from a `now` RFC3339 string,
/// yielding the oldest still-Fresh boundary. Fail-closed: an
/// unparseable `now` yields `None` (mirror #74 `stale_boundary`).
fn stale_boundary(now: &str, stale_threshold_seconds: u64) -> Option<String> {
    use chrono::{DateTime, Utc};
    let now_dt: DateTime<Utc> = now.parse().ok()?;
    let boundary = now_dt - chrono::Duration::seconds(stale_threshold_seconds as i64);
    Some(
        boundary
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .to_string(),
    )
}

/// RFC3339 lexical compare `a > b` (fixed-millis UTC `Z` sorts
/// chronologically — mirror #74 `rfc3339_gt`).
fn rfc3339_gt(a: &str, b: &str) -> bool {
    a > b
}

/// SYNTACTIC-only (D8) evidence-path well-formedness — NO FS stat/glob/
/// open (full artifact-existence is OUT, a worker-side / future
/// concern). A `success` must cite ≥1 non-empty, non-escaping evidence
/// ref.
fn evidence_paths_wellformed(evidence: &[String], status: &str) -> bool {
    if status == "success" && evidence.is_empty() {
        return false;
    }
    evidence
        .iter()
        .all(|p| !p.trim().is_empty() && !p.starts_with("..") && !p.contains("/../"))
}

/// The thin async stage-output-trust orchestrator (D6/D7/D8). See the
/// module doc; mirrors #74 `recover_workers` EXACTLY.
pub async fn verify_stage_outputs(
    state: &crate::state::StateStore,
    stale_threshold_seconds: u64,
    now: &str,
) -> anyhow::Result<StageOutputTrustReport> {
    use crate::reconciliation::{LaneState, ReconciliationDecision, RecoveryAction};
    use crate::state::{ReconciliationDecisionInput, ReconciliationStateRow};
    use anyhow::Context as _;

    let jobs = state
        .list_non_terminal_jobs()
        .await
        .context("stage-output trust: enumerating non-terminal jobs")?;
    let boundary = stale_boundary(now, stale_threshold_seconds);
    let mut report = StageOutputTrustReport::default();

    for job in jobs {
        // --- D8: read-only structured artifact (the
        // plan_gate::read_artifact precedent — NO worktree/git/docker,
        // NO arbitrary evidence[] open). paths_ok / internal_contra are
        // derived here and carried on the evidence struct. ---
        let mut paths_ok = false;
        let mut internal_contra = false;
        let mut output_ts: Option<String> = None;
        let parse = match &job.stage_output_path {
            None => ParseEvidence::FileMissing,
            Some(dir) => {
                let artifact = std::path::Path::new(dir).join(format!("{}.json", job.stage));
                match std::fs::read_to_string(&artifact) {
                    Err(_) => ParseEvidence::FileMissing,
                    Ok(text) => match crate::stage::parse_stage_output(&text) {
                        Err(_) => ParseEvidence::MalformedSchema,
                        Ok(o) => {
                            let claimed_stage = serde_json::to_value(o.stage)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_string))
                                .unwrap_or_default();
                            let status = serde_json::to_value(o.status)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_string))
                                .unwrap_or_default();
                            paths_ok = evidence_paths_wellformed(&o.evidence, &status);
                            internal_contra = status == "success" && o.error.is_some();
                            // The artifact carries no timestamp field; we
                            // use the file mtime as a CORROBORATING
                            // freshness signal (read-only metadata, NOT a
                            // content open of arbitrary evidence paths).
                            // The PURE core treats this as corroborating
                            // only — attempt identity, NOT mtime, is the
                            // authoritative staleness signal (a Match
                            // artifact's old mtime is expected and stays
                            // Trusted; see classify_stage_output_trust).
                            output_ts = std::fs::metadata(&artifact)
                                .and_then(|m| m.modified())
                                .ok()
                                .map(|t| {
                                    let dt: chrono::DateTime<chrono::Utc> = t.into();
                                    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                                });
                            ParseEvidence::Parsed {
                                claimed_stage,
                                status,
                            }
                        }
                    },
                }
            }
        };

        // --- D6: attempt identity from EXISTING reads (state.rs
        // BYTE-FROZEN). The latest lease row + the prior reconcile row. ---
        let lease = state
            .get_account_lease_for_job_latest(&job.job_id)
            .await
            .with_context(|| {
                format!(
                    "stage-output trust: get_account_lease_for_job_latest {}",
                    job.job_id
                )
            })?;
        let prior = state
            .get_reconciliation_state(&job.job_id)
            .await
            .with_context(|| {
                format!(
                    "stage-output trust: get_reconciliation_state {}",
                    job.job_id
                )
            })?;

        let attempt = match &lease {
            None => AttemptIdentity::Unknown,
            Some(l) => {
                if !l.stage.eq_ignore_ascii_case(&job.stage) {
                    AttemptIdentity::Unknown
                } else {
                    match prior
                        .as_ref()
                        .filter(|r| r.stage.eq_ignore_ascii_case(&job.stage))
                        .and_then(|r| r.stage_attempt_id.as_deref())
                    {
                        None => AttemptIdentity::Match,
                        Some(prev) if prev == l.stage_attempt_id => AttemptIdentity::Match,
                        Some(_) => AttemptIdentity::Mismatch,
                    }
                }
            }
        };

        // Lease/account-metadata consistency (D3) — NotApplicable when
        // the Phase-2b lease is absent ("where 2b is enabled").
        let lease_consistency = match &lease {
            None => LeaseConsistency::NotApplicable,
            Some(l) => {
                if l.account_id == job.account || job.account.is_empty() {
                    LeaseConsistency::Consistent
                } else {
                    LeaseConsistency::Inconsistent
                }
            }
        };

        // Timestamp freshness (D3) — orchestrator time math; fail-closed
        // Unknown on an unparseable/absent timestamp.
        let timeliness = match (&output_ts, &boundary) {
            (Some(ts), Some(b)) => {
                if rfc3339_gt(ts, b) || ts == b {
                    Timeliness::Fresh
                } else {
                    Timeliness::Stale
                }
            }
            _ => Timeliness::Unknown,
        };

        // DB/PR contradiction (AC5): the parsed output asserts an
        // advance while the durable job already opened a PR / is past
        // the claimed stage in the FIXED runtime, or a prior reconcile
        // row already recorded a terminal/contradictory decision.
        let db_pr_contradiction = match &parse {
            ParseEvidence::Parsed { claimed_stage, .. } => {
                let pr_open = job.pr_number.is_some() || job.state == "pr_opened";
                let claim_rank = crate::reconciliation::stage_rank(claimed_stage);
                let job_rank = crate::reconciliation::stage_rank(&job.stage);
                // PR already open but the output claims an earlier stage
                // success => the structured output contradicts PR state.
                pr_open && matches!((claim_rank, job_rank), (Some(c), Some(j)) if c < j)
            }
            _ => false,
        };

        // D4: a compatibility-only fallback flag — true ONLY when there
        // is no valid structured output (parse failed/file missing). The
        // PURE classifier already proves this can never override a
        // parsed canonical output; computed BEFORE `parse` is moved into
        // the evidence struct.
        let nl_only = !matches!(parse, ParseEvidence::Parsed { .. });

        let evidence = StageOutputTrustEvidence {
            parse,
            job_stage: job.stage.clone(),
            job_state: job.state.clone(),
            attempt,
            lease: lease_consistency,
            timeliness,
            evidence_paths_wellformed: paths_ok,
            db_pr_contradiction,
            internally_contradictory: internal_contra,
            nl_sentinel_only: nl_only,
        };

        let outcome = classify_stage_output_trust(&evidence);

        // --- D7: map StageOutputTrust -> (#71 decision/recovery/lane). ---
        let (decision, recovery, want_lane) = match outcome.trust {
            StageOutputTrust::Trusted => (
                ReconciliationDecision::Proceed,
                RecoveryAction::None,
                LaneState::Running,
            ),
            StageOutputTrust::Ignored => (
                ReconciliationDecision::Proceed,
                RecoveryAction::None,
                LaneState::Running,
            ),
            StageOutputTrust::Stale => (
                ReconciliationDecision::Requeue,
                RecoveryAction::Requeue,
                LaneState::Retryable,
            ),
            StageOutputTrust::Contradictory
            | StageOutputTrust::Invalid
            | StageOutputTrust::Missing
            | StageOutputTrust::AttachNeeded => (
                ReconciliationDecision::PendingAttach,
                RecoveryAction::AttachManually,
                LaneState::AttachNeeded,
            ),
        };

        let from_lane = prior.as_ref().map(|r| r.lane_state);

        // AC4 legal-nearest-requeue-target remap (NARROW — `Stale` ONLY,
        // applied BEFORE the try_transition gate; the #75 analog of #74's
        // I4 remap). A `Stale` output MUST be requeued (AC4: a superseded
        // prior attempt cannot advance — decision/recovery stay
        // `Requeue`). But the default requeue lane `Retryable` is
        // #71-illegal from several plausible prior lanes (e.g. the FROZEN
        // `Running` allowed set `[Running, Stuck, Crashed, Done, Failed,
        // AttachNeeded]` excludes `Retryable`), which would make the
        // generic per-job degrade below WRONGLY suppress the AC4 requeue
        // into operator-attention. So when `trust == Stale` and a prior
        // reconcile-row lane exists from which the default `Retryable` is
        // #71-illegal, remap `want_lane` to the FIRST #71-legal
        // requeue-class lane for that prior (`Crashed` then `Pending`),
        // keeping decision/recovery == `Requeue`. Only when NO
        // requeue-class lane is #71-legal from the prior (e.g.
        // `AttachNeeded`/terminal) does the generic degrade below
        // correctly take over (fail-closed). NOT a broad silent remap: it
        // fires ONLY for `trust == Stale` with an otherwise-#71-illegal
        // `Retryable` target.
        let mut want_lane = want_lane;
        if outcome.trust == StageOutputTrust::Stale {
            if let Some(prior_lane) = from_lane {
                if prior_lane.try_transition(want_lane).is_err() {
                    for cand in [LaneState::Crashed, LaneState::Pending] {
                        if prior_lane.can_transition_to(cand) {
                            want_lane = cand;
                            break;
                        }
                    }
                }
            }
        }

        // Validate the durable LaneState transition from the prior
        // reconcile row (if any) via #71 try_transition. Per-job degrade
        // on an #71-impossible transition (lesson 8b): hold lane_state,
        // surface needs_attention, CONTINUE the pass.
        let mut to_lane = want_lane;
        let mut decision = decision;
        let mut recovery = recovery;
        let mut rationale = outcome.rationale.clone();
        let mut impossible = false;
        if let Some(from) = from_lane {
            if let Err(err) = from.try_transition(want_lane) {
                impossible = true;
                to_lane = from; // unchanged
                decision = ReconciliationDecision::PendingAttach;
                recovery = RecoveryAction::AttachManually;
                rationale = format!(
                    "operator attention required (manual reconcile): \
                     impossible lane transition {}->{} ({}); durable \
                     lane_state left unchanged at '{}'; trust outcome was \
                     {} — {}",
                    err.from,
                    err.to,
                    err.kind,
                    from.as_str(),
                    outcome.trust.as_str(),
                    outcome.rationale,
                );
            }
        }

        // Record the sanitized decision (#71 persistence — AC6). The
        // claim_state is the pure #71 classifier over the durable
        // jobs.state; #75 NEVER moves the stage (records job.stage).
        let claim_state =
            crate::reconciliation::classify_job(&job.state, job.pr_number.is_some());

        state
            .record_reconciliation_decision(
                &ReconciliationDecisionInput {
                    job_id: job.job_id.clone(),
                    attempt_id: job.attempt_id.clone(),
                    issue_number: job.issue_number,
                    from_claim_state: prior.as_ref().map(|r| r.claim_state),
                    to_claim_state: claim_state,
                    from_lane_state: from_lane,
                    to_lane_state: to_lane,
                    decision,
                    recovery_action: recovery,
                    stage: job.stage.clone(),
                    stage_attempt_id: lease.as_ref().map(|l| l.stage_attempt_id.clone()),
                    rationale: rationale.clone(),
                },
                now,
            )
            .await
            .with_context(|| {
                format!(
                    "stage-output trust: record_reconciliation_decision {}",
                    job.job_id
                )
            })?;

        state
            .upsert_reconciliation_state(&ReconciliationStateRow {
                job_id: job.job_id.clone(),
                attempt_id: job.attempt_id.clone(),
                issue_number: job.issue_number,
                claim_state,
                lane_state: to_lane,
                decision,
                recovery_action: recovery,
                stage: job.stage.clone(),
                stage_attempt_id: lease.as_ref().map(|l| l.stage_attempt_id.clone()),
                lease_id: lease.as_ref().map(|l| l.lease_id.clone()),
                cooldown_id: None,
                workpad_comment_id: Some(job.workpad_comment_id.clone()),
                branch_name: job.branch_name.clone(),
                pr_number: job.pr_number.clone(),
                pr_url: job.pr_url.clone(),
                worktree_path: job.worktree_path.clone(),
                container_id: job.container_id.clone(),
                session_id: prior.as_ref().and_then(|r| r.session_id.clone()),
                reconciled_at: now.to_string(),
                created_at: prior
                    .as_ref()
                    .map(|r| r.created_at.clone())
                    .unwrap_or_else(|| now.to_string()),
                updated_at: now.to_string(),
            })
            .await
            .with_context(|| {
                format!(
                    "stage-output trust: upsert_reconciliation_state {}",
                    job.job_id
                )
            })?;

        match outcome.trust {
            StageOutputTrust::Trusted => report.trusted += 1,
            StageOutputTrust::Stale => report.stale += 1,
            StageOutputTrust::Ignored => report.ignored += 1,
            StageOutputTrust::Contradictory => {
                report.contradictory += 1;
                report.needs_attention += 1;
            }
            StageOutputTrust::Invalid => {
                report.invalid += 1;
                report.needs_attention += 1;
            }
            StageOutputTrust::Missing => {
                report.missing += 1;
                report.needs_attention += 1;
            }
            StageOutputTrust::AttachNeeded => {
                report.attach_needed += 1;
                report.needs_attention += 1;
            }
        }
        if impossible {
            report.needs_attention += 1;
        }

        report.jobs.push(VerifiedStageOutput {
            issue_number: job.issue_number,
            job_id: job.job_id.clone(),
            trust: outcome.trust,
            decision,
            recovery,
            from_lane_state: from_lane,
            to_lane_state: to_lane,
            rationale,
        });
        report.total += 1;
    }
    Ok(report)
}
```

- [ ] **Step 4: Run the orchestrator + classify + type tests — verify all pass**

Run: `rtk proxy cargo test -p overmind --lib stage_output_trust 2>&1 | tail -8`
Expected: PASS — `type_tests` + `classify_tests` + `orchestrator_tests` all green. If `contradictory_backward_stage_records_decision_ac5` fails, confirm the artifact file written is `<stages>/verify.json` containing a `"stage":"plan"` body (the job is on `verify`, the read path is `<stage_output_path>/verify.json`, and the parsed claimed stage `plan` is a backward move ⇒ `Contradictory`).

- [ ] **Step 5: clippy + fmt**

Run: `rtk proxy cargo clippy -p overmind --lib -- -D warnings && rtk proxy cargo fmt -p overmind -- --check`
Expected: clean. Resolve any unused-import / needless-clone lints minimally.

- [ ] **Step 6: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust add crates/master/src/stage_output_trust.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust commit -m "Issue 75: async verify_stage_outputs orchestrator — read-only artifact + D6 attempt identity + #71 persistence + lesson-8b degrade (D6/D7/D8; AC2/AC5/AC6)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: AC7 integration suite `stage_output_trust_lifecycle.rs`

**Files:**
- Test (create): `crates/master/tests/stage_output_trust_lifecycle.rs`

- [ ] **Step 1: Write the failing AC7 integration suite**

Create `crates/master/tests/stage_output_trust_lifecycle.rs` (mirrors the `worker_recovery_lifecycle.rs` fixture idiom; AC7 = missing / malformed / stale / mismatched-attempt / contradictory / trusted across Plan, Execute, Verify over a real temp `StateStore`; AC5 records-a-decision; operator-safe rationale):

```rust
//! Issue #75 (Phase 2c / Slice 5) — stage-output trust integration over
//! a real temp StateStore. AC7: missing / malformed / stale /
//! mismatched-attempt / contradictory / trusted across Plan, Execute,
//! Verify. AC5: a contradiction durably records a reconciliation
//! decision. Mirrors the worker_recovery_lifecycle.rs fixture idiom.

use overmind::accounts::{AccountSnapshotInput, AuditActorKind, LeaseRequest};
use overmind::reconciliation::{LaneState, ReconciliationDecision, RecoveryAction};
use overmind::stage_output_trust::{verify_stage_outputs, StageOutputTrust};
use overmind::state::{JobRow, StateStore};

const NOW: &str = "2026-05-19T12:00:00.000Z";

fn tmp() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", dir.path().join("state.db").display());
    (dir, url)
}

fn job(issue: i64, id: &str, state: &str, stage: &str) -> JobRow {
    JobRow {
        job_id: id.to_string(),
        attempt_id: format!("{id}-1"),
        issue_number: issue,
        state: state.to_string(),
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".to_string(),
        workflow_hash: "deadbeef".to_string(),
        account: "acct-seed".to_string(),
        lane: "lane-0".to_string(),
        stage: stage.to_string(),
        workpad_comment_id: format!("100{issue}"),
        created_at: "2026-05-19T00:00:00.000Z".to_string(),
        updated_at: "2026-05-19T00:00:00.000Z".to_string(),
        worktree_path: None,
        container_id: None,
        stage_output_path: None,
        branch_name: Some(format!("overmind/issue-{issue}")),
        pr_number: None,
        pr_url: None,
        last_heartbeat_at: None,
    }
}

fn write_artifact(base: &std::path::Path, stage: &str, json: &str) -> String {
    let stages = base.join("stages");
    std::fs::create_dir_all(&stages).unwrap();
    std::fs::write(stages.join(format!("{stage}.json")), json).unwrap();
    stages.to_string_lossy().to_string()
}

fn ok_output(stage: &str) -> String {
    format!(
        r#"{{"stage":"{stage}","status":"success","summary":"done",
           "evidence":["src/x.rs:1"],"next_action":"proceed",
           "follow_up_requests":[],"workpad_update":{{}},"error":null}}"#
    )
}

async fn seed_acct(s: &StateStore) {
    s.sync_accounts(
        &[AccountSnapshotInput {
            account_id: "acct-seed".into(),
            alias: "acct-seed-alias".into(),
            group: "team-alpha".into(),
            provider: "claude".into(),
            credential_ref: "env:CLAUDE_TOKEN".into(),
            enabled: true,
            weight: 1,
            max_concurrent_leases: 4,
        }],
        AuditActorKind::Master,
        NOW,
    )
    .await
    .unwrap();
}

async fn lease(s: &StateStore, job_id: &str, issue: i64, stage: &str) {
    s.acquire_stage_attempt_lease(
        &LeaseRequest {
            job_id: job_id.into(),
            attempt_id: format!("{job_id}-1"),
            issue_number: issue,
            stage: stage.into(),
            account_id: "acct-seed".into(),
        },
        NOW,
        "2026-05-19T13:00:00.000Z",
    )
    .await
    .unwrap();
}

// --- AC7: missing, across Plan/Execute/Verify ---
#[tokio::test]
async fn missing_output_each_stage_is_missing() {
    for (issue, stage, st) in [
        (700, "plan", "planning"),
        (701, "execute", "executing"),
        (702, "verify", "verifying"),
    ] {
        let (_d, url) = tmp();
        let s = StateStore::open(&url).await.unwrap();
        let mut j = job(issue, &format!("job-{issue}"), st, stage);
        j.stage_output_path = Some("/no/such/stages".into());
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.jobs[0].trust, StageOutputTrust::Missing, "{stage}");
        assert!(rep.needs_attention >= 1);
    }
}

// --- AC7: malformed, across Plan/Execute/Verify ---
#[tokio::test]
async fn malformed_output_each_stage_is_invalid() {
    for (issue, stage, st) in [
        (703, "plan", "planning"),
        (704, "execute", "executing"),
        (705, "verify", "verifying"),
    ] {
        let (d, url) = tmp();
        let s = StateStore::open(&url).await.unwrap();
        let p = write_artifact(&d.path().join(format!("wt-{issue}")), stage, "{ broken");
        let mut j = job(issue, &format!("job-{issue}"), st, stage);
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.jobs[0].trust, StageOutputTrust::Invalid, "{stage}");
    }
}

// --- AC7: trusted, across Plan/Execute/Verify ---
#[tokio::test]
async fn trusted_output_each_stage_advances_without_rerun() {
    for (issue, stage, st) in [
        (706, "plan", "planning"),
        (707, "execute", "executing"),
        (708, "verify", "verifying"),
    ] {
        let (d, url) = tmp();
        let s = StateStore::open(&url).await.unwrap();
        seed_acct(&s).await;
        let p = write_artifact(&d.path().join(format!("wt-{issue}")), stage, &ok_output(stage));
        let mut j = job(issue, &format!("job-{issue}"), st, stage);
        j.stage_output_path = Some(p);
        s.claim_job(&j).await.unwrap();
        lease(&s, &format!("job-{issue}"), issue, stage).await;
        let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
        assert_eq!(rep.jobs[0].trust, StageOutputTrust::Trusted, "{stage}");
        assert_eq!(rep.jobs[0].decision, ReconciliationDecision::Proceed);
        // AC6: Trusted is RECORDED so #72/#73/#74 do not re-run the work.
        let recon = s
            .get_reconciliation_state(&format!("job-{issue}"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recon.decision, ReconciliationDecision::Proceed);
        assert_eq!(recon.stage, stage, "#75 never moves the stage");
    }
}

// --- AC7: mismatched attempt => Stale (must not advance), Execute ---
#[tokio::test]
async fn mismatched_attempt_execute_is_stale() {
    use overmind::reconciliation::JobClaimState;
    use overmind::state::ReconciliationStateRow;
    let (d, url) = tmp();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    let p = write_artifact(&d.path().join("wt-709"), "execute", &ok_output("execute"));
    let mut j = job(709, "job-709", "executing", "execute");
    j.stage_output_path = Some(p);
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-709", 709, "execute").await;
    s.upsert_reconciliation_state(&ReconciliationStateRow {
        job_id: "job-709".into(),
        attempt_id: "job-709-1".into(),
        issue_number: 709,
        claim_state: JobClaimState::Active,
        lane_state: LaneState::Running,
        decision: ReconciliationDecision::Resume,
        recovery_action: RecoveryAction::ResumeSameWorker,
        stage: "execute".into(),
        stage_attempt_id: Some("superseded-attempt".into()),
        lease_id: None,
        cooldown_id: None,
        workpad_comment_id: None,
        branch_name: None,
        pr_number: None,
        pr_url: None,
        worktree_path: None,
        container_id: None,
        session_id: None,
        reconciled_at: "2026-05-19T11:00:00.000Z".into(),
        created_at: "2026-05-19T11:00:00.000Z".into(),
        updated_at: "2026-05-19T11:00:00.000Z".into(),
    })
    .await
    .unwrap();
    let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
    assert_eq!(
        rep.jobs[0].trust,
        StageOutputTrust::Stale,
        "AC4/AC7: a superseded attempt's output must not advance"
    );
}

// --- AC7: stale timestamp => Stale, Plan (no lease => attempt
// Unknown, so the stale mtime fails closed; a Match artifact's old
// mtime is expected and stays Trusted — see the T2 pair
// stale_timestamp_without_match_is_stale /
// trusted_when_match_even_if_timestamp_stale). ---
#[tokio::test]
async fn stale_timestamp_no_lease_is_stale() {
    let (d, url) = tmp();
    let s = StateStore::open(&url).await.unwrap();
    let p = write_artifact(&d.path().join("wt-710"), "plan", &ok_output("plan"));
    let mut j = job(710, "job-710", "planning", "plan");
    j.stage_output_path = Some(p);
    s.claim_job(&j).await.unwrap();
    // NO lease is acquired => the orchestrator derives
    // AttemptIdentity::Unknown. With stale_threshold_seconds = 0 and a
    // NOW far in the future the just-written file's mtime is strictly
    // before the boundary (now - 0), so timeliness is Stale; because
    // attempt is NOT a positive Match the stale mtime fails closed.
    let far_future = "2099-01-01T00:00:00.000Z";
    let rep = verify_stage_outputs(&s, 0, far_future).await.unwrap();
    assert_eq!(
        rep.jobs[0].trust,
        StageOutputTrust::Stale,
        "AC7: a file older than the freshness boundary with no \
         current-attempt Match is Stale"
    );
}

// --- AC7 + AC5: contradictory (backward stage) records a decision, Verify ---
#[tokio::test]
async fn contradictory_verify_records_a_decision_and_is_operator_safe() {
    let (d, url) = tmp();
    let s = StateStore::open(&url).await.unwrap();
    seed_acct(&s).await;
    // Job on `verify`; the verify.json artifact CLAIMS `plan` (backward).
    let p = write_artifact(&d.path().join("wt-711"), "verify", &ok_output("plan"));
    let mut j = job(711, "job-711", "verifying", "verify");
    j.stage_output_path = Some(p);
    s.claim_job(&j).await.unwrap();
    lease(&s, "job-711", 711, "verify").await;
    let rep = verify_stage_outputs(&s, 3600, NOW).await.unwrap();
    let v = &rep.jobs[0];
    assert_eq!(v.trust, StageOutputTrust::Contradictory);
    assert_eq!(v.decision, ReconciliationDecision::PendingAttach);
    // AC5: a reconciliation decision is durably recorded.
    let decs = s.list_reconciliation_decisions("job-711").await.unwrap();
    assert_eq!(decs.len(), 1, "AC5: the contradiction is recorded");
    assert_eq!(decs[0].to_lane_state, LaneState::AttachNeeded);
    // AC6: the recorded rationale is operator-safe.
    assert!(
        !decs[0].rationale.contains("acct-seed")
            && !decs[0].rationale.to_lowercase().contains("credential")
            && !decs[0].rationale.contains("claude"),
        "operator-safe rationale: {}",
        decs[0].rationale
    );
}

// --- Invariant: #75 acquires NO lease, NEVER moves the stage. ---
#[tokio::test]
async fn verify_pass_acquires_no_lease_and_never_moves_stage() {
    let (dir, url) = tmp();
    let s = StateStore::open(&url).await.unwrap();
    let p = write_artifact(&dir.path().join("wt-712"), "plan", &ok_output("plan"));
    let mut j = job(712, "job-712", "planning", "plan");
    j.stage_output_path = Some(p);
    s.claim_job(&j).await.unwrap();
    verify_stage_outputs(&s, 3600, NOW).await.unwrap();
    let db = dir.path().join("state.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let leases: i64 = conn
        .query_row("SELECT COUNT(*) FROM account_leases", [], |r| r.get(0))
        .unwrap();
    assert_eq!(leases, 0, "#75 acquires NO lease");
    let stage: String = conn
        .query_row(
            "SELECT stage FROM jobs WHERE job_id='job-712'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stage, "plan", "#75 never mutates JobRow.stage");
}
```

- [ ] **Step 2: Run the suite — verify it fails**

Run: `rtk proxy cargo test -p overmind --test stage_output_trust_lifecycle 2>&1 | tail -5`
Expected: FAIL — the suite already compiles against the T1-T3 public API, but if any assertion is off it fails here. The first run after T1-T3 should COMPILE; if it does not, fix the import path (`overmind::stage_output_trust::{verify_stage_outputs, StageOutputTrust}`).

- [ ] **Step 3: Make it pass (no new impl expected — the API is complete from T3)**

The orchestrator from T3 already implements every behavior asserted here. If a test fails, the fix is in `stage_output_trust.rs` (e.g. the `stale_timestamp_no_lease_is_stale` test relies on the file-mtime freshness signal computed in the orchestrator AND on the no-lease ⇒ `AttemptIdentity::Unknown` derivation — confirm the `output_ts` mtime branch, the `Timeliness::Stale` comparison, and that the stale-mtime early return fires only when attempt is NOT a positive `Match`). Do NOT weaken an assertion to make it pass; fix the implementation.

- [ ] **Step 4: Run the suite — verify it passes**

Run: `rtk proxy cargo test -p overmind --test stage_output_trust_lifecycle 2>&1 | tail -5`
Expected: PASS — all AC7 scenarios green (`7 passed`).

- [ ] **Step 5: clippy + fmt + full module re-run**

Run: `rtk proxy cargo clippy -p overmind --tests -- -D warnings && rtk proxy cargo fmt -p overmind -- --check && rtk proxy cargo test -p overmind --lib stage_output_trust 2>&1 | tail -3`
Expected: clippy clean, fmt clean, lib `stage_output_trust` still green.

- [ ] **Step 6: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust add crates/master/tests/stage_output_trust_lifecycle.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust commit -m "Issue 75: AC7 stage_output_trust_lifecycle integration — missing/malformed/stale/mismatched/contradictory/trusted across Plan,Execute,Verify (AC7; AC5 records-a-decision)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: `VerifyStageOutputs` CLI verb + `run_dispatch_once` after-#74 wiring + cli.rs exit-code tests

**Files:**
- Modify: `crates/master/src/main.rs` (verb def after the `RecoverWorkers` block ~`:290`, match arm after ~`:402`, new `run_verify_stage_outputs` fn after `run_recover_workers` ~`:1554`, the additive `verify_stage_outputs` call in `run_dispatch_once` after the #74 block ~`:1276`)
- Test: `crates/master/tests/cli.rs` (append)

- [ ] **Step 1: Write the failing cli.rs exit-code tests**

Append to `crates/master/tests/cli.rs` (mirrors the `recover_workers_*` idiom at `:2052-2184`; reuses the existing `bin()` + `install_fake_gh` helpers in that file):

```rust
#[test]
fn verify_stage_outputs_infra_error_on_missing_db_exits_1() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("nope"), b"not-a-dir").unwrap();
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}/nope/state.db\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    let out = std::process::Command::new(bin())
        .args(["--config", cfg.to_str().unwrap(), "verify-stage-outputs"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "DB open error => infra exit 1");
}

#[test]
fn verify_stage_outputs_clean_pass_exits_0() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        overmind::state::StateStore::open(&url).await.unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "verify-stage-outputs",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "clean (no non-terminal jobs) => zero needs-attention => exit 0"
    );
}

#[test]
fn verify_stage_outputs_needs_attention_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("state.db");
    let cfg = tmp.path().join("cfg.yaml");
    std::fs::write(
        &cfg,
        format!(
            "master:\n  bind_addr: \"0.0.0.0:8080\"\n  rabbitmq_url: \"amqp://localhost:5672\"\n  database_url: \"sqlite://{}\"\n  docker_registry: \"localhost:5000\"\n  nfs_export: \"/srv/overmind\"\n  nfs_host: \"localhost\"\nworkers:\n  - id: w1\n    host: localhost\n    ssh_user: overmind\n    os: ubuntu\n    max_lanes: 1\n    enabled: true\n",
            db.display()
        ),
    )
    .unwrap();
    // An `executing` job with NO stage_output_path => Missing =>
    // needs_attention => CLI exit 2.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let url = format!("sqlite://{}", db.display());
        let store = overmind::state::StateStore::open(&url).await.unwrap();
        store
            .claim_job(&overmind::state::JobRow {
                job_id: "job-993".into(),
                attempt_id: "job-993-1".into(),
                issue_number: 993,
                state: "executing".into(),
                workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
                workflow_hash: "deadbeef".into(),
                account: "acct-seed".into(),
                lane: "lane-0".into(),
                stage: "execute".into(),
                workpad_comment_id: "1009".into(),
                created_at: "2026-05-19T00:00:00.000Z".into(),
                updated_at: "2026-05-19T00:00:00.000Z".into(),
                worktree_path: None,
                container_id: None,
                stage_output_path: None,
                branch_name: Some("overmind/issue-993".into()),
                pr_number: None,
                pr_url: None,
                last_heartbeat_at: None,
            })
            .await
            .unwrap();
    });
    let (bin_dir, repo_dir) = install_fake_gh(tmp.path());
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{}", bin_dir.display(), orig_path);
    let out = std::process::Command::new(bin())
        .env("PATH", &new_path)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "verify-stage-outputs",
            "--repo-path",
            repo_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "missing stage output => needs-attention => exit 2"
    );
}

#[test]
fn verify_stage_outputs_bad_config_exits_2() {
    let out = std::process::Command::new(bin())
        .args(["--config", "/no/such/cfg.yaml", "verify-stage-outputs"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "bad config => exit 2");
}
```

- [ ] **Step 2: Run them — verify they fail**

Run: `rtk proxy cargo test -p overmind --test cli verify_stage_outputs 2>&1 | tail -5`
Expected: FAIL — clap rejects the unknown `verify-stage-outputs` subcommand (exit 2 from clap, but the `_infra_error` / `_needs_attention` cases will not produce the expected code yet → assertion failures), confirming the verb is not wired.

- [ ] **Step 3: Add the clap verb (insert immediately AFTER the `RecoverWorkers { ... }` block, before `AccountDisable`)**

In `crates/master/src/main.rs`, after the closing `}` of the `RecoverWorkers { ... }` variant (the `repo_path` arg block ending ~`:290`) and before `/// Phase 2b (#64): operator op — disable an account`, insert:

```rust
    /// Phase 2c (#75): stage output trust & stale detection — run a
    /// stage-output-trust pass over every non-terminal job BEFORE
    /// normal dispatch. Reads the structured stage-output artifact
    /// READ-ONLY and classifies it into a closed trust outcome
    /// (trusted/stale/ignored/contradictory/invalid/missing/
    /// attach_needed); stale/contradictory/invalid/missing/attach
    /// fail closed, trusted is RECORDED so completed work is not
    /// re-run. It NEVER mutates the job stage, creates a PR/lease/
    /// worker, touches git/docker, or writes the Workpad. Exit 0 clean,
    /// 2 on needs-attention OR bad config (codebase config-class exit-2
    /// convention), 1 on runtime/DB/slug infra error.
    VerifyStageOutputs {
        /// Prepared local repo (used to resolve the GitHub repo slug,
        /// kept for parity with recover-workers; #75 does NO gh call).
        #[arg(long, value_name = "PATH", default_value = ".")]
        repo_path: std::path::PathBuf,
    },
```

- [ ] **Step 4: Add the command match arm (after the `RecoverWorkers` arm ~`:402`)**

In the `match` over `Commands` in `main()`, after:
```rust
        Some(Commands::RecoverWorkers { repo_path }) => {
            run_recover_workers(&cli.config, &repo_path)
        }
```
insert:
```rust
        Some(Commands::VerifyStageOutputs { repo_path }) => {
            run_verify_stage_outputs(&cli.config, &repo_path)
        }
```

- [ ] **Step 5: Add `run_verify_stage_outputs` (insert immediately AFTER the `run_recover_workers` fn, ~`:1554`, before `fn run_claim_issue`)**

```rust
fn run_verify_stage_outputs(config_path: &std::path::Path, repo_path: &std::path::Path) -> ExitCode {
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
        // Resolve the repo slug only for parity with recover-workers's
        // CLI shape (a slug failure is infra, exit 1). #75 does NO gh
        // call — all evidence is the durable DB + the read-only
        // structured stage-output artifact.
        let _repo = match overmind::workpad::GhWorkpadStore::from_repo_path(repo_path) {
            Ok(w) => w.slug().to_string(),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "verify-stage-outputs: resolving repo slug failed: {e:#}"
                );
                return ExitCode::from(1);
            }
        };
        let stale = cfg.heartbeat_settings().stale_threshold_seconds;
        let now = overmind::protocol::now_rfc3339();
        match overmind::stage_output_trust::verify_stage_outputs(&state, stale, &now).await {
            Ok(report) => {
                let summary = format!(
                    "verify-stage-outputs: total={} trusted={} stale={} \
                     ignored={} contradictory={} invalid={} missing={} \
                     attach_needed={} needs_attention={}",
                    report.total,
                    report.trusted,
                    report.stale,
                    report.ignored,
                    report.contradictory,
                    report.invalid,
                    report.missing,
                    report.attach_needed,
                    report.needs_attention,
                );
                for v in &report.jobs {
                    println!(
                        "issue {} job {}: trust={} decision={} recovery={} \
                         {:?}->{} — {}",
                        v.issue_number,
                        v.job_id,
                        v.trust.as_str(),
                        v.decision.as_str(),
                        v.recovery.as_str(),
                        v.from_lane_state.map(|s| s.as_str()),
                        v.to_lane_state.as_str(),
                        v.rationale,
                    );
                }
                if report.needs_attention > 0 {
                    let _ = writeln!(io::stderr(), "{summary}");
                    ExitCode::from(2)
                } else {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "verify-stage-outputs failed: {e:#}");
                ExitCode::from(1)
            }
        }
    })
}
```

- [ ] **Step 6: Wire the additive call into `run_dispatch_once` (immediately AFTER the #74 `recover_workers` block, BEFORE `let source = ...`)**

In `run_dispatch_once`, the #74 block ends with:
```rust
        if let Err(e) =
            overmind::worker_recovery::recover_workers(&state, worker_stale, &worker_recovery_now)
                .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: worker recovery pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
```
Immediately after that closing `}` and BEFORE `let source = overmind::dispatch::GhReadyCandidateSource { repo };`, insert:
```rust
        // Phase 2c (#75): stage-output trust & stale detection runs
        // immediately AFTER #74's worker/lane recovery and BEFORE
        // normal dispatch. It reads each non-terminal job's structured
        // stage-output artifact READ-ONLY and RECORDS a closed trust
        // outcome via #71 persistence so the merged #72/#73/#74 passes
        // do not re-run completed work (AC6); stale/contradictory/
        // invalid/missing fail closed. It acquires NO lease, starts NO
        // worker, touches NO FS-beyond-the-artifact/git/docker, writes
        // NO Workpad, and NEVER moves the job stage. Like #73/#74 it
        // runs before EVERY `dispatch-once` BY DESIGN (continuous
        // IDEMPOTENT self-heal — a clean set is a fast no-op).
        // Fail-closed: a `verify_stage_outputs` INFRA error fails this
        // whole round BEFORE any dispatch (no partial dispatch on a
        // half-verified DB).
        let stage_trust_now = overmind::protocol::now_rfc3339();
        let stage_trust_stale = cfg.heartbeat_settings().stale_threshold_seconds;
        if let Err(e) = overmind::stage_output_trust::verify_stage_outputs(
            &state,
            stage_trust_stale,
            &stage_trust_now,
        )
        .await
        {
            let _ = writeln!(
                io::stderr(),
                "dispatch-once: stage-output trust pass failed: {e:#}"
            );
            return ExitCode::from(1);
        }
```

- [ ] **Step 7: Run the new CLI tests + the #72/#73/#74 verb non-regression + the dispatch-once no-op regression**

Run:
```bash
rtk proxy cargo test -p overmind --test cli verify_stage_outputs 2>&1 | tail -3
rtk proxy cargo test -p overmind --test cli recover_workers 2>&1 | tail -3
rtk proxy cargo test -p overmind --test cli recover_restart 2>&1 | tail -3
rtk proxy cargo test -p overmind --test cli reconcile_dispatch 2>&1 | tail -3
rtk proxy cargo test -p overmind --test cli dispatch_once 2>&1 | tail -3
```
Expected: ALL PASS. `verify_stage_outputs_*` = 4 green; the #72/#73/#74 verbs unchanged (shared `main()` match); `dispatch_once_*` green (the additive #75 call is an idempotent fast no-op on the existing fixtures — a clean non-terminal set yields zero needs-attention and never aborts the round).

- [ ] **Step 8: clippy + fmt**

Run: `rtk proxy cargo clippy -p overmind --bins -- -D warnings && rtk proxy cargo fmt -p overmind -- --check`
Expected: clean.

- [ ] **Step 9: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust add crates/master/src/main.rs crates/master/tests/cli.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust commit -m "Issue 75: verify-stage-outputs CLI verb + run_dispatch_once after-#74 wiring + cli exit-code tests (0/2/1 + #72/#73/#74 non-regression)

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 6: CONTEXT.md `**Stage Output Trust**:` term + docs.rs guard

**Files:**
- Modify: `CONTEXT.md` (after the `_Avoid_:` line of `**Worker Session Recovery**:`, line ~189; before `**Workpad Liveness Exposure**:`, line ~191)
- Test: `crates/master/tests/docs.rs` (append after line ~100)

- [ ] **Step 1: Write the failing docs.rs guard (append after the `context_defines_worker_session_recovery_after_master_restart_recovery` test)**

Append to `crates/master/tests/docs.rs`:

```rust
#[test]
fn context_defines_stage_output_trust_after_worker_session_recovery() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let worker = s
        .find("**Worker Session Recovery**:")
        .expect("the #74 term must exist");
    let trust = s
        .find("**Stage Output Trust**:")
        .expect("the #75 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        worker < trust && trust < liveness,
        "Stage Output Trust must sit AFTER the #74 Worker Session \
         Recovery term and BEFORE Workpad Liveness Exposure \
         (worker={worker} trust={trust} liveness={liveness})"
    );
    let body = &s[trust..liveness];
    for needle in [
        "#75",
        "classify_stage_output_trust",
        "StageOutputTrust",
        "Trusted",
        "Stale",
        "Contradictory",
        "fail-closed",
        "cannot override canonical",
        "#76",
        "evidence path",
    ] {
        assert!(
            body.contains(needle),
            "the #75 term body must mention {needle:?}; body:\n{body}"
        );
    }
}
```

- [ ] **Step 2: Run it — verify it fails**

Run: `rtk proxy cargo test -p overmind --test docs context_defines_stage_output_trust 2>&1 | tail -4`
Expected: FAIL — `the #75 term must exist` (the CONTEXT.md term is not yet written).

- [ ] **Step 3: Insert the CONTEXT.md term**

In `CONTEXT.md`, between the `_Avoid_:` line of `**Worker Session Recovery**:` (`_Avoid_: worker reaper, lane restarter, session resumer, stale-job auto-restart, exit-code classifier`) and the blank line before `**Workpad Liveness Exposure**:`, insert (a blank line, then the term, then its `_Avoid_:` line, then a blank line):

```text
**Stage Output Trust**:
The master-owned STAGE-OUTPUT-TRUST recovery pass (`stage_output_trust` module, Issue #75) — the trust-classification analogue of #74's **Worker Session Recovery** (which recovers lane liveness). It runs immediately AFTER #74's `recover_workers` and BEFORE normal dispatch (an additive call in `run_dispatch_once` plus the additive `verify-stage-outputs` CLI verb); like #73/#74 it runs before EVERY `dispatch-once` BY DESIGN — a continuous, IDEMPOTENT self-heal (a clean set is a fast no-op). It enumerates non-terminal jobs via the EXISTING `state::list_non_terminal_jobs` (reuse — no new enumerate) and iterates those enumerated `JobRow`s DIRECTLY (no `find_job_by_issue` per-issue re-read). Per row the PURE total deterministic fail-closed `classify_stage_output_trust` core (mirrors #74 `classify_lane_recovery`) maps a pre-read `StageOutputTrustEvidence` to a CLOSED `StageOutputTrust` outcome — exactly `trusted`/`stale`/`ignored`/`contradictory`/`invalid`/`missing`/`attach_needed`. Precedence is structured-output-FIRST: the natural-language sentinels are a fallback/compatibility signal ONLY and CANNOT override canonical structured output (a parsed canonical output is never overridden by `nl_sentinel_only`); the FROZEN `plan_gate::SENTINELS` is NOT re-imported. `Trusted` is NARROW: produced ONLY when the artifact parsed, the claimed stage is same-or-#71-`assert_forward_stage`-legal-forward vs the job stage, status is the advancing `success`, the attempt identity is `Match` (derived from the EXISTING `get_account_lease_for_job_latest` vs `get_reconciliation_state` reads — `state.rs` is BYTE-FROZEN for #75, NO new read), lease/account is `Consistent` or `NotApplicable` (where 2b is enabled), there is no DB/PR or internal contradiction, the evidence paths are syntactically well-formed, and the timestamp is not `Stale` UNLESS the attempt identity is a positive `Match`. ATTEMPT IDENTITY — NOT the artifact mtime vs the heartbeat-scale freshness boundary — IS THE AUTHORITATIVE STALENESS SIGNAL: stale output from a previous/superseded attempt cannot advance the current job (`Stale`), enforced PRIMARILY by `AttemptIdentity::Mismatch ⇒ Stale`; a positive `AttemptIdentity::Match` is authoritative current-attempt evidence that permits `Trusted` REGARDLESS of artifact mtime age (a valid current-attempt artifact is written once and then persists unmodified through every later stage, so an old mtime is EXPECTED — requeuing it would be an AC6 denial-of-recovery); a `Stale` timestamp only fails closed when attempt is NOT a positive `Match` (the mtime check is corroborating, never the primary authority). Contradictory output vs Workpad/DB/PR (or a backward claimed stage, or status==success with a typed error) RECORDS a reconciliation decision and FAILS CLOSED (`Contradictory`); absent ⇒ `Missing`; schema-invalid ⇒ `Invalid`; anything not provably trusted ⇒ the fail-closed default `attach_needed` (no magical recovery from unknown state). It DECIDES + RECORDS ONLY via #71's `record_reconciliation_decision` + `upsert_reconciliation_state` so the merged #72/#73/#74 passes (which read `get_reconciliation_state`) do not re-run completed work — that is how a trusted output advances recovery to the next fixed stage / final PR state WITHOUT #75 moving the stage itself. An #71-impossible `LaneState::try_transition` from a prior reconcile row's lane_state is degraded PER-JOB (`needs_attention++`, durable lane_state LEFT UNCHANGED, the pass CONTINUES — lesson 8b); only a genuine INFRA error aborts the whole pass. The rationale is operator-safe AT THE SOURCE (only job/issue/state/stage/trust tokens + booleans — NEVER a raw account_id/provider/credential). D8 READ BOUNDARY: #75 reads ONLY the structured artifact at `<JobRow.stage_output_path>/<stage>.json` READ-ONLY (the `plan_gate::read_artifact` precedent; #72 explicitly deferred this FS read to #75); "referenced evidence paths" is validated SYNTACTICALLY/PURELY (well-formed, non-empty when status=success) — full evidence-path artifact-existence is OUT (a worker-side / future concern). It NEVER mutates `JobRow.stage`/`jobs.state`, NEVER creates a PR/lease/worker, NEVER touches git/docker, and NEVER writes/corrects the GitHub **Overmind Workpad** (pending/attach Workpad rendering stays #76 / the #42-family). `state.rs`/`reconciliation.rs`/`reconcile_guard.rs`/`restart_recovery.rs`/`worker_recovery.rs`/`stage.rs` are byte-frozen for #75.
_Avoid_: stage output validator, artifact reconciler, stale stage detector, sentinel parser, workpad trust renderer
```

- [ ] **Step 4: Run the guard — verify it passes**

Run: `rtk proxy cargo test -p overmind --test docs 2>&1 | tail -4`
Expected: PASS — the new `context_defines_stage_output_trust_after_worker_session_recovery` plus the existing `context_defines_*` guards (the #74 guard's `body = &s[worker..liveness]` still contains all its needles — the #75 term is appended within that window but only adds content; every #74 needle remains present).

- [ ] **Step 5: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust add CONTEXT.md crates/master/tests/docs.rs
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust commit -m "Issue 75: CONTEXT.md Stage Output Trust term (D10) + docs.rs ordering guard

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: `slice75_e2e.sh` + plan==code + full workspace gate

**Files:**
- Create: `scripts/test/slice75_e2e.sh`

- [ ] **Step 1: Create the slice75_e2e.sh smoke (mirrors `slice74_e2e.sh` structure EXACTLY)**

Create `scripts/test/slice75_e2e.sh`:

```bash
#!/usr/bin/env bash
# Issue 75 (Phase 2c / Slice 5) — stage output trust & stale detection
# smoke. Additive: a new stage_output_trust module (pure core + async
# pass) + a verify-stage-outputs CLI verb + a run_dispatch_once
# after-#74 call site + one CONTEXT term. dispatch_guard/plan_gate/
# workpad/reconciliation/reconcile_guard/restart_recovery/
# worker_recovery/stage/token_classifier/dispatch/daemon AND state.rs
# are BYTE-FROZEN (D6: #75 adds NO state.rs read — attempt identity
# uses the EXISTING get_account_lease_for_job_latest +
# get_reconciliation_state reads; this is STRONGER than #73/#74's
# additive-only and is the lesson-7 supersession at the #75 layer:
# slice75_e2e does NOT chain slice74_e2e — slice74_e2e treats state.rs
# as additive while #75 byte-freezes it, so the freeze sets differ;
# instead the intervening #71-#74 + Phase-2b suites are re-run DIRECTLY
# and ONLY the authoritative Phase-2a gate slice51_e2e is chained,
# exactly the pattern slice73_e2e/slice74_e2e documented).
#
# AC1: the trust classifier returns the closed outcomes trusted/stale/
#   ignored/contradictory/invalid/missing/attach_needed.
# AC2: trust checks validate stage/status/attempt id/lease+account
#   metadata (where 2b enabled)/referenced evidence paths/timestamps/
#   current job-stage consistency.
# AC3: natural-language sentinels are fallback/compat ONLY and cannot
#   override canonical structured output.
# AC4: stale output from a previous attempt cannot advance the job.
# AC5: contradictory output vs Workpad/DB/PR records a reconciliation
#   decision and fails closed.
# AC6: trusted output advances recovery to the next fixed stage / final
#   PR state without rerunning completed work.
# AC7: tests cover missing/malformed/stale/mismatched-attempt/
#   contradictory/trusted for Plan, Execute, Verify.
#
# Deterministic offline harness — completes in seconds. Wall-clock guard
# < 12 min. Opt-in: OVERMIND_E2E=1; self-skips.
set -Eeuo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice75_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

log() { echo "[slice75_e2e] $*"; }
fail() { echo "[slice75_e2e] FAIL: $*" >&2; exit 1; }
ok() { echo "[slice75_e2e] OK: $*"; }

ROOT="$(git rev-parse --show-toplevel)"
START_EPOCH="$(date +%s)"

# --- AC1-AC6: the stage_output_trust module unit tests (the pure
# classify_stage_output_trust precedence core incl. AC3 sentinel
# subordination + AC4 stale-no-advance + AC5 contradictory-fail-closed
# + the never-panics/operator-safe full-matrix oracle; the
# verify_stage_outputs orchestrator over a real temp StateStore incl.
# the per-job lesson-8b degrade + the I3 two-rows-same-issue + the
# idempotent-2nd-pass).
if ! ( cd "$ROOT" && cargo test -p overmind --lib stage_output_trust >/dev/null 2>&1 ); then
  fail "stage_output_trust pure core + orchestrator unit tests failed (AC1-AC6)"
fi
ok "AC1-AC6 stage_output_trust classify core + orchestrator green"

# --- AC7: the integration scenarios (missing/malformed/stale/
# mismatched-attempt/contradictory/trusted across Plan,Execute,Verify;
# AC5 records-a-decision; AC6 operator-safe rationale; the no-lease /
# never-moves-stage invariant).
if ! ( cd "$ROOT" && cargo test -p overmind --test stage_output_trust_lifecycle >/dev/null 2>&1 ); then
  fail "stage_output_trust_lifecycle AC7 scenarios failed (AC5/AC6/AC7)"
fi
ok "AC5/AC6/AC7 stage-output-trust integration scenarios green"

# --- AC1/D9 (CLI): the verify-stage-outputs verb exit codes (0 clean /
# 2 needs-attention OR bad config / 1 infra) — and the #74 recover-
# workers + #73 recover-restart + #72 reconcile-dispatch verbs are
# UNCHANGED (shared main.rs match), and the additive #75
# verify_stage_outputs call in run_dispatch_once is an idempotent fast
# no-op on the existing dispatch-once fixtures.
if ! ( cd "$ROOT" && cargo test -p overmind --test cli verify_stage_outputs >/dev/null 2>&1 ); then
  fail "verify-stage-outputs CLI exit-code tests failed (AC1/D9)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_workers >/dev/null 2>&1 ); then
  fail "#74 recover-workers CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli recover_restart >/dev/null 2>&1 ); then
  fail "#73 recover-restart CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli reconcile_dispatch >/dev/null 2>&1 ); then
  fail "#72 reconcile-dispatch CLI regressed (shared main.rs)"
fi
if ! ( cd "$ROOT" && cargo test -p overmind --test cli dispatch_once >/dev/null 2>&1 ); then
  fail "dispatch-once CLI regressed (the additive #75 verify_stage_outputs wiring must be a no-op here)"
fi
ok "verify-stage-outputs 0/2/1 green; #72/#73/#74 verbs + dispatch-once unchanged (additive no-op)"

# --- D10: the CONTEXT.md Stage Output Trust glossary term guard.
if ! ( cd "$ROOT" && cargo test -p overmind --test docs >/dev/null 2>&1 ); then
  fail "CONTEXT.md Stage Output Trust term guard failed (D10)"
fi
ok "D10 CONTEXT.md Stage Output Trust term anchored after #74 term"

# --- Freeze: the named files MUST be byte-unchanged vs origin/main.
# state.rs is BYTE-FROZEN for #75 (D6: NO new read — attempt identity
# uses the EXISTING get_account_lease_for_job_latest +
# get_reconciliation_state).
CHANGED="$(git -C "$ROOT" diff --stat origin/main -- \
  crates/master/src/dispatch_guard.rs \
  crates/master/src/plan_gate.rs \
  crates/master/src/workpad.rs \
  crates/master/src/reconciliation.rs \
  crates/master/src/reconcile_guard.rs \
  crates/master/src/restart_recovery.rs \
  crates/master/src/worker_recovery.rs \
  crates/master/src/stage.rs \
  crates/master/src/token_classifier.rs \
  crates/master/src/dispatch.rs \
  crates/master/src/daemon.rs \
  crates/master/src/state.rs)"
[[ -z "$CHANGED" ]] || fail "freeze breach (a byte-frozen file changed): $CHANGED"
ok "freeze dispatch_guard/plan_gate/workpad/reconciliation/reconcile_guard/restart_recovery/worker_recovery/stage/token_classifier/dispatch/daemon/state byte-unchanged (D6 state.rs byte-frozen)"

# --- Phase-2a/2b/#71/#72/#73/#74 non-regression. slice75 does NOT
# transitively chain slice74_e2e (slice74_e2e asserts state.rs
# ADDITIVE-only for its own active_lease_for_job read; #75 byte-FREEZES
# state.rs — the freeze sets differ, so chaining would contradict). Per
# the documented slice73/slice74 supersession pattern we re-run the
# intervening suites DIRECTLY and chain ONLY the authoritative Phase-2a
# behavioral gate slice51_e2e.
#
# (a) #71 reconciliation substrate.
if ! ( cd "$ROOT" && cargo test -p overmind reconciliation >/dev/null 2>&1 ); then
  fail "#71 reconciliation substrate regressed (AC7)"
fi
ok "AC7 #71 reconciliation substrate green"

# (b) #72 reconcile_guard substrate.
if ! ( cd "$ROOT" && cargo test -p overmind reconcile_guard >/dev/null 2>&1 ); then
  fail "#72 reconcile_guard substrate regressed (AC7)"
fi
ok "AC7 #72 reconcile_guard substrate green"

# (c) #73 restart_recovery substrate + integration.
if ! ( cd "$ROOT" && \
    cargo test -p overmind restart_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test restart_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#73 restart_recovery substrate/integration regressed (AC7)"
fi
ok "AC7 #73 restart_recovery core + orchestrator + integration green"

# (d) #74 worker_recovery substrate + integration.
if ! ( cd "$ROOT" && \
    cargo test -p overmind worker_recovery >/dev/null 2>&1 && \
    cargo test -p overmind --test worker_recovery_lifecycle >/dev/null 2>&1 ); then
  fail "#74 worker_recovery substrate/integration regressed (AC7)"
fi
ok "AC7 #74 worker_recovery core + orchestrator + integration green"

# (e) Phase-2b #62/#63/#64 + #72 dispatch integration.
if ! ( cd "$ROOT" && \
    cargo test -p overmind --test dispatch_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test handoff_lifecycle >/dev/null 2>&1 && \
    cargo test -p overmind --test all_cooldown_lifecycle >/dev/null 2>&1 ); then
  fail "Phase-2b #62/#63/#64 + #72 dispatch integration regressed (AC7)"
fi
ok "AC7 Phase-2b/#72 integration suites green (direct)"

# (f) Phase-2a authoritative gate: slice51_e2e (pure behavioral, no
# freeze) — the exact gate slice73_e2e/slice74_e2e chain.
if ! ( cd "$ROOT" && OVERMIND_E2E=1 bash scripts/test/slice51_e2e.sh >/dev/null 2>&1 ); then
  fail "slice51_e2e (Phase-2a reviewable-PR + dispatch-guard) regressed (AC7)"
fi
ok "AC7 Phase-2a slice51_e2e still green (reviewable-PR + dispatch-guard preserved)"

ELAPSED=$(( $(date +%s) - START_EPOCH ))
(( ELAPSED < 720 )) || fail "wall clock ${ELAPSED}s exceeded 12 min sanity guard"
log "elapsed ${ELAPSED}s (< 12 min sanity guard)"
echo "[slice75_e2e] ALL OK"
```

- [ ] **Step 2: chmod + run the smoke**

Run:
```bash
chmod +x /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust/scripts/test/slice75_e2e.sh
( cd /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust && OVERMIND_E2E=1 bash scripts/test/slice75_e2e.sh )
```
Expected: ends with `[slice75_e2e] ALL OK` (every `OK:` line printed; the freeze check passes because state.rs and the other named files are byte-identical to origin/main).

- [ ] **Step 3: plan==code parity check**

Confirm the plan's quoted signatures still match the implementation (no drift introduced during the tasks):
```bash
cd /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust
grep -n "pub fn classify_stage_output_trust\|pub async fn verify_stage_outputs\|pub enum StageOutputTrust" crates/master/src/stage_output_trust.rs
grep -n "VerifyStageOutputs\|fn run_verify_stage_outputs\|stage_output_trust::verify_stage_outputs" crates/master/src/main.rs
```
Expected: `classify_stage_output_trust` + `verify_stage_outputs` + `StageOutputTrust` present in the module; `VerifyStageOutputs` verb + `run_verify_stage_outputs` fn + the `run_dispatch_once` call present in main.rs.

- [ ] **Step 4: Full workspace gate (the 731 + new total)**

Run: `rtk proxy cargo test --workspace 2>&1 | grep -E "test result:" | grep -oE "[0-9]+ passed|[0-9]+ failed|[0-9]+ ignored" | awk '{a[$2]+=$1} END{for(k in a) print k"="a[k]}'`
Expected: `failed=0`, `ignored=1`, `passed=771` (baseline **731** + the #75 additions: `type_tests` 1 + `classify_tests` 18 + `orchestrator_tests` 9 + `stage_output_trust_lifecycle` 7 + `cli` `verify_stage_outputs_*` 4 + `docs` 1 = **+40** → **771**; if the count differs by the exact number of new tests you actually wrote, that is fine — the load-bearing assertions are `failed=0` and `ignored=1` and `passed == 731 + (count of every #75 test added across the module + lifecycle + cli + docs)`).

> **Note on the expected total:** the precise final number is `731 + N` where `N` = the exact count of `#[test]`/`#[tokio::test]` functions this plan adds (T1: 1, T2: 18, T3: 9, T4: 7, T5: 4, T6: 1 → `N = 40` → **771**). If you add/split a test during implementation, recompute `N` and assert `passed == 731 + N` with `failed=0, ignored=1`. The known CI flake `crates/master/tests/heartbeat_db.rs::run_reaper_ticks_at_configured_interval` is NOT chased — on a flake re-run `gh run rerun --failed`.

- [ ] **Step 5: clippy + fmt (workspace)**

Run: `rtk proxy cargo clippy --workspace --all-targets -- -D warnings && rtk proxy cargo fmt --all -- --check`
Expected: clean (no warnings; fmt clean).

- [ ] **Step 6: Commit**

```bash
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust add scripts/test/slice75_e2e.sh
git -C /home/cisco/overmind/.claude/worktrees/issue-75-stage-output-trust commit -m "Issue 75: slice75_e2e smoke + freeze checks (state.rs byte-frozen, D6) + #71/#72/#73/#74 + Phase-2b direct non-regression

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Self-Review

### AC → Task coverage

| Acceptance criterion | Implemented by |
| --- | --- |
| AC1 — closed trust outcomes (trusted/stale/ignored/contradictory/invalid/missing/attach_needed) | T1 (`StageOutputTrust` 7-variant closed enum), T2 (`classify_stage_output_trust` produces each) |
| AC2 — trust checks validate stage/status/attempt id/lease+account (where 2b)/evidence paths/timestamps/job-stage consistency | T3 (orchestrator reduces ALL of these into `StageOutputTrustEvidence`), T2 (the pure predicate over them) |
| AC3 — sentinels are fallback/compat only, cannot override canonical | T2 (`sentinel_cannot_override_parsed_canonical_output`, `sentinel_only_with_no_structured_output_never_trusted`), D4 design note, T3 (`nl_sentinel_only` derived from parse-failure shape only; FROZEN `SENTINELS` not re-imported) |
| AC4 — stale output from a previous attempt cannot advance (enforced PRIMARILY by `AttemptIdentity::Mismatch ⇒ Stale`; a stale mtime fails closed ONLY when attempt is NOT a positive Match) | T2 (`mismatched_attempt_is_stale_ac4`, `stale_timestamp_without_match_is_stale`, `trusted_when_match_even_if_timestamp_stale`), T3 (`mismatched_attempt_is_stale_ac4`), T4 (`mismatched_attempt_execute_is_stale`, `stale_timestamp_no_lease_is_stale`) |
| AC5 — contradictory vs Workpad/DB/PR records a reconciliation decision and fails closed | T2 (`backward/db_pr/internally_contradictory` → `Contradictory`), T3 (`contradictory_backward_stage_records_decision_ac5`), T4 (`contradictory_verify_records_a_decision_and_is_operator_safe`) |
| AC6 — trusted advances recovery to the next fixed stage / final PR without rerun (a positive `AttemptIdentity::Match` is the authoritative current-attempt evidence that permits `Trusted` REGARDLESS of artifact mtime age, so a legitimately-completed stage older than the heartbeat freshness boundary is NOT requeued — no denial-of-recovery) | T2 (`trusted_when_match_even_if_timestamp_stale` pins the AC6 production case; `stale_timestamp_without_match_is_stale` pins the fail-closed non-Match direction), T3 (Trusted → `Proceed` RECORDED via #71 persistence; D5/D6 freshness-model note), T4 (`trusted_output_each_stage_advances_without_rerun` asserts the recorded `Proceed` + stage unchanged) |
| AC7 — tests cover missing/malformed/stale/mismatched-attempt/contradictory/trusted for Plan, Execute, Verify | T4 (`missing_output_each_stage_*`, `malformed_output_each_stage_*`, `trusted_output_each_stage_*`, `mismatched_attempt_execute_*`, `stale_timestamp_no_lease_is_stale`, `contradictory_verify_*`) |

### D1–D10 coverage

| Decision | Implemented by |
| --- | --- |
| D1 — new module mirroring `worker_recovery.rs` split + alphabetical lib.rs reg | T1 (module + `pub mod stage_output_trust;` between `stage` and `state`), T2 (pure core), T3 (thin async orchestrator) |
| D2 — closed 7-variant serde snake_case enum mirroring #71's idiom | T1 (`StageOutputTrust` + `as_str` + `FromStr<Err=String>` + round-trip test) |
| D3 — pure classifier input `StageOutputTrustEvidence` with closed sub-enums | T1 (`ParseEvidence`/`AttemptIdentity`/`LeaseConsistency`/`Timeliness` + struct), T3 (orchestrator builds it) |
| D4 — sentinel subordination | T2 (the two sentinel tests + the full-matrix Parsed-never-Missing invariant), D4 design note, T3 (`nl_sentinel_only` parse-failure-only) |
| D5 — narrow `Trusted`, everything else fails closed; total/never-panics oracle | T2 (the precedence core + `total_never_panics_*` ~78k-combination oracle) |
| D6 — attempt identity from EXISTING reads; state.rs BYTE-FROZEN | Investigation Findings (verified `get_account_lease_for_job_latest` exposes stage/stage_attempt_id/acquired_at), T3 (attempt derivation), T7 (state.rs in the freeze list) |
| D7 — #75 DECIDES + RECORDS only; #71-legal mapping; per-job degrade | D7 design note (the mapping table), T3 (the `match outcome.trust` mapping + the `try_transition` per-job degrade), T3 test `one_bad_job_does_not_starve_the_pass_lesson_8b` |
| D8 — read boundary (read-only artifact; syntactic evidence-path check) | D8 design note, T3 (`<stage_output_path>/<stage>.json` read-only + `evidence_paths_wellformed` syntactic), module doc + CONTEXT term + inline comment |
| D9 — slice75_e2e + the larger byte-freeze set incl. state.rs; chain only slice51 | T7 (`slice75_e2e.sh`) |
| D10 — CONTEXT.md term + docs.rs guard | T6 (the term inserted after #74 / before Workpad Liveness + the ordering guard) |

### Placeholder scan

No `TBD`/`TODO`/`implement later`/`fill in`/`add appropriate`/`similar to Task N`/`...` remain. The Task 3 first-draft + the `nl_sentinel_only` placeholder block were removed; Task 3 now contains exactly one COMPLETE compiling orchestrator with the `let nl_only = !matches!(parse, ParseEvidence::Parsed { .. });` derivation computed before `parse` is moved. Every code step shows the full Rust/bash.

### Type-consistency check

- `StageOutputTrust` (7 variants), `ParseEvidence` (`Parsed{claimed_stage,status}`/`MalformedSchema`/`FileMissing`), `AttemptIdentity` (`Match`/`Mismatch`/`Unknown`), `LeaseConsistency` (`Consistent`/`Inconsistent`/`NotApplicable`), `Timeliness` (`Fresh`/`Stale`/`Unknown`) — defined in T1, used identically in T2 (`ev(...)` helper, classifier) and T3 (orchestrator builds them) and T4 (via the public `verify_stage_outputs`/`StageOutputTrust`).
- `StageOutputTrustEvidence` field set (`parse`, `job_stage`, `job_state`, `attempt`, `lease`, `timeliness`, `evidence_paths_wellformed`, `db_pr_contradiction`, `internally_contradictory`, `nl_sentinel_only`) — identical in T1 (struct), T2 (`ev` constructor — 10 args in the exact field order), T3 (struct literal). The T2 `ev` helper builds all 10 fields in order; the T3 literal sets all 10. Consistent.
- `classify_stage_output_trust(&StageOutputTrustEvidence) -> StageOutputTrustOutcome` and `verify_stage_outputs(&StateStore, u64, &str) -> anyhow::Result<StageOutputTrustReport>` — signatures stable across T2/T3/T4/T5 (the CLI calls `overmind::stage_output_trust::verify_stage_outputs(&state, stale, &now)` with the same arity; the lifecycle suite calls `verify_stage_outputs(&s, 3600, NOW)`).
- `StageOutputTrustReport` fields (`jobs`, `total`, `trusted`, `stale`, `ignored`, `contradictory`, `invalid`, `missing`, `attach_needed`, `needs_attention`) and `VerifiedStageOutput` fields (`issue_number`, `job_id`, `trust`, `decision`, `recovery`, `from_lane_state`, `to_lane_state`, `rationale`) — defined in T1, populated in T3, read in T4 (`rep.jobs[0].trust`, `.decision`) and T5 (the CLI summary uses every report counter and every `VerifiedStageOutput` field). Consistent.
- #71 vocabulary used by the D7 mapping (`ReconciliationDecision::{Proceed,Requeue,PendingAttach}`, `RecoveryAction::{None,Requeue,AttachManually}`, `LaneState::{Running,Retryable,AttachNeeded}`) — every value is a real variant verified in `reconciliation.rs` and the targets respect the quoted `LaneState` allowed-sets (the per-job `try_transition` degrade handles the rest, lesson 8b).
- `state.rs` reads used: `list_non_terminal_jobs`, `get_account_lease_for_job_latest`, `get_reconciliation_state`, `record_reconciliation_decision`, `upsert_reconciliation_state`, `list_reconciliation_decisions` — all verified to exist on this worktree (D6: NO new read; state.rs byte-frozen). `ReconciliationDecisionInput`/`ReconciliationStateRow` field sets match the verified `state.rs:327-340` / `:296-318` definitions (the T3 struct literals set every field, mirroring `worker_recovery.rs:567-626`).

---

## Execution Handoff

**Plan complete and saved to `docs/superpowers/plans/2026-05-19-issue-75-stage-output-trust.md`. Two execution options:**

**1. Subagent-Driven (recommended)** - I dispatch a fresh subagent per task, review between tasks, fast iteration

**2. Inline Execution** - Execute tasks in this session using executing-plans, batch execution with checkpoints

**Which approach?**

**If Subagent-Driven chosen:**
- **REQUIRED SUB-SKILL:** Use superpowers:subagent-driven-development
- Fresh subagent per task + two-stage review

**If Inline Execution chosen:**
- **REQUIRED SUB-SKILL:** Use superpowers:executing-plans
- Batch execution with checkpoints for review
