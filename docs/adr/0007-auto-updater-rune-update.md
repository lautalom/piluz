# Wrap rune-update behind zplatform::Updater

Piluz updates itself with `rune-update` from the pinned Rune revision (ADR 0004), wrapped behind the `zplatform::Updater` trait so the rest of the app does not depend on `rune-update` types. Piluz enables the `runtime`, `ed25519`, `tar-zst`, `delta` and `in-app` features and leaves `net` off. `in-app` is the installer for Linux and macOS and adds no crate to `Cargo.lock`. HTTP goes through an implementation of `rune_update::transport::Transport` backed by `reqwest` with rustls and injected by the caller. `zapi` already links that TLS stack, so the binary gets no second HTTP client and no second set of TLS roots. Piluz crates keep `#![forbid(unsafe_code)]`.

## Trust

The release job signs a `schema: 1` `latest.json` with `rune-update-sign`, using the Ed25519 seed in the `PILUZ_UPDATE_ED25519_KEY` secret. Each signature covers a NUL-delimited payload that starts with the domain `rune-update-v1` and the record kind, followed by the app (`piluz`), artifact (`desktop`), channel, sequence, version, target key, size and SHA-256. A signature made for one target or channel does not verify for another.

The client records the highest `sequence` it has accepted and rejects a lower one, so an attacker who serves an old signed manifest cannot roll the client back. The release job uses the signing time in Unix seconds as the sequence. Re-running the job for an old tag therefore gives old files a newer sequence; delete that draft and do not publish it.

The client embeds the public keys. To rotate, ship a release that trusts both the old and the new key, then sign later releases with the new one.

## Redirects

GitHub answers a release asset URL with a 302 to `release-assets.githubusercontent.com`, and `releases/latest/download/` first with a 302 to the tag's URL on `github.com`. `ReqwestUpdateTransport` refuses every redirect by default. When `PILUZ_UPDATE_MANIFEST_URL` is an `https://github.com` URL, `AppHost::configure_updater_from_build` allows redirects to `github.com`, `objects.githubusercontent.com` and `release-assets.githubusercontent.com`. A manifest on any other host gets no redirects, for itself or for its assets.

The transport follows at most five redirects per request, and one timeout covers all of them and the body. Each target goes through the same URL check as the first request and must have its exact host on the list. A redirect from `https://` to `http://`, or from another machine to a loopback address, is refused even when the host is listed. The caller's headers go only to the scheme, host and port of the first URL. Errors do not quote the target, whose query carries a signature.

The list limits which servers the updater contacts. Trust still rests on the Ed25519 signature and the SHA-256 in the manifest.

## Release artifacts

`scripts/package-linux.sh` packs the Linux `.tar.zst` with `bin/piluz` and `share/` at the archive root, the `<root>/bin/<package>` layout `rune-update` installs from. `Piluz.AppDir` is still built for `appimagetool` and the Flatpak manifest.

`piluz --version` prints `piluz <version> (<channel>)`. The channel is `PILUZ_UPDATE_CHANNEL` at build time, or `stable` when that is unset or empty. `crates/app/build.rs` fails the build for any name other than `stable`, `beta`, `dev` and `local`, the ones `rune-update` knows. The release job sets it to `beta` when the version has a `-` and to `stable` otherwise, the rule it also uses for the manifest.

`.github/workflows/release.yml` passes the repository variables `PILUZ_UPDATE_MANIFEST_URL` and `PILUZ_UPDATE_PUBLIC_KEYS` to the release build. When either is unset, the build never checks for updates.

The job signs that one Linux archive under three target keys. `zplatform::RuneUpdater` looks up `linux-x86_64`, and `rune-update`'s Linux installer looks up `linux-x64-zst`, then `linux-x86_64-zst`. The macOS archive uses `darwin-aarch64`. The Windows archive is signed under two: `RuneUpdater` looks up `windows-x86_64`, and `rune-update`'s Windows installer looks up `windows-x64-zst`.

## Installing a release

`Updater::can_self_update` says whether the running copy can be replaced. It is true for an unpacked Linux install whose directory holds the `install.json` receipt, for a writable Linux AppImage that the running binary was mounted from (a program started in another AppImage inherits its `APPIMAGE` variable), and for a `.app` on macOS with the bundle ID `app.piluz.client` that its user can replace. It is false for everything else: Flatpak, Snap and Nix, `~/.local` even with a receipt, an install directory that holds Piluz's data directory, a macOS binary outside a bundle, and Windows. A debug build answers false unless `UpdateConfig::install_override` names an install, which release builds ignore.

The notice shows only to someone who is signed in. When it is true, the status bar offers "Install update" with a separate "Release notes" button. That click downloads the release, shows how far it is, and restarts Piluz into it. The download can be cancelled. The restart waits while a message edit, a send, an upload or a sign-in is under way. "Restart to update" is a button only then, and after a restart that failed. When it is false, the notice opens the release notes, or is plain text when the manifest names none. The release job passes the GitHub release page as `--notes`. `RuneUpdater` drops a link on another origin than the manifest's.

1. `Updater::stage_update` checks the manifest: signature, app, artifact, channel, version, URLs and `sequence`.
2. `rune-update`'s installer reads and verifies the manifest again. Staging goes on only if both checks accepted the same version, sequence and SHA-256.
3. The archive is downloaded to `updates/` in the data directory, or beside the install when that is on another file system. Its size and SHA-256 are checked before it is unpacked.
4. The staged `bin/piluz --version` must print exactly `piluz <version> (<channel>)`. macOS runs `codesign --verify` on the staged app.
5. The `sequence` is written to `update_state.json`. A release that failed an earlier step does not raise it.
6. Piluz then calls `Updater::apply_staged_update` without another click, which starts a helper with `--apply-update`. `main` hands that flag to `zplatform::updater::run_apply_helper_if_asked` before anything else. The helper's arguments include `--version <new version>`, so a check for `--version` ahead of it would print the banner and exit. The helper opens no log or window and does not take the single-instance lock.
7. On Linux the helper swaps the two directories, starts the new version and waits. The old one quits, and the new one takes over once that process is gone. Rune's `FIRST_FRAME_TIMEOUT` gives the new version 5 seconds to paint. If it exits before its first frame or takes longer than that, the helper stops it, swaps back and starts the old version if it had already quit.

`AppHost::shutdown` runs before Piluz quits for the helper, and from Rune's `on_quit` hook when the window closes. Rune ends a quit with `_exit`, so destructors do not run. `shutdown` saves Drafts and deletes the event queues within about 8.5 seconds. The helper waits 30 seconds for the old process.

The helper records a rolled-back release, by version and SHA-256, in the `updates` directory. The next check sets `UpdateInfo::blocked_after_rollback` for that release, and `stage_update` refuses it. The status bar then says that the version was skipped, a banner says why, and "Install update" is not offered. The block does not cover a release with another version or another archive.

`rune-update` describes problems in text that can hold paths and URLs. `zplatform::updater` replaces those errors with fixed sentences and drops the installer's log lines. The installer itself prints a few lines to stderr that Piluz cannot intercept. Its transport is wrapped so those lines never quote a URL, but some hold a local path: the staging directory when an archive has no `bin/piluz`, or the install directory when it is not writable. It also writes `apply.log` and `apply-timing.json`, with local paths, to the `updates` directory.

`crates/zplatform/tests/self_update.rs` runs this on Linux x86_64 with an archive from `scripts/package-linux.sh`, a new Ed25519 key and a loopback HTTP server: 0.1.0 replaces itself with 0.2.0. It also covers an untrusted signature, a changed manifest, a changed archive, a lower `sequence`, a wrong `--version` line, a new version that exits early, and the installs that must not be replaced. `tests/m5_ship.rs` runs the real `piluz --apply-update` while its single-instance socket is taken.

### Migrations must survive a rollback

The new version opens the local files before its first frame, and the version it replaces refuses an Account database with a newer schema. A migration that runs before the first frame can therefore leave the restored version without its cache and Drafts, and a slow migration can cause the rollback by itself.

So a change to the SQLite schema (version 4 today), or to any local file that the previous release could then not read, must do one of these:

- run after the first frame is painted and the hand-off is complete, or
- write to a new versioned file, such as `account-v5.db`, and leave the previous file untouched until after the first frame.

## Not chosen

The `net` transport built into `rune-update` would add a second HTTP and TLS stack. A Piluz-written updater would have to reimplement signature checks, archive unpacking, delta patches and the install swap on each OS.

## Open items

- The helper starts the new version, or the restored one, with the arguments the old process was started with. `rune-update` removes only Rune's own `--window-script` and `--inspect-*` flags, and neither `LinuxUpdateConfig` nor `ApplyHostConfig` has a setting to remove others. A `piluz://` link that Piluz was first started with can therefore open its Conversation again after an update. A repeated `zulip://login` callback is ignored, because no sign-in is waiting for it.
- `docs/ground-truth.md` found no production user of `rune-update`. Live updates from published releases have been tested on Linux (`0.2.0` to `0.3.0`, installed with `--install-linux`) and on macOS (`0.2.0` to `0.3.1`, ad-hoc signed in `/Applications`). Both replaced the installed copy and kept Accounts, cached messages and Drafts.
- macOS updates have been tested between ad-hoc signed builds only, not between Developer ID builds. Until builds are signed with a Developer ID certificate, `rune-update` runs with its default Team ID policy, which checks only that the staged app's own signature is intact (so the Ed25519 signature is the only proof of who built it), and macOS Keychain prompts up to twice after an update (`action:24` decrypt ACL and `action:65538` XARA partition ACL, both keyed by `cdhash` on ad-hoc builds).
- The release job publishes no delta patches, so each update downloads the whole archive.
- The release job builds and signs no AppImage, and an AppImage cannot be updated from the `.tar.zst`. Until `latest.json` has a `linux-x64-appimage` target, the notice in an AppImage opens the release notes. Installing one has not been tested.
- An archive extracted into `~/.local` has no receipt, and `rune-update` refuses that directory in any case. It has to be updated by hand. `piluz --install-linux` makes an install that updates itself, in `~/.local/lib/piluz`. The launcher entry it writes says `Icon=piluz` and `Categories=Development`, which `rune-update` hardcodes, so the Linux archive carries its PNG icons under `piluz` as well as `app.piluz.client`. `--no-xdg` skips it.
- Windows has no in-app install. `rune-update` updates an installed bundle there, and Piluz ships a portable ZIP.
