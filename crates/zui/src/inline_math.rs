//! A line of text with inline math, written as Markdown for `rune_kit::Markdown`.
//!
//! Rune draws inline math only from Markdown: `math::poll_inline` is `pub(crate)`. The Markdown
//! here carries the text, the math, strikethroughs and links. Everything else about the look is
//! laid over it as spans, so there are no emphasis or code delimiters to get wrong.
//!
//! The text and the TeX come from other people. Text goes in with every ASCII character but
//! letters, digits and single spaces as a character reference, which CommonMark never reads as
//! structure. TeX has to go in as it is, so [`MathLine::new`] parses the result with the parser
//! that draws it and gives up unless it reads back as exactly the intended text, math,
//! strikethroughs and links.

use std::cmp::Reverse;
use std::fmt::Write as _;
use std::ops::Range;

use rune_kit::markdown::{Block, Dialect, Style, parse_cached_with};

/// Around each formula. Rune at `f89a243c` does not see `\(` at the start of a paragraph. The text
/// after a closing `$` never starts with the digit that would disable it, see [`push_text`].
const DELIMITER: &str = "$";

/// What [`MathLine::source`] is parsed as. A bare URL in the text is not a link unless the
/// message says so.
pub(crate) const DIALECT: Dialect = Dialect::new().autolink(false).math_allow_suffix(true);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mark<'a> {
    Link(&'a str),
    Strike,
}

/// The Markdown for one line of text, and where the text's bytes went.
pub(crate) struct MathLine {
    pub source: String,
    /// The text that is drawn: the original with each formula between its delimiters.
    pub shown: String,
    /// The TeX in the original text, in order.
    math: Vec<Range<usize>>,
    /// Bytes of the original text that are drawn: Rune leaves out spaces at the end.
    len: usize,
}

impl MathLine {
    /// Markdown that draws `text` with the TeX at `math` typeset. `None` when there is no math or
    /// the Markdown would not read back as the same line.
    pub fn new(
        text: &str,
        math: &[Range<usize>],
        strikes: &[Range<usize>],
        links: &[(Range<usize>, String)],
    ) -> Option<Self> {
        let text = text.trim_end();
        let tex = |m: &Range<usize>| text.get(m.clone());
        if math.is_empty() || !math.iter().all(|m| tex(m).is_some_and(is_one_formula)) {
            return None;
        }
        let mut marks: Vec<(Range<usize>, Mark)> = links
            .iter()
            .map(|(r, href)| (r.clone(), Mark::Link(href)))
            .chain(merged(strikes).into_iter().map(|r| (r, Mark::Strike)))
            .map(|(r, mark)| (r.start..r.end.min(text.len()), mark))
            .filter(|(r, _)| !r.is_empty())
            .collect();
        marks.sort_by_key(|(r, mark)| (r.start, Reverse(r.end), *mark));
        let line = Self {
            source: write_source(text, math, &marks)?,
            shown: with_delimiters(text, math),
            math: math.to_vec(),
            len: text.len(),
        };
        line.reads_back(&marks).then_some(line)
    }

    /// Where byte `at` of the original text is in the drawn text, which has the math's delimiters
    /// in it too. A range that starts or ends at math takes in its delimiters.
    pub fn shift(&self, at: usize) -> usize {
        let at = at.min(self.len);
        let before = self.math.partition_point(|m| m.end <= at);
        at + before * 2 * DELIMITER.len()
    }

    pub fn shift_range(&self, r: &Range<usize>) -> Range<usize> {
        self.shift(r.start)..self.shift(r.end)
    }

    /// Where the math's delimiters are in the drawn text.
    pub fn delimiters(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.math.iter().flat_map(|m| {
            let Range { start, end } = self.shift_range(m);
            [start..start + DELIMITER.len(), end - DELIMITER.len()..end]
        })
    }

    /// Whether `source` parses to one paragraph with the text, math and `marks` it was written
    /// from and nothing else.
    fn reads_back(&self, marks: &[(Range<usize>, Mark)]) -> bool {
        let blocks = parse_cached_with(&self.source, DIALECT);
        let [Block::Para(line)] = &blocks[..] else {
            return false;
        };
        let mut want: Vec<(usize, usize, u8)> = Vec::new();
        let mut hrefs: Vec<(usize, usize, &str)> = Vec::new();
        for m in &self.math {
            let r = self.shift_range(m);
            want.push((r.start, r.end, 0));
        }
        for (r, mark) in marks {
            let r = self.shift_range(r);
            match mark {
                Mark::Strike => want.push((r.start, r.end, 1)),
                Mark::Link(href) => {
                    want.push((r.start, r.end, 2));
                    hrefs.push((r.start, r.end, href));
                }
            }
        }
        want.sort_unstable();
        let mut got: Vec<(usize, usize, u8)> = line
            .spans
            .iter()
            .map(|&(start, end, style)| {
                let kind = match style {
                    Style::Math => 0,
                    Style::Strike => 1,
                    Style::Link => 2,
                    _ => u8::MAX,
                };
                (start as usize, end as usize, kind)
            })
            .collect();
        got.sort_unstable();
        line.text == self.shown
            && got == want
            && line
                .links
                .iter()
                .map(|(start, end, href)| (*start, *end, href.as_str()))
                .eq(hrefs)
    }
}

fn with_delimiters(text: &str, math: &[Range<usize>]) -> String {
    let mut out = String::with_capacity(text.len() + math.len() * 2 * DELIMITER.len());
    let mut at = 0;
    for m in math {
        out.push_str(&text[at..m.start]);
        out.push_str(DELIMITER);
        out.push_str(&text[m.clone()]);
        out.push_str(DELIMITER);
        at = m.end;
    }
    out.push_str(&text[at..]);
    out
}

/// Whether `tex` has no line break and no `$` that would end the formula early. `\$` is a dollar
/// sign.
fn is_one_formula(tex: &str) -> bool {
    let mut escaped = false;
    !tex.chars().any(|c| {
        let ends = c.is_control() || (c == '$' && !escaped);
        escaped = c == '\\' && !escaped;
        ends
    })
}

/// `ranges` in order, with those that touch or overlap joined.
fn merged(ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut sorted = ranges.to_vec();
    sorted.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::with_capacity(sorted.len());
    for r in sorted {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// The Markdown for `text`. `marks` are sorted outermost first. `None` when they do not nest.
fn write_source(
    text: &str,
    math: &[Range<usize>],
    marks: &[(Range<usize>, Mark)],
) -> Option<String> {
    let mut cuts: Vec<usize> = marks
        .iter()
        .map(|(r, _)| r)
        .chain(math)
        .flat_map(|r| [r.start, r.end])
        .chain([0, text.len()])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();

    let mut out = String::with_capacity(text.len() * 2);
    let mut open: Vec<&(Range<usize>, Mark)> = Vec::new();
    let mut waiting = marks.iter().peekable();
    for (i, &at) in cuts.iter().enumerate() {
        while let Some((_, mark)) = open.pop_if(|(r, _)| r.end == at) {
            match mark {
                Mark::Strike => out.push_str("~~"),
                Mark::Link(href) => {
                    out.push_str("](<");
                    push_text(&mut out, href);
                    out.push_str(">)");
                }
            }
        }
        while let Some(mark) = waiting.next_if(|(r, _)| r.start == at) {
            out.push_str(match mark.1 {
                Mark::Strike => "~~",
                Mark::Link(_) => "[",
            });
            open.push(mark);
        }
        let Some(&next) = cuts.get(i + 1) else { break };
        let piece = text.get(at..next)?;
        if math.binary_search_by_key(&at, |m| m.start).is_ok() {
            out.push_str(DELIMITER);
            out.push_str(piece);
            out.push_str(DELIMITER);
        } else {
            push_text(&mut out, piece);
        }
    }
    open.is_empty().then_some(out)
}

/// Appends `s` so that Markdown reads it as text whatever it holds. The first and last characters
/// are always references: beside `~~`, that makes the marker open or close whatever the text is.
fn push_text(out: &mut String, s: &str) {
    let last = s.char_indices().next_back().map_or(0, |(i, _)| i);
    let mut after_space = false;
    for (i, c) in s.char_indices() {
        let plain = c.is_ascii_alphanumeric() || !c.is_ascii() || (c == ' ' && !after_space);
        if plain && i != 0 && i != last {
            out.push(c);
        } else {
            // Writing to a `String` cannot fail.
            let _ = write!(out, "&#{};", u32::from(c));
        }
        after_space = c == ' ';
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `parts` joined, with the ranges of those marked as math.
    fn line(parts: &[(&str, bool)]) -> (String, Vec<Range<usize>>) {
        let mut text = String::new();
        let mut math = Vec::new();
        for (s, is_math) in parts {
            let start = text.len();
            text.push_str(s);
            if *is_math {
                math.push(start..text.len());
            }
        }
        (text, math)
    }

    /// What Markdown makes of a line with `before` and `after` around the TeX.
    fn blocks(before: &str, tex: &str, after: &str) -> Option<Vec<Block>> {
        let (text, math) = line(&[(before, false), (tex, true), (after, false)]);
        let line = MathLine::new(&text, &math, &[], &[])?;
        Some(rune_kit::markdown::parse_with(&line.source, DIALECT))
    }

    /// `before`, the TeX and `after` as one paragraph with one formula in it.
    fn paragraph(before: &str, tex: &str, after: &str) -> Vec<Block> {
        let after = after.trim_end();
        let text = format!("{before}${tex}${after}");
        let (start, end) = (before.len() as u32, (text.len() - after.len()) as u32);
        vec![Block::Para(rune_kit::markdown::Inline {
            text,
            spans: vec![(start, end, Style::Math)],
            links: Vec::new(),
        })]
    }

    fn math_at(range: Range<usize>) -> Vec<Range<usize>> {
        std::iter::once(range).collect()
    }

    const HOSTILE: &[&str] = &[
        "$x$",
        "$$",
        "$$y$$",
        "\\(",
        "\\)",
        "\\[z\\]",
        "`",
        "```\ncode\n```",
        "[evil](https://evil.test)",
        "![evil](https://evil.test/a.png)",
        "[evil]: https://evil.test",
        "<https://evil.test>",
        "https://evil.test www.evil.test",
        "<script>alert(1)</script>",
        "<b>",
        "&lt;&#42;&copy;",
        "\n# Heading\n",
        "\n\n> quote\n\n- item\n1. one\n\n---\n===\n",
        "| a | b |\n|---|---|",
        "**bold** __bold__ *it* _it_ ~~gone~~",
        "\\",
        "\\\\",
        "  two  spaces  ",
        "\t",
        "\r\n",
        "1. one",
        "\u{2066}isolated\u{2069}",
        "\u{1f937}\u{200d}\u{2640}",
    ];

    #[test]
    fn hostile_text_around_math_stays_text() {
        for text in HOSTILE {
            for (before, after) in [(*text, ""), ("", *text), (*text, *text)] {
                assert_eq!(
                    blocks(before, "x^2", after),
                    Some(paragraph(before, "x^2", after)),
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn hostile_tex_is_one_formula_or_none() {
        for tex in HOSTILE {
            let got = blocks("a ", tex, " b");
            assert!(
                got.is_none() || got == Some(paragraph("a ", tex, " b")),
                "{tex:?}: {got:?}"
            );
        }
        for tex in [
            "x$ [evil](https://evil.test) $y",
            "x\n\n# Heading\n\ny",
            "x\ny",
            "x\\",
            " ",
            "a`b",
            // Rune takes this for a link, which math does not reach into.
            "f[x](y)",
        ] {
            // The second formula closes what an unclosed backtick opened.
            let (text, math) = line(&[(tex, true), (" and ", false), ("a`b", true)]);
            let drawn = MathLine::new(&text, &math, &[], &[]);
            assert!(drawn.is_none(), "{tex:?}");
        }
    }

    #[test]
    fn everyday_tex_is_typeset() {
        for tex in [
            "E=mc^2",
            "a_1 * b_2 * c_3",
            "|x| < |y|",
            "f[x] (y)",
            "x<y, y>z",
            "\\frac{1}{2}\\$",
            "\\{a, b\\} \\\\",
            "~a~~b~",
            "[0,1)",
            "\u{3b1} + \u{5d0}",
        ] {
            let expected = Some(paragraph("a_", tex, "3*"));
            assert_eq!(blocks("a_", tex, "3*"), expected, "{tex:?}");
        }
    }

    /// Lines of punctuation that Markdown gives meaning to, in every order a small generator
    /// comes up with.
    #[test]
    fn random_punctuation_never_becomes_structure() {
        const ALPHABET: &[&str] = &[
            "a", "1", " ", "\n", "\\", "(", ")", "[", "]", "<", ">", "$", "`", "*", "_", "~", "#",
            "|", "-", "!", "&", ";", ":", "/", "\u{e9}",
        ];
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut word = |max: u64| -> String {
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            let len = next() % max;
            (0..len)
                .map(|_| ALPHABET[(next() % ALPHABET.len() as u64) as usize])
                .collect()
        };
        for _ in 0..5_000 {
            let (before, tex, after) = (word(12), word(8), word(12));
            assert_eq!(
                blocks(&before, "x", &after),
                Some(paragraph(&before, "x", &after))
            );
            let got = blocks(&before, &tex, &after);
            assert!(
                got.is_none() || got == Some(paragraph(&before, &tex, &after)),
                "{before:?} {tex:?} {after:?}: {got:?}"
            );
        }
    }

    #[test]
    fn links_and_strikethroughs_keep_their_place() {
        let (text, math) = line(&[("go ", false), ("x", true), (" now", false), ("y", true)]);
        // `x now` is a link, ` now` in it is struck, and so is `y` right after the link.
        let href = "https://zune.test/a_(b)?q=<1>&amp;r=`*`|\\ \u{e9}";
        let links = [(3..8, href.to_owned())];
        let Some(line) = MathLine::new(&text, &math, &[4..6, 6..8], &links) else {
            panic!("not drawn");
        };
        assert_eq!(line.shift_range(&(3..8)), 3..10);
        assert_eq!(
            line.delimiters().collect::<Vec<_>>(),
            [3..4, 5..6, 10..11, 12..13]
        );
        let blocks = rune_kit::markdown::parse_with(&line.source, DIALECT);
        let [Block::Para(shown)] = &blocks[..] else {
            panic!("{blocks:?}");
        };
        assert_eq!(shown.text, "go $x$ now$y$");
        assert_eq!(shown.links, [(3, 10, href.to_owned())]);
        assert!(shown.spans.contains(&(6, 10, Style::Strike)));

        // Spaces at the end are left out, with what covers them.
        let Some(line) = MathLine::new(
            "x now ",
            &math_at(0..1),
            std::slice::from_ref(&(5..6)),
            &[(2..6, href.to_owned())],
        ) else {
            panic!("not drawn");
        };
        assert_eq!(line.shift_range(&(2..6)), 4..7);

        // Marks that cross cannot be written.
        assert!(MathLine::new(&text, &math, std::slice::from_ref(&(0..5)), &links).is_none());
        assert!(MathLine::new("no math", &[], &[], &[]).is_none());
    }
}
