# Zune ground truth

The project was renamed from Zune to Piluz in [ADR 0006](adr/0006-rename-to-piluz.md). The text below is the historical research and keeps the old name.

Facts for Project Zune, checked on 2026-12-19 against the primary sources below. Every claim links to a file at a pinned commit or to an official documentation page. Where a source contradicts another source, both are cited.

## Sources and pinned revisions

| Repository | Branch | Commit read | Commit date |
|---|---|---|---|
| [anomalyco/rune](https://github.com/anomalyco/rune) | `dev` (default) | `f89a243c4c26616d73d5c2773ac441ced71c4ae3` | 2026-12-20 11:02 +1100 |
| [anomalyco/opencode-rune](https://github.com/anomalyco/opencode-rune) | `dev` (default) | `015fd9139798e77a7f8a1de9cf5e7d4be256acb8` | 2026-12-16 11:13 +1100 |
| [zulip/zulip](https://github.com/zulip/zulip) | `main` | `195f97894e70bf57735ae278d47d9c2eff813591` | 2026-12-19 19:57 +0530 |
| [zulip/docker-zulip](https://github.com/zulip/docker-zulip) | `main` | `81357a5eeb5f2d829a5246021ae589e7476f7392` | 2026-12-17 20:07 -0800 |

Official documentation pages under `https://zulip.com/api/` were fetched the same day; all pages cited here returned HTTP 200. `https://zulip.com/policies/trademark` returned HTTP 404 (see [Trademark](#trademark)).

---

## 1. Rune

### 1.1 License

Both repositories are MIT.

- `anomalyco/rune`: [`LICENSE`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/LICENSE) is "MIT License, Copyright (c) 2026 Anomaly", and the workspace sets `license = "MIT"` in [`Cargo.toml`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/Cargo.toml). GitHub reports `MIT`.
- `anomalyco/opencode-rune`: [`LICENSE`](https://github.com/anomalyco/opencode-rune/blob/015fd9139798e77a7f8a1de9cf5e7d4be256acb8/LICENSE) is MIT with the same copyright line, and its workspace also sets `license = "MIT"`.

Crates in the Rune workspace that do not inherit plain MIT:

| Crate | License field | What it covers |
|---|---|---|
| `rune-highlights` | `MIT AND Apache-2.0` | Pierre's Highlights grammars under [`crates/rune-highlights/vendor/LICENSE.md`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-highlights/vendor/LICENSE.md) (Apache-2.0 text) |
| `rune-svg` | `MIT AND BSD-3-Clause` | Skia-matched path stroker |
| `rune-text-fonts` | `MIT AND OFL-1.1` | Bundled Inter and IBM Plex Mono fonts (`crates/rune-text-fonts/assets/*-LICENSE.txt`) |

[`THIRD_PARTY_NOTICES.md`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/THIRD_PARTY_NOTICES.md) also lists KaTeX fonts (OFL-1.1, behind the `math` feature of `rune-kit-core`), RaTeX (MIT), `unicode-normalization` (`(MIT OR Apache-2.0) AND Unicode-3.0`), `wasmi` (MIT OR Apache-2.0), Chromium cursor bitmaps (BSD-3-Clause) and Win32 bindings derived from `windows-sys`/`windows-link` (used under MIT).

Patched and vendored crates. At the recommended pin Rune has no vendored forks: the README says "Rune ships zero vendored crates and requires no `[patch.crates-io]` entries in downstream workspaces" ([`README.md` line 56](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/README.md#L56)). The external crates in Rune's lockfile are permissive (MIT, Apache-2.0, BSD, Unicode-3.0, Zlib-style); `psychoscript`, a git dependency used only by the optional `rune-psychoscript` crate, is MIT according to GitHub. opencode-rune, which pins an older Rune, patches `wgpu-hal`, `winit`, `sctk-adwaita`, `parley_engine` and `naga` from Rune's tree and `libmimalloc-sys` from its own `vendor/` ([`Cargo.toml`](https://github.com/anomalyco/opencode-rune/blob/015fd9139798e77a7f8a1de9cf5e7d4be256acb8/Cargo.toml)); those upstream crates are MIT or MIT/Apache-2.0 licensed, but Zune does not need any of them at the recommended pin.

Compatibility with Apache-2.0 for Zune: MIT, BSD-3-Clause, Apache-2.0, OFL-1.1 (fonts) and Unicode-3.0 all permit redistribution inside an Apache-2.0 application. Zune has to carry Rune's MIT notice, the BSD-3-Clause notice for `rune-svg`, the OFL notices for any bundled fonts, and the Apache-2.0 `rune-highlights` grammar notice in its own third-party notices file. No copyleft license appears in the Rune dependency graph.

### 1.2 Crate inventory

The workspace lists 94 crates under `crates/` plus `themes/opencode` (package `rune-theme-opencode`) and 41 example/app members ([`Cargo.toml`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/Cargo.toml)). `crates/rune-dylib` and `crates/rune-engine-dylib` exist on disk but are excluded from the workspace (hot-reload dev dylibs). Descriptions below are the `description` field of each crate's `Cargo.toml`, shortened.

Column "opencode-rune": **D** = direct dependency of an opencode-rune member, **T** = transitive (present in opencode-rune's `Cargo.lock` from the Rune git source), **–** = not used, **n/a** = the crate did not exist at opencode-rune's pinned Rune commit `d1bc8097`. At that commit Rune had 37 crates; 57 of today's crates were added in the 2,461 commits since.

**Core and app framework**

| Crate | What it does | opencode-rune |
|---|---|---|
| `rune` | The crate apps depend on: views, layout, animation, GPU rendering, text, platform bridges, headless tooling; re-exports `rune-core`, `rune-motion`, `rune-gpu`, `rune-image`, `rune-text`, `rune-edit`, `rune-spell`, `rune-media-surface`, `rune-media-av` | D |
| `rune-core` | GPU-free primitives: colour, tokens, themes, state machines, clocks, off-UI tasks, live values, preferences | D |
| `rune-el` | Element trees (`El`), transactions (`Tx`), view contexts (`Cx`), memoization | n/a |
| `rune-runtime` | Retained UI tree, commit/layout/paint/scroll/input/selection runtime | n/a |
| `rune-runtime-a11y` | Platform-free accessibility tree builder, audit rules, DOM mirror, static HTML exporter | n/a |
| `rune-runtime-paint` | Frame paint pass, `PaintKeep` reuse, layer/quad caches, leaf painters | n/a |
| `rune-host` | Desktop host layer: `App`, window/overlay hosts, OS backends, frame pacing, input translation | n/a |
| `rune-shell` | Desktop shell integrations: clipboard, credentials, file dialogs, menus, native views, open URL, URL schemes, popups, printing, shortcuts, tray, taskbar, login items | n/a |
| `rune-motion` | Analytic springs, retargetable tracks, presence, layout and matched-geometry animation | T |
| `rune-layout` | Iterative SoA retained CSS layout engine (replaced `rune-taffy`) | n/a |
| `rune-present` | Presentation engine, retained-layer composition, frame timing | T |
| `rune-embed` | Drive a Rune tree from an external runtime via patches | – |
| `rune-devtools` | Headless tooling, inspect socket, telemetry, rewind capture, hot-reload support | n/a |
| `rune-preview` | Fixture-backed story preview bundles and diff engine | T |
| `rune-register` | Self-registration of stories, scenes and knob groups | D |
| `rune-knobs` | Live tuning values and the ⌃⌥⌘K panel | D |
| `rune-cli` | `rune new`, `rune dev`, `rune bundle`, `rune check`, `rune doctor` | – |
| `rune-psychoscript` | Sandboxed JS/TS scripting for Rune UIs | D |
| `rune-split-macro` | `#[rune::split]` WebAssembly code-splitting macro | n/a |

**Text, editing and fonts**

| Crate | What it does | opencode-rune |
|---|---|---|
| `rune-text` | GPU-free shaping, layout, font discovery, glyph rasterization, icons | D |
| `rune-text-fonts` | Font registration, OS discovery, fallback routing, WOFF2, bundled fonts | n/a |
| `rune-text-raster` | Glyph atlas, Windfoil outline filling, platform glyph rasterizers | n/a |
| `rune-text-types` | POD text styling, spans, direction, locale | n/a |
| `rune-font` | Pure-Rust SFNT/TTC/CFF/CFF2 reader, OpenType GDEF/GSUB/GPOS shaper, COLR/CPAL, CBDT, sbix | n/a |
| `rune-unicode` | Unicode properties, normalization, UAX #29/#14 segmentation, bidi data | n/a |
| `rune-edit` | Single-line and rich text editing, undo, IME composition, HTML import/export | T |
| `rune-justify` | Knuth–Plass paragraph justification | T |
| `rune-markdown` | `#![no_std]` CommonMark and GFM event parser | n/a |
| `rune-highlights` | Pierre's Highlights code highlighter, translated from WebAssembly to Rust | T |
| `rune-spell` | Platform spellcheck: Windows `ISpellChecker`, macOS `NSSpellChecker`, Linux Hunspell, web `spell.wasm` | T |
| `rune-hunspell` | Pure-Rust Hunspell engine | n/a |
| `rune-i18n` | Message catalogs checked at compile time, CLDR plurals, system languages | D |

**Components and themes**

| Crate | What it does | opencode-rune |
|---|---|---|
| `rune-kit` | Generic themable components; re-exports `rune-kit-core` | – (opencode-rune aliases `rune-kit-core` as `rune-kit`) |
| `rune-kit-core` | Component implementations: markdown, syntax, overlays, code editor, diff, tree, table, timeline, toast | D |
| `rune-headless` | Behaviour primitives: WAI-ARIA controls, roving focus, floating placement, overlay dismissal | T |
| `rune-mermaid` | Native Mermaid diagrams (17 types) | T (declared in workspace, no direct member use) |
| `rune-theme-opencode` (`themes/opencode`) | OpenCode's design tokens, fonts and icons as a `rune-kit` theme | D |
| `rune-fx` | Effect layers: glow, pulses, fire, motion blur, distortion | – (declared, unused) |
| `rune-light` | SDF soft shadows, bevels, god rays, radiance-cascade GI | – |

**Platform services**

| Crate | What it does | opencode-rune |
|---|---|---|
| `rune-a11y` | Owned accessibility tree and native bridges (macOS, UI Automation, AT-SPI2, Android); replaced AccessKit | n/a (pin used patched AccessKit) |
| `rune-notify` | System notifications: `UNUserNotificationCenter`, Windows toasts, `org.freedesktop.Notifications`/portal, web | D |
| `rune-update` | Self-updater: feeds, Ed25519 trust, `.tar.zst`, delta patches, OS install transactions | n/a (opencode-rune ships its own `features/updater`) |
| `rune-mac` | macOS helpers: remembered window frame, full screen, relaunch, notifications | D |
| `rune-transfer` | Clipboard, drag-and-drop codecs, OS byte transport | T |
| `rune-dbus` | Minimal synchronous D-Bus codec, SASL, signal watcher, object server | n/a |
| `rune-speech` | Text-to-speech (AVSpeechSynthesizer, SAPI 5, speech-dispatcher) | – |
| `rune-http` | Blocking HTTP/1.1 client with pluggable TLS (no TLS bundled) | n/a |
| `rune-url` | WHATWG URL parser | n/a |
| `rune-fs-watch` | File watcher and directory walker | n/a |

**Images, media and rendering**

| Crate | What it does | opencode-rune |
|---|---|---|
| `rune-image` | Content-addressed image decoding, mips, atlas, SVG/AVIF/JXL/EXR/HEIF, app icons | T |
| `rune-codecs` | PNG/APNG and GIF codecs | n/a |
| `rune-jpeg`, `rune-webp`, `rune-exr`, `rune-avif-parse` | JPEG, WebP, OpenEXR decoders; AVIF container parser | n/a |
| `rune-svg` | SVG parser, compiler, software rasterizer | n/a |
| `rune-vector` | Animated vector scene graph, Lottie loader | n/a |
| `rune-shape` | Vector shapes, paths, gradients, triangulation | n/a |
| `rune-media-av` | Video/audio playback, thumbnails, recording | n/a (pin had `rune-media`) |
| `rune-media-surface` | Zero-copy native video surfaces | n/a |
| `rune-audio` | Audio decoders (WAV, FLAC, Ogg, MP3, AAC, Vorbis, Opus) | n/a |
| `rune-gpu` | Direct GPU backends: Metal, DX12, Vulkan, WebGPU, Noop | T |
| `rune-render-core` | Instanced GPU renderer, partial damage, built-in shaders | n/a (pin had `rune-render`) |
| `rune-render-fx` | Offscreen compositor, backdrop blur, effect batching | n/a |
| `rune-paint` | 128-byte device-pixel paint ABI and shader constants | T |
| `rune-staging` | Per-frame GPU uploads through staging memory | T |
| `rune-cpu-boot` | Software rasterizer for first frame and GPU-less fallback | n/a |
| `rune-ref` | Scalar CPU reference renderer for differential tests | – |
| `rune-wgsl`, `rune-wgsl-gpu` | Pure-Rust WGSL parser/translator and its GPU hook | n/a |

**Windowing and OS bindings**

| Crate | What it does | opencode-rune |
|---|---|---|
| `rune-window` | First-party windowing: DPI, cursors, keyboard tables, window/event types, native macOS AppKit, Win32, Wayland, X11 and web backends (replaced `winit`) | n/a (pin used patched `winit`) |
| `rune-wayland` | Wayland client runtime over `dlopen(libwayland-client.so.0)` | n/a |
| `rune-x11` | X11 wire client over `dlopen(libxcb.so.1)` | n/a |
| `rune-xkb` | `dlopen` bindings to libxkbcommon | n/a |
| `rune-win32` | Win32 FFI bindings matching `windows-sys` 0.61.2 | n/a |
| `rune-win-com` | DXGI/D3D12/D3D11/DirectComposition COM vtables | n/a |
| `rune-objc` | Objective-C runtime, blocks, CoreFoundation bindings | n/a |
| `rune-vk-ffi` | Vulkan 1.0–1.3 FFI over `dlopen` | n/a |
| `rune-unix` | Unix syscall and dynamic-loading wrappers | n/a |

**Performance and diagnostics**

| Crate | What it does | opencode-rune |
|---|---|---|
| `rune-perf` | Bounded local performance recording | T |
| `rune-perf-monitor` | Live performance monitor | D |
| `procwatch` | In-process memory/CPU/open-file watcher with loopback JSON endpoint | D |
| `rune-log` | `#![no_std]` logging facade | n/a |

**Zero-dependency utility crates**

`rune-alloc`, `rune-base64`, `rune-brotli`, `rune-deflate`, `rune-zstd`, `rune-patch` (bidiff-compatible binary diff), `rune-json`, `rune-toml`, `rune-libm`, `rune-rand` (PRNGs, UUID v4), `rune-sha` (SHA-2, HMAC, HKDF), `rune-time` (clocks, RFC 3339). None existed at opencode-rune's pin.

Crates in opencode-rune's lockfile that no longer exist in Rune: `rune-media`, `rune-render`, `rune-taffy`, `rune-accesskit-{atspi-common,macos,unix,windows}`, `rune-tiny-skia-path`, plus the patched `wgpu-hal`, `winit`, `sctk-adwaita`, `parley_engine` and `naga`.

### 1.3 App bootstrapping

Verified on this machine: the files below compiled with `cargo +1.99.1 build` on x86_64 Linux against Rune `f89a243c`, and the binary rendered a headless frame with `--snap hello.png --scene on`. A visible window was not opened during this check.

`rust-toolchain.toml`, copied from Rune ([`rust-toolchain.toml`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/rust-toolchain.toml); opencode-rune uses the same channel):

```toml
[toolchain]
channel = "1.99.1"
components = ["clippy", "rustfmt"]
```

Rune's own file also adds `targets = ["wasm32-unknown-unknown"]`, which a desktop-only app can drop.

`Cargo.toml`:

```toml
[package]
name = "zune"
version = "0.0.0"
edition = "2024"
license = "Apache-2.0"
publish = false

[dependencies]
rune = { git = "https://github.com/anomalyco/rune", rev = "f89a243c4c26616d73d5c2773ac441ced71c4ae3" }
```

No `[patch.crates-io]` section is needed at this revision ([`crates/rune/README.md` "Depending on Rune"](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune/README.md#L18)). The git dependency enables `rune`'s `default` feature set, which includes `desktop-shell`, `dbus`, `x11`, `hunspell`, `spellcheck`, `text-edit`, `text-selection`, `virtual-list` and `embedded-fonts` ([`crates/rune/Cargo.toml` line 10](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune/Cargo.toml#L10)). Every Rune crate Zune adds (`rune-kit`, `rune-notify`, `rune-update`, ...) must use the same git URL and `rev`, or Cargo builds two copies ([`crates/rune/README.md` "From a mirror or without network"](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune/README.md#L29)). Rune is not on crates.io under `rune-ui` yet (crates.io returned "crate `rune-ui` does not exist"), and the crates.io name `rune` belongs to an unrelated project, so the git dependency is the only option.

`src/main.rs`, taken from [`examples/hello/src/main.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/examples/hello/src/main.rs) without its test module:

```rust
#![forbid(unsafe_code)]

use rune::tok::{self, motion, type_};
use rune::{AppSpec, Cx, El, col, el, text};

#[derive(Default)]
struct State {
    on: bool,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let label = text(if s.on { "Lights on" } else { "Lights off" })
        .font(type_::TITLE).color(t.text);
    let knob = el().key("knob").size(18.0, 18.0).radius(9.0).fill(t.knob)
        .absolute(if s.on { 18.0 } else { 2.0 }, 2.0);
    let switch = el().key("switch").role("switch").label("Lights").checked(s.on).focusable(true).size(38.0, 22.0).radius(11.0)
        .fill(if s.on { tok::accent(0, true) } else { t.control_off })
        .motion(motion::SNAPPY)
        .on_press(|s: &mut State| s.on = !s.on)
        .child(knob);
    col().w_full().h_full().center().gap(16.0).fill(t.bg).child(label).child(switch)
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[("on", |s| s.on = true)],
        ..AppSpec::new("Hello", (320.0, 200.0), State::default, view)
    });
}
```

Linux runtime packages: Rune `dlopen`s `libxkbcommon.so.0` and `libwayland-client.so.0`; install `libxkbcommon0 libwayland-client0` (plus `libxkbcommon-x11-0` and `mesa-vulkan-drivers` for X11/Xvfb) on Debian/Ubuntu ([`crates/rune/README.md` "Linux system packages"](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune/README.md#L63)). Windows MSVC builds use `rust-lld` via [`.cargo/config.toml`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/.cargo/config.toml); downstream apps need the same entry if they want to avoid `link.exe`.

Build profiles. With Cargo's default `dev` profile the debug binary above was 825 MB. Rune's workspace profiles ([`Cargo.toml`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/Cargo.toml)) are the reference:

```toml
[profile.dev]
debug = "line-tables-only"
split-debuginfo = "unpacked"
codegen-units = 32

[profile.dev.package."*"]
debug = false
codegen-units = 16

[profile.release]
opt-level = "s"
lto = "thin"
codegen-units = 1
strip = "symbols"
```

Rune keeps `rune-motion`, `rune-paint`, `rune-layout`, `rune-shape` and `rune-svg` at `opt-level = 3` inside `release`. opencode-rune instead builds all dependencies at `opt-level = 2` in `dev` (with `rune`, `rune-paint`, `rune-text`, `rune-image` at 3) and ships `release` with `lto = "fat"`, `codegen-units = 1`. Both repositories note that rustc 1.99.1 miscompiles a `#[derive(PartialEq)]` comparison at `opt-level = 1` on aarch64, so `opt-level = 1` should be avoided ([opencode-rune `Cargo.toml`](https://github.com/anomalyco/opencode-rune/blob/015fd9139798e77a7f8a1de9cf5e7d4be256acb8/Cargo.toml)).

### 1.4 Text capabilities

| Capability | Status at `f89a243c` | Source |
|---|---|---|
| Multi-line editable text | Built. `text_input(&state.body, style)` is multi-line by default; plain Return submits unless `.return_inserts_newline(true)`. `TextEdit` supports rich marks, pills, blocks, multi-caret and bounded undo. Backing store is a contiguous `String`; a rope is still "Target", and single-paragraph fields scale with buffer size. | [`crates/rune/README.md` "Text, editing, and key routing"](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune/README.md), [`crates/rune-edit/src/`](https://github.com/anomalyco/rune/tree/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-edit/src), [`PLAN.md` §9](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/PLAN.md) |
| IME, Wayland | `zwp_text_input_v3` | [`crates/rune-window/src/unix/wayland/seat/text_input.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-window/src/unix/wayland/seat/text_input.rs) |
| IME, X11 | XIM, with locale-modifier fallback from `XMODIFIERS`, `GTK_IM_MODULE`, `QT_IM_MODULE` (`@im=fcitx`, `@im=ibus`) and reconnects. Not mentioned in the README or PLAN. | [`crates/rune-window/src/unix/x11/xim/`](https://github.com/anomalyco/rune/tree/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-window/src/unix/x11/xim) |
| IME, macOS | `NSTextInputClient` | [`crates/rune-window/src/macos/view_ime.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-window/src/macos/view_ime.rs) |
| IME, Windows | IMM32 composition string, caret, attributes and clauses (no TSF code found under `win32/`) | [`crates/rune-window/src/win32/ime/`](https://github.com/anomalyco/rune/tree/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-window/src/win32/ime) |
| Text selection | `El::selectable(true)` on read-only text, across blocks; Cmd/Ctrl+A and Cmd/Ctrl+C copy. Inside `virtual_rows`, only built rows take part in selection. | [`crates/rune-el/src/el/text/selection.rs` line 22](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/text/selection.rs#L22), [`virtual_rows/builders.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/virtual_rows/builders.rs) |
| Clipboard, plain | One clipboard worker per process; backends for macOS, Windows, X11, Wayland data-control, and `wl_data_device` on compositors without data-control (GNOME) | [`crates/rune-transfer/src/clipboard.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-transfer/src/clipboard.rs) |
| Clipboard, rich | `ClipboardContent` carries HTML and RTF beside plain text. Pasted HTML passes through `sanitize_html`; on macOS RTF-only clipboards are converted to HTML. A text field still pastes plain text; the app reads the rich forms. `clipboard::revision()` is unavailable on Linux and web. | [`crates/rune-transfer/src/clipboard.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-transfer/src/clipboard.rs), [`examples/rich-clipboard/src/main.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/examples/rich-clipboard/src/main.rs) |
| Bidi/RTL | Bidi handling exists in `rune-text` (`paragraphs/`, `layout/shape.rs`, `measurer/hit.rs`), `rune-unicode` (`bidi_data.rs`), caret motion in `rune-edit` (`direction_keys.rs`) and a direction pre-pass in `rune-kit-core` markdown (`markdown/bidi.rs`). UAX #9 conformance of the current engine was not verified here; the old `parley_engine` patch that made `BidiTest.txt` pass was retired with Parley. | [`crates/rune-unicode/src/bidi_data.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-unicode/src/bidi_data.rs), [`crates/rune-text/src/paragraphs/mod.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-text/src/paragraphs/mod.rs) |
| Spellcheck | `El::spellcheck(true)`, off by default; Windows spell API, `NSSpellChecker`, and on Linux installed Hunspell dictionaries from `$XDG_DATA_HOME/hunspell`, `/usr/share/hunspell`, `/usr/share/myspell` and similar. `spellcheck_skip_range` excludes code spans or mentions. | [`crates/rune-el/src/el/text/selection/field.rs` line 12](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/text/selection/field.rs#L12), [`crates/rune-spell/src/linux.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-spell/src/linux.rs) |
| Color emoji fallback | Graphemes that draw as emoji route to the colour emoji font first (`Route::Emoji`, `is_emoji`). `rune-font` reads COLR/CPAL, CBDT and sbix. `Tx::set_emoji_family` overrides the family. | [`crates/rune-text-fonts/src/fonts/fallback.rs` line 171](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-text-fonts/src/fonts/fallback.rs#L171), [`crates/rune-font/src/bitmap/`](https://github.com/anomalyco/rune/tree/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-font/src/bitmap) |
| CJK fallback | System fallback loads lazily the first time a character is missing, asking DirectWrite, CoreText, or fontconfig in-process. Only Inter and IBM Plex Mono are bundled, so emoji and CJK depend on installed system fonts. | [`crates/rune-text-fonts/src/fonts/system_fonts.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-text-fonts/src/fonts/system_fonts.rs) |

### 1.5 Lists

Rune has a virtualized list in the element layer, not only in `rune-kit`.

- `El::virtualize(estimated_row_height)` windows the children of a growth stack inside a `.scroll(..)` viewport, but the view still builds every child ([`builders.rs` line 38](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/virtual_rows/builders.rs#L38)).
- `El::virtual_rows(count, estimated_row_height, key, build)` builds rows by index and only for the mounted window (viewport plus up to two viewports each side). Rows keep their measured heights by key; unvisited rows use the estimate; inserting or prepending keeps the reader's row in place; `Tx::scroll_into_view` reaches any row by key. Requires `.growth(GrowthSpec)` on the same element ([`builders.rs` line 103](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/virtual_rows/builders.rs#L103)). The doc example is a chat transcript with `ScrollSpec { stick_bottom: true }` and `memo(&m.id, m.revision, ..)` per row.
- Variable row heights: measured per key after first mount. Better first guesses come from `virtual_row_estimates(|s, i| height)` plus `virtual_row_estimates_version(v)` ([`estimates.rs` line 69](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/virtual_rows/estimates.rs#L69)). Related: `virtual_rows_key_with` (stack-buffer keys), `virtual_rows_version`, `virtual_rows_prefix_version`, `virtual_rows_append_only`, `virtual_overscan`, `on_visible_rows`, `virtual_selected_row`.
- `examples/hello-400k` is a size-optimized single-window app (lean release goal of 400 KiB); it does not use a list ([`main.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/examples/hello-400k/src/main.rs)).
- `examples/shelf-bench` is a 7,300-item virtualized image shelf using `virtual_rows_key_with` and `virtual_rows_version` with masonry strips ([`main.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/examples/shelf-bench/src/main.rs)).
- opencode-rune's session timeline uses `virtual_rows_key_with(n, 80.0, ..)`, `virtual_rows_version`, `virtual_row_estimates`, `ScrollSpec { stick_bottom: true }` and `tx.release_stick_bottom` ([`crates/session-view/src/timeline/mod.rs`](https://github.com/anomalyco/opencode-rune/blob/015fd9139798e77a7f8a1de9cf5e7d4be256acb8/crates/session-view/src/timeline/mod.rs)), with its own row-height estimator in `timeline/row_height.rs`.
- `rune-kit-core` also uses virtual rows in its tree view and sortable list (`tree/view.rs`, `sortable/virtual_rows/`).

Gaps: rows outside the window have no elements, so accessibility, Tab order, find-in-page through the element tree and text selection only see built rows. Handlers must locate items by key, not index.

### 1.6 Rich content

| Need | What Rune has | Source |
|---|---|---|
| Inline images in text | `text(..).inline_image(range, InlineImage::new(pixels, w, h, baseline))` draws an image in place of a byte range, on the baseline; usable for custom emoji. | [`crates/rune-el/src/el/pills.rs` line 181](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/pills.rs#L181) |
| Block images | `Pixels`, `ImageCache`. `ImageCache::url` fetches over the network only on web; on native it treats the URL as a file path. The app must download Zulip images itself (with auth) and hand Rune bytes. | [`crates/rune-image/src/from_url.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-image/src/from_url.rs) |
| Clickable links | `El::link(Link)` on byte ranges of text, with hand cursor, Tab stop and Enter/Space activation; `on_hover_offset`; `link_menu`. `Markdown::on_link` in rune-kit. | [`crates/rune-el/src/el/text/selection/links.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/text/selection/links.rs) |
| Code highlighting | `rune-kit-core` default feature `syntax` uses `rune-highlights` (the Cargo comment says 190 languages; `PLAN.md` says 80). | [`crates/rune-kit-core/Cargo.toml`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-kit-core/Cargo.toml) |
| Markdown | `rune-kit-core` `markdown` feature: headings, lists with task boxes, quotes, rules, links, GFM tables, diff fences, optional Mermaid and display math; streaming-safe. Raw HTML is dropped by default; `html_as_text` draws it as text. | [`crates/rune-kit-core/src/markdown.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-kit-core/src/markdown.rs) |
| Math | `rune-kit-core` `math` feature typesets closed ```` ```latex ```` and ```` ```math ```` fences with sandboxed RaTeX in `wasmi`, described as display math. | [`crates/rune-kit-core/Cargo.toml`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-kit-core/Cargo.toml) |
| Hover states | `El::on_hover`, `on_hover_change`, `on_hover_change_any` | [`crates/rune-el/src/el/layout/pointer.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/layout/pointer.rs) |
| Tooltips | `El::help(text)`: AppKit tooltip on macOS, Rune-drawn elsewhere; `help_when_truncated`, `help_delay`, `help_side`. `rune-kit-core` has `hover_card`. | [`crates/rune-el/src/el/help.rs` line 289](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-el/src/el/help.rs#L289) |
| Overlays and modals | `El::modal`, `modal_scope`; rune-kit overlays: `dialog`, `drawer`, `popover`, `popup_list`, `popup_menu`, `select`, `combobox`, `sheet`, `toast`, `menu`, `hover_card`. `App::overlay` for OS-level non-activating panels. | [`crates/rune-kit-core/src/overlays/`](https://github.com/anomalyco/rune/tree/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-kit-core/src/overlays) |
| HTML / rich-text widget | None for display. `rune-edit` has HTML import/export for clipboard round-trips (`crates/rune-edit/src/html.rs`), and `rune-runtime-a11y` exports static HTML, but nothing renders arbitrary HTML into an element tree. | [`crates/rune-edit/src/html.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-edit/src/html.rs) |
| Hosted native views | `El::native_view` places an app-owned `NSView`/`HWND`/X11 child/`wl_subsurface` in layout; the doc names `WKWebView` as an example. Rune does not ship a webview. | [`crates/rune-shell/src/native_view/mod.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-shell/src/native_view/mod.rs) |

### 1.7 Platform glue

| Feature | Linux (Wayland / X11) | macOS | Windows | Source |
|---|---|---|---|---|
| Tray / menubar | StatusNotifierItem + `com.canonical.dbusmenu` over `rune-dbus`; visible only where a tray host runs (KDE, waybar; GNOME needs an extension) | `NSStatusItem`; `Tray::new` on main thread | `Shell_NotifyIcon` on a hidden window; re-registers on `TaskbarCreated` | [`crates/rune-shell/src/tray.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-shell/src/tray.rs) |
| Native menus | `App::menu`, `Tx::popup_menu` | same | same | [`crates/rune/README.md`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune/README.md#L339) |
| Notifications (`rune-notify`) | `org.freedesktop.Notifications`, or the XDG portal inside Flatpak; clicks arrive only while the posting process runs; no reply text boxes | `UNUserNotificationCenter`; only a bundled `.app` with a bundle identifier reports `available` | Toasts under an `AppUserModelID` registered via `register` or `adopt`; with an activation scheme a click opens a URL on that scheme even if the app is closed | [`crates/rune-notify/src/lib.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-notify/src/lib.rs) |
| Keychain | Secret Service over D-Bus (needs `dbus` feature) | Keychain generic passwords | Credential Manager generic credentials | [`crates/rune-shell/src/credentials.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-shell/src/credentials.rs) |
| Deep links | `App::on_open_url`, `App::single_instance`; `AppHandle::register_url_scheme`/`claim_url_scheme` write a per-user `.desktop` entry and call `xdg-mime` | same callbacks; claim via `NSWorkspace setDefaultApplicationAtURL:` (macOS 12+, bundled app); `CFBundleURLTypes` in `Info.plist` | `HKCU\Software\Classes\<scheme>` | [`crates/rune-shell/src/open_url/scheme/mod.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-shell/src/open_url/scheme/mod.rs) |
| Auto-update (`rune-update`) | Detects AppImage, unpacked, `.deb`, `.rpm` installs | `.app` bundle swap, `Info.plist` generator | Staged swap, installer registry helpers | [`crates/rune-update/src/lib.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-update/src/lib.rs) |

Notes on maturity:

- Credentials: "the Windows backend has been exercised against the real Credential Manager ... The macOS/iOS Keychain, Android Keystore, and Linux Secret Service backends have been compiled and unit-tested behind internal seams, without live calls" ([`credentials.rs` line 50](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-shell/src/credentials.rs#L50)). Every call blocks and must run off the UI thread. Headless runs get an in-memory store.
- `rune-update` offers `StaticJsonFeed`, `GitHubReleasesFeed`, `ElectronYamlFeed` and `AnomalyFeed`, Ed25519-signed manifests with key rotation, `.tar.zst` unpacking and binary deltas. It is a separate crate, not re-exported by `rune`, and opencode-rune does not use it (it has its own `features/updater`), so it has no production user that could be found.
- opencode-rune uses `rune::credentials` ([`crates/opencode-plugin-runtime/src/secrets.rs`](https://github.com/anomalyco/opencode-rune/blob/015fd9139798e77a7f8a1de9cf5e7d4be256acb8/crates/opencode-plugin-runtime/src/secrets.rs)), `on_open_url` ([`apps/desktop/src/lib.rs`](https://github.com/anomalyco/opencode-rune/blob/015fd9139798e77a7f8a1de9cf5e7d4be256acb8/apps/desktop/src/lib.rs)) and `rune_notify` (`features/notifications`); no tray use was found.

What `zplatform` needs from outside Rune:

- TLS and an HTTP client. `rune-http` is blocking HTTP/1.1 with no bundled TLS or root store ([`crates/rune-http/src/lib.rs`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune-http/src/lib.rs)); opencode-rune uses `ureq` 3.4. Long-polling `GET /events` runs on a background thread.
- An HTML parser for Zulip's rendered `content` (Rune has none).
- Image download with Zulip auth headers (Rune's native `ImageCache::url` reads files only).
- Code signing, notarization and installers (the `rune` CLI has `rune bundle`; its signing coverage was not checked here).
- Nothing extra for tray, notifications, keychain, URL schemes or single-instance handoff; Rune covers those on all three desktops, with the maturity caveats above.

### 1.8 Recommended pin

| | opencode-rune pin | Rune `dev` HEAD |
|---|---|---|
| Commit | `d1bc8097ac0fc9231a1e20c6ba032f9107046232` | `f89a243c4c26616d73d5c2773ac441ced71c4ae3` |
| Date | 2026-12-13 07:47 UTC | 2026-12-20 00:02 UTC |
| Distance | — | 2,461 commits ahead, 0 behind (GitHub compare API) |
| Workspace crates under `crates/` | 37 | 94 |
| `[patch.crates-io]` needed downstream | `wgpu-hal`, `winit`, `sctk-adwaita`, `parley_engine`, `naga` (all from the Rune git rev) | none |
| Toolchain | 1.99.1 | 1.99.1 |

Breaking churn between the two, from Rune's commit log:

- 2026-12-15: native windowing backends replaced `winit` on macOS (`4ce12ae38`), web (`0ad281edb`), Linux/BSD (`9402e17ed`) and Windows (`1cea1088f`); vendored `winit` deleted (`aa81e3a7c`).
- 2026-12-15: AccessKit replaced by the owned `rune-a11y` on macOS (`5dca124e0`), Linux (`05577baf4`) and Windows (`62f3cd957`).
- 2026-12-15/16: vendored `sctk-adwaita`, `tiny-skia-path`, `usvg`, `resvg`, `tiny-skia` retired; Parley, `fontique` and `GlyphCache` retired from `rune-text` (`04405c01d`); vendored `wgpu`, `wgpu-hal`, `naga` deleted (`a91e271e9`).
- 2026-12-17/18: `rav1d` replaced by OS-native AVIF decoders (`b9008beaf`); full-runtime crates made optional behind `full-runtime` (`960d1abb4`); uber-shaders moved behind a feature (`54f4d97e6`).
- `rune-taffy` was replaced by `rune-layout`; `rune-render` split into `rune-render-core`/`rune-render-fx`; `rune-media` became `rune-media-av`.
- Rune has no git tags. `changelog/unreleased/` holds 3,634 entry files. The 2,461 commits between the two pins landed in under seven days.

Rune's own docs lag the code: [`crates/rune/README.md` line 270](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/crates/rune/README.md#L270) still says "Parley shapes and wraps text", [`PLAN.md`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/PLAN.md) still describes "Vendored `winit`", `wgpu` and AccessKit, and the `native_view` module doc refers to `winit::raw_window_handle`.

CI state: on `dev`, most commits run only a `gate` check. The full matrix runs on some commits, and on every full run inspected (`f89a243c`, `2d290c88`, `d58f7ea8`, `a2c59a47`) test shards failed: on `f89a243c` the four macOS shards failed while `check`, `wasm-check`, `ios`, `apk` and Android checks passed and `windows-check` and `clippy` were still running; on the earlier three, Linux, Windows and macOS shards all failed. No commit with a fully green full-matrix run was found among those inspected.

Recommendation for M0: pin `f89a243c4c26616d73d5c2773ac441ced71c4ae3`. It is the commit verified to build and render here, it needs no `[patch.crates-io]` entries, and it is on the post-`winit` architecture that all future Rune work targets, so later bumps will not have to cross the 2026-12-15 rewrite. The cost is that the native windowing, accessibility and text backends at this commit are four to five days old, while opencode-rune's `d1bc8097` has shipped in a product. Zune CI should build and smoke-test the pin on Linux, macOS and Windows before M0 closes. No `[patch.crates-io]` section is required:

```toml
[dependencies]
rune = { git = "https://github.com/anomalyco/rune", rev = "f89a243c4c26616d73d5c2773ac441ced71c4ae3" }
# Same URL and rev for every other Rune crate, for example:
# rune-kit = { git = "https://github.com/anomalyco/rune", rev = "f89a243c4c26616d73d5c2773ac441ced71c4ae3", features = ["markdown"] }
# rune-notify = { git = "https://github.com/anomalyco/rune", rev = "f89a243c4c26616d73d5c2773ac441ced71c4ae3" }
```

If Zune were to pin `d1bc8097` instead, it would need these entries, copied from opencode-rune:

```toml
[patch.crates-io]
wgpu-hal = { git = "https://github.com/anomalyco/rune", rev = "d1bc8097ac0fc9231a1e20c6ba032f9107046232" }
winit = { git = "https://github.com/anomalyco/rune", rev = "d1bc8097ac0fc9231a1e20c6ba032f9107046232" }
sctk-adwaita = { git = "https://github.com/anomalyco/rune", rev = "d1bc8097ac0fc9231a1e20c6ba032f9107046232" }
parley_engine = { git = "https://github.com/anomalyco/rune", rev = "d1bc8097ac0fc9231a1e20c6ba032f9107046232" }
naga = { git = "https://github.com/anomalyco/rune", rev = "d1bc8097ac0fc9231a1e20c6ba032f9107046232" }
```

[`scripts/check_rune_pins.py`](https://github.com/anomalyco/rune/blob/f89a243c4c26616d73d5c2773ac441ced71c4ae3/scripts/check_rune_pins.py) checks that all Rune lines share one URL and rev on each bump.

### 1.9 Early gaps for `docs/rune-gaps.md`

Grouped by the feature area each one blocks.

1. Message rendering. No HTML renderer. Zulip's `content` is server-rendered HTML ([§2.7](#27-server-rendered-message-html)); Zune needs its own HTML-to-`El` mapper for the class set Zulip emits. Requesting `apply_markdown=false` and using `rune-kit` Markdown would lose server-side mentions, emoji, linkifiers, image previews, thumbnails and KaTeX, so it is not a substitute.
2. Images. Native `ImageCache::url` does not do HTTP. Zune must fetch `/user_uploads/...` and thumbnails with `Authorization` and decode them through `Pixels`/`ImageCache`.
3. Math. Zulip sends KaTeX HTML; Rune has no KaTeX HTML renderer. The TeX source is in each `<annotation encoding="application/x-tex">`, which could feed `rune-kit-core`'s `math` feature, but that feature is described for display math fences only.
4. Selection across messages. Text selection and accessibility stop at the mounted window of `virtual_rows`.
5. Fonts. No bundled emoji or CJK font; Linux machines without Noto Color Emoji or a CJK font installed will show missing glyphs.
6. Keychain. Only the Windows backend has been tested against a real store; macOS Keychain and Linux Secret Service need live testing in Zune.
7. Notifications on macOS require a bundled `.app` with a bundle identifier, so unbundled `cargo run` builds will not show notifications. On Linux, notification clicks only arrive while the app runs.
8. Tray on GNOME requires a user-installed extension.
9. Auto-update. `rune-update` has no known production user; budget for testing it or using another updater.
10. Stability. Roughly 350 commits per day, no tags, test shards failing on `dev`, docs describing replaced components. Every bump needs a full three-OS build.
11. Large composer drafts: contiguous `String` buffer; fine for chat, slow for very large single paragraphs.
12. Windows IME uses IMM32 only.

---

## 2. Zulip API

API base path is `/api/v1/`. Authentication for API calls is HTTP Basic with `email:api_key` ([`zerver/lib/rest.py` line 193](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/rest.py#L193)).

### 2.1 Auth

**Password login.** `POST /api/v1/fetch_api_key` with `username` (usually the email; an LDAP username when LDAP is on) and `password`; returns the API key. Only works where EmailAuthBackend or LDAPAuthBackend is enabled. Clients should check `require_email_format_usernames` from `GET /server_settings` before validating the username as an email ([fetch-api-key](https://zulip.com/api/fetch-api-key)). There is also `POST /api/v1/jwt/fetch_api_key` ([`zproject/urls.py` line 899](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zproject/urls.py#L899)).

**Development login.** `POST /api/v1/dev_fetch_api_key` with `username` returns any user's key without a password, and `GET /api/v1/dev_list_users` lists users. Both are routed only in `zproject/dev_urls.py` ([line 119](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zproject/dev_urls.py#L119)); the docs say the endpoint "will always return an error in a Zulip production server" ([dev-fetch-api-key](https://zulip.com/api/dev-fetch-api-key)). The `docker-zulip` image is a production server, so this endpoint is not available for Zune's Docker fixtures.

**Browser SSO (Google, GitHub, SAML, OIDC, remote user).** The flow the mobile apps use, which is the only SSO flow that returns an API key:

1. `GET /server_settings` returns `external_authentication_methods`, a list of `{name, display_name, display_icon, login_url, signup_url}` sorted for display, for example `login_url: "/accounts/login/social/saml/idp_name"` ([get-server-settings](https://zulip.com/api/get-server-settings)). Routes: `accounts/login/social/<backend>`, `accounts/login/social/<backend>/<extra_arg>`, `accounts/login/sso/`, `accounts/login/jwt/` ([`zproject/urls.py` lines 631–639](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zproject/urls.py#L631)).
2. The client generates a one-time pad of `API_KEY_LENGTH * 2` = 64 hex characters (32 random bytes; `API_KEY_LENGTH = 32` in [`zerver/models/users.py` line 474](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/models/users.py#L474)) and opens `<realm_url><login_url>?mobile_flow_otp=<hex>` in a browser. `is_valid_otp` checks the length and hex digits ([`zerver/lib/mobile_auth_otp.py`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/mobile_auth_otp.py)).
3. After the IdP, `finish_mobile_flow` returns HTTP 302 with `Location: zulip://login?otp_encrypted_api_key=<hex>&email=<delivery_email>&user_id=<id>&realm=<realm_url>` ([`zerver/views/auth.py` lines 526–556](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/views/auth.py#L526)). The scheme and host `zulip://login` are hard-coded; a server can only remap the `realm` value through `REALM_MOBILE_REMAP_URIS`.
4. Decrypt: `otp_encrypted_api_key` is `hex(ascii(api_key)) XOR otp`, nibble by nibble. XOR it with the OTP and hex-decode to get the 32-character API key (`otp_encrypt_api_key` / `otp_decrypt_api_key` in `mobile_auth_otp.py`).
5. Documented at [zulip-urls#zulip-links-for-mobile-login](https://zulip.com/api/zulip-urls). That page says `user_id` was added in Zulip 5.0 (feature level 128); the API changelog lists it under feature level 108 ([`api_docs/changelog.md` line 3945](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/api_docs/changelog.md#L3947)).

The desktop variant, `desktop_flow_otp`, does not return an API key. `finish_desktop_flow` encrypts a one-time login token with AES-GCM (12-byte IV + ciphertext, hex) and renders `zerver/desktop_redirect.html`, whose token logs a browser session in through `log_into_subdomain` ([`zerver/views/auth.py` line 492](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/views/auth.py#L492)). The server also switches behaviour on a `ZulipElectron` User-Agent (`handle_desktop_flow`). It is meant for the Electron app's web session, not for an API client.

Consequence for Zune: SSO login needs a handler for `zulip://login`, not `zune://`. Options are registering the `zulip` scheme (which may collide with an installed official Zulip app on the same machine; how the official desktop app handles that scheme was not checked, since its repository is outside the sources for this report), or catching the redirect in an embedded browser view. Users can always copy their API key manually from settings ([api-keys](https://zulip.com/api/api-keys)).

### 2.2 Real-time events

**`POST /api/v1/register`** ([register-queue](https://zulip.com/api/register-queue)). Request parameters:

| Parameter | Meaning |
|---|---|
| `event_types` | JSON array of event types to queue. Omitted means all. Unsupported types are ignored. |
| `fetch_event_types` | Types whose initial state to return; defaults to `event_types`. |
| `narrow` | Filter on which messages produce events, e.g. `[["is","dm"]]`. Only filters messages the user already receives. |
| `client_capabilities` | Object of booleans; see below. |
| `apply_markdown` | Default `false`. `true` returns rendered HTML in message content. |
| `client_gravatar` | Default `true` when authenticated. If `true`, `avatar_url` is `null` for Gravatar users and the client computes the URL. |
| `slim_presence` | Default `false`; `true` keys presence by user ID in the modern format. Since feature level 263 the server assumes `true` (changelog line 2575). |
| `all_public_streams` | Receive message events from all public channels. |
| `include_subscribers` | `false`, `true`, or `"partial"` (feature level 412); with `partial` the server guarantees full `subscribers` only for channels under 250 subscribers. |
| `presence_history_limit_days` | Default 14 (feature level 288). |
| `idle_queue_timeout` | Seconds to keep an idle queue, or `"mobile"` (12 hours). Default 10 minutes, maximum 7 days (feature level 481). |

`client_capabilities` keys at this commit: `notification_settings_null`, `bulk_message_deletion` (FL 13), `user_avatar_url_field_optional` (FL 18), `stream_typing_notifications` (FL 58), `user_settings_object` (no effect since FL 439), `linkifier_url_template` (FL 176), `user_list_incomplete` (FL 232), `include_deactivated_groups` (FL 294), `archived_channels` (FL 315), `empty_topic_name` (FL 334), `simplified_presence_events` (FL 419), `individual_emoji_changes` (FL 491). Zune should send all of them as `true` and handle the modern formats.

Response fields relevant to the event loop: `queue_id`, `last_event_id`, `zulip_feature_level`, `event_queue_longpoll_timeout_seconds` (present when `realm` is fetched; new in FL 74; fallback 90 seconds), `idle_queue_timeout_secs` (FL 481), `max_message_id` (deprecated).

**`GET /api/v1/events`** ([get-events](https://zulip.com/api/get-events)) with `queue_id`, `last_event_id` (highest ID received and acknowledged) and `dont_block` (default `false`). Use `event_queue_longpoll_timeout_seconds` as the HTTP client timeout. Event IDs increase but are not consecutive. `DELETE /api/v1/events` with `queue_id` deletes a queue.

**Heartbeats.** The server sends a `heartbeat` event every minute when there is nothing else, to keep idle connections alive; clients only need the usual `last_event_id` accounting ([register-queue](https://zulip.com/api/register-queue)).

**Queue expiry.** A garbage-collected queue makes `GET /events` return HTTP 400 with:

```json
{
  "code": "BAD_EVENT_QUEUE_ID",
  "msg": "Bad event queue ID: fb67bf8a-c031-47cc-84cf-ed80accacda8",
  "queue_id": "fb67bf8a-c031-47cc-84cf-ed80accacda8",
  "result": "error"
}
```

([`zerver/openapi/zulip.yaml` line 31159](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/openapi/zulip.yaml#L31159)). Recovery, as documented: "re-initializing itself", meaning call `POST /register` again and replace all state derived from the old queue with the new initial state, then re-fetch message history for open views (the web app reloads). On a `restart` event the client may re-register to pick up new server capabilities, and both `restart` and `web_reload_client` docs require a random delay spread over five minutes or more. Clients that ship their own code should ignore `web_reload_client`.

**Event types and ops** (from the `GET /events` response schema in [`zerver/openapi/zulip.yaml`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/openapi/zulip.yaml), cross-checked against [`zerver/lib/event_types.py`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/event_types.py); 49 types, 91 schemas):

| Type | Ops |
|---|---|
| `alert_words` | — |
| `attachment` | `add`, `update`, `remove` |
| `channel_folder` | `add`, `update`, `reorder` |
| `custom_profile_fields` | — |
| `default_stream_groups` | — |
| `default_streams` | — |
| `delete_message` | — (bulk `message_ids` with `bulk_message_deletion`) |
| `device` | `add`, `remove`, `update` |
| `drafts` | `add`, `update`, `remove` |
| `has_google_meet_token`, `has_webex_token`, `has_zoom_token` | — |
| `heartbeat` | — |
| `invites_changed` | — |
| `message` | — (carries `flags`, and `local_message_id` for the sending queue) |
| `muted_topics` | — (legacy; replaced by `user_topic`) |
| `muted_users` | — |
| `navigation_view` | `add`, `update`, `remove` |
| `onboarding_steps` | — |
| `presence` | — |
| `reaction` | `add`, `remove` |
| `realm` | `update`, `update_dict`, `deactivated` |
| `realm_bot` | `add`, `update`, `remove`, `delete` |
| `realm_domains` | `add`, `change`, `remove` |
| `realm_emoji` | `add`, `update_one` (with `individual_emoji_changes`), `update` (legacy whole-set) |
| `realm_export`, `realm_export_consent` | — |
| `realm_filters` | — (no longer sent since FL 176) |
| `realm_linkifiers`, `realm_playgrounds` | — |
| `realm_user` | `add`, `update`, `remove` |
| `realm_user_settings_defaults` | `update` |
| `reminders` | `add`, `remove` |
| `restart` | — |
| `saved_snippets` | `add`, `update`, `remove` |
| `scheduled_messages` | `add`, `update`, `remove` |
| `stream` | `create`, `update`, `delete` |
| `submessage` | — |
| `subscription` | `add`, `remove`, `update`, `peer_add`, `peer_remove` |
| `typing` | `start`, `stop` |
| `typing_edit_message` | `start`, `stop` |
| `update_message` | — (includes `rendering_only` re-renders, e.g. finished thumbnails) |
| `update_message_flags` | `add`, `remove` |
| `url_embed_data` | — |
| `user_group` | `add`, `update`, `add_members`, `remove_members`, `add_subgroups`, `remove_subgroups`, `remove` |
| `user_settings` | `update` |
| `user_status` | — |
| `user_topic` | — |
| `web_reload_client` | — |

The `client_capabilities` prose calls the custom-emoji edit event `realm_emoji/edit`, but the schema and server send `op: "update_one"` ([`event_types.py` line 515](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/event_types.py#L515)).

### 2.3 History

**`GET /api/v1/messages`** ([get-messages](https://zulip.com/api/get-messages)):

| Parameter | Notes |
|---|---|
| `anchor` | Integer message ID, or `newest`, `oldest`, `first_unread` (oldest unread match, else newest), `date` (FL 445, with `anchor_date`) |
| `include_anchor` | Default `true` (FL 155) |
| `num_before`, `num_after` | Required unless `message_ids` is given |
| `narrow` | JSON list of `{operator, operand, negated}` |
| `message_ids` | Fetch specific IDs (FL 300); exclusive with the range parameters |
| `apply_markdown` | Default `true` here (unlike `/register`) |
| `client_gravatar` | Default `true` since FL 92 |
| `allow_empty_topic_name` | Default `false`; if `false` the server substitutes `realm_empty_topic_display_name` (FL 334) |
| `use_first_unread_anchor` | Deprecated since FL 1 |

The `max_message_id` description in `/register` tells clients to pass `"anchor": "latest"`, a value not in the documented anchor list; `newest` is the documented value.

**Narrow operators** accepted by the server ([`zerver/lib/narrow.py` lines 271–300](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/narrow.py#L271), [construct-narrow](https://zulip.com/api/construct-narrow)):

| Operator | Operand | Notes |
|---|---|---|
| `channel` | name or integer ID | FL 250; alias of legacy `stream` |
| `channels` | `public`, `web-public`, `archived` (FL 489) | FL 250; alias of legacy `streams` |
| `topic` | string; `realm_empty_topic_display_name` means empty topic | |
| `dm` | list of user IDs or emails (omit self except self-DM) | FL 177; `pm-with` and `pm_with` are legacy aliases |
| `dm-including` | user ID | FL 177; replaces `group-pm-with` (which returned only group DMs) |
| `sender` | email or integer ID | |
| `mentions` | integer user ID | FL 446 |
| `has` | `attachment`, `image`, `link`, `reaction` (FL 249) | [`narrow.py` line 351](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/narrow.py#L351) |
| `is` | `dm` (legacy `private`), `starred`, `unread`, `mentioned`, `alerted`, `resolved`, `followed` (FL 265), `muted` (FL 366) | |
| `in` | `home`, `all` | |
| `search` | full-text string | |
| `id` | message ID (number since FL 194) | |
| `with` | message ID | FL 271; resolves to the message's current conversation, survives topic moves |
| `near` | message ID | |

Narrows without a `channel`/`channels` operator search the user's personal history only.

### 2.4 Mutations and features

**Sending, `POST /api/v1/messages`** ([send-message](https://zulip.com/api/send-message)). Parameters: `type` (`"direct"`, or `"channel"`/`"stream"`; `"channel"` since FL 248, `"direct"` since FL 174, `"private"` deprecated), `to` (channel name or ID; list of user IDs or emails), `topic`, `content`, `queue_id`, `local_id`, `read_by_sender` (FL 236).

`queue_id` + `local_id` are not a deduplication mechanism. They exist for local echo: the server copies `local_id` into the `message` event as `local_message_id`, only for the client whose `queue_id` sent it, so that client replaces its echoed message instead of adding a second copy. Both are required together, and the server does not inspect `local_id` ([`zerver/openapi/zulip.yaml`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/openapi/zulip.yaml), [sending-messages developer docs](https://zulip.readthedocs.io/en/latest/subsystems/sending-messages.html)). The web app makes up a temporary float ID of the highest known message ID plus 0.01 so echoed messages sort at the bottom.

Server-side deduplication of retries is the `Idempotency-Key` header, new in Zulip 14.0 (feature level 529), which is unreleased (`main` only; latest release 13.5) ([http-headers](https://zulip.com/api/http-headers)):

- Value: a v4 UUID, hyphenated (quoted form accepted). Anything else gives 400 `INVALID_IDEMPOTENCY_KEY`.
- Scope: per user. Only `POST /messages` honours it; other endpoints ignore it.
- Retry with the same key after no response, a 5xx, `IDEMPOTENCY_KEY_IN_USE` (409, concurrent duplicate), or an auth/rate-limit error. After any other 4xx use a new key.
- Replays return the cached body and status. Parameters are not compared across reuse.

On servers below FL 529, Zune cannot tell the server to drop a duplicate; a retried send after a lost response can post twice. Matching `local_message_id` on the event stream is the only way to notice that the first attempt succeeded.

**Editing, `PATCH /api/v1/messages/{message_id}`** ([update-message](https://zulip.com/api/update-message)): `content`, `topic`, `stream_id`, `propagate_mode` (`change_one` default, `change_later`, `change_all`; only `change_one` with content-only edits), `send_notification_to_old_thread` (default `false`), `send_notification_to_new_thread` (default `true`), `prev_content_sha256` (FL 379; rejects the edit if the stored content hash differs). Content and channel cannot change in one request. Resolving a topic is a topic edit to `✔ {topic}` with `change_all`.

**Deleting, `DELETE /api/v1/messages/{message_id}`** ([delete-message](https://zulip.com/api/delete-message)): permanent; permission depends on realm settings.

**Reactions, `POST`/`DELETE /api/v1/messages/{message_id}/reactions`** ([add-reaction](https://zulip.com/api/add-reaction), [remove-reaction](https://zulip.com/api/remove-reaction)): `emoji_name`, optional `emoji_code` and `reaction_type` (`unicode_emoji` with dash-separated hex codepoints, `realm_emoji` with the custom emoji ID, `zulip_extra_emoji`). When voting on someone else's reaction, send their `emoji_code` and `reaction_type`.

**Uploads, `POST /api/v1/user_uploads`** ([upload-file](https://zulip.com/api/upload-file)): multipart file; response `url` (was `uri` before FL 272) and `filename` (FL 286). Size limit `max_file_upload_size_mib` from `/register`. Files of 25 MB or more may time out; `/api/v1/tus` implements tus resumable uploads (FL 296). The upload is private until a message links it.

**Profile picture, `POST`/`DELETE /api/v1/users/me/avatar`**: multipart field `file`; both answer `avatar_url`. The format comes from the part's content type or the filename extension. Size limit `MAX_AVATAR_FILE_SIZE_MIB` (default 5), not sent to clients. `realm_avatar_changes_disabled` in `/register` and `avatar_changes_disabled` in `realm` events say whether only administrators may change pictures. Each change gives a new URL and queues a `realm_user` event with it.

Fetching uploads: `/user_uploads/<realm_id>/<path>`, `/user_uploads/thumbnail/<realm_id>/<path>/<format>` and `/user_uploads/download/...` sit outside `/api/v1/` but accept the API's `Authorization` header, skipping rate limiting ([`zproject/urls.py` lines 784–808](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zproject/urls.py#L784), [`zerver/lib/rest.py` line 170](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/rest.py#L170)). A legacy `?api_key=` query parameter is also accepted for these routes. `GET /api/v1/user_uploads/<realm_id>/<path>` returns a temporary unauthenticated URL under `/user_uploads/temporary/<token>/<filename>`, valid for `SIGNED_ACCESS_TOKEN_VALIDITY_IN_SECONDS` (default 60 s), to be used immediately and not stored ([get-file-temporary-url](https://zulip.com/api/get-file-temporary-url)). Use it when handing a file to an external program that cannot send headers.

**Typing, `POST /api/v1/typing`** ([set-typing-status](https://zulip.com/api/set-typing-status)): `op` (`start`/`stop`), `type` (`direct` default, `channel`/`stream`), `to` (user ID list, direct only), `stream_id` and `topic` (channel only; FL 215). Resend `start` every `server_typing_started_wait_period_milliseconds`. Message-edit typing is `POST /api/v1/messages/{message_id}/typing` (FL 351; path form since FL 361) ([`zproject/urls.py` line 463](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zproject/urls.py#L463)). The changelog entry for FL 361 reads as if the rename went the other way; the route table and endpoint docs agree on the path form.

**Read flags.** `POST /api/v1/messages/flags` with `messages` (IDs), `op` (`add`/`remove`), `flag` ([update-message-flags](https://zulip.com/api/update-message-flags)). `POST /api/v1/messages/flags/narrow` (FL 155) with `anchor`, `include_anchor`, `num_before`, `num_after` (server may lower them), `narrow`, `op`, `flag`; include `is:unread` when marking read ([update-message-flags-for-narrow](https://zulip.com/api/update-message-flags-for-narrow)). Flags: `read`, `starred`, `collapsed`, `hide_link_previews` (FL 510) are user-settable; `mentioned`, `stream_wildcard_mentioned`, `topic_wildcard_mentioned` (FL 224), `has_alert_word`, `historical` are server-set; `wildcard_mentioned` is deprecated. The old `mark_all_as_read`, `mark_stream_as_read` and `mark_topic_as_read` endpoints are deprecated.

**Topic visibility, `POST /api/v1/user_topics`** (FL 170) ([update-user-topic](https://zulip.com/api/update-user-topic)): `stream_id`, `topic`, `visibility_policy` = 0 none, 1 muted, 2 unmuted, 3 followed (followed added at FL 219). Replaces deprecated `PATCH /users/me/subscriptions/muted_topics`.

**Subscriptions.** `GET /api/v1/users/me/subscriptions`, `POST /api/v1/users/me/subscriptions` (`subscriptions` as a list of `{name}`, creating missing channels; `principals`; `authorization_errors_fatal`), `DELETE /api/v1/users/me/subscriptions`, and `POST /api/v1/users/me/subscriptions/properties` with `subscription_data` items `{stream_id, property, value}` for personal settings such as `color`, `is_muted`, `pin_to_top` and notification overrides ([subscribe](https://zulip.com/api/subscribe), [update-subscription-settings](https://zulip.com/api/update-subscription-settings)).

**Drafts** (FL 87): `GET /api/v1/drafts`, `POST /api/v1/drafts` (`drafts` JSON list), `PATCH /api/v1/drafts/{draft_id}`, `DELETE /api/v1/drafts/{draft_id}`; synced to other clients through `drafts` events, and only when the user's `enable_drafts_synchronization` setting is on ([create-drafts](https://zulip.com/api/create-drafts)).

**Submessages (polls and todo lists).** Not in the OpenAPI spec. `POST /api/v1/submessage` with `message_id`, `msg_type` and `content` (a JSON string) ([`zproject/urls.py` line 446](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zproject/urls.py#L446), [`zerver/views/submessage.py`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/views/submessage.py)). A message whose content starts with `/poll` or `/todo` becomes a widget (`valid_widget_types = ["poll", "todo"]`, [`zerver/lib/widget.py` line 29](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/widget.py#L29)); the initial state and every later submessage arrive in the message's `submessages` array and as `submessage` events. Payloads validated by the server ([`zerver/lib/validator.py` lines 486–567](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/validator.py#L486)):

- Poll: `{"type":"vote","key":str,"vote":1|-1}`, `{"type":"question","question":str}` (author only), `{"type":"new_option","option":str,"idx":int}`.
- Todo: `{"type":"new_task","key":int,"task":str,"desc":str,"completed":bool}`, `{"type":"strike","key":str}`, `{"type":"new_task_list_title","title":str}` (author only).

Clients rebuild widget state by replaying submessages in order and must tolerate malformed data ([widgets developer docs](https://zulip.readthedocs.io/en/latest/subsystems/widgets.html)).

### 2.5 `GET /api/v1/server_settings` and `zulip_feature_level`

`GET /server_settings` is unauthenticated and returns `zulip_feature_level`, `zulip_version`, `zulip_merge_base`, `push_notifications_enabled`, `is_incompatible`, `email_auth_enabled`, `require_email_format_usernames`, `realm_url` (FL 257; `realm_uri` deprecated), `realm_name`, `realm_icon`, `realm_description`, `realm_web_public_access_enabled`, `authentication_methods` (deprecated) and `external_authentication_methods` ([get-server-settings](https://zulip.com/api/get-server-settings)). A missing `zulip_feature_level` means 0. The same field is in the `/register` response.

Release to feature level, from [`api_docs/changelog.md`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/api_docs/changelog.md) ("No changes; feature level used for Zulip X release" entries):

| Release | `zulip_feature_level` |
|---|---|
| 8.0 | 237 |
| 9.0 | 277 ([line 2436](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/api_docs/changelog.md#L2436)) |
| 9.1 | no changelog section (no API changes recorded) |
| 9.2 | 278 (with a backport from 287) |
| 10.0 | 371 ([line 1419](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/api_docs/changelog.md#L1419)) |
| 10.1 | 372 |
| 11.0 | 421 ([line 950](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/api_docs/changelog.md#L950)) |
| 12.0 | 498 ([line 337](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/api_docs/changelog.md#L337)) |
| 12.1 | 500 |
| 12.4 | 501 |
| 13.0 | 517 ([line 127](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/api_docs/changelog.md#L127)) |
| 13.1–13.5 | no separate sections; latest release is 13.5 ([`version.py` line 18](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/version.py#L18)) |
| `main` (14.0-dev) | 531 ([`version.py` line 36](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/version.py#L36)) |

Gates Zune will hit:

| Feature | FL | First release |
|---|---|---|
| `POST /user_topics` | 170 | 7.0 |
| `type: "direct"` for send/typing | 174 | 7.0 |
| `dm`, `dm-including`, `is:dm` operators | 177 | 7.0 |
| unread `count`/`mentions` respect unmuted and followed topics | 213 | 8.0 |
| typing `stream_id` parameter | 215 | 8.0 |
| `followed` visibility policy | 219 | 8.0 |
| `stream_wildcard_mentioned`, `topic_wildcard_mentioned` flags | 224 | 8.0 |
| `read_by_sender` | 236 | 8.0 |
| `type: "channel"` for send/typing | 248 | 9.0 |
| `has:reaction` | 249 | 9.0 |
| `channel`, `channels` narrow operators | 250 | 9.0 |
| "stream" renamed "channel" in strings | 255 | 9.0 |
| `realm_url` | 257 | 9.0 |
| `is:followed` | 265 | 9.0 |
| `with` operator | 271 | 9.0 |
| upload response `url` | 272 | 9.0 |
| `server_thumbnail_formats`, thumbnails, `data-original-dimensions` | 273–276 | 9.0 |
| `include_deactivated_groups` capability | 294 | 10.0 |
| tus resumable uploads | 296 | 10.0 |
| `message_ids` on `GET /messages` | 300 | 10.0 |
| `archived_channels` capability | 315 | 10.0 |
| empty topic names, `empty_topic_name`, `allow_empty_topic_name` | 334 | 10.0 |
| message-edit typing | 351/361 | 10.0 |
| `is:muted` | 366 | 10.0 |
| `"(no topic)"` read as empty topic | 370 (send), 372 (typing) | 10.0, 10.1 |
| `prev_content_sha256` | 379 | 11.0 |
| `include_subscribers: "partial"` | 412 | 11.0 |
| `simplified_presence_events` | 419 | 11.0 |
| legacy settings events removed | 439 | 12.0 |
| `anchor: "date"` | 445 | 12.0 |
| `mentions` operator | 446 | 12.0 |
| `idle_queue_timeout` | 481 | 12.0 |
| `channels:archived` | 489 | 12.0 |
| `individual_emoji_changes` | 491 | 12.0 |
| `hide_link_previews` flag | 510 | 13.0 |
| `Idempotency-Key` | 529 | 14.0 (unreleased) |

Recommended minimum: `zulip_feature_level >= 277` (Zulip 9.0). At 277 Zune can always use `channel`/`channels`, `dm`, `with`, `type: "channel"`/`"direct"`, `POST /user_topics` with `followed`, the split wildcard-mention flags, `realm_url` and thumbnails. Features above 277 (empty topics at 334, tus at 296, `message_ids` at 300, `prev_content_sha256` at 379, `simplified_presence_events` at 419, `idle_queue_timeout` at 481, `individual_emoji_changes` at 491, `Idempotency-Key` at 529) need runtime checks against the reported level. Client capabilities are safe to send to older servers, which ignore unknown keys.

### 2.6 Unread-count rules

`unread_msgs` is present in `/register` when both `message` and `update_message_flags` are in `event_types` ([register-queue](https://zulip.com/api/register-queue)). It covers the 50,000 most recent unread messages:

| Field | Shape |
|---|---|
| `count` | Integer: unread DMs (1:1 and group) plus unread channel messages that are not muted |
| `pms` | `[{other_user_id, sender_id (deprecated alias), unread_message_ids}]`; `other_user_id` is the user's own ID for self-DMs |
| `streams` | `[{stream_id, topic, unread_message_ids}]` for subscribed channels, including muted channels and topics |
| `huddles` | `[{user_ids_string, unread_message_ids}]`, IDs sorted numerically and comma-joined, including the current user |
| `mentions` | IDs of unread messages with a direct or group mention, plus unread non-muted wildcard mentions |
| `old_unreads_missing` | `true` if more than 50,000 unreads were truncated |

The server computes them in [`zerver/lib/message.py`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/message.py): `is_row_muted` ([line 1021](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/message.py#L1021)) and `aggregate_unread_data` ([line 1200](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/message.py#L1200)). The rule for a channel message, in order:

1. Channel muted and topic policy is unmuted (2) or followed (3): not muted.
2. Channel muted otherwise: muted.
3. Channel not muted and topic policy muted (1): muted.
4. Otherwise: not muted.

`count = len(pms) + len(unmuted channel messages) + len(huddles)` ([line 1209](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/message.py#L1209)). Flags: a message is unread when it lacks `read`. `mentioned` always adds the message to `mentions`; `stream_wildcard_mentioned` or `topic_wildcard_mentioned` add it only when the message is not muted by the rule above (DM wildcard mentions always count). `has_alert_word` is not counted ("TODO: Add support for alert words here"). Messages from muted users are never unread, so no muted-user rule is needed. 1:1 DMs are now stored as `DIRECT_MESSAGE_GROUP` recipients server-side but still reported under `pms` for groups of one or two users.

The web app's per-channel counter ([`web/src/unread.ts`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/web/src/unread.ts), `get_stream_count_info`) uses the same order: topic unmuted-or-followed counts as unmuted; topic muted counts as muted; channel muted counts as muted; otherwise unmuted. It also keeps a separate `followed_count`, and "streams with unmuted mentions" excludes muted topics and non-unmuted topics in muted channels. For Zune to match web exactly, `zmodel` should track per (channel, topic) unread sets, apply that order with live `user_topic` and `subscription` (`is_muted`) events, and update on `message`, `update_message_flags` (`read` add/remove), `update_message` (topic and channel moves change the bucket), and `delete_message` events.

### 2.7 Server-rendered message HTML

Sources: the renderer in [`zerver/lib/markdown/__init__.py`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/markdown/__init__.py) and [`fenced_code.py`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/markdown/fenced_code.py), the 212 expected outputs in [`zerver/tests/fixtures/markdown_test_cases.json`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/tests/fixtures/markdown_test_cases.json), and [message-formatting](https://zulip.com/api/message-formatting).

Tags in fixture output: `p`, `br`, `strong`, `em`, `del`, `code`, `pre`, `blockquote`, `h1`–`h6`, `ul`, `ol` (with `start`), `li`, `a` (`href`, `title`), `table`, `thead`, `tbody`, `tr`, `th`, `td`, `div`, `span`, `img`, `video`, `audio`, `time`, and MathML `math`, `semantics`, `mrow`, `mi`, `mo`, `mn`, `msub`, `msup`, `mtext`, `annotation`.

| Feature | HTML |
|---|---|
| Prose, headings, lists, tables | Plain tags above, no classes. Tables are `<table><thead><tr><th>…</th></tr></thead><tbody><tr><td>…</td></tr></tbody></table>`. |
| Inline code | `<code>…</code>` |
| Quote blocks and quote-and-reply | `<blockquote>…</blockquote>`. Quote-and-reply is client-generated Markdown `@_**Name\|id** [said](link):` followed by a ```` ```quote ```` fence ([`web/src/compose_reply.ts`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/web/src/compose_reply.ts)), so it renders as a silent mention, a link and a `<blockquote>`; there is no dedicated class. |
| Links | `<a href="…">`, sometimes with `title` |
| User mention | `<span class="user-mention" data-user-id="31">@Example User</span>`; silent: class `user-mention silent`, no `@` |
| Channel wildcard | `<span class="user-mention channel-wildcard-mention" data-user-id="*">@channel</span>` |
| Topic wildcard | `<span class="topic-mention">@topic</span>` |
| Group mention | `<span class="user-group-mention" data-user-group-id="17">@support</span>`; silent: `user-group-mention silent`; deactivated groups render silent ([line 1760](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/markdown/__init__.py#L1760)) |
| Channel link | `<a class="stream" data-stream-id="9" href="/#narrow/channel/9-announce">#announce</a>` (`data-stream-id` deprecated) |
| Topic link | `<a class="stream-topic" data-stream-id="9" href="/#narrow/channel/9-announce/topic/…/with/214">#announce &gt; …</a>`; empty topic shows `<em>{realm_empty_topic_display_name}</em>` |
| Message link | `<a class="message-link" href="/#narrow/channel/…/near/214">#announce &gt; topic @ 💬</a>` |
| Code block | `<div class="codehilite" data-code-language="Python"><pre><span></span><code>…</code></pre></div>`; tokens are Pygments short classes. Zulip's stylesheet ([`web/styles/pygments.css`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/web/styles/pygments.css)) styles `bp c c1 ch cm cp cpf cs dl err esc fm g gd ge ges gh gi go gp gr gs gt gu hll il k kc kd kn kp kr kt l ld m mb mf mh mi mo n na nb nc nd ne nf ni nl nn no nt nv nx o ow p pm py s s1 s2 sa sb sc sd se sh si sr ss sx vc vg vi vm w x`. No language class on the `div`; the language is in `data-code-language`. |
| KaTeX | `<span class="katex-display">` (display) wrapping `<span class="katex"><span class="katex-mathml"><math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><semantics>…<annotation encoding="application/x-tex">TEX</annotation></semantics></math></span><span class="katex-html" aria-hidden="true">…</span></span>`. Inside `katex-html`: `base`, `strut`, `mord`, `mbin`, `mrel`, `mop`, `mopen`, `mclose`, `mpunct`, `mspace`, `msupsub`, `vlist`, `vlist-r`, `vlist-s`, `vlist-t`, `vlist-t2`, `pstrut`, `sizing`, `reset-size6`, `size3`, `mtight`, `mathnormal`, `text`, `op-symbol`, `small-op`, with inline `style` heights. Errors: `<span class="tex-error">`. |
| Spoiler | `<div class="spoiler-block"><div class="spoiler-header">…</div><div class="spoiler-content" aria-hidden="true">…</div></div>` ([`fenced_code.py` line 587](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/markdown/fenced_code.py#L587)) |
| Unicode emoji | `<span aria-label="smile" class="emoji emoji-1f604" role="img" title="smile">:smile:</span>`; multi-codepoint as `emoji-1f937-200d-2640`; `role`/`aria-label` missing on messages older than Zulip 1.9.2 |
| Custom emoji | `<img alt=":name:" class="emoji" src="/user_avatars/2/emoji/images/….png" title="name">`; built-in `:zulip:` uses `/static/generated/emoji/images/emoji/unicode/zulip.png` |
| Uploaded image preview | `<div class="message_inline_image"><a href="/user_uploads/…" title="…"><img data-original-dimensions="1920x1080" data-original-content-type="image/png" src="/user_uploads/thumbnail/…/840x560.webp"></a></div>`; pending: `img.image-loading-placeholder`; optional `data-transcoded-image`, `data-animated` |
| Markdown image syntax | `<img class="inline-image" alt="…" data-original-src="/user_uploads/…" src="/user_uploads/thumbnail/…">`, may sit inside any block (FL 437; uploads only since FL 467) |
| Video | `<div class="message_inline_image message_inline_video"><a href="…"><video preload="metadata" src="…"></video></a></div>` |
| YouTube / oEmbed video | `div.youtube-video.message_inline_image` and `div.embed-video.message_inline_image` (the `a` carries `data-id` with provider HTML; do not render it) |
| Audio | `<audio controls preload="metadata" src="…" title="…">`, optional `data-original-url` (FL 405) |
| Link embed | `<div class="message_embed"><a class="message_embed_image" href="…" style="background-image: url(&quot;…&quot;)"></a><div class="data-container"><div class="message_embed_title"><a href="…" title="…">…</a></div><div class="message_embed_description">…</div></div></div>`; the image URL is only in the inline `style` ([lines 664–700](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/markdown/__init__.py#L664)) |
| Global time | `<time datetime="2017-06-05T22:30:00Z">2017-06-05T22:30</time>`; invalid input renders as escaped text `&lt;time:…&gt;` since FL 451 |
| Legacy markup to prune | `div.message_inline_ref`, `div.message_inline_image_title`, `desc.message_inline_image_desc` (Dropbox previews before FL 395) |
| Widgets | No server HTML container. `/poll` and `/todo` content renders as an ordinary `<p>`; the widget comes from `submessages`. `widget-content` appears only in the web client's CSS ([`web/styles/widgets.css`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/web/styles/widgets.css)). |

Relative URLs (`/user_uploads/…`, `/user_avatars/…`, `/#narrow/…`) resolve against the realm URL. Thumbnail formats come from `server_thumbnail_formats`; replace the last path component to pick a size. External images and videos are proxied through camo URLs. Thumbnail completion arrives as `update_message` with `rendering_only: true`.

### 2.8 Docker dev server

Current packaging ([`compose.yaml`](https://github.com/zulip/docker-zulip/blob/81357a5eeb5f2d829a5246021ae589e7476f7392/compose.yaml)): image `ghcr.io/zulip/zulip-server:13.5-0`, with `zulip/zulip-postgresql:14`, `memcached:alpine`, `rabbitmq:4.2` and `redis:alpine`. Image tags are fully pinned `<zulip-version>-<docker-revision>`; there are no floating tags ([versioning](https://zulip.readthedocs.io/projects/docker/en/latest/reference/versioning.html)). GHCR tags exist from 11.5 onward (`ghcr-11.5-*`, `ghcr-11.6-*`, `12.0-0` … `13.5-0`). Zulip 11.x and earlier shipped as `zulip/docker-zulip` on Docker Hub, now end-of-life ([`docs/how-to/compose-upgrading-from-legacy.md`](https://github.com/zulip/docker-zulip/blob/81357a5eeb5f2d829a5246021ae589e7476f7392/docs/how-to/compose-upgrading-from-legacy.md)); testing against the 9.0 floor therefore needs the legacy image (git tags `9.0-0` … `9.4-0`) and its older compose layout.

Setup for a disposable server, following [`docs/how-to/compose-getting-started.md`](https://github.com/zulip/docker-zulip/blob/81357a5eeb5f2d829a5246021ae589e7476f7392/docs/how-to/compose-getting-started.md):

1. `cp compose.override.yaml.example compose.override.yaml` and set `SETTING_EXTERNAL_HOST` (a hostname, not an IP; add it to `/etc/hosts` if it is not in DNS) and `SETTING_ZULIP_ADMINISTRATOR`. Provide the six secrets (`ZULIP__POSTGRES_PASSWORD`, `ZULIP__MEMCACHED_PASSWORD`, `ZULIP__RABBITMQ_PASSWORD`, `ZULIP__REDIS_PASSWORD`, `ZULIP__SECRET_KEY`, `ZULIP__EMAIL_PASSWORD`) in `.env` ([`compose.override.yaml.example`](https://github.com/zulip/docker-zulip/blob/81357a5eeb5f2d829a5246021ae589e7476f7392/compose.override.yaml.example)).
2. TLS: omitting `CERTIFICATES` serves plain HTTP on port 80 and expects proxy headers (`X-Forwarded-Proto: https`). For direct local HTTP against Docker 13.5-0, set `TRUST_GATEWAY_IP: "True"` and send `X-Forwarded-Proto: https` from the client (or put a loopback reverse proxy in front of port 80). `DISABLE_HTTPS=True` is rejected by 13.5-0 ("replaced by CERTIFICATES in 12.x"). For HTTPS, `CERTIFICATES: self-signed` serves port 443 with a 10-year self-signed certificate that the client must trust ([`docs/how-to/compose-ssl.md`](https://github.com/zulip/docker-zulip/blob/81357a5eeb5f2d829a5246021ae589e7476f7392/docs/how-to/compose-ssl.md)).
3. `compose.yaml` publishes host ports 25, 80 and 443. To use other host ports, replace the list with `ports: !override` in the override file; redeclaring `ports:` without `!override` appends and still binds 80 ([`docs/how-to/compose-ports.md`](https://github.com/zulip/docker-zulip/blob/81357a5eeb5f2d829a5246021ae589e7476f7392/docs/how-to/compose-ports.md)).
4. `docker compose pull`, `docker compose run --rm zulip app:init` (ends with `=== End Initial Configuration Phase ===`), then `docker compose up zulip --wait`.
5. Management commands run through the repo's [`manage.py`](https://github.com/zulip/docker-zulip/blob/81357a5eeb5f2d829a5246021ae589e7476f7392/manage.py) wrapper: `docker compose exec -u zulip zulip /home/zulip/deployments/current/manage.py "$@"`.

Seeding without a browser. The getting-started guide uses `generate_realm_creation_link`, which needs a browser. For scripts, Zulip ships `create_realm` ("available as an alternative for situations where one wants to script the realm creation process") and `create_user` ([`zerver/management/commands/create_realm.py`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/management/commands/create_realm.py), [`create_user.py`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/management/commands/create_user.py), arguments in [`zerver/lib/management.py` line 144](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/zerver/lib/management.py#L144)). `--password-file` is preferred over `--password`, and the file must exist inside the container:

```sh
# realm at the root domain, first user becomes owner (options must precede positionals)
./manage.py create_realm --string-id "" --password-file /tmp/pw1 "Zune Test" owner@zune.test "Owner One"
# second user in that realm (-r takes the realm's string id; "" for the root domain)
./manage.py create_user -r "" second@zune.test "User Two" --password-file /tmp/pw2
```

Then fetch keys over the API with `POST /api/v1/fetch_api_key` (`username`, `password`), since `dev_fetch_api_key` does not exist in production images. EmailAuthBackend is the default backend (`ZULIP_AUTH_BACKENDS="${ZULIP_AUTH_BACKENDS:-EmailAuthBackend}"` in [`entrypoint.sh` line 62](https://github.com/zulip/docker-zulip/blob/81357a5eeb5f2d829a5246021ae589e7476f7392/entrypoint.sh#L62)). Confirmed against `ghcr.io/zulip/zulip-server:13.5-0`: putting options after `"Zune Test"` fails argparse with "unrecognized arguments", `-r ""` creates the second user in the root realm, `./manage.py list_realms` prints the root realm's string ID as `""`, and every API endpoint returns HTTP 500 until a realm exists.

---

## 3. Licensing and trademark

### 3.1 Apache-2.0 obligations for reused Zulip material

Zulip is Apache-2.0 ([`LICENSE`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/LICENSE)). Its [`NOTICE`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/NOTICE) reads "Copyright 2012–2015 Dropbox, Inc., 2015–2021 Kandra Labs, Inc., and contributors" and points to [`docs/THIRDPARTY`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/docs/THIRDPARTY), a Debian-format copyright file listing per-path licenses (Lucide/Feather icons under ISC/MIT, notification sounds under CC-BY-3.0 and CC0-1.0, `tools/check-thirdparty` under GPL-2.0+).

If Zune copies Zulip code, CSS, icons or emoji images, Apache-2.0 §4 requires: shipping a copy of the license; prominent notices in each modified file stating it was changed; keeping copyright, patent, trademark and attribution notices from the source; and including Zulip's `NOTICE` text in Zune's own NOTICE or documentation. Per-file third-party licenses in `docs/THIRDPARTY` apply to whatever files are taken; Zune must not copy `tools/check-thirdparty` (GPL-2.0+). Calling the Zulip API and parsing its HTML does not copy Zulip code and triggers none of this.

Emoji data and images:

- Zulip builds its emoji from the npm packages `emoji-datasource-google` and `emoji-datasource-twitter` ([`package.json`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/package.json), [`tools/setup/emoji/build_emoji`](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/tools/setup/emoji/build_emoji)). `docs/THIRDPARTY` lists `static/generated/emoji/images/emoji/unicode/*` as "Copyright: Google, Inc. License: Apache-2.0". Name mappings in `tools/setup/emoji/emoji_names.py` are Zulip's own (Apache-2.0).
- iamcal/emoji-data (source of `emoji-datasource-*`): MIT, "Copyright (c) 2013 Cal Henderson" ([`LICENSE`](https://github.com/iamcal/emoji-data/blob/e77759c296ed37beb0dbd63908b43d8619509c6d/LICENSE)). Its README states Apple images are "not licensed for commercial usage", Google/Noto images are Apache-2.0, Twitter images are CC-BY 4.0, and Facebook images "have no clear licensing"; it recommends the "clean" spritesheets to avoid fallback images ([`README.md`](https://github.com/iamcal/emoji-data/blob/e77759c296ed37beb0dbd63908b43d8619509c6d/README.md)). Zulip's `build_emoji` notes that emoji-datasource fills missing images from Apple's set and replaces them with Google's.
- Noto Emoji: fonts under OFL-1.1, tools and most image resources under Apache-2.0 ([`googlefonts/noto-emoji` README](https://github.com/googlefonts/noto-emoji/blob/3f09871afd5de7289104b2feb6192f5c196af32a/README.md)).
- Twemoji: code MIT, graphics CC-BY 4.0; the project accepts attribution in an About section ([`jdecked/twemoji` README](https://github.com/jdecked/twemoji/blob/b6b55fef1e8636b540a6d016a4729ca8cdf2e60b/README.md)).
- Unicode character data inside Rust crates such as `unicode-normalization` is under Unicode-3.0, already noted in Rune's notices.

For Zune: prefer system emoji fonts at runtime (no redistribution). If images are bundled, use Google/Noto images (Apache-2.0, include NOTICE) or Twemoji graphics (CC-BY 4.0, attribution in About), and never Apple images.

### 3.2 Trademark

`https://zulip.com/policies/trademark` returns HTTP 404. The policy index at [zulip.com/policies](https://zulip.com/policies/) links only to Terms of Service, Privacy Policy, Acceptable Use (rules), subprocessors and an accessibility report. The zulip/zulip repository has no trademark policy file: `templates/corporate/policies/` contains `index.md`, `privacy.md`, `rules.md`, `subprocessors.md`, `terms.md`, two pre-2022 versions and `web-app-accessibility-report.md`, and GitHub's commit history shows no file at `templates/corporate/policies/trademark.md`.

What the sources do say:

- Apache-2.0 §6: "This License does not grant permission to use the trade names, trademarks, service marks, or product names of the Licensor, except as required for reasonable and customary use in describing the origin of the Work and reproducing the content of the NOTICE file" ([`LICENSE` line 139](https://github.com/zulip/zulip/blob/195f97894e70bf57735ae278d47d9c2eff813591/LICENSE#L139)).
- The [Terms of Service](https://zulip.com/policies/terms) cover Zulip Cloud and ask users to "abide by all copyright notices, trademark rules" in content accessed through the Services; they contain no naming rules for third-party clients.

So there is no published source confirming that "Zune — a client for Zulip" is permitted, or setting rules for icons. Describing compatibility in words ("a client for Zulip") is the "reasonable and customary use" Apache-2.0 §6 leaves open, but that is a reading of the license, not a policy statement from Kandra Labs. Zune should not use the Zulip logo or a derivative in its icon without written permission, and should ask Kandra Labs for confirmation of the product name before a public release.

URL schemes are not trademark-governed by any cited source. `zune://` is free for Zune's own deep links. The SSO callback, however, is fixed by the server at `zulip://login` ([§2.1](#21-auth)), so `zune://` cannot replace it.

---

## 4. Contradictions with the initial plan

The initial project brief is not in this repository; the items below compare primary sources with the assumptions stated in the Scout task that commissioned this report.

1. Patched crates. The task expects "required `[patch.crates-io]` overrides" and asks to check "patched/vendored crates". At the recommended pin Rune needs none and ships no vendored forks. Only the older opencode-rune pin needs five patches.
2. Crate names. `rune-kit` is a thin wrapper; the components live in `rune-kit-core`, which opencode-rune depends on directly (as `rune-kit`). Windowing is `rune-window` plus `rune-wayland`, `rune-x11`, `rune-xkb`, `rune-win32`, `rune-objc`; there is no `winit`. Clipboard, tray, credentials and URL schemes live in `rune-shell` and `rune-transfer`, not in separate crates. Layout is `rune-layout` (not Taffy, as `PLAN.md` still says). Text shaping is first-party `rune-text`/`rune-font` (not Parley, as the README still says).
3. `rune-a11y`, `rune-font`, `rune-markdown` and `rune-update` did not exist at opencode-rune's pin, so opencode-rune cannot be evidence for them; `rune-update` has no known production user.
4. `rune-markdown` is only a parser. Rendering lives in `rune-kit-core`'s `markdown` feature, and Zulip delivers HTML, which no Rune crate renders.
5. Rich content. No HTML or rich-text display widget exists in Rune. Native image loading from URLs is not implemented (file paths only).
6. Keychain. The task frames keychain access as something `zplatform` might need from third-party crates. Rune provides it on all three desktops (`rune::credentials`), though only the Windows backend has been tested against a real store.
7. Deep links and SSO. The task pairs SSO with a custom URL scheme callback. The server hard-codes the callback as `zulip://login`; a `zune://` callback is impossible without server changes. The `desktop_flow_otp` variant returns a session token, not an API key.
8. `dev_fetch_api_key` for fixtures. It exists only on development servers; `docker-zulip` is a production image, so fixtures must use `create_realm`/`create_user` plus `fetch_api_key`.
9. Docker image. Current packaging is `ghcr.io/zulip/zulip-server` (12.0+ on GHCR, 11.5+ with `ghcr-` tags). The Docker Hub `zulip/docker-zulip` image is end-of-life and is the only source of 9.x/10.x images for floor testing.
10. Deduplication. `queue_id` + `local_id` do not deduplicate sends; they tag the echo. Real deduplication is the `Idempotency-Key` header at feature level 529, which is in no released Zulip version yet.
11. Widgets. The task lists `widget-content` as a server-rendered container. The server emits no widget HTML; `widget-content` is a web-client CSS class. Polls and todo lists come from `submessages`.
12. Language classes on code blocks. Zulip puts the language in `data-code-language` on `div.codehilite`, not in a CSS class.
13. Trademark. The policy URL in the task returns 404 and no trademark policy exists in Zulip's repository or policy index, so naming and icon rules cannot be confirmed from primary sources.
14. Platform support details. X11 IME exists (XIM) even though Rune's README and PLAN list only Wayland; Windows IME is IMM32 only; GNOME needs an extension for tray icons; macOS notifications need a bundled app.
15. Release numbering. Zulip's latest release is 13.5 (feature level 517) and `main` is 14.0-dev at feature level 531, beyond the "11.0+" range the task anticipates.

Discrepancies inside the primary sources, noted for whoever implements against them:

- `user_id` in the `zulip://login` redirect: [zulip-urls](https://zulip.com/api/zulip-urls) says feature level 128, the changelog says 108.
- `realm_emoji` edit event: prose says `edit`, the schema and server send `update_one`.
- `max_message_id` doc mentions `"anchor": "latest"`; the documented value is `newest`.
- Changelog FL 361 wording reverses the direction of the message-edit typing rename.
- Rune `PLAN.md` says 80 highlight languages; `rune-kit-core/Cargo.toml` says 190.
