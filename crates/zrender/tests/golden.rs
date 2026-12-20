//! Golden snapshot tests for `parse_zulip_html`.
//!
//! Each `tests/fixtures/<name>.html` renders to `tests/snapshots/<name>.json`. Run
//! `UPDATE_SNAPSHOTS=1 cargo test -p zrender --test golden` to accept changes; the same run
//! copies fixtures into the fuzz seed corpus (`fuzz/corpus/parse_zulip_html/`).

mod support;

use std::collections::BTreeSet;
use std::fs;

use support::{
    DEFAULT_REALM, check_golden, fixtures, fuzz_corpus_dir, is_safe_url, render_snapshot,
    snapshots_dir, update_mode, urls,
};
use zrender::{Block, Inline, RenderDoc, parse_zulip_html};

fn fail_all(errors: Vec<String>) {
    assert!(
        errors.is_empty(),
        "{} failure(s):\n\n{}",
        errors.len(),
        errors.join("\n\n")
    );
}

#[test]
fn snapshots_match_fixtures() {
    let fixtures = match fixtures() {
        Ok(f) => f,
        Err(e) => panic!("{e}"),
    };
    assert!(!fixtures.is_empty(), "no fixtures found");
    let dir = snapshots_dir();
    if update_mode()
        && let Err(e) = fs::create_dir_all(&dir)
    {
        panic!("create {}: {e}", dir.display());
    }

    let mut errors = Vec::new();
    let mut expected_names = BTreeSet::new();
    for fixture in &fixtures {
        expected_names.insert(format!("{}.json", fixture.name));
        let doc = parse_zulip_html(&fixture.html, &fixture.realm);
        let rendered = match render_snapshot(&fixture.realm, &doc) {
            Ok(r) => r,
            Err(e) => {
                errors.push(format!("{}: serialize: {e}", fixture.name));
                continue;
            }
        };
        if let Err(e) = check_golden(&dir.join(format!("{}.json", fixture.name)), &rendered) {
            errors.push(e);
        }
    }

    // Snapshots without a fixture are stale.
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".json") && !expected_names.contains(&name) {
                if update_mode() {
                    let _ = fs::remove_file(entry.path());
                } else {
                    errors.push(format!("{name}: snapshot has no fixture"));
                }
            }
        }
    }
    fail_all(errors);
}

#[test]
fn fuzz_corpus_contains_every_fixture() {
    let fixtures = match fixtures() {
        Ok(f) => f,
        Err(e) => panic!("{e}"),
    };
    let dir = fuzz_corpus_dir();
    if update_mode()
        && let Err(e) = fs::create_dir_all(&dir)
    {
        panic!("create {}: {e}", dir.display());
    }
    let mut errors = Vec::new();
    for fixture in &fixtures {
        let path = dir.join(format!("{}.html", fixture.name));
        let current = fs::read(&path).ok();
        if current.as_deref() == Some(fixture.bytes.as_slice()) {
            continue;
        }
        if update_mode() {
            if let Err(e) = fs::write(&path, &fixture.bytes) {
                errors.push(format!("write {}: {e}", path.display()));
            }
        } else {
            errors.push(format!(
                "{}: fuzz seed missing or stale; run with UPDATE_SNAPSHOTS=1",
                path.display()
            ));
        }
    }
    fail_all(errors);
}

#[test]
fn every_fixture_yields_only_safe_urls() {
    let fixtures = match fixtures() {
        Ok(f) => f,
        Err(e) => panic!("{e}"),
    };
    let mut errors = Vec::new();
    for fixture in &fixtures {
        let doc = parse_zulip_html(&fixture.html, &fixture.realm);
        for url in urls(&doc) {
            if !is_safe_url(&url) {
                errors.push(format!("{}: unsafe URL {url:?}", fixture.name));
            }
        }
        // Alternate realms must not change what is considered safe.
        for realm in ["", "not a url", "javascript:alert(1)//", "file:///etc/"] {
            let doc = parse_zulip_html(&fixture.html, realm);
            for url in urls(&doc) {
                if !is_safe_url(&url) {
                    errors.push(format!(
                        "{} (realm {realm:?}): unsafe URL {url:?}",
                        fixture.name
                    ));
                }
            }
        }
    }
    fail_all(errors);
}

#[test]
fn fixture_coverage_lists_every_ground_truth_feature() {
    // Each §2.7 feature must have at least one fixture whose name starts with the prefix.
    let required = [
        "prose_",
        "headings",
        "list_",
        "table_",
        "blockquote",
        "quote_and_reply",
        "hr",
        "link_",
        "channel_link",
        "topic_link",
        "message_link",
        "mention_user",
        "mention_wildcard",
        "mention_group",
        "code_",
        "katex_inline",
        "katex_display",
        "katex_error",
        "spoiler",
        "emoji_unicode",
        "emoji_custom",
        "image_upload",
        "image_placeholder",
        "image_markdown",
        "video_",
        "youtube",
        "embed_video",
        "audio",
        "link_embed",
        "time",
        "legacy_dropbox",
        "widget_",
        "adv_deep_nesting",
        "adv_null_bytes",
        "adv_unclosed_tags",
        "adv_unsafe_href",
        "adv_unsafe_src",
        "adv_unsafe_style",
        "adv_large_table",
        "adv_rtl_emoji",
        "adv_data_id_payload",
    ];
    let names: Vec<String> = match fixtures() {
        Ok(f) => f.into_iter().map(|f| f.name).collect(),
        Err(e) => panic!("{e}"),
    };
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|prefix| !names.iter().any(|n| n.starts_with(prefix)))
        .collect();
    assert!(missing.is_empty(), "no fixture for: {missing:?}");
}

fn count_table_rows(doc: &RenderDoc) -> Option<(usize, usize)> {
    doc.blocks.iter().find_map(|b| match b {
        Block::Table { headers, rows } => Some((headers.len(), rows.len())),
        _ => None,
    })
}

fn table_html(rows: usize, cols: usize) -> String {
    let mut html = String::from("<table><thead><tr>");
    for c in 0..cols {
        html.push_str(&format!("<th>h{c}</th>"));
    }
    html.push_str("</tr></thead><tbody>");
    for r in 0..rows {
        html.push_str("<tr>");
        for c in 0..cols {
            html.push_str(&format!("<td>{r}:{c}</td>"));
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table>");
    html
}

#[test]
fn large_table_keeps_every_row() {
    // 600 rows of 12 cells is about 15 000 DOM nodes, under the parser's node cap.
    let doc = parse_zulip_html(&table_html(600, 12), DEFAULT_REALM);
    assert_eq!(count_table_rows(&doc), Some((12, 600)));
}

#[test]
fn oversized_table_is_cut_at_the_node_cap() {
    // 5 000 rows of 12 cells needs over 120 000 nodes. Rows past the cap are not built.
    let doc = parse_zulip_html(&table_html(5_000, 12), DEFAULT_REALM);
    let Some((headers, rows)) = count_table_rows(&doc) else {
        panic!("expected a table");
    };
    assert_eq!(headers, 12);
    assert!((500..5_000).contains(&rows), "{rows} rows");
}

#[test]
fn extreme_nesting_does_not_overflow() {
    for tag in ["blockquote", "span", "div", "ul", "strong", "table", "a"] {
        let open = match tag {
            "a" => "<a href=\"/x\">".to_owned(),
            "ul" => "<ul><li>".to_owned(),
            "table" => "<table><tr><td>".to_owned(),
            other => format!("<{other}>"),
        };
        let html = open.repeat(50_000) + "bottom";
        let doc = parse_zulip_html(&html, DEFAULT_REALM);
        assert!(
            doc.plain_text().contains("bottom"),
            "{tag}: innermost text lost"
        );
    }
}

#[test]
fn arbitrary_bytes_never_panic() {
    // A tiny deterministic generator over HTML-ish alphabets; the fuzz target covers the rest.
    let alphabet: &[&str] = &[
        "<",
        ">",
        "</",
        "/>",
        "p",
        "a",
        "div",
        "span",
        "class=\"",
        "\"",
        "=",
        " ",
        "&",
        ";",
        "&quot;",
        "&#",
        "x",
        "0",
        "emoji",
        "katex",
        "user-mention",
        "message_inline_image",
        "message_embed",
        "style=\"background-image: url(",
        ")",
        "href=\"",
        "javascript:",
        "\u{0}",
        "\u{202e}",
        "🙂",
        "<table>",
        "<tr>",
        "<td>",
        "<li>",
        "<ul>",
        "<ol start=\"",
        "<annotation encoding=\"application/x-tex\">",
        "<!--",
        "-->",
        "<![CDATA[",
        "\\",
    ];
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..2_000 {
        let len = (next() % 64) as usize;
        let mut html = String::new();
        for _ in 0..len {
            html.push_str(alphabet[(next() % alphabet.len() as u64) as usize]);
        }
        let doc = parse_zulip_html(&html, DEFAULT_REALM);
        let _ = doc.plain_text();
        for url in urls(&doc) {
            assert!(is_safe_url(&url), "unsafe URL {url:?} from {html:?}");
        }
    }
}

#[test]
fn provider_html_in_data_id_is_never_rendered() {
    let html = concat!(
        "<div class=\"embed-video message_inline_image\">",
        "<a data-id=\"&lt;iframe src=&quot;https://evil.test/&quot;&gt;&lt;/iframe&gt;&lt;script&gt;alert(1)&lt;/script&gt;\" ",
        "href=\"https://vimeo.com/1\" title=\"Clip\"><img src=\"https://i.vimeocdn.com/1.jpg\"></a></div>"
    );
    let doc = parse_zulip_html(html, DEFAULT_REALM);
    let text = format!("{doc:?}");
    assert!(!text.contains("evil.test"), "{text}");
    assert!(!text.contains("alert"), "{text}");
    assert!(matches!(
        doc.blocks.as_slice(),
        [Block::Image { src, href: Some(_), .. }] if src == "https://i.vimeocdn.com/1.jpg"
    ));
}

#[test]
fn inline_math_and_mentions_survive_inside_links_and_cells() {
    let html = concat!(
        "<table><thead><tr><th><span class=\"katex\"><span class=\"katex-mathml\"><math><semantics>",
        "<annotation encoding=\"application/x-tex\">x^2</annotation></semantics></math></span>",
        "<span class=\"katex-html\" aria-hidden=\"true\">x2</span></span></th></tr></thead>",
        "<tbody><tr><td><span class=\"user-mention\" data-user-id=\"5\">@Ann</span></td></tr></tbody></table>"
    );
    let doc = parse_zulip_html(html, DEFAULT_REALM);
    let Some(Block::Table { headers, rows }) = doc.blocks.first() else {
        panic!("expected table: {doc:?}");
    };
    assert_eq!(
        headers,
        &vec![vec![Inline::MathInline {
            tex: "x^2".to_owned()
        }]]
    );
    assert!(matches!(
        rows.first().and_then(|r| r.first()).and_then(|c| c.first()),
        Some(Inline::Mention {
            user_id: Some(5),
            ..
        })
    ));
}
