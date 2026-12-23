use gent_types::ConversationListItem;

use super::{LiveClock, apply_command, live_tick};
use crate::{
    terminal::{
        TerminalPorts,
        state::{UiCommand, UiState},
    },
    terminal_record::TerminalRecord,
};

fn ports(mut record: TerminalRecord) -> TerminalPorts<'static> {
    TerminalPorts {
        request: Box::new(|_| Err(String::new())),
        refresh: Box::new(|_| Err(String::new())),
        render_template: Box::new(|_, _| Err(String::new())),
        list_documents: Box::new(|_| Err(String::new())),
        list_templates: Box::new(|| Err(String::new())),
        create_session: Box::new(|_| Err(String::new())),
        login: Box::new(|_| Err(String::new())),
        save_thinking: Box::new(|_| Ok(())),
        shown: Box::new(move |conversation_id: Option<&str>| record.show(conversation_id)),
        workspace_git: Box::new(|_| None),
        conversations: Box::new(|| Err(String::new())),
    }
}

#[test]
fn the_terminal_record_follows_a_switch_and_disappears_on_exit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .join("terminals")
        .join(format!("{}.json", std::process::id()));
    let recorded =
        || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();
    let mut state = UiState::new(
        ["one", "two"]
            .map(|id| ConversationListItem {
                conversation_id: id.into(),
                run_count: 1,
            })
            .to_vec(),
    );
    let mut ports = ports(TerminalRecord::new(directory.path()));
    let mut clock = LiveClock::new();
    live_tick(&mut state, &mut ports, &mut clock);
    assert_eq!(
        recorded(),
        serde_json::json!({"pid": std::process::id(), "conversationId": "one"})
    );
    apply_command(&mut state, &mut ports, UiCommand::SelectNext, &mut |_| {
        Ok(())
    })
    .unwrap();
    live_tick(&mut state, &mut ports, &mut clock);
    assert_eq!(recorded()["conversationId"], "two");
    drop(ports);
    assert!(!path.exists());
}
