use gent_ports::{
    AgentChatPromptLedger, ConversationLinkLedger, Ledger, NormalizedSessionBatchLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatRequestId,
    ConversationActivityFact, ConversationLink, HostEpoch, ReceiptId, ToolPhase, TurnPhase,
};

#[allow(dead_code)]
#[path = "restart_settlement/support.rs"]
mod support;

use support::{OLD, conversation, prompt_turn, record, scope, tool};

type State = (String, String, Option<String>, bool);

fn linked(ledger: &SqliteLedger, children: &[&str]) {
    conversation(ledger, "parent", 1);
    for child in children {
        conversation(ledger, child, 1);
        ledger
            .record_conversation_link(
                &ConversationLink {
                    parent_conversation_id: "conversation-parent".into(),
                    child_conversation_id: format!("conversation-{child}"),
                    label: (*child).into(),
                    created_run_id: "run-parent".into(),
                    created_turn_id: "links:conversation-parent".into(),
                    created_at_unix_seconds: 1,
                },
                &[],
                &format!("link-{child}"),
            )
            .unwrap();
    }
}

fn states(path: &std::path::Path) -> Vec<State> {
    let connection = rusqlite::Connection::open(path).unwrap();
    let mut statement = connection
        .prepare("SELECT json_extract(payload, '$.activity.childConversationId'), json_extract(payload, '$.activity.phase'), json_extract(payload, '$.activity.excerpt'), json_extract(payload, '$.turnId') IS NOT NULL FROM agent_chat_projection_events WHERE conversation_id = 'conversation-parent' AND json_extract(payload, '$.activity.type') = 'linkedConversationState' ORDER BY cursor")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn state(child: &str, phase: &str, excerpt: Option<&str>) -> State {
    (
        format!("conversation-{child}"),
        phase.into(),
        excerpt.map(Into::into),
        false,
    )
}

fn reply(path: &std::path::Path, child: &str, turn: &str, text: &str) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) VALUES (?1, (SELECT COALESCE(MAX(cursor), 0) + 1 FROM agent_chat_transcript_events WHERE conversation_id = ?1), ?2, ?3, ?4, 'assistantMessage', ?5, 0)",
            [
                format!("conversation-{child}"),
                format!("reply-{turn}"),
                turn.to_owned(),
                format!("run-{child}"),
                text.to_owned(),
            ],
        )
        .unwrap();
}

fn finish(ledger: &SqliteLedger, child: &str, turn: &str) {
    record(
        ledger,
        child,
        turn,
        1,
        vec![ConversationActivityFact::Terminal {
            scope: scope(child, turn, 1),
            phase: TurnPhase::Ready,
            cause: None,
        }],
    );
}

fn number(path: &std::path::Path, query: &str) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(query, [], |row| row.get(0))
        .unwrap()
}

const RECENCY: &str = "SELECT updated_at_unix_ms FROM agent_chat_conversations WHERE conversation_id = 'conversation-parent'";

fn set_old(path: &std::path::Path) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE agent_chat_conversations SET updated_at_unix_ms = ?1",
            [OLD],
        )
        .unwrap();
}

#[test]
fn a_child_turn_start_and_settlement_are_recorded_in_the_parent_without_touching_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    linked(&ledger, &["child"]);
    let parent_turn = prompt_turn(&ledger, "parent");
    set_old(&path);
    let end = format!(
        "SELECT last_projection_cursor FROM agent_chat_projection_turns WHERE turn_id = '{parent_turn}'"
    );
    let window_end = number(&path, &end);

    let turn = prompt_turn(&ledger, "child");
    assert_eq!(states(&path), [state("child", "active", None)]);

    let long = "é".repeat(400);
    reply(&path, "child", &turn, &long);
    finish(&ledger, "child", &turn);
    let excerpt = "é".repeat(100);
    assert_eq!(
        states(&path),
        [
            state("child", "active", None),
            state("child", "completed", Some(&excerpt)),
        ]
    );
    assert_eq!(number(&path, RECENCY), OLD);
    assert_eq!(number(&path, &end), window_end);
}

#[test]
fn the_window_carry_holds_only_the_latest_state_of_each_child() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    linked(&ledger, &["first", "second"]);
    let first = prompt_turn(&ledger, "first");
    reply(&path, "first", &first, "one");
    finish(&ledger, "first", &first);
    prompt_turn(&ledger, "second");
    let before = number(
        &path,
        "SELECT MAX(cursor) FROM agent_chat_projection_events",
    ) + 1;

    let carry = ledger
        .projection_window_carry("conversation-parent", u64::try_from(before).unwrap())
        .unwrap();

    let carried: Vec<_> = carry
        .events
        .iter()
        .filter(|event| event.payload["activity"]["type"] == "linkedConversationState")
        .map(|event| {
            (
                event.payload["activity"]["childConversationId"].clone(),
                event.payload["activity"]["phase"].clone(),
            )
        })
        .collect();
    assert_eq!(
        carried,
        [
            ("conversation-first".into(), "completed".into()),
            ("conversation-second".into(), "active".into()),
        ]
    );
}

#[test]
fn restart_derives_the_end_of_an_unfinished_child_turn_without_recording_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    linked(&ledger, &["child"]);
    let turn = ledger
        .start_provider_turn("conversation-child", "run-child", HostEpoch(1))
        .unwrap();
    record(
        &ledger,
        "child",
        &turn,
        1,
        vec![tool("child", &turn, 1, "command", ToolPhase::Started)],
    );
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();

    let recorded = states(&path);
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let ended = ledger
        .projection_liveness("conversation-parent", 1, i64::MAX.unsigned_abs(), &[])
        .unwrap()
        .ended;
    assert!(
        ended.iter().any(|item| matches!(
            item,
            gent_types::EndedItem::LinkedConversation {
                child_conversation_id,
                phase: gent_types::DurableTurnPhase::Interrupted,
            } if child_conversation_id == "conversation-child"
        )),
        "{ended:?}"
    );
}

#[test]
fn an_unchanged_state_is_not_recorded_twice() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    linked(&ledger, &["child"]);
    ledger
        .start_provider_turn("conversation-child", "run-child", HostEpoch(1))
        .unwrap();
    ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("queued".into()),
            receipt_id: ReceiptId("queued-receipt".into()),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("conversation-child".into()),
            disposition: AgentChatPromptDisposition::Queue,
            text: "again".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    assert_eq!(states(&path), [state("child", "active", None)]);
}
