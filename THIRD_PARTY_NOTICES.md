# Third-party notices

Project Piluz is licensed under the Apache License, Version 2.0 ([LICENSE](LICENSE)).

## Rune and transitive crates

Piluz depends on `anomalyco/rune` (`f89a243c4c26616d73d5c2773ac441ced71c4ae3`). As verified in Rune's repository ([docs/ground-truth.md §1.1](docs/ground-truth.md#11-license)), the relevant notices are:

- `anomalyco/rune`: MIT License, Copyright (c) 2026 Anomaly.
- `rune-svg`: MIT AND BSD-3-Clause (Skia-matched path stroker).
- `rune-highlights`: MIT AND Apache-2.0 (Pierre's Highlights grammars under `crates/rune-highlights/vendor/LICENSE.md`).
- `rune-text-fonts`: MIT AND OFL-1.1 (bundled Inter and IBM Plex Mono fonts).
- `unicode-normalization`: `(MIT OR Apache-2.0) AND Unicode-3.0`.
- `rune-kit-core` (`math` feature, if enabled in M3/M4): KaTeX fonts (OFL-1.1), RaTeX (MIT), `wasmi` (MIT OR Apache-2.0).

## Zulip and emoji assets

Piluz calls the Zulip HTTP API and parses rendered message HTML without copying Zulip source code, stylesheets, icons, or emoji image sets. Unicode emoji and CJK text use installed operating system fonts at runtime; custom Zulip emoji are fetched from the user's Organization at runtime.

If any Zulip Apache-2.0 code, CSS, icons, or third-party emoji assets (such as Google/Noto Apache-2.0 or Twemoji CC-BY 4.0) are added later, update this file with Zulip's `NOTICE` text (`Copyright 2012-2015 Dropbox, Inc., 2015-2021 Kandra Labs, Inc., and contributors`) and the asset licenses before merging. Do not copy GPL-2.0+ scripts (such as `tools/check-thirdparty`) or Apple emoji images.
