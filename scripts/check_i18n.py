#!/usr/bin/env python3
"""Validate Piluz i18n catalogs against en.json and non-test zui sources."""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
I18N_DIR = ROOT / "crates/zui/i18n/app"
ZUI_SRC = ROOT / "crates/zui/src"
IDENT_RE = re.compile(r"^\s*([A-Za-z_][A-Za-z0-9_]*)\s*(?:,|})")


def icu_vars(message: str) -> tuple[set[str], bool]:
    """Return top-level ICU variable names and whether braces balance."""
    vars_found: set[str] = set()
    depth = 0
    for i, ch in enumerate(message):
        if ch == "{":
            if depth == 0:
                m = IDENT_RE.match(message[i + 1 :])
                if m:
                    vars_found.add(m.group(1))
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth < 0:
                return vars_found, False
    return vars_found, depth == 0


def load_catalog(path: Path) -> dict[str, str] | None:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:
        print(f"error: {path.relative_to(ROOT)}: invalid JSON: {exc}", file=sys.stderr)
        return None
    if not isinstance(data, dict):
        print(f"error: {path.relative_to(ROOT)}: expected JSON object", file=sys.stderr)
        return None
    for k, v in data.items():
        if not isinstance(k, str) or not isinstance(v, str):
            print(
                f"error: {path.relative_to(ROOT)}: key {k!r} must map str -> str",
                file=sys.stderr,
            )
            return None
    return data


def main() -> int:
    errors: list[str] = []
    en_path = I18N_DIR / "en.json"
    en = load_catalog(en_path)
    if en is None:
        return 1

    en_keys = set(en.keys())
    en_vars: dict[str, set[str]] = {}
    for k, v in en.items():
        if not v.strip():
            errors.append(f"en.json: empty value for {k!r}")
        if " · " in v:
            errors.append(f"en.json: middle dot separator in {k!r}: {v!r}")
        if "''" in v:
            errors.append(f"en.json: doubled apostrophe in {k!r}: {v!r}")
        vars_set, balanced = icu_vars(v)
        if not balanced:
            errors.append(f"en.json: unbalanced braces in {k!r}: {v!r}")
        en_vars[k] = vars_set

    translated_count = 0
    fallback_count = 0
    for path in sorted(I18N_DIR.glob("*.json")):
        if path == en_path:
            continue
        data = load_catalog(path)
        if data is None:
            errors.append(f"{path.name}: failed to load")
            continue
        if not data:
            fallback_count += 1
            continue
        translated_count += 1
        keys = set(data.keys())
        missing = sorted(en_keys - keys)
        extra = sorted(keys - en_keys)
        if missing:
            errors.append(f"{path.name}: missing keys: {missing}")
        if extra:
            errors.append(f"{path.name}: extra keys: {extra}")
        for k in sorted(en_keys & keys):
            v = data[k]
            if not v.strip():
                errors.append(f"{path.name}: empty value for {k!r}")
            if " · " in v:
                errors.append(f"{path.name}: middle dot separator in {k!r}: {v!r}")
            if "''" in v:
                errors.append(f"{path.name}: doubled apostrophe in {k!r}: {v!r}")
            vars_set, balanced = icu_vars(v)
            if not balanced:
                errors.append(f"{path.name}: unbalanced braces in {k!r}: {v!r}")
            elif vars_set != en_vars[k]:
                errors.append(
                    f"{path.name}: placeholder mismatch in {k!r}: "
                    f"got {sorted(vars_set)}, expected {sorted(en_vars[k])}"
                )

    source_chunks: list[str] = []
    for rs in sorted(ZUI_SRC.glob("*.rs")):
        if rs.name == "tests.rs" or rs.name.endswith("_tests.rs"):
            continue
        source_chunks.append(rs.read_text(encoding="utf-8"))
    source_text = "\n".join(source_chunks)

    unused = sorted(k for k in en_keys if f'"{k}"' not in source_text)
    if unused:
        errors.append(f"unused keys in en.json (absent from non-test zui src): {unused}")

    if errors:
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        return 1

    print(
        f"check_i18n: {len(en_keys)} keys, {translated_count} translated catalogs, "
        f"{fallback_count} empty fallbacks, 0 errors"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
