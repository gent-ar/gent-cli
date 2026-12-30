use std::fs;

use gent_ports::AgentChatProjectionLedger;
use gent_protocol::CheckpointRestoreBlocked;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationId, AgentChatFileCheckpoint,
    AgentChatPromptSaved,
};
use serde_json::Value;

use super::support::{
    admit, conversation, edit, end, finish, listed, record_end, repository, restore, run_command,
    start, turn,
};

use crate::agent_chat_intent_error::RejectionDetails;

struct Fixture {
    directories: [tempfile::TempDir; 2],
    ledger: SqliteLedger,
    root: std::path::PathBuf,
    conversation: AgentChatConversationId,
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (repository, root) = repository();
    let conversation = conversation(&ledger, "main", &root);
    Fixture {
        directories: [directory, repository],
        ledger,
        root,
        conversation,
    }
}

impl Fixture {
    fn checkpoints(&self) -> Vec<AgentChatFileCheckpoint> {
        listed(&self.ledger, &self.conversation)
    }

    fn turn(&self, key: &str, text: &str) -> AgentChatPromptSaved {
        turn(
            &self.ledger,
            &self.conversation,
            key,
            &self.root,
            "main.rs",
            text,
        )
    }

    fn restore(&self, checkpoint: &AgentChatFileCheckpoint, key: &str) -> Value {
        serde_json::to_value(restore(&self.ledger, &self.conversation, checkpoint, key).unwrap())
            .unwrap()
    }

    fn main(&self) -> String {
        fs::read_to_string(self.root.join("main.rs")).unwrap()
    }

    fn turns(&self) -> Vec<String> {
        let mut turns: Vec<String> = Vec::new();
        for event in self
            .ledger
            .agent_chat_projection_page(&self.conversation, 0, 100)
            .unwrap()
            .events
        {
            if event.kind == "transcript"
                && let Some(turn) = event.payload["turnId"].as_str()
                && !turns.iter().any(|seen| seen == turn)
            {
                turns.push(turn.to_owned());
            }
        }
        turns
    }
}

fn boundary(checkpoint: &AgentChatFileCheckpoint) -> Value {
    serde_json::to_value(checkpoint).unwrap()["boundary"].clone()
}

#[test]
fn a_restore_first_keeps_a_listed_checkpoint_that_undoes_it() {
    let fixture = fixture();
    let first = fixture.turn("first", "agent\n");
    let begin = fixture.checkpoints().pop().unwrap();

    let reply = fixture.restore(&begin, "rewind");
    assert_eq!(fixture.main(), "fn main() {}\n");
    assert_eq!(fixture.turns(), Vec::<String>::new());
    let recovery = fixture.checkpoints().remove(0);
    assert_eq!(boundary(&recovery), "beforeRestore");
    assert_eq!(
        reply["body"]["recoveryCheckpointId"],
        recovery.checkpoint_id
    );
    assert!(recovery.files_available);

    let undone = fixture.restore(&recovery, "undo");
    assert_eq!(undone["type"], "restored");
    assert_eq!(fixture.main(), "agent\n");
    assert_eq!(fixture.turns(), vec![first.message.turn_id]);
}

#[test]
fn a_restore_says_that_the_undone_turns_ran_shell_commands() {
    let fixture = fixture();
    let saved = admit(&fixture.ledger, &fixture.conversation);
    start(&fixture.ledger, &saved);
    edit(
        &fixture.ledger,
        &saved,
        &fixture.root,
        "main.rs",
        Some(b"agent\n"),
    );
    run_command(&fixture.ledger, &saved);
    fs::remove_file(fixture.root.join("notes.txt")).unwrap();
    end(&fixture.ledger, &saved);
    record_end(&fixture.ledger, &saved, &fixture.root);
    let begin = fixture.checkpoints().pop().unwrap();
    assert!(begin.commands_ran_since);

    let reply = fixture.restore(&begin, "rewind");
    assert_eq!(
        reply["body"]["restoredFiles"],
        serde_json::json!(["main.rs"])
    );
    assert_eq!(reply["body"]["commandsRanSince"], true);
    assert_eq!(fixture.restore(&begin, "rewind"), reply);
    assert!(!fixture.root.join("notes.txt").exists());

    let recovery = fixture.checkpoints().remove(0);
    let undone = fixture.restore(&recovery, "undo");
    assert_eq!(undone["body"].get("commandsRanSince"), None);
}

#[test]
fn a_replayed_restore_answers_the_same_and_leaves_later_edits_alone() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    let begin = fixture.checkpoints().pop().unwrap();
    let reply = fixture.restore(&begin, "once");
    fs::write(fixture.root.join("main.rs"), "written afterwards\n").unwrap();
    admit(&fixture.ledger, &fixture.conversation);

    assert_eq!(fixture.restore(&begin, "once"), reply);
    assert_eq!(fixture.main(), "written afterwards\n");
}

#[test]
fn a_duplicate_waiting_behind_the_same_restore_never_applies_it_again() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    let begin = fixture.checkpoints().pop().unwrap();
    let repository = gent_git::Repository::require(&fixture.root).unwrap();
    std::thread::scope(|scope| {
        let restores = crate::workspace_git_gate::gate(repository.root()).mutate(|| {
            let restores = [(), ()].map(|()| scope.spawn(|| fixture.restore(&begin, "once")));
            std::thread::sleep(std::time::Duration::from_secs(2));
            restores
        });
        let [first, second] = restores.map(|restore| restore.join().unwrap());
        assert_eq!(first, second);
    });
    let kept = fixture
        .checkpoints()
        .into_iter()
        .filter(|saved| saved.boundary == AgentChatCheckpointBoundary::BeforeRestore)
        .count();
    assert_eq!(kept, 1);
}

#[test]
fn a_file_changed_after_the_agent_is_named_and_left_alone_and_nothing_is_rewound() {
    let fixture = fixture();
    let saved = admit(&fixture.ledger, &fixture.conversation);
    for file in ["main.rs", "notes.txt"] {
        edit(
            &fixture.ledger,
            &saved,
            &fixture.root,
            file,
            Some(b"agent\n"),
        );
    }
    finish(&fixture.ledger, &saved, &fixture.root);
    let begin = fixture.checkpoints().pop().unwrap();
    fs::write(fixture.root.join("notes.txt"), "edited by hand\n").unwrap();
    fs::write(fixture.root.join("draft.txt"), "only copy\n").unwrap();

    let reply = fixture.restore(&begin, "partial");
    assert_eq!(reply["type"], "restoreIncomplete");
    let body = &reply["body"];
    assert_eq!(body["unrestoredFiles"], serde_json::json!(["notes.txt"]));
    assert_eq!(body["restoredFiles"], serde_json::json!(["main.rs"]));
    let recovery = fixture.checkpoints().remove(0);
    assert_eq!(body["recoveryCheckpointId"], recovery.checkpoint_id);
    for (file, kept) in [
        ("notes.txt", "edited by hand\n"),
        ("draft.txt", "only copy\n"),
        ("main.rs", "fn main() {}\n"),
    ] {
        assert_eq!(fs::read_to_string(fixture.root.join(file)).unwrap(), kept);
    }
    assert_eq!(fixture.turns().len(), 1);
    assert_eq!(fixture.restore(&begin, "partial"), reply);
    assert_eq!(fixture.restore(&recovery, "undo")["type"], "restored");
    assert_eq!(fixture.main(), "agent\n");
}

#[test]
fn a_restore_waits_for_every_other_turn_that_can_write_the_same_files() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    let begin = fixture.checkpoints().pop().unwrap();
    fs::create_dir(fixture.root.join("nested")).unwrap();
    let parent = fixture.root.parent().unwrap().to_path_buf();
    let mut others = Vec::new();
    for (key, path) in [
        ("same", fixture.root.clone()),
        ("nested", fixture.root.join("nested")),
        ("above", parent),
    ] {
        others.push((key, conversation(&fixture.ledger, key, &path)));
    }
    let apart = tempfile::tempdir().unwrap();
    let elsewhere = conversation(&fixture.ledger, "elsewhere", apart.path());
    for (key, other) in &others {
        let saved = admit(&fixture.ledger, other);
        start(&fixture.ledger, &saved);
        let error = restore(&fixture.ledger, &fixture.conversation, &begin, "busy").unwrap_err();
        assert_eq!(
            error.code, "checkpointRestoreBlockedByWorkspaceTurn",
            "{key}"
        );
        assert!(error.message.contains(&other.0), "{}", error.message);
        assert_eq!(
            error.details,
            Some(RejectionDetails::Checkpoint(CheckpointRestoreBlocked {
                blocking_conversation_id: other.0.clone(),
            }))
        );
        assert_eq!(fixture.main(), "agent\n");
        end(&fixture.ledger, &saved);
    }
    admit(&fixture.ledger, &elsewhere);
    assert_eq!(fixture.restore(&begin, "busy")["type"], "restored");
}

#[test]
fn the_files_kept_before_a_restore_outlive_more_than_fifty_newer_checkpoints() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    let begin = fixture.checkpoints().pop().unwrap();
    fixture.restore(&begin, "rewind");
    let recovery = fixture.checkpoints().remove(0);
    for index in 0..30 {
        fixture.turn(&format!("later-{index}"), &format!("{index}\n"));
    }
    assert!(fixture.checkpoints().len() > 50);
    assert_eq!(fixture.restore(&recovery, "undo")["type"], "restored");
    assert_eq!(fixture.main(), "agent\n");
}

#[test]
fn a_checkpoint_from_before_file_edits_were_kept_says_files_are_unavailable() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    rusqlite::Connection::open(fixture.directories[0].path().join("gent.db"))
        .unwrap()
        .execute(
            "UPDATE agent_chat_file_checkpoints SET edit_position = NULL",
            [],
        )
        .unwrap();
    let begin = fixture.checkpoints().pop().unwrap();
    assert!(!begin.files_available);
    let reply = fixture.restore(&begin, "older");
    assert_eq!(reply["body"]["fileRestore"], "unavailable");
    assert_eq!(fixture.main(), "agent\n");
}
