//! Inline math in a headless window: typeset over its TeX, beside everything else a line can hold.

use std::time::{Duration, Instant};

use rune::{Pixels, Runtime};

use crate::tests::{Live, frames, settle, with_body};
use crate::{DEMO_REALM, MathClient, PiluzViewState};

fn katex(tex: &str) -> String {
    let tex = tex.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<span class=\"katex\"><span class=\"katex-mathml\"><math><semantics><mi>x</mi>\
         <annotation encoding=\"application/x-tex\">{tex}</annotation></semantics></math></span>\
         </span>"
    )
}

/// How many pictures message 105 draws in its body.
fn pictures(rt: &mut Runtime<PiluzViewState>) -> usize {
    match rt.paint_subtree_at_scale("m105/body", 1.0) {
        Ok(body) => {
            let picture = |q: &&rune::render::Instance| q.kind() == Some(rune::render::Kind::Image);
            body.instances.iter().filter(picture).count()
        }
        Err(err) => panic!("message 105 is not drawn: {err}"),
    }
}

/// Redraws as finished renders come in, as `app` does, until `count` pictures show.
fn wait_for_pictures(live: &mut Live, client: &MathClient, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while pictures(&mut live.rt) != count && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        if client.changed() {
            live.rt.update(|_, _| {});
        }
        frames(&mut live.rt, 1);
    }
    settle(&mut live.rt);
    assert_eq!(pictures(&mut live.rt), count);
}

/// The live texts in message 105, joined, without the marks that isolate left-to-right runs.
fn shown(live: &Live) -> String {
    live.texts_under("m105/body")
        .replace(['\u{2066}', '\u{2069}'], "")
}

#[test]
fn inline_math_is_typeset_in_every_kind_of_line() {
    let client = MathClient::default();
    let m = |i: usize| katex(&format!("\\frac{{a_{i}}}{{b}}"));
    let html = format!(
        "<p>one {} and {}</p><h2>head {}</h2><ul><li>item {}</li></ul>\
         <blockquote><p>quote {}</p></blockquote>\
         <table><thead><tr><th>th {}</th></tr></thead><tbody><tr><td>{}</td></tr></tbody></table>\
         <div class=\"spoiler-block\"><div class=\"spoiler-header\"><p>hidden {}</p></div>\
         <div class=\"spoiler-content\" aria-hidden=\"true\"><p>inside</p></div></div>",
        m(1),
        m(2),
        m(3),
        m(4),
        m(5),
        m(6),
        m(7),
        m(8)
    );
    let mut live = Live::new(with_body(&html));
    assert!(live.rt.state.has_math());
    wait_for_pictures(&mut live, &client, 8);
    // The TeX stays the text under the picture, for screen readers and copying.
    let text = shown(&live);
    for i in 1..=8 {
        assert!(text.contains(&format!("\\frac{{a_{i}}}{{b}}")), "{text}");
    }
    let heading = live.rt.find_all_by_role_in("m105/body", "heading", "");
    assert!(heading.is_empty(), "the heading is named by its text");
    let spoiler = live
        .rt
        .elements()
        .into_iter()
        .filter_map(|e| e.label)
        .find(|label| label.starts_with("hidden "));
    assert_eq!(spoiler.as_deref(), Some("hidden $\\frac{a_8}{b}$"));
    crate::a11y_tests::assert_clean("inline math", live.rt.state.clone());
}

#[test]
fn tex_that_does_not_typeset_stays_as_text() {
    let client = MathClient::default();
    let html = format!("<p>bad {} good {}</p>", katex("\\frac{"), katex("g_{ood}"));
    let mut live = Live::new(with_body(&html));
    wait_for_pictures(&mut live, &client, 1);
    assert!(shown(&live).contains("\\frac{"), "{}", shown(&live));
}

#[test]
fn formatting_and_links_work_beside_math() {
    let client = MathClient::default();
    let html = format!(
        "<p><strong>bold</strong> <em>it</em> <code>a*b*</code> <del>gone {}</del> \
         <a href=\"https://zulip.com/help/?a=1&amp;b=(2)\">docs {}</a> \
         <a href=\"/#narrow/channel/9-design\" class=\"stream\" data-stream-id=\"9\">#design</a> <br>next {}</p>",
        katex("s_1"),
        katex("s_2"),
        katex("s_3")
    );
    let mut live = Live::new(with_body(&html));
    let plain = "bold it a*b* gone $s_1$ docs $s_2$ #design\nnext $s_3$";
    let text = shown(&live);
    assert!(text.starts_with(plain), "no emphasis or code marks: {text}");
    wait_for_pictures(&mut live, &client, 3);

    let links: Vec<String> = live
        .rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.role == "link" && e.path.contains("m105/body"))
        .filter_map(|e| e.accessible_name)
        .collect();
    assert_eq!(links.len(), 2, "{links:?}");
    for name in links {
        if let Err(err) = live.rt.try_click_by_role_in("m105/body", "link", &name) {
            panic!("{name:?}: {err}");
        }
    }
    let opened = &crate::intent::test_support::open_urls(&live.rt.state);
    assert_eq!(opened.len(), 2, "{opened:?}");
    assert_eq!(opened[0], "https://zulip.com/help/?a=1&b=(2)");
    assert!(opened[1].ends_with("/#narrow/channel/9-design"));
}

#[test]
fn mentions_and_pictures_share_a_line_with_math() {
    let client = MathClient::default();
    let html = format!(
        "<p><span class=\"user-mention\" data-user-id=\"8\">@Iago</span> see {} \
         <img alt=\":zune:\" class=\"emoji\" src=\"/user_avatars/2/emoji/images/zune.png\" \
         title=\"zune\"> at <time datetime=\"2026-12-24T15:00:00Z\">3 PM</time></p>",
        katex("m_1")
    );
    let mut live = Live::new(with_body(&html));
    wait_for_pictures(&mut live, &client, 1);
    let text = shown(&live);
    assert!(text.starts_with("@Iago see $m_1$ :zune: at "), "{text}");

    let url = format!("{DEMO_REALM}user_avatars/2/emoji/images/zune.png");
    let pixels = Pixels::from_rgba(4, 4, vec![200; 64]);
    live.rt.update(move |s, _| s.insert_media(url, pixels, 0));
    wait_for_pictures(&mut live, &client, 2);
    assert_eq!(shown(&live), text, "the emoji's name stays its text");
    let emoji = live
        .rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.role == "img" && e.path.contains("m105/body"));
    let Some(emoji) = emoji else {
        panic!("no emoji");
    };
    assert_eq!(emoji.label.as_deref(), Some(":zune:"));
    assert_eq!((emoji.rect[2], emoji.rect[3]), (18.0, 18.0));
    crate::a11y_tests::assert_clean("mixed inline math", live.rt.state.clone());

    let html = format!(
        "<p><span class=\"emoji emoji-1f604\" title=\"smile\">:smile:</span> {}</p>",
        katex("m_2")
    );
    assert_eq!(shown(&Live::new(with_body(&html))), "\u{1f604} $m_2$");
}

#[test]
fn hostile_messages_draw_no_markup_of_their_own() {
    let hostile = "$x$ \\) $$ ` [evil](https://evil.test) &lt;script&gt;\n# Heading\n";
    let html = format!(
        "<p>{hostile}{}{hostile}</p><p>{hostile}{}</p>",
        katex("ok"),
        katex("x\\) [evil](https://evil.test) \\(y\n\n# Heading\n\n`")
    );
    let live = Live::new(with_body(&html));
    let text = shown(&live);
    assert_eq!(text.matches("[evil](https://evil.test)").count(), 4);
    assert_eq!(text.matches("<script>").count(), 3);
    assert_eq!(text.matches("# Heading").count(), 4);
    for e in live.rt.elements() {
        if e.path.contains("m105/body/") {
            assert!(
                !["link", "heading", "list", "code", "img"].contains(&e.role),
                "{} {}",
                e.role,
                e.path
            );
        }
    }
}

#[test]
fn math_is_typeset_in_an_arabic_message() {
    let client = MathClient::default();
    let html = format!(
        "<p>\u{0645}\u{0639} {} \u{0648}<code>-p</code></p>",
        katex("r_1")
    );
    let mut live = Live::new(with_body(&html));
    wait_for_pictures(&mut live, &client, 1);
    assert!(shown(&live).contains("$r_1$"));
}

#[test]
fn has_math_finds_math_wherever_a_message_can_hold_it() {
    let view = |html: &str| PiluzViewState::from_app_state(&only(html));
    let x = katex("x");
    for html in [
        format!("<p>{x}</p>"),
        format!("<h1>{x}</h1>"),
        format!("<p><strong><em><del>{x}</del></em></strong></p>"),
        format!("<p><a href=\"https://zulip.com/\">{x}</a></p>"),
        format!("<ol><li>{x}</li></ol>"),
        format!("<blockquote><p>{x}</p></blockquote>"),
        format!("<table><thead><tr><th>{x}</th></tr></thead></table>"),
        format!("<table><tbody><tr><td>{x}</td></tr></tbody></table>"),
        format!(
            "<div class=\"spoiler-block\"><div class=\"spoiler-header\"><p>{x}</p></div>\
             <div class=\"spoiler-content\"><p>in</p></div></div>"
        ),
        format!("<p><span class=\"katex-display\">{x}</span></p>"),
    ] {
        assert!(view(&html).has_math(), "{html}");
    }
    assert!(!view("<p>$x$ <code>\\(y\\)</code></p>").has_math());
}

/// The demo with `html` as the body of every message.
fn only(html: &str) -> zmodel::AppState {
    let mut app = with_body(html);
    let body = std::sync::Arc::new(zrender::parse_zulip_html(html, DEMO_REALM));
    for id in 101..=106 {
        if let Some(m) = app.accounts[0].messages.get_mut(zmodel::MessageId(id)) {
            m.body = body.clone();
        }
    }
    app
}
