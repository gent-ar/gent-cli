use gent_types::file_content::{FileContent, FileVersion};
use rusqlite::params;

use super::{FileEditOutcome, SqliteLedger, correct_before, forget_evicted, keep_before};

fn ledger() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .lock()
        .unwrap()
        .execute_batch("PRAGMA foreign_keys = OFF")
        .unwrap();
    ledger
}

fn checkpoint(ledger: &SqliteLedger, id: &str, position: i64) {
    ledger
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO agent_chat_file_checkpoints (checkpoint_id, idempotency_key, conversation_id, run_id, message_ordinal, created_at_unix_ms, edit_position) VALUES (?1, ?1, 'chat', 'run', 0, 1, ?2)",
            params![id, position],
        )
        .unwrap();
}

fn text(content: &str) -> FileContent {
    FileContent::Bytes(content.into())
}

#[test]
fn only_the_first_edit_of_a_file_after_each_checkpoint_keeps_its_original() {
    let ledger = ledger();
    assert!(keep_before(&ledger, "chat", "a", &text("one")).unwrap());
    assert!(!keep_before(&ledger, "chat", "a", &text("two")).unwrap());
    assert!(keep_before(&ledger, "chat", "b", &FileContent::Missing).unwrap());
    assert!(keep_before(&ledger, "other", "a", &text("one")).unwrap());
    checkpoint(&ledger, "first", 2);
    assert!(keep_before(&ledger, "chat", "a", &text("two")).unwrap());

    let open = ledger.open_file_edits("chat").unwrap();
    assert_eq!(
        open.iter()
            .map(|edit| (edit.path.as_str(), edit.original.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("a", Some(&b"one"[..])),
            ("b", None),
            ("a", Some(&b"two"[..])),
        ]
    );
    assert_eq!(open[1].before, FileVersion::Missing);
    let previous = ledger.previous_file_edit(&open[2]).unwrap().unwrap();
    assert_eq!(previous.edit_id, open[0].edit_id);
}

#[test]
fn a_corrected_original_replaces_the_newest_open_one_and_never_a_finished_one() {
    let ledger = ledger();
    keep_before(&ledger, "chat", "a", &FileContent::Unknown).unwrap();
    correct_before(&ledger, "chat", "a", &text("one")).unwrap();
    let edit = ledger.open_file_edits("chat").unwrap().pop().unwrap();
    assert_eq!(edit.original.as_deref(), Some(&b"one"[..]));
    ledger
        .finish_file_edit(
            edit.edit_id,
            &FileEditOutcome {
                after: text("two").version(),
                patch: "patch".into(),
                conversation_patch: None,
                keeps_original: false,
            },
        )
        .unwrap();
    correct_before(&ledger, "chat", "a", &text("three")).unwrap();
    let kept = ledger.file_edits("chat", 0, i64::MAX).unwrap().remove(0);
    assert_eq!(kept.before, text("one").version());
    assert_eq!((kept.original, kept.patch), (None, Some("patch".into())));
}

#[test]
fn edits_older_than_every_checkpoint_keep_only_the_newest_of_each_file() {
    let ledger = ledger();
    let ids = ["a", "b", "a", "a"].map(|path| {
        ledger
            .add_file_edit("chat", path, &text("x"))
            .unwrap()
            .edit_id
    });
    checkpoint(&ledger, "oldest", ids[2]);
    forget_evicted(&ledger.lock().unwrap(), "chat").unwrap();
    let kept = ledger.file_edits("chat", 0, i64::MAX).unwrap();
    assert_eq!(
        kept.iter().map(|edit| edit.edit_id).collect::<Vec<_>>(),
        ids[1..]
    );
}
