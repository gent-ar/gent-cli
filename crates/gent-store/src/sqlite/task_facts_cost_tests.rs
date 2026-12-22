use rusqlite::{Connection, StatementStatus, params};

use super::{
    MAX_CARRIED, RECENT, RECORD_CALL, RECORD_OUTPUT, carried, carried_cursors, events_at_cursors,
};
use crate::SqliteLedger;

fn ledger(events: u64, every: u64) -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = OFF; BEGIN;")
        .unwrap();
    connection
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) SELECT 'conversation', 'activity:' || i, 'activity', json_object('turnId', 'turn', 'activity', json_object('type', 'toolActivity')) FROM n",
            [events],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO agent_chat_task_facts (conversation_id, projection_cursor, turn_id, tool_use_id, kind) SELECT conversation_id, cursor, 'turn', 'tool-' || cursor, CASE cursor WHEN ?1 THEN 'snapshot' ELSE 'create' END FROM agent_chat_projection_events WHERE cursor % ?1 = 0",
            [every],
        )
        .unwrap();
    connection
        .execute_batch("COMMIT; PRAGMA foreign_keys = ON;")
        .unwrap();
    drop(connection);
    ledger
}

fn steps(connection: &Connection, query: &str) -> i32 {
    let steps = connection
        .prepare_cached(query)
        .unwrap()
        .get_status(StatementStatus::VmStep);
    assert!(steps > 0);
    steps
}

fn read_steps(events: u64, every: u64, expected: usize) -> i32 {
    let ledger = ledger(events, every);
    let connection = ledger.lock().unwrap();
    let cursors = carried_cursors(&connection, "conversation", events + 1).unwrap();
    let facts = carried(&connection, "conversation", events + 1).unwrap();
    assert_eq!((cursors.len(), facts.len()), (expected, expected));
    steps(&connection, RECENT) + steps(&connection, &events_at_cursors())
}

fn plan(query: &str, values: impl rusqlite::Params) -> Vec<String> {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
        .unwrap();
    statement
        .query_map(values, |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn carried_tasks_cost_the_same_in_a_200_000_event_conversation() {
    let (small, large) = (read_steps(8_000, 200, 40), read_steps(200_000, 5_000, 40));
    assert!(
        large <= small + 64,
        "{large} steps beside 200,000 events against {small} beside 8,000"
    );
}

#[test]
fn a_long_task_history_costs_at_most_the_cap() {
    let (small, large) = (
        read_steps(4_000, 1, MAX_CARRIED),
        read_steps(200_000, 1, MAX_CARRIED),
    );
    assert!(
        large <= small + 64,
        "{large} steps over 200,000 task facts against {small} over 4,000"
    );
}

#[test]
fn recording_a_fact_costs_the_same_in_a_200_000_event_conversation() {
    let record = |events: u64| {
        let ledger = ledger(events, 2);
        let connection = ledger.lock().unwrap();
        let last = events.to_string();
        connection
            .prepare_cached(RECORD_CALL)
            .unwrap()
            .execute(params![last, "turn", "tool", "status", "1"])
            .unwrap();
        connection
            .prepare_cached(RECORD_OUTPUT)
            .unwrap()
            .execute(params![last, "turn", "tool-2", "1"])
            .unwrap();
        steps(&connection, RECORD_CALL) + steps(&connection, RECORD_OUTPUT)
    };
    let (small, large) = (record(8_000), record(200_000));
    assert!(large <= small + 64, "{large} steps against {small}");
}

#[test]
fn every_task_fact_read_searches_an_index() {
    let cursors = plan(RECENT, params!["conversation", 9, 2048]);
    let read = plan(&events_at_cursors(), params!["[1]"]);
    let call = plan(RECORD_CALL, params!["event", "turn", "tool", "status", "1"]);
    let output = plan(RECORD_OUTPUT, params!["event", "turn", "tool", "1"]);
    for (steps, index) in [
        (
            &read,
            "SEARCH agent_chat_projection_events USING INTEGER PRIMARY KEY (rowid=?)",
        ),
        (
            &cursors,
            "SEARCH t USING PRIMARY KEY (conversation_id=? AND projection_cursor>? AND projection_cursor<?)",
        ),
        (
            &cursors,
            "SEARCH s USING COVERING INDEX agent_chat_task_facts_snapshots (conversation_id=? AND projection_cursor<?)",
        ),
        (
            &call,
            "SEARCH agent_chat_projection_events USING INDEX sqlite_autoindex_agent_chat_projection_events_1 (source_event_id=?)",
        ),
        (
            &output,
            "SEARCH t USING COVERING INDEX agent_chat_task_facts_creates (conversation_id=? AND tool_use_id=?)",
        ),
    ] {
        assert!(steps.iter().any(|step| step == index), "{steps:#?}");
        assert!(
            steps.iter().all(|step| (!step.starts_with("SCAN")
                || step.starts_with("SCAN json_each"))
                && !step.contains("TEMP B-TREE")),
            "{steps:#?}"
        );
    }
}
