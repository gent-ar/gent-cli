use std::fs;

use gent_ports::AgentChatProjectionLedger;
use gent_store::SqliteLedger;
use gent_types::{AgentChatConversationId, AgentChatPromptDisposition, WorkspaceFileChange};

use super::record_after;
use crate::agent_chat_checkpoint_api::capture::support::{
    admit, conversation, end, git, prompt, start,
};

fn workspace_changes(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
) -> Vec<serde_json::Value> {
    ledger
        .agent_chat_projection_page(conversation_id, 0, 64)
        .unwrap()
        .events
        .into_iter()
        .map(|event| event.payload["activity"].clone())
        .filter(|activity| activity["type"] == "workspaceChanges")
        .collect()
}

#[test]
fn a_finished_turn_records_the_files_a_shell_wrote_since_the_first_prompt() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let repository = tempfile::tempdir().unwrap();
    let workspace = repository.path().canonicalize().unwrap();
    git(&workspace, &["init", "--quiet"]);
    fs::write(workspace.join("existing.txt"), "kept\n").unwrap();
    git(&workspace, &["add", "--all"]);
    git(&workspace, &["commit", "--quiet", "-m", "base"]);
    fs::write(workspace.join("user-draft.txt"), "edited before the chat\n").unwrap();
    let conversation_id = conversation(&ledger, "git", &workspace);
    let plain = tempfile::tempdir().unwrap();
    let unversioned = conversation(&ledger, "plain", &plain.path().canonicalize().unwrap());
    let head = ledger.agent_chat_projection_head().unwrap();

    let versioned = admit(&ledger, &conversation_id);
    let baseline = ledger.workspace_baseline(&conversation_id.0).unwrap();
    assert!(baseline.is_some());
    fs::write(workspace.join("heredoc.txt"), "one\ntwo\n").unwrap();
    fs::write(workspace.join("existing.txt"), "kept\nmore\n").unwrap();
    start(&ledger, &versioned);
    end(&ledger, &versioned);
    let plain = admit(&ledger, &unversioned);
    start(&ledger, &plain);
    end(&ledger, &plain);
    assert!(ledger.workspace_baseline(&unversioned.0).unwrap().is_none());

    let cursor = record_after(&ledger, head).unwrap();
    assert!(cursor > head);
    let recorded = workspace_changes(&ledger, &conversation_id);
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0]["files"],
        serde_json::to_value(vec![
            WorkspaceFileChange {
                path: "existing.txt".into(),
                added: 1,
                removed: 0,
            },
            WorkspaceFileChange {
                path: "heredoc.txt".into(),
                added: 2,
                removed: 0,
            },
        ])
        .unwrap()
    );
    assert_eq!(recorded[0]["truncated"], false);
    assert!(workspace_changes(&ledger, &unversioned).is_empty());
    let settled = record_after(&ledger, cursor).unwrap();
    assert_eq!(record_after(&ledger, settled).unwrap(), settled);
    assert_eq!(workspace_changes(&ledger, &conversation_id).len(), 1);
}

#[test]
fn commits_without_a_terminal_advance_to_the_head_and_a_later_terminal_records_once() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let repository = tempfile::tempdir().unwrap();
    let workspace = repository.path().canonicalize().unwrap();
    git(&workspace, &["init", "--quiet"]);
    let conversation_id = conversation(&ledger, "git", &workspace);
    let created = ledger.agent_chat_projection_head().unwrap();
    let waiting = prompt(
        &ledger,
        &conversation_id,
        "waiting",
        AgentChatPromptDisposition::Queue,
    );
    let head = ledger.agent_chat_projection_head().unwrap();
    assert!(head > created);

    let cursor = record_after(&ledger, created).unwrap();
    assert_eq!(cursor, head);

    fs::write(workspace.join("written.txt"), "one\n").unwrap();
    start(&ledger, &waiting);
    end(&ledger, &waiting);
    let cursor = record_after(&ledger, cursor).unwrap();
    assert_eq!(workspace_changes(&ledger, &conversation_id).len(), 1);
    let cursor = record_after(&ledger, cursor).unwrap();
    assert_eq!(cursor, ledger.agent_chat_projection_head().unwrap());
    assert_eq!(record_after(&ledger, cursor).unwrap(), cursor);
    assert_eq!(workspace_changes(&ledger, &conversation_id).len(), 1);
}
