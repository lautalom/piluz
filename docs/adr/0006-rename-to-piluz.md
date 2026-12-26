# Rename the product from Zune to Piluz

The product name is Piluz. The working name Zune collided with existing software and with a Microsoft product name, so every user-visible identity moved to Piluz: the binary (`piluz`), the keyring service (`io.piluz.client`), the data directory (`piluz` on Unix, `Piluz` on macOS and Windows), the data directory override (`PILUZ_DATA_DIR`), the log level variable (`PILUZ_LOG`), the URL scheme (`piluz://`), `PiluzViewState`, and `DeepLinkHandler::register_piluz_scheme`. Cargo package names (`app`, `zapi`, `zmodel`, `zsync`, `zstore`, `zrender`, `zui`, `zplatform`, `zfixture`, `zmock`) are unchanged, so `Cargo.lock` is unchanged. Amended on 2026-12-26: before `v0.1.0`, the app ID and keyring service moved from `io.piluz.client` to `app.piluz.client`, after the project acquired the `piluz.app` domain.

## Name search

Searches for the exact name `piluz` found no matching crate, Homebrew formula or cask, Arch or AUR package, Flathub app, Debian or NixOS package, GitHub, GitLab or Codeberg repository, or USPTO, EUIPO or WIPO software mark (Classes 9 and 42). The same searches found hits for `zune`, `spool`, `sluice`, `stave`, `braid` and `spindle`, which is why those candidates were dropped.

## Zulip trademark

Kandra Labs holds live USPTO Reg. No. 4478210 for `ZULIP` in Classes 009 and 042. Apache-2.0 section 6 grants no trademark rights, so licensing Zulip's code does not permit use of its name or logo. Piluz is a separate product that talks to Zulip servers, and it takes these precautions:

1. The org-rail icon is an original `P` with no visual overlap with Zulip's round Z-icon.
2. The app is described as "Piluz, an unofficial native desktop client for Zulip", with a non-affiliation note.
3. The repository and releases ship no Zulip logo or wordmark assets.
4. A courtesy note goes to `support@zulip.com` before any public distribution.

## Not renamed

Fixtures recorded from a Zulip server, Docker demo scripts and their `ZUNE_DOCKER_*` variables, and `docs/ground-truth.md` keep the old name. They are historical or test-only and do not appear in the shipped product.
