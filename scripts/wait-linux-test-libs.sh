#!/usr/bin/env bash
# Waits for scripts/install-linux-test-libs.sh, which .github/actions/linux-test-libs starts in the
# background, prints its log and fails if it failed.
set -euo pipefail

seconds="${LINUX_TEST_LIBS_WAIT_SECONDS:-600}"
status_file="${RUNNER_TEMP:?}/apt-status"
for ((i = 0; i < seconds; i++)); do
    [[ ! -s "$status_file" ]] || break
    sleep 1
done
cat "$RUNNER_TEMP/apt.log"
if [[ ! -s "$status_file" ]]; then
    echo "::error::the Linux test libraries were not installed after ${seconds}s" >&2
    exit 1
fi
exit "$(<"$status_file")"
