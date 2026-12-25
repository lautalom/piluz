# Release checklist

Piluz is an unofficial native desktop client for Zulip and is not affiliated with Kandra Labs, Inc. Work through this list before publishing the draft release that `.github/workflows/release.yml` creates.

## Before the first public release

- [x] Send the courtesy notice to `support@zulip.com` (ADR 0006) and record the date and any reply. (Notice sent 2026-12-25, reply received 2026-12-25: Emily pointed to Zulip's Apache-2.0 license, said they cannot offer legal advice, and welcomed unofficial apps in the Zulip Development Community.)
- [x] Ask Kandra Labs about the compatibility phrase (`docs/roadmap.md`, M5). (2026-12-25: Emily's reply says they cannot offer legal advice and points to the Apache-2.0 license. Piluz keeps the non-affiliation phrase from ADR 0006.)
- [x] Confirm that the repository and artifacts contain no Zulip logo or wordmark (2026-12-25). `packaging/`, `crates/` and `README.md` have no such file. The only images in `packaging/` are Piluz's own icons, a letter P. Repeat if an image is added.

## Version and checks

- [ ] Set `version` under `[workspace.package]` in `Cargo.toml` to the release version. The release job fails if it differs from the `v*` tag.
- [ ] Run `./scripts/ci-local.sh` with no warnings, and confirm CI passes on Linux, macOS and Windows.
- [x] Check `THIRD_PARTY_NOTICES.md` against `cargo tree -p app -e normal --target all -f '{p} | {l}'` and include the license texts and copyright notices the shipped crates require (2026-12-24). Repeat after any `Cargo.lock` change.

## Signing and notarization

- [ ] These repository secrets are set: `MACOS_CERTIFICATE_P12` (base64), `MACOS_CERTIFICATE_PASSWORD`, `MACOS_CODESIGN_IDENTITY`, `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`, `PILUZ_UPDATE_ED25519_KEY`. Without them the job can still succeed, producing an ad hoc signed app and no `latest.json`.
- [ ] The Developer ID certificate has not expired.
- [ ] On the downloaded build, `codesign --verify --deep --strict Piluz.app`, `spctl --assess --type execute -vv Piluz.app` and `xcrun stapler validate` on the DMG all pass.

## Ed25519 update key

- [ ] The seed was generated with `rune-update-sign keygen --out <file>` and stored in the `PILUZ_UPDATE_ED25519_KEY` secret.
- [ ] The repository variables `PILUZ_UPDATE_MANIFEST_URL` and `PILUZ_UPDATE_PUBLIC_KEYS` are set. Without both, the build never checks for updates.
- [ ] `piluz --version` from the downloaded build prints `piluz <version> (<channel>)` with the channel in `latest.json`. An installed Piluz refuses the update otherwise.
- [ ] The seed has an offline backup outside GitHub.
- [ ] The public key embedded in the app matches the seed in `PILUZ_UPDATE_ED25519_KEY`.
- [ ] To rotate: generate a seed with `rune-update-sign keygen --out <file>`, ship one release that trusts both public keys, replace the secret, then remove the old public key in a later release. If the old seed leaked, remove its public key in the next build and tell users to reinstall by hand.
- [ ] `latest.json` has a higher `sequence` than the previous release.
- [x] The Linux `.tar.zst` has the `bin/piluz` layout `rune-update` unpacks, and the release job signs it under `linux-x86_64`, `linux-x86_64-zst` and `linux-x64-zst`.
- [x] `latest.json` lists the Windows `.tar.zst` under `windows-x86_64` and `windows-x64-zst` (2026-12-25: the signing step in `release.yml` passes both targets).
- [ ] An installed previous version updates to this one on Linux and macOS (ADR 0007 lists the open items).

## macOS, on a real machine

- [ ] Install `Piluz.app` from the DMG, open it from Finder, and confirm Gatekeeper accepts it. This needs a notarized DMG, so it waits for the Developer ID certificate.
- [x] Log in, quit and reopen. The API key loads from Keychain without a new login (2026-12-25, on `macm6` in an Aqua session: `live_os_keychain_round_trip` passed, and so did a live login and reopen).
- [ ] The `UNUserNotificationCenter` permission prompt appears, a test message posts a notification, and clicking it opens the Conversation. This needs a Developer ID signed app in `/Applications/Piluz.app`.
- [x] A `piluz://` link opens Piluz, and Piluz does not claim `zulip://` unless you opted in to SSO (2026-12-25, on `macm6`, with `open -a`). A bare `open piluz://...` works only once `/Applications/Piluz.app` is registered.

## Linux

- [ ] AppImage: package on a machine with `appimagetool` installed (the hosted runner does not have it), then start the image on Wayland and on X11.
- [ ] Flatpak: build `packaging/linux/io.piluz.client.yml`, then check login, the Secret Service and notifications inside the sandbox.
- [x] `desktop-file-validate packaging/linux/io.piluz.client.desktop` passes, and `appstreamcli validate --no-net packaging/linux/io.piluz.client.metainfo.xml` reports nothing except `url-homepage-missing` (2026-12-24). That warning makes `appstreamcli` exit with status 3 until the next item is done.
- [x] Opt in to `zulip://`, sign in through the browser, and restore the previous handler (2026-12-25, in an isolated Sway session with `gnome-keyring-daemon`). Piluz claimed the scheme with the OS, the browser SSO round trip ended signed in, the callback reached the running instance, and the earlier handler came back.
- [ ] The metainfo has no homepage URL yet, so `appstreamcli` warns `url-homepage-missing`. Once the public repository URL is published, add it as `<url type="homepage">`, before running `appimagetool`.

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

  The Linux files were built locally with Rust 1.100.1. CI built `80fcdeb` with 1.99.1: 48,379,136 for the Linux binary and 43,579,952 for the macOS one. The Windows files are from CI. The Piluz binary is nearly all of what gets installed; the installed size of Zulip desktop is not measured yet.
- [ ] Download the artifacts and run `sha256sum -c SHA256SUMS.txt`.
- [ ] Add the repository URL to `README.md`.
- [ ] Publish the draft release.
