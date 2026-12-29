#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

rounds="${STRESS_ROUNDS:-10}"
if ! [[ "$rounds" =~ ^[1-9][0-9]*$ ]]; then
    echo "STRESS_ROUNDS must be a whole number above 0, got '$rounds'" >&2
    exit 2
fi
cpus="$(getconf _NPROCESSORS_ONLN)"
tests_per_cpu_that_exposed_known_races=8
selection=("$@")
if [[ $# -eq 0 ]]; then
    selection=(--workspace --exclude zui -E 'not binary(=self_update)')
fi

cargo nextest run --locked "${selection[@]}" \
    --test-threads "$((cpus * tests_per_cpu_that_exposed_known_races))" \
    --stress-count "$rounds" --retries 0 --no-fail-fast \
    --status-level fail --final-status-level fail
