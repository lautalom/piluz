//! DOM to [`RenderDoc`] conversion for the Zulip class set.

use url::Url;

use crate::dom::{self, Element, Node};
use crate::{Block, CodeSpan, Inline, MentionKind, RenderDoc};

/// Converts Zulip message HTML into a [`RenderDoc`].
///
/// Relative URLs resolve against `realm_url`. Link and media targets other than `http`,
/// `https`, and `mailto` (for example `javascript:` and `data:`) are dropped. Legacy preview
/// markup (`message_inline_ref`, `message_inline_image_title`, `message_inline_image_desc`) is
/// pruned, and provider HTML carried in `data-id` attributes of video embeds is never read.
///
/// Total: returns a document for any input and never panics.
pub fn parse_zulip_html(html: &str, realm_url: &str) -> RenderDoc {
    let ctx = Ctx {
        base: Url::parse(realm_url).ok(),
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

fn is_pruned(el: &Element) -> bool {
    PRUNED_CLASSES.iter().any(|c| el.has_class(c))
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

fn parse_dimensions(value: Option<&str>) -> Option<(u32, u32)> {
    let (w, h) = value?.split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Extracts the URL from `background-image: url("...")` in an inline style.
fn style_background_url(style: &str) -> Option<&str> {
    let start = style.find("url(")? + 4;
    let rest = &style[start..];
    let end = rest.find(')')?;
    Some(rest[..end].trim().trim_matches(|c| c == '"' || c == '\''))
}

fn tex_annotation(el: &Element) -> String {
    el.find(&|e| e.name == "annotation" && e.attr("encoding") == Some("application/x-tex"))
        .map(|a| a.text_content())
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

impl Ctx {
    /// Resolves a link or media target. Returns `None` for unsafe or unparseable targets.
    fn resolve(&self, raw: &str) -> Option<String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let parsed = match &self.base {
            Some(base) => base.join(raw).ok()?,
            None => match Url::parse(raw) {
                Ok(url) => url,
                Err(url::ParseError::RelativeUrlWithoutBase)
                    if raw.starts_with('/') || raw.starts_with('#') =>
                {
                    return Some(raw.to_owned());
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

    fn blocks(&self, nodes: &[Node]) -> Vec<Block> {
        let mut out = Vec::new();
        let mut pending = Vec::new();
        for node in nodes {
            match node {
                Node::Element(el) if is_pruned(el) => {}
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
            out.push(Block::Paragraph(std::mem::take(pending)));
        } else {
            pending.clear();
        }
    }

    fn block(&self, el: &Element, out: &mut Vec<Block>) {
        match el.name.as_str() {
            "p" => {
                let inlines = self.inlines(&el.children);
                if has_visible_content(&inlines) {
                    out.push(Block::Paragraph(inlines));
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = el.name[1..].parse().unwrap_or(1);
                out.push(Block::Heading {
                    level,
                    inlines: self.inlines(&el.children),
                });
            }
            "pre" => out.push(Block::CodeBlock {
                language: None,
                spans: code_spans(el),
            }),
            "blockquote" => out.push(Block::Quote(self.blocks(&el.children))),
            "ul" | "ol" => out.push(Block::List {
                ordered: el.name == "ol",
                start: parse_u64(el.attr("start")).unwrap_or(1),
                items: el
                    .child_elements()
                    .filter(|c| c.name == "li")
                    .map(|li| self.blocks(&li.children))
                    .collect(),
            }),
            "li" => out.extend(self.blocks(&el.children)),
            "table" => out.push(self.table(el)),
            "hr" => out.push(Block::Rule),
            "video" => {
                if let Some(src) = self.resolve_media(el.attr("src")) {
                    out.push(Block::Video { src, href: None });
                }
            }
            "audio" => {
                if let Some(src) = self.resolve_media(el.attr("src")) {
                    out.push(Block::Audio {
                        src,
                        original_url: el.attr("data-original-url").and_then(|u| self.resolve(u)),
                    });
                }
            }
            "span" => out.push(Block::MathDisplay {
                tex: tex_annotation(el),
            }),
            _ => self.div(el, out),
        }
    }

    fn div(&self, el: &Element, out: &mut Vec<Block>) {
        if el.has_class("codehilite") {
            let spans = el
                .find(&|e| e.name == "pre")
                .map(code_spans)
                .unwrap_or_default();
            out.push(Block::CodeBlock {
                language: el.attr("data-code-language").map(str::to_owned),
                spans,
            });
        } else if el.has_class("spoiler-block") {
            let header = el
                .find(&|e| e.has_class("spoiler-header"))
                .map(|h| self.flat_inlines(&h.children))
                .unwrap_or_default();
            let content = el
                .find(&|e| e.has_class("spoiler-content"))
                .map(|c| self.blocks(&c.children))
                .unwrap_or_default();
            out.push(Block::Spoiler { header, content });
        } else if el.has_class("youtube-video") || el.has_class("embed-video") {
            // Provider HTML lives in `a[data-id]`; only the link and thumbnail are used.
            let link = el.find(&|e| e.name == "a");
            let thumb = el.find(&|e| e.name == "img");
            if let Some(src) = self.resolve_media(thumb.and_then(|i| i.attr("src"))) {
                out.push(Block::Image {
                    src,
                    href: link
                        .and_then(|a| a.attr("href"))
                        .and_then(|h| self.resolve(h)),
                    alt: link.and_then(|a| a.attr("title")).unwrap_or("").to_owned(),
                    dimensions: None,
                    placeholder: false,
                });
            }
        } else if el.has_class("message_inline_image") {
            let link = el.find(&|e| e.name == "a");
            let href = link
                .and_then(|a| a.attr("href"))
                .and_then(|h| self.resolve(h));
            if let Some(video) = el.find(&|e| e.name == "video") {
                if let Some(src) = self.resolve_media(video.attr("src")) {
                    out.push(Block::Video { src, href });
                }
            } else if let Some(img) = el.find(&|e| e.name == "img") {
                let src = self.resolve_media(img.attr("src"));
                let placeholder = img.has_class("image-loading-placeholder");
                if src.is_some() || placeholder {
                    out.push(Block::Image {
                        src: src.unwrap_or_default(),
                        href,
                        alt: img
                            .attr("alt")
                            .or_else(|| link.and_then(|a| a.attr("title")))
                            .unwrap_or("")
                            .to_owned(),
                        dimensions: parse_dimensions(img.attr("data-original-dimensions")),
                        placeholder,
                    });
                }
            }
        } else if el.has_class("message_embed") {
            let title_el = el.find(&|e| e.has_class("message_embed_title"));
            let href = title_el
                .and_then(|t| t.find(&|e| e.name == "a"))
                .or_else(|| el.find(&|e| e.has_class("message_embed_image")))
                .and_then(|a| a.attr("href"))
                .and_then(|h| self.resolve(h));
            if let Some(href) = href {
                out.push(Block::LinkEmbed {
                    href,
                    title: title_el
                        .map(|t| t.text_content().trim().to_owned())
                        .unwrap_or_default(),
                    description: el
                        .find(&|e| e.has_class("message_embed_description"))
                        .map(|d| d.text_content().trim().to_owned())
                        .unwrap_or_default(),
                    image_url: el
                        .find(&|e| e.has_class("message_embed_image"))
                        .and_then(|a| a.attr("style"))
                        .and_then(style_background_url)
                        .and_then(|u| self.resolve_media(Some(u))),
                });
            }
        } else {
            out.extend(self.blocks(&el.children));
        }
    }

    fn table(&self, el: &Element) -> Block {
        let mut headers = Vec::new();
        let mut rows = Vec::new();
        let mut visit_row = |tr: &Element| {
            let cells: Vec<&Element> = tr
                .child_elements()
                .filter(|c| c.name == "th" || c.name == "td")
                .collect();
            if headers.is_empty()
                && rows.is_empty()
                && cells.iter().all(|c| c.name == "th")
                && !cells.is_empty()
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
        };
        for child in el.child_elements() {
            match child.name.as_str() {
                "tr" => visit_row(child),
                "thead" | "tbody" | "tfoot" => child
                    .child_elements()
                    .filter(|r| r.name == "tr")
                    .for_each(&mut visit_row),
                _ => {}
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

    /// Inline content of a container that may hold block children (table cells, spoiler
    /// headers): blocks are flattened with line breaks between them.
    fn flat_inlines(&self, nodes: &[Node]) -> Vec<Inline> {
        let mut out = Vec::new();
        for node in nodes {
            match node {
                Node::Element(el) if is_block(el) && !is_pruned(el) => {
                    if has_visible_content(&out) {
                        out.push(Inline::LineBreak);
                    }
                    out.extend(self.flat_inlines(&el.children));
                }
                _ => self.inline_node(node, &mut out),
            }
        }
        out
    }

    fn inline_node(&self, node: &Node, out: &mut Vec<Inline>) {
        match node {
            Node::Text(t) => push_text(out, t),
            Node::Element(el) => self.inline_element(el, out),
        }
    }

    fn inline_element(&self, el: &Element, out: &mut Vec<Inline>) {
        if is_pruned(el) {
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
            "time" => out.push(Inline::Timestamp {
                iso: el.attr("datetime").unwrap_or("").to_owned(),
                display: el.text_content(),
            }),
            "span" => self.span(el, out),
            "script" | "style" | "iframe" | "object" | "template" => {}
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
            Some(href) => out.push(Inline::Link {
                href,
                title: el.attr("title").map(str::to_owned),
                content: self.inlines(&el.children),
            }),
            None => {
                for child in &el.children {
                    self.inline_node(child, out);
                }
            }
        }
    }

    fn image(&self, el: &Element, out: &mut Vec<Inline>) {
        let Some(src) = self.resolve_media(el.attr("src")) else {
            return;
        };
        if el.has_class("emoji") {
            let name = el
                .attr("title")
                .or_else(|| el.attr("alt"))
                .unwrap_or("")
                .trim_matches(':')
                .to_owned();
            out.push(Inline::CustomEmoji { name, src });
        } else {
            out.push(Inline::InlineImage {
                src,
                alt: el.attr("alt").unwrap_or("").to_owned(),
            });
        }
    }

    fn span(&self, el: &Element, out: &mut Vec<Inline>) {
        let silent = el.has_class("silent");
        let label = el.text_content();
        if el.has_class("user-mention") {
            let kind = if el.has_class("channel-wildcard-mention") {
                MentionKind::ChannelWildcard
            } else {
                MentionKind::User
            };
            out.push(Inline::Mention {
                kind,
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
            let codepoints = el
                .classes()
                .find_map(|c| c.strip_prefix("emoji-"))
                .unwrap_or("")
                .to_owned();
            let name = el
                .attr("aria-label")
                .or_else(|| el.attr("title"))
                .unwrap_or("")
                .to_owned();
            out.push(Inline::UnicodeEmoji {
                codepoints,
                name,
                fallback: label,
            });
        } else if el.has_class("katex") || el.has_class("katex-display") {
            // `katex-display` reaches here only inside inline-only containers.
            out.push(Inline::MathInline {
                tex: tex_annotation(el),
            });
        } else {
            for child in &el.children {
                self.inline_node(child, out);
            }
        }
    }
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
}
