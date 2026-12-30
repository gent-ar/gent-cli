use std::fs;

use gent_drivers::edited_files::{CodexFileEdit, CodexFileEdits};
use gent_store::SqliteLedger;
use gent_types::file_content::FileContent;

use super::CodexEdits;
use crate::{
    agent_chat_checkpoint_api::capture::support::{admit, conversation, end, record_end, start},
    agent_chat_checkpoint_api::file_edits::{FileEdits, changed_files},
    startup::unix_millis,
};

struct Turn {
    _directories: [tempfile::TempDir; 2],
    ledger: SqliteLedger,
    root: std::path::PathBuf,
    saved: gent_types::AgentChatPromptSaved,
    edits: CodexEdits,
}

impl Turn {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::within("", files)
    }

    fn inside_repository(files: &[(&str, &str)]) -> Self {
        Self::within("project", files)
    }

    fn within(folder: &str, files: &[(&str, &str)]) -> Self {
        let directories = [(), ()].map(|()| tempfile::tempdir().unwrap());
        fs::create_dir(directories[1].path().join(".git")).unwrap();
        let root = directories[1].path().join(folder);
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        for (file, text) in files {
            fs::write(root.join(file), text).unwrap();
        }
        let ledger = SqliteLedger::open(directories[0].path().join("gent.db")).unwrap();
        let chat = conversation(&ledger, "codex", &root);
        let saved = admit(&ledger, &chat);
        start(&ledger, &saved);
        Self {
            _directories: directories,
            ledger,
            root,
            saved,
            edits: CodexEdits::default(),
        }
    }

    fn path(&self, file: &str) -> String {
        self.root.join(file).display().to_string()
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.root.join(file), text).unwrap();
    }

    fn completed(&mut self, started_at_unix_ms: u64, edits: Vec<CodexFileEdit>) {
        self.edits.keep(
            &self.ledger,
            &self.saved.message.conversation_id,
            &self.saved.run_id.0,
            CodexFileEdits {
                turn_id: "codex-turn".into(),
                started_at_unix_ms: Some(started_at_unix_ms),
                edits,
            },
        );
    }

    fn overwritten(&mut self, file: &str, text: &str) {
        std::thread::sleep(std::time::Duration::from_millis(60));
        let started = unix_millis();
        self.write(file, text);
        let created = CodexFileEdit::Created {
            path: self.path(file),
            content: text.into(),
        };
        self.completed(started, vec![created]);
    }

    fn turn_diffed(&mut self, diff: &str) {
        let diff = diff.to_owned();
        self.completed(0, vec![CodexFileEdit::TurnDiffed { diff }]);
    }

    fn finish(&self) {
        end(&self.ledger, &self.saved);
        record_end(&self.ledger, &self.saved, &self.root);
    }

    fn file_edits(&self) -> FileEdits<'_> {
        FileEdits::of(
            &self.ledger,
            &self.saved.message.conversation_id,
            &self.root.display().to_string(),
        )
    }

    fn patched(&self, file: &str, diff: &str) -> Vec<CodexFileEdit> {
        vec![CodexFileEdit::Patched {
            path: self.path(file),
            moved_to: None,
            diff: diff.into(),
        }]
    }

    fn restored(&self) -> (Vec<String>, Vec<String>) {
        self.finish();
        let restoration = self.file_edits().restore(0).unwrap();
        (restoration.restored, restoration.unrestored)
    }

    fn text(&self, file: &str) -> Option<String> {
        fs::read_to_string(self.root.join(file)).ok()
    }
}

const FIRST: &str = "@@ -1,3 +1,4 @@\n+top\n one\n two\n three\n";
const SECOND: &str = "@@ -2,3 +2,3 @@\n one\n two\n-three\n+3\n";

#[test]
fn a_codex_change_is_undone_from_its_own_patch() {
    let started = unix_millis();
    let mut turn = Turn::new(&[
        ("edited", "one\ntwo\nthree\n"),
        ("gone", "gone\n"),
        ("from", "x\n"),
    ]);
    turn.write("edited", "top\none\ntwo\nthree\n");
    fs::remove_file(turn.root.join("gone")).unwrap();
    fs::remove_file(turn.root.join("from")).unwrap();
    turn.write("to", "X\n");
    turn.write("made", "made\n");
    let mut edits = turn.patched("edited", FIRST);
    edits.extend([
        CodexFileEdit::Deleted {
            path: turn.path("gone"),
            content: "gone\n".into(),
        },
        CodexFileEdit::Patched {
            path: turn.path("from"),
            moved_to: Some(turn.path("to")),
            diff: "@@ -1 +1 @@\n-x\n+X\n".into(),
        },
        CodexFileEdit::Created {
            path: turn.path("made"),
            content: "made\n".into(),
        },
        CodexFileEdit::Created {
            path: std::env::temp_dir().join("outside").display().to_string(),
            content: String::new(),
        },
    ]);
    turn.completed(started, edits);

    let (restored, unrestored) = turn.restored();
    assert_eq!(restored, ["edited", "from", "gone", "made", "to"]);
    assert_eq!(unrestored, Vec::<String>::new());
    assert_eq!(turn.text("edited").unwrap(), "one\ntwo\nthree\n");
    assert_eq!(turn.text("gone").unwrap(), "gone\n");
    assert_eq!(turn.text("from").unwrap(), "x\n");
    assert_eq!((turn.text("to"), turn.text("made")), (None, None));
}

#[test]
fn a_codex_change_read_after_the_next_one_was_written_is_still_undone() {
    let mut turn = Turn::new(&[("file", "one\ntwo\nthree\n")]);
    turn.write("file", "top\none\ntwo\n3\n");
    let started = unix_millis();
    turn.completed(started - 50, turn.patched("file", FIRST));
    turn.completed(started, turn.patched("file", SECOND));
    assert_eq!(turn.restored().0, ["file"]);
    assert_eq!(turn.text("file").unwrap(), "one\ntwo\nthree\n");
}

#[test]
fn a_file_codex_deleted_directly_after_changing_it_comes_back_as_it_was() {
    let mut turn = Turn::new(&[("file", "one\ntwo\nthree\n")]);
    fs::remove_file(turn.root.join("file")).unwrap();
    let started = unix_millis();
    turn.completed(started - 50, turn.patched("file", FIRST));
    let deleted = CodexFileEdit::Deleted {
        path: turn.path("file"),
        content: "top\none\ntwo\nthree\n".into(),
    };
    turn.completed(started, vec![deleted]);
    assert_eq!(turn.restored().0, ["file"]);
    assert_eq!(turn.text("file").unwrap(), "one\ntwo\nthree\n");
}

const WRITTEN_OVER: &str = "diff --git a/file b/file\nindex 8c0588a..90ed085 100644\n--- a/file\n+++ b/file\n@@ -1 +1 @@\n-another file\n+one\ndiff --git a/project/file b/project/file\nindex 950a71431edf92dba220c65dec7e1d43cf992570..292ff6938d747033475548d8c0588a90ed085a8b\n--- a/project/file\n+++ b/project/file\n@@ -1,3 +1,2 @@\n-one\r\n-two\r\n-last\n\\ No newline at end of file\n+one\n+x\n";

#[test]
fn a_file_codex_wrote_over_comes_back_from_the_diff_of_its_turn() {
    let mut turn = Turn::new(&[("file", "one\r\ntwo\r\nlast")]);
    turn.overwritten("file", "one\nx\n");
    let diff = WRITTEN_OVER.replace("project/", "");
    turn.turn_diffed(&diff[diff.rfind("diff --git").unwrap()..]);
    turn.finish();
    let (changed, _) = changed_files(turn.file_edits().patches(0, i64::MAX).unwrap());
    assert_eq!((changed[0].added, changed[0].removed), (2, 3));
    assert!(!changed[0].original_unknown);
    let restoration = turn.file_edits().restore(0).unwrap();
    assert_eq!(restoration.restored, ["file"]);
    assert_eq!(turn.text("file").unwrap(), "one\r\ntwo\r\nlast");
}

#[test]
fn a_turn_diff_names_files_from_the_top_of_the_repository() {
    let mut turn = Turn::inside_repository(&[("file", "one\r\ntwo\r\nlast")]);
    turn.overwritten("file", "one\nx\n");
    turn.turn_diffed(WRITTEN_OVER);
    assert_eq!(turn.restored().0, ["file"]);
    assert_eq!(turn.text("file").unwrap(), "one\r\ntwo\r\nlast");
}

#[test]
fn a_file_codex_wrote_over_whose_original_is_not_known_is_marked_and_kept() {
    let mut turn = Turn::new(&[("file", "the only copy\n")]);
    turn.overwritten("file", "written over\n");
    turn.turn_diffed("");
    turn.turn_diffed(
        "diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1 +1 @@\n-late\n+written over\n",
    );
    turn.finish();
    turn.write("file", "written over\nand edited\n");
    turn.ledger
        .add_file_edit(
            &turn.saved.message.conversation_id,
            "file",
            &FileContent::Bytes(b"written over\n".to_vec()),
        )
        .unwrap();
    turn.file_edits().seal().unwrap();

    let written = turn.file_edits().patches(0, 1).unwrap();
    assert_eq!(
        written["file"],
        "diff --git a/file b/file\noriginal content unknown\n--- a/file\n+++ b/file\n@@ -0,0 +1,1 @@\n+written over\n"
    );
    let whole = turn.file_edits().conversation_patches(i64::MAX).unwrap();
    for (patches, lines) in [(written, 1), (whole, 2)] {
        let (changed, _) = changed_files(patches);
        assert_eq!((changed[0].added, changed[0].removed), (lines, 0));
        assert!(changed[0].original_unknown);
    }
    let restoration = turn.file_edits().restore(0).unwrap();
    assert_eq!(restoration.unrestored, ["file"]);
    assert_eq!(turn.text("file").unwrap(), "written over\nand edited\n");
}

#[test]
fn a_file_written_over_after_an_earlier_change_of_the_turn_takes_no_older_original() {
    let mut turn = Turn::new(&[("file", "one\ntwo\nthree\n")]);
    turn.write("file", "top\none\ntwo\nthree\n");
    turn.completed(unix_millis(), turn.patched("file", FIRST));
    turn.finish();
    turn.overwritten("file", "new\n");
    turn.turn_diffed(
        "diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1,3 +1 @@\n-one\n-two\n-three\n+new\n",
    );
    let restoration = turn.file_edits().restore(1).unwrap();
    assert_eq!(restoration.unrestored, ["file"]);
    assert_eq!(turn.text("file").unwrap(), "new\n");
}
