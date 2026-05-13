#!/usr/bin/env bash
# scripts/test/e2e_tracer.sh — opt-in Slice 2 end-to-end smoke.
#
# Skipped silently unless OVERMIND_E2E=1. Once opted in, missing
# prerequisites are loud preflight failures, never silent skips.
#
# See docs/superpowers/specs/2026-05-13-phase-1-slice-2-tracer-bullet.md §10.2.
# shellcheck disable=SC2317
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

# ===== Globals =====
SUITE_RAND="$(date +%s)-$$"
WORK_DIR="$(mktemp -d -t overmind-e2e.XXXXXX)"
WORKER_PIDS=()
WORKER_QUEUES=()
trap cleanup EXIT

log() { printf '[e2e] %s\n' "$*" >&2; }
fail() { printf '[e2e] FAIL %s\n' "$*" >&2; exit 1; }
ok()   { printf '[e2e] OK   %s\n' "$*" >&2; }

cleanup() {
  local pid
  for pid in "${WORKER_PIDS[@]:-}"; do
    if [[ -n "${pid:-}" ]] && kill -0 "$pid" 2>/dev/null; then
      kill -KILL "$pid" 2>/dev/null || true
    fi
  done
  local q
  for q in "${WORKER_QUEUES[@]:-}"; do
    if command -v rabbitmqctl >/dev/null 2>&1; then
      rabbitmqctl delete_queue "$q" >/dev/null 2>&1 || true
    fi
  done
  rm -rf "$WORK_DIR"
}

# ===== Opt-in gate =====
if [[ "${OVERMIND_E2E:-}" != "1" ]]; then
  log "skipped — set OVERMIND_E2E=1 to run"
  exit 0
fi

# ===== Preflight =====
log "preflight: checking prerequisites"
overmind_bin="$(command -v overmind || true)"
worker_bin="$(command -v overmind-worker || true)"
[[ -x "$overmind_bin" ]] || fail "preflight: 'overmind' binary not on PATH"
[[ -x "$worker_bin"   ]] || fail "preflight: 'overmind-worker' binary not on PATH"
systemctl is-active --quiet rabbitmq-server || fail "preflight: rabbitmq-server is not active"
systemctl is-active --quiet docker          || fail "preflight: docker is not active"
docker info >/dev/null 2>&1                 || fail "preflight: 'docker info' failed (group/socket?)"
rabbitmqctl status >/dev/null 2>&1          || fail "preflight: rabbitmqctl status failed"
ok "preflight passed"

# ===== Helpers =====
start_worker() {
  local id=$1 log_file=$2
  shift 2
  "$worker_bin" --id "$id" "$@" >"$log_file" 2>&1 &
  local pid=$!
  WORKER_PIDS+=("$pid")
  WORKER_QUEUES+=("test.jobs.${id}")
  printf '%s' "$pid"
}

wait_for_log_line() {
  local log_file=$1 pattern=$2 deadline_s=$3
  local end=$((SECONDS + deadline_s))
  while (( SECONDS < end )); do
    if grep -Eq "$pattern" "$log_file" 2>/dev/null; then
      return 0
    fi
    sleep 0.2
  done
  return 1
}

run_submit() {
  local worker_id=$1 stdout_file=$2 stderr_file=$3
  shift 3
  "$overmind_bin" submit-test-job "$worker_id" "$@" >"$stdout_file" 2>"$stderr_file"
}

# ===== Case 1: happy path =====
log "case 1: happy path"
case1_id="worker-e2e-happy-$SUITE_RAND"
case1_worker_log="$WORK_DIR/case1-worker.log"
case1_master_stderr="$WORK_DIR/case1-master.stderr"
case1_master_stdout="$WORK_DIR/case1-master.stdout"
case1_pid=$(start_worker "$case1_id" "$case1_worker_log")

# Wait until the worker has declared its queue (consumer is registered).
end=$((SECONDS + 10))
while (( SECONDS < end )); do
  if rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${case1_id}"; then
    break
  fi
  sleep 0.2
done
rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${case1_id}" \
  || fail "case 1: worker did not register as consumer within 10 s"

set +e
run_submit "$case1_id" "$case1_master_stdout" "$case1_master_stderr"
case1_exit=$?
set -e

[[ "$case1_exit" -eq 0 ]] || fail "case 1: submit exit=${case1_exit} (expected 0). stderr:
$(cat "$case1_master_stderr")"

grep -Eq "job [0-9a-f-]+ dispatched to ${case1_id}" "$case1_master_stderr" \
  || fail "case 1: master log missing dispatch line. stderr:
$(cat "$case1_master_stderr")"
grep -Eq "job [0-9a-f-]+ done exit=0 in [0-9]+ms" "$case1_master_stderr" \
  || fail "case 1: master log missing done line. stderr:
$(cat "$case1_master_stderr")"
grep -Eq "spawned container [0-9a-f]+ for job [0-9a-f-]+" "$case1_worker_log" \
  || fail "case 1: worker log missing spawn line."
grep -Eq "container exited code=0" "$case1_worker_log" \
  || fail "case 1: worker log missing exit line."

kill "$case1_pid" 2>/dev/null || true
wait "$case1_pid" 2>/dev/null || true
ok "case 1 passed"

# ===== Case 2: unroutable (no worker for ghost id) =====
log "case 2: unroutable"
case2_id="worker-e2e-ghost-$SUITE_RAND"
case2_stderr="$WORK_DIR/case2-master.stderr"
case2_stdout="$WORK_DIR/case2-master.stdout"
case2_start=$SECONDS
set +e
run_submit "$case2_id" "$case2_stdout" "$case2_stderr"
case2_exit=$?
set -e
case2_dur=$((SECONDS - case2_start))

[[ "$case2_exit" -ne 0 ]] || fail "case 2: expected non-zero exit, got 0"
# bash $SECONDS has 1-second resolution, so a sub-2s wall-time may read 1, 2, or 3.
# Spec §10.2 says "≤ 2 s" as a fail-fast target; we allow 3 here to absorb the integer jitter.
(( case2_dur <= 3 )) || fail "case 2: took ${case2_dur}s (expected ≤ 3 s via integer SECONDS; spec §10.2 target is ≤ 2 s)"
grep -Eq "unroutable" "$case2_stderr" || fail "case 2: master stderr missing 'unroutable'. got:
$(cat "$case2_stderr")"
ok "case 2 passed (${case2_dur}s, exit=${case2_exit})"

# ===== Case 3: worker killed mid-job (deterministic via OVERMIND_TEST_CMD) =====
log "case 3: worker killed mid-job"
case3_id="worker-e2e-kill-$SUITE_RAND"
case3_worker_log="$WORK_DIR/case3-worker.log"
case3_master_stderr="$WORK_DIR/case3-master.stderr"
case3_master_stdout="$WORK_DIR/case3-master.stdout"
case3_pid=$(start_worker "$case3_id" "$case3_worker_log")

end=$((SECONDS + 10))
while (( SECONDS < end )); do
  if rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${case3_id}"; then
    break
  fi
  sleep 0.2
done
rabbitmqctl list_consumers 2>/dev/null | awk '{print $1}' | grep -qx "test.jobs.${case3_id}" \
  || fail "case 3: worker did not register as consumer within 10 s"

case3_start=$SECONDS
set +e
OVERMIND_TEST_CMD='["sleep","10"]' run_submit "$case3_id" "$case3_master_stdout" "$case3_master_stderr" &
case3_master_pid=$!
set -e

# Poll the worker log for the spawn line, then kill the worker.
if wait_for_log_line "$case3_worker_log" 'spawned container [0-9a-f]+ for job ' 8; then
  kill -KILL "$case3_pid" 2>/dev/null || true
  ok "case 3: killed worker $case3_pid after spawn log appeared"
else
  fail "case 3: worker never logged a spawn line — check $case3_worker_log"
fi

set +e
wait "$case3_master_pid"
case3_exit=$?
set -e
case3_dur=$((SECONDS - case3_start))

[[ "$case3_exit" -ne 0 ]] || fail "case 3: expected non-zero exit, got 0"
(( case3_dur >= 25 && case3_dur <= 35 )) \
  || fail "case 3: total duration ${case3_dur}s out of range [25, 35] s"
grep -Eq "timed out" "$case3_master_stderr" || fail "case 3: master stderr missing 'timed out'. got:
$(cat "$case3_master_stderr")"
ok "case 3 passed (${case3_dur}s, exit=${case3_exit})"

log "all cases passed"
exit 0
