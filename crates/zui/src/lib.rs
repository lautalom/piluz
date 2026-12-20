//! Rune views for Zune.
//!
//! The views read a [`ZuneViewState`], a display projection of [`zmodel::AppState`] that holds
//! no network clients, database handles, or secrets beyond the login form's own fields. User
//! intents are queued for `app` to drain: [`UiAction`]s for the reducer, a
//! [`LoginSubmission`], and URLs to open.
//!
//! [`view`] is generic over [`HasViewState`], so `app` can run it on `ZuneViewState` directly
//! or on a host type that owns one.

mod demo;
mod login;
mod render_doc;
mod state;
mod theme;
mod view;
mod widget;

#[cfg(test)]
mod tests;

pub use demo::{DEMO_REALM, demo_app_state, demo_live_app_state};
pub use state::{
    ChannelRow, ConversationView, DmRow, HasViewState, LoginFormState, LoginSubmission, MessageRow,
    OrgRailItem, ReactionPill, SIDEBAR_TOPIC_CAP, SidebarView, StatusView, TopicRow, ZuneViewState,
};
pub use view::view;
pub use zmodel::UiAction;
