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

## Example Dialogue

> **Dev:** "Should the consume loop decide whether an NFS assertion failure is a Docker failure?"
> **Domain expert:** "No. Once the AMQP envelope has been validated, **Worker Job Execution** owns that decision and returns the **Job Result**."

> **Dev:** "Should we add lane state to **Job Result** so the master can see cleanup?"
> **Domain expert:** "No. **Job Result** is the AMQP reply; **Lane Transitions** stay separate in **Worker Job Execution Output** and feed heartbeat state."

> **Dev:** "Can **Worker Job Execution** return all **Lane Transitions** after the job finishes?"
> **Domain expert:** "It may record them, but it must emit them during execution so heartbeats show the worker as working while the job is still running."

## Flagged Ambiguities

- "runtime" was used to mean both AMQP delivery handling and job execution. Resolved: **Worker AMQP Consume Loop** handles AMQP lifecycle; **Worker Job Execution** handles valid job semantics.
