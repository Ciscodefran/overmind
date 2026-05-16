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
