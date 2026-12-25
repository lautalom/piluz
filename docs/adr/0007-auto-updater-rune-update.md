# Wrap rune-update behind zplatform::Updater

Piluz updates itself with `rune-update` from the pinned Rune revision (ADR 0004), wrapped behind the `zplatform::Updater` trait so the rest of the app does not depend on `rune-update` types. Piluz enables the `runtime`, `ed25519`, `tar-zst` and `delta` features and leaves `net` off. HTTP goes through an implementation of `rune_update::transport::Transport` backed by `reqwest` with rustls and injected by the caller. `zapi` already links that TLS stack, so the binary gets no second HTTP client and no second set of TLS roots. Piluz crates keep `#![forbid(unsafe_code)]`.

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

`.github/workflows/release.yml` passes the repository variables `PILUZ_UPDATE_MANIFEST_URL` and `PILUZ_UPDATE_PUBLIC_KEYS` to the release build. When either is unset, the build never checks for updates.

The job signs that one Linux archive under three target keys. `zplatform::RuneUpdater` looks up `linux-x86_64`, and `rune-update`'s Linux installer looks up `linux-x64-zst`, then `linux-x86_64-zst`. The macOS archive uses `darwin-aarch64`. The Windows archive is signed under two: `RuneUpdater` looks up `windows-x86_64`, and `rune-update`'s Windows installer looks up `windows-x64-zst`.

## Not chosen

The `net` transport built into `rune-update` would add a second HTTP and TLS stack. A Piluz-written updater would have to reimplement signature checks, archive unpacking, delta patches and the install swap on each OS.

## Open items

- `docs/ground-truth.md` found no production user of `rune-update`. Test an update from one signed build to the next on Linux and macOS before shipping updates to users.
- Piluz checks for a release and links to its notes. It does not install one yet: no code calls `rune-update`'s Linux or macOS installer.
- `rune-update` runs `bin/piluz --version` on a staged Linux build and requires the output `piluz <version> (<channel>)`. Piluz prints `piluz <version>`, so that check fails until the channel is added.
- `rune-update` updates an unpacked Linux install only in a directory that holds its `install.json` receipt, and it refuses `~/.local`, which contains the XDG data directory. An archive extracted into `~/.local` has to be updated by hand.
- The release job publishes no delta patches.
