#!/usr/bin/env bash
# Starts the disposable Zulip 13.5 stack, creates the test realm and two synthetic users, and
# checks that both can fetch an API key. Binds 127.0.0.1:19980 only. Tear down with teardown.sh.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

ENV_FILE=.env.dev
set -a
# shellcheck disable=SC1090
source "$ENV_FILE"
set +a

dc() { docker compose -p zune-zulip -f compose.yaml --env-file "$ENV_FILE" "$@"; }
manage() { dc exec -T -u zulip zulip /home/zulip/deployments/current/manage.py "$@"; }

REALM_URL="http://zune-dev.localhost:19980"
# The container serves plain HTTP but insists on proxy headers; the compose file trusts the
# Docker gateway, so a local client can supply this one itself.
PROXY_HDR=(-H "X-Forwarded-Proto: https")
REALM_NAME="Zune Test"
ALICE_NAME="Alice Example"
BOB_NAME="Bob Example"

# First run: initialize the database and /data volume.
if ! docker volume inspect zune-zulip_zulip >/dev/null 2>&1; then
    echo "== app:init (first run, takes a few minutes)"
    dc run --rm zulip app:init
fi

echo "== starting the stack"
dc up -d --wait --wait-timeout 600 zulip

# A fresh server has no realm, and every API route returns 500 until one exists.
realms="$(manage list_realms 2>&1 || true)"
echo "$realms"

if grep -q "zune.test\|Zune Test" <<<"$realms"; then
    echo "== realm already seeded"
else
    # Password files live in the container's /tmp only for the duration of the commands.
    put_pw() { printf '%s' "$2" | dc exec -T -u zulip zulip sh -c "umask 077; cat > $1"; }
    put_pw /tmp/zune-pw-alice "$ZUNE_ALICE_PASSWORD"
    put_pw /tmp/zune-pw-bob "$ZUNE_BOB_PASSWORD"
    echo "== create_realm (root domain: --string-id \"\")"
    # Options must precede the positionals: argparse stops matching the optional <email> and
    # <full name> positionals once an option interrupts them.
    trap 'dc exec -T -u zulip zulip rm -f /tmp/zune-pw-alice /tmp/zune-pw-bob >/dev/null 2>&1 || true' EXIT
    manage create_realm --string-id "" --password-file /tmp/zune-pw-alice \
        "$REALM_NAME" "$ZUNE_ALICE_EMAIL" "$ALICE_NAME"
    echo "== create_user (-r \"\")"
    manage create_user -r "" "$ZUNE_BOB_EMAIL" "$BOB_NAME" --password-file /tmp/zune-pw-bob
    manage list_realms
fi

echo "== waiting for the API"
for _ in $(seq 1 120); do
    if curl -fsS --max-time 5 "${PROXY_HDR[@]}" "$REALM_URL/api/v1/server_settings" >/dev/null 2>&1; then
        break
    fi
    sleep 5
done
curl -fsS --max-time 5 "${PROXY_HDR[@]}" "$REALM_URL/api/v1/server_settings" >/dev/null \
    || { echo "server_settings did not answer at $REALM_URL" >&2; exit 1; }

echo "== verifying POST /api/v1/fetch_api_key"
for who in ALICE BOB; do
    email_var="ZUNE_${who}_EMAIL"
    pw_var="ZUNE_${who}_PASSWORD"
    code="$(curl -sS "${PROXY_HDR[@]}" -o /dev/null -w '%{http_code}' --max-time 30 \
        --data-urlencode "username=${!email_var}" --data-urlencode "password=${!pw_var}" \
        "$REALM_URL/api/v1/fetch_api_key")"
    if [[ "$code" != 200 ]]; then
        echo "fetch_api_key for $who returned HTTP $code" >&2
        exit 1
    fi
    echo "fetch_api_key ok for $who"
done
echo "seeded: $REALM_URL"
