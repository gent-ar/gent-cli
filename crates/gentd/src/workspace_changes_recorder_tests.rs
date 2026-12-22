use std::{fs, process::Command};

use gent_ports::{
    AgentChatProjectionLedger, AgentChatPromptDispatchLedger, AgentChatPromptLedger,
    AgentChatWorkspaceLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, DurableTurnPhase, HostEpoch, ReceiptId,
    WorkspaceFileChange, WorkspaceRecord,
};

use super::record_after;
use crate::agent_chat_checkpoint_api::capture::PromptSnapshots;

fn prepare_baseline(
    ledger: &SqliteLedger,
    conversation_id: &str,
) -> Result<Option<String>, gent_ports::LedgerError> {
    PromptSnapshots::prepare(ledger, conversation_id).map(|snapshots| snapshots.baseline)
}

fn git(directory: &std::path::Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args([
                "-c",
                "user.name=Gent",
                "-c",
                "user.email=gent@example.invalid"
            ])
            .args(args)
            .current_dir(directory)
            .status()
            .unwrap()
            .success()
    );
}

fn conversation(
    ledger: &SqliteLedger,
    key: &str,
    workspace: &std::path::Path,
) -> AgentChatConversationId {
    let conversation_id = AgentChatConversationId(format!("conversation-{key}"));
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId(format!("create-{key}")),
                idempotency_key: format!("create-{key}"),
                host_epoch: HostEpoch(1),
                conversation_id: conversation_id.clone(),
                run_id: AgentChatRunId(format!("run-{key}")),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Claude,
                    model: "haiku".into(),
                    effort: AgentChatEffort::Low,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: format!("workspace-{key}"),
                canonical_path: workspace.display().to_string(),
            },
        )
        .unwrap();
    conversation_id
}

fn finished_turn(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    key: &str,
    workspace_baseline: Option<&str>,
) {
    let prompt = AgentChatPromptCreate {
        request_id: AgentChatRequestId(format!("request-{key}")),
        receipt_id: ReceiptId(format!("receipt-{key}")),
        host_epoch: HostEpoch(1),
        conversation_id: conversation_id.clone(),
        disposition: AgentChatPromptDisposition::Send,
        text: "write files".into(),
        attachment_ids: vec![],
        tool_source_ids: vec![],
    };
    let saved = match workspace_baseline {
        Some(tree) => ledger.save_agent_chat_prompt_with_workspace_baseline(&prompt, tree),
        None => ledger.save_agent_chat_prompt(&prompt),
    }
    .unwrap();
    crate::readiness_test_support::release(ledger, &saved);
    ledger
        .claim_agent_chat_prompt_dispatch("daemon", HostEpoch(1), AgentChatProvider::Claude)
        .unwrap()
        .unwrap();
    let id = &saved.message.message_id;
    ledger
        .begin_agent_chat_prompt_launch(id, "daemon", HostEpoch(1))
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(id, "daemon", HostEpoch(1))
        .unwrap();
    ledger
        .settle_agent_chat_prompt_terminal(id, "daemon", HostEpoch(1), DurableTurnPhase::Completed)
        .unwrap();
}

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

    let baseline = prepare_baseline(&ledger, &conversation_id.0)
        .unwrap()
        .unwrap();
    assert!(!ledger.has_workspace_baseline(&conversation_id.0).unwrap());
    assert!(prepare_baseline(&ledger, &unversioned.0).unwrap().is_none());
    fs::write(workspace.join("heredoc.txt"), "one\ntwo\n").unwrap();
    fs::write(workspace.join("existing.txt"), "kept\nmore\n").unwrap();
    finished_turn(&ledger, &conversation_id, "git", Some(&baseline));
    finished_turn(&ledger, &unversioned, "plain", None);
    assert!(
        prepare_baseline(&ledger, &conversation_id.0)
            .unwrap()
            .is_none()
    );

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
    let start = ledger.agent_chat_projection_head().unwrap();
    let baseline = prepare_baseline(&ledger, &conversation_id.0)
        .unwrap()
        .unwrap();
    ledger
        .record_workspace_baseline(&conversation_id.0, &baseline, HostEpoch(1))
        .unwrap();
    ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("request-waiting".into()),
            receipt_id: ReceiptId("receipt-waiting".into()),
            host_epoch: HostEpoch(1),
            conversation_id: conversation_id.clone(),
            disposition: AgentChatPromptDisposition::Queue,
            text: "later".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    let head = ledger.agent_chat_projection_head().unwrap();
    assert!(head > start);

    let cursor = record_after(&ledger, start).unwrap();
    assert_eq!(cursor, head);

    fs::write(workspace.join("written.txt"), "one\n").unwrap();
    finished_turn(&ledger, &conversation_id, "git", None);
    let cursor = record_after(&ledger, cursor).unwrap();
    assert_eq!(workspace_changes(&ledger, &conversation_id).len(), 1);
    let cursor = record_after(&ledger, cursor).unwrap();
    assert_eq!(cursor, ledger.agent_chat_projection_head().unwrap());
    assert_eq!(record_after(&ledger, cursor).unwrap(), cursor);
    assert_eq!(workspace_changes(&ledger, &conversation_id).len(), 1);
}
