#!/usr/bin/env bash
# docker/tracer/print-marker.sh — default tracer entry. Reads the
# slice-5 marker. Override the path via $OVERMIND_MARKER_PATH if
# needed.
set -eu
cat "${OVERMIND_MARKER_PATH:-/mnt/overmind/test-marker.txt}"
