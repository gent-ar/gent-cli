use gent_types::AgentChatConversationId;
use rusqlite::{StatementStatus, params};

use super::{LATEST_CHUNK, latest};
use crate::SqliteLedger;

const CONVERSATION: &str = "conversation";
const REPLY: (&str, &str) = (
    "transcript",
    "json_object('turnId', ?1, 'kind', 'assistantMessage', 'text', ?1, 'isPartial', 0)",
);
const STARTED: (&str, &str) = (
    "activity",
    "json_object('turnId', ?1, 'activity', json_object('type', 'turnStarted'))",
);
const SIGNAL: (&str, &str) = (
    "lifecycle",
    "json_object('turnId', ?1, 'lifecycle', json_object('signal', json_object('type', 'attentionCleared')))",
);
const CLEARED: (&str, &str) = (
    "activity",
    "json_object('turnId', 'context-cleared:' || ?1, 'activity', json_object('type', 'contextCleared'))",
);
const GOAL: (&str, &str) = (
    "activity",
    "json_object('turnId', ?1, 'activity', json_object('type', 'goalUpdated'))",
);

fn ledger(segments: &[(u64, &str, (&str, &str))], hidden: &[&str]) -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = OFF; BEGIN;")
        .unwrap();
    for (rows, turn, (kind, payload)) in segments {
        connection
            .execute(
                &format!("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?2) INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) SELECT ?3, lower(hex(randomblob(16))), ?4, {payload} FROM n"),
                params![turn, rows, CONVERSATION, kind],
            )
            .unwrap();
    }
    for turn in hidden {
        connection
            .execute(
                "INSERT INTO agent_chat_hidden_turns (turn_id, conversation_id) VALUES (?1, ?2)",
                params![turn, CONVERSATION],
            )
            .unwrap();
    }
    connection.execute_batch("COMMIT;").unwrap();
    drop(connection);
    ledger
}

fn read(ledger: &SqliteLedger, kind: &'static str) -> (Vec<String>, bool, i32) {
    let connection = ledger.lock().unwrap();
    let (window, truncated) = latest(
        &connection,
        &AgentChatConversationId(CONVERSATION.into()),
        kind,
        u64::from(u32::MAX),
        100,
    )
    .unwrap();
    let steps = connection
        .prepare_cached(LATEST_CHUNK)
        .unwrap()
        .get_status(StatementStatus::VmStep);
    let turns = window
        .iter()
        .map(|event| event.payload["turnId"].as_str().unwrap().to_owned())
        .collect();
    (turns, truncated, steps)
}

#[test]
fn a_large_rewind_still_shows_the_turns_before_it() {
    for (kind, fact) in [("transcript", REPLY), ("activity", STARTED)] {
        let rewound = |rows| {
            ledger(
                &[
                    (3, "kept", fact),
                    (rows, "gone", SIGNAL),
                    (rows, "gone", fact),
                    (2, "after", fact),
                    (rows, "gone-later", SIGNAL),
                    (rows, "gone-later", fact),
                ],
                &["gone", "gone-later"],
            )
        };
        let (window, truncated, fewer) = read(&rewound(10_000), kind);
        assert_eq!(window, ["kept", "kept", "kept", "after", "after"], "{kind}");
        assert!(!truncated);
        let (same, _, more) = read(&rewound(40_000), kind);
        assert_eq!(same, window);
        assert!(more <= fewer + 64, "{kind}: {more} steps against {fewer}");
    }
}

#[test]
fn facts_of_the_conversation_inside_a_rewind_are_never_skipped() {
    let ledger = ledger(
        &[
            (1, "kept", STARTED),
            (5_000, "gone", STARTED),
            (1, "gone", GOAL),
            (5_000, "gone", STARTED),
            (1, "switch", CLEARED),
            (5_000, "gone", STARTED),
        ],
        &["gone"],
    );
    let (window, truncated, _) = read(&ledger, "activity");
    assert_eq!(window, ["kept", "gone", "context-cleared:switch"]);
    assert!(!truncated);
}
