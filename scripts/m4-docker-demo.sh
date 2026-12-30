#!/usr/bin/env bash
# Runs the M4 daily-driver checks against the disposable Docker Zulip 13.5 stack: boots it
# with docker/zulip/seed.sh, serves it through docker/zulip/proxy.py on 127.0.0.1:19981,
# fetches Alice's and Bob's API keys without printing them, records the zune-fixtures Channel
# when the realm has none yet, and runs tests/m4_docker.rs: Bob's live unread counts must
# match fresh /register snapshots across normal, muted, followed, and unmuted Topics and after
# marking the Channel read; server search and starring must work; and poll and todo widget
# changes must travel between Alice's and Bob's hosts within 1 s. On exit the proxy stops and
# the containers are stopped; the volumes stay, so the next run skips initialization. Destroy
# everything with docker/zulip/teardown.sh.
# ZUNE_KEEP_RUNNING=1 leaves the containers running for the next script.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

LISTEN="127.0.0.1:19981"
URL="http://$LISTEN"
COMPOSE=(docker compose -p zune-zulip -f docker/zulip/compose.yaml --env-file docker/zulip/.env.dev)

proxy_pid=""
record_dir=""
cleanup() {
    status=$?
    if [[ -n "${record_dir:-}" ]]; then
        rm -rf "$record_dir"
    fi
    if [[ -n "$proxy_pid" ]] && kill -0 "$proxy_pid" 2>/dev/null; then
        kill "$proxy_pid" 2>/dev/null || true
        wait "$proxy_pid" 2>/dev/null || true
    fi
    if [[ "${ZUNE_KEEP_RUNNING:-}" != 1 ]]; then
        echo "== stopping the Docker Zulip containers (volumes kept)"
        "${COMPOSE[@]}" stop || true
    fi
    exit "$status"
}
trap cleanup EXIT

echo "== seeding the Docker Zulip stack"
docker/zulip/seed.sh

echo "== starting the proxy on $LISTEN"
python3 -I docker/zulip/proxy.py --listen "$LISTEN" &
proxy_pid=$!

for _ in $(seq 1 50); do
    if curl -fsS --max-time 5 "$URL/api/v1/server_settings" >/dev/null 2>&1; then
        break
    fi
    sleep 0.2
done
curl -fsS --max-time 5 "$URL/api/v1/server_settings" >/dev/null \
    || { echo "proxy did not answer at $URL" >&2; exit 1; }

# Throwaway credentials of the synthetic users, read without echoing them.
set -a
# shellcheck disable=SC1091
source docker/zulip/.env.dev
set +a

# Prints the API key of the user whose email and password are in $1 and $2. The password
# goes through stdin so it never shows in the process list.
fetch_key() {
    printf '%s' "$2" | curl -fsS --max-time 30 \
        --data-urlencode "username=$1" \
        --data-urlencode "password@-" \
        "$URL/api/v1/fetch_api_key" \
        | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["api_key"])'
}

echo "== fetching API keys"
alice_key="$(fetch_key "$ZUNE_ALICE_EMAIL" "$ZUNE_ALICE_PASSWORD")"
bob_key="$(fetch_key "$ZUNE_BOB_EMAIL" "$ZUNE_BOB_PASSWORD")"
if [[ -z "$alice_key" || -z "$bob_key" ]]; then
    echo "fetch_api_key returned no key" >&2
    exit 1
fi
echo "API keys fetched"

subscribed="$(
    printf 'user = "%s:%s"\n' "$ZUNE_BOB_EMAIL" "$bob_key" \
        | curl -fsS --max-time 30 -K - "$URL/api/v1/users/me/subscriptions" \
        | python3 -I -c 'import json, sys
subs = json.load(sys.stdin).get("subscriptions", [])
print("yes" if any(s.get("name") == "zune-fixtures" for s in subs) else "no")'
)"
if [[ "$subscribed" != yes ]]; then
    echo "== recording the zune-fixtures messages (first run)"
    record_dir="$(mktemp -d)"
    cargo run -q -p zfixture -- record --realm-url "$URL" \
        --alice-email "$ZUNE_ALICE_EMAIL" --alice-password "$ZUNE_ALICE_PASSWORD" \
        --bob-email "$ZUNE_BOB_EMAIL" --bob-password "$ZUNE_BOB_PASSWORD" \
        --out "$record_dir"
    rm -rf "$record_dir"
    record_dir=""
fi

echo "== cargo test -p app --test m4_docker"
ZUNE_DOCKER_URL="$URL" \
    ZUNE_DOCKER_ALICE_EMAIL="$ZUNE_ALICE_EMAIL" ZUNE_DOCKER_ALICE_API_KEY="$alice_key" \
    ZUNE_DOCKER_BOB_EMAIL="$ZUNE_BOB_EMAIL" ZUNE_DOCKER_BOB_API_KEY="$bob_key" \
    cargo test -p app --test m4_docker -- --ignored --nocapture
unset alice_key bob_key

echo "== done"
