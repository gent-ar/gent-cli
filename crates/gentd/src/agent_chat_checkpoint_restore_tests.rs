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
    admit, checkpoint_references, conversation, end, finish, listed, repository, restore, start,
    turn,
};

use crate::agent_chat_intent_error::RejectionDetails;

struct Fixture {
    _directories: [tempfile::TempDir; 2],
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
        _directories: [directory, repository],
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
    fs::write(fixture.root.join("main.rs"), "edited by hand\n").unwrap();
    fs::write(fixture.root.join("draft.txt"), "only copy\n").unwrap();
    let begin = fixture.checkpoints().pop().unwrap();

    let reply = fixture.restore(&begin, "rewind");
    assert!(!fixture.root.join("draft.txt").exists());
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
    assert_eq!(fixture.main(), "edited by hand\n");
    assert_eq!(
        fs::read_to_string(fixture.root.join("draft.txt")).unwrap(),
        "only copy\n"
    );
    assert_eq!(fixture.turns(), vec![first.message.turn_id]);
}

#[test]
fn a_restore_that_cannot_keep_the_current_files_touches_nothing() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    let begin = fixture.checkpoints().pop().unwrap();
    let references = fixture.root.join(".git/refs/gent/checkpoints");
    fs::remove_dir_all(&references).unwrap();
    fs::write(&references, "not a directory\n").unwrap();

    assert!(restore(&fixture.ledger, &fixture.conversation, &begin, "refused").is_err());
    assert_eq!(fixture.main(), "agent\n");
    assert_eq!(fixture.turns().len(), 1);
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
fn a_partial_restore_names_what_is_left_and_does_not_rewind_the_conversation() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    let begin = fixture.checkpoints().pop().unwrap();
    fs::write(fixture.root.join(".gitignore"), "local/\nnotes.txt/\n").unwrap();
    fs::remove_file(fixture.root.join("notes.txt")).unwrap();
    fs::create_dir(fixture.root.join("notes.txt")).unwrap();
    fs::write(fixture.root.join("notes.txt/secret"), "only copy\n").unwrap();

    let reply = fixture.restore(&begin, "partial");
    assert_eq!(reply["type"], "restoreIncomplete");
    let body = &reply["body"];
    assert_eq!(body["unrestoredFiles"], serde_json::json!(["notes.txt"]));
    assert_eq!(
        body["restoredFiles"],
        serde_json::json!([".gitignore", "main.rs"])
    );
    let recovery = fixture.checkpoints().remove(0);
    assert_eq!(body["recoveryCheckpointId"], recovery.checkpoint_id);
    assert_eq!(
        fs::read_to_string(fixture.root.join("notes.txt/secret")).unwrap(),
        "only copy\n"
    );
    assert_eq!(fixture.turns().len(), 1);
    assert_eq!(fixture.restore(&begin, "partial"), reply);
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
fn a_checkpoint_that_could_not_be_saved_says_so_in_its_turn() {
    let fixture = fixture();
    let saved = admit(&fixture.ledger, &fixture.conversation);
    let references = fixture.root.join(".git/refs/gent/checkpoints");
    fs::remove_dir_all(&references).unwrap();
    fs::write(&references, "not a directory\n").unwrap();
    finish(&fixture.ledger, &saved, &fixture.root);

    assert!(!fixture.checkpoints()[0].files_available);
    let notice = notices(&fixture.ledger, &fixture.conversation);
    assert_eq!(notice.len(), 1, "{notice:?}");
    assert_eq!(notice[0]["turnId"], saved.message.turn_id);
    assert!(
        notice[0]["text"].as_str().unwrap().contains("checkpoint"),
        "{notice:?}"
    );
}

#[test]
fn discarding_a_removed_conversation_leaves_no_references() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    assert_eq!(checkpoint_references(&fixture.root), 2);
    let other = conversation(&fixture.ledger, "other", &fixture.root);
    turn(
        &fixture.ledger,
        &other,
        "kept",
        &fixture.root,
        "a.txt",
        "a\n",
    );
    crate::agent_chat_checkpoint_api::capture::discard_all(
        &fixture.ledger,
        &fixture.conversation.0,
    );
    assert_eq!(checkpoint_references(&fixture.root), 2);
}

fn notices(ledger: &SqliteLedger, conversation: &AgentChatConversationId) -> Vec<Value> {
    ledger
        .agent_chat_projection_page(conversation, 0, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == "transcript" && event.payload["kind"] == "notice")
        .map(|event| event.payload)
        .collect()
}

#[test]
fn the_files_kept_before_a_restore_outlive_more_than_fifty_newer_checkpoints() {
    let fixture = fixture();
    fixture.turn("first", "agent\n");
    fs::write(fixture.root.join("draft.txt"), "only copy\n").unwrap();
    let begin = fixture.checkpoints().pop().unwrap();
    fixture.restore(&begin, "rewind");
    let recovery = fixture.checkpoints().remove(0);
    for index in 0..30 {
        fixture.turn(&format!("later-{index}"), &format!("{index}\n"));
    }
    assert!(fixture.checkpoints().len() > 50);
    assert_eq!(fixture.restore(&recovery, "undo")["type"], "restored");
    assert_eq!(
        fs::read_to_string(fixture.root.join("draft.txt")).unwrap(),
        "only copy\n"
    );
}

#[test]
fn a_file_the_recovery_cannot_reproduce_is_named_and_the_conversation_is_not_rewound() {
    let fixture = fixture();
    super::support::git(
        &fixture.root,
        &["config", "filter.strip.clean", "sed -e /^output/d"],
    );
    fs::write(fixture.root.join(".gitattributes"), "*.nb filter=strip\n").unwrap();
    fixture.turn("first", "agent\n");
    let begin = fixture.checkpoints().pop().unwrap();
    fs::write(fixture.root.join("book.nb"), "cell\noutput 1\n").unwrap();

    let reply = fixture.restore(&begin, "lossy");

    assert_eq!(reply["type"], "restoreIncomplete");
    assert_eq!(
        reply["body"]["unrestoredFiles"],
        serde_json::json!(["book.nb"])
    );
    assert_eq!(
        fs::read_to_string(fixture.root.join("book.nb")).unwrap(),
        "cell\noutput 1\n"
    );
}
