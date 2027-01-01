#!/usr/bin/env python3
"""Check that every Rune dependency uses one pinned revision (ADR 0004)."""

import re
import sys
import tomllib
from pathlib import Path

PINNED_REV = "f4a5ac0210ff6053784247cb00e2e0fb8a9e2c93"
RUNE_URL = "github.com/anomalyco/rune"
ROOT = Path(__file__).resolve().parent.parent
SKIP_DIRS = {"target", ".git"}


def manifests():
    for path in sorted(ROOT.rglob("Cargo.toml")):
        if not SKIP_DIRS.intersection(path.relative_to(ROOT).parts):
            yield path


def dependency_tables(doc):
    """Yield (location, table) for every dependency table in a manifest."""
    sections = ("dependencies", "dev-dependencies", "build-dependencies")
    containers = [("", doc)]
    containers.append(("workspace.", doc.get("workspace", {})))
    for name, target in doc.get("target", {}).items():
        containers.append((f"target.{name}.", target))
    for prefix, container in containers:
        for section in sections:
            if isinstance(container.get(section), dict):
                yield prefix + section, container[section]


def check_manifests(errors):
    found = 0
    for path in manifests():
        rel = path.relative_to(ROOT)
        doc = tomllib.loads(path.read_text(encoding="utf-8"))
        for location, table in dependency_tables(doc):
            for name, spec in table.items():
                if not isinstance(spec, dict) or RUNE_URL not in str(spec.get("git", "")):
                    continue
                found += 1
                rev = spec.get("rev")
                if rev != PINNED_REV:
                    errors.append(f"{rel}: [{location}] {name} has rev {rev!r}, expected {PINNED_REV}")
        if "patch" in doc and "crates-io" in doc["patch"] and path == ROOT / "Cargo.toml":
            errors.append(f"{rel}: [patch.crates-io] is not allowed")
    if found == 0:
        errors.append("no anomalyco/rune dependency found in any Cargo.toml")


def check_lock(errors):
    lock = ROOT / "Cargo.lock"
    if not lock.exists():
        errors.append("Cargo.lock is missing")
        return
    revs = set(re.findall(r"anomalyco/rune[^\"#]*#([0-9a-f]{40})", lock.read_text(encoding="utf-8")))
    if len(revs) != 1:
        errors.append(f"Cargo.lock has {len(revs)} anomalyco/rune revisions, expected 1: {sorted(revs)}")
    elif revs != {PINNED_REV}:
        errors.append(f"Cargo.lock pins anomalyco/rune at {revs.pop()}, expected {PINNED_REV}")


def main():
    errors = []
    check_manifests(errors)
    check_lock(errors)
    if errors:
        for e in errors:
            print(f"check_rune_pins: {e}", file=sys.stderr)
        return 1
    print(f"check_rune_pins: all anomalyco/rune dependencies and Cargo.lock use {PINNED_REV}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
