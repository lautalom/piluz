//! DOM to [`RenderDoc`] conversion for the Zulip class set.

use url::Url;

use crate::dom::{self, Element, Node};
use crate::{Block, CodeSpan, Inline, MentionKind, RenderDoc};

/// Converts Zulip message HTML into a [`RenderDoc`].
///
/// Relative URLs resolve against `realm_url`. Link and media targets other than `http`,
/// `https`, and `mailto` (for example `javascript:`, `data:` and `vbscript:`) are dropped;
/// media additionally rejects `mailto`. Legacy preview markup (`message_inline_ref`,
/// `message_inline_image_title`, `message_inline_image_desc`) is pruned, and provider HTML
/// carried in `data-id` attributes of video embeds is never read.
///
/// Total: returns a document for any input and never panics.
pub fn parse_zulip_html(html: &str, realm_url: &str) -> RenderDoc {
    let ctx = Ctx {
        base: Url::parse(realm_url.trim()).ok(),
    };
    let nodes = dom::parse(html);
    RenderDoc {
        blocks: ctx.blocks(&nodes),
    }
}

struct Ctx {
    base: Option<Url>,
}

const PRUNED_CLASSES: &[&str] = &[
    "message_inline_ref",
    "message_inline_image_title",
    "message_inline_image_desc",
];

/// Elements whose content is never shown.
fn is_dropped(el: &Element) -> bool {
    PRUNED_CLASSES.iter().any(|c| el.has_class(c))
        || matches!(
            el.name.as_str(),
            "script"
                | "style"
                | "iframe"
                | "object"
                | "embed"
                | "template"
                | "noscript"
                | "textarea"
                | "title"
                | "head"
                | "svg"
        )
}

fn is_block(el: &Element) -> bool {
    matches!(
        el.name.as_str(),
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "pre"
            | "blockquote"
            | "ul"
            | "ol"
            | "li"
            | "table"
            | "hr"
            | "div"
            | "video"
            | "audio"
    ) || (el.name == "span" && el.has_class("katex-display"))
}

fn parse_u64(value: Option<&str>) -> Option<u64> {
    value.and_then(|v| v.trim().parse().ok())
}

/// Parses `data-original-dimensions="1920x1080"`. Zero or unparseable sizes give `None`.
fn parse_dimensions(value: Option<&str>) -> Option<(u32, u32)> {
    let (w, h) = value?.split_once('x')?;
    let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

/// Finds `needle` in `haystack` ignoring ASCII case. Returns a byte offset.
fn find_ignore_ascii_case(haystack: &str, needle: &str) -> Option<usize> {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// Extracts the URL from `background-image: url(...)` in an inline style.
///
/// The tokenizer has already decoded HTML entities such as `&quot;`. This handles quoted and
/// unquoted CSS URLs, including CSS escapes (`\"`, `\6a`), so the caller sees the exact target
/// a browser would load and can reject unsafe schemes.
fn style_background_url(style: &str) -> Option<String> {
    let start = find_ignore_ascii_case(style, "url(")? + "url(".len();
    let mut chars = style[start..].chars().peekable();
    while chars.next_if(|c| c.is_whitespace()).is_some() {}
    let quote = chars.next_if(|c| *c == '"' || *c == '\'');
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut hex = String::new();
                while hex.len() < 6
                    && let Some(d) = chars.next_if(char::is_ascii_hexdigit)
                {
                    hex.push(d);
                }
                if hex.is_empty() {
                    // `\` followed by a newline is a line continuation; anything else is literal.
                    match chars.next() {
                        Some('\n') | None => {}
                        Some(other) => out.push(other),
                    }
                } else {
                    chars.next_if(|c| c.is_whitespace());
                    let decoded = u32::from_str_radix(&hex, 16)
                        .ok()
                        .and_then(char::from_u32)
                        .filter(|c| *c != '\0')
                        .unwrap_or('\u{fffd}');
                    out.push(decoded);
                }
            }
            c if Some(c) == quote => return Some(out),
            ')' if quote.is_none() => return Some(out.trim_end().to_owned()),
            c => out.push(c),
        }
    }
    // Unterminated `url(`: browsers drop the declaration, so do the same.
    None
}

/// TeX source of a KaTeX element: the `application/x-tex` annotation, falling back to the
/// MathML text when a malformed message lacks the annotation.
fn tex_source(el: &Element) -> String {
    if let Some(annotation) =
        el.find(&|e| e.name == "annotation" && e.attr("encoding") == Some("application/x-tex"))
    {
        return annotation.text_content().trim().to_owned();
    }
    if el.has_class("katex-mathml") || el.name == "math" {
        return el.text_content().trim().to_owned();
    }
    el.find(&|e| e.has_class("katex-mathml") || e.name == "math")
        .map(|m| m.text_content().trim().to_owned())
        .unwrap_or_default()
}

/// Validates the codepoint part of an `emoji-1f937-200d-2640` class.
fn emoji_codepoints(el: &Element) -> String {
    el.classes()
        .filter_map(|c| c.strip_prefix("emoji-"))
        .find(|cp| {
            !cp.is_empty()
                && cp.split('-').all(|part| {
                    (1..=6).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_hexdigit())
                })
        })
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn has_visible_content(inlines: &[Inline]) -> bool {
    inlines.iter().any(|i| match i {
        Inline::Text(t) => !t.trim().is_empty(),
        _ => true,
    })
}

fn push_text(out: &mut Vec<Inline>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text(prev)) = out.last_mut() {
        prev.push_str(text);
    } else {
        out.push(Inline::Text(text.to_owned()));
    }
}

/// Collapses runs of HTML whitespace (space, tab, CR, LF, FF) to one space, as browsers do
/// outside `<pre>`. Other spaces such as U+00A0 are kept.
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

/// Trims source-formatting whitespace at the edges of a line of inlines: at the start and end
/// and on both sides of every line break. Text that becomes empty is removed.
fn tidy(mut inlines: Vec<Inline>) -> Vec<Inline> {
    let len = inlines.len();
    for i in 0..len {
        let at_line_start = i == 0 || matches!(inlines[i - 1], Inline::LineBreak);
        let at_line_end = i + 1 == len || matches!(inlines[i + 1], Inline::LineBreak);
        if let Inline::Text(t) = &mut inlines[i] {
            if at_line_end {
                let kept = t.trim_end_matches(is_html_space).len();
                t.truncate(kept);
            }
            if at_line_start {
                let trimmed = t.trim_start_matches(is_html_space);
                if trimmed.len() != t.len() {
                    *t = trimmed.to_owned();
                }
            }
        }
    }
    inlines.retain(|i| !matches!(i, Inline::Text(t) if t.is_empty()));
    inlines
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

impl Ctx {
    /// Resolves a link or media target. Returns `None` for unsafe or unparseable targets.
    ///
    /// The `url` crate strips leading and trailing C0 controls and spaces and removes tabs and
    /// newlines anywhere, exactly as browsers do, so obfuscated schemes such as
    /// `" java\tscript:"` parse as `javascript:` and fail the allowlist.
    fn resolve(&self, raw: &str) -> Option<String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let parsed = match &self.base {
            Some(base) => base.join(raw).ok()?,
            None => match Url::parse(raw) {
                Ok(url) => url,
                Err(url::ParseError::RelativeUrlWithoutBase) => {
                    // Without a usable realm URL, keep realm-relative paths unresolved. They
                    // carry no scheme, so they cannot be script targets. Protocol-relative
                    // `//host` (and `/\host`, which browsers treat the same) would leave the
                    // realm, so they are dropped.
                    let realm_relative =
                        (raw.starts_with('/') && !raw.starts_with("//") && !raw.starts_with("/\\"))
                            || raw.starts_with('#');
                    return (realm_relative && !raw.chars().any(char::is_control))
                        .then(|| raw.to_owned());
                }
                Err(_) => return None,
            },
        };
        matches!(parsed.scheme(), "http" | "https" | "mailto").then(|| parsed.to_string())
    }

    fn resolve_media(&self, raw: Option<&str>) -> Option<String> {
        let url = self.resolve(raw?)?;
        (!url.starts_with("mailto:")).then_some(url)
    }

    /// A paragraph holding one link, used when a media embed has no usable media URL.
    fn link_paragraph(href: String, label: Option<&str>) -> Block {
        let text = label.map_or_else(|| href.clone(), str::to_owned);
        Block::Paragraph(vec![Inline::Link {
            href,
            title: None,
            content: vec![Inline::Text(text)],
        }])
    }

    fn blocks(&self, nodes: &[Node]) -> Vec<Block> {
        let mut out = Vec::new();
        let mut pending = Vec::new();
        for node in nodes {
            match node {
                Node::Element(el) if is_dropped(el) => {}
                Node::Element(el) if is_block(el) => {
                    self.flush(&mut pending, &mut out);
                    self.block(el, &mut out);
                }
                _ => self.inline_node(node, &mut pending),
            }
        }
        self.flush(&mut pending, &mut out);
        out
    }

    fn flush(&self, pending: &mut Vec<Inline>, out: &mut Vec<Block>) {
        if has_visible_content(pending) {
            out.push(Block::Paragraph(tidy(std::mem::take(pending))));
        } else {
            pending.clear();
        }
    }

    fn block(&self, el: &Element, out: &mut Vec<Block>) {
        match el.name.as_str() {
            // Zulip wraps display math and audio players in `<p>`; splitting the paragraph
            // around block children lifts them out as their own blocks.
            "p" | "li" => out.extend(self.blocks(&el.children)),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = el.name[1..].parse().unwrap_or(1);
                out.push(Block::Heading {
                    level,
                    inlines: self.flat_inlines(&el.children),
                });
            }
            "pre" => out.push(Block::CodeBlock {
                language: None,
                spans: code_spans(el),
            }),
            "blockquote" => out.push(Block::Quote(self.blocks(&el.children))),
            "ul" | "ol" => out.push(self.list(el)),
            "table" => out.push(self.table(el)),
            "hr" => out.push(Block::Rule),
            "video" => {
                if let Some(src) = self.resolve_media(el.attr("src")) {
                    out.push(Block::Video { src, href: None });
                }
            }
            "audio" => {
                let original_url = el.attr("data-original-url").and_then(|u| self.resolve(u));
                if let Some(src) = self.resolve_media(el.attr("src")) {
                    out.push(Block::Audio { src, original_url });
                } else if let Some(href) = original_url {
                    out.push(Self::link_paragraph(href, non_empty(el.attr("title"))));
                }
            }
            "span" => out.push(Block::MathDisplay {
                tex: tex_source(el),
            }),
            _ => self.div(el, out),
        }
    }

    fn list(&self, el: &Element) -> Block {
        let is_li = |n: &Node| matches!(n, Node::Element(e) if e.name == "li");
        let children = &el.children;
        let mut items: Vec<Vec<Block>> = Vec::new();
        let mut i = 0;
        while i < children.len() {
            if let Node::Element(li) = &children[i]
                && li.name == "li"
            {
                items.push(self.blocks(&li.children));
                i += 1;
                continue;
            }
            // Markdown from other tools nests `<ul>` directly in `<ul>`; attach such stray
            // content to the previous item instead of dropping it.
            let start = i;
            while i < children.len() && !is_li(&children[i]) {
                i += 1;
            }
            let stray = self.blocks(&children[start..i]);
            if stray.is_empty() {
                continue;
            }
            match items.last_mut() {
                Some(last) => last.extend(stray),
                None => items.push(stray),
            }
        }
        Block::List {
            ordered: el.name == "ol",
            start: parse_u64(el.attr("start")).unwrap_or(1),
            items,
        }
    }

    fn div(&self, el: &Element, out: &mut Vec<Block>) {
        if el.has_class("codehilite") {
            let spans = el
                .find(&|e| e.name == "pre")
                .map(code_spans)
                .unwrap_or_default();
            out.push(Block::CodeBlock {
                language: non_empty(el.attr("data-code-language")).map(str::to_owned),
                spans,
            });
        } else if el.has_class("spoiler-block") {
            let part = |class: &str| {
                el.child_elements()
                    .find(|e| e.has_class(class))
                    .or_else(|| el.find(&|e| e.has_class(class)))
            };
            let header = part("spoiler-header")
                .map(|h| self.flat_inlines(&h.children))
                .unwrap_or_default();
            let content = part("spoiler-content")
                .map(|c| self.blocks(&c.children))
                .unwrap_or_default();
            out.push(Block::Spoiler { header, content });
        } else if el.has_class("youtube-video") || el.has_class("embed-video") {
            // Provider HTML lives in `a[data-id]`. Only the link `href`/`title` and the
            // thumbnail `img[src]` are read; `data-id` and any child markup are ignored.
            let link = el.find(&|e| e.name == "a");
            let href = link
                .and_then(|a| a.attr("href"))
                .and_then(|h| self.resolve(h));
            let title = link.and_then(|a| non_empty(a.attr("title")));
            let thumb = el.find(&|e| e.name == "img");
            if let Some(src) = self.resolve_media(thumb.and_then(|i| i.attr("src"))) {
                out.push(Block::Image {
                    src,
                    href,
                    alt: title.unwrap_or("").to_owned(),
                    dimensions: None,
                    placeholder: false,
                });
            } else if let Some(href) = href {
                out.push(Self::link_paragraph(href, title));
            }
        } else if el.has_class("message_inline_image") {
            self.inline_image_preview(el, out);
        } else if el.has_class("message_embed") {
            self.link_embed(el, out);
        } else {
            out.extend(self.blocks(&el.children));
        }
    }

    /// `div.message_inline_image`: uploaded or external image previews and videos.
    fn inline_image_preview(&self, el: &Element, out: &mut Vec<Block>) {
        let link = el.find(&|e| e.name == "a");
        let href = link
            .and_then(|a| a.attr("href"))
            .and_then(|h| self.resolve(h));
        let title = link.and_then(|a| non_empty(a.attr("title")));
        if let Some(video) = el.find(&|e| e.name == "video") {
            if let Some(src) = self.resolve_media(video.attr("src")) {
                out.push(Block::Video { src, href });
                return;
            }
        } else if let Some(img) = el.find(&|e| e.name == "img") {
            let src = self.resolve_media(img.attr("src"));
            let placeholder = img.has_class("image-loading-placeholder");
            if src.is_some() || placeholder {
                out.push(Block::Image {
                    src: src.unwrap_or_default(),
                    href,
                    alt: non_empty(img.attr("alt"))
                        .or(title)
                        .unwrap_or("")
                        .to_owned(),
                    dimensions: parse_dimensions(img.attr("data-original-dimensions")),
                    placeholder,
                });
                return;
            }
        }
        if let Some(href) = href {
            out.push(Self::link_paragraph(href, title));
        }
    }

    /// `div.message_embed`: Open Graph link previews. The image URL exists only in the
    /// `background-image` of `a.message_embed_image`'s inline style.
    fn link_embed(&self, el: &Element, out: &mut Vec<Block>) {
        let title_el = el.find(&|e| e.has_class("message_embed_title"));
        let image_el = el.find(&|e| e.has_class("message_embed_image"));
        let href = title_el
            .and_then(|t| t.find(&|e| e.name == "a"))
            .and_then(|a| a.attr("href"))
            .and_then(|h| self.resolve(h))
            .or_else(|| {
                image_el
                    .and_then(|a| a.attr("href"))
                    .and_then(|h| self.resolve(h))
            });
        let Some(href) = href else {
            return;
        };
        out.push(Block::LinkEmbed {
            href,
            title: title_el
                .map(|t| t.text_content().trim().to_owned())
                .unwrap_or_default(),
            description: el
                .find(&|e| e.has_class("message_embed_description"))
                .map(|d| d.text_content().trim().to_owned())
                .unwrap_or_default(),
            image_url: image_el
                .and_then(|a| a.attr("style"))
                .and_then(style_background_url)
                .and_then(|u| self.resolve_media(Some(&u))),
        });
    }

    fn table(&self, el: &Element) -> Block {
        let mut headers = Vec::new();
        let mut rows = Vec::new();
        for cells in table_rows(el) {
            if headers.is_empty()
                && rows.is_empty()
                && !cells.is_empty()
                && cells.iter().all(|c| c.name == "th")
            {
                headers = cells
                    .iter()
                    .map(|c| self.flat_inlines(&c.children))
                    .collect();
            } else {
                rows.push(
                    cells
                        .iter()
                        .map(|c| self.flat_inlines(&c.children))
                        .collect(),
                );
            }
        }
        Block::Table { headers, rows }
    }

    fn inlines(&self, nodes: &[Node]) -> Vec<Inline> {
        let mut out = Vec::new();
        for node in nodes {
            self.inline_node(node, &mut out);
        }
        out
    }

    /// Inline content of a container that may hold block children (table cells, headings,
    /// spoiler headers): blocks are flattened with line breaks between them.
    fn flat_inlines(&self, nodes: &[Node]) -> Vec<Inline> {
        let mut out = Vec::new();
        for node in nodes {
            match node {
                Node::Element(el) if is_dropped(el) => {}
                Node::Element(el) if el.name == "span" && el.has_class("katex-display") => {
                    out.push(Inline::MathInline {
                        tex: tex_source(el),
                    });
                }
                Node::Element(el) if is_block(el) => {
                    if has_visible_content(&out) {
                        out.push(Inline::LineBreak);
                    }
                    out.extend(self.flat_inlines(&el.children));
                }
                _ => self.inline_node(node, &mut out),
            }
        }
        tidy(out)
    }

    fn inline_node(&self, node: &Node, out: &mut Vec<Inline>) {
        match node {
            Node::Text(t) => push_text(out, &collapse_whitespace(t)),
            Node::Element(el) => self.inline_element(el, out),
        }
    }

    fn inline_element(&self, el: &Element, out: &mut Vec<Inline>) {
        if is_dropped(el) {
            return;
        }
        match el.name.as_str() {
            "strong" | "b" => out.push(Inline::Bold(self.inlines(&el.children))),
            "em" | "i" => out.push(Inline::Italic(self.inlines(&el.children))),
            "del" | "s" | "strike" => out.push(Inline::Strike(self.inlines(&el.children))),
            "code" => out.push(Inline::Code(el.text_content())),
            "br" => out.push(Inline::LineBreak),
            "a" => self.anchor(el, out),
            "img" => self.image(el, out),
            "time" => match non_empty(el.attr("datetime")) {
                Some(iso) => out.push(Inline::Timestamp {
                    iso: iso.to_owned(),
                    display: el.text_content(),
                }),
                None => push_text(out, &el.text_content()),
            },
            "span" => self.span(el, out),
            "math" => out.push(Inline::MathInline {
                tex: tex_source(el),
            }),
            _ => {
                for child in &el.children {
                    self.inline_node(child, out);
                }
            }
        }
    }

    fn anchor(&self, el: &Element, out: &mut Vec<Inline>) {
        let label = el.text_content();
        let channel_id = parse_u64(el.attr("data-stream-id"));
        let href = el.attr("href").and_then(|h| self.resolve(h));
        match href {
            Some(href) if el.has_class("stream") => out.push(Inline::ChannelLink {
                channel_id,
                href,
                label,
            }),
            Some(href) if el.has_class("stream-topic") => out.push(Inline::TopicLink {
                channel_id,
                href,
                label,
            }),
            Some(href) if el.has_class("message-link") => {
                out.push(Inline::MessageLink { href, label })
            }
            Some(href) => {
                let mut content = self.inlines(&el.children);
                if !has_visible_content(&content) {
                    content = vec![Inline::Text(href.clone())];
                }
                out.push(Inline::Link {
                    href,
                    title: non_empty(el.attr("title")).map(str::to_owned),
                    content,
                });
            }
            None => {
                for child in &el.children {
                    self.inline_node(child, out);
                }
            }
        }
    }

    fn image(&self, el: &Element, out: &mut Vec<Inline>) {
        if el.has_class("emoji") {
            // Custom emoji: `title="name"`, `alt=":name:"`.
            let name = non_empty(el.attr("title"))
                .or_else(|| non_empty(el.attr("alt")))
                .unwrap_or("")
                .trim_matches(':')
                .to_owned();
            match self.resolve_media(el.attr("src")) {
                Some(src) => out.push(Inline::CustomEmoji { name, src }),
                None if !name.is_empty() => push_text(out, &format!(":{name}:")),
                None => {}
            }
            return;
        }
        let alt = el.attr("alt").unwrap_or("").to_owned();
        // `img.inline-image` keeps the full-size upload in `data-original-src`; `src` is the
        // thumbnail and is preferred for display.
        let src = self
            .resolve_media(el.attr("src"))
            .or_else(|| self.resolve_media(el.attr("data-original-src")));
        match src {
            Some(src) => out.push(Inline::InlineImage { src, alt }),
            None => push_text(out, &alt),
        }
    }

    fn span(&self, el: &Element, out: &mut Vec<Inline>) {
        let silent = el.has_class("silent");
        let label = el.text_content();
        if el.has_class("user-mention") {
            // Servers before the `channel-wildcard-mention` class marked `@all`/`@everyone`
            // only with `data-user-id="*"`.
            let wildcard = el.has_class("channel-wildcard-mention")
                || el.attr("data-user-id").map(str::trim) == Some("*");
            out.push(Inline::Mention {
                kind: if wildcard {
                    MentionKind::ChannelWildcard
                } else {
                    MentionKind::User
                },
                user_id: parse_u64(el.attr("data-user-id")),
                group_id: None,
                silent,
                label,
            });
        } else if el.has_class("user-group-mention") {
            out.push(Inline::Mention {
                kind: MentionKind::UserGroup,
                user_id: None,
                group_id: parse_u64(el.attr("data-user-group-id")),
                silent,
                label,
            });
        } else if el.has_class("topic-mention") {
            out.push(Inline::Mention {
                kind: MentionKind::TopicWildcard,
                user_id: None,
                group_id: None,
                silent,
                label,
            });
        } else if el.has_class("emoji") {
            // Messages older than Zulip 1.9.2 lack `aria-label`; fall back to `title`, then to
            // the `:name:` text.
            let name = non_empty(el.attr("aria-label"))
                .or_else(|| non_empty(el.attr("title")))
                .unwrap_or_else(|| label.trim().trim_matches(':'))
                .to_owned();
            out.push(Inline::UnicodeEmoji {
                codepoints: emoji_codepoints(el),
                name,
                fallback: label,
            });
        } else if el.has_class("katex") || el.has_class("katex-display") {
            // `katex-display` reaches here only inside inline-only containers.
            out.push(Inline::MathInline {
                tex: tex_source(el),
            });
        } else if el.has_class("tex-error") {
            // Invalid TeX: the server shows the source text in the error span.
            push_text(out, &label);
        } else if el.has_class("katex-html") {
            // Visual duplicate of the MathML; never shown on its own.
        } else {
            for child in &el.children {
                self.inline_node(child, out);
            }
        }
    }
}

/// Cells of each table row in document order. Cells placed directly in `<table>` or a row
/// group, outside any `<tr>`, form an implied row as in HTML parsing.
fn table_rows(table: &Element) -> Vec<Vec<&Element>> {
    fn visit<'a>(container: &'a Element, is_table: bool, rows: &mut Vec<Vec<&'a Element>>) {
        let mut loose = Vec::new();
        for child in container.child_elements() {
            match child.name.as_str() {
                "td" | "th" => loose.push(child),
                "tr" => {
                    if !loose.is_empty() {
                        rows.push(std::mem::take(&mut loose));
                    }
                    rows.push(
                        child
                            .child_elements()
                            .filter(|c| c.name == "td" || c.name == "th")
                            .collect(),
                    );
                }
                "thead" | "tbody" | "tfoot" if is_table => {
                    if !loose.is_empty() {
                        rows.push(std::mem::take(&mut loose));
                    }
                    visit(child, false, rows);
                }
                _ => {}
            }
        }
        if !loose.is_empty() {
            rows.push(loose);
        }
    }
    let mut rows = Vec::new();
    visit(table, true, &mut rows);
    rows
}

fn code_spans(pre: &Element) -> Vec<CodeSpan> {
    fn walk(nodes: &[Node], class: Option<&str>, out: &mut Vec<CodeSpan>) {
        for node in nodes {
            match node {
                Node::Text(t) if !t.is_empty() => {
                    let class = class.map(str::to_owned);
                    match out.last_mut() {
                        Some(last) if last.class == class => last.text.push_str(t),
                        _ => out.push(CodeSpan {
                            text: t.clone(),
                            class,
                        }),
                    }
                }
                Node::Text(_) => {}
                Node::Element(el) => {
                    // Pygments emits one short class per token span (`k`, `s2`, `hll`, ...).
                    let own = el.classes().next();
                    walk(&el.children, own.or(class), out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(&pre.children, None, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const REALM: &str = "https://chat.zune.test";

    #[test]
    fn empty_input_gives_empty_doc() {
        assert_eq!(parse_zulip_html("", REALM), RenderDoc::default());
        assert_eq!(parse_zulip_html("   \n ", REALM), RenderDoc::default());
    }

    #[test]
    fn malformed_html_does_not_panic() {
        for html in [
            "<p><strong>unclosed",
            "</p></div><<<>>>&&&;",
            "<a href=\"javascript:alert(1)\">x</a>",
            "<table><tr><td>a<td>b</table></table>",
            "<div class=\"message_inline_image\"><a><img></a>",
            "<ol start=\"-5\"><li>x",
            "<span class=\"katex\">",
            "\u{0}\u{fffd}<p\u{0}>bad bytes</p>",
            "<h7>x</h7><h1>",
        ] {
            let _ = parse_zulip_html(html, REALM);
            let _ = parse_zulip_html(html, "not a url");
        }
    }

    #[test]
    fn basic_paragraph() {
        let doc = parse_zulip_html("<p>Hello <strong>world</strong></p>", REALM);
        assert_eq!(
            doc.blocks,
            vec![Block::Paragraph(vec![
                Inline::Text("Hello ".to_owned()),
                Inline::Bold(vec![Inline::Text("world".to_owned())]),
            ])]
        );
        assert_eq!(doc.plain_text(), "Hello world");
    }

    #[test]
    fn rejects_unsafe_link_targets() {
        let doc = parse_zulip_html(
            "<p><a href=\"javascript:alert(1)\">a</a><a href=\"data:text/html,x\">b</a><a href=\"java\tscript:x\">c</a></p>",
            REALM,
        );
        assert_eq!(
            doc.blocks,
            vec![Block::Paragraph(vec![Inline::Text("abc".to_owned())])]
        );
    }

    #[test]
    fn resolves_mentions_links_and_images() {
        let html = concat!(
            "<p><span class=\"user-mention silent\" data-user-id=\"31\">Example</span> ",
            "<a class=\"stream\" data-stream-id=\"9\" href=\"/#narrow/channel/9-announce\">#announce</a></p>",
            "<div class=\"message_inline_image\"><a href=\"/user_uploads/2/a.png\" title=\"a.png\">",
            "<img data-original-dimensions=\"1920x1080\" src=\"/user_uploads/thumbnail/2/a.png/840x560.webp\"></a></div>",
            "<div class=\"message_inline_ref\">legacy</div>"
        );
        let doc = parse_zulip_html(html, REALM);
        assert_eq!(doc.blocks.len(), 2);
        let Block::Paragraph(inlines) = &doc.blocks[0] else {
            panic!("expected paragraph");
        };
        assert!(matches!(
            &inlines[0],
            Inline::Mention {
                kind: MentionKind::User,
                user_id: Some(31),
                silent: true,
                ..
            }
        ));
        assert!(
            matches!(&inlines[2], Inline::ChannelLink { channel_id: Some(9), href, .. }
            if href == "https://chat.zune.test/#narrow/channel/9-announce")
        );
        assert!(
            matches!(&doc.blocks[1], Block::Image { dimensions: Some((1920, 1080)), href: Some(h), .. }
            if h == "https://chat.zune.test/user_uploads/2/a.png")
        );
    }

    #[test]
    fn code_blocks_keep_language_and_token_classes() {
        let doc = parse_zulip_html(
            "<div class=\"codehilite\" data-code-language=\"Python\"><pre><span></span><code><span class=\"k\">def</span> f</code></pre></div>",
            REALM,
        );
        assert_eq!(
            doc.blocks,
            vec![Block::CodeBlock {
                language: Some("Python".to_owned()),
                spans: vec![
                    CodeSpan {
                        text: "def".to_owned(),
                        class: Some("k".to_owned())
                    },
                    CodeSpan {
                        text: " f".to_owned(),
                        class: None
                    },
                ],
            }]
        );
    }

    #[test]
    fn style_url_parsing() {
        let cases = [
            (
                "background-image: url(\"https://a.test/x.png\")",
                Some("https://a.test/x.png"),
            ),
            (
                "background-image: url( 'https://a.test/a(1).png' )",
                Some("https://a.test/a(1).png"),
            ),
            ("background:url(/x.png) no-repeat", Some("/x.png")),
            ("BACKGROUND-IMAGE: URL(/upper.png)", Some("/upper.png")),
            (
                "background-image: url(\"\\6a avascript:x\")",
                Some("javascript:x"),
            ),
            ("background-image: url(\"a\\\"b\")", Some("a\"b")),
            ("background-image: url(\"\\0 x\")", Some("\u{fffd}x")),
            ("background-image: url(\"unterminated", None),
            ("color: red", None),
            ("url(", None),
        ];
        for (style, expected) in cases {
            assert_eq!(style_background_url(style).as_deref(), expected, "{style}");
        }
    }

    #[test]
    fn unsafe_style_urls_are_rejected() {
        let ctx = Ctx {
            base: Url::parse(REALM).ok(),
        };
        for style in [
            "background-image: url(\"javascript:alert(1)\")",
            "background-image: url(\"\\6a avascript:alert(1)\")",
            "background-image: url(data:image/png;base64,AAAA)",
            "background-image: url('vbscript:x')",
            "background-image: url(\"\\09javascript:x\")",
        ] {
            let url = style_background_url(style).and_then(|u| ctx.resolve_media(Some(&u)));
            assert_eq!(url, None, "{style}");
        }
    }

    #[test]
    fn whitespace_collapses_outside_code() {
        let doc = parse_zulip_html(
            "<p>  a \n\t b<br>\n c  </p><pre><code>  keep\n  this</code></pre>",
            REALM,
        );
        assert_eq!(
            doc.blocks,
            vec![
                Block::Paragraph(vec![
                    Inline::Text("a b".to_owned()),
                    Inline::LineBreak,
                    Inline::Text("c".to_owned()),
                ]),
                Block::CodeBlock {
                    language: None,
                    spans: vec![CodeSpan {
                        text: "  keep\n  this".to_owned(),
                        class: None
                    }],
                },
            ]
        );
    }

    #[test]
    fn display_math_inside_paragraph_becomes_a_block() {
        let doc = parse_zulip_html(
            concat!(
                "<p><span class=\"katex-display\"><span class=\"katex\"><span class=\"katex-mathml\">",
                "<math display=\"block\"><semantics><mi>x</mi>",
                "<annotation encoding=\"application/x-tex\">x^2</annotation></semantics></math></span>",
                "<span class=\"katex-html\" aria-hidden=\"true\">x2</span></span></span></p>"
            ),
            REALM,
        );
        assert_eq!(
            doc.blocks,
            vec![Block::MathDisplay {
                tex: "x^2".to_owned()
            }]
        );
    }

    #[test]
    fn realm_relative_urls_without_a_realm() {
        let ctx = Ctx { base: None };
        assert_eq!(
            ctx.resolve("/user_uploads/1/a.png").as_deref(),
            Some("/user_uploads/1/a.png")
        );
        assert_eq!(
            ctx.resolve("#narrow/channel/1").as_deref(),
            Some("#narrow/channel/1")
        );
        assert_eq!(ctx.resolve("//evil.test/"), None);
        assert_eq!(ctx.resolve("/\\evil.test/"), None);
        assert_eq!(ctx.resolve("javascript:alert(1)"), None);
        assert_eq!(
            ctx.resolve("https://ok.test/").as_deref(),
            Some("https://ok.test/")
        );
    }
}
