use gent_ports::{
    AgentChatArchiveLedger, AgentChatPromptLedger, AgentChatReadLedger, AgentChatWorkspaceLedger,
    ConversationLedger, Ledger, LedgerError,
};
use gent_types::*;

use super::PURGE;
use crate::SqliteLedger;

const WORKSPACE: &str = "temporary-fixture";

fn create(ledger: &SqliteLedger, id: &str, temporary: bool) {
    ledger
        .create_agent_chat_conversation_placed(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId(format!("create-{id}")),
                idempotency_key: format!("create-{id}"),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(id.into()),
                run_id: AgentChatRunId(format!("run-{id}")),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "fixture".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: WORKSPACE.into(),
                canonical_path: "/workspace/temporary-fixture".into(),
            },
            None,
            None,
            temporary,
        )
        .unwrap();
}

fn prompt(ledger: &SqliteLedger, id: &str, key: &str) -> Result<AgentChatPromptSaved, LedgerError> {
    ledger.save_agent_chat_prompt(&AgentChatPromptCreate {
        request_id: AgentChatRequestId(format!("request-{id}-{key}")),
        receipt_id: ReceiptId(format!("receipt-{id}-{key}")),
        host_epoch: HostEpoch(1),
        conversation_id: AgentChatConversationId(id.into()),
        disposition: AgentChatPromptDisposition::Send,
        text: "hello".into(),
        attachment_ids: vec![],
        tool_source_ids: vec![],
    })
}

fn populated() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    create(&ledger, "kept", false);
    create(&ledger, "inline", true);
    for id in ["kept", "inline"] {
        prompt(&ledger, id, "first").unwrap();
        ledger
            .rename_agent_chat_conversation(
                &ReceiptId(format!("rename-{id}")),
                HostEpoch(1),
                &AgentChatConversationId(id.into()),
                Some("named"),
            )
            .unwrap();
    }
    ledger
}

fn listed(ledger: &SqliteLedger) -> Vec<String> {
    ledger
        .list_conversations()
        .unwrap()
        .into_iter()
        .map(|item| item.conversation_id)
        .collect()
}

fn summarised(ledger: &SqliteLedger) -> Vec<String> {
    ledger
        .agent_chat_summary_changes(0, 100)
        .unwrap()
        .changes
        .into_iter()
        .map(|change| change.conversation_id)
        .collect()
}

fn identities(ledger: &SqliteLedger, id: &str) -> Vec<String> {
    let connection = ledger.lock().unwrap();
    let mut ids = vec![id.to_owned()];
    for query in [
        "SELECT run_id FROM runs WHERE conversation_id = ?1",
        "SELECT turn_id FROM turns WHERE conversation_id = ?1",
        "SELECT message_id FROM conversation_messages WHERE conversation_id = ?1",
    ] {
        let mut statement = connection.prepare(query).unwrap();
        let rows = statement
            .query_map([id], |row| row.get::<_, String>(0))
            .unwrap();
        ids.extend(rows.map(Result::unwrap));
    }
    ids
}

fn rows_naming(ledger: &SqliteLedger, ids: &[String]) -> Vec<String> {
    let connection = ledger.lock().unwrap();
    let tables = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT IN ('receipts', 'sqlite_sequence')")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    let mut found = Vec::new();
    for table in tables {
        let columns = connection
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .unwrap()
            .query_map([&table], |row| row.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        for column in columns {
            for id in ids {
                let count: i64 = connection
                    .query_row(
                        &format!("SELECT COUNT(*) FROM \"{table}\" WHERE CAST(\"{column}\" AS TEXT) = ?1 OR instr(CAST(\"{column}\" AS TEXT), '\"' || ?1 || '\"') > 0"),
                        [id],
                        |row| row.get(0),
                    )
                    .unwrap();
                if count > 0 {
                    found.push(format!("{table}.{column}"));
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

#[test]
fn a_temporary_conversation_works_but_is_never_listed_summarised_or_a_peer() {
    let ledger = populated();
    assert_eq!(listed(&ledger), vec!["kept".to_owned()]);
    assert_eq!(summarised(&ledger), vec!["kept".to_owned()]);
    assert_eq!(
        ledger.workspace_peers("kept", 10).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        ledger
            .read_agent_chat_detail("inline")
            .unwrap()
            .current_run_id,
        "run-inline"
    );
}

#[test]
fn only_a_temporary_conversation_is_discarded_and_it_refuses_prompts_at_once() {
    let ledger = populated();
    assert!(matches!(
        ledger.discard_temporary_conversation("kept"),
        Err(LedgerError::Rejected(
            AgentChatRejection::ConversationNotTemporary
        ))
    ));
    assert!(!ledger.discard_temporary_conversation("missing").unwrap());
    assert!(ledger.discard_temporary_conversation("inline").unwrap());
    assert!(ledger.agent_chat_conversation_discarded("inline").unwrap());
    assert!(!ledger.agent_chat_conversation_discarded("kept").unwrap());
    assert!(prompt(&ledger, "inline", "after").is_err());
    prompt(&ledger, "kept", "after").unwrap();
}

#[test]
fn purging_a_discarded_conversation_leaves_no_row_that_names_it() {
    let ledger = populated();
    let inline = identities(&ledger, "inline");
    let kept = identities(&ledger, "kept");
    assert!(inline.len() > 3);
    assert_ne!(rows_naming(&ledger, &inline), Vec::<String>::new());
    ledger.purge_discarded_conversation("inline").unwrap();
    assert_ne!(rows_naming(&ledger, &inline), Vec::<String>::new());
    ledger.discard_temporary_conversation("inline").unwrap();
    ledger.purge_discarded_conversation("inline").unwrap();
    assert_eq!(rows_naming(&ledger, &inline), Vec::<String>::new());
    assert!(!ledger.discard_temporary_conversation("inline").unwrap());
    assert!(ledger.read_agent_chat_detail("inline").is_err());
    assert_eq!(identities(&ledger, "kept"), kept);
    assert_eq!(listed(&ledger), vec!["kept".to_owned()]);
    prompt(&ledger, "kept", "after").unwrap();
}

#[test]
fn a_restart_removes_every_temporary_conversation_and_keeps_the_others() {
    let ledger = populated();
    create(&ledger, "discarded", true);
    ledger.discard_temporary_conversation("discarded").unwrap();
    let inline = identities(&ledger, "inline");
    let epoch = ledger.close_ingress(HostEpoch(1)).unwrap().epoch;
    ledger.fence_and_open(epoch).unwrap();
    assert_eq!(rows_naming(&ledger, &inline), Vec::<String>::new());
    assert!(ledger.read_agent_chat_detail("discarded").is_err());
    assert!(ledger.read_agent_chat_detail("kept").is_ok());
    assert_eq!(listed(&ledger), vec!["kept".to_owned()]);
}

#[test]
fn every_table_that_refers_to_a_purged_table_is_purged_too() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let purged = |table: &str| {
        PURGE.iter().any(|statement| {
            statement.starts_with(&format!("DELETE FROM {table} "))
                || statement.starts_with(&format!("UPDATE {table} "))
        })
    };
    let connection = ledger.lock().unwrap();
    let references = connection
        .prepare("SELECT m.name, f.\"table\" FROM sqlite_master m, pragma_foreign_key_list(m.name) f WHERE m.type = 'table'")
        .unwrap()
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    assert!(references.len() > 50);
    let unpurged = references
        .into_iter()
        .filter(|(child, parent)| purged(parent) && !purged(child))
        .collect::<Vec<_>>();
    assert_eq!(unpurged, Vec::new());
}
