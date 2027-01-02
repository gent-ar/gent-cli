use rusqlite::Connection;

use super::{SCHEMA, SCHEMA_ID, apply};

#[test]
fn signed_update_schema_number_matches_the_physical_schema_identity() {
    assert_eq!(
        SCHEMA_ID,
        format!(
            "gent-fresh-schema-v{}",
            crate::CURRENT_LEDGER_SCHEMA_VERSION
        )
    );
}

#[test]
fn published_v23_and_current_v26_preserve_transcript_identity_and_content() {
    for old_version in [23, 26] {
        let mut connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        if old_version == 23 {
            connection
                .execute_batch(
                    "DROP TABLE agent_chat_steer_targets;
                 DROP TABLE agent_chat_conversation_links;
                 ALTER TABLE agent_chat_conversation_configs DROP COLUMN thinking_enabled;
                 UPDATE gent_schema SET identity = 'gent-fresh-schema-v23';",
                )
                .unwrap();
        }
        connection.execute_batch(
            "INSERT INTO conversations VALUES ('conversation');
             INSERT INTO runs (run_id,provider,conversation_id) VALUES ('run','codex','conversation');
             INSERT INTO turns (turn_id,conversation_id,run_id,sequence,phase)
             VALUES ('turn','conversation','run',1,'completed');
             INSERT INTO agent_chat_conversations
             (conversation_id,root_run_id,provider,model,effort,mode)
             VALUES ('conversation','run','codex','fixture','default','ask');
             INSERT INTO agent_chat_transcript_events
             (conversation_id,cursor,event_id,turn_id,run_id,kind,text,is_partial,origin_json)
             VALUES ('conversation',17,'native-event','turn','run','assistant','kept verbatim',0,NULL);",
        ).unwrap();
        apply(&mut connection).unwrap();
        apply(&mut connection).unwrap();
        let row: (String, u64, String, String) = connection
            .query_row(
                "SELECT event_id,cursor,text,(SELECT identity FROM gent_schema)
             FROM agent_chat_transcript_events",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            (
                "native-event".into(),
                17,
                "kept verbatim".into(),
                SCHEMA_ID.into()
            )
        );
        assert!(super::has_table(&connection, "agent_chat_steer_targets").unwrap());
        assert!(
            super::has_column(
                &connection,
                "agent_chat_conversation_configs",
                "thinking_enabled"
            )
            .unwrap()
        );
    }
}

#[test]
fn a_v33_ledger_gives_every_failed_side_question_a_typed_code() {
    let mut connection = Connection::open_in_memory().unwrap();
    apply(&mut connection).unwrap();
    connection
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
             ALTER TABLE agent_chat_side_questions DROP COLUMN failure_code;
             INSERT INTO agent_chat_side_questions (side_question_id, idempotency_key, conversation_id, question, status, answer, failure_reason, created_at_unix_ms)
             VALUES ('failed', 'key-failed', 'conversation', 'why?', 'failed', NULL, 'provider exited', 1),
                    ('answered', 'key-answered', 'conversation', 'how?', 'answered', 'so', NULL, 2);
             UPDATE gent_schema SET identity = 'gent-fresh-schema-v33' WHERE singleton = 1;",
        )
        .unwrap();
    apply(&mut connection).unwrap();
    apply(&mut connection).unwrap();
    let codes = connection
        .prepare("SELECT side_question_id, failure_code FROM agent_chat_side_questions ORDER BY side_question_id")
        .unwrap()
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        codes,
        [
            ("answered".to_owned(), None),
            ("failed".to_owned(), Some("providerFailed".to_owned()))
        ]
    );
}

#[test]
fn v34_recovers_known_settlement_outcomes_without_guessing_unknown_ones() {
    let mut connection = Connection::open_in_memory().unwrap();
    apply(&mut connection).unwrap();
    connection.execute_batch(r#"
        INSERT INTO conversations VALUES ('conversation');
        INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'codex', 'conversation');
        INSERT INTO agent_chat_conversations (conversation_id, root_run_id, provider, model, effort, mode)
        VALUES ('conversation', 'run', 'codex', 'fixture', 'default', 'ask');
        INSERT INTO agent_chat_projection_events (cursor, conversation_id, source_event_id, kind, payload)
        VALUES (91, 'conversation', 'activity:known', 'activity', '{"runId":"run","activity":{"type":"decisionSettled","cursor":7,"decisionId":"known"}}'),
               (92, 'conversation', 'activity:unknown', 'activity', '{"runId":"run","activity":{"type":"decisionSettled","cursor":8,"decisionId":"unknown"}}');
        INSERT INTO conversation_activity_facts (conversation_id, run_id, host_epoch, cursor, payload)
        VALUES ('conversation', 'run', 1, 7, '{"type":"decisionSettled","decisionId":"known","outcome":"cancelled"}'),
               ('conversation', 'run', 1, 8, '{"type":"decisionSettled","decisionId":"unknown"}');
        UPDATE gent_schema SET identity = 'gent-fresh-schema-v34';
    "#).unwrap();
    apply(&mut connection).unwrap();
    apply(&mut connection).unwrap();
    let rows = connection.prepare(
        "SELECT cursor, json_extract(payload, '$.activity.outcome') FROM agent_chat_projection_events WHERE kind = 'activity' ORDER BY cursor"
    ).unwrap().query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)))
        .unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(rows, [(91, Some("cancelled".into())), (92, None)]);
}

#[test]
fn a_v35_ledger_keeps_old_transcript_rows_untimed_and_projects_new_recorded_times() {
    let mut connection = Connection::open_in_memory().unwrap();
    apply(&mut connection).unwrap();
    connection.execute_batch(
        "DROP TRIGGER agent_chat_projection_from_transcript;
         ALTER TABLE agent_chat_transcript_events DROP COLUMN recorded_at_unix_ms;
         INSERT INTO conversations VALUES ('conversation');
         INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'codex', 'conversation');
         INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase) VALUES ('turn', 'conversation', 'run', 1, 'completed');
         INSERT INTO agent_chat_conversations (conversation_id, root_run_id, provider, model, effort, mode)
         VALUES ('conversation', 'run', 'codex', 'fixture', 'default', 'ask');
         INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial)
         VALUES ('conversation', 1, 'old', 'turn', 'run', 'assistantMessage', 'before', 0);
         UPDATE gent_schema SET identity = 'gent-fresh-schema-v35';",
    ).unwrap();
    apply(&mut connection).unwrap();
    apply(&mut connection).unwrap();
    connection.execute(
        "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial, recorded_at_unix_ms)
         VALUES ('conversation', 2, 'new', 'turn', 'run', 'assistantMessage', 'after', 0, 1764201600123)",
        [],
    ).unwrap();
    let recorded = connection
        .prepare("SELECT e.event_id, e.recorded_at_unix_ms, json_extract(p.payload, '$.recordedAtUnixMs') FROM agent_chat_transcript_events e LEFT JOIN agent_chat_projection_events p ON p.source_event_id = 'transcript:' || e.event_id ORDER BY e.cursor")
        .unwrap()
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<u64>>(1)?, row.get::<_, Option<u64>>(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        recorded,
        [
            ("old".to_owned(), None, None),
            (
                "new".to_owned(),
                Some(1_764_201_600_123),
                Some(1_764_201_600_123)
            )
        ]
    );
}

#[test]
fn a_v37_ledger_gets_empty_account_tables_and_every_run_stays_on_the_default_account() {
    let mut connection = Connection::open_in_memory().unwrap();
    apply(&mut connection).unwrap();
    connection
        .execute_batch(
            "DROP TABLE agent_chat_run_accounts;
             DROP TABLE provider_default_accounts;
             DROP TABLE provider_accounts;
             DROP TABLE provider_account_rate_limits;
             INSERT INTO conversations VALUES ('conversation');
             INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'codex', 'conversation');
             INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase) VALUES ('turn', 'conversation', 'run', 1, 'completed');
             INSERT INTO agent_chat_conversations (conversation_id, root_run_id, provider, model, effort, mode)
             VALUES ('conversation', 'run', 'codex', 'fixture', 'default', 'ask');
             UPDATE gent_schema SET identity = 'gent-fresh-schema-v37' WHERE singleton = 1;",
        )
        .unwrap();
    apply(&mut connection).unwrap();
    apply(&mut connection).unwrap();
    let counts: (String, u64, u64, u64) = connection
        .query_row(
            "SELECT (SELECT identity FROM gent_schema), (SELECT COUNT(*) FROM turns),
                    (SELECT COUNT(*) FROM agent_chat_conversations),
                    (SELECT COUNT(*) FROM agent_chat_run_accounts) + (SELECT COUNT(*) FROM provider_accounts) + (SELECT COUNT(*) FROM provider_account_rate_limits) + (SELECT COUNT(*) FROM provider_default_accounts)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(counts, (SCHEMA_ID.into(), 1, 1, 0));
}

#[test]
fn a_released_0_7_20_ledger_gains_carry_overs_without_changing_its_conversations() {
    let mut connection = Connection::open_in_memory().unwrap();
    apply(&mut connection).unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER agent_chat_carry_over_partner_removed;
             DROP TRIGGER agent_chat_carry_over_partner_titled;
             DROP TRIGGER agent_chat_carry_over_prompt_hidden;
             DROP TRIGGER agent_chat_carry_over_prompt_shown;
             DROP TRIGGER agent_chat_carry_over_prompt_withdrawn;
             DROP VIEW agent_chat_carry_over_changes;
             DROP TABLE agent_chat_carry_overs;
             INSERT INTO conversations VALUES ('source'), ('target');
             INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'codex', 'source'), ('next', 'codex', 'target');
             INSERT INTO agent_chat_conversations (conversation_id, root_run_id, provider, model, effort, mode) VALUES ('source', 'run', 'codex', 'fixture', 'medium', 'ask'), ('target', 'next', 'codex', 'fixture', 'medium', 'ask');
             INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase) VALUES ('turn', 'target', 'next', 1, 'active');",
        )
        .unwrap();
    let identity = |connection: &Connection| -> String {
        connection
            .query_row("SELECT identity FROM gent_schema", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(identity(&connection), "gent-fresh-schema-v38");
    apply(&mut connection).unwrap();
    connection
        .execute(
            "INSERT INTO agent_chat_carry_overs VALUES ('target', 'source', 'turn', '[]', '[]')",
            [],
        )
        .unwrap();
    apply(&mut connection).unwrap();
    let count = |connection: &Connection, query: &str| -> u64 {
        connection.query_row(query, [], |row| row.get(0)).unwrap()
    };
    let summaries = "SELECT COUNT(*) FROM agent_chat_projection_events WHERE conversation_id = 'source' AND kind = 'summary'";
    assert_eq!(
        count(&connection, "SELECT COUNT(*) FROM agent_chat_carry_overs"),
        1
    );
    assert_eq!(
        count(&connection, "SELECT COUNT(*) FROM agent_chat_conversations"),
        2
    );
    let before = count(&connection, summaries);
    connection
        .execute(
            "UPDATE turns SET phase = 'cancelled' WHERE turn_id = 'turn'",
            [],
        )
        .unwrap();
    assert_eq!(count(&connection, summaries), before + 1);
    assert_eq!(identity(&connection), SCHEMA_ID);
}

#[test]
fn a_released_ledger_counts_only_what_is_said_after_the_upgrade_as_new() {
    let mut connection = Connection::open_in_memory().unwrap();
    apply(&mut connection).unwrap();
    connection
        .execute_batch(
            "DROP TABLE conversation_summary_points;
             DROP TABLE conversation_summary_settings;
             INSERT INTO conversations VALUES ('long'), ('empty');
             INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run', 'claude', 'long'), ('idle', 'claude', 'empty');
             INSERT INTO agent_chat_conversations (conversation_id, root_run_id, provider, model, effort, mode) VALUES ('long', 'run', 'claude', 'fixture', 'medium', 'ask'), ('empty', 'idle', 'claude', 'fixture', 'medium', 'ask');
             INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase) VALUES ('turn', 'long', 'run', 1, 'completed');
             INSERT INTO conversation_messages (message_id, turn_id, conversation_id, run_id, text, text_digest_sha256, byte_len) VALUES ('message', 'turn', 'long', 'run', 'ask', 'digest', 3);
             INSERT INTO conversation_message_ordinals VALUES ('message', 'long', 42);
             INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) VALUES ('long', 7, 'ask', 'turn', 'run', 'userMessage', 'ask', 0), ('long', 9, 'answer', 'turn', 'run', 'assistantMessage', 'answer', 0);",
        )
        .unwrap();
    apply(&mut connection).unwrap();
    connection
        .execute("UPDATE conversation_summary_settings SET recaps = 0", [])
        .unwrap();
    apply(&mut connection).unwrap();
    let points: (u64, String, u64, u64, u64) = connection
        .query_row(
            "SELECT COUNT(*), conversation_id, covered_through, asked_through, turns FROM conversation_summary_points",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .unwrap();
    assert_eq!(points, (1, "long".into(), 9, 9, 42));
    let switched = "SELECT titles = 1 AND recaps = 0 FROM conversation_summary_settings";
    let kept: bool = connection
        .query_row(switched, [], |row| row.get(0))
        .unwrap();
    assert!(kept);
}
