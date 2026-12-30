//! A small, forgiving DOM built from `html5gum` tokens.
//!
//! This is not a full HTML5 tree builder. Zulip's renderer emits well-formed markup, so the
//! builder only needs to survive bad input: unmatched end tags are ignored, unclosed elements
//! close at the end, and nesting deeper than [`MAX_DEPTH`] is flattened into the parent so the
//! recursive converter cannot overflow the stack. Past [`MAX_NODES`] nodes, new start tags are
//! flattened the same way, and each element keeps at most [`MAX_ATTRS`] attributes.
//!
//! Elements matched by [`is_dropped`] are never flattened: when one cannot be kept as structure,
//! its whole subtree is discarded so its content cannot leak into the parent. Start tags inside a
//! dropped element cannot close it by implication, and no end tag inside an
//! [`is_strict_barrier`] element reaches the elements around it.

use std::collections::HashMap;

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

/// Dropped elements that only their own end tag closes. The tokenizer reads their content as
/// markup, so without this an end tag inside one (`<p><template></p>`) would end it early and
/// show the rest of its content.
fn is_strict_barrier(name: &str) -> bool {
    matches!(name, "template" | "noframes" | "svg" | "object" | "head")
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

/// Names of the elements open inside a subtree that is being discarded: a dropped element that
/// could not be kept as structure, and everything opened inside it. Every operation is O(1)
/// amortized, so unmatched end tags cannot make a long list be scanned again and again.
#[derive(Default)]
struct Discarded {
    names: Vec<String>,
    /// Indices into `names` where each name occurs, ascending. Names without one are absent.
    positions: HashMap<String, Vec<usize>>,
    /// Indices into `names` of [strict barriers](is_strict_barrier), ascending.
    barriers: Vec<usize>,
}

/// What an end tag did to a [`Discarded`] subtree.
enum Closed {
    /// It ended an element inside the subtree.
    Inside,
    /// It matches nothing inside, but a strict barrier keeps it from reaching further out.
    Blocked,
    /// It matches nothing inside, so it may end an element around the subtree.
    Outside,
}

impl Discarded {
    fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    fn open(&mut self, name: String) {
        let index = self.names.len();
        if is_strict_barrier(&name) {
            self.barriers.push(index);
        }
        match self.positions.get_mut(&name) {
            Some(at) => at.push(index),
            None => {
                self.positions.insert(name.clone(), vec![index]);
            }
        }
        self.names.push(name);
    }

    /// Ends the innermost open `name` and everything inside it.
    fn close(&mut self, name: &str) -> Closed {
        let barrier = self.barriers.last().copied();
        let found = self.positions.get(name).and_then(|at| at.last()).copied();
        match found {
            Some(index) if barrier.is_none_or(|b| index >= b) => {
                self.truncate(index);
                Closed::Inside
            }
            _ if barrier.is_some() => Closed::Blocked,
            _ => Closed::Outside,
        }
    }

    fn truncate(&mut self, len: usize) {
        for name in self.names.drain(len..) {
            if let Some(at) = self.positions.get_mut(&name) {
                at.pop();
                if at.is_empty() {
                    self.positions.remove(&name);
                }
            }
        }
        while self.barriers.last().is_some_and(|&b| b >= len) {
            self.barriers.pop();
        }
    }
}

/// An element that has not been closed yet.
#[derive(Default)]
struct Open {
    el: Element,
    /// [`is_dropped`] for `el`, computed once so a long `class` is not split again for every
    /// tag inside the element.
    dropped: bool,
}

struct Builder {
    stack: Vec<Open>,
    discarded: Discarded,
    /// Nodes created so far, compared against [`MAX_NODES`].
    nodes: usize,
}

impl Builder {
    fn top(&mut self) -> &mut Element {
        if self.stack.is_empty() {
            self.stack.push(Open::default());
        }
        let last = self.stack.len() - 1;
        &mut self.stack[last].el
    }

    fn push_text(&mut self, text: String) {
        if text.is_empty() || !self.discarded.is_empty() {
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
            self.top().children.push(Node::Element(done.el));
        }
    }

    /// Index of the innermost open element named in `targets`, unless an element named in
    /// `boundaries` or a dropped element is open inside it: a start tag inside a dropped element
    /// must not end that element. A dropped element that is itself a target does match, so
    /// `<li class="message_inline_ref">a<li>b` has two siblings. The root (index 0) never
    /// matches.
    fn open_in_scope(&self, targets: &[&str], boundaries: &[&str]) -> Option<usize> {
        for (i, open) in self.stack.iter().enumerate().skip(1).rev() {
            let name = open.el.name.as_str();
            if targets.contains(&name) {
                return Some(i);
            }
            if open.dropped || boundaries.contains(&name) {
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
        if !self.discarded.is_empty() {
            if !is_void(&name) {
                self.discarded.open(name);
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
        if name == "option"
            && self.stack.len() > 1
            && self
                .stack
                .last()
                .is_some_and(|open| open.el.name == "option")
        {
            self.pop();
        }
        let el = Element {
            name,
            attrs,
            children: Vec::new(),
        };
        let dropped = is_dropped(&el);
        let over_limit = self.stack.len() > MAX_DEPTH || self.nodes >= MAX_NODES;
        if over_limit {
            // Too deep or too many nodes: drop the wrapper and keep its content in the current
            // parent, unless the content is never shown, in which case discard all of it. That
            // includes ordinary elements inside a dropped one: flattening them would leave
            // their end tags to close an element of the same name around the dropped one.
            if !is_void(&el.name) && (dropped || self.stack.iter().any(|open| open.dropped)) {
                self.discarded.open(el.name);
            }
            return;
        }
        self.nodes += 1;
        if is_void(&el.name) {
            self.top().children.push(Node::Element(el));
        } else {
            self.stack.push(Open { el, dropped });
        }
    }

    /// Index of the innermost open element called `name`, unless a strict barrier is open
    /// inside it. The root (index 0) never matches.
    fn open_for_end(&self, name: &str) -> Option<usize> {
        for (i, open) in self.stack.iter().enumerate().skip(1).rev() {
            if open.el.name == name {
                return Some(i);
            }
            if is_strict_barrier(&open.el.name) {
                return None;
            }
        }
        None
    }

    fn end(&mut self, name: &str) {
        if !self.discarded.is_empty()
            && let Closed::Inside | Closed::Blocked = self.discarded.close(name)
        {
            return;
        }
        if let Some(index) = self.open_for_end(name) {
            // An end tag for an element outside the discarded subtree closes all of it.
            self.discarded.truncate(0);
            self.pop_to(index);
        }
    }

    fn finish(mut self) -> Vec<Node> {
        while self.stack.len() > 1 {
            self.pop();
        }
        self.stack
            .pop()
            .map(|root| root.el.children)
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
        stack: vec![Open::default()],
        discarded: Discarded::default(),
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

    /// All text a converter could show: everything outside dropped subtrees.
    fn visible_text(html: &str) -> String {
        let mut text = String::new();
        collect_text(&parse(html), &mut text);
        text
    }

    #[test]
    fn end_tags_inside_a_strict_barrier_do_not_close_elements_around_it() {
        for tag in ["template", "noframes", "svg", "object", "head"] {
            for html in [
                format!("<div><p>a<{tag}></p></div>LEAK</{tag}>b</p></div>c"),
                format!("<div><p>a<{tag}><b></p>LEAK</b></{tag}>b</p></div>c"),
                format!("<div><p>a<b><{tag}></b><p>LEAK</p></{tag}>b</b></p></div>c"),
            ] {
                assert_eq!(visible_text(&html), "abc", "{html}");
                // The same markup where the barrier is too deep to be kept as structure.
                let deep = "<span>".repeat(MAX_DEPTH);
                let close = "</span>".repeat(MAX_DEPTH);
                let html = format!("{deep}{html}{close}d");
                assert_eq!(visible_text(&html), "abcd", "{html}");
            }
            // A barrier inside a discarded preview wrapper blocks the wrapper's end tag too.
            let deep = "<span>".repeat(MAX_DEPTH + 1);
            let html = format!(
                "{deep}<div class=\"message_inline_ref\"><{tag}></div>LEAK</{tag}></div>ok"
            );
            assert_eq!(visible_text(&html), "ok", "{html}");
        }
    }

    #[test]
    fn start_tags_inside_a_dropped_element_do_not_close_it() {
        for (open, close) in [
            ("<template>", "</template>"),
            ("<noframes>", "</noframes>"),
            ("<div class=\"message_inline_ref\">", "</div>"),
        ] {
            for html in [
                format!("<p>{open}<p>LEAK</p>{close}</p>"),
                format!("<p>{open}<div>LEAK</div>{close}</p>"),
                format!("<ul><li>{open}<li>LEAK</li>{close}</li></ul>"),
                format!("<table><tr><td>{open}<td>LEAK</td>{close}</td></tr></table>"),
                format!("<table><tr>{open}<tr><td>LEAK</td></tr>{close}</tr></table>"),
            ] {
                assert_eq!(visible_text(&html), "", "{html}");
            }
        }
        // A dropped element is still closed by its own sibling.
        assert_eq!(
            visible_text("<ul><li class=\"message_inline_ref\">LEAK<li>b</ul>"),
            "b"
        );
    }

    #[test]
    fn elements_flattened_inside_a_dropped_one_do_not_end_it() {
        // Every depth around the limit, so the inner `<span>` is the first one not kept.
        for depth in MAX_DEPTH - 3..=MAX_DEPTH + 1 {
            let deep = "<span>".repeat(depth);
            let html =
                format!("{deep}<div class=\"message_inline_ref\"><span>LEAK</span>LEAK</div>ok");
            assert_eq!(visible_text(&html), "ok", "depth {depth}");
        }
    }

    #[test]
    fn unmatched_end_tags_in_a_discarded_subtree_are_linear() {
        use std::time::{Duration, Instant};

        const TAGS: usize = 20_000;
        const TIMES_MORE_TAGS: usize = 4;
        const SLOWDOWN_BELOW_QUADRATIC: u32 = 10;

        let wrappers = "<span>".repeat(MAX_DEPTH + 1);
        let measure = |html: &str, name: &str| {
            let started = Instant::now();
            let nodes = parse(html);
            let elapsed = started.elapsed();
            let mut text = String::new();
            collect_text(&nodes, &mut text);
            assert_eq!(text, "", "{name}");
            elapsed
        };
        for (name, opening) in [
            ("no such element", "<svg>"),
            (
                "no such element, preview wrapper",
                "<b class=\"message_inline_ref\">",
            ),
            (
                "element outside a barrier",
                "<b class=\"message_inline_ref\"><u><svg>",
            ),
        ] {
            let html = |tags: usize| {
                let (starts, ends) = ("<i>".repeat(tags), "</u>".repeat(tags));
                format!("{wrappers}{opening}{starts}{ends}LEAK")
            };
            let few_html = html(TAGS);
            let many_html = html(TAGS * TIMES_MORE_TAGS);
            let (mut few, mut many) = (Duration::MAX, Duration::MAX);
            for _ in 0..3 {
                few = few.min(measure(&few_html, name));
                many = many.min(measure(&many_html, name));
            }
            assert!(
                many < few * SLOWDOWN_BELOW_QUADRATIC,
                "{name}: {few:?} for {TAGS} tags, {many:?} for {TIMES_MORE_TAGS} times as many"
            );
        }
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

    #[test]
    fn dropped_wrappers_past_max_nodes_discard_their_subtrees() {
        let filler = "<b>x</b>".repeat(MAX_NODES);
        for snippet in [
            "<script>LEAK</script>",
            "<div class=\"message_inline_ref\">LEAK<b>LEAK</b></div>",
            "<svg><a><text>LEAK</text></a></svg>",
            "<p><template></p>LEAK</template></p>",
        ] {
            let visible = visible_text(&format!("{filler}{snippet}after"));
            assert!(!visible.contains("LEAK"), "{snippet}: leaked");
            assert!(visible.ends_with("after"), "{snippet}: lost tail");
        }
    }
}
