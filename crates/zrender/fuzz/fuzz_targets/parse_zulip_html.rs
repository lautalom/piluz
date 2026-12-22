//! Fuzzes `zrender::parse_zulip_html`.
//!
//! Each input is used twice:
//! 1. The whole input, decoded lossily as UTF-8, is the HTML; the realm URL is fixed.
//! 2. The input is split at the first newline: the first line is the realm URL and the rest is
//!    the HTML. This exercises URL resolution against arbitrary, often invalid, realms.
//!
//! Beyond "never panics", the result must satisfy:
//!
//! - Link URLs are `http(s)`, `mailto`, or realm-relative. Media URLs are `http(s)`,
//!   realm-relative, or empty (pending image placeholder), never `mailto`.
//! - No URL embeds a username or password, and no URL contains a control character or a bidi
//!   control (U+200E, U+200F, U+061C, U+202A to U+202E, U+2066 to U+2069).
//! - Single-token fields (`alt`, link `title`, labels, emoji names, code language and text)
//!   contain no bidi control, and no text anywhere contains a bidi override.
//! - Output size, counted in nodes plus characters with each URL as one unit, is at most
//!   [`AMPLIFICATION`] times the input length plus [`SLACK`].
//! - Canary text and links inside a dropped element (`PRUNED_CLASSES`, `<template>`,
//!   `<noframes>`, `<svg>`, `<object>`) or a `data-id` attribute, appended after the input,
//!   never reach the output, even when the markup inside the element tries to close it early.
//!
//! Run with `cargo +nightly fuzz run parse_zulip_html` from `crates/zrender/fuzz`. Without
//! nightly, a coverage-guided build (no AddressSanitizer) works on stable; `--target` keeps the
//! flags off build scripts:
//!
//! ```sh
//! RUSTFLAGS="-Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4 \
//!   -Cllvm-args=-sanitizer-coverage-inline-8bit-counters \
//!   -Cllvm-args=-sanitizer-coverage-pc-table -Cllvm-args=-sanitizer-coverage-trace-compares \
//!   -Cdebug-assertions -Coverflow-checks" \
//!   cargo build --release --target x86_64-unknown-linux-gnu
//! mkdir -p /tmp/zrender-corpus && cp corpus/parse_zulip_html/* /tmp/zrender-corpus/
//! target/x86_64-unknown-linux-gnu/release/parse_zulip_html /tmp/zrender-corpus -max_len=8192
//! ```
//!
//! The seed corpus in `corpus/parse_zulip_html/` holds a copy of every file in
//! `crates/zrender/tests/fixtures/` (kept in sync by the `golden` test with
//! `UPDATE_SNAPSHOTS=1`) plus `*.seed` inputs in the split realm/HTML form.

#![no_main]

use libfuzzer_sys::fuzz_target;
use zrender::{Block, CodeSpan, Inline, parse_zulip_html};

const REALM: &str = "https://chat.zune.test";

/// Output units allowed per input byte. Legitimate markup stays near one unit per byte; the
/// highest ratio comes from emoji spans whose name falls back to their text (two copies).
const AMPLIFICATION: usize = 8;
/// Fixed allowance so tiny inputs such as `<hr>` or `<p>a</p>` pass.
const SLACK: usize = 64;

/// Returns the tokenizer to the data state from any attribute, tag, comment, or doctype state
/// an arbitrary input can end in, so the canary markup after it is parsed as markup. Raw-text
/// states (`<script>`, `<textarea>`, `<plaintext>`, ...) are left alone: their bodies are
/// dropped, which is what the canary check expects.
const RESET: &str = "\"'>\"'>-->";
const PRUNED_CANARY: &str = "ZQPRUNEDCANARY";
const DATA_ID_CANARY: &str = "ZQDATAIDCANARY";

fuzz_target!(|data: &[u8]| {
    let whole = String::from_utf8_lossy(data);
    check(&whole, REALM);

    if let Some(split) = data.iter().position(|&b| b == b'\n') {
        let realm = String::from_utf8_lossy(&data[..split]);
        let html = String::from_utf8_lossy(&data[split + 1..]);
        check(&html, &realm);
    }
});

fn check(html: &str, realm: &str) {
    let doc = parse_zulip_html(html, realm);
    let _ = doc.plain_text();
    let _ = doc.is_empty();
    let _ = doc.clone() == doc;
    let mut walk = Walk::default();
    for block in &doc.blocks {
        walk.block(block);
    }
    let limit = AMPLIFICATION * (html.len() + realm.len()) + SLACK;
    assert!(
        walk.units <= limit,
        "output of {} units exceeds {limit} for {} input bytes",
        walk.units,
        html.len() + realm.len()
    );
    check_canaries(html, realm);
}

fn check_canaries(html: &str, realm: &str) {
    let plain = format!("{html}{RESET}");
    let before = format!("{:?}", parse_zulip_html(&plain, realm));
    if before.contains(PRUNED_CANARY)
        || before.contains(&PRUNED_CANARY.to_ascii_lowercase())
        || before.contains(DATA_ID_CANARY)
    {
        // The input spells a canary itself.
        return;
    }
    let canaries = format!(
        concat!(
            "<div class=\"youtube-video message_inline_image\">",
            "<a data-id=\"{d}\" href=\"https://v.test/\" title=\"t\"><img src=\"/t.png\"></a></div>",
            "<span class=\"message_inline_ref\">{p}</span>",
            "<div class=\"message_inline_image_title\"><p>{p}</p></div>",
            "<p class=\"message_inline_image_desc\"><code>{p}</code></p>",
            "<ul><li class=\"message_inline_ref\">{p}</li><li>i</li></ul>",
            "<table><tbody class=\"message_inline_ref\"><tr><td>{p}</td></tr></tbody>",
            "<tr class=\"message_inline_image_title\"><td>{p}</td></tr>",
            "<tr><td class=\"message_inline_image_desc\">{p}</td><td>c</td></tr>",
            "<td class=\"message_inline_ref\">{p}</td></table>",
            // Start and end tags inside a dropped element that would close an element around it.
            "<p><noframes><p>{p}</p></noframes></p>",
            "<p><noframes></p><p>{p}</p></noframes></p>",
            "<ul><li><template><li>{p}</li></template></li></ul>",
            "<table><tr><td><template><td>{p}</td></template></td></tr></table>",
            "<ul><li><div class=\"message_inline_ref\"><li>{p}</li></div></li></ul>",
            "<div><template></div><a href=\"https://{p}.test\">{p}</a></template></div>",
            "<p><svg></p><a href=\"https://{p}.test\">{p}</a></svg></p>",
            "<p><object></p><p>{p}</p></object></p>",
        ),
        d = DATA_ID_CANARY,
        p = PRUNED_CANARY,
    );
    let doc = parse_zulip_html(&format!("{plain}{canaries}"), realm);
    let after = format!("{doc:?}");
    assert!(
        !after.contains(PRUNED_CANARY)
            // URL parsing lowercases the host of a canary link.
            && !after.contains(&PRUNED_CANARY.to_ascii_lowercase())
            && !after.contains(DATA_ID_CANARY),
        "canary leaked for realm {realm:?}: {after}"
    );
}

fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn is_bidi_control(c: char) -> bool {
    is_bidi_override(c) || matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}')
}

fn is_realm_relative(url: &str) -> bool {
    (url.starts_with('/') && !url.starts_with("//") && !url.starts_with("/\\"))
        || url.starts_with('#')
}

/// True unless an `http(s)` URL has `@` in its authority.
fn has_no_userinfo(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return true;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    !rest[..authority_end].contains('@')
}

fn assert_clean_url(url: &str) {
    assert!(has_no_userinfo(url), "URL with userinfo {url:?}");
    assert!(
        !url.chars().any(|c| c.is_control() || is_bidi_control(c)),
        "URL with control character {url:?}"
    );
}

#[derive(Default)]
struct Walk {
    units: usize,
}

impl Walk {
    fn link(&mut self, url: &str) {
        assert_clean_url(url);
        assert!(
            url.starts_with("https://")
                || url.starts_with("http://")
                || url.starts_with("mailto:")
                || is_realm_relative(url),
            "unsafe link URL {url:?}"
        );
        self.units += 1;
    }

    fn media(&mut self, url: &str) {
        assert_clean_url(url);
        assert!(
            url.is_empty()
                || url.starts_with("https://")
                || url.starts_with("http://")
                || is_realm_relative(url),
            "unsafe media URL {url:?}"
        );
        self.units += 1;
    }

    fn text(&mut self, text: &str) {
        assert!(
            !text.contains(is_bidi_override),
            "bidi override in text {text:?}"
        );
        self.units += 1 + text.len();
    }

    fn token(&mut self, text: &str) {
        assert!(
            !text.contains(is_bidi_control),
            "bidi control in single-token field {text:?}"
        );
        self.units += 1 + text.len();
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            self.block(block);
        }
    }

    fn block(&mut self, block: &Block) {
        self.units += 1;
        match block {
            Block::Paragraph(inlines) | Block::Heading { inlines, .. } => self.inlines(inlines),
            Block::CodeBlock { language, spans } => {
                if let Some(language) = language {
                    self.token(language);
                }
                for CodeSpan { text, class } in spans {
                    self.token(text);
                    if let Some(class) = class {
                        self.text(class);
                    }
                }
            }
            Block::Quote(blocks) => self.blocks(blocks),
            Block::List { items, .. } => {
                for item in items {
                    self.units += 1;
                    self.blocks(item);
                }
            }
            Block::Table { headers, rows } => {
                for cell in headers {
                    self.units += 1;
                    self.inlines(cell);
                }
                for row in rows {
                    self.units += 1;
                    for cell in row {
                        self.units += 1;
                        self.inlines(cell);
                    }
                }
            }
            Block::Spoiler { header, content } => {
                self.inlines(header);
                self.blocks(content);
            }
            Block::Image { src, href, alt, .. } => {
                self.media(src);
                if let Some(href) = href {
                    self.link(href);
                }
                self.token(alt);
            }
            Block::Video { src, href } => {
                self.media(src);
                if let Some(href) = href {
                    self.link(href);
                }
            }
            Block::Audio { src, original_url } => {
                self.media(src);
                if let Some(url) = original_url {
                    self.link(url);
                }
            }
            Block::LinkEmbed {
                href,
                title,
                description,
                image_url,
            } => {
                self.link(href);
                self.text(title);
                self.text(description);
                if let Some(url) = image_url {
                    self.media(url);
                }
            }
            Block::MathDisplay { tex } => self.text(tex),
            Block::Rule => {}
        }
    }

    fn inlines(&mut self, inlines: &[Inline]) {
        for inline in inlines {
            self.inline(inline);
        }
    }

    fn inline(&mut self, inline: &Inline) {
        self.units += 1;
        match inline {
            Inline::Text(t) => self.text(t),
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => self.inlines(c),
            Inline::Code(t) => self.token(t),
            Inline::Link {
                href,
                title,
                content,
            } => {
                self.link(href);
                if let Some(title) = title {
                    self.token(title);
                }
                // A link without visible text shows its URL; count that as the URL's unit.
                match content.as_slice() {
                    [Inline::Text(t)] if t == href => {}
                    _ => self.inlines(content),
                }
            }
            Inline::Mention { label, .. } => self.token(label),
            Inline::ChannelLink { href, label, .. }
            | Inline::TopicLink { href, label, .. }
            | Inline::MessageLink { href, label } => {
                self.link(href);
                self.token(label);
            }
            Inline::UnicodeEmoji {
                codepoints,
                name,
                fallback,
            } => {
                self.text(codepoints);
                self.token(name);
                self.text(fallback);
            }
            Inline::CustomEmoji { name, src } => {
                self.token(name);
                self.media(src);
            }
            Inline::InlineImage { src, alt } => {
                self.media(src);
                self.token(alt);
            }
            Inline::Timestamp { iso, display } => {
                self.text(iso);
                self.text(display);
            }
            Inline::MathInline { tex } => self.text(tex),
            Inline::LineBreak => {}
        }
    }
}
