use gent_ports::{
    AgentChatConversationConfigLedger, AgentChatProjectionLedger, AgentChatSelectionLedger,
    AgentChatWorkspaceLedger,
};
use gent_types::*;
use rusqlite::{StatementStatus, params};

use super::SUMMARY_CHANGES;
use crate::SqliteLedger;

fn selection(mode: AgentChatMode) -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Codex,
        model: "fixture".into(),
        effort: AgentChatEffort::Medium,
        mode,
    }
}

fn ledger() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    create_conversation(&ledger, "conversation", "run");
    ledger
}

fn create_conversation(ledger: &SqliteLedger, conversation: &str, run: &str) {
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId(format!("create-{conversation}")),
                idempotency_key: format!("create-{conversation}"),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(conversation.into()),
                run_id: AgentChatRunId(run.into()),
                selection: selection(AgentChatMode::Agent),
            },
            &WorkspaceRecord {
                workspace_id: "summary-fixture".into(),
                canonical_path: "/workspace/summary-fixture".into(),
            },
        )
        .unwrap();
}

fn summaries(ledger: &SqliteLedger, after: u64) -> Vec<(u64, serde_json::Value)> {
    ledger
        .agent_chat_projection_page(&AgentChatConversationId("conversation".into()), after, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == "summary")
        .map(|event| (event.cursor, event.payload))
        .collect()
}

fn switch(ledger: &SqliteLedger, key: &str) -> AgentChatSelectionSwitched {
    ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId(key.into()),
            idempotency_key: key.into(),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("conversation".into()),
            parent_run_id: AgentChatRunId("run".into()),
            run_id: AgentChatRunId("switched".into()),
            selection: selection(AgentChatMode::Ask),
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap()
}

#[test]
fn summary_follow_pages_latest_changes_and_then_advances_past_unrelated_events() {
    let ledger = ledger();
    create_conversation(&ledger, "other", "other-run");
    let tail = {
        let connection = ledger.lock().unwrap();
        super::append_summary(&connection, "conversation", "first").unwrap();
        super::append_summary(&connection, "other", "other").unwrap();
        super::append_summary(&connection, "conversation", "latest").unwrap();
        connection.execute(
            "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload)
             VALUES ('conversation', 'unrelated', 'activity', '{}')",
            [],
        ).unwrap();
        u64::try_from(connection.last_insert_rowid()).unwrap()
    };

    let first = ledger.agent_chat_summary_changes(0, 1).unwrap();
    assert_eq!(first.changes.len(), 1);
    assert_eq!(first.changes[0].conversation_id, "other");
    assert_eq!(first.changes[0].run_id.as_deref(), Some("other-run"));
    let second = ledger
        .agent_chat_summary_changes(first.through_cursor, 2)
        .unwrap();
    assert_eq!(second.changes.len(), 1);
    assert_eq!(second.changes[0].conversation_id, "conversation");
    assert_eq!(second.changes[0].cursor, tail - 1);
    assert_eq!(second.through_cursor, tail);
    assert!(
        ledger
            .agent_chat_summary_changes(tail, 2)
            .unwrap()
            .changes
            .is_empty()
    );
}

#[test]
fn a_conversation_without_a_turn_is_announced_once_when_it_is_created() {
    let ledger = ledger();
    create_conversation(&ledger, "draft", "draft-run");
    let announced = ledger.agent_chat_summary_changes(0, 10).unwrap();
    assert_eq!(
        announced
            .changes
            .iter()
            .map(|change| (change.conversation_id.as_str(), change.run_id.as_deref()))
            .collect::<Vec<_>>(),
        [("conversation", Some("run")), ("draft", Some("draft-run"))]
    );
    assert!(
        ledger
            .agent_chat_summary_changes(announced.through_cursor, 10)
            .unwrap()
            .changes
            .is_empty()
    );
}

fn change_steps(ledger: &SqliteLedger, after: u64, limit: u16) -> i32 {
    let connection = ledger.lock().unwrap();
    let mut statement = connection.prepare(SUMMARY_CHANGES).unwrap();
    let mut rows = statement.query(params![after, limit]).unwrap();
    while rows.next().unwrap().is_some() {}
    drop(rows);
    statement.get_status(StatementStatus::VmStep)
}

fn follow_costs(conversations: usize) -> (i32, i32) {
    let ledger = ledger();
    for index in 1..conversations {
        create_conversation(&ledger, &format!("idle-{index}"), &format!("run-{index}"));
    }
    let tail = ledger
        .agent_chat_summary_changes(0, u16::MAX)
        .unwrap()
        .through_cursor;
    ledger
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload)
             VALUES ('conversation', 'streamed', 'activity', '{}')",
            [],
        )
        .unwrap();
    (
        change_steps(&ledger, tail, 100),
        change_steps(&ledger, 0, 10),
    )
}

#[test]
fn a_streamed_commit_and_a_first_page_cost_the_same_however_many_conversations_exist() {
    let (small, large) = (follow_costs(20), follow_costs(400));
    assert!(
        large.0 <= small.0 + 8 && large.1 <= small.1 + 8,
        "{large:?} steps beside 400 conversations against {small:?} beside 20"
    );
}

#[test]
fn summary_changes_are_read_from_the_new_summary_events() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let plan = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {SUMMARY_CHANGES}"))
        .unwrap()
        .query_map(params![0, 100], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        plan.iter().any(|step| step.starts_with("SEARCH p USING")
            && step.contains("agent_chat_projection_events_summaries (cursor>?)")),
        "{plan:#?}"
    );
    assert!(
        plan.iter().any(|step| {
            step.starts_with("SEARCH later USING")
            && step.contains(
                "agent_chat_projection_events_by_kind (conversation_id=? AND kind=? AND cursor>?)"
            )
        }),
        "{plan:#?}"
    );
    assert!(
        plan.iter()
            .all(|step| !step.starts_with("SCAN") && !step.contains("TEMP B-TREE")),
        "{plan:#?}"
    );
}

#[test]
fn a_selection_switch_appends_exactly_one_summary_event_naming_the_run_it_updated() {
    let ledger = ledger();
    let created = summaries(&ledger, 0)[0].0;
    switch(&ledger, "switch");
    switch(&ledger, "switch");
    let appended = summaries(&ledger, created);
    assert_eq!(appended.len(), 1);
    assert_eq!(appended[0].1, serde_json::json!({"runId": "run"}));
    assert!(summaries(&ledger, appended[0].0).is_empty());
}

#[test]
fn a_conversation_config_save_appends_a_summary_event() {
    let ledger = ledger();
    let created = summaries(&ledger, 0)[0].0;
    ledger
        .save_conversation_config(&AgentChatConversationConfigRecord {
            conversation_id: AgentChatConversationId("conversation".into()),
            revision: 1,
            system_prompt: None,
            append_system_prompt: false,
            max_turns: None,
            thinking_enabled: None,
            disallowed_tools: Vec::new(),
            containment: Containment::Sandboxed,
        })
        .unwrap();
    assert_eq!(
        summaries(&ledger, created)
            .into_iter()
            .map(|(_, payload)| payload)
            .collect::<Vec<_>>(),
        vec![serde_json::json!({"runId": "run"})]
    );
}
