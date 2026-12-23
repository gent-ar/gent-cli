use std::collections::BTreeMap;

use gent_types::ConversationListItem;

use super::window_title;
use crate::terminal::{
    ConversationMetadata, UiState,
    inline_tests::{mid_turn, state, status},
    inline_tests_live::permission_state,
};

fn untitled() -> UiState {
    UiState::new(vec![ConversationListItem {
        conversation_id: "c1".into(),
        run_count: 1,
    }])
}

#[test]
fn an_idle_conversation_shows_its_title() {
    let idle = state(Vec::new(), Vec::new(), status(false, false, false));
    assert_eq!(window_title(&idle), "Fix the inventory");
}

#[test]
fn a_running_turn_puts_a_braille_mark_before_the_title() {
    assert_eq!(window_title(&mid_turn()), "⠂ Fix the inventory");
}

#[test]
fn a_turn_that_waits_for_the_user_carries_no_mark() {
    assert_eq!(window_title(&permission_state()), "Fix the inventory");
    let asked = state(Vec::new(), Vec::new(), status(true, true, false));
    assert_eq!(window_title(&asked), "Fix the inventory");
}

#[test]
fn without_a_named_conversation_the_title_is_gent() {
    assert_eq!(window_title(&UiState::new(Vec::new())), "Gent");
    assert_eq!(window_title(&untitled()), "Gent");
}

#[test]
fn control_characters_never_reach_the_terminal() {
    let metadata = ConversationMetadata {
        title: Some("Fix\u{7}\u{1b}]0;x\u{9c}\r\n it".into()),
        ..ConversationMetadata::default()
    };
    let named = untitled().with_metadata(BTreeMap::from([("c1".to_owned(), metadata)]));
    assert_eq!(window_title(&named), "Fix]0;x it");
}
