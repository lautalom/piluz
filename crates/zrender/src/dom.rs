//! A small, forgiving DOM built from `html5gum` tokens.
//!
//! This is not a full HTML5 tree builder. Zulip's renderer emits well-formed markup, so the
//! builder only needs to survive bad input: unmatched end tags are ignored, unclosed elements
//! close at the end, and nesting deeper than [`MAX_DEPTH`] is flattened into the parent so the
//! recursive converter cannot overflow the stack.

use html5gum::{DefaultEmitter, Token, Tokenizer};

/// Deepest element nesting kept as structure.
pub(crate) const MAX_DEPTH: usize = 48;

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

    /// Depth-first search for the first descendant matching `pred`.
    pub fn find(&self, pred: &dyn Fn(&Element) -> bool) -> Option<&Element> {
        for child in self.child_elements() {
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

/// Decodes tokenizer bytes, replacing invalid UTF-8 and NUL with U+FFFD.
fn lossy(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.contains('\0') {
        text.replace('\0', "\u{fffd}")
    } else {
        text.into_owned()
    }
}

struct Builder {
    stack: Vec<Element>,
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
        if text.is_empty() {
            return;
        }
        let top = self.top();
        if let Some(Node::Text(prev)) = top.children.last_mut() {
            prev.push_str(&text);
        } else {
            top.children.push(Node::Text(text));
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

    fn start(&mut self, name: String, attrs: Vec<(String, String)>, self_closing: bool) {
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
        if is_void(&el.name) || self_closing {
            self.top().children.push(Node::Element(el));
        } else if self.stack.len() > MAX_DEPTH {
            // Too deep: drop the wrapper and keep its content in the current parent.
        } else {
            self.stack.push(el);
        }
    }

    fn end(&mut self, name: &str) {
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

/// Parses `html` into top-level nodes. Never panics.
pub(crate) fn parse(html: &str) -> Vec<Node> {
    let mut builder = Builder {
        stack: vec![Element::default()],
    };
    // Naive state switching keeps `<script>`, `<style>`, `<iframe>` and `<textarea>` bodies as
    // raw text, so markup inside them cannot open or close elements outside them.
    let mut emitter = DefaultEmitter::default();
    emitter.naively_switch_states(true);
    for token in Tokenizer::new_with_emitter(html, emitter) {
        let Ok(token) = token;
        match token {
            Token::StartTag(tag) => {
                let name = lossy(&tag.name).to_ascii_lowercase();
                let attrs = tag
                    .attributes
                    .iter()
                    .map(|(k, v)| (lossy(k).to_ascii_lowercase(), lossy(&v.value)))
                    .collect();
                builder.start(name, attrs, tag.self_closing);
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
