use gent_ports::{AgentChatCheckpointLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger};
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationCreate, AgentChatConversationId,
    AgentChatEffort, AgentChatMode, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatProvider, AgentChatRequestId, AgentChatRunId, AgentChatSelection,
    AgentChatTurnCheckpointCapture, HostEpoch, ReceiptId, WorkspaceFileChange, WorkspaceRecord,
};

use crate::SqliteLedger;

fn conversation() -> (SqliteLedger, AgentChatConversationId) {
    let ledger = SqliteLedger::in_memory().unwrap();
    let conversation = AgentChatConversationId("conversation".into());
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create-receipt".into()),
                idempotency_key: "create-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: conversation.clone(),
                run_id: AgentChatRunId("root".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Claude,
                    model: "claude-sonnet".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    (ledger, conversation)
}

fn prompt_turn(
    ledger: &SqliteLedger,
    conversation: &AgentChatConversationId,
    index: u32,
) -> String {
    ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(format!("prompt-{index}")),
            receipt_id: ReceiptId(format!("prompt-receipt-{index}")),
            host_epoch: HostEpoch(1),
            conversation_id: conversation.clone(),
            disposition: AgentChatPromptDisposition::Send,
            attachment_ids: vec![],
            tool_source_ids: vec![],
            text: format!("prompt {index}"),
        })
        .unwrap()
        .message
        .turn_id
}

fn capture(
    conversation: &AgentChatConversationId,
    turn_id: &str,
    boundary: AgentChatCheckpointBoundary,
    created_at_unix_ms: u64,
) -> AgentChatTurnCheckpointCapture {
    AgentChatTurnCheckpointCapture {
        checkpoint_id: format!("checkpoint-{}-{created_at_unix_ms}", boundary.as_str()),
        host_epoch: HostEpoch(1),
        conversation_id: conversation.clone(),
        run_id: AgentChatRunId("root".into()),
        turn_id: Some(turn_id.into()),
        boundary,
        during_turn_id: None,
        restoring_checkpoint_id: None,
        commit: Some(format!("{created_at_unix_ms:040}")),
        changed_files: vec![WorkspaceFileChange {
            path: "src/main.rs".into(),
            added: 2,
            removed: 1,
        }],
        changed_files_truncated: false,
        created_at_unix_ms,
    }
}

#[test]
fn turn_boundaries_carry_the_ordinal_before_and_after_their_prompt() {
    let (ledger, conversation) = conversation();
    let first = prompt_turn(&ledger, &conversation, 1);
    let second = prompt_turn(&ledger, &conversation, 2);
    let start = ledger
        .save_turn_checkpoint(
            &capture(
                &conversation,
                &second,
                AgentChatCheckpointBoundary::TurnStart,
                1,
            ),
            50,
        )
        .unwrap();
    let mut end_capture = capture(
        &conversation,
        &first,
        AgentChatCheckpointBoundary::TurnEnd,
        2,
    );
    end_capture.commit = None;
    let end = ledger.save_turn_checkpoint(&end_capture, 50).unwrap();

    assert_eq!(start.checkpoint.message_ordinal, 1);
    assert!(start.checkpoint.files_available);
    assert_eq!(end.checkpoint.message_ordinal, 1);
    assert!(!end.checkpoint.files_available);
    assert_eq!(end.checkpoint.changed_files[0].path, "src/main.rs");
    let listed = ledger.list_file_checkpoints(&conversation.0).unwrap();
    assert_eq!(listed, vec![end.checkpoint.clone(), start.checkpoint]);
    assert_eq!(
        ledger.latest_checkpoint_commit(&conversation.0).unwrap(),
        None
    );
    let replayed = ledger.save_turn_checkpoint(&end_capture, 50).unwrap();
    assert!(end.created && !replayed.created);
    assert_eq!(replayed.checkpoint, end.checkpoint);
}

#[test]
fn retention_keeps_the_newest_checkpoints_and_names_the_evicted_ones() {
    let (ledger, conversation) = conversation();
    let turn = prompt_turn(&ledger, &conversation, 1);
    let mut evicted = Vec::new();
    for created in 1..=5 {
        let mut checkpoint = capture(
            &conversation,
            &turn,
            AgentChatCheckpointBoundary::TurnEnd,
            created,
        );
        checkpoint.turn_id = Some(format!("{turn}-{created}"));
        if created == 2 {
            checkpoint.commit = None;
        }
        evicted.extend(
            ledger
                .save_turn_checkpoint(&checkpoint, 3)
                .unwrap()
                .evicted_checkpoint_ids,
        );
    }
    let retained: Vec<String> = ledger
        .list_file_checkpoints(&conversation.0)
        .unwrap()
        .into_iter()
        .map(|checkpoint| checkpoint.checkpoint_id)
        .collect();
    assert_eq!(
        retained,
        vec![
            "checkpoint-turnEnd-5",
            "checkpoint-turnEnd-4",
            "checkpoint-turnEnd-3"
        ]
    );
    assert_eq!(evicted, vec!["checkpoint-turnEnd-1"]);
    let mut before = capture(
        &conversation,
        &turn,
        AgentChatCheckpointBoundary::BeforeRestore,
        6,
    );
    before.turn_id = None;
    before.restoring_checkpoint_id = Some("checkpoint-turnEnd-3".into());
    let saved = ledger.save_turn_checkpoint(&before, 1).unwrap();
    assert_eq!(saved.evicted_checkpoint_ids, ["checkpoint-turnEnd-4"]);
    assert_eq!(
        ledger
            .list_file_checkpoints(&conversation.0)
            .unwrap()
            .into_iter()
            .map(|checkpoint| (checkpoint.checkpoint_id, checkpoint.boundary))
            .collect::<Vec<_>>(),
        [
            (
                before.checkpoint_id,
                AgentChatCheckpointBoundary::BeforeRestore
            ),
            (
                "checkpoint-turnEnd-5".into(),
                AgentChatCheckpointBoundary::TurnEnd
            ),
            (
                "checkpoint-turnEnd-3".into(),
                AgentChatCheckpointBoundary::TurnEnd
            ),
        ]
    );
    assert_eq!(
        ledger.latest_checkpoint_commit(&conversation.0).unwrap(),
        Some(format!("{:040}", 6))
    );
}

#[test]
fn opening_a_ledger_with_client_snapshots_keeps_them_as_conversation_only_checkpoints() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    {
        let ledger = SqliteLedger::open(&path).unwrap();
        let conversation = AgentChatConversationId("conversation".into());
        ledger
            .create_agent_chat_conversation_in_workspace(
                &AgentChatConversationCreate {
                    receipt_id: ReceiptId("create-receipt".into()),
                    idempotency_key: "create-key".into(),
                    host_epoch: HostEpoch(1),
                    conversation_id: conversation,
                    run_id: AgentChatRunId("root".into()),
                    selection: AgentChatSelection {
                        provider: AgentChatProvider::Claude,
                        model: "claude-sonnet".into(),
                        effort: AgentChatEffort::Medium,
                        mode: AgentChatMode::Agent,
                    },
                },
                &WorkspaceRecord {
                    workspace_id: "workspace".into(),
                    canonical_path: "/workspace".into(),
                },
            )
            .unwrap();
        ledger
            .lock()
            .unwrap()
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 ALTER TABLE agent_chat_file_checkpoints DROP COLUMN turn_id;
                 ALTER TABLE agent_chat_file_checkpoints DROP COLUMN boundary;
                 ALTER TABLE agent_chat_file_checkpoints DROP COLUMN commit_oid;
                 ALTER TABLE agent_chat_file_checkpoints DROP COLUMN changed_files_json;
                 ALTER TABLE agent_chat_file_checkpoints DROP COLUMN changed_files_truncated;
                 CREATE TABLE agent_chat_checkpoint_files (checkpoint_id TEXT NOT NULL, file_path TEXT NOT NULL, storage_key TEXT NOT NULL, byte_len INTEGER NOT NULL, PRIMARY KEY (checkpoint_id, file_path));
                 INSERT INTO agent_chat_file_checkpoints (checkpoint_id, idempotency_key, conversation_id, run_id, message_ordinal, created_at_unix_ms) VALUES ('legacy', 'legacy-key', 'conversation', 'root', 2, 5);
                 INSERT INTO agent_chat_checkpoint_files VALUES ('legacy', '/workspace/main.rs', 'sha256/x', 3);",
            )
            .unwrap();
    }
    let ledger = SqliteLedger::open(&path).unwrap();
    let listed = ledger.list_file_checkpoints("conversation").unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (
            listed[0].boundary,
            listed[0].message_ordinal,
            listed[0].files_available,
            listed[0].turn_id.clone()
        ),
        (AgentChatCheckpointBoundary::TurnEnd, 2, false, None)
    );
    let remaining: i64 = ledger
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'agent_chat_checkpoint_files'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 0);
}
