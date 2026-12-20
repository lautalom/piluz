//! Fuzzes `zrender::parse_zulip_html`.
//!
//! Each input is used twice:
//! 1. The whole input, decoded lossily as UTF-8, is the HTML; the realm URL is fixed.
//! 2. The input is split at the first newline: the first line is the realm URL and the rest is
//!    the HTML. This exercises URL resolution against arbitrary, often invalid, realms.
//!
//! Beyond "never panics", every link and media URL in the result must be `http(s)`, `mailto`,
//! empty (pending image placeholder) or realm-relative.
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
use zrender::{Block, Inline, RenderDoc, parse_zulip_html};

const REALM: &str = "https://chat.zune.test";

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
    let mut urls = Vec::new();
    collect_urls(&doc, &mut urls);
    for url in urls {
        assert!(is_safe_url(url), "unsafe URL {url:?} for realm {realm:?}");
    }
}

fn is_safe_url(url: &str) -> bool {
    url.is_empty()
        || url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("mailto:")
        || (url.starts_with('/') && !url.starts_with("//") && !url.starts_with("/\\"))
        || url.starts_with('#')
}

fn collect_urls<'a>(doc: &'a RenderDoc, out: &mut Vec<&'a str>) {
    for block in &doc.blocks {
        block_urls(block, out);
    }
}

fn block_urls<'a>(block: &'a Block, out: &mut Vec<&'a str>) {
    match block {
        Block::Paragraph(inlines) | Block::Heading { inlines, .. } => inline_urls(inlines, out),
        Block::Quote(blocks) => blocks.iter().for_each(|b| block_urls(b, out)),
        Block::Spoiler { header, content } => {
            inline_urls(header, out);
            content.iter().for_each(|b| block_urls(b, out));
        }
        Block::List { items, .. } => items.iter().flatten().for_each(|b| block_urls(b, out)),
        Block::Table { headers, rows } => {
            headers.iter().for_each(|c| inline_urls(c, out));
            rows.iter().flatten().for_each(|c| inline_urls(c, out));
        }
        Block::Image { src, href, .. } | Block::Video { src, href } => {
            out.push(src);
            out.extend(href.as_deref());
        }
        Block::Audio { src, original_url } => {
            out.push(src);
            out.extend(original_url.as_deref());
        }
        Block::LinkEmbed {
            href, image_url, ..
        } => {
            out.push(href);
            out.extend(image_url.as_deref());
        }
        Block::CodeBlock { .. } | Block::MathDisplay { .. } | Block::Rule => {}
    }
}

fn inline_urls<'a>(inlines: &'a [Inline], out: &mut Vec<&'a str>) {
    for inline in inlines {
        match inline {
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => inline_urls(c, out),
            Inline::Link { href, content, .. } => {
                out.push(href);
                inline_urls(content, out);
            }
            Inline::ChannelLink { href, .. }
            | Inline::TopicLink { href, .. }
            | Inline::MessageLink { href, .. } => out.push(href),
            Inline::CustomEmoji { src, .. } | Inline::InlineImage { src, .. } => out.push(src),
            Inline::Text(_)
            | Inline::Code(_)
            | Inline::Mention { .. }
            | Inline::UnicodeEmoji { .. }
            | Inline::Timestamp { .. }
            | Inline::MathInline { .. }
            | Inline::LineBreak => {}
        }
    }
}
