//! Results of a search of all Organizations: where they say they come from, what opens them, and
//! what the rows of another Organization leave out. Both Organizations use the same message IDs.

use rune::{Key, KeyEvent, Pixels, Runtime, VisibleRows};
use zmodel::{
    AccountId, AccountState, ActiveView, AppState, ChannelId, ConversationKey, CrossOrgHit,
    CustomEmoji, MessageId, MessageView, ModelInput, ServerSearch, UiAction, UserId, reduce,
};
use zrender::{Block, Inline, RenderDoc};

use crate::a11y_tests::{TRANSLATED, assert_clean, in_locale};
use crate::tests::{Live, frames, tap};
use crate::{PiluzViewState, demo_daily_driver_app_state};

const QUERY: &str = "offsite";
/// The demo's images: the preview of an upload, and an inline one.
const THUMBNAIL: &str =
    "https://chat.zune.test/user_uploads/thumbnail/2/ab/screenshot.png/840x560.webp";

fn labs() -> AccountId {
    AccountId("labs".to_owned())
}

fn papers() -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(4), "papers")
}

fn all_orgs() -> ActiveView {
    ActiveView::AllOrganizationsSearch {
        query: QUERY.to_owned(),
    }
}

fn hit(acct: &AccountState, message: MessageView) -> CrossOrgHit {
    CrossOrgHit {
        account_id: acct.id.clone(),
        message,
    }
}

/// The daily driver showing a search of both Organizations. "labs" has a copy of every message in
/// the demo's Topic, with the same ID and sender, sent a second later.
pub(crate) fn searched() -> AppState {
    let mut app = demo_daily_driver_app_state();
    let mut hits = Vec::new();
    for m in app.accounts[0].messages.iter() {
        let mut copy = m.clone();
        copy.conversation = papers();
        copy.timestamp += 1;
        hits.push(hit(&app.accounts[0], m.clone()));
        hits.push(hit(&app.accounts[1], copy));
    }
    hits.reverse();
    app.accounts[0].set_active_view(Some(all_orgs()));
    app.accounts[0].all_org_hits = hits;
    app
}

pub(crate) fn searched_view() -> PiluzViewState {
    PiluzViewState::from_app_state(&searched())
}

/// [`searched`] with the results of one Organization only.
fn only(account: &str) -> AppState {
    let mut app = searched();
    app.accounts[0]
        .all_org_hits
        .retain(|h| h.account_id.as_str() == account);
    app
}

fn take(live: &mut Live) -> Vec<UiAction> {
    crate::intent::test_support::drain_ui_actions(&mut live.rt.state)
}

fn press(live: &mut Live, key: Key) {
    live.rt.key(KeyEvent::from(key));
    frames(&mut live.rt, 2);
}

/// Queues the intents' effect on the model, as `app` does, and draws the result.
fn apply(live: &mut Live) -> Vec<UiAction> {
    let actions = take(live);
    for action in &actions {
        reduce(&mut live.app, ModelInput::Ui(action.clone()));
    }
    live.sync();
    actions
}

/// Runs `look` on every window of the message list, from the newest message to the first row.
fn scroll_through(live: &mut Live, mut look: impl FnMut(&Runtime<PiluzViewState>)) {
    look(&live.rt);
    let Some((x, y)) = live.rt.find("messages") else {
        panic!("no message list");
    };
    live.rt.pointer_move(x, y);
    for _ in 0..80 {
        live.rt.wheel(x, y, 240.0);
        frames(&mut live.rt, 3);
        look(&live.rt);
    }
}

/// Paths and roles seen under the rows whose key matches `of`, over the whole list.
fn row_elements(live: &mut Live, of: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut seen = Vec::new();
    scroll_through(live, |rt| {
        for e in rt.elements() {
            let Some((_, rest)) = e.path.split_once("message-rows/") else {
                continue;
            };
            let item = (rest.to_owned(), e.role.to_owned());
            if !e.exiting && of(rest) && !seen.contains(&item) {
                seen.push(item);
            }
        }
    });
    seen
}

#[test]
fn rows_say_their_organization_and_run_from_oldest_to_newest() {
    let live = Live::new(searched());
    let rows = &live.rt.state.conversation.messages;
    assert!(rows.is_sorted_by_key(|m| m.timestamp));
    let labels: Vec<_> = rows
        .iter()
        .rev()
        .take(2)
        .map(|m| (m.conversation_label.as_str(), m.is_foreign()))
        .collect();
    assert_eq!(
        labels,
        [
            ("Zune Labs · #research › papers", true),
            ("Piluz Demo · #general › M1 demo", false)
        ]
    );
    assert_eq!(
        live.text("m107@labs/conversation-badge/open/organization")
            .as_deref(),
        Some("Zune Labs")
    );
    assert_eq!(
        live.text("m107@labs/conversation-badge/open/text")
            .as_deref(),
        Some("#research › papers")
    );
    assert_eq!(
        live.text("search-local/text").as_deref(),
        Some("All organizations (saved messages)")
    );
}

#[test]
fn a_badge_opens_the_conversation_in_its_own_organization() {
    let mut live = Live::new(searched());
    tap(&mut live.rt, "m107@labs/conversation-badge/open");
    let open = UiAction::OpenCrossOrgConversation {
        account: labs(),
        conversation: papers(),
    };
    assert_eq!(apply(&mut live), [open]);
    assert_eq!(live.app.active_account, Some(labs()));
    assert_eq!(live.rt.state.conversation.key, Some(papers()));
    assert_eq!(live.rt.state.sidebar.organization_name, "Zune Labs");
    assert!(live.rt.state.search.text.is_empty());
    assert!(live.rt.find("search-all-orgs").is_none());
}

#[test]
fn the_reply_key_opens_the_selected_result_in_its_own_organization() {
    let mut live = Live::new(searched());
    press(&mut live, Key::Text("k".to_owned()));
    let rows = &live.rt.state.conversation.messages;
    assert_eq!(live.rt.state.selected_message_index, Some(rows.len() - 1));
    press(&mut live, Key::Text("r".to_owned()));
    let open = UiAction::OpenCrossOrgConversation {
        account: labs(),
        conversation: papers(),
    };
    assert_eq!(take(&mut live), [open]);
}

#[test]
fn the_scope_toggle_runs_the_search_again_and_return_keeps_the_scope() {
    let mut app = demo_daily_driver_app_state();
    app.accounts[0].set_active_view(Some(ActiveView::Search {
        query: QUERY.to_owned(),
    }));
    let mut live = Live::new(app);
    // Rune's element list has no pressed state; the fill says the same to the eye.
    let checked = |live: &Live| {
        let all = live.rt.elements();
        let toggle = all.iter().find(|e| e.path.ends_with("search-all-orgs"));
        toggle.map(|e| e.fill == crate::theme::dark().accent.alpha(0.2))
    };
    assert_eq!(checked(&live), Some(false));
    live.rt.click("search-all-orgs");
    assert_eq!(
        apply(&mut live),
        [UiAction::SearchAllOrganizations(QUERY.to_owned())]
    );
    assert_eq!(live.rt.state.active_view, Some(all_orgs()));
    assert_eq!(checked(&live), Some(true));
    assert_eq!(live.rt.state.search.text, QUERY);

    // New text in the field is searched for in the same scope.
    live.rt.click("search-input");
    live.rt.state.search.replace_text("budget");
    press(&mut live, Key::Enter);
    assert_eq!(
        apply(&mut live),
        [UiAction::SearchAllOrganizations("budget".to_owned())]
    );
    // The toggle takes text that was typed but not searched for yet.
    live.rt.state.search.replace_text("travel");
    live.rt.click("search-all-orgs");
    assert_eq!(apply(&mut live), [UiAction::Search("travel".to_owned())]);
    assert_eq!(checked(&live), Some(false));

    // Escape leaves either search.
    live.rt.click("search-all-orgs");
    apply(&mut live);
    press(&mut live, Key::Escape);
    assert_eq!(apply(&mut live), [UiAction::ClearSearch]);
    assert_eq!(live.rt.state.active_view, Some(ActiveView::Unread));
    assert!(live.rt.state.search.text.is_empty());
    assert_eq!(checked(&live), None, "no search, no scope");
}

#[test]
fn one_organization_has_no_scope_toggle() {
    let mut app = demo_daily_driver_app_state();
    app.accounts[0].set_active_view(Some(ActiveView::Search {
        query: QUERY.to_owned(),
    }));
    assert!(Live::new(app.clone()).rt.find("search-all-orgs").is_some());
    app.accounts.truncate(1);
    let mut live = Live::new(app);
    assert!(live.rt.find("search-all-orgs").is_none());
    assert!(live.rt.find("search-scope").is_none());
    live.rt.click("search-input");
    press(&mut live, Key::Enter);
    assert_eq!(take(&mut live), [UiAction::Search(QUERY.to_owned())]);
}

#[test]
fn removing_an_organization_takes_its_rows_off_the_screen() {
    let mut live = Live::new(searched());
    // Even if a result were left in the model, a row needs its Account.
    live.app.accounts.retain(|a| a.id != labs());
    live.sync();
    let rows = &live.rt.state.conversation.messages;
    assert!(!rows.is_empty() && rows.iter().all(|m| !m.is_foreign()));
}

/// The only things to press in another Organization's row open something: its Conversation, a link,
/// a file, or a spoiler.
#[test]
fn rows_of_another_organization_have_no_control_that_changes_a_message() {
    let mut live = Live::new(searched());
    let all = row_elements(&mut live, |_| true);
    let (foreign, own): (Vec<_>, Vec<_>) = all.into_iter().partition(|(p, _)| {
        p.split('/')
            .next()
            .is_some_and(|row| row.ends_with("@labs"))
    });
    for control in ["star", "react", "edit", "delete", "add-option", "add-task"] {
        let has = |rows: &[(String, String)]| {
            rows.iter()
                .any(|(p, _)| p.split('/').any(|key| key == control))
        };
        assert!(has(&own), "{control} on a row of the active Organization");
        assert!(!has(&foreign), "{control}");
    }
    // What stays only shows its state.
    for (part, own_role, foreign_role) in [("m106", "button", "img"), ("m104", "button", "group")] {
        let suffix = if part == "m106" { "/rx-0" } else { "/option-0" };
        let role = |rows: &[(String, String)], row: &str| {
            rows.iter()
                .find(|(p, _)| p.starts_with(&format!("{row}/")) && p.ends_with(suffix))
                .map(|(_, role)| role.clone())
        };
        assert_eq!(role(&own, part).as_deref(), Some(own_role), "{part}");
        let row = format!("{part}@labs");
        assert_eq!(role(&foreign, &row).as_deref(), Some(foreign_role), "{row}");
    }
    let task = |rows: &[(String, String)]| rows.iter().any(|(p, _)| p.ends_with("/task-0"));
    assert!(task(&own) && task(&foreign));
    let fields = foreign.iter().filter(|(_, role)| role == "textbox");
    assert_eq!(fields.count(), 0);
}

#[test]
fn pressing_another_organizations_poll_task_or_reaction_does_nothing() {
    for (id, key) in [(106, "reactions/rx-0"), (105, "task-1"), (104, "option-1")] {
        let mut app = only("labs");
        app.accounts[0]
            .all_org_hits
            .retain(|h| h.message.id == MessageId(id));
        let mut live = Live::new(app);
        assert!(live.rt.find(key).is_some(), "{key}");
        tap(&mut live.rt, key);
        assert_eq!(take(&mut live), [], "{key}");

        // The same press on the active Organization's message does act.
        let mut app = only("demo");
        app.accounts[0]
            .all_org_hits
            .retain(|h| h.message.id == MessageId(id));
        let mut live = Live::new(app);
        tap(&mut live.rt, key);
        assert_eq!(take(&mut live).len(), 1, "{key}");
    }
}

#[test]
fn a_delete_question_and_an_edit_box_belong_to_the_active_organizations_message() {
    let id = MessageId(105);
    let mut live = Live::new(searched());
    live.rt.state.confirm_delete = Some(id);
    live.sync();
    assert_eq!(live.rt.state.confirm_delete, Some(id));
    let confirms = row_elements(&mut live, |p| p.ends_with("/confirm"));
    assert!(!confirms.is_empty() && confirms.iter().all(|(p, _)| p.starts_with("m105/")));

    // With only the other Organization's message 105 left, there is nothing to ask about.
    live.app = only("labs");
    live.sync();
    assert_eq!(live.rt.state.confirm_delete, None);

    let mut live = Live::new(searched());
    live.app.accounts[0].editing = Some(zmodel::EditMessageState {
        message_id: id,
        loading: true,
        loaded: false,
        saving: false,
        content: zmodel::DraftText(String::new()),
        error: None,
    });
    live.sync();
    let boxes = row_elements(&mut live, |p| p.ends_with("/edit-loading"));
    assert!(!boxes.is_empty() && boxes.iter().all(|(p, _)| p.starts_with("m105/")));
}

/// Message 104 of both Organizations is unread and in the list, the active one's first. Seeing only
/// the other one must not mark the active Organization's message read.
#[test]
fn seeing_another_organizations_message_marks_nothing_read() {
    let mut app = searched();
    for acct in &mut app.accounts {
        acct.unread
            .add_channel_message(MessageId(104), ChannelId(4), "papers");
    }
    app.accounts[0]
        .all_org_hits
        .retain(|h| h.message.id == MessageId(104));
    let mut view = PiluzViewState::from_app_state(&app);
    let rows = &view.conversation.messages;
    assert!(view.auto_mark_read && rows.iter().all(|m| m.unread));
    assert!(!rows[0].is_foreign() && rows[1].is_foreign());
    // Row 0 of the list is "Load older".
    for (row, seen) in [(2, vec![]), (1, vec![MessageId(104)])] {
        view.record_visible_rows(VisibleRows {
            overlapping: row..row + 1,
            fully_visible: row..row + 1,
        });
        assert_eq!(view.drain_seen_messages(), seen, "row {row}");
    }
}

#[test]
fn a_spoiler_opens_in_one_organizations_message_only() {
    let mut app = searched();
    app.accounts[0]
        .all_org_hits
        .retain(|h| h.message.id == MessageId(103));
    let mut live = Live::new(app);
    let key = (MessageId(103), 0);
    let mut spoilers = Vec::new();
    scroll_through(&mut live, |rt| {
        for e in rt.elements() {
            let row = e.path.split("message-rows/").nth(1);
            let owner = row.and_then(|p| p.split('/').next());
            if let Some(owner) = owner
                && e.expanded == Some(false)
                && !e.path.contains("/message-menu-")
                && !spoilers.contains(&(owner.to_owned(), e.path.clone()))
            {
                spoilers.push((owner.to_owned(), e.path.clone()));
            }
        }
    });
    let path = |owner: &str| {
        let found = spoilers.iter().find(|(o, _)| o == owner);
        found.map(|(_, p)| p.clone()).unwrap_or_default()
    };
    let (own, foreign) = (path("m103"), path("m103@labs"));
    assert!(!own.is_empty() && !foreign.is_empty(), "{spoilers:?}");
    // The list is scrolled to the top, where the active Organization's older message is.
    tap(&mut live.rt, &own);
    assert!(live.rt.state.open_spoilers.contains(&key));
    assert!(live.rt.state.open_foreign_spoilers.is_empty());

    let mut app = only("labs");
    app.accounts[0]
        .all_org_hits
        .retain(|h| h.message.id == MessageId(103));
    let mut live = Live::new(app);
    scroll_through(&mut live, |_| {});
    tap(&mut live.rt, &foreign);
    assert!(live.rt.state.open_spoilers.is_empty());
    assert_eq!(live.rt.state.open_foreign_spoilers.len(), 1);
}

/// Every Organization decides which URLs may load, so a row never asks for an image on another's
/// behalf, nor shows one that the active Organization has loaded from the same URL.
#[test]
fn images_of_another_organization_neither_load_nor_show() {
    let wanted = |account: &str| {
        let live = Live::new(only(account));
        live.rt.state.referenced_media_urls()
    };
    assert!(wanted("demo").iter().any(|u| u == THUMBNAIL));
    assert_eq!(wanted("labs"), [] as [String; 0]);

    // Both rows name the same URL, and the active Organization's keeps the image in memory.
    let mut app = searched();
    app.accounts[0]
        .all_org_hits
        .retain(|h| h.message.id == MessageId(103));
    let mut live = Live::new(app);
    let pixels = Pixels::from_rgba(1, 1, vec![0; 4]);
    live.rt.state.insert_media(THUMBNAIL.to_owned(), pixels, 4);
    live.sync();
    let drawn = row_elements(&mut live, |p| p.ends_with("/pixels"));
    assert!(!drawn.is_empty());
    assert!(
        drawn.iter().all(|(p, _)| p.starts_with("m103/")),
        "{drawn:?}"
    );
}

/// The same for images inside a line of text and custom emoji in reactions, when both Accounts are
/// on one server and so name the same URLs.
#[test]
fn inline_images_and_emoji_of_another_organization_show_as_text() {
    let mut app = searched();
    app.accounts[0]
        .all_org_hits
        .retain(|h| [MessageId(103), MessageId(106)].contains(&h.message.id));
    let realm = app.accounts[0].realm_url.clone();
    app.accounts[1].realm_url = realm;
    for acct in &mut app.accounts {
        acct.custom_emoji = vec![CustomEmoji {
            id: "2".to_owned(),
            name: "shipit".to_owned(),
            source_url: "/user_avatars/2/emoji/images/2.png".to_owned(),
            deactivated: false,
        }];
    }
    let mut live = Live::new(app);
    let urls = live.rt.state.referenced_media_urls();
    assert!(urls.iter().any(|u| u.ends_with("/2.png")), "{urls:?}");
    for url in urls {
        let pixels = Pixels::from_rgba(1, 1, vec![0; 4]);
        live.rt.state.insert_media(url, pixels, 4);
    }
    live.sync();
    let drawn = row_elements(&mut live, |p| p.ends_with("/emoji-img"));
    assert!(!drawn.is_empty());
    assert!(
        drawn.iter().all(|(p, _)| p.starts_with("m106/")),
        "{drawn:?}"
    );

    // Brackets stand around the name of an image that is not drawn.
    let mut texts = std::collections::BTreeMap::new();
    scroll_through(&mut live, |rt| {
        for e in rt.elements() {
            let row = e.path.split("message-rows/").nth(1);
            let row = row.and_then(|p| p.split('/').next());
            if let (Some(row), Some(text)) = (row, &e.text)
                && text.contains("diagram")
            {
                texts.insert(row.to_owned(), text.contains("[diagram]"));
            }
        }
    });
    let expected = [("m103".to_owned(), false), ("m103@labs".to_owned(), true)];
    assert_eq!(texts, expected.into());
}

/// One message of each Organization with `blocks` as its body, the other Organization's last.
fn with_body(blocks: &[Block]) -> AppState {
    let mut app = searched();
    let hits = &mut app.accounts[0].all_org_hits;
    hits.retain(|h| h.message.id == MessageId(105));
    for hit in hits {
        hit.message.widget = None;
        hit.message.body = std::sync::Arc::new(RenderDoc {
            blocks: blocks.to_vec(),
        });
    }
    app
}

fn image(src: &str, alt: &str, placeholder: bool) -> Block {
    Block::Image {
        src: src.to_owned(),
        href: None,
        alt: alt.to_owned(),
        dimensions: None,
        placeholder,
    }
}

/// The size of an image comes from a file that only the active Organization loaded, so it says
/// nothing about the same URL in another's row.
#[test]
fn image_sizes_do_not_reach_the_rows_of_another_organization() {
    let mut live = Live::new(with_body(&[image(THUMBNAIL, "", false)]));
    let height = |live: &Live, row: &str| {
        let path = format!("/{row}/body/b0");
        let elements = live.rt.elements();
        let found = elements.iter().find(|e| e.path.ends_with(&path));
        found.map(|e| e.rect[3])
    };
    live.rt
        .update(|s, _tx| s.note_media_dimensions(THUMBNAIL, (300, 320)));
    frames(&mut live.rt, 60);
    assert_eq!(height(&live, "m105"), Some(320.0));
    assert_eq!(height(&live, "m105@labs"), Some(180.0));

    // With only the other Organization's row on screen there is nothing to draw again.
    let mut app = with_body(&[image(THUMBNAIL, "", false)]);
    app.accounts[0]
        .all_org_hits
        .retain(|h| h.account_id == labs());
    let mut view = PiluzViewState::from_app_state(&app);
    let version = view.messages_version;
    view.note_media_dimensions(THUMBNAIL, (300, 320));
    assert_eq!(view.messages_version, version);
}

/// Nothing loads the images of another Organization, so none of them is "loading", not even one
/// whose thumbnail the server had not made yet.
#[test]
fn an_image_of_another_organization_says_it_opens_in_the_browser() {
    const FOREIGN: &str = "Image (open in browser)";
    const LOADING: &str = "Loading image...";
    let src = "https://labs.zune.test/user_uploads/2/a.png";
    let live = Live::new(with_body(&[
        image(src, "", true),
        image(src, "", false),
        image(src, "photo.jpg", true),
    ]));
    for (row, plain) in [("m105@labs", FOREIGN), ("m105", LOADING)] {
        for block in ["b0", "b1"] {
            let caption = live.text(&format!("{row}/body/{block}/caption"));
            assert_eq!(caption.as_deref(), Some(plain), "{row} {block}");
        }
    }
    let text = |path: &str| live.text(&format!("m105@labs/body/b2/text/{path}"));
    assert_eq!(text("caption").as_deref(), Some("photo.jpg"));
    assert_eq!(text("reason").as_deref(), Some(FOREIGN));
    assert_clean("foreign images", live.rt.state.clone());
}

/// `app` resolves a relative URL against the active Organization, which is not where it came from.
#[test]
fn a_link_of_another_organization_opens_only_with_its_own_host() {
    let blocks = |url: &str| {
        let url = url.to_owned();
        [
            image(&url, "", false),
            Block::Video {
                src: url.clone(),
                href: None,
            },
            Block::Audio {
                src: url.clone(),
                original_url: None,
            },
            Block::LinkEmbed {
                href: url.clone(),
                title: "Preview".to_owned(),
                description: String::new(),
                image_url: None,
            },
            Block::Paragraph(vec![Inline::Link {
                href: url.clone(),
                content: vec![Inline::Text("a link as wide as its line".repeat(4))],
                title: None,
            }]),
            Block::Paragraph(vec![
                Inline::Link {
                    href: url.clone(),
                    content: vec![Inline::Text("a link as wide as its line".repeat(4))],
                    title: None,
                },
                Inline::MathInline {
                    tex: "x^2".to_owned(),
                },
            ]),
        ]
    };
    for (url, foreign_opens) in [
        ("/user_uploads/2/a.png", false),
        ("user_uploads/2/a.png", false),
        ("//labs.zune.test/a.png", false),
        ("https:a.png", false),
        ("javascript:alert(1)", false),
        ("é", false),
        ("https://labs.zune.test/a.png", true),
        ("HTTP://labs.zune.test/a.png", true),
    ] {
        for (i, block) in blocks(url).into_iter().enumerate() {
            for (account, opens) in [("labs", foreign_opens), ("demo", true)] {
                let mut app = with_body(std::slice::from_ref(&block));
                let hits = &mut app.accounts[0].all_org_hits;
                hits.retain(|h| h.account_id.as_str() == account);
                let mut live = Live::new(app);
                tap(&mut live.rt, "body/b0");
                let expected: &[&str] = if opens { &[url] } else { &[] };
                let queued = &crate::intent::test_support::open_urls(&live.rt.state);
                assert_eq!(queued, expected, "{account} block {i} {url:?}");
            }
        }
    }
}

#[test]
fn the_badge_of_a_read_only_row_says_where_to_reply() {
    let live = Live::new(searched());
    let help = |row: &str| {
        let suffix = format!("{row}/conversation-badge/open");
        let all = live.rt.elements();
        let badge = all.iter().find(|e| e.path.ends_with(&suffix));
        badge.unwrap_or_else(|| panic!("no {suffix}")).help.clone()
    };
    assert_eq!(
        help("m107@labs").as_deref(),
        Some("Open in Zune Labs to reply or react")
    );
    assert_eq!(help("m107"), None, "this one has its buttons");
}

/// The first part of a label, up to the Conversation, for the rows of message `id`.
fn organizations(live: &Live, id: u64) -> Vec<&str> {
    let rows = live.rt.state.conversation.messages.iter();
    rows.filter(|m| m.id == MessageId(id))
        .filter_map(|m| m.conversation_label.split(" · ").next())
        .collect()
}

#[test]
fn two_accounts_on_one_server_are_told_apart_by_their_user() {
    let mut app = searched();
    let (url, name) = (app.accounts[0].realm_url.clone(), "Piluz Demo".to_owned());
    app.accounts[1].realm_url = url;
    app.accounts[1].realm_name = name;
    let me = UserId(10);
    for (acct, name) in app.accounts.iter_mut().zip(["Ada Lovelace", "Ada at work"]) {
        if let Some(user) = acct.users.get_mut(&me) {
            user.full_name = name.to_owned();
        }
    }
    let mut live = Live::new(app);
    assert_eq!(
        organizations(&live, 107),
        ["Piluz Demo (Ada Lovelace)", "Piluz Demo (Ada at work)"]
    );
    assert_clean("two users of one server", live.rt.state.clone());
    // The label can hold a person's name, which the log leaves out.
    assert!(!format!("{:?}", live.rt.state.conversation).contains("Ada at work"));

    // One of the two is enough: before the server sent a name, only the URLs are equal.
    live.app.accounts[1].realm_name = "Other".to_owned();
    live.sync();
    assert_eq!(
        organizations(&live, 107),
        ["Piluz Demo (Ada Lovelace)", "Other (Ada at work)"]
    );
    live.app.accounts[1].realm_name = "Piluz Demo".to_owned();
    live.app.accounts[1].realm_url = "https://labs.zune.test/".to_owned();
    // A user that is not known yet has no name to show.
    live.app.accounts[1].users.clear();
    live.sync();
    assert_eq!(
        organizations(&live, 107),
        ["Piluz Demo (Ada Lovelace)", "Piluz Demo"]
    );
}

#[test]
fn renaming_an_organization_renames_its_rows() {
    let mut live = Live::new(searched());
    assert_eq!(organizations(&live, 107), ["Piluz Demo", "Zune Labs"]);
    let version = live.rt.state.messages_version;
    live.app.accounts[1].realm_name = "Zune Research".to_owned();
    live.sync();
    assert_eq!(organizations(&live, 107), ["Piluz Demo", "Zune Research"]);
    assert_ne!(live.rt.state.messages_version, version);
    assert_eq!(
        live.text("m107@labs/conversation-badge/open/organization")
            .as_deref(),
        Some("Zune Research")
    );
}

/// The Account and ID of the selected row.
fn selected(live: &Live) -> Option<(&str, u64)> {
    let state = &live.rt.state;
    let row = state
        .conversation
        .messages
        .get(state.selected_message_index?)?;
    let origin = row.origin.as_ref()?;
    Some((origin.account.as_str(), row.id.0))
}

#[test]
fn the_selection_stays_on_its_message_when_the_results_change() {
    let mut live = Live::new(searched());
    for _ in 0..3 {
        press(&mut live, Key::Text("k".to_owned()));
    }
    assert_eq!(selected(&live), Some(("labs", 106)));
    let index = live.rt.state.selected_message_index;

    // An older row goes away, and a newer one arrives. Results are newest first in the model.
    let hits = &mut live.app.accounts[0].all_org_hits;
    hits.pop();
    let mut newer = hits[0].clone();
    newer.message.id = MessageId(108);
    newer.message.timestamp += 5;
    hits.insert(0, newer);
    live.sync();
    assert_eq!(selected(&live), Some(("labs", 106)));
    assert_eq!(live.rt.state.selected_message_index, index.map(|i| i - 1));

    // The active Organization's message 106 is another message.
    live.app.accounts[0]
        .all_org_hits
        .retain(|h| (h.account_id.as_str(), h.message.id) != ("labs", MessageId(106)));
    live.sync();
    assert_eq!(live.rt.state.selected_message_index, None);
    press(&mut live, Key::Text("r".to_owned()));
    assert_eq!(take(&mut live), [], "`r` opens nothing");
}

#[test]
fn the_selection_in_other_views_follows_its_message_and_stays_near_a_removed_one() {
    let mut app = demo_daily_driver_app_state();
    let acct = &mut app.accounts[0];
    acct.set_active_view(Some(ActiveView::CombinedFeed));
    acct.feed_messages = acct
        .messages
        .iter()
        .cloned()
        .map(|mut m| {
            if let ConversationKey::ChannelTopic { channel_id, .. } = &m.conversation {
                m.conversation =
                    ConversationKey::channel_topic(*channel_id, format!("topic {}", m.id.0));
            }
            m
        })
        .collect();
    let len = acct.feed_messages.len();
    let mut live = Live::new(app);
    press(&mut live, Key::Text("k".to_owned()));
    assert_eq!(live.rt.state.selected_message_index, Some(len - 1));
    live.change(|a| {
        a.feed_messages.remove(0);
    });
    assert_eq!(live.rt.state.selected_message_index, Some(len - 2));
    live.change(|a| {
        a.feed_messages.pop();
    });
    assert_eq!(live.rt.state.selected_message_index, Some(len - 3));
}

/// [`searched`] for `query`, with no results when `empty`.
pub(crate) fn searched_for(query: &str, empty: bool) -> AppState {
    let mut app = searched();
    let acct = &mut app.accounts[0];
    acct.set_active_view(Some(ActiveView::AllOrganizationsSearch {
        query: query.to_owned(),
    }));
    if empty {
        acct.all_org_hits.clear();
    }
    app
}

const IGNORED: &str = "Filters with an email address are ignored in saved messages.";
const NEEDS_SERVER: &str =
    "Saved messages cannot be searched by email address. Use a name instead.";
const NO_MATCH: &str = "No messages match this search.";

/// The line about filters, and the text of the empty pane.
fn notes(app: AppState) -> (Option<String>, Option<String>) {
    let live = Live::new(app);
    (
        live.text("search-filters-ignored/text"),
        live.text("feed-empty/body"),
    )
}

#[test]
fn a_local_search_says_when_it_ignores_a_filter() {
    let some = |s: &str| Some(s.to_owned());
    for (query, empty, expected) in [
        ("offsite", false, (None, None)),
        (
            "channel:general -topic:x sender:nobody offsite",
            false,
            (None, None),
        ),
        ("sender:x@y.test offsite", false, (some(IGNORED), None)),
        ("offsite", true, (None, some(NO_MATCH))),
        ("-dm:x@y.test zebra", true, (some(IGNORED), some(NO_MATCH))),
        (
            "from:x@y.test is:starred",
            true,
            (some(IGNORED), some(NO_MATCH)),
        ),
        ("is:starred", true, (None, some(NO_MATCH))),
        ("channel:plans", true, (None, some(NO_MATCH))),
        ("sender:x@y.test", true, (None, some(NEEDS_SERVER))),
        ("is:bogus", true, (None, some(NO_MATCH))),
    ] {
        assert_eq!(notes(searched_for(query, empty)), expected, "{query:?}");
        // The same query in one Organization.
        for local in [true, false] {
            let mut app = searched_for(query, true);
            let acct = &mut app.accounts[0];
            acct.set_active_view(Some(ActiveView::Search {
                query: query.to_owned(),
            }));
            acct.search_is_local = local;
            if !empty {
                acct.feed_messages = acct.messages.iter().cloned().collect();
            }
            let on_server = (None, empty.then(|| NO_MATCH.to_owned()));
            let expected = if local { expected.clone() } else { on_server };
            assert_eq!(notes(app), expected, "{query:?}, local: {local}");
        }
    }

    // Another view has nothing to do with the last search.
    let mut live = Live::new(searched_for("sender:x@y.test", true));
    assert!(live.rt.state.search_ignored_operators && live.rt.state.search_needs_server);
    live.change(|a| a.set_active_view(Some(ActiveView::Starred)));
    assert!(!live.rt.state.search_ignored_operators && !live.rt.state.search_needs_server);
}

#[test]
fn organizations_that_could_not_be_searched_are_named() {
    let mut live = Live::new(searched());
    assert!(live.rt.find("search-skipped").is_none());
    live.change(|a| a.all_org_skipped = vec![AccountId("gone".to_owned()), labs()]);
    assert_eq!(
        live.text("search-skipped/text").as_deref(),
        Some("Could not search: Zune Labs")
    );
    assert!(!format!("{:?}", live.rt.state).contains("all_org_skipped: [\""));

    // Named as its rows would be.
    let url = live.app.accounts[0].realm_url.clone();
    live.app.accounts[1].realm_url = url;
    live.sync();
    assert_eq!(
        live.text("search-skipped/text").as_deref(),
        Some("Could not search: Zune Labs (Ada Lovelace)")
    );
    live.change(|a| a.set_active_view(Some(ActiveView::Starred)));
    assert!(live.rt.find("search-skipped").is_none());
}

/// [`searched`] with what the servers of "demo" and "labs" have said.
fn answered(servers: [ServerSearch; 2]) -> AppState {
    let mut app = searched();
    let ids: Vec<_> = app.accounts.iter().map(|a| a.id.clone()).collect();
    app.accounts[0].all_org_servers = ids.into_iter().zip(servers).collect();
    app
}

/// A badge is for an exception. Servers that answered, or are about to, are none.
#[test]
fn only_organizations_with_cached_results_alone_are_called_out() {
    use ServerSearch::{Done, Failed, Offline, Waiting};
    const ALL: &str = "All organizations (saved messages)";
    const LABS: &str = "Saved messages only: Zune Labs";
    const DEMO: &str = "Saved messages only: Piluz Demo";
    for (servers, expected) in [
        ([Done, Done], None),
        ([Waiting, Waiting], None),
        ([Done, Waiting], None),
        ([Done, Offline], Some(LABS)),
        ([Waiting, Failed], Some(LABS)),
        ([Failed, Done], Some(DEMO)),
        ([Offline, Failed], Some(ALL)),
        ([Offline, Offline], Some(ALL)),
    ] {
        let mut live = Live::new(answered(servers));
        let badge = live.text("search-local/text");
        assert_eq!(badge.as_deref(), expected, "{servers:?}");
        assert!(!format!("{:?}", live.rt.state).contains("Zune Labs\"]"));
        // An operator that a cache left out matters only where the cache is all there is.
        live.change(|a| {
            a.set_active_view(Some(ActiveView::AllOrganizationsSearch {
                query: "sender:x@y.test offsite".to_owned(),
            }));
        });
        let ignored = live.text("search-filters-ignored/text");
        assert_eq!(ignored.is_some(), expected.is_some(), "{servers:?}");
        // Another view has nothing to say about it.
        live.change(|a| a.set_active_view(Some(ActiveView::Starred)));
        assert!(live.rt.find("search-local").is_none(), "{servers:?}");
    }
}

/// A cache that cannot be read is no loss when the server answered, and the other way round.
#[test]
fn an_organization_is_missing_only_without_its_server_and_its_cache() {
    use ServerSearch::{Done, Failed, Offline, Waiting};
    for (server, missing) in [
        (Done, false),
        (Waiting, false),
        (Offline, true),
        (Failed, true),
    ] {
        let mut app = answered([Done, server]);
        app.accounts[0].all_org_skipped = vec![labs()];
        let live = Live::new(app);
        let expected = missing.then_some("Could not search: Zune Labs");
        let note = live.text("search-skipped/text");
        assert_eq!(note.as_deref(), expected, "{server:?}");
        assert!(live.rt.find("search-local").is_none(), "{server:?}");

        // Its cache has nothing to go by either when only the server knows the address.
        let mut app = answered([Done, server]);
        app.accounts[0].set_active_view(Some(ActiveView::AllOrganizationsSearch {
            query: "sender:x@y.test".to_owned(),
        }));
        let live = Live::new(app);
        let note = live.text("search-skipped/text");
        assert_eq!(note.as_deref(), expected, "{server:?}");
    }
}

/// A search with every note over its results, and one that only a server could answer.
pub(crate) fn noted_views() -> [PiluzViewState; 2] {
    [
        ("sender:x@y.test offsite", false),
        ("sender:x@y.test", true),
    ]
    .map(|(query, empty)| {
        let mut app = searched_for(query, empty);
        app.accounts[0].all_org_skipped = vec![labs()];
        PiluzViewState::from_app_state(&app)
    })
}

#[test]
fn a_row_belongs_to_the_active_account_by_id() {
    // Rows of the Account that signed in are its own even when another uses the same user ID.
    let view = searched_view();
    assert!(view.conversation.messages.iter().all(|m| {
        m.origin
            .as_ref()
            .is_some_and(|o| o.user == Some(UserId(10)) && o.foreign == (o.account == labs()))
    }));
}

#[test]
fn results_pass_the_audit_in_every_translated_locale() {
    assert_clean("all-Organizations search en", searched_view());
    for locale in TRANSLATED {
        let view = in_locale(searched_view(), locale);
        assert_clean(&format!("all-Organizations search {locale}"), view);
    }
}

#[test]
fn notes_and_foreign_images_pass_the_audit_in_every_translated_locale() {
    let images = with_body(&[image(THUMBNAIL, "", true), image(THUMBNAIL, "photo", false)]);
    let [noted, no_words] = noted_views();
    for view in [noted, no_words, PiluzViewState::from_app_state(&images)] {
        for locale in ["en"].iter().chain(&TRANSLATED) {
            assert_clean(&format!("notes {locale}"), in_locale(view.clone(), locale));
        }
    }
}

#[test]
fn an_empty_and_a_running_search_pass_the_audit() {
    let mut app = searched();
    app.accounts[0].all_org_hits.clear();
    assert_clean("no results", PiluzViewState::from_app_state(&app));
    app.accounts[0].feed_loading = true;
    assert_clean("searching", PiluzViewState::from_app_state(&app));
}
