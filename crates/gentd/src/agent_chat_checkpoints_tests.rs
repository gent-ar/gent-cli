use std::{fs, path::Path, process::Command};

use gent_ports::{
    AgentChatCheckpointLedger, AgentChatPromptDispatchLedger, AgentChatPromptLedger,
    AgentChatWorkspaceLedger,
};
use gent_protocol::AgentChatCheckpointFrame;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatCheckpointFileRestore, AgentChatConversationCreate,
    AgentChatConversationId, AgentChatEffort, AgentChatFileCheckpoint, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, DurableTurnPhase, HostEpoch, ReceiptId,
    WorkspaceFileChange, WorkspaceRecord,
};

use super::{MAX_RETAINED_CHECKPOINTS, PromptSnapshots, TurnBoundary, record, record_turn_end};
use crate::agent_chat_checkpoint_api::AgentChatCheckpoints;

fn git(directory: &Path, args: &[&str]) -> String {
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

fn repository() -> (tempfile::TempDir, std::path::PathBuf) {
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

fn conversation(ledger: &SqliteLedger, key: &str, workspace: &Path) -> AgentChatConversationId {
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

fn admit(ledger: &SqliteLedger, conversation_id: &AgentChatConversationId) -> AgentChatPromptSaved {
    let snapshots = PromptSnapshots::prepare(ledger, &conversation_id.0).unwrap();
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(format!("request-{}", conversation_id.0)),
            receipt_id: ReceiptId(format!("receipt-{}", conversation_id.0)),
            host_epoch: HostEpoch(1),
            conversation_id: conversation_id.clone(),
            disposition: AgentChatPromptDisposition::Send,
            text: "change the files".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    snapshots.record_turn_start(
        ledger,
        HostEpoch(1),
        conversation_id,
        &saved.run_id,
        &saved.message.turn_id,
    );
    saved
}

fn finish(ledger: &SqliteLedger, saved: &AgentChatPromptSaved, workspace: &Path) {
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
    ledger
        .settle_agent_chat_prompt_terminal(id, "daemon", HostEpoch(1), DurableTurnPhase::Completed)
        .unwrap();
    record_turn_end(
        ledger,
        &TurnBoundary {
            host_epoch: HostEpoch(1),
            conversation_id: &saved.message.conversation_id,
            run_id: &saved.run_id.0,
            turn_id: &saved.message.turn_id,
            workspace: &workspace.display().to_string(),
            boundary: AgentChatCheckpointBoundary::TurnEnd,
        },
    );
}

fn restore(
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

#[test]
fn a_finished_turn_can_be_rewound_to_its_start_including_shell_edits_and_new_files() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation_id = conversation(&ledger, "git", &root);
    let saved = admit(&ledger, &conversation_id);

    let blocked = restore(
        &ledger,
        &conversation_id,
        &ledger.list_file_checkpoints(&conversation_id.0).unwrap()[0],
        "while-running",
    )
    .unwrap_err();
    assert_eq!(blocked.code, "checkpointRestoreBlockedByActiveTurn");

    fs::write(root.join("main.rs"), "fn main() { println!(\"agent\"); }\n").unwrap();
    fs::remove_file(root.join("notes.txt")).unwrap();
    fs::write(root.join("generated.rs"), "pub fn made() {}\n").unwrap();
    finish(&ledger, &saved, &root);

    let listed = ledger.list_file_checkpoints(&conversation_id.0).unwrap();
    let [end, start] = &listed[..] else {
        panic!("expected a start and an end checkpoint, got {listed:?}");
    };
    assert_eq!(
        (
            start.boundary,
            start.message_ordinal,
            end.boundary,
            end.message_ordinal
        ),
        (
            AgentChatCheckpointBoundary::TurnStart,
            0,
            AgentChatCheckpointBoundary::TurnEnd,
            1
        )
    );
    assert!(start.files_available && end.files_available);
    assert_eq!(
        end.changed_files,
        vec![
            WorkspaceFileChange {
                path: "generated.rs".into(),
                added: 1,
                removed: 0
            },
            WorkspaceFileChange {
                path: "main.rs".into(),
                added: 1,
                removed: 1
            },
            WorkspaceFileChange {
                path: "notes.txt".into(),
                added: 0,
                removed: 1
            },
        ]
    );
    assert_eq!(
        git(
            &root,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/gent/checkpoints/"
            ]
        )
        .lines()
        .count(),
        2
    );

    let AgentChatCheckpointFrame::Restored {
        file_restore,
        restored_files,
        visible_through_ordinal,
        ..
    } = restore(&ledger, &conversation_id, start, "start").unwrap()
    else {
        panic!("restore did not answer restored");
    };
    assert_eq!(file_restore, AgentChatCheckpointFileRestore::Restored);
    assert_eq!(visible_through_ordinal, 0);
    assert_eq!(restored_files, vec!["generated.rs", "main.rs", "notes.txt"]);
    assert_eq!(
        fs::read_to_string(root.join("main.rs")).unwrap(),
        "fn main() {}\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        "keep me\n"
    );
    assert!(!root.join("generated.rs").exists());
}

#[test]
fn a_folder_outside_git_keeps_conversation_only_checkpoints_and_says_files_are_unavailable() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let plain = tempfile::tempdir().unwrap();
    let workspace = plain.path().canonicalize().unwrap();
    fs::write(workspace.join("draft.txt"), "draft\n").unwrap();
    let conversation_id = conversation(&ledger, "plain", &workspace);
    let saved = admit(&ledger, &conversation_id);
    fs::write(workspace.join("draft.txt"), "edited\n").unwrap();
    finish(&ledger, &saved, &workspace);

    let listed = ledger.list_file_checkpoints(&conversation_id.0).unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|checkpoint| !checkpoint.files_available));
    let AgentChatCheckpointFrame::Restored {
        file_restore,
        restored_files,
        ..
    } = restore(&ledger, &conversation_id, &listed[1], "plain").unwrap()
    else {
        panic!("restore did not answer restored");
    };
    assert_eq!(file_restore, AgentChatCheckpointFileRestore::Unavailable);
    assert_eq!(restored_files, Vec::<String>::new());
    assert_eq!(
        fs::read_to_string(workspace.join("draft.txt")).unwrap(),
        "edited\n"
    );
}

#[test]
fn retention_drops_the_oldest_checkpoints_and_their_references() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation_id = conversation(&ledger, "retention", &root);
    let workspace = root.display().to_string();
    let commit = gent_git::checkpoints::capture(&root)
        .unwrap()
        .unwrap()
        .commit;
    let turns: Vec<String> = (0..MAX_RETAINED_CHECKPOINTS + 2)
        .map(|index| format!("turn-{index:03}"))
        .collect();
    for turn_id in &turns {
        record(
            &ledger,
            &TurnBoundary {
                host_epoch: HostEpoch(1),
                conversation_id: &conversation_id.0,
                run_id: "run-retention",
                turn_id,
                workspace: &workspace,
                boundary: AgentChatCheckpointBoundary::TurnEnd,
            },
            Some(commit.clone()),
        )
        .unwrap();
    }
    let retained = ledger.list_file_checkpoints(&conversation_id.0).unwrap();
    assert_eq!(retained.len(), MAX_RETAINED_CHECKPOINTS);
    assert_eq!(
        retained.last().unwrap().turn_id.as_deref(),
        Some("turn-002")
    );
    let references = git(
        &root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/gent/checkpoints/",
        ],
    );
    assert_eq!(references.lines().count(), MAX_RETAINED_CHECKPOINTS);
    for evicted in &turns[..2] {
        let id = super::checkpoint_id(evicted, AgentChatCheckpointBoundary::TurnEnd);
        assert!(!references.contains(&id));
    }
}
