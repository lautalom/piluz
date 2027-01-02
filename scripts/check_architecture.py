#!/usr/bin/env python3
"""Enforces internal module boundaries across zmodel, zsync, zui, and app.

Run via `scripts/ci-local.sh` and `.github/workflows/ci.yml`.
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Justified pre-existing `#[allow(dead_code)]` occurrences in production code:
# rel_path -> (exact_count, reason)
ALLOWED_DEAD_CODE: dict[str, tuple[int, str]] = {
    "crates/zapi/src/error.rs": (
        1,
        "safe_server_message is only called when the `client` feature is enabled",
    ),
    "crates/zui/src/brand.rs": (
        1,
        "PILUZ_TRAY_MARK brand asset is kept for tray/menu bar use and tested in unit tests",
    ),
    "crates/zui/src/i18n.rs": (
        1,
        "generated module includes build-time rune_i18n::codegen output",
    ),
}

DEAD_CODE_ATTR_RE = re.compile(
    r"#!?\[[^\]]*\b(?:allow|expect)\s*\([^)]*\b(?:dead_code|unused)\b[^)]*\)[^\]]*\]",
    re.DOTALL,
)

CFG_TEST_ATTR_RE = re.compile(
    r"#\[\s*cfg\s*\(\s*(?:test|all\s*\(\s*test\b[^)]*\))\s*\)\s*\]"
)
INLINE_MOD_OPEN_RE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
EXTERNAL_MOD_DECL_RE = re.compile(
    r"#\[\s*cfg\s*\(\s*(?:test|all\s*\(\s*test\b[^)]*\))\s*\)\s*\]"
    r"(?:\s*#\[[^\]]*\])*\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;"
)


def mask_rust_comments_and_strings(source: str, *, mask_strings: bool = True) -> str:
    """Replaces Rust comments (and optionally string literals) with spaces, preserving newlines."""
    out: list[str] = []
    i = 0
    n = len(source)

    def emit_masked(start: int, end: int) -> None:
        for ch in source[start:end]:
            out.append("\n" if ch == "\n" else " ")

    while i < n:
        ch = source[i]

        # Line comment (`//`, `///`, `//!`).
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            end = source.find("\n", i)
            if end == -1:
                end = n
            emit_masked(i, end)
            i = end
            continue

        # Block comment (`/* ... */`), supporting Rust's nested block comments.
        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            depth = 1
            j = i + 2
            while j < n and depth > 0:
                if source[j] == "/" and j + 1 < n and source[j + 1] == "*":
                    depth += 1
                    j += 2
                elif source[j] == "*" and j + 1 < n and source[j + 1] == "/":
                    depth -= 1
                    j += 2
                else:
                    j += 1
            emit_masked(i, j)
            i = j
            continue

        # Raw string literal: `r#*"..."#*`, `br#*"..."#*`, or `cr#*"..."#*`.
        raw_prefix = 0
        if ch == "r":
            raw_prefix = 1
        elif ch in ("b", "c") and i + 1 < n and source[i + 1] == "r":
            raw_prefix = 2
        if raw_prefix:
            j = i + raw_prefix
            hashes = 0
            while j < n and source[j] == "#":
                hashes += 1
                j += 1
            if j < n and source[j] == '"':
                j += 1
                closing = '"' + ("#" * hashes)
                end = source.find(closing, j)
                end = n if end == -1 else end + len(closing)
                if mask_strings:
                    emit_masked(i, end)
                else:
                    out.append(source[i:end])
                i = end
                continue

        # Normal/byte/C string literal: `"..."`, `b"..."`, `c"..."`.
        str_prefix = 1 if ch == '"' else (2 if ch in ("b", "c") and i + 1 < n and source[i + 1] == '"' else 0)
        if str_prefix:
            j = i + str_prefix
            while j < n:
                if source[j] == "\\":
                    j += 2
                elif source[j] == '"':
                    j += 1
                    break
                else:
                    j += 1
            if mask_strings:
                emit_masked(i, j)
            else:
                out.append(source[i:j])
            i = j
            continue

        # Char literal (`'x'`, `'\''`, `'\n'`, `'\x7f'`, `'\u{1234}'`) so `'"'` or `'{'` does not confuse lexing.
        if ch == "'" and i + 1 < n:
            if source[i + 1] == "\\":
                end_q = source.find("'", i + 3)
                if end_q != -1 and end_q - i <= 12 and "\n" not in source[i:end_q]:
                    out.append(" " * (end_q + 1 - i) if mask_strings else source[i : end_q + 1])
                    i = end_q + 1
                    continue
            elif i + 2 < n and source[i + 2] == "'" and source[i + 1] != "\n":
                out.append("   " if mask_strings else source[i : i + 3])
                i += 3
                continue

        out.append(ch)
        i += 1

    return "".join(out)


def strip_cfg_test_modules(source: str) -> str:
    """Returns `source` with top-level `#[cfg(test)] mod ... { ... }` blocks replaced by newlines."""
    lines = source.splitlines(keepends=True)
    masked_lines = mask_rust_comments_and_strings(source, mask_strings=True).splitlines(keepends=True)
    out: list[str] = []
    i = 0
    n = len(lines)
    while i < n:
        masked_line = masked_lines[i]
        cfg_match = CFG_TEST_ATTR_RE.search(masked_line)
        is_cfg_test_mod = False
        if cfg_match:
            after_cfg = masked_line[cfg_match.end() :]
            if INLINE_MOD_OPEN_RE.match(after_cfg):
                is_cfg_test_mod = True
            elif not after_cfg.strip():
                j = i + 1
                while j < n:
                    candidate = masked_lines[j].strip()
                    if not candidate or candidate.startswith("#["):
                        j += 1
                        continue
                    if INLINE_MOD_OPEN_RE.match(masked_lines[j]):
                        is_cfg_test_mod = True
                    break

        if is_cfg_test_mod:
            depth = 0
            started = False
            while i < n:
                out.append("\n")
                for ch in masked_lines[i]:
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


def collect_cfg_test_module_files(src_files: list[Path]) -> set[Path]:
    """Finds files declared via `#[cfg(test)] mod <name>;` so test-only files are skipped."""
    test_files: set[Path] = set()
    for path in src_files:
        masked = mask_rust_comments_and_strings(path.read_text(encoding="utf-8"), mask_strings=True)
        for m in EXTERNAL_MOD_DECL_RE.finditer(masked):
            mod_name = m.group(1)
            base_dir = path.parent if path.name in ("lib.rs", "mod.rs", "main.rs") else path.parent / path.stem
            for candidate in (base_dir / f"{mod_name}.rs", base_dir / mod_name / "mod.rs"):
                if candidate.is_file():
                    test_files.add(candidate.resolve())
    return test_files


def extract_braced_item(source: str, header_re: str) -> str:
    masked = mask_rust_comments_and_strings(source, mask_strings=True)
    match = re.search(header_re, masked, re.MULTILINE)
    if not match:
        raise ValueError(f"missing expected declaration matching {header_re!r}")
    start = match.end() - 1  # opening '{'
    depth = 0
    for idx in range(start, len(masked)):
        ch = masked[idx]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return source[start + 1 : idx]
    raise ValueError(f"unterminated declaration matching {header_re!r}")


def strip_rust_attributes(text: str) -> str:
    """Removes `#![...]` and `#[...]` attributes from comment/string-masked Rust source."""
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        if text[i] == "#":
            j = i + 1
            if j < n and text[j] == "!":
                j += 1
            while j < n and text[j].isspace():
                j += 1
            if j < n and text[j] == "[":
                depth = 1
                j += 1
                while j < n and depth > 0:
                    if text[j] == "[":
                        depth += 1
                    elif text[j] == "]":
                        depth -= 1
                    j += 1
                i = j
                continue
        out.append(text[i])
        i += 1
    return "".join(out)


def split_top_level_commas(body: str) -> list[str]:
    """Splits a comment/string-masked struct or enum body on top-level commas."""
    masked = strip_rust_attributes(mask_rust_comments_and_strings(body, mask_strings=True))
    depth = 0
    top_chars: list[str] = []
    for ch in masked:
        if ch in "{([":
            depth += 1
        elif ch in "})]":
            depth = max(0, depth - 1)
        elif depth == 0:
            top_chars.append(ch)
    return [part.strip() for part in "".join(top_chars).split(",") if part.strip()]


def parse_struct_pub_fields(source: str, struct_name: str) -> list[str]:
    body = extract_braced_item(source, rf"^pub struct {struct_name}\s*\{{")
    fields: list[str] = []
    for part in split_top_level_commas(body):
        m = re.match(r"^pub\s+(?:r#)?([a-zA-Z_]\w*)\s*:", part)
        if m:
            fields.append(m.group(1))
    return fields


def parse_enum_variants(source: str, enum_name: str) -> list[str]:
    body = extract_braced_item(source, rf"^pub enum {enum_name}\s*\{{")
    variants: list[str] = []
    for part in split_top_level_commas(body):
        m = re.match(r"^(?:r#)?([a-zA-Z_]\w*)\b", part)
        if m:
            variants.append(m.group(1))
    return variants


def check_sans_io_controllers(errors: list[str]) -> None:
    forbidden = [
        r"\btokio::spawn\b",
        r"\btokio::task\b",
        r"\btokio::sync\b",
        r"\btokio::time\b",
        r"\bAppHost\b",
    ]
    for rel in ("crates/app/src/sso_controller.rs", "crates/app/src/update_controller.rs"):
        text = mask_rust_comments_and_strings(
            strip_cfg_test_modules((ROOT / rel).read_text(encoding="utf-8")),
            mask_strings=False,
        )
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
        text = mask_rust_comments_and_strings(
            strip_cfg_test_modules(path.read_text(encoding="utf-8")),
            mask_strings=False,
        )
        for pat, owner in forbidden:
            if re.search(pat, text):
                errors.append(
                    f"{rel}: direct account persistence call matching `{pat}` belongs in {owner}"
                )


def check_sidebar_persistence_boundary(errors: list[str]) -> None:
    rel = "crates/app/src/host.rs"
    text = mask_rust_comments_and_strings(
        strip_cfg_test_modules((ROOT / rel).read_text(encoding="utf-8")),
        mask_strings=False,
    )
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
    body = mask_rust_comments_and_strings(
        extract_braced_item(text, r"^pub struct PiluzViewState\s*\{"),
        mask_strings=True,
    )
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
    return len(split_top_level_commas(enum_body))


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


def find_missing_contract_items(
    contracts: str,
    type_name: str,
    names: list[str],
    *,
    use_enum_block: bool = False,
) -> list[str]:
    if use_enum_block:
        match = re.search(rf"\bpub enum {type_name}\s*\{{", contracts)
        if not match:
            raise ValueError(f"missing expected declaration `pub enum {type_name} {{ ... }}`")
        start = match.end() - 1
        depth = 0
        block: str | None = None
        for idx in range(start, len(contracts)):
            ch = contracts[idx]
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    block = contracts[start + 1 : idx]
                    break
        if block is None:
            raise ValueError(f"unterminated declaration `pub enum {type_name} {{ ... }}`")
        doc_variants: set[str] = set()
        for part in split_top_level_commas(block):
            m = re.match(r"^(?:r#)?([a-zA-Z_]\w*)\b", part)
            if m:
                doc_variants.add(m.group(1))
        return [name for name in names if name not in doc_variants]

    missing: list[str] = []
    for name in names:
        pat = rf"`[^`\n]*\b{re.escape(name)}\b[^`\n]*`|\b{re.escape(type_name)}::{re.escape(name)}\b"
        if not re.search(pat, contracts):
            missing.append(name)
    return missing


def check_contract_coverage(errors: list[str], contracts_text: str | None = None) -> None:
    contracts = contracts_text if contracts_text is not None else (ROOT / "docs/contracts.md").read_text(encoding="utf-8")
    targets = [
        ("UserPreferences", "crates/zmodel/src/prefs.rs", "public field(s)", parse_struct_pub_fields, False),
        ("SettingsChange", "crates/zui/src/settings.rs", "variant(s)", parse_enum_variants, True),
        ("UiAction", "crates/zmodel/src/reduce.rs", "variant(s)", parse_enum_variants, False),
        ("AccountRequest", "crates/zmodel/src/rpc.rs", "variant(s)", parse_enum_variants, False),
    ]
    for type_name, rel, kind, parser, use_enum_block in targets:
        source = (ROOT / rel).read_text(encoding="utf-8")
        try:
            names = parser(source, type_name)
        except ValueError as exc:
            errors.append(f"{rel}: failed to parse `{type_name}`: {exc}")
            continue
        if not names:
            errors.append(f"{rel}: failed to parse any {kind} from `{type_name}`")
            continue
        try:
            missing = find_missing_contract_items(contracts, type_name, names, use_enum_block=use_enum_block)
        except ValueError as exc:
            errors.append(f"docs/contracts.md: failed to inspect `{type_name}` contract: {exc}")
            continue
        if missing:
            listed = ", ".join(f"`{name}`" for name in missing)
            errors.append(
                f"{rel}: {type_name} {kind} {listed} missing from docs/contracts.md "
                "(document new contract items in docs/contracts.md)"
            )


def check_no_dead_code_allow(
    errors: list[str],
    *,
    src_files: list[Path] | None = None,
    root: Path = ROOT,
    allowlist: dict[str, tuple[int, str]] = ALLOWED_DEAD_CODE,
) -> None:
    files = src_files if src_files is not None else sorted((root / "crates").glob("*/src/**/*.rs"))
    cfg_test_files = collect_cfg_test_module_files(files)
    seen_counts: dict[str, int] = {}

    for path in files:
        if path.name == "tests.rs" or path.name.endswith("_tests.rs") or path.resolve() in cfg_test_files:
            continue
        rel = path.relative_to(root).as_posix()
        prod = strip_cfg_test_modules(path.read_text(encoding="utf-8"))
        masked = mask_rust_comments_and_strings(prod, mask_strings=True)
        matches = list(DEAD_CODE_ATTR_RE.finditer(masked))
        seen_counts[rel] = len(matches)
        if not matches:
            continue
        allowed_entry = allowlist.get(rel)
        expected = allowed_entry[0] if allowed_entry else 0
        if len(matches) != expected:
            line_nums = ", ".join(str(masked[: m.start()].count("\n") + 1) for m in matches)
            errors.append(
                f"{rel}: found {len(matches)} `#[allow/expect(dead_code/unused)]` attribute(s) in production code "
                f"(line(s): {line_nums}; expected: {expected}). Remove dead code instead, or "
                "update ALLOWED_DEAD_CODE in scripts/check_architecture.py"
            )

    for rel, (expected, _reason) in allowlist.items():
        actual = seen_counts.get(rel, 0)
        if actual == 0 or (rel not in seen_counts and expected > 0):
            errors.append(
                f"{rel}: stale ALLOWED_DEAD_CODE entry (expected {expected}, found {actual}); "
                "remove it from ALLOWED_DEAD_CODE in scripts/check_architecture.py"
            )


def main() -> int:
    errors: list[str] = []
    check_sans_io_controllers(errors)
    check_account_vault_boundary(errors)
    check_sidebar_persistence_boundary(errors)
    check_piluz_view_state(errors)
    check_sync_rpc_collapse(errors)
    check_contract_coverage(errors)
    check_no_dead_code_allow(errors)

    if errors:
        for err in errors:
            print(f"check_architecture: {err}", file=sys.stderr)
        return 1

    print("check_architecture: all module boundaries ok")
    return 0


class CheckArchitectureTests(unittest.TestCase):
    def test_b1_cfg_test_in_block_comment_or_raw_string_does_not_drop_rest_of_file(self) -> None:
        src = (
            "/*\n#[cfg(test)]\nmod t {\n*/\n"
            "let _s = r#\"\n#[cfg(test)]\nmod raw {\n\"#;\n"
            "#[allow(dead_code)]\nfn real_fn() {}\n"
        )
        prod = strip_cfg_test_modules(src)
        masked = mask_rust_comments_and_strings(prod, mask_strings=True)
        matches = list(DEAD_CODE_ATTR_RE.finditer(masked))
        self.assertEqual(len(matches), 1)

    def test_b6_cfg_test_with_intervening_attr_or_inline_mod(self) -> None:
        src = (
            "#[cfg(test)]\n"
            "#[allow(dead_code)]\n"
            "mod tests {\n"
            "    fn helper() {}\n"
            "}\n"
            "#[cfg(all(test, unix))] mod unix_tests { fn u() {} }\n"
            "fn prod_fn() {}\n"
        )
        prod = strip_cfg_test_modules(src)
        masked = mask_rust_comments_and_strings(prod, mask_strings=True)
        self.assertEqual(list(DEAD_CODE_ATTR_RE.finditer(masked)), [])
        self.assertIn("fn prod_fn()", prod)

    def test_b2_escaped_single_quote_char_literal(self) -> None:
        src = (
            r"let a = ['\'', '{'];" + "\n"
            + r"let b = matches!(c, '\'' | " + "'" + r'"' + "'" + ");\n"
            + r"let c = b'\'';" + "\n"
            + "#[allow(dead_code)]\nfn f() {}\n"
        )
        masked = mask_rust_comments_and_strings(src, mask_strings=True)
        matches = list(DEAD_CODE_ATTR_RE.finditer(masked))
        self.assertEqual(len(matches), 1)
        self.assertNotIn("{", masked.splitlines()[0])

    def test_b4_contract_coverage_rejects_bare_prose_and_checks_settings_block(self) -> None:
        contracts = (
            "We mention background and Search in prose.\n"
            "`pub enum SettingsChange { Existing(bool) }`\n"
            "`notifications_muted`\n"
            "UiAction::SelectAccount\n"
        )
        self.assertEqual(
            find_missing_contract_items(contracts, "SettingsChange", ["Existing", "Search"], use_enum_block=True),
            ["Search"],
        )
        self.assertEqual(
            find_missing_contract_items(contracts, "UserPreferences", ["notifications_muted", "background"]),
            ["background"],
        )
        self.assertEqual(
            find_missing_contract_items(contracts, "UiAction", ["SelectAccount", "Search"]),
            ["Search"],
        )

    def test_b5_expect_and_unused_caught_and_b7_stale_allowlist_caught(self) -> None:
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_dir = root / "crates" / "demo" / "src"
            src_dir.mkdir(parents=True)
            f1 = src_dir / "a.rs"
            f1.write_text("#[expect(dead_code)]\nfn a() {}\n#![allow(unused)]\n", encoding="utf-8")
            f2 = src_dir / "b.rs"
            f2.write_text("fn b() {}\n", encoding="utf-8")
            errors: list[str] = []
            check_no_dead_code_allow(
                errors,
                src_files=[f1, f2],
                root=root,
                allowlist={"crates/demo/src/b.rs": (1, "stale")},
            )
            self.assertTrue(any("a.rs" in e and "2" in e for e in errors), errors)
            self.assertTrue(any("b.rs" in e and "stale" in e for e in errors), errors)

    def test_raw_identifier_struct_field(self) -> None:
        src = "pub struct Demo {\n    pub r#type: String,\n    pub ok: bool,\n}\n"
        self.assertEqual(parse_struct_pub_fields(src, "Demo"), ["type", "ok"])


if __name__ == "__main__":
    raise SystemExit(main())
