use std::fs;

use gent_ports::AgentChatCheckpointLedger;
use gent_protocol::AgentChatCheckpointFrame;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatCheckpointFileRestore, HostEpoch, WorkspaceFileChange,
};

use super::support::{admit, conversation, finish, git, repository, restore};
use super::{MAX_RETAINED_CHECKPOINTS, TurnBoundary, record, record_boundary};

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
fn a_reference_git_refuses_is_the_reported_cause_even_without_a_turn_to_tell() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation_id = conversation(&ledger, "refused", &root);
    let error = record_boundary(
        &ledger,
        &TurnBoundary {
            host_epoch: HostEpoch(1),
            conversation_id: &conversation_id.0,
            run_id: "run-refused",
            turn_id: "turn-unknown",
            workspace: &root.display().to_string(),
            boundary: AgentChatCheckpointBoundary::TurnEnd,
            during_turn_id: None,
        },
        &Ok(Some("0123456789".repeat(4))),
    )
    .unwrap_err();
    assert!(error.contains("nonexistent object"), "{error}");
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
                during_turn_id: None,
            },
            &Ok(Some(commit.clone())),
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
