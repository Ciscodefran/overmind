# GitHub Event Trigger Workflow Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the repository-side GitHub event trigger workflow that wakes the Reconciler Loop (#149) through the authenticated `POST /reconcile` endpoint. Reduce latency on label/check/review/push events while the periodic Reconciler Loop remains the missed-event safety net.

**Architecture:** A new self-hosted-runner GitHub Actions workflow (`.github/workflows/reconcile-trigger.yml`) fires on `issues(labeled)`, `check_suite(completed)`, `pull_request_review(submitted)`, and `push` to `main`. It runs one `curl` POST to the master's `/reconcile` endpoint over the internal network, carrying `X-Overmind-Trigger-Secret` from a repo secret. The secret is passed through an environment variable (never inlined into the command line) so it stays auto-masked in logs. The workflow uses `curl --fail` so any non-2xx response is a visible workflow failure; missed events are documented as recovered by the periodic Reconciler Loop. A small shell-script-based shape test parses the workflow YAML and asserts the four triggers + the secret-bearing request shape; the test is added to the existing `ci.yml` step list so the contract is enforced on every PR.

**Tech Stack:** GitHub Actions YAML, `curl`, `bash`, Python 3 stdlib `yaml` (already a transitive dep of the self-hosted runner's checkout image; if not, use `python3 -c` with a minimal hand-rolled key check). No new Rust code.

---

## File Structure

**New files:**
- `.github/workflows/reconcile-trigger.yml` — the trigger workflow itself.
- `tests/test_reconcile_trigger_workflow.sh` — shell test parsing the workflow YAML and asserting structure.
- `docs/event-to-reconcile-contract.md` — short operator/maintainer doc: trigger events, endpoint contract, recovery path.

**Modified files:**
- `.github/workflows/ci.yml` — add a step that runs the new shape test.
- `CONTEXT.md` — add a **Reconcile Trigger Workflow** term.

---

### Task 1: Write the trigger workflow YAML

**Files:**
- Create: `.github/workflows/reconcile-trigger.yml`

- [ ] **Step 1: Author the workflow**

Create `.github/workflows/reconcile-trigger.yml`:

```yaml
name: reconcile-trigger
# Phase 2f (#150): wake the master Reconciler Loop on GitHub events.
# The periodic Reconciler Loop (default 60s) remains the safety net for
# any event this workflow misses or drops.
on:
  issues:
    types: [labeled]
  check_suite:
    types: [completed]
  pull_request_review:
    types: [submitted]
  push:
    branches: [main]

jobs:
  reconcile:
    name: reconcile-trigger
    runs-on: [self-hosted, linux, x64, overmind]
    steps:
      - name: POST /reconcile
        # Pass the secret through an env var so it never lands on the
        # process command line (GitHub Actions also auto-masks secret
        # values in logs; the env-var pattern is a second layer).
        # `curl --fail-with-body` returns a non-zero exit on any non-2xx
        # response, making endpoint failure a visible workflow failure.
        # The periodic Reconciler Loop is the documented recovery path
        # for a missed/dropped event — see docs/event-to-reconcile-contract.md.
        env:
          OVERMIND_TRIGGER_SECRET: ${{ secrets.OVERMIND_TRIGGER_SECRET }}
          OVERMIND_MASTER_URL: ${{ vars.OVERMIND_MASTER_URL }}
        run: |
          set -euo pipefail
          if [ -z "${OVERMIND_TRIGGER_SECRET}" ]; then
            echo "::error::OVERMIND_TRIGGER_SECRET repo secret is unset"
            exit 1
          fi
          if [ -z "${OVERMIND_MASTER_URL}" ]; then
            echo "::error::OVERMIND_MASTER_URL repo variable is unset"
            exit 1
          fi
          curl \
            --silent --show-error --fail-with-body \
            --max-time 10 \
            --request POST \
            --header "X-Overmind-Trigger-Secret: ${OVERMIND_TRIGGER_SECRET}" \
            --header "Content-Length: 0" \
            "${OVERMIND_MASTER_URL%/}/reconcile"
```

- [ ] **Step 2: Static-validate the YAML loads**

Run: `python3 -c "import yaml,sys; yaml.safe_load(open('.github/workflows/reconcile-trigger.yml'))"`
Expected: no output (success).

- [ ] **Step 3: Commit**

```bash
git add .github/workflows/reconcile-trigger.yml
git commit -m "Issue 150: reconcile-trigger workflow — POST /reconcile on GitHub events"
```

---

### Task 2: Shape test for the workflow contract

**Files:**
- Create: `tests/test_reconcile_trigger_workflow.sh`

Goal: assert the workflow declares all four trigger events, runs on the self-hosted overmind runner, posts to `/reconcile`, sends `X-Overmind-Trigger-Secret`, uses `${{ secrets.OVERMIND_TRIGGER_SECRET }}` (so it's masked), and passes the secret via env (never inline).

- [ ] **Step 1: Write the test script**

Create `tests/test_reconcile_trigger_workflow.sh`:

```bash
#!/usr/bin/env bash
# Phase 2f (#150) — static shape test for the reconcile-trigger workflow.
# Asserts the four declared triggers, the self-hosted runner label set,
# the secret-bearing request shape, and the env-var indirection for the
# secret. Fails closed: missing assertions exit non-zero.
set -euo pipefail

WORKFLOW="${WORKFLOW:-.github/workflows/reconcile-trigger.yml}"

if [ ! -f "$WORKFLOW" ]; then
  echo "FAIL: $WORKFLOW does not exist"
  exit 1
fi

require_yaml() {
  python3 - "$WORKFLOW" "$1" <<'PY'
import sys, yaml
path, expr = sys.argv[1], sys.argv[2]
with open(path) as f:
    doc = yaml.safe_load(f)
ok = eval(expr, {"doc": doc})
if not ok:
    print(f"FAIL: assertion failed: {expr}")
    sys.exit(1)
PY
}

# AC1: four trigger events declared.
require_yaml "'labeled' in doc[True]['issues']['types']"
require_yaml "'completed' in doc[True]['check_suite']['types']"
require_yaml "'submitted' in doc[True]['pull_request_review']['types']"
require_yaml "'main' in doc[True]['push']['branches']"

# AC1: self-hosted runner labels include the overmind tag.
require_yaml "set(['self-hosted','linux','x64','overmind']).issubset(set(doc['jobs']['reconcile']['runs-on']))"

# AC2: secret carried in env (not inlined on command line), referenced
# from the masked secrets context.
grep -q 'OVERMIND_TRIGGER_SECRET: \${{ secrets.OVERMIND_TRIGGER_SECRET }}' "$WORKFLOW" \
  || { echo "FAIL: secret must be wired via env from secrets context"; exit 1; }

# AC3: curl call hits the /reconcile path and sends the required header
# from the env var. The endpoint failure must propagate (curl --fail*).
grep -q '/reconcile' "$WORKFLOW" \
  || { echo "FAIL: workflow must POST to /reconcile"; exit 1; }
grep -q 'X-Overmind-Trigger-Secret: ' "$WORKFLOW" \
  || { echo "FAIL: workflow must send X-Overmind-Trigger-Secret"; exit 1; }
grep -Eq 'curl[^|]*--fail(-with-body)?' "$WORKFLOW" \
  || { echo "FAIL: curl must use --fail / --fail-with-body so non-2xx fails the workflow"; exit 1; }

# AC2: secret must not be inlined into the curl command line (only
# referenced as the env-var expansion). Catches the regression of someone
# changing the header to a literal substitution.
if grep -Eq 'X-Overmind-Trigger-Secret:[[:space:]]*\$\{\{[[:space:]]*secrets\.' "$WORKFLOW"; then
  echo "FAIL: do not inline secrets context into curl header; pass via env var"
  exit 1
fi

echo "OK: reconcile-trigger workflow shape test passed"
```

- [ ] **Step 2: Make it executable + run**

```bash
chmod +x tests/test_reconcile_trigger_workflow.sh
bash tests/test_reconcile_trigger_workflow.sh
```

Expected: `OK: reconcile-trigger workflow shape test passed`.

- [ ] **Step 3: Run a deliberate-failure variant to verify the test catches regressions**

```bash
# Temporarily corrupt the workflow to verify the test fails closed.
cp .github/workflows/reconcile-trigger.yml /tmp/orig.yml
sed -i 's|/reconcile|/wrong|' .github/workflows/reconcile-trigger.yml
if bash tests/test_reconcile_trigger_workflow.sh; then
  echo "BAD: shape test should have failed on /wrong path"; exit 1
fi
cp /tmp/orig.yml .github/workflows/reconcile-trigger.yml
rm /tmp/orig.yml
echo "shape test fails closed as expected"
```

Expected: the deliberate corruption is rejected; the restored file passes again.

- [ ] **Step 4: Commit**

```bash
git add tests/test_reconcile_trigger_workflow.sh
git commit -m "Issue 150: tests/test_reconcile_trigger_workflow.sh — shape test for AC1/AC2"
```

---

### Task 3: Wire the shape test into CI

**Files:**
- Modify: `.github/workflows/ci.yml`

- [ ] **Step 1: Add the new test step**

Edit `.github/workflows/ci.yml`. After the existing `shellcheck` step, add:

```yaml
      - name: shellcheck reconcile-trigger test
        run: shellcheck tests/test_reconcile_trigger_workflow.sh

      - name: reconcile-trigger workflow shape test
        run: bash tests/test_reconcile_trigger_workflow.sh
```

Also extend the EXISTING shellcheck step's argument list to include the new script so the original `shellcheck scripts/install.sh ... tests/test_cidr.sh` glob covers it. Adjust:

```yaml
      - name: shellcheck
        run: shellcheck scripts/install.sh scripts/lib/*.sh scripts/test/*.sh tests/test_cidr.sh tests/test_reconcile_trigger_workflow.sh
```

(If you extend the original shellcheck step, drop the new "shellcheck reconcile-trigger test" step above to avoid a duplicate run.)

- [ ] **Step 2: Local verification**

```bash
bash tests/test_reconcile_trigger_workflow.sh
shellcheck tests/test_reconcile_trigger_workflow.sh
```

Both must pass.

- [ ] **Step 3: Commit**

```bash
git add .github/workflows/ci.yml
git commit -m "Issue 150: ci.yml — run reconcile-trigger workflow shape test on every PR"
```

---

### Task 4: Event-to-reconcile contract doc

**Files:**
- Create: `docs/event-to-reconcile-contract.md`

- [ ] **Step 1: Write the doc**

Create `docs/event-to-reconcile-contract.md`:

```markdown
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
```

- [ ] **Step 2: Commit**

```bash
git add docs/event-to-reconcile-contract.md
git commit -m "Issue 150: docs/event-to-reconcile-contract.md — operator + maintainer reference"
```

---

### Task 5: CONTEXT.md term

**Files:**
- Modify: `CONTEXT.md`

- [ ] **Step 1: Add the term**

After the existing **Trigger Endpoint** term (added in #149), add:

```markdown
**Reconcile Trigger Workflow**:
The repository-side GitHub Actions workflow (`.github/workflows/reconcile-trigger.yml`) that POSTs to the master [Trigger Endpoint](#) on `issues(labeled)`, `check_suite(completed)`, `pull_request_review(submitted)`, and `push` to `main`. Failure of this workflow is recoverable via the periodic Reconciler Loop safety net (#149). Secret is carried in env from the masked `secrets.OVERMIND_TRIGGER_SECRET`; endpoint URL from the `vars.OVERMIND_MASTER_URL` repo variable.
_Avoid_: webhook, callback, dispatch trigger
```

- [ ] **Step 2: Commit**

```bash
git add CONTEXT.md
git commit -m "Issue 150: CONTEXT — Reconcile Trigger Workflow term"
```

---

### Task 6: Final sweep

- [ ] **Step 1: Run all locally-runnable checks**

```bash
bash tests/test_reconcile_trigger_workflow.sh
shellcheck tests/test_reconcile_trigger_workflow.sh
python3 -c "import yaml; yaml.safe_load(open('.github/workflows/reconcile-trigger.yml'))"
python3 -c "import yaml; yaml.safe_load(open('.github/workflows/ci.yml'))"
```

All must exit 0.

- [ ] **Step 2: Verify the diff is scope-tight**

```bash
git diff origin/main..HEAD --stat
```

Expected files only:
- `.github/workflows/reconcile-trigger.yml` (new)
- `.github/workflows/ci.yml` (modified)
- `tests/test_reconcile_trigger_workflow.sh` (new)
- `docs/event-to-reconcile-contract.md` (new)
- `CONTEXT.md` (modified)
- `docs/superpowers/plans/2026-05-27-issue-150-github-event-trigger-workflow.md` (this plan)

No Rust source under `crates/` should be touched.

## Spec-Coverage Self-Review

- AC1 (workflow calls master `POST /reconcile` from self-hosted runner for `issues(labeled)`, `check_suite(completed)`, `pull_request_review(submitted)`, `push` to `main`) — Task 1.
- AC2 (workflow passes shared secret without exposing it in logs) — Task 1 (env-var indirection on a masked `secrets` value).
- AC3 (workflow treats endpoint failure as visible workflow failure; periodic pass remains the recovery path documented) — Task 1 (`curl --fail-with-body`), Task 4 (doc).
- AC4 (docs/fixtures describe event-to-reconcile contract + expected internal-network endpoint) — Task 4.
- AC5 (tests or static assertions cover workflow triggers + secret-bearing request shape) — Tasks 2, 3.

No placeholders, no "TBD". Every step shows real code or real commands.
