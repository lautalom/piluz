#!/usr/bin/env python3
"""Validate static landing-page files, asset links, and JavaScript syntax."""

from __future__ import annotations

import shutil
import subprocess
import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parent.parent
SITE_DIR = ROOT / "site"
REQUIRED_FILES = [
    "index.html",
    "styles.css",
    "site.js",
    "_headers",
    "_redirects",
]


class AssetRefParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.refs: list[tuple[str, str]] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        for name, value in attrs:
            if not value:
                continue
            if name in ("src", "poster"):
                self.refs.append((f"<{tag} {name}>", value))
            elif name == "href":
                self.refs.append((f"<{tag} href>", value))


def is_external_or_special(url: str) -> bool:
    return url.startswith(("http://", "https://", "mailto:", "#", "/"))


def main() -> int:
    errors: list[str] = []

    for rel in REQUIRED_FILES:
        path = SITE_DIR / rel
        if not path.is_file():
            errors.append(f"missing required file: site/{rel}")
        elif path.stat().st_size == 0:
            errors.append(f"empty required file: site/{rel}")

    index_path = SITE_DIR / "index.html"
    if not index_path.is_file():
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        return 1

    parser = AssetRefParser()
    parser.feed(index_path.read_text(encoding="utf-8"))

    checked = 0
    for source, raw_url in parser.refs:
        if is_external_or_special(raw_url):
            continue
        rel = urlsplit(raw_url).path
        if not rel:
            continue
        target = (SITE_DIR / rel).resolve()
        checked += 1
        try:
            target.relative_to(SITE_DIR.resolve())
        except ValueError:
            errors.append(f"{source} escapes site/: {raw_url}")
            continue
        if not target.is_file():
            errors.append(f"{source} points to missing file: {raw_url}")
        elif target.stat().st_size == 0:
            errors.append(f"{source} points to empty file: {raw_url}")

    js_path = SITE_DIR / "site.js"
    node = shutil.which("node")
    js_checked = False
    if node and js_path.is_file():
        proc = subprocess.run([node, "--check", str(js_path)], capture_output=True, text=True)
        js_checked = True
        if proc.returncode != 0:
            errors.append(f"node --check site/site.js failed:\n{proc.stderr.strip()}")

    if errors:
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        return 1

    js_note = "node --check ok" if js_checked else "node not found (js syntax skipped)"
    print(f"check_site: {len(REQUIRED_FILES)} required files, {checked} local refs, {js_note}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
