#!/usr/bin/env bash
set -euo pipefail

: "${GITHUB_REPOSITORY:?}" "${GITHUB_SHA:?}"
attempts="${CI_PASS_ATTEMPTS:-120}"
seconds_between_attempts="${CI_PASS_WAIT_SECONDS:-30}"
newest_result='.check_runs | sort_by(.started_at) | last
  | if . == null then "missing" elif .status != "completed" then "running" else .conclusion end'

for ((attempt = 1; attempt <= attempts; attempt++)); do
  result="$(gh api "repos/$GITHUB_REPOSITORY/commits/$GITHUB_SHA/check-runs?check_name=ci-pass" --jq "$newest_result")"
  case "$result" in
    success)
      echo "ci-pass succeeded on $GITHUB_SHA"
      exit 0
      ;;
    missing | running)
      echo "ci-pass is $result on $GITHUB_SHA (attempt $attempt of $attempts)"
      if ((attempt < attempts)); then sleep "$seconds_between_attempts"; fi
      ;;
    *)
      echo "ci-pass ended as '$result' on $GITHUB_SHA: release a commit that passes CI" >&2
      exit 1
      ;;
  esac
done
echo "ci-pass did not succeed on $GITHUB_SHA after $attempts attempts" >&2
exit 1
