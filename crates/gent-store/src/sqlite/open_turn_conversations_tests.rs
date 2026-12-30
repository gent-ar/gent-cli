use std::path::Path;

use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger,
    OpenTurnConversation, OpenTurnLedger,
};
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatConversationWorktree,
    AgentChatEffort, AgentChatMode, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatPromptSaved, AgentChatProvider, AgentChatRequestId, AgentChatRunId,
    AgentChatSelection, DurableTurnPhase, HostEpoch, ReceiptId, WorkspaceRecord,
};

use crate::SqliteLedger;

fn create(ledger: &SqliteLedger, key: &str, workspace: &Path, worktree: Option<&Path>) {
    let create = AgentChatConversationCreate {
        receipt_id: ReceiptId(format!("create-{key}")),
        idempotency_key: format!("create-{key}"),
        host_epoch: HostEpoch(1),
        conversation_id: AgentChatConversationId(key.into()),
        run_id: AgentChatRunId(format!("run-{key}")),
        selection: AgentChatSelection {
            provider: AgentChatProvider::Codex,
            model: "gpt-5.6".into(),
            effort: AgentChatEffort::Low,
            mode: AgentChatMode::Agent,
        },
    };
    let record = WorkspaceRecord {
        workspace_id: format!("workspace-{}", workspace.to_string_lossy()),
        canonical_path: workspace.to_string_lossy().into_owned(),
    };
    match worktree {
        Some(path) => ledger.create_agent_chat_conversation_placed(
            &create,
            &record,
            Some(&AgentChatConversationWorktree {
                path: path.to_string_lossy().into_owned(),
                branch: format!("branch-{key}"),
            }),
            None,
            false,
        ),
        None => ledger.create_agent_chat_conversation_in_workspace(&create, &record),
    }
    .unwrap();
}

fn prompt(ledger: &SqliteLedger, key: &str, request: &str) -> AgentChatPromptSaved {
    ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(request.into()),
            receipt_id: ReceiptId(format!("receipt-{request}")),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId(key.into()),
            disposition: AgentChatPromptDisposition::Send,
            text: format!("prompt {request}"),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap()
}

fn start(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    let epoch = HostEpoch(1);
    let message = &saved.message.message_id;
    ledger
        .release_agent_chat_prompt_after_readiness(message, &saved.run_id, epoch)
        .unwrap();
    ledger
        .claim_agent_chat_prompt_dispatch("daemon", epoch, AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    ledger
        .begin_agent_chat_prompt_launch(message, "daemon", epoch)
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(message, "daemon", epoch)
        .unwrap();
}

fn settle(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    start(ledger, saved);
    let epoch = HostEpoch(1);
    let message = &saved.message.message_id;
    ledger
        .settle_agent_chat_prompt_terminal(message, "daemon", epoch, DurableTurnPhase::Completed)
        .unwrap();
}

fn ids(open: &[OpenTurnConversation]) -> Vec<&str> {
    open.iter()
        .map(|conversation| conversation.conversation_id.0.as_str())
        .collect()
}

#[test]
fn only_conversations_executing_in_or_under_the_directory_with_an_open_turn_are_listed() {
    let temporary = tempfile::tempdir().unwrap();
    let full = std::fs::canonicalize(temporary.path()).unwrap();
    let root = Path::new(full.to_str().unwrap().trim_start_matches(r"\\?\"));
    let repository = root.join("repository");
    let tree = root.join("trees").join("feature");
    let sibling = root.join("trees").join("feature-2");
    for directory in [&repository, &tree.join("nested"), &sibling] {
        std::fs::create_dir_all(directory).unwrap();
    }
    let ledger = SqliteLedger::in_memory().unwrap();
    create(&ledger, "bound", &repository, Some(&tree));
    create(&ledger, "nested", &tree.join("nested"), None);
    create(&ledger, "sibling", &repository, Some(&sibling));
    create(&ledger, "idle", &repository, Some(&tree));
    create(&ledger, "settled", &repository, Some(&tree));
    create(&ledger, "main", &repository, None);
    create(&ledger, "running", &repository, Some(&tree));
    for key in ["bound", "nested", "sibling", "main"] {
        prompt(&ledger, key, key);
    }
    let saved = prompt(&ledger, "settled", "settled");
    settle(&ledger, &saved);
    let running = prompt(&ledger, "running", "running");
    start(&ledger, &running);

    let canonical = std::fs::canonicalize(&tree).unwrap();
    let mut spelled = canonical.to_string_lossy().into_owned();
    if cfg!(windows) {
        spelled = spelled.to_uppercase().replace('\\', "/") + "/";
    }
    for directory in [tree.to_string_lossy().into_owned(), spelled] {
        let open = ledger.open_turn_conversations_within(&directory).unwrap();
        assert_eq!(ids(&open), ["bound", "nested", "running"], "{directory}");
        assert_eq!(open[0].execution_path, tree.to_string_lossy());
    }
    assert_eq!(
        ids(&ledger
            .open_turn_conversations_within(&sibling.to_string_lossy())
            .unwrap()),
        ["sibling"]
    );
    assert!(
        ledger
            .open_turn_conversations_within(&root.join("missing").to_string_lossy())
            .unwrap()
            .is_empty()
    );
}
