use gent_ports::{
    AgentChatConversationConfigLedger, AgentChatProjectionLedger, AgentChatSelectionLedger,
    AgentChatWorkspaceLedger,
};
use gent_types::*;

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
fn a_selection_switch_appends_exactly_one_summary_event_naming_the_run_it_updated() {
    let ledger = ledger();
    assert!(summaries(&ledger, 0).is_empty());
    switch(&ledger, "switch");
    switch(&ledger, "switch");
    let appended = summaries(&ledger, 0);
    assert_eq!(appended.len(), 1);
    assert_eq!(appended[0].1, serde_json::json!({"runId": "run"}));
    assert!(summaries(&ledger, appended[0].0).is_empty());
}

#[test]
fn a_conversation_config_save_appends_a_summary_event() {
    let ledger = ledger();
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
        summaries(&ledger, 0)
            .into_iter()
            .map(|(_, payload)| payload)
            .collect::<Vec<_>>(),
        vec![serde_json::json!({"runId": "run"})]
    );
}
