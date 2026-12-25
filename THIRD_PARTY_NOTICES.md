# Third-party notices

Project Piluz is licensed under the Apache License, Version 2.0 ([LICENSE](LICENSE)).

## Rune and transitive crates

Piluz depends on `anomalyco/rune` (`f89a243c4c26616d73d5c2773ac441ced71c4ae3`). As verified in Rune's repository ([docs/ground-truth.md §1.1](docs/ground-truth.md#11-license)), the relevant notices are:

- `anomalyco/rune`: MIT License, Copyright (c) 2026 Anomaly.
- `rune-svg`: MIT AND BSD-3-Clause (Skia-matched path stroker).
- `rune-text-fonts`: MIT AND OFL-1.1 (bundled Inter and IBM Plex Mono fonts).
- Chromium cursor bitmaps in the `rune` crate (`crates/rune/src/input/cursor/*.png`): BSD-3-Clause, Copyright 2015 The Chromium Authors.
- `rune-kit-core` with the `math` feature (enabled through `rune-kit`):
  - KaTeX fonts from `ratex-katex-fonts` 0.1.16: SIL Open Font License 1.1, Copyright (c) 2009-2010 Design Science, Inc. and Copyright (c) 2014-2018 Khan Academy. The license text is in Rune's `crates/rune-kit-core/assets/math/OFL.txt`.
  - RaTeX 0.1.16 (`ratex-math.wasm`): MIT. `unicode-normalization` 0.1.26 is compiled into it: `(MIT OR Apache-2.0) AND Unicode-3.0`.
  - `wasmi` 1.1.0 (`wasmi`, `wasmi_core`, `wasmi_ir`, `wasmi_collections`): MIT OR Apache-2.0.
- `rune-notify` (system notifications): MIT.
- `rune-shell` (desktop integration and system tray): MIT.
- `rune-update` (self-updater, ADR 0007): MIT. The release job also builds its `rune-update-sign` tool.
- `rune-i18n` (message catalogs and locale formatting): MIT. It compiles in tables derived from Unicode CLDR data, Copyright (c) Unicode, Inc., under the Unicode License v3 (`Unicode-3.0`).
- `getrandom` (random bytes from the operating system): MIT OR Apache-2.0.

## Other crates with licenses beyond MIT and Apache-2.0

From `cargo tree -p app -e normal --target all -f '{p} | {l}'`. The list covers every target, so some of these crates are not in the Linux or macOS binaries.

TLS and certificates:

- `aws-lc-rs` 1.20.0: `ISC AND (Apache-2.0 OR ISC)`.
- `aws-lc-sys` 0.48.0: `ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0)`. It compiles in AWS-LC, Copyright Amazon.com, Inc. or its affiliates, which includes BoringSSL and OpenSSL code.
- `rustls-webpki` 0.103.17: ISC, Copyright 2015 Brian Smith.
- `untrusted` 0.9.0: ISC, Copyright 2015-2016 Brian Smith.
- `webpki-root-certs` 1.0.12: CDLA-Permissive-2.0.
- `subtle` 2.6.1: BSD-3-Clause, Copyright (c) 2016-2017 Isis Agora Lovecruft, Henry de Valence, Copyright (c) 2016-2024 Isis Agora Lovecruft.

Unicode data and text, under Unicode-3.0, Copyright (c) 2020-2024 Unicode, Inc.:

- `icu_collections`, `icu_locale_core`, `icu_normalizer`, `icu_normalizer_data`, `icu_properties`, `icu_properties_data` and `icu_provider` 2.4.0.
- `litemap` 0.8.3, `potential_utf` 0.1.6, `tinystr` 0.8.5, `writeable` 0.6.4, `yoke` and `yoke-derive` 0.8.4, `zerofrom` and `zerofrom-derive` 0.1.8, `zerotrie` 0.2.5, `zerovec` 0.11.9, `zerovec-derive` 0.11.7.

`unicode-ident` 1.0.27, used by procedural macros at build time, is `(MIT OR Apache-2.0) AND Unicode-3.0`.

Zlib: `foldhash` 0.2.0, Copyright (c) 2024 Orson Peters.

These crates offer a choice that includes Apache-2.0 or MIT, and Piluz uses them under Apache-2.0:

- `rustls` 0.23.49, `hyper-rustls` 0.27.11 and `rustls-native-certs` 0.8.5: `Apache-2.0 OR ISC OR MIT`.
- `bytemuck` 1.25.2: `Zlib OR Apache-2.0 OR MIT`.
- `raw-window-handle` 0.6.2: `MIT OR Apache-2.0 OR Zlib`.
- `ryu` 1.0.23: `Apache-2.0 OR BSL-1.0`.
- `wasmparser` 0.239.0 and `wasi` 0.11.1: `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT`.
- `r-efi` 7.2.0: `MIT OR Apache-2.0 OR LGPL-2.1-or-later`. It is the only crate in the tree that names a copyleft license, and Piluz does not use it under the LGPL, so no crate in the tree is copyleft-only.

`memchr` 2.8.4 is `Unlicense OR MIT`, used under MIT.

## Zulip and emoji assets

Piluz calls the Zulip HTTP API and parses rendered message HTML without copying Zulip source code, stylesheets, icons, or emoji image sets. Unicode emoji and CJK text use installed operating system fonts at runtime; custom Zulip emoji are fetched from the user's Organization at runtime.

If any Zulip Apache-2.0 code, CSS, icons, or third-party emoji assets (such as Google/Noto Apache-2.0 or Twemoji CC-BY 4.0) are added later, update this file with Zulip's `NOTICE` text (`Copyright 2012-2015 Dropbox, Inc., 2015-2021 Kandra Labs, Inc., and contributors`) and the asset licenses before merging. Do not copy GPL-2.0+ scripts (such as `tools/check-thirdparty`) or Apple emoji images.
