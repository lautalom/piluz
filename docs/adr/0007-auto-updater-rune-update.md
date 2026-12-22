# Wrap rune-update behind zplatform::Updater

Piluz updates itself with `rune-update` from the pinned Rune revision (ADR 0004), wrapped behind the `zplatform::Updater` trait so the rest of the app does not depend on `rune-update` types. Piluz enables the `runtime`, `ed25519`, `tar-zst` and `delta` features and leaves `net` off. HTTP goes through an implementation of `rune_update::transport::Transport` backed by `reqwest` with rustls and injected by the caller. `zapi` already links that TLS stack, so the binary gets no second HTTP client and no second set of TLS roots. Piluz crates keep `#![forbid(unsafe_code)]`.

## Trust

The release job signs a `schema: 1` `latest.json` with `rune-update-sign`, using the Ed25519 seed in the `PILUZ_UPDATE_ED25519_KEY` secret. Each signature covers a NUL-delimited payload that starts with the domain `rune-update-v1` and the record kind, followed by the app (`piluz`), artifact (`desktop`), channel, sequence, version, target key, size and SHA-256. A signature made for one target or channel does not verify for another.

The client records the highest `sequence` it has accepted and rejects a lower one, so an attacker who serves an old signed manifest cannot roll the client back. The release job uses the signing time in Unix seconds as the sequence. Re-running the job for an old tag therefore gives old files a newer sequence; delete that draft and do not publish it.

The client embeds the public keys. To rotate, ship a release that trusts both the old and the new key, then sign later releases with the new one.

## Not chosen

The `net` transport built into `rune-update` would add a second HTTP and TLS stack. A Piluz-written updater would have to reimplement signature checks, archive unpacking, delta patches and the install swap on each OS.

## Open items

- `docs/ground-truth.md` found no production user of `rune-update`. Test an update from one signed build to the next on Linux and macOS before shipping updates to users.
- The Linux `.tar.zst` from `scripts/package-linux.sh` holds `Piluz.AppDir/usr/bin/piluz`. `rune-update` installs unpacked Linux builds from a `<root>/bin/<package>` layout or replaces an AppImage, so the release has to produce one of those two before Linux updates can work. Switching to either one also requires `.github/workflows/release.yml` to use the matching suffixed `rune-update` target key, `linux-x86_64-zst` or `linux-x86_64-appimage`, in place of `linux-x86_64`.
- The release job publishes no delta patches.
