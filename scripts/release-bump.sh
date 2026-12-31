#!/usr/bin/env bash
# Bumps the workspace version in Cargo.toml, updates Cargo.lock, and promotes
# CHANGELOG.md's [Unreleased] section to a dated release heading.
#
# Usage:
#   scripts/release-bump.sh <patch|minor|major|X.Y.Z[-pre]> [--date YYYY-MM-DD] [--dry-run]
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

usage() {
    cat >&2 <<'EOF'
Usage: scripts/release-bump.sh <patch|minor|major|X.Y.Z[-pre]> [--date YYYY-MM-DD] [--dry-run]

Promotes the [Unreleased] section of CHANGELOG.md into a new release heading,
updates [workspace.package].version in Cargo.toml, and refreshes Cargo.lock.
EOF
    exit 2
}

if [[ $# -lt 1 ]]; then
    usage
fi

target=""
release_date="$(date +%Y-%m-%d)"
dry_run=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help)
            usage
            ;;
        --dry-run)
            dry_run=1
            shift
            ;;
        --date)
            if [[ $# -lt 2 ]]; then
                echo "error: --date requires YYYY-MM-DD" >&2
                exit 2
            fi
            release_date="$2"
            shift 2
            ;;
        --*)
            echo "error: unknown option '$1'" >&2
            exit 2
            ;;
        *)
            if [[ -n "$target" ]]; then
                echo "error: unexpected argument '$1'" >&2
                exit 2
            fi
            target="$1"
            shift
            ;;
    esac
done

if [[ -z "$target" ]]; then
    usage
fi

if [[ ! "$release_date" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]; then
    echo "error: invalid --date '$release_date' (expected YYYY-MM-DD)" >&2
    exit 2
fi

version_re='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'
current_version="$(sed -n '/^\[workspace\.package\]/,/^\[workspace\.dependencies\]/s/^version *= *"\(.*\)"$/\1/p' Cargo.toml)"
if [[ -z "$current_version" || ! "$current_version" =~ $version_re ]]; then
    echo "error: could not parse [workspace.package].version from Cargo.toml ('$current_version')" >&2
    exit 1
fi

base_version="${current_version%%-*}"
IFS='.' read -r cur_major cur_minor cur_patch <<<"$base_version"

case "$target" in
    patch)
        new_version="${cur_major}.${cur_minor}.$((cur_patch + 1))"
        ;;
    minor)
        new_version="${cur_major}.$((cur_minor + 1)).0"
        ;;
    major)
        new_version="$((cur_major + 1)).0.0"
        ;;
    *)
        if [[ ! "$target" =~ $version_re ]]; then
            echo "error: invalid version '$target' (expected patch, minor, major, or X.Y.Z[-pre])" >&2
            exit 2
        fi
        new_version="$target"
        ;;
esac

if [[ "$new_version" == "$current_version" ]]; then
    echo "error: workspace is already at version $current_version" >&2
    exit 1
fi

if git rev-parse -q --verify "refs/tags/v${new_version}" >/dev/null 2>&1; then
    echo "error: git tag v${new_version} already exists" >&2
    exit 1
fi

python3 - "$current_version" "$new_version" "$release_date" "$dry_run" <<'PY'
import re
import sys
from pathlib import Path

current_version, new_version, release_date, dry_run_arg = sys.argv[1:5]
dry_run = dry_run_arg == "1"

changelog_path = Path("CHANGELOG.md")
changelog = changelog_path.read_text(encoding="utf-8")

if re.search(rf"^## \[{re.escape(new_version)}\]", changelog, re.MULTILINE):
    sys.exit(f"error: CHANGELOG.md already has an entry for [{new_version}]")

unreleased = re.search(
    r"^## \[Unreleased\]\n(.*?)(?=^## \[|\Z)",
    changelog,
    re.MULTILINE | re.DOTALL,
)
if not unreleased:
    sys.exit("error: CHANGELOG.md has no '## [Unreleased]' heading")

unreleased_body = unreleased.group(1).strip()
if not unreleased_body:
    sys.exit(
        "error: CHANGELOG.md has nothing under '## [Unreleased]'; add release notes first"
    )

replacement = f"## [Unreleased]\n\n## [{new_version}] - {release_date}\n\n{unreleased_body}\n\n"
updated_changelog = (
    changelog[: unreleased.start()] + replacement + changelog[unreleased.end() :]
)

cargo_path = Path("Cargo.toml")
cargo = cargo_path.read_text(encoding="utf-8")
pkg_match = re.search(
    r"(^\[workspace\.package\]\n.*?)(\n\[|\Z)",
    cargo,
    re.MULTILINE | re.DOTALL,
)
if not pkg_match:
    sys.exit("error: Cargo.toml has no [workspace.package] section")

section = pkg_match.group(1)
updated_section, count = re.subn(
    rf'^(version\s*=\s*"){re.escape(current_version)}(")$',
    rf"\g<1>{new_version}\g<2>",
    section,
    count=1,
    flags=re.MULTILINE,
)
if count != 1:
    sys.exit(f"error: could not replace version = \"{current_version}\" in [workspace.package]")

updated_cargo = cargo[: pkg_match.start(1)] + updated_section + cargo[pkg_match.end(1) :]

if dry_run:
    print(f"[dry-run] {current_version} -> {new_version} ({release_date})")
    print("[dry-run] CHANGELOG.md entry:")
    print(f"## [{new_version}] - {release_date}\n\n{unreleased_body}")
else:
    cargo_path.write_text(updated_cargo, encoding="utf-8")
    changelog_path.write_text(updated_changelog, encoding="utf-8")
PY

if [[ "$dry_run" -eq 1 ]]; then
    exit 0
fi

cargo metadata --format-version 1 >/dev/null
cargo metadata --locked --format-version 1 >/dev/null

echo "Bumped Piluz: ${current_version} -> ${new_version} (${release_date})"
echo "Updated Cargo.toml, Cargo.lock, and CHANGELOG.md."
echo
echo "Next steps:"
echo "  git diff Cargo.toml Cargo.lock CHANGELOG.md"
echo "  scripts/ci-local.sh"
echo "  git commit -am \"release: bump version to ${new_version}\""
echo "  # After the PR merges to main and CI passes:"
echo "  git tag v${new_version} && git push origin v${new_version}"
