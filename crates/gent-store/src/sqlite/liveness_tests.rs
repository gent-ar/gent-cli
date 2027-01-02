use gent_ports::ConversationLedger;
use gent_types::DurableTurnPhase;
use rusqlite::Connection;

use crate::SqliteLedger;

const SEED: &str = "PRAGMA foreign_keys = OFF;
    INSERT INTO conversations (conversation_id) VALUES ('conversation');
    INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'codex', 'conversation');
    INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase) VALUES ('begun', 'conversation', 'run', 1, 'active'), ('queued', 'conversation', 'run', 2, 'active'), ('ended', 'conversation', 'run', 3, 'completed');
    INSERT INTO conversation_messages (message_id, turn_id, conversation_id, run_id, text, text_digest_sha256, byte_len) VALUES ('message', 'queued', 'conversation', 'run', 'later', 'digest', 5);
    INSERT INTO agent_chat_prompt_dispatches (message_id, state, created_rowid) VALUES ('message', 'pending', 1);
    INSERT INTO events (event_id, receipt_id, host_epoch, kind, payload) VALUES ('old', 'receipt', 1, 'old', '{}');
    INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES ('conversation', 'old', 'activity', '{\"turnId\":\"begun\"}');
    DELETE FROM agent_chat_projection_turns;
    DROP TRIGGER agent_chat_live_turn_begun;
    DROP TRIGGER agent_chat_live_turn_changed;
    DROP TRIGGER agent_chat_answer_after_turn;
    ALTER TABLE turns DROP COLUMN host_epoch;
    ALTER TABLE host_state DROP COLUMN epoch_floor;
    UPDATE gent_schema SET identity = 'gent-fresh-schema-v36';";

fn count(connection: &Connection, query: &str) -> i64 {
    connection.query_row(query, [], |row| row.get(0)).unwrap()
}

#[test]
fn a_v36_ledger_gains_liveness_without_rewriting_history_and_reads_its_open_turns_as_ended() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    drop(SqliteLedger::open(&path).unwrap());
    Connection::open(&path)
        .unwrap()
        .execute_batch(SEED)
        .unwrap();

    let ledger = SqliteLedger::open(&path).unwrap();
    let phases =
        ["begun", "queued", "ended"].map(|turn| ledger.find_turn(turn).unwrap().unwrap().phase);
    assert_eq!(
        phases,
        [
            DurableTurnPhase::Interrupted,
            DurableTurnPhase::Active,
            DurableTurnPhase::Completed
        ]
    );
    drop(ledger);
    let connection = Connection::open(&path).unwrap();
    assert_eq!(
        count(
            &connection,
            "SELECT count(*) FROM agent_chat_projection_turns"
        ),
        0
    );
    assert_eq!(
        count(&connection, "SELECT epoch_floor FROM host_state"),
        count(&connection, "SELECT MAX(cursor) FROM events")
    );
    assert_eq!(
        count(
            &connection,
            "SELECT count(*) FROM turns WHERE host_epoch IS NOT NULL"
        ),
        0
    );
    let identity: String = connection
        .query_row("SELECT identity FROM gent_schema", [], |row| row.get(0))
        .unwrap();
    assert_eq!(identity, "gent-fresh-schema-v38");
}

#[test]
fn fencing_moves_the_floor_to_the_last_fact_so_earlier_work_no_longer_counts() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    connection
        .execute(
            "INSERT INTO events (event_id, receipt_id, host_epoch, kind, payload) VALUES ('fact', 'receipt', 1, 'fact', '{}')",
            [],
        )
        .unwrap();
    assert_eq!(super::floor(&connection).unwrap(), 0);
    drop(connection);
    gent_ports::Ledger::close_ingress(&ledger, gent_types::HostEpoch(1)).unwrap();
    gent_ports::Ledger::fence_and_open(&ledger, gent_types::HostEpoch(1)).unwrap();
    let connection = ledger.lock().unwrap();
    let last: u64 = connection
        .query_row("SELECT MAX(cursor) FROM events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(super::floor(&connection).unwrap(), last);
}

#[test]
fn the_latest_turn_is_the_working_one_and_never_a_message_that_joined_it() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
            INSERT INTO conversations (conversation_id) VALUES ('conversation');
            INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'codex', 'conversation');
            INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) VALUES ('root', 'conversation', 'run', 1, 'active', 1), ('joined', 'conversation', 'run', 2, 'completed', 1);
            INSERT INTO conversation_messages (message_id, turn_id, conversation_id, run_id, text, text_digest_sha256, byte_len) VALUES ('message', 'joined', 'conversation', 'run', 'more', 'digest', 4);
            INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES ('conversation', 'activity:agent-chat-queue:message:steered', 'activity', '{}');",
        )
        .unwrap();
    let query = super::latest_turn(&format!("t.turn_id, {}", super::turn_phase("t")), "?1");
    let latest = || -> (String, String) {
        connection
            .query_row(&query, ["conversation"], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap()
    };
    assert_eq!(latest(), ("root".into(), "active".into()));
    for phase in ["failed", "interrupted", "completed"] {
        connection
            .execute(
                "UPDATE turns SET phase = ?1 WHERE turn_id = 'root'",
                [phase],
            )
            .unwrap();
        assert_eq!(latest(), ("root".into(), phase.into()));
    }
    connection
        .execute(
            "INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) VALUES ('later', 'conversation', 'run', 3, 'completed', 1)",
            [],
        )
        .unwrap();
    assert_eq!(latest(), ("later".into(), "completed".into()));

    let plan = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
        .unwrap()
        .query_map(["conversation"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        !plan
            .iter()
            .any(|step| step.starts_with("SCAN") && !step.contains("CONSTANT ROW")),
        "{plan:?}"
    );
}
