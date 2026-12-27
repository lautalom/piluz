# Piluz agent notes

Run `scripts/ci-local.sh` before pushing. It runs the same checks as `.github/workflows/ci.yml`:

- `python3 scripts/check_rune_pins.py`
- `python3 scripts/check_i18n.py`
- `python3 scripts/check_site.py`
- `bash -n scripts/*.sh`
- `cargo metadata --locked --format-version 1 >/dev/null`
- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo test --locked --workspace`
- `cargo test --locked -p app --test redaction`
- Dependency DAG checks (`zui` must not reach `reqwest`, `tokio`, `rusqlite`, `zsync`, or `zstore`; `zapi` must not reach `rune*` or `rusqlite`)
- Headless `--snap` checks with `--features scenes`

## Lint rules that break CI

`Cargo.toml` sets these workspace lints, and CI runs `clippy` with `--all-targets -- -D warnings`:

- `unsafe_code = "forbid"`
- `unsafe_op_in_unsafe_fn = "deny"`
- `unused_must_use = "deny"`
- `await_holding_lock = "deny"`
- `dbg_macro = "deny"`
- `unwrap_used = "warn"` (fails CI)
- `expect_used = "warn"` (fails CI)

Do not use `.unwrap()` or `.expect()` in library, binary, or test code. Use `?`, `if let`, `let ... else`, or `match` (for tests, returning `Result` is preferred).

## Other repo constraints

- Demo scenes and `--snap` / `--scene` require `--features scenes`.
- All Rune crates must use the exact git URL and rev pinned in `Cargo.toml` (`scripts/check_rune_pins.py`).
- Never set `opt-level = 1` in Cargo profiles (see the comment in `Cargo.toml` about rustc 1.99.1 on aarch64).
- Local schema and config changes must remain rollback-safe for the previous release (see `docs/contracts.md`).
