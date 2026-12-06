use gent_ports::AgentChatProjectionLedger;
use gent_types::{
    AgentChatConversationId, MAX_PROJECTION_WINDOW_BYTES, MAX_PROJECTION_WINDOW_EVENTS,
};
use rusqlite::{StatementStatus, params};

use crate::SqliteLedger;

fn seed(ledger: &SqliteLedger, turns: &[(u64, usize)]) {
    seed_with_open(ledger, turns, turns.len());
}

fn seed_with_open(ledger: &SqliteLedger, turns: &[(u64, usize)], open: usize) {
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = OFF; BEGIN; INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'claude', 'conversation');")
        .unwrap();
    let mut ordinal = 0;
    for (index, (events, text_bytes)) in turns.iter().enumerate() {
        let turn = format!("turn-{}", index + 1);
        let phase = if index + 1 == turns.len() || index + 1 == open {
            "active"
        } else {
            "completed"
        };
        connection
            .execute(
                "INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) VALUES (?1, 'conversation', 'run', ?2, ?3, 1)",
                params![turn, index + 1, phase],
            )
            .unwrap();
        for _ in 0..*events {
            ordinal += 1;
            let payload = serde_json::json!({"cursor": ordinal, "eventId": format!("event-{ordinal}"), "turnId": turn, "runId": "run", "kind": "assistantMessage", "text": "x".repeat(*text_bytes), "isPartial": 0});
            connection
                .execute(
                    "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES ('conversation', ?1, 'transcript', ?2)",
                    params![format!("source-{ordinal}"), payload.to_string()],
                )
                .unwrap();
        }
    }
    connection
        .execute_batch("COMMIT; PRAGMA foreign_keys = ON;")
        .unwrap();
}

fn turn_ids(page: &gent_types::ConversationTurnCursorPage) -> Vec<&str> {
    page.turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect()
}

fn range(ledger: &SqliteLedger, from: u64, before: u64) -> Vec<u64> {
    let conversation = AgentChatConversationId("conversation".into());
    let mut cursors = Vec::new();
    let mut after = from.saturating_sub(1);
    loop {
        let page = ledger
            .agent_chat_projection_page(&conversation, after, 100)
            .unwrap();
        let done = page.next_after_cursor.is_none();
        for event in page.events {
            if event.cursor >= before {
                return cursors;
            }
            after = event.cursor;
            cursors.push(event.cursor);
        }
        if done {
            return cursors;
        }
    }
}

fn page_back_to_the_first_event(ledger: &SqliteLedger) -> Vec<Vec<u64>> {
    let mut before = None;
    let mut pages = Vec::new();
    loop {
        let page = ledger
            .conversation_turn_cursors("conversation", before, 20)
            .unwrap();
        let start = page
            .next_before_cursor
            .and(page.turns.last())
            .map_or(0, |turn| turn.first_projection_cursor);
        pages.push(range(ledger, start, before.unwrap_or(u64::MAX)));
        if start == 0 {
            return pages;
        }
        assert!(before.is_none_or(|before| start < before), "no progress");
        before = Some(start);
    }
}

#[test]
fn the_window_stops_before_the_event_budget() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let quarter = u64::from(MAX_PROJECTION_WINDOW_EVENTS) * 2 / 5;
    seed(
        &ledger,
        &[(quarter, 1), (quarter, 1), (quarter, 1), (10, 1)],
    );
    let page = ledger
        .conversation_turn_cursors("conversation", None, 20)
        .unwrap();
    assert_eq!(turn_ids(&page), ["turn-4", "turn-3", "turn-2"]);
    assert_eq!(
        page.next_before_cursor,
        Some(page.turns[2].first_projection_cursor)
    );
}

#[test]
fn the_window_stops_before_the_byte_budget_but_keeps_the_newest_turn() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let large = usize::try_from(MAX_PROJECTION_WINDOW_BYTES).unwrap() / 3;
    seed(&ledger, &[(4, large), (1, large), (2, large)]);
    let page = ledger
        .conversation_turn_cursors("conversation", None, 20)
        .unwrap();
    assert_eq!(turn_ids(&page), ["turn-3"]);
    assert_eq!(page.next_before_cursor, Some(6));
    let older = ledger
        .conversation_turn_cursors("conversation", page.next_before_cursor, 20)
        .unwrap();
    assert_eq!(turn_ids(&older), ["turn-2"]);
    let oldest = ledger
        .conversation_turn_cursors("conversation", older.next_before_cursor, 20)
        .unwrap();
    assert_eq!(turn_ids(&oldest), ["turn-1"]);
    assert_eq!(oldest.next_before_cursor, None);
}

#[test]
fn a_small_conversation_restores_whole_in_one_window() {
    let ledger = SqliteLedger::in_memory().unwrap();
    seed(&ledger, &[(30, 4), (30, 4), (30, 4)]);
    let page = ledger
        .conversation_turn_cursors("conversation", None, 20)
        .unwrap();
    assert_eq!(turn_ids(&page), ["turn-3", "turn-2", "turn-1"]);
    assert_eq!(page.next_before_cursor, None);
    assert_eq!(
        page_back_to_the_first_event(&ledger),
        [(1..=90).collect::<Vec<_>>()]
    );
}

#[test]
fn older_history_pages_back_to_the_first_event_without_gaps_or_repeats() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let budget = u64::from(MAX_PROJECTION_WINDOW_EVENTS);
    let turns = [
        (budget / 3, 1),
        (budget + 7, 1),
        (5, 1),
        (budget / 2, 1),
        (budget / 2, 1),
        (budget / 4, 1),
        (3, 1),
    ];
    seed(&ledger, &turns);
    let total: u64 = turns.iter().map(|(events, _)| events).sum();
    let pages = page_back_to_the_first_event(&ledger);
    assert!(pages.len() > 2, "{}", pages.len());
    let pages_in_order = pages.iter().rev().flatten().copied().collect::<Vec<_>>();
    assert_eq!(pages_in_order, (1..=total).collect::<Vec<_>>());
    let largest_turn = budget + 7;
    assert!(
        pages
            .iter()
            .all(|page| u64::try_from(page.len()).unwrap() <= budget.max(largest_turn))
    );
}

#[test]
fn every_historical_output_lookup_of_a_page_is_one_query() {
    let ledger = SqliteLedger::in_memory().unwrap();
    {
        let connection = ledger.lock().unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = OFF;")
            .unwrap();
        for ordinal in 1..=300 {
            let payload = serde_json::json!({"conversationId": "conversation", "runId": "run", "turnId": "turn", "lifecycle": {"type": "event", "event": {"type": "toolOutputDelta", "tool_use_id": "tool", "text": "x", "is_partial": true}}});
            connection
                .execute(
                    "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES ('conversation', ?1, 'lifecycle', ?2)",
                    params![format!("lifecycle:event-{ordinal}"), payload.to_string()],
                )
                .unwrap();
        }
    }
    let conversation = AgentChatConversationId("conversation".into());
    let mut after = 0;
    while let Some(next) = ledger
        .agent_chat_projection_page(&conversation, after, 100)
        .unwrap()
        .next_after_cursor
    {
        after = next;
    }
    let connection = ledger.lock().unwrap();
    let statement = connection
        .prepare_cached(super::super::historical_tool_output::SOURCES)
        .unwrap();
    assert_eq!(statement.get_status(StatementStatus::Run), 3);
}

#[test]
fn the_window_reaches_back_to_an_open_turn_its_carry_could_not_hold() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let budget = u64::from(MAX_PROJECTION_WINDOW_EVENTS);
    seed_with_open(&ledger, &[(budget / 2, 1), (budget * 3 / 5, 1), (10, 1)], 1);
    let page = ledger
        .conversation_turn_cursors("conversation", None, 20)
        .unwrap();
    assert_eq!(turn_ids(&page), ["turn-3", "turn-2", "turn-1"]);
    assert_eq!(page.next_before_cursor, None);
}
