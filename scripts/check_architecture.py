#!/usr/bin/env python3
"""Enforces internal module boundaries across zmodel, zsync, zui, and app.

Run via `scripts/ci-local.sh` and `.github/workflows/ci.yml`.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def strip_cfg_test_modules(source: str) -> str:
    """Returns `source` with top-level `#[cfg(test)] mod ... { ... }` blocks replaced by newlines."""
    lines = source.splitlines(keepends=True)
    out: list[str] = []
    i = 0
    n = len(lines)
    while i < n:
        stripped = lines[i].strip()
        if stripped == "#[cfg(test)]" and i + 1 < n and re.match(
            r"^\s*(pub(\([^)]*\))?\s+)?mod\s+\w+\s*\{", lines[i + 1]
        ):
            depth = 0
            started = False
            while i < n:
                line = lines[i]
                out.append("\n")
                # Count braces outside line comments (good enough for Rust mod blocks).
                code = line.split("//", 1)[0]
                for ch in code:
                    if ch == "{":
                        depth += 1
                        started = True
                    elif ch == "}":
                        depth -= 1
                i += 1
                if started and depth <= 0:
                    break
            continue
        out.append(lines[i])
        i += 1
    return "".join(out)


def extract_braced_item(source: str, header_re: str) -> str:
    match = re.search(header_re, source, re.MULTILINE)
    if not match:
        raise ValueError(f"missing expected declaration matching {header_re!r}")
    start = match.end() - 1  # opening '{'
    depth = 0
    for idx in range(start, len(source)):
        ch = source[idx]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return source[start + 1 : idx]
    raise ValueError(f"unterminated declaration matching {header_re!r}")


def strip_line_comments(text: str) -> str:
    return "\n".join(line.split("//", 1)[0] for line in text.splitlines())


def check_sans_io_controllers(errors: list[str]) -> None:
    forbidden = [
        r"\btokio::spawn\b",
        r"\btokio::task\b",
        r"\btokio::sync\b",
        r"\btokio::time\b",
        r"\bAppHost\b",
    ]
    for rel in ("crates/app/src/sso_controller.rs", "crates/app/src/update_controller.rs"):
        text = strip_line_comments(strip_cfg_test_modules((ROOT / rel).read_text(encoding="utf-8")))
        for pat in forbidden:
            if re.search(pat, text):
                errors.append(
                    f"{rel}: production code matched forbidden sans-IO pattern `{pat}` "
                    "(keep Tokio execution and AppHost wiring in crates/app/src/host/ship.rs)"
                )


def check_account_vault_boundary(errors: list[str]) -> None:
    forbidden = [
        (r"\bAccountIndex::", "crates/app/src/accounts.rs (AccountVault)"),
        (r"\bAccountStore::open\b", "crates/app/src/accounts.rs (AccountVault)"),
        (r"\bOutboxStore::new\b", "crates/app/src/accounts.rs (AccountVault)"),
        (r"\bremove_account_db\b", "crates/app/src/accounts.rs (AccountVault)"),
        (r"\b(store|load)_credentials\b", "crates/app/src/accounts.rs (AccountVault)"),
    ]
    host_files = [ROOT / "crates/app/src/host.rs", *sorted((ROOT / "crates/app/src/host").glob("*.rs"))]
    for path in host_files:
        rel = path.relative_to(ROOT)
        text = strip_line_comments(strip_cfg_test_modules(path.read_text(encoding="utf-8")))
        for pat, owner in forbidden:
            if re.search(pat, text):
                errors.append(
                    f"{rel}: direct account persistence call matching `{pat}` belongs in {owner}"
                )


def check_sidebar_persistence_boundary(errors: list[str]) -> None:
    rel = "crates/app/src/host.rs"
    text = strip_line_comments(strip_cfg_test_modules((ROOT / rel).read_text(encoding="utf-8")))
    sidebar_methods = [
        "queue_replace_channel_topics",
        "upsert_dm_meta",
        "upsert_user_topic_policy",
        "upsert_custom_emoji",
        "upsert_user",
        "remove_user",
        "upsert_channel",
        "remove_channel",
        "upsert_topic_meta",
    ]
    # Remove the single sanctioned `persist_sidebar_change` method body, then assert zero
    # remaining sidebar store calls anywhere else in production `host.rs`.
    persist_fn = re.search(r"^\s*fn\s+persist_sidebar_change\b[^{]*\{", text, re.MULTILINE)
    if not persist_fn:
        errors.append(f"{rel}: missing `fn persist_sidebar_change`")
        outside_persist = text
    else:
        body = extract_braced_item(text[persist_fn.start() :], r"^\s*fn\s+persist_sidebar_change\b[^{]*\{")
        end_idx = persist_fn.end() + len(body) + 1
        outside_persist = text[: persist_fn.start()] + text[end_idx:]

    for method in sidebar_methods:
        if re.search(rf"\.\s*{method}\s*\(", outside_persist):
            errors.append(
                f"{rel}: `{method}` called outside `persist_sidebar_change` "
                "(sidebar cache writes must go through Effect::PersistSidebarChange in zmodel::reduce)"
            )

    allowed_drain = {"drain_all_windows"}
    for name in re.findall(r"\bfn\s+(drain_\w+)", text):
        if name not in allowed_drain:
            errors.append(
                f"{rel}: found `fn {name}` helper in production code "
                "(view-to-host requests must go through zui::HostIntent and dispatch_deferred_intents)"
            )


def check_piluz_view_state(errors: list[str]) -> None:
    rel = "crates/zui/src/state.rs"
    text = (ROOT / rel).read_text(encoding="utf-8")
    body = strip_line_comments(extract_braced_item(text, r"^pub struct PiluzViewState\s*\{"))
    field_names = re.findall(r"^\s*(?:pub(?:\([^)]*\))?\s+)?([a-zA-Z_]\w*)\s*:", body, re.MULTILINE)

    allowed_pending = {
        "pending_intents",
        "pending_seen_messages",
        "pending_join",
        "pending_uploads",
    }
    for name in field_names:
        if name.startswith("pending_") and name not in allowed_pending:
            errors.append(
                f"{rel}: PiluzViewState field `{name}` looks like a view-to-host mailbox "
                "(add a zui::HostIntent variant instead)"
            )

    forbidden_modals = {
        "show_settings",
        "show_org_switcher",
        "show_shortcuts_help",
        "dm_picker",
        "channel_browser",
        "channel_menu",
        "message_menu",
        "forward",
        "update_frequency_menu",
    }
    for name in field_names:
        if name in forbidden_modals:
            errors.append(
                f"{rel}: PiluzViewState modal field `{name}` belongs in zui::ActiveOverlay"
            )


def count_enum_variants(enum_body: str) -> int:
    # Strip attributes and nested brace/paren payloads so only top-level variant heads remain.
    cleaned = strip_line_comments(enum_body)
    depth = 0
    top_chars: list[str] = []
    for ch in cleaned:
        if ch in "{([":
            depth += 1
        elif ch in "})]":
            depth = max(0, depth - 1)
        elif depth == 0:
            top_chars.append(ch)
    top = "".join(top_chars)
    top = re.sub(r"#\[[^\]]*\]", "", top)
    variants = [part.strip() for part in top.split(",") if part.strip()]
    return len(variants)


def check_sync_rpc_collapse(errors: list[str]) -> None:
    rel = "crates/zsync/src/lib.rs"
    text = (ROOT / rel).read_text(encoding="utf-8")
    cmd_variants = count_enum_variants(extract_braced_item(text, r"^pub enum SyncCommand\s*\{"))
    sig_variants = count_enum_variants(extract_braced_item(text, r"^pub enum SyncSignal\s*\{"))
    if cmd_variants > 8:
        errors.append(
            f"{rel}: SyncCommand has {cmd_variants} variants (cap: 8; add per-Account RPCs to zmodel::AccountRequest)"
        )
    if sig_variants > 11:
        errors.append(
            f"{rel}: SyncSignal has {sig_variants} variants (cap: 11; add per-Account RPCs to zmodel::AccountResponse)"
        )


def main() -> int:
    errors: list[str] = []
    check_sans_io_controllers(errors)
    check_account_vault_boundary(errors)
    check_sidebar_persistence_boundary(errors)
    check_piluz_view_state(errors)
    check_sync_rpc_collapse(errors)

    if errors:
        for err in errors:
            print(f"check_architecture: {err}", file=sys.stderr)
        return 1

    print("check_architecture: all module boundaries ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
