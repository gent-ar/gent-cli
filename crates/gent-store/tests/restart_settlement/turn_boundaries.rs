use gent_ports::{AgentChatProjectionLedger, Ledger};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, ConversationActivityFact, HostEpoch, ToolPhase, TurnPhase,
};

use super::support::{child, conversation, ended, prompt_turn, record, scope, tool};

fn window_end(path: &std::path::Path, turn: &str) -> u64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT last_projection_cursor FROM agent_chat_projection_turns WHERE turn_id = ?1",
            [turn],
            |row| row.get(0),
        )
        .unwrap()
}

fn closed_after(ledger: &SqliteLedger, after: u64) -> Vec<(String, String, String)> {
    let conversation = AgentChatConversationId("conversation-old".into());
    let mut closed = Vec::new();
    let mut cursor = after;
    loop {
        let page = ledger
            .agent_chat_projection_page(&conversation, cursor, 100)
            .unwrap();
        for event in page.events {
            cursor = event.cursor;
            let activity = &event.payload["activity"];
            let id = activity["activity"]["toolUseId"]
                .as_str()
                .or(activity["workId"].as_str());
            let phase = activity["activity"]["phase"]
                .as_str()
                .or(activity["phase"].as_str());
            if let (Some(id), Some(phase)) = (id, phase) {
                closed.push((
                    id.to_owned(),
                    phase.to_owned(),
                    activity["turnId"].as_str().unwrap_or_default().to_owned(),
                ));
            }
        }
        if page.next_after_cursor.is_none() {
            closed.sort();
            return closed;
        }
    }
}

#[test]
fn restart_derives_old_row_ends_by_their_turn_without_writing_or_moving_the_window_end() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    conversation(&ledger, "old", 1);
    let turn = prompt_turn(&ledger, "old");
    record(
        &ledger,
        "old",
        &turn,
        1,
        vec![
            tool("old", &turn, 1, "command", ToolPhase::Started),
            child("old", &turn, "agent"),
            ConversationActivityFact::Terminal {
                scope: scope("old", &turn, 1),
                phase: TurnPhase::Ready,
                cause: None,
            },
        ],
    );
    let end = window_end(&path, &turn);
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();

    assert_eq!(window_end(&path, &turn), end);
    assert!(closed_after(&ledger, end).is_empty());
    assert_eq!(
        ended(&ledger, "old"),
        [
            ("agent".to_owned(), "Interrupted".to_owned()),
            ("command".to_owned(), "Failed".to_owned()),
        ]
    );
}
