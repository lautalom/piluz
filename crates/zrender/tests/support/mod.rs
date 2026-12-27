//! Shared helpers for the `zrender` integration tests.

#![allow(dead_code)]

pub mod json;

use std::fs;
use std::path::{Path, PathBuf};

use zrender::{Block, CodeSpan, Inline, RenderDoc};

/// Realm URL used for fixtures that do not declare their own.
pub const DEFAULT_REALM: &str = "https://chat.zune.test";

pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub fn fixtures_dir() -> PathBuf {
    crate_dir().join("tests/fixtures")
}

pub fn snapshots_dir() -> PathBuf {
    crate_dir().join("tests/snapshots")
}

pub fn fuzz_corpus_dir() -> PathBuf {
    crate_dir().join("fuzz/corpus/parse_zulip_html")
}

/// True when `UPDATE_SNAPSHOTS=1`: goldens are rewritten instead of compared.
pub fn update_mode() -> bool {
    std::env::var_os("UPDATE_SNAPSHOTS").is_some_and(|v| v == "1")
}

pub struct Fixture {
    pub name: String,
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub html: String,
    pub realm: String,
}

/// Every `tests/fixtures/*.html` file, sorted by name.
///
/// A fixture may start with `<!-- realm: URL -->` to override [`DEFAULT_REALM`]; the tokenizer
/// drops the comment, so it never reaches the rendered output.
pub fn fixtures() -> Result<Vec<Fixture>, String> {
    let dir = fixtures_dir();
    let entries = fs::read_dir(&dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "html"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            let html = String::from_utf8_lossy(&bytes).into_owned();
            let realm = html
                .strip_prefix("<!-- realm:")
                .and_then(|rest| rest.split_once("-->"))
                .map(|(realm, _)| realm.trim().to_owned())
                .unwrap_or_else(|| DEFAULT_REALM.to_owned());
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(Fixture {
                name,
                path,
                bytes,
                html,
                realm,
            })
        })
        .collect()
}

#[derive(serde::Serialize)]
struct Snapshot<'a> {
    realm: &'a str,
    plain_text: String,
    doc: &'a RenderDoc,
}

/// Deterministic pretty JSON for a fixture's rendered document.
pub fn render_snapshot(realm: &str, doc: &RenderDoc) -> Result<String, String> {
    json::to_pretty_string(&Snapshot {
        realm,
        plain_text: doc.plain_text(),
        doc,
    })
    .map_err(|e| e.to_string())
}

/// Compares `actual` with the golden file at `path`, or rewrites it in update mode.
/// Returns a description of the mismatch on failure.
pub fn check_golden(path: &Path, actual: &str) -> Result<(), String> {
    if update_mode() {
        let current = fs::read_to_string(path).ok();
        if current.as_deref() != Some(actual) {
            fs::write(path, actual).map_err(|e| format!("write {}: {e}", path.display()))?;
        }
        return Ok(());
    }
    let expected = fs::read_to_string(path).map_err(|e| {
        format!(
            "{}: missing golden ({e}); run with UPDATE_SNAPSHOTS=1",
            path.display()
        )
    })?;
    if expected == actual {
        return Ok(());
    }
    let first_diff = expected
        .lines()
        .zip(actual.lines())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| expected.lines().count().min(actual.lines().count()));
    Err(format!(
        "{}: snapshot differs from line {}\n  expected: {}\n  actual:   {}\nrun with UPDATE_SNAPSHOTS=1 to accept",
        path.display(),
        first_diff + 1,
        expected.lines().nth(first_diff).unwrap_or("<end of file>"),
        actual.lines().nth(first_diff).unwrap_or("<end of file>"),
    ))
}

/// Every URL the document would hand to the UI as a link or media target.
pub fn urls(doc: &RenderDoc) -> Vec<String> {
    let mut out = Vec::new();
    for block in &doc.blocks {
        block_urls(block, &mut out);
    }
    out
}

fn block_urls(block: &Block, out: &mut Vec<String>) {
    match block {
        Block::Paragraph(inlines) | Block::Heading { inlines, .. } => inline_urls(inlines, out),
        Block::Quote(blocks)
        | Block::Spoiler {
            content: blocks, ..
        } => {
            if let Block::Spoiler { header, .. } = block {
                inline_urls(header, out);
            }
            blocks.iter().for_each(|b| block_urls(b, out));
        }
        Block::List { items, .. } => items.iter().flatten().for_each(|b| block_urls(b, out)),
        Block::Table { headers, rows } => {
            headers.iter().for_each(|c| inline_urls(c, out));
            rows.iter().flatten().for_each(|c| inline_urls(c, out));
        }
        Block::Image { src, href, .. } | Block::Video { src, href } => {
            out.push(src.clone());
            out.extend(href.clone());
        }
        Block::Audio { src, original_url } => {
            out.push(src.clone());
            out.extend(original_url.clone());
        }
        Block::LinkEmbed {
            href, image_url, ..
        } => {
            out.push(href.clone());
            out.extend(image_url.clone());
        }
        Block::CodeBlock { .. } | Block::MathDisplay { .. } | Block::Rule => {}
    }
}

fn inline_urls(inlines: &[Inline], out: &mut Vec<String>) {
    for inline in inlines {
        match inline {
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => inline_urls(c, out),
            Inline::Link { href, content, .. } => {
                out.push(href.clone());
                inline_urls(content, out);
            }
            Inline::ChannelLink { href, .. }
            | Inline::TopicLink { href, .. }
            | Inline::MessageLink { href, .. } => out.push(href.clone()),
            Inline::CustomEmoji { src, .. } | Inline::InlineImage { src, .. } => {
                out.push(src.clone())
            }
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

/// True if `url` is safe to open: `http`, `https`, `mailto`, an unresolved realm-relative
/// path (only produced when the realm URL is unusable), or empty (pending image placeholder).
pub fn is_safe_url(url: &str) -> bool {
    url.is_empty()
        || url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("mailto:")
        || (url.starts_with('/') && !url.starts_with("//") && !url.starts_with("/\\"))
        || url.starts_with('#')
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

fn check_clean_url(url: &str, ctx: &str, errors: &mut Vec<String>) {
    if !has_no_userinfo(url) {
        errors.push(format!("{ctx}: URL with userinfo {url:?}"));
    }
    if url.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        errors.push(format!("{ctx}: URL with control or bidi char {url:?}"));
    }
}

fn check_link_url(url: &str, ctx: &str, errors: &mut Vec<String>) {
    check_clean_url(url, ctx, errors);
    if !(url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("mailto:")
        || is_realm_relative(url))
    {
        errors.push(format!("{ctx}: unsafe link URL {url:?}"));
    }
}

fn check_media_url(url: &str, allow_empty: bool, ctx: &str, errors: &mut Vec<String>) {
    check_clean_url(url, ctx, errors);
    if !((allow_empty && url.is_empty())
        || url.starts_with("https://")
        || url.starts_with("http://")
        || is_realm_relative(url))
    {
        errors.push(format!("{ctx}: unsafe media URL {url:?}"));
    }
}

fn check_text(text: &str, ctx: &str, errors: &mut Vec<String>) {
    if text.contains(is_bidi_override) {
        errors.push(format!("{ctx}: bidi override in text {text:?}"));
    }
}

fn check_token(text: &str, ctx: &str, errors: &mut Vec<String>) {
    if text.contains(is_bidi_control) {
        errors.push(format!("{ctx}: bidi control in token field {text:?}"));
    }
}

/// Checks security, URL, heading, and bidi invariants across every field of `doc`.
pub fn assert_doc_invariants(doc: &RenderDoc, ctx: &str) -> Result<(), Vec<String>> {
    fn walk_blocks(blocks: &[Block], ctx: &str, errors: &mut Vec<String>) {
        for block in blocks {
            match block {
                Block::Paragraph(inlines) => walk_inlines(inlines, ctx, errors),
                Block::Heading { level, inlines } => {
                    if !(1..=6).contains(level) {
                        errors.push(format!("{ctx}: invalid heading level {level}"));
                    }
                    walk_inlines(inlines, ctx, errors);
                }
                Block::CodeBlock { language, spans } => {
                    if let Some(language) = language {
                        check_token(language, ctx, errors);
                    }
                    for CodeSpan { text, class } in spans {
                        check_token(text, ctx, errors);
                        if let Some(class) = class {
                            check_text(class, ctx, errors);
                        }
                    }
                }
                Block::Quote(inner) => walk_blocks(inner, ctx, errors),
                Block::List { items, .. } => {
                    for item in items {
                        walk_blocks(item, ctx, errors);
                    }
                }
                Block::Table { headers, rows } => {
                    for cell in headers {
                        walk_inlines(cell, ctx, errors);
                    }
                    for row in rows {
                        for cell in row {
                            walk_inlines(cell, ctx, errors);
                        }
                    }
                }
                Block::Spoiler { header, content } => {
                    walk_inlines(header, ctx, errors);
                    walk_blocks(content, ctx, errors);
                }
                Block::Image {
                    src,
                    href,
                    alt,
                    placeholder,
                    ..
                } => {
                    check_media_url(src, *placeholder, ctx, errors);
                    if let Some(href) = href {
                        check_link_url(href, ctx, errors);
                    }
                    check_token(alt, ctx, errors);
                }
                Block::Video { src, href } => {
                    check_media_url(src, false, ctx, errors);
                    if let Some(href) = href {
                        check_link_url(href, ctx, errors);
                    }
                }
                Block::Audio { src, original_url } => {
                    check_media_url(src, false, ctx, errors);
                    if let Some(url) = original_url {
                        check_link_url(url, ctx, errors);
                    }
                }
                Block::LinkEmbed {
                    href,
                    title,
                    description,
                    image_url,
                } => {
                    check_link_url(href, ctx, errors);
                    check_text(title, ctx, errors);
                    check_text(description, ctx, errors);
                    if let Some(url) = image_url {
                        check_media_url(url, false, ctx, errors);
                    }
                }
                Block::MathDisplay { tex } => check_text(tex, ctx, errors),
                Block::Rule => {}
            }
        }
    }

    fn walk_inlines(inlines: &[Inline], ctx: &str, errors: &mut Vec<String>) {
        for inline in inlines {
            match inline {
                Inline::Text(t) => check_text(t, ctx, errors),
                Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => {
                    walk_inlines(c, ctx, errors);
                }
                Inline::Code(t) => check_token(t, ctx, errors),
                Inline::Link {
                    href,
                    title,
                    content,
                } => {
                    check_link_url(href, ctx, errors);
                    if let Some(title) = title {
                        check_token(title, ctx, errors);
                    }
                    walk_inlines(content, ctx, errors);
                }
                Inline::Mention { label, .. } => check_token(label, ctx, errors),
                Inline::ChannelLink { href, label, .. }
                | Inline::TopicLink { href, label, .. }
                | Inline::MessageLink { href, label } => {
                    check_link_url(href, ctx, errors);
                    check_token(label, ctx, errors);
                }
                Inline::UnicodeEmoji {
                    codepoints,
                    name,
                    fallback,
                } => {
                    check_text(codepoints, ctx, errors);
                    check_token(name, ctx, errors);
                    check_text(fallback, ctx, errors);
                }
                Inline::CustomEmoji { name, src } => {
                    check_token(name, ctx, errors);
                    check_media_url(src, false, ctx, errors);
                }
                Inline::InlineImage { src, alt } => {
                    check_media_url(src, false, ctx, errors);
                    check_token(alt, ctx, errors);
                }
                Inline::Timestamp { iso, display } => {
                    check_text(iso, ctx, errors);
                    check_text(display, ctx, errors);
                }
                Inline::MathInline { tex } => check_text(tex, ctx, errors),
                Inline::LineBreak => {}
            }
        }
    }

    let mut errors = Vec::new();
    walk_blocks(&doc.blocks, ctx, &mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
