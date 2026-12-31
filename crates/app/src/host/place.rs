//! Saving where the user is in the main window, and opening it again at the next start.
//!
//! `settings.json` holds the Account, the view, and message IDs: no message text, no search text.

use zmodel::{AccountId, AccountState, ActiveView, HISTORY_PAGE, MessageId, ModelInput, UiAction};
use zstore::{SavedPlace, SavedView};
use zui::ReadingPlace;

use super::AppHost;

/// How many pages before the newest one are loaded to find the message the user was at. The list
/// holds eight pages.
const PAGES_BACK: u32 = 6;

/// A place that is being opened again. The cache shows it at once if it has the messages, and the
/// newest page from the server then replaces what the cache had, so it is looked for again.
pub(super) struct Restore {
    account: AccountId,
    view: ActiveView,
    top_message: Option<MessageId>,
    selected_message: Option<MessageId>,
    /// The list shows `top_message` and is now the user's to scroll.
    found: bool,
    /// An older page was asked for and has not come.
    waiting: bool,
    pages_left: u32,
}

/// Whether the messages of the open view came from the server.
fn is_loaded(acct: &AccountState) -> bool {
    if acct.active_conversation.is_some() {
        !acct.messages.is_awaiting_resync()
    } else {
        !acct.feed_loading && acct.feed_error.is_none()
    }
}

impl AppHost {
    /// Makes the saved Account and view the active ones, if the Account is still there. Searches are
    /// never saved. Run once, after the Accounts have loaded.
    pub(super) fn begin_restore(&mut self) {
        let Some(place) = self.settings.last_place.clone() else {
            return;
        };
        let Some(acct) = self.app_state.account(&place.account) else {
            tracing::info!("the last account is gone, opening the first one");
            return;
        };
        let open = acct.active_view.clone();
        self.app_state.active_account = Some(place.account.clone());
        let Some(view) = place.view.map(ActiveView::from) else {
            return;
        };
        if view.conversation().is_some() {
            // The Account's cache is written whenever a Conversation opens, and this place only
            // when Piluz quits. They differ after a crash, and after an older version ran.
            if open.as_ref() != Some(&view) {
                return;
            }
        } else {
            // Offline, this fails at once and is tried again when the Account connects.
            self.reduce_and_run(ModelInput::Ui(UiAction::OpenView(view.clone())));
        }
        self.restore = Some(Restore {
            account: place.account,
            view,
            top_message: place.top_message,
            selected_message: place.selected_message,
            found: false,
            waiting: false,
            pages_left: PAGES_BACK,
        });
        self.load_cached_back_to_place();
    }

    /// Loads older cached messages until the one the user was at.
    fn load_cached_back_to_place(&mut self) {
        let Some(restore) = &self.restore else {
            return;
        };
        let id = restore.account.clone();
        let (Some(top), Some(conv)) = (restore.top_message, restore.view.conversation().cloned())
        else {
            return;
        };
        for _ in 0..PAGES_BACK {
            let range = self.app_state.account(&id).map(|a| a.messages.id_range());
            match range.flatten() {
                Some((oldest, _)) if oldest > top => {
                    if self.load_cached_messages(&id, &conv, Some(oldest)) < HISTORY_PAGE as usize {
                        return;
                    }
                }
                _ => return,
            }
        }
    }

    /// Before new messages change the list: where the user scrolled to and what they selected since
    /// the place was opened again counts, not where they were in the last run.
    pub(super) fn follow_reader(&mut self) {
        let Some(restore) = self.restore.as_mut().filter(|r| r.found) else {
            return;
        };
        match self.view.reading_place() {
            ReadingPlace::Unknown => return,
            ReadingPlace::Latest => restore.top_message = None,
            ReadingPlace::At(id) => restore.top_message = Some(id),
        }
        restore.selected_message = self.view.selected_message();
    }

    /// Scrolls to the saved place once the list has it, and asks for older pages until then. Run
    /// after the view was projected. Returns whether the view has to be drawn again.
    pub(super) fn continue_restore(&mut self) -> bool {
        let Some(restore) = &mut self.restore else {
            return false;
        };
        let id = restore.account.clone();
        let acct = self
            .app_state
            .active()
            .filter(|a| a.id == id && a.active_view.as_ref() == Some(&restore.view));
        let Some(acct) = acct else {
            // The user or a link went elsewhere.
            self.forget_restore();
            return false;
        };
        let loaded = is_loaded(acct);
        let holds = |id: MessageId| self.view.conversation.messages.iter().any(|m| m.id == id);
        let was_found = restore.found;
        let mut changed = false;
        if let Some(top) = restore.top_message {
            // The list keeps its place by itself while the message stays in it.
            if !(was_found && holds(top)) {
                let revealed = self.view.reveal_message(top);
                restore.found = revealed.is_some();
                restore.top_message = revealed.or(Some(top));
                changed = restore.found;
            }
        } else {
            restore.found = true;
        }
        if restore.found
            && let Some(selected) = restore.selected_message
        {
            changed |= self.view.selected_message() != Some(selected);
            self.view.select_message(selected);
        }
        if !loaded {
            return changed;
        }
        if restore.found {
            self.restore = None;
            return changed;
        }
        if restore.waiting {
            return changed;
        }
        let older = acct
            .active_conversation
            .clone()
            .filter(|_| !acct.messages.found_oldest() && restore.pages_left > 0)
            .zip(acct.messages.id_range());
        if let Some((conversation, (before_id, _))) = older {
            restore.waiting = true;
            restore.pages_left -= 1;
            self.reduce_and_run(ModelInput::Ui(UiAction::LoadOlderMessages {
                conversation,
                before_id,
            }));
            return changed;
        }
        // It is further back than that. The oldest message in the list is the nearest one.
        let oldest = self.view.conversation.messages.first().map(|m| m.id);
        self.restore = None;
        oldest
            .and_then(|oldest| self.view.reveal_message(oldest))
            .is_some()
            || changed
    }

    /// Notes that a page of messages of Account `id` came or could not be loaded.
    pub(super) fn note_page(&mut self, id: &AccountId) {
        if let Some(restore) = self.restore.as_mut().filter(|r| r.account == *id) {
            restore.waiting = false;
        }
    }

    /// Whether the list is at its newest messages only until the saved place is found, so that what
    /// it shows was not read. Only the main window opens a saved place.
    pub(super) fn is_looking_for_place(&self) -> bool {
        self.window.is_none() && self.restore.as_ref().is_some_and(|r| !r.found)
    }

    /// Leaves the user where they are.
    pub(super) fn forget_restore(&mut self) {
        if self.restore.take().is_some() {
            self.view.cancel_reveal();
            self.view.selected_message_index = None;
        }
    }

    /// Where the user is now, or `None` without an Account.
    fn place(&self) -> Option<SavedPlace> {
        let acct = self.app_state.active()?;
        let view = acct.active_view.as_ref().and_then(SavedView::of);
        let mut place = SavedPlace {
            account: acct.id.clone(),
            view,
            top_message: None,
            selected_message: None,
        };
        // A search can show messages, and they are not to be looked for in another view.
        if place.view.is_none() {
            return Some(place);
        }
        let restore = self
            .restore
            .as_ref()
            .filter(|r| r.account == acct.id && acct.active_view.as_ref() == Some(&r.view));
        match (restore, self.view.reading_place()) {
            // Quitting before the last place was found again keeps it.
            (Some(restore), place_now) if !restore.found || place_now == ReadingPlace::Unknown => {
                place.top_message = restore.top_message;
                place.selected_message = restore.selected_message;
            }
            (_, ReadingPlace::At(id)) => {
                place.top_message = Some(id);
                place.selected_message = self.view.selected_message();
            }
            _ => place.selected_message = self.view.selected_message(),
        }
        Some(place)
    }

    /// Saves where the user is, for [`Self::begin_restore`]. A scripted scene saves nothing. Runs
    /// with the main window's state.
    pub(super) fn remember_place(&mut self) {
        if self.offline_scene || self.vault.data_dir().is_none() {
            return;
        }
        let place = self.place();
        if let Some(acct) = self.app_state.active()
            && let Some(conv) = &acct.active_conversation
        {
            self.remember_open(&acct.id, conv);
        }
        if place != self.settings.last_place {
            self.settings.last_place = place;
            self.save_records();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use zmodel::{ChannelId, ConversationKey, UserId};
    use zplatform::{DeepLinkTarget, MemorySecretStore, format_deep_link};
    use zstore::{
        AccountIndex, AccountIndexEntry, AccountStore, AppSettings, StoredMessage, account_db_path,
    };

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn id(name: &str) -> AccountId {
        AccountId(format!("acct-{name}"))
    }

    fn topic(name: &str) -> ConversationKey {
        ConversationKey::channel_topic(ChannelId(5), name)
    }

    fn row(id: u64, conversation: ConversationKey) -> StoredMessage {
        StoredMessage {
            id: MessageId(id),
            conversation,
            sender_id: UserId(2),
            sender_name: "Mock Friend".to_owned(),
            timestamp: 1_797_758_100,
            content_html: "<p>walrusword</p>".to_owned(),
            plain_text: "walrusword".to_owned(),
            flags: vec!["read".to_owned()],
            last_edit_timestamp: None,
            reactions: Vec::new(),
            submessages: Vec::new(),
        }
    }

    /// Accounts `a` and `b`, each with 180 cached messages in Topic "plans".
    fn two_accounts() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let mut index = AccountIndex::load(data.path())?;
        for name in ["a", "b"] {
            let id = id(name);
            index.upsert(AccountIndexEntry {
                account_id: id.clone(),
                realm_url: format!("https://{name}.zune.test/"),
                user_id: UserId(10),
                display_name: name.to_owned(),
                realm_icon_url: None,
            })?;
            let mut store = AccountStore::open(account_db_path(data.path(), &id)?)?;
            let rows: Vec<_> = (1..=180).map(|id| row(id, topic("plans"))).collect();
            store.upsert_messages(&rows)?;
            let open = serde_json::to_string(&topic("plans"))?;
            store.set_sync_value(super::super::ACTIVE_CONVERSATION_KEY, &open)?;
        }
        index.save()?;
        Ok(data)
    }

    fn host(data: &Path) -> AppHost {
        AppHost::new_offline(data.to_path_buf(), Arc::new(MemorySecretStore::new()))
    }

    fn act(host: &mut AppHost, action: UiAction) {
        host.view.push_action(action);
        host.poll_once();
    }

    fn open(host: &AppHost) -> (Option<AccountId>, Option<ActiveView>) {
        let view = host.app_state.active().and_then(|a| a.active_view.clone());
        assert_eq!(host.view.active_view, view, "on screen");
        (host.app_state.active_account.clone(), view)
    }

    fn save(data: &Path, place: SavedPlace) -> TestResult {
        let mut settings = AppSettings::load(data)?;
        settings.last_place = Some(place);
        settings.save(data)?;
        Ok(())
    }

    #[test]
    fn the_next_start_opens_the_same_account_and_view() -> TestResult {
        let data = two_accounts()?;
        let views = [
            ActiveView::Conversation(topic("plans")),
            ActiveView::for_conversation(ConversationKey::direct_message([UserId(3)])),
            ActiveView::Inbox { selected: None },
            ActiveView::Unread,
            ActiveView::Starred,
            ActiveView::Mentions,
            ActiveView::CombinedFeed,
        ];
        for name in ["b", "a"] {
            for view in &views {
                let mut first = host(data.path());
                act(&mut first, UiAction::SelectAccount(id(name)));
                act(&mut first, UiAction::OpenView(view.clone()));
                assert_eq!(open(&first), (Some(id(name)), Some(view.clone())));
                first.shutdown();
                drop(first);
                let next = host(data.path());
                assert_eq!(open(&next), (Some(id(name)), Some(view.clone())));
            }
        }
        Ok(())
    }

    #[test]
    fn a_search_is_left_out_and_so_is_every_text() -> TestResult {
        let data = two_accounts()?;
        let mut first = host(data.path());
        act(&mut first, UiAction::SelectAccount(id("b")));
        act(&mut first, UiAction::OpenConversation(topic("plans")));
        act(&mut first, UiAction::Search("walrusword".to_owned()));
        assert!(!first.view.conversation.messages.is_empty());
        drop(first);
        let saved = std::fs::read_to_string(data.path().join(AppSettings::FILE_NAME))?;
        assert!(saved.contains("acct-b"), "{saved}");
        assert!(!saved.contains("walrusword"), "{saved}");
        let next = host(data.path());
        let conversation = ActiveView::Conversation(topic("plans"));
        assert_eq!(open(&next), (Some(id("b")), Some(conversation)));
        Ok(())
    }

    #[test]
    fn quitting_from_another_window_saves_the_place_in_the_main_one() -> TestResult {
        let data = two_accounts()?;
        let mut first = host(data.path());
        act(&mut first, UiAction::OpenView(ActiveView::Unread));
        first
            .view
            .push_intent(zui::HostIntent::OpenOrgWindow(id("b")));
        first.poll_once();
        first.enter_window(Some(&crate::window_key(&id("b"))));
        assert_eq!(first.app_state.active_account, Some(id("b")));
        first.shutdown();
        drop(first);
        let next = host(data.path());
        assert_eq!(open(&next), (Some(id("a")), Some(ActiveView::Unread)));
        Ok(())
    }

    /// Only the main window opens a saved place, so what another one shows counts as seen.
    #[test]
    fn another_window_is_not_looking_for_the_place() -> TestResult {
        let data = two_accounts()?;
        let mut host = host(data.path());
        host.restore = Some(Restore {
            account: id("a"),
            view: ActiveView::Conversation(topic("plans")),
            top_message: Some(MessageId(1)),
            selected_message: None,
            found: false,
            waiting: true,
            pages_left: 1,
        });
        host.request_window(&id("b"));
        assert!(host.is_looking_for_place());
        let key = crate::window_key(&id("b"));
        assert!(!host.in_window(Some(&key), |h| h.is_looking_for_place()));

        // A link to the other window's Organization leaves the main window's place alone.
        let link = |name: &str| {
            format_deep_link(&DeepLinkTarget::ChannelTopic {
                account_id: id(name).0,
                channel_id: 5,
                topic: "plans".to_owned(),
            })
        };
        assert!(host.handle_deep_link(&link("b")));
        assert!(host.restore.is_some());
        assert!(host.handle_deep_link(&link("a")));
        assert!(host.restore.is_none());
        Ok(())
    }

    /// Gives the Account `b` of `host` the Channel of "plans", and clicks a link to its message
    /// 40 in the window whose turn it is.
    fn click_link_to_40(host: &mut AppHost) {
        click_link_to(host, 40);
    }

    fn click_link_to(host: &mut AppHost, message: u64) {
        for acct in &mut host.app_state.accounts {
            acct.channels.insert(
                ChannelId(5),
                zmodel::ChannelSummary {
                    id: ChannelId(5),
                    name: "general".to_owned(),
                    subscribed: true,
                    muted: false,
                    pinned: false,
                    color: None,
                    description: String::new(),
                    invite_only: false,
                },
            );
        }
        let link =
            format!("https://b.zune.test/#narrow/channel/5-general/topic/plans/near/{message}");
        host.view.push_intent(zui::HostIntent::OpenUrl(link));
    }

    #[test]
    fn an_offline_link_shows_the_cached_message() -> TestResult {
        let data = two_accounts()?;
        let mut host = host(data.path());
        act(&mut host, UiAction::SelectAccount(id("b")));
        click_link_to_40(&mut host);
        host.poll_once();
        assert_eq!(host.view.selected_message(), Some(MessageId(40)));
        let last = host.view.conversation.messages.last().map(|m| m.id);
        assert_eq!(last, Some(MessageId(40)));
        Ok(())
    }

    /// The newest cached messages would take the place of the linked page.
    #[test]
    fn a_message_moved_in_leaves_a_linked_window_to_its_page() -> TestResult {
        let data = two_accounts()?;
        let mut host = host(data.path());
        act(&mut host, UiAction::SelectAccount(id("b")));
        // Not cached, so the window stays empty until the server's page.
        click_link_to(&mut host, 1000);
        host.poll_once();
        assert!(host.view.conversation.messages.is_empty());
        let moved: zapi::ZulipEventEnvelope = serde_json::from_value(serde_json::json!({
            "id": 1,
            "type": "update_message",
            "message_id": 1,
            "message_ids": [1],
            "stream_id": 6,
            "new_stream_id": 5,
            "orig_subject": "old",
            "subject": "plans",
        }))?;
        host.on_event(id("b"), moved);
        let acct = host.app_state.account(&id("b"));
        assert!(acct.is_some_and(|a| a.messages.is_empty()));
        Ok(())
    }

    #[test]
    fn a_link_in_another_window_stays_in_that_window() -> TestResult {
        let data = two_accounts()?;
        save(
            data.path(),
            SavedPlace {
                account: id("a"),
                view: Some(SavedView::Conversation(topic("plans"))),
                top_message: Some(MessageId(1000)),
                selected_message: None,
            },
        )?;
        let mut host = host(data.path());
        assert!(host.restore.is_some());
        host.request_window(&id("b"));
        host.poll_once();
        let key = crate::window_key(&id("b"));
        host.in_window(Some(&key), click_link_to_40);
        host.poll_once();
        let selected = host.in_window(Some(&key), |h| h.view.selected_message());
        assert_eq!(selected, Some(MessageId(40)));
        assert!(host.restore.is_some(), "the main window still looks");
        Ok(())
    }

    #[test]
    fn a_missing_account_falls_back_to_the_first_one() -> TestResult {
        let data = two_accounts()?;
        save(
            data.path(),
            SavedPlace {
                account: id("gone"),
                view: Some(SavedView::Starred),
                top_message: Some(MessageId(3)),
                selected_message: None,
            },
        )?;
        let next = host(data.path());
        let plans = ActiveView::Conversation(topic("plans"));
        assert_eq!(open(&next), (Some(id("a")), Some(plans)));
        assert!(next.restore.is_none());

        // Without any Account there is only the sign-in.
        let empty = tempfile::tempdir()?;
        save(
            empty.path(),
            SavedPlace {
                account: id("a"),
                view: Some(SavedView::Unread),
                top_message: None,
                selected_message: None,
            },
        )?;
        let next = host(empty.path());
        assert_eq!(open(&next), (None, None));
        assert!(next.view.login.open);
        Ok(())
    }

    #[test]
    fn a_place_far_back_is_loaded_from_the_cache() -> TestResult {
        let data = two_accounts()?;
        let place = |top| SavedPlace {
            account: id("b"),
            view: Some(SavedView::Conversation(topic("plans"))),
            top_message: Some(MessageId(top)),
            selected_message: Some(MessageId(top + 2)),
        };
        // The cache starts with the newest 50 of 180.
        for (top, oldest) in [(170, 131), (40, 31), (1, 1)] {
            save(data.path(), place(top))?;
            let mut next = host(data.path());
            let messages = &next.view.conversation.messages;
            assert_eq!(messages.first().map(|m| m.id), Some(MessageId(oldest)));
            assert_eq!(next.view.selected_message(), Some(MessageId(top + 2)));
            let revealed = next.view.take_frame_commands().reveal_row;
            assert_eq!(revealed, Some(format!("m{top}")));
            assert!(!next.is_looking_for_place());
            // Quitting before a frame was drawn keeps the place.
            next.shutdown();
            assert_eq!(AppSettings::load(data.path())?.last_place, Some(place(top)));
        }
        Ok(())
    }

    /// The Account's cache is written at every change of Conversation, by older versions too.
    #[test]
    fn a_conversation_opened_since_wins_over_the_saved_one() -> TestResult {
        let data = two_accounts()?;
        let mut first = host(data.path());
        act(&mut first, UiAction::SelectAccount(id("b")));
        act(&mut first, UiAction::OpenConversation(topic("plans")));
        first.shutdown();
        drop(first);
        let store = AccountStore::open(account_db_path(data.path(), &id("b"))?)?;
        let other = serde_json::to_string(&topic("newer"))?;
        store.set_sync_value(super::super::ACTIVE_CONVERSATION_KEY, &other)?;
        drop(store);
        let next = host(data.path());
        let newer = ActiveView::Conversation(topic("newer"));
        assert_eq!(open(&next), (Some(id("b")), Some(newer)));
        assert!(next.restore.is_none());
        Ok(())
    }

    #[test]
    fn a_link_calls_the_restore_off() -> TestResult {
        for (account, name) in [("b", "plans"), ("b", "other"), ("a", "plans")] {
            let data = two_accounts()?;
            save(
                data.path(),
                SavedPlace {
                    account: id("b"),
                    view: Some(SavedView::Conversation(topic("plans"))),
                    top_message: Some(MessageId(40)),
                    selected_message: Some(MessageId(41)),
                },
            )?;
            let mut next = host(data.path());
            assert!(next.restore.is_some());
            let link = format_deep_link(&DeepLinkTarget::ChannelTopic {
                account_id: id(account).0,
                channel_id: 5,
                topic: name.to_owned(),
            });
            assert!(next.handle_incoming_url(&link));
            next.poll_once();
            let linked = ActiveView::Conversation(topic(name));
            assert_eq!(open(&next), (Some(id(account)), Some(linked)));
            assert!(next.restore.is_none());
            assert_eq!(next.view.take_frame_commands().reveal_row, None);
            assert_eq!(next.view.selected_message(), None);
        }
        Ok(())
    }

    /// The end of a browser sign-in has nothing to do with the place, and the place does not hide
    /// what is said about it.
    #[test]
    fn a_sign_in_link_leaves_the_place_alone() -> TestResult {
        let data = two_accounts()?;
        save(
            data.path(),
            SavedPlace {
                account: id("b"),
                view: Some(SavedView::Unread),
                top_message: None,
                selected_message: None,
            },
        )?;
        let mut next = host(data.path());
        let handled = next.handle_incoming_url("zulip://login?otp_encrypted_api_key=00");
        assert!(!handled);
        let error = next.view.login.sso_error.clone();
        next.poll_once();
        assert_eq!(next.view.login.sso_error, error);
        assert_eq!(open(&next), (Some(id("b")), Some(ActiveView::Unread)));
        Ok(())
    }

    #[test]
    fn a_scripted_scene_saves_nothing() -> TestResult {
        let data = two_accounts()?;
        let mut scene = host(data.path());
        scene.offline_scene = true;
        scene.shutdown();
        assert!(!data.path().join(AppSettings::FILE_NAME).exists());
        Ok(())
    }
}
