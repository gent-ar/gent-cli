use gent_types::MAX_PROJECTION_WINDOW_EVENTS;
use rusqlite::params;

use crate::SqliteLedger;

const ENTRIES_PER_QUESTION: u64 = 10;

fn imported(entries: u64) -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = OFF; BEGIN; INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'claude', 'conversation'); INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) VALUES ('historical-import:run', 'conversation', 'run', 1, 'completed', 1);")
        .unwrap();
    for entry in 1..=entries {
        let kind = if entry % ENTRIES_PER_QUESTION == 1 {
            "userMessage"
        } else {
            "assistantMessage"
        };
        let payload = serde_json::json!({"cursor": entry, "eventId": format!("event-{entry}"), "turnId": "historical-import:run", "runId": "run", "kind": kind, "text": "x", "isPartial": 0});
        connection
            .execute(
                "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES ('conversation', ?1, 'transcript', ?2)",
                params![format!("source-{entry}"), payload.to_string()],
            )
            .unwrap();
    }
    connection
        .execute_batch("COMMIT; PRAGMA foreign_keys = ON;")
        .unwrap();
    drop(connection);
    ledger
}

#[test]
fn an_import_opens_at_its_latest_questions_and_pages_back_to_its_first_entry() {
    let ledger = imported(100);
    let mut before = None;
    let mut starts = Vec::new();
    loop {
        let page = ledger
            .conversation_turn_cursors("conversation", before, 4)
            .unwrap();
        starts.push(
            page.turns
                .iter()
                .map(|turn| turn.first_projection_cursor)
                .collect::<Vec<_>>(),
        );
        before = page.next_before_cursor;
        if before.is_none() {
            break;
        }
    }
    assert_eq!(
        starts,
        [vec![91, 81, 71, 61], vec![51, 41, 31, 21], vec![11, 1]]
    );
}

#[test]
fn a_window_inside_an_import_carries_none_of_its_earlier_entries() {
    let ledger = imported(100);
    let carry = ledger.projection_window_carry("conversation", 61).unwrap();
    assert!(carry.events.is_empty(), "{:?}", carry.events);
    assert_eq!(carry.last_turn.unwrap().turn_id, "historical-import:run");
}

#[test]
fn an_import_larger_than_one_window_still_opens_at_its_latest_questions() {
    let entries = u64::from(MAX_PROJECTION_WINDOW_EVENTS) + 1000;
    let page = imported(entries)
        .conversation_turn_cursors("conversation", None, 20)
        .unwrap();
    assert_eq!(page.turns.len(), 20);
    assert_eq!(page.next_before_cursor, Some(entries - 199));
}
