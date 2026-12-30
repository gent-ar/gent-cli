use std::fs;

use gent_store::SqliteLedger;
use gent_types::file_content::FileContent;

use super::FileEdits;
use crate::agent_chat_checkpoint_api::capture::support::{admit, conversation, edit, finish};

struct Fixture {
    _directories: [tempfile::TempDir; 2],
    ledger: SqliteLedger,
    root: std::path::PathBuf,
    conversation: String,
}

impl Fixture {
    fn new() -> Self {
        let directories = [(), ()].map(|()| tempfile::tempdir().unwrap());
        let root = directories[1].path().canonicalize().unwrap();
        let ledger = SqliteLedger::open(directories[0].path().join("gent.db")).unwrap();
        Self {
            conversation: conversation(&ledger, "edits", &root).0,
            _directories: directories,
            ledger,
            root,
        }
    }

    fn edits(&self) -> FileEdits<'_> {
        FileEdits::of(
            &self.ledger,
            &self.conversation,
            &self.root.display().to_string(),
        )
    }
}

fn after_one_turn(file: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> Fixture {
    let fixture = Fixture::new();
    if let Some(before) = before {
        fs::create_dir_all(fixture.root.join(file).parent().unwrap()).unwrap();
        fs::write(fixture.root.join(file), before).unwrap();
    }
    let id = gent_types::AgentChatConversationId(fixture.conversation.clone());
    let saved = admit(&fixture.ledger, &id);
    edit(&fixture.ledger, &saved, &fixture.root, file, after);
    finish(&fixture.ledger, &saved, &fixture.root);
    fixture
}

#[test]
fn every_kind_of_edit_is_undone_exactly_and_text_keeps_no_copy() {
    let crlf = "one\r\ntwo\r\nthree".as_bytes();
    for (before, after, copied) in [
        (Some(crlf), Some("one\r\n2\r\nthree\r\n".as_bytes()), false),
        (Some(crlf), None, false),
        (None, Some(crlf), false),
        (Some(&b""[..]), Some(crlf), false),
        (Some(b"\x89PNG\0one"), Some(b"\x89PNG\0two"), true),
        (Some(b"\x89PNG\0one"), None, true),
        (None, Some(b"\x89PNG\0two"), false),
    ] {
        let fixture = after_one_turn("nested/file", before, after);
        let kept = fixture
            .ledger
            .file_edits(&fixture.conversation, 0, i64::MAX)
            .unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].original.is_some(), copied, "{before:?} {after:?}");
        let restoration = fixture.edits().restore(0).unwrap();
        assert_eq!(restoration.restored, ["nested/file"]);
        assert_eq!(
            fs::read(fixture.root.join("nested/file")).ok().as_deref(),
            before
        );
        assert_eq!(fixture.root.join("nested").exists(), before.is_some());
    }
}

#[test]
fn an_original_that_is_not_known_is_never_guessed() {
    let fixture = after_one_turn("known.txt", Some(b"before\n"), Some(b"after\n"));
    let large = fixture.root.join("large.txt");
    fs::write(&large, vec![b'x'; 4 * 1024 * 1024 + 1]).unwrap();
    fixture
        .ledger
        .add_file_edit(
            &fixture.conversation,
            "large.txt",
            &fixture.edits().files.read("large.txt"),
        )
        .unwrap();
    fs::write(&large, "small\n").unwrap();
    fixture.edits().seal().unwrap();

    let restoration = fixture.edits().restore(0).unwrap();
    assert_eq!(restoration.restored, ["known.txt"]);
    assert_eq!(restoration.unrestored, ["large.txt"]);
    assert_eq!(fs::read_to_string(large).unwrap(), "small\n");
}

#[test]
fn the_conversation_patch_joins_the_edits_of_every_turn() {
    let fixture = after_one_turn("file.txt", Some(b"a\nb\nc\n"), Some(b"A\nb\nc\n"));
    for text in ["A\nb\nC\n", "a\nb\nc\n"] {
        fixture
            .ledger
            .add_file_edit(
                &fixture.conversation,
                "file.txt",
                &fixture.edits().files.read("file.txt"),
            )
            .unwrap();
        fs::write(fixture.root.join("file.txt"), text).unwrap();
        fixture.edits().seal().unwrap();
        let patches = fixture.edits().conversation_patches(i64::MAX).unwrap();
        if text.contains('C') {
            let patch = &patches["file.txt"];
            assert!(patch.contains("-a\n+A\n b\n-c\n+C\n"), "{patch}");
        } else {
            assert!(patches.is_empty(), "{patches:?}");
        }
    }
}

#[test]
fn an_allowed_edit_that_changed_nothing_is_forgotten() {
    let fixture = after_one_turn("file.txt", Some(b"same\n"), Some(b"same\n"));
    let content = FileContent::Bytes(b"same\n".to_vec());
    fixture
        .ledger
        .add_file_edit(&fixture.conversation, "file.txt", &content)
        .unwrap();
    fixture.edits().seal().unwrap();
    let open = fixture
        .ledger
        .open_file_edits(&fixture.conversation)
        .unwrap();
    assert_eq!(open.len(), 1);
    assert!(fixture.edits().patches(0, i64::MAX).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn a_restore_does_not_follow_a_link_put_in_the_way() {
    let fixture = after_one_turn("nested/file", Some(b"before\n"), Some(b"after\n"));
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("file"), "after\n").unwrap();
    fs::remove_dir_all(fixture.root.join("nested")).unwrap();
    std::os::unix::fs::symlink(outside.path(), fixture.root.join("nested")).unwrap();
    let restoration = fixture.edits().restore(0).unwrap();
    assert_eq!(restoration.unrestored, ["nested/file"]);
    assert_eq!(
        fs::read_to_string(outside.path().join("file")).unwrap(),
        "after\n"
    );
}
