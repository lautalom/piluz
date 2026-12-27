//! DOM to [`RenderDoc`] conversion for the Zulip class set.

use url::Url;

use crate::dom::{self, Element, Node, is_bidi_override, is_dropped};
use crate::{Block, CodeSpan, Inline, MentionKind, RenderDoc};

/// Converts Zulip message HTML into a [`RenderDoc`].
///
/// Relative URLs resolve against `realm_url`, which is used only if it is an `http` or `https`
/// URL with a host and no embedded username or password. Link and media targets other than
/// `http`, `https`, and `mailto` (for example `javascript:`, `data:` and `vbscript:`) are
/// dropped, as are `http(s)` targets with embedded credentials; media additionally rejects
/// `mailto`. Legacy preview markup (`message_inline_ref`, `message_inline_image_title`,
/// `message_inline_image_desc`) is pruned, and provider HTML carried in `data-id` attributes
/// of video embeds is never read.
///
/// Bidi embedding, override, and isolate controls (U+202A to U+202E, U+2066 to U+2069) are
/// removed from all text. Single-token fields (image `alt`, link `title`, mention and link
/// labels, emoji names, code language, code text) also lose the LRM, RLM, and ALM marks
/// (U+200E, U+200F, U+061C). Right-to-left letters are kept.
///
/// Total: returns a document for any input and never panics.
pub fn parse_zulip_html(html: &str, realm_url: &str) -> RenderDoc {
    let ctx = Ctx::new(realm_url);
    let nodes = dom::parse(html);
    RenderDoc {
        blocks: ctx.blocks(&nodes),
    }
}

struct Ctx {
    base: Option<Url>,
}

/// Parses the realm URL that relative targets resolve against. Only `http(s)` URLs with a host
/// and without embedded credentials are accepted. The query and fragment are dropped and the
/// path gets a trailing `/`, so `join` keeps a subpath such as `/chat/`.
fn realm_base(realm_url: &str) -> Option<Url> {
    let mut url = Url::parse(realm_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Some(url)
}

/// Bidi controls of Unicode category `Cf`: the [overrides](is_bidi_override) plus the LRM,
/// RLM, and ALM marks.
fn is_bidi_control(c: char) -> bool {
    is_bidi_override(c) || matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}')
}

/// Cleans a single-token field (label, name, `alt`, `title`, code text) of all bidi controls.
fn token(text: &str) -> String {
    if text.contains(is_bidi_control) {
        text.chars().filter(|&c| !is_bidi_control(c)).collect()
    } else {
        text.to_owned()
    }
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

/// HTML and CSS whitespace: space, tab, and the newlines LF, CR, and FF.
fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

fn is_css_newline(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{c}')
}

/// A cursor over the characters of an inline `style` attribute.
struct CssScanner {
    chars: Vec<char>,
    pos: usize,
}

impl CssScanner {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn at_comment(&self) -> bool {
        self.peek() == Some('/') && self.peek_at(1) == Some('*')
    }

    /// Skips a `/* ... */` comment starting at the cursor. An unterminated comment runs to the
    /// end of the input.
    fn skip_comment(&mut self) {
        self.pos += 2;
        while let Some(c) = self.peek() {
            if c == '*' && self.peek_at(1) == Some('/') {
                self.pos += 2;
                return;
            }
            self.pos += 1;
        }
    }

    fn skip_spaces(&mut self) {
        while self.peek().is_some_and(is_html_space) {
            self.pos += 1;
        }
    }

    /// Consumes one whitespace character, treating CR LF as one.
    fn skip_newline(&mut self) {
        if self.peek() == Some('\r') && self.peek_at(1) == Some('\n') {
            self.pos += 2;
        } else {
            self.pos += 1;
        }
    }

    /// Decodes the escape after a `\` that the cursor has just passed. A hex escape takes up
    /// to six hex digits and one following CSS whitespace (CR LF counts as one). The caller
    /// handles a newline after the backslash.
    fn escape(&mut self, out: &mut String) {
        let mut hex = 0u32;
        let mut digits = 0;
        while digits < 6
            && let Some(d) = self.peek().and_then(|c| c.to_digit(16))
        {
            hex = hex * 16 + d;
            digits += 1;
            self.pos += 1;
        }
        if digits > 0 {
            if self.peek().is_some_and(is_html_space) {
                self.skip_newline();
            }
            let decoded = char::from_u32(hex)
                .filter(|c| *c != '\0')
                .unwrap_or('\u{fffd}');
            out.push(decoded);
        } else if let Some(c) = self.peek() {
            out.push(c);
            self.pos += 1;
        }
    }

    /// Reads a quoted string whose opening quote is at the cursor. Returns `None` for an
    /// unescaped newline or a missing closing quote, which make the declaration invalid.
    fn string(&mut self) -> Option<String> {
        let quote = self.peek()?;
        self.pos += 1;
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            match c {
                c if c == quote => {
                    self.pos += 1;
                    return Some(out);
                }
                c if is_css_newline(c) => return None,
                '\\' => {
                    self.pos += 1;
                    match self.peek() {
                        // A backslash before a newline is a line continuation.
                        Some(n) if is_css_newline(n) => self.skip_newline(),
                        Some(_) => self.escape(&mut out),
                        None => {}
                    }
                }
                c => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    /// Reads the contents of `url(` up to and including its `)`; the cursor is just past the
    /// `(`. Returns `None` for anything a browser would treat as a bad URL.
    fn url_body(&mut self) -> Option<String> {
        self.skip_spaces();
        if matches!(self.peek(), Some('"' | '\'')) {
            let url = self.string()?;
            self.skip_spaces();
            if self.peek() != Some(')') {
                return None;
            }
            self.pos += 1;
            return Some(url);
        }
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            self.pos += 1;
            match c {
                ')' => return Some(out),
                c if is_html_space(c) => {
                    self.skip_spaces();
                    return (self.peek() == Some(')')).then(|| {
                        self.pos += 1;
                        out
                    });
                }
                '"' | '\'' | '(' => return None,
                '\u{0}'..='\u{8}' | '\u{b}' | '\u{e}'..='\u{1f}' | '\u{7f}' => return None,
                '\\' => match self.peek() {
                    Some(n) if is_css_newline(n) => return None,
                    Some(_) => self.escape(&mut out),
                    None => return None,
                },
                c => out.push(c),
            }
        }
    }

    /// Recovers from a bad `url(`: moves the cursor past the `)` that closes it, with the
    /// cursor just past the `(`. Quoted strings, comments, and backslash escapes are skipped
    /// and nested parentheses are counted, so a `)` or `;` inside them cannot end the URL
    /// early and expose the text after it as a new declaration.
    fn skip_to_close_paren(&mut self) {
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            match c {
                '"' | '\'' => {
                    if self.string().is_none() {
                        self.pos += 1;
                    }
                }
                '/' if self.at_comment() => self.skip_comment(),
                '\\' => {
                    self.pos += 1;
                    if self.peek().is_some() {
                        self.pos += 1;
                    }
                }
                '(' => {
                    depth += 1;
                    self.pos += 1;
                }
                ')' => {
                    self.pos += 1;
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                }
                _ => self.pos += 1,
            }
        }
    }

    /// True if `url(` (any case) starts at the cursor and is not the tail of a longer name.
    fn at_url_function(&self) -> bool {
        let starts = matches!(
            self.chars.get(self.pos..self.pos + 4),
            Some(['u' | 'U', 'r' | 'R', 'l' | 'L', '('])
        );
        let after_name_char = self.pos > 0
            && self
                .chars
                .get(self.pos - 1)
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '\\'));
        starts && !after_name_char
    }

    /// Scans one declaration value up to a top-level `;` or the end. Returns the first
    /// well-formed `url(...)` in it when `want_url` is set.
    fn value(&mut self, want_url: bool) -> Option<String> {
        let mut found = None;
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            match c {
                ';' if depth == 0 => {
                    self.pos += 1;
                    break;
                }
                '/' if self.at_comment() => self.skip_comment(),
                '"' | '\'' => {
                    if self.string().is_none() {
                        // A bad string ends at the newline; skip it and carry on.
                        self.pos += 1;
                    }
                }
                '\\' => {
                    self.pos += 1;
                    if self.peek().is_some() {
                        self.pos += 1;
                    }
                }
                'u' | 'U' if self.at_url_function() => {
                    self.pos += 4;
                    let start = self.pos;
                    match self.url_body() {
                        Some(url) if want_url && found.is_none() => found = Some(url),
                        Some(_) => {}
                        None => {
                            self.pos = start;
                            self.skip_to_close_paren();
                        }
                    }
                }
                '(' | '[' | '{' => {
                    depth += 1;
                    self.pos += 1;
                }
                ')' | ']' | '}' => {
                    depth = depth.saturating_sub(1);
                    self.pos += 1;
                }
                _ => self.pos += 1,
            }
        }
        found
    }

    /// Reads a property name up to `:`. Comments are skipped. Returns `None`, after skipping
    /// the rest of the declaration, when there is no `:` before the next `;`.
    fn property(&mut self) -> Option<String> {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            match c {
                ':' => {
                    self.pos += 1;
                    return Some(name);
                }
                ';' => {
                    self.pos += 1;
                    return None;
                }
                '/' if self.at_comment() => self.skip_comment(),
                '"' | '\'' | '(' | '{' | '[' => {
                    self.value(false);
                    return None;
                }
                c => {
                    name.push(c);
                    self.pos += 1;
                }
            }
        }
        None
    }
}

/// Extracts the image URL from the `background-image` or `background` declaration of an
/// inline style.
///
/// The tokenizer has already decoded HTML entities such as `&quot;`. Declarations are split at
/// top-level semicolons; comments and quoted strings are skipped, so a `url(...)` inside a
/// comment, a string, or another property (`list-style-image`, `content`) is never returned.
/// Quoted and unquoted URLs are decoded with CSS escapes (`\"`, `\6a `) and line
/// continuations, so the caller sees the exact target a browser would load and can reject
/// unsafe schemes. Malformed URLs (an unterminated string, junk after the closing quote, a
/// quote or `(` in an unquoted URL) are ignored, as browsers ignore them.
fn style_background_url(style: &str) -> Option<String> {
    let mut scanner = CssScanner {
        chars: style.chars().collect(),
        pos: 0,
    };
    while scanner.peek().is_some() {
        let Some(name) = scanner.property() else {
            continue;
        };
        let name = name.trim_matches(is_html_space);
        let wanted = name.eq_ignore_ascii_case("background-image")
            || name.eq_ignore_ascii_case("background");
        if let Some(url) = scanner.value(wanted) {
            return Some(url);
        }
    }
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
        if is_html_space(c) {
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
    fn new(realm_url: &str) -> Self {
        Self {
            base: realm_base(realm_url),
        }
    }

    /// Resolves a link or media target. Returns `None` for unsafe or unparseable targets.
    ///
    /// The `url` crate strips leading and trailing C0 controls and spaces and removes tabs and
    /// newlines anywhere, exactly as browsers do, so obfuscated schemes such as
    /// `" java\tscript:"` parse as `javascript:` and fail the allowlist.
    ///
    /// Targets containing bidi overrides are refused. Without a usable realm, realm-relative
    /// targets are returned as written instead of being parsed and percent-encoded, so LRM,
    /// RLM, and ALM marks are refused as well. `http(s)` targets with
    /// an embedded username or password are refused because the user name can disguise the
    /// real host (`https://trusted.test@evil.test/`).
    fn resolve(&self, raw: &str) -> Option<String> {
        let raw = raw.trim();
        if raw.is_empty() || raw.contains(is_bidi_override) {
            return None;
        }
        if self.base.is_none() && raw.contains(is_bidi_control) {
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
        match parsed.scheme() {
            "http" | "https" if parsed.username().is_empty() && parsed.password().is_none() => {
                Some(parsed.to_string())
            }
            "mailto" => Some(parsed.to_string()),
            _ => None,
        }
    }

    fn resolve_media(&self, raw: Option<&str>) -> Option<String> {
        let url = self.resolve(raw?)?;
        (!url.starts_with("mailto:")).then_some(url)
    }

    /// A paragraph holding one link, used when a media embed has no usable media URL.
    fn link_paragraph(href: String, label: Option<&str>) -> Block {
        let text = label
            .map(token)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| href.clone());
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
                // A pruned item is skipped whole, not shown as an empty item.
                if !is_dropped(li) {
                    items.push(self.blocks(&li.children));
                }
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
                language: non_empty(el.attr("data-code-language"))
                    .map(token)
                    .filter(|l| !l.is_empty()),
                spans,
            });
        } else if el.has_class("spoiler-block") {
            let (header, content) = spoiler_parts(el);
            let header = header
                .map(|h| self.flat_inlines(&h.children))
                .unwrap_or_default();
            let content = content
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
                    alt: token(title.unwrap_or("")),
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
                    alt: token(non_empty(img.attr("alt")).or(title).unwrap_or("")),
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
            "code" => out.push(Inline::Code(token(&el.text_content()))),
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
        // The label is computed only for the link kinds that show it, so nested anchors do
        // not each walk their whole subtree.
        let label = || token(&el.text_content());
        let channel_id = parse_u64(el.attr("data-stream-id"));
        let href = el.attr("href").and_then(|h| self.resolve(h));
        match href {
            Some(href) if el.has_class("stream") => out.push(Inline::ChannelLink {
                channel_id,
                href,
                label: label(),
            }),
            Some(href) if el.has_class("stream-topic") => out.push(Inline::TopicLink {
                channel_id,
                href,
                label: label(),
            }),
            Some(href) if el.has_class("message-link") => out.push(Inline::MessageLink {
                href,
                label: label(),
            }),
            Some(href) => {
                let mut content = self.inlines(&el.children);
                if !has_visible_content(&content) {
                    content = vec![Inline::Text(href.clone())];
                }
                out.push(Inline::Link {
                    href,
                    title: non_empty(el.attr("title"))
                        .map(token)
                        .filter(|t| !t.is_empty()),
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
            let name = token(
                non_empty(el.attr("title"))
                    .or_else(|| non_empty(el.attr("alt")))
                    .unwrap_or("")
                    .trim_matches(':'),
            );
            match self.resolve_media(el.attr("src")) {
                Some(src) => out.push(Inline::CustomEmoji { name, src }),
                None if !name.is_empty() => push_text(out, &format!(":{name}:")),
                None => {}
            }
            return;
        }
        let alt = token(el.attr("alt").unwrap_or(""));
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
        // Computed only in the branches that use it, so nested spans do not each walk their
        // whole subtree.
        let label = || token(&el.text_content());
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
                label: label(),
            });
        } else if el.has_class("user-group-mention") {
            out.push(Inline::Mention {
                kind: MentionKind::UserGroup,
                user_id: None,
                group_id: parse_u64(el.attr("data-user-group-id")),
                silent,
                label: label(),
            });
        } else if el.has_class("topic-mention") {
            out.push(Inline::Mention {
                kind: MentionKind::TopicWildcard,
                user_id: None,
                group_id: None,
                silent,
                label: label(),
            });
        } else if el.has_class("emoji") {
            // Messages older than Zulip 1.9.2 lack `aria-label`; fall back to `title`, then to
            // the `:name:` text.
            let fallback = el.text_content();
            let name = token(
                non_empty(el.attr("aria-label"))
                    .or_else(|| non_empty(el.attr("title")))
                    .unwrap_or_else(|| fallback.trim().trim_matches(':')),
            );
            out.push(Inline::UnicodeEmoji {
                codepoints: emoji_codepoints(el),
                name,
                fallback,
            });
        } else if el.has_class("katex") || el.has_class("katex-display") {
            // `katex-display` reaches here only inside inline-only containers.
            out.push(Inline::MathInline {
                tex: tex_source(el),
            });
        } else if el.has_class("tex-error") {
            // Invalid TeX: the server shows the source text in the error span.
            push_text(out, &el.text_content());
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
/// group, outside any `<tr>`, form an implied row as in HTML parsing. Dropped row groups,
/// rows, and cells (such as a pruned `<tr class="message_inline_ref">`) are skipped.
fn table_rows(table: &Element) -> Vec<Vec<&Element>> {
    fn visit<'a>(container: &'a Element, is_table: bool, rows: &mut Vec<Vec<&'a Element>>) {
        let mut loose = Vec::new();
        for child in container.child_elements() {
            if is_dropped(child) {
                continue;
            }
            match child.name.as_str() {
                "td" | "th" => loose.push(child),
                "tr" => {
                    if !loose.is_empty() {
                        rows.push(std::mem::take(&mut loose));
                    }
                    rows.push(
                        child
                            .child_elements()
                            .filter(|c| (c.name == "td" || c.name == "th") && !is_dropped(c))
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

/// The header and content of a `div.spoiler-block`: the first descendants with the
/// `spoiler-header` and `spoiler-content` classes, in document order. The search does not
/// enter nested spoiler blocks, dropped subtrees, or a part already found, so the two parts
/// are distinct and disjoint and each element is rendered at most once.
fn spoiler_parts(block: &Element) -> (Option<&Element>, Option<&Element>) {
    fn walk<'a>(
        el: &'a Element,
        header: &mut Option<&'a Element>,
        content: &mut Option<&'a Element>,
    ) {
        for child in el.child_elements() {
            if header.is_some() && content.is_some() {
                return;
            }
            if is_dropped(child) || child.has_class("spoiler-block") {
                continue;
            }
            if child.has_class("spoiler-header") {
                header.get_or_insert(child);
            } else if child.has_class("spoiler-content") {
                content.get_or_insert(child);
            } else {
                walk(child, header, content);
            }
        }
    }
    let (mut header, mut content) = (None, None);
    walk(block, &mut header, &mut content);
    (header, content)
}

/// Longest Pygments token class kept on a [`CodeSpan`].
const MAX_CODE_CLASS_LEN: usize = 16;

fn code_spans(pre: &Element) -> Vec<CodeSpan> {
    fn walk(nodes: &[Node], class: Option<&str>, out: &mut Vec<CodeSpan>) {
        for node in nodes {
            match node {
                Node::Text(t) if !t.is_empty() => {
                    let text = token(t);
                    if text.is_empty() {
                        continue;
                    }
                    match out.last_mut() {
                        Some(last) if last.class.as_deref() == class => last.text.push_str(&text),
                        _ => out.push(CodeSpan {
                            text,
                            class: class.map(str::to_owned),
                        }),
                    }
                }
                Node::Text(_) => {}
                Node::Element(el) if is_dropped(el) => {}
                Node::Element(el) => {
                    // Pygments emits one short class per token span (`k`, `s2`, `hll`, ...).
                    // Longer or unusual names are ignored: every text run below the span
                    // copies the class, so a long one would multiply the output size.
                    let own = el.classes().next().filter(|c| {
                        c.len() <= MAX_CODE_CLASS_LEN
                            && c.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    });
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
    fn dropped_wrappers_cannot_be_broken_out_of() {
        for html in [
            "<p><noframes><p>injected</p></noframes></p>",
            "<p><noframes></p><p>injected</p></noframes></p>",
            "<ul><li><template><li>injected</li></template></li></ul>",
            "<table><tr><td><template><td>injected</td></template></td></tr></table>",
            "<ul><li><div class=\"message_inline_ref\"><li>injected</li></div></li></ul>",
            "<div><template></div><a href=\"https://evil.test\">injected</a></template></div>",
            "<p><svg></p><p>injected</p></svg></p>",
            "<p><object></p><a href=\"https://evil.test\">injected</a></object></p>",
            "<p><head></p><p>injected</p></head></p>",
        ] {
            let doc = parse_zulip_html(html, REALM);
            let shown = format!("{doc:?}");
            assert!(!shown.contains("injected"), "{html}: {shown}");
            assert!(!shown.contains("evil.test"), "{html}: {shown}");
            // Content after the wrapper is still shown.
            let doc = parse_zulip_html(&format!("{html}<p>after</p>"), REALM);
            assert!(doc.plain_text().contains("after"), "{html}: {doc:?}");
        }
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
            // Only `background` and `background-image` count.
            ("list-style-image: url(/list.png)", None),
            ("content: \"url(/content.png)\"", None),
            ("--x: url(/custom.png)", None),
            ("background-color: url(/color.png)", None),
            (
                "list-style-image: url(/list.png); background-image: url(/bg.png)",
                Some("/bg.png"),
            ),
            (" Background : url(/spaced.png)", Some("/spaced.png")),
            // Comments and strings hide declarations and URLs.
            (
                "color: red /* ; background-image: url(/comment.png) */",
                None,
            ),
            (
                "color: red /* unterminated ; background-image: url(/x.png)",
                None,
            ),
            (
                "/* c */background-image/* c */: /* url(/no.png) */ url(/yes.png)",
                Some("/yes.png"),
            ),
            (
                "font-family: \"a; background-image: url(/string.png)\"",
                None,
            ),
            (
                "font-family: 'a\\'; background: url(/escaped-quote.png)'",
                None,
            ),
            ("background: myurl(/prefixed.png)", None),
            (
                "background: rgb(0 0 0) url(/second.png)",
                Some("/second.png"),
            ),
            // Escapes and line continuations.
            ("background: url(\"/a\\\nb.png\")", Some("/ab.png")),
            ("background: url(\"/a\\\r\nb.png\")", Some("/ab.png")),
            ("background: url(\"/a\\\rb.png\")", Some("/ab.png")),
            ("background: url(\"/a\\\u{c}b.png\")", Some("/ab.png")),
            ("background: url(/a\\\nb.png)", None),
            ("background: url(\"/a\nb.png\")", None),
            (
                "background: url(\"\\6a\r\navascript:x\")",
                Some("javascript:x"),
            ),
            ("background: url(\"\\6a\u{a0}x\")", Some("j\u{a0}x")),
            ("background: url(\"\\110000x\")", Some("\u{fffd}x")),
            ("background: url(\"\\d800x\")", Some("\u{fffd}x")),
            ("background: url(/\\28 1\\29.png)", Some("/(1).png")),
            // Junk after the closing quote, or inside an unquoted URL, voids the URL.
            ("background: url(\"/a.png\"x)", None),
            ("background: url(\"/a.png\" x)", None),
            ("background: url(\"/a.png\"  )", Some("/a.png")),
            ("background: url(/a b.png)", None),
            ("background: url(/a\"b.png)", None),
            ("background: url(/a(b.png)", None),
            ("background: url(/a\u{1}b.png)", None),
            (
                "background: url(\"/bad\"x); background-image: url(/good.png)",
                Some("/good.png"),
            ),
            // A bad URL ends at its own closing parenthesis, not at one inside a string or
            // after an escape.
            (
                "list-style-image: url(\"a); background: url(/smuggled.png)\" x);",
                None,
            ),
            (
                "list-style-image: url(a\\) ; background: url(/smuggled.png) b);",
                None,
            ),
            (
                "list-style-image: url(a b (c) d); background: url(/after.png)",
                Some("/after.png"),
            ),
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
    fn link_targets_with_credentials_are_refused() {
        let ctx = Ctx::new(REALM);
        for raw in [
            "https://trusted.test@evil.test/",
            "http://user:pass@evil.test/",
            "https://:pass@evil.test/",
            "//user@evil.test/",
        ] {
            assert_eq!(ctx.resolve(raw), None, "{raw}");
        }
        assert_eq!(
            ctx.resolve("https://ok.test/a@b").as_deref(),
            Some("https://ok.test/a@b")
        );
        assert_eq!(
            ctx.resolve("mailto:a@b.test").as_deref(),
            Some("mailto:a@b.test")
        );
    }

    #[test]
    fn bidi_controls_in_targets() {
        let with_realm = Ctx::new(REALM);
        let without = Ctx { base: None };
        for raw in [
            "https://ok.test/\u{202e}gpj.exe",
            "/user_uploads/\u{2066}a.png",
            "#\u{202a}x",
        ] {
            assert_eq!(with_realm.resolve(raw), None, "{raw:?}");
            assert_eq!(without.resolve(raw), None, "{raw:?}");
        }
        for raw in [
            "/a\u{200e}.png",
            "#x\u{200f}",
            "/\u{61c}a",
            "https://ok.test/\u{200f}",
        ] {
            assert_eq!(without.resolve(raw), None, "{raw:?}");
        }
        // With a realm, marks are percent-encoded by the URL parser.
        assert_eq!(
            with_realm.resolve("/a\u{200f}.png").as_deref(),
            Some("https://chat.zune.test/a%E2%80%8F.png")
        );
    }

    #[test]
    fn realm_url_validation() {
        let base = |realm: &str| realm_base(realm).map(|u| u.to_string());
        assert_eq!(
            base(" https://chat.zune.test ").as_deref(),
            Some("https://chat.zune.test/")
        );
        assert_eq!(
            base("https://zune.test/team?x=1#f").as_deref(),
            Some("https://zune.test/team/")
        );
        assert_eq!(
            base("http://127.0.0.1:9991").as_deref(),
            Some("http://127.0.0.1:9991/")
        );
        for bad in [
            "",
            "not a url",
            "ftp://zune.test/",
            "file:///etc/",
            "javascript:alert(1)//",
            "https://user@zune.test/",
            "https://user:pw@zune.test/",
            "mailto:a@zune.test",
        ] {
            assert_eq!(base(bad), None, "{bad}");
        }
        let doc = parse_zulip_html(
            "<p><a href=\"user_uploads/1/a.txt\">a</a></p>",
            "https://zune.test/team",
        );
        assert!(
            matches!(&doc.blocks[..], [Block::Paragraph(i)]
                if matches!(&i[..], [Inline::Link { href, .. }]
                    if href == "https://zune.test/team/user_uploads/1/a.txt")),
            "{doc:?}"
        );
    }

    #[test]
    fn single_token_fields_lose_bidi_marks() {
        let doc = parse_zulip_html(
            concat!(
                "<p><span class=\"user-mention\" data-user-id=\"1\">@\u{200f}Ann</span>",
                "<a href=\"/x\" title=\"t\u{200e}\">\u{5e9}\u{200f}\u{5dc}</a>",
                "<img alt=\"a\u{61c}\" src=\"/i.png\"></p>"
            ),
            REALM,
        );
        let Some(Block::Paragraph(inlines)) = doc.blocks.first() else {
            panic!("{doc:?}");
        };
        assert!(matches!(&inlines[0], Inline::Mention { label, .. } if label == "@Ann"));
        // Link text is prose and keeps its RLM; the title is a single token.
        assert!(
            matches!(&inlines[1], Inline::Link { title: Some(t), content, .. }
            if t == "t" && content == &vec![Inline::Text("\u{5e9}\u{200f}\u{5dc}".to_owned())])
        );
        assert!(matches!(&inlines[2], Inline::InlineImage { alt, .. } if alt == "a"));
    }

    #[test]
    fn pruned_list_items_and_table_parts_are_skipped() {
        let doc = parse_zulip_html(
            "<ul><li>a</li><li class=\"message_inline_ref\">LEAK</li><li>b</li></ul>",
            REALM,
        );
        let Some(Block::List { items, .. }) = doc.blocks.first() else {
            panic!("{doc:?}");
        };
        assert_eq!(items.len(), 2, "{doc:?}");
        for html in [
            "<table><tbody class=\"message_inline_ref\"><tr><td>LEAK</td></tr></tbody><tbody><tr><td>ok</td></tr></tbody></table>",
            "<table><tr class=\"message_inline_image_title\"><td>LEAK</td></tr><tr><td>ok</td></tr></table>",
            "<table><tr><td class=\"message_inline_image_desc\">LEAK</td><td>ok</td></tr></table>",
            "<table><td class=\"message_inline_ref\">LEAK</td><td>ok</td></table>",
        ] {
            let doc = parse_zulip_html(html, REALM);
            let text = format!("{doc:?}");
            assert!(!text.contains("LEAK"), "{html}: {text}");
            assert!(
                matches!(doc.blocks.as_slice(), [Block::Table { rows, .. }]
                    if rows == &vec![vec![vec![Inline::Text("ok".to_owned())]]]),
                "{html}: {text}"
            );
        }
    }

    fn debug_len(doc: &RenderDoc) -> usize {
        format!("{doc:?}").len()
    }

    #[test]
    fn nested_spoilers_do_not_amplify() {
        for part in [
            "<div class=\"spoiler-header spoiler-content\">",
            "<div class=\"spoiler-content\"><div class=\"spoiler-header\">",
            "<div class=\"spoiler-header\"><div class=\"spoiler-content\">",
        ] {
            let level = format!("<div class=\"spoiler-block\">{part}x");
            let html = level.repeat(24);
            let doc = parse_zulip_html(&html, REALM);
            assert!(
                debug_len(&doc) < 8 * html.len(),
                "{part}: {} bytes of output from {} bytes",
                debug_len(&doc),
                html.len()
            );
        }
    }

    #[test]
    fn nested_anchors_do_not_amplify() {
        for open in [
            "<a href=\"/x\">x",
            "<a class=\"stream\" href=\"/x\">x",
            "<a class=\"message-link\" href=\"/x\"><span class=\"user-mention\">x",
        ] {
            let html = open.repeat(200);
            let doc = parse_zulip_html(&html, REALM);
            assert!(
                debug_len(&doc) < 8 * html.len(),
                "{open}: {} bytes of output from {} bytes",
                debug_len(&doc),
                html.len()
            );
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

    #[test]
    fn media_targets_reject_mailto() {
        let html = concat!(
            r#"<img src="mailto:a@b.test" alt="img">"#,
            r#"<img class="inline-image" src="mailto:a@b.test" data-original-src="mailto:a@b.test" alt="in">"#,
            r#"<img class="emoji" title="e" src="mailto:a@b.test">"#,
            r#"<video src="mailto:a@b.test"></video>"#,
            r#"<audio src="mailto:a@b.test" data-original-url="mailto:a@b.test"></audio>"#,
            r#"<div class="youtube-video"><a href="https://ok.test"><img src="mailto:a@b.test"></a></div>"#,
            r#"<div class="message_embed"><a class="message_embed_image" href="https://ok.test" style="background-image: url(mailto:a@b.test)"></a><div class="message_embed_title"><a href="https://ok.test">T</a></div></div>"#,
        );
        for realm in [REALM, "not a url"] {
            let doc = parse_zulip_html(html, realm);
            for block in &doc.blocks {
                assert!(
                    !matches!(block, Block::Image { src, .. } if src.starts_with("mailto:")),
                    "{block:?}"
                );
                assert!(
                    !matches!(block, Block::Video { src, .. } if src.starts_with("mailto:")),
                    "{block:?}"
                );
                assert!(
                    !matches!(block, Block::Audio { src, .. } if src.starts_with("mailto:")),
                    "{block:?}"
                );
                assert!(
                    !matches!(block, Block::LinkEmbed { image_url: Some(u), .. } if u.starts_with("mailto:")),
                    "{block:?}"
                );
                if let Block::Paragraph(inlines) = block {
                    for inline in inlines {
                        assert!(
                            !matches!(inline, Inline::CustomEmoji { src, .. } | Inline::InlineImage { src, .. } if src.starts_with("mailto:")),
                            "{inline:?}"
                        );
                    }
                }
            }
            let plain = doc.plain_text();
            assert!(plain.contains(":e:"), "{realm}: {plain:?}");
        }
    }

    #[test]
    fn code_span_classes_are_bounded_and_coalesced() {
        let html = concat!(
            r#"<pre><code>"#,
            r#"<span class="0123456789abcdef">ok</span>"#,
            r#"<span class="0123456789abcdefg">long</span>"#,
            r#"<span class="bad$char">sym</span>"#,
            r#"<span class="k"><span class="too_long_class_name">inner</span></span>"#,
            r#"</code></pre>"#,
        );
        let doc = parse_zulip_html(html, REALM);
        assert_eq!(
            doc.blocks,
            vec![Block::CodeBlock {
                language: None,
                spans: vec![
                    CodeSpan {
                        text: "ok".to_owned(),
                        class: Some("0123456789abcdef".to_owned()),
                    },
                    CodeSpan {
                        text: "longsym".to_owned(),
                        class: None,
                    },
                    CodeSpan {
                        text: "inner".to_owned(),
                        class: Some("k".to_owned()),
                    },
                ],
            }]
        );
    }
}
