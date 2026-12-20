#!/usr/bin/env bash
# Runs the M1 flow against the disposable Docker Zulip 13.5 stack: boots it with
# docker/zulip/seed.sh, serves it through docker/zulip/proxy.py on 127.0.0.1:19981, fetches
# Alice's API key without printing it, records the rich-content fixture messages when the
# realm has none yet, and runs tests/m1_docker.rs. The proxy stops on exit; tear the stack
# down with docker/zulip/teardown.sh.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

LISTEN="127.0.0.1:19981"
URL="http://$LISTEN"

echo "== seeding the Docker Zulip stack"
docker/zulip/seed.sh

echo "== starting the proxy on $LISTEN"
python3 -I docker/zulip/proxy.py --listen "$LISTEN" &
proxy_pid=$!
cleanup() {
    if kill -0 "$proxy_pid" 2>/dev/null; then
        kill "$proxy_pid" 2>/dev/null || true
        wait "$proxy_pid" 2>/dev/null || true
    fi
}
trap cleanup EXIT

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

echo "== fetching Alice's API key"
# The password goes through stdin so it never shows in the process list.
api_key="$(
    printf '%s' "$ZUNE_ALICE_PASSWORD" | curl -fsS --max-time 30 \
        --data-urlencode "username=$ZUNE_ALICE_EMAIL" \
        --data-urlencode "password@-" \
        "$URL/api/v1/fetch_api_key" \
        | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["api_key"])'
)"
if [[ -z "$api_key" ]]; then
    echo "fetch_api_key returned no key" >&2
    exit 1
fi
echo "API key fetched"

subscribed="$(
    printf 'user = "%s:%s"\n' "$ZUNE_ALICE_EMAIL" "$api_key" \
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
fi

echo "== cargo test -p app --test m1_docker"
ZUNE_DOCKER_URL="$URL" ZUNE_DOCKER_EMAIL="$ZUNE_ALICE_EMAIL" ZUNE_DOCKER_API_KEY="$api_key" \
    cargo test -p app --test m1_docker -- --ignored --nocapture
unset api_key

echo "== done; stopping the proxy"
