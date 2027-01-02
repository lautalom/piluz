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
- `python3 scripts/check_architecture.py`
- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo test --locked --workspace`
- `cargo test --locked -p app --test redaction`
- Dependency DAG checks (`zui` must not reach `reqwest`, `tokio`, `rusqlite`, `zsync`, or `zstore`; `zapi` must not reach `rune*` or `rusqlite`; `zmodel` must not reach `reqwest`, `tokio`, `rusqlite`, `rune*`, `zplatform`, `zstore`, or `zsync`)
- Headless `--snap` checks with `--features scenes`

`scripts/ci-local.sh` auto-enables `RUSTC_WRAPPER=sccache` when `sccache` is on `PATH` and `RUSTC_WRAPPER` is unset, respects `CARGO_BUILD_JOBS` if set (use e.g. `CARGO_BUILD_JOBS=4` when running concurrent worktrees), and serializes heavy Cargo steps across worktrees with `flock` on `${XDG_CACHE_HOME:-$HOME/.cache}/piluz-ci-local.lock` when `flock` is available (set `PILUZ_CI_NO_LOCK=1` to bypass).

CI also builds and packages releases and runs on Linux, macOS and Windows, which the script does not. CI runs the tests in two shards. The `zui` shard is one `cargo test --locked -p zui` process, so its tests share the system fonts Rune loads once per process. The other shard runs everything else, except `self_update`, with `cargo nextest` and the overrides in `.config/nextest.toml`, in two slices on Linux and Windows. The script uses `cargo test` for all of it.

Clippy, the tests and `nightly.yml` set up through `.github/actions/setup-test-build`, so they share one Cargo cache per system. Keep it that way: a job with its own Cargo cache pushes others over GitHub's 10 GB limit. The `release` job builds without LTO. `release-cache` runs on `main` and does the build with thin LTO, which fills the cache `release.yml` restores, only when that cache is missing. An error that only LTO causes therefore shows up there, after the merge, or in `release.yml`.

Pull requests run Linux only, unless `scope` in `ci.yml` finds platform-specific code or packaging changes, or the pull request has the `ci:all-os` label when it is opened, reopened or pushed to. Pushes to `main` run all three systems. When you add a platform `cfg` to a file, add its path to `platform_path` in that job.

Pull requests test only the crates they change and the crates that depend on those, directly or not. `scope` works this out from its `workspace_graph`. A changed file outside the crates, `tests/`, `docs/`, `site/` and the top-level `*.md` files runs every test, and so does a push to `main`. When you add a crate, a dependency between workspace crates, or a test outside its crate's directory, update `workspace_graph`; `scripts/check_ci_scope.py` fails until it matches `cargo metadata`.

## Tests that fail now and then

`nightly.yml` runs two things that pull requests do not: `scripts/stress-tests.sh`, which runs the tests 10 times with 8 of them per CPU (requires `cargo-nextest`), and the Docker tests against a real Zulip server (`scripts/*-docker-demo.sh`). It also runs on pull requests that change those files.

- When a test fails in CI, do not only run it again. Read the assertion, make it fail with `scripts/stress-tests.sh -p <crate> <test name>`, and say whether the app or the test is wrong before you merge, tag or release.
- Do not assert that something took less than a fixed time, unless that time is what the test is about. Assert what happened instead. A deadline that only stops a hang is fine; make it 30 s or more.
- Do not expect to see a state that another thread or process only passes through. Assert something that stays true.
- After you change a test, break the code it guards and check that the test fails. Then run it with `scripts/stress-tests.sh`.
- When you change what happens after a send, an upload, a new Topic or a sign-in, run the Docker tests. Their steps depend on it.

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

## Module boundaries

Enforced by `scripts/check_architecture.py`; read `docs/contracts.md` before changing crate interfaces or on-disk formats.

- User preferences belong in `zmodel::UserPreferences` (keep `settings.json` flat via `RawAppSettings` in `zstore`); cross-window UI state belongs in `zui::SharedWindowState`.
- View-to-host requests belong in `zui::HostIntent` (dispatched in `AppHost::dispatch_deferred_intents`); view-to-`main.rs` frame commands belong in `zui::FrameCommands`.
- Modal dialogs, popovers, and menus belong in `zui::ActiveOverlay`.
- View image storage and eviction belong in `zui::ViewMediaStore`; disk caches, decode workers, and Organization logos belong in `app::media::MediaPipeline`.
- Sidebar cache mutations belong in `Effect::PersistSidebarChange` emitted by `zmodel::reduce`.
- Per-Account Zulip RPCs belong in `zmodel::AccountRequest` and `zmodel::AccountResponse` (routed through `SyncCommand::Request` and `SyncSignal::Response`).
- Account index, keychain, per-Account stores, removals, and supervisors belong in `app::accounts::AccountVault`; sign-in and re-auth model transitions belong in `ModelInput::AccountSignedIn`.
- Browser SSO / `zulip://` and updater state transitions belong in sans-IO `app::sso_controller::SsoController` and `app::update_controller::UpdateController` (Tokio execution stays in `app::host::ship`).
- Public fields of `zmodel::UserPreferences` and variants of `zui::SettingsChange`, `zmodel::UiAction`, and `zmodel::AccountRequest` must be mentioned in `docs/contracts.md`.
- Production Rust code (`crates/*/src/**/*.rs`, excluding `#[cfg(test)]` modules and `*_tests.rs`/`tests.rs`) must not add new `#[allow(dead_code)]`, `#[expect(dead_code)]`, `#[allow(unused)]`, or `#[expect(unused)]` attributes.

## Other repo constraints

- Demo scenes and `--snap` / `--scene` require `--features scenes`.
- All Rune crates must use the exact git URL and rev pinned in `Cargo.toml` (`scripts/check_rune_pins.py`).
- Never set `opt-level = 1` in Cargo profiles (see the comment in `Cargo.toml` about rustc 1.99.1 on aarch64).
- Local schema and config changes must remain rollback-safe for the previous release (see `docs/contracts.md`).
- Bump release versions with `scripts/release-bump.sh <patch|minor|major|X.Y.Z>` after writing notes under `## [Unreleased]` in `CHANGELOG.md`.
