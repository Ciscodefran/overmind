# Workflow Extensibility and Follow-up Issue Handling

## Context

Overmind currently describes the AFK agent MVP as a fixed Plan -> Execute -> Verify pipeline. That fixed shape is valuable for Phase 2a because the first product risk is end-to-end reliability: auth leases, NFS worktrees, container lifecycle, pending states, recovery, tests, and PR creation.

At the same time, later phases need to change automation behavior without rewriting the scheduler. Examples include replacing Codex review with Gemini review, adding a security review stage, changing a review skill chain, or allowing an agent to request follow-up issues.

This spec is required input for Phase 2 and later PRDs.

## Decision

Phase 2a keeps runtime behavior fixed to:

```text
Plan -> Execute -> Verify
```

Internally, the implementation should still model this as a default workflow made of stage specs. Dispatcher logic should execute stage specs and interpret standard verdict contracts. It should not hard-code provider-specific branches such as "Codex review means execute is complete."

The default three-stage workflow is the only supported workflow in Phase 2a. Project-defined arbitrary DAGs are deferred.

## Rationale

Keeping the Phase 2a runtime fixed reduces the debugging surface. If the first AFK issue-to-PR run fails, the team should be able to isolate whether the problem is worker scheduling, auth volume leasing, NFS state, prompt execution, pending detection, tests, or GitHub integration.

Opening arbitrary workflow graphs at the same time would make failures harder to diagnose. The compromise is fixed behavior with extensible internal representation.

## Stage Spec Contract

Each stage should be represented by data equivalent to:

- Stage id
- Runner provider, such as `claude`, `codex`, `gemini`, or `shell`
- Prompt template, command, or skill chain
- Mount profile
- Network profile
- Output contract
- Transition map from standard verdicts to next actions

The master should depend on the output contract, not on the implementation details of a runner or skill.

## Review Provider Extensibility

Review engines are interchangeable only if they emit the same review contract. Codex review, Gemini review, or a project-specific review skill chain should normalize to the same stage output shape.

Minimum review output:

```json
{
  "stage": "review",
  "verdict": "approved|revise|failed|pending",
  "summary": "...",
  "required_changes": [],
  "followups": []
}
```

This lets a project replace:

```yaml
runner: codex
skills:
  - review
```

with:

```yaml
runner: gemini
prompt_template: review-code.md
```

without changing dispatcher semantics.

## Follow-up Issue Requests

Agents should not create GitHub follow-up issues directly. They should emit structured follow-up requests in stage output. The master owns GitHub issue creation, dependency linking, Workpad updates, and parent job state transitions.

Follow-ups are classified as:

- `blocking`: the parent job cannot finish until another issue is completed.
- `non_blocking`: the parent job can continue to PR, while a follow-up issue is created for later triage.

Minimum follow-up request:

```json
{
  "kind": "blocking|non_blocking",
  "title": "...",
  "body": "...",
  "labels": ["needs-triage"],
  "blocks_current_job": true
}
```

For blocking follow-ups, the master should mark the parent job blocked, update the `## Overmind Workpad`, create the follow-up issue, and exclude the parent from dispatch until reconciliation observes that the dependency has been resolved.

For non-blocking follow-ups, the parent job may continue to PR. The follow-up is created and linked from the Workpad for later triage.

## Deferred

- Arbitrary project-defined workflow DAGs.
- Nested sub-jobs inside a single job.
- Automatic multi-PR decomposition.
- Agent-created GitHub issues.
- Multiple primary agent sessions inside one lane.

These remain out of scope until the fixed Phase 2a issue-to-PR pipeline is reliable.
