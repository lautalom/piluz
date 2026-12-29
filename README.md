<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/readme-hero-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/media/readme-hero-light.svg">
  <img alt="Piluz" src="docs/media/readme-hero-dark.svg" width="100%">
</picture>

# Piluz

Piluz is a native desktop client for [Zulip](https://zulip.com), written in Rust with Anomaly's Rune UI framework. It does not use Electron. It runs on Linux (x86_64) and macOS (Apple silicon) and connects to servers with `zulip_feature_level >= 277` (Zulip 9.0 and later).

The CI and release workflows also build a portable ZIP for Windows x86_64. On 2026-12-25 that build ran in a Windows 11 virtual machine without the Visual C++ redistributable. Signing in to a live server, reopening with the API key from Credential Manager, opening an external link in the default browser, and posting a toast notification all worked, and so did single instance, `piluz://` links and `--version`. Attaching and uploading a file and clicking a live toast are untested on Windows. `piluz.exe` is not signed.

Each account has its own SQLite cache, so cached messages open without a network connection. API keys are stored in the operating system's keychain: the Secret Service on Linux, Keychain on macOS, and Credential Manager on Windows.

Piluz is an unofficial native desktop client for Zulip and is not affiliated with, endorsed by, or sponsored by Kandra Labs, Inc. Zulip is a trademark of Kandra Labs, Inc.

## Sign in

Enter your server URL. To sign in through your browser, select "Check server". Piluz asks the server which external sign-in methods it has configured and shows a button for each. A Zulip server can offer Google, GitHub, Microsoft (Azure AD), GitLab, Apple, SAML and OpenID Connect.

The browser returns to Piluz through a `zulip://` link. Piluz handles those links only after you select "Allow zulip:// links", and "Restore previous handler" gives them back to the app that had them, such as Zulip Desktop.

To sign in without the browser, enter your email address and your API key. The key is in Zulip's settings, under Account & privacy.

## Messages from AI agents

Claude Code, Codex, opencode, Antigravity and other programs that speak the [Model Context Protocol](https://modelcontextprotocol.io) can write messages for you in Piluz. The agent finds a Topic or a person and sends the message under your name, or leaves it there as a Draft for you to review, change and send.

Sign in to Piluz first, then add it to the agent. In Claude Code on macOS:

```sh
claude mcp add --scope user piluz -- /Applications/Piluz.app/Contents/MacOS/piluz --mcp
```

In Codex, add this to `~/.codex/config.toml`:

```toml
[mcp_servers.piluz]
command = "/Applications/Piluz.app/Contents/MacOS/piluz"
args = ["--mcp"]
```

In opencode, add this to `opencode.jsonc`. By default opencode runs these tools without asking you, so keep the rule that makes it ask before it sends:

```json
{
  "mcp": {
    "servers": {
      "piluz": {
        "type": "local",
        "command": ["/Applications/Piluz.app/Contents/MacOS/piluz", "--mcp"]
      }
    }
  },
  "permissions": [
    { "action": "piluz_send_message", "resource": "*", "effect": "ask" }
  ]
}
```

In Antigravity, add this to `~/.gemini/config/mcp_config.json`:

```json
{
  "mcpServers": {
    "piluz": {
      "command": "/Applications/Piluz.app/Contents/MacOS/piluz",
      "args": ["--mcp"]
    }
  }
}
```

On Linux and Windows, use the path of your `piluz` or `piluz.exe`. Other agents need the same command and argument. Then ask, for example, "draft a message to Ann in Zulip that the deploy is done", or "tell Ann in Zulip that the deploy is done".

Your agent decides whether to ask you before it sends, and Piluz does not ask again. The tools are `find_conversations`, `save_draft` and `send_message`, so you can allow the first two and still be asked about the last. An agent that may send without asking can be talked into it by a web page or an issue it reads. Piluz has to be running to send; if it is not, nothing is sent and the agent is told so.

A Draft shows up within a few seconds, with a notification that opens its Conversation, and stays under Drafts in the sidebar until you send or delete it. If Piluz is closed, it shows up at the next start. If the message field already has text, the new text goes below it.

The agent can see the names of your Organizations, Channels, Topics and people, and its provider may receive them. Piluz does not show it any messages or your API key. Piluz opens no network port for this: the agent starts `piluz --mcp` on your computer. Agents that only connect to a web address, such as ChatGPT in the browser, cannot use it.

## Verify a release

Download Piluz only from <https://github.com/lautalom/piluz/releases> or from the links on <https://piluz.app>. Put `SHA256SUMS.txt` in the same directory as the files you downloaded and check them:

```sh
sha256sum -c SHA256SUMS.txt        # Linux
shasum -a 256 -c SHA256SUMS.txt    # macOS
```

Add `--ignore-missing` if you did not download every file in the list.

On Windows, print the hash in PowerShell and compare it with the line for the ZIP in `SHA256SUMS.txt`. Upper and lower case do not matter:

```powershell
Get-FileHash -Algorithm SHA256 piluz-*.zip
```

On macOS, the release notes say how `Piluz.app` was signed. An ad-hoc signed build is not notarized with an Apple Developer ID, so Gatekeeper blocks the first launch. Check the download against `SHA256SUMS.txt`, copy Piluz to Applications and try to open it once. Then open System Settings -> Privacy & Security and click Open Anyway, or run:

```sh
xattr -dr com.apple.quarantine /Applications/Piluz.app
```

A build signed with a Developer ID needs neither. Check that Gatekeeper accepts its signature. This command rejects an ad-hoc signed build:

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

This installs to `~/.local/lib/piluz` and links `~/.local/bin/piluz` to it. When a new release is out, the status bar of that copy offers "Install update" once you are signed in. One click downloads it and restarts Piluz where you left off. Settings has "Check for updates" and how often Piluz checks by itself. In 0.1.0 the menu entry it creates has no icon. Add `--no-xdg` to leave the entry out. If `~/.local/bin/piluz` is an earlier copy, delete it first. `./piluz/bin/piluz --uninstall-linux` removes the install and keeps your data.

Piluz needs a Vulkan driver, a Secret Service provider such as GNOME Keyring, and the Wayland client and xkbcommon libraries. On Debian and Ubuntu:

```sh
sudo apt-get install libxkbcommon0 libwayland-client0 libxkbcommon-x11-0 mesa-vulkan-drivers
```

## Run on Windows

Extract `piluz-<version>-windows-x86_64.zip` to a directory you can write to and start `piluz.exe`. There is no installer. Windows SmartScreen can warn about it, because it is not signed. Piluz keeps its data in `%LOCALAPPDATA%\Piluz`.

`piluz.exe` prints nothing to the PowerShell prompt it was started from. To read the output of `--version` or `--help`, pipe it: `.\piluz.exe --version | Out-String`.

Piluz writes its log and any panic message to stderr. To keep them, redirect stderr to a file in PowerShell 7. `PILUZ_LOG` sets the level (`error`, `warn`, `info`, `debug`, `trace` or `off`) and defaults to `info`. The libraries Piluz uses log warnings and errors only, whatever the level:

```powershell
$env:PILUZ_LOG = 'debug'
.\piluz.exe 2> piluz.log
```

`2> piluz.log` also works in `cmd.exe`, where `set PILUZ_LOG=debug` sets the level. Windows PowerShell 5.1, the version that comes with Windows, wraps redirected stderr in `NativeCommandError` records and saves it as UTF-16LE. There, use `Start-Process`, which writes the log unchanged:

```powershell
$env:PILUZ_LOG = 'debug'
Start-Process .\piluz.exe -RedirectStandardError piluz.log
```

## Footprint

Measured on Linux x86_64 (Ryzen AI 9 HX 370, Radeon 890M): Piluz `5f672ce` (2026-12-27) next to the Zulip Desktop 5.14.3 baseline (2026-12-25, from the AUR package running on `electron45-bin` 45.8.2).

| | Piluz | Zulip Desktop 5.14.3 |
|---|---:|---:|
| Installed size | 37.46 MiB | 306.26 MiB (284.89 MiB without `chromedriver`) |
| Download | 14.58 MiB (`.tar.zst`) | 114.95 MiB (official AppImage) |
| Memory when connected (PSS) | 76.88 MiB | 384.96 MiB |
| Launch to window | 26.7 ms | 316.6 ms |
| Processes | 1 | 10 |

Memory, launch time and processes are from one run of each app, signed in to the same Docker Zulip `13.5-0` server with 210 messages (210 unread for Piluz, 194 for Zulip Desktop). Both ran in a headless Sway session with GPU rendering. Piluz opened on a Conversation with 18 messages and Zulip Desktop on its Inbox, so they did not have the same content on screen. The launch times are to the login window for Piluz, which had a new profile, and to the signed-in window for Zulip Desktop.

## Build from source

Building needs Rust 1.99.1, which `rust-toolchain.toml` selects under rustup, and a C compiler. On macOS, install the Xcode command line tools. On Linux, install the libraries listed above. On Windows, install the Visual Studio C++ build tools (the "Desktop development with C++" workload).

```sh
cargo run --release -p app
cargo run --release -p app -- --version
```

`--help` (`-h`) lists the command-line options and environment variables. `--version` (`-V`) prints the version and the release channel, such as `piluz 0.1.0 (stable)`. `PILUZ_UPDATE_CHANNEL` sets the channel at build time: `stable` (the default), `beta`, `dev` or `local`.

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

- [Changelog](CHANGELOG.md)
- [Roadmap](docs/roadmap.md)
- [Release checklist](docs/release-checklist.md)
- [Crate contracts](docs/contracts.md)
- [Gaps found in Rune](docs/rune-gaps.md)
- [Brand guidelines](docs/brand-guidelines.md)
- [Third-party notices](THIRD_PARTY_NOTICES.md)

## Feedback and issues

Report bugs in [Issues](https://github.com/lautalom/piluz/issues) and post feature ideas in [Discussions](https://github.com/lautalom/piluz/discussions). Code contributions are not accepted; do not open pull requests (see [CONTRIBUTING.md](CONTRIBUTING.md)).

Piluz is licensed under the [Apache License 2.0](LICENSE).
