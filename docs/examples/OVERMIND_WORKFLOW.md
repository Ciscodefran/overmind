---
version: 1
stages:
  - id: plan
    runner: claude
    prompt_template: "Plan GitHub issue #{{ issue_number }} in {{ repo }} against base branch {{ default_branch }}. Produce an executability verdict; do not write code yet."
  - id: execute
    runner: claude
    prompt_template: "Implement the approved plan for issue #{{ issue_number }} on branch {{ branch_name }}. Produce a commit message and a PR body draft."
  - id: verify
    runner: shell
    command: "cargo test --workspace"
---

# Overmind Workflow (example)

This is the canonical, copyable Phase 2a workflow. Everything above the
second `---` is the machine-read frontmatter; this body is human
documentation and is ignored by the loader.

Phase 2a runtime is fixed to `plan -> execute -> verify`. Allowed
template variables: `issue_number`, `repo`, `default_branch`, `job_id`,
`attempt_id`, `workflow_hash`, `branch_name`. Any other `{{ ... }}` is
rejected as `invalid_workflow`.

## Opting into the Phase 2f review stage (#151)

The Autonomous Merge Loop (#148) adds an optional `review` stage after
`verify`. To opt in, append:

```yaml
  - id: review
    runner: claude
    prompt_template: "Review the implementation for issue #{{ issue_number }} on branch {{ branch_name }}. Produce an `approved | revise | failed | pending` verdict."
```

to the `stages:` block. Reviewer account selection hard-excludes the
implementer's provider (via `AccountPolicy.provider_deny`); if no
different-provider account is eligible the issue escalates to
`needs-human` instead of producing an `approved` verdict. The verdict
itself drives the merge gate: `approved` admits the PR to the merge
queue, `revise` re-enters the bounded follow-up/fix cycle carrying the
reviewer-supplied rationale, `failed` and `no-independent-reviewer` both
escalate, and `pending` leaves the state unchanged for the next
reconcile pass.

## Opting into the Phase 2f master-executed merge stage (#153)

After the optional `review` stage (#151) you may add a master-executed
`merge` stage. It MUST use `runner: master`; the master will reject any
other runner for the `merge` stage and any non-merge stage that tries to
use `runner: master`.

```yaml
  - id: merge
    runner: master
    command: "merge"
```

The master only invokes this stage after the #152 Merge Gate returns
`Eligible`. Merges are serialized one at a time; after each merge the
master marks every other open candidate for requalification against the
new `main`. Agent containers never receive merge-capable credentials —
the dispatcher skips Master-runner stages before any lease acquisition,
so the merge always runs in-process on the master.
