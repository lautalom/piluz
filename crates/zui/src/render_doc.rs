//! Draws a [`RenderDoc`](zrender::RenderDoc) with native Rune elements.

use std::ops::Range;
use std::sync::OnceLock;

use rune::{
    Align, Color, Direction, El, InlineBox, InlineImage, Link, LinkPaint, Pixels, Span, SurfaceFit,
    TextStyle, Tx, col, el, rich, row, text,
};
use rune_kit::{InlineBoxItem, InlineDecorations};
use zmodel::{AccountId, MessageId};
use zrender::{Block, CodeSpan, Inline};

use crate::i18n::{Tr, t};
use crate::inline_math::{DIALECT, MathLine};
use crate::intent::HostIntent;
use crate::overlay::{ActiveOverlay, ImageViewerState};
use crate::state::{HasViewState, MediaPlaceholder, MessageRow, PiluzViewState};
use crate::theme::{BODY, HEADING, IMAGE_MAX, MONO, MONO_SMALL, Palette, SMALL};

/// Decodes a dash-separated hex codepoint sequence (`1f937-200d-2640`) into the emoji it
/// names, so the OS colour emoji font draws it. Returns `fallback` when any part is not a
/// valid Unicode scalar value.
pub(crate) fn decode_unicode_emoji(codepoints: &str, fallback: &str) -> String {
    let decoded: Option<String> = codepoints
        .split('-')
        .map(|part| {
            if part.is_empty() || part.len() > 6 {
                return None;
            }
            u32::from_str_radix(part, 16).ok().and_then(char::from_u32)
        })
        .collect();
    match decoded {
        Some(s) if !s.is_empty() => s,
        _ => fallback.to_owned(),
    }
}

/// The longest run of consecutive backticks in `s`.
pub(crate) fn max_backtick_run(s: &str) -> usize {
    s.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// `tex` inside a ```` ```math ```` fence for rune-kit's sandboxed math renderer. The fence is
/// one backtick longer than any backtick run in `tex` (and at least three), so TeX from a
/// message cannot close the fence early and inject Markdown after it.
pub(crate) fn math_fence(tex: &str) -> String {
    let n = max_backtick_run(tex).max(2) + 1;
    let fence = "`".repeat(n);
    format!("{fence}math\n{tex}\n{fence}\n")
}

/// The size of an image that is not decoded and whose size is not known.
pub(crate) const UNKNOWN_IMAGE: (f32, f32) = (320.0, 180.0);

/// The largest size of an image in a line of text.
pub(crate) const INLINE_IMAGE_MAX: (f32, f32) = (200.0, 150.0);

/// The size of the thumbnail in a link card.
pub(crate) const LINK_THUMB: (f32, f32) = (64.0, 64.0);

/// Scales `(w, h)` down to fit `max`, keeping the aspect ratio. Never scales up.
pub(crate) fn fit_within(w: f32, h: f32, max: (f32, f32)) -> (f32, f32) {
    if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
        return max;
    }
    let scale = (max.0 / w).min(max.1 / h).min(1.0);
    ((w * scale).max(1.0), (h * scale).max(1.0))
}

/// The last path segment of a URL, for media card labels.
fn file_name(url: &str) -> &str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path)
}

fn heading_style(level: u8) -> TextStyle {
    let size = match level {
        1 => 20.0,
        2 => 18.0,
        3 => 16.0,
        4 => 15.0,
        5 => 14.0,
        _ => 13.0,
    };
    TextStyle::new(size, 650.0)
}

/// Colour for a Pygments token class (`k`, `s2`, `nf`, ...).
fn token_color(p: &Palette, class: &str) -> Option<Color> {
    let color = match class {
        "nf" | "fm" => p.syntax_function,
        "nc" | "nn" | "nd" | "kt" => p.syntax_type,
        "nb" | "bp" | "o" | "ow" => p.syntax_builtin,
        "err" | "gd" => p.danger,
        "gi" => p.syntax_string,
        c if c.starts_with('k') => p.syntax_keyword,
        c if c.starts_with('s') => p.syntax_string,
        c if c.starts_with('c') => p.syntax_comment,
        c if c.starts_with('m') || c == "il" => p.syntax_number,
        _ => return None,
    };
    Some(color)
}

/// The look applied to a run of inline text.
#[derive(Clone, Copy, Default)]
struct RunStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    mono: bool,
    color: Option<Color>,
    bg: Option<Color>,
}

/// First strong isolate and pop directional isolate: text between them lays out left to right
/// whatever surrounds it, as HTML's `<bdi dir="ltr">` does.
const LRI: char = '\u{2066}';
const PDI: char = '\u{2069}';

/// Custom emoji and inline images: pixels drawn over the text that names them.
struct Picture {
    range: Range<usize>,
    pixels: Pixels,
    width: f32,
    ascent: f32,
    descent: f32,
    label: String,
}

/// Accumulates inlines into one wrapped, selectable rich text element.
struct RichText<'a> {
    view: &'a PiluzViewState,
    p: &'a Palette,
    tr: Tr,
    /// The text of another Organization's row, see [`DocCx::foreign`].
    foreign: bool,
    text: String,
    spans: Vec<Span>,
    strikes: Vec<Range<usize>>,
    links: Vec<(Range<usize>, String)>,
    pictures: Vec<Picture>,
    /// The TeX of each inline formula.
    math: Vec<Range<usize>>,
}

impl<'a> RichText<'a> {
    fn new(view: &'a PiluzViewState, p: &'a Palette) -> Self {
        Self {
            view,
            p,
            tr: view.tr(),
            foreign: false,
            text: String::new(),
            spans: Vec::new(),
            strikes: Vec::new(),
            links: Vec::new(),
            pictures: Vec::new(),
            math: Vec::new(),
        }
    }

    fn run(&mut self, s: &str, style: RunStyle) -> Range<usize> {
        let start = self.text.len();
        self.text.push_str(s);
        let end = self.text.len();
        if start == end {
            return start..end;
        }
        let mut span = Span::new(start, end);
        let mut styled = false;
        if style.bold {
            span = span.bold();
            styled = true;
        }
        if style.italic {
            span = span.italic();
            styled = true;
        }
        if style.mono {
            span = span.mono();
            styled = true;
        }
        if let Some(c) = style.color {
            span = span.color(c);
            styled = true;
        }
        if let Some(bg) = style.bg {
            span = span.bg(bg, 2.0);
            styled = true;
        }
        if styled {
            self.spans.push(span);
        }
        if style.strike {
            self.strikes.push(start..end);
        }
        start..end
    }

    fn link(&mut self, range: Range<usize>, href: &str) {
        if !range.is_empty() {
            self.links.push((range, href.to_owned()));
        }
    }

    fn media(&self, src: &str) -> Option<&'a Pixels> {
        self.view.media.pixels(src).filter(|_| !self.foreign)
    }

    fn inlines(&mut self, inlines: &[Inline], style: RunStyle) {
        for inline in inlines {
            self.inline(inline, style);
        }
    }

    fn inline(&mut self, inline: &Inline, style: RunStyle) {
        let p = self.p;
        match inline {
            Inline::Text(t) => {
                self.run(t, style);
            }
            Inline::Bold(c) => self.inlines(
                c,
                RunStyle {
                    bold: true,
                    ..style
                },
            ),
            Inline::Italic(c) => self.inlines(
                c,
                RunStyle {
                    italic: true,
                    ..style
                },
            ),
            Inline::Strike(c) => self.inlines(
                c,
                RunStyle {
                    strike: true,
                    color: Some(style.color.unwrap_or(p.text_muted)),
                    ..style
                },
            ),
            Inline::Code(t) => {
                self.run(
                    t,
                    RunStyle {
                        mono: true,
                        bg: Some(p.raised),
                        ..style
                    },
                );
            }
            Inline::Link { href, content, .. } => {
                let look = RunStyle {
                    color: Some(p.accent),
                    ..style
                };
                let start = self.text.len();
                self.inlines(content, look);
                let end = self.text.len();
                self.link(start..end, href);
            }
            Inline::Mention { silent, label, .. } => {
                let look = if *silent {
                    RunStyle {
                        color: Some(p.text_muted),
                        bg: Some(p.raised),
                        ..style
                    }
                } else {
                    RunStyle {
                        bold: true,
                        color: Some(p.mention_text),
                        bg: Some(p.mention_bg),
                        ..style
                    }
                };
                self.run(label, look);
            }
            Inline::ChannelLink { href, label, .. }
            | Inline::TopicLink { href, label, .. }
            | Inline::MessageLink { href, label } => {
                let range = self.run(
                    label,
                    RunStyle {
                        bold: true,
                        color: Some(p.accent),
                        ..style
                    },
                );
                self.link(range, href);
            }
            Inline::UnicodeEmoji {
                codepoints,
                fallback,
                ..
            } => {
                self.run(&decode_unicode_emoji(codepoints, fallback), style);
            }
            Inline::CustomEmoji { name, src } => {
                let label = format!(":{name}:");
                match self.media(src) {
                    Some(px) => {
                        let range = self.run(&label, style);
                        self.pictures.push(Picture {
                            range,
                            pixels: px.clone(),
                            width: 18.0,
                            ascent: 14.0,
                            descent: 4.0,
                            label,
                        });
                    }
                    None => {
                        self.run(
                            &label,
                            RunStyle {
                                color: Some(p.text_muted),
                                ..style
                            },
                        );
                    }
                }
            }
            Inline::InlineImage { src, alt } => {
                let label = if alt.is_empty() {
                    t!(self.tr, "doc.image_inline")
                } else {
                    alt.as_str()
                };
                match self.media(src) {
                    Some(px) => {
                        let (w, h) = px.size();
                        let (w, h) = fit_within(w as f32, h as f32, INLINE_IMAGE_MAX);
                        let range = self.run(label, style);
                        self.pictures.push(Picture {
                            range,
                            pixels: px.clone(),
                            width: w,
                            ascent: h,
                            descent: 0.0,
                            label: label.to_owned(),
                        });
                    }
                    None => {
                        self.run(
                            &format!("[{label}]"),
                            RunStyle {
                                color: Some(p.text_muted),
                                ..style
                            },
                        );
                    }
                }
            }
            Inline::Timestamp { display, .. } => {
                self.run(
                    display,
                    RunStyle {
                        color: Some(p.text),
                        bg: Some(p.raised),
                        ..style
                    },
                );
            }
            Inline::MathInline { tex } => {
                let range = self.run(
                    tex,
                    RunStyle {
                        mono: true,
                        color: Some(p.syntax_type),
                        ..style
                    },
                );
                if !range.is_empty() {
                    self.math.push(range);
                }
            }
            Inline::LineBreak => self.text.push('\n'),
        }
    }

    /// The line as Markdown, when it has math and Markdown can carry it.
    fn math_line(&self) -> Option<MathLine> {
        MathLine::new(&self.text, &self.math, &self.strikes, &self.links)
    }

    fn finish<S: HasViewState>(self, font: TextStyle, color: Color, selectable: bool) -> El {
        if let Some(line) = self.math_line() {
            return self.finish_math::<S>(line, font, color, selectable);
        }
        // Math in a line that cannot be written as Markdown stays the TeX that `inline` styled.
        let RichText {
            text: content,
            spans,
            strikes,
            links,
            pictures,
            foreign,
            ..
        } = self;
        let mut e = rich(content, spans)
            .font(font)
            .color(color)
            .w_full()
            .dir(Direction::Auto)
            .selectable(selectable);
        if !strikes.is_empty() {
            e = e.strikes(strikes.into_iter().map(|r| (r.start, r.end, None)));
        }
        for p in pictures {
            let image = InlineImage::new(p.pixels, p.width, p.ascent, p.descent).label(p.label);
            e = e.inline_image(p.range, image);
        }
        if !links.is_empty() {
            let mut hrefs = Vec::with_capacity(links.len());
            for (i, (range, href)) in links.into_iter().enumerate() {
                e = e.link(Link::new(range, i.to_string()).href(href.clone()));
                hrefs.push(href);
            }
            e = e.on_link(move |s: &mut S, id: &str, _tx: &mut Tx| {
                if let Some(href) = id.parse::<usize>().ok().and_then(|i| hrefs.get(i)) {
                    queue_url(s, href, foreign);
                }
            });
        }
        e
    }

    /// The same line drawn by `rune_kit::Markdown`, which typesets the math over its TeX. The TeX
    /// shows until that is done, or for good when it fails. `line` carries only the text,
    /// strikethroughs and links; the rest of the look is laid over it here.
    fn finish_math<S: HasViewState>(
        self,
        line: MathLine,
        font: TextStyle,
        color: Color,
        selectable: bool,
    ) -> El {
        static DARK_STYLE: OnceLock<rune_kit::MarkdownStyle> = OnceLock::new();
        static LIGHT_STYLE: OnceLock<rune_kit::MarkdownStyle> = OnceLock::new();
        let base = if self.p.is_dark {
            DARK_STYLE
                .get_or_init(|| rune_kit::MarkdownStyle::neutral(true).paragraph_margin(0.0, 0.0))
        } else {
            LIGHT_STYLE
                .get_or_init(|| rune_kit::MarkdownStyle::neutral(false).paragraph_margin(0.0, 0.0))
        };
        let style = base
            .clone()
            .selection(self.p.selection)
            .body_font(font)
            .text(color);
        let mut spans = self.spans;
        for s in &mut spans {
            let r = line.shift_range(&(s.start as usize..s.end as usize));
            *s = Span {
                start: r.start as u32,
                end: r.end as u32,
                ..s.clone()
            };
        }
        // The delimiters are only there for the parser.
        spans.extend(
            line.delimiters()
                .map(|r| Span::new(r.start, r.end).size(0.0)),
        );
        let mut pictures = self.pictures;
        for p in &mut pictures {
            p.range = line.shift_range(&p.range);
        }
        let link = Span::new(0, 0).color(self.p.accent);
        let foreign = self.foreign;
        rune_kit::Markdown::new(line.source)
            .dialect(DIALECT)
            .selectable(selectable)
            .link_style(move |_| Some((link.clone(), LinkPaint::new())))
            .on_link(move |s: &mut S, href| queue_url(s, href, foreign))
            .on_inline_text(move |_, _| {
                let mut look = InlineDecorations::new().with_spans(spans.iter().cloned());
                for (i, p) in pictures.iter().enumerate() {
                    let height = p.ascent + p.descent;
                    let image = el()
                        .key(format!("picture-{i}"))
                        .role("img")
                        .label(p.label.clone())
                        .size(p.width, height)
                        .pixels(&p.pixels);
                    let slot = InlineBox::new(p.width, height).baseline(p.ascent);
                    look.push_inline_box(
                        InlineBoxItem::replace(p.range.clone(), slot, image)
                            .a11y_exclude_replaced(true),
                    );
                }
                look
            })
            .render(&style)
            .w_full()
    }
}

/// The lines of text past which an open spoiler gets a button at its end.
const LONG_SPOILER_LINES: usize = 10;

/// The lines of text `blocks` show. A closed spoiler shows its header only. `next` is the index
/// of the next spoiler, as `count_spoilers` counts them, and `is_open` takes one.
fn shown_lines(blocks: &[Block], next: &mut usize, is_open: &dyn Fn(usize) -> bool) -> usize {
    let mut lines = 0;
    for block in blocks {
        lines += match block {
            Block::Quote(inner) => shown_lines(inner, next, is_open),
            Block::List { items, .. } => items
                .iter()
                .map(|item| shown_lines(item, next, is_open))
                .sum(),
            Block::Spoiler { content, .. } => {
                let index = *next;
                *next += 1;
                if is_open(index) {
                    1 + shown_lines(content, next, is_open)
                } else {
                    *next += count_spoilers(content);
                    1
                }
            }
            other => {
                let mut text = String::new();
                other.push_text(&mut text);
                text.lines().count()
            }
        };
    }
    lines
}

/// Counts the spoilers in `blocks`, including nested ones, so a closed spoiler still advances
/// the spoiler index of those after it.
fn count_spoilers(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            Block::Spoiler { content, .. } => 1 + count_spoilers(content),
            Block::Quote(inner) => count_spoilers(inner),
            Block::List { items, .. } => items.iter().map(|i| count_spoilers(i)).sum(),
            _ => 0,
        })
        .sum()
}

/// Whether `url` is an upload of the Organization at `realm_url` that `app` fetches with the
/// Account's credentials. `zapi` refuses encoded separators, so those open in the browser.
fn is_upload(realm_url: &str, url: &str) -> bool {
    let realm = realm_url.trim_end_matches('/');
    let Some(path) = url
        .strip_prefix(realm)
        .and_then(|rest| rest.strip_prefix("/user_uploads/"))
    else {
        return false;
    };
    let path = path.to_ascii_lowercase();
    !realm.is_empty()
        && !["%2f", "%5c", "%25", ";", "\\"]
            .iter()
            .any(|refused| path.contains(refused))
}

fn is_web_url(url: &str) -> bool {
    crate::state::strip_scheme(url, "http://").is_some()
        || crate::state::strip_scheme(url, "https://").is_some()
}

/// Queues a pressed link for `app` to open. `app` resolves a relative URL against the active
/// Organization, so one from another Organization's row (`foreign`) is refused.
fn queue_url<S: HasViewState>(s: &mut S, url: &str, foreign: bool) {
    if !foreign || is_web_url(url) {
        s.view_state_mut()
            .push_intent(HostIntent::OpenUrl(url.to_owned()));
    }
}

fn open_url<S: HasViewState>(url: String, foreign: bool) -> impl Fn(&mut S) + 'static {
    move |s: &mut S| queue_url(s, &url, foreign)
}

/// Per-message rendering context.
struct DocCx<'a> {
    view: &'a PiluzViewState,
    p: &'a Palette,
    tr: Tr,
    msg: MessageId,
    /// The Account of a row that is not the active Account's. Images in `view` are the active
    /// Organization's and never show in it.
    foreign: Option<&'a AccountId>,
    /// Index of the next spoiler, in document order.
    spoiler: usize,
}

impl<'a> DocCx<'a> {
    fn rich_text(&self) -> RichText<'a> {
        RichText {
            foreign: self.foreign.is_some(),
            ..RichText::new(self.view, self.p)
        }
    }

    fn media(&self, src: &str) -> Option<&'a Pixels> {
        self.view
            .media
            .pixels(src)
            .filter(|_| self.foreign.is_none())
    }

    fn rich<S: HasViewState>(&self, inlines: &[Inline], font: TextStyle, color: Color) -> El {
        let mut r = self.rich_text();
        r.inlines(inlines, RunStyle::default());
        r.finish::<S>(font, color, true)
    }

    fn blocks<S: HasViewState>(&mut self, blocks: &[Block], depth: usize) -> Vec<El> {
        blocks
            .iter()
            .enumerate()
            .map(|(i, b)| self.block::<S>(b, depth).key(format!("b{i}")))
            .collect()
    }

    fn block<S: HasViewState>(&mut self, block: &Block, depth: usize) -> El {
        let p = self.p;
        match block {
            Block::Paragraph(inlines) => self.rich::<S>(inlines, BODY, p.text),
            Block::Heading { level, inlines } => self
                .rich::<S>(inlines, heading_style(*level), p.text)
                .role("heading")
                .pt(4.0),
            Block::CodeBlock { language, spans } => self.code_block(language.as_deref(), spans),
            Block::Quote(inner) => col()
                .w_full()
                .gap(6.0)
                .pl(12.0)
                .border_sides([0.0, 0.0, 0.0, 3.0], p.text_faint)
                .children(self.blocks::<S>(inner, depth)),
            Block::List {
                ordered,
                start,
                items,
            } => self.list::<S>(*ordered, *start, items, depth),
            Block::Table { headers, rows } => self.table::<S>(headers, rows),
            Block::Spoiler { header, content } => self.spoiler::<S>(header, content, depth),
            Block::Image {
                src,
                href,
                alt,
                dimensions,
                placeholder,
            } => self.image::<S>(src, href.as_deref(), alt, *dimensions, *placeholder),
            Block::Video { src, href } => media_card::<S>(
                p,
                "▶",
                t!(self.tr, "doc.video"),
                src,
                href.clone().unwrap_or_else(|| src.clone()),
                self.foreign.is_some(),
            ),
            Block::Audio { src, original_url } => media_card::<S>(
                p,
                "♪",
                t!(self.tr, "doc.audio"),
                src,
                original_url.clone().unwrap_or_else(|| src.clone()),
                self.foreign.is_some(),
            ),
            Block::LinkEmbed {
                href,
                title,
                description,
                image_url,
            } => self.link_embed::<S>(href, title, description, image_url.as_deref()),
            Block::MathDisplay { tex } => {
                static DARK_MATH_STYLE: OnceLock<rune_kit::MarkdownStyle> = OnceLock::new();
                static LIGHT_MATH_STYLE: OnceLock<rune_kit::MarkdownStyle> = OnceLock::new();
                let base = if p.is_dark {
                    DARK_MATH_STYLE.get_or_init(|| rune_kit::MarkdownStyle::neutral(true))
                } else {
                    LIGHT_MATH_STYLE.get_or_init(|| rune_kit::MarkdownStyle::neutral(false))
                };
                let style = base
                    .clone()
                    .text(p.text)
                    .muted(p.text_muted)
                    .code_block(p.code_bg, p.hairline)
                    .code_block_text(p.text)
                    .plain_code_text(p.text);
                col()
                    .w_full()
                    .role("math")
                    .label(tex.clone())
                    .dir(Direction::Ltr)
                    .child(
                        rune_kit::Markdown::new(math_fence(tex))
                            .render(&style)
                            .key("tex"),
                    )
            }
            Block::Rule => el()
                .w_full()
                .h(1.0)
                .my(4.0)
                .fill(p.hairline)
                .role("separator"),
        }
    }

    fn code_block(&self, language: Option<&str>, spans: &[CodeSpan]) -> El {
        let p = self.p;
        let mut code = String::new();
        let mut colored = Vec::new();
        for span in spans {
            let start = code.len();
            code.push_str(&span.text);
            let end = code.len();
            if let Some(color) = span.class.as_deref().and_then(|c| token_color(p, c)) {
                let mut s = Span::new(start, end).color(color);
                if span.class.as_deref().is_some_and(|c| c.starts_with('c')) {
                    s = s.italic();
                }
                colored.push(s);
            }
        }
        let len = code.trim_end_matches('\n').len();
        code.truncate(len);
        colored.retain(|s| (s.start as usize) < len);
        for s in &mut colored {
            s.end = s.end.min(len as u32);
        }
        let header = language.map(|lang| {
            row().key("lang").a11y_hidden().child(
                el().key("pill")
                    .h(20.0)
                    .px(8.0)
                    .radius(10.0)
                    .center()
                    .fill(p.raised)
                    .child(
                        text(lang.to_owned())
                            .key("name")
                            .font(MONO_SMALL)
                            .color(p.text_muted),
                    ),
            )
        });
        col()
            .w_full()
            .gap(6.0)
            .px(12.0)
            .py(10.0)
            .radius(6.0)
            .fill(p.code_bg)
            .border(1.0, p.hairline)
            .role("code")
            .label(match language {
                Some(lang) => t!(self.tr, "doc.code_in", language = lang),
                None => t!(self.tr, "doc.code").to_owned(),
            })
            .dir(Direction::Ltr)
            .children(header)
            .child(
                text(code)
                    .key("code")
                    .font(MONO)
                    .color(p.text)
                    .spans(colored)
                    .w_full()
                    .wrap()
                    .selectable(true),
            )
    }

    fn list<S: HasViewState>(
        &mut self,
        ordered: bool,
        start: u64,
        items: &[Vec<Block>],
        depth: usize,
    ) -> El {
        let p = self.p;
        let rows: Vec<El> = items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let marker = if ordered {
                    format!("{}.", start.saturating_add(i as u64))
                } else if depth.is_multiple_of(2) {
                    "•".to_owned()
                } else {
                    "◦".to_owned()
                };
                row()
                    .key(format!("item-{i}"))
                    .w_full()
                    .gap(6.0)
                    .items_start()
                    .child(
                        text(marker)
                            .key("marker")
                            .font(BODY)
                            .color(p.text_muted)
                            .w(22.0)
                            .align(rune::Align::End)
                            .a11y_hidden(),
                    )
                    .child(
                        col()
                            .key("content")
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(4.0)
                            .children(self.blocks::<S>(item, depth + 1)),
                    )
            })
            .collect();
        col().w_full().gap(2.0).role("list").children(rows)
    }

    fn table<S: HasViewState>(&self, headers: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>]) -> El {
        let p = self.p;
        let columns = rows
            .iter()
            .map(Vec::len)
            .chain([headers.len()])
            .max()
            .unwrap_or(0);
        let empty: Vec<Inline> = Vec::new();
        let table_row = |cells: &[Vec<Inline>], header: bool| -> Vec<El> {
            (0..columns)
                .map(|j| {
                    let cell = cells.get(j).unwrap_or(&empty);
                    let font = if header { HEADING } else { BODY };
                    col()
                        .key(format!("c{j}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .px(8.0)
                        .py(5.0)
                        .border_sides([0.0, 0.0, 0.0, if j > 0 { 1.0 } else { 0.0 }], p.hairline)
                        .child(self.rich::<S>(cell, font, p.text).key("text"))
                })
                .collect()
        };
        let header = (!headers.is_empty()).then(|| {
            row()
                .key("head")
                .w_full()
                .fill(p.raised)
                .children(table_row(headers, true))
        });
        let has_header = header.is_some();
        let body = rows.iter().enumerate().map(|(i, cells)| {
            let top = if i > 0 || has_header { 1.0 } else { 0.0 };
            row()
                .key(format!("r{i}"))
                .w_full()
                .border_sides([top, 0.0, 0.0, 0.0], p.hairline)
                .children(table_row(cells, false))
        });
        col()
            .w_full()
            .radius(6.0)
            .border(1.0, p.hairline)
            .role("table")
            .children(header)
            .children(body)
    }

    fn spoiler<S: HasViewState>(
        &mut self,
        header: &[Inline],
        content: &[Block],
        depth: usize,
    ) -> El {
        let p = self.p;
        let index = self.spoiler;
        self.spoiler += 1;
        let key = (self.msg, index);
        let foreign = self.foreign.map(|a| (a.clone(), self.msg, index));
        let open = match &foreign {
            Some(key) => self.view.open_foreign_spoilers.contains(key),
            None => self.view.open_spoilers.contains(&key),
        };
        let mut label = self.rich_text();
        label.inlines(header, RunStyle::default());
        // The button's name is the header text it shows; `expanded` says whether it is open.
        let mut name: String = label
            .math_line()
            .map_or_else(|| label.text.clone(), |line| line.shown)
            .chars()
            .filter(|c| !matches!(*c, LRI | PDI))
            .collect();
        // No header, or one of only spaces: show and announce "Spoiler" instead.
        if name.trim().is_empty() {
            label = self.rich_text();
            label.run(t!(self.tr, "doc.spoiler"), RunStyle::default());
            name = t!(self.tr, "doc.spoiler").to_owned();
        }
        let chevron = if open { "▾" } else { "▸" };
        let toggled = foreign.clone();
        let header_row = row()
            .key("header")
            .w_full()
            .gap(8.0)
            .px(10.0)
            .py(6.0)
            .center_y()
            .role("button")
            .label(name)
            .expanded(open)
            .hover(p.raised)
            .on_press(move |s: &mut S| {
                let v = s.view_state_mut();
                if let Some(key) = &toggled {
                    if !v.open_foreign_spoilers.remove(key) {
                        v.open_foreign_spoilers.insert(key.clone());
                    }
                } else if !v.open_spoilers.remove(&key) {
                    v.open_spoilers.insert(key);
                }
            })
            .child(
                text(chevron)
                    .key("chevron")
                    .font(BODY)
                    .color(p.text_muted)
                    .a11y_hidden(),
            )
            .child(
                col()
                    .key("label")
                    .grow(1.0)
                    .min_w(0.0)
                    .child(label.finish::<S>(HEADING, p.text, false)),
            );
        // A long one can be folded from its end, without scrolling back to its header.
        // Its end can be that far from its header.
        let is_open = |nested: usize| match &self.foreign {
            Some(account) => {
                let key = ((*account).clone(), self.msg, nested);
                self.view.open_foreign_spoilers.contains(&key)
            }
            None => self.view.open_spoilers.contains(&(self.msg, nested)),
        };
        let long = open && shown_lines(content, &mut (index + 1), &is_open) > LONG_SPOILER_LINES;
        let hide = long.then(|| {
            let foreign = foreign.clone();
            let shown = t!(self.tr, "doc.hide_spoiler");
            row()
                .key("hide")
                .role("button")
                .label(shown)
                .w_full()
                .h(28.0)
                .center()
                .hover(p.raised)
                .on_press(move |s: &mut S| {
                    let v = s.view_state_mut();
                    match &foreign {
                        Some(key) => {
                            v.open_foreign_spoilers.remove(key);
                        }
                        None => {
                            v.open_spoilers.remove(&key);
                        }
                    }
                })
                .child(
                    text(shown)
                        .key("text")
                        .font(SMALL)
                        .color(p.text_muted)
                        .a11y_hidden(),
                )
        });
        let body = if open {
            Some(
                col()
                    .key("content")
                    .w_full()
                    .gap(6.0)
                    .px(10.0)
                    .pb(8.0)
                    .children(self.blocks::<S>(content, depth)),
            )
        } else {
            self.spoiler += count_spoilers(content);
            None
        };
        col()
            .w_full()
            .radius(6.0)
            .border(1.0, p.hairline)
            .child(header_row)
            .children(body)
            .children(hide)
    }

    /// An image that opens its link. `placeholder` says that `src` is the spinner Zulip sends
    /// until its thumbnail is ready, so the image is loading whatever happens to `src`.
    fn image<S: HasViewState>(
        &self,
        src: &str,
        href: Option<&str>,
        alt: &str,
        dimensions: Option<(u32, u32)>,
        placeholder: bool,
    ) -> El {
        let p = self.p;
        let target = href.unwrap_or(src).to_owned();
        let label = if alt.is_empty() {
            t!(self.tr, "doc.image")
        } else {
            alt
        };
        match self.media(src) {
            Some(px) => {
                let (w, h) = px.size();
                let (w, h) = fit_within(w as f32, h as f32, IMAGE_MAX);
                // A link, not an `img`: pressing the image opens it, and `web_focus` makes
                // only pressable controls Tab stops. The link is at least 24 pt square
                // (WCAG 2.5.8) even when the image is smaller.
                el().min_w(24.0)
                    .min_h(24.0)
                    .center()
                    .role("link")
                    .label(label.to_owned())
                    .on_press(self.open_image::<S>(src, target, label, dimensions))
                    .child(el().key("pixels").size(w, h).radius(6.0).pixels(px))
            }
            None => {
                // The sizes are those of the active Organization's images, like the pixels.
                let known = || self.view.media.dimensions(src);
                let dimensions = dimensions.or_else(|| known().filter(|_| self.foreign.is_none()));
                let (w, h) = dimensions.map_or(UNKNOWN_IMAGE, |(w, h)| {
                    fit_within(w as f32, h as f32, IMAGE_MAX)
                });
                // Nothing loads another Organization's images here, whatever the active one says
                // about the same URL. Pressing the box opens them in the browser.
                let reason = match self.view.media.placeholder(src) {
                    _ if self.foreign.is_some() => Some(t!(self.tr, "doc.foreign_image")),
                    _ if placeholder => None,
                    Some(MediaPlaceholder::External) => Some(t!(self.tr, "doc.external_image")),
                    Some(MediaPlaceholder::Unavailable) => {
                        Some(t!(self.tr, "doc.image_unavailable"))
                    }
                    None => None,
                };
                let frame = el()
                    .radius(6.0)
                    .center()
                    .fill(p.raised)
                    .border(1.0, p.hairline)
                    .role("link")
                    .on_press(open_url::<S>(target, self.foreign.is_some()));
                let line = |key: &'static str, s: &str, color: Color| {
                    text(s.to_owned())
                        .key(key)
                        .font(SMALL)
                        .color(color)
                        .a11y_hidden()
                };
                if let Some(reason) = reason.filter(|_| !alt.is_empty()) {
                    // A box too small for both lines grows: no image is coming to fill it.
                    return frame
                        .w(w.max(120.0))
                        .min_h(h)
                        .label(format!("{alt}, {reason}"))
                        .child(
                            col()
                                .key("text")
                                .w_full()
                                .px(8.0)
                                .py(4.0)
                                .gap(2.0)
                                .child(
                                    line("caption", alt, p.text_muted)
                                        .dir(Direction::Auto)
                                        .w_full()
                                        .align(Align::Center)
                                        .truncate(),
                                )
                                .child(
                                    line("reason", reason, p.text_faint)
                                        .w_full()
                                        .align(Align::Center)
                                        .wrap(),
                                ),
                        );
                }
                let caption = if alt.is_empty() {
                    reason.unwrap_or_else(|| t!(self.tr, "doc.loading_image"))
                } else {
                    alt
                };
                frame
                    .size(w.max(24.0), h.max(24.0))
                    .label(caption.to_owned())
                    .child(line("caption", caption, p.text_muted))
            }
        }
    }

    /// What pressing an image does: an upload of the active Organization opens over the window,
    /// and anything else, such as the page a preview links to, goes where links go.
    fn open_image<S: HasViewState>(
        &self,
        preview: &str,
        target: String,
        alt: &str,
        dimensions: Option<(u32, u32)>,
    ) -> impl Fn(&mut S, &mut Tx) + 'static {
        let upload = self.foreign.is_none() && is_upload(&self.view.realm_url, &target);
        let viewer = upload.then(|| ImageViewerState {
            preview: preview.to_owned(),
            full: target.clone(),
            alt: alt.to_owned(),
            dimensions,
        });
        let foreign = self.foreign.is_some();
        move |s: &mut S, tx: &mut Tx| match &viewer {
            Some(viewer) => {
                let v = s.view_state_mut();
                v.open_overlay(ActiveOverlay::ImageViewer(viewer.clone()));
                v.push_intent(HostIntent::MediaDirty);
                tx.focus_when_shown("image-viewer-close", tx.focus_visible());
            }
            None => queue_url(s, &target, foreign),
        }
    }

    fn link_embed<S: HasViewState>(
        &self,
        href: &str,
        title: &str,
        description: &str,
        image_url: Option<&str>,
    ) -> El {
        let p = self.p;
        let title = if title.is_empty() { href } else { title };
        let thumb = image_url.and_then(|u| self.media(u)).map(|px| {
            el().key("thumb")
                .size(LINK_THUMB.0, LINK_THUMB.1)
                .radius(6.0)
                .pixels_fit(px, SurfaceFit::Fill)
                .a11y_hidden()
        });
        let description_text = (!description.is_empty()).then(|| {
            text(description.to_owned())
                .key("description")
                .font(SMALL)
                .color(p.text_muted)
                .dir(Direction::Auto)
                .w_full()
                .wrap()
                .a11y_hidden()
        });
        let label = if description.is_empty() {
            title.to_owned()
        } else {
            format!("{title}: {description}")
        };
        row()
            .max_w(IMAGE_MAX.0)
            .gap(10.0)
            .padding(10.0)
            .items_start()
            .radius(6.0)
            .fill(p.raised)
            .border_sides([0.0, 0.0, 0.0, 3.0], p.accent)
            .role("link")
            .label(label)
            .on_press(open_url::<S>(href.to_owned(), self.foreign.is_some()))
            .children(thumb)
            .child(
                col()
                    .key("text")
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        text(title.to_owned())
                            .key("title")
                            .font(HEADING)
                            .color(p.accent)
                            .dir(Direction::Auto)
                            .w_full()
                            .wrap()
                            .a11y_hidden(),
                    )
                    .children(description_text),
            )
    }
}

fn media_card<S: HasViewState>(
    p: &Palette,
    icon: &'static str,
    kind: &'static str,
    src: &str,
    target: String,
    foreign: bool,
) -> El {
    let file = file_name(src);
    row()
        .w(320.0)
        .h(48.0)
        .gap(10.0)
        .px(12.0)
        .center_y()
        .radius(8.0)
        .fill(p.raised)
        .border(1.0, p.hairline)
        .role("link")
        .label(format!("{kind} {file}"))
        .on_press(open_url::<S>(target, foreign))
        .child(
            el().key("icon")
                .size(28.0, 28.0)
                .radius(14.0)
                .center()
                .fill(p.accent)
                .a11y_hidden()
                .child(
                    text(icon)
                        .key("glyph")
                        .font(SMALL)
                        .color(p.accent_text)
                        .a11y_hidden(),
                ),
        )
        .child(
            col()
                .key("text")
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(kind).key("kind").font(HEADING).color(p.text))
                .child(
                    text(file.to_owned())
                        .key("file")
                        .font(SMALL)
                        .color(p.text_muted)
                        .dir(Direction::Ltr)
                        .truncate(),
                ),
        )
}

/// A message body as a column of block elements.
pub(crate) fn render_doc<S: HasViewState>(
    view: &PiluzViewState,
    p: &Palette,
    m: &MessageRow,
) -> El {
    let mut cx = DocCx {
        view,
        p,
        tr: view.tr(),
        msg: m.id,
        foreign: m.origin.as_ref().filter(|o| o.foreign).map(|o| &o.account),
        spoiler: 0,
    };
    col()
        .key("body")
        .w_full()
        .dir(Direction::Auto)
        .gap(6.0)
        .children(cx.blocks::<S>(&m.body.blocks, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn math_fence_outgrows_every_backtick_run() {
        assert_eq!(max_backtick_run("no ticks"), 0);
        assert_eq!(max_backtick_run("a ` b `` c"), 2);
        assert_eq!(max_backtick_run("``````"), 6);
        assert_eq!(math_fence("x^2"), "```math\nx^2\n```\n");
        assert_eq!(math_fence("a``b"), "```math\na``b\n```\n");
        let fenced = math_fence("x\n```\n# h\n````");
        assert!(fenced.starts_with("`````math\n"), "{fenced}");
        assert!(fenced.ends_with("\n`````\n"), "{fenced}");
    }

    #[test]
    fn decodes_single_codepoint() {
        assert_eq!(decode_unicode_emoji("1f604", ":smile:"), "\u{1f604}");
    }

    #[test]
    fn decodes_zwj_sequence() {
        assert_eq!(
            decode_unicode_emoji("1f937-200d-2640", ":woman_shrugging:"),
            "\u{1f937}\u{200d}\u{2640}"
        );
    }

    #[test]
    fn malformed_codepoints_fall_back() {
        for bad in ["", "zz", "1f604-", "d800", "110000", "1f604-xyz", "1234567"] {
            assert_eq!(decode_unicode_emoji(bad, ":x:"), ":x:", "{bad:?}");
        }
    }

    #[test]
    fn only_uploads_app_can_fetch_open_here() {
        let realm = "https://chat.zune.test/";
        assert!(is_upload(
            realm,
            "https://chat.zune.test/user_uploads/2/a.png"
        ));
        for url in [
            "https://chat.zune.test/user_uploads/2/a%2Fb.png",
            "https://chat.zune.test/user_uploads/2/a;b.png",
            "https://chat.zune.test.evil.test/user_uploads/2/a.png",
            "https://chat.zune.test/page",
        ] {
            assert!(!is_upload(realm, url), "{url}");
        }
        assert!(!is_upload("", "/user_uploads/2/a.png"));
    }

    #[test]
    fn fit_within_scales_down_only() {
        assert_eq!(fit_within(1920.0, 1080.0, (480.0, 320.0)), (480.0, 270.0));
        assert_eq!(fit_within(100.0, 50.0, (480.0, 320.0)), (100.0, 50.0));
        assert_eq!(fit_within(0.0, 50.0, (480.0, 320.0)), (480.0, 320.0));
    }

    #[test]
    fn file_name_takes_last_segment() {
        assert_eq!(
            file_name("https://chat.zune.test/user_uploads/2/cd/demo.mp4?x=1"),
            "demo.mp4"
        );
    }

    #[test]
    fn counts_nested_spoilers() {
        let inner = Block::Spoiler {
            header: Vec::new(),
            content: Vec::new(),
        };
        let outer = Block::Spoiler {
            header: Vec::new(),
            content: vec![Block::Quote(vec![inner])],
        };
        assert_eq!(count_spoilers(&[outer, Block::Rule]), 2);
    }
}
