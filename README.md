# Piluz

Piluz is a native desktop client for [Zulip](https://zulip.com), written in Rust with Anomaly's Rune UI framework. It does not use Electron. It runs on Linux (x86_64) and macOS (Apple silicon) and connects to servers with `zulip_feature_level >= 277` (Zulip 9.0 and later).

The CI and release workflows also build a portable ZIP for Windows x86_64. On 2026-12-25 that build ran in a Windows 11 virtual machine without the Visual C++ redistributable: the window opened and rendered, a second launch handed over to the first, `piluz://` links opened Piluz, and `--version` worked. Signing in to a live server, Credential Manager, attaching files, opening external links and notifications have not been tested on Windows yet. `piluz.exe` is not signed.

Each account has its own SQLite cache, so cached messages open without a network connection. API keys are stored in the operating system's keychain: the Secret Service on Linux, Keychain on macOS, and Credential Manager on Windows.

Piluz is an unofficial native desktop client for Zulip and is not affiliated with, endorsed by, or sponsored by Kandra Labs, Inc. Zulip is a trademark of Kandra Labs, Inc.

## Verify a release

Download Piluz only from this project's official GitHub Releases page. Put `SHA256SUMS.txt` in the same directory as the files you downloaded and check them:

```sh
sha256sum -c SHA256SUMS.txt        # Linux
shasum -a 256 -c SHA256SUMS.txt    # macOS
```

Add `--ignore-missing` if you did not download every file in the list.

On Windows, print the hash in PowerShell and compare it with the line for the ZIP in `SHA256SUMS.txt`. Upper and lower case do not matter:

```powershell
Get-FileHash -Algorithm SHA256 piluz-*.zip
```

On macOS, copy Piluz to Applications and check that Gatekeeper accepts its signature:

```sh
spctl --assess --type execute --verbose=2 /Applications/Piluz.app
```

## Install on Linux

Extract the `.tar.zst` archive into `~/.local`, replacing `<version>` with the version you downloaded:

```sh
mkdir -p ~/.local && tar --zstd --no-overwrite-dir -xf piluz-<version>-linux-x86_64.tar.zst -C ~/.local
```

This installs `~/.local/bin/piluz` with its desktop entry and icons, and puts `LICENSE` and `THIRD_PARTY_NOTICES.md` in `~/.local`. `--no-overwrite-dir` keeps the permissions of directories you already have. To upgrade, extract the newer archive the same way.

Piluz cannot update a copy in `~/.local` itself. For one that it can, extract the archive somewhere else and run the installer in it:

```sh
mkdir piluz && tar --zstd -xf piluz-<version>-linux-x86_64.tar.zst -C piluz
./piluz/bin/piluz --install-linux
```

This installs to `~/.local/lib/piluz` and links `~/.local/bin/piluz` to it. When a new release is out, the status bar of that copy offers "Install update". The menu entry it creates has no icon yet; add `--no-xdg` to leave it out. If `~/.local/bin/piluz` is an earlier copy, delete it first. `./piluz/bin/piluz --uninstall-linux` removes the install and keeps your data.

Piluz needs a Vulkan driver, a Secret Service provider such as GNOME Keyring, and the Wayland client and xkbcommon libraries. On Debian and Ubuntu:

```sh
sudo apt-get install libxkbcommon0 libwayland-client0 libxkbcommon-x11-0 mesa-vulkan-drivers
```

## Run on Windows

Extract `piluz-<version>-windows-x86_64.zip` to a directory you can write to and start `piluz.exe`. There is no installer. Windows SmartScreen can warn about it, because it is not signed. Piluz keeps its data in `%LOCALAPPDATA%\Piluz`.

`piluz.exe` prints nothing to the PowerShell prompt it was started from. To read its version, pipe the output: `.\piluz.exe --version | Out-String`.

Piluz writes its log and any panic message to stderr. To keep them, redirect stderr to a file in PowerShell 7. `PILUZ_LOG` sets the level (`error`, `warn`, `info`, `debug`, `trace` or `off`) and defaults to `info`:

```powershell
$env:PILUZ_LOG = 'debug'
.\piluz.exe 2> piluz.log
```

`2> piluz.log` also works in `cmd.exe`, where `set PILUZ_LOG=debug` sets the level. Windows PowerShell 5.1, the version that comes with Windows, wraps redirected stderr in `NativeCommandError` records and saves it as UTF-16LE. There, use `Start-Process`, which writes the log unchanged:

```powershell
$env:PILUZ_LOG = 'debug'
Start-Process .\piluz.exe -RedirectStandardError piluz.log
```

## Build from source

Building needs Rust 1.99.1, which `rust-toolchain.toml` selects under rustup, and a C compiler. On macOS, install the Xcode command line tools. On Linux, install the libraries listed above. On Windows, install the Visual Studio C++ build tools (the "Desktop development with C++" workload).

```sh
cargo run --release -p app
cargo run --release -p app -- --version
```

`--version` prints the version and the release channel, such as `piluz 0.1.0 (stable)`. `PILUZ_UPDATE_CHANNEL` sets the channel at build time: `stable` (the default), `beta`, `dev` or `local`.

`--snap` renders one frame to a PNG without opening a window, and `--scene` picks a built-in demo screen. Both are only available in debug builds, so run them without `--release`; a release build prints an error and exits with code 2. Set `PILUZ_DATA_DIR` to a temporary directory so the run does not read your accounts:

```sh
PILUZ_DATA_DIR="$(mktemp -d)" cargo run -p app -- --snap piluz.png --scene skeleton
```

Run the CI checks on your machine with:

```sh
./scripts/ci-local.sh
```

On Windows, package a release build with `scripts/package-windows.ps1`, which needs PowerShell 7. It writes the ZIP and `SHA256SUMS.txt` to `dist\windows`, and a `.tar.zst` when `zstd` is installed.

## Documentation

- [Roadmap](docs/roadmap.md)
- [Release checklist](docs/release-checklist.md)
- [Crate contracts](docs/contracts.md)
- [Gaps found in Rune](docs/rune-gaps.md)
- [Third-party notices](THIRD_PARTY_NOTICES.md)

Piluz is licensed under the [Apache License 2.0](LICENSE).
