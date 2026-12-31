//! The windows on [`AppHost`]: the main one, and one for each Organization the user opened in a
//! window of its own.
//!
//! All windows share one host, so there is one store, one supervisor, and one event channel per
//! Account however many windows show it. What differs from window to window is a [`WindowState`].
//! The host's own fields hold that of the window whose turn it is. Rune calls
//! [`AppHost::enter_window`] before each turn of a window and [`AppHost::leave_window`] after it,
//! and between turns the host's fields are the main window's.

use std::mem;
use std::time::Instant;

use rune::WindowHandle;
use zmodel::{AccountId, AccountState, ActiveView, AppState, MessageId, ModelInput, UiAction};
use zui::PiluzViewState;

use super::{AppHost, Seek, WakeupTimer};

/// The key Rune gives the first window.
pub const MAIN_WINDOW: &str = "main";

/// The title of the main window, and of a window whose Organization has no name.
pub const APP_TITLE: &str = "Piluz";

/// The key of the window of the Organization with the Account `id`.
pub fn window_key(id: &AccountId) -> String {
    format!("org-{id}")
}

/// What a window has to itself. The Drafts, the open Conversation, and everything else about an
/// Account are in the model, which the windows share.
pub(super) struct WindowState {
    pub(super) view: PiluzViewState,
    pub(super) active_account: Option<AccountId>,
    pub(super) focused: bool,
    pending_seen: Option<(AccountId, Vec<MessageId>, Instant)>,
    seen_wakeup: WakeupTimer<Instant>,
    seek: Option<Seek>,
}

impl WindowState {
    fn new(view: PiluzViewState, active_account: Option<AccountId>) -> Self {
        Self {
            view,
            active_account,
            focused: false,
            pending_seen: None,
            seen_wakeup: WakeupTimer::new(),
            seek: None,
        }
    }
}

/// The window of one Organization.
pub(super) struct SecondaryWindow {
    account_id: AccountId,
    title: String,
    /// `None` until Rune has taken the request to open it.
    handle: Option<WindowHandle>,
    /// The state of this window, or of the main one while it is this window's turn.
    pub(super) parked: WindowState,
}

/// What only a [`rune::Tx`] can do with a window, waiting for the next one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowRequest {
    /// Open a window with this key and title. Hand its handle to [`AppHost::window_opened`].
    Open { key: String, title: String },
    /// Bring the window with this key forward.
    Focus(String),
}

impl AppHost {
    /// Makes the state of the window `key` the host's, for a turn of that window. A window that is
    /// closing has none any more. It gets an empty one, so that its last events do not reach the
    /// main window.
    pub fn enter_window(&mut self, key: Option<&str>) {
        self.leave_window();
        let Some(key) = key.filter(|key| *key != MAIN_WINDOW) else {
            return;
        };
        if !self.secondary_windows.contains_key(key) {
            let view = PiluzViewState::default();
            self.closing_window = Some(Box::new(WindowState::new(view, None)));
        }
        self.window = Some(key.to_owned());
        self.swap_window_state();
    }

    /// Makes the main window's state the host's again.
    pub fn leave_window(&mut self) {
        if self.window.is_some() {
            self.swap_window_state();
            self.window = None;
            self.closing_window = None;
        }
    }

    /// Exchanges the host's window state with the one parked for `self.window`.
    fn swap_window_state(&mut self) {
        let key = self.window.as_deref().unwrap_or_default();
        let parked = match &mut self.closing_window {
            Some(closing) => &mut **closing,
            None => match self.secondary_windows.get_mut(key) {
                Some(window) => &mut window.parked,
                None => return,
            },
        };
        mem::swap(&mut self.view, &mut parked.view);
        mem::swap(
            &mut self.app_state.active_account,
            &mut parked.active_account,
        );
        mem::swap(&mut self.window_focused, &mut parked.focused);
        mem::swap(&mut self.pending_seen, &mut parked.pending_seen);
        mem::swap(&mut self.seen_wakeup, &mut parked.seen_wakeup);
        mem::swap(&mut self.seek, &mut parked.seek);
    }

    /// Runs `f` with the state of the window `key`, or of the main window for `None`.
    pub(super) fn in_window<T>(&mut self, key: Option<&str>, f: impl FnOnce(&mut Self) -> T) -> T {
        if self.window.as_deref() == key {
            return f(self);
        }
        let here = self.window.clone();
        self.enter_window(key);
        let result = f(self);
        self.enter_window(here.as_deref());
        result
    }

    /// Runs `f` with the state of each open window, the main one first.
    pub(super) fn for_each_window(&mut self, mut f: impl FnMut(&mut Self)) {
        self.in_window(None, &mut f);
        let keys: Vec<String> = self.secondary_windows.keys().cloned().collect();
        for key in keys {
            // `f` may have closed it.
            if self.secondary_windows.contains_key(&key) {
                self.in_window(Some(&key), &mut f);
            }
        }
    }

    /// The states of the windows whose turn it is not.
    pub(super) fn parked_windows(&self) -> impl Iterator<Item = &WindowState> {
        self.secondary_windows.values().map(|w| &w.parked)
    }

    /// Whether a window shows the Account `id`.
    pub(super) fn is_shown(&self, id: &AccountId) -> bool {
        self.app_state.active_account.as_ref() == Some(id)
            || self
                .parked_windows()
                .any(|w| w.active_account.as_ref() == Some(id))
    }

    pub(super) fn shown_accounts(&self) -> std::collections::BTreeSet<AccountId> {
        self.app_state
            .active_account
            .iter()
            .chain(
                self.parked_windows()
                    .filter_map(|w| w.active_account.as_ref()),
            )
            .cloned()
            .collect()
    }

    /// Whether a window shows the results of an all-Organizations search.
    pub(super) fn shows_all_orgs_search(&self) -> bool {
        let searches = |a: &AccountState| {
            matches!(
                a.active_view,
                Some(ActiveView::AllOrganizationsSearch { .. })
            )
        };
        let mut accounts = self.app_state.accounts.iter();
        accounts.any(|a| searches(a) && self.is_shown(&a.id))
    }

    /// Whether the user looks at the Account `id` in a focused window.
    pub(super) fn is_watched(&self, id: &AccountId) -> bool {
        let watched = |focused: bool, view: &PiluzViewState, active: &Option<AccountId>| {
            focused && !view.login.open && active.as_ref() == Some(id)
        };
        watched(
            self.window_focused,
            &self.view,
            &self.app_state.active_account,
        ) || self
            .parked_windows()
            .any(|w| watched(w.focused, &w.view, &w.active_account))
    }

    /// Whether somebody a window shows went idle or offline since its view was projected.
    pub(super) fn shown_presence_changed(&self) -> bool {
        self.view.presence_status_changed(&self.app_state)
            || self
                .parked_windows()
                .any(|w| w.view.presence_status_changed(&self.app_state))
    }

    /// The views of the windows that show the Account `id`.
    pub(super) fn views_of(&mut self, id: &AccountId) -> impl Iterator<Item = &mut PiluzViewState> {
        let parked = self.secondary_windows.values_mut().map(|w| &mut w.parked);
        let parked = parked.map(|w| (&w.active_account, &mut w.view));
        std::iter::once((&self.app_state.active_account, &mut self.view))
            .chain(parked)
            .filter(move |(active, _)| active.as_ref() == Some(id))
            .map(|(_, view)| view)
    }

    /// Changes whenever the message list of any window does.
    pub(super) fn messages_versions(&self) -> u64 {
        self.parked_windows()
            .map(|w| w.view.messages_version)
            .fold(self.view.messages_version, u64::wrapping_add)
    }

    /// The key of the window that belongs to the Account `id`, if it is open.
    pub(super) fn window_of(&self, id: &AccountId) -> Option<String> {
        let key = window_key(id);
        self.secondary_windows.contains_key(&key).then_some(key)
    }

    /// Runs `f` with the state of a window that shows the Account `id`, the main one if it does.
    /// Returns `None` when no window shows it.
    pub(super) fn in_window_showing<T>(
        &mut self,
        id: &AccountId,
        f: impl FnOnce(&mut Self) -> T,
    ) -> Option<T> {
        let shows_it = |h: &mut Self| h.app_state.active_account.as_ref() == Some(id);
        if self.in_window(None, shows_it) {
            return Some(self.in_window(None, f));
        }
        let key = self.window_of(id)?;
        Some(self.in_window(Some(&key), f))
    }

    /// Shows the Account `id` and runs `f` with the state of the window it is in then: this window
    /// if it shows the Account already, else the Account's own window, else the main one, which
    /// switches to it. Another window than this one comes forward.
    pub(super) fn show_account(&mut self, id: &AccountId, f: impl FnOnce(&mut Self)) {
        let own = self.window_of(id);
        if self.app_state.active_account.as_ref() == Some(id) || own == self.window {
            self.select_account(id.clone());
            return f(self);
        }
        self.request_focus(own.as_deref());
        self.in_window(own.as_deref(), |host| {
            host.view.close_login();
            host.view.close_dialogs();
            host.view.leave_sidebar();
            host.select_account(id.clone());
            f(host);
        });
    }

    /// Shows the text typed in one of the windows `acted_in`, each with the Account it showed, in
    /// the others with the same Account.
    pub(super) fn share_typed_text(&mut self, acted_in: &[(Option<String>, Option<AccountId>)]) {
        if self.secondary_windows.is_empty() {
            return;
        }
        self.for_each_window(|host| {
            let mut latest = acted_in.iter().rev();
            let typed_in = latest.find(|(_, account)| *account == host.app_state.active_account);
            if typed_in.is_some_and(|(window, _)| *window != host.window) {
                host.view.adopt_typed_text(&host.app_state);
            }
        });
    }

    /// Runs the all-Organizations searches on screen whose results changed. The model puts off
    /// those of every Account but the active one, which is the main window's.
    pub(super) fn resume_shown_all_org_searches(&mut self) {
        if self.secondary_windows.is_empty() {
            return;
        }
        self.for_each_window(|host| {
            if let Some(acct) = host.app_state.active()
                && acct.all_org_search_stale
            {
                let resume = UiAction::SelectAccount(acct.id.clone());
                host.reduce_and_run(ModelInput::Ui(resume));
            }
        });
    }

    /// Has the window `key` brought forward, or the main one for `None`.
    pub(super) fn request_focus(&mut self, key: Option<&str>) {
        // With the main window alone there is nothing to choose from.
        if !self.secondary_windows.is_empty() {
            let key = key.unwrap_or(MAIN_WINDOW).to_owned();
            self.window_requests.push(WindowRequest::Focus(key));
        }
    }

    /// Opens a window for the Organization with the Account `id`, or brings the one it has forward.
    pub(super) fn request_window(&mut self, id: &AccountId) {
        if self.app_state.account(id).is_none() {
            return;
        }
        let key = window_key(id);
        let closed = |w: &SecondaryWindow| w.handle.as_ref().is_some_and(WindowHandle::is_closed);
        if self.secondary_windows.get(&key).is_some_and(closed) {
            self.forget_window(&key);
        }
        if self.secondary_windows.contains_key(&key) {
            return self.request_focus(Some(&key));
        }
        let title = window_title(&self.app_state, id);
        let view = self.in_window(None, |host| host.view.for_new_window());
        self.secondary_windows.insert(
            key.clone(),
            SecondaryWindow {
                account_id: id.clone(),
                title: title.clone(),
                handle: None,
                parked: WindowState::new(view, Some(id.clone())),
            },
        );
        self.in_window(Some(&key), |host| {
            host.view.sync_from_app_state(&host.app_state);
        });
        self.media.mark_dirty();
        self.window_requests
            .push(WindowRequest::Open { key, title });
    }

    /// Whether an Organization's window is about to come forward, rather than the main one.
    pub fn focuses_secondary_window(&self) -> bool {
        let secondary =
            |r: &WindowRequest| matches!(r, WindowRequest::Focus(k) if k != MAIN_WINDOW);
        self.window_requests.iter().any(secondary)
    }

    /// What the caller has to do with a [`rune::Tx`], in order.
    pub fn take_window_requests(&mut self) -> Vec<WindowRequest> {
        mem::take(&mut self.window_requests)
    }

    /// Keeps the handle of the window `key`, which Rune is about to open.
    pub fn window_opened(&mut self, key: &str, handle: WindowHandle) {
        match self.secondary_windows.get_mut(key) {
            Some(window) => window.handle = Some(handle),
            // Its Account was removed since.
            None => handle.close(),
        }
    }

    /// Forgets the window `key`, which closed or could not open. What was typed in it goes to the
    /// Drafts first. The messages it had seen are not marked read any more. The other windows, and
    /// the work behind them, go on.
    pub fn window_closed(&mut self, key: &str) {
        if self.shut_down || !self.secondary_windows.contains_key(key) {
            self.forget_window(key);
            return;
        }
        self.drain_all_windows();
        self.in_window(Some(key), |host| {
            let _ = host.dispatch_deferred_intents();
        });
        self.in_window(None, Self::collect_shared_requests);
        self.forget_window(key);
        self.sync_windows();
    }

    /// Drops the state of the window `key`. When it is that window's turn, the host's state is the
    /// main window's afterwards.
    fn forget_window(&mut self, key: &str) -> Option<SecondaryWindow> {
        if self.window.as_deref() == Some(key) {
            self.leave_window();
        }
        let mut window = self.secondary_windows.remove(key)?;
        window.parked.seen_wakeup.cancel();
        Some(window)
    }

    /// Closes the window of the Account `id`, which is being removed.
    pub(super) fn close_window_of(&mut self, id: &AccountId) {
        self.close_secondary(&window_key(id));
    }

    fn close_secondary(&mut self, key: &str) {
        self.window_requests.retain(|request| match request {
            WindowRequest::Open { key: k, .. } | WindowRequest::Focus(k) => k != key,
        });
        let handle = self.forget_window(key).and_then(|window| window.handle);
        if let Some(handle) = handle {
            handle.close();
        }
    }

    /// Closes every window but the main one.
    pub(super) fn close_secondary_windows(&mut self) {
        let keys: Vec<String> = self.secondary_windows.keys().cloned().collect();
        for key in keys {
            self.close_secondary(&key);
        }
    }

    /// Drops the messages every window has waiting to be marked read, and their timers.
    pub(super) fn clear_all_pending_seen(&mut self) {
        self.clear_pending_seen();
        for window in self.secondary_windows.values_mut() {
            window.parked.pending_seen = None;
            window.parked.seen_wakeup.cancel();
            window.parked.view.pending_seen_messages.clear();
        }
    }

    /// The title this window should get, if its Organization has another name than when it was
    /// last set.
    pub fn take_new_title(&mut self) -> Option<String> {
        let window = self.secondary_windows.get_mut(self.window.as_deref()?)?;
        let title = window_title(&self.app_state, &window.account_id);
        if title == window.title {
            return None;
        }
        window.title.clone_from(&title);
        Some(title)
    }

    /// Takes over what the user asked for in the other windows that the main one carries out, such
    /// as a sign-in or a changed setting. Returns whether that opened the login form. Runs with the
    /// main window's state.
    pub(super) fn collect_shared_requests(&mut self) -> bool {
        let mut sign_in = false;
        for window in self.secondary_windows.values_mut() {
            sign_in |= window.parked.view.hand_over_to_main(&mut self.view);
        }
        if sign_in {
            self.request_focus(None);
        }
        sign_in
    }

    /// Copies what all windows show alike from the main window's view to the others. Runs with the
    /// main window's state.
    pub(super) fn share_with_windows(&mut self) {
        for window in self.secondary_windows.values_mut() {
            window.parked.view.adopt_shared(&self.view);
        }
    }
}

/// The title of the window of the Account `id`: its Organization's name and the app's.
fn window_title(app: &AppState, id: &AccountId) -> String {
    match app.account(id).map(AccountState::organization_name) {
        Some(name) if !name.trim().is_empty() => format!("{name} - {APP_TITLE}"),
        _ => APP_TITLE.to_owned(),
    }
}
