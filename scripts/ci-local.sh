#!/usr/bin/env bash
# Runs the checks of .github/workflows/ci.yml on this machine, without release builds or packaging.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

if [[ -z "${RUSTC_WRAPPER+x}" ]] && command -v sccache >/dev/null 2>&1; then
    export RUSTC_WRAPPER=sccache
    echo "== sccache: enabled (RUSTC_WRAPPER=sccache)"
fi

echo "== Rune pins"
python3 scripts/check_rune_pins.py

echo "== i18n catalogs"
python3 scripts/check_i18n.py

echo "== landing site"
python3 scripts/check_site.py

echo "== shell syntax"
for f in scripts/*.sh; do
    bash -n "$f"
done

echo "== workflow YAML"
if python3 -c 'import yaml' 2>/dev/null; then
    python3 -c '
import glob, yaml
for path in sorted(glob.glob(".github/workflows/*.yml") + glob.glob(".github/actions/*/action.yml")):
    with open(path, encoding="utf-8") as fh:
        yaml.safe_load(fh)
    print(f"yaml ok: {path}")
'
else
    echo "SKIPPED: python3 has no yaml module (PyYAML)" >&2
fi

echo "== AppStream metainfo"
if command -v appstreamcli >/dev/null; then
    appstreamcli validate --no-net packaging/linux/app.piluz.client.metainfo.xml
else
    echo "SKIPPED: appstreamcli is not installed" >&2
fi

echo "== lockfile metadata"
cargo metadata --locked --format-version 1 >/dev/null

echo "== CI scope graph"
python3 scripts/check_ci_scope.py

echo "== architecture boundaries"
python3 scripts/check_architecture.py

echo "== cargo fmt"
cargo fmt --all -- --check

if [[ "${PILUZ_CI_NO_LOCK:-0}" != "1" ]] && command -v flock >/dev/null 2>&1; then
    lock_file="${XDG_CACHE_HOME:-$HOME/.cache}/piluz-ci-local.lock"
    mkdir -p "$(dirname "$lock_file")"
    exec 9>"$lock_file"
    if ! flock -n 9; then
        echo "== waiting for Cargo lock ($lock_file)"
        flock 9
    fi
fi

echo "== cargo clippy"
cargo clippy --locked --workspace --all-targets -- -D warnings 9>&-

echo "== cargo test"
cargo test --locked --workspace 9>&-
cargo test --locked -p app --test redaction 9>&-

echo "== dependency DAG"
zui_tree="$(cargo tree --locked -p zui --edges normal 9>&-)"
if grep -E '\b(reqwest|tokio|rusqlite|zsync|zstore) v' <<<"$zui_tree"; then
    echo "zui depends on a crate it must not reach" >&2
    exit 1
fi
zapi_tree="$(cargo tree --locked -p zapi --edges normal 9>&-)"
if grep -E '\b(rune(-[a-z0-9]+)*|rusqlite) v' <<<"$zapi_tree"; then
    echo "zapi depends on a crate it must not reach" >&2
    exit 1
fi
zmodel_tree="$(cargo tree --locked -p zmodel --edges normal 9>&-)"
if grep -E '\b(reqwest|tokio|rusqlite|rune(-[a-z0-9]+)*|zplatform|zstore|zsync) v' <<<"$zmodel_tree"; then
    echo "zmodel depends on a crate it must not reach" >&2
    exit 1
fi
echo "DAG ok"

echo "== headless --snap"
tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT
for scene in skeleton m4-daily; do
    tmp_png="$tmp_dir/piluz-${scene}.png"
    PILUZ_DATA_DIR="$tmp_dir/data-${scene}" cargo run --locked -p app --features scenes -- --snap "$tmp_png" --scene "$scene" 9>&-
    if [[ ! -s "$tmp_png" ]]; then
        echo "--snap ($scene) produced no PNG" >&2
        exit 1
    fi
    head -c 8 "$tmp_png" | od -An -tx1 | tr -s '[:space:]' ' ' | grep -q '89 50 4e 47 0d 0a 1a 0a' \
        || { echo "--snap ($scene) output is not a PNG" >&2; exit 1; }
    echo "snap ok ($scene): $(wc -c < "$tmp_png" | tr -d ' ') bytes"
done
