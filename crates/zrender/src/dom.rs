//! A small, forgiving DOM built from `html5gum` tokens.
//!
//! This is not a full HTML5 tree builder. Zulip's renderer emits well-formed markup, so the
//! builder only needs to survive bad input: unmatched end tags are ignored, unclosed elements
//! close at the end, and nesting deeper than [`MAX_DEPTH`] is flattened into the parent so the
//! recursive converter cannot overflow the stack. Past [`MAX_NODES`] nodes, new start tags are
//! flattened the same way, and each element keeps at most [`MAX_ATTRS`] attributes.
//!
//! Elements matched by [`is_dropped`] are never flattened: when one cannot be kept as structure,
//! its whole subtree is discarded so its content cannot leak into the parent.

use html5gum::{DefaultEmitter, Token, Tokenizer};

/// Deepest element nesting kept as structure.
pub(crate) const MAX_DEPTH: usize = 48;

/// Element and text nodes created from markup. Later start tags are flattened into their
/// parent; text is still kept, which adds at most one text node per element closed afterwards.
pub(crate) const MAX_NODES: usize = 16_384;

/// Attributes kept per element, in the tokenizer's (sorted, deduplicated) order.
pub(crate) const MAX_ATTRS: usize = 64;

/// Classes of legacy preview markup that is never shown.
pub(crate) const PRUNED_CLASSES: &[&str] = &[
    "message_inline_ref",
    "message_inline_image_title",
    "message_inline_image_desc",
];

/// Elements whose content is never shown: raw-text and embedding elements, document metadata,
/// SVG, and legacy preview markup.
pub(crate) fn is_dropped(el: &Element) -> bool {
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
                | "xmp"
                | "noembed"
                | "noframes"
                // Not an HTML element, but html5gum's naive state switching treats its body
                // as raw text, so markup inside it would show as literal text.
                | "noframe"
                | "plaintext"
        )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Element(Element),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Element {
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class").unwrap_or("").split_ascii_whitespace()
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.classes().any(|c| c == class)
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        collect_text(&self.children, &mut out);
        out
    }

    pub fn child_elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    /// Depth-first search for the first descendant matching `pred`. Subtrees matched by
    /// [`is_dropped`] are skipped.
    pub fn find(&self, pred: &dyn Fn(&Element) -> bool) -> Option<&Element> {
        for child in self.child_elements() {
            if is_dropped(child) {
                continue;
            }
            if pred(child) {
                return Some(child);
            }
            if let Some(found) = child.find(pred) {
                return Some(found);
            }
        }
        None
    }
}

fn collect_text(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Element(e) if is_dropped(e) => {}
            Node::Element(e) => collect_text(&e.children, out),
        }
    }
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Elements that implicitly close an open element of the same name.
fn closes_same(name: &str) -> bool {
    matches!(name, "p" | "li" | "tr" | "td" | "th" | "option")
}

/// Start tags that close an open `<p>` (HTML "close a p element" rule).
fn closes_p(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "details"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "li"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "ul"
    )
}

/// Elements that stop the search for an open `<p>` (HTML "button scope").
const P_SCOPE: &[&str] = &[
    "applet", "button", "caption", "html", "marquee", "object", "table", "td", "template", "th",
];

/// Open elements a start tag implicitly ends, and the elements that bound the search.
fn implied_end(name: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    match name {
        "li" => Some((&["li"], &["ul", "ol", "table", "td", "th"])),
        "td" | "th" => Some((&["td", "th"], &["tr", "table"])),
        "tr" => Some((&["tr"], &["table", "thead", "tbody", "tfoot"])),
        "thead" | "tbody" | "tfoot" => Some((&["thead", "tbody", "tfoot"], &["table"])),
        _ => None,
    }
}

/// Bidirectional embedding, override, and isolate controls (U+202A to U+202E and U+2066 to
/// U+2069). They can reorder the visible text around them, for example to disguise a file
/// extension, so they are removed from all text and attribute values.
pub(crate) fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Decodes tokenizer bytes, replacing invalid UTF-8 and NUL with U+FFFD and removing
/// [bidi overrides](is_bidi_override).
fn lossy(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.chars().any(|c| c == '\0' || is_bidi_override(c)) {
        text.chars()
            .filter(|&c| !is_bidi_override(c))
            .map(|c| if c == '\0' { '\u{fffd}' } else { c })
            .collect()
    } else {
        text.into_owned()
    }
}

struct Builder {
    stack: Vec<Element>,
    /// Names of elements open inside a subtree that is being discarded: a dropped element
    /// that could not be kept as structure, and everything opened inside it.
    discarding: Vec<String>,
    /// Nodes created so far, compared against [`MAX_NODES`].
    nodes: usize,
}

impl Builder {
    fn top(&mut self) -> &mut Element {
        if self.stack.is_empty() {
            self.stack.push(Element::default());
        }
        let last = self.stack.len() - 1;
        &mut self.stack[last]
    }

    fn push_text(&mut self, text: String) {
        if text.is_empty() || !self.discarding.is_empty() {
            return;
        }
        let top = self.top();
        if let Some(Node::Text(prev)) = top.children.last_mut() {
            prev.push_str(&text);
        } else {
            top.children.push(Node::Text(text));
            self.nodes += 1;
        }
    }

    /// Pops the top element into its parent. The root (index 0) is never popped.
    fn pop(&mut self) {
        if self.stack.len() > 1
            && let Some(done) = self.stack.pop()
        {
            self.top().children.push(Node::Element(done));
        }
    }

    /// Index of the innermost open element named in `targets`, unless an element named in
    /// `boundaries` is open inside it. The root (index 0) never matches.
    fn open_in_scope(&self, targets: &[&str], boundaries: &[&str]) -> Option<usize> {
        for (i, el) in self.stack.iter().enumerate().skip(1).rev() {
            if targets.contains(&el.name.as_str()) {
                return Some(i);
            }
            if boundaries.contains(&el.name.as_str()) {
                return None;
            }
        }
        None
    }

    fn pop_to(&mut self, index: usize) {
        while self.stack.len() > index.max(1) {
            self.pop();
        }
    }

    /// Handles a start tag. A self-closing flag (`<x/>`) is ignored, as in HTML: only void
    /// elements are leaves, and `<script/>` or `<div/>` stay open until their end tag.
    fn start(&mut self, name: String, attrs: Vec<(String, String)>) {
        if !self.discarding.is_empty() {
            if !is_void(&name) {
                self.discarding.push(name);
            }
            return;
        }
        if let Some((targets, boundaries)) = implied_end(&name)
            && let Some(i) = self.open_in_scope(targets, boundaries)
        {
            self.pop_to(i);
        }
        if closes_p(&name)
            && let Some(i) = self.open_in_scope(&["p"], P_SCOPE)
        {
            self.pop_to(i);
        }
        if closes_same(&name)
            && self.stack.len() > 1
            && self.stack.last().is_some_and(|e| e.name == name)
        {
            self.pop();
        }
        let el = Element {
            name,
            attrs,
            children: Vec::new(),
        };
        let over_limit = self.stack.len() > MAX_DEPTH || self.nodes >= MAX_NODES;
        if over_limit {
            // Too deep or too many nodes: drop the wrapper and keep its content in the current
            // parent, unless the content is never shown, in which case discard all of it.
            if is_dropped(&el) && !is_void(&el.name) {
                self.discarding.push(el.name);
            }
            return;
        }
        self.nodes += 1;
        if is_void(&el.name) {
            self.top().children.push(Node::Element(el));
        } else {
            self.stack.push(el);
        }
    }

    fn end(&mut self, name: &str) {
        if !self.discarding.is_empty() {
            if let Some(pos) = self.discarding.iter().rposition(|n| n == name) {
                self.discarding.truncate(pos);
                return;
            }
            // An end tag for an element outside the discarded subtree closes all of it.
            if !self.stack.iter().skip(1).any(|e| e.name == name) {
                return;
            }
            self.discarding.clear();
        }
        if let Some(pos) = self.stack.iter().rposition(|e| e.name == name)
            && pos > 0
        {
            self.pop_to(pos);
        }
    }

    fn finish(mut self) -> Vec<Node> {
        while self.stack.len() > 1 {
            self.pop();
        }
        self.stack
            .pop()
            .map(|root| root.children)
            .unwrap_or_default()
    }
}

/// Decodes up to [`MAX_ATTRS`] attributes. `class` is always kept when present, since
/// [`is_dropped`] reads it; it takes the place of the last attribute that would otherwise fit.
fn capped_attrs<V>(
    attributes: &std::collections::BTreeMap<html5gum::HtmlString, V>,
) -> Vec<(String, String)>
where
    V: std::ops::Deref<Target = html5gum::HtmlString>,
{
    let decode = |(k, v): (&html5gum::HtmlString, &V)| (lossy(k).to_ascii_lowercase(), lossy(v));
    let is_class = |k: &html5gum::HtmlString| k.eq_ignore_ascii_case(b"class");
    let class = attributes.iter().find(|(k, _)| is_class(k));
    let others = MAX_ATTRS - usize::from(class.is_some());
    attributes
        .iter()
        .filter(|(k, _)| !is_class(k))
        .take(others)
        .chain(class)
        .map(decode)
        .collect()
}

/// Parses `html` into top-level nodes. Never panics.
pub(crate) fn parse(html: &str) -> Vec<Node> {
    let mut builder = Builder {
        stack: vec![Element::default()],
        discarding: Vec::new(),
        nodes: 0,
    };
    // Naive state switching keeps `<script>`, `<style>`, `<iframe>`, `<textarea>` and similar
    // bodies as raw text, so markup inside them cannot open or close elements outside them.
    let mut emitter = DefaultEmitter::default();
    emitter.naively_switch_states(true);
    for token in Tokenizer::new_with_emitter(html, emitter) {
        let Ok(token) = token;
        match token {
            Token::StartTag(tag) => {
                let name = lossy(&tag.name).to_ascii_lowercase();
                let attrs = capped_attrs(&tag.attributes);
                builder.start(name, attrs);
            }
            Token::EndTag(tag) => builder.end(&lossy(&tag.name).to_ascii_lowercase()),
            Token::String(s) => builder.push_text(lossy(&s.value)),
            Token::Comment(_)
            | Token::Doctype(_)
            | Token::ProcessingInstruction(_)
            | Token::Error(_) => {}
        }
    }
    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_nested_elements_and_ignores_stray_end_tags() {
        let nodes = parse("<p>a <strong>b</em></strong></div>c</p>");
        assert_eq!(nodes.len(), 1);
        let Node::Element(p) = &nodes[0] else {
            panic!("expected element");
        };
        assert_eq!(p.name, "p");
        assert_eq!(p.text_content(), "a bc");
    }

    #[test]
    fn deep_nesting_is_flattened() {
        let html = "<span>".repeat(10_000) + "x";
        let nodes = parse(&html);
        fn depth(nodes: &[Node]) -> usize {
            nodes
                .iter()
                .map(|n| match n {
                    Node::Element(e) => 1 + depth(&e.children),
                    Node::Text(_) => 0,
                })
                .max()
                .unwrap_or(0)
        }
        assert!(depth(&nodes) <= MAX_DEPTH);
    }

    fn names(nodes: &[Node]) -> Vec<String> {
        nodes
            .iter()
            .filter_map(|n| match n {
                Node::Element(e) => Some(e.name.clone()),
                Node::Text(_) => None,
            })
            .collect()
    }

    #[test]
    fn block_start_tags_close_an_open_paragraph() {
        let nodes = parse("<p>a <strong>b<ul><li>c</ul><p>d<blockquote>e</blockquote>");
        assert_eq!(names(&nodes), ["p", "ul", "p", "blockquote"]);
    }

    #[test]
    fn paragraph_inside_table_cell_is_not_closed_from_outside() {
        let nodes = parse("<p>x<table><tr><td><p>y<div>z</div></td></tr></table>");
        assert_eq!(names(&nodes), ["p", "table"]);
    }

    #[test]
    fn list_items_and_cells_close_their_open_siblings() {
        let nodes =
            parse("<ul><li>a<strong>b<li>c</ul><table><tr><td>1<em>x<td>2<tr><td>3</table>");
        let Some(Node::Element(ul)) = nodes.first() else {
            panic!("expected ul");
        };
        assert_eq!(names(&ul.children), ["li", "li"]);
        let Some(Node::Element(table)) = nodes.get(1) else {
            panic!("expected table");
        };
        assert_eq!(names(&table.children), ["tr", "tr"]);
        let Some(Node::Element(tr)) = table.children.first() else {
            panic!("expected tr");
        };
        assert_eq!(names(&tr.children), ["td", "td"]);
    }

    fn first_element(nodes: &[Node]) -> &Element {
        match nodes.first() {
            Some(Node::Element(e)) => e,
            other => panic!("expected element, got {other:?}"),
        }
    }

    #[test]
    fn self_closing_flag_only_closes_void_elements() {
        for tag in ["script", "style", "iframe", "textarea", "title", "noscript"] {
            let nodes = parse(&format!("<p>a<{tag}/>LEAK</{tag}>b</p>"));
            let p = first_element(&nodes);
            assert_eq!(p.text_content(), "ab", "{tag}");
            assert_eq!(names(&p.children), [tag], "{tag}");
        }
        let nodes = parse("<div/><p>x</p></div><br/>");
        assert_eq!(names(&nodes), ["div", "br"]);
        assert_eq!(names(&first_element(&nodes).children), ["p"]);
    }

    #[test]
    fn dropped_wrapper_past_max_depth_discards_its_subtree() {
        let deep = "<span>".repeat(MAX_DEPTH + 4);
        for dropped in [
            "<script>LEAK</script>",
            "<div class=\"message_inline_ref\">LEAK<b>LEAK</b><br></div>",
            "<svg><a><text>LEAK</text></a></svg>",
            "<xmp>LEAK</xmp>",
        ] {
            let nodes = parse(&format!("{deep}top{dropped}bottom"));
            let text = first_element(&nodes).text_content();
            assert_eq!(text, "topbottom", "{dropped}");
        }
        // An end tag of an element outside the discarded subtree closes all of it.
        let nodes = parse(&format!(
            "<blockquote>{deep}<span class=\"message_inline_ref\">LEAK<b>LEAK</blockquote>after"
        ));
        let mut text = String::new();
        collect_text(&nodes, &mut text);
        assert_eq!(text, "after");
        assert_eq!(names(&nodes), ["blockquote"]);
    }

    #[test]
    fn find_and_text_skip_dropped_subtrees() {
        let nodes = parse(concat!(
            "<div><span class=\"message_inline_ref\">LEAK<a href=\"x\">in</a></span>",
            "<script>LEAK</script><noembed>LEAK</noembed>ok<a href=\"y\">out</a></div>"
        ));
        let div = first_element(&nodes);
        assert_eq!(div.text_content(), "okout");
        let a = div.find(&|e| e.name == "a");
        assert_eq!(a.and_then(|a| a.attr("href")), Some("y"));
    }

    #[test]
    fn node_and_attribute_caps() {
        let html = "<b>x</b>".repeat(MAX_NODES);
        let nodes = parse(&html);
        let elements = nodes
            .iter()
            .filter(|n| matches!(n, Node::Element(_)))
            .count();
        assert!(elements <= MAX_NODES / 2 + 1, "{elements} elements");
        // Text past the cap is kept, merged into the parent.
        assert!(matches!(nodes.last(), Some(Node::Text(t)) if t.len() > 1));

        let attrs: String = (0..200).map(|i| format!(" a{i:03}=\"v\"")).collect();
        let nodes = parse(&format!("<p{attrs}>x</p>"));
        assert_eq!(first_element(&nodes).attrs.len(), MAX_ATTRS);
        // `class` sorts after `a00`..`a63` but must survive the cap.
        let attrs: String = (0..64).map(|i| format!(" a{i:02}=\"v\"")).collect();
        let nodes = parse(&format!(
            "<div><span{attrs} class=\"message_inline_ref\">LEAK</span>ok</div>"
        ));
        let div = first_element(&nodes);
        let span = first_element(&div.children);
        assert_eq!(span.attrs.len(), MAX_ATTRS);
        assert!(span.has_class("message_inline_ref"));
        assert_eq!(div.text_content(), "ok");
    }

    #[test]
    fn bidi_overrides_are_removed_from_text_and_attributes() {
        let nodes = parse("<a title=\"\u{202e}t\u{2069}\">\u{202a}x\u{2066}y\u{200f}</a>");
        let a = first_element(&nodes);
        assert_eq!(a.attr("title"), Some("t"));
        assert_eq!(a.text_content(), "xy\u{200f}");
    }

    #[test]
    fn script_bodies_are_raw_text_and_nul_is_replaced() {
        let nodes = parse("<script></p><b>x</b></script><p>a\u{0}b</p>");
        assert_eq!(names(&nodes), ["script", "p"]);
        let Some(Node::Element(p)) = nodes.get(1) else {
            panic!("expected p");
        };
        assert_eq!(p.text_content(), "a\u{fffd}b");
    }
}
