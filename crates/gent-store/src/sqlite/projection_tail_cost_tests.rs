use gent_types::AgentChatConversationId;
use rusqlite::{Connection, StatementStatus, params};

use super::{LATEST_CHUNK, latest};
use crate::SqliteLedger;

const CONVERSATION: &str = "conversation";
const SETTLED: &str = "json_object('turnId', 'turn-' || i, 'kind', 'assistantMessage', 'text', 'text', 'isPartial', 0)";
const PARTIAL: &str =
    "json_object('turnId', 'streamed', 'kind', 'assistantMessage', 'text', 'text', 'isPartial', 1)";
const FINAL: &str = "json_object('turnId', 'streamed', 'kind', 'assistantMessage', 'text', 'final', 'isPartial', 0)";
const ACTIVITY: &str =
    "json_object('turnId', 'turn-' || i, 'activity', json_object('type', 'turnStarted'))";
const LIFECYCLE: &str = "json_object('turnId', 'turn-' || i, 'lifecycle', json_object('signal', json_object('type', 'attentionCleared')))";

fn insert(connection: &Connection, rows: u64, kind: &str, payload: &str) {
    connection
        .execute(
            &format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) SELECT ?2, lower(hex(randomblob(16))), ?3, {payload} FROM n"
            ),
            params![rows, CONVERSATION, kind],
        )
        .unwrap();
}

fn ledger(segments: &[(u64, &str, &str)]) -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = OFF; BEGIN;")
        .unwrap();
    for (rows, kind, payload) in segments {
        insert(&connection, *rows, kind, payload);
    }
    connection
        .execute_batch("COMMIT; PRAGMA foreign_keys = ON;")
        .unwrap();
    drop(connection);
    ledger
}

fn read(ledger: &SqliteLedger, kind: &'static str) -> (Vec<String>, bool, i32) {
    let connection = ledger.lock().unwrap();
    let through = connection
        .query_row(
            "SELECT MAX(cursor) FROM agent_chat_projection_events",
            [],
            |row| row.get::<_, u64>(0),
        )
        .unwrap();
    let (window, truncated) = latest(
        &connection,
        &AgentChatConversationId(CONVERSATION.into()),
        kind,
        through,
        100,
    )
    .unwrap();
    let steps = connection
        .prepare_cached(LATEST_CHUNK)
        .unwrap()
        .get_status(StatementStatus::VmStep);
    assert!(steps > 0);
    let texts = window
        .iter()
        .map(|event| {
            event.payload["text"]
                .as_str()
                .unwrap_or(&event.kind)
                .to_owned()
        })
        .collect();
    (texts, truncated, steps)
}

fn plan(connection: &Connection, kind: &str) -> Vec<String> {
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {LATEST_CHUNK}"))
        .unwrap();
    statement
        .query_map(params![CONVERSATION, kind, 9, 256], |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn every_tail_stream_walks_its_own_kind_index() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    for kind in ["transcript", "activity", "lifecycle"] {
        let steps = plan(&connection, kind);
        assert!(
            steps.iter().all(|step| step.starts_with(
                "SEARCH agent_chat_projection_events USING INDEX agent_chat_projection_events_by_kind (conversation_id=? AND kind=? AND cursor<?)"
            )),
            "{steps:#?}"
        );
    }
}

#[test]
fn the_transcript_tail_never_visits_other_kinds() {
    let quiet = ledger(&[(60, "transcript", SETTLED), (60, "transcript", SETTLED)]);
    let noisy = ledger(&[
        (60, "transcript", SETTLED),
        (50_000, "lifecycle", LIFECYCLE),
        (50_000, "activity", ACTIVITY),
        (60, "transcript", SETTLED),
    ]);
    let (quiet_window, quiet_truncated, quiet_steps) = read(&quiet, "transcript");
    let (noisy_window, noisy_truncated, noisy_steps) = read(&noisy, "transcript");
    assert_eq!((noisy_window.len(), noisy_truncated), (100, true));
    assert_eq!(
        (noisy_window, noisy_truncated),
        (quiet_window, quiet_truncated)
    );
    assert!(
        noisy_steps <= quiet_steps + 64,
        "{noisy_steps} steps beside 100,000 other facts against {quiet_steps} alone"
    );
}

#[test]
fn the_activity_tail_never_visits_transcript_rows() {
    let quiet = ledger(&[(60, "activity", ACTIVITY), (60, "activity", ACTIVITY)]);
    let noisy = ledger(&[
        (60, "activity", ACTIVITY),
        (50_000, "transcript", SETTLED),
        (50_000, "transcript", PARTIAL),
        (60, "activity", ACTIVITY),
    ]);
    let (quiet_window, _, quiet_steps) = read(&quiet, "activity");
    let (noisy_window, noisy_truncated, noisy_steps) = read(&noisy, "activity");
    assert_eq!((noisy_window.len(), noisy_truncated), (100, true));
    assert_eq!(noisy_window, quiet_window);
    assert!(
        noisy_steps <= quiet_steps + 64,
        "{noisy_steps} steps beside 100,000 transcript facts against {quiet_steps} alone"
    );
}

#[test]
fn superseded_partials_cost_a_bounded_scan_however_many_there_are() {
    let fewer = ledger(&[
        (100, "transcript", SETTLED),
        (10_000, "transcript", PARTIAL),
        (1, "transcript", FINAL),
    ]);
    let more = ledger(&[
        (100, "transcript", SETTLED),
        (50_000, "transcript", PARTIAL),
        (1, "transcript", FINAL),
    ]);
    let (fewer_window, _, fewer_steps) = read(&fewer, "transcript");
    let (more_window, more_truncated, more_steps) = read(&more, "transcript");
    assert_eq!(more_window.last().map(String::as_str), Some("final"));
    assert!(more_truncated);
    assert_eq!(more_window, fewer_window);
    assert!(
        more_steps <= fewer_steps + 64,
        "{more_steps} steps past 50,000 superseded partials against {fewer_steps} past 10,000"
    );
}

#[test]
fn lifecycle_facts_cost_the_activity_tail_a_bounded_scan() {
    let fewer = ledger(&[
        (100, "activity", ACTIVITY),
        (10_000, "lifecycle", LIFECYCLE),
        (1, "activity", ACTIVITY),
    ]);
    let more = ledger(&[
        (100, "activity", ACTIVITY),
        (50_000, "lifecycle", LIFECYCLE),
        (1, "activity", ACTIVITY),
    ]);
    let (fewer_window, _, fewer_steps) = read(&fewer, "activity");
    let (more_window, more_truncated, more_steps) = read(&more, "activity");
    assert!(more_truncated);
    assert_eq!(more_window, fewer_window);
    assert!(
        more_steps <= fewer_steps + 64,
        "{more_steps} steps past 50,000 lifecycle facts against {fewer_steps} past 10,000"
    );
}
