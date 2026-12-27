#!/usr/bin/env bash
# Runs the same checks as .github/workflows/ci.yml on this machine.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

echo "== Rune pins"
python3 scripts/check_rune_pins.py

echo "== i18n catalogs"
python3 scripts/check_i18n.py

echo "== landing site"
python3 scripts/check_site.py

echo "== shell syntax"
bash -n scripts/*.sh

echo "== lockfile metadata"
cargo metadata --locked --format-version 1 >/dev/null

echo "== cargo fmt"
cargo fmt --all -- --check

echo "== cargo clippy"
cargo clippy --locked --workspace --all-targets -- -D warnings

echo "== cargo test"
cargo test --locked --workspace
cargo test --locked -p app --test redaction

echo "== dependency DAG"
zui_tree="$(cargo tree --locked -p zui --edges normal)"
if grep -E '\b(reqwest|tokio|rusqlite|zsync|zstore) v' <<<"$zui_tree"; then
    echo "zui depends on a crate it must not reach" >&2
    exit 1
fi
zapi_tree="$(cargo tree --locked -p zapi --edges normal)"
if grep -E '\b(rune(-[a-z0-9]+)*|rusqlite) v' <<<"$zapi_tree"; then
    echo "zapi depends on a crate it must not reach" >&2
    exit 1
fi
echo "DAG ok"

echo "== headless --snap"
tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT
for scene in skeleton m4-daily; do
    tmp_png="$tmp_dir/piluz-${scene}.png"
    PILUZ_DATA_DIR="$tmp_dir/data-${scene}" cargo run --locked -p app --features scenes -- --snap "$tmp_png" --scene "$scene"
    if [[ ! -s "$tmp_png" ]]; then
        echo "--snap ($scene) produced no PNG" >&2
        exit 1
    fi
    head -c 8 "$tmp_png" | od -An -tx1 | tr -s '[:space:]' ' ' | grep -q '89 50 4e 47 0d 0a 1a 0a' \
        || { echo "--snap ($scene) output is not a PNG" >&2; exit 1; }
    echo "snap ok ($scene): $(wc -c < "$tmp_png" | tr -d ' ') bytes"
done
