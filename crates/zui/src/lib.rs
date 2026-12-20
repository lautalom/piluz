//! Rune views for Zune.
//!
//! The views read a [`ZuneViewState`], a display projection of [`zmodel::AppState`] that holds
//! no network clients, database handles, or secrets. User intents are queued as
//! [`UiAction`]s for `app` to feed back into the reducer.

mod state;
mod theme;
mod view;

pub use state::{
    ChannelRow, ConversationView, DmRow, MessageRow, OrgRailItem, SidebarView, StatusView,
    TopicRow, ZuneViewState,
};
pub use view::view;
pub use zmodel::UiAction;
