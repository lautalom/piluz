#!/usr/bin/env bash
# Destroys the disposable Zulip stack: containers, network and all named volumes.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
docker compose -p zune-zulip -f compose.yaml --env-file .env.dev down -v --remove-orphans
