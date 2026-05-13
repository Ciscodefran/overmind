#!/usr/bin/env bash
# scripts/worker-bootstrap.sh — Slice 4 remote bootstrap payload.
# This file is piped to the worker over `ssh ... bash -s -- <args>` from
# the master. The systemd unit body lives in
# systemd/overmind-worker.service and is rendered + scp'd by the master;
# this script must never re-render it. Drift guarded by the
# script_does_not_embed_systemd_unit test in crates/master/tests/bootstrap.rs.
# Full step inventory: spec §8.
set -Eeuo pipefail
shopt -s inherit_errexit
IFS=$'\n\t'

# (Step inventory implemented in Task 13.)
exit 0
