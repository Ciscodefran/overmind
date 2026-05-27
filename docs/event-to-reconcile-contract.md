# Event-to-Reconcile Contract

Phase 2f (#150). The repository-side **Reconcile Trigger Workflow**
(`.github/workflows/reconcile-trigger.yml`) wakes the master
[Reconciler Loop](../CONTEXT.md) immediately on GitHub events. The
periodic Reconciler Loop pass remains the missed-event safety net.

## Trigger events

| GitHub event | Why we wake |
|---|---|
| `issues(labeled)` | A new `ready-for-agent` (or other workflow) label may admit an issue into the queue. |
| `check_suite(completed)` | A PR's CI result just changed; merge gating may flip. |
| `pull_request_review(submitted)` | A review verdict may unblock or block merge. |
| `push` to `main` | Every open PR's stale-vs-current-base check may flip; in-flight gates need re-qualification. |

## Endpoint contract

| Field | Value |
|---|---|
| Method | `POST` |
| Path | `/reconcile` |
| Host | `${{ vars.OVERMIND_MASTER_URL }}` (e.g. `http://master.tailnet:8080`) — internal-network only |
| Header | `X-Overmind-Trigger-Secret: <secret>` |
| Body | empty (`Content-Length: 0`) |
| Success | `204 No Content` |
| Bad/missing secret | `401 Unauthorized` (audited; no wake) |

## Secret handling

- The secret is stored as the repo secret `OVERMIND_TRIGGER_SECRET`.
- The workflow loads it into an environment variable and references it
  inside the `curl` call as `${OVERMIND_TRIGGER_SECRET}` rather than
  inlining `${{ secrets.OVERMIND_TRIGGER_SECRET }}` on the command line.
  GitHub Actions auto-masks the substituted value in logs; the env-var
  indirection is a second layer that keeps the secret out of any
  `set -x` or shell-trace dump.

## Failure semantics

- The workflow uses `curl --fail-with-body --max-time 10`. Any non-2xx
  response (including `401` on a bad secret) is a visible workflow
  failure that surfaces on the PR / branch UI.
- A workflow failure is recoverable: the master's periodic Reconciler
  Loop will pick the work up at its next interval (default 60s,
  configurable via `master.reconciler.interval_seconds`). No GitHub
  event is required for forward progress; the workflow is an
  optimisation that reduces wake latency, not a load-bearing dependency.

## Operator setup

1. Configure the repo secret `OVERMIND_TRIGGER_SECRET` with the same
   value the master daemon reads from the env var named by
   `master.reconciler.trigger_secret_env` (default
   `OVERMIND_TRIGGER_SECRET`).
2. Configure the repo variable `OVERMIND_MASTER_URL` to the master's
   internal-network address (the workflow runs on the self-hosted
   `overmind` runner, so an internal `http://` URL works).
3. The workflow runs automatically on each declared event. To verify,
   apply a label to a test issue and watch the **reconcile-trigger** run
   show up in the Actions tab.
