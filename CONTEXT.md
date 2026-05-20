# Overmind Context

Overmind coordinates a master and workers to execute jobs on remote worker hosts and verify cluster foundation behavior.

## Language

**Worker Job**:
A unit of work assigned to one worker that produces exactly one **Job Result**.
_Avoid_: Delivery, message, task

**Worker AMQP Consume Loop**:
The worker boundary that consumes AMQP deliveries, validates the AMQP envelope, delegates valid **Worker Jobs**, publishes replies, and acknowledges deliveries.
_Avoid_: Worker runtime, executor

**Worker Job Execution**:
The worker boundary that executes one valid **Worker Job**, handles execution deadlines and assertions, maps Docker outcomes, and returns the resulting **Job Result** plus lane transitions.
_Avoid_: AMQP handler, consume loop

**Worker Execution Module**:
The worker module that owns **Worker Job Execution** behavior independently from AMQP delivery handling.
_Avoid_: Runtime, consume loop

**Job Result**:
The outcome returned by a **Worker Job** execution and published back to the master.
_Avoid_: Reply, response, Docker result

**Lane Transition**:
A worker-local state change that the runtime publishes to heartbeat state, such as idle to working or working to idle.
_Avoid_: Cleanup, result state

**Worker Job Execution Output**:
The local output of **Worker Job Execution**, consisting of one **Job Result** and any recorded **Lane Transitions** observed during execution.
_Avoid_: JobResult, AMQP reply

**Config Capability Query**:
A domain-ready decision the config module answers for command paths — resolving an enabled **Worker**, a bootstrap-capable Ubuntu **Worker**, the required NFS host, or heartbeat settings — so command paths do not re-interpret the YAML schema.
_Avoid_: config getter, schema lookup, find_worker check

**Master Daemon Runtime**:
The Master boundary that owns the `overmind master` lifecycle — registry startup, AMQP connection, heartbeat ingestor/reaper startup, shutdown handling, failure policy, and cleanup — independently of CLI argument dispatch.
_Avoid_: CLI, run_master, main

**NFS Assertion Execution**:
The Worker behavior, behind a single interface within the Worker Execution Module, that runs an `assert_nfs` **Worker Job** — marker preflight, the in-flight NFS watchdog, container-id watching, the outer timeout with abandoned-container cleanup, stdout capture, and NFS-specific **Job Result** mapping.
_Avoid_: NFS handler, consume-loop NFS logic, inline assertion branch

**Job Transport**:
The AMQP control-plane seam for the tracer **Worker Job** path — submitting a **Worker Job** and awaiting its correlated **Job Result** (master), and consuming Worker Jobs and publishing Job replies (worker) — owning channels, consumers, reply queues, delivery metadata, ACK policy, and the mandatory-return check. **Heartbeat Transport** is a distinct term living in the same seam.
_Avoid_: lapin wrapper, AMQP client, channel helper

**Heartbeat Transport**:
The part of the AMQP control-plane seam that carries **Heartbeat** payloads — the worker publish channel + state-exchange declare, and the master exchange/queue declare + bind, consume, routing-key parse, and ACK/NACK policy. Callers work in `Heartbeat` payloads and persistence outcomes; the stale reaper is separate (pure state-DB).
_Avoid_: heartbeat lapin glue, ingestor channel, publish_heartbeat caller

**Workflow Manifest**:
The repository-owned `OVERMIND_WORKFLOW.md` the master loads, schema-validates, template-renders, and SHA-256 snapshots before claiming a lane. It declares the fixed Phase 2a `plan -> execute -> verify` **Stage Specs**. It is the project-owned automation contract; there is no default fallback.
_Avoid_: workflow config, manifest file, spec document

**Stage Spec**:
One declared stage inside a **Workflow Manifest**: a stage `id`, a generic `runner` (`claude`, `codex`, `gemini`, or `shell`), and exactly one of a prompt template, a command, or a skill chain. The master depends on the stage `id` and runner contract, never on a specific provider.
_Avoid_: stage config, runner block, job spec

**Overmind Workpad**:
Exactly one master-managed GitHub issue comment, headed `## Overmind Workpad`, that is the issue-side source of truth for a job's **Workpad State** and **Lane Claim**. The master creates it or finds the existing one; agents never post duplicate progress comments.
_Avoid_: status comment, dashboard, progress note

**Lane Claim**:
The boundary at which the master commits a job to one account/lane and records `job_id`, `attempt_id`, `issue_number`, **Workpad State**, workflow ref + snapshot hash, account, lane, current stage, and the Workpad comment id to durable state. An invalid **Workflow Manifest** produces no Lane Claim.
_Avoid_: job claim, lease, lane lock

**Workpad State**:
The lifecycle state shown on the **Overmind Workpad** and stored with the **Lane Claim**: one of `claimed`, `planning`, `executing`, `verifying`, `pr_opened`, `pending`, `blocked`, `failed`.
_Avoid_: job status, phase, stage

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

**Lane**:
A single-account, single-lane runtime that owns a git **worktree**, a resolved **Artifact Dir**, and a **Runtime Durable Record**. The Plan **Stage** runs *inside* the lane's worktree via the provider-agnostic **Stage Runner**. Phase 2a is one account / one lane / Ubuntu only; the lane never branches on the runner provider to decide an outcome.
_Avoid_: container session, sandbox, executor, slot

**Artifact Tree**:
The `.overmind/` (or workflow-overridden) directory the lane scaffolds inside the worktree: `issue.json`, `workflow.json`, and the empty `stages/`, `logs/`, `pr/` directories. Stages write `stages/<id>.json` + `logs/<id>.log` at run time; #47 only writes `issue.json`/`workflow.json` and creates the empty dirs (Execute/Verify/PR contents are later slices).
_Avoid_: workspace, output folder, scratch dir, .overmind blob

**Artifact Dir**:
The single directory the **Artifact Tree** lives under. Workflow-provided (`artifact_dir` in the **Workflow Manifest**), defaulting to `.overmind`. Always git-excluded via a genuinely per-worktree `core.excludesFile` (set with `extensions.worktreeConfig` + `git config --worktree`, pointing at a per-worktree `<gitdir>/overmind-exclude` file — NOT `info/exclude`, which git treats as commondir-shared for linked worktrees) and never committed; the **Stage Runner** is parameterized by it. Exclusion is asserted via `git status --porcelain` cleanliness, never `git check-ignore`.
_Avoid_: artifact path, .overmind constant, output root

**Runtime Durable Record**:
The master's durable row for a job's runtime: the existing **Lane Claim** columns plus the seven runtime fields `worktree_path`, `container_id`, `stage_output_path`, `branch_name`, `pr_number`, `pr_url`, `last_heartbeat_at`. Persists all twelve PRD-listed fields for Phase 2c recovery (Phase 2a only writes the record; it does not auto-recover from it).
_Avoid_: lane state, job cache, recovery blob, runtime struct

**Execute Stage**:
The Phase 2a **Stage** that runs *after* the **Plan Gate** proceeds, inside the same single-account **Lane** worktree the **Plan Stage** ran in. It modifies tracked files (and runs implementation-local checks when applicable), then writes the **PR Draft Artifacts** and a schema-valid `execute.json` **Stage Output** (`stage: "execute"`). It NEVER creates the PR or runs `git commit`/`git push` — that is the master-owned PR lifecycle (#50). The reused, generalized **Execute Gate** decides its outcome from `status` + the **Reason Code** only, never the runner provider or the container exit code.
_Avoid_: execute step, code-gen phase, build stage, commit stage

**PR Draft Artifacts**:
The three text files the **Execute Stage** writes under the **Artifact Dir**'s `pr/` directory: `title.md` (the PR title), `body.md` (the PR body), and `commit_message.md` (the draft commit message — a TEXT artifact, NOT a `git commit`). They are drafts only; #50 reads them and performs the actual `git add`/`commit`/`push` + `gh pr create`. They live inside the git-excluded **Artifact Tree** and are never committed by #48.
_Avoid_: the PR, the commit, pr metadata, git draft

**Execute Gate**:
The generalized **Plan Gate**: `gate_stage(expected, output)` validates that a **Stage Output**'s `stage` equals the expected id (Rule 1, parameterized) and applies the same Rules 2–5 the **Plan Gate** always did. `gate_plan` is now the thin `gate_stage(Plan, …)` wrapper (behaviour unchanged) and `gate_execute` is `gate_stage(Execute, …)`. The gate is the only outcome authority for the **Execute Stage**; it derives the transition only from `status` + the **Reason Code**, never the provider, the prose, or the container exit code.
_Avoid_: execute checker, second gate, verdict parser v2

**Verify Stage**:
The Phase 2a **Stage** that runs *after* the **Execute Gate** proceeds, inside the SAME single-account **Lane** worktree the **Execute Stage** ran in. It runs the workflow-required validation command(s) and writes a schema-valid `verify.json` **Stage Output** (`stage: "verify"`); the validation-command attestation, exit-code, and referenced-log strings ride in the EXISTING `evidence: Vec<String>` strings + the opaque `workpad_update` — NO schema change. The reused, generalized **Verify Gate** decides its outcome from `status` + the **Reason Code** only, never the runner provider or the container exit code. It NEVER creates the PR or runs `git commit`/`git push` — that is the master-owned PR lifecycle (#50).
_Avoid_: verify step, test phase, qa stage, review stage

**Verify Gate**:
The generalized **Plan Gate** specialized to `verify`: `gate_verify(output)` is the thin `gate_stage(StageId::Verify, output)` wrapper (behaviour-identical to `gate_plan`/`gate_execute`; Rule 1 requires `stage: "verify"`, Rules 2–5 unchanged). It is the only outcome authority for the **Verify Stage**; it derives the transition only from `status` + the **Reason Code**, never the provider, the prose, or the container exit code. `gate_stage` itself is NOT extended for #49.
_Avoid_: verify checker, third gate, evidence gate

**Final Transition Check**:
The master's post-gate evidence validation, run ONLY when the **Verify Gate** proceeds, over the persisted **Lane** worktree + resolved **Artifact Dir**. It enforces (relaxed-but-real for Phase 2a): success+no-error (defensive), the workflow-required validation command is attested in `evidence[]`, no self-reported non-zero exit token, every referenced log/evidence path exists under the worktree, the **PR Draft Artifacts** + `execute.json` are present/coherent and the worktree has a non-empty change set, and no blocking/pending/blocked follow-up conflict. A PASS gates the **Reviewable** job state; any failure is `failed`/`invalid_stage_output` (no new **Reason Code** — the failing sub-check is conveyed in the Workpad reason text + `verify.log`). It is NOT part of the pure gate (`gate_stage` stays pure).
_Avoid_: verify gate v2, evidence linter, transition guard

**Reviewable**:
The durable `jobs.state` string the master sets when the **Verify Gate** proceeds AND the **Final Transition Check** passes. It is explicitly NOT a ninth **Workpad State** — `WorkpadState` stays the closed 8-variant set; the **Overmind Workpad** stays `verifying` and *reflects* the reviewable outcome in its body text ("verified — reviewable; master PR creation deferred to #50"). It is a free-form SQLite column value (NO migration; `schema_version` stays 3). #49 marks reviewable only; creating the PR is the master-owned later slice (#50).
_Avoid_: reviewable state, ready-for-review workpad, ninth state

**PR Lifecycle**:
The master-owned boundary that runs ONLY when the durable `jobs.state == "reviewable"` (set by #49): branch push, duplicate-PR detection, PR create/update, issue linkage (`Closes #<n>`), the **Overmind Workpad** `pr_opened` transition, and final **PR Body Evidence** composition from the structured **Stage Output**s. It is master-owned and is NOT a stage gate — it returns no gate outcome, reuses no **Plan Gate**/**Stage Runner**, and lives in its own `pr_lifecycle` module (the gate family stays pure). git/`gh` run as synchronous subprocesses in the persisted **Lane** worktree (the **Final Transition Check** precedent). It does NOT create follow-up GitHub issues or dependency labels — that stays #43.
_Avoid_: pr gate, finalize stage, pr runner, fourth gate

**PR Body Evidence**:
The master-composed final PR body, derived FRESH from the structured **Stage Output**s + the **Runtime Durable Record** + the **Lane** worktree (NOT by trusting the agent's `pr/body.md` draft as the whole body). It is the eight FROZEN `##` sections, in this exact order: `Issue`, `Plan`, `Changes`, `Verification`, `Smoke Test`, `Risk`, `Follow-ups`, `Overmind Evidence`. The `Smoke Test` section carries the AC4 minimum fields (issue number; workflow ref + hash; Plan→Execute→Verify completion status; time-to-PR or pending/blocking; final Workpad state; pending/blocking reason code when applicable) and the representative path appropriate to the PR. Composition is a pure function (no I/O — inputs are pre-read) so it is exhaustively unit-tested without git/`gh`.
_Avoid_: pr template, body builder, the eight headings, evidence blob

**Blocking Follow-up**:
A `FollowUpRequest` whose `kind == FollowUpKind::Blocking` or `blocks_current_job == true`. When #50 reads one in any **Stage Output** it opens NO PR: the parent **Lane Claim** is held `blocked` (durable `jobs.state="blocked"`, **Overmind Workpad** `blocked`/`blocking_dependency_unresolved` — the EXISTING gate Rule-2 **Reason Code**, no new code) and excluded from dispatch (the #51 guard reads the durable `blocked` state) until the dependency resolves. By open-pr time the job is `reviewable`, so the **Verify Gate** Rule 2 + the **Final Transition Check** already filtered a blocking follow-up in `verify.json` — the #50 path is DEFENSIVE (a blocking follow-up surfacing only in `plan.json`/`execute.json`). #50 classifies + sets parent state; it does NOT create the GitHub follow-up issue or dependency label (that stays #43).
_Avoid_: blocker, hard dependency, blocked followup issue

**Non-Blocking Follow-up**:
A `FollowUpRequest` whose `kind == FollowUpKind::NonBlocking` and `blocks_current_job == false`. The parent continues to its PR; each non-blocking follow-up is rendered as a linked follow-up entry in the **PR Body Evidence** `## Follow-ups` section (a PR-body link, not a GitHub issue — agents do not create GitHub issues, and #50 also does not; GitHub follow-up *issue* creation + dependency-label linking remains #43).
_Avoid_: soft followup, non_blocking issue, deferred task issue

**Duplicate-Dispatch Guard**:
The read-only pre-dispatch check in the master-owned `dispatch_guard` module: `find_job_by_issue` → `classify_dispatch` → a **Dispatch Verdict**, run BEFORE a new **Lane Claim** in `claim-issue`. The allow/deny is BINARY on whether a prior **Lane Claim** row exists for the issue (no row → allow; ANY prior row → reject/surface — NEVER a `jobs.state` equality, structurally dodging the #50 T3/T5 footgun). It rejects a second lane/PR for an issue with an active job, an active **Overmind PR** (`JobRow.pr_number.is_some()`), or a `pending`/`blocked`/`pr_opened` **Overmind Workpad**, and surfaces an ambiguous/`failed` prior attempt instead of starting another lane. It is READ-ONLY — it does NOT write or correct the existing **Overmind Workpad** (that is #42 reconciliation) and implements NO recovery (dead-container/stale-job/lease/replay/orphan recovery are Phase 2c). On a non-allow verdict the CLI prints a loud stderr line and exits 2 and does NOT claim; there is no `--force`/auto-retry (Phase 2a "no stale-job auto-restart").
_Avoid_: dispatch lock, claim mutex, dedupe gate, reconciliation guard

**Dispatch Verdict**:
The `DispatchVerdict` enum the **Duplicate-Dispatch Guard** returns: `Allow` / `RejectActivePr { number, url }` / `RejectActiveJob { state }` / `RejectWorkpadOccupied { state }` / `SurfaceAmbiguous { state }` (derive Debug/Clone/PartialEq/Eq). The allow/deny is binary on prior-row presence; the variant is chosen ONLY for the operator stderr message + AC mapping by the fixed priority: `pr_number.is_some()` → `RejectActivePr`; else active `jobs.state` (`claimed`/`planning`/`executing`/`verifying`/`reviewable`) → `RejectActiveJob`; else `pending`/`blocked`/`pr_opened` → `RejectWorkpadOccupied`; else (incl. `failed`/unknown) → `SurfaceAmbiguous`. Classification is total (no panic on an unexpected string). The guard conveys rejection via this enum + a loud stderr line + exit 2 — never a **Reason Code** or a Workpad write.
_Avoid_: dispatch result, guard enum, claim decision, allow flag

**Reconciliation State**:
The Phase-2c durable per-job reconciliation record (`reconciliation_state` table, migration v8): job/attempt/issue identity, a **Job Claim State**, a **Lane State**, a **Reconciliation Decision**, a **Recovery Action**, the current stage, and the available AC5 references (stage attempt, account lease, cooldown, Workpad comment id, branch, PR number/url, worktree, container/session ids — all nullable). Its `reconciled_at` IS the durable "last reconciled timestamp". It is ADDITIVE Phase-2c substrate consumed by reconciliation/recovery (#72-#77); it does NOT replace the Phase-2a **Runtime Durable Record** (`JobRow`), the **Workpad State**, or the **Reason Code**, and #71 wires NO reconciliation execution, dispatch, or recovery — it only defines + persists the closed state sets and the validated transition helpers. The `reconciliation_decisions` table is the append-only transition log; its `rationale` is operator-safe text only (never raw account ids, credentials, provider errors, emails, billing/quota, or logs).
_Avoid_: recovery state, replay log, durable checkpoint, reconcile cache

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

**Reconciliation-First Dispatch Guard**:
The master-owned DISPATCH-TIME reconciliation gate (`reconcile_guard` module, Issue #72): for each ready dispatch candidate it reads durable evidence DB-FIRST (`find_job_by_issue`, `job_has_active_lease`, `get_reconciliation_state`, the Workpad machine block; the cooldown-bypass read is deferred to #73+), classifies it with the PURE total fail-closed `classify_reconcile` into a #71 **Reconciliation Decision** + **Recovery Action** + **Job Claim State** + **Lane State**, records a sanitized **Reconciliation Decision** (`record_reconciliation_decision` + `upsert_reconciliation_state`, rejecting impossible #71 transitions via `try_transition`) on ANY CONFLICT/gating outcome (any decision that is NOT `proceed` AND NOT `resume`) (AC6), and GATES dispatch (via the additive `dispatch_once_reconciled` wrapper — bare `dispatch_once` byte-frozen) BEFORE account-lease acquisition and worker/lane allocation so a `proceed` OR `resume` decision CONTINUES (the AC1/AC5 resume path — `resume` is a legitimate non-conflicting continuation, behavior-equivalent to `proceed`, preserving #64's all-cooldown-resume contract), and every conflict (`blocked`/`pending_attach`/`failed`/`done`/`requeue`) → the existing `Skip{AmbiguousReconcile}` downgrade, NO lease. Duplicate-PR prevention is DB-first: a durable `JobRow.pr_number` ⇒ `done` with NO GitHub call; a bounded `gh pr list --head <branch> --state all` (the production `GhBoundedPrLookup`, shaped like `dispatch.rs::GhReadyCandidateSource`'s `-R <repo>` + `spawn_blocking`) runs ONLY on ambiguous/conflicting evidence (AC4). The pending/blocked/pr_opened Workpad detection and the bounded-gh ambiguity lookup are exercised at the REAL operator dispatch path via `dispatch_once_reconciled` (real `GhWorkpadStore` + `GhBoundedPrLookup`) — the bare byte-frozen `dispatch_once` does NO Workpad/gh. It DECIDES + GATES only — it executes NO recovery (master-restart #73 / worker #74 / stage-output classifier #75 / pending-attach Workpad #76 / final smoke #77 are OUT) and never writes/corrects the GitHub **Overmind Workpad** (that stays #76 / #42-family). It is SEPARATE from and does NOT replace the #51 claim-time **Duplicate-Dispatch Guard** (`dispatch_guard.rs`, byte-frozen): that is the binary-on-prior-row pre-`claim-issue` check; this is the dispatch-time Phase-2c reconciliation gate consuming #71's **Reconciliation State** / **Reconciliation Decision**.
_Avoid_: duplicate-dispatch guard, claim guard, reconciliation pass, recovery executor, workpad reconciler

**Master Restart Recovery**:
The master-owned STARTUP recovery pass (`restart_recovery` module, Issue #73) — the APPLY delta over the #72 **Reconciliation-First Dispatch Guard** (which only DECIDES + GATES at dispatch). It runs BEFORE normal dispatch — an additive call at the top of `run_dispatch_once` plus the additive `recover-restart` CLI verb. Because dispatch is CLI/scheduler-invoked (overmind has no persistent daemon dispatch-loop / single startup moment), the pass runs before EVERY `dispatch-once` BY DESIGN: a continuous, IDEMPOTENT self-heal (a fast no-op when there is nothing to recover — mostly leave-as-is/already-recovered, zero writes), NOT a one-shot restart hook. It enumerates every non-terminal job via the ADDITIVE `state::list_non_terminal_jobs` read (terminal = `done`/`failed`; everything else incl. `pending`/`claimed`/`planning`/`executing`/`verifying`/`reviewable`/`pr_opened`/`blocked`), reuses #72's `reconcile_before_dispatch` VERBATIM for the decision (no duplicate evidence-read / classify / sanitized decision-record), then APPLIES the safe durable next `jobs.state` via `set_job_state`: `proceed` -> leave as-is; `resume`/`requeue` -> a resumable `pending` (the existing #72-guarded dispatch picks it up — the pass acquires NO lease, starts NO worker); `done` -> `pr_opened` (NEVER creates a PR — the pass calls NO PR-creation path); `pending_attach`/`blocked` -> the durable `jobs.state` is LEFT UNCHANGED (#71's `Pending->Blocked`/`Ambiguous->Blocked` are ILLEGAL non-terminal transitions, so #73 must NOT write `blocked`; the AC4 operator-attention signal is the report's `needs_attention` counter + per-job operator-guidance rationale PLUS #72's already-recorded `reconciliation_state` + `reconciliation_decisions` row); `failed` -> `failed` (UNREACHABLE in practice — `list_non_terminal_jobs` excludes `failed`; kept for `map_recovery` unit completeness only). Every applied transition is VALIDATED through #71 `JobClaimState::try_transition` (reject impossible/terminal/duplicate transitions — fail-closed, loud) and `assert_forward_stage` (NEVER move the `stage` backward; the recovered job re-enters the FIXED Plan -> Execute -> Verify exactly where it was interrupted — no arbitrary DAG). AC5: before a resume/requeue flip it consults `job_has_active_lease` + `active_cooldown_for` (`JobRow.account`) and, when a lease/cooldown is active, leaves the job as-is rather than flipping it to an immediately-redispatchable state (double-run guard). Idempotent: a benign #71 rejection on an already-recovered job is swallowed as "already recovered"; an #71-impossible transition from a non-terminal source (the crash shape: a `pending` DB row with no PR whose Workpad already flipped to `PrOpened` — #72 `Done` -> `ToPrOpened` -> the illegal non-terminal `Pending->PrOpened`) is degraded PER-JOB into an operator-attention report item (`needs_attention++`, durable `jobs.state` LEFT UNCHANGED, the pass CONTINUES — one crash-shaped job never starves recovery of the rest); only a genuine INFRA error (DB enumerate / reconcile / set_job_state) aborts the whole pass loudly. It produces a typed `RestartRecoveryReport` (per-job decision/recovery/from->to/rationale + aggregate counts); the CLI exits 2 when any pending_attach/failed/blocked job needs operator attention. It DECIDES + APPLIES durable job state only — it executes NO worker/lane recovery (#74), NO stage-output trust classification (#75), and never writes/corrects the GitHub **Overmind Workpad** (that stays #76 / #42-family). state.rs is ADDITIVE-only here (exactly the one `list_non_terminal_jobs` read); `reconcile_guard.rs`/`reconciliation.rs` are byte-frozen.
_Avoid_: dispatch guard, reconciliation guard, workpad reconciler, worker recovery, stale-job auto-restart

**Worker Session Recovery**:
The master-owned LANE-LIVENESS recovery pass (`worker_recovery` module, Issue #74) — the lane-level analogue of the #73 **Master Restart Recovery** (which recovers job `jobs.state`). It runs immediately AFTER #73's `recover_on_restart` and BEFORE normal dispatch (an additive call in `run_dispatch_once` plus the additive `recover-workers` CLI verb); because dispatch is CLI/scheduler-invoked it runs before EVERY `dispatch-once` BY DESIGN — a continuous, IDEMPOTENT self-heal (a fast no-op when there is nothing to recover), NOT a one-shot hook. It enumerates non-terminal jobs via #73's `state::list_non_terminal_jobs` (reuse — no new enumerate) and iterates those enumerated `JobRow`s DIRECTLY (mirrors #73's `recover_on_restart` loop — NO `find_job_by_issue` per-issue re-read, so two non-terminal rows sharing an issue are each processed exactly once with no duplicate `reconciliation_decisions`); per row the orchestrator additionally pre-reads DURABLE evidence (the ADDITIVE expiry-aware `active_lease_for_job` read, and `session_id` presence from `get_reconciliation_state` — `JobRow` has NO `session_id`; no row OR `session_id==None` ⇒ session Absent), does the heartbeat-staleness time math (`last_heartbeat_at` vs the config `stale_threshold_seconds`) and the lease-expiry comparison, reduces it to a pre-read `LaneEvidence`, then calls the PURE total deterministic fail-closed `classify_lane_recovery` core (mirrors #72 `classify_reconcile` / #73 `apply_one`). It classifies worker-restart / stale-heartbeat / container-exit / tmux-session-interruption / lost-lane into typed #71 `LaneState`s: AC2 same-worker grace-window (`Running` + `ResumeSameWorker`) is the ONLY same-worker path and is taken ONLY when heartbeat is Fresh AND the lease is `ValidActive` AND container+worktree are present AND (session present OR plan-stage); AC3 expired/ambiguous leases are NEVER silently reused (`Expired` ⇒ `Crashed`+`Requeue` with recoverable evidence else `AttachNeeded`+`AttachManually`); AC4 a COARSE `ContainerOutcome` (`CleanCompletion`/`Failure`/`RunnerFailure`/`AmbiguousCrash`; `ProviderFailure` reserved, never produced at #74) is derived WHERE DURABLE EVIDENCE PERMITS — the fine command-vs-test-vs-token-provider exit-code-reason granularity is DEFERRED to #75 (stage output trust). It RECORDS a sanitized decision via #71's `record_reconciliation_decision` + `upsert_reconciliation_state` carrying the AC5 worktree/container/session/branch ref columns from the JobRow so the recovery decision is durably LINKED to worktree/checkpoint evidence; an #71-impossible `LaneState::try_transition` from a prior reconcile row's lane_state is degraded PER-JOB (`needs_attention++`, durable lane_state LEFT UNCHANGED — `reconciled_at`/`decision`/`recovery_action`/`rationale` are still rewritten, only `lane_state` is held — the pass CONTINUES — lesson 8b), only a genuine INFRA error aborts the whole pass. The single canonical AC3 case where pass 1 recorded `Stuck` and the lease later expires (classifier wants `Crashed`+`Requeue`, but #71's `Stuck` allowed set excludes `Crashed`) is a NARROW legal-nearest-recovery-target remap to `Retryable`+`Requeue` applied BEFORE the try_transition gate (`Stuck->Retryable` is #71-legal; the expired lease is still requeued, never silently reused — AC3 honored), NOT a broad silent remap. AC6: the rationale is operator-safe AT THE SOURCE (only job/issue/state/stage/lane-state/recovery/container-outcome + heartbeat/lease evidence tokens + booleans — NEVER a raw account_id/provider/credential). It produces a typed `WorkerRecoveryReport`; the CLI exits 2 when any lane needs operator attention. It DECIDES + RECORDS durable lane state ONLY — it NEVER starts a worker/container, NEVER reuses an expired lease, NEVER touches FS/git/docker, and NEVER writes/corrects the GitHub **Overmind Workpad** (pending/attach Workpad rendering stays #76 / the #42-family); unknown worktree/session state is fail-closed `AttachNeeded` (no magical recovery). state.rs is ADDITIVE-only here (exactly the one `active_lease_for_job` read); `reconciliation.rs`/`reconcile_guard.rs`/`restart_recovery.rs` are byte-frozen.
_Avoid_: worker reaper, lane restarter, session resumer, stale-job auto-restart, exit-code classifier

**Stage Output Trust**:
The master-owned STAGE-OUTPUT-TRUST recovery pass (`stage_output_trust` module, Issue #75) — the trust-classification analogue of #74's **Worker Session Recovery** (which recovers lane liveness). It runs immediately AFTER #74's `recover_workers` and BEFORE normal dispatch (an additive call in `run_dispatch_once` plus the additive `verify-stage-outputs` CLI verb); like #73/#74 it runs before EVERY `dispatch-once` BY DESIGN — a continuous, IDEMPOTENT self-heal (a clean set is a fast no-op). It enumerates non-terminal jobs via the EXISTING `state::list_non_terminal_jobs` (reuse — no new enumerate) and iterates those enumerated `JobRow`s DIRECTLY (no `find_job_by_issue` per-issue re-read). Per row the PURE total deterministic fail-closed `classify_stage_output_trust` core (mirrors #74 `classify_lane_recovery`) maps a pre-read `StageOutputTrustEvidence` to a CLOSED `StageOutputTrust` outcome — exactly `trusted`/`stale`/`ignored`/`contradictory`/`invalid`/`missing`/`attach_needed`. Precedence is structured-output-FIRST: the natural-language sentinels are a fallback/compatibility signal ONLY and cannot override canonical structured output (a parsed canonical output is never overridden by `nl_sentinel_only`); the FROZEN `plan_gate::SENTINELS` is NOT re-imported. `Trusted` is NARROW: produced ONLY when the artifact parsed, the claimed stage is same-or-#71-`assert_forward_stage`-legal-forward vs the job stage, status is the advancing `success`, the attempt identity is `Match` (derived from the EXISTING `get_account_lease_for_job_latest` vs `get_reconciliation_state` reads — `state.rs` is BYTE-FROZEN for #75, NO new read), lease/account is `Consistent` or `NotApplicable` (where 2b is enabled), there is no DB/PR or internal contradiction, the evidence paths are syntactically well-formed, and the timestamp is not `Stale` UNLESS the attempt identity is a positive `Match`. ATTEMPT IDENTITY — NOT the artifact mtime vs the heartbeat-scale freshness boundary — IS THE AUTHORITATIVE STALENESS SIGNAL: stale output from a previous/superseded attempt cannot advance the current job (`Stale`), enforced PRIMARILY by `AttemptIdentity::Mismatch ⇒ Stale`; a positive `AttemptIdentity::Match` is authoritative current-attempt evidence that permits `Trusted` REGARDLESS of artifact mtime age (a valid current-attempt artifact is written once and then persists unmodified through every later stage, so an old mtime is EXPECTED — requeuing it would be an AC6 denial-of-recovery); a `Stale` timestamp only fails closed when attempt is NOT a positive `Match` (the mtime check is corroborating, never the primary authority). Contradictory output vs Workpad/DB/PR (or a backward claimed stage, or status==success with a typed error) RECORDS a reconciliation decision and FAILS CLOSED (`Contradictory`); absent ⇒ `Missing`; schema-invalid ⇒ `Invalid`; anything not provably trusted ⇒ the fail-closed default `attach_needed` (no magical recovery from unknown state). It DECIDES + RECORDS ONLY via #71's `record_reconciliation_decision` + `upsert_reconciliation_state` so the merged #72/#73/#74 passes (which read `get_reconciliation_state`) do not re-run completed work — that is how a trusted output advances recovery to the next fixed stage / final PR state WITHOUT #75 moving the stage itself. An #71-impossible `LaneState::try_transition` from a prior reconcile row's lane_state is degraded PER-JOB (`needs_attention++`, durable lane_state LEFT UNCHANGED, the pass CONTINUES — lesson 8b); only a genuine INFRA error aborts the whole pass. The rationale is operator-safe AT THE SOURCE (only job/issue/state/stage/trust tokens + booleans — NEVER a raw account_id/provider/credential). D8 READ BOUNDARY: #75 reads ONLY the structured artifact at `<JobRow.stage_output_path>/<stage>.json` READ-ONLY (the `plan_gate::read_artifact` precedent; #72 explicitly deferred this FS read to #75); "referenced evidence paths" is validated SYNTACTICALLY/PURELY (well-formed, non-empty when status=success) — full evidence-path artifact-existence is OUT (a worker-side / future concern). It NEVER mutates `JobRow.stage`/`jobs.state`, NEVER creates a PR/lease/worker, NEVER touches git/docker, and NEVER writes/corrects the GitHub **Overmind Workpad** (pending/attach Workpad rendering stays #76 / the #42-family). `state.rs`/`reconciliation.rs`/`reconcile_guard.rs`/`restart_recovery.rs`/`worker_recovery.rs`/`stage.rs` are byte-frozen for #75.
_Avoid_: stage output validator, artifact reconciler, stale stage detector, sentinel parser, workpad trust renderer

**Workpad Pending Attach Guide**:
The master-owned WORKPAD-RENDERING recovery pass (`pending_attach` module, Issue #76) — the operator-facing analogue of #75 **Stage Output Trust** (which classifies + records). It runs immediately AFTER #75's `verify_stage_outputs` and BEFORE normal dispatch (an additive call in `run_dispatch_once` plus the additive `render-pending-attach` CLI verb); like #73/#74/#75 it runs before EVERY `dispatch-once` BY DESIGN — a continuous, IDEMPOTENT self-heal (a clean set is a fast no-op). It enumerates non-terminal jobs via the EXISTING `state::list_non_terminal_jobs` and per job reads the persisted `get_reconciliation_state` (`state.rs` is BYTE-FROZEN for #76 — NO new read; the operator-attention signal is the #72-#75-recorded `reconciliation_state` row). The PURE total deterministic fail-closed core maps the closed reconciliation tokens to a CLOSED `RecoveryReason` — exactly `ambiguous_restart`/`partial_execute`/`lost_session`/`stale_stage_output`/`duplicate_pr_ambiguity`/`manual_decision_required` — via `classify_recovery_reason` (first-match precedence; the `_` catch-all is `manual_decision_required`, the fail-closed safest default), gated by `needs_pending_attach` (decision ∈ pending_attach/blocked/failed OR recovery ∈ attach_manually/cancel/mark_failed), with `action_guidance` distinguishing the wait/retry, resume-same-worker, requeue, attach-manually, cancel, mark-failed paths (each a distinct next-safe-action + explicit blocked-unsafe-actions). `build_pending_attach_guide` is SANITIZED AT THE SOURCE: the raw `JobRow.account` account_id slug is NEVER rendered (`account_group` is always the constant redacted token), `rationale`/`evidence_paths` pass through the existing `accounts::sanitize_detail` credential chokepoint (fail-closed to `[redacted]`), and only durable non-sensitive GitHub branch/PR refs are emitted verbatim — never raw provider errors/emails/billing/quota/logs (they are never in the inputs #76 reads). `render_workpad_with_pending_attach` appends a distinctly-headed (`### Pending Attach Guide`) fence-safe (newline-flattened) SECOND ```json block AFTER the canonical body so the FIRST block stays the byte-stable `WorkpadClaim` and `workpad::extract_json_block` + every existing pending/blocked/pr_opened parser is unaffected (the guide is read only by the new `extract_pending_attach_json`). The thin async `render_pending_attach_guides` orchestrator (mirrors #75 `verify_stage_outputs`) rebuilds the SINGLE `## Overmind Workpad` comment from the parsed canonical claim (idempotent — rebuilding from the claim drops any prior section, never stacks) via `WorkpadStore::update` (single-comment; a missing Workpad / unparseable claim / update error is a PER-JOB lesson-8b degrade — `needs_attention++`, the pass CONTINUES, NEVER a 2nd comment created; only a genuine INFRA enumerate error aborts). It writes ONLY the Workpad guide section — it NEVER mutates `jobs.state`/`reconciliation_state`, NEVER creates a PR/lease/worker, NEVER touches git/docker, and the duplicate-PR ambiguity reason is surfaced/guided here but the duplicate-PR PREVENTION + recovery smoke stays #77. `workpad.rs` is ADDITIVE-only here (one re-export block); `state.rs`/`reconciliation.rs`/`reconcile_guard.rs`/`restart_recovery.rs`/`worker_recovery.rs`/`stage_output_trust.rs`/`stage.rs` are byte-frozen for #76.
_Avoid_: workpad reconciler, status feed, live telemetry, account renderer, duplicate-PR preventer

**Recovery Smoke**:
The Phase-2c acceptance slice (`scripts/test/slice77_e2e.sh` + `crates/master/tests/recovery_smoke.rs`, Issue #77) — the final proof that #42's recovery PRD is met by the merged #71–#76 substrate. It is purely test/script/docs-additive: ALL Phase-2c production (`pending_attach`/`stage_output_trust`/`worker_recovery`/`restart_recovery`/`reconciliation`/`reconcile_guard`/`dispatch_guard`/`workpad`/`plan_gate`/`stage`/`token_classifier`/`dispatch`/`daemon`/`state`) is BYTE-FROZEN here. The smoke covers representative interruption cases (master restart, worker/container interruption, ambiguous GitHub/network update, stale stage output, duplicate active job, duplicate-PR, pending attach) by re-running the merged #71-#76 + Phase-2a/2b lifecycle suites DIRECTLY (lesson-7 supersession: chain ONLY the authoritative Phase-2a gate `slice51_e2e`, do NOT chain the prior slice's e2e whose freeze sets would contradict). The cross-pipeline `recovery_smoke` integration test runs the full `recover_on_restart` (#73) → `recover_workers` (#74) → `verify_stage_outputs` (#75) → `render_pending_attach_guides` (#76) pipeline TWICE over a seeded job, asserting: idempotent (2nd-pass body byte-identical to 1st-pass), single-comment (`comment_count==1`), canonical Phase-2a Workpad block preserved BYTE-FOR-BYTE (#76 D7 — its `WorkpadClaim.account` field is the frozen Phase-2a serialization), no account_id leak into the #76-added guide block (`extract_pending_attach_json` scope per #76 plan defect 1), Plan→Execute→Verify stage preserved (recovery NEVER moves the stage — #71 `assert_forward_stage` invariant + #75/#76 doc guarantees). It is an acceptance slice: representative interruption cases over the integrated pipeline — NOT a claim of full crash recovery for every possible failure (per #42's recovery PRD). idempotent + single-comment + no-leak invariants are the durable post-merge guarantees the smoke proves end-to-end.
_Avoid_: full crash recovery, end-to-end resume, claim of completeness, integration test runner

**Workpad Liveness Exposure**:
The AC2 status block `render_workpad_body` emits so an observer (incl. an over-12-minute run) sees, in the **Overmind Workpad** body, the live-on-observation status: current stage, last heartbeat (the one new `WorkpadClaim.last_heartbeat_at` field, threaded from the re-read `JobRow.last_heartbeat_at`; `n/a` when none), running-command/wait-condition (the `BlockedInfo` reason/action for `pending`/`blocked`, else `stage <stage> running`), continue-waiting (pure `continue_waiting_for(WorkpadState)`), and human-intervention (pure `human_intervention_for(WorkpadState)`). It is derived deterministically from the existing `state`+`stage`+`BlockedInfo` + the one new `last_heartbeat_at` field — NO new **Workpad State**, NO new **Reason Code**, NO migration. Phase 2a stages run synchronously: the Workpad exposes status WHEN OBSERVED (between/after stage writes, and for over-budget/`pending`/`blocked` states), NOT mid-stage live telemetry — true real-time telemetry during a running stage is the Phase-2c long-running-container model (OUT).
_Avoid_: live telemetry, heartbeat stream, progress bar, status feed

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

## Relationships

- A **Worker AMQP Consume Loop** consumes AMQP deliveries and delegates exactly one valid **Worker Job** at a time in Phase 1.
- A **Worker AMQP Consume Loop** delegates valid jobs to the **Worker Execution Module**.
- A **Worker Job Execution** produces exactly one **Worker Job Execution Output** for one **Worker Job**.
- A **Worker Job Execution** emits **Lane Transitions** as execution progresses so heartbeat state changes remain timely.
- A **Worker Job Execution Output** contains exactly one **Job Result** and may record emitted **Lane Transitions** for verification.
- An expired **Worker Job** produces a **Job Result** without a working **Lane Transition**.
- A **Job Result** is master-visible wire protocol; a **Lane Transition** is worker-local heartbeat state.
- Command paths obtain config decisions through a **Config Capability Query**; the config module owns the invariant, callers own only the operator-facing wording and exit code.
- The CLI shell parses arguments, presents config-load failures, and maps the **Master Daemon Runtime** result to a process exit code; it does not own daemon lifecycle.
- **Worker Job Execution** delegates an `assert_nfs` **Worker Job** to **NFS Assertion Execution** and emits the surrounding Working/Idle **Lane Transitions** itself; the **Worker AMQP Consume Loop** never owns NFS orchestration.
- Master submit and the **Worker AMQP Consume Loop** exchange **Worker Jobs** and **Job Results** through **Job Transport**; lapin channels, consumers, reply queues, delivery metadata, ACK policy, and the mandatory-return check live only there (heartbeat transport now lives alongside it — see **Heartbeat Transport**).
- Worker heartbeat publishing and master heartbeat ingestion go through **Heartbeat Transport** in the same AMQP seam as **Job Transport**; the stale reaper stays outside the seam because it is pure state-DB logic with no AMQP.
- The master loads exactly one repository-owned **Workflow Manifest** and must validate, render, and snapshot it before any **Lane Claim**; a missing, schema-invalid, shape-invalid, or unrenderable Manifest yields a `blocked` **Overmind Workpad** with reason `invalid_workflow` and no **Lane Claim**.
- A **Workflow Manifest** declares exactly the fixed Phase 2a **Stage Specs** `plan -> execute -> verify`; the master validates by stage id and runner contract, never by provider, so review/runner providers stay interchangeable.
- Each GitHub issue has exactly one **Overmind Workpad**; the master creates it or finds the existing one and records the **Lane Claim** and **Workpad State** there and in durable state.
- The master runs the Plan **Stage Spec** through a provider-agnostic **Stage Runner** and applies the **Plan Gate** to its **Stage Output**; the gate transitions the **Overmind Workpad** to `planning` and then to the gate outcome (`planning`→proceed, `pending`, `blocked`, or `failed`), deriving the transition only from `status` + the **Reason Code**, never from the runner provider or natural-language prose.
- An absent or schema-invalid Plan **Stage Output** is `failed`/`invalid_stage_output` (fail closed — no forward transition); natural-language sentinels are a fallback diagnostic only and never produce a `success`/`pending`/`blocked` transition.
- #46 only parses `follow_up_requests`; a `blocking` follow-up (or `blocks_current_job: true`) forces the **Plan Gate** to `blocked`/`blocking_dependency_unresolved`. Creating the follow-up issue is a later slice (#43).
- The master runs the Plan **Stage** inside a single-account **Lane** that owns a git **worktree**, the resolved **Artifact Dir**, and the **Runtime Durable Record**; the lane reuses the provider-agnostic **Stage Runner** + **Plan Gate** unchanged, passing the worktree as the working directory — it never reimplements the gate and never branches on the runner provider.
- The **Lane** scaffolds the **Artifact Tree** (`issue.json`, `workflow.json`, empty `stages/`,`logs/`,`pr/`), git-excludes the **Artifact Dir** via a genuinely per-worktree `core.excludesFile` (`extensions.worktreeConfig` + `git config --worktree` → a per-worktree `<gitdir>/overmind-exclude` file; never the shared `.git/info/exclude` — which git commondir-redirects for linked worktrees — never the tracked `.gitignore`), and persists the **Runtime Durable Record** before the stage runs. Execute/Verify/PR artifact contents are later slices (#48/#49/#50).
- A real Ubuntu (`ubuntu:24.04`) container backs agent runners inside the **Lane** (implemented + opt-in-tested behind `OVERMIND_DOCKER_TESTS=1`); the default tests and the slice47 smoke prove the lane pipeline with a provider-agnostic shell stage, mirroring #46.
- After the **Plan Gate** proceeds, the master runs the **Execute Stage** inside the SAME single-account **Lane** worktree (the persisted `worktree_path` from a prior `run-lane`; absence is a loud operator error, never a silent proceed). The Execute Stage modifies tracked files and writes the **PR Draft Artifacts** + a schema-valid `execute.json`; the reused generalized **Execute Gate** (`gate_stage`/`gate_execute`) transitions the **Overmind Workpad** to `executing` and then to the gate outcome, deriving the transition only from `status` + the **Reason Code** — never the runner provider, the prose, or the container exit code.
- #48 produces DRAFT artifacts only: it NEVER runs `git commit`/`git push`/`gh pr create`. The actual PR lifecycle (reading the **PR Draft Artifacts** + `branch_name` and doing `git add`/`commit`/`push` + `gh pr create`) is the master-owned later slice (#50). Verify (#49) and the duplicate-dispatch guard (#51) are also later slices; the **Execute Stage** never hard-codes the stage count (it finds `execute` by id, exactly as the lane finds `plan`).
- For agent runners (`claude`/`codex`/`gemini`) the **Execute Stage** spawns #47's real `ubuntu:24.04` **Lane** container (`LaneContainer::run_in_ubuntu`), persisting the resulting container id in the **Runtime Durable Record** (a full `set_job_runtime` rebuilt from the durable row); the gate still decides the outcome from `execute.json`, never from the provider or the container exit code. The default tests + the slice48 smoke prove the pipeline with a provider-agnostic shell `execute` stage (the container path is opt-in-tested behind `OVERMIND_DOCKER_TESTS=1`, mirroring #47).
- After the **Execute Gate** proceeds, the master runs the **Verify Stage** inside the SAME single-account **Lane** worktree (the persisted `worktree_path` from a prior `run-lane`; absence is a loud operator error, never a silent proceed). The Verify Stage runs the workflow-required validation command(s) and writes a schema-valid `verify.json`; the reused generalized **Verify Gate** (`gate_stage`/`gate_verify`) transitions the **Overmind Workpad** to `verifying` and then to the gate outcome, deriving the transition only from `status` + the **Reason Code** — never the runner provider, the prose, or the container exit code.
- When the **Verify Gate** proceeds, the master runs the **Final Transition Check** over the lane worktree + **Artifact Dir** and only then sets the durable **Reviewable** `jobs.state`; any check failure holds the job `failed`/`invalid_stage_output` (no new **Reason Code**). The **Overmind Workpad** stays `verifying` and reflects the reviewable outcome in its body text — **Reviewable** is NOT a ninth **Workpad State**. #49 marks reviewable only; the master-owned PR creation (reading the **PR Draft Artifacts** + `branch_name`, doing `git add`/`commit`/`push` + `gh pr create`) stays #50. The duplicate-dispatch guard is #51.
- For agent runners (`claude`/`codex`/`gemini`) the **Verify Stage** spawns #47's real `ubuntu:24.04` **Lane** container (`LaneContainer::run_in_ubuntu("verify", …)`), persisting the resulting container id in the **Runtime Durable Record** (a full `set_job_runtime` rebuilt from the durable row); the gate still decides the outcome from `verify.json`, never from the provider or the container exit code, and always fails closed in Phase 2a (no host bind mount — that is Phase 2c). The default tests + the slice49 smoke prove the pipeline with a provider-agnostic shell `verify` stage (the container path is opt-in-tested behind `OVERMIND_DOCKER_TESTS=1`, mirroring #47/#48).
- When the durable `jobs.state` is `reviewable` (set by #49), the master runs the **PR Lifecycle** in its own `pr_lifecycle` module (NOT the gate family) over the persisted **Lane** worktree: it re-asserts the preconditions (claimed job, worktree dir, `reviewable`) loudly BEFORE any side-effect, owns the commit (using the **PR Draft Artifacts**' `commit_message.md`), `git push -u origin <branch_name>`, and `gh pr create --body-file <composed body> --head <branch> --base <default branch>`, then transitions the **Overmind Workpad** to `pr_opened` (durable `jobs.state="pr_opened"`) and persists `pr_number`/`pr_url` in the **Runtime Durable Record** (a full `set_job_runtime` rebuilt from the durable row — the full-overwrite footgun). git/`gh` are synchronous subprocesses (the **Final Transition Check** precedent); no container is spawned. No migration; `schema_version` stays 3.
- A duplicate PR for the same issue is detected and NEVER creates a second PR: durable-first (`JobRow.pr_number.is_some()` → idempotent `already_open`, no git/`gh`) then gh-authoritative (after commit+push, `gh pr list --head <branch> --state all` → adopt the existing PR, persist + Workpad `pr_opened`, never a second `gh pr create`). The **PR Body Evidence** is composed FRESH from the structured **Stage Output**s into the eight FROZEN sections (`Issue`, `Plan`, `Changes`, `Verification`, `Smoke Test`, `Risk`, `Follow-ups`, `Overmind Evidence`), with the `Smoke Test` minimum fields; `plan.json` may be absent (tolerated) but `execute.json`/`verify.json` are guaranteed by the **Final Transition Check**.
- Structured follow-up requests across `plan.json`/`execute.json`/`verify.json` are classified **Blocking Follow-up** vs **Non-Blocking Follow-up**: ANY blocking follow-up holds the parent `blocked`/`blocking_dependency_unresolved` (the EXISTING gate Rule-2 **Reason Code**) and opens NO PR — a DEFENSIVE path (the **Verify Gate** + **Final Transition Check** already filtered a blocking `verify.json` follow-up before `reviewable`); non-blocking follow-ups let the parent continue to PR and are rendered as linked entries in the `## Follow-ups` section. GitHub follow-up *issue* creation + dependency-label linking remains #43 (the frozen `stage.rs:130`/CONTEXT contract — #50 classifies + sets parent state + renders the PR-body link only; agents do not create GitHub issues, and #50 also does not). The duplicate-*dispatch* guard is #51.
- Before a new **Lane Claim**, `claim-issue` runs the read-only **Duplicate-Dispatch Guard** (`dispatch_guard::guard_dispatch` → `find_job_by_issue` → the pure `classify_dispatch`) and acts on the returned **Dispatch Verdict**: no prior row → `Allow` → the unchanged claim flow; ANY prior row → a reject/surface verdict → a loud stderr line + exit 2 + NO `claim_job` (a second lane/PR for an issue with an active job, an active PR via `JobRow.pr_number.is_some()`, or a `pending`/`blocked`/`pr_opened` **Overmind Workpad** is rejected; an ambiguous/`failed` prior attempt is surfaced as `failed`/`pending`, not a new lane). The guard is READ-ONLY (no Workpad write/correction — that is #42; no recovery — that is Phase 2c) and there is no `--force`/auto-retry (Phase 2a "no stale-job auto-restart"). No new **Reason Code** (`ActiveOvermindPrExists` is referenced only for the `RejectActivePr` label); no migration; `schema_version` stays 3.
- The existing **Runtime Durable Record** (`JobRow`) IS the minimal **Reconciliation State** for Phase-2c recovery: Phase 2a only WRITES it (claim → run-lane → execute → verify → open-pr) and never auto-recovers from it; #51 documents the Phase-2c-seed contract and asserts a post-pipeline `JobRow` carries the reconciliation-critical fields (`worktree_path`, `branch_name`, `stage_output_path`, `pr_number`, `pr_url`, `last_heartbeat_at`, `state`, `stage`) — NO migration, NO new struct/table. Dead-container/stale-job/lease/replay/orphan recovery and Workpad-vs-DB reconciliation are Phase 2c / #42 (OUT of #51).
- The **Overmind Workpad** body exposes **Workpad Liveness Exposure** — a deterministic AC2 status block in `render_workpad_body` (current stage, last heartbeat or `n/a`, running-command/wait-condition, continue-waiting, human-intervention) derived from the existing `state`+`stage`+`BlockedInfo` plus the ONE new additive `WorkpadClaim.last_heartbeat_at: Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`; the value is already the #47 v3 `JobRow.last_heartbeat_at` — NO migration; serde-default so already-persisted Workpad bodies still parse). Phase 2a stages run synchronously; the Workpad exposes status when observed, not mid-stage live telemetry (that is Phase 2c). NO new **Workpad State** (the closed 8-variant set is unchanged), NO new **Reason Code**.
- The master syncs the operator-owned **Account Inventory** (config desired state) into durable **Account Snapshot** rows: new accounts are inserted, changed accounts updated, and accounts absent from config are **tombstoned** (never deleted) — every change appends an **Account Audit Event**. The sync is one atomic SQLite transaction and re-validates every entry (defense in depth) so a partial/invalid sync is never persisted.
- A job acquires exactly one **Account Lease** per **Stage Attempt** through an atomic single SQLite transaction that, together, selects the account's **Lease Capacity**, asserts the job has no other active lease, creates the `stage_attempts` + `account_leases` rows, and appends a `LeaseAcquired` **Account Audit Event**. Release is idempotent and appends a `LeaseReleased` event with a closed **Release Reason**.
- Phase 2b account/lease/audit state is strictly additive over Phase 2a: `jobs.account` and the Phase-2a Workpad / **Stage Output** / **Plan Gate** / master-owned **PR Lifecycle** contracts are byte-unchanged. `jobs.account` is NOT the canonical account reference for Phase 2b — **Stage Attempt** + **Account Lease** + **Account Audit Event** are. Wiring lease acquisition into dispatch is a later slice; #59 only builds + tests the substrate.
- Raw `credential_ref`, raw provider errors, emails, billing identifiers, and the internal `account_id` are never rendered to any GitHub-facing surface; only the sanitized `alias`/`group` snapshots are display values. Sanitization (`is_credential_like` / `sanitize_detail`) is a single shared chokepoint reused by config validation and DB sync.
- The **Token Exhaustion Classifier** maps a failed stage attempt's evidence to a **Classification** preferring structured provider signals, then a conservative fallback allowlist, then an ambiguous-hold; only `exhausted_parsed`/`exhausted_fallback` may create an automatic **Cooldown Record**, `ambiguous_provider_failure` is an operator-review hold (no automatic cooldown), and the 8 known non-exhaustion causes never cool down. Classifier results are SEPARATE from operator-visible **Reason Code**s — #60 adds no new Reason Code or Workpad State.
- A **Cooldown Record** is append-preserving: history is never deleted; **Cooldown Eligibility** is computed lazily (no sweeper); a manual clear sets the clear columns and appends a `cooldown_cleared` **Account Audit Event** (start appends `cooldown_started`). A provider reset hint takes precedence over the **Cooldown Policy** default but is sanity-clamped to [min,max] with recorded clamp evidence.
- **Restricted Raw Evidence** never reaches GitHub-facing surfaces; the **Cooldown Record** stores only a `raw_evidence_ref`, and operator-visible cooldown summaries reuse the #59 sanitization chokepoints (`sanitize_detail`/`is_credential_like`) — no raw errors, credential refs, billing, emails, or raw internal account ids.
- #60 is strictly additive over Phase 2a and #59: the Workpad / **Stage Output** / **Plan Gate** / **PR Lifecycle** contracts and the #59 account/lease/sync API are byte-unchanged (the only #59 touch is the additive `cooldown_started`/`cooldown_cleared` **Audit Event Kind** variants). Wiring the classifier into the live Execute path and cooldown into dispatch are later slices.
- The **Account Selector** applies hard filters (disabled/removed/active-cooldown/invalid-auth-health/unsupported-provider-model-stage/workflow-policy-denied/lease-capacity-saturated) BEFORE best-effort **Diversity Outcome** and deterministic weighted-LRU ranking; eligibility always beats diversity; zero eligible maps to `NoEligibleAllCooldown` (when only cooldowns blocked otherwise-eligible accounts) or `NoEligibleBlocked{NoSelectionReason}`. It is pure and deterministic; #61 returns the typed **Selection Outcome** and records a **Selection Audit** — wiring it into dispatch, touching `last_selected_at` at lease-start, and writing the Workpad are later slices.
- An **Account Policy** is an OPTIONAL workflow-manifest block; raw account ids / credential references are rejected at parse time (a repo workflow file may express provider/model/runner-class + sanitized group allow/prefer only). Absent ⇒ permissive, so Phase-2a single-account behavior is unchanged.
- A **Selection Audit** is append-preserving and never deleted; GitHub-facing Workpad/PR summaries show only sanitized alias/group + aggregate counts + a restricted `detail_ref`; raw account ids, credential refs, billing, emails, and per-account internal rank/exclusion detail live only in the restricted artifact (master-authored audit text uses the #60 bounded-detail helper, never the untrusted-input sanitizer).
- #61 is strictly additive over Phase 2a / #59 / #60: the Workpad / Stage Output / Plan Gate / PR Lifecycle / account-lease-sync / cooldown contracts are byte-unchanged (no new Reason Code / Workpad State / Audit Event Kind); the only durable change is migration v6 (an additive `accounts.last_selected_at` column + the `account_selections` table).
- **Dispatch Once** enumerates **Ready Candidate**s with one bounded GitHub call, reconciles each against the master DB via the frozen pure duplicate-dispatch classifier plus a per-job active-lease read, layers resume / all-cooldown-wakeup / dependency dimensions into a **Candidate Disposition**, then runs the pure **Account Selector** and produces a deterministic **Dispatch Plan**. Resumable and all-cooldown-wakeup jobs are ordered before brand-new ready issues; new issues are FIFO by issue number.
- A **Dispatch Action** of `Start` causes exactly one atomic lease acquire (stage attempt + active lease + audit in one transaction) followed by a **Selection Audit** record and a last-used stamp; a single job can never hold two overlapping active stage attempts (the atomic acquire rejects a job that is already leased).
- **Lane Capacity** and per-account lease limits are checked separately: the planner stops emitting `Start` once lane capacity for the round is spent (further candidates become `Queued`, with no Workpad write), and the atomic acquire independently enforces each account's `max_concurrent_leases`.
- #62 is strictly additive over Phase 2a / #59 / #60 / #61: the Workpad / Stage Output / Plan Gate / PR Lifecycle / dispatch-guard / account-lease / cooldown / account-selector contracts are byte-unchanged (no new Reason Code / Workpad State / Audit Event Kind / Dispatch Verdict / selector enum); there is no new migration (schema_version stays 6) — only two additive read-only state queries. Running the stage container is #63; the pending/blocked/all-cooldown Workpad lifecycle is #64.

## Example Dialogue

> **Dev:** "Should the consume loop decide whether an NFS assertion failure is a Docker failure?"
> **Domain expert:** "No. Once the AMQP envelope has been validated, **Worker Job Execution** owns that decision and returns the **Job Result**."

> **Dev:** "Should we add lane state to **Job Result** so the master can see cleanup?"
> **Domain expert:** "No. **Job Result** is the AMQP reply; **Lane Transitions** stay separate in **Worker Job Execution Output** and feed heartbeat state."

> **Dev:** "Can **Worker Job Execution** return all **Lane Transitions** after the job finishes?"
> **Domain expert:** "It may record them, but it must emit them during execution so heartbeats show the worker as working while the job is still running."

## Flagged Ambiguities

- "runtime" was used to mean both AMQP delivery handling and job execution. Resolved: **Worker AMQP Consume Loop** handles AMQP lifecycle; **Worker Job Execution** handles valid job semantics.
