use std::{fs, path::Path, process::Command};

use gent_ports::{
    AgentChatCheckpointLedger, AgentChatPromptDispatchLedger, AgentChatPromptLedger,
    AgentChatWorkspaceLedger, Ledger, NormalizedSessionBatchLedger, RunLease, RunSessionBinding,
};
use gent_protocol::AgentChatCheckpointFrame;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationCreate, AgentChatConversationId,
    AgentChatEffort, AgentChatFileCheckpoint, AgentChatMode, AgentChatPromptCreate,
    AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, ConversationActivityFact, ConversationActivityScope,
    DurableTurnPhase, HostEpoch, NormalizedProviderEvent, NormalizedSessionBatch,
    NormalizedSessionLifecycle, ReceiptId, ToolActivity, ToolPhase, WorkspaceRecord,
};

use super::{LaunchCheckpoints, TurnBoundary, record};
use crate::agent_chat_checkpoint_api::{AgentChatCheckpoints, file_edit_capture::keep_before_edit};

pub(crate) fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Gent",
            "-c",
            "user.email=gent@example.invalid",
        ])
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).unwrap()
}

pub(crate) fn repository() -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    git(&root, &["init", "--quiet"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    fs::write(root.join("notes.txt"), "keep me\n").unwrap();
    git(&root, &["add", "--all"]);
    git(&root, &["commit", "--quiet", "-m", "base"]);
    (directory, root)
}

pub(crate) fn conversation(
    ledger: &SqliteLedger,
    key: &str,
    workspace: &Path,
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
                workspace_id: workspace.display().to_string(),
                canonical_path: workspace.display().to_string(),
            },
        )
        .unwrap();
    conversation_id
}

pub(crate) fn prompt(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    key: &str,
    disposition: AgentChatPromptDisposition,
) -> AgentChatPromptSaved {
    let idle = !ledger
        .conversation_has_open_turn(&conversation_id.0)
        .unwrap();
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(format!("request-{}-{key}", conversation_id.0)),
            receipt_id: ReceiptId(format!("receipt-{}-{key}", conversation_id.0)),
            host_epoch: HostEpoch(1),
            conversation_id: conversation_id.clone(),
            disposition,
            text: format!("change the files {key}"),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    if idle {
        LaunchCheckpoints::observer(ledger.clone()).launching(&saved.message.message_id);
    }
    saved
}

pub(crate) fn edit(
    ledger: &SqliteLedger,
    saved: &AgentChatPromptSaved,
    workspace: &Path,
    file: &str,
    content: Option<&[u8]>,
) {
    let path = workspace.join(file);
    keep_before_edit(
        ledger,
        &saved.message.conversation_id,
        &saved.run_id.0,
        &[path.display().to_string()],
    );
    match content {
        Some(content) => {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        None => fs::remove_file(path).unwrap(),
    }
}

pub(crate) fn run_command(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    let (conversation_id, run_id) = (&saved.message.conversation_id, &saved.run_id.0);
    ledger
        .claim_run_lease(&RunLease {
            run_id: run_id.clone(),
            coordinator_id: "daemon".into(),
            host_epoch: HostEpoch(1),
        })
        .unwrap();
    ledger
        .save_run_session_binding(&RunSessionBinding {
            run_id: run_id.clone(),
            provider_session_id: "session".into(),
        })
        .unwrap();
    ledger
        .append_normalized_session_batch(&NormalizedSessionBatch {
            coordinator_id: "daemon".into(),
            conversation_id: conversation_id.clone(),
            run_id: run_id.clone(),
            turn_id: saved.message.turn_id.clone(),
            host_epoch: HostEpoch(1),
            lifecycle_event_id: "lifecycle-command".into(),
            lifecycle: NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::TurnStarted {
                    turn_id: saved.message.turn_id.clone(),
                },
            },
            transcript: None,
            activity_event_id: Some("activity-command".into()),
            activity: Some(ConversationActivityFact::ToolActivity {
                scope: ConversationActivityScope {
                    conversation_id: conversation_id.clone(),
                    run_id: run_id.clone(),
                    turn_id: saved.message.turn_id.clone(),
                    host_epoch: HostEpoch(1),
                    cursor: 0,
                },
                activity: ToolActivity {
                    tool_use_id: "command".into(),
                    tool_name: "Bash".into(),
                    phase: ToolPhase::Started,
                    input: None,
                    output_digest: None,
                    parent_tool_use_id: None,
                },
            }),
        })
        .unwrap();
}

pub(crate) fn admit(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
) -> AgentChatPromptSaved {
    prompt(
        ledger,
        conversation_id,
        "first",
        AgentChatPromptDisposition::Send,
    )
}

pub(crate) fn turn(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    key: &str,
    workspace: &Path,
    file: &str,
    text: &str,
) -> AgentChatPromptSaved {
    let saved = prompt(
        ledger,
        conversation_id,
        key,
        AgentChatPromptDisposition::Send,
    );
    edit(ledger, &saved, workspace, file, Some(text.as_bytes()));
    finish(ledger, &saved, workspace);
    saved
}

pub(crate) fn listed(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
) -> Vec<AgentChatFileCheckpoint> {
    ledger.list_file_checkpoints(&conversation_id.0).unwrap()
}

pub(crate) fn finish(ledger: &SqliteLedger, saved: &AgentChatPromptSaved, workspace: &Path) {
    start(ledger, saved);
    end(ledger, saved);
    record_end(ledger, saved, workspace);
}

pub(crate) fn start(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    crate::readiness_test_support::release(ledger, saved);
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
}

pub(crate) fn end(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    let id = &saved.message.message_id;
    ledger
        .settle_agent_chat_prompt_terminal(id, "daemon", HostEpoch(1), DurableTurnPhase::Completed)
        .unwrap();
}

pub(crate) fn record_end(ledger: &SqliteLedger, saved: &AgentChatPromptSaved, workspace: &Path) {
    record(
        ledger,
        &TurnBoundary {
            host_epoch: HostEpoch(1),
            conversation_id: &saved.message.conversation_id,
            run_id: &saved.run_id.0,
            turn_id: &saved.message.turn_id,
            workspace: &workspace.display().to_string(),
            boundary: AgentChatCheckpointBoundary::TurnEnd,
            during_turn_id: None,
        },
    )
    .unwrap();
}

pub(crate) fn restore(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    checkpoint: &AgentChatFileCheckpoint,
    key: &str,
) -> Result<AgentChatCheckpointFrame, crate::agent_chat_intent_error::AgentChatIntentError> {
    AgentChatCheckpoints::new(ledger.clone(), true).exchange(
        HostEpoch(1),
        AgentChatCheckpointFrame::RestoreCheckpoint {
            request_id: format!("restore-{key}"),
            receipt_id: format!("restore-receipt-{key}"),
            conversation_id: conversation_id.0.clone(),
            checkpoint_id: checkpoint.checkpoint_id.clone(),
            restore_files: true,
            restore_files_confirmation: Some(checkpoint.checkpoint_id.clone()),
        },
    )
}
