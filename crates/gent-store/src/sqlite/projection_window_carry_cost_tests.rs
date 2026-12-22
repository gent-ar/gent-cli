use rusqlite::{StatementStatus, params};

use super::{TURN_FACT_COUNT, TURN_FACTS, carry_fits};
use crate::SqliteLedger;
use crate::sqlite::agent_chat_projection_ledger::COLUMNS;

fn ledger(events: u64) -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = OFF; BEGIN; INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'claude', 'conversation'); INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) VALUES ('turn', 'conversation', 'run', 1, 'active', 1);")
        .unwrap();
    connection
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) SELECT 'conversation', 'source-' || i, 'activity', json_object('conversationId', 'conversation', 'runId', 'run', 'turnId', 'turn', 'activity', json_object('type', 'turnStarted')) FROM n",
            [events],
        )
        .unwrap();
    connection
        .execute_batch("COMMIT; PRAGMA foreign_keys = ON;")
        .unwrap();
    drop(connection);
    ledger
}

fn steps(ledger: &SqliteLedger, query: &str) -> i32 {
    let steps = ledger
        .lock()
        .unwrap()
        .prepare_cached(query)
        .unwrap()
        .get_status(StatementStatus::VmStep);
    assert!(steps > 0);
    steps
}

fn count_steps(events: u64) -> i32 {
    let ledger = ledger(events);
    assert!(!carry_fits(&ledger.lock().unwrap(), "conversation", events + 1).unwrap());
    steps(&ledger, TURN_FACT_COUNT)
}

fn facts_steps(events: u64) -> i32 {
    let ledger = ledger(events);
    assert!(
        ledger
            .projection_window_carry("conversation", events + 1)
            .is_err()
    );
    steps(&ledger, &format!("{COLUMNS} {TURN_FACTS}"))
}

#[test]
fn the_turn_fact_count_searches_the_turn_index() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {TURN_FACT_COUNT}"))
        .unwrap();
    let plan = statement
        .query_map(params!["conversation", "turn", 9, 4097], |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.starts_with("SEARCH agent_chat_projection_events USING COVERING INDEX agent_chat_projection_events_by_turn (conversation_id=? AND <expr>=? AND cursor<?)")),
        "{plan:#?}"
    );
    assert!(
        plan.iter()
            .all(|step| !step.starts_with("SCAN agent_chat_projection_events")),
        "{plan:#?}"
    );
}

#[test]
fn an_oversized_turn_costs_the_carry_check_at_most_the_cap() {
    let (small, large) = (count_steps(8_000), count_steps(200_000));
    assert!(
        large <= small + 64,
        "{large} steps over 200,000 turn facts against {small} over 8,000"
    );
}

#[test]
fn an_oversized_turn_fails_the_carry_read_at_the_cap() {
    let (small, large) = (facts_steps(8_000), facts_steps(200_000));
    assert!(
        large <= small + 64,
        "{large} steps over 200,000 turn facts against {small} over 8,000"
    );
}
