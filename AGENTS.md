# Piluz agent notes

Run `scripts/ci-local.sh` before pushing. It runs these checks from `.github/workflows/ci.yml` on this machine:

- `python3 scripts/check_rune_pins.py`
- `python3 scripts/check_i18n.py`
- `python3 scripts/check_site.py`
- `bash -n scripts/*.sh`
- YAML parse of `.github/workflows/*.yml` (skipped with a message without PyYAML)
- `appstreamcli validate --no-net` on the Linux metainfo (skipped with a message without `appstreamcli`)
- `cargo metadata --locked --format-version 1 >/dev/null`
- `python3 scripts/check_ci_scope.py`
- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo test --locked --workspace`
- `cargo test --locked -p app --test redaction`
- Dependency DAG checks (`zui` must not reach `reqwest`, `tokio`, `rusqlite`, `zsync`, or `zstore`; `zapi` must not reach `rune*` or `rusqlite`)
- Headless `--snap` checks with `--features scenes`

CI also builds and packages releases and runs on Linux, macOS and Windows, which the script does not. CI runs the tests in two shards. The `zui` shard is one `cargo test --locked -p zui` process, so its tests share the system fonts Rune loads once per process. The other shard runs everything else, except `self_update`, with `cargo nextest` and the overrides in `.config/nextest.toml`, in two slices on Linux and Windows. The script uses `cargo test` for all of it.

Pull requests run Linux only, unless `scope` in `ci.yml` finds platform-specific code or packaging changes, or the pull request has the `ci:all-os` label when it is opened, reopened or pushed to. Pushes to `main` run all three systems. When you add a platform `cfg` to a file, add its path to `platform_path` in that job.

Pull requests test only the crates they change and the crates that depend on those, directly or not. `scope` works this out from its `workspace_graph`. A changed file outside the crates, `tests/`, `docs/`, `site/` and the top-level `*.md` files runs every test, and so does a push to `main`. When you add a crate, a dependency between workspace crates, or a test outside its crate's directory, update `workspace_graph`; `scripts/check_ci_scope.py` fails until it matches `cargo metadata`.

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
