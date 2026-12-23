use gent_ports::TranscriptLedger;
use gent_types::{AgentChatConversationId, NormalizedTranscriptEvent};
use rusqlite::{Connection, params};
use serde_json::json;

use crate::sqlite::{SqliteLedger, normalized_session_ledger_tests::prepare};

const LEGACY_FRAGMENTS: usize = 1_500;
const PADDING: usize = 600;

fn lifecycle_event(connection: &Connection, id: &str, turn_id: &str, event: &serde_json::Value) {
    let payload = json!({"conversationId": "conversation-a", "runId": "run-a", "turnId": turn_id, "lifecycle": {"type": "event", "event": event}});
    connection
        .execute(
            "INSERT INTO events (event_id, receipt_id, host_epoch, kind, payload) VALUES (?1, 'normalizedSession:run-a', 1, 'normalizedSessionLifecycle', ?2)",
            params![id, payload.to_string()],
        )
        .unwrap();
    let cursor = connection.last_insert_rowid();
    connection
        .execute(
            "INSERT INTO run_lifecycle_facts (run_id, cursor, event_id, host_epoch, payload) VALUES ('run-a', ?1, ?2, 1, ?3)",
            params![cursor, id, payload.to_string()],
        )
        .unwrap();
    let activity = (event["type"] == "toolOutputDelta" && id.ends_with("with-activity"))
        .then(|| format!("{id}-activity"));
    connection
        .execute(
            "INSERT INTO normalized_session_batches (lifecycle_event_id, payload, lifecycle_cursor, activity_event_id, activity_cursor) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, payload.to_string(), cursor, activity, activity.as_ref().map(|_| cursor)],
        )
        .unwrap();
}

fn transcript(
    connection: &Connection,
    id: &str,
    turn_id: &str,
    kind: &str,
    text: &str,
    partial: bool,
) {
    connection
        .execute(
            "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) VALUES ('conversation-a', (SELECT MAX(cursor) + 1 FROM agent_chat_transcript_events WHERE conversation_id = 'conversation-a'), ?1, ?2, 'run-a', ?3, ?4, ?5)",
            params![id, turn_id, kind, text, partial],
        )
        .unwrap();
}

fn legacy_ledger(path: &std::path::Path) -> String {
    let ledger = SqliteLedger::open(path).unwrap();
    let turn_id = prepare(&ledger);
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER agent_chat_transcript_final_drops_superseded_partials;
             DROP TABLE stream_fragment_purge;
             UPDATE gent_schema SET identity = 'gent-fresh-schema-v37';",
        )
        .unwrap();
    let padding = "x".repeat(PADDING);
    for index in 0..LEGACY_FRAGMENTS {
        let text = format!("token-{index}-{padding}");
        lifecycle_event(
            &connection,
            &format!("output-{index}"),
            &turn_id,
            &json!({"type": "output", "text": text, "is_partial": true}),
        );
        lifecycle_event(
            &connection,
            &format!("input-{index}"),
            &turn_id,
            &json!({"type": "toolInputDelta", "block_index": 1, "partial_json": padding}),
        );
        transcript(
            &connection,
            &format!("partial-{index}"),
            &turn_id,
            "assistantMessage",
            &text,
            true,
        );
    }
    lifecycle_event(
        &connection,
        "tool-output-with-activity",
        &turn_id,
        &json!({"type": "toolOutputDelta", "tool_use_id": "tool-a", "text": "streamed", "is_partial": true}),
    );
    lifecycle_event(
        &connection,
        "tool-output-only-source",
        &turn_id,
        &json!({"type": "toolOutputDelta", "tool_use_id": "tool-b", "text": "only here", "is_partial": true}),
    );
    lifecycle_event(
        &connection,
        "final-output",
        &turn_id,
        &json!({"type": "output", "text": "the reply", "is_partial": false}),
    );
    transcript(
        &connection,
        "final",
        &turn_id,
        "assistantMessage",
        "the reply",
        false,
    );
    transcript(
        &connection,
        "unfinished-thinking",
        &turn_id,
        "thinking",
        "still thinking",
        true,
    );
    turn_id
}

fn count(ledger: &SqliteLedger, sql: &str) -> u64 {
    ledger
        .lock()
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

fn live_pages(ledger: &SqliteLedger) -> u64 {
    count(
        ledger,
        "SELECT (SELECT page_count FROM pragma_page_count()) - (SELECT freelist_count FROM pragma_freelist_count())",
    )
}

fn page(ledger: &SqliteLedger) -> Vec<NormalizedTranscriptEvent> {
    ledger
        .normalized_transcript_page(&AgentChatConversationId("conversation-a".into()), 0, 100)
        .unwrap()
        .events
}

fn kept_events(ledger: &SqliteLedger) -> Vec<String> {
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare(
            "SELECT event_id FROM events WHERE kind = 'normalizedSessionLifecycle' ORDER BY cursor",
        )
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn an_upgraded_ledger_purges_stream_fragments_in_resumable_steps_without_changing_any_read() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("gent.db");
    legacy_ledger(&path);
    let ledger = SqliteLedger::open(&path).unwrap();
    let visible = page(&ledger);
    let before = live_pages(&ledger);

    assert!(ledger.purge_stream_fragments().unwrap());
    assert!(ledger.purge_stream_fragments().unwrap());
    drop(ledger);
    let ledger = SqliteLedger::open(&path).unwrap();
    let mut steps = 2;
    while ledger.purge_stream_fragments().unwrap() {
        steps += 1;
    }

    assert!(steps > 4, "{steps}");
    assert_eq!(page(&ledger), visible);
    assert_eq!(
        kept_events(&ledger),
        ["tool-output-only-source", "final-output"]
    );
    assert_eq!(
        count(&ledger, "SELECT COUNT(*) FROM run_lifecycle_facts"),
        2
    );
    assert_eq!(
        count(&ledger, "SELECT COUNT(*) FROM normalized_session_batches"),
        2
    );
    assert_eq!(
        count(
            &ledger,
            "SELECT COUNT(*) FROM agent_chat_projection_events WHERE source_event_id LIKE 'lifecycle:%'"
        ),
        2
    );
    assert_eq!(
        count(
            &ledger,
            "SELECT COUNT(*) FROM agent_chat_projection_events WHERE kind = 'transcript'"
        ),
        3
    );
    assert_eq!(
        count(&ledger, "SELECT COUNT(*) FROM stream_fragment_purge"),
        0
    );
    let after = live_pages(&ledger);
    assert!(after * 4 < before, "{before} -> {after}");
}

#[test]
fn a_step_reads_only_its_own_rows_however_large_the_ledger_is() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    for query in [super::LIFECYCLE_WINDOW, super::partials_window().as_str()] {
        let plan = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .unwrap()
            .query_map([1, 2], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            plan[0], "SEARCH e USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)",
            "{plan:?}"
        );
        assert!(
            plan.iter().all(|step| !step.starts_with("SCAN")),
            "{plan:?}"
        );
    }
}

#[test]
fn an_event_this_version_cannot_read_is_kept_and_does_not_stop_the_purge() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("gent.db");
    let turn_id = legacy_ledger(&path);
    let connection = Connection::open(&path).unwrap();
    lifecycle_event(&connection, "unreadable", &turn_id, &json!({"type": 1}));
    drop(connection);
    let ledger = SqliteLedger::open(&path).unwrap();
    while ledger.purge_stream_fragments().unwrap() {}
    assert_eq!(
        kept_events(&ledger),
        ["tool-output-only-source", "final-output", "unreadable"]
    );
}

#[test]
fn a_fresh_ledger_has_nothing_to_purge() {
    let ledger = SqliteLedger::in_memory().unwrap();
    assert!(!ledger.purge_stream_fragments().unwrap());
}

#[test]
fn the_background_purge_finishes_an_upgraded_ledger() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("gent.db");
    legacy_ledger(&path);
    let ledger = SqliteLedger::open(&path).unwrap();
    ledger.purge_stream_fragments_in_background();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while count(&ledger, "SELECT COUNT(*) FROM stream_fragment_purge") > 0 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(kept_events(&ledger).len(), 2);
}
