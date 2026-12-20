//! The window layout: Organization rail, sidebar, Conversation pane, and status bar.

use rune::{Align, Cx, El, TextStyle, col, el, row, text};

use crate::ZuneViewState;
use crate::state::{ChannelRow, DmRow, OrgRailItem};
use crate::theme::{self, HEADER_HEIGHT, Palette, RAIL_WIDTH, SIDEBAR_WIDTH, STATUS_HEIGHT};

const TITLE: TextStyle = TextStyle::new(15.0, 600.0);
const HEADING: TextStyle = TextStyle::new(14.0, 600.0);
const BODY: TextStyle = TextStyle::new(13.0, 400.0);
const SMALL: TextStyle = TextStyle::new(12.0, 400.0);
const SECTION: TextStyle = TextStyle::new(11.0, 600.0);
const MONOGRAM: TextStyle = TextStyle::new(16.0, 700.0);

/// Root view for the main window.
pub fn view(state: &ZuneViewState, _cx: &mut Cx<ZuneViewState>) -> El {
    let p = theme::dark();
    col()
        .key("window")
        .role("window")
        .label("Zune")
        .w_full()
        .h_full()
        .fill(p.window)
        .child(
            row()
                .key("panes")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(org_rail(&p, state))
                .child(sidebar(&p, state))
                .child(conversation(&p, state)),
        )
        .child(status_bar(&p, state))
}

fn org_rail(p: &Palette, state: &ZuneViewState) -> El {
    let monogram = el()
        .key("monogram")
        .role("img")
        .label("Zune")
        .size(40.0, 40.0)
        .radius(12.0)
        .center()
        .fill(p.accent)
        .child(
            text("Z")
                .key("letter")
                .font(MONOGRAM)
                .color(p.accent_text)
                .a11y_hidden(),
        );
    let tiles = state.organizations.iter().map(|o| org_tile(p, o));
    let add = el()
        .key("add-org")
        .role("button")
        .label("Add Organization")
        .size(40.0, 40.0)
        .radius(12.0)
        .center()
        .border(1.0, p.hairline)
        .child(
            text("+")
                .key("plus")
                .font(TITLE)
                .color(p.text_muted)
                .a11y_hidden(),
        );
    col()
        .key("org-rail")
        .role("navigation")
        .label("Organizations")
        .w(RAIL_WIDTH)
        .h_full()
        .pt(12.0)
        .gap(10.0)
        .items_center()
        .fill(p.rail)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
        .child(monogram)
        .child(el().key("rail-divider").w(24.0).h(1.0).fill(p.hairline))
        .children(tiles)
        .child(add)
}

fn org_tile(p: &Palette, org: &OrgRailItem) -> El {
    el().key(format!("org-{}", org.account_id))
        .role("button")
        .label(org.name.clone())
        .checked(org.active)
        .size(40.0, 40.0)
        .radius(if org.active { 12.0 } else { 20.0 })
        .center()
        .fill(if org.active { p.raised } else { p.sidebar })
        .child(
            text(org.initials.clone())
                .key("initials")
                .font(HEADING)
                .color(p.text)
                .a11y_hidden(),
        )
}

fn section_label(p: &Palette, key: &'static str, label: &'static str) -> El {
    text(label)
        .key(key)
        .font(SECTION)
        .color(p.text_faint)
        .pl(16.0)
        .pt(14.0)
        .pb(4.0)
}

/// Grey bars standing in for rows that load once an Organization is connected.
fn skeleton_rows(p: &Palette, prefix: &'static str, widths: &[f32]) -> Vec<El> {
    widths
        .iter()
        .enumerate()
        .map(|(i, w)| {
            row()
                .key(format!("{prefix}-{i}"))
                .h(28.0)
                .px(16.0)
                .gap(8.0)
                .center_y()
                .a11y_hidden()
                .child(
                    el().key("dot")
                        .size(10.0, 10.0)
                        .radius(3.0)
                        .fill(p.skeleton),
                )
                .child(el().key("bar").w(*w).h(10.0).radius(5.0).fill(p.skeleton))
        })
        .collect()
}

fn unread_badge(p: &Palette, count: usize) -> Option<El> {
    (count > 0).then(|| {
        el().key("unread")
            .h(18.0)
            .px(6.0)
            .radius(9.0)
            .center()
            .fill(p.raised)
            .child(
                text(count.to_string())
                    .key("count")
                    .font(SMALL)
                    .color(p.text_muted),
            )
    })
}

fn channel_row(p: &Palette, ch: &ChannelRow) -> El {
    let name_color = if ch.muted { p.text_faint } else { p.text };
    let topics = ch.topics.iter().enumerate().map(|(i, t)| {
        row()
            .key(format!("topic-{i}"))
            .h(24.0)
            .pl(36.0)
            .pr(12.0)
            .center_y()
            .justify_between()
            .child(
                text(t.name.clone())
                    .key("name")
                    .font(SMALL)
                    .color(if t.muted { p.text_faint } else { p.text_muted }),
            )
            .children(unread_badge(p, if t.muted { 0 } else { t.unread }))
    });
    col()
        .key(format!("channel-{}", ch.id.0))
        .child(
            row()
                .key("header")
                .h(28.0)
                .px(16.0)
                .center_y()
                .justify_between()
                .child(
                    text(format!("# {}", ch.name))
                        .key("name")
                        .font(BODY)
                        .color(name_color),
                )
                .children(unread_badge(p, ch.unread)),
        )
        .children(topics)
}

fn dm_row(p: &Palette, i: usize, dm: &DmRow) -> El {
    row()
        .key(format!("dm-{i}"))
        .h(28.0)
        .px(16.0)
        .center_y()
        .justify_between()
        .child(text(dm.label.clone()).key("name").font(BODY).color(p.text))
        .children(unread_badge(p, dm.unread))
}

fn sidebar(p: &Palette, state: &ZuneViewState) -> El {
    let s = &state.sidebar;
    let org_name = if s.organization_name.is_empty() {
        "No Organization".to_owned()
    } else {
        s.organization_name.clone()
    };
    let header = col()
        .key("sidebar-header")
        .h(HEADER_HEIGHT)
        .px(16.0)
        .gap(2.0)
        .justify_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(text("Zune").key("app-name").font(TITLE).color(p.text))
        .child(
            text(org_name)
                .key("org-name")
                .font(SMALL)
                .color(p.text_muted),
        );

    let channels: Vec<El> = if s.channels.is_empty() {
        skeleton_rows(p, "channel-skeleton", &[120.0, 92.0, 140.0, 76.0, 108.0])
    } else {
        s.channels.iter().map(|c| channel_row(p, c)).collect()
    };
    let dms: Vec<El> = if s.direct_messages.is_empty() {
        skeleton_rows(p, "dm-skeleton", &[100.0, 132.0, 84.0])
    } else {
        s.direct_messages
            .iter()
            .enumerate()
            .map(|(i, d)| dm_row(p, i, d))
            .collect()
    };

    col()
        .key("sidebar")
        .role("navigation")
        .label("Channels and Direct Messages")
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(p.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
        .child(header)
        .child(
            col()
                .key("sidebar-lists")
                .grow(1.0)
                .min_h(0.0)
                .child(section_label(p, "channels-label", "CHANNELS"))
                .children(channels)
                .child(section_label(p, "dms-label", "DIRECT MESSAGES"))
                .children(dms),
        )
}

fn conversation(p: &Palette, state: &ZuneViewState) -> El {
    let conv = &state.conversation;
    let (title, subtitle) = if conv.key.is_some() {
        (
            conv.title.clone(),
            format!("{} messages loaded", conv.messages.len()),
        )
    } else {
        (
            "No Conversation selected".to_owned(),
            "Pick a Channel, Topic, or Direct Message".to_owned(),
        )
    };
    let header = col()
        .key("conversation-header")
        .role("heading")
        .label(title.clone())
        .h(HEADER_HEIGHT)
        .px(20.0)
        .gap(2.0)
        .justify_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(text(title).key("title").font(HEADING).color(p.text))
        .child(
            text(subtitle)
                .key("subtitle")
                .font(SMALL)
                .color(p.text_muted),
        );

    let body = if conv.messages.is_empty() {
        col()
            .key("empty-state")
            .grow(1.0)
            .min_h(0.0)
            .center()
            .gap(8.0)
            .child(text("Nothing here yet").key("title").font(TITLE).color(p.text))
            .child(
                text("Add an Organization to start reading. Zune keeps a local copy, so saved messages stay readable offline.")
                    .key("body")
                    .w(360.0)
                    .wrap()
                    .align(Align::Center)
                    .font(BODY)
                    .color(p.text_muted),
            )
    } else {
        col()
            .key("messages")
            .role("log")
            .label("Messages")
            .grow(1.0)
            .min_h(0.0)
            .px(20.0)
            .py(12.0)
            .gap(12.0)
            .children(conv.messages.iter().map(|m| {
                col()
                    .key(format!("msg-{}", m.id.0))
                    .gap(2.0)
                    .child(
                        text(m.sender.clone())
                            .key("sender")
                            .font(HEADING)
                            .color(p.text),
                    )
                    .child(
                        text(m.body.plain_text())
                            .key("body")
                            .w_full()
                            .wrap()
                            .font(BODY)
                            .color(p.text),
                    )
            }))
    };

    let composer = row()
        .key("composer")
        .role("textbox")
        .label("Message composer, unavailable until an Organization is added")
        .h(40.0)
        .mx(20.0)
        .mb(16.0)
        .px(14.0)
        .center_y()
        .radius(10.0)
        .fill(p.raised)
        .border(1.0, p.hairline)
        .child(
            text("Message…")
                .key("placeholder")
                .font(BODY)
                .color(p.text_faint),
        );

    col()
        .key("conversation")
        .role("main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.content)
        .child(header)
        .child(body)
        .child(composer)
}

fn status_bar(p: &Palette, state: &ZuneViewState) -> El {
    use zmodel::ConnectionState;
    let status = &state.status;
    let dot = match (status.has_accounts, status.connection) {
        (true, ConnectionState::Connected) => p.online,
        (true, ConnectionState::Connecting | ConnectionState::Backoff { .. }) => p.warning,
        _ => p.offline,
    };
    let right = if status.total_unread > 0 {
        format!("{} unread", status.total_unread)
    } else {
        format!("Zune {}", env!("CARGO_PKG_VERSION"))
    };
    row()
        .key("status-bar")
        .role("status")
        .label(status.label())
        .w_full()
        .h(STATUS_HEIGHT)
        .px(12.0)
        .center_y()
        .justify_between()
        .fill(p.rail)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .child(
            row()
                .key("connection")
                .gap(8.0)
                .center_y()
                .child(el().key("dot").size(8.0, 8.0).radius(4.0).fill(dot))
                .child(
                    text(status.label())
                        .key("label")
                        .font(SMALL)
                        .color(p.text_muted)
                        .a11y_hidden(),
                ),
        )
        .child(text(right).key("right").font(SMALL).color(p.text_faint))
}
