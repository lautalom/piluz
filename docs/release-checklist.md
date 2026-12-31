# Release checklist

Piluz is an unofficial native desktop client for Zulip and is not affiliated with Kandra Labs, Inc. Work through this list before publishing the draft release that `.github/workflows/release.yml` creates.

## Before the first public release

- [x] Send the courtesy notice to `support@zulip.com` (ADR 0006) and record the date and any reply. (Notice sent 2026-12-25, reply received 2026-12-25: Emily pointed to Zulip's Apache-2.0 license, said they cannot offer legal advice, and welcomed unofficial apps in the Zulip Development Community.)
- [x] Ask Kandra Labs about the compatibility phrase (`docs/roadmap.md`, M5). (2026-12-25: Emily's reply says they cannot offer legal advice and points to the Apache-2.0 license. Piluz keeps the non-affiliation phrase from ADR 0006.)
- [x] Confirm that the repository and artifacts contain no Zulip logo or wordmark (2026-12-25). `packaging/`, `crates/` and `README.md` have no such file. The only images in `packaging/` are Piluz's own icons, a letter P. Repeat if an image is added.

## Version and checks

- [x] Set `version` under `[workspace.package]` in `Cargo.toml` to the release version (`0.1.0`, 2026-12-26). Use `scripts/release-bump.sh <patch|minor|major|X.Y.Z>` after adding notes under `## [Unreleased]` in `CHANGELOG.md` so `Cargo.toml`, `Cargo.lock`, and `CHANGELOG.md` update together. The release job fails if `Cargo.toml` differs from the `v*` tag.
- [x] Run `./scripts/ci-local.sh` with no warnings, and confirm CI passes on Linux, macOS and Windows (2026-12-26, `955e7e6`, CI run `51990589541`).
- The release job waits for `ci-pass` on the tagged commit (`scripts/require-ci-pass.sh`, up to an hour) and builds nothing when it failed. After a failure, rerun the failed CI jobs and then the release job, or tag a later commit.
- [x] Check `THIRD_PARTY_NOTICES.md` against `cargo tree -p app -e normal --target all -f '{p} | {l}'` and include the license texts and copyright notices the shipped crates require (2026-12-24). Repeat after any `Cargo.lock` change.

## Signing and notarization

- [ ] These repository secrets are set: `MACOS_CERTIFICATE_P12` (base64), `MACOS_CERTIFICATE_PASSWORD`, `MACOS_CODESIGN_IDENTITY`, `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`, `PILUZ_UPDATE_ED25519_KEY`. Without them the job can still succeed, producing an ad hoc signed app and no `latest.json`.
- [ ] The Developer ID certificate has not expired.
- [ ] On the downloaded build, `codesign --verify --deep --strict Piluz.app`, `spctl --assess --type execute -vv Piluz.app` and `xcrun stapler validate` on the DMG all pass.

## Ed25519 update key

- [x] The seed was generated with `rune-update-sign keygen --out <file>` and stored in the `PILUZ_UPDATE_ED25519_KEY` secret (2026-12-25).
- [x] The repository variables `PILUZ_UPDATE_MANIFEST_URL` and `PILUZ_UPDATE_PUBLIC_KEYS` are set (2026-12-25, on `lautalom/piluz`). Without both, the build never checks for updates.
- [x] `piluz --version` from the downloaded build prints `piluz <version> (<channel>)` with the channel in `latest.json` (2026-12-26, `piluz 0.1.0 (stable)` from `piluz-0.1.0-linux-x86_64.tar.zst`). An installed Piluz refuses the update otherwise.
- [x] The seed has an offline backup outside GitHub (2026-12-25). The local seed file was deleted with `shred -u`.
- [x] The public key in `PILUZ_UPDATE_PUBLIC_KEYS`, which the release build embeds, matches the seed in `PILUZ_UPDATE_ED25519_KEY` (2026-12-25, checked by signing a test `schema: 1` manifest with the seed).
- [ ] To rotate: generate a seed with `rune-update-sign keygen --out <file>`, ship one release that trusts both public keys, replace the secret, then remove the old public key in a later release. If the old seed leaked, remove its public key in the next build and tell users to reinstall by hand.
- [x] `latest.json` has a higher `sequence` than the previous release (2026-12-27: `1798375015` in `0.2.0`, `1798380696` in `0.3.0`, `1798401801` in `0.3.1`).
- [x] The Linux `.tar.zst` has the `bin/piluz` layout `rune-update` unpacks, and the release job signs it under `linux-x86_64`, `linux-x86_64-zst` and `linux-x64-zst`.
- [x] `latest.json` lists the Windows `.tar.zst` under `windows-x86_64` and `windows-x64-zst` (2026-12-25: the signing step in `release.yml` passes both targets).
- [x] An installed previous version updates to this one on Linux (2026-12-27: the released 0.2.0, installed with `--install-linux` in a container with headless Sway, updated to 0.3.0 from the published `latest.json`. The installed files match the 0.3.0 archive, and the Account, cached messages and Draft were kept).
- [x] An installed previous version updates to this one on macOS (2026-12-27, on `macm6`: the released 0.2.0 in `/Applications`, signed out, updated to 0.3.1 from the published `latest.json`. The installed app matches the 0.3.1 archive and passes `codesign --verify`. Both builds are ad hoc signed).
- [x] An update on macOS keeps the Account, its Keychain entry, cached messages and Drafts (2026-12-27, on `macm6`: 0.2.0 signed in to `zmock`, updated to 0.3.1, and reconnected once Keychain access was allowed).
- [ ] A signed-in update on macOS needs no Keychain prompt. It fails between ad hoc signed builds: on 2026-12-27, 0.3.1 asked for the login password to read the API key that 0.2.0 stored, and in one logged launch (`PID 59826`) a single `SecItemCopyMatching` call prompted twice in a row because macOS `securityd` evaluates two separate `cdhash`-keyed ACLs on ad hoc builds (`action:24` decrypt and `action:65538` XARA partition). Retest with Developer ID builds.
- [ ] An update on macOS works between two builds signed with the Developer ID certificate (ADR 0007).

## macOS, on a real machine

- [ ] Install `Piluz.app` from the DMG, open it from Finder, and confirm Gatekeeper accepts it. This needs a notarized DMG, so it waits for the Developer ID certificate.
- [x] Log in, quit and reopen. The API key loads from Keychain without a new login (2026-12-25, on `macm6` in an Aqua session: `live_os_keychain_round_trip` passed, and so did a live login and reopen).
- [ ] The `UNUserNotificationCenter` permission prompt appears, a test message posts a notification, and clicking it opens the Conversation. This needs a Developer ID signed app in `/Applications/Piluz.app`.
- [x] A `piluz://` link opens Piluz, and Piluz does not claim `zulip://` unless you opted in to SSO (2026-12-25, on `macm6`, with `open -a`). A bare `open piluz://...` works only once `/Applications/Piluz.app` is registered.

## Linux

- [ ] AppImage: package on a machine with `appimagetool` installed (the hosted runner does not have it), then start the image on Wayland and on X11.
- [ ] Flatpak: build `packaging/linux/app.piluz.client.yml`, then check login, the Secret Service and notifications inside the sandbox.
- [x] `desktop-file-validate packaging/linux/app.piluz.client.desktop` passes, and `appstreamcli validate --no-net packaging/linux/app.piluz.client.metainfo.xml` exits with status 0 (2026-12-26).
- [x] Opt in to `zulip://`, sign in through the browser, and restore the previous handler (2026-12-25, in an isolated Sway session with `gnome-keyring-daemon`). Piluz claimed the scheme with the OS, the browser SSO round trip ended signed in, the callback reached the running instance, and the earlier handler came back.
- [x] The metainfo has a homepage URL, `https://piluz.app`, and a bug tracker URL, `https://github.com/lautalom/piluz/issues`, so `appstreamcli` no longer warns `url-homepage-missing` (2026-12-26).

## Windows, on a real machine

- [x] Extract the ZIP on a Windows machine without the Visual C++ redistributable and start `piluz.exe`. No console window opens (2026-12-25, in the Windows 11 virtual machine `piluz-win11`).
- [x] Log in, quit and reopen. The API key loads from Credential Manager without a new login (2026-12-25, `7a43a0b` in `piluz-win11`).
- [x] A link in a message opens in the default browser, once (2026-12-25, `7a43a0b` in `piluz-win11`).
- [x] A test message posts a toast notification (2026-12-25, `7a43a0b` in `piluz-win11`). Nobody clicked the live toast: automated tests and `piluz://` links covered opening the Conversation from it.
- [ ] IME input works in the composer (Rune uses IMM32 only).
- [ ] Sign `piluz.exe`. `scripts/package-windows.ps1` calls signtool when `PILUZ_WIN_CERT_PFX` names a `.pfx` file, but there is no certificate and `release.yml` does not pass one. After adding one, drop the unsigned notices from `README.md` and the release notes in `release.yml`.
- [x] `Get-FileHash -Algorithm SHA256` on the downloaded ZIP matches its line in `SHA256SUMS.txt` (2026-12-25, in `piluz-win11`).

## Size and publishing

- [x] Record the Piluz binary and archive sizes on Linux and macOS next to the download sizes of the current Zulip desktop (Electron) release, with its version number (2026-12-25). In bytes, next to Zulip desktop `v5.14.3` (2026-11-25):

  | Platform | Piluz binary | Piluz archives | Zulip desktop `v5.14.3` |
  |---|---|---|---|
  | Linux x86_64 (`80fcdeb`) | 48,359,416 | `.tar.gz` 21,705,242, `.tar.zst` 17,019,233 | AppImage 120,529,203, `.deb` 103,263,264 |
  | macOS arm64 (`5c5ceb0`) | 43,596,464 | `.dmg` 21,244,870, `.app.tar.gz` 19,861,653, `.app.tar.zst` 15,491,088 | `.dmg` 123,486,500, `.zip` 118,781,014 |
  | Windows x86_64 (`80fcdeb`, unsigned) | 47,499,264 | `.zip` 21,066,702, `.tar.zst` 16,296,481 | not recorded |

  The Linux files were built locally with Rust 1.100.1. CI built `80fcdeb` with 1.99.1: 48,379,136 for the Linux binary and 43,579,952 for the macOS one. The Windows files are from CI.
- [x] Record the installed size and connected memory next to Zulip desktop on Linux x86_64 (updated 2026-12-27). Piluz is `5f672ce` (with Rune `cpu-boot` enabled); Zulip desktop is the 2026-12-25 baseline from the AUR package `zulip-desktop 5.14.3-1` running on `electron45-bin 45.8.2-1`:

  | | Piluz `5f672ce` | Zulip desktop `v5.14.3` |
  |---|---|---|
  | Installed | 37.46 MiB unpacked, of which the binary is 37.37 MiB | 306.26 MiB: `zulip-desktop` 12.12 MiB and `electron45-bin` 294.14 MiB (284.89 MiB in total without `chromedriver`) |
  | Archive | `.tar.zst` 14.58 MiB | see the table above |
  | Connected memory (PSS, all processes) | 76.88 MiB | 384.96 MiB |

  Both apps were signed in to the same Docker Zulip `13.5-0` server, in headless Sway with GPU rendering. Piluz showed a Conversation with 18 messages and Zulip desktop its Inbox. On macOS only the download sizes of Zulip desktop are recorded, in the first table; its installed size is not measured.
- [x] Download the artifacts and run `sha256sum -c SHA256SUMS.txt` (2026-12-26, `sha256sum --ignore-missing -c SHA256SUMS.txt` passed for `latest.json` and `piluz-0.1.0-linux-x86_64.tar.zst`).
- [x] Add the repository URL to `README.md` (2026-12-26).
- [x] Confirm `https://piluz.app`, `https://github.com/lautalom/piluz/releases`, and `https://github.com/lautalom/piluz/issues` load signed out, and run `appstreamcli validate packaging/linux/app.piluz.client.metainfo.xml` without `--no-net` (2026-12-26, all returned HTTP 200 and `appstreamcli validate` exited 0).
- [x] Publish the draft release (2026-12-26, `Piluz 0.1.0` published at `v0.1.0`).
