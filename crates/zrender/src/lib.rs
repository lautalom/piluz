//! Converts Zulip's server-rendered message HTML into a [`RenderDoc`] that the UI lays out
//! with native elements.
//!
//! Pure: no network, filesystem, or UI. [`parse_zulip_html`] is total and never panics. The
//! class set it recognises is documented in docs/ground-truth.md §2.7.

mod convert;
mod dom;
mod features;

use serde::{Deserialize, Serialize};

pub use convert::parse_zulip_html;
pub use features::{ContentFeatures, content_features};

/// A rendered message body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderDoc {
    pub blocks: Vec<Block>,
}

impl RenderDoc {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Visible text with blocks separated by newlines, for search indexing and previews.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for block in &self.blocks {
            block.push_text(&mut out);
        }
        out.trim_end().to_owned()
    }

    /// Like [`RenderDoc::plain_text`], for a preview anyone looking at a list reads: a spoiler
    /// gives its header only, or `unnamed_spoiler` when it has none.
    pub fn preview_text(&self, unnamed_spoiler: &str) -> String {
        let mut out = String::new();
        for block in &self.blocks {
            block.push_lines(&mut out, Some(unnamed_spoiler));
        }
        out.trim_end().to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Heading {
        level: u8,
        inlines: Vec<Inline>,
    },
    CodeBlock {
        language: Option<String>,
        spans: Vec<CodeSpan>,
    },
    Quote(Vec<Block>),
    List {
        ordered: bool,
        start: u64,
        items: Vec<Vec<Block>>,
    },
    Table {
        headers: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    Spoiler {
        header: Vec<Inline>,
        content: Vec<Block>,
    },
    Image {
        src: String,
        href: Option<String>,
        alt: String,
        dimensions: Option<(u32, u32)>,
        placeholder: bool,
    },
    Video {
        src: String,
        href: Option<String>,
    },
    Audio {
        src: String,
        original_url: Option<String>,
    },
    LinkEmbed {
        href: String,
        title: String,
        description: String,
        image_url: Option<String>,
    },
    MathDisplay {
        tex: String,
    },
    Rule,
}

impl Block {
    /// Adds the block's lines of [`RenderDoc::plain_text`], each with its newline.
    pub fn push_text(&self, out: &mut String) {
        self.push_lines(out, None);
    }

    /// `hidden_spoiler` leaves out what spoilers hide, and stands for a header they lack.
    fn push_lines(&self, out: &mut String, hidden_spoiler: Option<&str>) {
        match self {
            Block::Paragraph(inlines) | Block::Heading { inlines, .. } => {
                push_inlines(inlines, out);
                out.push('\n');
            }
            Block::CodeBlock { spans, .. } => {
                for span in spans {
                    out.push_str(&span.text);
                }
                out.push('\n');
            }
            Block::Quote(blocks) => {
                for b in blocks {
                    b.push_lines(out, hidden_spoiler);
                }
            }
            Block::Spoiler { header, content } => {
                let start = out.len();
                push_inlines(header, out);
                // A header of only spaces names nothing.
                let named = !out[start..].trim().is_empty();
                if named {
                    out.push('\n');
                } else {
                    out.truncate(start);
                }
                if let Some(unnamed) = hidden_spoiler {
                    if !named {
                        out.push_str(unnamed);
                        out.push('\n');
                    }
                } else {
                    for b in content {
                        b.push_text(out);
                    }
                }
            }
            Block::List { items, .. } => {
                for item in items {
                    for b in item {
                        b.push_lines(out, hidden_spoiler);
                    }
                }
            }
            Block::Table { headers, rows } => {
                for cell in headers {
                    push_inlines(cell, out);
                    out.push('\t');
                }
                out.push('\n');
                for row in rows {
                    for cell in row {
                        push_inlines(cell, out);
                        out.push('\t');
                    }
                    out.push('\n');
                }
            }
            Block::LinkEmbed {
                title, description, ..
            } => {
                for field in [title, description] {
                    if !field.is_empty() {
                        out.push_str(field);
                        out.push('\n');
                    }
                }
            }
            Block::MathDisplay { tex } => {
                out.push_str(tex);
                out.push('\n');
            }
            Block::Image { alt, .. } if !alt.is_empty() => {
                out.push_str(alt);
                out.push('\n');
            }
            Block::Image { .. } | Block::Video { .. } | Block::Audio { .. } | Block::Rule => {}
        }
    }
}

fn push_inlines(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text(t) | Inline::Code(t) => out.push_str(t),
            Inline::Bold(c)
            | Inline::Italic(c)
            | Inline::Strike(c)
            | Inline::Link { content: c, .. } => push_inlines(c, out),
            Inline::Mention { label, .. }
            | Inline::ChannelLink { label, .. }
            | Inline::TopicLink { label, .. }
            | Inline::MessageLink { label, .. } => out.push_str(label),
            Inline::UnicodeEmoji { fallback, .. } => out.push_str(fallback),
            Inline::CustomEmoji { name, .. } => {
                out.push(':');
                out.push_str(name);
                out.push(':');
            }
            Inline::InlineImage { alt, .. } => out.push_str(alt),
            Inline::Timestamp { display, .. } => out.push_str(display),
            Inline::MathInline { tex } => out.push_str(tex),
            Inline::LineBreak => out.push('\n'),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Inline {
    Text(String),
    Bold(Vec<Inline>),
    Italic(Vec<Inline>),
    Strike(Vec<Inline>),
    Code(String),
    Link {
        href: String,
        title: Option<String>,
        content: Vec<Inline>,
    },
    Mention {
        kind: MentionKind,
        user_id: Option<u64>,
        group_id: Option<u64>,
        silent: bool,
        label: String,
    },
    ChannelLink {
        channel_id: Option<u64>,
        href: String,
        label: String,
    },
    TopicLink {
        channel_id: Option<u64>,
        href: String,
        label: String,
    },
    MessageLink {
        href: String,
        label: String,
    },
    UnicodeEmoji {
        /// Dash-separated hex codepoints, as in the `emoji-1f937-200d-2640` class.
        codepoints: String,
        name: String,
        fallback: String,
    },
    CustomEmoji {
        name: String,
        src: String,
    },
    InlineImage {
        src: String,
        alt: String,
    },
    Timestamp {
        iso: String,
        display: String,
    },
    MathInline {
        tex: String,
    },
    LineBreak,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MentionKind {
    User,
    UserGroup,
    ChannelWildcard,
    TopicWildcard,
}

/// A run of code text with its Pygments token class (`k`, `s2`, ...), if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSpan {
    pub text: String,
    pub class: Option<String>,
}

#[cfg(test)]
mod preview_tests {
    use super::parse_zulip_html;

    #[test]
    fn a_preview_leaves_out_what_a_spoiler_hides() {
        let spoiler = |header: &str| {
            format!(
                "<blockquote><div class=\"spoiler-block\"><div class=\"spoiler-header\">{header}</div>\
                 <div class=\"spoiler-content\" aria-hidden=\"true\"><p>secret</p></div></div></blockquote>"
            )
        };
        let named = parse_zulip_html(&spoiler("<p>Ending</p>"), "");
        assert_eq!(named.preview_text("Spoiler"), "Ending");
        assert!(
            named.plain_text().contains("secret"),
            "search still finds it"
        );
        let unnamed = parse_zulip_html(&spoiler(""), "");
        assert_eq!(unnamed.preview_text("Spoiler"), "Spoiler");
        let blank = parse_zulip_html(
            "<div class=\"spoiler-block\"><div class=\"spoiler-header\"><p><strong> </strong></p>\
             </div><div class=\"spoiler-content\" aria-hidden=\"true\"><p>Hidden</p></div></div>",
            "",
        );
        assert_eq!(blank.preview_text("Spoiler"), "Spoiler");
    }
}
