use zmodel::{
    ActiveView, ChannelId, ConversationKey, DraftKey, DraftText, ModelInput, UiAction, reduce,
};

use crate::composer::ComposerMode;
use crate::demo::demo_daily_driver_app_state;
use crate::tests::Live;

const DESIGN: ChannelId = ChannelId(9);

fn topic(name: &str) -> ConversationKey {
    ConversationKey::channel_topic(DESIGN, name)
}

fn apply(live: &mut Live) -> Vec<UiAction> {
    let actions = crate::intent::test_support::drain_ui_actions(&mut live.rt.state);
    for action in &actions {
        reduce(&mut live.app, ModelInput::Ui(action.clone()));
    }
    live.sync();
    actions
}

fn with_drafts(drafts: &[(DraftKey, &str)]) -> Live {
    let mut live = Live::new(demo_daily_driver_app_state());
    live.change(|acct| {
        for (key, text) in drafts {
            acct.drafts
                .insert(key.clone(), DraftText((*text).to_owned()));
        }
        acct.draft_revision += 1;
    });
    live
}

fn drafts_row(live: &Live, name: &str) -> usize {
    live.rt.find_all_by_role("button", name).len()
}

#[test]
fn a_draft_in_a_topic_that_does_not_exist_yet_can_be_found_and_opened() {
    let unseen = topic("rollback plan");
    let text = "first line\n\nsecond line";
    let mut live = with_drafts(&[(DraftKey::Conversation(unseen.clone()), text)]);
    assert_eq!(drafts_row(&live, "Drafts, 1 message"), 1);

    live.rt.click("view-drafts");
    assert_eq!(apply(&mut live), [UiAction::OpenView(ActiveView::Drafts)]);
    assert!(live.rt.find("composer").is_none(), "no reply composer");
    assert_eq!(
        drafts_row(&live, "#design › rollback plan, first line second line"),
        1
    );

    live.rt.click("draft-0");
    apply(&mut live);
    assert_eq!(live.rt.state.conversation.key, Some(unseen));
    assert_eq!(live.rt.state.composer.body.text, text);
    assert!(live.rt.find("view-drafts").is_none(), "it is open now");
}

#[test]
fn typing_adds_no_row_until_the_conversation_is_left() {
    let mut live = Live::new(demo_daily_driver_app_state());
    live.rt.update(|v, _tx| {
        v.composer.body.replace_text("half a thought");
        v.collect_composer_edits();
    });
    apply(&mut live);
    assert!(live.rt.find("view-drafts").is_none());

    live.change(|acct| acct.set_active_view(Some(ActiveView::Unread)));
    assert_eq!(drafts_row(&live, "Drafts, 1 message"), 1);
}

#[test]
fn a_message_for_a_topic_without_a_name_opens_in_the_new_topic_composer() {
    let mut live = with_drafts(&[(DraftKey::NewTopic { channel_id: DESIGN }, "launch notes")]);
    live.rt.click("view-drafts");
    apply(&mut live);
    assert_eq!(drafts_row(&live, "#design › New topic, launch notes"), 1);
    live.rt.click("draft-0");
    assert!(matches!(
        &live.rt.state.composer.mode,
        Some(ComposerMode::NewTopic { channel_id: DESIGN, channel_name }) if channel_name == "design"
    ));
    assert_eq!(live.rt.state.composer.body.text, "launch notes");
}

#[test]
fn blank_drafts_do_not_count_and_an_empty_list_says_so() {
    let mut live = with_drafts(&[(DraftKey::Conversation(topic("mockups")), " \n ")]);
    assert!(live.rt.find("view-drafts").is_none());
    live.change(|acct| acct.set_active_view(Some(ActiveView::Drafts)));
    assert!(live.rt.find("drafts-empty").is_some());
    assert_eq!(drafts_row(&live, "Drafts"), 1);
}

#[test]
fn debug_output_leaves_out_topics_and_text() {
    let live = with_drafts(&[(DraftKey::Conversation(topic("secret plan")), "secret text")]);
    assert_eq!(live.rt.state.draft_rows.len(), 1);
    let shown = format!("{:?}", live.rt.state);
    assert!(!shown.contains("secret"), "{shown}");
}
