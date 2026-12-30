use std::{collections::BTreeMap, fs, path::Path};

use gent_ports::AgentChatArchiveLedger;
use gent_protocol::AgentChatCheckpointFrame;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatCheckpointFileRestore, HostEpoch, ReceiptId,
    WorkspaceFileChange,
};

use super::support::{admit, conversation, edit, finish, git, listed, repository, restore, start};
use super::{MAX_RETAINED_CHECKPOINTS, TurnBoundary, record};

fn directory_contents(directory: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut contents = BTreeMap::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            contents.extend(directory_contents(&path));
            contents.insert(path, Vec::new());
        } else {
            contents.insert(path.clone(), fs::read(path).unwrap());
        }
    }
    contents
}

fn unreadable(path: &Path) -> fs::File {
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0);
    let file = options.open(path).unwrap();
    file.set_len(32 * 1024 * 1024).unwrap();
    file
}

#[test]
fn a_turn_beside_large_untracked_files_starts_at_once_without_reading_them_or_touching_git() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    fs::create_dir(root.join("renders")).unwrap();
    let _untracked = ["a.mov", "b.mov"].map(|name| unreadable(&root.join("renders").join(name)));
    assert!(fs::read(root.join("renders/a.mov")).is_err() || cfg!(unix));
    let git_directory = directory_contents(&root.join(".git"));

    let conversation_id = conversation(&ledger, "large", &root);
    let saved = admit(&ledger, &conversation_id);
    start(&ledger, &saved);
    edit(&ledger, &saved, &root, "main.rs", Some(b"agent\n"));
    super::support::end(&ledger, &saved);
    super::support::record_end(&ledger, &saved, &root);

    let begin = listed(&ledger, &conversation_id).pop().unwrap();
    assert!(begin.files_available);
    let AgentChatCheckpointFrame::Restored { restored_files, .. } =
        restore(&ledger, &conversation_id, &begin, "large").unwrap()
    else {
        panic!("restore did not answer restored");
    };
    assert_eq!(restored_files, ["main.rs"]);
    assert_eq!(
        fs::read_to_string(root.join("main.rs")).unwrap(),
        "fn main() {}\n"
    );
    assert_eq!(directory_contents(&root.join(".git")), git_directory);
}

#[test]
fn a_finished_turn_can_be_rewound_to_its_start_including_created_and_deleted_files() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation_id = conversation(&ledger, "git", &root);
    let saved = admit(&ledger, &conversation_id);

    let blocked = restore(
        &ledger,
        &conversation_id,
        &listed(&ledger, &conversation_id)[0],
        "while-running",
    )
    .unwrap_err();
    assert_eq!(blocked.code, "checkpointRestoreBlockedByActiveTurn");

    for (file, content) in [
        ("main.rs", Some("fn main() { println!(\"agent\"); }\n")),
        ("notes.txt", None),
        ("generated.rs", Some("pub fn made() {}\n")),
    ] {
        edit(&ledger, &saved, &root, file, content.map(str::as_bytes));
    }
    finish(&ledger, &saved, &root);

    let checkpoints = listed(&ledger, &conversation_id);
    let [end, start] = &checkpoints[..] else {
        panic!("expected a start and an end checkpoint, got {checkpoints:?}");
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
    let changed = |path: &str, added, removed| WorkspaceFileChange {
        path: path.into(),
        added,
        removed,
        original_unknown: false,
    };
    assert_eq!(
        end.changed_files,
        [
            changed("generated.rs", 1, 0),
            changed("main.rs", 1, 1),
            changed("notes.txt", 0, 1),
        ]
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
    assert_eq!(restored_files, ["generated.rs", "main.rs", "notes.txt"]);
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
fn a_folder_outside_git_is_restored_too() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let plain = tempfile::tempdir().unwrap();
    let workspace = plain.path().canonicalize().unwrap();
    fs::write(workspace.join("draft.txt"), "draft\n").unwrap();
    let conversation_id = conversation(&ledger, "plain", &workspace);
    let saved = admit(&ledger, &conversation_id);
    edit(&ledger, &saved, &workspace, "draft.txt", Some(b"edited\n"));
    finish(&ledger, &saved, &workspace);

    let begin = listed(&ledger, &conversation_id).pop().unwrap();
    let AgentChatCheckpointFrame::Restored { restored_files, .. } =
        restore(&ledger, &conversation_id, &begin, "plain").unwrap()
    else {
        panic!("restore did not answer restored");
    };
    assert_eq!(restored_files, ["draft.txt"]);
    assert_eq!(
        fs::read_to_string(workspace.join("draft.txt")).unwrap(),
        "draft\n"
    );
}

#[test]
fn retention_drops_the_oldest_checkpoints_and_the_edits_only_they_could_undo() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation_id = conversation(&ledger, "retention", &root);
    let saved = admit(&ledger, &conversation_id);
    for index in 0..MAX_RETAINED_CHECKPOINTS + 2 {
        let text = format!("{index}\n");
        edit(&ledger, &saved, &root, "main.rs", Some(text.as_bytes()));
        record(
            &ledger,
            &TurnBoundary {
                host_epoch: HostEpoch(1),
                conversation_id: &conversation_id.0,
                run_id: &saved.run_id.0,
                turn_id: &format!("turn-{index:03}"),
                workspace: &root.display().to_string(),
                boundary: AgentChatCheckpointBoundary::TurnEnd,
                during_turn_id: None,
            },
        )
        .unwrap();
    }
    let retained = listed(&ledger, &conversation_id);
    assert_eq!(retained.len(), MAX_RETAINED_CHECKPOINTS);
    assert_eq!(
        retained.last().unwrap().turn_id.as_deref(),
        Some("turn-002")
    );
    let kept = ledger.file_edits(&conversation_id.0, 0, i64::MAX).unwrap();
    assert_eq!(kept.len(), MAX_RETAINED_CHECKPOINTS);
    assert!(kept.iter().all(|edit| edit.original.is_none()));
    let whole = kept.last().unwrap().conversation_patch.clone().unwrap();
    assert!(whole.contains("-fn main() {}\n+51\n"), "{whole}");
}

#[test]
fn an_archived_conversation_keeps_no_edits() {
    let ledger_directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(ledger_directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let kept = ["archived", "other"].map(|key| {
        let conversation_id = conversation(&ledger, key, &root);
        super::support::turn(&ledger, &conversation_id, key, &root, key, "text\n");
        conversation_id
    });
    ledger
        .archive_agent_chat_conversation(&ReceiptId("archive".into()), HostEpoch(1), &kept[0])
        .unwrap();
    let edits = kept.map(|id| ledger.file_edits(&id.0, 0, i64::MAX).unwrap().len());
    assert_eq!(edits, [0, 1]);
    assert!(git(&root, &["for-each-ref", "refs/gent"]).is_empty());
}
