//! The life of an all-Organizations search: it reads the cache of every Account at once, asks the
//! server of each connected one, and merges what comes back.
//!
//! The Account whose view shows the search is its viewer. Every Organization has its own Channel
//! and user IDs, so the query is parsed again for each. A server is asked once per search, and again
//! only after its Account was disconnected; a change to a result reads the caches again.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use zapi::{GetMessagesQuery, MessageDto};

use crate::pages::LiveChange;
use crate::reduce::replay_over;
use crate::{
    AccountId, AccountState, ActiveView, AppState, ConnectionState, CrossOrgHit, Effect, MessageId,
    MessageView, ServerSearch, parse_search_query,
};

/// The most results an all-Organizations search shows, over all Accounts.
pub const ALL_ORGS_SEARCH_LIMIT: usize = 200;

/// The most results it asks each server for. The newest ones overall can all be from one
/// Organization, so a lower number would leave gaps between them.
pub const ALL_ORGS_SERVER_LIMIT: u32 = 200;

/// Names one all-Organizations search, so that answers to an earlier one can be told apart.
#[derive(Clone, PartialEq, Eq)]
pub struct AllOrgSearch {
    /// The Account whose view shows the results.
    pub viewer: AccountId,
    pub query: String,
    /// [`AccountState::all_org_generation`] of the viewer when the search started.
    pub generation: u64,
}

impl fmt::Debug for AllOrgSearch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AllOrgSearch")
            .field("viewer", &self.viewer)
            .field("query_len", &self.query.len())
            .field("generation", &self.generation)
            .finish()
    }
}

impl AllOrgSearch {
    /// The search on screen in `acct`.
    fn of(acct: &AccountState) -> Option<Self> {
        let Some(ActiveView::AllOrganizationsSearch { query }) = &acct.active_view else {
            return None;
        };
        Some(Self {
            viewer: acct.id.clone(),
            query: query.clone(),
            generation: acct.all_org_generation,
        })
    }

    /// The viewer, if this is still the search in its view.
    pub fn viewer<'a>(&self, state: &'a AppState) -> Option<&'a AccountState> {
        state
            .account(&self.viewer)
            .filter(|a| Self::of(a).as_ref() == Some(self))
    }

    fn viewer_mut<'a>(&self, state: &'a mut AppState) -> Option<&'a mut AccountState> {
        state
            .account_mut(&self.viewer)
            .filter(|a| Self::of(a).as_ref() == Some(self))
    }
}

/// Starts a new search in the view of `acct`, which [`run_due`] runs.
pub(crate) fn start(acct: &mut AccountState) {
    acct.clear_feed(true);
    acct.all_org_generation += 1;
    acct.all_org_search_stale = true;
}

/// Runs the search of the active Account if it is new or something about it changed. The others are
/// off the screen, so theirs run once those Accounts are active. Call it after the effects that
/// change a cache, which the search reads.
pub(crate) fn run_due(state: &mut AppState, fx: &mut Vec<Effect>) {
    let Some(id) = &state.active_account else {
        return;
    };
    let id = id.clone();
    let Some(viewer) = state.account_mut(&id) else {
        return;
    };
    if !std::mem::take(&mut viewer.all_org_search_stale) {
        return;
    }
    let Some(search) = AllOrgSearch::of(viewer) else {
        return;
    };
    fx.push(Effect::SearchAllOrganizations {
        search: search.clone(),
        reread: viewer.all_org_found.iter().cloned().collect(),
    });
    let mut servers = std::mem::take(&mut viewer.all_org_servers);
    for org in &mut state.accounts {
        let server = servers
            .entry(org.id.clone())
            .or_insert(ServerSearch::Offline);
        if *server == ServerSearch::Offline && org.connection == ConnectionState::Connected {
            *server = ask(org, &search, fx);
        }
    }
    if let Some(viewer) = state.account_mut(&id) {
        viewer.all_org_servers = servers;
    }
}

/// Sends `search` to the server of `org`, unless nothing there can match.
fn ask(org: &mut AccountState, search: &AllOrgSearch, fx: &mut Vec<Effect>) -> ServerSearch {
    let parsed = parse_search_query(&search.query, org);
    // An operator without a value is dropped. With nothing left, every message would match.
    let terms = parsed
        .cross_org_terms()
        .filter(|_| !parsed.terms.is_empty());
    let Some(terms) = terms else {
        return ServerSearch::Done;
    };
    let mut query = GetMessagesQuery::newest(terms, ALL_ORGS_SERVER_LIMIT);
    query.allow_empty_topic_name = org.feature_level >= 334;
    org.page_fetches
        .begin_all_org_search(&search.viewer, search.generation);
    fx.push(Effect::Request {
        account: org.id.clone(),
        request: crate::AccountRequest::FetchAllOrgSearch {
            search: search.clone(),
            query,
        },
    });
    ServerSearch::Waiting
}

/// Marks every search that shows a result `is_changed` picks, and runs the one on screen again.
pub(crate) fn refresh(
    state: &mut AppState,
    is_changed: impl Fn(&CrossOrgHit) -> bool,
    fx: &mut Vec<Effect>,
) {
    for acct in &mut state.accounts {
        acct.all_org_search_stale |= acct.all_org_hits.iter().any(&is_changed);
    }
    run_due(state, fx);
}

/// Leaves it to the cache of `account` whether the messages `ids`, which were edited or moved, still
/// match. A server found them as they were. When the cache cannot apply an operator of the query,
/// they stay.
pub(crate) fn forget_edited(state: &mut AppState, account: &AccountId, ids: &[MessageId]) {
    for index in 0..state.accounts.len() {
        let Some(search) = AllOrgSearch::of(&state.accounts[index]) else {
            continue;
        };
        let decides = state
            .account(account)
            .is_some_and(|org| !parse_search_query(&search.query, org).ignored_operators);
        if decides {
            let found = &mut state.accounts[index].all_org_found;
            found.retain(|(id, message)| id != account || !ids.contains(message));
        }
    }
}

/// Has the server of `account` asked again for every search it owes an answer, once it can be
/// reached. `lost` picks the answers and requests on their way that no longer count.
pub(crate) fn server_is_back(
    state: &mut AppState,
    account: &AccountId,
    lost: impl Fn(ServerSearch) -> bool,
    fx: &mut Vec<Effect>,
) {
    if state.account(account).is_none() {
        return;
    }
    for acct in &mut state.accounts {
        if AllOrgSearch::of(acct).is_none() {
            continue;
        }
        let server = acct
            .all_org_servers
            .entry(account.clone())
            .or_insert(ServerSearch::Offline);
        if server.uses_cache() || lost(*server) {
            *server = ServerSearch::Offline;
            acct.all_org_search_stale = true;
        }
    }
    run_due(state, fx);
}

/// Takes what the caches had. `reread` names the server results the caches were asked for by ID: one
/// that is missing from `hits` is gone. A server result that arrived after `search` was sent to the
/// caches is newer than their copy of it.
pub(crate) fn cache_searched(
    state: &mut AppState,
    search: &AllOrgSearch,
    mut hits: Vec<CrossOrgHit>,
    reread: Vec<(AccountId, MessageId)>,
    mut skipped: Vec<AccountId>,
) {
    hits.retain(|h| state.account(&h.account_id).is_some());
    skipped.retain(|id| state.account(id).is_some());
    let Some(viewer) = search.viewer_mut(state) else {
        return;
    };
    let mut merged: BTreeMap<_, _> = hits.into_iter().map(|h| (h.key(), h)).collect();
    let reread: BTreeSet<_> = reread.into_iter().collect();
    for shown in std::mem::take(&mut viewer.all_org_hits) {
        let key = shown.key();
        let is_current = skipped.contains(&shown.account_id) || !reread.contains(&key);
        if viewer.all_org_found.contains(&key) && is_current {
            merged.insert(key, shown);
        }
    }
    viewer.all_org_skipped = skipped;
    show(state, search, merged.into_values().collect());
}

/// Takes the answer of the server of `account` and stores its messages in that Account's cache.
pub(crate) fn server_answered(
    state: &mut AppState,
    account: AccountId,
    search: &AllOrgSearch,
    mut messages: Vec<MessageDto>,
    fx: &mut Vec<Effect>,
) {
    let is_current = search.viewer(state).is_some();
    let Some(org) = state.account_mut(&account) else {
        return;
    };
    let changes = org
        .page_fetches
        .finish_all_org_search(&search.viewer, search.generation);
    if !is_current {
        return;
    }
    replay_over(org, &changes, &mut messages);
    let cache_decides = !parse_search_query(&search.query, org).ignored_operators;
    let edited_since_asked: BTreeSet<MessageId> = changes
        .iter()
        .filter(|_| cache_decides)
        .flat_map(LiveChange::text_or_place_changed)
        .collect();
    let mut views = Vec::with_capacity(messages.len());
    let mut learned = false;
    for dto in &messages {
        learned |= org.learn_names_from_message(dto);
        views.extend(MessageView::from_dto(dto, &org.realm_url));
    }
    if learned {
        crate::reduce::persist_sidebar(org, crate::SidebarChange::RequestSnapshot, fx);
    }
    let Some(viewer) = search.viewer_mut(state) else {
        return;
    };
    viewer
        .all_org_servers
        .insert(account.clone(), ServerSearch::Done);
    let mut merged: BTreeMap<_, _> = std::mem::take(&mut viewer.all_org_hits)
        .into_iter()
        .map(|h| (h.key(), h))
        .collect();
    // What it found before and does not find now is gone.
    viewer.all_org_found.retain(|key| {
        let keep = key.0 != account;
        if !keep {
            merged.remove(key);
        }
        keep
    });
    for message in views.iter().filter(|m| !edited_since_asked.contains(&m.id)) {
        let hit = CrossOrgHit {
            account_id: account.clone(),
            message: message.clone(),
        };
        viewer.all_org_found.insert(hit.key());
        merged.insert(hit.key(), hit);
    }
    show(state, search, merged.into_values().collect());
    if !messages.is_empty() {
        fx.push(Effect::PersistMessages {
            account,
            messages,
            views,
        });
    }
    if !edited_since_asked.is_empty()
        && let Some(viewer) = search.viewer_mut(state)
    {
        viewer.all_org_search_stale = true;
        run_due(state, fx);
    }
}

/// The server of `account` refused `search` or did not answer, so the cache has to do.
pub(crate) fn server_failed(
    state: &mut AppState,
    account: &AccountId,
    search: &AllOrgSearch,
    fx: &mut Vec<Effect>,
) {
    let Some(org) = state.account_mut(account) else {
        return;
    };
    org.page_fetches
        .fail_all_org_search(&search.viewer, search.generation);
    let left_out = parse_search_query(&search.query, org).ignored_operators;
    let Some(viewer) = search.viewer_mut(state) else {
        return;
    };
    viewer
        .all_org_servers
        .insert(account.clone(), ServerSearch::Failed);
    viewer.feed_loading = viewer.awaits_all_org_servers();
    if left_out {
        // `show` left the cached results out.
        viewer.all_org_search_stale = true;
        run_due(state, fx);
    }
}

/// Shows the newest [`ALL_ORGS_SEARCH_LIMIT`] of `hits`. When the cache of an Account cannot apply an
/// operator of the query, its matches are wrong and its server's are right, so its cached ones are
/// shown only when the server gives no answer.
fn show(state: &mut AppState, search: &AllOrgSearch, mut hits: Vec<CrossOrgHit>) {
    let Some(viewer) = search.viewer(state) else {
        return;
    };
    let from_server_only: BTreeSet<AccountId> = state
        .accounts
        .iter()
        .filter(|org| !viewer.all_org_server(&org.id).uses_cache())
        .filter(|org| parse_search_query(&search.query, org).ignored_operators)
        .map(|org| org.id.clone())
        .collect();
    let Some(viewer) = search.viewer_mut(state) else {
        return;
    };
    let found = &mut viewer.all_org_found;
    hits.retain(|h| !from_server_only.contains(&h.account_id) || found.contains(&h.key()));
    hits.sort_by(|a, b| b.order().cmp(&a.order()));
    hits.truncate(ALL_ORGS_SEARCH_LIMIT);
    let shown: BTreeSet<_> = hits.iter().map(CrossOrgHit::key).collect();
    found.retain(|key| shown.contains(key));
    viewer.all_org_hits = hits;
    viewer.feed_loading = viewer.awaits_all_org_servers();
}

/// Takes the Account `id`, which is gone, out of the search of `acct`. One off the screen that lost
/// results runs again when its Account is active: they may have kept older ones out.
pub(crate) fn forget_account(acct: &mut AccountState, id: &AccountId, is_active: bool) {
    let before = acct.all_org_hits.len();
    acct.all_org_hits.retain(|h| &h.account_id != id);
    acct.all_org_skipped.retain(|a| a != id);
    acct.all_org_found.retain(|(a, _)| a != id);
    let server = acct.all_org_servers.remove(id);
    if AllOrgSearch::of(acct).is_none() {
        return;
    }
    if server == Some(ServerSearch::Waiting) {
        acct.feed_loading = acct.awaits_all_org_servers();
    }
    acct.all_org_search_stale |= acct.all_org_hits.len() < before && !is_active;
}
