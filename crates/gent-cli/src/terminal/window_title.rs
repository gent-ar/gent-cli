use super::{
    render::{selected_title, title_for},
    state::UiState,
};

const WORKING: &str = "\u{2802} ";

pub(super) fn window_title(state: &UiState) -> String {
    let named = state.selected().is_some_and(|item| {
        title_for(state, &item.conversation_id).is_some() || !state.selected_transcript().is_empty()
    });
    let title = if named {
        selected_title(state)
    } else {
        "Gent".into()
    };
    let title = title
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    if state.turn_active() && !waits_for_the_user(state) {
        format!("{WORKING}{title}")
    } else {
        title
    }
}

fn waits_for_the_user(state: &UiState) -> bool {
    state.selected_pending_permission().is_some()
        || state.selected_status().is_some_and(|status| {
            status
                .runs
                .iter()
                .filter_map(|run| run.live_status.as_ref())
                .any(|live| live.status.needs_attention())
        })
}

#[cfg(test)]
#[path = "window_title_tests.rs"]
mod tests;
