//! The Inbox: a list of Direct Messages and people beside the open Direct Message.
//!
//! With at least [`DM_SPLIT_MIN_WIDTH`] beside the sidebar the list and the thread share the pane.
//! With less they take turns, and the thread's header has a way back to the list.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use rune::{
    Align, Color, Direction, Drag, El, GrowthSpec, Key, KeyEvent, Orientation, Phase, Pixels,
    ScrollSpec, Side, SurfaceFit, TextEdit, TextStyle, Tx, col, el, icon, row, text,
};
use rune_i18n::{DateSkeleton, TimeZone};
use zmodel::{
    AccountState, ActiveView, ConversationKey, MessageId, PresenceStatus, UiAction, UserId,
};

use crate::composer::{self, ComposerMode, action_button};
use crate::dm_picker::{self, DmPickerUser};
use crate::fold::SearchQuery;
use crate::i18n::{Tr, t};
use crate::icons::DOTS;
use crate::menu::{focus_step, menu_step, menu_text_item};
use crate::overlay::ActiveOverlay;
use crate::pane_resize::{dm_list_divider, vertical_resize_cursor};
use crate::shortcuts::{self, handle_global_chord};
use crate::state::{
    DM_INBOX_PAGE, DM_INBOX_PEOPLE_CAP, DM_INBOX_PREVIEW, DM_INBOX_RECENT_AVATAR_CAP, DmRow,
    HasViewState, PersonRow, PiluzViewState, SIDEBAR_PEOPLE_CAP, group_initials, initials,
    only_person,
};
use crate::theme::{
    BODY, BODY_STRONG, DM_SPLIT_MIN_WIDTH, HEADER_HEIGHT, HEADING, Palette, SECTION, SMALL, TITLE,
};
use crate::view::{
    badge_count, civil_time, current_unix_secs, empty_state, go_to_conversation, message_list,
    name_for, open_dm, pane_overlays, push_action, sidebar_toggle, single_line_input, unsent_mark,
    with_unread, with_unsent,
};
use crate::virtual_views::toggle_button;

/// Key of the search field over the list.
pub(crate) const DM_INBOX_SEARCH: &str = "dm-inbox-search";

/// Height of a Direct Message or a person in the list.
const LIST_ROW_HEIGHT: f32 = 56.0;
/// Height of the label over the people in the list.
const LIST_HEADING_HEIGHT: f32 = 36.0;
/// Height of the button under the Direct Messages that lists more of them.
const MORE_ROW_HEIGHT: f32 = 40.0;
/// Side of an avatar in the list and in the thread's header.
const LIST_AVATAR: f32 = 36.0;
const HEADER_AVATAR: f32 = 32.0;
/// Outer side of the presence dot on an avatar, its ring included.
const AVATAR_DOT: f32 = 12.0;

/// What `status` is called.
pub(crate) fn presence_label(tr: Tr, status: PresenceStatus) -> &'static str {
    match status {
        PresenceStatus::Online => t!(tr, "presence.online"),
        PresenceStatus::Idle => t!(tr, "presence.idle"),
        PresenceStatus::Offline => t!(tr, "presence.offline"),
    }
}

/// `name`, then the status if it is known: the start of a row's accessible name, as the dot that
/// shows the status is hidden from assistive technology.
pub(crate) fn with_presence(tr: Tr, name: &str, status: Option<PresenceStatus>) -> String {
    match status {
        Some(status) => format!("{name}, {}", presence_label(tr, status)),
        None => name.to_owned(),
    }
}

/// How long ago a message was sent, in a few characters: "now", minutes, hours, days, and weeks up
/// to a month, then its date.
pub(crate) fn format_compact_time(tr: Tr, sent_secs: i64, now_secs: i64, tz: TimeZone) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const WEEK: u64 = 7 * DAY;
    // The server's clock can be ahead of this one.
    let ago = u64::try_from(now_secs.saturating_sub(sent_secs)).unwrap_or(0);
    if ago < MINUTE {
        t!(tr, "time.now").to_owned()
    } else if ago < HOUR {
        t!(tr, "time.minutes", count = ago / MINUTE)
    } else if ago < DAY {
        t!(tr, "time.hours", count = ago / HOUR)
    } else if ago < WEEK {
        t!(tr, "time.days", count = ago / DAY)
    } else if ago < 5 * WEEK {
        t!(tr, "time.weeks", count = ago / WEEK)
    } else {
        let sent_ms = sent_secs.saturating_mul(1000);
        let year = |secs: i64| civil_time(secs.saturating_mul(1000), tz).year;
        let skeleton = if year(sent_secs) == year(now_secs) {
            DateSkeleton::MMMd
        } else {
            DateSkeleton::YMMMd
        };
        tr.date(sent_ms, skeleton, tz)
    }
}

/// The names in `users` that more than one person has.
fn shared_names(users: &[DmPickerUser]) -> HashSet<&str> {
    let mut seen = HashSet::new();
    users
        .iter()
        .map(|u| u.full_name.as_str())
        .filter(|name| !seen.insert(*name))
        .collect()
}

impl PiluzViewState {
    /// Everyone a new Direct Message can go to: active users, plus the current user even if marked
    /// inactive, sorted by name.
    pub(crate) fn project_active_users(
        &mut self,
        acct: &AccountState,
        now_ms: u64,
    ) -> Vec<DmPickerUser> {
        let mut users: Vec<DmPickerUser> = acct
            .users
            .values()
            .filter(|u| u.is_active || acct.user_id == Some(u.id))
            .map(|u| DmPickerUser {
                id: u.id,
                full_name: u.full_name.clone(),
                is_bot: u.is_bot,
                presence: acct.presence_status(u.id, now_ms),
                avatar_url: self.avatar_url(acct, u.id),
            })
            .collect();
        users.sort_by_cached_key(|u| (u.full_name.to_lowercase(), u.id));
        users
    }

    /// [`AccountState::resolve_user_avatar_url`], remembered between syncs.
    pub(crate) fn avatar_url(&mut self, acct: &AccountState, id: UserId) -> Option<String> {
        let sent = acct.users.get(&id)?.avatar_url.as_ref()?;
        // Avatars replaced while Piluz runs leave their old URLs behind.
        if self.avatar_realm != acct.realm_url || self.avatar_urls.len() > 2 * acct.users.len() {
            self.avatar_urls.clear();
            self.avatar_realm.clone_from(&acct.realm_url);
        }
        if let Some(resolved) = self.avatar_urls.get(sent) {
            return resolved.clone();
        }
        let resolved = acct.resolve_user_avatar_url(id);
        self.avatar_urls.insert(sent.clone(), resolved.clone());
        resolved
    }

    /// The sidebar's PEOPLE rows, and how many people there are in all. The person whose Direct
    /// Message is `open` takes the last row when they rank below it.
    pub(crate) fn sidebar_people(
        &self,
        me: Option<UserId>,
        dms: &[DmRow],
        open: Option<&ConversationKey>,
    ) -> (Vec<PersonRow>, usize) {
        let mut people = self.ranked_people(me, dms, |user| (!user.is_bot).then_some(()));
        let total = people.len();
        let open_person = open.and_then(|key| dm_person(key, me));
        if let Some(at) = people.iter().position(|user| Some(user.id) == open_person)
            && at >= SIDEBAR_PEOPLE_CAP
        {
            people.swap(SIDEBAR_PEOPLE_CAP - 1, at);
        }
        people.truncate(SIDEBAR_PEOPLE_CAP);
        (self.person_rows(me, dms, &people, open), total)
    }

    /// The users that `rank` keeps, by its result, then online, idle, and offline, then those
    /// offline with a recent Direct Message in its order, then by name.
    fn ranked_people<R: Ord>(
        &self,
        me: Option<UserId>,
        dms: &[DmRow],
        rank: impl Fn(&DmPickerUser) -> Option<R>,
    ) -> Vec<&DmPickerUser> {
        let recent: BTreeMap<UserId, usize> = dms
            .iter()
            .enumerate()
            .filter_map(|(i, dm)| Some((dm_person(&dm.key, me)?, i)))
            .collect();
        let mut people: Vec<_> = self
            .active_users
            .iter()
            .enumerate()
            .filter_map(|(by_name, user)| {
                let recent = match user.presence {
                    PresenceStatus::Offline => recent.get(&user.id).copied().unwrap_or(usize::MAX),
                    PresenceStatus::Online | PresenceStatus::Idle => 0,
                };
                Some(((rank(user)?, user.presence, recent, by_name), user))
            })
            .collect();
        people.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        people.into_iter().map(|(_, user)| user).collect()
    }

    fn person_rows(
        &self,
        me: Option<UserId>,
        dms: &[DmRow],
        people: &[&DmPickerUser],
        open: Option<&ConversationKey>,
    ) -> Vec<PersonRow> {
        let shared = shared_names(&self.active_users);
        let tr = self.tr();
        people
            .iter()
            .map(|user| {
                let dm_key = ConversationKey::direct_message([user.id].into_iter().chain(me));
                let dm = dms.iter().find(|dm| dm.key == dm_key);
                let name = if me == Some(user.id) {
                    t!(tr, "people.you_suffix", name = user.full_name)
                } else {
                    user.full_name.clone()
                };
                PersonRow {
                    id: user.id,
                    full_name: name,
                    disambiguator: shared
                        .contains(user.full_name.as_str())
                        .then(|| format!("(#{})", user.id.0)),
                    initials: initials(&user.full_name),
                    avatar_url: user.avatar_url.clone(),
                    presence: user.presence,
                    unread: dm.map_or(0, |dm| dm.unread),
                    has_unsent: dm.is_some_and(|dm| dm.has_unsent),
                    active: open == Some(&dm_key),
                    dm_key,
                }
            })
            .collect()
    }

    /// Finds the people the Inbox lists again, after `dm_inbox_search` or `dm_inbox_unread_only`
    /// changed. [`PiluzViewState::sync_from_app_state`] calls it, too.
    pub fn refresh_dm_inbox(&mut self) {
        let (me, dms) = (self.current_user, &self.sidebar.direct_messages);
        let query = self.dm_inbox_search.text.trim();
        let mut people = if query.is_empty() {
            let recent: HashSet<UserId> =
                dms.iter().filter_map(|dm| dm_person(&dm.key, me)).collect();
            self.ranked_people(me, dms, |user| {
                (!user.is_bot && !recent.contains(&user.id)).then_some(())
            })
        } else {
            let query = SearchQuery::new(query);
            self.ranked_people(me, dms, |user| query.match_name(&user.full_name))
        };
        people.truncate(DM_INBOX_PEOPLE_CAP);
        let people = self.person_rows(me, dms, &people, self.conversation.key.as_ref());
        self.dm_inbox_people = people;
        (self.dm_inbox_matches, self.dm_inbox_has_more) = self.find_dms();
        if let Some(open_menu) = self.dm_menu()
            && !self.dm_inbox_rows().any(|dm| &dm.key == open_menu)
        {
            self.close_overlay();
        }
    }

    /// The Direct Messages the Inbox lists, by index, and whether it leaves out older ones.
    ///
    /// Without a search, the newest `dm_inbox_limit`, and of the older ones those with unread
    /// messages and the open one. A search goes through all of them: first those whose
    /// participants match, best first, then those whose newest message contains it. Equally good
    /// matches stay newest first. Who wrote the newest message does not count, or "you" would find
    /// every answer of the user's own.
    ///
    /// With `dm_inbox_unread_only` on, only those with unread messages and the open one, which
    /// would otherwise leave the list as it is read.
    fn find_dms(&self) -> (Vec<usize>, bool) {
        let text = self.dm_inbox_search.text.trim();
        let archived_only = self.dm_inbox_archived_only;
        let in_bucket = |dm: &DmRow| dm.archived == archived_only;
        let dms = || {
            self.sidebar
                .direct_messages
                .iter()
                .enumerate()
                .filter(|(_, dm)| in_bucket(dm))
        };
        let stays = |dm: &DmRow| dm.unread > 0 || dm.active || dm.has_unsent || dm.pinned;
        if text.is_empty() {
            let limit = if self.dm_inbox_unread_only || archived_only {
                usize::MAX
            } else {
                self.dm_inbox_limit
            };
            let mut listed: Vec<(usize, &DmRow)> = dms()
                .enumerate()
                .filter(|(pos, (_, dm))| {
                    if self.dm_inbox_unread_only {
                        dm.unread > 0 || dm.active || dm.has_unsent
                    } else {
                        *pos < limit || stays(dm)
                    }
                })
                .map(|(_, entry)| entry)
                .collect();
            listed.sort_by_key(|(_, dm)| !dm.pinned);
            let total_in_bucket = dms().count();
            let listed: Vec<usize> = listed.into_iter().map(|(i, _)| i).collect();
            let has_more =
                !self.dm_inbox_unread_only && !archived_only && listed.len() < total_in_bucket;
            return (listed, has_more);
        }
        let query = SearchQuery::new(text);
        // Typos are looked for in names only: a message has enough words to be close to anything.
        let rank = |dm: &DmRow| match query.match_name(&dm.label) {
            Some(name) => Some((false, Some(name))),
            None => {
                let found = dm
                    .preview_snippet
                    .as_deref()
                    .is_some_and(|s| query.contains(s));
                found.then_some((true, None))
            }
        };
        let mut found: Vec<_> = dms()
            .filter(|(_, dm)| !self.dm_inbox_unread_only || stays(dm))
            .filter_map(|(i, dm)| {
                let (in_body, name_match) = rank(dm)?;
                Some(((!dm.pinned, in_body, name_match), i))
            })
            .collect();
        found.sort_unstable();
        (found.into_iter().map(|(_, i)| i).collect(), false)
    }

    /// Lists the next [`DM_INBOX_PAGE`] Direct Messages in the Inbox as well.
    pub(crate) fn list_more_dms(&mut self) {
        self.dm_inbox_limit = self.dm_inbox_limit.saturating_add(DM_INBOX_PAGE);
        self.refresh_dm_inbox();
    }

    /// Collapses the Inbox's Direct Messages back to the top [`DM_INBOX_PREVIEW`].
    pub(crate) fn list_fewer_dms(&mut self) {
        self.dm_inbox_limit = DM_INBOX_PREVIEW;
        self.refresh_dm_inbox();
    }

    /// Whether the Inbox's Direct Messages are expanded past [`DM_INBOX_PREVIEW`] and can be
    /// collapsed back.
    pub(crate) fn dm_inbox_can_collapse(&self) -> bool {
        !self.dm_inbox_unread_only
            && !self.dm_inbox_archived_only
            && self.dm_inbox_search.text.trim().is_empty()
            && self.dm_inbox_limit > DM_INBOX_PREVIEW
            && self
                .sidebar
                .direct_messages
                .iter()
                .filter(|dm| !dm.archived)
                .count()
                > DM_INBOX_PREVIEW
    }

    /// The Direct Messages whose newest message the Inbox shows or searches: those it lists, or all
    /// of them during a search. Empty in every other view. `app` reads the previews of these from
    /// the cache.
    pub fn dm_previews_wanted(&self) -> Vec<&ConversationKey> {
        if !matches!(self.active_view, Some(ActiveView::Inbox { .. })) {
            Vec::new()
        } else if self.dm_inbox_search.text.trim().is_empty() {
            self.dm_inbox_rows().map(|dm| &dm.key).collect()
        } else {
            let all = self.sidebar.direct_messages.iter();
            all.map(|dm| &dm.key).collect()
        }
    }

    /// The Direct Messages the Inbox lists, as [`PiluzViewState::refresh_dm_inbox`] found them.
    pub(crate) fn dm_inbox_rows(&self) -> impl Iterator<Item = &DmRow> {
        self.dm_inbox_matches
            .iter()
            .filter_map(|&i| self.sidebar.direct_messages.get(i))
    }

    /// What row `i` of the Inbox's list holds.
    fn dm_inbox_item(&self, i: usize) -> Option<ListItem<'_>> {
        let dms = self.dm_inbox_matches.len();
        if let Some(&at) = self.dm_inbox_matches.get(i) {
            return self.sidebar.direct_messages.get(at).map(ListItem::Dm);
        }
        let Some(after) = i.checked_sub(dms.max(1)) else {
            return Some(ListItem::NoDms);
        };
        let has_more = self.dm_inbox_has_more;
        let controls = usize::from(has_more);
        if has_more && after == 0 {
            return Some(ListItem::MoreDms);
        }
        if !self.dm_inbox_lists_people() {
            return None;
        }
        match after - controls {
            0 => Some(ListItem::PeopleHeading),
            n => self.dm_inbox_people.get(n - 1).map(ListItem::Person),
        }
    }

    /// How many rows the Inbox's list has.
    fn dm_inbox_item_count(&self) -> usize {
        let people = if self.dm_inbox_lists_people() {
            1 + self.dm_inbox_people.len()
        } else {
            0
        };
        let controls = usize::from(self.dm_inbox_has_more);
        self.dm_inbox_matches.len().max(1) + controls + people
    }

    /// Whether the Inbox lists people under the Direct Messages. Without a search nobody there has
    /// unread messages.
    fn dm_inbox_lists_people(&self) -> bool {
        !self.dm_inbox_people.is_empty()
            && !self.dm_inbox_archived_only
            && !(self.dm_inbox_unread_only && self.dm_inbox_search.text.trim().is_empty())
    }

    /// The open Direct Message as its list row describes it, also when the list does not have it
    /// yet because nobody has written in it.
    pub(crate) fn open_dm(&self) -> Option<DmRow> {
        let key = self.conversation.key.as_ref()?;
        let ConversationKey::DirectMessage(_) = key else {
            return None;
        };
        if let Some(dm) = self
            .sidebar
            .direct_messages
            .iter()
            .find(|dm| dm.key == *key)
        {
            return Some(dm.clone());
        }
        let person = dm_person(key, self.current_user);
        let user = person.and_then(|id| self.active_users.iter().find(|u| u.id == id));
        Some(DmRow {
            key: key.clone(),
            label: self.conversation.title.clone(),
            unread: self.conversation.unread,
            active: true,
            initials: match user {
                Some(user) => initials(&user.full_name),
                None => group_initials(&self.conversation.title),
            },
            avatar_url: user.and_then(|u| u.avatar_url.clone()),
            is_group: person.is_none(),
            presence: user
                .filter(|_| !self.sidebar.presence_disabled)
                .map(|u| u.presence),
            preview_text: None,
            preview_snippet: None,
            last_timestamp: None,
            max_message_id: MessageId(0),
            last_sender_id: None,
            has_unsent: false,
            pinned: false,
            archived: false,
            muted: false,
        })
    }

    /// The avatars the Inbox draws. Empty in every other view.
    pub fn dm_inbox_avatar_urls(&self) -> Vec<String> {
        if !matches!(self.active_view, Some(ActiveView::Inbox { .. })) {
            return Vec::new();
        }
        let people: &[PersonRow] = if self.dm_inbox_lists_people() {
            &self.dm_inbox_people
        } else {
            &[]
        };
        self.open_dm()
            .and_then(|dm| dm.avatar_url)
            .into_iter()
            .chain(
                self.dm_inbox_rows()
                    .take(DM_INBOX_RECENT_AVATAR_CAP)
                    .filter_map(|dm| dm.avatar_url.clone()),
            )
            .chain(people.iter().filter_map(|p| p.avatar_url.clone()))
            .collect()
    }

    /// The avatars on screen: those of the Inbox, and the user's own (shown in the sidebar footer,
    /// OwnStatus dialog, and Settings) when not overridden by a local preset avatar.
    pub fn shown_avatar_urls(&self) -> Vec<String> {
        let mut urls = self.dm_inbox_avatar_urls();
        if let Some(p) = self.profile.as_ref().filter(|p| p.user_id.is_some()) {
            let needs_photo = p.has_custom_picture || self.default_avatar_for(&p.account).is_none();
            if needs_photo && let Some(url) = &p.avatar_url {
                urls.push(url.clone());
            }
        }
        urls
    }

    /// Whether someone this view shows has another status in `app` than when the view was last
    /// synced. Time alone does that, when a client stops reporting.
    pub fn presence_status_changed(&self, app: &zmodel::AppState) -> bool {
        let Some(acct) = app.active() else {
            return false;
        };
        if acct.presence_disabled != self.sidebar.presence_disabled {
            return true;
        }
        if acct.presence_disabled {
            return false;
        }
        let changed =
            |id: UserId, shown: PresenceStatus| acct.presence_status(id, app.now_ms) != shown;
        let dms = self.sidebar.direct_messages.iter().cloned();
        self.sidebar
            .people
            .iter()
            .chain(&self.dm_inbox_people)
            .any(|person| changed(person.id, person.presence))
            || dms.chain(self.open_dm()).any(|dm| {
                dm_person(&dm.key, acct.user_id)
                    .zip(dm.presence)
                    .is_some_and(|(id, shown)| changed(id, shown))
            })
    }

    /// Whether the list and the thread fit side by side, as of the last layout.
    pub(crate) fn dm_inbox_is_split(&self) -> bool {
        let sidebar_shown = self.sidebar_open.unwrap_or(!self.narrow_window);
        is_split(self.main_width_in(self.window_width, sidebar_shown))
    }

    /// What the sidebar leaves of a window `window_width` wide.
    pub(crate) fn main_width_in(&self, window_width: f32, sidebar_shown: bool) -> f32 {
        if sidebar_shown {
            window_width - self.sidebar_width_in(window_width)
        } else {
            window_width
        }
    }

    /// Empties the Inbox's search.
    pub(crate) fn clear_dm_inbox_search(&mut self) {
        self.dm_inbox_search.replace_text(String::new());
        self.refresh_dm_inbox();
    }
}

/// A row of the Inbox's list.
#[derive(Clone, Copy)]
enum ListItem<'a> {
    Dm(&'a DmRow),
    /// Says why there are no Direct Messages.
    NoDms,
    /// Lists older Direct Messages.
    MoreDms,
    PeopleHeading,
    Person(&'a PersonRow),
}

fn is_split(main_width: f32) -> bool {
    main_width >= DM_SPLIT_MIN_WIDTH
}

/// The person that `key` is a Direct Message with, if it is only one.
fn dm_person(key: &ConversationKey, me: Option<UserId>) -> Option<UserId> {
    match key {
        ConversationKey::DirectMessage(users) => only_person(users, me),
        ConversationKey::ChannelTopic { .. } => None,
    }
}

/// A person's name, cut short when it does not fit, and after it the `disambiguator`, which never
/// is. The row that holds it carries the accessible name.
pub(crate) fn person_name(
    p: &Palette,
    name: &str,
    disambiguator: Option<&str>,
    font: TextStyle,
) -> El {
    row()
        .key("full-name")
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .a11y_hidden()
        .child(
            text(name.to_owned())
                .key("name")
                .font(font)
                .color(p.text)
                .dir(Direction::Auto)
                .shrink()
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(disambiguator.map(|id| {
            text(id.to_owned())
                .key("disambiguator")
                .font(font)
                .color(p.text_muted)
                .shrink_by(0.0)
                .a11y_hidden()
        }))
}

/// A dot in the colour of `status`. Offline is a ring, so it differs from the others without the
/// colour, too.
pub(crate) fn presence_dot(p: &Palette, status: PresenceStatus) -> El {
    let dot = el().key("dot").size(8.0, 8.0).radius(4.0).a11y_hidden();
    match status {
        PresenceStatus::Online => dot.fill(p.online),
        PresenceStatus::Idle => dot.fill(p.warning),
        PresenceStatus::Offline => dot.border(1.5, p.offline),
    }
}

/// Which of [`Palette::avatar_bg`] stands for the people in a Direct Message, the same one every time.
fn avatar_seed(key: &ConversationKey, me: Option<UserId>) -> u64 {
    let ConversationKey::DirectMessage(users) = key else {
        return 0;
    };
    if let Some(person) = only_person(users, me) {
        return person.0;
    }
    users
        .iter()
        .filter(|id| Some(**id) != me)
        .fold(0, |seed: u64, id| seed.wrapping_mul(31).wrapping_add(id.0))
}

/// A round avatar: `pixels` once decoded, else `initials` on a colour picked by `seed`. The dot for
/// `presence` sits at its lower end corner, in a ring of `surface`, the colour of what is behind.
/// Hidden from assistive technology: what it stands for is in the accessible name of its row.
pub(crate) fn avatar_circle(
    p: &Palette,
    pixels: Option<&Pixels>,
    initials: &str,
    seed: u64,
    size: f32,
    presence: Option<PresenceStatus>,
    surface: Color,
) -> El {
    avatar_circle_styled(
        p,
        pixels,
        initials,
        seed,
        size,
        BODY_STRONG,
        presence,
        surface,
    )
}

/// [`avatar_circle`] with an explicit [`rune::TextStyle`] for the fallback initials.
#[allow(clippy::too_many_arguments)]
pub(crate) fn avatar_circle_styled(
    p: &Palette,
    pixels: Option<&Pixels>,
    initials: &str,
    seed: u64,
    size: f32,
    initials_font: rune::TextStyle,
    presence: Option<PresenceStatus>,
    surface: Color,
) -> El {
    let radius = size / 2.0;
    let face = match pixels {
        Some(pixels) => el()
            .key("img")
            .size(size, size)
            .radius(radius)
            .pixels_fit(pixels, SurfaceFit::Fill)
            .a11y_hidden(),
        None => {
            let colors = p.avatar_bg.len() as u64;
            let fill = usize::try_from(seed % colors)
                .ok()
                .and_then(|i| p.avatar_bg.get(i))
                .copied()
                .unwrap_or(p.raised);
            el().key("face")
                .size(size, size)
                .radius(radius)
                .center()
                .fill(fill)
                .a11y_hidden()
                .child(
                    text(initials.to_owned())
                        .key("initials")
                        .font(initials_font)
                        .color(p.avatar_text)
                        .a11y_hidden(),
                )
        }
    };
    let dot = presence.map(|status| {
        let at = size - AVATAR_DOT + 1.0;
        el().key("presence")
            .absolute(at, at)
            .size(AVATAR_DOT, AVATAR_DOT)
            .radius(AVATAR_DOT / 2.0)
            .center()
            .fill(surface)
            .a11y_hidden()
            .child(presence_dot(p, status))
    });
    el().key("avatar")
        .size(size, size)
        .shrink_by(0.0)
        .a11y_hidden()
        .child(face)
        .children(dot)
}

/// The unread count of a list row, in the accent colour: on the open row the sidebar's grey badge
/// would not show.
fn unread_pill(p: &Palette, count: usize) -> Option<El> {
    (count > 0).then(|| {
        el().key("unread")
            .a11y_hidden()
            .h(18.0)
            .min_w(18.0)
            .shrink_by(0.0)
            .px(5.0)
            .radius(9.0)
            .center()
            .fill(p.accent)
            .child(
                text(badge_count(count))
                    .key("count")
                    .font(SECTION)
                    .color(p.accent_text)
                    .a11y_hidden(),
            )
    })
}

/// What every row of the list has in common.
fn list_row(p: &Palette, key: String, label: String, active: bool) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .checked(active)
        .w_full()
        .h(LIST_ROW_HEIGHT)
        .shrink_by(0.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .fill(if active { p.raised } else { p.row_content })
        .hover(p.raised)
}

fn dm_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    i: usize,
    dm: &DmRow,
    now_secs: i64,
) -> El {
    let tr = v.tr();
    let time = dm
        .last_timestamp
        .map(|sent| format_compact_time(tr, sent, now_secs, v.timestamp_tz));
    let mut label = with_unsent(
        tr,
        with_unread(tr, &with_presence(tr, &dm.label, dm.presence), dm.unread),
        dm.has_unsent,
    );
    for part in [&dm.preview_text, &time].into_iter().flatten() {
        label.push_str(", ");
        label.push_str(part);
    }
    let pixels = dm.avatar_url.as_ref().and_then(|url| v.media.pixels(url));
    let surface = if dm.active { p.raised } else { p.pane_content };
    let row_key = format!("dm-inbox-row-{i}");
    let menu_key = dm.key.clone();
    let pin_mark = dm.pinned.then(|| {
        text(t!(tr, "dm_inbox.pinned"))
            .key("pinned")
            .font(SMALL)
            .color(p.text_faint)
            .shrink_by(0.0)
            .a11y_hidden()
    });
    let mute_mark = dm.muted.then(|| {
        text(t!(tr, "dm_inbox.muted"))
            .key("muted")
            .font(SMALL)
            .color(p.text_faint)
            .shrink_by(0.0)
            .a11y_hidden()
    });
    let top = row()
        .key("top")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text(dm.label.clone())
                .key("name")
                .font(if dm.unread > 0 { BODY_STRONG } else { BODY })
                .color(if dm.muted { p.text_muted } else { p.text })
                .dir(Direction::Auto)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(pin_mark)
        .children(mute_mark)
        .children(time.map(|time| {
            text(time)
                .key("time")
                .font(SMALL)
                .color(p.text_faint)
                .shrink_by(0.0)
                .a11y_hidden()
        }));
    let bottom = row()
        .key("bottom")
        .w_full()
        .h(18.0)
        .gap(6.0)
        .center_y()
        .child(
            text(dm.preview_text.clone().unwrap_or_default())
                .key("preview")
                .font(SMALL)
                .color(if dm.unread > 0 && !dm.muted {
                    p.text
                } else {
                    p.text_muted
                })
                .dir(Direction::Auto)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(unsent_mark(p, dm.has_unsent))
        .children(unread_pill(p, dm.unread));
    // The row button and the actions button sit side by side in a plain row so assistive
    // technology can reach each one separately (matching channel_list.rs). The button stays
    // visible so Archive and other actions can be found without right-clicking.
    let open = v.dm_menu() == Some(&dm.key);
    let actions_label = t!(tr, "dm_inbox.actions");
    let actions_key = dm.key.clone();
    let actions_secondary_key = dm.key.clone();
    let entry_secondary_key = dm.key.clone();
    let actions = el()
        .key(dm_actions_key(i))
        .role("button")
        .label(name_for(actions_label, &dm.label))
        .help(actions_label)
        .expanded(open)
        .size(24.0, 24.0)
        .shrink_by(0.0)
        .radius(6.0)
        .center()
        .fill(if open { p.hairline } else { Color::TRANSPARENT })
        .hover(p.hairline)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            s.view_state_mut().open_dm_menu(actions_key.clone());
            tx.focus_when_shown(DM_MENU_PIN, tx.focus_visible());
        })
        .on_secondary_press(move |s: &mut S, _press, tx: &mut Tx| {
            s.view_state_mut()
                .open_dm_menu(actions_secondary_key.clone());
            tx.focus_when_shown(DM_MENU_PIN, tx.focus_visible());
        })
        .child(
            icon(&DOTS, 16.0)
                .key("icon")
                .color(if open { p.text } else { p.text_faint })
                .a11y_hidden(),
        );
    let open_row = row()
        .key(row_key)
        .role("button")
        .label(label)
        .checked(dm.active)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .pl(12.0)
        .pr(2.0)
        .gap(10.0)
        .center_y()
        .on_press(open_dm::<S>(dm.key.clone()))
        .on_secondary_press(move |s: &mut S, _press, tx: &mut Tx| {
            s.view_state_mut().open_dm_menu(menu_key.clone());
            tx.focus_when_shown(DM_MENU_PIN, tx.focus_visible());
        })
        .child(avatar_circle(
            p,
            pixels,
            &dm.initials,
            avatar_seed(&dm.key, v.current_user),
            LIST_AVATAR,
            dm.presence,
            surface,
        ))
        .child(
            col()
                .key("text")
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(top)
                .child(bottom),
        );
    row()
        .key(format!("dm-inbox-entry-{i}"))
        .w_full()
        .h(LIST_ROW_HEIGHT)
        .shrink_by(0.0)
        .pr(4.0)
        .center_y()
        .fill(if dm.active { p.raised } else { p.row_content })
        .hover(p.raised)
        .on_secondary_press(move |s: &mut S, _press, tx: &mut Tx| {
            s.view_state_mut().open_dm_menu(entry_secondary_key.clone());
            tx.focus_when_shown(DM_MENU_PIN, tx.focus_visible());
        })
        .child(open_row)
        .child(actions)
}

fn person_row<S: HasViewState>(p: &Palette, v: &PiluzViewState, person: &PersonRow) -> El {
    let tr = v.tr();
    let presence = (!v.sidebar.presence_disabled).then_some(person.presence);
    let label = with_unread(
        tr,
        &with_presence(tr, &person.label(), presence),
        person.unread,
    );
    let pixels = person
        .avatar_url
        .as_ref()
        .and_then(|url| v.media.pixels(url));
    let surface = if person.active {
        p.raised
    } else {
        p.pane_content
    };
    let status = presence.map(|status| {
        text(presence_label(tr, status))
            .key("status")
            .font(SMALL)
            .color(p.text_muted)
            .truncate()
            .a11y_hidden()
    });
    list_row(
        p,
        format!("dm-inbox-person-{}", person.id.0),
        label,
        person.active,
    )
    .on_press(open_dm::<S>(person.dm_key.clone()))
    .child(avatar_circle(
        p,
        pixels,
        &person.initials,
        person.id.0,
        LIST_AVATAR,
        presence,
        surface,
    ))
    .child(
        col()
            .key("text")
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(
                person_name(p, &person.full_name, person.disambiguator.as_deref(), BODY).w_full(),
            )
            .children(status),
    )
}

fn search_text<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().dm_inbox_search
}

/// Return in the search opens the first row below it. Somebody whose name has the search in it goes
/// before a Direct Message whose name is only close to it, or that only has it in its newest
/// message, or the text that follows would go to the wrong person.
fn submit_search<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    if v.dm_inbox_search.text.trim().is_empty() {
        return;
    }
    let query = SearchQuery::new(v.dm_inbox_search.text.trim());
    let is_named = |name: &str| query.match_name(name).is_some_and(|m| !m.has_typos());
    let dm = v.dm_inbox_rows().next();
    let person = v.dm_inbox_people.first();
    let person_first = dm.is_some_and(|dm| !is_named(&dm.label))
        && person.is_some_and(|person| is_named(&person.full_name));
    let dm = dm.filter(|_| !person_first).map(|dm| &dm.key);
    if let Some(key) = dm.or(person.map(|p| &p.dm_key)).cloned() {
        go_to_conversation(v, key);
        tx.focus_when_shown_in("composer", "body", false);
    }
}

fn search_field<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let clear = (!v.dm_inbox_search.text.is_empty()).then(|| {
        action_button(p, "dm-inbox-search-clear", "×", t!(tr, "search.clear")).on_press(
            |s: &mut S, tx: &mut Tx| {
                s.view_state_mut().clear_dm_inbox_search();
                tx.focus(DM_INBOX_SEARCH, false);
            },
        )
    });
    row()
        .key("search")
        .role("search")
        .label(t!(tr, "dm_inbox.search"))
        .w_full()
        .shrink_by(0.0)
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .child(
            single_line_input(
                p,
                &v.dm_inbox_search,
                BODY,
                DM_INBOX_SEARCH,
                t!(tr, "dm_inbox.search"),
                t!(tr, "dm_inbox.search"),
            )
            .grow(1.0)
            .min_w(0.0)
            .h(32.0)
            .px(12.0)
            .radius(16.0)
            .fill(p.raised)
            .on_edit(search_text::<S>)
            .on_input_change(|s: &mut S, _tx: &mut Tx| s.view_state_mut().refresh_dm_inbox())
            .on_submit(submit_search::<S>),
        )
        .children(clear)
}

fn list_header<S: HasViewState>(p: &Palette, v: &PiluzViewState, sidebar_shown: bool) -> El {
    let tr = v.tr();
    let unread_only = v.dm_inbox_unread_only;
    let new = el()
        .key("dm-inbox-new")
        .role("button")
        .label(t!(tr, "dm_picker.title"))
        .help(t!(tr, "dm_picker.title"))
        .size(28.0, 28.0)
        .shrink_by(0.0)
        .radius(14.0)
        .center()
        .fill(p.raised)
        .hover(p.hairline)
        .on_press(dm_picker::open_picker::<S>)
        .child(
            text("+")
                .key("plus")
                .font(TITLE)
                .color(p.text)
                .a11y_hidden(),
        );
    let shown = if unread_only {
        t!(tr, "view.unread")
    } else {
        t!(tr, "dm_inbox.all")
    };
    let filter = toggle_button(p, "dm-inbox-filter", shown, unread_only)
        .label(name_for(shown, t!(tr, "dm_inbox.filter")))
        .help(t!(tr, "dm_inbox.filter"))
        .on_press(|s: &mut S| {
            let v = s.view_state_mut();
            v.dm_inbox_unread_only = !v.dm_inbox_unread_only;
            v.dm_inbox_archived_only = false;
            v.refresh_dm_inbox();
        });
    let has_archived = v.sidebar.direct_messages.iter().any(|dm| dm.archived);
    let archived_only = v.dm_inbox_archived_only;
    let archived_filter = (has_archived || archived_only).then(|| {
        let archived_label = t!(tr, "dm_inbox.archived");
        toggle_button(p, "dm-inbox-archived-filter", archived_label, archived_only)
            .label(archived_label)
            .help(archived_label)
            .on_press(|s: &mut S| {
                let v = s.view_state_mut();
                v.dm_inbox_archived_only = !v.dm_inbox_archived_only;
                if v.dm_inbox_archived_only {
                    v.dm_inbox_unread_only = false;
                }
                v.refresh_dm_inbox();
            })
    });
    row()
        .key("header")
        .w_full()
        .h(HEADER_HEIGHT)
        .shrink_by(0.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .children((!sidebar_shown).then(|| sidebar_toggle::<S>(p, tr, false)))
        .child(new)
        .child(
            text(t!(tr, "view.inbox"))
                .key("title")
                .role("heading")
                .font(HEADING)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(archived_filter)
        .child(filter)
}

fn list_item_key<S: HasViewState>(s: &S, i: usize) -> Cow<'_, str> {
    match s.view_state().dm_inbox_item(i) {
        Some(ListItem::Dm(_)) => Cow::Owned(format!("dm-inbox-entry-{i}")),
        Some(ListItem::NoDms) => Cow::Borrowed("dm-inbox-no-rows"),
        Some(ListItem::MoreDms) => Cow::Borrowed("dm-inbox-more"),
        Some(ListItem::PeopleHeading) => Cow::Borrowed("dm-inbox-people"),
        Some(ListItem::Person(person)) => Cow::Owned(format!("dm-inbox-person-{}", person.id.0)),
        None => Cow::Owned(format!("dm-inbox-gone-{i}")),
    }
}

fn list_item<S: HasViewState>(s: &S, p: Palette, i: usize, now_secs: i64) -> El {
    let v = s.view_state();
    let tr = v.tr();
    match v.dm_inbox_item(i) {
        Some(ListItem::Dm(dm)) => dm_row::<S>(&p, v, i, dm, now_secs),
        Some(ListItem::Person(person)) => person_row::<S>(&p, v, person),
        Some(ListItem::MoreDms) => more_dms_row::<S>(&p, tr),
        Some(ListItem::PeopleHeading) => {
            let total_dms = v
                .sidebar
                .direct_messages
                .iter()
                .filter(|dm| !dm.archived)
                .count();
            let resizable = !v.dm_inbox_unread_only
                && !v.dm_inbox_archived_only
                && v.dm_inbox_search.text.trim().is_empty()
                && total_dms > 1;
            let effective_limit = v.dm_inbox_limit.clamp(1, total_dms.max(1));
            let handle = resizable.then(|| {
                let resize_label = t!(tr, "dm_inbox.resize_suggested");
                el().key("dm-suggested-resize")
                    .role("separator")
                    .orientation(Orientation::Horizontal)
                    .label(resize_label)
                    .help(resize_label)
                    .range_value(effective_limit as f64, 1.0, total_dms as f64)
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .cursor(vertical_resize_cursor(effective_limit, 1, total_dms))
                    .focusable(false)
                    .on_drag(move |s: &mut S, d: &mut Drag, _tx| {
                        let v = s.view_state_mut();
                        let max_dms = v
                            .sidebar
                            .direct_messages
                            .iter()
                            .filter(|dm| !dm.archived)
                            .count()
                            .max(1);
                        if d.phase == Phase::Down {
                            d.data = v.dm_inbox_limit as f32;
                            return;
                        }
                        if d.cancelled() || d.escaped() {
                            v.dm_inbox_limit = (d.data as usize).max(1);
                            v.refresh_dm_inbox();
                            return;
                        }
                        if d.phase == Phase::Up && d.clicks >= 2 && d.dy.abs() <= 4.0 {
                            v.dm_inbox_limit = DM_INBOX_PREVIEW.min(max_dms);
                            v.refresh_dm_inbox();
                            return;
                        }
                        let delta = (d.dy / LIST_ROW_HEIGHT).round() as isize;
                        if delta == 0 {
                            let original = (d.data as usize).max(1);
                            if v.dm_inbox_limit != original {
                                v.dm_inbox_limit = original;
                                v.refresh_dm_inbox();
                            }
                            return;
                        }
                        let base = (d.data.round() as usize).clamp(1, max_dms) as isize;
                        let next = (base + delta).clamp(1, max_dms as isize) as usize;
                        if next != v.dm_inbox_limit {
                            v.dm_inbox_limit = next;
                            v.refresh_dm_inbox();
                        }
                    })
            });
            row()
                .key("dm-inbox-people")
                .w_full()
                .h(LIST_HEADING_HEIGHT)
                .px(12.0)
                .pt(8.0)
                .center_y()
                .border_sides(
                    [if resizable { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
                    p.hairline,
                )
                .child(
                    text(t!(tr, "dm_inbox.suggested"))
                        .key("label")
                        .role("heading")
                        .font(BODY_STRONG)
                        .color(p.text_muted)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(handle)
        }
        Some(ListItem::NoDms) => {
            let why = if !v.dm_inbox_search.text.trim().is_empty() {
                t!(tr, "dm_inbox.no_matches")
            } else if v.dm_inbox_archived_only {
                t!(tr, "dm_inbox.no_archived")
            } else if v.dm_inbox_unread_only {
                t!(tr, "dm_inbox.no_unread")
            } else {
                t!(tr, "sidebar.no_dms")
            };
            text(why)
                .key("dm-inbox-no-rows")
                .role("status")
                .font(BODY)
                .color(p.text_muted)
                .w_full()
                .truncate()
                .help(why)
                .px(12.0)
                .py(14.0)
        }
        None => el().h(0.0),
    }
}

/// Lists more Direct Messages. The first of them takes this row's place, and its focus.
fn more_dms_row<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    let shown = t!(tr, "sidebar.show_more_people");
    row()
        .key("dm-inbox-more")
        .role("button")
        .label(name_for(shown, t!(tr, "dm_inbox.list")))
        .w_full()
        .h(MORE_ROW_HEIGHT)
        .shrink_by(0.0)
        .px(12.0)
        .center()
        .hover(p.raised)
        .on_press(|s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            let first = v.dm_inbox_limit;
            v.list_more_dms();
            tx.focus(format!("dm-inbox-row-{first}"), tx.focus_visible());
        })
        .child(
            text(shown)
                .key("text")
                .font(BODY)
                .color(p.text_muted)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
}

/// Collapses the Direct Messages back to the top [`DM_INBOX_PREVIEW`]. It sits under the list, so
/// it is in reach wherever the list is scrolled. Focus moves to the newest one.
fn fewer_dms_row<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    let shown = t!(tr, "sidebar.show_fewer_people");
    row()
        .key("dm-inbox-fewer")
        .role("button")
        .label(name_for(shown, t!(tr, "dm_inbox.list")))
        .w_full()
        .h(MORE_ROW_HEIGHT)
        .shrink_by(0.0)
        .px(12.0)
        .center()
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .hover(p.raised)
        .on_press(|s: &mut S, tx: &mut Tx| {
            s.view_state_mut().list_fewer_dms();
            // From the top, so that the newest are in view and not only the row for more. The
            // newest takes focus, as a short window has no room for that row.
            tx.scroll_into_view_in("dm-inbox-list", "dm-inbox-entry-0");
            tx.focus("dm-inbox-row-0", tx.focus_visible());
        })
        .child(
            text(shown)
                .key("text")
                .font(BODY)
                .color(p.text_muted)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
}

/// The list of Direct Messages, then people to start one with. Only the rows near the ones on
/// screen are built.
fn dm_list_pane<S: HasViewState>(p: &Palette, v: &PiluzViewState, sidebar_shown: bool) -> El {
    let tr = v.tr();
    let now_secs = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let palette = *p;
    col()
        .key("dm-list")
        .role("region")
        .label(t!(tr, "dm_inbox.list"))
        .h_full()
        .min_w(0.0)
        .child(list_header::<S>(p, v, sidebar_shown))
        .child(search_field::<S>(p, v))
        .child(
            col()
                .key("dm-inbox-list")
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .child(
                    col()
                        .key("dm-inbox-rows")
                        .role("group")
                        .label(t!(tr, "dm_inbox.list"))
                        .w_full()
                        .pb(12.0)
                        .growth(GrowthSpec::default())
                        .virtual_rows::<S>(
                            v.dm_inbox_item_count(),
                            LIST_ROW_HEIGHT,
                            list_item_key::<S>,
                            move |s: &S, i| list_item::<S>(s, palette, i, now_secs),
                        ),
                ),
        )
        .children(v.dm_inbox_can_collapse().then(|| fewer_dms_row::<S>(p, tr)))
}

/// A speech bubble in a circle, for the empty thread.
fn chat_emblem(p: &Palette) -> El {
    let dot = |key: &'static str| {
        el().key(key)
            .size(5.0, 5.0)
            .radius(2.5)
            .fill(p.accent)
            .a11y_hidden()
    };
    el().key("emblem")
        .size(64.0, 64.0)
        .radius(32.0)
        .shrink_by(0.0)
        .center()
        .fill(p.raised)
        .a11y_hidden()
        .child(
            row()
                .key("bubble")
                .size(34.0, 24.0)
                .radius(9.0)
                .gap(4.0)
                .center()
                .border(2.0, p.accent)
                .a11y_hidden()
                .child(dot("a"))
                .child(dot("b"))
                .child(dot("c")),
        )
}

/// The thread pane before a Direct Message is picked.
fn start_conversation<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    let new_chat = t!(tr, "dm_inbox.new_chat");
    col()
        .key("dm-inbox-empty")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(24.0)
        .center()
        .gap(10.0)
        .child(chat_emblem(p))
        .child(
            text(t!(tr, "dm_inbox.start_title"))
                .key("title")
                .role("heading")
                .font(TITLE)
                .color(p.text)
                .max_w_full()
                .wrap()
                .align(Align::Center),
        )
        .child(
            text(t!(tr, "dm_inbox.start_body"))
                .key("body")
                .font(BODY)
                .color(p.text_muted)
                .w_full()
                .max_w(320.0)
                .wrap()
                .align(Align::Center),
        )
        .child(
            el().key("dm-inbox-start-new")
                .role("button")
                .label(new_chat)
                .h(34.0)
                .shrink_by(0.0)
                .px(18.0)
                .radius(17.0)
                .center()
                .fill(p.accent)
                .hover(p.mention_text)
                .on_press(dm_picker::open_picker::<S>)
                .child(
                    text(new_chat)
                        .key("text")
                        .font(BODY_STRONG)
                        .color(p.accent_text)
                        .a11y_hidden(),
                ),
        )
}

/// A button in the header of a thread or Conversation that gives way, its text cut, when the pane is narrow. Its
/// accessible name and tooltip stay whole.
pub(crate) fn header_button(p: &Palette, key: &'static str, label: &str, a11y: &str) -> El {
    el().key(key)
        .role("button")
        .label(a11y.to_owned())
        .help(label.to_owned())
        .shrink()
        .min_w(48.0)
        .h(24.0)
        .px(8.0)
        .radius(6.0)
        .center()
        .fill(p.raised)
        .hover(p.hairline)
        .child(
            text(label.to_owned())
                .key("text")
                .font(SMALL)
                .color(p.text_muted)
                .min_w(0.0)
                .max_w_full()
                .truncate()
                .a11y_hidden(),
        )
}

fn dm_thread_header<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    dm: &DmRow,
    split: bool,
    sidebar_shown: bool,
) -> El {
    let tr = v.tr();
    let conv = &v.conversation;
    let back = (!split).then(|| {
        let label = t!(tr, "dm_inbox.back");
        el().key("dm-inbox-back")
            .role("button")
            .label(label)
            .help(label)
            .size(28.0, 28.0)
            .shrink_by(0.0)
            .radius(14.0)
            .center()
            .hover(p.raised)
            .on_press(|s: &mut S| {
                shortcuts::open_view(s.view_state_mut(), ActiveView::Inbox { selected: None });
            })
            .child(
                text("←")
                    .key("arrow")
                    .font(TITLE)
                    .color(p.text)
                    .a11y_hidden(),
            )
    });
    let subtitle = dm.presence.map(|status| {
        text(presence_label(tr, status))
            .key("subtitle")
            .font(SMALL)
            .color(p.text_muted)
            .truncate()
    });
    let pixels = dm.avatar_url.as_ref().and_then(|url| v.media.pixels(url));
    let mark_read = (conv.unread > 0).then(|| {
        let shown = t!(tr, "sidebar.mark_read");
        header_button(p, "mark-read", shown, &name_for(shown, &conv.title)).on_press(
            push_action::<S>(UiAction::MarkConversationRead(dm.key.clone())),
        )
    });
    row()
        .key("dm-thread-header")
        .w_full()
        .h(HEADER_HEIGHT)
        .shrink_by(0.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        // With the list beside it, the list's header has the button.
        .children((!sidebar_shown && !split).then(|| sidebar_toggle::<S>(p, tr, false)))
        .children(back)
        .child(avatar_circle(
            p,
            pixels,
            &dm.initials,
            avatar_seed(&dm.key, v.current_user),
            HEADER_AVATAR,
            dm.presence,
            p.content,
        ))
        .child(
            col()
                .key("heading")
                .role("heading")
                .label(conv.title.clone())
                .grow(1.0)
                .min_w(96.0)
                .gap(2.0)
                .child(
                    text(conv.title.clone())
                        .key("title")
                        .font(HEADING)
                        .color(p.text)
                        .dir(Direction::Auto)
                        .truncate(),
                )
                .children(subtitle),
        )
        .children(mark_read)
}

/// The open Direct Message, or what to do while none is.
fn dm_thread_pane<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    split: bool,
    sidebar_shown: bool,
    touch: bool,
) -> El {
    let tr = v.tr();
    let dm = v.open_dm();
    let pane = col()
        .key("dm-thread")
        .role("region")
        .label(if dm.is_some() {
            v.conversation.title.clone()
        } else {
            t!(tr, "dm_inbox.start_title").to_owned()
        })
        .grow(1.0)
        .min_w(0.0)
        .h_full();
    let composer = (!v.hides_composer()).then(|| composer::composer::<S>(p, v));
    let pane = match &dm {
        Some(dm) => pane
            .on_drop_files(composer::drop_files::<S>)
            .child(dm_thread_header::<S>(p, v, dm, split, sidebar_shown))
            .child(
                if v.conversation.messages.is_empty() && v.conversation.outbox.is_empty() {
                    empty_state(p, v)
                } else {
                    message_list::<S>(p, v, 0.0, touch)
                },
            ),
        None => pane.child(start_conversation::<S>(p, tr)),
    };
    pane.children(pane_overlays::<S>(p, v)).children(composer)
}

/// The Inbox in a pane `main_width` wide.
pub(crate) fn dm_inbox<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    main_width: f32,
    sidebar_shown: bool,
    touch: bool,
) -> El {
    let split = is_split(main_width);
    // A new Topic started from the sidebar has its composer in the thread pane.
    let new_topic = matches!(v.composer.mode, Some(ComposerMode::NewTopic { .. }));
    let show_thread = split || new_topic || v.conversation.key.is_some();
    let list = if split {
        Some(
            dm_list_pane::<S>(p, v, sidebar_shown)
                .w(v.dm_list_width_in(main_width) - 1.0)
                .shrink_by(0.0),
        )
    } else if show_thread {
        None
    } else {
        // Failures show under the list when there is no thread pane for them.
        Some(
            dm_list_pane::<S>(p, v, sidebar_shown)
                .grow(1.0)
                .children(pane_overlays::<S>(p, v)),
        )
    };
    let inbox = row()
        .key("dm-inbox")
        .role("main")
        .label(t!(v.tr(), "view.inbox"))
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.pane_content)
        .children(list)
        // Not a border of the list, whose rows would paint over it.
        .children(split.then(|| dm_list_divider::<S>(p, v, main_width)))
        .children(show_thread.then(|| dm_thread_pane::<S>(p, v, split, sidebar_shown, touch)));
    p.apply_pane_blur(inbox)
}

const DM_MENU_PIN: &str = "dm-menu-pin";
const DM_MENU_READ: &str = "dm-menu-read";
const DM_MENU_MUTE: &str = "dm-menu-mute";
const DM_MENU_ARCHIVE: &str = "dm-menu-archive";
const DM_MENU_DELETE: &str = "dm-menu-delete";
const DM_MENU_DELETE_CONFIRM: &str = "dm-menu-delete-confirm";
const DM_MENU_DELETE_CANCEL: &str = "dm-menu-delete-cancel";

fn can_delete_latest(v: &PiluzViewState, dm: &DmRow) -> bool {
    dm.max_message_id.0 > 0 && dm.last_sender_id.is_some() && dm.last_sender_id == v.current_user
}

fn dm_actions_key(i: usize) -> String {
    format!("dm-inbox-actions-{i}")
}

fn dm_menu_anchor(v: &PiluzViewState, key: &ConversationKey) -> Option<String> {
    v.dm_inbox_rows()
        .enumerate()
        .find(|(_, dm)| &dm.key == key)
        .map(|(i, _)| dm_actions_key(i))
}

fn close_dm_menu(v: &mut PiluzViewState, tx: &mut Tx) {
    if let Some(key) = v.dm_menu().cloned() {
        let anchor = dm_menu_anchor(v, &key);
        v.close_overlay();
        if let Some(anchor) = anchor {
            tx.focus(anchor, tx.focus_visible());
        }
    }
}

fn dm_menu_item_keys(v: &PiluzViewState, dm: &DmRow, confirming_delete: bool) -> Vec<String> {
    if confirming_delete {
        return vec![
            DM_MENU_DELETE_CONFIRM.to_owned(),
            DM_MENU_DELETE_CANCEL.to_owned(),
        ];
    }
    [
        Some(DM_MENU_PIN),
        (dm.unread > 0 || dm.max_message_id.0 > 0).then_some(DM_MENU_READ),
        Some(DM_MENU_MUTE),
        Some(DM_MENU_ARCHIVE),
        can_delete_latest(v, dm).then_some(DM_MENU_DELETE),
    ]
    .into_iter()
    .flatten()
    .map(str::to_owned)
    .collect()
}

fn dm_menu_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    if ev.key == Key::Escape {
        close_dm_menu(v, tx);
        return true;
    }
    let Some(delta) = menu_step(ev) else {
        return false;
    };
    let Some(state) = v.dm_menu_state() else {
        return false;
    };
    let key = &state.conversation;
    let confirming = state.confirming_delete.is_some();
    let Some(dm) = v.sidebar.direct_messages.iter().find(|dm| &dm.key == key) else {
        return false;
    };
    let keys = dm_menu_item_keys(v, dm, confirming);
    focus_step(tx, &keys, delta);
    true
}

/// Context menu for an Inbox Direct Message row (opened by its `⋯` button or right-click).
pub(crate) fn dm_menu<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let state = v.dm_menu_state()?;
    let key = state.conversation.clone();
    let confirming_delete = state.confirming_delete;
    let dm = v
        .sidebar
        .direct_messages
        .iter()
        .find(|dm| dm.key == key)?
        .clone();
    let anchor = dm_menu_anchor(v, &key)?;
    let tr = v.tr();
    let dm_label = dm.label.clone();

    let menu = col()
        .key("dm-menu")
        .role("menu")
        .label(name_for(t!(tr, "dm_inbox.actions"), &dm_label))
        .modal_tx(true, |s: &mut S, tx: &mut Tx| {
            close_dm_menu(s.view_state_mut(), tx);
        })
        .key_layer(dm_menu_key::<S>)
        .w(210.0)
        .padding(6.0)
        .gap(2.0)
        .radius(8.0)
        .fill(p.sidebar)
        .border(1.0, p.hairline);

    if let Some(last_id) = confirming_delete {
        let prompt = t!(tr, "message.confirm_delete");
        let confirm_label = t!(tr, "message.confirm");
        let cancel_label = t!(tr, "message.cancel");
        let prompt_el = text(prompt)
            .key("dm-menu-delete-prompt")
            .font(SMALL)
            .color(p.text_muted)
            .px(8.0)
            .py(4.0);
        let confirm_item = menu_text_item(
            p,
            DM_MENU_DELETE_CONFIRM,
            confirm_label,
            name_for(confirm_label, &dm_label),
            p.danger,
        )
        .autofocus()
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            close_dm_menu(v, tx);
            v.push_action(UiAction::DeleteMessage(last_id));
        });
        let cancel_item = menu_text_item(
            p,
            DM_MENU_DELETE_CANCEL,
            cancel_label,
            name_for(cancel_label, &dm_label),
            p.text,
        )
        .on_press(move |s: &mut S, tx: &mut Tx| {
            s.view_state_mut().open_dm_menu(key.clone());
            tx.focus_when_shown(DM_MENU_DELETE, tx.focus_visible());
        });
        return Some(
            menu.child(prompt_el)
                .child(confirm_item)
                .child(cancel_item)
                .anchored_fit(anchor, Side::Bottom, Align::End, 4.0),
        );
    }

    let pin_shown = if dm.pinned {
        t!(tr, "dm_inbox.unpin")
    } else {
        t!(tr, "dm_inbox.pin")
    };
    let pin_key = key.clone();
    let pin_item = menu_text_item(
        p,
        DM_MENU_PIN,
        pin_shown,
        name_for(pin_shown, &dm_label),
        p.text,
    )
    .autofocus()
    .on_press(move |s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        close_dm_menu(v, tx);
        v.push_action(UiAction::SetDmPinned {
            conversation: pin_key.clone(),
            pinned: !dm.pinned,
        });
    });

    let read_item = (dm.unread > 0 || dm.max_message_id.0 > 0).then(|| {
        let is_unread = dm.unread > 0;
        let read_shown = if is_unread {
            t!(tr, "sidebar.mark_read")
        } else {
            t!(tr, "dm_inbox.mark_unread")
        };
        let read_key = key.clone();
        menu_text_item(
            p,
            DM_MENU_READ,
            read_shown,
            name_for(read_shown, &dm_label),
            p.text,
        )
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            close_dm_menu(v, tx);
            if is_unread {
                v.push_action(UiAction::MarkConversationRead(read_key.clone()));
            } else {
                v.push_action(UiAction::MarkConversationUnread(read_key.clone()));
            }
        })
    });

    let mute_shown = if dm.muted {
        t!(tr, "dm_inbox.unmute")
    } else {
        t!(tr, "dm_inbox.mute")
    };
    let mute_key = key.clone();
    let mute_item = menu_text_item(
        p,
        DM_MENU_MUTE,
        mute_shown,
        name_for(mute_shown, &dm_label),
        p.text,
    )
    .on_press(move |s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        close_dm_menu(v, tx);
        v.push_action(UiAction::SetDmMuted {
            conversation: mute_key.clone(),
            muted: !dm.muted,
        });
    });

    let archive_shown = if dm.archived {
        t!(tr, "dm_inbox.unarchive")
    } else {
        t!(tr, "dm_inbox.archive")
    };
    let archive_key = key.clone();
    let archive_item = menu_text_item(
        p,
        DM_MENU_ARCHIVE,
        archive_shown,
        name_for(archive_shown, &dm_label),
        p.text,
    )
    .on_press(move |s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        close_dm_menu(v, tx);
        v.push_action(UiAction::SetDmArchived {
            conversation: archive_key.clone(),
            archived: !dm.archived,
        });
    });

    let delete_item = can_delete_latest(v, &dm).then(|| {
        let delete_shown = t!(tr, "dm_inbox.delete_latest");
        let delete_key = key.clone();
        let target_id = dm.max_message_id;
        menu_text_item(
            p,
            DM_MENU_DELETE,
            delete_shown,
            name_for(delete_shown, &dm_label),
            p.danger,
        )
        .on_press(move |s: &mut S, tx: &mut Tx| {
            s.view_state_mut()
                .open_overlay(ActiveOverlay::DmMenu(crate::overlay::DmMenuState {
                    conversation: delete_key.clone(),
                    confirming_delete: Some(target_id),
                }));
            tx.focus_when_shown(DM_MENU_DELETE_CONFIRM, tx.focus_visible());
        })
    });

    Some(
        menu.child(pin_item)
            .children(read_item)
            .child(mute_item)
            .child(archive_item)
            .children(delete_item)
            .anchored_fit(anchor, Side::Bottom, Align::End, 4.0),
    )
}
